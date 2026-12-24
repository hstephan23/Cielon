import { installCommand, renderSessionEnvFile, type SessionEnv } from "../install-script";
import { machineSpec } from "../policy";
import {
  SandboxError,
  type CreateSandbox,
  type ExecResult,
  type ListedSandbox,
  type SandboxAction,
  type SandboxCapabilities,
  type SandboxErrorKind,
  type SandboxInfo,
  type SandboxMachine,
  type SandboxProvider,
  type SandboxState,
  type SandboxUsage
} from "../sandbox-provider";
import { GcpTokenProvider, type GcpAuthFetch } from "./gcp-auth";

export type GcpFetch = GcpAuthFetch;

export type GcpSleepMode = "suspend" | "stop";

export interface GcpConfig {
  readonly projectId: string;
  readonly zone: string;
  readonly subnetwork: string;
  readonly serviceAccountKey: string;
  readonly image?: string;
  readonly diskType?: string;
  readonly machineTypes?: Partial<Record<SandboxMachine, string>>;
  readonly sleepMode?: GcpSleepMode;
  readonly base?: string;
  readonly tokenUri?: string;
  readonly fetch?: GcpFetch;
  readonly now?: () => number;
}

const PROVIDER = "gcp";
const DEFAULT_BASE = "https://compute.googleapis.com/compute/v1";
const GCP_API_TIMEOUT_MS = 30_000;
export const DEFAULT_GCP_ZONE = "us-west1-b";
export const DEFAULT_GCP_IMAGE = "projects/ubuntu-os-cloud/global/images/family/ubuntu-2404-lts-amd64";
export const DEFAULT_GCP_DISK_TYPE = "pd-balanced";
export const GCP_MANAGED_LABEL_KEY = "managed-by";
export const GCP_MANAGED_LABEL_VALUE = "cielon-cloud";
export const GCP_POOL_LABEL_VALUE = "cielon-cloud-pool";
export const GCP_POOL_STATE_LABEL_KEY = "cielon-pool";
export const GCP_MACHINE_LABEL_KEY = "cielon-machine";
export const GCP_SANDBOX_TAG = "cielon-sandbox";
export const GCP_SESSION_ENV_META_KEY = "cielon-session-env";
export const GCP_CLAIM_META_KEY = "cielon-claim";
export const GCP_POOL_WAIT_META_KEY = "cielon-pool-wait";

const BOOTSTRAP_META_KEYS = new Set([
  "startup-script",
  GCP_SESSION_ENV_META_KEY,
  GCP_CLAIM_META_KEY,
  GCP_POOL_WAIT_META_KEY
]);

const SUSPEND_UNSUPPORTED_PREFIXES = ["e2-", "f1-", "g1-", "t2a-", "t2d-", "a2-", "a3-", "g2-"];

/** GCE suspend/resume (ACPI S3 RAM freeze) works on N1/N2/N2D/N4/C2/C2D/C3/C3D/C4/M1-M3
 *  (including Shielded VMs), and is NOT supported on E2/T2/GPU families. */
export const gcpSupportsSuspend = (machineType: string): boolean => {
  const leaf = machineType.trim().split("/").pop()?.toLowerCase() ?? "";
  if (!leaf) return false;
  return !SUSPEND_UNSUPPORTED_PREFIXES.some((prefix) => leaf.startsWith(prefix));
};

export const DEFAULT_GCP_MACHINE_TYPES: Readonly<Record<SandboxMachine, string>> = {
  small: "e2-medium",
  default: "e2-standard-4",
  large: "e2-standard-8",
  xlarge: "e2-standard-16"
};

const DEFAULT_DISK_GIB: Readonly<Record<SandboxMachine, number>> = {
  small: 50,
  default: 50,
  large: 110,
  xlarge: 250
};

/** Estimated us-west1 on-demand USD/hour list rates for metering visibility. */
const HOURLY_USD: Readonly<Record<SandboxMachine, number>> = {
  small: 0.0335,
  default: 0.134,
  large: 0.268,
  xlarge: 0.536
};

const FAMILY_HOURLY_USD: Readonly<Record<string, number>> = {
  "e2-medium": 0.0335,
  "e2-standard-4": 0.134,
  "e2-standard-8": 0.268,
  "e2-standard-16": 0.536,
  "n4-standard-2": 0.095,
  "n4-standard-4": 0.19,
  "n4-standard-8": 0.38,
  "n4-standard-16": 0.76,
  "c3-standard-4": 0.2088,
  "c3-standard-8": 0.4176,
  "c3-standard-22": 1.1484,
  "n2-standard-2": 0.0971,
  "n2-standard-4": 0.1942,
  "n2-standard-8": 0.3885,
  "n2-standard-16": 0.777
};

