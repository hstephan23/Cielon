import { DurableObject } from "cloudflare:workers";
import type { Env } from "../env";
import { getNamedStub, resolveCloudLocationHint } from "./location";
import { parseMachine } from "./policy";
import { activeProviderName, sandboxProvider } from "./providers";
import { GcpProvider } from "./providers/gcp";
import { SandboxError, type SandboxMachine } from "./sandbox-provider";

export type PoolMode = "running" | "suspended";
export type PoolVmState = "booting" | "ready" | "suspending" | "suspended";

export interface PoolClaimResult {
  readonly sandboxId: string;
  readonly createdAt: number;
  readonly poolHit: true;
}

export interface PoolStatus {
  readonly enabled: boolean;
  readonly target: number;
  readonly mode: PoolMode;
  readonly machine: SandboxMachine;
  readonly ready: number;
  readonly suspended: number;
  readonly booting: number;
  readonly suspending: number;
}

export interface PoolReconcileResult extends PoolStatus {
  readonly created: number;
  readonly reaped: number;
}

const POOL_DO_NAME = "pool1";
const MAX_POOL_SIZE = 20;
const MAX_CREATES_PER_TICK = 3;
const STANDBY_READY_GRACE_MS = 12_000;
const STANDBY_SUSPEND_GRACE_MS = 30_000;
const MAX_STANDBY_AGE_MS = 24 * 60 * 60_000;
const REFILL_ALARM_MS = 2_000;
const SETTLE_ALARM_MS = 15_000;
const STEADY_ALARM_MS = 5 * 60_000;

export const parsePoolSize = (raw: string | undefined): number => {
  const n = Number(raw?.trim());
  if (!Number.isInteger(n) || n <= 0) return 0;
  return Math.min(n, MAX_POOL_SIZE);
};

export const parsePoolMode = (raw: string | undefined): PoolMode =>
  raw?.trim().toLowerCase() === "suspended" ? "suspended" : "running";

export const cloudPoolStub = (
  env: Pick<Env, "CLOUD_POOL" | "CLOUD_POOL_SIZE" | "CLOUD_DO_LOCATION_HINT" | "GCP_ZONE" | "SANDBOX_PROVIDER">,
  options?: { readonly includeWhenZero?: boolean }
): DurableObjectStub<CloudPool> | undefined => {
  if (!env.CLOUD_POOL) return undefined;
  if (activeProviderName(env as Env) !== "gcp") return undefined;
  if (!options?.includeWhenZero && parsePoolSize(env.CLOUD_POOL_SIZE) <= 0) return undefined;
  return getNamedStub(env.CLOUD_POOL, POOL_DO_NAME, resolveCloudLocationHint(env));
};

interface PoolRow {
  sandbox_id: string;
  machine: string;
  state: PoolVmState;
  created_at: number;
  updated_at: number;
}

/** Manages a pre-booted pool of blank GCP Shielded VMs waiting on GCE metadata
 *  `cielon-claim?wait_for_change=true` so new Cloud sessions provision in seconds
 *  instead of waiting for a full GCE VM create + Linux boot. */
export class CloudPool extends DurableObject<Env> {
  private schemaReady = false;
  private gate: Promise<void> = Promise.resolve();

  private withLock<T>(run: () => Promise<T>): Promise<T> {
    const next = this.gate.then(run, run);
    this.gate = next.then(
      () => undefined,
      () => undefined
    );
    return next;
  }

  private sql(): SqlStorage {
    const sql = this.ctx.storage.sql;
    if (!this.schemaReady) {
      sql.exec(`
        CREATE TABLE IF NOT EXISTS pool_vms (
          sandbox_id TEXT PRIMARY KEY,
          machine TEXT NOT NULL,
          state TEXT NOT NULL,
          created_at INTEGER NOT NULL,
          updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_pool_vms_machine_state
          ON pool_vms (machine, state, created_at);
        CREATE TABLE IF NOT EXISTS pool_claims (
          claim_key TEXT PRIMARY KEY,
          sandbox_id TEXT NOT NULL,
          status TEXT NOT NULL,
          created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_pool_claims_sandbox_id
          ON pool_claims (sandbox_id);
        CREATE TABLE IF NOT EXISTS pool_tombstones (
          sandbox_id TEXT PRIMARY KEY,
          created_at INTEGER NOT NULL
        );
      `);
      this.schemaReady = true;
    }
    return sql;
  }

