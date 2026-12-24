import type { Env } from "../../src/env";
import {
  GCP_CLAIM_META_KEY,
  GCP_MACHINE_LABEL_KEY,
  GCP_MANAGED_LABEL_KEY,
  GCP_POOL_LABEL_VALUE,
  GCP_SESSION_ENV_META_KEY
} from "../../src/cloud/providers/gcp";
import { clearGcpAuthCaches } from "../../src/cloud/providers/gcp-auth";
import { MICROVM_SIG_HEADER, MICROVM_TS_HEADER, signMicrovmRequest } from "../../src/cloud/providers/gcp-microvm";
import type { SandboxFailure, SandboxMachine } from "../../src/cloud/sandbox-provider";

// ── Test-scoped Cloud Env Override Hook (consumed by fixture.ts) ──────────────

let activeCloudEnv: Partial<Env> | undefined;

export const setTestCloudEnv = (overrides: Partial<Env> | undefined): void => {
  activeCloudEnv = overrides && Object.keys(overrides).length > 0 ? { ...overrides } : undefined;
};

export const clearTestCloudEnv = (): void => {
  activeCloudEnv = undefined;
  clearGcpAuthCaches();
};

export const hasTestCloudEnv = (): boolean => activeCloudEnv !== undefined;

export const getTestCloudEnv = (): Partial<Env> => activeCloudEnv ?? {};

// ── Test-scoped Fetch Dispatcher (leaves boat.test / stripe.test untouched) ───

type FetchRouteHandler = (request: Request) => Promise<Response>;

const routeHandlers = new Map<string, FetchRouteHandler>();
let originalFetch: typeof globalThis.fetch | undefined;

const ensureFetchHook = (): void => {
  if (originalFetch) return;
  originalFetch = globalThis.fetch.bind(globalThis);
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const urlStr = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    let host = "";
    try {
      host = new URL(urlStr).hostname;
    } catch {
      host = "";
    }
    const handler = routeHandlers.get(host);
    if (!handler) {
      return originalFetch!(input, init);
    }
    const req = input instanceof Request ? new Request(input, init) : new Request(urlStr, init);
    return handler(req);
  }) as typeof globalThis.fetch;
};

const registerFetchHost = (hostname: string, handler: FetchRouteHandler): (() => void) => {
  ensureFetchHook();
  routeHandlers.set(hostname, handler);
  return () => {
    if (routeHandlers.get(hostname) === handler) {
      routeHandlers.delete(hostname);
    }
    if (routeHandlers.size === 0 && originalFetch) {
      globalThis.fetch = originalFetch;
      originalFetch = undefined;
    }
  };
};

// ── Shared helpers ────────────────────────────────────────────────────────────

const jsonReply = (status: number, body: unknown): Response =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" }
  });

const waitWithSignal = (ms: number, signal?: AbortSignal | null): Promise<void> =>
  new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(signal.reason ?? new DOMException("The operation was aborted.", "AbortError"));
      return;
    }
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal?.reason ?? new DOMException("The operation was aborted.", "AbortError"));
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", onAbort, { once: true });
  });

const parseEnrollFromEnvFile = (b64: string): { readonly deviceId?: string; readonly enrollCode?: string } => {
  try {
    const text = atob(b64);
    const match = /^ZERON_RUNNER_ENROLL=(.+)$/m.exec(text);
    if (!match) return {};
    const parts = match[1]!.trim().split(".");
    if (parts.length < 4) return {};
    return {
      deviceId: parts[2],
      enrollCode: parts[parts.length - 1]
    };
  } catch {
    return {};
  }
};

// ── Cached Test GCP Service Account Key ───────────────────────────────────────

let cachedSaKeyPromise: Promise<string> | undefined;

export const makeTestGcpServiceAccountKey = (
  tokenUri = "https://oauth2.googleapis.com/token"
): Promise<string> => {
  if (!cachedSaKeyPromise) {
    cachedSaKeyPromise = (async () => {
      const pair = (await crypto.subtle.generateKey(
        {
          name: "RSASSA-PKCS1-v1_5",
          modulusLength: 2048,
          publicExponent: new Uint8Array([1, 0, 1]),
          hash: "SHA-256"
        },
        true,
        ["sign", "verify"]
      )) as CryptoKeyPair;
      const pkcs8 = new Uint8Array((await crypto.subtle.exportKey("pkcs8", pair.privateKey)) as ArrayBuffer);
      let binary = "";
      for (const b of pkcs8) binary += String.fromCharCode(b);
      const b64 = btoa(binary).match(/.{1,64}/g)!.join("\n");
      const pem = `-----BEGIN PRIVATE KEY-----\n${b64}\n-----END PRIVATE KEY-----\n`;
      return JSON.stringify({
        type: "service_account",
        project_id: "cielon-test-proj",
        private_key_id: "test-key-1",
        private_key: pem,
        client_email: "cielon-test@cielon-test-proj.iam.gserviceaccount.com",
        token_uri: tokenUri
      });
    })();
  }
  return cachedSaKeyPromise;
};

