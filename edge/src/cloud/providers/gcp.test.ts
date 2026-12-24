import { execFileSync } from "node:child_process";
import { describe, expect, it } from "vitest";
import { SandboxError } from "../sandbox-provider";
import { GcpTokenProvider, parseGcpServiceAccountKey } from "./gcp-auth";
import {
  DEFAULT_GCP_IMAGE,
  GCP_CLAIM_META_KEY,
  GCP_MACHINE_LABEL_KEY,
  GCP_MANAGED_LABEL_KEY,
  GCP_MANAGED_LABEL_VALUE,
  GCP_POOL_LABEL_VALUE,
  GCP_POOL_STATE_LABEL_KEY,
  GCP_POOL_WAIT_META_KEY,
  GCP_SANDBOX_TAG,
  GCP_SESSION_ENV_META_KEY,
  GcpProvider,
  buildGcpSessionEnvMetadata,
  buildGcpStartupScript,
  gcpErrorKind,
  gcpInstanceName,
  gcpPoolInstanceName,
  gcpState,
  gcpSupportsSuspend,
  resolveImage,
  resolveSubnetwork
} from "./gcp";

type Call = { url: string; init: RequestInit };

const jsonReply = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

const SAMPLE_ENV: Record<string, string> = {
  ZERON_RUNNER_ENROLL: "org_1.user_1.org-cloud-1.secretcode123",
  CIELON_EDGE_URL: "https://edge.example.com",
  ZERON_DEVICE_NAME: "Cloud session",
  ZERON_DEVICE_PLATFORM: "cloud",
  ZERON_CLOUD_ACCOUNT: "org-cloud-acct",
  ZERON_CLOUD_CHAT: "chat-1",
  ZERON_CLOUD_REPO: "https://github.com/acme/app.git",
  ZERON_CLOUD_PATH: "/home/user/app",
  ZERON_CLOUD_BRANCH: "main"
};

let cachedTestSaKey: Promise<string> | undefined;
const makeTestServiceAccountKey = (): Promise<string> => {
  if (!cachedTestSaKey) {
    cachedTestSaKey = (async () => {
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
        private_key_id: "key-123",
        private_key: pem,
        client_email: "cielon-edge-provisioner@cielon-test-proj.iam.gserviceaccount.com",
        token_uri: "https://oauth2.test/token"
      });
    })();
  }
  return cachedTestSaKey;
};

const fakeGcp = async (
  reply: (call: Call) => Response,
  overrides: Partial<ConstructorParameters<typeof GcpProvider>[0]> = {}
) => {
  const calls: Call[] = [];
  let tokenCount = 0;
  const serviceAccountKey = await makeTestServiceAccountKey();
  const gcp = new GcpProvider({
    projectId: "cielon-test-proj",
    zone: "us-west1-b",
    subnetwork: "cielon-cloud-subnet",
    serviceAccountKey,
    base: "https://compute.test/compute/v1",
    ...overrides,
    fetch: async (url, init) => {
      const call = { url, init: init ?? {} };
      calls.push(call);
      if (url === "https://oauth2.test/token") {
        tokenCount++;
        return jsonReply(200, { access_token: `gcp-tok-${tokenCount}`, expires_in: 3600, token_type: "Bearer" });
      }
      return reply(call);
    }
  });
  return { gcp, calls, tokenCalls: () => tokenCount };
};

describe("GcpTokenProvider", () => {
  it("validates service account JSON and mints + caches RS256 OAuth2 access tokens", async () => {
    expect(() => parseGcpServiceAccountKey("not-json")).toThrow(SandboxError);
    expect(() => parseGcpServiceAccountKey(JSON.stringify({ client_email: "a@b" }))).toThrow(SandboxError);

    let clock = 1_700_000_000_000;
    const keyJson = await makeTestServiceAccountKey();
    const tokenRequests: Call[] = [];
    const tokens = new GcpTokenProvider({
      serviceAccountKey: keyJson,
      now: () => clock,
      fetch: async (url, init) => {
        tokenRequests.push({ url, init: init ?? {} });
        return jsonReply(200, { access_token: `tok-${tokenRequests.length}`, expires_in: 3600 });
      }
    });

    const [t1, t2] = await Promise.all([tokens.getAccessToken(), tokens.getAccessToken()]);
    expect(t1).toBe("tok-1");
    expect(t2).toBe("tok-2");
    expect(tokenRequests).toHaveLength(2);

    const body = new URLSearchParams(tokenRequests[0]!.init.body as string);
    expect(body.get("grant_type")).toBe("urn:ietf:params:oauth:grant-type:jwt-bearer");
    const assertion = body.get("assertion")!;
    const [rawHeader, rawPayload] = assertion.split(".");
    const header = JSON.parse(atob(rawHeader!.replace(/-/g, "+").replace(/_/g, "/")));
    const payload = JSON.parse(atob(rawPayload!.replace(/-/g, "+").replace(/_/g, "/")));
    expect(header).toEqual({ alg: "RS256", typ: "JWT", kid: "key-123" });
    expect(payload.iss).toBe("cielon-edge-provisioner@cielon-test-proj.iam.gserviceaccount.com");
    expect(payload.scope).toBe("https://www.googleapis.com/auth/compute");

    // Still cached after 30 minutes (no new token request)
    clock += 30 * 60_000;
    expect(await tokens.getAccessToken()).toBe("tok-2");
    expect(tokenRequests).toHaveLength(2);

    // Refreshes within 5-minute skew window
    clock += 26 * 60_000;
    expect(await tokens.getAccessToken()).toBe("tok-3");
    expect(tokenRequests).toHaveLength(3);
  });
});

