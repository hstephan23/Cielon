import type { Verified } from "./auth";
import {
  AUTH_ORG_ADMIN_HEADER,
  AUTH_ORG_HEADER,
  AUTH_USER_HEADER,
  CALLER_DEVICE_HEADER,
  ORG_FEATURES_HEADER,
  PEER_GRANT_HEADER,
  PREVIEW_CHAT_ID_HEADER,
  ROOM_KIND_HEADER,
  RUNNER_ACCOUNT_HEADER,
  RUNNER_DEVICE_HEADER,
  RUNNER_EPOCH_HEADER,
  USER_ID_HEADER,
  type Env
} from "./env";
import { fetchDurableObject } from "./forward";
import { json } from "./http";
import { callOrgRoom } from "./org-room";
import { PREVIEW_PUBLISHER_HEADER, PREVIEW_SIGN_IN_HEADER } from "./preview-room";
import { runnerChatGate } from "./runner-access";

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

const sha256Hex = async (input: string): Promise<string> => {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(input));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
};

const stripPreviewInternalHeaders = (headers: Headers): void => {
  headers.delete(AUTH_USER_HEADER);
  headers.delete(USER_ID_HEADER);
  headers.delete(AUTH_ORG_HEADER);
  headers.delete(AUTH_ORG_ADMIN_HEADER);
  headers.delete(ROOM_KIND_HEADER);
  headers.delete(PEER_GRANT_HEADER);
  headers.delete(PREVIEW_PUBLISHER_HEADER);
  headers.delete(PREVIEW_SIGN_IN_HEADER);
  headers.delete(PREVIEW_CHAT_ID_HEADER);
  headers.delete(RUNNER_DEVICE_HEADER);
  headers.delete(RUNNER_ACCOUNT_HEADER);
  headers.delete(RUNNER_EPOCH_HEADER);
  headers.delete(CALLER_DEVICE_HEADER);
  headers.delete(ORG_FEATURES_HEADER);
};

export async function previewRoute(
  request: Request,
  env: Pick<Env, "PREVIEW_ROOMS" | "ORG_ROOMS" | "REGISTRY_ROOMS">,
  auth: Verified
): Promise<Response | undefined> {
  const url = new URL(request.url);
  const parts = url.pathname.split("/").filter(Boolean);
  if (parts[0] !== "preview") return;

  if (parts.length === 4 && parts[1] === "chat" && ID_RE.test(parts[2]!) && parts[3] === "ws") {
    if (request.method !== "GET") return new Response("Not Found", { status: 404 });
    const chatId = parts[2]!;
    if (!auth.orgId || !env.ORG_ROOMS) {
      return json({ error: "forbidden" }, 403);
    }
    if (auth.kind === "runner") {
      const admission = await runnerChatGate(env, auth, chatId);
      if (admission.refused) return admission.refused;
    }
    const detail = await callOrgRoom(
      env,
      auth.orgId,
      (room) => room.resolveChatAccessDetail(chatId, auth.userId),
      { safeToRetry: true }
    );
    if (detail.revoked) return json({ error: "membership_revoked" }, 403);
    if (!detail.access || detail.access.frozen || (detail.access.archived && detail.access.role !== "owner")) {
      return json(
        { error: detail.access?.frozen || detail.access?.archived ? "session_frozen" : "forbidden" },
        403
      );
    }
    if (detail.access.hostKind === "local" && detail.access.role !== "owner") {
      return json({ error: "forbidden" }, 403);
    }
    const requestedRole = url.searchParams.get("role");
    if (requestedRole === "publisher" && detail.access.role !== "owner") {
      return json({ error: "forbidden", message: "Only the session owner may publish previews." }, 403);
    }
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
      return new Response("Expected WebSocket", { status: 426 });
    }
    const isPublisher = requestedRole === "publisher" && detail.access.role === "owner";
    const runner = auth.kind === "runner";
    const explicitDevice = runner ? (auth.deviceId ?? "") : url.searchParams.get("device");
    let device: string;
    if (isPublisher) {
      if (explicitDevice !== null) {
        if (!ID_RE.test(explicitDevice)) return new Response("Invalid device", { status: 400 });
        device = explicitDevice;
      } else {
        const safeUser = auth.userId.replace(/[^A-Za-z0-9_-]/g, "_").slice(0, 64) || "peer";
        device = `${safeUser}_${crypto.randomUUID().slice(0, 8)}`;
      }
    } else {
      if (explicitDevice !== null && !ID_RE.test(explicitDevice)) {
        return new Response("Invalid device", { status: 400 });
      }
      // Namespace non-publisher viewer identities per authenticated user so a viewer
      // can never collide with the publisher's or another user's device ID.
      const userHash = (await sha256Hex(auth.userId)).slice(0, 16);
      const rawSuffix = explicitDevice ?? crypto.randomUUID().replace(/-/g, "").slice(0, 16);
      const suffix =
        rawSuffix.length <= 80
          ? rawSuffix
          : `${rawSuffix.slice(0, 63)}_${(await sha256Hex(rawSuffix)).slice(0, 16)}`;
      device = `viewer_${userHash}_${suffix}`;
    }
    url.pathname = "/ws";
    url.search = `?device=${encodeURIComponent(device)}`;
    const headers = new Headers(request.headers);
    stripPreviewInternalHeaders(headers);
    headers.set(AUTH_USER_HEADER, auth.userId);
    headers.set(USER_ID_HEADER, auth.userId);
    headers.set(PREVIEW_CHAT_ID_HEADER, chatId);
    if (isPublisher) headers.set(PREVIEW_PUBLISHER_HEADER, "1");
    const target = url.toString();
    return fetchDurableObject(
      env.PREVIEW_ROOMS,
      `preview-chat1/${chatId}`,
      request,
      () => new Request(target, { method: request.method, headers })
    );
  }

  if (parts.length !== 3 || !ID_RE.test(parts[1]!) || parts[2] !== "ws") return;
  if (auth.orgId !== parts[1]) return new Response("Forbidden", { status: 403 });
  const runner = auth.kind === "runner";
  const device = runner ? (auth.deviceId ?? "") : (url.searchParams.get("device") ?? "");
  if (!ID_RE.test(device)) return new Response("Invalid device", { status: 400 });
  const signIn = !runner && url.searchParams.get("signIn") === "1";
  url.pathname = "/ws"; url.search = `?device=${device}`;
  const headers = new Headers(request.headers);
  stripPreviewInternalHeaders(headers);
  headers.set(AUTH_USER_HEADER, auth.userId);
  if (runner) headers.set(PREVIEW_PUBLISHER_HEADER, "1");
  if (signIn) headers.set(PREVIEW_SIGN_IN_HEADER, "1");
  const target = url.toString();
  return fetchDurableObject(
    env.PREVIEW_ROOMS,
    `preview1/${parts[1]}/${auth.userId}`,
    request,
    () => new Request(target, { method: request.method, headers })
  );
}
