import type { Verified } from "./auth";
import { isOrgCloudDevice } from "./cloud/policy";

const LEGACY_ROOTS = new Set(["session", "tail", "stats", "diff", "snapshot", "append", "workspace"]);

const deviceRouteRefusal = (auth: Verified, method: string, url: URL, deviceParts: readonly string[]): string | undefined => {
  if (deviceParts[0] === auth.deviceId) return undefined;
  if (deviceParts[1] === "status" && deviceParts.length === 2 && method === "GET") return undefined;
  if (deviceParts[1] === "ws" && deviceParts.length === 2 && (url.searchParams.get("role") ?? "client") === "client") {
    return undefined;
  }
  if (deviceParts[1] === "nudge" && deviceParts.length === 2 && method === "POST") return undefined;
  return "a runner reaches another device's room only as a client";
};

const chatRouteRefusal = (method: string, parts: readonly string[]): string | undefined => {
  const route = parts[2] ?? "";
  if (parts.length === 3) {
    if (route === "ws" && method === "GET") return undefined;
    if ((route === "rows" || route === "checkpoint") && (method === "GET" || method === "POST")) return undefined;
    if (
      (route === "checkpoint-part" || route === "checkpoint-upload-part" || route === "checkpoint-upload-commit") &&
      method === "POST"
    ) {
      return undefined;
    }
    if ((route === "tail" || route === "diff") && (method === "GET" || method === "PUT")) return undefined;
    if (
      (route === "stats" ||
        route === "comments" ||
        route === "reactions" ||
        route === "proposals" ||
        route === "control-grants") &&
      method === "GET"
    ) {
      return undefined;
    }
    return "runner tokens cannot mutate chat control-plane state";
  }
  if (parts.length === 4) {
    if (route === "control-grants" && parts[3] === "authorize-command" && method === "POST") return undefined;
    if (route === "command-authors" && method === "GET") return undefined;
  }
  return "runner tokens cannot mutate chat control-plane state";
};

export const runnerRefusal = (auth: Verified, method: string, url: URL): string | undefined => {
  if (auth.kind !== "runner") return undefined;
  const parts = url.pathname.split("/").filter(Boolean);
  const root = parts[0] ?? "";
  if (root === "auth") return "runner tokens cannot manage the account";
  if (root === "cloud") {
    if (parts[1] === "org") {
      if (!isOrgCloudDevice(auth.deviceId)) return "personal cloud runners cannot manage organization cloud";
      const sessions = parts[3] === "sessions";
      if (sessions && parts.length === 4 && method === "POST") return undefined;
      if (sessions && parts.length === 5 && method === "DELETE") return undefined;
      if (sessions && parts.length === 6 && method === "POST" && (parts[5] === "wake" || parts[5] === "sleep")) {
        return undefined;
      }
      return "runner tokens cannot manage the account";
    }
    const sessions = parts[2] === "sessions";
    if (sessions && parts.length === 3 && method === "POST") return undefined;
    if (sessions && parts.length === 4 && method === "DELETE") return undefined;
    if (sessions && parts.length === 5 && method === "POST" && (parts[4] === "wake" || parts[4] === "sleep")) return undefined;
    return "runner tokens cannot manage the account";
  }
  if (LEGACY_ROOTS.has(root)) return "runner tokens cannot use the legacy rooms";
  switch (root) {
    case "vault":
      if (parts[1] === "org") {
        if (!isOrgCloudDevice(auth.deviceId)) return "personal cloud runners cannot access organization vault";
        if (method === "POST" && parts.length === 4 && (parts[3] === "grant" || parts[3] === "grants")) return undefined;
        if (method === "GET" && parts.length === 4 && parts[3] === "connections") return undefined;
        if (
          method === "POST" &&
          parts.length === 5 &&
          parts[3] === "connections" &&
          (parts[4] === "grant" || parts[4] === "grants")
        ) {
          return undefined;
        }
        return "runner tokens may only request vault grants";
      }
      if (method === "POST" && parts.length === 3 && (parts[2] === "grant" || parts[2] === "grants")) return undefined;
      if (method === "GET" && parts.length === 3 && parts[2] === "connections") return undefined;
      if (
        method === "POST" &&
        parts.length === 4 &&
        parts[2] === "connections" &&
        (parts[3] === "grant" || parts[3] === "grants")
      ) {
        return undefined;
      }
      return "runner tokens may only request vault grants";
    case "device":
      return deviceRouteRefusal(auth, method, url, parts.slice(1));
    case "org":
      if (parts[2] === "device" && parts.length >= 4) {
        return deviceRouteRefusal(auth, method, url, parts.slice(3));
      }
      if (parts[2] === "shares" && parts[3] === "children" && parts.length === 4 && method === "POST") {
        return undefined;
      }
      if (
        parts[2] === "shares" &&
        parts[4] === "pending-decision" &&
        ((parts.length === 5 && method === "POST") || (parts.length === 6 && method === "DELETE"))
      ) {
        return undefined;
      }
      if (parts[2] === "signing-keys" && parts.length === 3 && method === "GET") {
        if (!isOrgCloudDevice(auth.deviceId)) return "personal cloud runners cannot access organization catalog";
        return undefined;
      }
      if (
        parts[2] === "catalog" &&
        method === "GET" &&
        (parts.length === 3 || (parts.length === 7 && parts[6] === "artifact"))
      ) {
        if (!isOrgCloudDevice(auth.deviceId)) return "personal cloud runners cannot access organization catalog";
        return undefined;
      }
      return "runner tokens cannot use this route";
    case "registry":
      if (parts[2] === "ws" || (parts[2] === "rows" && method === "GET") || (parts[2] === "push" && method === "POST")) {
        return undefined;
      }
      return "runner tokens may only sync registry rows";
    case "preview":
      if (parts.length === 3 && parts[2] === "ws") return undefined;
      if (parts.length === 4 && parts[1] === "chat" && parts[3] === "ws") return undefined;
      return "runner tokens cannot use this route";
    case "chat2":
      return chatRouteRefusal(method, parts);
    case "blob":
      return undefined;
    case "runner":
      return undefined;
    case "attachments":
      return undefined;
    case "plugin-keys":
      if (method === "GET" && parts.length === 2) return undefined;
      return "runner tokens may only look up plugin keys";
    default:
      return "runner tokens cannot use this route";
  }
};