// ── GcpFake ───────────────────────────────────────────────────────────────────

export type GcpOpName =
  | "oauth"
  | "create"
  | "get"
  | "list"
  | "listStandby"
  | "setLabels"
  | "setMetadata"
  | "setMachineType"
  | "stop"
  | "suspend"
  | "resume"
  | "start"
  | "reset"
  | "delete"
  | "operation";

export interface GcpInjectedFault {
  readonly op: GcpOpName;
  readonly sandboxId?: string;
  readonly status?: number;
  readonly reason?: string;
  readonly message?: string;
  readonly times?: number;
  readonly delayMs?: number;
  readonly timeout?: boolean;
}

export interface FakeGcpInstance {
  name: string;
  status: "PROVISIONING" | "RUNNING" | "STOPPING" | "SUSPENDING" | "TERMINATED" | "SUSPENDED";
  machineType: string;
  creationTimestamp: string;
  lastStartTimestamp: string;
  lastStopTimestamp?: string;
  labels: Record<string, string>;
  labelFingerprint: string;
  metadata: {
    fingerprint: string;
    items: { key: string; value?: string }[];
  };
  deleted: boolean;
  busyOp?: string;
  slowStops: number;
  stallResumes: number;
  stuck: boolean;
  /** Optional override for synthetic running time in seconds when usage() inspects timestamps. */
  startOffsetMs?: number;
}

export interface FakeGcpCall {
  readonly method: string;
  readonly op: GcpOpName;
  readonly url: string;
  readonly path: string;
  readonly sandboxId?: string;
  readonly body?: unknown;
}

interface PendingZoneOp {
  name: string;
  status: "RUNNING" | "DONE";
  pollsRemaining: number;
  sandboxId?: string;
  onDone?: () => void;
  error?: { code: string; message: string };
}

export interface GcpFakeOptions {
  readonly projectId?: string;
  readonly zone?: string;
  readonly subnetwork?: string;
  /** When true, mutations return RUNNING zone operations that lock the VM (409 on concurrent mutation) until polled. */
  readonly asyncZoneOps?: boolean;
  readonly asyncOpPolls?: number;
  /** Delay before a newly created standby VM reports RUNNING on listStandby/get. */
  readonly standbyReadyAgeMs?: number;
}

export class GcpFake {
  readonly projectId: string;
  readonly zone: string;
  readonly subnetwork: string;
  readonly instances = new Map<string, FakeGcpInstance>();
  readonly calls: FakeGcpCall[] = [];
  oauthTokenCalls = 0;

  private readonly operations = new Map<string, PendingZoneOp>();
  private readonly faults: (GcpInjectedFault & { remaining: number })[] = [];
  private readonly callHooks = new Map<GcpOpName, ((call: FakeGcpCall) => Promise<void> | void)[]>();
  private opSeq = 0;
  private fpSeq = 0;
  private asyncZoneOps: boolean;
  private asyncOpPolls: number;
  private unregisters: (() => void)[] = [];

  constructor(options: GcpFakeOptions = {}) {
    this.projectId = options.projectId ?? "cielon-test-proj";
    this.zone = options.zone ?? "us-west1-b";
    this.subnetwork = options.subnetwork ?? "cielon-test-subnet";
    this.asyncZoneOps = options.asyncZoneOps ?? false;
    this.asyncOpPolls = options.asyncOpPolls ?? 1;
  }

  install(): this {
    if (this.unregisters.length > 0) return this;
    const handler = (req: Request) => this.handle(req);
    this.unregisters.push(
      registerFetchHost("oauth2.googleapis.com", handler),
      registerFetchHost("compute.googleapis.com", handler)
    );
    return this;
  }

  dispose(): void {
    for (const fn of this.unregisters) fn();
    this.unregisters = [];
  }

  async envOverrides(extra: Partial<Env> = {}): Promise<Partial<Env>> {
    const serviceAccountKey = await makeTestGcpServiceAccountKey();
    return {
      SANDBOX_PROVIDER: "gcp",
      GCP_PROJECT_ID: this.projectId,
      GCP_ZONE: this.zone,
      GCP_SUBNETWORK: this.subnetwork,
      GCP_SERVICE_ACCOUNT_KEY: serviceAccountKey,
      ...extra
    };
  }

  setAsyncZoneOps(enabled: boolean, polls = 1): void {
    this.asyncZoneOps = enabled;
    this.asyncOpPolls = polls;
  }

