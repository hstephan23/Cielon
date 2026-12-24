import type { Verified } from "./auth";
import { parseEd25519PublicKey, verifyEd25519 } from "./cloud/crypto";
import { resolveCloudLocationHint } from "./cloud/location";
import { isAnyCloudDevice } from "./cloud/policy";
import { autoWakeCloudDevice } from "./cloud/routes";
import { AUTH_USER_HEADER, type Env } from "./env";
import { forward } from "./forward";
import { json } from "./http";
import { callOrgRoom } from "./org-room";
import { featureDisabledResponse, orgFeatures } from "./org-features";
import { runnerDeviceGate } from "./runner-access";
import type { SharedPeerGrant } from "./share-types";
import { userDirectoryStub } from "./user-directory";

export const DEVICE_LINK_PREFIX = "zeron-device-link:v1:";
export const MAX_SKEW_MS = 5 * 60_000;

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

export const deviceLinkMessage = (target: string, connId: string, ts: number): string =>
  `${DEVICE_LINK_PREFIX}${target}:${connId}:${ts}`;

export const callerDevice = async (
  env: Env,
  auth: Verified,
  url: URL,
  target: string,
  connId: string
): Promise<string | undefined> => {
  if (auth.kind === "runner") return auth.deviceId && ID_RE.test(auth.deviceId) ? auth.deviceId : undefined;
  const device = url.searchParams.get("callerDevice");
  const key = url.searchParams.get("callerKey");
  const tsRaw = url.searchParams.get("callerTs");
  const proof = url.searchParams.get("callerProof");
  if (!device || !ID_RE.test(device) || !key || !parseEd25519PublicKey(key) || !tsRaw || !proof) return undefined;
  if (!/^\d{1,16}$/.test(tsRaw) || !ID_RE.test(connId)) return undefined;
  const ts = Number(tsRaw);
  if (Math.abs(Date.now() - ts) > MAX_SKEW_MS) return undefined;
  if (!(await verifyEd25519(key, deviceLinkMessage(target, connId, ts), proof))) return undefined;
  const directory = userDirectoryStub(env);
  if (!directory) return undefined;
  try {
    if ((await directory.pluginKeyDevice(key, auth.userId)) === device) return device;
    return (await directory.nativeDeviceByKey(key, auth.userId)) === device ? device : undefined;
  } catch (e) {
    console.warn("device link: key check failed", e instanceof Error ? e.name : "error");
    return undefined;
  }
};

export const dialDeviceRoom = async (
  env: Env,
  auth: Verified,
  request: Request,
  url: URL,
  deviceId: string,
  runnerEpoch?: number,
  roomName = `d2/${deviceId}`,
  peerGrant?: SharedPeerGrant
): Promise<Response> => {
  const role = url.searchParams.get("role") === "host" ? "host" : "client";
  const rawConnId = url.searchParams.get("connId");
  if (rawConnId !== null && !ID_RE.test(rawConnId)) {
    return json({ error: "bad_conn_id" }, 400);
  }
  const connId = rawConnId ?? crypto.randomUUID();
  const nudgeAck = role === "host" && url.searchParams.get("nudgeAck") === "1" ? "&nudgeAck=1" : "";
  const chatQuery = peerGrant ? `&chatId=${encodeURIComponent(peerGrant.chatId)}` : "";
  const caller = role === "client" ? await callerDevice(env, auth, url, deviceId, connId) : undefined;
  const locationHint = isAnyCloudDevice(deviceId) ? resolveCloudLocationHint(env) : undefined;
  return forward(
    env.DEVICE_ROOMS,
    roomName,
    request,
    auth,
    "/ws",
    `?role=${role}&connId=${encodeURIComponent(connId)}${nudgeAck}${chatQuery}`,
    undefined,
    caller,
    runnerEpoch,
    peerGrant || locationHint
      ? { ...(peerGrant ? { peerGrant } : {}), ...(locationHint ? { locationHint } : {}) }
      : undefined
  );
};