describe("GcpProvider helpers", () => {
  it("resolves subnetwork and image paths cleanly", async () => {
    expect(resolveSubnetwork("p1", "us-west1-b", "cielon-cloud-subnet")).toBe(
      "projects/p1/regions/us-west1/subnetworks/cielon-cloud-subnet"
    );
    expect(resolveSubnetwork("p1", "us-west1-b", "regions/us-west1/subnetworks/s1")).toBe(
      "projects/p1/regions/us-west1/subnetworks/s1"
    );
    expect(resolveSubnetwork("p1", "us-west1-b", "projects/shared/regions/us-west1/subnetworks/s1")).toBe(
      "projects/shared/regions/us-west1/subnetworks/s1"
    );

    expect(resolveImage("p1", DEFAULT_GCP_IMAGE)).toBe(DEFAULT_GCP_IMAGE);
    expect(resolveImage("p1", DEFAULT_GCP_IMAGE, "cielon-cloud-base-v1")).toBe(
      "projects/p1/global/images/cielon-cloud-base-v1"
    );
    expect(resolveImage("p1", DEFAULT_GCP_IMAGE, "family/cielon-cloud-base")).toBe(
      "projects/p1/global/images/family/cielon-cloud-base"
    );

    const { gcp: familyGcp, calls: familyCalls } = await fakeGcp(() => jsonReply(200, { name: "op-img", status: "DONE" }), {
      image: "family/cielon-cloud-base"
    });
    await familyGcp.create({ idempotencyKey: "img-test", machine: "small", ttlSeconds: null, env: SAMPLE_ENV });
    const familyBody = JSON.parse(familyCalls.find((c) => c.url.endsWith("/instances"))!.init.body as string);
    expect(familyBody.disks[0].initializeParams.sourceImage).toBe("projects/cielon-test-proj/global/images/family/cielon-cloud-base");
  });

  it("maps GCE instance statuses and error kinds accurately", () => {
    expect(gcpState("PROVISIONING")).toBe("provisioning");
    expect(gcpState("STAGING")).toBe("provisioning");
    expect(gcpState("RUNNING")).toBe("ready");
    expect(gcpState("STOPPING")).toBe("stopping");
    expect(gcpState("TERMINATED")).toBe("stopped");
    expect(gcpState("SUSPENDED")).toBe("stopped");

    expect(gcpErrorKind(503, "ZONE_RESOURCE_POOL_EXHAUSTED")).toBe("retryable");
    expect(gcpErrorKind(400, "ZONE_RESOURCE_POOL_EXHAUSTED")).toBe("retryable");
    expect(gcpErrorKind(409, "resourceInUseByAnotherOperation")).toBe("retryable");
    expect(gcpErrorKind(409, "alreadyExists")).toBe("conflict");
    expect(gcpErrorKind(403, "forbidden")).toBe("config");
    expect(gcpErrorKind(404, "notFound")).toBe("notFound");
  });

  it("builds an idempotent startup-script with validated env", () => {
    const script = buildGcpStartupScript(SAMPLE_ENV);
    expect(script).toContain("MARKER=/home/user/.cielon-app/.gcp-bootstrapped");
    expect(script).toContain("useradd -m -s /bin/bash user");
    expect(script).toContain("libasound2t64");
    expect(script).toContain('SCRIPT_FILE="$(mktemp /tmp/cielon-install.XXXXXX)"');
    expect(script).toContain('su - user -c "CIELON_CLOUD_HOME=/home/user sh \'$SCRIPT_FILE\'"');
    expect(script).not.toContain('sh -c \\"$(');
    execFileSync("/bin/sh", ["-n"], { input: script, stdio: ["pipe", "pipe", "pipe"] });
    const encoded = script.match(/printf %s '([A-Za-z0-9+/=]+)'/)?.[1];
    expect(encoded).toBeTruthy();
    execFileSync("/bin/sh", ["-n"], { input: Buffer.from(encoded!, "base64"), stdio: ["pipe", "pipe", "pipe"] });
    expect(() => buildGcpStartupScript({ ...SAMPLE_ENV, CIELON_EDGE_URL: "not-a-url" })).toThrow();
  });
});