  injectFailure(fault: GcpInjectedFault): void {
    this.faults.push({ ...fault, remaining: fault.times ?? 1 });
  }

  onOp(op: GcpOpName, hook: (call: FakeGcpCall) => Promise<void> | void): void {
    const list = this.callHooks.get(op) ?? [];
    list.push(hook);
    this.callHooks.set(op, list);
  }

  seedStandbyVm(
    name: string,
    options: {
      readonly machine?: SandboxMachine;
      readonly status?: FakeGcpInstance["status"];
      readonly ageMs?: number;
    } = {}
  ): FakeGcpInstance {
    const machine = options.machine ?? "default";
    const createdAt = new Date(Date.now() - (options.ageMs ?? 60_000)).toISOString();
    const inst: FakeGcpInstance = {
      name,
      status: options.status ?? "RUNNING",
      machineType: `zones/${this.zone}/machineTypes/e2-standard-4`,
      creationTimestamp: createdAt,
      lastStartTimestamp: createdAt,
      labels: {
        [GCP_MANAGED_LABEL_KEY]: GCP_POOL_LABEL_VALUE,
        [GCP_MACHINE_LABEL_KEY]: machine,
        "cielon-pool": "standby"
      },
      labelFingerprint: `lfp-${++this.fpSeq}`,
      metadata: {
        fingerprint: `mfp-${++this.fpSeq}`,
        items: [
          { key: "block-project-ssh-keys", value: "TRUE" },
          { key: "enable-oslogin", value: "FALSE" },
          { key: "cielon-pool-wait", value: "1" }
        ]
      },
      deleted: false,
      slowStops: 0,
      stallResumes: 0,
      stuck: false
    };
    this.instances.set(name, inst);
    return inst;
  }

  findByDeviceId(deviceId: string): { readonly instance: FakeGcpInstance; readonly enrollCode: string } | undefined {
    for (const inst of this.instances.values()) {
      for (const key of [GCP_CLAIM_META_KEY, GCP_SESSION_ENV_META_KEY]) {
        const item = inst.metadata.items.find((i) => i.key === key);
        if (!item?.value) continue;
        const parsed = parseEnrollFromEnvFile(item.value);
        if (parsed.deviceId === deviceId && parsed.enrollCode) {
          return { instance: inst, enrollCode: parsed.enrollCode };
        }
      }
    }
    return undefined;
  }

  private async runHooks(call: FakeGcpCall): Promise<void> {
    const hooks = this.callHooks.get(call.op);
    if (!hooks || hooks.length === 0) return;
    for (const hook of [...hooks]) {
      await hook(call);
    }
  }

  private async consumeFault(op: GcpOpName, sandboxId: string | undefined, signal?: AbortSignal | null): Promise<Response | undefined> {
    const idx = this.faults.findIndex((f) => f.op === op && (!f.sandboxId || f.sandboxId === sandboxId));
    if (idx < 0) return undefined;
    const fault = this.faults[idx]!;
    if (--fault.remaining <= 0) this.faults.splice(idx, 1);
    if (fault.timeout) {
      await waitWithSignal(fault.delayMs ?? 60_000, signal);
    } else if (fault.delayMs) {
      await waitWithSignal(fault.delayMs, signal);
    }
    if (fault.status !== undefined) {
      const reason = fault.reason ?? `http_${fault.status}`;
      return jsonReply(fault.status, {
        error: {
          code: fault.status,
          message: fault.message ?? `${reason} (injected)`,
          errors: [{ reason, message: fault.message ?? `${reason} (injected)` }]
        }
      });
    }
    return undefined;
  }

  private makeOp(sandboxId: string | undefined, onDone: () => void): { name: string; status: "RUNNING" | "DONE" } {
    const name = `op-${++this.opSeq}`;
    if (!this.asyncZoneOps) {
      onDone();
      this.operations.set(name, { name, status: "DONE", pollsRemaining: 0, sandboxId });
      return { name, status: "DONE" };
    }
    const inst = sandboxId ? this.instances.get(sandboxId) : undefined;
    if (inst) inst.busyOp = name;
    this.operations.set(name, {
      name,
      status: "RUNNING",
      pollsRemaining: this.asyncOpPolls,
      sandboxId,
      onDone: () => {
        onDone();
        if (inst && inst.busyOp === name) inst.busyOp = undefined;
      }
    });
    return { name, status: "RUNNING" };
  }

  private view(inst: FakeGcpInstance) {
    return {
      name: inst.name,
      status: inst.status,
      machineType: inst.machineType,
      creationTimestamp: inst.creationTimestamp,
      lastStartTimestamp: inst.lastStartTimestamp,
      ...(inst.lastStopTimestamp ? { lastStopTimestamp: inst.lastStopTimestamp } : {}),
      labels: { ...inst.labels },
      labelFingerprint: inst.labelFingerprint,
      metadata: {
        fingerprint: inst.metadata.fingerprint,
        items: inst.metadata.items.map((i) => ({ ...i }))
      }
    };
  }

