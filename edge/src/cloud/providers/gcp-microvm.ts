import { renderSessionEnvFile, type SessionEnv } from "../install-script";
import {
  SandboxError,
  type CreateSandbox,
  type ExecResult,
  type ListedSandbox,
  type SandboxAction,
  type SandboxCapabilities,
  type SandboxErrorKind,
  type SandboxFailure,
  type SandboxInfo,
  type SandboxMachine,
  type SandboxProvider,
  type SandboxState,
  type SandboxUsage
} from "../sandbox-provider";

export type MicrovmFetch = (input: string, init?: RequestInit) => Promise<Response>;

export interface GcpMicrovmConfig {
  /** Base HTTPS URL of the Firecracker microVM host (e.g. Cloudflare Tunnel hostname). */
  readonly hostUrl: string;
  /** Shared HMAC-SHA256 signing secret matching `GCP_MICROVM_AUTH_SECRET` on the host. */
  readonly authSecret: string;
  readonly timeoutMs?: number;
  readonly fetch?: MicrovmFetch;
  readonly now?: () => number;
}

const PROVIDER = "gcp-microvm";
export const DEFAULT_MICROVM_TIMEOUT_MS = 30_000;
export const MICROVM_TS_HEADER = "x-cielon-ts";
export const MICROVM_SIG_HEADER = "x-cielon-sig";

type RequiredSessionEnvKey = Exclude<keyof SessionEnv, "ZERON_CLOUD_REPO_MIRROR_URL">;

const SESSION_ENV_KEYS: readonly RequiredSessionEnvKey[] = [
  "ZERON_RUNNER_ENROLL",
  "CIELON_EDGE_URL",
  "ZERON_DEVICE_NAME",
  "ZERON_DEVICE_PLATFORM",
  "ZERON_CLOUD_ACCOUNT",
  "ZERON_CLOUD_CHAT",
  "ZERON_CLOUD_REPO",
  "ZERON_CLOUD_PATH",
  "ZERON_CLOUD_BRANCH"
];

const toSessionEnv = (env: Record<string, string>): SessionEnv => {
  const out = {} as Record<RequiredSessionEnvKey, string> & { ZERON_CLOUD_REPO_MIRROR_URL?: string };
  for (const key of SESSION_ENV_KEYS) {
    const val = env[key];
    if (typeof val !== "string" || !val) {
      throw new SandboxError("fatal", `Missing required sandbox env ${key}`, "missing_env", PROVIDER, "create");
    }
    out[key] = val;
  }
  const mirror = env.ZERON_CLOUD_REPO_MIRROR_URL?.trim();
  if (mirror) out.ZERON_CLOUD_REPO_MIRROR_URL = mirror;
  return out as SessionEnv;
};

export const buildMicrovmEnvB64 = (env: Record<string, string>): string => btoa(renderSessionEnvFile(toSessionEnv(env)));

const toHex = (bytes: ArrayBuffer | Uint8Array): string => {
  const arr = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let out = "";
  for (let i = 0; i < arr.length; i++) {
    out += arr[i]!.toString(16).padStart(2, "0");
  }
  return out;
};

/** Compute `x-cielon-sig` matching `crates/microvm-host/src/auth.rs::sign_request` byte-for-byte. */
export const signMicrovmRequest = async (
  secret: string,
  tsMs: number,
  method: string,
  pathAndQuery: string,
  body: string
): Promise<string> => {
  const encoder = new TextEncoder();
  const bodyHash = toHex(await crypto.subtle.digest("SHA-256", encoder.encode(body)));
  const canonical = `${tsMs}\n${method.toUpperCase()}\n${pathAndQuery}\n${bodyHash}`;
  const key = await crypto.subtle.importKey(
    "raw",
    encoder.encode(secret.trim()),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const sig = await crypto.subtle.sign("HMAC", key, encoder.encode(canonical));
  return toHex(sig);
};

interface HostErrorBody {
  readonly code?: unknown;
  readonly message?: unknown;
  readonly retryable?: unknown;
  readonly failure?: unknown;
}

const str = (v: unknown): string | undefined => (typeof v === "string" && v ? v : undefined);

const parseFailure = (raw: unknown): SandboxFailure | undefined => {
  if (typeof raw !== "object" || raw === null) return undefined;
  const rec = raw as Record<string, unknown>;
  if (rec.kind === "disk_too_small") {
    const needed = typeof rec.neededGiB === "number" && Number.isFinite(rec.neededGiB) ? rec.neededGiB : undefined;
    return needed === undefined ? { kind: "disk_too_small" } : { kind: "disk_too_small", neededGiB: needed };
  }
  if (rec.kind === "data_expired") return { kind: "data_expired" };
  return undefined;
};

export const microvmState = (raw: unknown): SandboxState => {
  switch (typeof raw === "string" ? raw.toLowerCase() : "") {
    case "ready":
      return "ready";
    case "provisioning":
      return "provisioning";
    case "stopping":
      return "stopping";
    case "stopped":
      return "stopped";
    case "deleted":
      return "deleted";
    case "error":
      return "error";
    default:
      return "provisioning";
  }
};

export const microvmErrorKind = (status: number, code: string, retryable?: boolean): SandboxErrorKind => {
  if (status === 404 || code === "not_found") return "notFound";
  if (status === 401 || status === 403) return "config";
  if (retryable === true) return "retryable";
  if (status === 0 || status === 408 || status === 425 || status === 429 || status >= 500) return "retryable";
  if (status === 409 || status === 412) return "conflict";
  return "fatal";
};

export const normalizeHostUrl = (raw: string): string => {
  const trimmed = raw.trim().replace(/\/+$/, "");
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new SandboxError("config", "GCP_MICROVM_HOST_URL must be a valid URL", "bad_host_url", PROVIDER);
  }
  if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
    throw new SandboxError("config", "GCP_MICROVM_HOST_URL must use https or http", "bad_host_url", PROVIDER);
  }
  if (parsed.search || parsed.hash) {
    throw new SandboxError("config", "GCP_MICROVM_HOST_URL must not include a query string or fragment", "bad_host_url", PROVIDER);
  }
  const basePath = parsed.pathname.replace(/\/+$/, "");
  return `${parsed.origin}${basePath}`;
};

