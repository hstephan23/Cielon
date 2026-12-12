import type { VaultCaller } from "../../vault/src/api";
import { AUTH_USER_HEADER } from "../env";
import { callOrgRoom } from "../org-room";
import type { RunnerReach } from "../registry-runner";
import {
  CloudAccountBase,
  type CloudCaller,
  type CloudResult,
  type CloudSessionView,
  type EnrollRequest,
  type PendingSessionTransfer,
  type RepoInput,
  type SessionRecord,
  type TokenRequest
} from "./cloud-account";
import {
  creditsOf,
  listSandboxes,
  listUsage,
  monthEnd,
  monthKey,
  monthStart,
  roundDollars,
  secondsPerCredit,
  sizeMultiplier,
  unmeteredCredits
} from "./metering";
import {
  AWAKE_STATES,
  ORG_CLOUD_USER_ID,
  isOrgCloudDevice,
  newOrgCloudDeviceId,
  type CloudScope
} from "./policy";
import type { SandboxMachine } from "./sandbox-provider";
import type { AccountRef } from "./stripe";

export interface OrgMemberUsageEntry {
  readonly userId: string;
  readonly credits: number;
  readonly seconds: number;
  readonly dollars: number;
  readonly sessions: number;
  readonly cap: number | null;
  readonly remainingCap: number | null;
  readonly capExceeded: boolean;
}

export interface OrgMembersUsageView {
  readonly month: string;
  readonly orgCap: number | null;
  readonly totalCredits: number;
  readonly members: readonly OrgMemberUsageEntry[];
}

export interface OrgMemberCapStatus {
  readonly month: string;
  readonly credits: number;
  readonly cap: number | null;
  readonly remainingCap: number | null;
  readonly capExceeded: boolean;
}

const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

const round2 = (value: number): number => Math.round(value * 100) / 100;

const dayOf = (ms: number): string => new Date(ms).toISOString().slice(0, 10);

const orgFail = <T>(status: number, error: string, message: string): CloudResult<T> => ({
  ok: false,
  status,
  error,
  message
});

export class OrgCloudAccount extends CloudAccountBase {
  protected override cloudScope(): CloudScope {
    return "org";
  }

  protected override newDeviceId(): string {
    return newOrgCloudDeviceId();
  }

  protected override indexUserId(): string {
    return ORG_CLOUD_USER_ID;
  }

  protected override sessionUserId(s?: SessionRecord): string {
    return s?.ownerUserId ?? s?.createdByUserId ?? "";
  }

  protected override matches(caller: CloudCaller): boolean {
    return this.acct.orgId === caller.orgId;
  }

  protected override bind(caller: CloudCaller): boolean {
    if (this.acct.orgId === undefined) {
      this.acct.orgId = caller.orgId;
      this.acct.userId = ORG_CLOUD_USER_ID;
      return true;
    }
    return this.acct.orgId === caller.orgId;
  }

  protected override vaultCaller(caller: { readonly orgId: string; readonly userId: string }): VaultCaller {
    return { userId: caller.userId, orgId: caller.orgId, kind: "user", scope: "org" };
  }

  protected override checkoutAccountRef(caller: CloudCaller): AccountRef {
    return { orgId: caller.orgId, userId: ORG_CLOUD_USER_ID, scope: "org" };
  }

  protected override decorateSessionView(s: SessionRecord, view: CloudSessionView): CloudSessionView {
    return {
      ...view,
      createdByUserId: s.createdByUserId ?? s.ownerUserId ?? ORG_CLOUD_USER_ID,
      scope: "org",
      ...(s.pendingTransfer?.needsAdmin ? { needsAdminTransfer: true } : {})
    };
  }

  protected override ensureExtraTables(sql: SqlStorage): void {
    sql.exec(`CREATE TABLE IF NOT EXISTS member_sessions (
      chat_id TEXT PRIMARY KEY,
      created_by_user_id TEXT NOT NULL,
      created_at INTEGER NOT NULL
    )`);
    sql.exec(`CREATE TABLE IF NOT EXISTS member_sandboxes (
      provider TEXT NOT NULL,
      sandbox_id TEXT NOT NULL,
      chat_id TEXT,
      created_by_user_id TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      PRIMARY KEY (provider, sandbox_id)
    )`);
    sql.exec(`CREATE TABLE IF NOT EXISTS member_caps (
      user_id TEXT PRIMARY KEY,
      monthly_credit_cap REAL NOT NULL,
      updated_by TEXT NOT NULL,
      updated_at INTEGER NOT NULL
    )`);
    sql.exec(`CREATE TABLE IF NOT EXISTS session_reassignments (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      chat_id TEXT NOT NULL,
      from_user_id TEXT NOT NULL,
      to_user_id TEXT NOT NULL,
      reassigned_at INTEGER NOT NULL,
      baseline_json TEXT NOT NULL
    )`);
    sql.exec(`CREATE TABLE IF NOT EXISTS org_cloud_meta (
      key TEXT PRIMARY KEY,
      value TEXT NOT NULL
    )`);
  }