  async handle(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const rawBody =
      request.method === "GET" || request.method === "HEAD"
        ? ""
        : new TextDecoder().decode(await request.arrayBuffer());
    let parsedBody: unknown;
    if (rawBody) {
      try {
        parsedBody = JSON.parse(rawBody);
      } catch {
        parsedBody = rawBody;
      }
    }

    // 1. OAuth2 token exchange
    if (url.hostname === "oauth2.googleapis.com") {
      const call: FakeGcpCall = { method: request.method, op: "oauth", url: request.url, path: url.pathname };
      this.calls.push(call);
      await this.runHooks(call);
      const fault = await this.consumeFault("oauth", undefined, request.signal);
      if (fault) return fault;
      this.oauthTokenCalls++;
      return jsonReply(200, {
        access_token: `gcp-fake-token-${this.oauthTokenCalls}`,
        expires_in: 3600,
        token_type: "Bearer"
      });
    }

    // 2. Compute Engine API
    const zonePrefix = `/compute/v1/projects/${encodeURIComponent(this.projectId)}/zones/${encodeURIComponent(this.zone)}`;
    const relPath = url.pathname.startsWith(zonePrefix) ? url.pathname.slice(zonePrefix.length) : url.pathname;

    // Zone operation polling
    const opMatch = /^\/operations\/([^/]+)$/.exec(relPath);
    if (opMatch && request.method === "GET") {
      const opName = decodeURIComponent(opMatch[1]!);
      const call: FakeGcpCall = { method: "GET", op: "operation", url: request.url, path: relPath };
      this.calls.push(call);
      await this.runHooks(call);
      const fault = await this.consumeFault("operation", undefined, request.signal);
      if (fault) return fault;
      const op = this.operations.get(opName);
      if (!op) {
        return jsonReply(404, { error: { code: 404, message: "operation not found", errors: [{ reason: "notFound" }] } });
      }
      if (op.status !== "DONE") {
        op.pollsRemaining--;
        if (op.pollsRemaining <= 0) {
          op.status = "DONE";
          op.onDone?.();
        }
      }
      return jsonReply(200, {
        name: op.name,
        status: op.status,
        ...(op.error ? { error: { errors: [op.error] } } : {})
      });
    }

    // Create / List instances
    if (relPath === "/instances") {
      if (request.method === "POST") {
        const body = parsedBody as {
          name: string;
          machineType: string;
          labels?: Record<string, string>;
          metadata?: { items?: { key: string; value?: string }[] };
        };
        const call: FakeGcpCall = {
          method: "POST",
          op: "create",
          url: request.url,
          path: relPath,
          sandboxId: body.name,
          body
        };
        this.calls.push(call);
        await this.runHooks(call);
        const fault = await this.consumeFault("create", body.name, request.signal);
        if (fault) return fault;
        const existing = this.instances.get(body.name);
        if (existing && !existing.deleted) {
          return jsonReply(409, {
            error: { code: 409, message: "Instance already exists", errors: [{ reason: "alreadyExists" }] }
          });
        }
        const nowIso = new Date().toISOString();
        const inst: FakeGcpInstance = {
          name: body.name,
          status: "PROVISIONING",
          machineType: body.machineType ?? `zones/${this.zone}/machineTypes/e2-standard-4`,
          creationTimestamp: nowIso,
          lastStartTimestamp: nowIso,
          labels: { ...(body.labels ?? {}) },
          labelFingerprint: `lfp-${++this.fpSeq}`,
          metadata: {
            fingerprint: `mfp-${++this.fpSeq}`,
            items: (body.metadata?.items ?? []).map((i) => ({ ...i }))
          },
          deleted: false,
          slowStops: 0,
          stallResumes: 0,
          stuck: false
        };
        this.instances.set(inst.name, inst);
        const op = this.makeOp(inst.name, () => {
          if (inst.status === "PROVISIONING" && !inst.stuck) inst.status = "RUNNING";
        });
        return jsonReply(200, op);
      }

      if (request.method === "GET") {
        const filter = url.searchParams.get("filter") ?? "";
        const isStandbyList = filter.includes(`=${GCP_POOL_LABEL_VALUE}`);
        const op: GcpOpName = isStandbyList ? "listStandby" : "list";
        const call: FakeGcpCall = { method: "GET", op, url: request.url, path: `${relPath}${url.search}` };
        this.calls.push(call);
        await this.runHooks(call);
        const fault = await this.consumeFault(op, undefined, request.signal);
        if (fault) return fault;

        const filterMatch = /^labels\.([^=]+)=(.+)$/.exec(filter);
        const items = [...this.instances.values()]
          .filter((inst) => {
            if (inst.deleted) return false;
            if (!filterMatch) return true;
            return inst.labels[filterMatch[1]!] === filterMatch[2]!;
          })
          .map((inst) => {
            if (inst.status === "PROVISIONING" && !inst.stuck) inst.status = "RUNNING";
            return this.view(inst);
          });
        return jsonReply(200, { items });
      }
    }

    // Instance operations: /instances/:name or /instances/:name/:action
    const instMatch = /^\/instances\/([^/]+)(?:\/([^/]+))?$/.exec(relPath);
    if (!instMatch) {
      return jsonReply(404, { error: { code: 404, message: `Unknown GCP path ${relPath}`, errors: [{ reason: "notFound" }] } });
    }
    const sandboxId = decodeURIComponent(instMatch[1]!);
    const action = instMatch[2];
    const opName: GcpOpName =
      action === "setLabels"
        ? "setLabels"
        : action === "setMetadata"
          ? "setMetadata"
          : action === "setMachineType"
            ? "setMachineType"
            : action === "stop"
              ? "stop"
              : action === "suspend"
                ? "suspend"
                : action === "resume"
                  ? "resume"
                  : action === "start"
                    ? "start"
                    : action === "reset"
                      ? "reset"
                      : request.method === "DELETE"
                        ? "delete"
                        : "get";

    const call: FakeGcpCall = {
      method: request.method,
      op: opName,
      url: request.url,
      path: relPath,
      sandboxId,
      ...(parsedBody !== undefined ? { body: parsedBody } : {})
    };
    this.calls.push(call);
    await this.runHooks(call);
    const fault = await this.consumeFault(opName, sandboxId, request.signal);
    if (fault) return fault;

    const inst = this.instances.get(sandboxId);
    if (!inst || inst.deleted) {
      return jsonReply(404, { error: { code: 404, message: `Instance ${sandboxId} not found`, errors: [{ reason: "notFound" }] } });
    }

    if (request.method === "GET" && !action) {
      if (inst.status === "PROVISIONING" && !inst.stuck) {
        inst.status = "RUNNING";
      } else if (inst.status === "STOPPING") {
        if (inst.slowStops > 0) inst.slowStops--;
        else {
          inst.status = "TERMINATED";
          inst.lastStopTimestamp = new Date().toISOString();
        }
      } else if (inst.status === "SUSPENDING") {
        if (inst.slowStops > 0) inst.slowStops--;
        else {
          inst.status = "SUSPENDED";
          inst.lastStopTimestamp = new Date().toISOString();
        }
      }
      return jsonReply(200, this.view(inst));
    }

    // Mutating operations reject with 409 if an async zone op is still in progress on this VM!
    if (inst.busyOp) {
      return jsonReply(409, {
        error: {
          code: 409,
          message: `The resource '${sandboxId}' is not ready (operation ${inst.busyOp} in progress)`,
          errors: [{ reason: "resourceInUseByAnotherOperation" }]
        }
      });
    }

    if (request.method === "DELETE" && !action) {
      inst.deleted = true;
      const op = this.makeOp(sandboxId, () => {
        inst.deleted = true;
      });
      return jsonReply(200, op);
    }

    if (request.method === "POST" && action === "setLabels") {
      const body = parsedBody as { labelFingerprint?: string; labels?: Record<string, string> };
      if (body.labelFingerprint && body.labelFingerprint !== inst.labelFingerprint) {
        return jsonReply(412, { error: { code: 412, message: "labelFingerprint mismatch", errors: [{ reason: "conditionNotMet" }] } });
      }
      const op = this.makeOp(sandboxId, () => {
        inst.labels = { ...(body.labels ?? {}) };
        inst.labelFingerprint = `lfp-${++this.fpSeq}`;
      });
      return jsonReply(200, op);
    }

    if (request.method === "POST" && action === "setMetadata") {
      const body = parsedBody as { fingerprint?: string; items?: { key: string; value?: string }[] };
      if (body.fingerprint && body.fingerprint !== inst.metadata.fingerprint) {
        return jsonReply(412, { error: { code: 412, message: "metadata fingerprint mismatch", errors: [{ reason: "conditionNotMet" }] } });
      }
      const op = this.makeOp(sandboxId, () => {
        inst.metadata = {
          fingerprint: `mfp-${++this.fpSeq}`,
          items: (body.items ?? []).map((i) => ({ ...i }))
        };
      });
      return jsonReply(200, op);
    }

    if (request.method === "POST" && action === "setMachineType") {
      const body = parsedBody as { machineType: string };
      if (inst.status !== "TERMINATED") {
        return jsonReply(400, { error: { code: 400, message: "Instance must be TERMINATED to change machine type", errors: [{ reason: "invalid" }] } });
      }
      const op = this.makeOp(sandboxId, () => {
        inst.machineType = body.machineType;
      });
      return jsonReply(200, op);
    }

    if (request.method === "POST" && action === "stop") {
      inst.stuck = false;
      const op = this.makeOp(sandboxId, () => {
        inst.status = inst.slowStops > 0 ? "STOPPING" : "TERMINATED";
        if (inst.status === "TERMINATED") inst.lastStopTimestamp = new Date().toISOString();
      });
      return jsonReply(200, op);
    }

    if (request.method === "POST" && action === "suspend") {
      inst.stuck = false;
      const op = this.makeOp(sandboxId, () => {
        inst.status = inst.slowStops > 0 ? "SUSPENDING" : "SUSPENDED";
        if (inst.status === "SUSPENDED") inst.lastStopTimestamp = new Date().toISOString();
      });
      return jsonReply(200, op);
    }

    if (request.method === "POST" && (action === "resume" || action === "start")) {
      if (action === "resume" && inst.status !== "SUSPENDED") {
        return jsonReply(400, {
          error: { code: 400, message: "Instance is not in SUSPENDED state", errors: [{ reason: "invalid" }] }
        });
      }
      const op = this.makeOp(sandboxId, () => {
        inst.lastStopTimestamp = undefined;
        inst.lastStartTimestamp = new Date().toISOString();
        if (inst.stallResumes > 0) {
          inst.stallResumes--;
          inst.stuck = true;
          inst.status = "PROVISIONING";
        } else {
          inst.stuck = false;
          inst.status = "RUNNING";
        }
      });
      return jsonReply(200, op);
    }

    if (request.method === "POST" && action === "reset") {
      const op = this.makeOp(sandboxId, () => {
        inst.status = "RUNNING";
      });
      return jsonReply(200, op);
    }

    return jsonReply(404, { error: { code: 404, message: `Unsupported action ${action}`, errors: [{ reason: "notFound" }] } });
  }
}

