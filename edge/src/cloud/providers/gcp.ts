import { installCommand, type SessionEnv } from "../install-script";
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

export interface GcpConfig {
  readonly projectId: string;
  readonly zone: string;
  readonly subnetwork: string;
  readonly serviceAccountKey: string;
  readonly image?: string;
  readonly diskType?: string;
  readonly machineTypes?: Partial<Record<SandboxMachine, string>>;
  readonly base?: string;
  readonly tokenUri?: string;
  readonly fetch?: GcpFetch;
  readonly now?: () => number;
}

const PROVIDER = "gcp";
const DEFAULT_BASE = "https://compute.googleapis.com/compute/v1";
export const DEFAULT_GCP_ZONE = "us-west1-b";
export const DEFAULT_GCP_IMAGE = "projects/ubuntu-os-cloud/global/images/family/ubuntu-2404-lts-amd64";
export const DEFAULT_GCP_DISK_TYPE = "pd-balanced";
export const GCP_MANAGED_LABEL_KEY = "managed-by";
export const GCP_MANAGED_LABEL_VALUE = "cielon-cloud";
export const GCP_MACHINE_LABEL_KEY = "cielon-machine";
export const GCP_SANDBOX_TAG = "cielon-sandbox";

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

const SESSION_ENV_KEYS: readonly (keyof SessionEnv)[] = [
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
  const out = {} as Record<keyof SessionEnv, string>;
  for (const key of SESSION_ENV_KEYS) {
    const val = env[key];
    if (typeof val !== "string" || !val) {
      throw new SandboxError("fatal", `Missing required sandbox env ${key}`, "missing_env", PROVIDER, "create");
    }
    out[key] = val;
  }
  return out as SessionEnv;
};

/** Idempotent GCE startup-script running as root on boot; bootstraps the non-root
 *  `user` account and runs the standard validated Cielon Cloud install command. */
export const buildGcpStartupScript = (env: Record<string, string>): string => {
  const sessionEnv = toSessionEnv(env);
  const cmd = installCommand(sessionEnv);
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
  readonly capabilities: SandboxCapabilities = {
    ttlRequired: false,
    maxTtlSeconds: null,
    supportsExec: false
  };

  private readonly projectId: string;
  private readonly zone: string;
  private readonly subnetwork: string;
  private readonly image: string;
  private readonly diskType: string;
  private readonly machineTypes: Readonly<Record<SandboxMachine, string>>;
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
      await new Promise((resolve) => setTimeout(resolve, 1_000));
    }
  }

  async create(request: CreateSandbox): Promise<{ readonly sandboxId: string; readonly createdAt?: number }> {
    const sandboxId = await gcpInstanceName(request.idempotencyKey);
    const machineType = this.machineTypes[request.machine] ?? DEFAULT_GCP_MACHINE_TYPES.default;
    const diskSizeGb = String(DEFAULT_DISK_GIB[request.machine] ?? DEFAULT_DISK_GIB.default);
    const sourceImage = resolveImage(this.projectId, this.image, request.from);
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

  async resume(
    sandboxId: string,
    options: { readonly ttlSeconds: number | null; readonly machine?: SandboxMachine }
  ): Promise<void> {
    if (options.machine) {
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
      const items = (inst.metadata?.items ?? []).filter((item) => item.key !== "startup-script");
      await this.request<GcpOperation>("POST", this.instancePath(sandboxId, "/setMetadata"), "update", {
        fingerprint,
        items: items.length > 0 ? items : [...BASE_METADATA_ITEMS]
      });
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") return;
      console.warn("gcp clearBootstrap: failed to strip startup-script metadata", String(e));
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
    let inst: GcpInstance;
    try {
      inst = await this.request<GcpInstance>("GET", this.instancePath(sandboxId), "usage");
    } catch (e) {
      if (e instanceof SandboxError && e.kind === "notFound") {
        return { seconds: 0, dollars: 0, machine: "default", running: false };
      }
      throw e;
    }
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
    const hourlyUsd = HOURLY_USD[machine] ?? HOURLY_USD.default;
    const dollars = Math.round(((rawSeconds / 3600) * hourlyUsd) * 10_000) / 10_000;
    return {
      seconds: billedSeconds,
      dollars,
      machine,
      running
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
}