  private gcp(): GcpProvider | undefined {
    if (activeProviderName(this.env) !== "gcp") return undefined;
    const provider = sandboxProvider(this.env, "gcp");
    return provider instanceof GcpProvider ? provider : undefined;
  }

  private targetSize(): number {
    return parsePoolSize(this.env.CLOUD_POOL_SIZE);
  }

  private mode(): PoolMode {
    return parsePoolMode(this.env.CLOUD_POOL_MODE);
  }

  private targetMachine(): SandboxMachine {
    return parseMachine(this.env.CLOUD_POOL_MACHINE ?? this.env.CLOUD_MACHINE);
  }

  private async scheduleAlarm(delayMs: number): Promise<void> {
    const at = Date.now() + delayMs;
    const existing = await this.ctx.storage.getAlarm();
    if (existing === null || existing > at) {
      await this.ctx.storage.setAlarm(at);
    }
  }

  private allRows(): PoolRow[] {
    return [...this.sql().exec("SELECT sandbox_id, machine, state, created_at, updated_at FROM pool_vms ORDER BY created_at ASC")] as unknown as PoolRow[];
  }

  private popClaimable(machine: SandboxMachine): PoolRow | undefined {
    const sql = this.sql();
    // Prefer already-running ("ready") VMs over "suspended" VMs for minimum claim latency.
    const rows = [
      ...sql.exec(
        `SELECT sandbox_id, machine, state, created_at, updated_at
         FROM pool_vms
         WHERE machine = ? AND state IN ('ready', 'suspended')
         ORDER BY CASE state WHEN 'ready' THEN 0 ELSE 1 END, created_at ASC
         LIMIT 1`,
        machine
      )
    ] as unknown as PoolRow[];
    const row = rows[0];
    if (!row) return undefined;
    sql.exec("DELETE FROM pool_vms WHERE sandbox_id = ?", row.sandbox_id);
    return row;
  }

  status(): PoolStatus {
    const target = this.targetSize();
    const rows = this.allRows();
    let ready = 0;
    let suspended = 0;
    let booting = 0;
    let suspending = 0;
    for (const r of rows) {
      if (r.state === "ready") ready++;
      else if (r.state === "suspended") suspended++;
      else if (r.state === "suspending") suspending++;
      else booting++;
    }
    return {
      enabled: target > 0 && this.gcp() !== undefined,
      target,
      mode: this.mode(),
      machine: this.targetMachine(),
      ready,
      suspended,
      booting,
      suspending
    };
  }

  claim(
    machine: SandboxMachine,
    env: Record<string, string>,
    claimKey?: string
  ): Promise<PoolClaimResult | null> {
    return this.withLock(() => this.claimLocked(machine, env, claimKey));
  }

  private async deleteAndTombstone(gcp: GcpProvider, sandboxId: string): Promise<void> {
    const sql = this.sql();
    sql.exec("DELETE FROM pool_vms WHERE sandbox_id = ?", sandboxId);
    sql.exec(
      "INSERT OR REPLACE INTO pool_tombstones (sandbox_id, created_at) VALUES (?, ?)",
      sandboxId,
      Date.now()
    );
    try {
      const res = await gcp.delete(sandboxId);
      if (!res.operationId) {
        sql.exec("DELETE FROM pool_tombstones WHERE sandbox_id = ?", sandboxId);
      }
    } catch (e) {
      console.warn("cloud pool: deleting discarded candidate failed; tombstone retained", sandboxId, String(e));
    }
  }