// ── MicrovmHostFake ───────────────────────────────────────────────────────────

export type MicrovmOpName =
  | "create"
  | "get"
  | "list"
  | "stop"
  | "suspend"
  | "resume"
  | "reset"
  | "clearBootstrap"
  | "usage"
  | "delete";

export interface MicrovmInjectedFault {
  readonly op: MicrovmOpName;
  readonly sandboxId?: string;
  readonly status?: number;
  readonly code?: string;
  readonly message?: string;
  readonly retryable?: boolean;
  readonly failure?: SandboxFailure;
  readonly times?: number;
  readonly delayMs?: number;
  readonly timeout?: boolean;
}

export interface FakeMicrovmSandbox {
  sandboxId: string;
  state: "provisioning" | "ready" | "stopping" | "stopped" | "error" | "deleted";
  machine: SandboxMachine;
  envFileB64: string;
  createdAt: number;
  stoppedAt?: number;
  error?: string;
  failure?: SandboxFailure;
  deleted: boolean;
  usageSeconds: number;
  usageDollars: number;
  usageRunning?: boolean;
  slowStops: number;
  stallResumes: number;
  stuck: boolean;
  resumeFailure?: SandboxFailure;
  bootstrapCleared: boolean;
}

export interface FakeMicrovmCall {
  readonly method: string;
  readonly op: MicrovmOpName;
  readonly url: string;
  readonly pathAndQuery: string;
  readonly hmacVerified: boolean;
  readonly sandboxId?: string;
  readonly body?: unknown;
}

