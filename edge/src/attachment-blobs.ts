import type { Verified } from "./auth";
import { isOrgCloudDevice, orgCloudAccountName } from "./cloud/policy";
import { AUTH_USER_HEADER, type Env } from "./env";
import { json } from "./http";
import { orgFeatures, type OrgFeaturesEnv, type OrgFeatureTarget } from "./org-features";
import { callOrgRoom } from "./org-room";
import { readCapped } from "./read-capped";
import { gatedChat, runnerChatGate } from "./runner-access";
import type { ControlGrant, ResolvedChatAccess } from "./share-types";

export const MAX_ATTACHMENT_BYTES = 32 * 1024 * 1024;

const SHA256_RE = /^[0-9a-f]{64}$/;
export const SHA256_HEADER = "x-zeron-sha256";

export const attachmentKey = (userId: string, chatId: string, uploadId: string): string =>
  `attachments/${userId}/${chatId}/${uploadId}`;

export const sharedAttachmentKey = (chatId: string, uploadId: string): string =>
  `attachments/chat/${chatId}/${uploadId}`;

export const sidecarKey = (userId: string, chatId: string, partId: string): string =>
  `blob/${userId}/${chatId}/${partId}`;

export const sharedSidecarKey = (chatId: string, partId: string): string =>
  `blob/chat/${chatId}/${partId}`;

export const DEFAULT_QUOTA_BYTES = 1024 * 1024 * 1024;
export const DEFAULT_QUOTA_OBJECTS = 500;

type QuotaEnv = Pick<Env, "ATTACHMENT_QUOTA_BYTES" | "ATTACHMENT_QUOTA_OBJECTS">;
export type BlobGateEnv = Pick<Env, "BLOBS" | "REGISTRY_ROOMS"> &
  Partial<Pick<Env, "ORG_ROOMS" | "CHAT_ROOMS" | "ORG_CLOUD_ACCOUNTS">> &
  OrgFeaturesEnv &
  QuotaEnv;

export const isControlGrantLive = (
  grant: ControlGrant | null | undefined,
  now = Date.now()
): boolean => {
  if (!grant || grant.status !== "approved") return false;
  if (grant.expiresAt !== null && grant.expiresAt <= now) return false;
  if (grant.maxTurns !== null && grant.usedTurns >= grant.maxTurns) return false;
  return true;
};

export const canWriteSharedBlob = (
  shared: ResolvedChatAccess,
  env: OrgFeaturesEnv,
  auth: OrgFeatureTarget,
  now = Date.now()
): boolean => {
  if (shared.frozen || (shared.archived && shared.role !== "owner")) return false;
  if (shared.role === "owner") return true;
  if (shared.ownerDrivenReason) return false;
  if (shared.role !== "viewer") return true;
  return (
    shared.supportsControlGrants === true &&
    orgFeatures(env, auth).driving &&
    isControlGrantLive(shared.activeControlGrant, now)
  );
};

const positive = (value: string | undefined, fallback: number): number => {
  const n = Number(value);
  return value !== undefined && Number.isSafeInteger(n) && n > 0 ? n : fallback;
};

export const quotaOf = (env: QuotaEnv) => ({
  bytes: positive(env.ATTACHMENT_QUOTA_BYTES, DEFAULT_QUOTA_BYTES),
  objects: positive(env.ATTACHMENT_QUOTA_OBJECTS, DEFAULT_QUOTA_OBJECTS)
});

const usageOf = async (
  bucket: R2Bucket,
  prefixes: readonly string[],
  except: string,
  stopAfter: number
): Promise<{ bytes: number; objects: number }> => {
  let bytes = 0;
  let objects = 0;
  for (const prefix of prefixes) {
    let cursor: string | undefined;
    do {
      const page = await bucket.list({ prefix, cursor, limit: 1000 });
      for (const object of page.objects) {
        if (object.key === except) continue;
        bytes += object.size;
        objects += 1;
      }
      cursor = page.truncated ? page.cursor : undefined;
    } while (cursor && objects <= stopAfter);
    if (objects > stopAfter) break;
  }
  return { bytes, objects };
};

