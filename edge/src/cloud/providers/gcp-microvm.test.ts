import { describe, expect, it } from "vitest";
import { SandboxError } from "../sandbox-provider";
import {
  GcpMicrovmProvider,
  MICROVM_SIG_HEADER,
  MICROVM_TS_HEADER,
  buildMicrovmEnvB64,
  microvmErrorKind,
  microvmState,
  normalizeHostUrl,
  signMicrovmRequest
} from "./gcp-microvm";
import { configuredProviders, sandboxProvider } from "./index";

type Call = { url: string; init: RequestInit };

const jsonReply = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

const SAMPLE_ENV: Record<string, string> = {
  ZERON_RUNNER_ENROLL: "org_1.user_1.cloud-1.secretcode123",
  CIELON_EDGE_URL: "https://edge.example.com",
  ZERON_DEVICE_NAME: "Cloud session",
  ZERON_DEVICE_PLATFORM: "cloud",
  ZERON_CLOUD_ACCOUNT: "cloud-acct",
  ZERON_CLOUD_CHAT: "chat-1",
  ZERON_CLOUD_REPO: "https://github.com/acme/app.git",
  ZERON_CLOUD_PATH: "/home/user/app",
  ZERON_CLOUD_BRANCH: "main"
};

const makeProvider = (reply: (call: Call) => Response, now = () => 1_700_000_000_000) => {
  const calls: Call[] = [];
  const provider = new GcpMicrovmProvider({
    hostUrl: "https://microvm.cielon.test/",
    authSecret: "super-secret-microvm-key",
    now,
    fetch: async (url, init) => {
      const call = { url, init: init ?? {} };
      calls.push(call);
      return reply(call);
    }
  });
  return { provider, calls };
};

