import { listOrgMembers } from "./workos";
import { DurableObject } from "cloudflare:workers";
import {
  AUTH_ORG_ADMIN_HEADER,
  AUTH_ORG_HEADER,
  AUTH_USER_HEADER,
  ORG_FEATURES_HEADER,
  RUNNER_DEVICE_HEADER,
  apnsConfig,
  type Env
} from "./env";
import {
  featureDisabledResponse,
  intersectOrgFeatures,
  orgFeatures,
  parseOrgFeaturesHeader,
  type OrgFeatures
} from "./org-features";
import { callDurableObjectRpc } from "./forward";
import { json, readJsonBody } from "./http";
import { apnsSharePayload } from "./push-notify";
import { cloudAccountName, isOrgCloudDevice, orgCloudAccountName } from "./cloud/policy";
import {
  ID_RE as CATALOG_ID_RE,
  VERSION_RE as CATALOG_VERSION_RE,
  isOrgCatalogKind,
  parseOrgSigningKey,
  pluginKeyFingerprint,
  type OrgCatalogItem,
  type OrgCatalogKind,
  type OrgSigningKey
} from "./org-catalog";
import {
  ALL_POLICY_KEYS,
  DEFAULT_ORG_POLICIES,
  orgRoomName,
  parseOrgPolicyPatch,
  type OrgPolicies
} from "./org-policies";
import { isPurged, PURGE_PATH, purgedResponse, wipeRoom } from "./room-purge";
import {
  isHostKind,
  isOrgShareRole,
  isShareMemberRole,
  type AclSyncPayload,
  type ChatAccessDetail,
  type HostKind,
  type MentionNotificationInput,
  type OrgNotification,
  type OrgShareRole,
  type ResolvedChatAccess,
  type SharedPeerGrant,
  type ShareMemberRecord,
  type ShareMemberRole,
  type ShareRecord,
  type ShareRole
} from "./share-types";
import { callUserDirectory, type OrgMembershipStatus } from "./user-directory";

export { DEFAULT_ORG_POLICIES, orgRoomName, parseOrgPolicyPatch, type OrgPolicies } from "./org-policies";
export type { OrgCatalogItem, OrgCatalogKind, OrgSigningKey } from "./org-catalog";
export type {
  AclSyncPayload,
  ChatAccessDetail,
  CommandAuthorRecord,
  HostKind,
  MentionNotificationInput,
  OrgNotification,
  OrgShareRole,
  ResolvedChatAccess,
  SharedPeerGrant,
  ShareMemberRecord,
  ShareMemberRole,
  ShareRecord,
  ShareRole
} from "./share-types";

const REVOCATION_EPOCH_META_KEY = "revocation_epoch";
const ORG_ID_META_KEY = "org_id";
const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const USER_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const MAX_SHARE_BODY_BYTES = 64 * 1024;
const MAX_SHARE_MEMBERS = 500;
const MAX_CHILD_DEPTH = 16;
const SHA256_HEX_RE = /^[0-9a-f]{64}$/;

const safeDecode = (segment: string): string | undefined => {
  try {
    return decodeURIComponent(segment);
  } catch {
    return undefined;
  }
};

interface OrgSocketState {
  readonly userId: string;
  readonly device?: string;
  readonly orgId: string;
}

interface ShareRow {
  chat_id: string;
  root_chat_id: string;
  owner_user_id: string;
  host_device_id: string;
  host_kind: HostKind;
  space_id: string | null;
  repo_id: string | null;
  github_repo: string | null;
  branch: string | null;
  title: string;
  org_role: OrgShareRole;
  local_terminal_opt_in: number;
  local_write_opt_in: number;
  owner_only_approvals: number;
  frozen: number;
  acl_version: number;
  updated_at: number;
  deleted_at: number | null;
}

interface ShareMemberRow {
  chat_id: string;
  user_id: string;
  role: ShareMemberRole;
  invited_by: string;
  created_at: number;
}

interface NotificationRow {
  id: string;
  recipient_user_id: string;
  kind: string;
  chat_id: string | null;
  actor_user_id: string;
  payload_json: string;
  created_at: number;
  read_at: number | null;
}

interface OrgSigningKeyRow {
  key: string;
  fingerprint: string;
  label: string;
  added_by: string;
  created_at: number;
  revoked_at: number | null;
  revoked_by: string | null;
}

interface CatalogItemRow {
  kind: OrgCatalogKind;
  id: string;
  version: string;
  name: string;
  description: string;
  sha256: string;
  r2_key: string;
  signing_key: string;
  signature: string;
  payload_prefix: string;
  recommended: number;
  auto_load_cloud: number;
  published_by: string;
  published_at: number;
  deleted_at: number | null;
  key_fingerprint: string | null;
  key_label: string | null;
  key_revoked_at: number | null;
}

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const parseOptionalNullableString = (
  value: unknown,
  maxLen = 512
): { ok: true; value: string | null | undefined } | { ok: false } => {
  if (value === undefined) return { ok: true, value: undefined };
  if (value === null) return { ok: true, value: null };
  if (typeof value === "string" && value.length <= maxLen) return { ok: true, value };
  return { ok: false };
};

const toMemberRecord = (row: ShareMemberRow): ShareMemberRecord => ({
  userId: row.user_id,
  role: row.role,
  invitedBy: row.invited_by,
  createdAt: row.created_at
});

const toShareRecord = (
  row: ShareRow,
  orgId: string,
  members: readonly ShareMemberRecord[],
  role: ShareRole
): ShareRecord => ({
  chatId: row.chat_id,
  rootChatId: row.root_chat_id,
  orgId,
  ownerUserId: row.owner_user_id,
  hostDeviceId: row.host_device_id,
  hostKind: row.host_kind,
  spaceId: row.space_id,
  repoId: row.repo_id,
  githubRepo: row.github_repo,
  branch: row.branch,
  title: row.title,
  orgRole: row.org_role,
  localTerminalOptIn: row.local_terminal_opt_in !== 0,
  localWriteOptIn: row.local_write_opt_in !== 0,
  ownerOnlyApprovals: row.owner_only_approvals !== 0,
  frozen: row.frozen !== 0,
  aclVersion: row.acl_version,
  updatedAt: row.updated_at,
  role,
  members: [...members]
});

const toNotification = (row: NotificationRow): OrgNotification => {
  let payload: Record<string, unknown> = {};
  try {
    const parsed: unknown = JSON.parse(row.payload_json);
    if (isPlainObject(parsed)) payload = parsed;
  } catch {
  }
  return {
    id: row.id,
    recipientUserId: row.recipient_user_id,
    kind: row.kind,
    chatId: row.chat_id,
    actorUserId: row.actor_user_id,
    payload,
    createdAt: row.created_at,
    readAt: row.read_at
  };
};

const toOrgSigningKey = (row: OrgSigningKeyRow): OrgSigningKey => ({
  key: row.key,
  fingerprint: row.fingerprint,
  label: row.label,
  addedBy: row.added_by,
  createdAt: row.created_at,
  revokedAt: row.revoked_at,
  revokedBy: row.revoked_by
});

const toOrgCatalogItem = async (row: CatalogItemRow): Promise<OrgCatalogItem> => {
  const keyExists = row.key_fingerprint !== null && row.key_fingerprint !== undefined;
  const signerRevoked = row.key_revoked_at !== null && row.key_revoked_at !== undefined;
  const signerFingerprint = row.key_fingerprint ?? (await pluginKeyFingerprint(row.signing_key));
  return {
    kind: row.kind,
    id: row.id,
    version: row.version,
    name: row.name,
    description: row.description,
    sha256: row.sha256,
    r2Key: row.r2_key,
    signingKey: row.signing_key,
    signerFingerprint,
    signerLabel: row.key_label ?? "",
    signerRevoked,
    orgVerified: keyExists && !signerRevoked,
    signature: row.signature,
    recommended: row.recommended !== 0,
    autoLoadCloud: row.auto_load_cloud !== 0,
    publishedBy: row.published_by,
    publishedAt: row.published_at
  };
};

export const orgRoomStub = (env: Pick<Env, "ORG_ROOMS">, orgId: string) =>
  env.ORG_ROOMS ? env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId))) : undefined;

export const callOrgRoom = <R>(
  env: Pick<Env, "ORG_ROOMS">,
  orgId: string,
  call: (room: DurableObjectStub<OrgRoom>) => R,
  options: { readonly safeToRetry: boolean }
): Promise<Awaited<R>> =>
  callDurableObjectRpc(
    () => {
      const stub = orgRoomStub(env, orgId);
      if (!stub) throw new Error("ORG_ROOMS binding unavailable");
      return stub;
    },
    call,
    options
  );