const hex = (bytes: ArrayBuffer): string =>
  [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, "0")).join("");

const resolveBlobGate = async (
  env: BlobGateEnv,
  auth: Verified,
  chatId: string
): Promise<
  | { readonly refused: Response; readonly shared?: undefined }
  | { readonly refused?: undefined; readonly shared: ResolvedChatAccess | null }
> => {
  const admission = await runnerChatGate(env, auth, chatId);
  if (admission.refused) return { refused: admission.refused };
  if (env.ORG_ROOMS && auth.orgId) {
    const gated = gatedChat(chatId);
    const detail = await callOrgRoom(
      env as Pick<Env, "ORG_ROOMS">,
      auth.orgId,
      (room) => room.resolveChatAccessDetail(gated, auth.userId),
      { safeToRetry: true }
    );
    if (detail.revoked) {
      return { refused: json({ error: "membership_revoked" }, 403) };
    }
    if (detail.shareExists && !detail.access) {
      return { refused: json({ error: "forbidden" }, 403) };
    }
    return { shared: detail.access };
  }
  return { shared: null };
};

const readWithFallback = async (
  bucket: R2Bucket,
  method: "GET" | "HEAD",
  primaryKey: string,
  fallbackKey?: string
): Promise<R2ObjectBody | R2Object | null> => {
  const fetchOne = (key: string) => (method === "GET" ? bucket.get(key) : bucket.head(key));
  const primary = await fetchOne(primaryKey);
  if (primary || !fallbackKey || fallbackKey === primaryKey) return primary;
  return fetchOne(fallbackKey);
};

const cancelObjectBody = async (object: R2ObjectBody | R2Object | null): Promise<void> => {
  if (object && "body" in object) {
    try {
      await (object as R2ObjectBody).body.cancel();
    } catch {
    }
  }
};

interface ChatRoomOwnerInfo {
  readonly owner: string | null;
  readonly orgId: string | null;
  readonly hostKind: string | null;
}

