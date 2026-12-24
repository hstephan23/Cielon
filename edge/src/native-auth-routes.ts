import { bearerFromRequest, verifyToken, type Verified } from "./auth";
import { verifyEd25519 } from "./cloud/crypto";
import { AUTH_USER_HEADER, type Env } from "./env";
import { json } from "./http";
import { nameProblem } from "./names";
import {
  NATIVE_CHALLENGE_TTL_MS,
  NATIVE_DEVICE_ID_RE,
  generateInviteCode,
  hashInviteCode,
  inviteCodeHint,
  isNativeChallengePurpose,
  mintNativeUserToken,
  nativeDeviceRevokeMessage,
  nativeStepUpMessage,
  nativeTokenMessage,
  normalizeInviteCode,
  verifyDeviceDelegationCert
} from "./native-auth";
import { verifyOrgMemberAccess } from "./org-access";
import { callOrgRoom } from "./org-room";
import { MAX_LIVE_STEP_UPS, STEP_UP_TTL_MS, newStepUpToken, stepUpHash, stepUpRequired } from "./step-up";
import { callUserDirectory, type NativeUserProfile } from "./user-directory";

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const MAX_NAME_LENGTH = 80;
const MAX_TITLE_LENGTH = 80;
const MAX_INVITE_TTL_HOURS = 24 * 365;
const DEFAULT_INVITE_TTL_HOURS = 24 * 7;
const MAX_INVITE_USES = 1000;
const PAIRING_TTL_MS = 5 * 60_000;
const MAX_PAIRING_PAYLOAD_CHARS = 96 * 1024;
const MAX_BOOKMARKS_CHARS = 192 * 1024;
const PAIR_CODE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const B64URL_32_RE = /^[A-Za-z0-9_-]{43}$/;
const PAIR_SESSION_RE = /^pair_[a-f0-9]{24,64}$/;

const generatePairShortCode = (): string => {
  const bytes = crypto.getRandomValues(new Uint8Array(8));
  let raw = "";
  for (let i = 0; i < 8; i++) raw += PAIR_CODE_ALPHABET[bytes[i]! & 31];
  return `${raw.slice(0, 4)}-${raw.slice(4, 8)}`;
};

const normalizePairShortCode = (raw: unknown): string | undefined => {
  if (typeof raw !== "string") return undefined;
  const cleaned = raw.trim().toUpperCase().replace(/[\s-]+/g, "");
  if (cleaned.length !== 8) return undefined;
  for (const ch of cleaned) {
    if (!PAIR_CODE_ALPHABET.includes(ch)) return undefined;
  }
  return `${cleaned.slice(0, 4)}-${cleaned.slice(4, 8)}`;
};

const photoUrl = (url: URL, key: string): string => `${url.origin}/auth/avatars/${key}`;

const splitDisplayName = (name: string): { firstName: string; lastName: string } => {
  const match = /^(\S+)\s+([\s\S]*)$/.exec(name.trim());
  return match ? { firstName: match[1]!, lastName: match[2]!.trim() } : { firstName: name.trim(), lastName: "" };
};

const fullName = (first: string | null, last: string | null): string => [first, last].filter(Boolean).join(" ");

const formatNativeMe = (profile: NativeUserProfile, url: URL) => ({
  id: profile.id,
  firstName: profile.firstName,
  lastName: profile.lastName,
  email: profile.email,
  name: fullName(profile.firstName, profile.lastName),
  title: profile.title,
  avatar: profile.photoKey ? photoUrl(url, profile.photoKey) : profile.profilePictureUrl
});

const bodyJson = async <T>(request: Request): Promise<T | undefined> => {
  try {
    return (await request.json()) as T;
  } catch {
    return undefined;
  }
};

export const checkNativeDeviceNotRevoked = async (
  env: Env,
  auth: Verified
): Promise<Response | undefined> => {
  if (auth.authMethod !== "native" || !auth.nativeDeviceId || !env.USER_DIRECTORY) {
    return undefined;
  }
  const revoked = await callUserDirectory(
    env,
    (d) => d.isNativeDeviceRevoked(auth.userId, auth.nativeDeviceId!),
    { safeToRetry: true }
  );
  if (revoked) {
    return json({ error: "device_revoked", message: "This device has been revoked." }, 401);
  }
  return undefined;
};