  protected override initSessionOwnership(caller: CloudCaller, s: SessionRecord, parentChatId?: string): void {
    const parent = parentChatId ? this.sessions.get(parentChatId) : undefined;
    const creator = parent?.createdByUserId ?? parent?.ownerUserId ?? caller.userId;
    const owner = parent?.ownerUserId ?? parent?.createdByUserId ?? caller.userId;
    s.createdByUserId = creator;
    s.ownerUserId = owner;
    this.sql().exec(
      "INSERT OR IGNORE INTO member_sessions (chat_id, created_by_user_id, created_at) VALUES (?, ?, ?)",
      s.chatId,
      creator,
      s.createdAt
    );
  }

  protected override onSessionDropped(chatId: string): void {
    this.sql().exec("DELETE FROM member_sessions WHERE chat_id = ?", chatId);
  }

  protected override onSandboxRecorded(s: SessionRecord, provider: string, sandboxId: string, createdAt: number): void {
    const activeOwner = s.ownerUserId ?? s.createdByUserId ?? ORG_CLOUD_USER_ID;
    this.sql().exec(
      `INSERT OR IGNORE INTO member_sandboxes (provider, sandbox_id, chat_id, created_by_user_id, created_at)
       VALUES (?, ?, ?, ?, ?)`,
      provider,
      sandboxId,
      s.chatId,
      activeOwner,
      createdAt
    );
  }

  protected override enrollMatches(req: EnrollRequest, s: SessionRecord): boolean {
    if (this.acct.orgId !== req.orgId) return false;
    return (
      req.userId === s.ownerUserId ||
      req.userId === s.createdByUserId ||
      (s.enrolledUserId !== undefined && req.userId === s.enrolledUserId)
    );
  }

  protected override tokenMatches(req: TokenRequest, s: SessionRecord): boolean {
    if (this.acct.orgId !== req.orgId) return false;
    return req.userId === s.ownerUserId || (s.enrolledUserId !== undefined && req.userId === s.enrolledUserId);
  }

  protected override tokenUserId(req: TokenRequest, s: SessionRecord): string {
    return s.ownerUserId ?? req.userId;
  }

  protected override ownsSweptDevice(deviceId: string): boolean {
    return isOrgCloudDevice(deviceId);
  }

  protected override sweepUserIds(): string[] {
    return [...new Set([...this.sessions.values()].map((s) => this.sessionUserId(s)).filter(Boolean))];
  }

  protected override async claimDeviceRoom(deviceId: string, userId: string): Promise<void> {
    await super.claimDeviceRoom(deviceId, userId);
    if (!this.acct.orgId) return;
    try {
      const res = await this.env.DEVICE_ROOMS.get(
        this.env.DEVICE_ROOMS.idFromName(`d3/${this.acct.orgId}/${deviceId}`)
      ).fetch(new Request("https://device/claim", { method: "POST", headers: { [AUTH_USER_HEADER]: userId } }));
      if (!res.ok) console.warn("org cloud: d3 device room claim failed", deviceId, res.status);
    } catch (e) {
      console.warn("org cloud: d3 device room claim threw", deviceId, String(e));
    }
  }

  private readCachedOrgCap(): number | null {
    const row = this.sql()
      .exec<{ value: string }>("SELECT value FROM org_cloud_meta WHERE key = 'org_cap'")
      .toArray()[0];
    if (!row) return null;
    try {
      const parsed = JSON.parse(row.value) as unknown;
      return typeof parsed === "number" && Number.isFinite(parsed) ? parsed : null;
    } catch {
      return null;
    }
  }

  private saveCachedOrgCap(orgCap: number | null): void {
    this.sql().exec(
      `INSERT INTO org_cloud_meta (key, value) VALUES ('org_cap', ?)
       ON CONFLICT (key) DO UPDATE SET value = excluded.value`,
      JSON.stringify(orgCap)
    );
  }