export class GcpMicrovmProvider implements SandboxProvider {
  readonly name = PROVIDER;
  readonly capabilities: SandboxCapabilities = {
    ttlRequired: false,
    maxTtlSeconds: null,
    supportsExec: false,
    supportsSuspend: true
  };

  private readonly hostUrl: string;
  private readonly authSecret: string;
  private readonly timeoutMs: number;
  private readonly doFetch: MicrovmFetch;
  private readonly now: () => number;

  constructor(config: GcpMicrovmConfig) {
    this.hostUrl = normalizeHostUrl(config.hostUrl);
    this.authSecret = config.authSecret.trim();
    if (!this.authSecret) {
      throw new SandboxError("config", "GCP_MICROVM_AUTH_SECRET is empty", "missing_auth_secret", PROVIDER);
    }
    this.timeoutMs =
      typeof config.timeoutMs === "number" && Number.isFinite(config.timeoutMs) && config.timeoutMs > 0
        ? config.timeoutMs
        : DEFAULT_MICROVM_TIMEOUT_MS;
    this.doFetch = config.fetch ?? ((input, init) => fetch(input, init));
    this.now = config.now ?? Date.now;
  }

  private async request<T>(method: string, pathAndQuery: string, action: SandboxAction, body?: unknown): Promise<T> {
    const serialized = body === undefined ? "" : JSON.stringify(body);
    const tsMs = this.now();
    const targetUrl = new URL(`${this.hostUrl}${pathAndQuery}`);
    // Sign the exact HTTP request path + query (including any base path on hostUrl)
    // so the signature matches `crates/microvm-host/src/auth.rs::verify_request`.
    const signedPathAndQuery = `${targetUrl.pathname}${targetUrl.search}`;
    const signature = await signMicrovmRequest(this.authSecret, tsMs, method, signedPathAndQuery, serialized);
    let response: Response;
    try {
      response = await this.doFetch(targetUrl.toString(), {
        method,
        signal: AbortSignal.timeout(this.timeoutMs),
        headers: {
          accept: "application/json",
          [MICROVM_TS_HEADER]: String(tsMs),
          [MICROVM_SIG_HEADER]: signature,
          ...(body === undefined ? {} : { "content-type": "application/json" })
        },
        body: body === undefined ? undefined : serialized
      });
    } catch (e) {
      throw new SandboxError("retryable", `GCP microVM host unreachable: ${String(e)}`, "network", PROVIDER, action);
    }

    const text = await response.text();
    let parsed: unknown;
    try {
      parsed = text ? JSON.parse(text) : {};
    } catch {
      parsed = undefined;
    }

    if (!response.ok) {
      const envelope = (typeof parsed === "object" && parsed !== null ? parsed : {}) as HostErrorBody;
      const code = str(envelope.code) ?? `http_${response.status}`;
      const message = str(envelope.message) ?? (text.slice(0, 200) || `HTTP ${response.status}`);
      const retryable = typeof envelope.retryable === "boolean" ? envelope.retryable : undefined;
      const failure = parseFailure(envelope.failure);
      throw new SandboxError(microvmErrorKind(response.status, code, retryable), message, code, PROVIDER, action, failure);
    }
    if (parsed === undefined) {
      throw new SandboxError("retryable", "GCP microVM host returned a non-JSON reply", "invalid_json_response", PROVIDER, action);
    }
    return parsed as T;
  }

