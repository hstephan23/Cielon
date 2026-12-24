import type { Verified } from "../auth";
import type { Env } from "../env";
import {
  CloudflareInternalDurableObjectError,
  isCloudflareInternalDurableObjectError,
  isOverloadedDurableObjectError,
  OverloadedDurableObjectError,
  TransientDurableObjectError
} from "../errors";
import { callDurableObjectRpc } from "../forward";
import { json, jsonError, readJsonBody } from "../http";
import { callOrgRoom, callUserDirectory, verifyOrgMemberAccess } from "../org-access";
import { featureDisabledResponse, orgFeatures } from "../org-features";
import { isRunnerReach } from "../registry-runner";
import type { SharedPeerGrant } from "../share-types";
import type { CloudAccount, CloudResult, RepoInput } from "./cloud-account";
import { getNamedStub, resolveCloudLocationHint, type CloudLocationEnv } from "./location";
import type { OrgCloudAccount } from "./org-cloud-account";
import type { SandboxMachine } from "./sandbox-provider";
import { isEdgeOrigin } from "./install-script";
import { DAY_MS, dayKey, isDayKey, isMonthKey, monthKey } from "./metering";
import {
  MAX_PUBLISH_BODY,
  accountCatalogs,
  cloudModels,
  isCloudAgent,
  parseAccounts,
  parsePublishedModels,
  parseUsageWindows,
  type PublishedCatalogs
} from "./models";

const MAX_USAGE_DAYS = 366;
import {
  MACHINES,
  ORG_CLOUD_USER_ID,
  cloudAccountName,
  isAnyCloudDevice,
  isOrgCloudDevice,
  machineName,
  orgCloudAccountName,
  parseMachine
} from "./policy";
import { MAX_PACKS, billingAvailable, parseEvent, planById, verifySignature, type StripeEnv } from "./stripe";
import { sandboxProvider, type ProviderEnv } from "./providers";
import { parseEngineTiming, parseWakeStage } from "./wake";

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const CLOUD_ID_RE = /^(?:org-cloud|cloud)-[A-Za-z0-9-]{1,100}$/;
const B64URL_RE = /^[A-Za-z0-9_-]{1,256}$/;
const MAX_RUNNER_BODY = 4096;
const MAX_COUNT = 100_000;

type CloudEnv = Pick<
  Env,
  | "CLOUD_ACCOUNTS"
  | "ORG_CLOUD_ACCOUNTS"
  | "CLOUD_PROVISION"
  | "CLOUD_WAKE"
  | "CLOUD_SLEEP"
  | "CLOUD_DELETE"
  | "RUNNER_JWT_PRIVATE_KEY"
  | "AUTH_MODE"
  | "CLOUD_EDGE_URL"
  | "CLOUD_ACCESS"
  | "ORG_MULTIPLAYER_ACCESS"
  | "ORG_DRIVING_ACCESS"
  | "ORG_CLOUD_ACCESS"
  | "ORG_CATALOG_ACCESS"
  | "ORG_ROOMS"
  | "USER_DIRECTORY"
  | "WORKOS_API_KEY"
> &
  Partial<CloudLocationEnv> &
  ProviderEnv &
  StripeEnv;

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const unavailable = () => jsonError(503, "unavailable", "Cloud is not available on this server.");

const CLOUD_STATES_HEADER = "x-zeron-cloud-states";

const understandsDataExpired = (request: Request): boolean =>
  (request.headers.get(CLOUD_STATES_HEADER) ?? "")
    .split(",")
    .some((state) => state.trim() === "data_expired");

type SessionLike = { readonly state?: unknown };

const sessionForOlderClient = <T extends SessionLike>(session: T): T | (Omit<T, "state"> & { state: "error" }) =>
  session.state === "data_expired" ? { ...session, state: "error", failedAction: "wake", dataExpired: true } : session;

const forClient = <T>(request: Request, value: T): T => {
  if (understandsDataExpired(request)) return value;
  const body = value as { sessions?: SessionLike[] } & SessionLike;
  if (Array.isArray(body?.sessions)) return { ...body, sessions: body.sessions.map(sessionForOlderClient) } as T;
  return sessionForOlderClient(body) as T;
};

const reply = <T>(result: CloudResult<T>): Response =>
  result.ok ? json(result.value) : json({ ...result.details, error: result.error, message: result.message }, result.status);

const accountStub = (
  ns: NonNullable<Env["CLOUD_ACCOUNTS"]>,
  orgId: string,
  userId: string,
  env?: Partial<CloudLocationEnv>
) => getNamedStub(ns, cloudAccountName(orgId, userId), env ? resolveCloudLocationHint(env) : undefined);

const orgAccountStub = (
  ns: NonNullable<Env["ORG_CLOUD_ACCOUNTS"]>,
  orgId: string,
  env?: Partial<CloudLocationEnv>
) => getNamedStub(ns, orgCloudAccountName(orgId), env ? resolveCloudLocationHint(env) : undefined);

type CloudAccountRpcStub = DurableObjectStub<CloudAccount> | DurableObjectStub<OrgCloudAccount>;

const runnerCloudStub = (
  env: CloudEnv,
  orgId: string,
  userId: string,
  deviceId: string
): CloudAccountRpcStub | undefined => {
  if (isOrgCloudDevice(deviceId)) {
    return env.ORG_CLOUD_ACCOUNTS ? orgAccountStub(env.ORG_CLOUD_ACCOUNTS, orgId, env) : undefined;
  }
  return env.CLOUD_ACCOUNTS ? accountStub(env.CLOUD_ACCOUNTS, orgId, userId, env) : undefined;
};

const hasRunnerInfrastructure = (env: CloudEnv): boolean =>
  Boolean(
    env.CLOUD_PROVISION &&
      env.CLOUD_WAKE &&
      env.CLOUD_SLEEP &&
      env.CLOUD_DELETE &&
      sandboxProvider(env) &&
      (env.RUNNER_JWT_PRIVATE_KEY || env.AUTH_MODE === "dev")
  );

export const cloudAvailable = (env: CloudEnv): boolean => Boolean(env.CLOUD_ACCOUNTS && hasRunnerInfrastructure(env));

export const orgCloudAvailable = (env: CloudEnv): boolean =>
  Boolean(env.ORG_CLOUD_ACCOUNTS && hasRunnerInfrastructure(env));

