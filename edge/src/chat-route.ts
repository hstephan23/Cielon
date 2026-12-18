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
import { resolveCloudLocationHint, type CloudLocationEnv } from "./cloud/location";
import { isAnyCloudDevice } from "./cloud/policy";
import { fetchDurableObject } from "./forward";
import { hasExplicitOrgFeatureConfig, orgFeatures, type OrgFeaturesEnv } from "./org-features";
import { PREVIEW_PUBLISHER_HEADER, PREVIEW_SIGN_IN_HEADER } from "./preview-room";
import type { RunnerDrop } from "./runner-revocation";

const COMMAND_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;

const safeDecode = (segment: string): string | undefined => {
  try {
    return decodeURIComponent(segment);
  } catch {
    return undefined;
  }
};

export function chatRoute(
  request: Request,
  env: Pick<Env, "CHAT_ROOMS"> & Partial<CloudLocationEnv> & OrgFeaturesEnv,
  userId: string,
  orgId?: string,
  runner?: RunnerDrop
): Promise<Response> | Response | undefined {
  const url = new URL(request.url);
  const parts = url.pathname.split("/").filter(Boolean);
  const id = /^[A-Za-z0-9_-]{1,128}$/;
  if (parts[0] !== "chat2" || !parts[1] || !id.test(parts[1]) || !parts[2]) return;
  const chat = parts[1];
  const route = parts[2];
  let targetPath = `/${route}`;
  if (parts.length === 4 && route === "comments" && id.test(parts[3]!)) {
    if (request.method !== "PATCH" && request.method !== "DELETE") {
      return new Response("not found", { status: 404 });
    }
    targetPath = `/comments/${parts[3]}`;
  } else if (parts.length === 5 && route === "comments" && id.test(parts[3]!) && parts[4] === "request-review") {
    if (request.method !== "POST") {
      return new Response("not found", { status: 404 });
    }
    targetPath = `/comments/${parts[3]}/request-review`;
  } else if (parts.length === 4 && route === "proposals" && id.test(parts[3]!)) {
    if (request.method !== "PATCH") {
      return new Response("not found", { status: 404 });
    }
    targetPath = `/proposals/${parts[3]}`;
  } else if (parts.length === 4 && route === "control-grants" && parts[3] === "authorize-command") {
    if (request.method !== "POST") {
      return new Response("not found", { status: 404 });
    }
    targetPath = "/control-grants/authorize-command";
  } else if (parts.length === 4 && route === "control-grants" && id.test(parts[3]!)) {
    if (request.method !== "PATCH") {
      return new Response("not found", { status: 404 });
    }
    targetPath = `/control-grants/${parts[3]}`;
  } else if (parts.length === 4 && route === "command-authors") {
    const commandId = safeDecode(parts[3]!);
    if (request.method !== "GET" || !commandId || !COMMAND_ID_RE.test(commandId)) {
      return new Response("not found", { status: 404 });
    }
    targetPath = `/command-authors/${encodeURIComponent(commandId)}`;
  } else {
    if (parts.length !== 3) return new Response("not found", { status: 404 });
    if (route === "ws") {
      if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
        return new Response("expected websocket", { status: 426 });
      }
      const device = url.searchParams.get("device") ?? "";
      const host = url.searchParams.get("hostDevice");
      url.search = "";
      if (id.test(device)) url.searchParams.set("device", device);
      if (host !== null) url.searchParams.set("hostDevice", host);
    } else {
      const routes: Record<string, string[]> = {
        checkpoint: ["GET", "POST"],
        "checkpoint-part": ["POST"],
        "checkpoint-upload-part": ["POST"],
        "checkpoint-upload-commit": ["POST"],
        rows: ["GET", "POST"],
        comments: ["GET", "POST"],
        reactions: ["GET", "POST", "DELETE"],
        proposals: ["GET", "POST"],
        "control-grants": ["GET", "POST"],
        "command-authors": ["POST"],
        mentions: ["POST"],
        tail: ["GET", "PUT"], diff: ["GET", "PUT"], stats: ["GET"], reset: ["POST"]
      };
      if (!routes[route]?.includes(request.method)) return new Response("not found", { status: 404 });
    }
  }
  url.searchParams.set("chatId", chat);
  url.pathname = targetPath;
  const headers = new Headers(request.headers);
  headers.delete(ROOM_KIND_HEADER);
  headers.delete(RUNNER_DEVICE_HEADER);
  headers.delete(RUNNER_ACCOUNT_HEADER);
  headers.delete(RUNNER_EPOCH_HEADER);
  headers.delete(AUTH_ORG_ADMIN_HEADER);
  headers.delete(CALLER_DEVICE_HEADER);
  headers.delete(ORG_FEATURES_HEADER);
  headers.delete(PEER_GRANT_HEADER);
  headers.delete(PREVIEW_CHAT_ID_HEADER);
  headers.delete(PREVIEW_PUBLISHER_HEADER);
  headers.delete(PREVIEW_SIGN_IN_HEADER);
  headers.delete(USER_ID_HEADER);
  if (runner) {
    headers.set(RUNNER_DEVICE_HEADER, runner.device);
    headers.set(RUNNER_EPOCH_HEADER, String(runner.epoch));
  }
  headers.set(AUTH_USER_HEADER, userId);
  headers.delete(AUTH_ORG_HEADER);
  if (orgId) headers.set(AUTH_ORG_HEADER, orgId);
  if (hasExplicitOrgFeatureConfig(env)) {
    headers.set(ORG_FEATURES_HEADER, JSON.stringify(orgFeatures(env, { userId, orgId })));
  }
  const target = url.toString();
  const isRead =
    (request.method === "GET" || request.method === "HEAD") &&
    request.headers.get("upgrade")?.toLowerCase() !== "websocket";
  const hostDevice = url.searchParams.get("hostDevice") ?? undefined;
  const isCloudChat = Boolean(runner) || (hostDevice !== undefined && isAnyCloudDevice(hostDevice));
  const locationHint = isCloudChat ? resolveCloudLocationHint(env) : undefined;
  const fetchOpts =
    route === "rows" || locationHint
      ? { ...(route === "rows" ? { safeToRetry: false } : {}), ...(locationHint ? { locationHint } : {}) }
      : undefined;
  return fetchDurableObject(
    env.CHAT_ROOMS,
    `chat2/${chat}`,
    request,
    () =>
      isRead
        ? new Request(target, { method: request.method, headers })
        : new Request(target, { method: request.method, body: request.body, headers }),
    fetchOpts
  );
}