  private async resolveCurrentOrgCap(explicitCap?: number | null): Promise<number | null> {
    if (explicitCap !== undefined) {
      this.saveCachedOrgCap(explicitCap);
      return explicitCap;
    }
    if (this.acct.orgId && this.env.ORG_ROOMS) {
      try {
        const policies = await callOrgRoom(this.env, this.acct.orgId, (r) => r.getPolicies(), { safeToRetry: true });
        if (policies) {
          this.saveCachedOrgCap(policies.orgCloudMemberMonthlyCreditCap);
          return policies.orgCloudMemberMonthlyCreditCap;
        }
      } catch {
      }
    }
    return this.readCachedOrgCap();
  }

  private enforceSpendLimits(userId: string, orgCap: number | null, now = Date.now()): CloudResult<never> | undefined {
    if (this.balance(now) <= 0) return this.outOfCredits();
    const cap = this.memberCapStatus(userId, orgCap, now);
    if (cap.capExceeded) {
      return orgFail(
        402,
        "member_spend_cap_exceeded",
        `Your monthly organization Cloud spend cap (${cap.cap} credits) has been reached.`
      );
    }
    return undefined;
  }

  private checkSessionSpendLimits(caller: CloudCaller, s: SessionRecord, orgCap: number | null, now = Date.now()): CloudResult<never> | undefined {
    if (caller.userId && caller.userId !== ORG_CLOUD_USER_ID) {
      const callerBlocked = this.enforceSpendLimits(caller.userId, orgCap, now);
      if (callerBlocked) return callerBlocked;
    }
    const owner = this.sessionUserId(s);
    if (owner && owner !== caller.userId && owner !== ORG_CLOUD_USER_ID) {
      const ownerBlocked = this.enforceSpendLimits(owner, orgCap, now);
      if (ownerBlocked) return ownerBlocked;
    }
    if ((!caller.userId || caller.userId === ORG_CLOUD_USER_ID) && (!owner || owner === ORG_CLOUD_USER_ID)) {
      if (this.balance(now) <= 0) return this.outOfCredits();
    }
    return undefined;
  }

  private needsAdminError(): CloudResult<never> {
    return orgFail(
      409,
      "needs_admin",
      "This organization Cloud session needs an administrator before it can resume."
    );
  }

  async orgCreateSession(
    caller: CloudCaller,
    chatId: string,
    spaceId: string,
    repo: RepoInput,
    edgeUrl: string,
    options: {
      readonly baseBranch?: string;
      readonly parentChatId?: string;
      readonly reach?: RunnerReach;
      readonly orgCap?: number | null;
    } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const off = this.accountOf(caller);
    if (off) return off;
    const existing = this.sessions.get(chatId);
    if (existing) return this.okSession(existing);
    const orgCap = await this.resolveCurrentOrgCap(options.orgCap);
    const blocked = this.enforceSpendLimits(caller.userId, orgCap);
    if (blocked) return blocked;
    return super.createSession(
      caller,
      chatId,
      spaceId,
      repo,
      edgeUrl,
      options.baseBranch,
      options.parentChatId,
      options.reach
    );
  }

  override async createChildSession(
    caller: CloudCaller,
    chatId: string,
    parentChatId: string,
    edgeUrl: string,
    branch?: string,
    config?: Record<string, unknown>,
    childKind?: "side" | "subagent"
  ): Promise<CloudResult<CloudSessionView>> {
    const off = this.accountOf(caller);
    if (off) return off;
    if (!this.sessions.has(chatId)) {
      const parent = this.sessions.get(parentChatId);
      const owner = parent ? this.sessionUserId(parent) : caller.userId;
      const orgCap = await this.resolveCurrentOrgCap();
      if (owner && owner !== ORG_CLOUD_USER_ID) {
        const blocked = this.enforceSpendLimits(owner, orgCap);
        if (blocked) return blocked;
      } else if (this.balance() <= 0) {
        return this.outOfCredits();
      }
    }
    return super.createChildSession(caller, chatId, parentChatId, edgeUrl, branch, config, childKind);
  }

