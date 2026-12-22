import type { Verified } from "./auth";
import { isOrgCloudDevice } from "./cloud/policy";
import type { Env } from "./env";
import { deviceParam, forward } from "./forward";
import { json, jsonError, readJsonBody } from "./http";
import {
  ID_RE as CATALOG_ID_RE,
  VERSION_RE as CATALOG_VERSION_RE,
  catalogKindFromFormat,
  decodeStandardBase64,
  decodeUtf8Json,
  isOrgCatalogKind,
  orgCatalogR2Key,
  parseOrgSigningKey,
  verifyCatalogPackage,
  verifyOrgKeyProof,
  type OrgCatalogItem,
  type OrgCatalogKind
} from "./org-catalog";
import {
  callUserDirectory,
  verifyOrgAccess,
  verifyOrgMemberAccess,
  type OrgAccessResult,
  type OrgMemberAccessResult
} from "./org-access";
import { orgRoomName } from "./org-policies";
import { featureDisabledResponse, orgFeatures } from "./org-features";
import { readCapped } from "./read-capped";
import { runnerChatGate } from "./runner-access";
import { stepUpHash, stepUpRequired } from "./step-up";

export {
  verifyOrgAccess,
  verifyOrgMemberAccess,
  type OrgAccessResult,
  type OrgMemberAccessResult
};

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const USER_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const MAX_SIGNING_KEY_BODY_BYTES = 8 * 1024;
const MAX_CATALOG_BODY_BYTES = 10 * 1024 * 1024;

const safeDecode = (segment: string): string | undefined => {
  try {
    return decodeURIComponent(segment);
  } catch {
    return undefined;
  }
};

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const parseCatalogTarget = (
  rawKind: string | undefined,
  rawId: string | undefined,
  rawVersion: string | undefined
): { readonly kind: OrgCatalogKind; readonly id: string; readonly version: string } | undefined => {
  const kind = rawKind ? safeDecode(rawKind) : undefined;
  const id = rawId ? safeDecode(rawId) : undefined;
  const version = rawVersion ? safeDecode(rawVersion) : undefined;
  if (!isOrgCatalogKind(kind) || !id || !CATALOG_ID_RE.test(id) || !version || !CATALOG_VERSION_RE.test(version)) {
    return undefined;
  }
  return { kind, id, version };
};

const peekManifestIds = (rawBytes: Uint8Array): { id?: string; version?: string } => {
  try {
    const parsed = decodeUtf8Json(rawBytes);
    if (!isPlainObject(parsed) || !isPlainObject(parsed.manifest)) return {};
    return {
      ...(typeof parsed.manifest.id === "string" ? { id: parsed.manifest.id } : {}),
      ...(typeof parsed.manifest.version === "string" ? { version: parsed.manifest.version } : {})
    };
  } catch {
    return {};
  }
};