const requireUserCaller = async (request: Request, env: Env): Promise<Verified | Response> => {
  const token = bearerFromRequest(request);
  const caller = token ? await verifyToken(env, token) : undefined;
  if (!caller) return json({ error: "invalid or missing bearer token" }, 401);
  if (caller.kind === "runner") return json({ error: "forbidden" }, 403);
  const revoked = await checkNativeDeviceNotRevoked(env, caller);
  if (revoked) return revoked;
  return caller;
};

const kickDeviceRooms = async (env: Env, userId: string, targetDeviceId: string, orgIds: readonly string[]): Promise<void> => {
  if (!env.DEVICE_ROOMS) return;
  const rooms = [...new Set([`d2/${targetDeviceId}`, ...orgIds.map((orgId) => `d3/${orgId}/${targetDeviceId}`)])];
  await Promise.allSettled(
    rooms.map((roomName) =>
      env.DEVICE_ROOMS.get(env.DEVICE_ROOMS.idFromName(roomName)).fetch("https://device/revoke-peer", {
        method: "POST",
        headers: {
          [AUTH_USER_HEADER]: userId,
          "content-type": "application/json"
        },
        body: JSON.stringify({ userId, allForUser: true, reason: "device_revoked" })
      })
    )
  );
};

export const handleNativeAndInviteAuthRoute = async (
  request: Request,
  env: Env,
  url: URL,
  parts: readonly string[]
): Promise<Response | undefined> => {
  // ── /auth/native/* ────────────────────────────────────────────────────────
  if (parts[1] === "native") {
    if (!env.USER_DIRECTORY) {
      return json({ error: "unavailable", message: "User directory is not configured." }, 503);
    }

    if (parts.length === 3 && parts[2] === "challenge" && request.method === "POST") {
      const body = await bodyJson<{ purpose?: unknown }>(request);
      const rawPurpose = body?.purpose === undefined ? "token" : body.purpose;
      if (!isNativeChallengePurpose(rawPurpose)) {
        return json({ error: "invalid", message: "Unknown challenge purpose." }, 400);
      }
      const rawClientKey =
        request.headers.get("cf-connecting-ip")?.trim() ||
        request.headers.get("x-forwarded-for")?.split(",")[0]?.trim() ||
        undefined;
      const challenge = await callUserDirectory(
        env,
        (d) => d.issueNativeChallenge(rawPurpose, NATIVE_CHALLENGE_TTL_MS, rawClientKey),
        { safeToRetry: false }
      );
      if (!challenge) {
        return new Response(
          JSON.stringify({
            error: "rate_limited",
            message: "Too many pending authentication challenges. Try again shortly."
          }),
          {
            status: 429,
            headers: { "content-type": "application/json", "retry-after": "60" }
          }
        );
      }
      return json({ ...challenge, purpose: rawPurpose });
    }

    if (parts.length === 3 && parts[2] === "token" && request.method === "POST") {
      if (!env.USER_JWT_PRIVATE_KEY) {
        return json({ error: "unavailable", message: "Native auth signing key is not configured." }, 503);
      }
      const body = await bodyJson<{
        cert?: unknown;
        certSig?: unknown;
        nonce?: unknown;
        proof?: unknown;
        orgId?: unknown;
        profile?: unknown;
      }>(request);
      if (!body || typeof body.nonce !== "string" || typeof body.proof !== "string") {
        return json({ error: "invalid", message: "Missing cert, nonce, or proof." }, 400);
      }
      const cert = await verifyDeviceDelegationCert(body.cert, body.certSig);
      if (!cert) {
        return json({ error: "invalid_cert", message: "Invalid device delegation certificate." }, 401);
      }
      let orgId: string | undefined;
      if (body.orgId !== undefined && body.orgId !== null && body.orgId !== "") {
        if (typeof body.orgId !== "string" || !ID_RE.test(body.orgId)) {
          return json({ error: "invalid", message: "Malformed orgId." }, 400);
        }
        orgId = body.orgId;
      }

      const proofOk = await verifyEd25519(
        cert.devicePubKey,
        nativeTokenMessage(cert.userId, cert.deviceId, orgId ?? "", body.nonce),
        body.proof
      );
      if (!proofOk) {
        return json({ error: "invalid_proof", message: "Device signature verification failed." }, 401);
      }

      const consumed = await callUserDirectory(env, (d) => d.consumeNativeChallenge(body.nonce as string, "token"), {
        safeToRetry: false
      });
      if (!consumed) {
        return json({ error: "invalid_challenge", message: "Challenge expired or already used." }, 401);
      }

      let firstName: string | null = null;
      let lastName: string | null = null;
      let title: string | null = null;
      if (body.profile && typeof body.profile === "object" && !Array.isArray(body.profile)) {
        const p = body.profile as { name?: unknown; title?: unknown };
        if (typeof p.name === "string") {
          const trimmed = p.name.trim();
          if (trimmed.length >= 1 && trimmed.length <= MAX_NAME_LENGTH && !nameProblem(trimmed)) {
            const split = splitDisplayName(trimmed);
            firstName = split.firstName;
            lastName = split.lastName || null;
          }
        }
        if (typeof p.title === "string") {
          const trimmed = p.title.trim();
          if (trimmed.length >= 1 && trimmed.length <= MAX_TITLE_LENGTH) {
            title = trimmed;
          }
        }
      }

      const upserted = await callUserDirectory(
        env,
        (d) =>
          d.upsertNativeIdentityAndDevice({
            userId: cert.userId,
            rootPubKey: cert.rootPubKey,
            deviceId: cert.deviceId,
            devicePubKey: cert.devicePubKey,
            deviceName: cert.deviceName ?? null,
            platform: cert.platform ?? null,
            tier: cert.tier,
            issuedAt: cert.issuedAt,
            firstName,
            lastName,
            title
          }),
        { safeToRetry: false }
      );
      if (!upserted.ok) {
        if (upserted.error === "key_conflict") {
          return json({ error: "key_conflict", message: "Identity or device key conflicts with an existing record." }, 409);
        }
        return json(
          {
            error: upserted.error,
            message: upserted.error === "device_revoked" ? "This device has been revoked." : "This identity was deleted."
          },
          403
        );
      }

      if (orgId) {
        const status = await callUserDirectory(env, (d) => d.orgMembershipStatus(orgId!, cert.userId), {
          safeToRetry: true
        });
        if (status.orgDeleted) {
          return json({ error: "gone", message: "This team was deleted." }, 410);
        }
        if (status.memberDeleted || status.memberStatus !== "active") {
          return json({ error: "forbidden", message: "You are not an active member of this team." }, 403);
        }
        if (env.ORG_ROOMS) {
          const roomState = await callOrgRoom(env, orgId, (r) => r.getOrgCloudAndVaultState(cert.userId), {
            safeToRetry: true
          });
          if (roomState.purged) return json({ error: "gone", message: "This team was deleted." }, 410);
          if (roomState.revoked) {
            return json({ error: "membership_revoked", message: "Your team membership was revoked." }, 403);
          }
        }
      }

      const minted = await mintNativeUserToken(env, {
        userId: cert.userId,
        nativeDeviceId: cert.deviceId,
        ...(orgId ? { orgId } : {})
      });
      if (!minted) {
        return json({ error: "unavailable", message: "Unable to sign user token." }, 503);
      }
      return json({
        accessToken: minted.accessToken,
        expiresAt: minted.expiresAt,
        user: formatNativeMe(upserted.profile, url),
        ...(orgId ? { orgId } : {})
      });
    }

    if (parts.length === 3 && parts[2] === "step-up" && request.method === "POST") {
      const caller = await requireUserCaller(request, env);
      if (caller instanceof Response) return caller;
      const body = await bodyJson<{ nonce?: unknown; proof?: unknown }>(request);
      if (!body || typeof body.nonce !== "string" || typeof body.proof !== "string") {
        return json({ error: "invalid", message: "Missing nonce or root-key proof." }, 400);
      }
      const rootPubKey = await callUserDirectory(env, (d) => d.nativeRootPubKey(caller.userId), { safeToRetry: true });
      if (!rootPubKey) return json({ error: "forbidden" }, 403);
      const proofOk = await verifyEd25519(
        rootPubKey,
        nativeStepUpMessage(caller.userId, caller.nativeDeviceId ?? "", body.nonce),
        body.proof
      );
      if (!proofOk) return json({ error: "invalid_proof", message: "Root identity signature verification failed." }, 401);
      const consumed = await callUserDirectory(env, (d) => d.consumeNativeChallenge(body.nonce as string, "step_up"), {
        safeToRetry: false
      });
      if (!consumed) return json({ error: "invalid_challenge", message: "Challenge expired or already used." }, 401);

      const token = newStepUpToken();
      const hash = (await stepUpHash(token))!;
      const expiresAt = await callUserDirectory(
        env,
        (d) => d.issueStepUp(caller.userId, hash, STEP_UP_TTL_MS, MAX_LIVE_STEP_UPS),
        { safeToRetry: false }
      );
      return json({ stepUp: { token, expiresAt } });
    }

    if (parts.length === 3 && parts[2] === "devices" && request.method === "GET") {
      const caller = await requireUserCaller(request, env);
      if (caller instanceof Response) return caller;
      const devices = await callUserDirectory(env, (d) => d.listNativeDevices(caller.userId), { safeToRetry: true });
      return json({ devices, currentDeviceId: caller.nativeDeviceId ?? null });
    }

    if (parts.length === 5 && parts[2] === "devices" && parts[4] === "revoke" && request.method === "POST") {
      const caller = await requireUserCaller(request, env);
      if (caller instanceof Response) return caller;
      const targetDeviceId = parts[3];
      if (!targetDeviceId || !NATIVE_DEVICE_ID_RE.test(targetDeviceId)) {
        return json({ error: "invalid", message: "Invalid deviceId." }, 400);
      }
      const body = await bodyJson<{ nonce?: unknown; proof?: unknown; stepUp?: unknown }>(request);
      let authorized = false;
      if (body && typeof body.nonce === "string" && typeof body.proof === "string") {
        const rootPubKey = await callUserDirectory(env, (d) => d.nativeRootPubKey(caller.userId), { safeToRetry: true });
        if (!rootPubKey) return json({ error: "forbidden" }, 403);
        const ok = await verifyEd25519(
          rootPubKey,
          nativeDeviceRevokeMessage(caller.userId, targetDeviceId, body.nonce),
          body.proof
        );
        if (!ok) return json({ error: "invalid_proof", message: "Root identity signature verification failed." }, 401);
        const consumed = await callUserDirectory(
          env,
          (d) => d.consumeNativeChallenge(body.nonce as string, "revoke_device"),
          { safeToRetry: false }
        );
        if (!consumed) return json({ error: "invalid_challenge", message: "Challenge expired or already used." }, 401);
        authorized = true;
      } else if (body?.stepUp !== undefined) {
        const hash = await stepUpHash(body.stepUp);
        authorized = await callUserDirectory(env, (d) => d.useStepUp(caller.userId, hash), { safeToRetry: false });
      }
      if (!authorized) return stepUpRequired();

      const result = await callUserDirectory(env, (d) => d.revokeNativeDevice(caller.userId, targetDeviceId), {
        safeToRetry: false
      });
      if (result === "not_found") return json({ error: "not_found" }, 404);
      const orgIds = await callUserDirectory(env, (d) => d.knownOrgIds(caller.userId), { safeToRetry: true }).catch(
        () => [] as string[]
      );
      await kickDeviceRooms(env, caller.userId, targetDeviceId, orgIds);
      return json({ ok: true, status: result });
    }

    // ── Zero-knowledge E2EE Device Pairing Rendezvous ───────────────────────
    if (parts[2] === "pair") {
      if (parts.length === 4 && parts[3] === "start" && request.method === "POST") {
        const caller = await requireUserCaller(request, env);
        if (caller instanceof Response) return caller;
        const body = await bodyJson<{ initiatorEphemeralPub?: unknown }>(request);
        if (!body || typeof body.initiatorEphemeralPub !== "string" || !B64URL_32_RE.test(body.initiatorEphemeralPub)) {
          return json({ error: "invalid", message: "Missing or invalid initiatorEphemeralPub." }, 400);
        }
        const sessionId = `pair_${crypto.randomUUID().replace(/-/g, "")}`;
        const shortCode = generatePairShortCode();
        const session = await callUserDirectory(
          env,
          (d) =>
            d.startNativePairing({
              sessionId,
              shortCode,
              initiatorUserId: caller.userId,
              initiatorDeviceId: caller.nativeDeviceId ?? "primary",
              initiatorEphemeralPub: body.initiatorEphemeralPub as string,
              ttlMs: PAIRING_TTL_MS
            }),
          { safeToRetry: false }
        );
        const pairUrl = `cielon://pair?edge=${encodeURIComponent(url.origin)}&session=${encodeURIComponent(session.sessionId)}&code=${encodeURIComponent(session.shortCode)}&pub=${encodeURIComponent(session.initiatorEphemeralPub)}`;
        return json(
          {
            sessionId: session.sessionId,
            shortCode: session.shortCode,
            expiresAt: session.expiresAt,
            pairUrl
          },
          201
        );
      }

      if (parts.length === 4 && parts[3] === "lookup" && request.method === "POST") {
        const body = await bodyJson<{ sessionId?: unknown; shortCode?: unknown }>(request);
        const sessionId =
          typeof body?.sessionId === "string" && PAIR_SESSION_RE.test(body.sessionId) ? body.sessionId : undefined;
        const shortCode = normalizePairShortCode(body?.shortCode);
        if (!sessionId && !shortCode) {
          return json({ error: "invalid", message: "Provide a valid sessionId or shortCode." }, 400);
        }
        const found = await callUserDirectory(env, (d) => d.lookupNativePairing({ sessionId, shortCode }), {
          safeToRetry: true
        });
        if (!found) return json({ error: "not_found" }, 404);
        if (found.status === "expired") return json({ error: "expired" }, 410);
        return json(found);
      }

      if (parts.length === 5 && PAIR_SESSION_RE.test(parts[3]!)) {
        const sessionId = parts[3]!;
        const action = parts[4];

        if (action === "request" && request.method === "POST") {
          const body = await bodyJson<{
            requesterDeviceId?: unknown;
            requesterPubKey?: unknown;
            requesterEphemeralPub?: unknown;
            requesterName?: unknown;
            requesterPlatform?: unknown;
          }>(request);
          if (
            !body ||
            typeof body.requesterDeviceId !== "string" ||
            !NATIVE_DEVICE_ID_RE.test(body.requesterDeviceId) ||
            typeof body.requesterPubKey !== "string" ||
            !B64URL_32_RE.test(body.requesterPubKey) ||
            typeof body.requesterEphemeralPub !== "string" ||
            !B64URL_32_RE.test(body.requesterEphemeralPub)
          ) {
            return json({ error: "invalid", message: "Invalid pairing request keys." }, 400);
          }
          const res = await callUserDirectory(
            env,
            (d) =>
              d.requestNativePairing({
                sessionId,
                requesterDeviceId: body.requesterDeviceId as string,
                requesterPubKey: body.requesterPubKey as string,
                requesterEphemeralPub: body.requesterEphemeralPub as string,
                requesterName:
                  typeof body.requesterName === "string" ? body.requesterName.trim().slice(0, 80) || null : null,
                requesterPlatform:
                  typeof body.requesterPlatform === "string" ? body.requesterPlatform.trim().slice(0, 32) || null : null
              }),
            { safeToRetry: false }
          );
          if (!res.ok) {
            if (res.error === "not_found") return json({ error: "not_found" }, 404);
            if (res.error === "expired") return json({ error: "expired" }, 410);
            return json({ error: "already_requested" }, 409);
          }
          return json({ ok: true, status: res.session.status, expiresAt: res.session.expiresAt });
        }

        if (action === "status" && request.method === "GET") {
          const caller = await requireUserCaller(request, env);
          if (caller instanceof Response) return caller;
          const session = await callUserDirectory(
            env,
            (d) => d.getNativePairingStatus(sessionId, caller.userId),
            { safeToRetry: true }
          );
          if (!session) return json({ error: "not_found" }, 404);
          return json(session);
        }

        if (action === "approve" && request.method === "POST") {
          const caller = await requireUserCaller(request, env);
          if (caller instanceof Response) return caller;
          const body = await bodyJson<{ encryptedPayload?: unknown }>(request);
          if (
            !body ||
            typeof body.encryptedPayload !== "string" ||
            body.encryptedPayload.length === 0 ||
            body.encryptedPayload.length > MAX_PAIRING_PAYLOAD_CHARS
          ) {
            return json({ error: "invalid", message: "Missing or oversized encryptedPayload." }, 400);
          }
          const res = await callUserDirectory(
            env,
            (d) => d.approveNativePairing(sessionId, caller.userId, body.encryptedPayload as string),
            { safeToRetry: false }
          );
          if (!res.ok) {
            if (res.error === "not_found") return json({ error: "not_found" }, 404);
            if (res.error === "expired") return json({ error: "expired" }, 410);
            return json({ error: "invalid_state" }, 409);
          }
          return json({ ok: true, status: "approved" });
        }

        if (action === "deny" && request.method === "POST") {
          const caller = await requireUserCaller(request, env);
          if (caller instanceof Response) return caller;
          const denied = await callUserDirectory(env, (d) => d.denyNativePairing(sessionId, caller.userId), {
            safeToRetry: false
          });
          if (!denied) return json({ error: "not_found" }, 404);
          return json({ ok: true, status: "denied" });
        }

        if (action === "result" && request.method === "GET") {
          const requesterPubKey = url.searchParams.get("requesterPubKey");
          if (!requesterPubKey || !B64URL_32_RE.test(requesterPubKey)) {
            return json({ error: "invalid", message: "Missing requesterPubKey." }, 400);
          }
          const res = await callUserDirectory(
            env,
            (d) => d.consumeNativePairingResult(sessionId, requesterPubKey),
            { safeToRetry: false }
          );
          if (res.status === "not_found") return json({ error: "not_found" }, 404);
          return json(res);
        }
      }
    }

    // ── Zero-knowledge Encrypted Team Bookmarks Sync ────────────────────────
    if (parts.length === 3 && parts[2] === "bookmarks") {
      const caller = await requireUserCaller(request, env);
      if (caller instanceof Response) return caller;
      if (request.method === "GET") {
        const record = await callUserDirectory(env, (d) => d.getNativeBookmarks(caller.userId), {
          safeToRetry: true
        });
        return json({ bookmarks: record });
      }
      if (request.method === "PUT") {
        const body = await bodyJson<{ ciphertext?: unknown; nonce?: unknown; expectedVersion?: unknown }>(request);
        if (
          !body ||
          typeof body.ciphertext !== "string" ||
          typeof body.nonce !== "string" ||
          body.ciphertext.length === 0 ||
          body.ciphertext.length > MAX_BOOKMARKS_CHARS ||
          body.nonce.length === 0 ||
          body.nonce.length > 64
        ) {
          return json({ error: "invalid", message: "Invalid encrypted bookmarks payload." }, 400);
        }
        const expectedVersion =
          typeof body.expectedVersion === "number" && Number.isInteger(body.expectedVersion) && body.expectedVersion >= 0
            ? body.expectedVersion
            : undefined;
        const res = await callUserDirectory(
          env,
          (d) =>
            d.putNativeBookmarks({
              userId: caller.userId,
              ciphertext: body.ciphertext as string,
              nonce: body.nonce as string,
              expectedVersion
            }),
          { safeToRetry: false }
        );
        if (!res.ok) {
          return json({ error: "version_conflict", currentVersion: res.currentVersion }, 409);
        }
        return json({ bookmarks: res.record });
      }
    }

    return undefined;
  }

  // ── /auth/invites/preview & /auth/invites/redeem ──────────────────────────
  if (parts[1] === "invites" && parts.length === 3) {
    if (!env.USER_DIRECTORY) {
      return json({ error: "unavailable", message: "User directory is not configured." }, 503);
    }

    if (parts[2] === "preview" && (request.method === "POST" || request.method === "GET")) {
      const caller = await requireUserCaller(request, env);
      if (caller instanceof Response) return caller;
      let rawCode: unknown;
      if (request.method === "GET") {
        rawCode = url.searchParams.get("code");
      } else {
        const body = await bodyJson<{ code?: unknown }>(request);
        rawCode = body?.code;
      }
      const code = normalizeInviteCode(rawCode);
      if (!code) return json({ error: "invalid_code", message: "Malformed invite code." }, 400);
      const codeHash = await hashInviteCode(code);
      const preview = await callUserDirectory(env, (d) => d.previewTeamInvite(codeHash), { safeToRetry: true });
      if (!preview.ok) {
        if (preview.error === "not_found") return json({ error: "not_found" }, 404);
        if (preview.error === "org_deleted") return json({ error: "gone" }, 410);
        return json({ error: preview.error }, 409);
      }
      return json({
        orgId: preview.orgId,
        orgName: preview.orgName,
        memberCount: preview.memberCount,
        role: preview.role,
        requireApproval: preview.requireApproval,
        expiresAt: preview.expiresAt
      });
    }

    if (parts[2] === "redeem" && request.method === "POST") {
      const caller = await requireUserCaller(request, env);
      if (caller instanceof Response) return caller;
      const body = await bodyJson<{ code?: unknown; displayName?: unknown }>(request);
      const code = normalizeInviteCode(body?.code);
      if (!code) return json({ error: "invalid_code", message: "Malformed invite code." }, 400);
      let displayName: string | null = null;
      if (typeof body?.displayName === "string") {
        const trimmed = body.displayName.trim();
        if (trimmed.length > 0 && trimmed.length <= MAX_NAME_LENGTH) displayName = trimmed;
      }
      const codeHash = await hashInviteCode(code);
      const result = await callUserDirectory(env, (d) => d.redeemTeamInvite(codeHash, caller.userId, displayName), {
        safeToRetry: false
      });
      if (result.status === "error") {
        if (result.error === "not_found") return json({ error: "not_found" }, 404);
        if (result.error === "org_deleted") return json({ error: "gone" }, 410);
        if (result.error === "deleted_user") return json({ error: "forbidden" }, 403);
        return json({ error: result.error }, 409);
      }
      if (result.status === "joined" && env.ORG_ROOMS) {
        await callOrgRoom(env, result.organizationId, (r) => r.clearRevocation(caller.userId), {
          safeToRetry: false
        }).catch((e: unknown) => console.warn("auth/invites/redeem: clearing revocation failed", String(e)));
      }
      if (result.status === "pending") {
        return json(
          {
            ok: true,
            status: "pending",
            requestId: result.requestId,
            organizationId: result.organizationId,
            name: result.name,
            role: result.role
          },
          202
        );
      }
      return json({
        ok: true,
        status: result.status,
        organizationId: result.organizationId,
        name: result.name,
        role: result.role
      });
    }
  }

  // ── /auth/orgs/:orgId/invite-links* & /join-requests* ─────────────────────
  if (parts[1] === "orgs" && parts[2] && ID_RE.test(parts[2])) {
    const orgId = parts[2];

    if (parts[3] === "invite-links") {
      if (!env.USER_DIRECTORY) return json({ error: "unavailable" }, 503);
      const caller = await requireUserCaller(request, env);
      if (caller instanceof Response) return caller;
      const access = await verifyOrgMemberAccess(env, caller, orgId, true);
      if (access.denied) return access.denied;

      if (parts.length === 4 && request.method === "GET") {
        const invites = await callUserDirectory(env, (d) => d.listTeamInvites(orgId), { safeToRetry: true });
        return json({ invites });
      }

      if (parts.length === 4 && request.method === "POST") {
        const body = (await bodyJson<{
          role?: unknown;
          expiresInHours?: unknown;
          maxUses?: unknown;
          requireApproval?: unknown;
        }>(request)) ?? {};
        const role = body.role === undefined ? "member" : body.role;
        if (role !== "member" && role !== "admin") {
          return json({ error: "invalid", message: "Role must be member or admin." }, 400);
        }
        let expiresAt: number | null;
        if (body.expiresInHours === null) {
          expiresAt = null;
        } else if (body.expiresInHours === undefined) {
          expiresAt = Date.now() + DEFAULT_INVITE_TTL_HOURS * 3_600_000;
        } else if (
          typeof body.expiresInHours === "number" &&
          Number.isFinite(body.expiresInHours) &&
          body.expiresInHours > 0 &&
          body.expiresInHours <= MAX_INVITE_TTL_HOURS
        ) {
          expiresAt = Date.now() + Math.round(body.expiresInHours * 3_600_000);
        } else {
          return json({ error: "invalid", message: "expiresInHours must be null or 1..8760." }, 400);
        }
        let maxUses: number | null;
        if (body.maxUses === undefined || body.maxUses === null) {
          maxUses = null;
        } else if (
          typeof body.maxUses === "number" &&
          Number.isInteger(body.maxUses) &&
          body.maxUses >= 1 &&
          body.maxUses <= MAX_INVITE_USES
        ) {
          maxUses = body.maxUses;
        } else {
          return json({ error: "invalid", message: "maxUses must be null or 1..1000." }, 400);
        }
        const requireApproval = body.requireApproval === true;
        const code = generateInviteCode();
        const codeHash = await hashInviteCode(code);
        const codeHint = inviteCodeHint(code);
        const created = await callUserDirectory(
          env,
          (d) =>
            d.createTeamInvite({
              orgId,
              codeHash,
              codeHint,
              role,
              createdBy: caller.userId,
              expiresAt,
              maxUses,
              requireApproval
            }),
          { safeToRetry: false }
        );
        if (!created.ok) {
          if (created.error === "org_not_found") return json({ error: "not_found" }, 404);
          return json({ error: created.error }, 409);
        }
        const inviteUrl = `cielon://join?edge=${encodeURIComponent(url.origin)}&code=${encodeURIComponent(code)}`;
        return json({ invite: created.invite, code, inviteUrl }, 201);
      }

      if (parts.length === 5 && parts[4] && ID_RE.test(parts[4]) && request.method === "DELETE") {
        const revoked = await callUserDirectory(env, (d) => d.revokeTeamInvite(orgId, parts[4]!), {
          safeToRetry: false
        });
        if (!revoked) return json({ error: "not_found" }, 404);
        return json({ ok: true });
      }
    }

    if (parts[3] === "join-requests") {
      if (!env.USER_DIRECTORY) return json({ error: "unavailable" }, 503);
      const caller = await requireUserCaller(request, env);
      if (caller instanceof Response) return caller;
      const access = await verifyOrgMemberAccess(env, caller, orgId, true);
      if (access.denied) return access.denied;

      if (parts.length === 4 && request.method === "GET") {
        const requests = await callUserDirectory(env, (d) => d.listJoinRequests(orgId), { safeToRetry: true });
        return json({ requests });
      }

      if (
        parts.length === 6 &&
        parts[4] &&
        ID_RE.test(parts[4]) &&
        (parts[5] === "approve" || parts[5] === "deny") &&
        request.method === "POST"
      ) {
        const approve = parts[5] === "approve";
        const resolved = await callUserDirectory(
          env,
          (d) => d.resolveJoinRequest(orgId, parts[4]!, caller.userId, approve),
          { safeToRetry: false }
        );
        if (!resolved.ok) {
          if (resolved.error === "not_found") return json({ error: "not_found" }, 404);
          if (resolved.error === "org_deleted") return json({ error: "gone" }, 410);
          if (resolved.error === "deleted_user") return json({ error: "forbidden" }, 403);
          return json({ error: resolved.error }, 409);
        }
        if (resolved.status === "approved" && env.ORG_ROOMS) {
          await callOrgRoom(env, orgId, (r) => r.clearRevocation(resolved.userId), { safeToRetry: false }).catch(
            (e: unknown) => console.warn("auth/join-requests/approve: clearing revocation failed", String(e))
          );
        }
        return json({ ok: true, status: resolved.status, userId: resolved.userId, role: resolved.role });
      }
    }
  }

  return undefined;
};