const chatRoomAclOwnerInfo = async (
  env: BlobGateEnv,
  userId: string,
  chatId: string
): Promise<ChatRoomOwnerInfo> => {
  if (!env.CHAT_ROOMS) return { owner: null, orgId: null, hostKind: null };
  const gated = gatedChat(chatId);
  const candidates = gated !== chatId ? [chatId, gated] : [chatId];
  for (const id of candidates) {
    try {
      const stub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${id}`));
      const res = await stub.fetch("https://chat/acl-owner", {
        headers: { [AUTH_USER_HEADER]: userId }
      });
      if (!res.ok) continue;
      const body = (await res.json()) as {
        owner?: string | null;
        orgId?: string | null;
        hostKind?: string | null;
      };
      if (body.owner || body.orgId || body.hostKind) {
        return {
          owner: body.owner ?? null,
          orgId: body.orgId ?? null,
          hostKind: body.hostKind ?? null
        };
      }
    } catch {
    }
  }
  return { owner: null, orgId: null, hostKind: null };
};

const orgCloudSessionOwner = async (
  env: BlobGateEnv,
  orgId: string | undefined,
  chatId: string
): Promise<string | null> => {
  if (!orgId || !env.ORG_CLOUD_ACCOUNTS) return null;
  const gated = gatedChat(chatId);
  try {
    const stub = env.ORG_CLOUD_ACCOUNTS.get(env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgId)));
    const owner = await stub.sessionOwner(gated);
    return owner ?? null;
  } catch {
    return null;
  }
};

const isOwnedUnsharedObject = async (
  env: BlobGateEnv,
  auth: Verified,
  chatId: string,
  object: R2Object
): Promise<boolean> => {
  const metaOwner = object.customMetadata?.ownerUserId;
  const metaOrgId = object.customMetadata?.orgId;
  const metaOrgCloud = object.customMetadata?.hostKind === "org_cloud";
  const isOrgScoped = Boolean(metaOrgId) || metaOrgCloud;

  if (isOrgScoped) {
    if (!auth.orgId) return false;
    if (metaOrgId && auth.orgId !== metaOrgId) return false;
  }

  const roomInfo = await chatRoomAclOwnerInfo(env, auth.userId, chatId);
  if (roomInfo.orgId && (!auth.orgId || auth.orgId !== roomInfo.orgId)) {
    return false;
  }
  if (roomInfo.hostKind === "org_cloud" && !auth.orgId) {
    return false;
  }

  const cloudOrgId = metaOrgId ?? roomInfo.orgId ?? (metaOrgCloud ? auth.orgId : undefined);
  if (cloudOrgId) {
    const cloudOwner = await orgCloudSessionOwner(env, cloudOrgId, chatId);
    if (cloudOwner !== null) {
      return cloudOwner === auth.userId;
    }
  }

  if (roomInfo.owner !== null) {
    return roomInfo.owner === auth.userId;
  }

  if (metaOwner !== undefined) return metaOwner === auth.userId;
  return false;
};

const isOwnedPrivateObject = async (
  env: BlobGateEnv,
  auth: Verified,
  chatId: string,
  object: R2Object
): Promise<boolean> => {
  if (object.customMetadata?.orgId || object.customMetadata?.hostKind === "org_cloud") {
    return isOwnedUnsharedObject(env, auth, chatId, object);
  }
  const roomInfo = await chatRoomAclOwnerInfo(env, auth.userId, chatId);
  if (roomInfo.orgId && (!auth.orgId || auth.orgId !== roomInfo.orgId)) {
    return false;
  }
  if (roomInfo.owner !== null && roomInfo.owner !== auth.userId) {
    return false;
  }
  if (auth.orgId) {
    const cloudOwner = await orgCloudSessionOwner(env, auth.orgId, chatId);
    if (cloudOwner !== null && cloudOwner !== auth.userId) {
      return false;
    }
  }
  return true;
};

const canWriteUnsharedChatBlob = async (
  env: BlobGateEnv,
  auth: Verified,
  chatId: string
): Promise<{ readonly allowed: boolean; readonly orgCloudOrgId?: string }> => {
  const roomInfo = await chatRoomAclOwnerInfo(env, auth.userId, chatId);
  if (roomInfo.orgId && (!auth.orgId || auth.orgId !== roomInfo.orgId)) {
    return { allowed: false };
  }
  if (roomInfo.owner !== null && roomInfo.owner !== auth.userId) {
    return { allowed: false };
  }
  const isCloudRunner = isOrgCloudDevice(auth.deviceId);
  const cloudOwner = auth.orgId ? await orgCloudSessionOwner(env, auth.orgId, chatId) : null;
  if (cloudOwner !== null && cloudOwner !== auth.userId) {
    return { allowed: false };
  }
  const orgCloudOrgId =
    auth.orgId && (isCloudRunner || roomInfo.hostKind === "org_cloud" || cloudOwner !== null)
      ? auth.orgId
      : undefined;
  return { allowed: true, ...(orgCloudOrgId ? { orgCloudOrgId } : {}) };
};

const resolveUnsharedReadableObject = async (
  env: BlobGateEnv,
  auth: Verified,
  chatId: string,
  method: "GET" | "HEAD",
  privateKey: string,
  sharedKey: string
): Promise<{ readonly object: R2ObjectBody | R2Object | null; readonly rejectedForeign?: boolean }> => {
  const fetchOne = (k: string) => (method === "GET" ? env.BLOBS.get(k) : env.BLOBS.head(k));
  const privateObj = await fetchOne(privateKey);
  if (privateObj) {
    if (await isOwnedPrivateObject(env, auth, chatId, privateObj)) {
      return { object: privateObj };
    }
    await cancelObjectBody(privateObj);
    return { object: null, rejectedForeign: true };
  }
  const sharedObj = await fetchOne(sharedKey);
  if (!sharedObj) return { object: null };
  if (await isOwnedUnsharedObject(env, auth, chatId, sharedObj)) {
    return { object: sharedObj };
  }
  await cancelObjectBody(sharedObj);
  return { object: null, rejectedForeign: true };
};

export const handleAttachmentBlob = async (
  request: Request,
  env: BlobGateEnv,
  auth: Verified,
  chatId: string,
  uploadId: string
): Promise<Response> => {
  const gate = await resolveBlobGate(env, auth, chatId);
  if (gate.refused) return gate.refused;
  const shared = gate.shared;
  const privateKey = attachmentKey(auth.userId, chatId, uploadId);
  const sharedKey = sharedAttachmentKey(chatId, uploadId);
  const key = shared ? sharedKey : privateKey;
  const legacyKey = shared ? attachmentKey(shared.ownerUserId, chatId, uploadId) : undefined;

  switch (request.method) {
    case "PUT": {
      let unsharedOrgCloudOrgId: string | undefined;
      if (shared) {
        if (!canWriteSharedBlob(shared, env, auth)) {
          return json({ error: "forbidden", message: "Read-only access to shared session." }, 403);
        }
      } else {
        const writeCheck = await canWriteUnsharedChatBlob(env, auth, chatId);
        if (!writeCheck.allowed) {
          return json({ error: "forbidden", message: "Not authorized to write blobs for this session." }, 403);
        }
        unsharedOrgCloudOrgId = writeCheck.orgCloudOrgId;
      }
      const declared = request.headers.get("content-length");
      if (declared === null) return json({ error: "length_required" }, 411);
      const length = Number(declared);
      if (!Number.isSafeInteger(length) || length < 0) return json({ error: "bad_length" }, 400);
      if (length > MAX_ATTACHMENT_BYTES) return json({ error: "too_large" }, 413);
      const sha256 = request.headers.get(SHA256_HEADER)?.toLowerCase();
      if (sha256 !== undefined && !SHA256_RE.test(sha256)) return json({ error: "bad_checksum" }, 400);
      const quota = quotaOf(env);
      const prefixes =
        shared && auth.userId !== "chat"
          ? [`attachments/${auth.userId}/`, `attachments/chat/${chatId}/`]
          : [`attachments/${auth.userId}/`];
      const used = await usageOf(env.BLOBS, prefixes, key, quota.objects);
      if (used.objects + 1 > quota.objects || used.bytes + length > quota.bytes) {
        return json(
          {
            error: "quota_exceeded",
            message: "Too many files are waiting for Cloud machines to collect them.",
            usedBytes: used.bytes,
            usedObjects: used.objects,
            limitBytes: quota.bytes,
            limitObjects: quota.objects
          },
          507
        );
      }
      const putMeta = shared
        ? {
            ownerUserId: shared.ownerUserId,
            orgId: shared.orgId,
            ...(shared.hostKind === "org_cloud" ? { hostKind: "org_cloud" } : {})
          }
        : unsharedOrgCloudOrgId
          ? { ownerUserId: auth.userId, orgId: unsharedOrgCloudOrgId, hostKind: "org_cloud" }
          : undefined;
      try {
        await env.BLOBS.put(key, request.body ?? new Uint8Array(), {
          ...(sha256 ? { sha256 } : {}),
          httpMetadata: { contentType: "application/octet-stream" },
          ...(putMeta ? { customMetadata: putMeta } : {})
        });
      } catch (e) {
        console.warn("attachment store failed", String(e));
        return json({ error: "store_failed" }, 503);
      }
      return json({ ok: true, bytes: length });
    }
    case "GET":
    case "HEAD": {
      const object = shared
        ? await readWithFallback(env.BLOBS, request.method, key, legacyKey)
        : (await resolveUnsharedReadableObject(env, auth, chatId, request.method, privateKey, sharedKey)).object;
      if (!object) return json({ error: "not_found" }, 404);
      const headers = new Headers({
        "content-type": "application/octet-stream",
        "content-length": String(object.size),
        "cache-control": "private, no-store",
        "x-content-type-options": "nosniff"
      });
      const sum = object.checksums.sha256;
      if (sum) headers.set(SHA256_HEADER, hex(sum));
      const body = request.method === "GET" && "body" in object ? (object as R2ObjectBody).body : null;
      return new Response(body, { headers });
    }
    case "DELETE": {
      if (shared) {
        if (shared.role !== "owner") {
          return json({ error: "forbidden", message: "Only the session owner can delete shared attachments." }, 403);
        }
        await env.BLOBS.delete(legacyKey && legacyKey !== key ? [key, legacyKey] : key);
        return json({ ok: true });
      }
      const privateObj = await env.BLOBS.head(privateKey);
      const sharedObj = await env.BLOBS.head(sharedKey);
      const keysToDelete: string[] = [];
      let rejectedForeign = false;
      if (privateObj) {
        if (await isOwnedPrivateObject(env, auth, chatId, privateObj)) {
          keysToDelete.push(privateKey);
        } else {
          rejectedForeign = true;
        }
      }
      if (sharedObj) {
        if (await isOwnedUnsharedObject(env, auth, chatId, sharedObj)) {
          keysToDelete.push(sharedKey);
        } else if (keysToDelete.length === 0) {
          rejectedForeign = true;
        }
      }
      if (keysToDelete.length > 0) {
        await env.BLOBS.delete(keysToDelete);
      }
      if (rejectedForeign) return json({ error: "not_found" }, 404);
      return json({ ok: true });
    }
    default:
      return json({ error: "method_not_allowed" }, 405);
  }
};

const BLOB_REV_RE = /^[1-9][0-9]{0,19}$/;
const MAX_TOOL_BLOB_CAS_ATTEMPTS = 4;
const TOOL_BLOB_FRAME_PREFIX = "ZERON-BLOB-V1\n";
const TEXT_ENCODER = new TextEncoder();

const frameRevisionedBlob = (rev: string, payload: Uint8Array): Uint8Array => {
  const header = TEXT_ENCODER.encode(`${TOOL_BLOB_FRAME_PREFIX}rev:${rev}\n\n`);
  const framed = new Uint8Array(header.byteLength + payload.byteLength);
  framed.set(header, 0);
  framed.set(payload, header.byteLength);
  return framed;
};

const unwrapRevisionedBlob = (raw: Uint8Array): Uint8Array => {
  const prefix = TEXT_ENCODER.encode(TOOL_BLOB_FRAME_PREFIX);
  if (raw.byteLength < prefix.byteLength) return raw;
  for (let i = 0; i < prefix.byteLength; i++) {
    if (raw[i] !== prefix[i]) return raw;
  }
  for (let i = prefix.byteLength; i + 1 < raw.byteLength; i++) {
    if (raw[i] === 0x0a && raw[i + 1] === 0x0a) {
      return raw.subarray(i + 2);
    }
  }
  return raw;
};

export const handleToolSidecarBlob = async (
  request: Request,
  env: BlobGateEnv,
  auth: Verified,
  chatId: string,
  partId: string,
  maxBytes: number
): Promise<Response> => {
  const gate = await resolveBlobGate(env, auth, chatId);
  if (gate.refused) return gate.refused;
  const shared = gate.shared;
  const privateKey = sidecarKey(auth.userId, chatId, partId);
  const sharedKey = sharedSidecarKey(chatId, partId);
  const key = shared ? sharedKey : privateKey;
  const legacyKey = shared ? sidecarKey(shared.ownerUserId, chatId, partId) : undefined;

  if (request.method === "PUT") {
    let unsharedOrgCloudOrgId: string | undefined;
    if (shared) {
      if (!canWriteSharedBlob(shared, env, auth)) {
        return json({ error: "forbidden", message: "Read-only access to shared session." }, 403);
      }
    } else {
      const writeCheck = await canWriteUnsharedChatBlob(env, auth, chatId);
      if (!writeCheck.allowed) {
        return json({ error: "forbidden", message: "Not authorized to write blobs for this session." }, 403);
      }
      unsharedOrgCloudOrgId = writeCheck.orgCloudOrgId;
    }
    const revHeader = request.headers.get("x-zeron-blob-rev");
    let incomingRev: bigint | undefined;
    if (revHeader !== null) {
      if (!BLOB_REV_RE.test(revHeader)) {
        return json({ error: "bad blob revision" }, 400);
      }
      incomingRev = BigInt(revHeader);
    }
    const bodyBytes = await readCapped(request, maxBytes);
    if (!bodyBytes) return json({ error: "too_large" }, 413);
    const contentType = request.headers.get("content-type") ?? "text/plain; charset=utf-8";
    const storedBody = incomingRev !== undefined ? frameRevisionedBlob(incomingRev.toString(), bodyBytes) : bodyBytes;
    const casMetadata =
      incomingRev !== undefined
        ? { rev: incomingRev.toString(), framed: "1", payloadBytes: String(bodyBytes.byteLength) }
        : undefined;
    const ownershipMetadata = shared
      ? {
          ownerUserId: shared.ownerUserId,
          orgId: shared.orgId,
          ...(shared.hostKind === "org_cloud" ? { hostKind: "org_cloud" } : {})
        }
      : unsharedOrgCloudOrgId
        ? { ownerUserId: auth.userId, orgId: unsharedOrgCloudOrgId, hostKind: "org_cloud" }
        : undefined;
    const customMetadata =
      ownershipMetadata || casMetadata
        ? {
            ...(casMetadata ?? {}),
            ...(ownershipMetadata ?? {})
          }
        : undefined;
    for (let attempt = 0; attempt < MAX_TOOL_BLOB_CAS_ATTEMPTS; attempt++) {
      const existing = await env.BLOBS.head(key);
      const existingRevRaw = existing?.customMetadata?.rev;
      const existingRev = existingRevRaw && BLOB_REV_RE.test(existingRevRaw) ? BigInt(existingRevRaw) : undefined;
      if (existingRev !== undefined && (incomingRev === undefined || incomingRev <= existingRev)) {
        return json({ ok: false, stale: true, currentRev: existingRevRaw }, 409);
      }
      const onlyIf: R2Conditional = existing ? { etagMatches: existing.etag } : { etagDoesNotMatch: "*" };
      const stored = await env.BLOBS.put(key, storedBody, {
        httpMetadata: { contentType },
        ...(customMetadata ? { customMetadata } : {}),
        onlyIf
      });
      if (stored !== null) {
        return json({ ok: true, bytes: bodyBytes.byteLength, ...(casMetadata ? { rev: casMetadata.rev } : {}) });
      }
    }
    return json({ error: "concurrent_conflict", retryable: true }, 503);
  }
  if (request.method === "GET" || request.method === "HEAD") {
    const object = shared
      ? await readWithFallback(env.BLOBS, request.method, key, legacyKey)
      : (await resolveUnsharedReadableObject(env, auth, chatId, request.method, privateKey, sharedKey)).object;
    if (!object) return json({ error: "not_found" }, 404);
    const headers = new Headers();
    object.writeHttpMetadata(headers);
    headers.set("etag", object.httpEtag);
    headers.set("cache-control", "private, max-age=300");
    const isFramed = object.customMetadata?.framed === "1";
    if (request.method === "HEAD") {
      if (isFramed && object.customMetadata?.payloadBytes && /^[0-9]+$/.test(object.customMetadata.payloadBytes)) {
        headers.set("content-length", object.customMetadata.payloadBytes);
      } else {
        headers.set("content-length", String(object.size));
      }
      return new Response(null, { headers });
    }
    if (isFramed) {
      const raw = new Uint8Array(await (object as R2ObjectBody).arrayBuffer());
      const payload = unwrapRevisionedBlob(raw);
      headers.set("content-length", String(payload.byteLength));
      return new Response(payload, { headers });
    }
    const body = "body" in object ? (object as R2ObjectBody).body : null;
    return new Response(body, { headers });
  }
  if (request.method === "DELETE") {
    if (shared && shared.role !== "owner") {
      return json({ error: "forbidden", message: "Only the session owner can delete shared blobs." }, 403);
    }
    if (!shared) {
      const privateObj = await env.BLOBS.head(privateKey);
      if (privateObj && !(await isOwnedPrivateObject(env, auth, chatId, privateObj))) {
        return json({ error: "not_found" }, 404);
      }
      if (!privateObj) {
        const sharedObj = await env.BLOBS.head(sharedKey);
        if (sharedObj && !(await isOwnedUnsharedObject(env, auth, chatId, sharedObj))) {
          return json({ error: "not_found" }, 404);
        }
      }
    }
  }
  return json({ error: "method_not_allowed" }, 405);
};