export class OrgRoom extends DurableObject<Env> {
  private purged?: boolean;
  private readonly promoting = new Set<string>();
  private readonly isolated = new Map<string, string>();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    ctx.storage.sql.exec("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)");
    ctx.storage.sql.exec(
      "CREATE TABLE IF NOT EXISTS policies (key TEXT PRIMARY KEY, value_json TEXT NOT NULL, updated_by TEXT, updated_at INTEGER NOT NULL)"
    );
    ctx.storage.sql.exec(
      "CREATE TABLE IF NOT EXISTS revocations (user_id TEXT PRIMARY KEY, revoked_at INTEGER NOT NULL, epoch INTEGER NOT NULL)"
    );
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS shares (
        chat_id TEXT PRIMARY KEY,
        root_chat_id TEXT NOT NULL,
        owner_user_id TEXT NOT NULL,
        host_device_id TEXT NOT NULL,
        host_kind TEXT NOT NULL,
        space_id TEXT,
        repo_id TEXT,
        github_repo TEXT,
        branch TEXT,
        title TEXT NOT NULL DEFAULT '',
        org_role TEXT NOT NULL,
        local_terminal_opt_in INTEGER NOT NULL,
        local_write_opt_in INTEGER NOT NULL,
        owner_only_approvals INTEGER NOT NULL,
        frozen INTEGER NOT NULL DEFAULT 0,
        acl_version INTEGER NOT NULL DEFAULT 1,
        updated_at INTEGER NOT NULL,
        deleted_at INTEGER
      )`
    );
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS share_members (
        chat_id TEXT NOT NULL,
        user_id TEXT NOT NULL,
        role TEXT NOT NULL,
        invited_by TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (chat_id, user_id)
      )`
    );
    ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS share_members_user ON share_members (user_id)");
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS share_children (
        child_chat_id TEXT PRIMARY KEY,
        parent_chat_id TEXT NOT NULL,
        root_chat_id TEXT NOT NULL,
        created_at INTEGER NOT NULL
      )`
    );
    ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS share_children_root ON share_children (root_chat_id)");
    ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS share_children_parent ON share_children (parent_chat_id)");
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS org_notifications (
        id TEXT PRIMARY KEY,
        recipient_user_id TEXT NOT NULL,
        kind TEXT NOT NULL,
        chat_id TEXT,
        actor_user_id TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        read_at INTEGER
      )`
    );
    ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS org_notifications_recipient ON org_notifications (recipient_user_id, created_at DESC)"
    );
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS org_signing_keys (
        key TEXT PRIMARY KEY,
        fingerprint TEXT NOT NULL,
        label TEXT NOT NULL,
        added_by TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        revoked_at INTEGER,
        revoked_by TEXT
      )`
    );
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS catalog_items (
        kind TEXT NOT NULL,
        id TEXT NOT NULL,
        version TEXT NOT NULL,
        name TEXT NOT NULL,
        description TEXT NOT NULL,
        sha256 TEXT NOT NULL,
        r2_key TEXT NOT NULL,
        signing_key TEXT NOT NULL,
        signature TEXT NOT NULL,
        payload_prefix TEXT NOT NULL,
        recommended INTEGER NOT NULL DEFAULT 0,
        auto_load_cloud INTEGER NOT NULL DEFAULT 0,
        published_by TEXT NOT NULL,
        published_at INTEGER NOT NULL,
        deleted_at INTEGER,
        PRIMARY KEY (kind, id, version)
      )`
    );
    ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS catalog_items_active ON catalog_items (deleted_at, kind, published_at)"
    );
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS share_acl_versions (
        chat_id TEXT PRIMARY KEY,
        max_acl_version INTEGER NOT NULL
      )`
    );
    ctx.storage.sql.exec(
      `INSERT OR IGNORE INTO share_acl_versions (chat_id, max_acl_version)
       SELECT chat_id, acl_version FROM shares`
    );
    // Old local grants must not regain privileges on reconnect or a later policy update.
    if (!this.getMeta("local_viewers_v1")) {
      ctx.storage.transactionSync(() => {
        ctx.storage.sql.exec(`UPDATE shares SET
          host_kind = 'local', org_role = CASE WHEN org_role = 'driver' THEN 'viewer' ELSE org_role END,
          local_terminal_opt_in = 0, local_write_opt_in = 0, owner_only_approvals = 1,
          acl_version = acl_version + 1
          WHERE host_kind = 'local' OR (host_device_id NOT GLOB 'cloud-*' AND host_device_id NOT GLOB 'org-cloud-*')`);
        ctx.storage.sql.exec(`UPDATE share_members SET role = 'viewer'
          WHERE role = 'driver' AND chat_id IN (SELECT chat_id FROM shares WHERE host_kind = 'local')`);
        this.setMeta("local_viewers_v1", "1");
      });
    }
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  private checkPurged(): boolean {
    if (this.purged === undefined) {
      this.purged = isPurged(this.ctx.storage.sql);
    }
    return this.purged;
  }

  private getMeta(key: string): string | undefined {
    const row = this.ctx.storage.sql.exec("SELECT value FROM meta WHERE key = ?", key).toArray()[0];
    return row?.value as string | undefined;
  }

  private setMeta(key: string, value: string): void {
    this.ctx.storage.sql.exec(
      "INSERT INTO meta (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
      key,
      value
    );
  }

  private ensureOrgId(candidate?: string | null): string {
    const existing = this.getMeta(ORG_ID_META_KEY);
    if (candidate && candidate.length > 0 && !existing) {
      this.setMeta(ORG_ID_META_KEY, candidate);
      return candidate;
    }
    return existing ?? candidate ?? "";
  }

  private getRevocationEpoch(): number {
    const raw = this.getMeta(REVOCATION_EPOCH_META_KEY);
    if (!raw) return 0;
    const parsed = Number.parseInt(raw, 10);
    return Number.isFinite(parsed) && parsed >= 0 ? parsed : 0;
  }

  private isRevoked(userId: string): boolean {
    return (
      this.ctx.storage.sql.exec("SELECT 1 FROM revocations WHERE user_id = ?", userId).toArray().length > 0
    );
  }

  private listRevokedUserIds(): string[] {
    return this.ctx.storage.sql
      .exec("SELECT user_id FROM revocations")
      .toArray()
      .map((r) => r.user_id as string);
  }

  private listUnreadNotifications(userId: string, limit = 50): OrgNotification[] {
    const rows = this.ctx.storage.sql
      .exec(
        "SELECT * FROM org_notifications WHERE recipient_user_id = ? AND read_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT ?",
        userId,
        limit
      )
      .toArray() as unknown as NotificationRow[];
    return rows.reverse().map(toNotification);
  }

  private listSigningKeys(): OrgSigningKey[] {
    const rows = this.ctx.storage.sql
      .exec("SELECT * FROM org_signing_keys ORDER BY created_at ASC, key ASC")
      .toArray() as unknown as OrgSigningKeyRow[];
    return rows.map(toOrgSigningKey);
  }

  private async listCatalogItems(options: { kind?: OrgCatalogKind; autoLoadCloud?: boolean } = {}): Promise<OrgCatalogItem[]> {
    const rows = this.ctx.storage.sql
      .exec(
        `SELECT
           c.kind, c.id, c.version, c.name, c.description, c.sha256, c.r2_key,
           c.signing_key, c.signature, c.payload_prefix, c.recommended, c.auto_load_cloud,
           c.published_by, c.published_at, c.deleted_at,
           k.fingerprint AS key_fingerprint,
           k.label AS key_label,
           k.revoked_at AS key_revoked_at
         FROM catalog_items c
         LEFT JOIN org_signing_keys k ON k.key = c.signing_key
         WHERE c.deleted_at IS NULL
           AND (? IS NULL OR c.kind = ?)
           AND (? = 0 OR c.auto_load_cloud = 1)
         ORDER BY c.published_at DESC, c.kind ASC, c.id ASC, c.version ASC`,
        options.kind ?? null,
        options.kind ?? null,
        options.autoLoadCloud ? 1 : 0
      )
      .toArray() as unknown as CatalogItemRow[];
    return Promise.all(rows.map(toOrgCatalogItem));
  }

  private async readCatalogItem(kind: OrgCatalogKind, id: string, version: string): Promise<OrgCatalogItem | undefined> {
    const row = this.ctx.storage.sql
      .exec(
        `SELECT
           c.kind, c.id, c.version, c.name, c.description, c.sha256, c.r2_key,
           c.signing_key, c.signature, c.payload_prefix, c.recommended, c.auto_load_cloud,
           c.published_by, c.published_at, c.deleted_at,
           k.fingerprint AS key_fingerprint,
           k.label AS key_label,
           k.revoked_at AS key_revoked_at
         FROM catalog_items c
         LEFT JOIN org_signing_keys k ON k.key = c.signing_key
         WHERE c.kind = ? AND c.id = ? AND c.version = ? AND c.deleted_at IS NULL`,
        kind,
        id,
        version
      )
      .toArray()[0] as unknown as CatalogItemRow | undefined;
    return row ? toOrgCatalogItem(row) : undefined;
  }

  private async requireAdminCaller(
    orgId: string,
    userId: string,
    isRunner: boolean,
    hintedAdmin?: boolean
  ): Promise<Response | undefined> {
    if (isRunner) return json({ error: "forbidden" }, 403);
    const { active, isAdmin } = await this.resolveIsAdmin(orgId, userId, hintedAdmin);
    if (!active || !isAdmin) return json({ error: "forbidden" }, 403);
    return undefined;
  }

  private readPolicies(): OrgPolicies {
    const out: OrgPolicies = { ...DEFAULT_ORG_POLICIES };
    for (const row of this.ctx.storage.sql.exec("SELECT key, value_json FROM policies")) {
      const key = row.key as string;
      if (!ALL_POLICY_KEYS.has(key)) continue;
      try {
        const parsed: unknown = JSON.parse(row.value_json as string);
        if (key === "orgCloudMemberMonthlyCreditCap") {
          if (parsed === null || (typeof parsed === "number" && Number.isFinite(parsed) && parsed >= 0)) {
            out.orgCloudMemberMonthlyCreditCap = parsed;
          }
        } else if (typeof parsed === "boolean") {
          (out as unknown as Record<string, boolean>)[key] = parsed;
        }
      } catch {
      }
    }
    // Preserve the wire fields for older clients without permitting weaker local rules.
    return { ...out, defaultLocalApprovalOwnerOnly: true };
  }

  private updatePolicies(patch: Partial<OrgPolicies>, updatedBy: string): OrgPolicies {
    const now = Date.now();
    this.ctx.storage.transactionSync(() => {
      for (const [key, value] of Object.entries(patch)) {
        if (value === undefined) continue;
        this.ctx.storage.sql.exec(
          `INSERT INTO policies (key, value_json, updated_by, updated_at) VALUES (?, ?, ?, ?)
           ON CONFLICT (key) DO UPDATE SET value_json = excluded.value_json, updated_by = excluded.updated_by, updated_at = excluded.updated_at`,
          key,
          JSON.stringify(value),
          updatedBy,
          now
        );
      }
    });
    return this.readPolicies();
  }

  private effectiveFeatures(request: Request, orgId: string, userId: string): OrgFeatures {
    const doFeatures = orgFeatures(this.env, { userId, orgId });
    const headerFeatures = parseOrgFeaturesHeader(request.headers.get(ORG_FEATURES_HEADER));
    return headerFeatures ? intersectOrgFeatures(doFeatures, headerFeatures) : doFeatures;
  }

  private nextAclVersionFor(chatId: string, currentRow?: ShareRow): number {
    const tracked = this.ctx.storage.sql
      .exec("SELECT max_acl_version FROM share_acl_versions WHERE chat_id = ?", chatId)
      .toArray()[0] as { max_acl_version?: number } | undefined;
    const prev = Math.max(
      currentRow?.acl_version ?? 0,
      typeof tracked?.max_acl_version === "number" ? tracked.max_acl_version : 0
    );
    return prev + 1;
  }

  private recordMaxAclVersion(chatId: string, aclVersion: number): void {
    this.ctx.storage.sql.exec(
      `INSERT INTO share_acl_versions (chat_id, max_acl_version) VALUES (?, ?)
       ON CONFLICT (chat_id) DO UPDATE SET max_acl_version = MAX(share_acl_versions.max_acl_version, excluded.max_acl_version)`,
      chatId,
      aclVersion
    );
  }

  private readShareRow(chatId: string): ShareRow | undefined {
    const row = this.ctx.storage.sql
      .exec("SELECT * FROM shares WHERE chat_id = ?", chatId)
      .toArray()[0] as unknown as ShareRow | undefined;
    return row;
  }

  private readShareMembers(chatId: string): ShareMemberRecord[] {
    return (
      this.ctx.storage.sql
        .exec("SELECT * FROM share_members WHERE chat_id = ? ORDER BY created_at ASC, user_id ASC", chatId)
        .toArray() as unknown as ShareMemberRow[]
    ).map(toMemberRecord);
  }

  private resolveRoleForShareRow(
    share: ShareRow,
    members: readonly ShareMemberRecord[],
    userId: string
  ): ShareRole | null {
    if (share.deleted_at !== null || this.isRevoked(userId)) return null;
    if (share.owner_user_id === userId) return "owner";
    const member = members.find((m) => m.userId === userId);
    return member?.role ?? (share.org_role === "none" ? null : share.org_role);
  }

  // The Cloud account checks this inside its serialized reach-change queue.
  // Cover the interval between starting isolation and committing the grant.
  hasDrivers(chatId: string): boolean {
    const root = this.resolveChildRoot(chatId);
    if (root && this.hasDirectDrivers(root)) return true;
    return this.hasDirectDrivers(chatId);
  }

  private hasDirectDrivers(chatId: string): boolean {
    if (this.promoting.has(chatId)) return true;
    const share = this.readShareRow(chatId);
    return !!share && share.deleted_at === null &&
      (share.org_role === "driver" || this.readShareMembers(chatId).some(m => m.role === "driver"));
  }

  private async prepareDriver(
    share: ShareRow, orgId: string, hostKind: HostKind, deviceId: string, confirmed: boolean
  ): Promise<Response | undefined> {
    const { chat_id: chatId, owner_user_id: userId } = share;
    if (hostKind === "local" && (!confirmed || !this.readPolicies().allowLocalHostDrivers)) {
      return json({ error: "policy_denied", message: "Local Driver access requires owner confirmation and organization permission." }, 403);
    }
    if (this.promoting.has(chatId)) return json({ error: "conflict" }, 409);
    this.promoting.add(chatId);
    try {
      const personal = this.env.CLOUD_ACCOUNTS;
      const org = this.env.ORG_CLOUD_ACCOUNTS;
      const personalAccount = personal?.get(personal.idFromName(cloudAccountName(orgId, userId)));
      const orgAccount = org?.get(org.idFromName(orgCloudAccountName(orgId)));
      // Never let a client relabel a managed cloud session to bypass isolation.
      const [personalDevice, orgDevice] = await Promise.all([
        personalAccount?.sessionDevice(chatId), orgAccount?.sessionDevice(chatId)
      ]);
      const actual = orgDevice ?? personalDevice;
      const actualKind = orgDevice ? "org_cloud" : personalDevice ? "personal_cloud" : "local";
      if ((orgDevice && personalDevice) || hostKind !== actualKind || (actual && actual !== deviceId)) {
        return json({ error: "host_mismatch", message: "Refresh the thread before granting Driver access." }, 409);
      }
      if (actual) {
        const account = orgDevice ? orgAccount : personalAccount;
        const result = await account!.setSessionReach({ orgId, userId }, chatId, "isolated");
        if (!result.ok || result.value.deviceId !== actual || result.value.reach !== "isolated") {
          return json({ error: "isolation_failed", message: "Could not isolate this Cloud thread. Try again." }, 503);
        }
      }
      if (this.readShareRow(chatId)?.acl_version !== share.acl_version || this.isRevoked(userId)) {
        return json({ error: "conflict" }, 409);
      }
      if (hostKind === "local" && !this.readPolicies().allowLocalHostDrivers) return json({ error: "policy_denied" }, 403);
      if (actual) this.isolated.set(chatId, actual);
    } catch {
      return json({ error: "unavailable" }, 503);
    } finally {
      this.promoting.delete(chatId);
    }
  }

  private async checkThreadOwner(chatId: string, userId: string, orgId: string): Promise<Response | undefined> {
    // A caller-supplied host kind cannot establish ownership, even before the runner connects.
    try {
      const room = this.env.CHAT_ROOMS.get(this.env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
      const res = await room.fetch("https://chat/acl-owner", { headers: { [AUTH_USER_HEADER]: userId } });
      if (res.status === 410) return json({ error: "gone" }, 410);
      if (!res.ok) return json({ error: "unavailable" }, 503);
      const { owner } = await res.json<{ owner: string | null }>();
      if (owner !== null && owner !== userId) return json({ error: "forbidden" }, 403);
      const ns = this.env.ORG_CLOUD_ACCOUNTS;
      if (ns) {
        const cloudOwner = await ns.get(ns.idFromName(orgCloudAccountName(orgId))).sessionOwner(chatId);
        if (cloudOwner && cloudOwner !== userId) return json({ error: "forbidden" }, 403);
      }
    } catch {
      return json({ error: "unavailable" }, 503);
    }
  }

  private async directoryMembership(orgId: string, userId: string): Promise<OrgMembershipStatus | undefined> {
    if (!orgId || !this.env.USER_DIRECTORY) return undefined;
    try {
      return await callUserDirectory(this.env, (d) => d.orgMembershipStatus(orgId, userId), {
        safeToRetry: true
      });
    } catch {
      return undefined;
    }
  }

  private async resolveIsAdmin(orgId: string, userId: string, hinted?: boolean): Promise<{ active: boolean; isAdmin: boolean; deletedOrg: boolean }> {
    if (hinted !== undefined) {
      return { active: true, isAdmin: hinted, deletedOrg: false };
    }
    const status = await this.directoryMembership(orgId, userId);
    if (!status) return { active: true, isAdmin: false, deletedOrg: false };
    if (status.orgDeleted) return { active: false, isAdmin: false, deletedOrg: true };
    if (status.anyMembersRecorded) {
      const active = !status.memberDeleted && status.memberStatus === "active";
      return { active, isAdmin: active && status.memberRole === "admin", deletedOrg: false };
    }
    return { active: true, isAdmin: false, deletedOrg: false };
  }

  private listVisibleShares(userId: string, orgId: string): ShareRecord[] {
    const shareRows = this.ctx.storage.sql
      .exec("SELECT * FROM shares WHERE deleted_at IS NULL ORDER BY updated_at DESC, chat_id ASC")
      .toArray() as unknown as ShareRow[];
    if (shareRows.length === 0) return [];
    const membersByChat = new Map<string, ShareMemberRecord[]>();
    for (const raw of this.ctx.storage.sql.exec(
      "SELECT * FROM share_members ORDER BY created_at ASC, user_id ASC"
    )) {
      const m = raw as unknown as ShareMemberRow;
      const list = membersByChat.get(m.chat_id) ?? [];
      list.push(toMemberRecord(m));
      membersByChat.set(m.chat_id, list);
    }
    const out: ShareRecord[] = [];
    for (const row of shareRows) {
      const members = membersByChat.get(row.chat_id) ?? [];
      const role = this.resolveRoleForShareRow(row, members, userId);
      if (role !== null) {
        out.push(toShareRecord(row, orgId, members, role));
      }
    }
    return out;
  }

  private resolveRootFromChildren(chatId: string): { root: string | null; cycle: boolean } {
    const visited = new Set<string>();
    let cur = chatId;
    let lastRoot: string | null = null;
    for (let depth = 0; depth < MAX_CHILD_DEPTH; depth++) {
      if (visited.has(cur)) return { root: null, cycle: true };
      visited.add(cur);
      const row = this.ctx.storage.sql
        .exec("SELECT parent_chat_id, root_chat_id FROM share_children WHERE child_chat_id = ?", cur)
        .toArray()[0] as { parent_chat_id: string; root_chat_id: string } | undefined;
      if (!row) {
        return { root: lastRoot, cycle: false };
      }
      lastRoot = row.root_chat_id;
      cur = row.parent_chat_id;
    }
    return { root: null, cycle: true };
  }

  private listChildIdsForRoot(rootChatId: string): string[] {
    return this.ctx.storage.sql
      .exec("SELECT child_chat_id FROM share_children WHERE root_chat_id = ?", rootChatId)
      .toArray()
      .map((r) => r.child_chat_id as string);
  }

  private snapshotSocketRoles(share: ShareRow | undefined, members: readonly ShareMemberRecord[]): Map<string, ShareRole | null> {
    const roles = new Map<string, ShareRole | null>();
    if (!share || share.deleted_at !== null) return roles;
    for (const ws of this.ctx.getWebSockets()) {
      const state = ws.deserializeAttachment() as OrgSocketState | null;
      if (!state || roles.has(state.userId)) continue;
      roles.set(state.userId, this.resolveRoleForShareRow(share, members, state.userId));
    }
    return roles;
  }

  private broadcast(payload: unknown): void {
    const encoded = JSON.stringify(payload);
    for (const ws of this.ctx.getWebSockets()) {
      if (ws.readyState !== WebSocket.OPEN) continue;
      try {
        ws.send(encoded);
      } catch {
      }
    }
  }

  private sendNotificationToUser(notification: OrgNotification): void {
    const encoded = JSON.stringify({ type: "notification", notification });
    for (const ws of this.ctx.getWebSockets()) {
      if (ws.readyState !== WebSocket.OPEN) continue;
      const state = ws.deserializeAttachment() as OrgSocketState | null;
      if (!state || state.userId !== notification.recipientUserId) continue;
      try {
        ws.send(encoded);
      } catch {
      }
    }
  }

  private dispatchSharePushNotifications(orgId: string, notes: readonly OrgNotification[]): void {
    if (notes.length === 0 || !orgId || !this.env.REGISTRY_ROOMS) return;
    if (!apnsConfig(this.env)) return;
    const tasks: Promise<unknown>[] = [];
    for (const note of notes) {
      if (note.kind !== "share_invited" && note.kind !== "mention") continue;
      const chatId = note.chatId ?? "";
      if (!chatId) continue;
      const shareTitle =
        typeof note.payload.title === "string"
          ? note.payload.title
          : this.readShareRow(chatId)?.title ?? undefined;
      const payload = apnsSharePayload(chatId, note.kind, {
        title: shareTitle,
        actorUserId: note.actorUserId,
        role: typeof note.payload.role === "string" ? note.payload.role : undefined,
        bodyPreview: typeof note.payload.bodyPreview === "string" ? note.payload.bodyPreview : undefined
      });
      const stub = this.env.REGISTRY_ROOMS.get(
        this.env.REGISTRY_ROOMS.idFromName(`reg1/${orgId}/${note.recipientUserId}`)
      );
      tasks.push(
        stub
          .fetch("https://registry/push-notify", {
            method: "POST",
            headers: {
              [AUTH_USER_HEADER]: note.recipientUserId,
              "content-type": "application/json"
            },
            body: JSON.stringify({
              chatId,
              category: note.kind,
              collapseId: chatId,
              payload
            })
          })
          .then((res) => res.arrayBuffer())
          .catch(() => {})
      );
    }
    if (tasks.length > 0) {
      this.ctx.waitUntil(Promise.allSettled(tasks));
    }
  }

  private broadcastShareDelta(
    chatId: string,
    orgId: string,
    beforeRoles: Map<string, ShareRole | null>,
    afterShare: ShareRow | undefined,
    afterMembers: readonly ShareMemberRecord[]
  ): void {
    for (const ws of this.ctx.getWebSockets()) {
      if (ws.readyState !== WebSocket.OPEN) continue;
      const state = ws.deserializeAttachment() as OrgSocketState | null;
      if (!state || this.isRevoked(state.userId)) continue;
      const beforeRole = beforeRoles.get(state.userId) ?? null;
      const afterRole =
        afterShare && afterShare.deleted_at === null
          ? this.resolveRoleForShareRow(afterShare, afterMembers, state.userId)
          : null;
      try {
        if (afterRole !== null) {
          ws.send(
            JSON.stringify({
              type: "share_upsert",
              share: toShareRecord(afterShare!, orgId, afterMembers, afterRole)
            })
          );
        } else if (beforeRole !== null) {
          ws.send(
            JSON.stringify({
              type: "share_remove",
              chatId,
              ...(afterShare ? { aclVersion: afterShare.acl_version } : {})
            })
          );
        }
      } catch {
      }
    }
  }

  private async revokePeerSockets(
    targets: ReadonlyArray<{
      readonly deviceId?: string;
      readonly chatId?: string;
      readonly childChatIds?: readonly string[];
      readonly ownerUserId: string;
      readonly body: {
        readonly userId?: string;
        readonly chatId?: string;
        readonly excludeUserIds?: readonly string[];
        readonly reason?: string;
        readonly allForUser?: boolean;
      };
    }>,
    orgId: string
  ): Promise<void> {
    if (targets.length === 0) return;
    const ops: Promise<unknown>[] = [];
    for (const target of targets) {
      const payload = JSON.stringify(target.body);
      const headers = {
        [AUTH_USER_HEADER]: target.ownerUserId,
        "content-type": "application/json"
      };
      if (target.deviceId && this.env.DEVICE_ROOMS) {
        const roomNames = orgId
          ? [`d3/${orgId}/${target.deviceId}`, `d2/${target.deviceId}`]
          : [`d2/${target.deviceId}`];
        for (const roomName of roomNames) {
          const stub = this.env.DEVICE_ROOMS.get(this.env.DEVICE_ROOMS.idFromName(roomName));
          ops.push(
            stub
              .fetch("https://device/revoke-peer", { method: "POST", headers, body: payload })
              .then((res) => res.arrayBuffer())
              .catch(() => {})
          );
        }
      }
      if (target.chatId && this.env.PREVIEW_ROOMS) {
        for (const previewChatId of new Set([target.chatId, ...(target.childChatIds ?? [])])) {
          const previewBody = JSON.stringify({
            ...(target.body.userId ? { userId: target.body.userId } : { chatId: previewChatId }),
            ...(target.body.excludeUserIds ? { excludeUserIds: target.body.excludeUserIds } : {}),
            ...(target.body.reason ? { reason: target.body.reason } : {})
          });
          const stub = this.env.PREVIEW_ROOMS.get(
            this.env.PREVIEW_ROOMS.idFromName(`preview-chat1/${previewChatId}`)
          );
          ops.push(
            stub
              .fetch("https://preview/revoke-peer", { method: "POST", headers, body: previewBody })
              .then((res) => res.arrayBuffer())
              .catch(() => {})
          );
        }
      }
    }
    if (ops.length > 0) {
      await Promise.allSettled(ops);
    }
  }

  private async pushChatAclSync(
    chatIds: readonly string[],
    orgId: string,
    payload: Omit<AclSyncPayload, "chatId" | "orgId">
  ): Promise<void> {
    if (!this.env.CHAT_ROOMS || chatIds.length === 0) return;
    const unique = [...new Set(chatIds)];
    await Promise.allSettled(
      unique.map(async (targetChatId) => {
        const stub = this.env.CHAT_ROOMS.get(this.env.CHAT_ROOMS.idFromName(`chat2/${targetChatId}`));
        const body: AclSyncPayload = { ...payload, orgId, chatId: targetChatId };
        const res = await stub.fetch("https://chat/acl-sync", {
          method: "POST",
          headers: {
            [AUTH_USER_HEADER]: payload.ownerUserId,
            ...(orgId ? { [AUTH_ORG_HEADER]: orgId } : {}),
            "content-type": "application/json"
          },
          body: JSON.stringify(body)
        });
        await res.arrayBuffer().catch(() => {});
      })
    );
  }

  private syncPayloadForShare(
    share: ShareRow,
    members: readonly ShareMemberRecord[],
    revokedUserId?: string
  ): Omit<AclSyncPayload, "chatId" | "orgId"> {
    return {
      rootChatId: share.root_chat_id,
      ownerUserId: share.owner_user_id,
      hostKind: share.host_kind,
      orgRole: share.org_role,
      frozen: share.frozen !== 0,
      aclVersion: share.acl_version,
      deleted: share.deleted_at !== null,
      members: members.map((m) => ({ userId: m.userId, role: m.role })),
      ...(revokedUserId ? { revokedUserId } : {}),
      revokedUserIds: this.listRevokedUserIds()
    };
  }

  async resolveChatAccessDetail(chatId: string, userId: string): Promise<ChatAccessDetail> {
    if (this.checkPurged()) return { shareExists: false, revoked: false, access: null };
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    const revokedInRoom = this.isRevoked(userId);
    const membership = await this.resolveIsAdmin(orgId, userId);
    if (membership.deletedOrg) return { shareExists: false, revoked: true, access: null };

    const gated = chatId.split("--sub--", 1)[0] || chatId;
    let rootChatId: string | null = null;
    const direct = this.readShareRow(chatId) ?? (gated !== chatId ? this.readShareRow(gated) : undefined);
    if (direct) {
      if (direct.deleted_at !== null) {
        return { shareExists: false, revoked: revokedInRoom, access: null };
      }
      rootChatId = direct.chat_id;
    } else {
      const childCheck = this.resolveRootFromChildren(chatId);
      const resolved =
        childCheck.root ??
        (!childCheck.cycle && gated !== chatId ? this.resolveRootFromChildren(gated).root : null);
      if (resolved) rootChatId = resolved;
    }

    if (!rootChatId) {
      return { shareExists: false, revoked: revokedInRoom, access: null };
    }
    const share = this.readShareRow(rootChatId);
    if (!share || share.deleted_at !== null) {
      return { shareExists: false, revoked: revokedInRoom, access: null };
    }
    if (revokedInRoom || !membership.active) {
      return { shareExists: true, revoked: revokedInRoom, access: null };
    }
    const members = this.readShareMembers(share.chat_id);
    const role = this.resolveRoleForShareRow(share, members, userId);
    if (role === null) {
      return { shareExists: true, revoked: false, access: null };
    }
    // Existing cloud grants must pass the same isolation check on first use.
    if (role === "driver" && !share.frozen && share.host_kind !== "local" &&
        this.isolated.get(share.chat_id) !== share.host_device_id) {
      const denied = await this.prepareDriver(share, orgId, share.host_kind, share.host_device_id, false);
      if (denied) return { shareExists: true, revoked: false, access: null };
    }
    return {
      shareExists: true,
      revoked: false,
      access: {
        chatId: share.chat_id,
        rootChatId: share.root_chat_id,
        orgId,
        ownerUserId: share.owner_user_id,
        hostDeviceId: share.host_device_id,
        hostKind: share.host_kind,
        spaceId: share.space_id ?? null,
        orgRole: share.org_role,
        role,
        frozen: share.frozen !== 0,
        localTerminalOptIn: share.local_terminal_opt_in !== 0,
        localWriteOptIn: share.local_write_opt_in !== 0,
        ownerOnlyApprovals: share.owner_only_approvals !== 0,
        aclVersion: share.acl_version,
        members
      }
    };
  }

  async resolveChatAccess(chatId: string, userId: string): Promise<ResolvedChatAccess | null> {
    const detail = await this.resolveChatAccessDetail(chatId, userId);
    return detail.access;
  }

  async resolveDeviceAccess(deviceId: string, userId: string, chatId: string): Promise<SharedPeerGrant | null> {
    if (this.checkPurged()) return null;
    if (!deviceId || !userId || !chatId) return null;
    const detail = await this.resolveChatAccessDetail(chatId, userId);
    if (detail.revoked || !detail.access) return null;
    const access = detail.access;
    if (access.frozen) return null;
    if (access.role !== "owner" && access.role !== "driver") return null;
    if (access.role !== "owner" && !orgFeatures(this.env, { userId, orgId: access.orgId }).driving) return null;
    if (access.hostDeviceId !== deviceId) return null;

    const policies = this.readPolicies();
    if (access.hostKind === "local" && access.role === "driver") {
      return null;
    }
    if (!policies.allowWholeOrgShare && access.role !== "owner") {
      const isDirectMember = access.members.some((m) => m.userId === userId);
      if (!isDirectMember) return null;
    }

    const isOrgCloud = access.hostKind === "org_cloud";
    const isOwner = access.role === "owner";
    return {
      userId,
      orgId: access.orgId,
      chatId,
      rootChatId: access.rootChatId,
      spaceId: access.spaceId,
      role: access.role,
      hostKind: access.hostKind,
      allowFileWrite: isOwner || isOrgCloud ? true : access.localWriteOptIn,
      allowTerminal: isOwner || isOrgCloud ? true : access.localTerminalOptIn,
      ownerOnlyApprovals: access.ownerOnlyApprovals
    };
  }

  resolveChildRoot(chatId: string): string | null {
    if (this.checkPurged()) return null;
    const direct = this.resolveRootFromChildren(chatId);
    if (direct.cycle) return null;
    if (direct.root) return direct.root;
    const gated = chatId.split("--sub--", 1)[0] || chatId;
    if (gated !== chatId) {
      const sub = this.resolveRootFromChildren(gated);
      return sub.cycle ? null : sub.root;
    }
    return null;
  }

  isDeviceBlockedForUser(deviceId: string, userId: string): boolean {
    if (this.checkPurged()) return false;
    if (this.isRevoked(userId)) return true;
    const rows = this.ctx.storage.sql
      .exec("SELECT owner_user_id FROM shares WHERE host_device_id = ? AND deleted_at IS NULL", deviceId)
      .toArray();
    if (rows.length === 0) return false;
    return rows.some((r) => r.owner_user_id !== userId);
  }

  async recordMentionNotifications(input: MentionNotificationInput): Promise<number> {
    if (this.checkPurged()) return 0;
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    const recipients = [...new Set(input.mentions)]
      .filter((id) => typeof id === "string" && USER_ID_RE.test(id) && id !== input.actorUserId);
    if (recipients.length === 0) return 0;

    const now = Date.now();
    const created: OrgNotification[] = [];
    for (const recipient of recipients) {
      // A mention never grants access or sends a preview of a private thread.
      if (!(await this.resolveChatAccess(input.chatId, recipient))) continue;
      const id = `notif_${crypto.randomUUID().replaceAll("-", "")}`;
      const payload: Record<string, unknown> = {
        commentId: input.commentId,
        ...(input.bodyPreview !== undefined ? { bodyPreview: input.bodyPreview } : {}),
        ...(input.replyToMessageId !== undefined ? { replyToMessageId: input.replyToMessageId } : {})
      };
      this.ctx.storage.sql.exec(
        `INSERT INTO org_notifications (id, recipient_user_id, kind, chat_id, actor_user_id, payload_json, created_at, read_at)
         VALUES (?, ?, 'mention', ?, ?, ?, ?, NULL)`,
        id,
        recipient,
        input.chatId,
        input.actorUserId,
        JSON.stringify(payload),
        now
      );
      created.push({
        id,
        recipientUserId: recipient,
        kind: "mention",
        chatId: input.chatId,
        actorUserId: input.actorUserId,
        payload,
        createdAt: now,
        readAt: null
      });
    }
    for (const note of created) {
      this.sendNotificationToUser(note);
    }
    this.dispatchSharePushNotifications(orgId, created);
    return created.length;
  }

  isUserRevoked(userId: string): boolean {
    if (this.checkPurged()) return false;
    return this.isRevoked(userId);
  }

  getOrgCloudAndVaultState(userId: string): {
    readonly purged: boolean;
    readonly revoked: boolean;
    readonly policies: OrgPolicies;
  } {
    if (this.checkPurged()) {
      return { purged: true, revoked: false, policies: { ...DEFAULT_ORG_POLICIES } };
    }
    return {
      purged: false,
      revoked: this.isRevoked(userId),
      policies: this.readPolicies()
    };
  }

  setOrgCloudEnabled(enabled: boolean, updatedBy: string): OrgPolicies {
    if (this.checkPurged()) return { ...DEFAULT_ORG_POLICIES };
    const next = this.updatePolicies({ orgCloudEnabled: enabled }, updatedBy);
    this.broadcast({ type: "policy_updated", policies: next });
    return next;
  }

  async onMemberRevoked(userId: string): Promise<number> {
    if (this.checkPurged()) return this.getRevocationEpoch();
    const now = Date.now();
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";

    let newOwner: string | undefined;
    if (orgId && this.env.USER_DIRECTORY) {
      try {
        const admins = await callUserDirectory(this.env, (d) => d.activeOrgAdmins(orgId), { safeToRetry: true });
        newOwner = admins.find((id) => id !== userId && !this.isRevoked(id));
      } catch (e) {
        console.warn("org-room: activeOrgAdmins failed during revocation", orgId, String(e));
      }
    }

    const { nextEpoch, modifiedChatIds, allAffectedChatIds } = this.ctx.storage.transactionSync(() => {
      const epoch = this.getRevocationEpoch() + 1;
      this.setMeta(REVOCATION_EPOCH_META_KEY, String(epoch));
      this.ctx.storage.sql.exec(
        `INSERT INTO revocations (user_id, revoked_at, epoch) VALUES (?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET revoked_at = excluded.revoked_at, epoch = excluded.epoch`,
        userId,
        now,
        epoch
      );

      const memberChats = this.ctx.storage.sql
        .exec("SELECT DISTINCT chat_id FROM share_members WHERE user_id = ?", userId)
        .toArray()
        .map((r) => r.chat_id as string);
      const ownedRows = this.ctx.storage.sql
        .exec("SELECT chat_id, host_kind FROM shares WHERE owner_user_id = ? AND deleted_at IS NULL", userId)
        .toArray() as Array<{ chat_id: string; host_kind: HostKind }>;
      const wholeOrgChats = this.ctx.storage.sql
        .exec("SELECT chat_id FROM shares WHERE org_role != 'none' AND deleted_at IS NULL")
        .toArray()
        .map((r) => r.chat_id as string);

      this.ctx.storage.sql.exec("DELETE FROM share_members WHERE user_id = ?", userId);

      const modified = new Set<string>(memberChats);
      for (const owned of ownedRows) {
        modified.add(owned.chat_id);
        if (owned.host_kind === "local" || owned.host_kind === "personal_cloud") {
          this.ctx.storage.sql.exec(
            "UPDATE shares SET frozen = 1, acl_version = acl_version + 1, updated_at = ? WHERE chat_id = ? AND deleted_at IS NULL",
            now,
            owned.chat_id
          );
        } else {
          if (newOwner) {
            this.ctx.storage.sql.exec(
              "UPDATE shares SET owner_user_id = ?, frozen = 0, acl_version = acl_version + 1, updated_at = ? WHERE chat_id = ? AND deleted_at IS NULL",
              newOwner,
              now,
              owned.chat_id
            );
            this.ctx.storage.sql.exec(
              "DELETE FROM share_members WHERE chat_id = ? AND user_id = ?",
              owned.chat_id,
              newOwner
            );
          } else {
            this.ctx.storage.sql.exec(
              "UPDATE shares SET frozen = 0, acl_version = acl_version + 1, updated_at = ? WHERE chat_id = ? AND deleted_at IS NULL",
              now,
              owned.chat_id
            );
          }
        }
      }
      for (const chatId of memberChats) {
        if (ownedRows.some((o) => o.chat_id === chatId)) continue;
        this.ctx.storage.sql.exec(
          "UPDATE shares SET acl_version = acl_version + 1, updated_at = ? WHERE chat_id = ? AND deleted_at IS NULL",
          now,
          chatId
        );
      }

      const allAffected = new Set<string>([...modified, ...wholeOrgChats]);
      for (const affectedChatId of modified) {
        const updatedRow = this.readShareRow(affectedChatId);
        if (updatedRow) this.recordMaxAclVersion(affectedChatId, updatedRow.acl_version);
      }
      return {
        nextEpoch: epoch,
        modifiedChatIds: [...modified],
        allAffectedChatIds: [...allAffected]
      };
    });

    for (const ws of this.ctx.getWebSockets()) {
      const state = ws.deserializeAttachment() as OrgSocketState | null;
      if (state?.userId !== userId) continue;
      try {
        ws.close(4403, "membership_revoked");
      } catch {
      }
    }

    this.broadcast({ type: "member_revoked", userId, epoch: nextEpoch });

    for (const chatId of modifiedChatIds) {
      const share = this.readShareRow(chatId);
      if (!share || share.deleted_at !== null) continue;
      const members = this.readShareMembers(chatId);
      for (const ws of this.ctx.getWebSockets()) {
        if (ws.readyState !== WebSocket.OPEN) continue;
        const state = ws.deserializeAttachment() as OrgSocketState | null;
        if (!state || this.isRevoked(state.userId)) continue;
        const role = this.resolveRoleForShareRow(share, members, state.userId);
        if (role !== null) {
          try {
            ws.send(JSON.stringify({ type: "share_upsert", share: toShareRecord(share, orgId, members, role) }));
          } catch {
          }
        }
      }
    }

    const syncTasks: Promise<void>[] = [];
    if (orgId && this.env.VAULT) {
      syncTasks.push(
        this.env.VAULT.revokeUserDevices(orgId, userId)
          .then((res) => {
            if (!res.ok) {
              console.warn("org-room: vault revokeUserDevices failed", orgId, userId, res.error, res.message);
            }
          })
          .catch((e: unknown) => console.warn("org-room: vault revokeUserDevices threw", orgId, userId, String(e)))
      );
    }
    if (orgId && this.env.ORG_CLOUD_ACCOUNTS) {
      syncTasks.push(
        this.env.ORG_CLOUD_ACCOUNTS.get(this.env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgId)))
          .reassignUserSessions(userId, newOwner ?? null)
          .then(() => undefined)
          .catch((e: unknown) => console.warn("org-room: org cloud reassign failed", orgId, userId, String(e)))
      );
    }
    if (orgId && this.env.PREVIEW_ROOMS) {
      const userPreview = this.env.PREVIEW_ROOMS.get(
        this.env.PREVIEW_ROOMS.idFromName(`preview1/${orgId}/${userId}`)
      );
      syncTasks.push(
        userPreview
          .fetch("https://preview/revoke-peer", {
            method: "POST",
            headers: { [AUTH_USER_HEADER]: userId, "content-type": "application/json" },
            body: JSON.stringify({ userId, reason: "membership_revoked" })
          })
          .then((res) => res.arrayBuffer())
          .then(() => undefined)
          .catch(() => {})
      );
    }
    if (orgId && this.env.REGISTRY_ROOMS && this.env.DEVICE_ROOMS) {
      syncTasks.push(
        (async () => {
          try {
            const reg = this.env.REGISTRY_ROOMS.get(
              this.env.REGISTRY_ROOMS.idFromName(`reg1/${orgId}/${userId}`)
            );
            const res = await reg.fetch("https://registry/rows?cursor=0", {
              headers: { [AUTH_USER_HEADER]: userId }
            });
            if (!res.ok) return;
            const { rows } = (await res.json()) as {
              rows: Array<{ kind: string; id: string; deleted: boolean }>;
            };
            const deviceIds = rows
              .filter((r) => r.kind === "devices" && !r.deleted && !isOrgCloudDevice(r.id))
              .map((r) => r.id);
            await Promise.allSettled(
              deviceIds.flatMap((deviceId) =>
                [`d3/${orgId}/${deviceId}`, `d2/${deviceId}`].map((roomName) =>
                  this.env.DEVICE_ROOMS.get(this.env.DEVICE_ROOMS.idFromName(roomName))
                    .fetch("https://device/revoke-peer", {
                      method: "POST",
                      headers: { [AUTH_USER_HEADER]: userId, "content-type": "application/json" },
                      body: JSON.stringify({ userId, reason: "membership_revoked", allForUser: true })
                    })
                    .then((r) => r.arrayBuffer())
                    .catch(() => {})
                )
              )
            );
          } catch {
          }
        })()
      );
    }

    const peerRevocations: Array<{
      readonly deviceId?: string;
      readonly chatId?: string;
      readonly childChatIds?: readonly string[];
      readonly ownerUserId: string;
      readonly body: {
        readonly userId?: string;
        readonly chatId?: string;
        readonly reason?: string;
        readonly allForUser?: boolean;
      };
    }> = [];
    for (const chatId of allAffectedChatIds) {
      const share = this.readShareRow(chatId);
      if (!share || share.deleted_at !== null) continue;
      const members = this.readShareMembers(chatId);
      const childIds = this.listChildIdsForRoot(chatId);
      const targets = [chatId, ...childIds];
      syncTasks.push(this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(share, members, userId)));
      const frozenByDeparture =
        share.owner_user_id === userId &&
        (share.host_kind === "local" || share.host_kind === "personal_cloud");
      peerRevocations.push({
        ...(share.host_device_id ? { deviceId: share.host_device_id } : {}),
        chatId,
        childChatIds: childIds,
        ownerUserId: share.owner_user_id,
        body: frozenByDeparture
          ? { chatId: share.root_chat_id, reason: "membership_revoked" }
          : { userId, chatId: share.root_chat_id, reason: "membership_revoked", allForUser: true }
      });
    }
    syncTasks.push(this.revokePeerSockets(peerRevocations, orgId));
    await Promise.allSettled(syncTasks);

    return nextEpoch;
  }

  clearRevocation(userId: string): void {
    if (this.checkPurged()) return;
    this.ctx.storage.sql.exec("DELETE FROM revocations WHERE user_id = ?", userId);
  }

  async purgeOrg(): Promise<void> {
    if (this.checkPurged()) return;
    await wipeRoom(this.ctx, "org_deleted", 4403);
    this.purged = true;
  }

  getPolicies(): OrgPolicies | null {
    if (this.checkPurged()) return null;
    return this.readPolicies();
  }

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);
    if (this.checkPurged()) {
      return url.pathname === PURGE_PATH && request.method === "POST" ? json({ ok: true }) : purgedResponse();
    }
    if (url.pathname === PURGE_PATH && request.method === "POST") {
      await this.purgeOrg();
      return json({ ok: true });
    }
    const userId = request.headers.get(AUTH_USER_HEADER);
    if (!userId) return json({ error: "unauthenticated" }, 401);
    if (this.isRevoked(userId)) return json({ error: "membership_revoked" }, 403);

    const headerOrgId = url.searchParams.get("orgId") ?? request.headers.get(AUTH_ORG_HEADER);
    const orgId = this.ensureOrgId(headerOrgId);
    const adminHeader = request.headers.get(AUTH_ORG_ADMIN_HEADER);
    const hintedAdmin = adminHeader === "1" ? true : adminHeader === "0" ? false : undefined;
    const isRunner = request.headers.has(RUNNER_DEVICE_HEADER);

    if (url.pathname === "/ws") {
      if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
        return json({ error: "expected websocket" }, 426);
      }
      if (isRunner) return json({ error: "forbidden" }, 403);
      // Send one authoritative snapshot. A repair delta racing the initial
      // hello can be discarded by reconnecting clients.
      await this.repairViewerInvites(request, orgId, userId);
      if (this.checkPurged() || this.isRevoked(userId)) return json({ error: "forbidden" }, 403);
      const device = url.searchParams.get("device") ?? undefined;
      const pair = new WebSocketPair();
      const state: OrgSocketState = { userId, ...(device ? { device } : {}), orgId };
      this.ctx.acceptWebSocket(pair[1], [`user:${userId}`]);
      pair[1].serializeAttachment(state);
      const signingKeys = this.listSigningKeys();
      const catalogItems = await this.listCatalogItems();
      pair[1].send(
        JSON.stringify({
          type: "hello",
          orgId,
          policies: this.readPolicies(),
          features: this.effectiveFeatures(request, orgId, userId),
          revocationEpoch: this.getRevocationEpoch(),
          shares: this.listVisibleShares(userId, orgId),
          unreadNotifications: this.listUnreadNotifications(userId),
          ...(signingKeys.length > 0 ? { signingKeys } : {}),
          ...(catalogItems.length > 0 ? { catalogItems } : {})
        })
      );
      return new Response(null, { status: 101, webSocket: pair[0] });
    }

    if (url.pathname === "/policies" && request.method === "GET") {
      return json({
        policies: this.readPolicies(),
        features: this.effectiveFeatures(request, orgId, userId)
      });
    }

    if (url.pathname === "/policies" && request.method === "PATCH") {
      const raw = await readJsonBody(request, 16 * 1024);
      const patch = parseOrgPolicyPatch(raw);
      if (!patch) return json({ error: "invalid" }, 400);
      if (patch.defaultLocalApprovalOwnerOnly === false) {
        return json({ error: "policy_denied", message: "Local approvals are owner-only." }, 403);
      }
      const policies = this.updatePolicies(patch, userId);
      this.broadcast({ type: "policy_update", policies });
      const revocations: Array<{
        readonly deviceId?: string;
        readonly ownerUserId: string;
        readonly body: { readonly chatId?: string; readonly excludeUserIds?: readonly string[] };
      }> = [];
      if (patch.allowLocalHostDrivers === false) {
        const localShares = this.ctx.storage.sql
          .exec(
            "SELECT * FROM shares WHERE deleted_at IS NULL AND host_kind = 'local'"
          )
          .toArray() as unknown as ShareRow[];
        const syncs: Promise<void>[] = [];
        for (const s of localShares) {
          const members = this.readShareMembers(s.chat_id);
          if (s.org_role === "driver" || members.some(m => m.role === "driver")) {
            const before = this.snapshotSocketRoles(s, members);
            const version = this.nextAclVersionFor(s.chat_id, s);
            this.ctx.storage.sql.exec("UPDATE share_members SET role = 'viewer' WHERE chat_id = ? AND role = 'driver'", s.chat_id);
            this.ctx.storage.sql.exec(
              "UPDATE shares SET org_role = CASE WHEN org_role = 'driver' THEN 'viewer' ELSE org_role END, acl_version = ? WHERE chat_id = ?",
              version, s.chat_id
            );
            this.recordMaxAclVersion(s.chat_id, version);
            const saved = this.readShareRow(s.chat_id)!;
            const updated = this.readShareMembers(s.chat_id);
            this.broadcastShareDelta(s.chat_id, orgId, before, saved, updated);
            syncs.push(this.pushChatAclSync([s.chat_id, ...this.listChildIdsForRoot(s.chat_id)], orgId, this.syncPayloadForShare(saved, updated)));
          }
          if (!s.host_device_id) continue;
          revocations.push({
            deviceId: s.host_device_id,
            ownerUserId: s.owner_user_id,
            body: { chatId: s.root_chat_id, excludeUserIds: [s.owner_user_id] }
          });
        }
        await Promise.all(syncs);
      }
      if (patch.allowWholeOrgShare === false) {
        const orgShares = this.ctx.storage.sql
          .exec(
            "SELECT * FROM shares WHERE deleted_at IS NULL AND org_role != 'none' AND host_device_id != ''"
          )
          .toArray() as unknown as ShareRow[];
        for (const s of orgShares) {
          const members = this.readShareMembers(s.chat_id);
          revocations.push({
            deviceId: s.host_device_id,
            ownerUserId: s.owner_user_id,
            body: {
              chatId: s.root_chat_id,
              excludeUserIds: [
                s.owner_user_id,
                ...members.filter((m) => m.role === "driver").map((m) => m.userId)
              ]
            }
          });
        }
      }
      await this.revokePeerSockets(revocations, orgId);
      return json({ policies });
    }

    if (url.pathname === "/resolve-device-access" && request.method === "POST") {
      const raw = await readJsonBody(request, 16 * 1024);
      if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
      const deviceId = typeof raw.deviceId === "string" ? raw.deviceId : "";
      const chatId = typeof raw.chatId === "string" ? raw.chatId : "";
      const targetUserId =
        typeof raw.userId === "string" && USER_ID_RE.test(raw.userId) ? raw.userId : userId;
      if (!ID_RE.test(deviceId) || !ID_RE.test(chatId)) {
        return json({ error: "invalid" }, 400);
      }
      const grant = await this.resolveDeviceAccess(deviceId, targetUserId, chatId);
      if (!grant) return json({ error: "forbidden", grant: null }, 403);
      return json({ grant });
    }

    if (url.pathname === "/shares" && request.method === "GET") {
      if (!isRunner) await this.repairViewerInvites(request, orgId, userId);
      return json({ shares: this.listVisibleShares(userId, orgId) });
    }

    if (url.pathname === "/shares/children" && request.method === "POST") {
      return this.handleRegisterChild(request, userId, orgId);
    }

    const shareMemberMatch = url.pathname.match(/^\/shares\/([A-Za-z0-9_-]{1,128})\/members\/([A-Za-z0-9_.:-]{1,128})$/);
    if (shareMemberMatch && request.method === "DELETE") {
      return this.handleRemoveShareMember(
        shareMemberMatch[1]!,
        shareMemberMatch[2]!,
        userId,
        orgId
      );
    }

    const shareMembersMatch = url.pathname.match(/^\/shares\/([A-Za-z0-9_-]{1,128})\/members$/);
    if (shareMembersMatch && request.method === "POST") {
      return this.handleAddShareMember(request, shareMembersMatch[1]!, userId, orgId);
    }

    const shareMatch = url.pathname.match(/^\/shares\/([A-Za-z0-9_-]{1,128})$/);
    if (shareMatch) {
      const chatId = shareMatch[1]!;
      if (request.method === "GET") {
        return this.handleGetShare(chatId, userId, orgId);
      }
      if (request.method === "PUT") {
        return this.handlePutShare(request, chatId, userId, orgId);
      }
      if (request.method === "DELETE") {
        return this.handleDeleteShare(chatId, userId, orgId);
      }
    }

    if (url.pathname === "/notifications" && request.method === "GET") {
      const rows = this.ctx.storage.sql
        .exec(
          "SELECT * FROM org_notifications WHERE recipient_user_id = ? ORDER BY created_at DESC LIMIT 100",
          userId
        )
        .toArray() as unknown as NotificationRow[];
      return json({ notifications: rows.map(toNotification) });
    }

    const notifReadMatch = url.pathname.match(/^\/notifications\/([A-Za-z0-9_-]{1,128})\/read$/);
    if (notifReadMatch && request.method === "POST") {
      const id = notifReadMatch[1]!;
      const updated = this.ctx.storage.sql
        .exec(
          "UPDATE org_notifications SET read_at = COALESCE(read_at, ?) WHERE id = ? AND recipient_user_id = ? RETURNING id",
          Date.now(),
          id,
          userId
        )
        .toArray();
      if (updated.length === 0) return json({ error: "not_found" }, 404);
      return json({ ok: true });
    }

    if (url.pathname === "/signing-keys") {
      if (request.method === "GET") {
        return json({ keys: this.listSigningKeys() });
      }
      if (request.method === "POST") {
        const denied = await this.requireAdminCaller(orgId, userId, isRunner, hintedAdmin);
        if (denied) return denied;
        if (!this.effectiveFeatures(request, orgId, userId).orgCatalog) {
          return featureDisabledResponse("orgCatalog");
        }
        return this.handleAddSigningKey(request, userId);
      }
    }

    const signingKeyMatch = url.pathname.match(/^\/signing-keys\/([^/]+)$/);
    if (signingKeyMatch && request.method === "DELETE") {
      const denied = await this.requireAdminCaller(orgId, userId, isRunner, hintedAdmin);
      if (denied) return denied;
      return this.handleRevokeSigningKey(signingKeyMatch[1]!, userId);
    }

    if (url.pathname === "/catalog/check-signer" && request.method === "POST") {
      const denied = await this.requireAdminCaller(orgId, userId, isRunner, hintedAdmin);
      if (denied) return denied;
      return this.handleCheckCatalogSigner(request);
    }

    if (url.pathname === "/catalog") {
      if (request.method === "GET") {
        const kindParam = url.searchParams.get("kind");
        let kind: OrgCatalogKind | undefined;
        if (kindParam !== null && kindParam !== "") {
          if (!isOrgCatalogKind(kindParam)) {
            return json({ error: "invalid", message: "Invalid catalog kind." }, 400);
          }
          kind = kindParam;
        }
        const autoLoadParam = url.searchParams.get("autoLoadCloud");
        const autoLoadCloud = autoLoadParam === "1" || autoLoadParam === "true";
        const items = await this.listCatalogItems({ kind, autoLoadCloud });
        return json({ items });
      }
      if (request.method === "POST") {
        const denied = await this.requireAdminCaller(orgId, userId, isRunner, hintedAdmin);
        if (denied) return denied;
        if (!this.effectiveFeatures(request, orgId, userId).orgCatalog) {
          return featureDisabledResponse("orgCatalog");
        }
        return this.handlePublishCatalogItem(request, userId);
      }
    }

    const catalogItemMatch = url.pathname.match(/^\/catalog\/([^/]+)\/([^/]+)\/([^/]+)$/);
    if (catalogItemMatch) {
      const kind = safeDecode(catalogItemMatch[1]!);
      const id = safeDecode(catalogItemMatch[2]!);
      const version = safeDecode(catalogItemMatch[3]!);
      if (!isOrgCatalogKind(kind) || !id || !CATALOG_ID_RE.test(id) || !version || !CATALOG_VERSION_RE.test(version)) {
        return json({ error: "not_found" }, 404);
      }
      if (request.method === "GET") {
        const item = await this.readCatalogItem(kind, id, version);
        if (!item) return json({ error: "not_found" }, 404);
        return json({ item });
      }
      if (request.method === "PATCH") {
        const denied = await this.requireAdminCaller(orgId, userId, isRunner, hintedAdmin);
        if (denied) return denied;
        return this.handleUpdateCatalogItem(request, kind, id, version);
      }
      if (request.method === "DELETE") {
        const denied = await this.requireAdminCaller(orgId, userId, isRunner, hintedAdmin);
        if (denied) return denied;
        return this.handleDeleteCatalogItem(kind, id, version);
      }
    }

    return json({ error: "not_found" }, 404);
  }

  private async handleAddSigningKey(request: Request, userId: string): Promise<Response> {
    const raw = await readJsonBody(request, 8 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid", message: "Expected JSON object." }, 400);
    const key = parseOrgSigningKey(raw.key);
    if (!key) {
      return json({ error: "invalid_key", message: "The key must be a 32-byte Ed25519 public key, base64url without padding." }, 400);
    }
    if (raw.label !== undefined && typeof raw.label !== "string") {
      return json({ error: "invalid", message: "Label must be a string." }, 400);
    }
    const label = typeof raw.label === "string" ? raw.label.trim() : "";
    if (label.length > 128) {
      return json({ error: "invalid", message: "Label must be at most 128 characters." }, 400);
    }
    const fingerprint = await pluginKeyFingerprint(key);
    const now = Date.now();
    const outcome = this.ctx.storage.transactionSync((): { error: string; message: string } | { created: OrgSigningKey } => {
      const existing = this.ctx.storage.sql
        .exec("SELECT * FROM org_signing_keys WHERE key = ?", key)
        .toArray()[0] as unknown as OrgSigningKeyRow | undefined;
      if (existing) {
        if (existing.revoked_at !== null) {
          return { error: "key_revoked", message: "This signing key was revoked and cannot be re-added." };
        }
        return { error: "key_exists", message: "This signing key is already registered." };
      }
      this.ctx.storage.sql.exec(
        `INSERT INTO org_signing_keys (key, fingerprint, label, added_by, created_at, revoked_at, revoked_by)
         VALUES (?, ?, ?, ?, ?, NULL, NULL)`,
        key,
        fingerprint,
        label,
        userId,
        now
      );
      return {
        created: {
          key,
          fingerprint,
          label,
          addedBy: userId,
          createdAt: now,
          revokedAt: null,
          revokedBy: null
        }
      };
    });
    if ("error" in outcome) {
      return json({ error: outcome.error, message: outcome.message }, 409);
    }
    this.broadcast({ type: "org_signing_key_updated", key: outcome.created });
    return json({ key: outcome.created }, 201);
  }

  private handleRevokeSigningKey(rawKeySegment: string, userId: string): Response {
    const decoded = safeDecode(rawKeySegment);
    const key = parseOrgSigningKey(decoded);
    if (!key) {
      return json({ error: "unknown_key", message: "No such signing key in this organization." }, 404);
    }
    const now = Date.now();
    const updated = this.ctx.storage.transactionSync((): OrgSigningKey | undefined => {
      const existing = this.ctx.storage.sql
        .exec("SELECT * FROM org_signing_keys WHERE key = ?", key)
        .toArray()[0] as unknown as OrgSigningKeyRow | undefined;
      if (!existing) return undefined;
      if (existing.revoked_at === null) {
        this.ctx.storage.sql.exec(
          "UPDATE org_signing_keys SET revoked_at = ?, revoked_by = ? WHERE key = ?",
          now,
          userId,
          key
        );
      }
      const next = this.ctx.storage.sql
        .exec("SELECT * FROM org_signing_keys WHERE key = ?", key)
        .toArray()[0] as unknown as OrgSigningKeyRow;
      return toOrgSigningKey(next);
    });
    if (!updated) {
      return json({ error: "unknown_key", message: "No such signing key in this organization." }, 404);
    }
    this.broadcast({ type: "org_signing_key_updated", key: updated });
    return json({ revoked: true, key: updated });
  }

  private checkSigningKeyTrust(signingKey: string): Response | undefined {
    const row = this.ctx.storage.sql
      .exec("SELECT revoked_at FROM org_signing_keys WHERE key = ?", signingKey)
      .toArray()[0] as { revoked_at: number | null } | undefined;
    if (!row) {
      return json({ error: "untrusted_signing_key", message: "Signing key is not registered in this organization." }, 403);
    }
    if (row.revoked_at !== null) {
      return json({ error: "revoked_signing_key", message: "This signing key was revoked." }, 403);
    }
    return undefined;
  }

  private async handleCheckCatalogSigner(request: Request): Promise<Response> {
    const raw = await readJsonBody(request, 8 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid", message: "Expected JSON object." }, 400);
    const signingKey = parseOrgSigningKey(raw.signingKey);
    if (!signingKey) {
      return json({ error: "invalid_key", message: "Invalid signing key." }, 400);
    }
    const refused = this.checkSigningKeyTrust(signingKey);
    if (refused) return refused;
    return json({ ok: true, key: signingKey });
  }

  private async handlePublishCatalogItem(request: Request, userId: string): Promise<Response> {
    const raw = await readJsonBody(request, 16 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid", message: "Expected JSON object." }, 400);
    const kind = raw.kind;
    const id = raw.id;
    const version = raw.version;
    const name = raw.name;
    const description = raw.description;
    const sha256 = raw.sha256;
    const r2Key = raw.r2Key;
    const signingKey = parseOrgSigningKey(raw.signingKey);
    const signature = raw.signature;
    const payloadPrefix = raw.payloadPrefix;
    const recommended = raw.recommended;
    const autoLoadCloud = raw.autoLoadCloud;

    if (
      !isOrgCatalogKind(kind) ||
      typeof id !== "string" ||
      !CATALOG_ID_RE.test(id) ||
      typeof version !== "string" ||
      !CATALOG_VERSION_RE.test(version) ||
      typeof name !== "string" ||
      name.trim().length === 0 ||
      name.trim().length > 256 ||
      typeof description !== "string" ||
      description.length > 2048 ||
      typeof sha256 !== "string" ||
      !SHA256_HEX_RE.test(sha256) ||
      typeof r2Key !== "string" ||
      r2Key.length === 0 ||
      r2Key.length > 512 ||
      !signingKey ||
      typeof signature !== "string" ||
      signature.length === 0 ||
      signature.length > 512 ||
      typeof payloadPrefix !== "string" ||
      payloadPrefix.length === 0 ||
      payloadPrefix.length > 64 ||
      typeof recommended !== "boolean" ||
      typeof autoLoadCloud !== "boolean"
    ) {
      return json({ error: "invalid", message: "Invalid catalog metadata." }, 400);
    }

    const now = Date.now();
    const trustErr = this.ctx.storage.transactionSync((): { error: string; message: string } | null => {
      const keyRow = this.ctx.storage.sql
        .exec("SELECT revoked_at FROM org_signing_keys WHERE key = ?", signingKey)
        .toArray()[0] as { revoked_at: number | null } | undefined;
      if (!keyRow) {
        return { error: "untrusted_signing_key", message: "Signing key is not registered in this organization." };
      }
      if (keyRow.revoked_at !== null) {
        return { error: "revoked_signing_key", message: "This signing key was revoked." };
      }
      this.ctx.storage.sql.exec(
        `INSERT INTO catalog_items (
           kind, id, version, name, description, sha256, r2_key,
           signing_key, signature, payload_prefix, recommended, auto_load_cloud,
           published_by, published_at, deleted_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)
         ON CONFLICT (kind, id, version) DO UPDATE SET
           name = excluded.name,
           description = excluded.description,
           sha256 = excluded.sha256,
           r2_key = excluded.r2_key,
           signing_key = excluded.signing_key,
           signature = excluded.signature,
           payload_prefix = excluded.payload_prefix,
           recommended = excluded.recommended,
           auto_load_cloud = excluded.auto_load_cloud,
           published_by = excluded.published_by,
           published_at = excluded.published_at,
           deleted_at = NULL`,
        kind,
        id,
        version,
        name.trim(),
        description,
        sha256,
        r2Key,
        signingKey,
        signature,
        payloadPrefix,
        recommended ? 1 : 0,
        autoLoadCloud ? 1 : 0,
        userId,
        now
      );
      return null;
    });
    if (trustErr) {
      return json({ error: trustErr.error, message: trustErr.message }, 403);
    }
    const item = (await this.readCatalogItem(kind, id, version))!;
    this.broadcast({ type: "org_catalog_updated", action: "upsert", item });
    return json({ item }, 201);
  }

  private async handleUpdateCatalogItem(
    request: Request,
    kind: OrgCatalogKind,
    id: string,
    version: string
  ): Promise<Response> {
    const raw = await readJsonBody(request, 16 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid", message: "Expected JSON object." }, 400);
    const allowedKeys = new Set(["recommended", "autoLoadCloud", "name", "description"]);
    const entries = Object.entries(raw);
    if (entries.length === 0) return json({ error: "invalid", message: "Empty patch." }, 400);
    let recommended: boolean | undefined;
    let autoLoadCloud: boolean | undefined;
    let name: string | undefined;
    let description: string | undefined;
    for (const [k, v] of entries) {
      if (!allowedKeys.has(k)) {
        return json({ error: "invalid", message: `Unknown field: ${k}` }, 400);
      }
      if (k === "recommended") {
        if (typeof v !== "boolean") return json({ error: "invalid", message: "recommended must be boolean." }, 400);
        recommended = v;
      } else if (k === "autoLoadCloud") {
        if (typeof v !== "boolean") return json({ error: "invalid", message: "autoLoadCloud must be boolean." }, 400);
        autoLoadCloud = v;
      } else if (k === "name") {
        if (typeof v !== "string" || v.trim().length === 0 || v.trim().length > 256) {
          return json({ error: "invalid", message: "name must be a non-empty string up to 256 chars." }, 400);
        }
        name = v.trim();
      } else if (k === "description") {
        if (typeof v !== "string" || v.length > 2048) {
          return json({ error: "invalid", message: "description must be a string up to 2048 chars." }, 400);
        }
        description = v;
      }
    }

    const updated = this.ctx.storage.transactionSync((): boolean => {
      const existing = this.ctx.storage.sql
        .exec(
          "SELECT recommended, auto_load_cloud, name, description FROM catalog_items WHERE kind = ? AND id = ? AND version = ? AND deleted_at IS NULL",
          kind,
          id,
          version
        )
        .toArray()[0] as
        | { recommended: number; auto_load_cloud: number; name: string; description: string }
        | undefined;
      if (!existing) return false;
      this.ctx.storage.sql.exec(
        `UPDATE catalog_items
         SET recommended = ?, auto_load_cloud = ?, name = ?, description = ?
         WHERE kind = ? AND id = ? AND version = ? AND deleted_at IS NULL`,
        recommended !== undefined ? (recommended ? 1 : 0) : existing.recommended,
        autoLoadCloud !== undefined ? (autoLoadCloud ? 1 : 0) : existing.auto_load_cloud,
        name !== undefined ? name : existing.name,
        description !== undefined ? description : existing.description,
        kind,
        id,
        version
      );
      return true;
    });
    if (!updated) return json({ error: "not_found" }, 404);
    const item = (await this.readCatalogItem(kind, id, version))!;
    this.broadcast({ type: "org_catalog_updated", action: "upsert", item });
    return json({ item });
  }

  private handleDeleteCatalogItem(kind: OrgCatalogKind, id: string, version: string): Response {
    const now = Date.now();
    const r2Key = this.ctx.storage.transactionSync((): string | undefined => {
      const existing = this.ctx.storage.sql
        .exec(
          "SELECT r2_key FROM catalog_items WHERE kind = ? AND id = ? AND version = ? AND deleted_at IS NULL",
          kind,
          id,
          version
        )
        .toArray()[0] as { r2_key: string } | undefined;
      if (!existing) return undefined;
      this.ctx.storage.sql.exec(
        "UPDATE catalog_items SET deleted_at = ? WHERE kind = ? AND id = ? AND version = ? AND deleted_at IS NULL",
        now,
        kind,
        id,
        version
      );
      return existing.r2_key;
    });
    if (!r2Key) return json({ error: "not_found" }, 404);
    this.broadcast({ type: "org_catalog_updated", action: "delete", kind, id, version });
    return json({ deleted: true, r2Key });
  }

  private async handleGetShare(
    chatId: string,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const share = this.readShareRow(chatId);
    if (!share || share.deleted_at !== null) return json({ error: "not_found" }, 404);
    const members = this.readShareMembers(chatId);
    const role = this.resolveRoleForShareRow(share, members, userId);
    if (role === null) return json({ error: "forbidden" }, 403);
    return json({ share: toShareRecord(share, orgId, members, role) });
  }

  private async handlePutShare(
    request: Request,
    chatId: string,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const raw = await readJsonBody(request, MAX_SHARE_BODY_BYTES);
    if (!isPlainObject(raw)) return json({ error: "invalid", message: "Expected JSON object." }, 400);

    const existing = this.readShareRow(chatId);
    if (existing && existing.owner_user_id !== userId) {
      return json({ error: "forbidden" }, 403);
    }

    const activeExisting = existing && existing.deleted_at === null ? existing : undefined;

    if (raw.hostKind !== undefined && !isHostKind(raw.hostKind)) {
      return json({ error: "invalid", message: "Invalid hostKind." }, 400);
    }
    if (raw.hostDeviceId !== undefined && (typeof raw.hostDeviceId !== "string" || raw.hostDeviceId.length > 128)) {
      return json({ error: "invalid", message: "Invalid hostDeviceId." }, 400);
    }
    const hostDeviceId = (raw.hostDeviceId as string | undefined) ?? activeExisting?.host_device_id ?? "";
    const requestedHostKind = raw.hostKind as HostKind | undefined;
    let hostKind: HostKind = requestedHostKind ?? activeExisting?.host_kind ?? "local";
    if (
      hostDeviceId.startsWith("org-cloud-") ||
      Boolean(activeExisting?.host_device_id.startsWith("org-cloud-"))
    ) {
      hostKind = "org_cloud";
    } else if (
      activeExisting?.host_kind === "org_cloud" &&
      (hostDeviceId.startsWith("cloud-") || activeExisting.host_device_id.startsWith("cloud-"))
    ) {
      hostKind = "org_cloud";
    } else if (requestedHostKind === "org_cloud" && hostDeviceId.startsWith("cloud-")) {
      hostKind = "org_cloud";
    } else if (
      hostDeviceId.startsWith("cloud-") ||
      Boolean(activeExisting?.host_device_id.startsWith("cloud-"))
    ) {
      hostKind = "personal_cloud";
    } else if (
      activeExisting &&
      (activeExisting.host_kind === "org_cloud" || activeExisting.host_kind === "personal_cloud") &&
      requestedHostKind === "local"
    ) {
      hostKind = activeExisting.host_kind;
    }

    // A client-provided label must never turn a local device into a cloud runner.
    if (!hostDeviceId.startsWith("cloud-") && !isOrgCloudDevice(hostDeviceId)) {
      hostKind = "local";
    }
    if (activeExisting?.host_device_id && (activeExisting.host_kind === "local") !== (hostKind === "local")) {
      return json({ error: "policy_denied", message: "A shared thread cannot switch between local and cloud hosts." }, 403);
    }
    if (!activeExisting) {
      const denied = await this.checkThreadOwner(chatId, userId, orgId);
      if (denied) return denied;
      if (this.readShareRow(chatId)?.acl_version !== existing?.acl_version) return json({ error: "conflict" }, 409);
    }

    if (raw.rootChatId !== undefined && (typeof raw.rootChatId !== "string" || !ID_RE.test(raw.rootChatId))) {
      return json({ error: "invalid", message: "Invalid rootChatId." }, 400);
    }
    const rootChatId = (raw.rootChatId as string | undefined) ?? activeExisting?.root_chat_id ?? chatId;

    const spaceIdParsed = parseOptionalNullableString(raw.spaceId);
    const repoIdParsed = parseOptionalNullableString(raw.repoId);
    const githubRepoParsed = parseOptionalNullableString(raw.githubRepo);
    const branchParsed = parseOptionalNullableString(raw.branch);
    if (!spaceIdParsed.ok || !repoIdParsed.ok || !githubRepoParsed.ok || !branchParsed.ok) {
      return json({ error: "invalid", message: "Invalid metadata field." }, 400);
    }
    const spaceId = spaceIdParsed.value !== undefined ? spaceIdParsed.value : (activeExisting?.space_id ?? null);
    const repoId = repoIdParsed.value !== undefined ? repoIdParsed.value : (activeExisting?.repo_id ?? null);
    const githubRepo = githubRepoParsed.value !== undefined ? githubRepoParsed.value : (activeExisting?.github_repo ?? null);
    const branch = branchParsed.value !== undefined ? branchParsed.value : (activeExisting?.branch ?? null);

    if (raw.title !== undefined && (typeof raw.title !== "string" || raw.title.length > 512)) {
      return json({ error: "invalid", message: "Invalid title." }, 400);
    }
    const title = (raw.title as string | undefined) ?? activeExisting?.title ?? "";

    if (raw.orgRole !== undefined && !isOrgShareRole(raw.orgRole)) {
      return json({ error: "invalid", message: "Invalid orgRole." }, 400);
    }
    const orgRole: OrgShareRole = (raw.orgRole as OrgShareRole | undefined) ?? activeExisting?.org_role ?? "none";

    for (const key of ["localTerminalOptIn", "localWriteOptIn", "ownerOnlyApprovals", "frozen"] as const) {
      if (raw[key] !== undefined && typeof raw[key] !== "boolean") {
        return json({ error: "invalid", message: `Invalid ${key}.` }, 400);
      }
    }

    const policies = this.readPolicies();
    const localTerminalOptIn = hostKind === "local" ? false :
      (raw.localTerminalOptIn as boolean | undefined) ??
      (activeExisting ? activeExisting.local_terminal_opt_in !== 0 : false);
    const localWriteOptIn = hostKind === "local" ? false :
      (raw.localWriteOptIn as boolean | undefined) ??
      (activeExisting ? activeExisting.local_write_opt_in !== 0 : false);
    const ownerOnlyApprovals = hostKind === "local" ||
      ((raw.ownerOnlyApprovals as boolean | undefined) ?? (activeExisting ? activeExisting.owner_only_approvals !== 0 : false));
    const frozen =
      (raw.frozen as boolean | undefined) ?? (activeExisting ? activeExisting.frozen !== 0 : false);

    const ownerUserId = activeExisting?.owner_user_id ?? userId;

    let validatedMembers: Array<{ userId: string; role: ShareMemberRole }> | undefined;
    if (raw.members !== undefined) {
      if (!Array.isArray(raw.members) || raw.members.length > MAX_SHARE_MEMBERS) {
        return json({ error: "invalid", message: "Invalid members list." }, 400);
      }
      const seen = new Set<string>();
      validatedMembers = [];
      for (const entry of raw.members) {
        if (!isPlainObject(entry)) {
          return json({ error: "invalid", message: "Invalid member entry." }, 400);
        }
        const memberUserId = entry.userId;
        const memberRole = entry.role === undefined ? "viewer" : entry.role;
        if (
          typeof memberUserId !== "string" ||
          !USER_ID_RE.test(memberUserId) || memberUserId.startsWith("om_") ||
          !isShareMemberRole(memberRole)
        ) {
          return json({ error: "invalid", message: "Invalid member userId or role." }, 400);
        }
        if (seen.has(memberUserId)) {
          return json({ error: "invalid", message: "Duplicate member userId." }, 400);
        }
        seen.add(memberUserId);
        if (this.isRevoked(memberUserId)) {
          return json({ error: "membership_revoked", message: "Cannot add revoked user." }, 403);
        }
        if (memberUserId === ownerUserId) continue;
        validatedMembers.push({ userId: memberUserId, role: memberRole });
      }
    }

    const existingMembers = this.readShareMembers(chatId);
    const features = this.effectiveFeatures(request, orgId, userId);
    if (!features.multiplayer) {
      if (!activeExisting) {
        return featureDisabledResponse("multiplayer");
      }
      if (activeExisting.org_role === "none" && orgRole !== "none") {
        return featureDisabledResponse("multiplayer");
      }
      if (validatedMembers !== undefined) {
        const existingMemberIds = new Set(existingMembers.map((m) => m.userId));
        if (validatedMembers.some((m) => !existingMemberIds.has(m.userId))) {
          return featureDisabledResponse("multiplayer");
        }
      }
    }
    if (!features.driving) {
      if (
        raw.orgRole === "driver" ||
        validatedMembers?.some((m) => m.role === "driver") ||
        raw.localWriteOptIn === true ||
        raw.localTerminalOptIn === true
      ) {
        return featureDisabledResponse("driving");
      }
    }

    if (orgRole !== "none" && !policies.allowWholeOrgShare) {
      return json(
        { error: "policy_denied", message: "Whole-organization sharing is disabled by organization policy." },
        403
      );
    }

    const effectiveMemberRoles = validatedMembers ?? existingMembers;
    if (
      hostKind === "local" &&
      (raw.localTerminalOptIn === true || raw.localWriteOptIn === true || raw.ownerOnlyApprovals === false)
    ) {
      return json(
        { error: "policy_denied", message: "Local sharing cannot grant terminal, file or approval access." },
        403
      );
    }

    const invited = new Set(activeExisting ? existingMembers.map((m) => m.userId) : []);
    if (
      (orgRole === "driver" && (!activeExisting || activeExisting.org_role === "none")) ||
      validatedMembers?.some((m) => m.role === "driver" && !invited.has(m.userId))
    ) {
      return json({ error: "viewer_first", message: "Share as Viewer before promoting to Driver." }, 403);
    }

    const existingDrivers = new Set(existingMembers.filter(m => m.role === "driver").map(m => m.userId));
    const grantingDriver = (orgRole === "driver" && activeExisting?.org_role !== "driver") ||
      effectiveMemberRoles.some(m => m.role === "driver" && !existingDrivers.has(m.userId));
    const hasDriver = orgRole === "driver" || effectiveMemberRoles.some(m => m.role === "driver");
    if (activeExisting && hasDriver && (grantingDriver || hostDeviceId !== activeExisting.host_device_id)) {
      const denied = await this.prepareDriver(activeExisting, orgId, hostKind, hostDeviceId, raw.confirmLocalDriver === true);
      if (denied) return denied;
      if (orgRole !== "none" && !this.readPolicies().allowWholeOrgShare) return json({ error: "policy_denied" }, 403);
    }

    const beforeRoles = this.snapshotSocketRoles(activeExisting, existingMembers);
    const now = Date.now();
    const nextAclVersion = this.nextAclVersionFor(chatId, existing);

    const createdNotifications: OrgNotification[] = [];
    this.ctx.storage.transactionSync(() => {
      this.recordMaxAclVersion(chatId, nextAclVersion);
      this.ctx.storage.sql.exec(
        `INSERT INTO shares (
           chat_id, root_chat_id, owner_user_id, host_device_id, host_kind,
           space_id, repo_id, github_repo, branch, title, org_role,
           local_terminal_opt_in, local_write_opt_in, owner_only_approvals,
           frozen, acl_version, updated_at, deleted_at
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)
         ON CONFLICT (chat_id) DO UPDATE SET
           root_chat_id = excluded.root_chat_id,
           host_device_id = excluded.host_device_id,
           host_kind = excluded.host_kind,
           space_id = excluded.space_id,
           repo_id = excluded.repo_id,
           github_repo = excluded.github_repo,
           branch = excluded.branch,
           title = excluded.title,
           org_role = excluded.org_role,
           local_terminal_opt_in = excluded.local_terminal_opt_in,
           local_write_opt_in = excluded.local_write_opt_in,
           owner_only_approvals = excluded.owner_only_approvals,
           frozen = excluded.frozen,
           acl_version = excluded.acl_version,
           updated_at = excluded.updated_at,
           deleted_at = NULL`,
        chatId,
        rootChatId,
        ownerUserId,
        hostDeviceId,
        hostKind,
        spaceId,
        repoId,
        githubRepo,
        branch,
        title,
        orgRole,
        localTerminalOptIn ? 1 : 0,
        localWriteOptIn ? 1 : 0,
        ownerOnlyApprovals ? 1 : 0,
        frozen ? 1 : 0,
        nextAclVersion,
        now
      );

      if (validatedMembers !== undefined) {
        const prevMap = new Map(existingMembers.map((m) => [m.userId, m]));
        this.ctx.storage.sql.exec("DELETE FROM share_members WHERE chat_id = ?", chatId);
        for (const m of validatedMembers) {
          const prev = prevMap.get(m.userId);
          const invitedBy = prev?.invitedBy ?? userId;
          const createdAt = prev?.createdAt ?? now;
          this.ctx.storage.sql.exec(
            "INSERT INTO share_members (chat_id, user_id, role, invited_by, created_at) VALUES (?, ?, ?, ?, ?)",
            chatId,
            m.userId,
            m.role,
            invitedBy,
            createdAt
          );
          if (!prev && m.userId !== userId) {
            const notifId = `notif_${crypto.randomUUID().replaceAll("-", "")}`;
            const payload = { role: m.role, title };
            this.ctx.storage.sql.exec(
              `INSERT INTO org_notifications (id, recipient_user_id, kind, chat_id, actor_user_id, payload_json, created_at, read_at)
               VALUES (?, ?, 'share_invited', ?, ?, ?, ?, NULL)`,
              notifId,
              m.userId,
              chatId,
              userId,
              JSON.stringify(payload),
              now
            );
            createdNotifications.push({
              id: notifId,
              recipientUserId: m.userId,
              kind: "share_invited",
              chatId,
              actorUserId: userId,
              payload,
              createdAt: now,
              readAt: null
            });
          }
        }
      }
    });

    const saved = this.readShareRow(chatId)!;
    const savedMembers = this.readShareMembers(chatId);
    if (!this.hasDirectDrivers(chatId)) this.isolated.delete(chatId);

    this.broadcastShareDelta(chatId, orgId, beforeRoles, saved, savedMembers);
    for (const note of createdNotifications) {
      this.sendNotificationToUser(note);
    }
    this.dispatchSharePushNotifications(orgId, createdNotifications);

    const childIds = this.listChildIdsForRoot(chatId);
    const targets = [chatId, ...childIds];
    await this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(saved, savedMembers));

    if (activeExisting) {
      const revocations: Array<{
        readonly deviceId?: string;
        readonly chatId?: string;
        readonly childChatIds?: readonly string[];
        readonly ownerUserId: string;
        readonly body: {
          readonly userId?: string;
          readonly chatId?: string;
          readonly excludeUserIds?: readonly string[];
        };
      }> = [];
      const becameFrozen = activeExisting.frozen === 0 && saved.frozen !== 0;
      const tightenedNonCloud =
        saved.host_kind !== "org_cloud" &&
        ((activeExisting.local_write_opt_in !== 0 && !localWriteOptIn) ||
          (activeExisting.local_terminal_opt_in !== 0 && !localTerminalOptIn) ||
          (activeExisting.owner_only_approvals === 0 && ownerOnlyApprovals));

      if (becameFrozen) {
        revocations.push({
          ...(saved.host_device_id ? { deviceId: saved.host_device_id } : {}),
          chatId,
          childChatIds: childIds,
          ownerUserId: saved.owner_user_id,
          body: { chatId: saved.root_chat_id }
        });
      } else {
        if (tightenedNonCloud && saved.host_device_id) {
          revocations.push({
            deviceId: saved.host_device_id,
            ownerUserId: saved.owner_user_id,
            body: { chatId: saved.root_chat_id }
          });
        }
        if (activeExisting.host_device_id && activeExisting.host_device_id !== saved.host_device_id) {
          revocations.push({
            deviceId: activeExisting.host_device_id,
            ownerUserId: saved.owner_user_id,
            body: { chatId: saved.root_chat_id }
          });
        }
        if (activeExisting.org_role !== "none" && saved.org_role === "none") {
          const keepPreviewUsers = [saved.owner_user_id, ...savedMembers.map((m) => m.userId)];
          const keepDeviceDrivers = [
            saved.owner_user_id,
            ...savedMembers.filter((m) => m.role === "driver").map((m) => m.userId)
          ];
          revocations.push({
            chatId,
            childChatIds: childIds,
            ownerUserId: saved.owner_user_id,
            body: { excludeUserIds: keepPreviewUsers }
          });
          if (saved.host_device_id) {
            revocations.push({
              deviceId: saved.host_device_id,
              ownerUserId: saved.owner_user_id,
              body: { chatId: saved.root_chat_id, excludeUserIds: keepDeviceDrivers }
            });
          }
        } else if (activeExisting.org_role === "driver" && saved.org_role === "viewer" && saved.host_device_id) {
          revocations.push({
            deviceId: saved.host_device_id,
            ownerUserId: saved.owner_user_id,
            body: {
              chatId: saved.root_chat_id,
              excludeUserIds: [
                saved.owner_user_id,
                ...savedMembers.filter((m) => m.role === "driver").map((m) => m.userId)
              ]
            }
          });
        }
        // A new direct viewer may previously have been an org-wide driver.
        const affected = new Set([...existingMembers, ...savedMembers].map((m) => m.userId));
        for (const uid of affected) {
          const priorRole = this.resolveRoleForShareRow(activeExisting, existingMembers, uid);
          const afterRole = this.resolveRoleForShareRow(saved, savedMembers, uid);
          if (afterRole === null) {
            revocations.push({
              ...(saved.host_device_id ? { deviceId: saved.host_device_id } : {}),
              chatId,
              childChatIds: childIds,
              ownerUserId: saved.owner_user_id,
              body: { userId: uid, chatId: saved.root_chat_id }
            });
          } else if (priorRole === "driver" && afterRole === "viewer" && saved.host_device_id) {
            revocations.push({
              deviceId: saved.host_device_id,
              ownerUserId: saved.owner_user_id,
              body: { userId: uid, chatId: saved.root_chat_id }
            });
          }
        }
      }
      await this.revokePeerSockets(revocations, orgId);
    }

    return json({ share: toShareRecord(saved, orgId, savedMembers, "owner") });
  }

  private async handleDeleteShare(
    chatId: string,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const share = this.readShareRow(chatId);
    if (!share || share.deleted_at !== null) return json({ error: "not_found" }, 404);
    if (share.owner_user_id !== userId) return json({ error: "forbidden" }, 403);

    const existingMembers = this.readShareMembers(chatId);
    const beforeRoles = this.snapshotSocketRoles(share, existingMembers);
    const now = Date.now();
    const nextAclVersion = this.nextAclVersionFor(chatId, share);

    this.ctx.storage.transactionSync(() => {
      this.recordMaxAclVersion(chatId, nextAclVersion);
      this.ctx.storage.sql.exec(
        "UPDATE shares SET deleted_at = ?, acl_version = ?, updated_at = ? WHERE chat_id = ?",
        now,
        nextAclVersion,
        now,
        chatId
      );
      this.ctx.storage.sql.exec("DELETE FROM share_members WHERE chat_id = ?", chatId);
      this.ctx.storage.sql.exec("DELETE FROM org_notifications WHERE chat_id = ? AND read_at IS NULL", chatId);
    });

    const updated = this.readShareRow(chatId)!;
    this.isolated.delete(chatId);
    this.broadcastShareDelta(chatId, orgId, beforeRoles, updated, []);
    const childIds = this.listChildIdsForRoot(chatId);
    const targets = [chatId, ...childIds];
    await this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(updated, []));
    await this.revokePeerSockets(
      [
        {
          ...(updated.host_device_id ? { deviceId: updated.host_device_id } : {}),
          chatId,
          childChatIds: childIds,
          ownerUserId: updated.owner_user_id,
          body: { chatId: updated.root_chat_id }
        }
      ],
      orgId
    );

    return json({ ok: true, aclVersion: nextAclVersion });
  }

  // Older pickers saved a WorkOS membership key as the recipient. Only the
  // inviting owner's sync can repair these, using active, same-org identities.
  private async repairViewerInvites(request: Request, orgId: string, owner: string): Promise<void> {
    const key = this.env.WORKOS_API_KEY;
    if (!key || !this.effectiveFeatures(request, orgId, owner).multiplayer) return;
    const pending = this.ctx.storage.sql.exec(
      `SELECT m.chat_id, m.user_id FROM share_members m JOIN shares s ON s.chat_id = m.chat_id
       WHERE s.deleted_at IS NULL AND s.frozen = 0 AND s.owner_user_id = ? AND m.invited_by = ?
       AND m.role = 'viewer' AND m.user_id GLOB 'om_*'`, owner, owner
    ).toArray();
    if (!pending.length) return;
    let active: Map<string, string>;
    try {
      active = new Map((await listOrgMembers(key, orgId))
        .filter(m => m.status === "active").map(m => [m.membershipId, m.userId]));
    } catch {
      console.warn("viewer-repair: directory unavailable");
      // Keep the inaccessible entries for retry without blocking the rest of sync.
      return;
    }
    if (![...active.values()].includes(owner)) {
      console.warn("viewer-repair: owner inactive");
      return;
    }
    for (const row of pending) {
      const chatId = String(row.chat_id);
      const legacy = String(row.user_id);
      const target = active.get(legacy);
      if (!target?.startsWith("user_") || target === owner) {
        console.warn(target === owner ? "viewer-repair: self" : "viewer-repair: no active match");
        continue;
      }
      if (this.checkPurged() || this.isRevoked(owner)) return;
      if (this.isRevoked(target)) {
        console.warn("viewer-repair: revoked");
        continue;
      }
      // Re-read after every await so a concurrent removal or Stop sharing wins.
      const share = this.readShareRow(chatId);
      if (!share || share.deleted_at !== null || share.frozen || share.owner_user_id !== owner) continue;
      const members = this.readShareMembers(chatId);
      if (!members.some(m => m.userId === legacy && m.invitedBy === owner && m.role === "viewer")) continue;
      // Remove aliases even if the owner already re-invited the correct account.
      // Otherwise a later removal could inadvertently restore this old invite.
      const previous = members.find(m => m.userId === target);
      await this.saveMember(share, members, orgId, target, previous?.role ?? "viewer", legacy);
      console.info("viewer-repair: resolved");
    }
  }

  private async handleAddShareMember(
    request: Request,
    chatId: string,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const raw = await readJsonBody(request, 16 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid", message: "Expected JSON object." }, 400);
    const share = this.readShareRow(chatId);
    if (!share || share.deleted_at !== null) return json({ error: "not_found" }, 404);
    if (share.owner_user_id !== userId) return json({ error: "forbidden" }, 403);

    const targetUserId = raw.userId;
    const role = raw.role === undefined ? "viewer" : raw.role;
    if (typeof targetUserId !== "string" || !USER_ID_RE.test(targetUserId) || targetUserId.startsWith("om_") || !isShareMemberRole(role)) {
      return json({ error: "invalid", message: "Expected { userId, role: 'viewer'|'driver' }." }, 400);
    }
    if (targetUserId === share.owner_user_id) {
      return json({ error: "invalid", message: "Cannot add owner as share member." }, 400);
    }
    if (this.isRevoked(targetUserId)) {
      return json({ error: "membership_revoked", message: "Cannot add revoked user." }, 403);
    }

    const existingMembers = this.readShareMembers(chatId);
    const features = this.effectiveFeatures(request, orgId, userId);
    const alreadyMember = existingMembers.some((m) => m.userId === targetUserId);
    if (!features.multiplayer && !alreadyMember) {
      return featureDisabledResponse("multiplayer");
    }
    if (!features.driving && role === "driver") {
      return featureDisabledResponse("driving");
    }

    if (role === "driver" && !alreadyMember) {
      return json({ error: "viewer_first", message: "Share as Viewer before promoting to Driver." }, 403);
    }

    if (role === "driver") {
      const denied = await this.prepareDriver(share, orgId, share.host_kind, share.host_device_id, raw.confirmLocalDriver === true);
      if (denied) return denied;
    }

    return this.saveMember(share, existingMembers, orgId, targetUserId, role);
  }

  private async saveMember(
    share: ShareRow, existingMembers: ShareMemberRecord[], orgId: string,
    targetUserId: string, role: ShareMemberRole, legacy?: string
  ): Promise<Response> {
    const { chat_id: chatId, owner_user_id: userId } = share;
    const beforeRoles = this.snapshotSocketRoles(share, existingMembers);
    const now = Date.now();
    const nextAclVersion = this.nextAclVersionFor(chatId, share);
    let notification: OrgNotification | undefined;

    this.ctx.storage.transactionSync(() => {
      this.recordMaxAclVersion(chatId, nextAclVersion);
      if (legacy) {
        this.ctx.storage.sql.exec("DELETE FROM share_members WHERE chat_id = ? AND user_id = ?", chatId, legacy);
        this.ctx.storage.sql.exec("DELETE FROM org_notifications WHERE chat_id = ? AND recipient_user_id = ?", chatId, legacy);
      }
      this.ctx.storage.sql.exec(
        `INSERT INTO share_members (chat_id, user_id, role, invited_by, created_at) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (chat_id, user_id) DO UPDATE SET role = excluded.role`,
        chatId,
        targetUserId,
        role,
        userId,
        now
      );
      this.ctx.storage.sql.exec(
        "UPDATE shares SET acl_version = ?, updated_at = ? WHERE chat_id = ?",
        nextAclVersion,
        now,
        chatId
      );
      if (!existingMembers.some(m => m.userId === targetUserId)) {
        const notifId = `notif_${crypto.randomUUID().replaceAll("-", "")}`;
        const payload = { role, title: share.title };
        this.ctx.storage.sql.exec(
          `INSERT INTO org_notifications (id, recipient_user_id, kind, chat_id, actor_user_id, payload_json, created_at, read_at)
           VALUES (?, ?, 'share_invited', ?, ?, ?, ?, NULL)`,
          notifId,
          targetUserId,
          chatId,
          userId,
          JSON.stringify(payload),
          now
        );
        notification = {
          id: notifId,
          recipientUserId: targetUserId,
          kind: "share_invited",
          chatId,
          actorUserId: userId,
          payload,
          createdAt: now,
          readAt: null
        };
      }
    });

    const saved = this.readShareRow(chatId)!;
    const savedMembers = this.readShareMembers(chatId);
    if (!this.hasDirectDrivers(chatId)) this.isolated.delete(chatId);

    this.broadcastShareDelta(chatId, orgId, beforeRoles, saved, savedMembers);
    if (notification) {
      this.sendNotificationToUser(notification);
      this.dispatchSharePushNotifications(orgId, [notification]);
    }

    const targets = [chatId, ...this.listChildIdsForRoot(chatId)];
    await this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(saved, savedMembers));

    const priorRole = this.resolveRoleForShareRow(share, existingMembers, targetUserId);
    if (role === "viewer" && saved.host_device_id && priorRole === "driver") {
      await this.revokePeerSockets([{
        deviceId: saved.host_device_id,
        ownerUserId: saved.owner_user_id,
        body: { userId: targetUserId, chatId: saved.root_chat_id }
      }], orgId);
    }

    return json({ share: toShareRecord(saved, orgId, savedMembers, "owner") });
  }

  private async handleRemoveShareMember(
    chatId: string,
    memberUserId: string,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const share = this.readShareRow(chatId);
    if (!share || share.deleted_at !== null) return json({ error: "not_found" }, 404);
    if (share.owner_user_id !== userId) return json({ error: "forbidden" }, 403);

    const existingMembers = this.readShareMembers(chatId);
    const beforeRoles = this.snapshotSocketRoles(share, existingMembers);
    const now = Date.now();
    const nextAclVersion = this.nextAclVersionFor(chatId, share);

    this.ctx.storage.transactionSync(() => {
      this.recordMaxAclVersion(chatId, nextAclVersion);
      this.ctx.storage.sql.exec(
        "DELETE FROM share_members WHERE chat_id = ? AND user_id = ?",
        chatId,
        memberUserId
      );
      if (share.org_role === "none") {
        this.ctx.storage.sql.exec(
          "DELETE FROM org_notifications WHERE chat_id = ? AND recipient_user_id = ? AND read_at IS NULL",
          chatId, memberUserId
        );
      }
      this.ctx.storage.sql.exec(
        "UPDATE shares SET acl_version = ?, updated_at = ? WHERE chat_id = ?",
        nextAclVersion,
        now,
        chatId
      );
    });

    const saved = this.readShareRow(chatId)!;
    const savedMembers = this.readShareMembers(chatId);
    if (!this.hasDirectDrivers(chatId)) this.isolated.delete(chatId);

    this.broadcastShareDelta(chatId, orgId, beforeRoles, saved, savedMembers);

    const childIds = this.listChildIdsForRoot(chatId);
    const targets = [chatId, ...childIds];
    await this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(saved, savedMembers));
    const afterRole = this.resolveRoleForShareRow(saved, savedMembers, memberUserId);
    if (afterRole === null || afterRole === "viewer") {
      await this.revokePeerSockets(
        [
          {
            ...(saved.host_device_id ? { deviceId: saved.host_device_id } : {}),
            ...(afterRole === null ? { chatId, childChatIds: childIds } : {}),
            ownerUserId: saved.owner_user_id,
            body: { userId: memberUserId, chatId: saved.root_chat_id }
          }
        ],
        orgId
      );
    }

    return json({ share: toShareRecord(saved, orgId, savedMembers, "owner") });
  }

  private async handleRegisterChild(
    request: Request,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const raw = await readJsonBody(request, 16 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid", message: "Expected JSON object." }, 400);
    const { childChatId, parentChatId, rootChatId } = raw;
    if (
      typeof childChatId !== "string" ||
      !ID_RE.test(childChatId) ||
      typeof parentChatId !== "string" ||
      !ID_RE.test(parentChatId)
    ) {
      return json({ error: "invalid", message: "Invalid childChatId or parentChatId." }, 400);
    }
    if (rootChatId !== undefined && (typeof rootChatId !== "string" || !ID_RE.test(rootChatId))) {
      return json({ error: "invalid", message: "Invalid rootChatId." }, 400);
    }
    if (childChatId === parentChatId || rootChatId === childChatId) {
      return json({ error: "cycle", message: "A chat cannot be its own child." }, 400);
    }

    // Walk up parentChatId's ancestry bounded & cycle-safe while ensuring childChatId is not an ancestor.
    const visited = new Set<string>([childChatId]);
    let cur = parentChatId;
    let ancestorRoot: string | null = null;
    for (let depth = 0; depth < MAX_CHILD_DEPTH; depth++) {
      if (visited.has(cur)) {
        return json({ error: "cycle", message: "Cycle detected in share_children." }, 400);
      }
      visited.add(cur);
      const row = this.ctx.storage.sql
        .exec("SELECT parent_chat_id, root_chat_id FROM share_children WHERE child_chat_id = ?", cur)
        .toArray()[0] as { parent_chat_id: string; root_chat_id: string } | undefined;
      if (!row) break;
      ancestorRoot = row.root_chat_id;
      cur = row.parent_chat_id;
      if (depth === MAX_CHILD_DEPTH - 1) {
        return json({ error: "too_deep", message: "Delegation depth limit exceeded." }, 400);
      }
    }

    const parentShare = this.readShareRow(parentChatId);
    let resolvedRoot: string | null = null;
    if (parentShare && parentShare.deleted_at === null) {
      if (rootChatId !== undefined && rootChatId !== parentChatId) {
        return json({ error: "invalid_root", message: "rootChatId must match shared parentChatId." }, 400);
      }
      resolvedRoot = parentChatId;
    } else if (ancestorRoot) {
      if (rootChatId !== undefined && rootChatId !== ancestorRoot) {
        return json({ error: "invalid_root", message: "rootChatId does not match parent lineage." }, 400);
      }
      resolvedRoot = ancestorRoot;
    } else if (rootChatId !== undefined) {
      const explicitRoot = this.readShareRow(rootChatId);
      if (explicitRoot && explicitRoot.deleted_at === null) {
        resolvedRoot = rootChatId;
      }
    }

    if (!resolvedRoot) {
      return json({ error: "not_found", message: "Parent or root share not found." }, 404);
    }

    const rootShare = this.readShareRow(resolvedRoot);
    if (!rootShare || rootShare.deleted_at !== null) {
      return json({ error: "not_found", message: "Root share not found." }, 404);
    }

    const members = this.readShareMembers(resolvedRoot);
    const role = this.resolveRoleForShareRow(rootShare, members, userId);
    if (role !== "owner") {
      return json({ error: "forbidden" }, 403);
    }
    if (rootShare.frozen !== 0) {
      return json({ error: "frozen", message: "Share is frozen." }, 403);
    }
    if (!this.effectiveFeatures(request, orgId, userId).multiplayer) {
      return featureDisabledResponse("multiplayer");
    }

    const denied = await this.checkThreadOwner(childChatId, userId, orgId);
    if (denied) return denied;
    if (this.readShareRow(resolvedRoot)?.acl_version !== rootShare.acl_version) return json({ error: "conflict" }, 409);
    const childOwnShare = this.readShareRow(childChatId);
    if (childOwnShare && childOwnShare.deleted_at === null && childOwnShare.owner_user_id !== rootShare.owner_user_id) {
      return json({ error: "forbidden" }, 403);
    }

    const now = Date.now();
    this.ctx.storage.transactionSync(() => {
      this.ctx.storage.sql.exec(
        `INSERT INTO share_children (child_chat_id, parent_chat_id, root_chat_id, created_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT (child_chat_id) DO UPDATE SET
           parent_chat_id = excluded.parent_chat_id,
           root_chat_id = excluded.root_chat_id`,
        childChatId,
        parentChatId,
        resolvedRoot,
        now
      );
      this.ctx.storage.sql.exec(
        "UPDATE share_children SET root_chat_id = ? WHERE root_chat_id = ?",
        resolvedRoot,
        childChatId
      );
    });

    await this.pushChatAclSync([childChatId], orgId, this.syncPayloadForShare(rootShare, members));

    return json({ childChatId, parentChatId, rootChatId: resolvedRoot });
  }

  webSocketMessage(ws: WebSocket, _message: ArrayBuffer | string): void {
    if (this.checkPurged()) {
      try {
        ws.close(4403, "org_deleted");
      } catch {
      }
      return;
    }
    const state = ws.deserializeAttachment() as OrgSocketState | null;
    if (state && this.isRevoked(state.userId)) {
      try {
        ws.close(4403, "membership_revoked");
      } catch {
      }
    }
  }

  webSocketClose(ws: WebSocket): void {
    try {
      ws.close();
    } catch {
    }
  }

  webSocketError(ws: WebSocket): void {
    this.webSocketClose(ws);
  }
}