const SIDECAR_RE = /^[a-z0-9-]{1,64}$/;

const drainBody = async (res: Response): Promise<void> => {
  try {
    await res.arrayBuffer();
  } catch {
  }
};

type RoomOwnershipProbe = "unowned" | "same_owner" | "foreign" | "purged" | "error";

const probeRoomOwner = async (
  env: Env,
  roomName: string,
  expectedOwner: string
): Promise<RoomOwnershipProbe> => {
  try {
    const res = await env.DEVICE_ROOMS.get(env.DEVICE_ROOMS.idFromName(roomName)).fetch(
      "https://device/owner",
      { headers: { [AUTH_USER_HEADER]: expectedOwner } }
    );
    if (res.status === 410) {
      await drainBody(res);
      return "purged";
    }
    if (!res.ok) {
      await drainBody(res);
      return "error";
    }
    const body = (await res.json()) as { owner?: string | null };
    if (!body.owner) return "unowned";
    return body.owner === expectedOwner ? "same_owner" : "foreign";
  } catch {
    return "error";
  }
};

const shouldFallbackToAltRoom = async (
  env: Env,
  primaryRes: Response,
  primaryRoom: string,
  userId: string
): Promise<boolean> => {
  if (primaryRes.status !== 403 && primaryRes.status !== 404) return false;
  return (await probeRoomOwner(env, primaryRoom, userId)) === "unowned";
};