interface GcpMetadataItem {
  readonly key: string;
  readonly value?: string;
}

interface GcpInstance {
  readonly name: string;
  readonly status?: string;
  readonly machineType?: string;
  readonly creationTimestamp?: string;
  readonly lastStartTimestamp?: string;
  readonly lastStopTimestamp?: string;
  readonly labels?: Readonly<Record<string, string>>;
  readonly labelFingerprint?: string;
  readonly metadata?: {
    readonly fingerprint?: string;
    readonly items?: readonly GcpMetadataItem[];
  };
}

interface GcpOperation {
  readonly name?: string;
  readonly status?: string;
  readonly error?: { readonly errors?: readonly { readonly code?: string; readonly message?: string }[] };
}

interface GcpErrorEnvelope {
  readonly error?: {
    readonly code?: number;
    readonly message?: string;
    readonly status?: string;
    readonly errors?: readonly { readonly reason?: string; readonly message?: string }[];
  };
}

const str = (v: unknown): string | undefined => (typeof v === "string" ? v : undefined);

const parseTime = (value: string | null | undefined): number | undefined => {
  const t = Date.parse(value ?? "");
  return Number.isFinite(t) ? t : undefined;
};

export const regionFromZone = (zone: string): string => {
  const idx = zone.lastIndexOf("-");
  return idx > 0 ? zone.slice(0, idx) : zone;
};

export const resolveSubnetwork = (projectId: string, zone: string, raw: string): string => {
  const trimmed = raw.trim();
  if (trimmed.startsWith("https://") || trimmed.startsWith("projects/")) return trimmed;
  if (trimmed.startsWith("regions/")) return `projects/${projectId}/${trimmed}`;
  return `projects/${projectId}/regions/${regionFromZone(zone)}/subnetworks/${trimmed}`;
};

export const resolveImage = (projectId: string, defaultImage: string, from?: string): string => {
  const raw = from?.trim();
  if (!raw) return defaultImage;
  if (raw.startsWith("https://") || raw.startsWith("projects/")) return raw;
  if (raw.startsWith("global/")) return `projects/${projectId}/${raw}`;
  if (raw.startsWith("family/")) return `projects/${projectId}/global/images/${raw}`;
  return `projects/${projectId}/global/images/${raw}`;
};

export const gcpState = (status: string | undefined): SandboxState => {
  switch (status?.toUpperCase()) {
    case "RUNNING":
      return "ready";
    case "PROVISIONING":
    case "STAGING":
    case "REPAIRING":
      return "provisioning";
    case "STOPPING":
    case "SUSPENDING":
      return "stopping";
    case "TERMINATED":
    case "STOPPED":
    case "SUSPENDED":
      return "stopped";
    default:
      return "provisioning";
  }
};

const RETRYABLE_REASONS = new Set([
  "rateLimitExceeded",
  "userRateLimitExceeded",
  "backendError",
  "internalError",
  "ZONE_RESOURCE_POOL_EXHAUSTED",
  "ZONE_RESOURCE_POOL_EXHAUSTED_WITH_DETAILS",
  "resourceInUseByAnotherOperation",
  "operationInProgress"
]);

const CONFIG_REASONS = new Set([
  "forbidden",
  "insufficientPermissions",
  "accessNotConfigured",
  "QUOTA_EXCEEDED",
  "authError",
  "invalidCredentials"
]);

export const gcpErrorKind = (status: number, reason: string): SandboxErrorKind => {
  if (RETRYABLE_REASONS.has(reason)) return "retryable";
  if (CONFIG_REASONS.has(reason)) return "config";
  if (status === 404 || reason === "notFound") return "notFound";
  if (status === 401 || status === 403) return "config";
  if (status === 0 || status === 408 || status === 425 || status === 429 || status >= 500) return "retryable";
  if (status === 409 || status === 412 || reason === "alreadyExists" || reason === "conditionNotMet") return "conflict";
  return "fatal";
};

export const gcpInstanceName = async (idempotencyKey: string): Promise<string> => {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(idempotencyKey));
  const hex = Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("").slice(0, 24);
  return `cielon-sbx-${hex}`;
};

export const gcpPoolInstanceName = async (idempotencyKey: string): Promise<string> => {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(idempotencyKey));
  const hex = Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("").slice(0, 20);
  return `cielon-pool-${hex}`;
};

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

