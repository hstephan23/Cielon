import { env, runInDurableObject } from "cloudflare:test";
import { afterEach, describe, expect, it } from "vitest";
import { GCP_MANAGED_LABEL_KEY, GCP_MANAGED_LABEL_VALUE } from "../../src/cloud/providers/gcp";
import { sandboxProvider } from "../../src/cloud/providers";
import type { Env } from "../../src/env";
import { evictDo } from "./chaos";
import { GcpFake, clearTestCloudEnv, setTestCloudEnv } from "./provider-fakes";

const typedEnv = env as unknown as Env;

const SAMPLE_ENV = (deviceId: string): Record<string, string> => ({
  ZERON_RUNNER_ENROLL: `org1.u1.${deviceId}.enroll-code-${deviceId}`,
  CIELON_EDGE_URL: "https://edge.test",
  ZERON_DEVICE_NAME: "Cloud session",
  ZERON_DEVICE_PLATFORM: "cloud",
  ZERON_CLOUD_ACCOUNT: "cloud-acct-1",
  ZERON_CLOUD_CHAT: `chat-${deviceId}`,
  ZERON_CLOUD_REPO: "https://github.com/acme/app.git",
  ZERON_CLOUD_PATH: "/home/user/app",
  ZERON_CLOUD_BRANCH: "main"
});

let activeGcp: GcpFake | undefined;

afterEach(() => {
  activeGcp?.dispose();
  activeGcp = undefined;
  clearTestCloudEnv();
});

const poolStub = (name = `pool-${crypto.randomUUID().slice(0, 8)}`) => {
  const ns = typedEnv.CLOUD_POOL!;
  return ns.get(ns.idFromName(name));
};