export const handleDeviceRoute = async (
  request: Request,
  env: Env,
  ctx: ExecutionContext,
  auth: Verified,
  url: URL
): Promise<Response | undefined> => {
  const parts = url.pathname.split("/").filter(Boolean);
  let deviceId: string | undefined;
  let roomName: string | undefined;
  let fallbackRoomName: string | undefined;
  let action: string | undefined;
  let sub: string | undefined;
  let extra: string | undefined;

  let orgIdForCheck: string | undefined;
  if (parts[0] === "org" && parts[1] && ID_RE.test(parts[1]) && parts[2] === "device" && parts[3] && ID_RE.test(parts[3])) {
    const orgId = parts[1];
    if (auth.orgId !== orgId) return json({ error: "forbidden" }, 403);
    orgIdForCheck = orgId;
    deviceId = parts[3];
    roomName = `d3/${orgId}/${deviceId}`;
    fallbackRoomName = `d2/${deviceId}`;
    action = parts[4];
    sub = parts[5];
    extra = parts[6];
  } else if (parts[0] === "device" && parts[1] && ID_RE.test(parts[1])) {
    deviceId = parts[1];
    orgIdForCheck = auth.orgId;
    const wantsOrgScope =
      request.headers.get("x-zeron-device-v3") === "1" || url.searchParams.get("scope") === "org";
    if (wantsOrgScope) {
      if (!auth.orgId) return json({ error: "forbidden", message: "Organization scope required." }, 403);
      roomName = `d3/${auth.orgId}/${deviceId}`;
      fallbackRoomName = `d2/${deviceId}`;
    } else {
      roomName = `d2/${deviceId}`;
      fallbackRoomName = auth.orgId ? `d3/${auth.orgId}/${deviceId}` : undefined;
    }
    action = parts[2];
    sub = parts[3];
    extra = parts[4];
  }

  if (!deviceId || !roomName || !action) return undefined;

  const requestedRole = action === "ws" && url.searchParams.get("role") === "host" ? "host" : "client";
  const peerHttpEligible =
    (action === "status" && !sub && request.method === "GET") ||
    (action === "nudge" && !sub && request.method === "POST");

  let bufferedBodyBytes: ArrayBuffer | undefined;
  let bodyChatId: string | null = null;
  if (action === "nudge" && !sub && request.method === "POST") {
    bufferedBodyBytes = await request.arrayBuffer();
    try {
      const parsed = JSON.parse(new TextDecoder().decode(bufferedBodyBytes)) as { chatId?: unknown } | null;
      if (typeof parsed?.chatId === "string" && parsed.chatId.length > 0) {
        bodyChatId = parsed.chatId;
      }
    } catch {
    }
  }

  let peerGrant: SharedPeerGrant | undefined;
  let peerHostOwnerUserId: string | undefined;
  if (env.ORG_ROOMS && orgIdForCheck) {
    const queryChatId = url.searchParams.get("chatId");
    const chatIdParam = queryChatId ?? bodyChatId;
    const features = orgFeatures(env, { userId: auth.userId, orgId: orgIdForCheck });
    const blocked = await callOrgRoom(
      env,
      orgIdForCheck,
      (room) => room.isDeviceBlockedForUser(deviceId!, auth.userId),
      { safeToRetry: true }
    );

    if (action === "ws" && requestedRole === "host") {
      if (blocked) return json({ error: "forbidden" }, 403);
      if (chatIdParam && ID_RE.test(chatIdParam)) {
        const detail = await callOrgRoom(
          env,
          orgIdForCheck,
          (room) => room.resolveChatAccessDetail(chatIdParam, auth.userId),
          { safeToRetry: true }
        );
        if (detail.revoked) return json({ error: "membership_revoked" }, 403);
        if (detail.shareExists && (!detail.access || detail.access.role !== "owner")) {
          return json({ error: "forbidden" }, 403);
        }
      }
    } else if (((action === "ws" && requestedRole === "client") || peerHttpEligible) && chatIdParam !== null) {
      if (!ID_RE.test(chatIdParam)) {
        return json({ error: "forbidden" }, 403);
      }
      const detail = await callOrgRoom(
        env,
        orgIdForCheck,
        (room) => room.resolveChatAccessDetail(chatIdParam, auth.userId),
        { safeToRetry: true }
      );
      if (detail.revoked) return json({ error: "membership_revoked" }, 403);
      if (detail.shareExists) {
        const grant = detail.access?.activeControlGrant ?? null;
        const viewerDeviceGrantEligible =
          detail.access?.role === "viewer" &&
          grant !== null &&
          grant.status === "approved" &&
          grant.scope !== "one_turn";
        if (
          !detail.access ||
          (detail.access.role === "viewer" && !viewerDeviceGrantEligible) ||
          detail.access.frozen ||
          (detail.access.archived && detail.access.role !== "owner")
        ) {
          return json({ error: "forbidden" }, 403);
        }
        if ((detail.access.role === "driver" || viewerDeviceGrantEligible) && !features.driving) {
          return featureDisabledResponse("driving");
        }
        if (detail.access.ownerUserId !== auth.userId) {
          const peer = await callOrgRoom(
            env,
            orgIdForCheck,
            (room) => room.resolveDeviceAccess(deviceId!, auth.userId, chatIdParam),
            { safeToRetry: true }
          );
          if (!peer) return json({ error: "forbidden" }, 403);
          peerGrant = peer;
          peerHostOwnerUserId = detail.access.ownerUserId;
        } else if (blocked) {
          return json({ error: "forbidden" }, 403);
        }
      } else if (blocked) {
        return json({ error: "forbidden" }, 403);
      }
    } else {
      if (chatIdParam && ID_RE.test(chatIdParam)) {
        const detail = await callOrgRoom(
          env,
          orgIdForCheck,
          (room) => room.resolveChatAccessDetail(chatIdParam, auth.userId),
          { safeToRetry: true }
        );
        if (detail.revoked) return json({ error: "membership_revoked" }, 403);
        if (detail.shareExists && !detail.access) return json({ error: "forbidden" }, 403);
        const grant = detail.access?.activeControlGrant ?? null;
        const viewerDeviceGrantEligible =
          detail.access?.role === "viewer" &&
          grant !== null &&
          grant.status === "approved" &&
          grant.scope !== "one_turn";
        if (detail.access?.role === "viewer" && !viewerDeviceGrantEligible) return json({ error: "forbidden" }, 403);
        if ((detail.access?.role === "driver" || viewerDeviceGrantEligible) && !features.driving) {
          return featureDisabledResponse("driving");
        }
      }
      if (blocked) return json({ error: "forbidden" }, 403);
    }
  }

  let runnerEpoch: number | undefined;
  if (action === "ws" || action === "nudge" || action === "status") {
    const admission = await runnerDeviceGate(env, auth, deviceId);
    if (admission.refused) return admission.refused;
    runnerEpoch = admission.epoch;
  }

  if (action === "ws" && !sub) {
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
      return json({ error: "expected websocket" }, 426);
    }
    if (peerGrant && peerHostOwnerUserId && fallbackRoomName) {
      let targetRoom = roomName;
      if (
        (await probeRoomOwner(env, roomName, peerHostOwnerUserId)) === "unowned" &&
        (await probeRoomOwner(env, fallbackRoomName, peerHostOwnerUserId)) === "same_owner"
      ) {
        targetRoom = fallbackRoomName;
      }
      return dialDeviceRoom(env, auth, request, url, deviceId, runnerEpoch, targetRoom, peerGrant);
    }
    const primaryRes = await dialDeviceRoom(env, auth, request, url, deviceId, runnerEpoch, roomName, peerGrant);
    if (
      requestedRole === "client" &&
      !peerGrant &&
      fallbackRoomName &&
      (await shouldFallbackToAltRoom(env, primaryRes, roomName, auth.userId))
    ) {
      await drainBody(primaryRes);
      return dialDeviceRoom(env, auth, request, url, deviceId, runnerEpoch, fallbackRoomName, peerGrant);
    }
    return primaryRes;
  }

  const forwardWithUnownedFallback = async (path: string): Promise<Response> => {
    const forwardOpts = peerGrant ? { peerGrant } : undefined;
    const hasBody = request.method !== "GET" && request.method !== "HEAD";
    const bodyBytes = hasBody ? (bufferedBodyBytes ?? (await request.arrayBuffer())) : undefined;
    const cloneReq = () =>
      hasBody
        ? new Request(request.url, { method: request.method, headers: request.headers, body: bodyBytes })
        : request;
    if (peerGrant && peerHostOwnerUserId && fallbackRoomName) {
      let targetRoom = roomName!;
      if (
        (await probeRoomOwner(env, roomName!, peerHostOwnerUserId)) === "unowned" &&
        (await probeRoomOwner(env, fallbackRoomName, peerHostOwnerUserId)) === "same_owner"
      ) {
        targetRoom = fallbackRoomName;
      }
      return forward(env.DEVICE_ROOMS, targetRoom, cloneReq(), auth, path, "", undefined, undefined, runnerEpoch, forwardOpts);
    }
    if (!fallbackRoomName) {
      return forward(env.DEVICE_ROOMS, roomName!, cloneReq(), auth, path, "", undefined, undefined, runnerEpoch, forwardOpts);
    }
    const primaryRes = await forward(env.DEVICE_ROOMS, roomName!, cloneReq(), auth, path, "", undefined, undefined, runnerEpoch, forwardOpts);
    if (!peerGrant && (await shouldFallbackToAltRoom(env, primaryRes, roomName!, auth.userId))) {
      await drainBody(primaryRes);
      return forward(env.DEVICE_ROOMS, fallbackRoomName, cloneReq(), auth, path, "", undefined, undefined, runnerEpoch, forwardOpts);
    }
    return primaryRes;
  };

  if (action === "sidecar" && sub && !extra && SIDECAR_RE.test(sub)) {
    return forwardWithUnownedFallback(`/sidecar/${sub}`);
  }
  if (action === "status" && !sub) {
    return forwardWithUnownedFallback("/status");
  }
  if (action === "nudge" && !sub && request.method === "POST") {
    autoWakeCloudDevice(
      env,
      ctx,
      auth,
      deviceId,
      env.CLOUD_EDGE_URL ?? url.origin,
      peerGrant && peerHostOwnerUserId ? { ownerUserId: peerHostOwnerUserId, peerGrant } : undefined
    );
    return forwardWithUnownedFallback("/nudge");
  }

  return undefined;
};