export const handleOrgRoute = async (
  request: Request,
  env: Env,
  auth: Verified,
  url: URL
): Promise<Response | undefined> => {
  const parts = url.pathname.split("/").filter(Boolean);
  if (parts[0] !== "org") return undefined;
  const orgId = parts[1];
  if (!orgId || !ID_RE.test(orgId)) return json({ error: "not_found" }, 404);
  if (parts[2] === "device") return undefined;

  if (!env.ORG_ROOMS) return json({ error: "unavailable" }, 503);

  const forwardOrg = (
    targetRequest: Request,
    path: string,
    search: string,
    isOrgAdmin: boolean
  ): Promise<Response> =>
    forward(env.ORG_ROOMS, orgRoomName(orgId), targetRequest, auth, path, search, undefined, undefined, undefined, {
      orgId,
      isOrgAdmin,
      orgFeatures: orgFeatures(env, { userId: auth.userId, orgId })
    });

  if (parts.length === 3 && parts[2] === "ws") {
    if (auth.kind === "runner") return json({ error: "forbidden" }, 403);
    if (auth.orgId !== orgId) return json({ error: "forbidden" }, 403);
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
      return json({ error: "expected websocket" }, 426);
    }
    const access = await verifyOrgAccess(env, auth, orgId, false);
    if (access.denied) return access.denied;
    return forwardOrg(
      request,
      "/ws",
      `?orgId=${encodeURIComponent(orgId)}${deviceParam(url)}`,
      access.isAdmin
    );
  }

  if (parts.length === 3 && parts[2] === "policies") {
    if (request.method === "GET") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/policies", "", access.isAdmin);
    }
    if (request.method === "PATCH") {
      const access = await verifyOrgAccess(env, auth, orgId, true);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/policies", "", access.isAdmin);
    }
  }

  if (parts[2] === "shares") {
    if (parts.length === 3 && request.method === "GET") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/shares", "", access.isAdmin);
    }

    if (parts.length === 4 && parts[3] === "children" && request.method === "POST") {
      if (auth.kind === "runner" && auth.orgId !== orgId) {
        return json({ error: "forbidden" }, 403);
      }
      const access = await verifyOrgAccess(env, auth, orgId, false, true);
      if (access.denied) return access.denied;
      if (auth.kind === "runner") {
        const rawText = await request.text();
        let parsed: Record<string, unknown> | null = null;
        try {
          parsed = JSON.parse(rawText) as Record<string, unknown>;
        } catch {
          return json({ error: "invalid" }, 400);
        }
        const parentChatId = typeof parsed?.parentChatId === "string" ? parsed.parentChatId : "";
        if (!ID_RE.test(parentChatId)) return json({ error: "invalid" }, 400);
        const admission = await runnerChatGate(env, auth, parentChatId);
        if (admission.refused) return admission.refused;
        const cloned = new Request(request.url, {
          method: request.method,
          headers: request.headers,
          body: rawText
        });
        return forwardOrg(cloned, "/shares/children", "", access.isAdmin);
      }
      return forwardOrg(request, "/shares/children", "", access.isAdmin);
    }

    if (
      parts.length === 5 &&
      parts[3] === "children" &&
      parts[4] &&
      ID_RE.test(parts[4]) &&
      request.method === "DELETE"
    ) {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/shares/children/${parts[4]}`, url.search, access.isAdmin);
    }

    const chatId = parts[3];
    if (parts.length === 4 && chatId && chatId !== "children" && ID_RE.test(chatId)) {
      if (request.method === "GET" || request.method === "PUT" || request.method === "DELETE") {
        const access = await verifyOrgAccess(env, auth, orgId, false);
        if (access.denied) return access.denied;
        return forwardOrg(
          request,
          `/shares/${chatId}`,
          request.method === "DELETE" ? url.search : "",
          access.isAdmin
        );
      }
    }

    if (parts.length === 5 && chatId && ID_RE.test(chatId) && parts[4] === "members" && request.method === "POST") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/shares/${chatId}/members`, "", access.isAdmin);
    }

    const memberUserId = parts[5];
    if (
      parts.length === 6 &&
      chatId &&
      ID_RE.test(chatId) &&
      parts[4] === "members" &&
      memberUserId &&
      USER_ID_RE.test(memberUserId) &&
      request.method === "DELETE"
    ) {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/shares/${chatId}/members/${memberUserId}`, "", access.isAdmin);
    }

    if (
      parts.length === 5 &&
      chatId &&
      ID_RE.test(chatId) &&
      parts[4] === "pending-decision" &&
      request.method === "POST"
    ) {
      if (auth.kind === "runner") {
        if (auth.orgId !== orgId) return json({ error: "forbidden" }, 403);
        const admission = await runnerChatGate(env, auth, chatId);
        if (admission.refused) return admission.refused;
      }
      const access = await verifyOrgAccess(env, auth, orgId, false, true);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/shares/${chatId}/pending-decision`, "", access.isAdmin);
    }

    const decisionId = parts[5];
    if (
      parts.length === 6 &&
      chatId &&
      ID_RE.test(chatId) &&
      parts[4] === "pending-decision" &&
      decisionId &&
      USER_ID_RE.test(decisionId) &&
      request.method === "DELETE"
    ) {
      if (auth.kind === "runner") {
        if (auth.orgId !== orgId) return json({ error: "forbidden" }, 403);
        const admission = await runnerChatGate(env, auth, chatId);
        if (admission.refused) return admission.refused;
      }
      const access = await verifyOrgAccess(env, auth, orgId, false, true);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/shares/${chatId}/pending-decision/${decisionId}`, "", access.isAdmin);
    }
  }

  if (parts[2] === "notifications") {
    if (parts.length === 3 && request.method === "GET") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/notifications", url.search, access.isAdmin);
    }
    if (parts.length === 4 && parts[3] === "read-all" && request.method === "POST") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/notifications/read-all", "", access.isAdmin);
    }
    const notifId = parts[3];
    if (parts.length === 5 && notifId && ID_RE.test(notifId) && parts[4] === "read" && request.method === "POST") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/notifications/${notifId}/read`, "", access.isAdmin);
    }
  }

  if (parts[2] === "visits") {
    if (parts.length === 3 && request.method === "GET") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/visits", "", access.isAdmin);
    }
    const visitChatId = parts[3];
    if (parts.length === 4 && visitChatId && ID_RE.test(visitChatId) && request.method === "PUT") {
      const access = await verifyOrgAccess(env, auth, orgId, false);
      if (access.denied) return access.denied;
      return forwardOrg(request, `/visits/${visitChatId}`, "", access.isAdmin);
    }
  }

  if (parts[2] === "signing-keys") {
    if (parts.length === 3 && request.method === "GET") {
      if (auth.kind === "runner" && (!isOrgCloudDevice(auth.deviceId) || auth.orgId !== orgId)) {
        return json({ error: "forbidden" }, 403);
      }
      const access = await verifyOrgMemberAccess(env, auth, orgId, false, true);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/signing-keys", "", access.isAdmin);
    }

    if (parts.length === 3 && request.method === "POST") {
      const access = await verifyOrgMemberAccess(env, auth, orgId, true, false);
      if (access.denied) return access.denied;
      if (!orgFeatures(env, { userId: auth.userId, orgId }).orgCatalog) {
        return featureDisabledResponse("orgCatalog");
      }
      if (!env.USER_DIRECTORY) {
        return jsonError(503, "unavailable", "The user directory isn't set up on this server.");
      }
      const body = await readJsonBody(request, MAX_SIGNING_KEY_BODY_BYTES);
      if (!isPlainObject(body)) {
        return jsonError(400, "invalid_key", "Expected JSON body with signing key.");
      }
      const key = parseOrgSigningKey(body.key);
      if (!key) {
        return jsonError(
          400,
          "invalid_key",
          "The key must be a 32-byte Ed25519 public key, base64url without padding."
        );
      }
      if (body.label !== undefined && typeof body.label !== "string") {
        return jsonError(400, "invalid", "Label must be a string.");
      }
      const label = typeof body.label === "string" ? body.label.trim() : "";
      if (label.length > 128) {
        return jsonError(400, "invalid", "Label must be at most 128 characters.");
      }
      if (typeof body.proof !== "string" || !(await verifyOrgKeyProof(orgId, key, body.proof))) {
        return jsonError(400, "invalid_proof", "The proof isn't this key's signature for this organization.");
      }
      const hash = await stepUpHash(body.stepUp);
      const hasTicket = await callUserDirectory(env, (d) => d.hasStepUp(auth.userId, hash), { safeToRetry: true });
      if (!hasTicket) {
        return stepUpRequired();
      }
      const forwardReq = new Request(request.url, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ key, label })
      });
      const res = await forwardOrg(forwardReq, "/signing-keys", "", access.isAdmin);
      if (res.status === 201) {
        await callUserDirectory(env, (d) => d.useStepUp(auth.userId, hash), { safeToRetry: false }).catch(
          () => undefined
        );
      }
      return res;
    }

    if (parts.length === 4 && request.method === "DELETE") {
      const access = await verifyOrgMemberAccess(env, auth, orgId, true, false);
      if (access.denied) return access.denied;
      const rawKey = safeDecode(parts[3]!);
      if (!rawKey) return jsonError(404, "unknown_key", "No such signing key in this organization.");
      return forwardOrg(request, `/signing-keys/${encodeURIComponent(rawKey)}`, "", access.isAdmin);
    }
  }

  if (parts[2] === "catalog") {
    if (parts.length === 3 && request.method === "GET") {
      if (auth.kind === "runner" && (!isOrgCloudDevice(auth.deviceId) || auth.orgId !== orgId)) {
        return json({ error: "forbidden" }, 403);
      }
      const access = await verifyOrgMemberAccess(env, auth, orgId, false, true);
      if (access.denied) return access.denied;
      return forwardOrg(request, "/catalog", url.search, access.isAdmin);
    }

    if (parts.length === 3 && request.method === "POST") {
      const access = await verifyOrgMemberAccess(env, auth, orgId, true, false);
      if (access.denied) return access.denied;
      if (!orgFeatures(env, { userId: auth.userId, orgId }).orgCatalog) {
        return featureDisabledResponse("orgCatalog");
      }
      if (!env.BLOBS) return jsonError(503, "unavailable", "Catalog storage isn't set up on this server.");

      const bodyBytes = await readCapped(request, MAX_CATALOG_BODY_BYTES);
      if (!bodyBytes) {
        return jsonError(413, "too_large", "Catalog package exceeds 10 MB limit.");
      }

      let parsed: unknown;
      try {
        parsed = decodeUtf8Json(bodyBytes);
      } catch {
        return jsonError(400, "invalid_package", "Catalog publish body must be valid UTF-8 JSON.");
      }
      if (!isPlainObject(parsed)) {
        return jsonError(400, "invalid_package", "Catalog publish body must be a JSON object.");
      }

      let kind: unknown;
      let id: unknown;
      let version: unknown;
      let nameOverride: string | undefined;
      let descriptionOverride: string | undefined;
      let recommended = false;
      let autoLoadCloud = false;
      let expectedSha256: string | undefined;
      let rawBytes: Uint8Array;

      if (
        parsed.artifactBase64 === undefined &&
        parsed.packageBase64 === undefined &&
        typeof parsed.format === "string" &&
        isPlainObject(parsed.manifest) &&
        isPlainObject(parsed.files)
      ) {
        rawBytes = bodyBytes;
        kind = url.searchParams.get("kind") ?? catalogKindFromFormat(parsed.format);
        id = url.searchParams.get("id") ?? (typeof parsed.manifest.id === "string" ? parsed.manifest.id : "");
        version =
          url.searchParams.get("version") ??
          (typeof parsed.manifest.version === "string" ? parsed.manifest.version : "");
        const recParam = url.searchParams.get("recommended");
        recommended = recParam === "1" || recParam === "true";
        const autoParam = url.searchParams.get("autoLoadCloud");
        autoLoadCloud = autoParam === "1" || autoParam === "true";
        nameOverride = url.searchParams.get("name") ?? undefined;
        descriptionOverride = url.searchParams.get("description") ?? undefined;
        expectedSha256 = url.searchParams.get("sha256") ?? undefined;
      } else {
        kind = parsed.kind;
        if (!isOrgCatalogKind(kind)) {
          return jsonError(400, "invalid", "Invalid catalog kind.");
        }
        const encodedArtifact = parsed.artifactBase64 ?? parsed.packageBase64;
        const decoded = decodeStandardBase64(encodedArtifact);
        if (!decoded || decoded.byteLength === 0) {
          return jsonError(400, "invalid_package", "artifactBase64 must be non-empty valid base64.");
        }
        rawBytes = decoded;

        if (parsed.recommended !== undefined) {
          if (typeof parsed.recommended !== "boolean") {
            return jsonError(400, "invalid", "recommended must be a boolean.");
          }
          recommended = parsed.recommended;
        }
        if (parsed.autoLoadCloud !== undefined) {
          if (typeof parsed.autoLoadCloud !== "boolean") {
            return jsonError(400, "invalid", "autoLoadCloud must be a boolean.");
          }
          autoLoadCloud = parsed.autoLoadCloud;
        }
        if (parsed.name !== undefined) {
          if (typeof parsed.name !== "string" || parsed.name.trim().length > 256) {
            return jsonError(400, "invalid", "name must be a string up to 256 characters.");
          }
          nameOverride = parsed.name;
        }
        if (parsed.description !== undefined) {
          if (typeof parsed.description !== "string" || parsed.description.length > 2048) {
            return jsonError(400, "invalid", "description must be a string up to 2048 characters.");
          }
          descriptionOverride = parsed.description;
        }
        if (parsed.sha256 !== undefined) {
          if (typeof parsed.sha256 !== "string") {
            return jsonError(400, "invalid", "sha256 must be a string.");
          }
          expectedSha256 = parsed.sha256;
        }

        const peeked = peekManifestIds(rawBytes);
        if (parsed.id !== undefined) {
          if (typeof parsed.id !== "string") return jsonError(400, "invalid", "id must be a string.");
          id = parsed.id;
        } else {
          id = peeked.id ?? "";
        }
        if (parsed.version !== undefined) {
          if (typeof parsed.version !== "string") return jsonError(400, "invalid", "version must be a string.");
          version = parsed.version;
        } else {
          version = peeked.version ?? "";
        }
      }

      if (!isOrgCatalogKind(kind)) {
        return jsonError(400, "invalid", "Invalid catalog kind.");
      }
      if (typeof id !== "string" || !CATALOG_ID_RE.test(id)) {
        return jsonError(400, "invalid_package", "Invalid catalog item id.");
      }
      if (typeof version !== "string" || !CATALOG_VERSION_RE.test(version)) {
        return jsonError(400, "invalid_package", "Invalid or missing catalog item version.");
      }

      const verified = await verifyCatalogPackage({
        kind,
        id,
        version,
        rawBytes,
        ...(expectedSha256 !== undefined ? { expectedSha256 } : {})
      });
      if (!verified.ok) {
        return jsonError(verified.error === "too_large" ? 413 : 400, verified.error, verified.message);
      }

      const signerCheck = await forwardOrg(
        new Request(request.url, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ signingKey: verified.signingKey })
        }),
        "/catalog/check-signer",
        "",
        access.isAdmin
      );
      if (!signerCheck.ok) return signerCheck;
      await signerCheck.body?.cancel();

      const r2Key = orgCatalogR2Key(orgId, verified.kind, verified.id, verified.version);
      await env.BLOBS.put(r2Key, rawBytes, {
        sha256: verified.sha256,
        httpMetadata: { contentType: "application/json" },
        customMetadata: {
          orgId,
          kind: verified.kind,
          id: verified.id,
          version: verified.version,
          signingKey: verified.signingKey
        }
      });

      const finalName =
        nameOverride !== undefined && nameOverride.trim().length > 0 ? nameOverride.trim() : verified.name;
      const finalDescription =
        descriptionOverride !== undefined ? descriptionOverride.trim() : verified.description;

      const publishRes = await forwardOrg(
        new Request(request.url, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({
            kind: verified.kind,
            id: verified.id,
            version: verified.version,
            name: finalName,
            description: finalDescription,
            sha256: verified.sha256,
            r2Key,
            signingKey: verified.signingKey,
            signature: verified.signature,
            payloadPrefix: verified.payloadPrefix,
            recommended,
            autoLoadCloud
          })
        }),
        "/catalog",
        "",
        access.isAdmin
      );
      if (!publishRes.ok) {
        await env.BLOBS.delete(r2Key).catch(() => undefined);
      }
      return publishRes;
    }

    if (parts.length === 6) {
      const target = parseCatalogTarget(parts[3], parts[4], parts[5]);
      if (!target) return json({ error: "not_found" }, 404);
      const doPath = `/catalog/${target.kind}/${encodeURIComponent(target.id)}/${encodeURIComponent(target.version)}`;

      if (request.method === "PATCH") {
        const access = await verifyOrgMemberAccess(env, auth, orgId, true, false);
        if (access.denied) return access.denied;
        return forwardOrg(request, doPath, "", access.isAdmin);
      }

      if (request.method === "DELETE") {
        const access = await verifyOrgMemberAccess(env, auth, orgId, true, false);
        if (access.denied) return access.denied;
        const res = await forwardOrg(request, doPath, "", access.isAdmin);
        if (!res.ok) return res;
        const body = (await res.json()) as { deleted?: boolean; r2Key?: string };
        if (env.BLOBS && typeof body.r2Key === "string" && body.r2Key.length > 0) {
          await env.BLOBS.delete(body.r2Key).catch((e: unknown) =>
            console.warn("org-catalog: R2 delete failed", body.r2Key, String(e))
          );
        }
        return json({ deleted: Boolean(body.deleted), r2Key: body.r2Key });
      }
    }

    if (parts.length === 7 && parts[6] === "artifact" && request.method === "GET") {
      if (auth.kind === "runner" && (!isOrgCloudDevice(auth.deviceId) || auth.orgId !== orgId)) {
        return json({ error: "forbidden" }, 403);
      }
      const access = await verifyOrgMemberAccess(env, auth, orgId, false, true);
      if (access.denied) return access.denied;
      const target = parseCatalogTarget(parts[3], parts[4], parts[5]);
      if (!target) return json({ error: "not_found" }, 404);
      const doPath = `/catalog/${target.kind}/${encodeURIComponent(target.id)}/${encodeURIComponent(target.version)}`;
      const metaRes = await forwardOrg(
        new Request(request.url, { method: "GET", headers: request.headers }),
        doPath,
        "",
        access.isAdmin
      );
      if (!metaRes.ok) return metaRes;
      const { item } = (await metaRes.json()) as { item: OrgCatalogItem };
      if (item.signerRevoked || !item.orgVerified) {
        return jsonError(
          403,
          "revoked_signing_key",
          "The signing key for this catalog item is revoked or untrusted."
        );
      }
      if (!env.BLOBS) {
        return jsonError(503, "unavailable", "Catalog storage isn't set up on this server.");
      }
      const object = await env.BLOBS.get(item.r2Key);
      if (!object) {
        return jsonError(404, "not_found", "Catalog artifact not found in storage.");
      }
      const headers = new Headers({
        "content-type": object.httpMetadata?.contentType ?? "application/json",
        "content-length": String(object.size),
        "cache-control": "no-store",
        "x-content-type-options": "nosniff",
        "x-zeron-sha256": item.sha256,
        "x-zeron-signing-key": item.signingKey,
        "x-zeron-signature": item.signature
      });
      return new Response(object.body, { status: 200, headers });
    }
  }

  return undefined;
};