  private async claimLocked(
    machine: SandboxMachine,
    env: Record<string, string>,
    claimKey?: string
  ): Promise<PoolClaimResult | null> {
    const gcp = this.gcp();
    if (!gcp || this.targetSize() <= 0) return null;
    const sql = this.sql();

    if (claimKey) {
      const existing = [
        ...sql.exec(
          "SELECT sandbox_id, status, created_at FROM pool_claims WHERE claim_key = ? LIMIT 1",
          claimKey
        )
      ] as unknown as { sandbox_id: string; status: string; created_at: number }[];
      if (existing[0]) {
        if (existing[0].status === "claimed") {
          return {
            sandboxId: existing[0].sandbox_id,
            createdAt: existing[0].created_at,
            poolHit: true
          };
        }
        if (existing[0].status === "claiming") {
          const priorId = existing[0].sandbox_id;
          try {
            await gcp.claimStandby(priorId, env, machine, { allowResumeClaim: true });
            const claimedAt = Date.now();
            sql.exec(
              "UPDATE pool_claims SET status = 'claimed', created_at = ? WHERE claim_key = ? AND sandbox_id = ?",
              claimedAt,
              claimKey,
              priorId
            );
            await this.scheduleAlarm(REFILL_ALARM_MS);
            return {
              sandboxId: priorId,
              createdAt: claimedAt,
              poolHit: true
            };
          } catch (e) {
            console.warn("cloud pool: resuming interrupted claim failed; discarding candidate", priorId, String(e));
            sql.exec("DELETE FROM pool_claims WHERE claim_key = ? AND sandbox_id = ?", claimKey, priorId);
            const ownedByOther = e instanceof SandboxError && e.providerCode === "already_claimed_other";
            if (!ownedByOther) {
              await this.deleteAndTombstone(gcp, priorId);
            }
          }
        }
      }
    }

    // Try up to 2 pooled VMs in case the first was deleted/preempted out-of-band.
    for (let attempt = 0; attempt < 2; attempt++) {
      const candidate = this.popClaimable(machine);
      if (!candidate) break;
      const now = Date.now();
      const trackingKey = claimKey ?? `anon:${candidate.sandbox_id}`;
      // Persist an in-progress claim marker BEFORE mutating GCE so a cold
      // reconcile after DO eviction never re-inserts this VM into pool_vms.
      sql.exec(
        `INSERT INTO pool_claims (claim_key, sandbox_id, status, created_at)
         VALUES (?, ?, 'claiming', ?)
         ON CONFLICT(claim_key) DO UPDATE SET sandbox_id = excluded.sandbox_id, status = 'claiming', created_at = excluded.created_at`,
        trackingKey,
        candidate.sandbox_id,
        now
      );
      try {
        await gcp.claimStandby(candidate.sandbox_id, env, machine);
        const claimedAt = Date.now();
        sql.exec(
          "UPDATE pool_claims SET status = 'claimed', created_at = ? WHERE claim_key = ? AND sandbox_id = ?",
          claimedAt,
          trackingKey,
          candidate.sandbox_id
        );
        await this.scheduleAlarm(REFILL_ALARM_MS);
        return {
          sandboxId: candidate.sandbox_id,
          createdAt: claimedAt,
          poolHit: true
        };
      } catch (e) {
        console.warn("cloud pool: claimStandby failed; discarding candidate", candidate.sandbox_id, String(e));
        sql.exec("DELETE FROM pool_claims WHERE claim_key = ? AND sandbox_id = ?", trackingKey, candidate.sandbox_id);
        sql.exec(
          "INSERT OR REPLACE INTO pool_tombstones (sandbox_id, created_at) VALUES (?, ?)",
          candidate.sandbox_id,
          Date.now()
        );
        this.ctx.waitUntil(gcp.delete(candidate.sandbox_id).catch(() => {}));
      }
    }
    await this.scheduleAlarm(REFILL_ALARM_MS);
    return null;
  }