export const cloudOffered = (env: Pick<Env, "CLOUD_ACCESS" | "AUTH_MODE">, auth: Pick<Verified, "userId" | "orgId">): boolean => {
  const access = env.CLOUD_ACCESS?.trim();
  if (!access) return env.AUTH_MODE === "dev";
  if (access === "everyone") return true;
  const listed = new Set(access.split(/[\s,]+/).filter(Boolean));
  return listed.has(auth.userId) || (auth.orgId !== undefined && listed.has(auth.orgId));
};

const rpc = async <T>(run: () => Promise<CloudResult<T>>): Promise<Response> => {
  try {
    return reply(await run());
  } catch (e) {
    if (isOverloadedDurableObjectError(e)) {
      throw new OverloadedDurableObjectError(e);
    }
    if (isCloudflareInternalDurableObjectError(e)) {
      throw new CloudflareInternalDurableObjectError(e, { safeToRetry: false, afterRetry: false });
    }
    console.error("cloud rpc failed", String(e));
    return jsonError(503, "unavailable", "Cloud is temporarily unavailable; try again.");
  }
};

const MAX_WEBHOOK_BODY = 256 * 1024;

export const handleBillingPublicRoute = async (
  request: Request,
  env: CloudEnv,
  url: URL
): Promise<Response | undefined> => {
  if (url.pathname === "/billing/done" && request.method === "GET") return billingDonePage(url);
  if (url.pathname !== "/stripe/webhook") return undefined;
  if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
  if (!env.STRIPE_WEBHOOK_SECRET || (!env.CLOUD_ACCOUNTS && !env.ORG_CLOUD_ACCOUNTS)) {
    return jsonError(503, "unavailable", "Billing isn't set up on this server.");
  }
  const payload = await request.text();
  if (payload.length > MAX_WEBHOOK_BODY) return jsonError(413, "too_large", "Body too large.");
  if (!(await verifySignature(env.STRIPE_WEBHOOK_SECRET, request.headers.get("stripe-signature"), payload))) {
    return jsonError(400, "bad_signature", "Signature check failed.");
  }
  let raw: unknown;
  try {
    raw = JSON.parse(payload);
  } catch {
    return jsonError(400, "bad_request", "Body must be JSON.");
  }
  if (!isObject(raw)) return jsonError(400, "bad_request", "Body must be a JSON object.");
  const event = parseEvent(env, raw);
  if (!event) return json({ received: true });
  const isOrg = event.account.scope === "org" || event.account.userId === ORG_CLOUD_USER_ID;
  const stub = isOrg
    ? env.ORG_CLOUD_ACCOUNTS
      ? orgAccountStub(env.ORG_CLOUD_ACCOUNTS, event.account.orgId, env)
      : undefined
    : env.CLOUD_ACCOUNTS
      ? accountStub(env.CLOUD_ACCOUNTS, event.account.orgId, event.account.userId, env)
      : undefined;
  if (!stub) return jsonError(503, "unavailable", "Billing isn't set up on this server.");
  try {
    const result = await stub.applyBillingEvent(event);
    return json({ received: true, applied: result.applied });
  } catch (e) {
    if (isOverloadedDurableObjectError(e)) {
      throw new OverloadedDurableObjectError(e);
    }
    if (isCloudflareInternalDurableObjectError(e)) {
      throw new CloudflareInternalDurableObjectError(e, { safeToRetry: false, afterRetry: false });
    }
    console.error("billing: applying a webhook failed", event.eventId, String(e));
    return jsonError(503, "unavailable", "Try again.");
  }
};