describe("GcpMicrovmProvider", () => {
  it("computes deterministic HMAC-SHA256 signatures matching the Rust host daemon", async () => {
    const sig = await signMicrovmRequest(
      "super-secret-microvm-key",
      1_700_000_000_000,
      "POST",
      "/v1/sandboxes",
      JSON.stringify({ machine: "default" })
    );
    expect(sig).toBe("b8d6c200d32c7b5e349b1a15eebb93c80f84dcd37987e797bbf5e986553bf370");
    const sig2 = await signMicrovmRequest(
      "  super-secret-microvm-key  ",
      1_700_000_000_000,
      "post",
      "/v1/sandboxes",
      JSON.stringify({ machine: "default" })
    );
    expect(sig2).toBe(sig);
  });

  it("validates host URL and auth secret", () => {
    expect(normalizeHostUrl("https://microvm.example.com///")).toBe("https://microvm.example.com");
    expect(() => normalizeHostUrl("ftp://bad.example.com")).toThrow(SandboxError);
    expect(() => normalizeHostUrl("not-a-url")).toThrow(SandboxError);
    expect(() => new GcpMicrovmProvider({ hostUrl: "https://microvm.example.com", authSecret: "   " })).toThrow(SandboxError);
  });

  it("creates sandboxes with validated base64 session env and signed HMAC headers", async () => {
    const { provider, calls } = makeProvider(() =>
      jsonReply(201, { sandboxId: "mvm-abc123", state: "ready", machine: "default", createdAt: 1_700_000_000_000 })
    );
    expect(provider.capabilities).toEqual({
      ttlRequired: false,
      maxTtlSeconds: null,
      supportsExec: false,
      supportsSuspend: true
    });

    const created = await provider.create({
      idempotencyKey: "cloud-1-g1",
      machine: "default",
      ttlSeconds: null,
      env: { ...SAMPLE_ENV, ZERON_CLOUD_REPO_MIRROR_URL: "https://storage.googleapis.com/b/{owner}/{name}.bundle" },
      from: "custom-rootfs"
    });
    expect(created).toEqual({ sandboxId: "mvm-abc123", createdAt: 1_700_000_000_000 });
    expect(calls).toHaveLength(1);
    expect(calls[0]!.url).toBe("https://microvm.cielon.test/v1/sandboxes");
    const headers = calls[0]!.init.headers as Record<string, string>;
    expect(headers[MICROVM_TS_HEADER]).toBe("1700000000000");
    expect(headers[MICROVM_SIG_HEADER]).toMatch(/^[0-9a-f]{64}$/);

    const sent = JSON.parse(String(calls[0]!.init.body));
    expect(sent.idempotencyKey).toBe("cloud-1-g1");
    expect(sent.machine).toBe("default");
    expect(sent.template).toBe("custom-rootfs");
    const decodedEnv = atob(sent.envFileB64);
    expect(decodedEnv).toContain("ZERON_RUNNER_ENROLL=org_1.user_1.cloud-1.secretcode123");
    expect(decodedEnv).toContain("ZERON_CLOUD_REPO_MIRROR_URL=https://storage.googleapis.com/b/{owner}/{name}.bundle");

    expect(() => buildMicrovmEnvB64({ ...SAMPLE_ENV, ZERON_RUNNER_ENROLL: "" })).toThrow(SandboxError);
  });

  it("handles get, suspend, stop, resume, resize, reset, clearBootstrap, usage, list, and delete", async () => {
    const { provider, calls } = makeProvider((call) => {
      const url = new URL(call.url);
      if (call.init.method === "GET" && url.pathname === "/v1/sandboxes/mvm-1") {
        return jsonReply(200, { sandboxId: "mvm-1", state: "stopped", stoppedAt: 1_700_000_060_000 });
      }
      if (call.init.method === "GET" && url.pathname === "/v1/sandboxes/mvm-gone") {
        return jsonReply(404, { code: "not_found", message: "not found" });
      }
      if (call.init.method === "GET" && url.pathname === "/v1/sandboxes/mvm-1/usage") {
        return jsonReply(200, { seconds: 150, dollars: 0.008, machine: "large", running: true });
      }
      if (call.init.method === "GET" && url.pathname === "/v1/sandboxes") {
        return jsonReply(200, {
          sandboxes: [
            { sandboxId: "mvm-1", state: "ready", createdAt: 1_700_000_000_000 },
            { sandboxId: "mvm-2", state: "stopped", createdAt: 1_700_000_010_000 }
          ]
        });
      }
      return jsonReply(200, { ok: true });
    });

    expect(await provider.get("mvm-1")).toEqual({ state: "stopped", stoppedAt: 1_700_000_060_000 });
    expect(await provider.get("mvm-gone")).toEqual({ state: "deleted" });

    await provider.suspend("mvm-1");
    await provider.stop("mvm-1");
    await provider.resume("mvm-1", { ttlSeconds: null });
    await provider.resume("mvm-1", { ttlSeconds: null, machine: "large" });
    await provider.reset("mvm-1");
    await provider.clearBootstrap("mvm-1");
    await provider.extendTtl("mvm-1", 3600);
    await provider.delete("mvm-1");

    const usage = await provider.usage("mvm-1", { since: 1000, until: 2000 });
    expect(usage).toEqual({ seconds: 150, dollars: 0.008, machine: "large", running: true });

    const listed = [];
    for await (const item of provider.list()) listed.push(item);
    expect(listed).toEqual([
      { sandboxId: "mvm-1", state: "ready", createdAt: 1_700_000_000_000 },
      { sandboxId: "mvm-2", state: "stopped", createdAt: 1_700_000_010_000 }
    ]);

    const resumeResizeCall = calls.find((c) => c.url.endsWith("/v1/sandboxes/mvm-1/resume") && c.init.body === '{"machine":"large"}');
    expect(resumeResizeCall).toBeDefined();

    await expect(provider.exec("mvm-1", { command: "id", timeoutSeconds: 10 })).rejects.toMatchObject({
      kind: "config",
      providerCode: "exec_unsupported"
    });
  });

  it("propagates typed disk_too_small failure and retryable capacity_exhausted errors", async () => {
    const { provider } = makeProvider((call) => {
      if (call.url.endsWith("/resume")) {
        return jsonReply(400, {
          code: "disk_too_small",
          message: "Sandbox uses 70.4 GiB of disk",
          retryable: false,
          failure: { kind: "disk_too_small", neededGiB: 70.4 }
        });
      }
      return jsonReply(503, {
        code: "capacity_exhausted",
        message: "Host vCPU capacity exhausted",
        retryable: true
      });
    });

    await expect(provider.resume("mvm-1", { ttlSeconds: null, machine: "small" })).rejects.toMatchObject({
      kind: "fatal",
      providerCode: "disk_too_small",
      failure: { kind: "disk_too_small", neededGiB: 70.4 }
    });

    await expect(
      provider.create({ idempotencyKey: "k1", machine: "default", ttlSeconds: null, env: SAMPLE_ENV })
    ).rejects.toMatchObject({
      kind: "retryable",
      providerCode: "capacity_exhausted"
    });

    expect(microvmState("READY")).toBe("ready");
    expect(microvmState("unknown")).toBe("provisioning");
    expect(microvmErrorKind(401, "invalid_auth_signature")).toBe("config");
    expect(microvmErrorKind(409, "busy")).toBe("conflict");
    expect(microvmErrorKind(503, "capacity_exhausted", true)).toBe("retryable");
  });

  it("wires gcp-microvm into providers/index.ts with direct URL or Cloudflare VPC Service binding", async () => {
    const env = {
      SANDBOX_PROVIDER: "gcp-microvm",
      GCP_MICROVM_HOST_URL: "https://microvm.example.com",
      GCP_MICROVM_AUTH_SECRET: "secret-123"
    };
    const p = sandboxProvider(env);
    expect(p?.name).toBe("gcp-microvm");
    expect(configuredProviders(env).map((x) => x.name)).toContain("gcp-microvm");

    const seen: string[] = [];
    const vpc = {
      fetch: async (input: RequestInfo | URL) => {
        seen.push(String(input));
        return jsonReply(200, { sandboxes: [] });
      }
    } as unknown as Fetcher;
    const vpcProvider = sandboxProvider({
      SANDBOX_PROVIDER: "gcp-microvm",
      GCP_MICROVM_VPC: vpc,
      GCP_MICROVM_AUTH_SECRET: "secret-123"
    });
    expect(vpcProvider?.name).toBe("gcp-microvm");
    for await (const _item of vpcProvider!.list()) {
      // empty
    }
    expect(seen).toEqual(["http://microvm.internal/v1/sandboxes"]);
  });

  it("normalizes base-path hostUrl and signs exact full request path+query with AbortSignal.timeout", async () => {
    const calls: Call[] = [];
    const provider = new GcpMicrovmProvider({
      hostUrl: "https://proxy.cielon.test/microvm-host/api///",
      authSecret: "super-secret-microvm-key",
      timeoutMs: 5_000,
      now: () => 1_700_000_005_000,
      fetch: async (url, init) => {
        calls.push({ url, init: init ?? {} });
        if (url.endsWith("/gone/usage?since=1000&until=2000")) {
          return jsonReply(404, { code: "not_found", message: "missing" });
        }
        return jsonReply(200, { seconds: 42, dollars: 0.002, machine: "default", running: false });
      }
    });

    await provider.usage("sb-1", { since: 1_700_000_000_000, until: 1_700_000_005_000 });
    expect(calls).toHaveLength(1);
    expect(calls[0]!.url).toBe(
      "https://proxy.cielon.test/microvm-host/api/v1/sandboxes/sb-1/usage?since=1700000000000&until=1700000005000"
    );
    expect(calls[0]!.init.signal).toBeInstanceOf(AbortSignal);
    const headers = calls[0]!.init.headers as Record<string, string>;
    const expectedSig = await signMicrovmRequest(
      "super-secret-microvm-key",
      1_700_000_005_000,
      "GET",
      "/microvm-host/api/v1/sandboxes/sb-1/usage?since=1700000000000&until=1700000005000",
      ""
    );
    expect(headers[MICROVM_SIG_HEADER]).toBe(expectedSig);

    // Query or hash in hostUrl is rejected.
    expect(() => normalizeHostUrl("https://proxy.cielon.test/api?bad=1")).toThrow(SandboxError);
    expect(() => normalizeHostUrl("https://proxy.cielon.test/api#frag")).toThrow(SandboxError);

    // 404 on usage() propagates SandboxError("notFound") rather than returning zeros.
    await expect(provider.usage("gone", { since: 1000, until: 2000 })).rejects.toMatchObject({
      kind: "notFound"
    });
  });
});