export interface MicrovmHostFakeOptions {
  readonly hostUrl?: string;
  readonly authSecret?: string;
  readonly maxSkewMs?: number;
}

export class MicrovmHostFake {
  readonly hostUrl: string;
  readonly basePath: string;
  readonly hostname: string;
  readonly authSecret: string;
  readonly maxSkewMs: number;
  readonly sandboxes = new Map<string, FakeMicrovmSandbox>();
  readonly calls: FakeMicrovmCall[] = [];

  private readonly byKey = new Map<string, string>();
  private readonly faults: (MicrovmInjectedFault & { remaining: number })[] = [];
  private seq = 0;
  private unregister?: () => void;

  constructor(options: MicrovmHostFakeOptions = {}) {
    const parsed = new URL((options.hostUrl ?? "https://microvm.test").trim().replace(/\/+$/, ""));
    this.hostname = parsed.hostname;
    this.basePath = parsed.pathname.replace(/\/+$/, "");
    this.hostUrl = `${parsed.origin}${this.basePath}`;
    this.authSecret = (options.authSecret ?? "test-microvm-hmac-secret").trim();
    this.maxSkewMs = options.maxSkewMs ?? 120_000;
  }

  install(): this {
    if (this.unregister) return this;
    this.unregister = registerFetchHost(this.hostname, (req) => this.handle(req));
    return this;
  }