  async orgWakeSession(
    caller: CloudCaller,
    chatId: string,
    options: { readonly machine?: SandboxMachine; readonly wake?: boolean; readonly orgCap?: number | null } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const s = this.session(caller, chatId);
    if ("ok" in s) return s;
    const orgCap = await this.resolveCurrentOrgCap(options.orgCap);
    if (options.wake !== false && !s.pendingDelete && s.state !== "deleting") {
      if (s.pendingTransfer?.needsAdmin) return this.needsAdminError();
      const blocked = this.checkSessionSpendLimits(caller, s, orgCap);
      if (blocked) return blocked;
    }
    return super.wakeSession(caller, chatId, {
      ...(options.machine !== undefined ? { machine: options.machine } : {}),
      ...(options.wake !== undefined ? { wake: options.wake } : {})
    });
  }

  override async wakeSession(
    caller: CloudCaller,
    chatId: string,
    options: { readonly machine?: SandboxMachine; readonly wake?: boolean } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const s = this.session(caller, chatId);
    if ("ok" in s) return s;
    if (options.wake !== false && !s.pendingDelete && s.state !== "deleting") {
      if (s.pendingTransfer?.needsAdmin) return this.needsAdminError();
      const orgCap = await this.resolveCurrentOrgCap();
      const blocked = this.checkSessionSpendLimits(caller, s, orgCap);
      if (blocked) return blocked;
    }
    return super.wakeSession(caller, chatId, options);
  }

  async orgRetrySession(
    caller: CloudCaller,
    chatId: string,
    edgeUrl: string,
    options: { readonly machine?: SandboxMachine; readonly orgCap?: number | null } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const s = this.session(caller, chatId);
    if ("ok" in s) return s;
    const orgCap = await this.resolveCurrentOrgCap(options.orgCap);
    if (!s.pendingDelete && s.state !== "deleting") {
      if (s.pendingTransfer?.needsAdmin) return this.needsAdminError();
      const blocked = this.checkSessionSpendLimits(caller, s, orgCap);
      if (blocked) return blocked;
    }
    return super.retrySession(caller, chatId, edgeUrl, options.machine);
  }

  override async retrySession(
    caller: CloudCaller,
    chatId: string,
    edgeUrl: string,
    machine?: SandboxMachine
  ): Promise<CloudResult<CloudSessionView>> {
    const s = this.session(caller, chatId);
    if ("ok" in s) return s;
    if (!s.pendingDelete && s.state !== "deleting") {
      if (s.pendingTransfer?.needsAdmin) return this.needsAdminError();
      const orgCap = await this.resolveCurrentOrgCap();
      const blocked = this.checkSessionSpendLimits(caller, s, orgCap);
      if (blocked) return blocked;
    }
    return super.retrySession(caller, chatId, edgeUrl, machine);
  }

  override async autoWake(caller: CloudCaller, deviceId: string, edgeUrl?: string): Promise<boolean> {
    const chatId = this.byDevice.get(deviceId);
    const s = chatId ? this.sessions.get(chatId) : undefined;
    if (!s || !this.matches(caller) || s.pendingDelete || s.state === "deleting") return false;
    if (s.pendingTransfer?.needsAdmin) return false;
    const orgCap = await this.resolveCurrentOrgCap();
    if (this.checkSessionSpendLimits(caller, s, orgCap)) return false;
    return super.autoWake(caller, deviceId, edgeUrl);
  }

  async orgDeleteSession(
    caller: CloudCaller,
    chatId: string,
    options: { readonly isAdmin?: boolean } = {}
  ): Promise<CloudResult<CloudSessionView>> {
    const s = this.session(caller, chatId);
    if ("ok" in s) return s;
    if (caller.deviceId === undefined) {
      const owner = s.createdByUserId ?? s.ownerUserId;
      if (options.isAdmin !== true && owner !== caller.userId) {
        return orgFail(403, "forbidden", "Only the session creator or an organization admin can delete this session.");
      }
    }
    return this.beginDelete(caller, s);
  }

  memberCapStatus(userId: string, orgCap: number | null, now = Date.now()): OrgMemberCapStatus {
    const month = monthKey(now);
    const usage = this.computeMemberUsage(month, orgCap, [userId], now);
    const entry = usage.members.find((m) => m.userId === userId);
    const cap = entry?.cap ?? orgCap;
    const credits = entry?.credits ?? 0;
    return {
      month,
      credits,
      cap,
      remainingCap: cap === null ? null : round2(Math.max(0, cap - credits)),
      capExceeded: cap !== null && credits >= cap
    };
  }

  memberUsage(
    caller: CloudCaller,
    month: string,
    orgCap: number | null,
    memberIds: readonly string[] = [],
    now = Date.now()
  ): CloudResult<OrgMembersUsageView> {
    if (this.acct.orgId !== undefined && !this.matches(caller)) return orgFail(403, "forbidden", "Not your Cloud.");
    return { ok: true, value: this.computeMemberUsage(month, orgCap, memberIds, now) };
  }

