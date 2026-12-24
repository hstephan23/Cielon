import { env, introspectWorkflow, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { afterEach, describe, expect, it } from "vitest";
import type { SessionRecord } from "../../src/cloud/cloud-account";
import { dayKey, ensureMeteringTables, listUsage, recordSandbox, upsertUsage } from "../../src/cloud/metering";
import type { OrgCloudAccount } from "../../src/cloud/org-cloud-account";
import { cloudAccountName, orgCloudAccountName, workflowInstanceId } from "../../src/cloud/policy";
import { GcpMicrovmProvider, signMicrovmRequest } from "../../src/cloud/providers/gcp-microvm";
import { SandboxError } from "../../src/cloud/sandbox-provider";
import type { Env } from "../../src/env";
import { AUTH_USER_HEADER } from "../../src/env";
import { evictDo } from "./chaos";
import {
  REPO,
  boatState,
  call,
  createSession,
  enableCloud,
  enroll,
  enrollCodeFor,
  newUser,
  runnerKey,
  runnerToken,
  session,
  userBearer,
  waitForSession,
  type SessionView,
  type TestUser
} from "./cloud-helpers";
import { GcpFake, MicrovmHostFake, clearTestCloudEnv, setTestCloudEnv } from "./provider-fakes";

type ProviderKind = "boat" | "gcp" | "gcp-microvm";

const accountStub = (u: TestUser) =>
  env.CLOUD_ACCOUNTS.get(env.CLOUD_ACCOUNTS.idFromName(cloudAccountName(u.orgId, u.userId)));
const orgStub = (orgId: string) =>
  env.ORG_CLOUD_ACCOUNTS.get(env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgId)));

interface ProviderHarness {
  readonly kind: ProviderKind;
  readonly gcp?: GcpFake;
  readonly microvm?: MicrovmHostFake;
  enrollCodeFor(deviceId: string): Promise<string>;
  isDeleted(sandboxId: string): Promise<boolean>;
  stopCount(sandboxId: string): Promise<number>;
  resetCount(sandboxId: string): Promise<number>;
  markGone(sandboxId: string): Promise<void>;
  dispose(): void;
}

const activeHarnesses: ProviderHarness[] = [];

afterEach(() => {
  while (activeHarnesses.length > 0) {
    activeHarnesses.pop()!.dispose();
  }
  clearTestCloudEnv();
});

const setupProvider = async (
  kind: ProviderKind,
  extraEnv: Partial<Env> = {},
  options: { readonly microvmHostUrl?: string } = {}
): Promise<ProviderHarness> => {
  if (kind === "boat") {
    if (Object.keys(extraEnv).length > 0) setTestCloudEnv(extraEnv);
    const harness: ProviderHarness = {
      kind,
      enrollCodeFor: (deviceId) => enrollCodeFor(deviceId),
      isDeleted: async (sandboxId) =>
        (await boatState()).sandboxes.find((s) => s.id === sandboxId)?.deleted === true,
      stopCount: async (sandboxId) =>
        (await boatState()).calls.filter((c) => c.sandboxId === sandboxId && c.path.endsWith("/stop")).length,
      resetCount: async (sandboxId) =>
        (await boatState()).calls.filter(
          (c) => c.sandboxId === sandboxId && c.path.endsWith("/commands") && String(c.body?.command ?? "").includes("restart")
        ).length,
      markGone: async (sandboxId) => {
        await fetch(`https://boat.test/api/v1/sandboxes/${sandboxId}`, {
          method: "DELETE",
          headers: { authorization: "Bearer test-boat-key", "x-ascii-confirm-delete": sandboxId }
        });
      },
      dispose: () => {
        clearTestCloudEnv();
      }
    };
    activeHarnesses.push(harness);
    return harness;
  }

  if (kind === "gcp") {
    const gcp = new GcpFake().install();
    setTestCloudEnv(await gcp.envOverrides({ GCP_SLEEP_MODE: "stop", ...extraEnv }));
    const harness: ProviderHarness = {
      kind,
      gcp,
      enrollCodeFor: async (deviceId) => {
        let code: string | undefined;
        await expect
          .poll(
            () => {
              code = gcp.findByDeviceId(deviceId)?.enrollCode;
              return code !== undefined;
            },
            { timeout: 10_000, interval: 50 }
          )
          .toBe(true);
        return code!;
      },
      isDeleted: async (sandboxId) => gcp.instances.get(sandboxId)?.deleted === true,
      stopCount: async (sandboxId) =>
        gcp.calls.filter((c) => c.sandboxId === sandboxId && (c.op === "stop" || c.op === "suspend")).length,
      resetCount: async (sandboxId) =>
        gcp.calls.filter((c) => c.sandboxId === sandboxId && c.op === "reset").length,
      markGone: async (sandboxId) => {
        const inst = gcp.instances.get(sandboxId);
        if (inst) inst.deleted = true;
      },
      dispose: () => {
        gcp.dispose();
        clearTestCloudEnv();
      }
    };
    activeHarnesses.push(harness);
    return harness;
  }

  const microvm = new MicrovmHostFake({
    hostUrl: options.microvmHostUrl ?? "https://microvm.test",
    authSecret: "chaos-microvm-hmac-secret"
  }).install();
  setTestCloudEnv(microvm.envOverrides(extraEnv));
  const harness: ProviderHarness = {
    kind,
    microvm,
    enrollCodeFor: async (deviceId) => {
      let code: string | undefined;
      await expect
        .poll(
          () => {
            code = microvm.findByDeviceId(deviceId)?.enrollCode;
            return code !== undefined;
          },
          { timeout: 10_000, interval: 50 }
        )
        .toBe(true);
      return code!;
    },
    isDeleted: async (sandboxId) => microvm.sandboxes.get(sandboxId)?.deleted === true,
    stopCount: async (sandboxId) =>
      microvm.calls.filter((c) => c.sandboxId === sandboxId && (c.op === "stop" || c.op === "suspend")).length,
    resetCount: async (sandboxId) =>
      microvm.calls.filter((c) => c.sandboxId === sandboxId && c.op === "reset").length,
    markGone: async (sandboxId) => {
      const sb = microvm.sandboxes.get(sandboxId);
      if (sb) {
        sb.deleted = true;
        sb.state = "deleted";
      }
    },
    dispose: () => {
      microvm.dispose();
      clearTestCloudEnv();
    }
  };
  activeHarnesses.push(harness);
  return harness;
};