/** Base64-encoded validated EnvironmentFile payload read directly by
 *  `cielon-gcp-bootstrap.service` on baked images (~1s boot, no guest-agent delay). */
export const buildGcpSessionEnvMetadata = (env: Record<string, string>): string =>
  btoa(renderSessionEnvFile(toSessionEnv(env)));

/** Idempotent GCE startup-script running as root on boot; bootstraps the non-root
 *  `user` account and runs the standard validated Cielon Cloud install command
 *  (exits immediately when `cielon-gcp-bootstrap.service` already provisioned the VM). */
export const buildGcpStartupScript = (env: Record<string, string>): string => {
  const sessionEnv = toSessionEnv(env);
  const cmd = installCommand(sessionEnv, { useBaked: true });
  const cmdB64 = btoa(cmd);
  return [
    "#!/bin/sh",
    "set -eu",
    "MARKER=/home/user/.cielon-app/.gcp-bootstrapped",
    'if [ -f "$MARKER" ]; then exit 0; fi',
    'if ! id -u user >/dev/null 2>&1; then useradd -m -s /bin/bash user; fi',
    'mkdir -p /etc/sudoers.d',
    "printf 'user ALL=(ALL) NOPASSWD:ALL\\n' >/etc/sudoers.d/cielon-user",
    "chmod 0440 /etc/sudoers.d/cielon-user",
    "if ! command -v curl >/dev/null 2>&1 || ! command -v git >/dev/null 2>&1 || ! command -v unzip >/dev/null 2>&1 || ! /sbin/ldconfig -p 2>/dev/null | grep -q 'libasound\\.so\\.2'; then",
    "  export DEBIAN_FRONTEND=noninteractive",
    "  apt-get update -qq",
    "  apt-get install -y -qq --no-install-recommends curl ca-certificates git tar unzip libasound2t64 >/dev/null || apt-get install -y -qq --no-install-recommends curl ca-certificates git tar unzip libasound2 >/dev/null",
    "fi",
    'SCRIPT_FILE="$(mktemp /tmp/cielon-install.XXXXXX)"',
    'trap \'rm -f "$SCRIPT_FILE"\' EXIT',
    `printf %s '${cmdB64}' | base64 -d >"$SCRIPT_FILE"`,
    'chown user:user "$SCRIPT_FILE"',
    'chmod 0700 "$SCRIPT_FILE"',
    'su - user -c "CIELON_CLOUD_HOME=/home/user sh \'$SCRIPT_FILE\'"',
    "install -d -o user -g user -m 0700 /home/user/.cielon-app",
    'su - user -c "touch /home/user/.cielon-app/.gcp-bootstrapped"'
  ].join("\n");
};

const BASE_METADATA_ITEMS: readonly GcpMetadataItem[] = [
  { key: "block-project-ssh-keys", value: "TRUE" },
  { key: "enable-oslogin", value: "FALSE" }
];

const machineFromInstance = (
  inst: GcpInstance,
  machineTypes: Readonly<Record<SandboxMachine, string>>
): SandboxMachine => {
  const fromLabel = inst.labels?.[GCP_MACHINE_LABEL_KEY];
  if (fromLabel === "small" || fromLabel === "default" || fromLabel === "large" || fromLabel === "xlarge") {
    return fromLabel;
  }
  const typeLeaf = inst.machineType?.split("/").pop();
  if (typeLeaf) {
    for (const [size, gcpType] of Object.entries(machineTypes) as [SandboxMachine, string][]) {
      if (gcpType === typeLeaf) return size;
    }
  }
  return "default";
};

export class GcpProvider implements SandboxProvider {
  readonly name = PROVIDER;
  readonly capabilities: SandboxCapabilities;

  private readonly projectId: string;
  private readonly zone: string;
  private readonly subnetwork: string;
  private readonly image: string;
  private readonly diskType: string;
  private readonly machineTypes: Readonly<Record<SandboxMachine, string>>;
  private readonly sleepMode: GcpSleepMode;
  private readonly base: string;
  private readonly doFetch: GcpFetch;
  private readonly now: () => number;
  private readonly tokens: GcpTokenProvider;