  setMemberCap(
    caller: CloudCaller,
    targetUserId: string,
    monthlyCreditCap: number | null,
    orgCap: number | null,
    month: string,
    memberIds: readonly string[] = [],
    now = Date.now()
  ): CloudResult<OrgMembersUsageView> {
    if (!this.bind(caller)) return orgFail(403, "forbidden", "Not your Cloud.");
    if (!ID_RE.test(targetUserId)) return orgFail(400, "bad_request", "Malformed userId.");
    if (
      monthlyCreditCap !== null &&
      (typeof monthlyCreditCap !== "number" || !Number.isFinite(monthlyCreditCap) || monthlyCreditCap < 0)
    ) {
      return orgFail(400, "bad_request", "monthlyCreditCap must be a non-negative number or null.");
    }
    const sql = this.sql();
    if (monthlyCreditCap === null) {
      sql.exec("DELETE FROM member_caps WHERE user_id = ?", targetUserId);
    } else {
      sql.exec(
        `INSERT INTO member_caps (user_id, monthly_credit_cap, updated_by, updated_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET
           monthly_credit_cap = excluded.monthly_credit_cap,
           updated_by = excluded.updated_by,
           updated_at = excluded.updated_at`,
        targetUserId,
        monthlyCreditCap,
        caller.userId,
        now
      );
    }
    const ids = memberIds.includes(targetUserId) ? memberIds : [...memberIds, targetUserId];
    return { ok: true, value: this.computeMemberUsage(month, orgCap, ids, now) };
  }

  private recordOwnerTransition(s: SessionRecord, fromUserId: string, toUserId: string, now: number): void {
    const sql = this.sql();
    const sandboxes = new Set(
      listSandboxes(sql)
        .filter((sb) => sb.chatId === s.chatId)
        .map((sb) => `${sb.provider}/${sb.sandboxId}`)
    );
    const baseline: Record<string, { seconds: number; dollars: number }> = {};
    for (const row of listUsage(sql)) {
      const sbKey = `${row.provider}/${row.sandboxId}`;
      if (!sandboxes.has(sbKey)) continue;
      baseline[`${row.day}\u0000${sbKey}`] = { seconds: row.seconds, dollars: row.dollars };
    }
    sql.exec(
      `INSERT INTO session_reassignments (chat_id, from_user_id, to_user_id, reassigned_at, baseline_json)
       VALUES (?, ?, ?, ?, ?)`,
      s.chatId,
      fromUserId,
      toUserId,
      now,
      JSON.stringify(baseline)
    );
  }

  private async postTransferOwner(
    room: DurableObjectStub,
    path: string,
    transferBody: string,
    userId: string
  ): Promise<boolean> {
    try {
      const res = await room.fetch(
        new Request(path, {
          method: "POST",
          headers: { [AUTH_USER_HEADER]: userId, "content-type": "application/json" },
          body: transferBody
        })
      );
      await res.arrayBuffer().catch(() => undefined);
      return res.ok || res.status === 410;
    } catch {
      return false;
    }
  }

  private async executePendingTransfer(s: SessionRecord): Promise<boolean> {
    const orgId = this.acct.orgId;
    const t = s.pendingTransfer;
    if (!orgId || !t || t.needsAdmin || !t.toUserId) return false;

    const transferBody = JSON.stringify({ newOwnerUserId: t.toUserId, oldOwnerUserId: t.fromUserId });
    let d2Transferred = t.d2Transferred ?? t.deviceTransferred;
    let d3Transferred = t.d3Transferred ?? t.deviceTransferred;
    let chatTransferred = t.chatTransferred;
    let reachPushed = t.reachPushed;

    if (!d2Transferred) {
      d2Transferred = await this.postTransferOwner(
        this.env.DEVICE_ROOMS.get(this.env.DEVICE_ROOMS.idFromName(`d2/${s.deviceId}`)),
        "https://device/transfer-owner",
        transferBody,
        t.toUserId
      );
    }
    if (!d3Transferred) {
      d3Transferred = await this.postTransferOwner(
        this.env.DEVICE_ROOMS.get(this.env.DEVICE_ROOMS.idFromName(`d3/${orgId}/${s.deviceId}`)),
        "https://device/transfer-owner",
        transferBody,
        t.toUserId
      );
    }
    const deviceTransferred = d2Transferred && d3Transferred;

    if (!chatTransferred) {
      chatTransferred = await this.postTransferOwner(
        this.env.CHAT_ROOMS.get(this.env.CHAT_ROOMS.idFromName(`chat2/${s.chatId}`)),
        "https://chat/transfer-owner",
        transferBody,
        t.toUserId
      );
    }

    if (!reachPushed) {
      if (s.reach === "isolated") {
        const applied = await this.pushReach(s.deviceId, "isolated", t.toUserId);
        reachPushed = applied === "applied";
      } else {
        reachPushed = true;
      }
    }

    const complete = deviceTransferred && chatTransferred && reachPushed;
    if (complete) {
      s.pendingTransfer = undefined;
    } else {
      const next: PendingSessionTransfer = {
        fromUserId: t.fromUserId,
        toUserId: t.toUserId,
        deviceTransferred,
        d2Transferred,
        d3Transferred,
        chatTransferred,
        reachPushed,
        needsAdmin: false
      };
      s.pendingTransfer = next;
    }
    await this.saveSession(s);
    return complete;
  }