  async create(request: CreateSandbox): Promise<{ readonly sandboxId: string; readonly createdAt?: number }> {
    const envFileB64 = buildMicrovmEnvB64(request.env);
    const reply = await this.request<{ readonly sandboxId?: string; readonly createdAt?: number }>(
      "POST",
      "/v1/sandboxes",
      "create",
      {
        idempotencyKey: request.idempotencyKey,
        machine: request.machine,
        envFileB64,
        ...(request.from ? { template: request.from } : {})
      }
    );
    const sandboxId = str(reply.sandboxId);
    if (!sandboxId) {
      throw new SandboxError("retryable", "GCP microVM host reply missing sandboxId", "invalid_response", PROVIDER, "create");
    }
    return typeof reply.createdAt === "number" ? { sandboxId, createdAt: reply.createdAt } : { sandboxId };
  }

  async get(sandboxId: string): Promise<SandboxInfo> {
    try {
      const reply = await this.request<{
        readonly state?: unknown;
        readonly stoppedAt?: unknown;
        readonly error?: unknown;
        readonly failure?: unknown;
      }>("GET", `/v1/sandboxes/${encodeURIComponent(sandboxId)}`, "read");
      const state = microvmState(reply.state);
      const stoppedAt = typeof reply.stoppedAt === "number" ? reply.stoppedAt : undefined;
      const error = str(reply.error);
      const failure = parseFailure(reply.failure);
      return {
        state,
        ...(stoppedAt === undefined ? {} : { stoppedAt }),
        ...(error === undefined ? {} : { error }),
        ...(failure === undefined ? {} : { failure })
      };
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return { state: "deleted" };
      throw e;
    }
  }

  async suspend(sandboxId: string): Promise<void> {
    try {
      await this.request("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/suspend`, "stop");
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return;
      throw e;
    }
  }

  async stop(sandboxId: string): Promise<void> {
    try {
      await this.request("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/stop`, "stop");
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return;
      throw e;
    }
  }

  async resume(
    sandboxId: string,
    options: { readonly ttlSeconds: number | null; readonly machine?: SandboxMachine }
  ): Promise<void> {
    await this.request(
      "POST",
      `/v1/sandboxes/${encodeURIComponent(sandboxId)}/resume`,
      "resume",
      options.machine ? { machine: options.machine } : {}
    );
  }

  async reset(sandboxId: string): Promise<void> {
    await this.request("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/reset`, "resume");
  }

  async clearBootstrap(sandboxId: string): Promise<void> {
    try {
      await this.request("POST", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/clear-bootstrap`, "update");
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return;
      console.warn("gcp-microvm clearBootstrap failed:", String(e));
    }
  }

  async delete(sandboxId: string): Promise<{ readonly operationId?: string }> {
    try {
      await this.request("DELETE", `/v1/sandboxes/${encodeURIComponent(sandboxId)}`, "delete");
      return {};
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return {};
      throw e;
    }
  }

  async extendTtl(_sandboxId: string, _ttlSeconds: number | null): Promise<void> {
    // MicroVMs have no provider TTL; Cielon's CLOUD_IDLE_MINUTES drives suspend.
  }

  async exec(_sandboxId: string, _options: { readonly command: string; readonly timeoutSeconds: number }): Promise<ExecResult> {
    throw new SandboxError(
      "config",
      "GCP microVM sandboxes disable remote exec for security; lifecycle runs via MMDS and systemd",
      "exec_unsupported",
      PROVIDER,
      "exec"
    );
  }

  async usage(sandboxId: string, window: { readonly since: number; readonly until: number }): Promise<SandboxUsage> {
    const qs = new URLSearchParams({
      since: String(Math.floor(window.since)),
      until: String(Math.floor(window.until))
    });
    const reply = await this.request<{
      readonly seconds?: unknown;
      readonly dollars?: unknown;
      readonly machine?: unknown;
      readonly running?: unknown;
    }>("GET", `/v1/sandboxes/${encodeURIComponent(sandboxId)}/usage?${qs}`, "usage");
    return {
      seconds: typeof reply.seconds === "number" && Number.isFinite(reply.seconds) ? reply.seconds : 0,
      dollars: typeof reply.dollars === "number" && Number.isFinite(reply.dollars) ? reply.dollars : 0,
      machine: str(reply.machine) ?? "default",
      running: reply.running === true
    };
  }

  async *list(): AsyncIterable<ListedSandbox> {
    const reply = await this.request<{
      readonly sandboxes?: readonly {
        readonly sandboxId?: unknown;
        readonly state?: unknown;
        readonly createdAt?: unknown;
      }[];
    }>("GET", "/v1/sandboxes", "list");
    for (const item of reply.sandboxes ?? []) {
      const sandboxId = str(item.sandboxId);
      if (!sandboxId) continue;
      const createdAt = typeof item.createdAt === "number" ? item.createdAt : undefined;
      yield {
        sandboxId,
        state: microvmState(item.state),
        ...(createdAt === undefined ? {} : { createdAt })
      };
    }
  }
}