  constructor(config: GcpConfig) {
    this.projectId = config.projectId.trim();
    this.zone = config.zone.trim();
    this.subnetwork = resolveSubnetwork(this.projectId, this.zone, config.subnetwork);
    this.image = resolveImage(this.projectId, DEFAULT_GCP_IMAGE, config.image);
    this.diskType = config.diskType?.trim() || DEFAULT_GCP_DISK_TYPE;
    this.machineTypes = { ...DEFAULT_GCP_MACHINE_TYPES, ...config.machineTypes };
    this.sleepMode = config.sleepMode ?? (gcpSupportsSuspend(this.machineTypes.default) ? "suspend" : "stop");
    this.capabilities = {
      ttlRequired: false,
      maxTtlSeconds: null,
      supportsExec: false,
      supportsSuspend: this.sleepMode === "suspend"
    };
    this.base = (config.base ?? DEFAULT_BASE).replace(/\/+$/, "");
    this.doFetch = config.fetch ?? ((input, init) => fetch(input, init));
    this.now = config.now ?? Date.now;
    this.tokens = new GcpTokenProvider({
      serviceAccountKey: config.serviceAccountKey,
      ...(config.tokenUri ? { tokenUri: config.tokenUri } : {}),
      fetch: this.doFetch,
      now: this.now
    });
  }

  private zonePath(suffix = ""): string {
    return `/projects/${encodeURIComponent(this.projectId)}/zones/${encodeURIComponent(this.zone)}${suffix}`;
  }

  private instancePath(sandboxId: string, suffix = ""): string {
    return this.zonePath(`/instances/${encodeURIComponent(sandboxId)}${suffix}`);
  }

  private async request<T>(
    method: string,
    path: string,
    action: SandboxAction,
    body?: unknown
  ): Promise<T> {
    for (let attempt = 0; attempt < 2; attempt++) {
      const token = await this.tokens.getAccessToken(attempt > 0);
      let response: Response;
      try {
        response = await this.doFetch(`${this.base}${path}`, {
          method,
          signal: AbortSignal.timeout(GCP_API_TIMEOUT_MS),
          headers: {
            authorization: `Bearer ${token}`,
            accept: "application/json",
            ...(body === undefined ? {} : { "content-type": "application/json" })
          },
          body: body === undefined ? undefined : JSON.stringify(body)
        });
      } catch (e) {
        throw new SandboxError("retryable", `GCP Compute API unreachable: ${String(e)}`, "network", PROVIDER, action);
      }
      if (response.status === 401 && attempt === 0) {
        this.tokens.invalidate();
        continue;
      }
      const text = await response.text();
      let parsed: unknown;
      try {
        parsed = text ? JSON.parse(text) : {};
      } catch {
        parsed = undefined;
      }
      if (!response.ok) {
        const envelope = (parsed ?? {}) as GcpErrorEnvelope;
        const reason =
          str(envelope.error?.errors?.[0]?.reason) ??
          str(envelope.error?.status) ??
          `http_${response.status}`;
        const message =
          str(envelope.error?.message) ??
          str(envelope.error?.errors?.[0]?.message) ??
          (text.slice(0, 200) || `HTTP ${response.status}`);
        throw new SandboxError(gcpErrorKind(response.status, reason), message, reason, PROVIDER, action);
      }
      if (parsed === undefined) {
        throw new SandboxError("retryable", "GCP Compute API returned a non-JSON reply", "invalid_json_response", PROVIDER, action);
      }
      return parsed as T;
    }
    throw new SandboxError("config", "GCP authentication failed after retry", "unauthorized", PROVIDER, action);
  }

  private async waitZoneOperation(opName: string, action: SandboxAction, maxPolls = 15): Promise<void> {
    const leaf = opName.split("/").pop() ?? opName;
    for (let i = 0; i < maxPolls; i++) {
      const op = await this.request<GcpOperation>("GET", this.zonePath(`/operations/${encodeURIComponent(leaf)}`), action);
      if (op.status === "DONE") {
        const err = op.error?.errors?.[0];
        if (err) {
          const code = err.code ?? "operation_failed";
          throw new SandboxError(gcpErrorKind(400, code), err.message ?? code, code, PROVIDER, action);
        }
        return;
      }
      await new Promise((resolve) => setTimeout(resolve, i < 2 ? 200 : 1_000));
    }
    throw new SandboxError("retryable", `GCP zone operation ${leaf} did not complete in time`, "operation_timeout", PROVIDER, action);
  }