  async retryPendingTransfers(): Promise<{ readonly completed: number; readonly pending: number }> {
    let completed = 0;
    let pending = 0;
    for (const s of [...this.sessions.values()]) {
      if (!s.pendingTransfer || s.pendingTransfer.needsAdmin || !s.pendingTransfer.toUserId) continue;
      if (await this.executePendingTransfer(s)) {
        completed += 1;
      } else {
        pending += 1;
      }
    }
    if (pending > 0) {
      this.scheduleReconcile(Date.now() + 5_000);
      await this.saveAccount();
    }
    return { completed, pending };
  }

  protected override async onReconcile(_now: number): Promise<void> {
    await this.retryPendingTransfers();
  }

  override async alarm(): Promise<void> {
    await this.retryPendingTransfers();
    await super.alarm();
  }

  async reassignUserSessions(
    oldUserId: string,
    newOwnerUserId?: string | null
  ): Promise<{
    readonly reassigned: number;
    readonly frozen: number;
    readonly pending: number;
    readonly chatIds: readonly string[];
    readonly deviceIds: readonly string[];
  }> {
    const orgId = this.acct.orgId;
    if (!orgId || !oldUserId) {
      return { reassigned: 0, frozen: 0, pending: 0, chatIds: [], deviceIds: [] };
    }
    const targetAdmin =
      typeof newOwnerUserId === "string" && newOwnerUserId.length > 0 && newOwnerUserId !== oldUserId
        ? newOwnerUserId
        : null;
    const now = Date.now();
    const chatIds: string[] = [];
    const deviceIds: string[] = [];
    let reassigned = 0;
    let frozen = 0;
    let pendingCount = 0;

    for (const s of this.sessions.values()) {
      const currentOwner = s.ownerUserId ?? s.createdByUserId;
      const pending = s.pendingTransfer;
      const matches =
        currentOwner === oldUserId ||
        (pending !== undefined &&
          (pending.fromUserId === oldUserId || (pending.needsAdmin === true && currentOwner === oldUserId)));
      if (!matches) continue;

      if (!s.createdByUserId) s.createdByUserId = oldUserId;
      chatIds.push(s.chatId);
      deviceIds.push(s.deviceId);

      if (!targetAdmin) {
        s.pendingTransfer = {
          fromUserId: pending?.fromUserId ?? oldUserId,
          toUserId: null,
          deviceTransferred: false,
          chatTransferred: false,
          reachPushed: false,
          needsAdmin: true
        };
        await this.saveSession(s);
        if (AWAKE_STATES.has(s.state)) {
          await this.beginSleep(s, "owner left organization; awaiting admin reassignment", true);
        }
        frozen += 1;
        continue;
      }

      const priorOwner = s.ownerUserId ?? s.createdByUserId ?? oldUserId;
      const sameTarget = pending && pending.toUserId === targetAdmin;
      const nextTransfer: PendingSessionTransfer = sameTarget
        ? { ...pending, needsAdmin: false }
        : {
            fromUserId: pending?.fromUserId ?? oldUserId,
            toUserId: targetAdmin,
            deviceTransferred: false,
            d2Transferred: false,
            d3Transferred: false,
            chatTransferred: false,
            reachPushed: false,
            needsAdmin: false
          };
      if (priorOwner !== targetAdmin) {
        this.recordOwnerTransition(s, priorOwner, targetAdmin, now);
        s.ownerUserId = targetAdmin;
      }
      s.pendingTransfer = nextTransfer;
      await this.saveSession(s);

      reassigned += 1;
      const done = await this.executePendingTransfer(s);
      if (!done) pendingCount += 1;
    }
    if (pendingCount > 0) {
      this.scheduleReconcile(Date.now() + 5_000);
      await this.saveAccount();
    }
    return { reassigned, frozen, pending: pendingCount, chatIds, deviceIds };
  }