const billingDonePage = (url: URL): Response => {
  const result = url.searchParams.get("result");
  const [title, body] =
    result === "success"
      ? ["You're all set", "Your purchase is complete. Head back to Cielon — your credits are on their way."]
      : result === "canceled"
        ? ["Checkout canceled", "Nothing was charged. You can head back to Cielon."]
        : ["Done", "You can head back to Cielon."];
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${title} · Cielon</title>
<style>:root{color-scheme:light dark}body{margin:0;min-height:100vh;display:grid;place-items:center;font:15px/1.5 -apple-system,BlinkMacSystemFont,"Inter",system-ui,sans-serif;background:#0d0d0f;color:#ededef}
@media (prefers-color-scheme:light){body{background:#f7f7f8;color:#18181b}.card{background:#fff;border-color:#e4e4e7}p{color:#52525b}}
.card{max-width:380px;padding:40px 32px;border:1px solid #27272a;border-radius:14px;background:#161618;text-align:center}
h1{margin:0 0 8px;font-size:19px;font-weight:600}p{margin:0;color:#a1a1aa}</style></head>
<body><div class="card"><h1>${title}</h1><p>${body}</p></div></body></html>`;
  return new Response(html, { headers: { "content-type": "text/html; charset=utf-8" } });
};

export const handleRunnerPublicRoute = async (
  request: Request,
  env: CloudEnv,
  url: URL
): Promise<Response | undefined> => {
  const kind = url.pathname === "/runner/enroll" ? "enroll" : url.pathname === "/runner/token" ? "token" : undefined;
  if (!kind) return undefined;
  if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
  const body = await readJsonBody(request, MAX_RUNNER_BODY);
  if (!isObject(body)) return jsonError(400, "bad_request", "Body must be a JSON object.");
  const { orgId, userId, deviceId } = body;
  if (typeof orgId !== "string" || !ID_RE.test(orgId)) return jsonError(400, "bad_request", "Bad orgId.");
  if (typeof userId !== "string" || !ID_RE.test(userId)) return jsonError(400, "bad_request", "Bad userId.");
  if (typeof deviceId !== "string" || !CLOUD_ID_RE.test(deviceId)) {
    return jsonError(400, "bad_request", "Bad deviceId.");
  }
  const stub = runnerCloudStub(env, orgId, userId, deviceId);
  if (!stub) return unavailable();
  if (kind === "enroll") {
    const { code, publicKey } = body;
    if (typeof code !== "string" || !B64URL_RE.test(code)) return jsonError(400, "bad_request", "Bad code.");
    if (typeof publicKey !== "string" || !B64URL_RE.test(publicKey)) {
      return jsonError(400, "bad_request", "Bad publicKey.");
    }
    return rpc(() => stub.enroll({ orgId, userId, deviceId, code, publicKey }));
  }
  const { ts, sig } = body;
  if (typeof ts !== "number" || !Number.isSafeInteger(ts)) return jsonError(400, "bad_request", "Bad ts.");
  if (typeof sig !== "string" || !B64URL_RE.test(sig)) return jsonError(400, "bad_request", "Bad sig.");
  return rpc(() => stub.token({ orgId, userId, deviceId, ts, sig }));
};

const count = (value: unknown): number | undefined =>
  typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= MAX_COUNT ? value : undefined;

const byteCount = (value: unknown): number | undefined =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;

const machineOfBody = (body: unknown): { readonly machine?: SandboxMachine } | "bad" => {
  if (!isObject(body) || body.machine === undefined) return {};
  const machine = machineName(body.machine);
  return machine ? { machine } : "bad";
};

const BAD_MACHINE = `Expected machine: ${MACHINES.map((m) => m.id).join(" | ")}.`;
const BAD_REACH = "Expected reach: devices | isolated.";

export const handleCloudRoute = async (
  request: Request,
  env: CloudEnv,
  auth: Verified,
  url: URL
): Promise<Response | undefined> => {
  if (url.pathname === "/runner/heartbeat") {
    if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
    if (auth.kind !== "runner" || !auth.deviceId || !auth.orgId) {
      return jsonError(403, "forbidden", "Runner token required.");
    }
    const stub = runnerCloudStub(env, auth.orgId, auth.userId, auth.deviceId);
    if (!stub) return unavailable();
    const body = await readJsonBody(request, MAX_RUNNER_BODY);
    if (!isObject(body)) return jsonError(400, "bad_request", "Body must be a JSON object.");
    const activeRuns = count(body.activeRuns);
    const clients = count(body.clients);
    if (activeRuns === undefined || clients === undefined) {
      return jsonError(400, "bad_request", "Expected {activeRuns, clients}.");
    }
    const backgroundRuns = count(body.backgroundRuns) ?? 0;
    const waitingRuns = Math.min(count(body.waitingRuns) ?? 0, activeRuns);
    const diskUsedBytes = byteCount(body.diskUsedBytes);
    const every = count(body.everySecs);
    const everySecs = every !== undefined && every >= 1 && every <= 3600 ? every : undefined;
    const storeRecoveredAt = byteCount(body.storeRecoveredAt);
    const runner = { orgId: auth.orgId, userId: auth.userId, deviceId: auth.deviceId };
    return rpc(() =>
      stub.heartbeat(runner, {
        activeRuns,
        clients,
        backgroundRuns,
        waitingRuns,
        ...(diskUsedBytes === undefined ? {} : { diskUsedBytes }),
        ...(everySecs === undefined ? {} : { everySecs }),
        ...(storeRecoveredAt === undefined ? {} : { storeRecoveredAt })
      })
    );
  }

  if (url.pathname === "/runner/wake-stage") {
    if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
    if (auth.kind !== "runner" || !auth.deviceId || !auth.orgId) {
      return jsonError(403, "forbidden", "Runner token required.");
    }
    const stub = runnerCloudStub(env, auth.orgId, auth.userId, auth.deviceId);
    if (!stub) return unavailable();
    const parsed = parseWakeStage(await readJsonBody(request, MAX_RUNNER_BODY));
    if (!parsed) return jsonError(400, "bad_request", "Expected {stage}.");
    const runner = { orgId: auth.orgId, userId: auth.userId, deviceId: auth.deviceId };
    return rpc(() => stub.wakeStage(runner, parsed.stage));
  }

  if (url.pathname === "/runner/models") {
    if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
    if (auth.kind !== "runner" || !auth.deviceId || !auth.orgId) {
      return jsonError(403, "forbidden", "Runner token required.");
    }
    const stub = runnerCloudStub(env, auth.orgId, auth.userId, auth.deviceId);
    if (!stub) return unavailable();
    const body = await readJsonBody(request, MAX_PUBLISH_BODY);
    if (!isObject(body)) return jsonError(400, "bad_request", "Body must be a JSON object.");
    const { harness, credential } = body;
    if (!isCloudAgent(harness)) return jsonError(400, "bad_request", "Unknown harness.");
    if (typeof credential !== "string" || credential.length === 0 || credential.length > 512) {
      return jsonError(400, "bad_request", "Expected credential: the catalog's credential fingerprint.");
    }
    const models = parsePublishedModels(body.models);
    if (!models) return jsonError(400, "bad_request", "Expected models: a non-empty list of models.");
    const accounts = body.accounts === undefined ? undefined : parseAccounts(body.accounts);
    if (body.accounts !== undefined && !accounts) {
      return jsonError(400, "bad_request", "Expected accounts: sorted provider@slot pairs, comma-joined.");
    }
    const runner = { orgId: auth.orgId, userId: auth.userId, deviceId: auth.deviceId };
    return rpc(() => stub.publishModels(runner, harness, models, credential, accounts));
  }

  if (url.pathname === "/runner/usage") {
    if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
    if (auth.kind !== "runner" || !auth.deviceId || !auth.orgId) {
      return jsonError(403, "forbidden", "Runner token required.");
    }
    const stub = runnerCloudStub(env, auth.orgId, auth.userId, auth.deviceId);
    if (!stub) return unavailable();
    const body = await readJsonBody(request, MAX_RUNNER_BODY);
    if (!isObject(body)) return jsonError(400, "bad_request", "Body must be a JSON object.");
    const account = parseAccounts(body.accounts);
    if (!account || account.includes(",")) return jsonError(400, "bad_request", "Expected accounts: one provider@slot.");
    const windows = parseUsageWindows(body.windows);
    if (!windows) return jsonError(400, "bad_request", "Expected windows: one to four {label, usedFraction, resetsAt?}.");
    const planLabel = typeof body.planLabel === "string" && body.planLabel.length <= 60 ? body.planLabel : undefined;
    const runner = { orgId: auth.orgId, userId: auth.userId, deviceId: auth.deviceId };
    return rpc(() => stub.reportUsage(runner, account, windows, planLabel));
  }

  if (url.pathname === "/runner/wake-timing") {
    if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
    if (auth.kind !== "runner" || !auth.deviceId || !auth.orgId) {
      return jsonError(403, "forbidden", "Runner token required.");
    }
    const stub = runnerCloudStub(env, auth.orgId, auth.userId, auth.deviceId);
    if (!stub) return unavailable();
    const timing = parseEngineTiming(await readJsonBody(request, MAX_RUNNER_BODY), Date.now());
    if (!timing) return jsonError(400, "bad_request", "Expected stage times in Unix milliseconds.");
    const runner = { orgId: auth.orgId, userId: auth.userId, deviceId: auth.deviceId };
    return rpc(() => stub.wakeTimingReport(runner, timing));
  }

  const parts = url.pathname.split("/").filter(Boolean);
  if (parts[0] !== "cloud") return undefined;
  if (parts[1] === "org") {
    return handleOrgCloudRoute(request, env, auth, url, parts);
  }
  const orgId = parts[1];
  if (!orgId || !ID_RE.test(orgId)) return jsonError(404, "not_found", "Not found.");
  if (auth.orgId !== orgId) return jsonError(403, "forbidden", "Wrong organization.");
  if (!cloudOffered(env, auth)) {
    if (parts.length === 2 && request.method === "GET") {
      return json({ state: "off", awakeSessions: 0, maxAwakeSessions: 0, available: false });
    }
    const cleanup =
      request.method === "DELETE" && (parts.length === 2 || (parts.length === 4 && parts[2] === "sessions"));
    if (!cleanup) return jsonError(404, "not_found", "Cloud isn't available for this account.");
  }
  const caller =
    auth.kind === "runner" && auth.deviceId ? { orgId, userId: auth.userId, deviceId: auth.deviceId } : { orgId, userId: auth.userId };
  const ns = env.CLOUD_ACCOUNTS;
  const rest = parts.slice(2);

  if (rest.length === 0 && request.method === "GET") {
    if (!ns) {
      return json({
        state: "off",
        awakeSessions: 0,
        maxAwakeSessions: 0,
        available: false,
        machines: MACHINES,
        machine: parseMachine(undefined),
        reach: "devices"
      });
    }
    const available = cloudAvailable(env);
    return rpc(async () => {
      const status = await accountStub(ns, orgId, auth.userId, env).status(caller);
      return status.ok && !available && status.value.state === "off"
        ? { ok: true, value: { ...status.value, available: false } }
        : status;
    });
  }
  if (rest[0] === "usage" && rest.length === 1 && request.method === "GET") {
    return handleUsageSubroute(ns ? accountStub(ns, orgId, auth.userId, env) : undefined, caller, url);
  }
  if (rest.length === 1 && rest[0] === "models" && request.method === "GET") {
    return handleModelsGetSubroute(ns ? () => accountStub(ns, orgId, auth.userId, env) : undefined, caller);
  }
  if (rest.length === 1 && rest[0] === "plan-usage" && request.method === "GET") {
    return handlePlanUsageSubroute(ns ? () => accountStub(ns, orgId, auth.userId, env) : undefined, caller);
  }
  if (rest.length === 1 && rest[0] === "models" && request.method === "POST") {
    return handleModelsPostSubroute(request, ns ? accountStub(ns, orgId, auth.userId, env) : undefined, caller);
  }
  if (rest[0] === "billing") {
    return handleBillingSubroute(request, env, ns ? accountStub(ns, orgId, auth.userId, env) : undefined, caller, url, rest);
  }
  if (!ns) return unavailable();
  const stub = accountStub(ns, orgId, auth.userId, env);
  const edgeUrl = env.CLOUD_EDGE_URL ?? url.origin;

  if (rest.length === 0 && request.method === "DELETE") {
    const offered = cloudOffered(env, auth);
    return rpc(async () => {
      const result = await stub.destroy(caller);
      return result.ok && !offered ? { ok: true as const, value: { ...result.value, available: false } } : result;
    });
  }
  if (rest.length === 1 && rest[0] === "enable" && request.method === "POST") {
    if (!cloudAvailable(env)) return unavailable();
    return rpc(() => stub.enable(caller));
  }
  if (rest.length === 1 && rest[0] === "machine" && request.method === "PUT") {
    const body = await readJsonBody(request, MAX_RUNNER_BODY);
    const machine = isObject(body) ? machineName(body.machine) : undefined;
    if (!machine) return jsonError(400, "bad_request", BAD_MACHINE);
    return rpc(() => stub.setDefaultMachine(caller, machine));
  }

  if (rest.length === 1 && rest[0] === "reach" && request.method === "PUT") {
    const body = await readJsonBody(request, MAX_RUNNER_BODY);
    if (!isObject(body) || !isRunnerReach(body.reach)) return jsonError(400, "bad_request", BAD_REACH);
    const reach = body.reach;
    return rpc(() => stub.setDefaultReach(caller, reach));
  }

  if (rest[0] === "sessions") {
    const sessionRpc = <T>(run: () => Promise<CloudResult<T>>) =>
      rpc(async () => {
        const result = await run();
        return result.ok ? { ok: true as const, value: forClient(request, result.value) } : result;
      });
    if (rest.length === 1 && request.method === "GET") return sessionRpc(async () => stub.listSessions(caller));
    if (rest.length === 1 && request.method === "POST") {
      if (!cloudAvailable(env)) return unavailable();
      if (!isEdgeOrigin(edgeUrl)) return jsonError(500, "misconfigured", "Bad CLOUD_EDGE_URL.");
      const body = await readJsonBody(request, MAX_RUNNER_BODY);
      if (!isObject(body)) return jsonError(400, "bad_request", "Body must be a JSON object.");
      if (auth.kind === "runner") {
        const { chatId, parentChatId, branch, config, childKind } = body;
        if (parentChatId === undefined) {
          return jsonError(403, "forbidden", "A Cloud machine starts sessions only for the chat it hosts.");
        }
        if (typeof chatId !== "string" || !ID_RE.test(chatId)) return jsonError(400, "bad_request", "Bad chatId.");
        if (typeof parentChatId !== "string" || !ID_RE.test(parentChatId)) return jsonError(400, "bad_request", "Bad parentChatId.");
        if (branch !== undefined && (typeof branch !== "string" || branch.length > 255)) return jsonError(400, "bad_request", "Bad branch.");
        if (config !== undefined && !isChildConfig(config)) {
          return jsonError(400, "bad_request", "Expected config {harness: codex | claude-code, …}.");
        }
        if (childKind !== undefined && !isChildKind(childKind)) {
          return jsonError(400, "bad_request", "Expected childKind 'side' or 'subagent'.");
        }
        return sessionRpc(() => stub.createChildSession(caller, chatId, parentChatId, edgeUrl, branch, config, childKind));
      }
      const { chatId, spaceId, repo, branch, reach } = body;
      if (typeof chatId !== "string" || !ID_RE.test(chatId)) return jsonError(400, "bad_request", "Bad chatId.");
      if (typeof spaceId !== "string" || !ID_RE.test(spaceId)) return jsonError(400, "bad_request", "Bad spaceId.");
      if (!isObject(repo)) return jsonError(400, "bad_request", "Expected repo {fullName, cloneUrl, defaultBranch}.");
      if (branch !== undefined && (typeof branch !== "string" || branch.length > 255)) {
        return jsonError(400, "bad_request", "Bad branch.");
      }
      if (reach !== undefined && !isRunnerReach(reach)) return jsonError(400, "bad_request", BAD_REACH);
      return sessionRpc(() => stub.createSession(caller, chatId, spaceId, repo as unknown as RepoInput, edgeUrl, branch, undefined, reach));
    }
    const chatId = rest[1];
    if (!chatId || !ID_RE.test(chatId)) return jsonError(404, "not_found", "Not found.");
    if (rest.length === 2 && request.method === "DELETE") return sessionRpc(() => stub.deleteSession(caller, chatId));
    if (rest.length === 3 && request.method === "POST") {
      if (rest[2] === "wake") {
        const body = await readJsonBody(request, MAX_RUNNER_BODY);
        const picked = machineOfBody(body);
        if (picked === "bad") return jsonError(400, "bad_request", BAD_MACHINE);
        const wakeFlag = isObject(body) && body.wake === false ? false : true;
        const options = { ...picked, ...(!wakeFlag ? { wake: false } : {}), ...(wakeFlag ? { edgeUrl } : {}) };
        return sessionRpc(async () => {
          const own = await stub.wakeSession(caller, chatId, options);
          if (
            !own.ok &&
            own.status === 404 &&
            auth.kind !== "runner" &&
            env.ORG_ROOMS &&
            picked.machine === undefined &&
            wakeFlag &&
            orgFeatures(env, { userId: auth.userId, orgId }).driving
          ) {
            const detail = await callOrgRoom(
              env,
              orgId,
              (r) => r.resolveChatAccessDetail(chatId, auth.userId),
              { safeToRetry: true }
            );
            const access = !detail.revoked ? detail.access : null;
            if (
              access &&
              !access.frozen &&
              !access.archived &&
              access.role === "driver" &&
              access.hostKind === "personal_cloud" &&
              access.ownerUserId !== auth.userId &&
              cloudOffered(env, { userId: access.ownerUserId, orgId })
            ) {
              const grant = await callOrgRoom(
                env,
                orgId,
                (r) => r.resolveDeviceAccess(access.hostDeviceId, auth.userId, chatId),
                { safeToRetry: true }
              );
              if (grant && grant.hostKind === "personal_cloud") {
                const ownerCaller = { orgId, userId: access.ownerUserId };
                return accountStub(ns, orgId, access.ownerUserId).wakeSession(ownerCaller, chatId, { wake: true, edgeUrl });
              }
            }
          }
          return own;
        });
      }
      if (rest[2] === "sleep") return sessionRpc(() => stub.sleepSession(caller, chatId));
      if (rest[2] === "reach") {
        const body = await readJsonBody(request, MAX_RUNNER_BODY);
        if (!isObject(body) || !isRunnerReach(body.reach)) return jsonError(400, "bad_request", BAD_REACH);
        const reach = body.reach;
        return sessionRpc(() => stub.setSessionReach(caller, chatId, reach));
      }
      if (rest[2] === "retry") {
        if (!isEdgeOrigin(edgeUrl)) return jsonError(500, "misconfigured", "Bad CLOUD_EDGE_URL.");
        const picked = machineOfBody(await readJsonBody(request, MAX_RUNNER_BODY));
        if (picked === "bad") return jsonError(400, "bad_request", BAD_MACHINE);
        return sessionRpc(() => stub.retrySession(caller, chatId, edgeUrl, picked.machine));
      }
    }
  }
  return jsonError(404, "not_found", "Not found.");
};

export const autoWakeCloudDevice = (
  env: Pick<
    Env,
    | "CLOUD_ACCOUNTS"
    | "ORG_CLOUD_ACCOUNTS"
    | "CLOUD_ACCESS"
    | "AUTH_MODE"
    | "ORG_MULTIPLAYER_ACCESS"
    | "ORG_DRIVING_ACCESS"
    | "ORG_CLOUD_ACCESS"
    | "ORG_CATALOG_ACCESS"
  >,
  ctx: Pick<ExecutionContext, "waitUntil">,
  auth: Verified,
  deviceId: string,
  edgeUrl?: string,
  sharedPeer?: { readonly ownerUserId: string; readonly peerGrant: SharedPeerGrant }
): void => {
  if (!isAnyCloudDevice(deviceId) || !auth.orgId) return;
  if (auth.kind === "runner" && !auth.deviceId) return;
  if (isOrgCloudDevice(deviceId)) {
    if (!orgFeatures(env, auth).orgCloud) return;
  } else {
    const ownerForAccess =
      sharedPeer && sharedPeer.peerGrant.hostKind === "personal_cloud" && sharedPeer.peerGrant.role === "driver"
        ? { userId: sharedPeer.ownerUserId, orgId: auth.orgId }
        : auth;
    if (!cloudOffered(env, ownerForAccess)) return;
  }
  const caller =
    auth.kind === "runner"
      ? { orgId: auth.orgId, userId: auth.userId, deviceId: auth.deviceId }
      : { orgId: auth.orgId, userId: auth.userId };
  if (isOrgCloudDevice(deviceId)) {
    const ns = env.ORG_CLOUD_ACCOUNTS;
    if (!ns) return;
    ctx.waitUntil(
      orgAccountStub(ns, caller.orgId)
        .autoWake(caller, deviceId, edgeUrl)
        .then(() => undefined)
        .catch((e: unknown) => console.warn("org cloud auto-wake failed", String(e)))
    );
    return;
  }
  const ns = env.CLOUD_ACCOUNTS;
  if (!ns) return;
  const targetUserId =
    sharedPeer &&
    sharedPeer.peerGrant.hostKind === "personal_cloud" &&
    sharedPeer.peerGrant.role === "driver" &&
    sharedPeer.ownerUserId
      ? sharedPeer.ownerUserId
      : caller.userId;
  const targetCaller =
    targetUserId === caller.userId ? caller : { orgId: caller.orgId, userId: targetUserId };
  ctx.waitUntil(
    accountStub(ns, caller.orgId, targetUserId)
      .autoWake(targetCaller, deviceId, edgeUrl)
      .then(() => undefined)
      .catch((e: unknown) => console.warn("cloud auto-wake failed", String(e)))
  );
};

const handleUsageSubroute = (
  stub: CloudAccountRpcStub | undefined,
  caller: { orgId: string; userId: string; deviceId?: string },
  url: URL
): Promise<Response> | Response => {
  const to = url.searchParams.get("to") ?? dayKey(Date.now());
  const from = url.searchParams.get("from") ?? dayKey(Date.parse(`${to}T00:00:00Z`) - 29 * DAY_MS);
  if (!isDayKey(from) || !isDayKey(to) || from > to) {
    return jsonError(400, "bad_request", "from and to must be YYYY-MM-DD, from ≤ to.");
  }
  if ((Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / DAY_MS >= MAX_USAGE_DAYS) {
    return jsonError(400, "bad_request", `At most ${MAX_USAGE_DAYS} days.`);
  }
  if (!stub) return json({ from, to, days: [], credits: 0, balance: 0, available: false });
  return rpc(() => stub.usage(caller, from, to));
};

const handleModelsGetSubroute = async (
  getStub: (() => CloudAccountRpcStub) | undefined,
  caller: { orgId: string; userId: string; deviceId?: string }
): Promise<Response> => {
  if (!getStub) return json({ models: cloudModels({}), catalogs: {} });
  let published: PublishedCatalogs = { latest: {}, byAccount: {} };
  try {
    published = await callDurableObjectRpc(getStub, (s) => s.publishedModels(caller), { safeToRetry: true });
  } catch (e) {
    if (
      e instanceof OverloadedDurableObjectError ||
      e instanceof CloudflareInternalDurableObjectError ||
      e instanceof TransientDurableObjectError
    ) {
      throw e;
    }
    console.error("cloud models: published catalogs unreadable", String(e));
  }
  return json({ models: cloudModels(published.latest), catalogs: accountCatalogs(published.byAccount) });
};

const handleModelsPostSubroute = async (
  request: Request,
  stub: CloudAccountRpcStub | undefined,
  caller: { orgId: string; userId: string; deviceId?: string }
): Promise<Response> => {
  if (!stub) return unavailable();
  const body = await readJsonBody(request, MAX_PUBLISH_BODY);
  if (!isObject(body)) return jsonError(400, "bad_request", "Body must be a JSON object.");
  if (!isCloudAgent(body.harness)) return jsonError(400, "bad_request", "Unknown harness.");
  const harness = body.harness;
  const accounts = parseAccounts(body.accounts);
  if (!accounts) return jsonError(400, "bad_request", "Expected accounts: sorted provider@slot pairs, comma-joined.");
  const models = parsePublishedModels(body.models);
  if (!models) return jsonError(400, "bad_request", "Expected models: a non-empty list of models.");
  return rpc(() => stub.publishAccountModels(caller, harness, models, accounts));
};

const handlePlanUsageSubroute = async (
  getStub: (() => CloudAccountRpcStub) | undefined,
  caller: { orgId: string; userId: string; deviceId?: string }
): Promise<Response> => {
  if (!getStub) return json({ usage: {} });
  const usage = await callDurableObjectRpc(getStub, (s) => s.reportedUsage(caller), { safeToRetry: true });
  return json({ usage });
};

const handleBillingSubroute = async (
  request: Request,
  env: CloudEnv,
  stub: CloudAccountRpcStub | undefined,
  caller: { orgId: string; userId: string; deviceId?: string },
  url: URL,
  rest: readonly string[],
  billingMeta?: { readonly scope: "org"; readonly isAdmin: boolean }
): Promise<Response> => {
  if (!stub) return unavailable();
  const returnUrl = `${url.origin}/billing/done`;
  if (rest.length === 1 && request.method === "GET") {
    return rpc(async () => {
      const status = await stub.billingStatus(caller, billingAvailable(env));
      return status.ok && billingMeta ? { ok: true as const, value: { ...status.value, ...billingMeta } } : status;
    });
  }
  if (!billingAvailable(env)) return jsonError(503, "unavailable", "Billing isn't set up on this server yet.");
  if (rest.length === 2 && rest[1] === "checkout" && request.method === "POST") {
    const body = await readJsonBody(request, 1024);
    if (!isObject(body)) return jsonError(400, "bad_request", "Body must be a JSON object.");
    if (body.kind === "subscription" && typeof body.plan === "string" && planById(body.plan)) {
      const plan = planById(body.plan)!.id;
      return rpc(() => stub.checkout(caller, { kind: "subscription", plan }, returnUrl));
    }
    if (
      body.kind === "credits" &&
      typeof body.packs === "number" &&
      Number.isInteger(body.packs) &&
      body.packs >= 1 &&
      body.packs <= MAX_PACKS
    ) {
      const packs = body.packs;
      return rpc(() => stub.checkout(caller, { kind: "credits", packs }, returnUrl));
    }
    return jsonError(400, "bad_request", `Expected {kind: "subscription", plan} or {kind: "credits", packs: 1–${MAX_PACKS}}.`);
  }
  if (rest.length === 2 && rest[1] === "portal" && request.method === "POST") {
    return rpc(() => stub.portal(caller, returnUrl));
  }
  return jsonError(404, "not_found", "Not found.");
};

const activeOrgMemberIds = async (env: CloudEnv, orgId: string): Promise<string[]> => {
  if (!env.USER_DIRECTORY) return [];
  return callUserDirectory(env, (d) => d.activeOrgMembers(orgId), { safeToRetry: true });
};

const orgCloudRoutePolicy = (
  method: string,
  rest: readonly string[]
): { readonly requireAdmin: boolean; readonly allowRunner: boolean } => {
  if (
    (rest.length === 0 && method === "DELETE") ||
    (rest.length === 1 && (rest[0] === "enable" || rest[0] === "machine" || rest[0] === "reach")) ||
    (rest[0] === "billing" && rest.length === 2 && method === "POST") ||
    (rest[0] === "members" && rest.length === 3 && rest[2] === "cap" && method === "PUT")
  ) {
    return { requireAdmin: true, allowRunner: false };
  }
  return { requireAdmin: false, allowRunner: rest[0] === "sessions" };
};

const handleOrgCloudRoute = async (
  request: Request,
  env: CloudEnv,
  auth: Verified,
  url: URL,
  parts: readonly string[]
): Promise<Response> => {
  const orgId = parts[2];
  if (!orgId || !ID_RE.test(orgId)) return jsonError(404, "not_found", "Not found.");
  const rest = parts.slice(3);
  const method = request.method;

  if (auth.kind === "runner" && !isOrgCloudDevice(auth.deviceId)) {
    return jsonError(403, "forbidden", "Personal Cloud runners cannot access Organization Cloud.");
  }

  const perm = orgCloudRoutePolicy(method, rest);
  const access = await verifyOrgMemberAccess(env, auth, orgId, perm.requireAdmin, perm.allowRunner);
  if (access.denied) return access.denied;

  const { isAdmin, policies } = access;
  const orgCap = policies.orgCloudMemberMonthlyCreditCap;
  const features = orgFeatures(env, { userId: auth.userId, orgId });
  const offered =
    features.orgCloud ||
    env.ORG_CLOUD_ACCESS !== undefined ||
    cloudOffered(env, { userId: auth.userId, orgId });

  const caller =
    auth.kind === "runner" && auth.deviceId
      ? { orgId, userId: auth.userId, deviceId: auth.deviceId }
      : { orgId, userId: auth.userId };
  const ns = env.ORG_CLOUD_ACCOUNTS;
  const stub = ns ? orgAccountStub(ns, orgId, env) : undefined;
  const getStub = ns ? () => orgAccountStub(ns, orgId, env) : undefined;

  const decorateStatus = async (status: Awaited<ReturnType<OrgCloudAccount["status"]>>, enabledFlag: boolean) => {
    if (!status.ok) return status;
    const cap = stub
      ? await stub.memberCapStatus(auth.userId, orgCap)
      : { credits: 0, cap: orgCap };
    return {
      ok: true as const,
      value: {
        ...status.value,
        available: Boolean(status.value.available && offered && features.orgCloud),
        scope: "org" as const,
        orgCloudEnabled: enabledFlag,
        isAdmin,
        memberMonthlyCredits: cap.credits,
        memberMonthlyCap: cap.cap,
        features
      }
    };
  };

  if (rest.length === 0 && method === "GET") {
    if (!stub) {
      return json({
        state: "off",
        awakeSessions: 0,
        maxAwakeSessions: 0,
        available: false,
        machines: MACHINES,
        machine: parseMachine(undefined),
        reach: "devices",
        scope: "org",
        orgCloudEnabled: policies.orgCloudEnabled,
        isAdmin,
        memberMonthlyCredits: 0,
        memberMonthlyCap: orgCap,
        features
      });
    }
    const available = orgCloudAvailable(env) && offered && features.orgCloud;
    return rpc(async () => {
      const status = await stub.status(caller);
      const adjusted =
        status.ok && !available && status.value.state === "off"
          ? { ok: true as const, value: { ...status.value, available: false } }
          : status;
      return decorateStatus(adjusted, policies.orgCloudEnabled);
    });
  }

  if (rest[0] === "usage" && rest.length === 1 && method === "GET") {
    return handleUsageSubroute(stub, caller, url);
  }
  if (rest.length === 1 && rest[0] === "models" && method === "GET") {
    return handleModelsGetSubroute(getStub, caller);
  }
  if (rest.length === 1 && rest[0] === "plan-usage" && method === "GET") {
    return handlePlanUsageSubroute(getStub, caller);
  }
  if (rest.length === 1 && rest[0] === "models" && method === "POST") {
    return handleModelsPostSubroute(request, stub, caller);
  }
  if (rest[0] === "billing") {
    return handleBillingSubroute(request, env, stub, caller, url, rest, { scope: "org", isAdmin });
  }

  if (rest[0] === "members" && rest[1] === "usage" && rest.length === 2 && method === "GET") {
    const month = url.searchParams.get("month") ?? monthKey(Date.now());
    if (!isMonthKey(month)) return jsonError(400, "bad_request", "month must be YYYY-MM.");
    if (!stub) {
      return json({ month, orgCap, totalCredits: 0, members: [] });
    }
    const memberIds = await activeOrgMemberIds(env, orgId);
    return rpc(() => stub.memberUsage(caller, month, orgCap, memberIds));
  }

  if (rest[0] === "members" && rest[2] === "cap" && rest.length === 3 && method === "PUT") {
    const targetUserId = rest[1]!;
    if (!ID_RE.test(targetUserId)) return jsonError(400, "bad_request", "Bad userId.");
    const month = url.searchParams.get("month") ?? monthKey(Date.now());
    if (!isMonthKey(month)) return jsonError(400, "bad_request", "month must be YYYY-MM.");
    const body = await readJsonBody(request, MAX_RUNNER_BODY);
    if (
      !isObject(body) ||
      !("monthlyCreditCap" in body) ||
      (body.monthlyCreditCap !== null &&
        (typeof body.monthlyCreditCap !== "number" || !Number.isFinite(body.monthlyCreditCap) || body.monthlyCreditCap < 0))
    ) {
      return jsonError(400, "bad_request", "Expected {monthlyCreditCap: number | null}.");
    }
    if (!stub) return unavailable();
    const monthlyCreditCap = body.monthlyCreditCap;
    const memberIds = await activeOrgMemberIds(env, orgId);
    return rpc(async () => stub.setMemberCap(caller, targetUserId, monthlyCreditCap, orgCap, month, memberIds));
  }

  if (!stub) return unavailable();
  const edgeUrl = env.CLOUD_EDGE_URL ?? url.origin;

  if (rest.length === 0 && method === "DELETE") {
    return rpc(async () => {
      const result = await stub.destroy(caller);
      if (result.ok && env.ORG_ROOMS) {
        await callOrgRoom(env, orgId, (r) => r.setOrgCloudEnabled(false, auth.userId), { safeToRetry: false });
      }
      const adjusted = result.ok && !offered ? { ok: true as const, value: { ...result.value, available: false } } : result;
      return decorateStatus(adjusted, false);
    });
  }

  if (rest.length === 1 && rest[0] === "enable" && method === "POST") {
    if (!features.orgCloud) return featureDisabledResponse("orgCloud");
    if (!orgCloudAvailable(env)) return unavailable();
    return rpc(async () => {
      const result = await stub.enable(caller);
      if (result.ok && env.ORG_ROOMS) {
        await callOrgRoom(env, orgId, (r) => r.setOrgCloudEnabled(true, auth.userId), { safeToRetry: false });
      }
      return decorateStatus(result, result.ok ? true : policies.orgCloudEnabled);
    });
  }

  if (rest.length === 1 && rest[0] === "machine" && method === "PUT") {
    const body = await readJsonBody(request, MAX_RUNNER_BODY);
    const machine = isObject(body) ? machineName(body.machine) : undefined;
    if (!machine) return jsonError(400, "bad_request", BAD_MACHINE);
    return rpc(async () => decorateStatus(await stub.setDefaultMachine(caller, machine), policies.orgCloudEnabled));
  }

  if (rest.length === 1 && rest[0] === "reach" && method === "PUT") {
    const body = await readJsonBody(request, MAX_RUNNER_BODY);
    if (!isObject(body) || !isRunnerReach(body.reach)) return jsonError(400, "bad_request", BAD_REACH);
    const reach = body.reach;
    return rpc(async () => decorateStatus(await stub.setDefaultReach(caller, reach), policies.orgCloudEnabled));
  }

  if (rest[0] === "sessions") {
    const sessionRpc = <T>(run: () => Promise<CloudResult<T>>) =>
      rpc(async () => {
        const result = await run();
        return result.ok ? { ok: true as const, value: forClient(request, result.value) } : result;
      });
    if (rest.length === 1 && method === "GET") return sessionRpc(async () => stub.listSessions(caller));
    if (rest.length === 1 && method === "POST") {
      if (!features.orgCloud) return featureDisabledResponse("orgCloud");
      if (!orgCloudAvailable(env)) return unavailable();
      if (!policies.orgCloudEnabled) {
        return jsonError(403, "org_cloud_disabled", "Organization Cloud is disabled for this organization.");
      }
      if (!isEdgeOrigin(edgeUrl)) return jsonError(500, "misconfigured", "Bad CLOUD_EDGE_URL.");
      const body = await readJsonBody(request, MAX_RUNNER_BODY);
      if (!isObject(body)) return jsonError(400, "bad_request", "Body must be a JSON object.");
      if (auth.kind === "runner") {
        const { chatId, parentChatId, branch, config, childKind } = body;
        if (parentChatId === undefined) {
          return jsonError(403, "forbidden", "A Cloud machine starts sessions only for the chat it hosts.");
        }
        if (typeof chatId !== "string" || !ID_RE.test(chatId)) return jsonError(400, "bad_request", "Bad chatId.");
        if (typeof parentChatId !== "string" || !ID_RE.test(parentChatId)) return jsonError(400, "bad_request", "Bad parentChatId.");
        if (branch !== undefined && (typeof branch !== "string" || branch.length > 255)) return jsonError(400, "bad_request", "Bad branch.");
        if (config !== undefined && !isChildConfig(config)) {
          return jsonError(400, "bad_request", "Expected config {harness: codex | claude-code, …}.");
        }
        if (childKind !== undefined && !isChildKind(childKind)) {
          return jsonError(400, "bad_request", "Expected childKind 'side' or 'subagent'.");
        }
        return sessionRpc(() => stub.createChildSession(caller, chatId, parentChatId, edgeUrl, branch, config, childKind));
      }
      const { chatId, spaceId, repo, branch, reach } = body;
      if (typeof chatId !== "string" || !ID_RE.test(chatId)) return jsonError(400, "bad_request", "Bad chatId.");
      if (typeof spaceId !== "string" || !ID_RE.test(spaceId)) return jsonError(400, "bad_request", "Bad spaceId.");
      if (!isObject(repo)) return jsonError(400, "bad_request", "Expected repo {fullName, cloneUrl, defaultBranch}.");
      if (branch !== undefined && (typeof branch !== "string" || branch.length > 255)) {
        return jsonError(400, "bad_request", "Bad branch.");
      }
      if (reach !== undefined && !isRunnerReach(reach)) return jsonError(400, "bad_request", BAD_REACH);
      return sessionRpc(() =>
        stub.orgCreateSession(caller, chatId, spaceId, repo as unknown as RepoInput, edgeUrl, {
          ...(branch !== undefined ? { baseBranch: branch } : {}),
          ...(reach !== undefined ? { reach } : {}),
          orgCap
        })
      );
    }
    const chatId = rest[1];
    if (!chatId || !ID_RE.test(chatId)) return jsonError(404, "not_found", "Not found.");
    if (rest.length === 2 && method === "DELETE") {
      return sessionRpc(() => stub.orgDeleteSession(caller, chatId, { isAdmin }));
    }
    if (rest.length === 3 && method === "POST") {
      if (rest[2] === "wake") {
        const body = await readJsonBody(request, MAX_RUNNER_BODY);
        const picked = machineOfBody(body);
        if (picked === "bad") return jsonError(400, "bad_request", BAD_MACHINE);
        const wake = isObject(body) && body.wake === false ? false : true;
        if (wake && !features.orgCloud) return featureDisabledResponse("orgCloud");
        if (wake && !policies.orgCloudEnabled) {
          return jsonError(403, "org_cloud_disabled", "Organization Cloud is disabled for this organization.");
        }
        const options = { ...picked, ...(!wake ? { wake: false } : {}), orgCap, ...(wake ? { edgeUrl } : {}) };
        return sessionRpc(() => stub.orgWakeSession(caller, chatId, options));
      }
      if (rest[2] === "sleep") return sessionRpc(() => stub.sleepSession(caller, chatId));
      if (rest[2] === "reach") {
        const body = await readJsonBody(request, MAX_RUNNER_BODY);
        if (!isObject(body) || !isRunnerReach(body.reach)) return jsonError(400, "bad_request", BAD_REACH);
        const reach = body.reach;
        return sessionRpc(() => stub.setSessionReach(caller, chatId, reach));
      }
      if (rest[2] === "retry") {
        if (!features.orgCloud) return featureDisabledResponse("orgCloud");
        if (!policies.orgCloudEnabled) {
          return jsonError(403, "org_cloud_disabled", "Organization Cloud is disabled for this organization.");
        }
        if (!isEdgeOrigin(edgeUrl)) return jsonError(500, "misconfigured", "Bad CLOUD_EDGE_URL.");
        const picked = machineOfBody(await readJsonBody(request, MAX_RUNNER_BODY));
        if (picked === "bad") return jsonError(400, "bad_request", BAD_MACHINE);
        return sessionRpc(() => stub.orgRetrySession(caller, chatId, edgeUrl, { ...picked, orgCap }));
      }
    }
  }
  return jsonError(404, "not_found", "Not found.");
};

const isChildConfig = (config: unknown): config is Record<string, unknown> =>
  isObject(config) &&
  (config.harness === "codex" || config.harness === "claude-code") &&
  JSON.stringify(config).length <= 4096;

const isChildKind = (value: unknown): value is "side" | "subagent" =>
  value === "side" || value === "subagent";