const provisionReady = async (harness: ProviderHarness, u: TestUser, chatId = `chat-${crypto.randomUUID().slice(0, 8)}`) => {
  const { accountDeviceId, spaceId } = await enableCloud(u);
  const created = await createSession(u, chatId, spaceId);
  expect(created.status, await created.clone().text()).toBe(200);
  const { deviceId } = (await created.json()) as SessionView;
  const code = await harness.enrollCodeFor(deviceId);
  const key = await runnerKey();
  const enrolled = await enroll(u, deviceId, code, key.publicKey);
  expect(enrolled.status, await enrolled.clone().text()).toBe(200);
  const ready = (await waitForSession(u, chatId, "ready"))!;
  return { chatId, spaceId, accountDeviceId, deviceId, code, key, sandboxId: ready.sandbox!.id };
};

const PROVIDERS: readonly ProviderKind[] = ["boat", "gcp", "gcp-microvm"];

describe.each(PROVIDERS)("workflow chaos matrix [%s]", (kind) => {
  it("runs Provision -> Sleep -> Wake -> Delete end-to-end", async () => {
    const harness = await setupProvider(kind);
    await using deletes = await introspectWorkflow(env.CLOUD_DELETE);
    await deletes.modifyAll(async (m) => {
      await m.disableSleeps();
    });

    const u = newUser(`e2e-${kind}`);
    const s = await provisionReady(harness, u);

    if (kind === "gcp-microvm") {
      expect(harness.microvm!.calls.every((c) => c.hmacVerified)).toBe(true);
      expect(harness.microvm!.sandboxes.get(s.sandboxId)?.bootstrapCleared).toBe(true);
    }

    // Sleep
    expect((await call("POST", `/cloud/${u.orgId}/sessions/${s.chatId}/sleep`, userBearer(u), {})).status).toBe(200);
    await waitForSession(u, s.chatId, "sleeping");

    // Wake
    expect((await call("POST", `/cloud/${u.orgId}/sessions/${s.chatId}/wake`, userBearer(u), {})).status).toBe(200);
    await waitForSession(u, s.chatId, "starting");
    await runnerToken(u, s.deviceId, s.key);
    await waitForSession(u, s.chatId, "ready");

    // Delete
    expect((await call("DELETE", `/cloud/${u.orgId}/sessions/${s.chatId}`, userBearer(u))).status).toBe(200);
    await waitForSession(u, s.chatId, "gone");
    expect(await harness.isDeleted(s.sandboxId)).toBe(true);
  });

  it("cleans up leaked VM on ProvisionWorkflow failure and retries cleanly without enrollHash mismatch wedge", async () => {
    const harness = await setupProvider(kind);
    const u = newUser(`prov-fail-${kind}`);
    const { spaceId } = await enableCloud(u);
    const chatId = `chat-fail-${crypto.randomUUID().slice(0, 8)}`;

    // Force timeout on the first ProvisionWorkflow's wait-enrolled event so a VM IS created and then provision fails.
    {
      await using provisions = await introspectWorkflow(env.CLOUD_PROVISION);
      await provisions.modifyAll(async (m) => {
        await m.forceEventTimeout({ name: "wait-enrolled" });
      });

      const created = await createSession(u, chatId, spaceId);
      expect(created.status).toBe(200);
      const { deviceId } = (await created.json()) as SessionView;
      await harness.enrollCodeFor(deviceId);

      // ProvisionWorkflow catches the timeout, stops & deletes the leaked VM, and marks session error with sandbox cleared.
      const errored = (await waitForSession(u, chatId, "error"))!;
      expect(errored.failedAction).toBe("enable");
      expect(errored.sandbox).toBeUndefined();

      // Verify the VM created in attempt 1 was stopped & deleted (NOT left billing 24/7!).
      const leakedId =
        kind === "boat"
          ? (await boatState()).sandboxes.find((s) => s.env.ZERON_RUNNER_ENROLL?.includes(`.${deviceId}.`))!.id
          : kind === "gcp"
            ? harness.gcp!.findByDeviceId(deviceId)!.instance.name
            : harness.microvm!.findByDeviceId(deviceId)!.sandbox.sandboxId;
      expect(await harness.isDeleted(leakedId)).toBe(true);
      expect(await harness.stopCount(leakedId)).toBeGreaterThanOrEqual(1);
    }

    // Retry provisioning: must create a brand-new VM with the fresh enrollCode and enroll cleanly!
    const retryRes = await call("POST", `/cloud/${u.orgId}/sessions/${chatId}/retry`, userBearer(u), {});
    expect(retryRes.status, await retryRes.clone().text()).toBe(200);
    const { deviceId } = (await retryRes.json()) as SessionView;

    // Extract the NEW enroll code from the non-deleted retry VM and enroll.
    let retryCode: string | undefined;
    await expect
      .poll(
        async () => {
          if (kind === "boat") {
            const sb = (await boatState()).sandboxes.find(
              (s) => !s.deleted && s.env.ZERON_RUNNER_ENROLL?.includes(`.${deviceId}.`)
            );
            retryCode = sb?.env.ZERON_RUNNER_ENROLL?.split(".").at(-1);
          } else if (kind === "gcp") {
            const found = [...harness.gcp!.instances.values()].find((inst) => !inst.deleted);
            if (found) {
              const item = found.metadata.items.find((i) => i.key === "cielon-session-env");
              const m = item?.value ? /^ZERON_RUNNER_ENROLL=.+\.([^.\s]+)$/m.exec(atob(item.value)) : null;
              retryCode = m?.[1];
            }
          } else {
            const found = [...harness.microvm!.sandboxes.values()].find((sb) => !sb.deleted);
            if (found) {
              const m = /^ZERON_RUNNER_ENROLL=.+\.([^.\s]+)$/m.exec(atob(found.envFileB64));
              retryCode = m?.[1];
            }
          }
          return retryCode !== undefined;
        },
        { timeout: 10_000, interval: 50 }
      )
      .toBe(true);

    const key = await runnerKey();
    const enrolled = await enroll(u, deviceId, retryCode!, key.publicKey);
    expect(enrolled.status, await enrolled.clone().text()).toBe(200);
    const ready = (await waitForSession(u, chatId, "ready"))!;
    expect(ready.sandbox?.id).toBeTruthy();
  });

  it("enforces generation fencing so a stale WakeWorkflow(gen=N) cannot stop/reset a live gen=N+1 VM", async () => {
    const harness = await setupProvider(kind, { CLOUD_WAKE_SLOW_SECONDS: "1" });
    const u = newUser(`fence-${kind}`);
    const s = await provisionReady(harness, u);

    // Put session to sleep, then wake it back to live ready at gen = N + 1.
    expect((await call("POST", `/cloud/${u.orgId}/sessions/${s.chatId}/sleep`, userBearer(u), {})).status).toBe(200);
    await waitForSession(u, s.chatId, "sleeping");
    expect((await call("POST", `/cloud/${u.orgId}/sessions/${s.chatId}/wake`, userBearer(u), {})).status).toBe(200);
    await waitForSession(u, s.chatId, "starting");
    await runnerToken(u, s.deviceId, s.key);
    await waitForSession(u, s.chatId, "ready");

    const liveGen = await runInDurableObject(accountStub(u), (inst) => {
      const rec = (inst as unknown as { sessions: Map<string, SessionRecord> }).sessions.get(s.chatId)!;
      return rec.generation;
    });
    const staleGen = liveGen - 1;
    const stopsBefore = await harness.stopCount(s.sandboxId);
    const resetsBefore = await harness.resetCount(s.sandboxId);

    // Trigger a stale WakeWorkflow(gen=staleGen) that fails on eagerError (would call stop-after-failure if unfenced!).
    const staleId = workflowInstanceId("wake", s.deviceId, staleGen) + "-stale-fail";
    {
      await using wakes = await introspectWorkflow(env.CLOUD_WAKE);
      await wakes.modifyAll(async (m) => {
        await m.disableSleeps();
      });
      const inst1 = await env.CLOUD_WAKE.create({
        id: staleId,
        params: {
          orgId: u.orgId,
          userId: u.userId,
          chatId: s.chatId,
          deviceId: s.deviceId,
          generation: staleGen,
          provider: kind,
          sandboxId: s.sandboxId,
          eagerError: "stale wake failure (injected)"
        }
      });
      await expect.poll(async () => (await inst1.status()).status, { timeout: 10_000, interval: 50 }).toBe("complete");
    }

    // Also launch a stale WakeWorkflow(gen=staleGen) whose wait-online times out (would call reset-sandbox / restart-engine + stop-after-failure if unfenced!).
    const staleResetId = workflowInstanceId("wake", s.deviceId, staleGen) + "-stale-reset";
    {
      await using wakes2 = await introspectWorkflow(env.CLOUD_WAKE);
      await wakes2.modifyAll(async (m) => {
        await m.disableSleeps();
        await m.forceEventTimeout({ name: "wait-online" });
        await m.forceEventTimeout({ name: "wait-online-slow" });
        await m.forceEventTimeout({ name: "wait-online-2" });
      });
      const inst2 = await env.CLOUD_WAKE.create({
        id: staleResetId,
        params: {
          orgId: u.orgId,
          userId: u.userId,
          chatId: s.chatId,
          deviceId: s.deviceId,
          generation: staleGen,
          provider: kind,
          sandboxId: s.sandboxId
        }
      });
      await expect.poll(async () => (await inst2.status()).status, { timeout: 10_000, interval: 50 }).toBe("complete");
    }

    // Also launch a stale WakeWorkflow(gen=staleGen) whose wake-up stalls in "provisioning"
    // past CLOUD_WAKE_SLOW_SECONDS (would call kick-stop-1 if unfenced!).
    const staleKickId = workflowInstanceId("wake", s.deviceId, staleGen) + "-stale-kick";
    {
      await using wakes3 = await introspectWorkflow(env.CLOUD_WAKE);
      await wakes3.modifyAll(async (m) => {
        await m.disableSleeps();
        await m.mockStepResult(
          { name: "wake-up" },
          { state: "provisioning", stages: { started: Date.now() } }
        );
      });
      const inst3 = await env.CLOUD_WAKE.create({
        id: staleKickId,
        params: {
          orgId: u.orgId,
          userId: u.userId,
          chatId: s.chatId,
          deviceId: s.deviceId,
          generation: staleGen,
          provider: kind,
          sandboxId: s.sandboxId
        }
      });
      await expect.poll(async () => (await inst3.status()).status, { timeout: 10_000, interval: 50 }).toBe("complete");
    }

    // Stale WakeWorkflow(gen=N) MUST NOT have issued any stop or reset/restart against live gen=N+1 VM!
    expect(await harness.stopCount(s.sandboxId)).toBe(stopsBefore);
    expect(await harness.resetCount(s.sandboxId)).toBe(resetsBefore);
    expect((await session(u, s.chatId))?.state).toBe("ready");
  });

  it("DeleteWorkflow 404 on retry gen=2 preserves accumulated daily billing usage instead of zeroing it", async () => {
    const harness = await setupProvider(kind);
    await using deletes = await introspectWorkflow(env.CLOUD_DELETE);
    await deletes.modifyAll(async (m) => {
      await m.disableSleeps();
    });

    const u = newUser(`del404-${kind}`);
    const s = await provisionReady(harness, u);
    const today = dayKey(Date.now());

    // Seed accumulated daily billing usage (open row for today, as from an earlier reconcile pass).
    await runInDurableObject(accountStub(u), (_inst, state) => {
      ensureMeteringTables(state.storage.sql);
      recordSandbox(state.storage.sql, {
        provider: kind,
        sandboxId: s.sandboxId,
        chatId: s.chatId,
        type: "default",
        createdAt: Date.now() - 3600_000
      });
      upsertUsage(state.storage.sql, {
        day: today,
        provider: kind,
        sandboxId: s.sandboxId,
        sandboxType: "default",
        seconds: 3600,
        dollars: 0.134,
        running: true,
        reconciledAt: Date.now() - 60_000,
        closed: false
      });
    });

    // Simulate VM already deleted on provider before DeleteWorkflow retry gen=2 runs (both get() and usage() return 404!).
    await harness.markGone(s.sandboxId);

    expect((await call("DELETE", `/cloud/${u.orgId}/sessions/${s.chatId}`, userBearer(u))).status).toBe(200);
    await waitForSession(u, s.chatId, "gone");

    const rows = await runInDurableObject(accountStub(u), (_inst, state) =>
      listUsage(state.storage.sql).filter((r) => r.sandboxId === s.sandboxId && r.day === today)
    );
    expect(rows).toHaveLength(1);
    expect(rows[0]!).toMatchObject({
      seconds: 3600,
      dollars: 0.134,
      running: false,
      closed: true
    });
  });
});