  private computeMemberUsage(
    month: string,
    orgCap: number | null,
    memberIds: readonly string[],
    now: number
  ): OrgMembersUsageView {
    const sql = this.sql();
    const rate = this.rate();
    const startMs = monthStart(month);
    const endMs = monthEnd(month);
    const startDay = dayOf(startMs);
    const endDay = dayOf(endMs);

    const caps = new Map<string, number>();
    for (const row of sql.exec<{ user_id: string; monthly_credit_cap: number }>(
      "SELECT user_id, monthly_credit_cap FROM member_caps"
    )) {
      caps.set(row.user_id, row.monthly_credit_cap);
    }

    const sessionCreator = new Map<string, string>();
    const accMap = new Map<string, { credits: number; seconds: number; dollars: number; chatIds: Set<string> }>();
    const ensure = (userId: string) => {
      let acc = accMap.get(userId);
      if (!acc) {
        acc = { credits: 0, seconds: 0, dollars: 0, chatIds: new Set() };
        accMap.set(userId, acc);
      }
      return acc;
    };

    for (const uid of memberIds) ensure(uid);
    for (const uid of caps.keys()) ensure(uid);

    for (const row of sql.exec<{ chat_id: string; created_by_user_id: string; created_at: number }>(
      "SELECT chat_id, created_by_user_id, created_at FROM member_sessions"
    )) {
      sessionCreator.set(row.chat_id, row.created_by_user_id);
      if (row.created_at >= startMs && row.created_at < endMs) {
        ensure(row.created_by_user_id).chatIds.add(row.chat_id);
      }
    }

    interface ReassignmentSplit {
      readonly fromUserId: string;
      readonly toUserId: string;
      readonly reassignedDay: string;
      readonly baseline: Record<string, { readonly seconds: number; readonly dollars: number }>;
    }
    const reassignmentsByChat = new Map<string, ReassignmentSplit[]>();
    for (const row of sql.exec<{
      chat_id: string;
      from_user_id: string;
      to_user_id: string;
      reassigned_at: number;
      baseline_json: string;
    }>(
      "SELECT chat_id, from_user_id, to_user_id, reassigned_at, baseline_json FROM session_reassignments ORDER BY id ASC"
    )) {
      let parsedBaseline: Record<string, { seconds: number; dollars: number }> = {};
      try {
        const parsed = JSON.parse(row.baseline_json) as unknown;
        if (typeof parsed === "object" && parsed !== null) {
          parsedBaseline = parsed as Record<string, { seconds: number; dollars: number }>;
        }
      } catch {
      }
      const list = reassignmentsByChat.get(row.chat_id) ?? [];
      list.push({
        fromUserId: row.from_user_id,
        toUserId: row.to_user_id,
        reassignedDay: dayOf(row.reassigned_at),
        baseline: parsedBaseline
      });
      reassignmentsByChat.set(row.chat_id, list);
    }

    const sandboxOwner = new Map<string, string>();
    const sandboxChat = new Map<string, string>();
    const sandboxes = listSandboxes(sql);
    const sandboxSizes = new Map<string, string>();
    for (const sb of sandboxes) {
      sandboxSizes.set(sb.sandboxId, sb.type);
      const key = `${sb.provider}/${sb.sandboxId}`;
      if (sb.chatId) {
        sandboxChat.set(key, sb.chatId);
        const session = this.sessions.get(sb.chatId);
        const owner = session?.ownerUserId ?? session?.createdByUserId ?? sessionCreator.get(sb.chatId);
        if (owner) sandboxOwner.set(key, owner);
      }
    }
    for (const row of sql.exec<{ provider: string; sandbox_id: string; chat_id: string | null; created_by_user_id: string }>(
      "SELECT provider, sandbox_id, chat_id, created_by_user_id FROM member_sandboxes"
    )) {
      const key = `${row.provider}/${row.sandbox_id}`;
      if (!sandboxOwner.has(key)) {
        sandboxOwner.set(key, row.created_by_user_id);
      }
      if (row.chat_id) sandboxChat.set(key, row.chat_id);
    }

    for (const s of this.sessions.values()) {
      const creator = s.createdByUserId ?? s.ownerUserId;
      if (creator && s.createdAt >= startMs && s.createdAt < endMs) {
        ensure(creator).chatIds.add(s.chatId);
      }
    }

    const attributeRow = (
      userId: string,
      chatId: string | undefined,
      seconds: number,
      dollars: number,
      perCredit: number
    ) => {
      if (seconds <= 0 && dollars <= 0) return;
      const credits = creditsOf(seconds, perCredit);
      const acc = ensure(userId);
      acc.credits += credits;
      acc.seconds += seconds;
      acc.dollars += dollars;
      if (chatId) acc.chatIds.add(chatId);
    };

    let totalCredits = 0;
    for (const row of listUsage(sql)) {
      if (row.day < startDay || row.day >= endDay) continue;
      const perCredit = secondsPerCredit(row.day, rate);
      const rowCredits = creditsOf(row.seconds, perCredit);
      totalCredits += rowCredits;
      const key = `${row.provider}/${row.sandboxId}`;
      const chatId = sandboxChat.get(key);
      const fallbackOwner = sandboxOwner.get(key);
      const splits = chatId ? reassignmentsByChat.get(chatId) : undefined;
      if (!splits || splits.length === 0) {
        if (fallbackOwner) {
          attributeRow(fallbackOwner, chatId, row.seconds, row.dollars, perCredit);
        }
        continue;
      }

      const usageKey = `${row.day}\u0000${key}`;
      let prevSec = 0;
      let prevUsd = 0;
      let resolvedOwner = splits[splits.length - 1]!.toUserId;
      let assignedAllBefore = false;
      for (const split of splits) {
        if (row.day < split.reassignedDay) {
          attributeRow(
            split.fromUserId,
            chatId,
            Math.max(0, row.seconds - prevSec),
            Math.max(0, row.dollars - prevUsd),
            perCredit
          );
          assignedAllBefore = true;
          break;
        }
        if (row.day === split.reassignedDay) {
          const base = split.baseline[usageKey];
          const baseSec = Math.min(row.seconds, base?.seconds ?? 0);
          const baseUsd = Math.min(row.dollars, base?.dollars ?? 0);
          attributeRow(
            split.fromUserId,
            chatId,
            Math.max(0, baseSec - prevSec),
            Math.max(0, baseUsd - prevUsd),
            perCredit
          );
          prevSec = Math.max(prevSec, baseSec);
          prevUsd = Math.max(prevUsd, baseUsd);
        }
        resolvedOwner = split.toUserId;
      }
      if (!assignedAllBefore) {
        const activeOwner = (chatId ? this.sessions.get(chatId)?.ownerUserId : undefined) ?? resolvedOwner ?? fallbackOwner;
        if (activeOwner) {
          attributeRow(
            activeOwner,
            chatId,
            Math.max(0, row.seconds - prevSec),
            Math.max(0, row.dollars - prevUsd),
            perCredit
          );
        }
      }
    }

    for (const s of this.sessions.values()) {
      if (!AWAKE_STATES.has(s.state)) continue;
      const since = Math.max(s.awakeSince ?? now, this.acct.lastReconcileAt ?? 0, startMs);
      const until = Math.min(now, endMs);
      if (until <= since) continue;
      const type = s.machine ?? (s.sandboxId ? sandboxSizes.get(s.sandboxId) : this.acct.machine);
      const liveCredits = unmeteredCredits(since, until, sizeMultiplier(type), rate);
      totalCredits += liveCredits;
      const owner = s.ownerUserId ?? s.createdByUserId;
      if (owner) {
        const acc = ensure(owner);
        acc.credits += liveCredits;
        acc.chatIds.add(s.chatId);
      }
    }

    const members: OrgMemberUsageEntry[] = [...accMap.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([userId, acc]) => {
        const credits = round2(acc.credits);
        const cap = caps.get(userId) ?? orgCap;
        const remainingCap = cap === null ? null : round2(Math.max(0, cap - credits));
        return {
          userId,
          credits,
          seconds: Math.round(acc.seconds),
          dollars: roundDollars(acc.dollars),
          sessions: acc.chatIds.size,
          cap,
          remainingCap,
          capExceeded: cap !== null && credits >= cap
        };
      });

    return {
      month,
      orgCap,
      totalCredits: round2(totalCredits),
      members
    };
  }
}
