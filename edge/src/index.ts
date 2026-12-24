import { authenticate } from "./auth";
import { chatRoute, type ChatRouteRunner } from "./chat-route";
import { handleDeviceRoute } from "./device-link";
import { deviceParam, forward, isRegistryRowsSafeToRetry } from "./forward";
import { handleAuthRoute } from "./auth-routes";
import { handlePublicCardRoute, handleUsernameRoute } from "./card-routes";
import { publicCardGate } from "./card-gate";
import type { Env } from "./env";
import { SessionRoom } from "./session-room";
import { previewRoute } from "./preview-route";
import { modelListRoute } from "./model-list";
import { releaseRoute } from "./releases";
import { PreviewRoom } from "./preview-room";
import { DeviceRoom } from "./device-room";
import { RegistryRoom } from "./registry-room";
import { ChatRoom } from "./chat-room";
import { OrgRoom } from "./org-room";
import { handleOrgRoute } from "./org-route";
import { CloudAccount } from "./cloud/cloud-account";
import { OrgCloudAccount } from "./cloud/org-cloud-account";
import { CloudIndex } from "./cloud/cloud-index";
import { CloudPool } from "./cloud/cloud-pool";
import { DeleteWorkflow, ProvisionWorkflow, SleepWorkflow, WakeWorkflow } from "./cloud/workflows";
import { AccountPurgeWorkflow, OrgPurgeWorkflow } from "./account-purge";
import {
  handleBillingPublicRoute,
  handleCloudRoute,
  handleRunnerPublicRoute
} from "./cloud/routes";
import { handleAdminRoute, runCloudCron } from "./cloud/billing";
import { cleanupExpiredMcpLoginStates } from "./admin-auth";
import { sandboxProvider } from "./cloud/providers";
import { FakeProvider } from "./cloud/providers/fake";
import { handleAttachmentBlob, handleToolSidecarBlob } from "./attachment-blobs";
import { runnerChatGate } from "./runner-access";
import { runnerRefusal } from "./runner-policy";
import { handleOnboardingRoute } from "./onboarding-routes";
import { handlePluginKeyRoute } from "./plugin-keys";
import { handleVaultRoute } from "./vault-routes";
import { handleUserDirectoryRoute, UserDirectory } from "./user-directory";
import { checkNativeDeviceNotRevoked } from "./native-auth-routes";
import { handleAdminDashboard, isAdminHost } from "./admin-ui";
import { handlePublicPagesHost, isPublicPagesHost } from "./public-pages";
import { PrReviewer } from "./pr-reviewer-do";
import { captureWorkerError, handleErrorIngest, runErrorRetentionCron, withEdgeFetchErrorHandling } from "./errors";
import installSh from "./install.sh";

export {
  SessionRoom,
  DeviceRoom,
  RegistryRoom,
  ChatRoom,
  PreviewRoom,
  OrgRoom,
  CloudAccount,
  OrgCloudAccount,
  CloudIndex,
  CloudPool,
  UserDirectory,
  PrReviewer
};
export { ProvisionWorkflow, WakeWorkflow, SleepWorkflow, DeleteWorkflow, AccountPurgeWorkflow, OrgPurgeWorkflow };

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

const safeDecode = (segment: string): string | undefined => {
  try {
    return decodeURIComponent(segment);
  } catch {
    return undefined;
  }
};
const PART_RE = /^[A-Za-z0-9._:#~-]{1,200}$/;
const MAX_TOOL_BLOB_BYTES = 1024 * 1024;

const json = (value: unknown, status = 200): Response =>
  new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json" }
  });