describe("GcpProvider lifecycle", () => {
  it("creates locked-down Shielded VMs with no external IP, no service account, and idempotent names", async () => {
    const { gcp, calls } = await fakeGcp(() => jsonReply(200, { name: "op-create-1", status: "RUNNING" }));
    const expectedName = await gcpInstanceName("org-cloud-1-g1");
    expect(expectedName).toMatch(/^cielon-sbx-[0-9a-f]{24}$/);

    const created = await gcp.create({
      idempotencyKey: "org-cloud-1-g1",
      machine: "default",
      ttlSeconds: null,
      env: SAMPLE_ENV
    });
    expect(created.sandboxId).toBe(expectedName);
    expect(gcp.capabilities.supportsExec).toBe(false);
    expect(gcp.capabilities.ttlRequired).toBe(false);

    const createCall = calls.find((c) => c.url.endsWith("/instances") && c.init.method === "POST")!;
    expect(createCall.url).toBe("https://compute.test/compute/v1/projects/cielon-test-proj/zones/us-west1-b/instances");
    const body = JSON.parse(createCall.init.body as string);
    expect(body.name).toBe(expectedName);
    expect(body.machineType).toBe("zones/us-west1-b/machineTypes/e2-standard-4");
    expect(body.labels).toEqual({
      [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE,
      [GCP_MACHINE_LABEL_KEY]: "default"
    });
    expect(body.tags).toEqual({ items: [GCP_SANDBOX_TAG] });
    // Security invariants: no external IP, no GCP service account, shielded VM, SSH/OSLogin disabled
    expect(body.networkInterfaces).toEqual([
      { subnetwork: "projects/cielon-test-proj/regions/us-west1/subnetworks/cielon-cloud-subnet" }
    ]);
    expect(body.networkInterfaces[0].accessConfigs).toBeUndefined();
    expect(body.serviceAccounts).toEqual([]);
    expect(body.shieldedInstanceConfig).toEqual({
      enableSecureBoot: true,
      enableVtpm: true,
      enableIntegrityMonitoring: true
    });
    expect(body.disks[0].autoDelete).toBe(true);
    expect(body.disks[0].initializeParams.diskSizeGb).toBe("50");
    const meta = Object.fromEntries(body.metadata.items.map((i: { key: string; value: string }) => [i.key, i.value]));
    expect(meta["block-project-ssh-keys"]).toBe("TRUE");
    expect(meta["enable-oslogin"]).toBe("FALSE");
    expect(meta["startup-script"]).toContain("CIELON_CLOUD_HOME=/home/user");
    expect(meta[GCP_SESSION_ENV_META_KEY]).toBe(buildGcpSessionEnvMetadata(SAMPLE_ENV));
    const decodedEnv = Buffer.from(meta[GCP_SESSION_ENV_META_KEY]!, "base64").toString("utf8");
    expect(decodedEnv).toContain("ZERON_RUNNER_ENROLL=org_1.user_1.org-cloud-1.secretcode123");
    expect(decodedEnv).toContain("ZERON_AUTO_UPDATE=1");
  });

  it("handles idempotent create retries when the instance already exists", async () => {
    const expectedName = await gcpInstanceName("dup-key");
    const { gcp } = await fakeGcp((call) => {
      if (call.init.method === "POST") {
        return jsonReply(409, {
          error: { code: 409, message: "already exists", errors: [{ reason: "alreadyExists" }] }
        });
      }
      return jsonReply(200, {
        name: expectedName,
        status: "PROVISIONING",
        creationTimestamp: "2026-12-16T10:00:00Z"
      });
    });
    const created = await gcp.create({
      idempotencyKey: "dup-key",
      machine: "small",
      ttlSeconds: null,
      env: SAMPLE_ENV
    });
    expect(created).toEqual({ sandboxId: expectedName, createdAt: Date.parse("2026-12-16T10:00:00Z") });
  });

  it("maps get() states and returns deleted on 404", async () => {
    const { gcp } = await fakeGcp((call) => {
      if (call.url.endsWith("/gone")) return jsonReply(404, { error: { code: 404, errors: [{ reason: "notFound" }] } });
      return jsonReply(200, {
        name: "sbx-1",
        status: "TERMINATED",
        lastStopTimestamp: "2026-12-16T12:00:00Z"
      });
    });
    expect(await gcp.get("sbx-1")).toEqual({ state: "stopped", stoppedAt: Date.parse("2026-12-16T12:00:00Z") });
    expect(await gcp.get("gone")).toEqual({ state: "deleted" });
  });

  it("resizes via setMachineType + setLabels before starting when machine changes", async () => {
    const { gcp, calls } = await fakeGcp((call) => {
      if (call.url.endsWith("/setMachineType")) return jsonReply(200, { name: "op-resize-1", status: "RUNNING" });
      if (call.url.includes("/operations/op-resize-1")) return jsonReply(200, { name: "op-resize-1", status: "DONE" });
      if (call.init.method === "GET" && call.url.endsWith("/sbx-1")) {
        return jsonReply(200, { name: "sbx-1", status: "TERMINATED", labelFingerprint: "fp-1", labels: {} });
      }
      return jsonReply(200, { name: "op-ok", status: "DONE" });
    });

    await gcp.resume("sbx-1", { ttlSeconds: null, machine: "large" });

    const paths = calls
      .filter((c) => c.url.startsWith("https://compute.test"))
      .map((c) => `${c.init.method} ${c.url.split("/zones/us-west1-b")[1]}`);
    expect(paths).toEqual([
      "POST /instances/sbx-1/setMachineType",
      "GET /operations/op-resize-1",
      "GET /instances/sbx-1",
      "POST /instances/sbx-1/setLabels",
      "POST /instances/sbx-1/start"
    ]);
    const resizeCall = calls.find((c) => c.url.endsWith("/setMachineType"))!;
    expect(JSON.parse(resizeCall.init.body as string)).toEqual({
      machineType: "zones/us-west1-b/machineTypes/e2-standard-8"
    });
  });

  it("strips startup-script metadata in clearBootstrap while preserving security keys", async () => {
    const { gcp, calls } = await fakeGcp((call) => {
      if (call.init.method === "GET") {
        return jsonReply(200, {
          name: "sbx-1",
          metadata: {
            fingerprint: "meta-fp",
            items: [
              { key: "block-project-ssh-keys", value: "TRUE" },
              { key: "enable-oslogin", value: "FALSE" },
              { key: "startup-script", value: "secret-enroll" }
            ]
          }
        });
      }
      return jsonReply(200, { name: "op-meta", status: "DONE" });
    });

    await gcp.clearBootstrap("sbx-1");
    const setMeta = calls.find((c) => c.url.endsWith("/setMetadata"))!;
    expect(JSON.parse(setMeta.init.body as string)).toEqual({
      fingerprint: "meta-fp",
      items: [
        { key: "block-project-ssh-keys", value: "TRUE" },
        { key: "enable-oslogin", value: "FALSE" }
      ]
    });
  });

  it("strips all early-bootstrap and warm-pool metadata keys in clearBootstrap", async () => {
    const { gcp, calls } = await fakeGcp((call) => {
      if (call.init.method === "GET") {
        return jsonReply(200, {
          name: "sbx-1",
          metadata: {
            fingerprint: "meta-fp-2",
            items: [
              { key: "block-project-ssh-keys", value: "TRUE" },
              { key: "enable-oslogin", value: "FALSE" },
              { key: "startup-script", value: "secret" },
              { key: GCP_SESSION_ENV_META_KEY, value: "b64-env" },
              { key: GCP_CLAIM_META_KEY, value: "b64-claim" },
              { key: GCP_POOL_WAIT_META_KEY, value: "1" }
            ]
          }
        });
      }
      return jsonReply(200, { name: "op-meta", status: "DONE" });
    });

    await gcp.clearBootstrap("sbx-1");
    const setMeta = calls.find((c) => c.url.endsWith("/setMetadata"))!;
    expect(JSON.parse(setMeta.init.body as string)).toEqual({
      fingerprint: "meta-fp-2",
      items: [
        { key: "block-project-ssh-keys", value: "TRUE" },
        { key: "enable-oslogin", value: "FALSE" }
      ]
    });
  });

  it("auto-enables suspend/resume on N4/C3/N2 and falls back to /start if terminated", async () => {
    expect(gcpSupportsSuspend("e2-standard-4")).toBe(false);
    expect(gcpSupportsSuspend("n4-standard-4")).toBe(true);
    expect(gcpSupportsSuspend("zones/us-west1-b/machineTypes/c3-standard-4")).toBe(true);
    expect(gcpSupportsSuspend("n2-standard-4")).toBe(true);

    // 1. Default e2-* disables suspend and calls /start on resume.
    const { gcp: e2Gcp } = await fakeGcp(() => jsonReply(200, { name: "op-1", status: "DONE" }));
    expect(e2Gcp.capabilities.supportsSuspend).toBe(false);

    // 2. N4 enables suspend/resume automatically and uses /suspend + /resume.
    const { gcp: n4Gcp, calls: n4Calls } = await fakeGcp(
      () => jsonReply(200, { name: "op-1", status: "DONE" }),
      {
        diskType: "hyperdisk-balanced",
        machineTypes: { small: "n4-standard-2", default: "n4-standard-4", large: "n4-standard-8", xlarge: "n4-standard-16" }
      }
    );
    expect(n4Gcp.capabilities.supportsSuspend).toBe(true);
    await n4Gcp.suspend("sbx-n4");
    await n4Gcp.resume("sbx-n4", { ttlSeconds: null });
    const n4Paths = n4Calls
      .filter((c) => c.url.startsWith("https://compute.test"))
      .map((c) => `${c.init.method} ${c.url.split("/zones/us-west1-b")[1]}`);
    expect(n4Paths).toEqual(["POST /instances/sbx-n4/suspend", "POST /instances/sbx-n4/resume"]);

    // 3. If a suspended VM auto-terminated after 60 days, resume falls back transparently to /start.
    const { gcp: fallbackGcp, calls: fallbackCalls } = await fakeGcp(
      (call) => {
        if (call.url.endsWith("/resume")) {
          return jsonReply(400, {
            error: { code: 400, message: "Instance is not in SUSPENDED state", errors: [{ reason: "invalid" }] }
          });
        }
        if (call.init.method === "GET" && call.url.endsWith("/sbx-term")) {
          return jsonReply(200, { name: "sbx-term", status: "TERMINATED" });
        }
        return jsonReply(200, { name: "op-start", status: "DONE" });
      },
      { sleepMode: "suspend" }
    );
    await fallbackGcp.resume("sbx-term", { ttlSeconds: null });
    const fbPaths = fallbackCalls
      .filter((c) => c.url.startsWith("https://compute.test"))
      .map((c) => `${c.init.method} ${c.url.split("/zones/us-west1-b")[1]}`);
    expect(fbPaths).toEqual([
      "POST /instances/sbx-term/resume",
      "GET /instances/sbx-term",
      "POST /instances/sbx-term/start"
    ]);

    // 4. Resizing a SUSPENDED VM hard-stops it first before calling setMachineType + /start.
    const { gcp: resizeGcp, calls: resizeCalls } = await fakeGcp(
      (call) => {
        if (call.init.method === "GET" && call.url.endsWith("/sbx-susp")) {
          return jsonReply(200, {
            name: "sbx-susp",
            status: "SUSPENDED",
            labelFingerprint: "fp-s",
            labels: {}
          });
        }
        if (call.url.endsWith("/stop")) return jsonReply(200, { name: "op-stop", status: "RUNNING" });
        if (call.url.includes("/operations/op-stop")) return jsonReply(200, { name: "op-stop", status: "DONE" });
        if (call.url.endsWith("/setMachineType")) return jsonReply(200, { name: "op-resize", status: "RUNNING" });
        if (call.url.includes("/operations/op-resize")) return jsonReply(200, { name: "op-resize", status: "DONE" });
        return jsonReply(200, { name: "op-ok", status: "DONE" });
      },
      {
        sleepMode: "suspend",
        machineTypes: { default: "n4-standard-4", large: "n4-standard-8" }
      }
    );
    await resizeGcp.resume("sbx-susp", { ttlSeconds: null, machine: "large" });
    const resizePaths = resizeCalls
      .filter((c) => c.url.startsWith("https://compute.test"))
      .map((c) => `${c.init.method} ${c.url.split("/zones/us-west1-b")[1]}`);
    expect(resizePaths).toEqual([
      "GET /instances/sbx-susp",
      "POST /instances/sbx-susp/stop",
      "GET /operations/op-stop",
      "POST /instances/sbx-susp/setMachineType",
      "GET /operations/op-resize",
      "GET /instances/sbx-susp",
      "POST /instances/sbx-susp/setLabels",
      "POST /instances/sbx-susp/start"
    ]);
  });

  it("paginates list() with the cielon-cloud label filter and estimates usage()", async () => {
    const now = Date.parse("2026-12-16T12:30:00Z");
    const { gcp } = await fakeGcp(
      (call) => {
        if (call.url.includes("pageToken=p2")) {
          return jsonReply(200, {
            items: [{ name: "cielon-sbx-2", status: "TERMINATED", creationTimestamp: "2026-12-16T11:00:00Z" }]
          });
        }
        if (call.url.includes("/instances?")) {
          return jsonReply(200, {
            items: [{ name: "cielon-sbx-1", status: "RUNNING", creationTimestamp: "2026-12-16T12:00:00Z" }],
            nextPageToken: "p2"
          });
        }
        return jsonReply(200, {
          name: "cielon-sbx-1",
          status: "RUNNING",
          labels: { [GCP_MACHINE_LABEL_KEY]: "large" },
          lastStartTimestamp: "2026-12-16T12:00:00Z"
        });
      },
      { now: () => now }
    );

    const listed = [];
    for await (const item of gcp.list()) listed.push(item);
    expect(listed).toEqual([
      { sandboxId: "cielon-sbx-1", state: "ready", createdAt: Date.parse("2026-12-16T12:00:00Z") },
      { sandboxId: "cielon-sbx-2", state: "stopped", createdAt: Date.parse("2026-12-16T11:00:00Z") }
    ]);

    const usage = await gcp.usage("cielon-sbx-1", {
      since: Date.parse("2026-12-16T12:00:00Z"),
      until: Date.parse("2026-12-16T12:30:00Z")
    });
    // 1800s running * 2 (large creditMultiplier) = 3600 billed seconds, 0.5 hr * $0.268 = $0.134
    expect(usage).toEqual({
      seconds: 3600,
      dollars: 0.134,
      machine: "large",
      running: true,
      intervalStartMs: Date.parse("2026-12-16T12:00:00Z")
    });
  });

  it("refuses remote exec and handles 401 token refresh transparently", async () => {
    let first = true;
    const { gcp, tokenCalls } = await fakeGcp(() => {
      if (first) {
        first = false;
        return jsonReply(401, { error: { code: 401, message: "expired" } });
      }
      return jsonReply(200, { name: "sbx-1", status: "RUNNING" });
    });

    expect(await gcp.get("sbx-1")).toEqual({ state: "ready" });
    expect(tokenCalls()).toBe(2);
    await expect(gcp.exec("sbx-1", { command: "id", timeoutSeconds: 10 })).rejects.toMatchObject({
      kind: "config",
      providerCode: "exec_unsupported"
    });
  });

  it("creates, lists, and claims warm-standby VMs without secrets or orphan overlap", async () => {
    const expectedPoolName = await gcpPoolInstanceName("pool-key-1");
    expect(expectedPoolName).toMatch(/^cielon-pool-[0-9a-f]{20}$/);

    const { gcp, calls } = await fakeGcp((call) => {
      if (call.init.method === "POST" && call.url.endsWith("/instances")) {
        return jsonReply(200, { name: "op-create-pool", status: "DONE" });
      }
      if (call.init.method === "GET" && call.url.includes("/instances?")) {
        expect(call.url).toContain(`labels.${GCP_MANAGED_LABEL_KEY}%3D${GCP_POOL_LABEL_VALUE}`);
        return jsonReply(200, {
          items: [
            {
              name: expectedPoolName,
              status: "SUSPENDED",
              creationTimestamp: "2026-12-18T10:00:00Z",
              labels: {
                [GCP_MANAGED_LABEL_KEY]: GCP_POOL_LABEL_VALUE,
                [GCP_MACHINE_LABEL_KEY]: "default",
                [GCP_POOL_STATE_LABEL_KEY]: "standby"
              }
            }
          ]
        });
      }
      if (call.init.method === "GET" && call.url.endsWith(`/${expectedPoolName}`)) {
        return jsonReply(200, {
          name: expectedPoolName,
          status: "SUSPENDED",
          labelFingerprint: "lfp-1",
          labels: {
            [GCP_MANAGED_LABEL_KEY]: GCP_POOL_LABEL_VALUE,
            [GCP_MACHINE_LABEL_KEY]: "default",
            [GCP_POOL_STATE_LABEL_KEY]: "standby"
          },
          metadata: {
            fingerprint: "mfp-1",
            items: [
              { key: "block-project-ssh-keys", value: "TRUE" },
              { key: "enable-oslogin", value: "FALSE" },
              { key: GCP_POOL_WAIT_META_KEY, value: "1" }
            ]
          }
        });
      }
      return jsonReply(200, { name: "op-ok", status: "DONE" });
    });

    const created = await gcp.createStandby("default", "pool-key-1");
    expect(created.sandboxId).toBe(expectedPoolName);
    const createBody = JSON.parse(calls.find((c) => c.url.endsWith("/instances"))!.init.body as string);
    expect(createBody.labels).toEqual({
      [GCP_MANAGED_LABEL_KEY]: GCP_POOL_LABEL_VALUE,
      [GCP_MACHINE_LABEL_KEY]: "default",
      [GCP_POOL_STATE_LABEL_KEY]: "standby"
    });
    const standbyMeta = Object.fromEntries(
      createBody.metadata.items.map((i: { key: string; value: string }) => [i.key, i.value])
    );
    expect(standbyMeta[GCP_POOL_WAIT_META_KEY]).toBe("1");
    expect(standbyMeta["startup-script"]).toBeUndefined();
    expect(standbyMeta[GCP_SESSION_ENV_META_KEY]).toBeUndefined();
    expect(standbyMeta[GCP_CLAIM_META_KEY]).toBeUndefined();

    const listed = await gcp.listStandby();
    expect(listed).toEqual([
      {
        sandboxId: expectedPoolName,
        state: "stopped",
        rawStatus: "SUSPENDED",
        machine: "default",
        createdAt: Date.parse("2026-12-18T10:00:00Z")
      }
    ]);

    await gcp.claimStandby(expectedPoolName, SAMPLE_ENV, "default");
    const setLabels = calls.find((c) => c.url.endsWith("/setLabels"))!;
    expect(JSON.parse(setLabels.init.body as string)).toEqual({
      labelFingerprint: "lfp-1",
      labels: {
        [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE,
        [GCP_MACHINE_LABEL_KEY]: "default"
      }
    });
    const setMeta = calls.find((c) => c.url.endsWith("/setMetadata"))!;
    const metaBody = JSON.parse(setMeta.init.body as string);
    expect(metaBody.fingerprint).toBe("mfp-1");
    const claimedMeta = Object.fromEntries(metaBody.items.map((i: { key: string; value: string }) => [i.key, i.value]));
    expect(claimedMeta[GCP_POOL_WAIT_META_KEY]).toBeUndefined();
    expect(claimedMeta[GCP_CLAIM_META_KEY]).toBe(buildGcpSessionEnvMetadata(SAMPLE_ENV));
    expect(calls.some((c) => c.url.endsWith(`/${expectedPoolName}/resume`))).toBe(true);
  });

  it("refuses double-claiming a standby VM that is already promoted to cielon-cloud", async () => {
    const { gcp } = await fakeGcp(() =>
      jsonReply(200, {
        name: "cielon-pool-123",
        status: "RUNNING",
        labels: { [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE }
      })
    );
    await expect(gcp.claimStandby("cielon-pool-123", SAMPLE_ENV, "default")).rejects.toMatchObject({
      kind: "conflict",
      providerCode: "already_claimed"
    });
  });

  it("waits on zone operations during claimStandby before issuing subsequent mutations and propagates 404 on usage()", async () => {
    let labelOpDone = false;
    let metaOpDone = false;
    const { gcp, calls } = await fakeGcp((call) => {
      if (call.init.method === "GET" && call.url.endsWith("/cielon-pool-opwait")) {
        return jsonReply(200, {
          name: "cielon-pool-opwait",
          status: "SUSPENDED",
          labelFingerprint: "lfp-wait",
          labels: {
            [GCP_MANAGED_LABEL_KEY]: GCP_POOL_LABEL_VALUE,
            [GCP_MACHINE_LABEL_KEY]: "default",
            [GCP_POOL_STATE_LABEL_KEY]: "standby"
          },
          metadata: {
            fingerprint: "mfp-wait",
            items: [{ key: GCP_POOL_WAIT_META_KEY, value: "1" }]
          }
        });
      }
      if (call.url.endsWith("/setLabels")) return jsonReply(200, { name: "op-labels", status: "RUNNING" });
      if (call.url.includes("/operations/op-labels")) {
        labelOpDone = true;
        return jsonReply(200, { name: "op-labels", status: "DONE" });
      }
      if (call.url.endsWith("/setMetadata")) {
        if (!labelOpDone) return jsonReply(409, { error: { code: 409, errors: [{ reason: "resourceInUseByAnotherOperation" }] } });
        return jsonReply(200, { name: "op-meta", status: "RUNNING" });
      }
      if (call.url.includes("/operations/op-meta")) {
        metaOpDone = true;
        return jsonReply(200, { name: "op-meta", status: "DONE" });
      }
      if (call.url.endsWith("/resume")) {
        if (!metaOpDone) return jsonReply(409, { error: { code: 409, errors: [{ reason: "resourceInUseByAnotherOperation" }] } });
        return jsonReply(200, { name: "op-resume", status: "DONE" });
      }
      if (call.url.endsWith("/gone-vm")) {
        return jsonReply(404, { error: { code: 404, errors: [{ reason: "notFound" }] } });
      }
      return jsonReply(200, { name: "op-ok", status: "DONE" });
    });

    await gcp.claimStandby("cielon-pool-opwait", SAMPLE_ENV, "default");
    const paths = calls
      .filter((c) => c.url.startsWith("https://compute.test"))
      .map((c) => `${c.init.method} ${c.url.split("/zones/us-west1-b")[1]}`);
    expect(paths).toEqual([
      "GET /instances/cielon-pool-opwait",
      "POST /instances/cielon-pool-opwait/setLabels",
      "GET /operations/op-labels",
      "POST /instances/cielon-pool-opwait/setMetadata",
      "GET /operations/op-meta",
      "POST /instances/cielon-pool-opwait/resume"
    ]);

    await expect(gcp.usage("gone-vm", { since: 1000, until: 2000 })).rejects.toMatchObject({
      kind: "notFound"
    });
  });

  it("excludes warm-pool standby time before window.since and exposes intervalStartMs for multi-run metering", async () => {
    const now = Date.parse("2026-12-20T15:00:00Z");
    const { gcp } = await fakeGcp(
      () =>
        jsonReply(200, {
          name: "cielon-pool-standby",
          status: "RUNNING",
          labels: { [GCP_MACHINE_LABEL_KEY]: "default" },
          creationTimestamp: "2026-12-20T02:00:00Z",
          lastStartTimestamp: "2026-12-20T02:00:00Z"
        }),
      { now: () => now }
    );

    // VM created/booted in standby at 02:00 UTC, claimed for user at 14:00 UTC, reconciled at 15:00 UTC:
    // window.since is clamped to 14:00 UTC, so only 1 hour (3600s) is billed instead of 13 hours.
    const usage = await gcp.usage("cielon-pool-standby", {
      since: Date.parse("2026-12-20T14:00:00Z"),
      until: Date.parse("2026-12-20T15:00:00Z")
    });
    expect(usage).toEqual({
      seconds: 3600,
      dollars: 0.134,
      machine: "default",
      running: true,
      intervalStartMs: Date.parse("2026-12-20T02:00:00Z")
    });
  });

  it("idempotently finishes interrupted claimStandby only when allowResumeClaim is enabled and metadata matches", async () => {
    const expectedPayload = buildGcpSessionEnvMetadata(SAMPLE_ENV);

    // Case 1: Already relabeled to cielon-cloud, still waiting on cielon-pool-wait -> skips setLabels, writes metadata, resumes.
    const { gcp: gcp1, calls: calls1 } = await fakeGcp((call) => {
      if (call.init.method === "GET") {
        return jsonReply(200, {
          name: "cielon-pool-r1",
          status: "SUSPENDED",
          labelFingerprint: "lfp-r1",
          labels: { [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE, [GCP_MACHINE_LABEL_KEY]: "default" },
          metadata: {
            fingerprint: "mfp-r1",
            items: [{ key: GCP_POOL_WAIT_META_KEY, value: "1" }]
          }
        });
      }
      return jsonReply(200, { name: "op-ok", status: "DONE" });
    });
    await gcp1.claimStandby("cielon-pool-r1", SAMPLE_ENV, "default", { allowResumeClaim: true });
    expect(calls1.some((c) => c.url.endsWith("/setLabels"))).toBe(false);
    expect(calls1.some((c) => c.url.endsWith("/setMetadata"))).toBe(true);
    expect(calls1.some((c) => c.url.endsWith("/resume"))).toBe(true);

    // Case 2: Already relabeled + matching cielon-claim + RUNNING -> no redundant mutations.
    const { gcp: gcp2, calls: calls2 } = await fakeGcp(() =>
      jsonReply(200, {
        name: "cielon-pool-r2",
        status: "RUNNING",
        labels: { [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE, [GCP_MACHINE_LABEL_KEY]: "default" },
        metadata: {
          fingerprint: "mfp-r2",
          items: [{ key: GCP_CLAIM_META_KEY, value: expectedPayload }]
        }
      })
    );
    await gcp2.claimStandby("cielon-pool-r2", SAMPLE_ENV, "default", { allowResumeClaim: true });
    expect(calls2.some((c) => c.url.endsWith("/setLabels"))).toBe(false);
    expect(calls2.some((c) => c.url.endsWith("/setMetadata"))).toBe(false);
    expect(calls2.some((c) => c.url.endsWith("/resume") || c.url.endsWith("/start"))).toBe(false);

    // Case 3: Already relabeled with DIFFERENT session's cielon-claim -> rejects with already_claimed_other.
    const { gcp: gcp3 } = await fakeGcp(() =>
      jsonReply(200, {
        name: "cielon-pool-r3",
        status: "RUNNING",
        labels: { [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE, [GCP_MACHINE_LABEL_KEY]: "default" },
        metadata: {
          fingerprint: "mfp-r3",
          items: [{ key: GCP_CLAIM_META_KEY, value: "different-session-payload" }]
        }
      })
    );
    await expect(
      gcp3.claimStandby("cielon-pool-r3", SAMPLE_ENV, "default", { allowResumeClaim: true })
    ).rejects.toMatchObject({ kind: "conflict", providerCode: "already_claimed_other" });
  });
});