  async create(request: CreateSandbox): Promise<{ readonly sandboxId: string; readonly createdAt?: number }> {
    const sandboxId = await gcpInstanceName(request.idempotencyKey);
    const machineType = this.machineTypes[request.machine] ?? DEFAULT_GCP_MACHINE_TYPES.default;
    const diskSizeGb = String(DEFAULT_DISK_GIB[request.machine] ?? DEFAULT_DISK_GIB.default);
    const sourceImage = resolveImage(this.projectId, this.image, request.from);
    const sessionEnvMeta = buildGcpSessionEnvMetadata(request.env);
    const startupScript = buildGcpStartupScript(request.env);

    const payload = {
      name: sandboxId,
      machineType: `zones/${this.zone}/machineTypes/${machineType}`,
      labels: {
        [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE,
        [GCP_MACHINE_LABEL_KEY]: request.machine
      },
      tags: { items: [GCP_SANDBOX_TAG] },
      disks: [
        {
          boot: true,
          autoDelete: true,
          initializeParams: {
            sourceImage,
            diskSizeGb,
            diskType: `zones/${this.zone}/diskTypes/${this.diskType}`
          }
        }
      ],
      // Private VPC only — no external IP (outbound internet via Cloud NAT).
      networkInterfaces: [
        {
          subnetwork: this.subnetwork
        }
      ],
      // Zero GCP IAM permissions inside the sandbox VM.
      serviceAccounts: [],
      shieldedInstanceConfig: {
        enableSecureBoot: true,
        enableVtpm: true,
        enableIntegrityMonitoring: true
      },
      metadata: {
        items: [
          ...BASE_METADATA_ITEMS,
          { key: GCP_SESSION_ENV_META_KEY, value: sessionEnvMeta },
          { key: "startup-script", value: startupScript }
        ]
      }
    };

    try {
      await this.request<GcpOperation>("POST", this.zonePath("/instances"), "create", payload);
      return { sandboxId, createdAt: this.now() };
    } catch (e) {
      if (e instanceof SandboxError && e.providerCode === "alreadyExists") {
        const existing = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "read");
        const createdAt = parseTime(existing.creationTimestamp);
        return createdAt === undefined ? { sandboxId } : { sandboxId, createdAt };
      }
      throw e;
    }
  }