  async alarm(): Promise<void> {
    try {
      await this.reconcile();
    } catch (e) {
      console.warn("cloud pool: reconcile alarm failed", String(e));
      if (this.targetSize() > 0) {
        await this.scheduleAlarm(STEADY_ALARM_MS);
      }
    }
  }

  reconcile(): Promise<PoolReconcileResult> {
    return this.withLock(() => this.reconcileLocked());
  }

  private async reconcileLocked(): Promise<PoolReconcileResult> {
    const gcp = this.gcp();
    const target = this.targetSize();
    const mode = this.mode();
    const machine = this.targetMachine();
    if (!gcp) {
      return { ...this.status(), created: 0, reaped: 0 };
    }

    const now = Date.now();
    const sql = this.sql();
    const cutoff = now - MAX_STANDBY_AGE_MS;
    sql.exec("DELETE FROM pool_claims WHERE created_at < ?", cutoff);
    sql.exec("DELETE FROM pool_tombstones WHERE created_at < ?", cutoff);

    // Since reconcileLocked holds `this.gate`, any leftover 'claiming' row is from
    // an evicted/crashed claim and must be tombstoned and deleted explicitly
    // (claimStandby may already have relabeled managed-by away from cielon-cloud-pool).
    const abandonedClaims = [
      ...sql.exec("SELECT claim_key, sandbox_id FROM pool_claims WHERE status = 'claiming'")
    ] as unknown as { claim_key: string; sandbox_id: string }[];
    for (const row of abandonedClaims) {
      sql.exec("DELETE FROM pool_claims WHERE claim_key = ?", row.claim_key);
      sql.exec("DELETE FROM pool_vms WHERE sandbox_id = ?", row.sandbox_id);
      sql.exec("INSERT OR REPLACE INTO pool_tombstones (sandbox_id, created_at) VALUES (?, ?)", row.sandbox_id, now);
    }

    const claimedIds = new Set(
      ([...sql.exec("SELECT sandbox_id FROM pool_claims WHERE status = 'claimed'")] as unknown as { sandbox_id: string }[]).map(
        (r) => r.sandbox_id
      )
    );
    const tombstonedIds = new Set(
      ([...sql.exec("SELECT sandbox_id FROM pool_tombstones")] as unknown as { sandbox_id: string }[]).map((r) => r.sandbox_id)
    );

    const live = await gcp.listStandby();
    const liveIds = new Set(live.map((v) => v.sandboxId));

    // Prune DB rows whose GCE instances no longer exist or were already claimed.
    for (const row of this.allRows()) {
      if (!liveIds.has(row.sandbox_id) || claimedIds.has(row.sandbox_id) || tombstonedIds.has(row.sandbox_id)) {
        sql.exec("DELETE FROM pool_vms WHERE sandbox_id = ?", row.sandbox_id);
      }
    }

    let reaped = 0;
    // Explicitly delete tombstoned VMs that no longer appear in listStandby()
    // (e.g., relabeled to cielon-cloud before an interrupted/failed claimStandby).
    for (const sandboxId of tombstonedIds) {
      if (claimedIds.has(sandboxId)) {
        sql.exec("DELETE FROM pool_tombstones WHERE sandbox_id = ?", sandboxId);
        continue;
      }
      if (liveIds.has(sandboxId)) continue;
      try {
        const res = await gcp.delete(sandboxId);
        if (res.operationId) {
          reaped++;
        } else {
          sql.exec("DELETE FROM pool_tombstones WHERE sandbox_id = ?", sandboxId);
        }
      } catch (e) {
        console.warn("cloud pool: reap tombstoned VM failed", sandboxId, String(e));
      }
    }

    let keptForTarget = 0;
    const preferSuspend = mode === "suspended" && gcp.capabilities.supportsSuspend === true;

    for (const vm of live) {
      // Never re-insert or delete a VM already claimed by a live user session
      // (e.g., if GCE's list filter lags slightly behind setLabels).
      if (claimedIds.has(vm.sandboxId)) {
        sql.exec("DELETE FROM pool_vms WHERE sandbox_id = ?", vm.sandboxId);
        continue;
      }

      const createdAt = vm.createdAt ?? now;
      const ageMs = now - createdAt;
      const wrongMachine = vm.machine !== machine;
      const expired = ageMs >= MAX_STANDBY_AGE_MS;
      const overCap = target === 0 || keptForTarget >= target;
      const tombstoned = tombstonedIds.has(vm.sandboxId);

      if (tombstoned || vm.state === "error" || vm.state === "deleted" || wrongMachine || expired || overCap) {
        sql.exec("DELETE FROM pool_vms WHERE sandbox_id = ?", vm.sandboxId);
        if (vm.state !== "deleted") {
          try {
            await gcp.delete(vm.sandboxId);
            reaped++;
          } catch (e) {
            console.warn("cloud pool: reap standby VM failed", vm.sandboxId, String(e));
          }
        }
        continue;
      }

      keptForTarget++;
      let nextState: PoolVmState = "booting";
      if (vm.rawStatus === "SUSPENDED") {
        nextState = "suspended";
      } else if (vm.rawStatus === "SUSPENDING") {
        nextState = "suspending";
      } else if (vm.rawStatus === "RUNNING") {
        if (preferSuspend) {
          if (ageMs >= STANDBY_SUSPEND_GRACE_MS) {
            try {
              await gcp.suspend(vm.sandboxId);
              nextState = "suspending";
            } catch (e) {
              console.warn("cloud pool: suspend standby VM failed", vm.sandboxId, String(e));
              nextState = "ready";
            }
          } else {
            nextState = "booting";
          }
        } else {
          nextState = ageMs >= STANDBY_READY_GRACE_MS ? "ready" : "booting";
        }
      } else if (vm.rawStatus === "TERMINATED" || vm.rawStatus === "STOPPED") {
        // Unexpectedly stopped standby VM: reap and replace rather than leaving it cold.
        sql.exec("DELETE FROM pool_vms WHERE sandbox_id = ?", vm.sandboxId);
        keptForTarget--;
        try {
          await gcp.delete(vm.sandboxId);
          reaped++;
        } catch {
          // ignore
        }
        continue;
      }

      sql.exec(
        `INSERT INTO pool_vms (sandbox_id, machine, state, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(sandbox_id) DO UPDATE SET machine = excluded.machine, state = excluded.state, updated_at = excluded.updated_at`,
        vm.sandboxId,
        vm.machine,
        nextState,
        createdAt,
        now
      );
    }

    let created = 0;
    const deficit = Math.max(0, target - keptForTarget);
    const toCreate = Math.min(deficit, MAX_CREATES_PER_TICK);
    for (let i = 0; i < toCreate; i++) {
      try {
        const key = `pool-${machine}-${now}-${crypto.randomUUID()}`;
        const vm = await gcp.createStandby(machine, key);
        sql.exec(
          `INSERT OR REPLACE INTO pool_vms (sandbox_id, machine, state, created_at, updated_at)
           VALUES (?, ?, 'booting', ?, ?)`,
          vm.sandboxId,
          machine,
          vm.createdAt,
          now
        );
        created++;
      } catch (e) {
        console.warn("cloud pool: createStandby failed", String(e));
        break;
      }
    }

    const st = this.status();
    const pendingTombstones =
      ([...sql.exec("SELECT COUNT(*) AS cnt FROM pool_tombstones")] as unknown as { cnt: number }[])[0]?.cnt ?? 0;
    if (target > 0) {
      const needsFastTick =
        st.booting > 0 || st.suspending > 0 || st.ready + st.suspended < target || pendingTombstones > 0;
      await this.scheduleAlarm(needsFastTick ? SETTLE_ALARM_MS : STEADY_ALARM_MS);
    } else if (pendingTombstones > 0) {
      await this.scheduleAlarm(SETTLE_ALARM_MS);
    }
    return { ...st, created, reaped };
  }
}