  dispose(): void {
    this.unregister?.();
    this.unregister = undefined;
  }

  envOverrides(extra: Partial<Env> = {}): Partial<Env> {
    return {
      SANDBOX_PROVIDER: "gcp-microvm",
      GCP_MICROVM_HOST_URL: this.hostUrl,
      GCP_MICROVM_AUTH_SECRET: this.authSecret,
      ...extra
    };
  }

  injectFailure(fault: MicrovmInjectedFault): void {
    this.faults.push({ ...fault, remaining: fault.times ?? 1 });
  }

  findByDeviceId(deviceId: string): { readonly sandbox: FakeMicrovmSandbox; readonly enrollCode: string } | undefined {
    for (const sb of this.sandboxes.values()) {
      const parsed = parseEnrollFromEnvFile(sb.envFileB64);
      if (parsed.deviceId === deviceId && parsed.enrollCode) {
        return { sandbox: sb, enrollCode: parsed.enrollCode };
      }
    }
    return undefined;
  }

  private async consumeFault(op: MicrovmOpName, sandboxId: string | undefined, signal?: AbortSignal | null): Promise<Response | undefined> {
    const idx = this.faults.findIndex((f) => f.op === op && (!f.sandboxId || f.sandboxId === sandboxId));
    if (idx < 0) return undefined;
    const fault = this.faults[idx]!;
    if (--fault.remaining <= 0) this.faults.splice(idx, 1);
    if (fault.timeout) {
      await waitWithSignal(fault.delayMs ?? 60_000, signal);
    } else if (fault.delayMs) {
      await waitWithSignal(fault.delayMs, signal);
    }
    if (fault.status !== undefined) {
      return jsonReply(fault.status, {
        code: fault.code ?? `http_${fault.status}`,
        message: fault.message ?? `${fault.code ?? "error"} (injected)`,
        ...(fault.retryable !== undefined ? { retryable: fault.retryable } : {}),
        ...(fault.failure ? { failure: fault.failure } : {})
      });
    }
    return undefined;
  }