  async get(sandboxId: string): Promise<SandboxInfo> {
    try {
      const inst = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "read");
      const state = gcpState(inst.status);
      const stoppedAt = state === "stopped" ? parseTime(inst.lastStopTimestamp) : undefined;
      return {
        state,
        ...(stoppedAt === undefined ? {} : { stoppedAt })
      };
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return { state: "deleted" };
      throw e;
    }
  }

  async stop(sandboxId: string): Promise<void> {
    try {
      await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/stop"), "stop");
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return;
      throw e;
    }
  }

  async suspend(sandboxId: string): Promise<void> {
    if (this.sleepMode !== "suspend") {
      await this.stop(sandboxId);
      return;
    }
    try {
      await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/suspend"), "stop");
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return;
      // Mixed deployments (e.g. e2-medium small + n4-standard-4 default) fall back
      // cleanly to cold stop when a specific VM's machine family cannot suspend.
      if (
        e instanceof SandboxError &&
        e.kind === "fatal" &&
        /suspend|not supported|unsupported|e2/i.test(`${e.providerCode} ${e.message}`)
      ) {
        await this.stop(sandboxId);
        return;
      }
      throw e;
    }
  }

  async resume(
    sandboxId: string,
    options: { readonly ttlSeconds: number | null; readonly machine?: SandboxMachine }
  ): Promise<void> {
    if (options.machine) {
      // GCE refuses setMachineType while SUSPENDED: hard-stop first if suspended.
      if (this.sleepMode === "suspend") {
        const before = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "read");
        const status = before.status?.toUpperCase();
        if (status === "SUSPENDED" || status === "SUSPENDING") {
          const stopOp = await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/stop"), "stop");
          if (stopOp.name) await this.waitZoneOperation(stopOp.name, "stop");
        }
      }
      const targetType = this.machineTypes[options.machine] ?? DEFAULT_GCP_MACHINE_TYPES.default;
      const op = await this.request<GcpOperation>(
        "POST",
        this.instancePath(sandboxId, "/setMachineType"),
        "update",
        { machineType: `zones/${this.zone}/machineTypes/${targetType}` }
      );
      if (op.name) await this.waitZoneOperation(op.name, "update");
      try {
        const inst = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "read");
        if (inst.labelFingerprint) {
          await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/setLabels"), "update", {
            labelFingerprint: inst.labelFingerprint,
            labels: {
              ...(inst.labels ?? {}),
              [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE,
              [GCP_MACHINE_LABEL_KEY]: options.machine
            }
          });
        }
      } catch (e) {
        console.warn("gcp resume: updating machine label failed", String(e));
      }
      await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/start"), "resume");
      return;
    }

    if (this.sleepMode === "suspend") {
      try {
        await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/resume"), "resume");
        return;
      } catch (e) {
        if (!(e instanceof SandboxError) || (e.kind !== "fatal" && e.kind !== "conflict")) {
          throw e;
        }
        // Handle VMs that were cold-stopped (e.g. >60-day GCP auto-termination,
        // force-stop, or E2 fallback) or are already transitioning to RUNNING.
        const inst = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "read");
        const status = inst.status?.toUpperCase();
        if (status === "RUNNING" || status === "PROVISIONING" || status === "STAGING") {
          return;
        }
        if (status === "TERMINATED" || status === "STOPPED") {
          await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/start"), "resume");
          return;
        }
        throw e;
      }
    }
    await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/start"), "resume");
  }

  async reset(sandboxId: string): Promise<void> {
    await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/reset"), "resume");
  }

  async clearBootstrap(sandboxId: string): Promise<void> {
    try {
      const inst = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "read");
      const fingerprint = inst.metadata?.fingerprint;
      if (!fingerprint) return;
      const items = (inst.metadata?.items ?? []).filter((item) => !BOOTSTRAP_META_KEYS.has(item.key));
      await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/setMetadata"), "update", {
        fingerprint,
        items: items.length > 0 ? items : [...BASE_METADATA_ITEMS]
      });
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return;
      console.warn("gcp clearBootstrap: failed to strip bootstrap metadata", String(e));
    }
  }

  async delete(sandboxId: string): Promise<{ readonly operationId?: string }> {
    try {
      const op = await this.request<GcpOperation>("DELETE", this.instancePath(sandboxId), "delete");
      return op.name ? { operationId: op.name } : {};
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return {};
      throw e;
    }
  }

  async extendTtl(_sandboxId: string, _ttlSeconds: number | null): Promise<void> {
    // GCP VMs do not enforce a provider TTL; Cielon's CLOUD_IDLE_MINUTES drives sleep.
  }

  async exec(_sandboxId: string, _options: { readonly command: string; readonly timeoutSeconds: number }): Promise<ExecResult> {
    throw new SandboxError(
      "config",
      "GCP sandboxes disable remote exec for security; lifecycle runs via startup-script and systemd",
      "exec_unsupported",
      PROVIDER,
      "exec"
    );
  }

  async usage(sandboxId: string, window: { readonly since: number; readonly until: number }): Promise<SandboxUsage> {
    const inst = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "usage");
    const machine = machineFromInstance(inst, this.machineTypes);
    const running = gcpState(inst.status) === "ready";
    const startMs = parseTime(inst.lastStartTimestamp) ?? parseTime(inst.creationTimestamp);
    const endMs = running ? this.now() : (parseTime(inst.lastStopTimestamp) ?? startMs);
    let rawSeconds = 0;
    if (startMs !== undefined && endMs !== undefined && endMs > startMs) {
      const overlapStart = Math.max(startMs, window.since);
      const overlapEnd = Math.min(endMs, window.until);
      if (overlapEnd > overlapStart) {
        rawSeconds = Math.floor((overlapEnd - overlapStart) / 1000);
      }
    }
    const multiplier = machineSpec(machine)?.creditMultiplier ?? 1;
    const billedSeconds = Math.round(rawSeconds * multiplier);
    const typeLeaf = inst.machineType?.split("/").pop()?.toLowerCase();
    const hourlyUsd =
      (typeLeaf ? FAMILY_HOURLY_USD[typeLeaf] : undefined) ??
      FAMILY_HOURLY_USD[this.machineTypes[machine]?.toLowerCase() ?? ""] ??
      HOURLY_USD[machine] ??
      HOURLY_USD.default;
    const dollars = Math.round(((rawSeconds / 3600) * hourlyUsd) * 10_000) / 10_000;
    return {
      seconds: billedSeconds,
      dollars,
      machine,
      running,
      ...(startMs === undefined ? {} : { intervalStartMs: startMs })
    };
  }

  async *list(): AsyncIterable<ListedSandbox> {
    let pageToken: string | undefined;
    for (let page = 0; page < 50; page++) {
      const query = new URLSearchParams({
        filter: `labels.${GCP_MANAGED_LABEL_KEY}=${GCP_MANAGED_LABEL_VALUE}`,
        maxResults: "200"
      });
      if (pageToken) query.set("pageToken", pageToken);
      const reply = await this.request<{ readonly items?: readonly GcpInstance[]; readonly nextPageToken?: string }>(
        "GET",
        this.zonePath(`/instances?${query}`),
        "list"
      );
      for (const inst of reply.items ?? []) {
        const createdAt = parseTime(inst.creationTimestamp);
        yield {
          sandboxId: inst.name,
          state: gcpState(inst.status),
          ...(createdAt === undefined ? {} : { createdAt })
        };
      }
      if (!reply.nextPageToken) return;
      pageToken = reply.nextPageToken;
    }
  }

  /** Create a blank, zero-secret warm-standby VM waiting on GCE metadata `cielon-claim`.
   *  Tagged with `managed-by=cielon-cloud-pool` so it is never reported as a billing orphan. */
  async createStandby(
    machine: SandboxMachine,
    idempotencyKey: string
  ): Promise<{ readonly sandboxId: string; readonly createdAt: number }> {
    const sandboxId = await gcpPoolInstanceName(idempotencyKey);
    const machineType = this.machineTypes[machine] ?? DEFAULT_GCP_MACHINE_TYPES.default;
    const diskSizeGb = String(DEFAULT_DISK_GIB[machine] ?? DEFAULT_DISK_GIB.default);

    const payload = {
      name: sandboxId,
      machineType: `zones/${this.zone}/machineTypes/${machineType}`,
      labels: {
        [GCP_MANAGED_LABEL_KEY]: GCP_POOL_LABEL_VALUE,
        [GCP_MACHINE_LABEL_KEY]: machine,
        [GCP_POOL_STATE_LABEL_KEY]: "standby"
      },
      tags: { items: [GCP_SANDBOX_TAG] },
      disks: [
        {
          boot: true,
          autoDelete: true,
          initializeParams: {
            sourceImage: this.image,
            diskSizeGb,
            diskType: `zones/${this.zone}/diskTypes/${this.diskType}`
          }
        }
      ],
      networkInterfaces: [{ subnetwork: this.subnetwork }],
      serviceAccounts: [],
      shieldedInstanceConfig: {
        enableSecureBoot: true,
        enableVtpm: true,
        enableIntegrityMonitoring: true
      },
      metadata: {
        items: [
          ...BASE_METADATA_ITEMS,
          { key: GCP_POOL_WAIT_META_KEY, value: "1" }
        ]
      }
    };

    try {
      await this.request<GcpOperation>("POST", this.zonePath("/instances"), "create", payload);
      return { sandboxId, createdAt: this.now() };
    } catch (e) {
      if (e instanceof SandboxError && e.providerCode === "alreadyExists") {
        const existing = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "read");
        return { sandboxId, createdAt: parseTime(existing.creationTimestamp) ?? this.now() };
      }
      throw e;
    }
  }

  /** Atomically claim a warm-standby VM for a real session:
   *  1. Re-label from `cielon-cloud-pool` -> `cielon-cloud` (removing `cielon-pool`).
   *  2. Inject validated session env into `cielon-claim` metadata (wakes the VM's
   *     `cielon-gcp-bootstrap` metadata long-poll in ~100ms).
   *  3. Resume or start the VM if it was parked in `SUSPENDED` or `TERMINATED`.
   *
   *  When `options.allowResumeClaim` is true (used strictly when `CloudPool` retries an
   *  interrupted `'claiming'` record for the same `claimKey`), an already-relabeled VM
   *  is idempotently finished if it is still waiting on `cielon-pool-wait` or already
   *  holds the exact same `cielon-claim` payload. */
  async claimStandby(
    sandboxId: string,
    env: Record<string, string>,
    machine: SandboxMachine,
    options?: { readonly allowResumeClaim?: boolean }
  ): Promise<void> {
    const claimPayload = buildGcpSessionEnvMetadata(env);
    const inst = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "read");
    const managedBy = inst.labels?.[GCP_MANAGED_LABEL_KEY];
    const isPool = managedBy === GCP_POOL_LABEL_VALUE;
    const isResumePromoted = options?.allowResumeClaim === true && managedBy === GCP_MANAGED_LABEL_VALUE;
    if (!isPool && !isResumePromoted) {
      throw new SandboxError("conflict", `Standby VM ${sandboxId} is no longer in pool`, "already_claimed", PROVIDER, "update");
    }
    const status = inst.status?.toUpperCase();
    if (status === "STOPPING" || status === "SUSPENDING") {
      throw new SandboxError("conflict", `Standby VM ${sandboxId} is currently ${status}`, "not_ready", PROVIDER, "update");
    }
    const metaItems = inst.metadata?.items ?? [];
    const existingClaim = metaItems.find((item) => item.key === GCP_CLAIM_META_KEY)?.value;
    const hasPoolWait = metaItems.some((item) => item.key === GCP_POOL_WAIT_META_KEY);
    if (isResumePromoted) {
      if (existingClaim !== undefined && existingClaim !== claimPayload) {
        throw new SandboxError(
          "conflict",
          `Standby VM ${sandboxId} was already claimed with different session metadata`,
          "already_claimed_other",
          PROVIDER,
          "update"
        );
      }
      if (existingClaim === undefined && !hasPoolWait) {
        throw new SandboxError(
          "conflict",
          `Standby VM ${sandboxId} is already promoted without standby metadata`,
          "already_claimed",
          PROVIDER,
          "update"
        );
      }
    }
    if (isPool && inst.labelFingerprint) {
      const nextLabels: Record<string, string> = {
        ...(inst.labels ?? {}),
        [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE,
        [GCP_MACHINE_LABEL_KEY]: machine
      };
      delete nextLabels[GCP_POOL_STATE_LABEL_KEY];
      const labelOp = await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/setLabels"), "update", {
        labelFingerprint: inst.labelFingerprint,
        labels: nextLabels
      });
      if (labelOp.name && labelOp.status !== "DONE") {
        await this.waitZoneOperation(labelOp.name, "update");
      }
    }
    if (existingClaim !== claimPayload) {
      const fingerprint = inst.metadata?.fingerprint;
      if (!fingerprint) {
        throw new SandboxError("fatal", `Standby VM ${sandboxId} missing metadata fingerprint`, "missing_fingerprint", PROVIDER, "update");
      }
      const keptMeta = metaItems.filter(
        (item) => item.key !== GCP_POOL_WAIT_META_KEY && item.key !== GCP_CLAIM_META_KEY && item.key !== GCP_SESSION_ENV_META_KEY
      );
      const metaOp = await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/setMetadata"), "update", {
        fingerprint,
        items: [
          ...(keptMeta.length > 0 ? keptMeta : [...BASE_METADATA_ITEMS]),
          { key: GCP_CLAIM_META_KEY, value: claimPayload }
        ]
      });
      if (metaOp.name && metaOp.status !== "DONE") {
        await this.waitZoneOperation(metaOp.name, "update");
      }
    }
    if (status === "SUSPENDED") {
      const resumeOp = await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/resume"), "resume");
      if (resumeOp.name && resumeOp.status !== "DONE") {
        await this.waitZoneOperation(resumeOp.name, "resume");
      }
    } else if (status === "TERMINATED" || status === "STOPPED") {
      const startOp = await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/start"), "resume");
      if (startOp.name && startOp.status !== "DONE") {
        await this.waitZoneOperation(startOp.name, "resume");
      }
    }
  }

  /** List all warm-standby VMs currently tagged `managed-by=cielon-cloud-pool`. */
  async listStandby(): Promise<
    readonly {
      readonly sandboxId: string;
      readonly state: SandboxState;
      readonly rawStatus: string;
      readonly machine: SandboxMachine;
      readonly createdAt?: number;
    }[]
  > {
    const out: {
      readonly sandboxId: string;
      readonly state: SandboxState;
      readonly rawStatus: string;
      readonly machine: SandboxMachine;
      readonly createdAt?: number;
    }[] = [];
    let pageToken: string | undefined;
    for (let page = 0; page < 20; page++) {
      const query = new URLSearchParams({
        filter: `labels.${GCP_MANAGED_LABEL_KEY}=${GCP_POOL_LABEL_VALUE}`,
        maxResults: "200"
      });
      if (pageToken) query.set("pageToken", pageToken);
      const reply = await this.request<{ readonly items?: readonly GcpInstance[]; readonly nextPageToken?: string }>(
        "GET",
        this.zonePath(`/instances?${query}`),
        "list"
      );
      for (const inst of reply.items ?? []) {
        const createdAt = parseTime(inst.creationTimestamp);
        out.push({
          sandboxId: inst.name,
          state: gcpState(inst.status),
          rawStatus: (inst.status ?? "").toUpperCase(),
          machine: machineFromInstance(inst, this.machineTypes),
          ...(createdAt === undefined ? {} : { createdAt })
        });
      }
      if (!reply.nextPageToken) break;
      pageToken = reply.nextPageToken;
    }
    return out;
  }
}