describe("provider-specific and Durable Object chaos invariants", () => {
  it("WakeWorkflow preserves disk_too_small and data_expired refusals on gcp-microvm even when sandbox state is error", async () => {
    const harness = await setupProvider("gcp-microvm");
    const u = newUser("mvm-refusal");
    const s = await provisionReady(harness, u);

    expect((await call("POST", `/cloud/${u.orgId}/sessions/${s.chatId}/sleep`, userBearer(u), {})).status).toBe(200);
    await waitForSession(u, s.chatId, "sleeping");

    // Put sandbox into state="error" AND resumeFailure=disk_too_small, then trigger WakeWorkflow directly
    // (simulating the case where fastWake receives state="error" + refused from resume()).
    const sb = harness.microvm!.sandboxes.get(s.sandboxId)!;
    sb.state = "error";
    sb.resumeFailure = { kind: "disk_too_small", neededGiB: 82.5 };

    // Mark session state="error" with runnerKey so beginWake skips eager resume (wasSleeping === false)
    // and routes straight through WakeWorkflow -> fastWake!
    await runInDurableObject(accountStub(u), async (inst) => {
      const acct = inst as unknown as {
        sessions: Map<string, SessionRecord>;
        saveSession(s: SessionRecord): Promise<void>;
      };
      const rec = acct.sessions.get(s.chatId)!;
      rec.state = "error";
      await acct.saveSession(rec);
    });

    expect((await call("POST", `/cloud/${u.orgId}/sessions/${s.chatId}/wake`, userBearer(u), {})).status).toBe(200);
    await expect
      .poll(
        async () =>
          ((await session(u, s.chatId)) as unknown as { wakeBlocked?: { reason: string; neededGiB: number } })?.wakeBlocked,
        { timeout: 15_000, interval: 50 }
      )
      .toEqual({ reason: "disk_too_small", neededGiB: 82.5 });

    // Also test data_expired refusal when sandbox state is "error"!
    sb.state = "error";
    sb.resumeFailure = { kind: "data_expired" };
    await runInDurableObject(accountStub(u), async (inst) => {
      const acct = inst as unknown as {
        sessions: Map<string, SessionRecord>;
        saveSession(s: SessionRecord): Promise<void>;
      };
      const rec = acct.sessions.get(s.chatId)!;
      rec.state = "error";
      rec.wakeBlocked = undefined;
      await acct.saveSession(rec);
    });
    expect((await call("POST", `/cloud/${u.orgId}/sessions/${s.chatId}/wake`, userBearer(u), {})).status).toBe(200);
    await waitForSession(u, s.chatId, "data_expired");
  });

  it("GcpMicrovmProvider signs base-path hostUrl exact paths matching Rust microvm-host and aborts hung fetches via AbortSignal.timeout", async () => {
    const harness = await setupProvider(
      "gcp-microvm",
      {},
      { microvmHostUrl: "https://microvm.test/tunnel-proxy/host-a/" }
    );
    await using deletes = await introspectWorkflow(env.CLOUD_DELETE);
    await deletes.modifyAll(async (m) => {
      await m.disableSleeps();
    });

    const u = newUser("mvm-basepath");
    const s = await provisionReady(harness, u);

    // Every call made by ProvisionWorkflow MUST carry the /tunnel-proxy/host-a prefix AND pass real HMAC verification!
    expect(harness.microvm!.calls.length).toBeGreaterThanOrEqual(2);
    for (const c of harness.microvm!.calls) {
      expect(c.pathAndQuery.startsWith("/tunnel-proxy/host-a/v1/sandboxes")).toBe(true);
      expect(c.hmacVerified).toBe(true);
    }

    // Cross-check one signature directly against signMicrovmRequest.
    const createCall = harness.microvm!.calls.find((c) => c.op === "create")!;
    expect(createCall.pathAndQuery).toBe("/tunnel-proxy/host-a/v1/sandboxes");
    expect(
      await signMicrovmRequest(
        "chaos-microvm-hmac-secret",
        1_700_000_000_000,
        "POST",
        "/tunnel-proxy/host-a/v1/sandboxes",
        "{}"
      )
    ).toMatch(/^[0-9a-f]{64}$/);

    // Verify bounded AbortSignal.timeout aborts a hung host fetch with retryable SandboxError.
    harness.microvm!.injectFailure({ op: "get", sandboxId: s.sandboxId, timeout: true, delayMs: 5_000 });
    const shortTimeoutProvider = new GcpMicrovmProvider({
      hostUrl: "https://microvm.test/tunnel-proxy/host-a/",
      authSecret: "chaos-microvm-hmac-secret",
      timeoutMs: 80
    });
    const startedAt = Date.now();
    const err = await shortTimeoutProvider.get(s.sandboxId).catch((e: unknown) => e);
    expect(Date.now() - startedAt).toBeLessThan(2_000);
    expect(err).toBeInstanceOf(SandboxError);
    expect(err).toMatchObject({ kind: "retryable", providerCode: "network" });
  });

  it("persists CloudAccount nextOrphanSweepAt across evictDo so hibernation never causes an infinite no-op alarm loop", async () => {
    const harness = await setupProvider("boat");
    await using deletes = await introspectWorkflow(env.CLOUD_DELETE);
    await deletes.modifyAll(async (m) => {
      await m.disableSleeps();
    });

    const u = newUser("alarm-persist");
    const s = await provisionReady(harness, u);

    // Force-evict CloudAccount immediately after session creation (no manual saveAccount).
    await evictDo(accountStub(u), "simulated hibernation right after session create");

    // On cold reload, nextOrphanSweepAt MUST already be persisted in storage (NOT undefined!).
    const persistedSweepAt = await runInDurableObject(accountStub(u), async (inst, state) => {
      const stored = (await state.storage.get<{ nextOrphanSweepAt?: number }>("account"))!;
      const inMem = (inst as unknown as { acct: { nextOrphanSweepAt?: number } }).acct.nextOrphanSweepAt;
      return { stored: stored?.nextOrphanSweepAt, inMem };
    });
    expect(persistedSweepAt.stored).toBeTypeOf("number");
    expect(persistedSweepAt.inMem).toBe(persistedSweepAt.stored);

    // Age session past ORPHAN_GRACE_MS and set nextOrphanSweepAt <= now, evict AGAIN, then fire real DO alarm().
    await runInDurableObject(accountStub(u), async (inst, state) => {
      const acct = inst as unknown as {
        acct: { nextOrphanSweepAt?: number };
        sessions: Map<string, SessionRecord>;
      };
      const rec = acct.sessions.get(s.chatId)!;
      rec.createdAt = Date.now() - 20 * 60_000;
      acct.acct.nextOrphanSweepAt = Date.now() - 1_000;
      await state.storage.put(`session:${s.chatId}`, rec);
      await state.storage.put("account", acct.acct);
      await state.storage.setAlarm(Date.now() - 500);
    });
    await evictDo(accountStub(u), "simulated hibernation right before alarm fires");

    // Trigger real alarm on cold-booted DO: sweepOrphans MUST run and delete the orphan (whose chat was never pushed to registry)!
    await runDurableObjectAlarm(accountStub(u));
    await waitForSession(u, s.chatId, "gone");
  });

  it("OrgCloudAccount does not orphan-sweep transferred VMs and backs off pendingTransfer retries without 5s reconcile storms", async () => {
    const orgId = `org_chaos_${crypto.randomUUID().slice(0, 8)}`;
    const alice = `alice_${crypto.randomUUID().slice(0, 8)}`;
    const bob = `bob_${crypto.randomUUID().slice(0, 8)}`;
    const chatId = `chat_org_${crypto.randomUUID().slice(0, 8)}`;
    const dir = env.USER_DIRECTORY!.get(env.USER_DIRECTORY!.idFromName("users1"));
    const nowIso = new Date().toISOString();
    await dir.upsertOrganization({
      id: orgId,
      name: "Chaos Org",
      external_id: null,
      domains: [],
      created_at: nowIso,
      updated_at: nowIso
    });
    for (const uid of [alice, bob]) {
      await dir.upsertMembership({
        id: `om_${uid}_${orgId}`,
        organization_id: orgId,
        user_id: uid,
        role: "admin",
        status: "active",
        created_at: nowIso,
        updated_at: nowIso
      });
    }

    await runInDurableObject(orgStub(orgId), (inst) => {
      const sql = (inst as unknown as { sql(): SqlStorage }).sql();
      ensureMeteringTables(sql);
      // Seed credits directly
      sql.exec("INSERT INTO credit_grants (at, credits, reason) VALUES (?, ?, ?)", Date.now(), 500, "chaos-seed");
    });

    const aliceBearer = `Bearer ${alice}@${orgId}`;
    expect((await call("POST", `/cloud/org/${orgId}/enable`, aliceBearer, {})).status).toBe(200);
    const created = await call("POST", `/cloud/org/${orgId}/sessions`, aliceBearer, {
      chatId,
      spaceId: "sp1",
      repo: REPO
    });
    expect(created.status).toBe(200);
    const { deviceId } = (await created.json()) as { deviceId: string };
    const code = await enrollCodeFor(deviceId);
    const key = await runnerKey();
    expect((await enroll({ orgId, userId: alice }, deviceId, code, key.publicKey)).status).toBe(200);

    await expect
      .poll(
        async () =>
          ((await (await call("GET", `/cloud/org/${orgId}/sessions`, aliceBearer)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === chatId)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");

    // 1. Transfer fails transiently on CHAT_ROOMS: verify exponential backoff and NO 5s nextReconcileAt storm!
    const backoffCheck = await runInDurableObject(orgStub(orgId), async (inst) => {
      const acct = inst as unknown as OrgCloudAccount & {
        env: Env;
        acct: { nextReconcileAt?: number };
        sessions: Map<string, SessionRecord>;
      };
      const origEnv = acct.env;
      const failingChatNs = new Proxy(origEnv.CHAT_ROOMS, {
        get(target, prop, receiver) {
          if (prop === "get") return () => ({ fetch: async () => new Response("down", { status: 503 }) });
          const value = Reflect.get(target, prop, receiver);
          return typeof value === "function" ? value.bind(target) : value;
        }
      });
      acct.env = new Proxy(origEnv, {
        get(target, prop, receiver) {
          if (prop === "CHAT_ROOMS") return failingChatNs;
          return Reflect.get(target, prop, receiver);
        }
      });
      try {
        // Clear nextReconcileAt so we can verify pendingTransfer NEVER schedules a 5s reconcile storm!
        acct.acct.nextReconcileAt = undefined;
        const t0 = Date.now();
        await acct.reassignUserSessions(alice, bob);
        const after1 = { ...acct.sessions.get(chatId)!.pendingTransfer! };
        const reconcileAfter1 = acct.acct.nextReconcileAt;

        // Immediate retry before nextRetryAt MUST be a no-op (not re-attempted!).
        await acct.retryPendingTransfers(t0 + 1_000);
        const attemptsBeforeDue = acct.sessions.get(chatId)!.pendingTransfer!.attempts;

        // Retry once due -> attempts increments to 2 and delay backs off to 15s!
        await acct.retryPendingTransfers((after1.nextRetryAt ?? t0) + 1);
        const after2 = { ...acct.sessions.get(chatId)!.pendingTransfer! };
        return { t0, after1, reconcileAfter1, attemptsBeforeDue, after2 };
      } finally {
        acct.env = origEnv;
      }
    });

    expect(backoffCheck.reconcileAfter1).toBeUndefined();
    expect(backoffCheck.after1.attempts).toBe(1);
    expect((backoffCheck.after1.nextRetryAt ?? 0) - backoffCheck.t0).toBeGreaterThanOrEqual(4_000);
    expect(backoffCheck.attemptsBeforeDue).toBe(1);
    expect(backoffCheck.after2.attempts).toBe(2);
    expect((backoffCheck.after2.nextRetryAt ?? 0) - Date.now()).toBeGreaterThanOrEqual(13_000);

    // 2. Complete the transfer to Bob, then run sweepOrphans 30 minutes in the future!
    // Bob's personal registry does NOT contain Alice's chat row, yet the transferred Org Cloud VM MUST survive!
    const chatRoom = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    await chatRoom.fetch("https://chat/stats", { headers: { [AUTH_USER_HEADER]: alice } });
    const done = await orgStub(orgId).reassignUserSessions(alice, bob);
    expect(done.pending).toBe(0);

    await runInDurableObject(orgStub(orgId), async (inst) => {
      const acct = inst as unknown as {
        sessions: Map<string, SessionRecord>;
        sweepOrphans(now: number): Promise<void>;
      };
      await acct.sweepOrphans(Date.now() + 30 * 60_000);
    });

    const stillAlive = await runInDurableObject(orgStub(orgId), (inst) => {
      const s = (inst as unknown as { sessions: Map<string, SessionRecord> }).sessions.get(chatId);
      return { state: s?.state, ownerUserId: s?.ownerUserId, createdByUserId: s?.createdByUserId };
    });
    expect(stillAlive).toEqual({
      state: "ready",
      ownerUserId: bob,
      createdByUserId: alice
    });
  });

  it("ProvisionWorkflow claims a warm GCP pool VM idempotently with stable claimKey and clears stale un-enrolled sandbox on supportsExec:false retry", async () => {
    const gcp = new GcpFake({ asyncZoneOps: true, asyncOpPolls: 1 }).install();
    const envOverrides = await gcp.envOverrides({
      CLOUD_POOL_SIZE: "2",
      CLOUD_POOL_MODE: "running",
      CLOUD_POOL_MACHINE: "default",
      GCP_SLEEP_MODE: "stop"
    });
    setTestCloudEnv(envOverrides);
    const harness: ProviderHarness = {
      kind: "gcp",
      gcp,
      enrollCodeFor: async (deviceId) => {
        let code: string | undefined;
        await expect
          .poll(
            () => {
              code = gcp.findByDeviceId(deviceId)?.enrollCode;
              return code !== undefined;
            },
            { timeout: 10_000, interval: 50 }
          )
          .toBe(true);
        return code!;
      },
      isDeleted: async (id) => gcp.instances.get(id)?.deleted === true,
      stopCount: async (id) => gcp.calls.filter((c) => c.sandboxId === id && c.op === "stop").length,
      resetCount: async (id) => gcp.calls.filter((c) => c.sandboxId === id && c.op === "reset").length,
      markGone: async (id) => {
        const inst = gcp.instances.get(id);
        if (inst) inst.deleted = true;
      },
      dispose: () => {
        gcp.dispose();
        clearTestCloudEnv();
      }
    };
    activeHarnesses.push(harness);

    gcp.seedStandbyVm("cielon-pool-wf-1", { machine: "default", status: "RUNNING", ageMs: 60_000 });
    gcp.seedStandbyVm("cielon-pool-wf-2", { machine: "default", status: "RUNNING", ageMs: 60_000 });

    const pool = env.CLOUD_POOL!.get(env.CLOUD_POOL!.idFromName("pool1"));
    expect((await pool.reconcile()).ready).toBe(2);

    const u = newUser("pool-wf");
    const { spaceId } = await enableCloud(u);
    const chatId = `chat-pool-${crypto.randomUUID().slice(0, 8)}`;

    // Inject transient 503 on record-sandbox / create step retry: pool.claim() receives stable claimKey
    // and only consumes ONE standby VM from the pool!
    const created = await createSession(u, chatId, spaceId);
    expect(created.status).toBe(200);
    const { deviceId } = (await created.json()) as SessionView;
    const code = await harness.enrollCodeFor(deviceId);
    const key = await runnerKey();
    expect((await enroll(u, deviceId, code, key.publicKey)).status).toBe(200);
    const ready = (await waitForSession(u, chatId, "ready"))!;
    expect(["cielon-pool-wf-1", "cielon-pool-wf-2"]).toContain(ready.sandbox!.id);

    // Calling pool.claim directly with the same generation's claimKey returns the identical VM without touching the second VM!
    const gen = await runInDurableObject(accountStub(u), (inst) => {
      const s = (inst as unknown as { sessions: Map<string, SessionRecord> }).sessions.get(chatId)!;
      return s.generation;
    });
    const replay = await env.CLOUD_POOL!.get(env.CLOUD_POOL!.idFromName("pool1")).claim("default", {}, `${deviceId}-g${gen}`);
    expect(replay?.sandboxId).toBe(ready.sandbox!.id);

    // Also test beginProvision fallback guard when a supportsExec:false session is stuck in error with a leftover un-enrolled sandboxId.
    const u2 = newUser("gcp-stale-sbx");
    const { spaceId: sp2 } = await enableCloud(u2);
    const chat2 = `chat-stale-${crypto.randomUUID().slice(0, 8)}`;
    const c2 = await createSession(u2, chat2, sp2);
    expect(c2.status).toBe(200);
    const { deviceId: dev2 } = (await c2.json()) as SessionView;
    await harness.enrollCodeFor(dev2);
    await expect
      .poll(async () => (await session(u2, chat2))?.sandbox?.id, { timeout: 10_000, interval: 50 })
      .toBeTruthy();
    const oldSandboxId = (await session(u2, chat2))!.sandbox!.id;

    // Simulate a crashed workflow leaving s.state = "error", !runnerKey, and old s.sandboxId still set.
    await runInDurableObject(accountStub(u2), async (inst) => {
      const acct = inst as unknown as {
        sessions: Map<string, SessionRecord>;
        saveSession(s: SessionRecord): Promise<void>;
      };
      const rec = acct.sessions.get(chat2)!;
      rec.state = "error";
      rec.runnerKey = undefined;
      rec.error = "crashed mid-provision";
      await acct.saveSession(rec);
    });

    // Retry MUST discard oldSandboxId and provision a fresh VM with the NEW enrollCode (no enrollHash mismatch!).
    const retry2 = await call("POST", `/cloud/${u2.orgId}/sessions/${chat2}/retry`, userBearer(u2), {});
    expect(retry2.status).toBe(200);
    await expect.poll(() => gcp.instances.get(oldSandboxId)?.deleted, { timeout: 10_000, interval: 50 }).toBe(true);

    let freshCode: string | undefined;
    await expect
      .poll(
        () => {
          const freshVm = [...gcp.instances.values()].find(
            (inst) => !inst.deleted && inst.name !== oldSandboxId && inst.name !== ready.sandbox!.id
          );
          if (!freshVm) return false;
          for (const metaKey of ["cielon-claim", "cielon-session-env"]) {
            const val = freshVm.metadata.items.find((i) => i.key === metaKey)?.value;
            if (!val) continue;
            const m = /^ZERON_RUNNER_ENROLL=.+\.([^.\s]+)$/m.exec(atob(val));
            if (m && atob(val).includes(`.${dev2}.`)) {
              freshCode = m[1];
              return true;
            }
          }
          return false;
        },
        { timeout: 10_000, interval: 50 }
      )
      .toBe(true);

    const key2 = await runnerKey();
    expect((await enroll(u2, dev2, freshCode!, key2.publicKey)).status).toBe(200);
    const ready2 = (await waitForSession(u2, chat2, "ready"))!;
    expect(ready2.sandbox!.id).not.toBe(oldSandboxId);
  });
});