describe("CloudPool Durable Object", () => {
  it("stays disabled and returns null on claim when CLOUD_POOL_SIZE is unset/0", async () => {
    const pool = poolStub("pool-disabled");
    const st = await pool.status();
    expect(st).toEqual({
      enabled: false,
      target: 0,
      mode: "running",
      machine: "default",
      ready: 0,
      suspended: 0,
      booting: 0,
      suspending: 0
    });
    const claimed = await pool.claim("default", {});
    expect(claimed).toBeNull();
    const reconciled = await pool.reconcile();
    expect(reconciled.created).toBe(0);
    expect(reconciled.reaped).toBe(0);
  });

  it("fills standby pool, waits on async GCE zone ops in claimStandby without 409 leaks, and supports concurrent OAuth requests", async () => {
    activeGcp = new GcpFake({ asyncZoneOps: true, asyncOpPolls: 2 }).install();
    const envOverrides = await activeGcp.envOverrides({
      CLOUD_POOL_SIZE: "2",
      CLOUD_POOL_MODE: "running",
      CLOUD_POOL_MACHINE: "default"
    });
    setTestCloudEnv(envOverrides);

    // Verify two concurrent cold-cache GcpProvider calls in the same isolate never throw
    // "Cannot perform I/O on behalf of a different request".
    const p1 = sandboxProvider({ ...typedEnv, ...envOverrides }, "gcp")!;
    const p2 = sandboxProvider({ ...typedEnv, ...envOverrides }, "gcp")!;
    const [g1, g2] = await Promise.all([p1.get("nonexistent-1"), p2.get("nonexistent-2")]);
    expect(g1.state).toBe("deleted");
    expect(g2.state).toBe("deleted");

    // Seed two ready standby VMs (>12s old) so claim() can pop them immediately.
    activeGcp.seedStandbyVm("cielon-pool-vm1", { machine: "default", status: "RUNNING", ageMs: 60_000 });
    activeGcp.seedStandbyVm("cielon-pool-vm2", { machine: "default", status: "RUNNING", ageMs: 60_000 });

    const pool = poolStub();
    const rec = await pool.reconcile();
    expect(rec.enabled).toBe(true);
    expect(rec.ready).toBe(2);
    expect(rec.created).toBe(0);

    // Claim vm1 with asyncZoneOps enabled: setLabels -> waitZoneOperation -> setMetadata -> waitZoneOperation.
    // Without waiting on zone operations, GcpFake rejects setMetadata with 409 resourceInUseByAnotherOperation!
    const claimed = await pool.claim("default", SAMPLE_ENV("dev-a"), "dev-a-g1");
    expect(claimed).not.toBeNull();
    expect(claimed!.poolHit).toBe(true);
    expect(["cielon-pool-vm1", "cielon-pool-vm2"]).toContain(claimed!.sandboxId);

    // Confirm zero 409/reap deletions occurred and the VM is promoted to cielon-cloud with session env.
    const inst = activeGcp.instances.get(claimed!.sandboxId)!;
    expect(inst.deleted).toBe(false);
    expect(inst.labels[GCP_MANAGED_LABEL_KEY]).toBe(GCP_MANAGED_LABEL_VALUE);
    expect(activeGcp.findByDeviceId("dev-a")?.enrollCode).toBe("enroll-code-dev-a");

    const opCalls = activeGcp.calls.filter((c) => c.op === "operation");
    expect(opCalls.length).toBeGreaterThanOrEqual(2);
  });

  it("serializes claim() vs reconcile() so reconcile() never re-inserts a live claimed VM and hands User A's VM to User B", async () => {
    activeGcp = new GcpFake().install();
    setTestCloudEnv(
      await activeGcp.envOverrides({
        CLOUD_POOL_SIZE: "1",
        CLOUD_POOL_MODE: "running",
        CLOUD_POOL_MACHINE: "default"
      })
    );

    activeGcp.seedStandbyVm("cielon-pool-only", { machine: "default", status: "RUNNING", ageMs: 60_000 });
    const name = `pool-race-${crypto.randomUUID().slice(0, 8)}`;
    const pool = poolStub(name);
    expect((await pool.reconcile()).ready).toBe(1);

    // Pause the next listStandby() call inside the DO using a plain timer/flag (no cross-DO Promise)
    // so we can fire claim() from the test context while reconcile() is actively awaiting GCE.
    let listInFlight = false;
    let pauseNextList = true;
    activeGcp.onOp("listStandby", async () => {
      if (!pauseNextList) return;
      pauseNextList = false;
      listInFlight = true;
      await new Promise((r) => setTimeout(r, 150));
      listInFlight = false;
    });

    // Fire reconcile() first, wait until it is inside listStandby(), then concurrently fire User A's claim().
    const reconcilePromise = poolStub(name).reconcile();
    await expect.poll(() => listInFlight, { timeout: 5_000, interval: 10 }).toBe(true);
    const claimAPromise = poolStub(name).claim("default", SAMPLE_ENV("dev-user-a"), "dev-user-a-g1");

    const [, claimA] = await Promise.all([reconcilePromise, claimAPromise]);
    expect(claimA?.sandboxId).toBe("cielon-pool-only");

    // Now fire reconcile() again (simulating GCE eventual consistency still returning the old VM)
    // AND immediately let User B attempt to claim: User B MUST NOT get User A's live VM!
    const vmA = activeGcp.instances.get("cielon-pool-only")!;
    // Artificially lag the label back temporarily to prove CloudPool's SQLite pool_claims also blocks re-insertion!
    const realLabel = vmA.labels[GCP_MANAGED_LABEL_KEY]!;
    vmA.labels[GCP_MANAGED_LABEL_KEY] = "cielon-cloud-pool";
    await poolStub(name).reconcile();
    vmA.labels[GCP_MANAGED_LABEL_KEY] = realLabel;

    // Verify User A's VM was NOT re-inserted into pool_vms and NOT deleted by reconcile!
    expect(vmA.deleted).toBe(false);
    const poolRows = await runInDurableObject(poolStub(name), (_inst, state) =>
      state.storage.sql.exec<{ sandbox_id: string }>("SELECT sandbox_id FROM pool_vms").toArray().map((r) => r.sandbox_id)
    );
    expect(poolRows).not.toContain("cielon-pool-only");

    // User B claims: must get null or a newly created VM, NEVER User A's VM!
    const claimB = await poolStub(name).claim("default", SAMPLE_ENV("dev-user-b"), "dev-user-b-g1");
    expect(claimB?.sandboxId).not.toBe("cielon-pool-only");
  });

  it("keeps claim() idempotent across ProvisionWorkflow step retries and survives DO eviction (evictDo)", async () => {
    activeGcp = new GcpFake().install();
    setTestCloudEnv(
      await activeGcp.envOverrides({
        CLOUD_POOL_SIZE: "2",
        CLOUD_POOL_MODE: "running",
        CLOUD_POOL_MACHINE: "default"
      })
    );

    activeGcp.seedStandbyVm("cielon-pool-idemp-1", { machine: "default", status: "RUNNING", ageMs: 60_000 });
    activeGcp.seedStandbyVm("cielon-pool-idemp-2", { machine: "default", status: "RUNNING", ageMs: 60_000 });

    const name = `pool-idemp-${crypto.randomUUID().slice(0, 8)}`;
    expect((await poolStub(name).reconcile()).ready).toBe(2);

    // First claim with stable claimKey.
    const first = await poolStub(name).claim("default", SAMPLE_ENV("dev-retry"), "dev-retry-g1");
    expect(first).not.toBeNull();
    const vmId = first!.sandboxId;

    // Force-evict the CloudPool Durable Object to discard all in-memory fields.
    await evictDo(poolStub(name), "chaos eviction between step retries");

    // Retry claim with the SAME claimKey on a fresh stub after eviction: MUST return the exact same VM without consuming vm2!
    const retried = await poolStub(name).claim("default", SAMPLE_ENV("dev-retry"), "dev-retry-g1");
    expect(retried).toEqual(first);

    // Second standby VM is still ready for another user!
    const statusAfterRetry = await poolStub(name).status();
    expect(statusAfterRetry.ready).toBe(1);

    const other = await poolStub(name).claim("default", SAMPLE_ENV("dev-other"), "dev-other-g1");
    expect(other).not.toBeNull();
    expect(other!.sandboxId).not.toBe(vmId);
  });

  it("tombstones a failed candidate on claimStandby error so reconcile() reaps it instead of handing it out again", async () => {
    activeGcp = new GcpFake().install();
    setTestCloudEnv(
      await activeGcp.envOverrides({
        CLOUD_POOL_SIZE: "2",
        CLOUD_POOL_MODE: "running",
        CLOUD_POOL_MACHINE: "default"
      })
    );

    activeGcp.seedStandbyVm("cielon-pool-bad", { machine: "default", status: "RUNNING", ageMs: 90_000 });
    activeGcp.seedStandbyVm("cielon-pool-good", { machine: "default", status: "RUNNING", ageMs: 60_000 });

    // Fail setMetadata on cielon-pool-bad AND fail the initial background delete so it still exists during reconcile.
    activeGcp.injectFailure({ op: "setMetadata", sandboxId: "cielon-pool-bad", status: 500, reason: "internalError" });
    activeGcp.injectFailure({ op: "delete", sandboxId: "cielon-pool-bad", status: 503, reason: "backendError" });

    const name = `pool-tomb-${crypto.randomUUID().slice(0, 8)}`;
    expect((await poolStub(name).reconcile()).ready).toBe(2);

    // Claim pops cielon-pool-bad first (oldest), fails, tombstones it, and succeeds on cielon-pool-good.
    const claimed = await poolStub(name).claim("default", SAMPLE_ENV("dev-fallback"), "dev-fallback-g1");
    expect(claimed?.sandboxId).toBe("cielon-pool-good");

    // Evict DO and run reconcile on a fresh stub: even if cielon-pool-bad were still labeled standby, reconcile must reap it!
    await evictDo(poolStub(name));
    const badVm = activeGcp.instances.get("cielon-pool-bad")!;
    badVm.labels[GCP_MANAGED_LABEL_KEY] = "cielon-cloud-pool";
    const rec = await poolStub(name).reconcile();
    expect(rec.reaped).toBeGreaterThanOrEqual(1);
    expect(badVm.deleted).toBe(true);
  });
});