  async handle(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const exactPathAndQuery = `${url.pathname}${url.search}`;
    const rawBody = request.method === "GET" || request.method === "HEAD" ? "" : await request.text();
    let parsedBody: unknown;
    if (rawBody) {
      try {
        parsedBody = JSON.parse(rawBody);
      } catch {
        parsedBody = rawBody;
      }
    }

    // Verify HMAC-SHA256 matching crates/microvm-host/src/auth.rs::verify_request
    const tsRaw = request.headers.get(MICROVM_TS_HEADER)?.trim() ?? "";
    const sigRaw = request.headers.get(MICROVM_SIG_HEADER)?.trim() ?? "";
    const tsMs = Number(tsRaw);
    let hmacOk = false;
    if (tsRaw && sigRaw && Number.isFinite(tsMs) && Math.abs(Date.now() - tsMs) <= this.maxSkewMs) {
      const expected = await signMicrovmRequest(this.authSecret, tsMs, request.method, exactPathAndQuery, rawBody);
      hmacOk = sigRaw === expected;
    }

    const strippedPath =
      this.basePath && url.pathname.startsWith(this.basePath) ? url.pathname.slice(this.basePath.length) : url.pathname;
    const m = /^\/v1\/sandboxes(?:\/([^/]+))?(?:\/([^/]+))?$/.exec(strippedPath);
    const sandboxId = m?.[1] ? decodeURIComponent(m[1]) : undefined;
    const action = m?.[2];
    const op: MicrovmOpName =
      !sandboxId && request.method === "POST"
        ? "create"
        : !sandboxId
          ? "list"
          : action === "stop"
            ? "stop"
            : action === "suspend"
              ? "suspend"
              : action === "resume"
                ? "resume"
                : action === "reset"
                  ? "reset"
                  : action === "clear-bootstrap"
                    ? "clearBootstrap"
                    : action === "usage"
                      ? "usage"
                      : request.method === "DELETE"
                        ? "delete"
                        : "get";

    this.calls.push({
      method: request.method,
      op,
      url: request.url,
      pathAndQuery: exactPathAndQuery,
      hmacVerified: hmacOk,
      ...(sandboxId ? { sandboxId } : {}),
      ...(parsedBody !== undefined ? { body: parsedBody } : {})
    });

    if (!hmacOk) {
      return jsonReply(401, {
        code: "invalid_auth_signature",
        message: `Invalid request HMAC signature for ${exactPathAndQuery}`,
        retryable: false
      });
    }

    if (!m) {
      return jsonReply(404, { code: "not_found", message: `Unknown path ${strippedPath}`, retryable: false });
    }

    const fault = await this.consumeFault(op, sandboxId, request.signal);
    if (fault) return fault;

    if (!sandboxId && request.method === "POST") {
      const body = (parsedBody ?? {}) as { idempotencyKey?: string; machine?: SandboxMachine; envFileB64?: string };
      if (body.idempotencyKey && this.byKey.has(body.idempotencyKey)) {
        const existing = this.sandboxes.get(this.byKey.get(body.idempotencyKey)!)!;
        return jsonReply(200, {
          sandboxId: existing.sandboxId,
          state: existing.state,
          machine: existing.machine,
          createdAt: existing.createdAt
        });
      }
      const id = `mvm-${++this.seq}`;
      const sb: FakeMicrovmSandbox = {
        sandboxId: id,
        state: "ready",
        machine: body.machine ?? "default",
        envFileB64: body.envFileB64 ?? "",
        createdAt: Date.now(),
        deleted: false,
        usageSeconds: 120,
        usageDollars: 0.005,
        slowStops: 0,
        stallResumes: 0,
        stuck: false,
        bootstrapCleared: false
      };
      this.sandboxes.set(id, sb);
      if (body.idempotencyKey) this.byKey.set(body.idempotencyKey, id);
      return jsonReply(201, { sandboxId: sb.sandboxId, state: sb.state, machine: sb.machine, createdAt: sb.createdAt });
    }

    if (!sandboxId && request.method === "GET") {
      const sandboxes = [...this.sandboxes.values()]
        .filter((s) => !s.deleted)
        .map((s) => ({ sandboxId: s.sandboxId, state: s.state, createdAt: s.createdAt }));
      return jsonReply(200, { sandboxes });
    }

    const sb = sandboxId ? this.sandboxes.get(sandboxId) : undefined;
    if (!sb || sb.deleted) {
      return jsonReply(404, { code: "not_found", message: `Sandbox ${sandboxId} not found`, retryable: false });
    }

    if (request.method === "GET" && !action) {
      if (sb.state === "provisioning" && !sb.stuck) {
        sb.state = "ready";
      } else if (sb.state === "stopping") {
        if (sb.slowStops > 0) sb.slowStops--;
        else {
          sb.state = "stopped";
          sb.stoppedAt = Date.now();
        }
      }
      return jsonReply(200, {
        sandboxId: sb.sandboxId,
        state: sb.state,
        ...(sb.stoppedAt !== undefined ? { stoppedAt: sb.stoppedAt } : {}),
        ...(sb.error ? { error: sb.error } : {}),
        ...(sb.failure ? { failure: sb.failure } : {})
      });
    }

    if (request.method === "POST" && (action === "stop" || action === "suspend")) {
      sb.stuck = false;
      if (sb.slowStops > 0) {
        sb.state = "stopping";
      } else {
        sb.state = "stopped";
        sb.stoppedAt = Date.now();
      }
      return jsonReply(200, { ok: true, state: sb.state });
    }

    if (request.method === "POST" && action === "resume") {
      const body = (parsedBody ?? {}) as { machine?: SandboxMachine };
      if (sb.resumeFailure) {
        return jsonReply(400, {
          code: sb.resumeFailure.kind,
          message:
            sb.resumeFailure.kind === "disk_too_small"
              ? `Sandbox disk exceeds ${body.machine ?? sb.machine}`
              : "Sandbox snapshot data expired",
          retryable: false,
          failure: sb.resumeFailure
        });
      }
      if (body.machine) sb.machine = body.machine;
      sb.stoppedAt = undefined;
      sb.error = undefined;
      sb.failure = undefined;
      if (sb.stallResumes > 0) {
        sb.stallResumes--;
        sb.stuck = true;
        sb.state = "provisioning";
      } else {
        sb.stuck = false;
        sb.state = "ready";
      }
      return jsonReply(200, { ok: true, state: sb.state });
    }

    if (request.method === "POST" && action === "reset") {
      sb.stuck = false;
      sb.state = "ready";
      return jsonReply(200, { ok: true, state: sb.state });
    }

    if (request.method === "POST" && action === "clear-bootstrap") {
      sb.bootstrapCleared = true;
      return jsonReply(200, { ok: true });
    }

    if (request.method === "GET" && action === "usage") {
      return jsonReply(200, {
        seconds: sb.usageSeconds,
        dollars: sb.usageDollars,
        machine: sb.machine,
        running: sb.usageRunning ?? sb.state === "ready"
      });
    }

    if (request.method === "DELETE" && !action) {
      sb.deleted = true;
      sb.state = "deleted";
      return jsonReply(200, { ok: true });
    }

    return jsonReply(404, { code: "not_found", message: `Unknown action ${action}`, retryable: false });
  }
}