const routeFetch = async (request: Request, env: Env, ctx: ExecutionContext, url: URL): Promise<Response> => {
    if (isAdminHost(url)) {
      return handleAdminDashboard(request, env, url);
    }
    if (isPublicPagesHost(url)) {
      return handlePublicPagesHost(request, env, url);
    }

    const parts = url.pathname.split("/").filter(Boolean);

    if (url.pathname === "/health") {
      const mode =
        env.AUTH_MODE === "dev" || env.AUTH_MODE === "native" || env.AUTH_MODE === "hybrid"
          ? env.AUTH_MODE
          : "workos";
      return json({ ok: true, auth: mode });
    }

    if (url.pathname === "/install.sh" && (request.method === "GET" || request.method === "HEAD")) {
      return new Response(request.method === "HEAD" ? null : installSh, {
        headers: {
          "content-type": "application/x-sh",
          "cache-control": "public, max-age=0, must-revalidate"
        }
      });
    }
    const release = await releaseRoute(request, env, url);
    if (release) return release;
    const modelList = await modelListRoute(request, env, url);
    if (modelList) return modelList;

    const errorIngest = await handleErrorIngest(request, env, url);
    if (errorIngest) return errorIngest;

    const authRouted = await handleAuthRoute(request, env, url, ctx);
    if (authRouted) return authRouted;

    const adminRouted = await handleAdminRoute(request, env, url);
    if (adminRouted) return adminRouted;
    const billingRouted = await handleBillingPublicRoute(request, env, url);
    if (billingRouted) return billingRouted;
    const runnerRouted = await handleRunnerPublicRoute(request, env, url);
    if (runnerRouted) return runnerRouted;
    const usersRouted = await handleUserDirectoryRoute(request, env, url);
    if (usersRouted) return usersRouted;
    const cardRouted = await publicCardGate(request, env, url, () => handlePublicCardRoute(request, env, ctx, url));
    if (cardRouted) return cardRouted;

    if ((request.method === "GET" || request.method === "HEAD") && url.pathname.startsWith("/card/")) {
      return env.ASSETS ? env.ASSETS.fetch(request) : json({ error: "not_found" }, 404);
    }

    const auth = await authenticate(env, request);
    if (!auth) return json({ error: "unauthenticated" }, 401);

    const revoked = await checkNativeDeviceNotRevoked(env, auth);
    if (revoked) return revoked;

    const refused = runnerRefusal(auth, request.method, url);
    if (refused) return json({ error: "forbidden", message: refused }, 403);

    if (url.pathname === "/dev/cloud/fake-sandboxes" && request.method === "GET") {
      const fake = env.AUTH_MODE === "dev" ? sandboxProvider(env, "fake") : undefined;
      return fake instanceof FakeProvider ? json({ sandboxes: fake.snapshot() }) : json({ error: "not_found" }, 404);
    }

    const usernameRouted = await handleUsernameRoute(request, env, auth, url);
    if (usernameRouted) return usernameRouted;
    const onboardingRouted = await handleOnboardingRoute(request, env, auth, url);
    if (onboardingRouted) return onboardingRouted;
    const pluginKeysRouted = await handlePluginKeyRoute(request, env, auth, url);
    if (pluginKeysRouted) return pluginKeysRouted;

    const cloudRouted = await handleCloudRoute(request, env, auth, url);
    if (cloudRouted) return cloudRouted;
    const vaultRouted = await handleVaultRoute(request, env, auth, url);
    if (vaultRouted) return vaultRouted;

    const orgRouted = await handleOrgRoute(request, env, auth, url);
    if (orgRouted) return orgRouted;

    const preview = await previewRoute(request, env, auth);
    if (preview) return preview;

    if (parts[0] === "session" && parts[1] && ID_RE.test(parts[1]) && parts[2] === "ws") {
      if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
        return json({ error: "expected websocket" }, 426);
      }
      return forward(
        env.SESSION_ROOMS,
        `s2/${parts[1]}`,
        request,
        auth,
        "/ws",
        `?chatId=${parts[1]}${deviceParam(url)}`
      );
    }
    if (parts[0] === "tail" && parts[1] && ID_RE.test(parts[1]) && request.method === "GET") {
      return forward(env.SESSION_ROOMS, `s2/${parts[1]}`, request, auth, "/tail", "");
    }
    if (parts[0] === "stats" && parts[1] && ID_RE.test(parts[1]) && request.method === "GET") {
      return forward(env.SESSION_ROOMS, `s2/${parts[1]}`, request, auth, "/stats", "");
    }
    if (parts[0] === "diff" && parts[1] && ID_RE.test(parts[1])) {
      return forward(env.SESSION_ROOMS, `s2/${parts[1]}`, request, auth, "/diff", "");
    }
    if (parts[0] === "snapshot" && parts[1] && ID_RE.test(parts[1]) && request.method === "GET") {
      return forward(env.SESSION_ROOMS, `s2/${parts[1]}`, request, auth, "/snapshot", "");
    }
    if (parts[0] === "append" && parts[1] && ID_RE.test(parts[1]) && request.method === "POST") {
      return forward(env.SESSION_ROOMS, `s2/${parts[1]}`, request, auth, "/append", "");
    }

    let chatRunner: ChatRouteRunner | undefined;
    if (parts[0] === "chat2" && parts[1] && ID_RE.test(parts[1])) {
      const admission = await runnerChatGate(env, auth, parts[1]);
      if (admission.refused) return admission.refused;
      if (auth.kind === "runner") {
        chatRunner = {
          device: auth.deviceId ?? "-",
          ...(admission.epoch !== undefined ? { epoch: admission.epoch } : {})
        };
      }
    }
    const chatResponse = chatRoute(request, env, auth.userId, auth.orgId, chatRunner);
    if (chatResponse) return chatResponse;

    if (parts[0] === "workspace" && parts[1] && ID_RE.test(parts[1])) {
      const orgId = parts[1];
      if (auth.orgId !== orgId) return json({ error: "forbidden" }, 403);
      const room = `ws4/${orgId}/${auth.userId}`;
      if (parts[2] === "ws") {
        if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
          return json({ error: "expected websocket" }, 426);
        }
        return forward(
          env.SESSION_ROOMS,
          room,
          request,
          auth,
          "/ws",
          `?chatId=${encodeURIComponent(room)}${deviceParam(url)}`,
          "workspace"
        );
      }
      if (parts[2] === "tail" && request.method === "GET") {
        return forward(env.SESSION_ROOMS, room, request, auth, "/tail", "", "workspace");
      }
      if (parts[2] === "stats" && request.method === "GET") {
        return forward(env.SESSION_ROOMS, room, request, auth, "/stats", "", "workspace");
      }
      if (parts[2] === "snapshot" && request.method === "GET") {
        return forward(env.SESSION_ROOMS, room, request, auth, "/snapshot", "", "workspace");
      }
      if (parts[2] === "reset-log" && request.method === "POST") {
        return forward(env.SESSION_ROOMS, room, request, auth, "/reset-log", "", "workspace");
      }
      if (parts[2] === "append" && request.method === "POST") {
        return forward(env.SESSION_ROOMS, room, request, auth, "/append", "", "workspace");
      }
    }

    if (parts[0] === "registry" && parts[1] && ID_RE.test(parts[1])) {
      const orgId = parts[1];
      if (auth.orgId !== orgId) return json({ error: "forbidden" }, 403);
      const room = `reg1/${orgId}/${auth.userId}`;
      if (parts[2] === "ws") {
        if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
          return json({ error: "expected websocket" }, 426);
        }
        return forward(
          env.REGISTRY_ROOMS,
          room,
          request,
          auth,
          "/ws",
          `?${deviceParam(url).replace(/^&/, "")}`,
          undefined,
          undefined,
          undefined,
          { orgId }
        );
      }
      if (parts[2] === "stats" && request.method === "GET") {
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/stats", "", undefined, undefined, undefined, { orgId });
      }
      if (parts[2] === "rows" && request.method === "GET") {
        // `beat=1` mutates device presence and runner polls increment persisted
        // full-view recovery attempts inside RegistryRoom, so neither may retry
        // automatically or advertise client-side replay on a lost response.
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/rows", url.search, undefined, undefined, undefined, {
          safeToRetry: isRegistryRowsSafeToRetry(url, auth),
          orgId
        });
      }
      if (parts[2] === "push" && request.method === "POST") {
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/push", url.search, undefined, undefined, undefined, { orgId });
      }
      if (parts[2] === "push-target" && (request.method === "POST" || request.method === "DELETE")) {
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/push-target", url.search, undefined, undefined, undefined, { orgId });
      }
      if (parts[2] === "reset" && request.method === "POST") {
        return forward(env.REGISTRY_ROOMS, room, request, auth, "/reset", "", undefined, undefined, undefined, { orgId });
      }
    }

    const deviceRouted = await handleDeviceRoute(request, env, ctx, auth, url);
    if (deviceRouted) return deviceRouted;

    if (parts[0] === "blob" && parts.length === 4 && parts[2] === "attachments" && ID_RE.test(parts[1]) && ID_RE.test(parts[3])) {
      return handleAttachmentBlob(request, env, auth, parts[1], parts[3]);
    }

    if (parts[0] === "blob" && parts.length === 3 && ID_RE.test(parts[1])) {
      const partId = safeDecode(parts[2]);
      if (partId === undefined || !PART_RE.test(partId)) {
        return json({ error: "bad part id" }, 400);
      }
      return handleToolSidecarBlob(request, env, auth, parts[1], partId, MAX_TOOL_BLOB_BYTES);
    }

    if (parts[0] === "attachments" && parts[1] && request.method === "PUT") {
      return json({ ok: true });
    }

    return json({ error: "not_found" }, 404);
};

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);
    return withEdgeFetchErrorHandling(request, env, ctx, url, () => routeFetch(request, env, ctx, url));
  },

  scheduled(controller: ScheduledController, env: Env, ctx: ExecutionContext): void {
    ctx.waitUntil(
      Promise.all([
        runCloudCron(env, controller.scheduledTime).catch((err) => {
          console.error("edge: cloud cron failed", String(err));
          return captureWorkerError(env, err, { handler: "scheduled", path: "cron:cloud" });
        }),
        runErrorRetentionCron(env, controller.scheduledTime).catch((err) => {
          console.error("edge: error retention cron failed", String(err));
          return captureWorkerError(env, err, { handler: "scheduled", path: "cron:error-retention" });
        }),
        cleanupExpiredMcpLoginStates(env, controller.scheduledTime).catch((err) => {
          console.error("edge: mcp login state cleanup failed", String(err));
          return captureWorkerError(env, err, { handler: "scheduled", path: "cron:mcp-login-state-cleanup" });
        })
      ])
    );
  }
} satisfies ExportedHandler<Env>;
