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
  isCommandAuthorKind,
  isHostKind,
  isOrgShareRole,
  isOwnerDrivenReason,
  isShareMemberRole,
  ownerDrivenTosMessage,
  providerTosOwnerOnlyError,
  type AclSyncPayload,
  type ChatAccessDetail,
  type ChatVisitCursor,
  type CommandAuthorKind,
  type ControlCommandAuthResult,
  type ControlGrant,
  type ControlGrantExpireReason,
  type ControlGrantScope,
  type ControlGrantStatus,
  type ControlGrantSyncPayload,
  type HostKind,
  type MentionNotificationInput,
  type NotificationCursor,
  type OrgNotification,
  type OrgShareRole,
  type OwnerDrivenReason,
  type PendingDecisionKind,
  type PendingDecisionNotificationInput,
  type ResolvedChatAccess,
  type ReviewRequestNotificationInput,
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
  ChatVisitCursor,
  CommandAuthorRecord,
  HostKind,
  MentionNotificationInput,
  NotificationCursor,
  OrgNotification,
  OrgShareRole,
  PendingDecisionKind,
  PendingDecisionNotificationInput,
  ResolvedChatAccess,
  ReviewRequestNotificationInput,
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
  archived?: number;
  acl_version: number;
  updated_at: number;
  deleted_at: number | null;
  supports_control_grants?: number;
  owner_driven_reason?: OwnerDrivenReason | null;
}

interface ControlGrantRow {
  seq: number;
  rev_seq: number;
  id: string;
  chat_id: string;
  requester_user_id: string;
  scope: ControlGrantScope;
  status: ControlGrantStatus;
  reason: string | null;
  client_request_id: string | null;
  created_at: number;
  updated_at: number;
  decided_at: number | null;
  decided_by_user_id: string | null;
  decision_note: string | null;
  expires_at: number | null;
  max_turns: number | null;
  used_turns: number;
  consumed_command_id: string | null;
  revoked_at: number | null;
  revoked_by_user_id: string | null;
  expire_reason: ControlGrantExpireReason | null;
  host_device_id?: string | null;
  host_kind?: HostKind | null;
}

interface ControlCommandConsumptionRow {
  chat_id: string;
  command_id: string;
  user_id: string;
  grant_id: string | null;
  grant_scope: ControlGrantScope | null;
  command_kind?: string | null;
  reserved_at: number;
  dispatched_at: number | null;
}

const CONTROL_GRANT_15M_MS = 15 * 60 * 1000;
const MAX_CONTROL_GRANT_REASON = 500;
const CONTROL_COMMAND_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;

const isControlGrantScope = (value: unknown): value is ControlGrantScope =>
  value === "one_turn" || value === "fifteen_minutes" || value === "session";

const toControlGrant = (row: ControlGrantRow): ControlGrant => ({
  seq: row.seq,
  revSeq: row.rev_seq,
  id: row.id,
  chatId: row.chat_id,
  requesterUserId: row.requester_user_id,
  scope: row.scope,
  status: row.status,
  reason: row.reason ?? null,
  createdAt: row.created_at,
  updatedAt: row.updated_at,
  decidedAt: row.decided_at ?? null,
  decidedByUserId: row.decided_by_user_id ?? null,
  decisionNote: row.decision_note ?? null,
  expiresAt: row.expires_at ?? null,
  maxTurns: row.max_turns ?? null,
  usedTurns: row.used_turns ?? 0,
  consumedCommandId: row.consumed_command_id ?? null,
  revokedAt: row.revoked_at ?? null,
  revokedByUserId: row.revoked_by_user_id ?? null,
  expireReason: row.expire_reason ?? null
});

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

interface ChatVisitRow {
  chat_id: string;
  user_id: string;
  last_visited_at: number;
  last_message_id: string | null;
  last_comment_seq: number;
  last_reaction_seq: number;
  updated_at: number;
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

const shareOwnerDrivenReason = (
  row: Pick<ShareRow, "owner_driven_reason" | "host_kind">
): OwnerDrivenReason | null =>
  row.host_kind !== "org_cloud" && isOwnerDrivenReason(row.owner_driven_reason)
    ? row.owner_driven_reason
    : null;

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
  archived: (row.archived ?? 0) !== 0,
  aclVersion: row.acl_version,
  updatedAt: row.updated_at,
  role,
  members: [...members],
  supportsControlGrants: (row.supports_control_grants ?? 0) !== 0,
  ownerDrivenReason: shareOwnerDrivenReason(row)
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

const toChatVisit = (row: ChatVisitRow): ChatVisitCursor => ({
  chatId: row.chat_id,
  userId: row.user_id,
  lastVisitedAt: row.last_visited_at,
  lastMessageId: row.last_message_id,
  lastCommentSeq: row.last_comment_seq,
  lastReactionSeq: row.last_reaction_seq,
  updatedAt: row.updated_at
});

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
  private readonly promoting = new Map<
    string,
    {
      readonly key: string;
      readonly promise: Promise<{ readonly status: number; readonly body: Record<string, unknown> } | undefined>;
    }
  >();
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
        archived INTEGER NOT NULL DEFAULT 0,
        acl_version INTEGER NOT NULL DEFAULT 1,
        updated_at INTEGER NOT NULL,
        deleted_at INTEGER,
        supports_control_grants INTEGER NOT NULL DEFAULT 0,
        owner_driven_reason TEXT
      )`
    );
    try {
      ctx.storage.sql.exec("ALTER TABLE shares ADD COLUMN archived INTEGER NOT NULL DEFAULT 0");
    } catch {
    }
    try {
      ctx.storage.sql.exec(
        "ALTER TABLE shares ADD COLUMN supports_control_grants INTEGER NOT NULL DEFAULT 0"
      );
    } catch {
    }
    try {
      ctx.storage.sql.exec("ALTER TABLE shares ADD COLUMN owner_driven_reason TEXT");
    } catch {
    }
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS control_grants (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        rev_seq INTEGER NOT NULL,
        id TEXT NOT NULL UNIQUE,
        chat_id TEXT NOT NULL,
        requester_user_id TEXT NOT NULL,
        scope TEXT NOT NULL,
        status TEXT NOT NULL,
        reason TEXT,
        client_request_id TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        decided_at INTEGER,
        decided_by_user_id TEXT,
        decision_note TEXT,
        expires_at INTEGER,
        max_turns INTEGER,
        used_turns INTEGER NOT NULL DEFAULT 0,
        consumed_command_id TEXT,
        revoked_at INTEGER,
        revoked_by_user_id TEXT,
        expire_reason TEXT,
        host_device_id TEXT,
        host_kind TEXT
      )`
    );
    try {
      ctx.storage.sql.exec("ALTER TABLE control_grants ADD COLUMN host_device_id TEXT");
    } catch {
    }
    try {
      ctx.storage.sql.exec("ALTER TABLE control_grants ADD COLUMN host_kind TEXT");
    } catch {
    }
    ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS idx_control_grants_chat_rev ON control_grants (chat_id, rev_seq)"
    );
    ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS idx_control_grants_chat_requester ON control_grants (chat_id, requester_user_id, status)"
    );
    ctx.storage.sql.exec(
      "CREATE UNIQUE INDEX IF NOT EXISTS idx_control_grants_client_req ON control_grants (chat_id, requester_user_id, client_request_id) WHERE client_request_id IS NOT NULL"
    );
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS control_command_consumptions (
        chat_id TEXT NOT NULL,
        command_id TEXT NOT NULL,
        user_id TEXT NOT NULL,
        grant_id TEXT,
        grant_scope TEXT,
        command_kind TEXT,
        reserved_at INTEGER NOT NULL,
        dispatched_at INTEGER,
        PRIMARY KEY (chat_id, command_id)
      )`
    );
    try {
      ctx.storage.sql.exec("ALTER TABLE control_command_consumptions ADD COLUMN command_kind TEXT");
    } catch {
    }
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
      `CREATE TABLE IF NOT EXISTS share_subagents (
        root_chat_id TEXT NOT NULL,
        child_chat_id TEXT NOT NULL,
        seen_at INTEGER NOT NULL,
        PRIMARY KEY (root_chat_id, child_chat_id)
      )`
    );
    ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS share_subagents_child ON share_subagents (child_chat_id)");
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
      "CREATE INDEX IF NOT EXISTS org_notifications_recipient_cursor ON org_notifications (recipient_user_id, created_at DESC, id DESC)"
    );
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS org_chat_visits (
        chat_id TEXT NOT NULL,
        user_id TEXT NOT NULL,
        last_visited_at INTEGER NOT NULL,
        last_message_id TEXT,
        last_comment_seq INTEGER NOT NULL DEFAULT 0,
        last_reaction_seq INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (chat_id, user_id)
      )`
    );
    ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS org_chat_visits_user ON org_chat_visits (user_id, updated_at DESC)"
    );
    ctx.storage.sql.exec(
      `CREATE TABLE IF NOT EXISTS org_pending_decisions (
        chat_id TEXT NOT NULL,
        decision_id TEXT NOT NULL,
        decision_kind TEXT NOT NULL,
        resolved_at INTEGER,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (chat_id, decision_id)
      )`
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

  private resolveLiveShareForChat(
    chatId: string,
    cache?: Map<string, { share: ShareRow; members: ShareMemberRecord[] } | null>
  ): { share: ShareRow; members: ShareMemberRecord[] } | null {
    if (cache?.has(chatId)) return cache.get(chatId) ?? null;
    const gated = chatId.split("--sub--", 1)[0] || chatId;
    let rootChatId: string | null = null;
    const direct = this.readShareRow(chatId) ?? (gated !== chatId ? this.readShareRow(gated) : undefined);
    if (direct) {
      if (direct.deleted_at !== null) {
        cache?.set(chatId, null);
        return null;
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
      cache?.set(chatId, null);
      return null;
    }
    const share = this.readShareRow(rootChatId);
    if (!share || share.deleted_at !== null) {
      cache?.set(chatId, null);
      return null;
    }
    const entry = { share, members: this.readShareMembers(share.chat_id) };
    cache?.set(chatId, entry);
    return entry;
  }

  private canReadNotificationRowWithShare(
    userId: string,
    row: NotificationRow,
    share: ShareRow | null,
    members: readonly ShareMemberRecord[]
  ): boolean {
    if (this.checkPurged() || this.isRevoked(userId)) return false;
    if (row.recipient_user_id !== userId) return false;
    if (row.chat_id === null) return true;
    if (!share || share.deleted_at !== null) return false;
    const role = this.resolveRoleForShareRow(share, members, userId);
    if (role === null) return false;
    if (row.kind === "review_request") {
      return role === "owner" || role === "driver";
    }
    if (row.kind === "pending_decision") {
      if (share.frozen !== 0) return false;
      let decisionKind = "approval";
      try {
        const parsed = JSON.parse(row.payload_json) as Record<string, unknown>;
        if (parsed && typeof parsed.decisionKind === "string") {
          decisionKind = parsed.decisionKind;
        }
      } catch {
      }
      if (
        decisionKind === "control_request" ||
        (decisionKind === "approval" && (share.host_kind === "local" || share.owner_only_approvals !== 0))
      ) {
        return role === "owner";
      }
      return role === "owner" || role === "driver";
    }
    return true;
  }

  private canReadNotificationRow(
    userId: string,
    row: NotificationRow,
    cache?: Map<string, { share: ShareRow; members: ShareMemberRecord[] } | null>
  ): boolean {
    if (row.chat_id === null) {
      return this.canReadNotificationRowWithShare(userId, row, null, []);
    }
    const live = this.resolveLiveShareForChat(row.chat_id, cache);
    return this.canReadNotificationRowWithShare(userId, row, live?.share ?? null, live?.members ?? []);
  }

  private countUnreadNotifications(userId: string): number {
    if (this.checkPurged() || this.isRevoked(userId)) return 0;
    const shareCache = new Map<string, { share: ShareRow; members: ShareMemberRecord[] } | null>();
    let count = 0;
    let cursorCreatedAt: number | null = null;
    let cursorId: string | null = null;
    const BATCH = 200;
    while (true) {
      const rows = (
        cursorCreatedAt === null
          ? this.ctx.storage.sql
              .exec(
                "SELECT * FROM org_notifications WHERE recipient_user_id = ? AND read_at IS NULL ORDER BY created_at DESC, id DESC LIMIT ?",
                userId,
                BATCH
              )
              .toArray()
          : this.ctx.storage.sql
              .exec(
                `SELECT * FROM org_notifications
                 WHERE recipient_user_id = ? AND read_at IS NULL
                   AND (created_at < ? OR (created_at = ? AND id < ?))
                 ORDER BY created_at DESC, id DESC LIMIT ?`,
                userId,
                cursorCreatedAt,
                cursorCreatedAt,
                cursorId,
                BATCH
              )
              .toArray()
      ) as unknown as NotificationRow[];
      if (rows.length === 0) break;
      for (const row of rows) {
        if (this.canReadNotificationRow(userId, row, shareCache)) count += 1;
      }
      if (rows.length < BATCH) break;
      const last = rows[rows.length - 1]!;
      cursorCreatedAt = last.created_at;
      cursorId = last.id;
    }
    return count;
  }

  private listUnreadNotifications(userId: string, limit = 50): OrgNotification[] {
    if (this.checkPurged() || this.isRevoked(userId)) return [];
    const page = this.listNotificationsPage(userId, { limit, unreadOnly: true });
    return [...page.notifications].reverse();
  }

  private listNotificationsPage(
    userId: string,
    opts: {
      readonly limit: number;
      readonly beforeCreatedAt?: number;
      readonly beforeId?: string;
      readonly unreadOnly?: boolean;
      readonly kinds?: ReadonlySet<string>;
    }
  ): {
    readonly notifications: OrgNotification[];
    readonly hasMore: boolean;
    readonly nextCursor: NotificationCursor | null;
  } {
    if (this.checkPurged() || this.isRevoked(userId)) {
      return { notifications: [], hasMore: false, nextCursor: null };
    }
    const shareCache = new Map<string, { share: ShareRow; members: ShareMemberRecord[] } | null>();
    const collected: OrgNotification[] = [];
    let cursorCreatedAt = opts.beforeCreatedAt;
    let cursorId = opts.beforeId;
    const target = opts.limit + 1;
    const batchSize = Math.max(opts.limit * 2, 100);
    while (collected.length < target) {
      const unreadSql = opts.unreadOnly ? "AND read_at IS NULL" : "";
      const rows = (
        cursorCreatedAt !== undefined && cursorId !== undefined
          ? this.ctx.storage.sql
              .exec(
                `SELECT * FROM org_notifications
                 WHERE recipient_user_id = ? ${unreadSql}
                   AND (created_at < ? OR (created_at = ? AND id < ?))
                 ORDER BY created_at DESC, id DESC LIMIT ?`,
                userId,
                cursorCreatedAt,
                cursorCreatedAt,
                cursorId,
                batchSize
              )
              .toArray()
          : cursorCreatedAt !== undefined
            ? this.ctx.storage.sql
                .exec(
                  `SELECT * FROM org_notifications
                   WHERE recipient_user_id = ? ${unreadSql} AND created_at < ?
                   ORDER BY created_at DESC, id DESC LIMIT ?`,
                  userId,
                  cursorCreatedAt,
                  batchSize
                )
                .toArray()
            : this.ctx.storage.sql
                .exec(
                  `SELECT * FROM org_notifications
                   WHERE recipient_user_id = ? ${unreadSql}
                   ORDER BY created_at DESC, id DESC LIMIT ?`,
                  userId,
                  batchSize
                )
                .toArray()
      ) as unknown as NotificationRow[];
      if (rows.length === 0) break;
      for (const row of rows) {
        if (opts.kinds && opts.kinds.size > 0 && !opts.kinds.has(row.kind)) continue;
        if (!this.canReadNotificationRow(userId, row, shareCache)) continue;
        collected.push(toNotification(row));
        if (collected.length >= target) break;
      }
      if (rows.length < batchSize) break;
      const last = rows[rows.length - 1]!;
      cursorCreatedAt = last.created_at;
      cursorId = last.id;
    }
    const hasMore = collected.length > opts.limit;
    const notifications = hasMore ? collected.slice(0, opts.limit) : collected;
    const lastVisible = notifications[notifications.length - 1];
    const nextCursor: NotificationCursor | null =
      hasMore && lastVisible
        ? { beforeCreatedAt: lastVisible.createdAt, beforeId: lastVisible.id }
        : null;
    return { notifications, hasMore, nextCursor };
  }

  private listVisitsForUser(userId: string): ChatVisitCursor[] {
    if (this.checkPurged() || this.isRevoked(userId)) return [];
    const rows = this.ctx.storage.sql
      .exec("SELECT * FROM org_chat_visits WHERE user_id = ? ORDER BY updated_at DESC", userId)
      .toArray() as unknown as ChatVisitRow[];
    const shareCache = new Map<string, { share: ShareRow; members: ShareMemberRecord[] } | null>();
    const out: ChatVisitCursor[] = [];
    for (const row of rows) {
      const live = this.resolveLiveShareForChat(row.chat_id, shareCache);
      if (!live) continue;
      if (this.resolveRoleForShareRow(live.share, live.members, userId) === null) continue;
      out.push(toChatVisit(row));
    }
    return out;
  }

  private purgeInaccessibleDataForChat(
    rootChatId: string,
    share: ShareRow | null,
    members: readonly ShareMemberRecord[]
  ): Set<string> {
    const affectedUsers = new Set<string>();
    const targetChats = [rootChatId, ...this.listFanoutChildIdsForRoot(rootChatId)];
    for (const cid of targetChats) {
      const noteRows = this.ctx.storage.sql
        .exec("SELECT * FROM org_notifications WHERE chat_id = ?", cid)
        .toArray() as unknown as NotificationRow[];
      for (const row of noteRows) {
        if (!this.canReadNotificationRowWithShare(row.recipient_user_id, row, share, members)) {
          this.ctx.storage.sql.exec("DELETE FROM org_notifications WHERE id = ?", row.id);
          affectedUsers.add(row.recipient_user_id);
        }
      }
      const visitRows = this.ctx.storage.sql
        .exec("SELECT user_id FROM org_chat_visits WHERE chat_id = ?", cid)
        .toArray() as Array<{ user_id: string }>;
      for (const vr of visitRows) {
        const keep =
          share !== null &&
          share.deleted_at === null &&
          this.resolveRoleForShareRow(share, members, vr.user_id) !== null;
        if (!keep) {
          this.ctx.storage.sql.exec(
            "DELETE FROM org_chat_visits WHERE chat_id = ? AND user_id = ?",
            cid,
            vr.user_id
          );
          affectedUsers.add(vr.user_id);
        }
      }
    }
    return affectedUsers;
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
          if (parsed === null || (typeof parsed === "number" && Number.isSafeInteger(parsed) && parsed >= 0)) {
            out.orgCloudMemberMonthlyCreditCap = parsed === 0 ? 0 : parsed;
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
    userId: string,
    allowWholeOrgShare = this.readPolicies().allowWholeOrgShare
  ): ShareRole | null {
    if (share.deleted_at !== null || this.isRevoked(userId)) return null;
    if (share.owner_user_id === userId) return "owner";
    const member = members.find((m) => m.userId === userId);
    if (member) return member.role;
    if (!allowWholeOrgShare || share.org_role === "none") return null;
    return share.org_role;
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
    if (!share || share.deleted_at !== null) return false;
    const allowWholeOrg = this.readPolicies().allowWholeOrgShare;
    if ((allowWholeOrg && share.org_role === "driver") || this.readShareMembers(chatId).some((m) => m.role === "driver")) {
      return true;
    }
    return this.hasActiveControlGrants(chatId);
  }

  private nextControlGrantRevSeq(): number {
    const metaVal = Number(this.getMeta("control_grants_rev_seq") ?? "0");
    const row = this.ctx.storage.sql
      .exec("SELECT COALESCE(MAX(rev_seq), 0) AS max_rev FROM control_grants")
      .toArray()[0] as { max_rev: number } | undefined;
    const base = Math.max(Number.isFinite(metaVal) ? metaVal : 0, row?.max_rev ?? 0);
    const next = base + 1;
    this.setMeta("control_grants_rev_seq", String(next));
    return next;
  }

  private readControlGrantRow(grantId: string): ControlGrantRow | undefined {
    return this.ctx.storage.sql
      .exec("SELECT * FROM control_grants WHERE id = ?", grantId)
      .toArray()[0] as unknown as ControlGrantRow | undefined;
  }

  private grantMatchesShareHost(
    grant: Pick<ControlGrantRow, "host_device_id" | "host_kind">,
    share: Pick<ShareRow, "host_device_id" | "host_kind">
  ): boolean {
    if (grant.host_device_id && grant.host_device_id !== share.host_device_id) {
      return false;
    }
    if (grant.host_kind && grant.host_kind !== share.host_kind) {
      return false;
    }
    return true;
  }

  private readActiveControlGrantForUser(
    chatId: string,
    userId: string,
    now = Date.now(),
    shareHost?: Pick<ShareRow, "host_device_id" | "host_kind">
  ): ControlGrant | null {
    const share = shareHost ?? this.readShareRow(chatId);
    const rows = this.ctx.storage.sql
      .exec(
        `SELECT * FROM control_grants
         WHERE chat_id = ? AND requester_user_id = ? AND status = 'approved'
           AND (expires_at IS NULL OR expires_at > ?)
           AND (max_turns IS NULL OR used_turns < max_turns)
         ORDER BY rev_seq DESC LIMIT 4`,
        chatId,
        userId,
        now
      )
      .toArray() as unknown as ControlGrantRow[];
    for (const row of rows) {
      if (share && !this.grantMatchesShareHost(row, share)) continue;
      return toControlGrant(row);
    }
    return null;
  }

  private async revokeExpiredControlGrantPeers(
    share: Pick<ShareRow, "chat_id" | "root_chat_id" | "owner_user_id" | "host_device_id" | "org_role" | "deleted_at">,
    orgId: string,
    grants: readonly ControlGrant[],
    reason = "control_grant_expired"
  ): Promise<void> {
    if (!share.host_device_id || grants.length === 0) return;
    const members = this.readShareMembers(share.chat_id);
    const targets: Array<{
      readonly deviceId: string;
      readonly ownerUserId: string;
      readonly body: {
        readonly userId: string;
        readonly chatId: string;
        readonly grantId: string;
        readonly onlyTemporary: boolean;
        readonly reason: string;
      };
    }> = [];
    for (const g of grants) {
      if (g.status !== "expired" && g.status !== "revoked") continue;
      const baseRole = this.resolveRoleForShareRow(share as ShareRow, members, g.requesterUserId);
      if (baseRole === "owner" || baseRole === "driver") continue;
      targets.push({
        deviceId: share.host_device_id,
        ownerUserId: share.owner_user_id,
        body: {
          userId: g.requesterUserId,
          chatId: share.root_chat_id,
          grantId: g.id,
          onlyTemporary: true,
          reason
        }
      });
    }
    if (targets.length > 0) {
      await this.revokePeerSockets(targets, orgId);
    }
  }

  private hasActiveControlGrants(chatId: string, now = Date.now()): boolean {
    const row = this.ctx.storage.sql
      .exec(
        `SELECT 1 AS hit FROM control_grants
         WHERE chat_id = ? AND status = 'approved'
           AND (expires_at IS NULL OR expires_at > ?)
           AND (max_turns IS NULL OR used_turns < max_turns)
         LIMIT 1`,
        chatId,
        now
      )
      .toArray()[0];
    return Boolean(row);
  }

  private expireElapsedControlGrantsInTx(
    chatId: string | undefined,
    now: number
  ): ControlGrant[] {
    const rows = (
      chatId
        ? this.ctx.storage.sql
            .exec(
              `SELECT * FROM control_grants
               WHERE chat_id = ? AND status = 'approved'
                 AND expires_at IS NOT NULL AND expires_at <= ?
               ORDER BY seq ASC`,
              chatId,
              now
            )
            .toArray()
        : this.ctx.storage.sql
            .exec(
              `SELECT * FROM control_grants
               WHERE status = 'approved'
                 AND expires_at IS NOT NULL AND expires_at <= ?
               ORDER BY seq ASC`,
              now
            )
            .toArray()
    ) as unknown as ControlGrantRow[];
    const updated: ControlGrant[] = [];
    for (const row of rows) {
      const nextRev = this.nextControlGrantRevSeq();
      this.ctx.storage.sql.exec(
        `UPDATE control_grants
         SET status = 'expired', expire_reason = 'time_elapsed', updated_at = ?, rev_seq = ?
         WHERE id = ?`,
        now,
        nextRev,
        row.id
      );
      const fresh = this.readControlGrantRow(row.id);
      if (fresh) updated.push(toControlGrant(fresh));
    }
    return updated;
  }

  private terminateControlGrantsInTx(opts: {
    readonly chatId?: string;
    readonly userId?: string;
    readonly excludeUserIds?: readonly string[];
    readonly status: "revoked" | "expired";
    readonly reason: ControlGrantExpireReason;
    readonly actorUserId?: string | null;
    readonly now: number;
  }): { updated: ControlGrant[]; clearedUsers: Set<string> } {
    const clauses: string[] = ["status IN ('pending', 'approved')"];
    const params: unknown[] = [];
    if (opts.chatId) {
      clauses.push("chat_id = ?");
      params.push(opts.chatId);
    }
    if (opts.userId) {
      clauses.push("requester_user_id = ?");
      params.push(opts.userId);
    }
    const rows = this.ctx.storage.sql
      .exec(`SELECT * FROM control_grants WHERE ${clauses.join(" AND ")} ORDER BY seq ASC`, ...params)
      .toArray() as unknown as ControlGrantRow[];
    const excluded = new Set(opts.excludeUserIds ?? []);
    const updated: ControlGrant[] = [];
    const clearedUsers = new Set<string>();
    for (const row of rows) {
      if (excluded.has(row.requester_user_id)) continue;
      const nextRev = this.nextControlGrantRevSeq();
      const revokedAt = opts.status === "revoked" ? opts.now : row.revoked_at;
      const revokedBy = opts.status === "revoked" ? (opts.actorUserId ?? null) : row.revoked_by_user_id;
      this.ctx.storage.sql.exec(
        `UPDATE control_grants
         SET status = ?, expire_reason = ?, updated_at = ?, rev_seq = ?, revoked_at = ?, revoked_by_user_id = ?
         WHERE id = ?`,
        opts.status,
        opts.reason,
        opts.now,
        nextRev,
        revokedAt,
        revokedBy,
        row.id
      );
      if (row.status === "pending") {
        this.ctx.storage.sql.exec(
          `INSERT INTO org_pending_decisions (chat_id, decision_id, decision_kind, resolved_at, updated_at)
           VALUES (?, ?, 'control_request', ?, ?)
           ON CONFLICT (chat_id, decision_id) DO UPDATE SET
             resolved_at = COALESCE(resolved_at, excluded.resolved_at),
             updated_at = excluded.updated_at`,
          row.chat_id,
          row.id,
          opts.now,
          opts.now
        );
        const notes = this.ctx.storage.sql
          .exec(
            `SELECT id, recipient_user_id, payload_json FROM org_notifications
             WHERE chat_id = ? AND kind = 'pending_decision'`,
            row.chat_id
          )
          .toArray() as Array<{ id: string; recipient_user_id: string; payload_json: string }>;
        for (const n of notes) {
          try {
            const p = JSON.parse(n.payload_json) as Record<string, unknown>;
            if (p.decisionId === row.id) {
              this.ctx.storage.sql.exec("DELETE FROM org_notifications WHERE id = ?", n.id);
              clearedUsers.add(n.recipient_user_id);
            }
          } catch {
          }
        }
      }
      const fresh = this.readControlGrantRow(row.id);
      if (fresh) updated.push(toControlGrant(fresh));
    }
    return { updated, clearedUsers };
  }

  private async pushControlGrantSync(
    chatId: string,
    orgId: string,
    ownerUserId: string,
    grants: readonly ControlGrant[],
    extraTargets: readonly string[] = []
  ): Promise<void> {
    if (!this.env.CHAT_ROOMS || grants.length === 0) return;
    const now = Date.now();
    const activeByUser: Record<string, ControlGrant | null> = {};
    for (const g of grants) {
      activeByUser[g.requesterUserId] = this.readActiveControlGrantForUser(chatId, g.requesterUserId, now);
    }
    const targets = [...new Set([chatId, ...this.listFanoutChildIdsForRoot(chatId), ...extraTargets])];
    await Promise.allSettled(
      targets.map(async (targetChatId) => {
        const stub = this.env.CHAT_ROOMS.get(this.env.CHAT_ROOMS.idFromName(`chat2/${targetChatId}`));
        const payload: ControlGrantSyncPayload = {
          chatId: targetChatId,
          orgId,
          ownerUserId,
          grants,
          activeByUser
        };
        const res = await stub.fetch("https://chat/control-grant-sync", {
          method: "POST",
          headers: {
            [AUTH_USER_HEADER]: ownerUserId,
            ...(orgId ? { [AUTH_ORG_HEADER]: orgId } : {}),
            "content-type": "application/json"
          },
          body: JSON.stringify(payload)
        });
        await res.arrayBuffer().catch(() => {});
      })
    );
  }

  private resolveRootShareForChat(chatId: string): ShareRow | undefined {
    const gated = chatId.split("--sub--", 1)[0] || chatId;
    const direct = this.readShareRow(chatId) ?? (gated !== chatId ? this.readShareRow(gated) : undefined);
    if (direct) {
      return direct.deleted_at === null ? direct : undefined;
    }
    const childCheck = this.resolveRootFromChildren(chatId);
    const resolved =
      childCheck.root ??
      (!childCheck.cycle && gated !== chatId ? this.resolveRootFromChildren(gated).root : null);
    if (!resolved) return undefined;
    const share = this.readShareRow(resolved);
    return share && share.deleted_at === null ? share : undefined;
  }

  private async prepareDriver(
    share: ShareRow, orgId: string, hostKind: HostKind, deviceId: string, confirmed: boolean
  ): Promise<Response | undefined> {
    const { chat_id: chatId, owner_user_id: userId } = share;
    if (hostKind === "local" && (!confirmed || !this.readPolicies().allowLocalHostDrivers)) {
      return json({ error: "policy_denied", message: "Local Driver access requires owner confirmation and organization permission." }, 403);
    }
    const key = `${orgId}:${hostKind}:${deviceId}:${share.acl_version}`;
    const existing = this.promoting.get(chatId);
    if (existing) {
      if (existing.key !== key) return json({ error: "conflict" }, 409);
      const err = await existing.promise;
      return err ? json(err.body, err.status) : undefined;
    }
    type PrepErr = { readonly status: number; readonly body: Record<string, unknown> } | undefined;
    const entry: { readonly key: string; promise: Promise<PrepErr> } = {
      key,
      promise: Promise.resolve(undefined)
    };
    const promise: Promise<PrepErr> = (async (): Promise<PrepErr> => {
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
          return { status: 409, body: { error: "host_mismatch", message: "Refresh the thread before granting Driver access." } };
        }
        if (actual) {
          const account = orgDevice ? orgAccount : personalAccount;
          const result = await account!.setSessionReach({ orgId, userId }, chatId, "isolated");
          if (!result.ok || result.value.deviceId !== actual || result.value.reach !== "isolated") {
            return { status: 503, body: { error: "isolation_failed", message: "Could not isolate this Cloud thread. Try again." } };
          }
        }
        if (this.readShareRow(chatId)?.acl_version !== share.acl_version || this.isRevoked(userId)) {
          return { status: 409, body: { error: "conflict" } };
        }
        if (hostKind === "local" && !this.readPolicies().allowLocalHostDrivers) {
          return { status: 403, body: { error: "policy_denied" } };
        }
        if (actual) this.isolated.set(chatId, actual);
        return undefined;
      } catch {
        return { status: 503, body: { error: "unavailable" } };
      } finally {
        if (this.promoting.get(chatId) === entry) {
          this.promoting.delete(chatId);
        }
      }
    })();
    entry.promise = promise;
    this.promoting.set(chatId, entry);
    const err = await promise;
    return err ? json(err.body, err.status) : undefined;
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

  private async directoryMembership(
    orgId: string,
    userId: string
  ): Promise<{ readonly ok: true; readonly status: OrgMembershipStatus | undefined } | { readonly ok: false }> {
    if (!orgId || !this.env.USER_DIRECTORY) return { ok: true, status: undefined };
    try {
      const status = await callUserDirectory(this.env, (d) => d.orgMembershipStatus(orgId, userId), {
        safeToRetry: true
      });
      return { ok: true, status };
    } catch {
      return { ok: false };
    }
  }

  private async resolveIsAdmin(
    orgId: string,
    userId: string,
    hinted?: boolean
  ): Promise<{ active: boolean; isAdmin: boolean; deletedOrg: boolean; unrecorded?: boolean }> {
    if (hinted !== undefined) {
      return { active: true, isAdmin: hinted, deletedOrg: false };
    }
    const res = await this.directoryMembership(orgId, userId);
    if (!res.ok) return { active: false, isAdmin: false, deletedOrg: false };
    const status = res.status;
    if (!status) return { active: false, isAdmin: false, deletedOrg: false };
    if (status.orgDeleted) return { active: false, isAdmin: false, deletedOrg: true };
    if (status.anyMembersRecorded) {
      const active = !status.memberDeleted && status.memberStatus === "active";
      return { active, isAdmin: active && status.memberRole === "admin", deletedOrg: false };
    }
    const devUnrecorded = this.env.AUTH_MODE === "dev" && !userId.startsWith("cid_");
    return { active: false, isAdmin: false, deletedOrg: false, ...(devUnrecorded ? { unrecorded: true } : {}) };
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

  private listSubagentIdsForRoot(rootChatId: string): string[] {
    return this.ctx.storage.sql
      .exec("SELECT child_chat_id FROM share_subagents WHERE root_chat_id = ?", rootChatId)
      .toArray()
      .map((r) => r.child_chat_id as string);
  }

  private listSubagentIdsForRoots(rootChatIds: readonly string[]): string[] {
    const out = new Set<string>();
    for (const rootId of new Set(rootChatIds)) {
      for (const sid of this.listSubagentIdsForRoot(rootId)) {
        out.add(sid);
      }
    }
    return [...out];
  }

  private listSubagentIdsForParents(
    rootChatIds: readonly string[],
    parentChatIds: readonly string[]
  ): string[] {
    const parentSet = new Set(parentChatIds);
    if (parentSet.size === 0) return [];
    const out = new Set<string>();
    for (const rootId of new Set(rootChatIds)) {
      for (const sid of this.listSubagentIdsForRoot(rootId)) {
        const parent = sid.split("--sub--", 1)[0] || sid;
        if (parentSet.has(parent)) out.add(sid);
      }
    }
    return [...out];
  }

  private listFanoutChildIdsForRoot(rootChatId: string): string[] {
    return [...new Set([...this.listChildIdsForRoot(rootChatId), ...this.listSubagentIdsForRoot(rootChatId)])];
  }

  private recordShareSubagent(rootChatId: string, subChatId: string, now: number): void {
    if (!rootChatId || !subChatId || subChatId === rootChatId || !ID_RE.test(subChatId)) return;
    this.ctx.storage.sql.exec(
      `INSERT INTO share_subagents (root_chat_id, child_chat_id, seen_at)
       VALUES (?, ?, ?)
       ON CONFLICT (root_chat_id, child_chat_id) DO UPDATE SET seen_at = excluded.seen_at`,
      rootChatId,
      subChatId,
      now
    );
  }

  private snapshotSocketRoles(
    share: ShareRow | undefined,
    members: readonly ShareMemberRecord[],
    allowWholeOrgShare?: boolean
  ): Map<string, ShareRole | null> {
    const roles = new Map<string, ShareRole | null>();
    if (!share || share.deleted_at !== null) return roles;
    for (const ws of this.ctx.getWebSockets()) {
      const state = ws.deserializeAttachment() as OrgSocketState | null;
      if (!state || roles.has(state.userId)) continue;
      roles.set(state.userId, this.resolveRoleForShareRow(share, members, state.userId, allowWholeOrgShare));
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
    const unreadCount = this.countUnreadNotifications(notification.recipientUserId);
    const encoded = JSON.stringify({ type: "notification", notification, unreadCount });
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

  private sendNotificationsSyncToUser(
    userId: string,
    payload: {
      readonly unreadCount: number;
      readonly readIds?: readonly string[];
      readonly readAll?: boolean;
      readonly readAt?: number;
      readonly clearedChatId?: string;
      readonly clearedIds?: readonly string[];
      readonly chatId?: string;
      readonly kind?: string;
      readonly upToCreatedAt?: number;
    }
  ): void {
    const encoded = JSON.stringify({ type: "notifications_sync", ...payload });
    for (const ws of this.ctx.getWebSockets()) {
      if (ws.readyState !== WebSocket.OPEN) continue;
      const state = ws.deserializeAttachment() as OrgSocketState | null;
      if (!state || state.userId !== userId) continue;
      try {
        ws.send(encoded);
      } catch {
      }
    }
  }

  private sendVisitUpdateToUser(userId: string, visit: ChatVisitCursor): void {
    const encoded = JSON.stringify({ type: "visit_update", visit });
    for (const ws of this.ctx.getWebSockets()) {
      if (ws.readyState !== WebSocket.OPEN) continue;
      const state = ws.deserializeAttachment() as OrgSocketState | null;
      if (!state || state.userId !== userId) continue;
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
      if (
        note.kind !== "share_invited" &&
        note.kind !== "mention" &&
        note.kind !== "review_request" &&
        note.kind !== "pending_decision"
      ) {
        continue;
      }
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
    afterMembers: readonly ShareMemberRecord[],
    removeMeta?: {
      readonly reason?: "chat_deleted" | "unshared";
      readonly childChatIds?: readonly string[];
    }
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
              ...(afterShare ? { aclVersion: afterShare.acl_version } : {}),
              ...(removeMeta?.reason ? { reason: removeMeta.reason } : {}),
              ...(removeMeta?.childChatIds ? { childChatIds: [...removeMeta.childChatIds] } : {})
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
        readonly grantId?: string;
        readonly excludeGrantId?: string;
        readonly onlyTemporary?: boolean;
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

  private async purgeChatRooms(
    targets: ReadonlyArray<{ readonly chatId: string; readonly ownerUserId: string }>,
    orgId: string,
    reason = "chat_deleted"
  ): Promise<void> {
    if (!this.env.CHAT_ROOMS || targets.length === 0) return;
    const seen = new Set<string>();
    const unique: Array<{ readonly chatId: string; readonly ownerUserId: string }> = [];
    for (const t of targets) {
      if (seen.has(t.chatId)) continue;
      seen.add(t.chatId);
      unique.push(t);
    }
    await Promise.allSettled(
      unique.map(async ({ chatId: targetChatId, ownerUserId }) => {
        const stub = this.env.CHAT_ROOMS.get(this.env.CHAT_ROOMS.idFromName(`chat2/${targetChatId}`));
        const res = await stub.fetch(
          `https://chat${PURGE_PATH}?chatId=${encodeURIComponent(targetChatId)}`,
          {
            method: "POST",
            headers: {
              [AUTH_USER_HEADER]: ownerUserId,
              ...(orgId ? { [AUTH_ORG_HEADER]: orgId } : {}),
              "content-type": "application/json"
            },
            body: JSON.stringify({ ownerUserId, reason })
          }
        );
        await res.arrayBuffer().catch(() => {});
      })
    );
  }

  private syncPayloadForShare(
    share: ShareRow,
    members: readonly ShareMemberRecord[],
    revokedUserId?: string,
    deleteReason?: string
  ): Omit<AclSyncPayload, "chatId" | "orgId"> {
    const effectiveOrgRole: OrgShareRole = this.readPolicies().allowWholeOrgShare ? share.org_role : "none";
    return {
      rootChatId: share.root_chat_id,
      ownerUserId: share.owner_user_id,
      hostDeviceId: share.host_device_id,
      hostKind: share.host_kind,
      orgRole: effectiveOrgRole,
      frozen: share.frozen !== 0,
      archived: (share.archived ?? 0) !== 0,
      aclVersion: share.acl_version,
      deleted: share.deleted_at !== null,
      ...(deleteReason ? { deleteReason } : {}),
      members: members.map((m) => ({ userId: m.userId, role: m.role })),
      ...(revokedUserId ? { revokedUserId } : {}),
      revokedUserIds: this.listRevokedUserIds(),
      supportsControlGrants: (share.supports_control_grants ?? 0) !== 0,
      ownerDrivenReason: shareOwnerDrivenReason(share)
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
    const members = this.readShareMembers(share.chat_id);
    const devUnrecordedAllowed =
      membership.unrecorded === true &&
      (share.owner_user_id === userId || members.some((m) => m.userId === userId));
    if (revokedInRoom || (!membership.active && !devUnrecordedAllowed)) {
      return { shareExists: true, revoked: revokedInRoom, access: null };
    }
    const policies = this.readPolicies();
    const role = this.resolveRoleForShareRow(share, members, userId, policies.allowWholeOrgShare);
    if (role === null) {
      return { shareExists: true, revoked: false, access: null };
    }
    const now = Date.now();
    const expiredGrants = this.ctx.storage.transactionSync(() =>
      this.expireElapsedControlGrantsInTx(share.chat_id, now)
    );
    if (expiredGrants.length > 0) {
      await this.pushControlGrantSync(share.chat_id, orgId, share.owner_user_id, expiredGrants);
      if (!this.hasDirectDrivers(share.chat_id)) this.isolated.delete(share.chat_id);
      await this.revokeExpiredControlGrantPeers(share, orgId, expiredGrants);
    }
    const supportsControlGrants = (share.supports_control_grants ?? 0) !== 0;
    const ownerDrivenReason = shareOwnerDrivenReason(share);
    const archived = (share.archived ?? 0) !== 0;
    const policyPermitsGrant =
      ownerDrivenReason === null &&
      (share.host_kind !== "local" || policies.allowLocalHostDrivers) &&
      (policies.allowWholeOrgShare || members.some((m) => m.userId === userId));
    let activeControlGrant: ControlGrant | null =
      role === "viewer" && !share.frozen && !archived && supportsControlGrants && policyPermitsGrant
        ? this.readActiveControlGrantForUser(share.chat_id, userId, now, share)
        : null;
    // Existing cloud grants must pass the same isolation check on first use.
    if (
      (role === "driver" || activeControlGrant !== null) &&
      !share.frozen &&
      !archived &&
      share.host_kind !== "local" &&
      this.isolated.get(share.chat_id) !== share.host_device_id
    ) {
      const denied = await this.prepareDriver(share, orgId, share.host_kind, share.host_device_id, false);
      if (denied) {
        if (role === "driver") return { shareExists: true, revoked: false, access: null };
        activeControlGrant = null;
      }
    }
    if (gated !== chatId && chatId !== share.chat_id) {
      const liveShare = this.readShareRow(share.chat_id);
      if (liveShare && liveShare.deleted_at === null) {
        this.recordShareSubagent(share.chat_id, chatId, now);
      }
    }
    const effectiveOrgRole: OrgShareRole = policies.allowWholeOrgShare ? share.org_role : "none";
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
        orgRole: effectiveOrgRole,
        role,
        frozen: share.frozen !== 0,
        archived,
        localTerminalOptIn: share.local_terminal_opt_in !== 0,
        localWriteOptIn: share.local_write_opt_in !== 0,
        ownerOnlyApprovals: share.owner_only_approvals !== 0,
        aclVersion: share.acl_version,
        members,
        supportsControlGrants,
        ownerDrivenReason,
        activeControlGrant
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
    if (access.frozen || (access.archived && access.role !== "owner")) return null;
    const grant = access.activeControlGrant ?? null;
    const grantedCloudDriver =
      access.role === "viewer" &&
      access.supportsControlGrants === true &&
      grant !== null &&
      grant.status === "approved" &&
      grant.scope !== "one_turn" &&
      (grant.expiresAt === null || grant.expiresAt > Date.now()) &&
      access.hostKind !== "local";
    if (access.role !== "owner" && access.role !== "driver" && !grantedCloudDriver) return null;
    if (access.role !== "owner" && access.ownerDrivenReason) return null;
    if (access.role !== "owner" && !orgFeatures(this.env, { userId, orgId: access.orgId }).driving) return null;
    if (access.hostDeviceId !== deviceId) return null;

    const policies = this.readPolicies();
    if (access.hostKind === "local" && access.role !== "owner") {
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
      role: isOwner ? "owner" : "driver",
      hostKind: access.hostKind,
      allowFileWrite: isOwner || isOrgCloud ? true : access.localWriteOptIn,
      allowTerminal: isOwner || isOrgCloud ? true : access.localTerminalOptIn,
      ownerOnlyApprovals: access.ownerOnlyApprovals,
      ...(grantedCloudDriver && grant
        ? {
            controlGrantId: grant.id,
            ...(grant.expiresAt !== null ? { expiresAt: grant.expiresAt } : {}),
            hostDeviceId: access.hostDeviceId
          }
        : {})
    };
  }

  async checkPeerControlGrantActive(input: {
    readonly chatId: string;
    readonly userId: string;
    readonly grantId: string;
    readonly hostDeviceId: string;
  }): Promise<{ readonly active: boolean; readonly reason?: string; readonly expiresAt?: number | null }> {
    if (this.checkPurged()) return { active: false, reason: "org_deleted" };
    if (!input.chatId || !input.userId || !input.grantId) {
      return { active: false, reason: "invalid_grant" };
    }
    if (this.isRevoked(input.userId)) return { active: false, reason: "membership_revoked" };
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    const membership = await this.resolveIsAdmin(orgId, input.userId);
    if (membership.deletedOrg) {
      return { active: false, reason: "membership_revoked" };
    }
    const share = this.resolveRootShareForChat(input.chatId);
    if (!share || share.deleted_at !== null) return { active: false, reason: "share_deleted" };
    const members = this.readShareMembers(share.chat_id);
    const devUnrecordedAllowed =
      membership.unrecorded === true &&
      (share.owner_user_id === input.userId || members.some((m) => m.userId === input.userId));
    if (!membership.active && !devUnrecordedAllowed) {
      return { active: false, reason: "membership_revoked" };
    }
    if (share.frozen !== 0) return { active: false, reason: "session_frozen" };
    if ((share.archived ?? 0) !== 0) return { active: false, reason: "share_archived" };
    if (share.host_kind === "local") return { active: false, reason: "policy_denied" };
    if (shareOwnerDrivenReason(share) !== null) return { active: false, reason: "policy_denied" };
    if ((share.supports_control_grants ?? 0) === 0) return { active: false, reason: "incompatible_host" };
    if (input.hostDeviceId && share.host_device_id !== input.hostDeviceId) {
      return { active: false, reason: "host_changed" };
    }
    const role = this.resolveRoleForShareRow(share, members, input.userId);
    if (role === null) return { active: false, reason: "access_revoked" };
    if (!orgFeatures(this.env, { userId: input.userId, orgId }).driving) {
      return { active: false, reason: "feature_disabled" };
    }
    const policies = this.readPolicies();
    if (!policies.allowWholeOrgShare && role !== "owner" && !members.some((m) => m.userId === input.userId)) {
      return { active: false, reason: "policy_denied" };
    }

    const now = Date.now();
    const expired = this.ctx.storage.transactionSync(() =>
      this.expireElapsedControlGrantsInTx(share.chat_id, now)
    );
    if (expired.length > 0) {
      await this.pushControlGrantSync(share.chat_id, orgId, share.owner_user_id, expired);
      if (!this.hasDirectDrivers(share.chat_id)) this.isolated.delete(share.chat_id);
    }

    const row = this.readControlGrantRow(input.grantId);
    if (!row || row.chat_id !== share.chat_id || row.requester_user_id !== input.userId) {
      return { active: false, reason: "control_grant_missing" };
    }
    if (row.status !== "approved") {
      return {
        active: false,
        reason: row.status === "revoked" ? "control_grant_revoked" : "control_grant_expired"
      };
    }
    if (row.scope === "one_turn") {
      return { active: false, reason: "control_grant_superseded" };
    }
    if (!this.grantMatchesShareHost(row, share)) {
      return { active: false, reason: "host_changed" };
    }
    if (row.expires_at !== null && row.expires_at <= now) {
      return { active: false, reason: "control_grant_expired" };
    }
    return { active: true, expiresAt: row.expires_at ?? null };
  }

  async listControlGrants(
    chatId: string,
    userId: string,
    afterSeq = 0
  ): Promise<{
    readonly ok: boolean;
    readonly status: number;
    readonly error?: string;
    readonly grants: readonly ControlGrant[];
    readonly headSeq: number;
    readonly activeGrant: ControlGrant | null;
    readonly supportsControlGrants: boolean;
    readonly ownerDrivenReason: OwnerDrivenReason | null;
  }> {
    if (this.checkPurged()) {
      return {
        ok: false,
        status: 410,
        error: "org_deleted",
        grants: [],
        headSeq: 0,
        activeGrant: null,
        supportsControlGrants: false,
        ownerDrivenReason: null
      };
    }
    const detail = await this.resolveChatAccessDetail(chatId, userId);
    if (detail.revoked) {
      return {
        ok: false,
        status: 403,
        error: "membership_revoked",
        grants: [],
        headSeq: 0,
        activeGrant: null,
        supportsControlGrants: false,
        ownerDrivenReason: null
      };
    }
    if (!detail.access) {
      return {
        ok: false,
        status: 403,
        error: "forbidden",
        grants: [],
        headSeq: 0,
        activeGrant: null,
        supportsControlGrants: false,
        ownerDrivenReason: null
      };
    }
    const rootChatId = detail.access.chatId;
    const now = Date.now();
    const expired = this.ctx.storage.transactionSync(() =>
      this.expireElapsedControlGrantsInTx(rootChatId, now)
    );
    if (expired.length > 0) {
      await this.pushControlGrantSync(rootChatId, detail.access.orgId, detail.access.ownerUserId, expired);
      if (!this.hasDirectDrivers(rootChatId)) this.isolated.delete(rootChatId);
      const shareRow = this.readShareRow(rootChatId);
      if (shareRow) {
        await this.revokeExpiredControlGrantPeers(shareRow, detail.access.orgId, expired);
      }
    }
    const cursor = Number.isInteger(afterSeq) && afterSeq > 0 ? afterSeq : 0;
    const rows = this.ctx.storage.sql
      .exec(
        "SELECT * FROM control_grants WHERE chat_id = ? AND rev_seq > ? ORDER BY seq ASC",
        rootChatId,
        cursor
      )
      .toArray() as unknown as ControlGrantRow[];
    const headRow = this.ctx.storage.sql
      .exec("SELECT COALESCE(MAX(rev_seq), 0) AS head FROM control_grants WHERE chat_id = ?", rootChatId)
      .toArray()[0] as { head: number } | undefined;
    const activeGrant =
      detail.access.role === "viewer" &&
      !detail.access.frozen &&
      !detail.access.archived &&
      detail.access.supportsControlGrants &&
      !detail.access.ownerDrivenReason
        ? this.readActiveControlGrantForUser(rootChatId, userId, now, {
            host_device_id: detail.access.hostDeviceId,
            host_kind: detail.access.hostKind
          })
        : null;
    return {
      ok: true,
      status: 200,
      grants: rows.map(toControlGrant),
      headSeq: headRow?.head ?? 0,
      activeGrant,
      supportsControlGrants: Boolean(detail.access.supportsControlGrants),
      ownerDrivenReason: detail.access.ownerDrivenReason ?? null
    };
  }

  async createControlGrantRequest(input: {
    readonly chatId: string;
    readonly orgId: string;
    readonly requesterUserId: string;
    readonly scope: unknown;
    readonly reason?: unknown;
    readonly clientRequestId?: unknown;
    readonly drivingFeatureEnabled?: boolean;
  }): Promise<{
    readonly ok: boolean;
    readonly status: number;
    readonly error?: string;
    readonly reason?: OwnerDrivenReason;
    readonly message?: string;
    readonly grant?: ControlGrant;
    readonly idempotent?: boolean;
  }> {
    if (this.checkPurged()) return { ok: false, status: 410, error: "org_deleted" };
    if (!isControlGrantScope(input.scope)) {
      return { ok: false, status: 400, error: "invalid", message: "Scope must be one_turn, fifteen_minutes, or session." };
    }
    const reasonParsed = parseOptionalNullableString(input.reason, MAX_CONTROL_GRANT_REASON);
    if (!reasonParsed.ok) {
      return { ok: false, status: 400, error: "invalid", message: "Reason is too long." };
    }
    const normalizedReason =
      typeof reasonParsed.value === "string" && reasonParsed.value.trim().length > 0
        ? reasonParsed.value.trim()
        : null;
    let clientRequestId: string | null = null;
    if (input.clientRequestId !== undefined && input.clientRequestId !== null && input.clientRequestId !== "") {
      if (typeof input.clientRequestId !== "string" || !CONTROL_COMMAND_ID_RE.test(input.clientRequestId)) {
        return { ok: false, status: 400, error: "invalid", message: "Invalid clientRequestId." };
      }
      clientRequestId = input.clientRequestId;
    }

    const detail = await this.resolveChatAccessDetail(input.chatId, input.requesterUserId);
    if (detail.revoked) return { ok: false, status: 403, error: "membership_revoked" };
    if (!detail.access) return { ok: false, status: 403, error: "forbidden", message: "You do not have access to this shared thread." };
    const access = detail.access;
    const orgId = access.orgId || input.orgId;
    if (access.frozen || (access.archived && access.role !== "owner")) {
      return {
        ok: false,
        status: 403,
        error: "session_frozen",
        message: access.archived ? "Session is archived (read-only)." : "Session is frozen (read-only)."
      };
    }
    if (access.role === "owner" || access.role === "driver") {
      return { ok: false, status: 409, error: "already_has_control", message: "You already have control of this shared thread." };
    }
    if (access.ownerDrivenReason) {
      return {
        ok: false,
        status: 403,
        ...providerTosOwnerOnlyError(access.ownerDrivenReason)
      };
    }
    if (!access.supportsControlGrants) {
      return {
        ok: false,
        status: 409,
        error: "incompatible_host",
        message: "The host for this shared thread does not support temporary control grants."
      };
    }
    const drivingEnabled =
      input.drivingFeatureEnabled !== false &&
      orgFeatures(this.env, { userId: input.requesterUserId, orgId }).driving;
    if (!drivingEnabled) {
      return { ok: false, status: 403, error: "feature_disabled", message: "Driving is disabled by feature flag." };
    }
    const policies = this.readPolicies();
    if (access.hostKind === "local" && !policies.allowLocalHostDrivers) {
      return {
        ok: false,
        status: 403,
        error: "policy_denied",
        message: "Organization policy does not allow Driver access on local sessions."
      };
    }
    if (!policies.allowWholeOrgShare && !access.members.some((m) => m.userId === input.requesterUserId)) {
      return { ok: false, status: 403, error: "policy_denied", message: "Direct share membership is required." };
    }

    const now = Date.now();
    const tx = this.ctx.storage.transactionSync(() => {
      const expired = this.expireElapsedControlGrantsInTx(access.chatId, now);
      if (clientRequestId) {
        const existing = this.ctx.storage.sql
          .exec(
            "SELECT * FROM control_grants WHERE chat_id = ? AND requester_user_id = ? AND client_request_id = ?",
            access.chatId,
            input.requesterUserId,
            clientRequestId
          )
          .toArray()[0] as unknown as ControlGrantRow | undefined;
        if (existing) {
          if (existing.scope === input.scope && (existing.reason ?? null) === normalizedReason) {
            return {
              kind: "idempotent" as const,
              grant: toControlGrant(existing),
              expired
            };
          }
          return { kind: "request_conflict" as const, grant: toControlGrant(existing), expired };
        }
      }
      const pending = this.ctx.storage.sql
        .exec(
          `SELECT * FROM control_grants
           WHERE chat_id = ? AND requester_user_id = ? AND status = 'pending'
           ORDER BY seq DESC LIMIT 1`,
          access.chatId,
          input.requesterUserId
        )
        .toArray()[0] as unknown as ControlGrantRow | undefined;
      if (pending) {
        return { kind: "pending_exists" as const, grant: toControlGrant(pending), expired };
      }
      const id = `cgrant_${crypto.randomUUID().replaceAll("-", "")}`;
      const revSeq = this.nextControlGrantRevSeq();
      this.ctx.storage.sql.exec(
        `INSERT INTO control_grants (
           rev_seq, id, chat_id, requester_user_id, scope, status, reason, client_request_id,
           created_at, updated_at, used_turns, host_device_id, host_kind
         ) VALUES (?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, 0, ?, ?)`,
        revSeq,
        id,
        access.chatId,
        input.requesterUserId,
        input.scope,
        normalizedReason,
        clientRequestId,
        now,
        now,
        access.hostDeviceId,
        access.hostKind
      );
      const inserted = this.readControlGrantRow(id)!;
      return { kind: "created" as const, grant: toControlGrant(inserted), expired };
    });

    if (tx.kind === "request_conflict") {
      if (tx.expired.length > 0) {
        await this.pushControlGrantSync(access.chatId, orgId, access.ownerUserId, tx.expired);
        const shareRow = this.readShareRow(access.chatId);
        if (shareRow) await this.revokeExpiredControlGrantPeers(shareRow, orgId, tx.expired);
      }
      return {
        ok: false,
        status: 409,
        error: "control_grant_request_conflict",
        message: "This request ID was already used with a different scope or reason.",
        grant: tx.grant
      };
    }
    if (tx.kind === "pending_exists") {
      if (tx.expired.length > 0) {
        await this.pushControlGrantSync(access.chatId, orgId, access.ownerUserId, tx.expired);
        const shareRow = this.readShareRow(access.chatId);
        if (shareRow) await this.revokeExpiredControlGrantPeers(shareRow, orgId, tx.expired);
      }
      return {
        ok: false,
        status: 409,
        error: "pending_request_exists",
        message: "You already have a pending control request on this thread.",
        grant: tx.grant
      };
    }
    if (tx.kind === "idempotent") {
      if (tx.expired.length > 0) {
        await this.pushControlGrantSync(access.chatId, orgId, access.ownerUserId, tx.expired);
        const shareRow = this.readShareRow(access.chatId);
        if (shareRow) await this.revokeExpiredControlGrantPeers(shareRow, orgId, tx.expired);
      }
      return { ok: true, status: 200, grant: tx.grant, idempotent: true };
    }

    const scopeLabel =
      tx.grant.scope === "one_turn"
        ? "1 turn"
        : tx.grant.scope === "fifteen_minutes"
          ? "15 minutes"
          : "this session";
    await this.recordPendingDecisionNotifications(
      {
        chatId: access.chatId,
        decisionId: tx.grant.id,
        decisionKind: "control_request",
        actorUserId: input.requesterUserId,
        promptPreview: tx.grant.reason
          ? `Requested control (${scopeLabel}): ${tx.grant.reason}`
          : `Requested control (${scopeLabel})`
      },
      true
    );
    await this.pushControlGrantSync(access.chatId, orgId, access.ownerUserId, [...tx.expired, tx.grant]);
    return { ok: true, status: 201, grant: tx.grant, idempotent: false };
  }

  async updateControlGrant(input: {
    readonly chatId: string;
    readonly orgId: string;
    readonly grantId: string;
    readonly actorUserId: string;
    readonly action: unknown;
    readonly expectedRevSeq?: unknown;
    readonly decisionNote?: unknown;
    readonly confirmLocalDriver?: unknown;
    readonly drivingFeatureEnabled?: boolean;
  }): Promise<{
    readonly ok: boolean;
    readonly status: number;
    readonly error?: string;
    readonly reason?: OwnerDrivenReason;
    readonly message?: string;
    readonly grant?: ControlGrant;
    readonly changed?: boolean;
    readonly idempotent?: boolean;
  }> {
    if (this.checkPurged()) return { ok: false, status: 410, error: "org_deleted" };
    if (input.action !== "approve" && input.action !== "decline" && input.action !== "revoke") {
      return { ok: false, status: 400, error: "invalid", message: "Action must be approve, decline, or revoke." };
    }
    let expectedRevSeq: number | undefined;
    if (input.expectedRevSeq !== undefined && input.expectedRevSeq !== null) {
      if (typeof input.expectedRevSeq !== "number" || !Number.isInteger(input.expectedRevSeq) || input.expectedRevSeq < 0) {
        return { ok: false, status: 400, error: "invalid", message: "Invalid expectedRevSeq." };
      }
      expectedRevSeq = input.expectedRevSeq;
    }
    const noteParsed = parseOptionalNullableString(input.decisionNote, MAX_CONTROL_GRANT_REASON);
    if (!noteParsed.ok) {
      return { ok: false, status: 400, error: "invalid", message: "Decision note is too long." };
    }
    const decisionNote =
      typeof noteParsed.value === "string" && noteParsed.value.trim().length > 0
        ? noteParsed.value.trim()
        : null;

    const share = this.resolveRootShareForChat(input.chatId);
    if (!share) return { ok: false, status: 404, error: "not_found", message: "Shared thread not found." };
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? input.orgId;
    if (this.isRevoked(input.actorUserId)) {
      return { ok: false, status: 403, error: "membership_revoked" };
    }
    const initialGrant = this.readControlGrantRow(input.grantId);
    if (!initialGrant || initialGrant.chat_id !== share.chat_id) {
      return { ok: false, status: 404, error: "not_found", message: "Control grant not found." };
    }
    const isOwner = share.owner_user_id === input.actorUserId;
    const isRequester = initialGrant.requester_user_id === input.actorUserId;
    if (input.action === "approve" || input.action === "decline") {
      if (!isOwner) {
        return { ok: false, status: 403, error: "forbidden", message: "Only the session owner can approve or decline control requests." };
      }
    } else if (!isOwner && !isRequester) {
      return { ok: false, status: 403, error: "forbidden", message: "Only the session owner or requester can revoke this control grant." };
    }

    if (input.action === "approve") {
      if (share.frozen !== 0 || (share.archived ?? 0) !== 0) {
        return {
          ok: false,
          status: 403,
          error: "session_frozen",
          message: (share.archived ?? 0) !== 0 ? "Session is archived (read-only)." : "Session is frozen (read-only)."
        };
      }
      const ownerDrivenReason = shareOwnerDrivenReason(share);
      if (ownerDrivenReason !== null) {
        return {
          ok: false,
          status: 403,
          ...providerTosOwnerOnlyError(ownerDrivenReason)
        };
      }
      if ((share.supports_control_grants ?? 0) === 0 || !this.grantMatchesShareHost(initialGrant, share)) {
        return {
          ok: false,
          status: 409,
          error: "incompatible_host",
          message: "The host for this shared thread does not support this control request."
        };
      }
      const drivingEnabled =
        input.drivingFeatureEnabled !== false &&
        orgFeatures(this.env, { userId: input.actorUserId, orgId }).driving &&
        orgFeatures(this.env, { userId: initialGrant.requester_user_id, orgId }).driving;
      if (!drivingEnabled) {
        return { ok: false, status: 403, error: "feature_disabled", message: "Driving is disabled by feature flag." };
      }
      if (initialGrant.status === "pending") {
        const requesterAccess = await this.resolveChatAccessDetail(share.chat_id, initialGrant.requester_user_id);
        if (requesterAccess.revoked || !requesterAccess.access) {
          return { ok: false, status: 403, error: "forbidden", message: "Requester no longer has access to this shared thread." };
        }
        if (requesterAccess.access.role === "owner" || requesterAccess.access.role === "driver") {
          return { ok: false, status: 409, error: "already_has_control", message: "Requester already has control." };
        }
        const policies = this.readPolicies();
        if (!policies.allowWholeOrgShare && !requesterAccess.access.members.some((m) => m.userId === initialGrant.requester_user_id)) {
          return { ok: false, status: 403, error: "policy_denied", message: "Direct share membership is required." };
        }
        const denied = await this.prepareDriver(
          share,
          orgId,
          share.host_kind,
          share.host_device_id,
          input.confirmLocalDriver === true
        );
        if (denied) {
          let errBody: Record<string, unknown> = {};
          try {
            errBody = (await denied.json()) as Record<string, unknown>;
          } catch {
          }
          return {
            ok: false,
            status: denied.status,
            error: typeof errBody.error === "string" ? errBody.error : "forbidden",
            message: typeof errBody.message === "string" ? errBody.message : undefined
          };
        }
      }
    }

    const now = Date.now();
    const tx = this.ctx.storage.transactionSync(() => {
      const expired = this.expireElapsedControlGrantsInTx(share.chat_id, now);
      const currentShare = this.readShareRow(share.chat_id);
      if (!currentShare || currentShare.deleted_at !== null) {
        return { kind: "error" as const, status: 404, error: "not_found", expired };
      }
      const current = this.readControlGrantRow(input.grantId);
      if (!current || current.chat_id !== currentShare.chat_id) {
        return { kind: "error" as const, status: 404, error: "not_found", expired };
      }
      if (expectedRevSeq !== undefined && current.rev_seq !== expectedRevSeq) {
        return {
          kind: "error" as const,
          status: 409,
          error: "stale_control_grant",
          message: "This control request was already updated.",
          grant: toControlGrant(current),
          expired
        };
      }
      if (input.action === "approve") {
        if (current.status === "approved") {
          return {
            kind: "done" as const,
            grant: toControlGrant(current),
            changed: false,
            idempotent: true,
            synced: expired,
            expired,
            superseded: [] as ControlGrant[]
          };
        }
        if (current.status !== "pending") {
          return {
            kind: "error" as const,
            status: 409,
            error: "invalid_transition",
            message: `Cannot approve a control grant in ${current.status} state.`,
            grant: toControlGrant(current),
            expired
          };
        }
        const liveOwnerDrivenReason = shareOwnerDrivenReason(currentShare);
        if (liveOwnerDrivenReason !== null) {
          return {
            kind: "error" as const,
            status: 403,
            ...providerTosOwnerOnlyError(liveOwnerDrivenReason),
            expired
          };
        }
        if (
          currentShare.acl_version !== share.acl_version ||
          currentShare.frozen !== 0 ||
          (currentShare.archived ?? 0) !== 0 ||
          (currentShare.supports_control_grants ?? 0) === 0 ||
          currentShare.host_device_id !== share.host_device_id ||
          currentShare.host_kind !== share.host_kind ||
          !this.grantMatchesShareHost(current, currentShare) ||
          this.isRevoked(current.requester_user_id)
        ) {
          return {
            kind: "error" as const,
            status: 409,
            error:
              (currentShare.supports_control_grants ?? 0) === 0 ||
              currentShare.host_device_id !== share.host_device_id ||
              currentShare.host_kind !== share.host_kind ||
              !this.grantMatchesShareHost(current, currentShare)
                ? "incompatible_host"
                : "conflict",
            message: "Thread state changed before approval completed.",
            expired
          };
        }
        const policies = this.readPolicies();
        if (currentShare.host_kind === "local" && !policies.allowLocalHostDrivers) {
          return { kind: "error" as const, status: 403, error: "policy_denied", expired };
        }
        const synced: ControlGrant[] = [...expired];
        const superseded: ControlGrant[] = [];
        // Supersede any previously active approved grant for this requester on this thread.
        const priorActive = this.ctx.storage.sql
          .exec(
            `SELECT * FROM control_grants
             WHERE chat_id = ? AND requester_user_id = ? AND status = 'approved' AND id != ?`,
            currentShare.chat_id,
            current.requester_user_id,
            current.id
          )
          .toArray() as unknown as ControlGrantRow[];
        for (const prior of priorActive) {
          const supRev = this.nextControlGrantRevSeq();
          this.ctx.storage.sql.exec(
            `UPDATE control_grants
             SET status = 'expired', expire_reason = 'superseded', updated_at = ?, rev_seq = ?
             WHERE id = ?`,
            now,
            supRev,
            prior.id
          );
          const freshPrior = this.readControlGrantRow(prior.id);
          if (freshPrior) {
            const g = toControlGrant(freshPrior);
            synced.push(g);
            superseded.push(g);
          }
        }
        const nextRev = this.nextControlGrantRevSeq();
        const expiresAt = current.scope === "fifteen_minutes" ? now + CONTROL_GRANT_15M_MS : null;
        const maxTurns = current.scope === "one_turn" ? 1 : null;
        this.ctx.storage.sql.exec(
          `UPDATE control_grants
           SET status = 'approved', decided_at = ?, decided_by_user_id = ?, decision_note = ?,
               expires_at = ?, max_turns = ?, used_turns = 0, consumed_command_id = NULL,
               host_device_id = ?, host_kind = ?, updated_at = ?, rev_seq = ?
           WHERE id = ?`,
          now,
          input.actorUserId,
          decisionNote,
          expiresAt,
          maxTurns,
          currentShare.host_device_id,
          currentShare.host_kind,
          now,
          nextRev,
          current.id
        );
        const saved = toControlGrant(this.readControlGrantRow(current.id)!);
        synced.push(saved);
        return { kind: "done" as const, grant: saved, changed: true, idempotent: false, synced, expired, superseded };
      }
      if (input.action === "decline") {
        if (current.status === "declined") {
          return {
            kind: "done" as const,
            grant: toControlGrant(current),
            changed: false,
            idempotent: true,
            synced: expired,
            expired,
            superseded: [] as ControlGrant[]
          };
        }
        if (current.status !== "pending") {
          return {
            kind: "error" as const,
            status: 409,
            error: "invalid_transition",
            message: `Cannot decline a control grant in ${current.status} state.`,
            grant: toControlGrant(current),
            expired
          };
        }
        const nextRev = this.nextControlGrantRevSeq();
        this.ctx.storage.sql.exec(
          `UPDATE control_grants
           SET status = 'declined', decided_at = ?, decided_by_user_id = ?, decision_note = ?,
               updated_at = ?, rev_seq = ?
           WHERE id = ?`,
          now,
          input.actorUserId,
          decisionNote,
          now,
          nextRev,
          current.id
        );
        const saved = toControlGrant(this.readControlGrantRow(current.id)!);
        return {
          kind: "done" as const,
          grant: saved,
          changed: true,
          idempotent: false,
          synced: [...expired, saved],
          expired,
          superseded: [] as ControlGrant[]
        };
      }
      // action === "revoke"
      if (current.status === "revoked") {
        return {
          kind: "done" as const,
          grant: toControlGrant(current),
          changed: false,
          idempotent: true,
          synced: expired,
          expired,
          superseded: [] as ControlGrant[]
        };
      }
      if (current.status !== "pending" && current.status !== "approved") {
        return {
          kind: "error" as const,
          status: 409,
          error: "invalid_transition",
          message: `Cannot revoke a control grant in ${current.status} state.`,
          grant: toControlGrant(current),
          expired
        };
      }
      const nextRev = this.nextControlGrantRevSeq();
      this.ctx.storage.sql.exec(
        `UPDATE control_grants
         SET status = 'revoked', revoked_at = ?, revoked_by_user_id = ?, decision_note = COALESCE(?, decision_note),
             updated_at = ?, rev_seq = ?
         WHERE id = ?`,
        now,
        input.actorUserId,
        decisionNote,
        now,
        nextRev,
        current.id
      );
      const saved = toControlGrant(this.readControlGrantRow(current.id)!);
      return {
        kind: "done" as const,
        grant: saved,
        changed: true,
        idempotent: false,
        synced: [...expired, saved],
        expired,
        superseded: [] as ControlGrant[]
      };
    });

    if (tx.kind === "error") {
      if (tx.expired.length > 0) {
        await this.pushControlGrantSync(share.chat_id, orgId, share.owner_user_id, tx.expired);
        await this.revokeExpiredControlGrantPeers(share, orgId, tx.expired);
      }
      return {
        ok: false,
        status: tx.status,
        error: tx.error,
        ...("reason" in tx && tx.reason ? { reason: tx.reason } : {}),
        message: tx.message,
        grant: tx.grant
      };
    }

    if (tx.changed) {
      this.clearPendingDecisionNotifications(share.chat_id, tx.grant.id, "control_request");
    }
    if (!this.hasDirectDrivers(share.chat_id)) {
      this.isolated.delete(share.chat_id);
    }
    if (tx.synced.length > 0) {
      await this.pushControlGrantSync(share.chat_id, orgId, share.owner_user_id, tx.synced);
    }
    if (tx.expired.length > 0) {
      await this.revokeExpiredControlGrantPeers(share, orgId, tx.expired);
    }
    if (input.action === "approve" && tx.changed && share.host_device_id && (tx.superseded.length > 0 || tx.grant.scope === "one_turn")) {
      const members = this.readShareMembers(share.chat_id);
      const baseRole = this.resolveRoleForShareRow(share, members, tx.grant.requesterUserId);
      if (baseRole !== "owner" && baseRole !== "driver") {
        await this.revokePeerSockets(
          [
            {
              deviceId: share.host_device_id,
              ownerUserId: share.owner_user_id,
              body: {
                userId: tx.grant.requesterUserId,
                chatId: share.root_chat_id,
                ...(tx.grant.scope !== "one_turn" ? { excludeGrantId: tx.grant.id } : {}),
                onlyTemporary: true,
                reason: "control_grant_superseded"
              }
            }
          ],
          orgId
        );
      }
    }
    if (input.action === "revoke" && tx.changed && share.host_device_id) {
      const members = this.readShareMembers(share.chat_id);
      const baseRole = this.resolveRoleForShareRow(share, members, tx.grant.requesterUserId);
      if (baseRole !== "owner" && baseRole !== "driver") {
        await this.revokePeerSockets(
          [
            {
              deviceId: share.host_device_id,
              ownerUserId: share.owner_user_id,
              body: {
                userId: tx.grant.requesterUserId,
                chatId: share.root_chat_id,
                onlyTemporary: true,
                reason: "control_grant_revoked"
              }
            }
          ],
          orgId
        );
      }
    }
    return {
      ok: true,
      status: 200,
      grant: tx.grant,
      changed: tx.changed,
      idempotent: tx.idempotent
    };
  }

  async releaseCommandReservation(input: {
    readonly chatId: string;
    readonly userId: string;
    readonly commandId: string;
  }): Promise<{ readonly released: boolean }> {
    if (this.checkPurged()) return { released: false };
    const share = this.resolveRootShareForChat(input.chatId);
    if (!share) return { released: false };
    const released = this.ctx.storage.transactionSync(() => {
      const existing = this.ctx.storage.sql
        .exec(
          "SELECT * FROM control_command_consumptions WHERE chat_id = ? AND command_id = ?",
          share.chat_id,
          input.commandId
        )
        .toArray()[0] as unknown as ControlCommandConsumptionRow | undefined;
      if (!existing || existing.user_id !== input.userId || existing.dispatched_at !== null) {
        return false;
      }
      this.ctx.storage.sql.exec(
        "DELETE FROM control_command_consumptions WHERE chat_id = ? AND command_id = ? AND user_id = ? AND dispatched_at IS NULL",
        share.chat_id,
        input.commandId,
        input.userId
      );
      if (existing.grant_id) {
        this.ctx.storage.sql.exec(
          `UPDATE control_grants
           SET consumed_command_id = NULL, updated_at = ?
           WHERE id = ? AND consumed_command_id = ? AND used_turns = 0 AND status = 'approved'`,
          Date.now(),
          existing.grant_id,
          input.commandId
        );
      }
      return true;
    });
    return { released };
  }

  async authorizeCommandDispatch(input: {
    readonly chatId: string;
    readonly orgId: string;
    readonly userId: string;
    readonly commandId: string;
    readonly phase: "reserve" | "dispatch" | "check";
    readonly commandKind?: CommandAuthorKind;
    readonly drivingFeatureEnabled?: boolean;
  }): Promise<ControlCommandAuthResult> {
    const deny = (
      statusCode: number,
      reason: string,
      message: string,
      grant?: ControlGrant | null
    ): ControlCommandAuthResult => ({
      allowed: false,
      statusCode,
      role: null,
      grantId: grant?.id ?? null,
      grantScope: grant?.scope ?? null,
      consumed: false,
      idempotent: false,
      ownerOnlyApprovals: true,
      allowFileWrite: false,
      allowTerminal: false,
      reason,
      message,
      ...(grant !== undefined ? { grant } : {})
    });

    if (this.checkPurged()) return deny(410, "org_deleted", "Organization has been deleted.");
    if (!CONTROL_COMMAND_ID_RE.test(input.commandId)) {
      return deny(400, "invalid", "Invalid commandId.");
    }
    const share = this.resolveRootShareForChat(input.chatId);
    if (!share) return deny(403, "forbidden", "Shared thread no longer exists.");
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? input.orgId;
    if (this.isRevoked(input.userId)) {
      return deny(403, "membership_revoked", "Organization membership was revoked.");
    }
    const membership = await this.resolveIsAdmin(orgId, input.userId);
    if (membership.deletedOrg) {
      return deny(403, "membership_revoked", "Organization membership is inactive.");
    }
    const members = this.readShareMembers(share.chat_id);
    const devUnrecordedAllowed =
      membership.unrecorded === true &&
      (share.owner_user_id === input.userId || members.some((m) => m.userId === input.userId));
    if (!membership.active && !devUnrecordedAllowed) {
      return deny(403, "membership_revoked", "Organization membership is inactive.");
    }
    if (share.frozen !== 0) {
      return deny(403, "session_frozen", "Session is frozen (read-only).");
    }

    const baseRole = this.resolveRoleForShareRow(share, members, input.userId);
    if (baseRole === null) {
      return deny(403, "forbidden", "No active access to this shared thread.");
    }
    if (baseRole !== "owner" && (share.archived ?? 0) !== 0) {
      return deny(403, "session_frozen", "Session is archived (read-only).");
    }
    const isOwner = baseRole === "owner";
    const isOrgCloud = share.host_kind === "org_cloud";
    const ownerOnlyApprovals = share.host_kind === "local" || share.owner_only_approvals !== 0;
    const allowFileWrite = isOwner || isOrgCloud ? true : share.local_write_opt_in !== 0;
    const allowTerminal = isOwner || isOrgCloud ? true : share.local_terminal_opt_in !== 0;

    const commandKind: CommandAuthorKind = isCommandAuthorKind(input.commandKind) ? input.commandKind : "run";
    const nonConsuming = input.phase === "check" || commandKind === "human_only" || commandKind === "other";

    // Permanent Owner or permanent Driver path (still enforces driving flag, local policy, cloud isolation, and duplicate commandId ownership!).
    if (baseRole === "owner" || baseRole === "driver") {
      if (baseRole === "driver") {
        if (commandKind === "run" || commandKind === "steer") {
          const ownerDrivenReason = shareOwnerDrivenReason(share);
          if (ownerDrivenReason !== null) {
            return deny(403, "provider_tos_owner_only", ownerDrivenTosMessage(ownerDrivenReason));
          }
        }
        const drivingEnabled =
          input.drivingFeatureEnabled !== false &&
          orgFeatures(this.env, { userId: input.userId, orgId }).driving;
        if (!drivingEnabled) {
          return deny(403, "feature_disabled", "Driving is disabled by feature flag.");
        }
        const policies = this.readPolicies();
        if (share.host_kind === "local" && !policies.allowLocalHostDrivers) {
          return deny(403, "policy_denied", "Local Driver access is disabled by organization policy.");
        }
        if (!policies.allowWholeOrgShare && !members.some((m) => m.userId === input.userId)) {
          return deny(403, "policy_denied", "Direct share membership is required.");
        }
        if (share.host_kind !== "local" && this.isolated.get(share.chat_id) !== share.host_device_id) {
          const isolatedErr = await this.prepareDriver(share, orgId, share.host_kind, share.host_device_id, false);
          if (isolatedErr) {
            return deny(isolatedErr.status, "isolation_failed", "Cloud session isolation could not be verified.");
          }
        }
      }
      if (nonConsuming) {
        return {
          allowed: true,
          statusCode: 200,
          role: baseRole,
          grantId: null,
          grantScope: null,
          consumed: false,
          idempotent: false,
          ownerOnlyApprovals,
          allowFileWrite,
          allowTerminal
        };
      }
      const now = Date.now();
      const tx = this.ctx.storage.transactionSync(() => {
        const existing = this.ctx.storage.sql
          .exec(
            "SELECT * FROM control_command_consumptions WHERE chat_id = ? AND command_id = ?",
            share.chat_id,
            input.commandId
          )
          .toArray()[0] as unknown as ControlCommandConsumptionRow | undefined;
        if (existing) {
          if (existing.user_id !== input.userId) {
            return { ok: false as const, conflict: true as const };
          }
          if (input.phase === "dispatch" && existing.dispatched_at === null) {
            this.ctx.storage.sql.exec(
              "UPDATE control_command_consumptions SET dispatched_at = ? WHERE chat_id = ? AND command_id = ?",
              now,
              share.chat_id,
              input.commandId
            );
          }
          return { ok: true as const, idempotent: true };
        }
        this.ctx.storage.sql.exec(
          `INSERT INTO control_command_consumptions
             (chat_id, command_id, user_id, grant_id, grant_scope, command_kind, reserved_at, dispatched_at)
           VALUES (?, ?, ?, NULL, NULL, ?, ?, ?)`,
          share.chat_id,
          input.commandId,
          input.userId,
          commandKind,
          now,
          input.phase === "dispatch" ? now : null
        );
        return { ok: true as const, idempotent: false };
      });
      if (!tx.ok) {
        return deny(409, "command_id_conflict", "Command ID was already claimed by another participant.");
      }
      return {
        allowed: true,
        statusCode: 200,
        role: baseRole,
        grantId: null,
        grantScope: null,
        consumed: false,
        idempotent: tx.idempotent,
        ownerOnlyApprovals,
        allowFileWrite,
        allowTerminal
      };
    }

    // Temporary Control Grant path for Viewer: fail closed on EVERY capability, policy, isolation, clock, and single-turn invariant!
    const ownerDrivenReason = shareOwnerDrivenReason(share);
    if (ownerDrivenReason !== null) {
      const now = Date.now();
      const { updated } = this.ctx.storage.transactionSync(() =>
        this.terminateControlGrantsInTx({
          chatId: share.chat_id,
          status: "expired",
          reason: "policy_denied",
          now
        })
      );
      if (updated.length > 0) {
        await this.pushControlGrantSync(share.chat_id, orgId, share.owner_user_id, updated);
      }
      return deny(403, "provider_tos_owner_only", ownerDrivenTosMessage(ownerDrivenReason));
    }
    if ((share.supports_control_grants ?? 0) === 0) {
      const now = Date.now();
      const { updated } = this.ctx.storage.transactionSync(() =>
        this.terminateControlGrantsInTx({
          chatId: share.chat_id,
          status: "expired",
          reason: "host_incompatible",
          now
        })
      );
      if (updated.length > 0) {
        await this.pushControlGrantSync(share.chat_id, orgId, share.owner_user_id, updated);
      }
      return deny(409, "incompatible_host", "The host does not support temporary control grants.");
    }
    const drivingEnabled =
      input.drivingFeatureEnabled !== false &&
      orgFeatures(this.env, { userId: input.userId, orgId }).driving;
    if (!drivingEnabled) {
      return deny(403, "feature_disabled", "Driving is disabled by feature flag.");
    }
    const policies = this.readPolicies();
    if (share.host_kind === "local" && !policies.allowLocalHostDrivers) {
      return deny(403, "policy_denied", "Local Driver access is disabled by organization policy.");
    }
    if (!policies.allowWholeOrgShare && !members.some((m) => m.userId === input.userId)) {
      return deny(403, "policy_denied", "Direct share membership is required.");
    }
    if (share.host_kind !== "local" && this.isolated.get(share.chat_id) !== share.host_device_id) {
      const isolatedErr = await this.prepareDriver(share, orgId, share.host_kind, share.host_device_id, false);
      if (isolatedErr) {
        return deny(isolatedErr.status, "isolation_failed", "Cloud session isolation could not be verified.");
      }
    }

    const now = Date.now();
    const tx = this.ctx.storage.transactionSync(() => {
      const synced: ControlGrant[] = this.expireElapsedControlGrantsInTx(share.chat_id, now);
      const liveShare = this.readShareRow(share.chat_id);
      if (!liveShare || liveShare.deleted_at !== null || liveShare.frozen !== 0 || (liveShare.archived ?? 0) !== 0) {
        return { kind: "deny" as const, status: 403, reason: "session_frozen", message: "Session is no longer writable.", synced };
      }
      const liveOwnerDrivenReason = shareOwnerDrivenReason(liveShare);
      if (liveOwnerDrivenReason !== null) {
        return {
          kind: "deny" as const,
          status: 403,
          reason: "provider_tos_owner_only",
          message: ownerDrivenTosMessage(liveOwnerDrivenReason),
          synced
        };
      }
      if ((liveShare.supports_control_grants ?? 0) === 0) {
        return { kind: "deny" as const, status: 409, reason: "incompatible_host", message: "Host no longer supports control grants.", synced };
      }
      if (liveShare.host_kind === "local" && !this.readPolicies().allowLocalHostDrivers) {
        return { kind: "deny" as const, status: 403, reason: "policy_denied", message: "Local Driver policy disabled.", synced };
      }

      if (nonConsuming) {
        const candidate = this.ctx.storage.sql
          .exec(
            `SELECT * FROM control_grants
             WHERE chat_id = ? AND requester_user_id = ? AND status = 'approved'
             ORDER BY rev_seq DESC LIMIT 1`,
            share.chat_id,
            input.userId
          )
          .toArray()[0] as unknown as ControlGrantRow | undefined;
        if (!candidate) {
          const latest = this.ctx.storage.sql
            .exec(
              `SELECT * FROM control_grants
               WHERE chat_id = ? AND requester_user_id = ?
               ORDER BY rev_seq DESC LIMIT 1`,
              share.chat_id,
              input.userId
            )
            .toArray()[0] as unknown as ControlGrantRow | undefined;
          const reason =
            latest?.status === "revoked"
              ? "grant_revoked"
              : latest?.status === "expired"
                ? latest.expire_reason === "turn_consumed"
                  ? "turn_already_used"
                  : "grant_expired"
                : "no_control_grant";
          return {
            kind: "deny" as const,
            status: reason === "turn_already_used" ? 409 : 403,
            reason,
            message:
              reason === "turn_already_used"
                ? "Single-turn control grant has already been used."
                : reason === "grant_expired"
                  ? "Control grant has expired."
                  : reason === "grant_revoked"
                    ? "Control grant was revoked."
                    : "No active control grant for this participant.",
            grant: latest ? toControlGrant(latest) : null,
            synced
          };
        }
        if (!this.grantMatchesShareHost(candidate, liveShare)) {
          const expRev = this.nextControlGrantRevSeq();
          this.ctx.storage.sql.exec(
            "UPDATE control_grants SET status = 'expired', expire_reason = 'host_incompatible', updated_at = ?, rev_seq = ? WHERE id = ?",
            now,
            expRev,
            candidate.id
          );
          const fresh = toControlGrant(this.readControlGrantRow(candidate.id)!);
          synced.push(fresh);
          return {
            kind: "deny" as const,
            status: 409,
            reason: "incompatible_host",
            message: "Control grant belonged to a previous host.",
            grant: fresh,
            synced
          };
        }
        if (candidate.expires_at !== null && candidate.expires_at <= now) {
          const expRev = this.nextControlGrantRevSeq();
          this.ctx.storage.sql.exec(
            "UPDATE control_grants SET status = 'expired', expire_reason = 'time_elapsed', updated_at = ?, rev_seq = ? WHERE id = ?",
            now,
            expRev,
            candidate.id
          );
          const fresh = toControlGrant(this.readControlGrantRow(candidate.id)!);
          synced.push(fresh);
          return {
            kind: "deny" as const,
            status: 403,
            reason: "grant_expired",
            message: "Control grant has expired.",
            grant: fresh,
            synced
          };
        }
        if (candidate.scope === "one_turn" && candidate.used_turns >= (candidate.max_turns ?? 1)) {
          return {
            kind: "deny" as const,
            status: 409,
            reason: "turn_already_used",
            message: "Single-turn control grant has already been used.",
            grant: toControlGrant(candidate),
            synced
          };
        }
        if (commandKind === "other" && candidate.scope === "one_turn") {
          return {
            kind: "deny" as const,
            status: 403,
            reason: "forbidden",
            message: "Single-turn control grant only permits running or steering a turn.",
            grant: toControlGrant(candidate),
            synced
          };
        }
        return {
          kind: "allow" as const,
          grant: toControlGrant(candidate),
          consumed: false,
          idempotent: false,
          synced
        };
      }

      const existing = this.ctx.storage.sql
        .exec(
          "SELECT * FROM control_command_consumptions WHERE chat_id = ? AND command_id = ?",
          share.chat_id,
          input.commandId
        )
        .toArray()[0] as unknown as ControlCommandConsumptionRow | undefined;

      if (existing) {
        if (existing.user_id !== input.userId) {
          return {
            kind: "deny" as const,
            status: 409,
            reason: "command_id_conflict",
            message: "Command ID was already claimed by another participant.",
            synced
          };
        }
        if (existing.command_kind && existing.command_kind !== "run" && existing.command_kind !== "steer") {
          return {
            kind: "deny" as const,
            status: 403,
            reason: "command_kind_mismatch",
            message: "Command was not reserved for running or steering a turn.",
            synced
          };
        }
        if (existing.dispatched_at !== null) {
          const existingGrant = existing.grant_id ? this.readControlGrantRow(existing.grant_id) : undefined;
          return {
            kind: "deny" as const,
            status: 409,
            reason: "command_already_dispatched",
            message: "This command was already dispatched and cannot be replayed.",
            grant: existingGrant ? toControlGrant(existingGrant) : null,
            synced
          };
        }
        const boundGrant = existing.grant_id ? this.readControlGrantRow(existing.grant_id) : undefined;
        if (!boundGrant || boundGrant.status !== "approved") {
          const errCode = boundGrant?.status === "revoked" ? "grant_revoked" : "grant_expired";
          return {
            kind: "deny" as const,
            status: 403,
            reason: errCode,
            message: "Control grant is no longer active.",
            grant: boundGrant ? toControlGrant(boundGrant) : null,
            synced
          };
        }
        if (!this.grantMatchesShareHost(boundGrant, liveShare)) {
          const expRev = this.nextControlGrantRevSeq();
          this.ctx.storage.sql.exec(
            "UPDATE control_grants SET status = 'expired', expire_reason = 'host_incompatible', updated_at = ?, rev_seq = ? WHERE id = ?",
            now,
            expRev,
            boundGrant.id
          );
          const fresh = toControlGrant(this.readControlGrantRow(boundGrant.id)!);
          synced.push(fresh);
          return {
            kind: "deny" as const,
            status: 409,
            reason: "incompatible_host",
            message: "Control grant belonged to a previous host.",
            grant: fresh,
            synced
          };
        }
        if (boundGrant.expires_at !== null && boundGrant.expires_at <= now) {
          const expRev = this.nextControlGrantRevSeq();
          this.ctx.storage.sql.exec(
            "UPDATE control_grants SET status = 'expired', expire_reason = 'time_elapsed', updated_at = ?, rev_seq = ? WHERE id = ?",
            now,
            expRev,
            boundGrant.id
          );
          const fresh = toControlGrant(this.readControlGrantRow(boundGrant.id)!);
          synced.push(fresh);
          return {
            kind: "deny" as const,
            status: 403,
            reason: "grant_expired",
            message: "Control grant has expired.",
            grant: fresh,
            synced
          };
        }
        if (boundGrant.scope === "one_turn") {
          if (
            boundGrant.used_turns >= (boundGrant.max_turns ?? 1) ||
            (boundGrant.consumed_command_id !== null && boundGrant.consumed_command_id !== input.commandId)
          ) {
            return {
              kind: "deny" as const,
              status: 409,
              reason: "turn_already_used",
              message: "Single-turn control grant has already been used.",
              grant: toControlGrant(boundGrant),
              synced
            };
          }
        }
        if (input.phase === "reserve") {
          return {
            kind: "allow" as const,
            grant: toControlGrant(boundGrant),
            consumed: false,
            idempotent: true,
            synced
          };
        }
        // phase === "dispatch" for a previously reserved command:
        this.ctx.storage.sql.exec(
          "UPDATE control_command_consumptions SET dispatched_at = ? WHERE chat_id = ? AND command_id = ?",
          now,
          share.chat_id,
          input.commandId
        );
        if (boundGrant.scope === "one_turn") {
          const nextRev = this.nextControlGrantRevSeq();
          this.ctx.storage.sql.exec(
            `UPDATE control_grants
             SET used_turns = used_turns + 1, consumed_command_id = ?, status = 'expired',
                 expire_reason = 'turn_consumed', updated_at = ?, rev_seq = ?
             WHERE id = ?`,
            input.commandId,
            now,
            nextRev,
            boundGrant.id
          );
          const consumedGrant = toControlGrant(this.readControlGrantRow(boundGrant.id)!);
          synced.push(consumedGrant);
          return {
            kind: "allow" as const,
            grant: consumedGrant,
            consumed: true,
            idempotent: false,
            synced
          };
        }
        return {
          kind: "allow" as const,
          grant: toControlGrant(boundGrant),
          consumed: false,
          idempotent: false,
          synced
        };
      }

      // Brand-new commandId not yet seen in control_command_consumptions:
      const candidate = this.ctx.storage.sql
        .exec(
          `SELECT * FROM control_grants
           WHERE chat_id = ? AND requester_user_id = ? AND status = 'approved'
           ORDER BY rev_seq DESC LIMIT 1`,
          share.chat_id,
          input.userId
        )
        .toArray()[0] as unknown as ControlGrantRow | undefined;
      if (!candidate) {
        const latest = this.ctx.storage.sql
          .exec(
            `SELECT * FROM control_grants
             WHERE chat_id = ? AND requester_user_id = ?
             ORDER BY rev_seq DESC LIMIT 1`,
            share.chat_id,
            input.userId
          )
          .toArray()[0] as unknown as ControlGrantRow | undefined;
        const reason =
          latest?.status === "revoked"
            ? "grant_revoked"
            : latest?.status === "expired"
              ? latest.expire_reason === "turn_consumed"
                ? "turn_already_used"
                : "grant_expired"
              : "no_control_grant";
        return {
          kind: "deny" as const,
          status: reason === "turn_already_used" ? 409 : 403,
          reason,
          message:
            reason === "turn_already_used"
              ? "Single-turn control grant has already been used."
              : reason === "grant_expired"
                ? "Control grant has expired."
                : reason === "grant_revoked"
                  ? "Control grant was revoked."
                  : "No active control grant for this participant.",
          grant: latest ? toControlGrant(latest) : null,
          synced
        };
      }
      if (!this.grantMatchesShareHost(candidate, liveShare)) {
        const expRev = this.nextControlGrantRevSeq();
        this.ctx.storage.sql.exec(
          "UPDATE control_grants SET status = 'expired', expire_reason = 'host_incompatible', updated_at = ?, rev_seq = ? WHERE id = ?",
          now,
          expRev,
          candidate.id
        );
        const fresh = toControlGrant(this.readControlGrantRow(candidate.id)!);
        synced.push(fresh);
        return {
          kind: "deny" as const,
          status: 409,
          reason: "incompatible_host",
          message: "Control grant belonged to a previous host.",
          grant: fresh,
          synced
        };
      }
      if (candidate.expires_at !== null && candidate.expires_at <= now) {
        const expRev = this.nextControlGrantRevSeq();
        this.ctx.storage.sql.exec(
          "UPDATE control_grants SET status = 'expired', expire_reason = 'time_elapsed', updated_at = ?, rev_seq = ? WHERE id = ?",
          now,
          expRev,
          candidate.id
        );
        const fresh = toControlGrant(this.readControlGrantRow(candidate.id)!);
        synced.push(fresh);
        return {
          kind: "deny" as const,
          status: 403,
          reason: "grant_expired",
          message: "Control grant has expired.",
          grant: fresh,
          synced
        };
      }
      if (candidate.scope === "one_turn") {
        if (
          candidate.used_turns >= (candidate.max_turns ?? 1) ||
          (candidate.consumed_command_id !== null && candidate.consumed_command_id !== input.commandId)
        ) {
          return {
            kind: "deny" as const,
            status: 409,
            reason: "turn_already_used",
            message: "Single-turn control grant is already claimed by another command.",
            grant: toControlGrant(candidate),
            synced
          };
        }
      }

      this.ctx.storage.sql.exec(
        `INSERT INTO control_command_consumptions
           (chat_id, command_id, user_id, grant_id, grant_scope, command_kind, reserved_at, dispatched_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
        share.chat_id,
        input.commandId,
        input.userId,
        candidate.id,
        candidate.scope,
        commandKind,
        now,
        input.phase === "dispatch" ? now : null
      );

      if (candidate.scope === "one_turn") {
        if (input.phase === "reserve") {
          // Atomically bind this single-turn grant to this commandId so competing sends on other devices are rejected!
          this.ctx.storage.sql.exec(
            "UPDATE control_grants SET consumed_command_id = ?, updated_at = ? WHERE id = ?",
            input.commandId,
            now,
            candidate.id
          );
          const reservedGrant = toControlGrant(this.readControlGrantRow(candidate.id)!);
          return {
            kind: "allow" as const,
            grant: reservedGrant,
            consumed: false,
            idempotent: false,
            synced
          };
        }
        const nextRev = this.nextControlGrantRevSeq();
        this.ctx.storage.sql.exec(
          `UPDATE control_grants
           SET used_turns = used_turns + 1, consumed_command_id = ?, status = 'expired',
               expire_reason = 'turn_consumed', updated_at = ?, rev_seq = ?
           WHERE id = ?`,
          input.commandId,
          now,
          nextRev,
          candidate.id
        );
        const consumedGrant = toControlGrant(this.readControlGrantRow(candidate.id)!);
        synced.push(consumedGrant);
        return {
          kind: "allow" as const,
          grant: consumedGrant,
          consumed: true,
          idempotent: false,
          synced
        };
      }

      return {
        kind: "allow" as const,
        grant: toControlGrant(candidate),
        consumed: false,
        idempotent: false,
        synced
      };
    });

    if (tx.synced.length > 0) {
      if (!this.hasDirectDrivers(share.chat_id)) this.isolated.delete(share.chat_id);
      await this.pushControlGrantSync(share.chat_id, orgId, share.owner_user_id, tx.synced);
      await this.revokeExpiredControlGrantPeers(share, orgId, tx.synced);
    }

    if (tx.kind === "deny") {
      return deny(tx.status, tx.reason, tx.message, tx.grant);
    }
    return {
      allowed: true,
      statusCode: 200,
      role: "driver",
      grantId: tx.grant.id,
      grantScope: tx.grant.scope,
      consumed: tx.consumed,
      idempotent: tx.idempotent,
      ownerOnlyApprovals,
      allowFileWrite: tx.grant.scope === "one_turn" ? false : allowFileWrite,
      allowTerminal: tx.grant.scope === "one_turn" ? false : allowTerminal,
      grant: tx.grant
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
    if (this.checkPurged()) return true;
    if (this.isRevoked(userId)) return true;
    const rows = this.ctx.storage.sql
      .exec("SELECT owner_user_id FROM shares WHERE host_device_id = ? AND deleted_at IS NULL", deviceId)
      .toArray();
    if (rows.length === 0) return false;
    return rows.some((r) => r.owner_user_id !== userId);
  }

  async touchShareActivity(chatId: string, at?: number): Promise<boolean> {
    if (this.checkPurged() || !chatId) return false;
    const live = this.resolveLiveShareForChat(chatId);
    if (!live || live.share.deleted_at !== null) return false;
    const candidate =
      typeof at === "number" && Number.isFinite(at) && at > 0 ? Math.floor(at) : Date.now();
    if (candidate <= live.share.updated_at) return false;
    this.ctx.storage.sql.exec(
      "UPDATE shares SET updated_at = ? WHERE chat_id = ? AND deleted_at IS NULL AND updated_at < ?",
      candidate,
      live.share.chat_id,
      candidate
    );
    const updated = this.readShareRow(live.share.chat_id);
    if (!updated || updated.deleted_at !== null) return false;
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    const members = this.readShareMembers(updated.chat_id);
    for (const ws of this.ctx.getWebSockets()) {
      if (ws.readyState !== WebSocket.OPEN) continue;
      const state = ws.deserializeAttachment() as OrgSocketState | null;
      if (!state || this.isRevoked(state.userId)) continue;
      const role = this.resolveRoleForShareRow(updated, members, state.userId);
      if (role !== null) {
        try {
          ws.send(JSON.stringify({ type: "share_upsert", share: toShareRecord(updated, orgId, members, role) }));
        } catch {
        }
      }
    }
    return true;
  }

  async recordMentionNotifications(input: MentionNotificationInput): Promise<number> {
    if (this.checkPurged()) return 0;
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    const recipients = [...new Set(input.mentions)]
      .filter((id) => typeof id === "string" && USER_ID_RE.test(id) && id !== input.actorUserId);
    if (recipients.length === 0) return 0;

    const shareTitle = this.resolveLiveShareForChat(input.chatId)?.share.title;
    const now = Date.now();
    const created: OrgNotification[] = [];
    for (const recipient of recipients) {
      // A mention never grants access or sends a preview of a private thread.
      if (!(await this.resolveChatAccess(input.chatId, recipient))) continue;
      const id = `notif_${crypto.randomUUID().replaceAll("-", "")}`;
      const payload: Record<string, unknown> = {
        commentId: input.commentId,
        ...(shareTitle ? { title: shareTitle } : {}),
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

  async recordReviewRequestNotifications(input: ReviewRequestNotificationInput): Promise<number> {
    if (this.checkPurged()) return 0;
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    const live = this.resolveLiveShareForChat(input.chatId);
    if (!live || live.share.frozen !== 0 || (live.share.archived ?? 0) !== 0) return 0;
    const { share, members } = live;
    // Caller must still have live access to the chat.
    if (!(await this.resolveChatAccess(input.chatId, input.actorUserId))) return 0;

    const candidateSet = new Set<string>();
    if (input.reviewers && input.reviewers.length > 0) {
      for (const uid of input.reviewers) {
        if (typeof uid === "string" && USER_ID_RE.test(uid) && uid !== input.actorUserId) {
          candidateSet.add(uid);
        }
      }
    } else {
      if (share.owner_user_id !== input.actorUserId) {
        candidateSet.add(share.owner_user_id);
      }
      for (const m of members) {
        if (m.role === "driver" && m.userId !== input.actorUserId) {
          candidateSet.add(m.userId);
        }
      }
    }
    if (candidateSet.size === 0) return 0;

    const now = Date.now();
    const created: OrgNotification[] = [];
    for (const recipient of candidateSet) {
      const access = await this.resolveChatAccess(input.chatId, recipient);
      if (!access || (access.role !== "owner" && access.role !== "driver")) continue;
      // Deduplicate active unread review request for the same comment and recipient.
      const existing = this.ctx.storage.sql
        .exec(
          `SELECT id, payload_json FROM org_notifications
           WHERE recipient_user_id = ? AND chat_id = ? AND kind = 'review_request' AND read_at IS NULL`,
          recipient,
          input.chatId
        )
        .toArray() as Array<{ id: string; payload_json: string }>;
      const alreadyPending = existing.some((row) => {
        try {
          const p = JSON.parse(row.payload_json) as Record<string, unknown>;
          if (input.proposalId) {
            return p.proposalId === input.proposalId;
          }
          return p.commentId === input.commentId;
        } catch {
          return false;
        }
      });
      if (alreadyPending) continue;

      const id = `notif_${crypto.randomUUID().replaceAll("-", "")}`;
      const payload: Record<string, unknown> = {
        commentId: input.commentId,
        ...(input.proposalId ? { proposalId: input.proposalId } : {}),
        ...(input.proposalTitle ? { proposalTitle: input.proposalTitle } : {}),
        title: share.title,
        ...(input.bodyPreview !== undefined ? { bodyPreview: input.bodyPreview } : {}),
        ...(input.replyToMessageId !== undefined ? { replyToMessageId: input.replyToMessageId } : {}),
        ...(input.anchorKind ? { anchorKind: input.anchorKind } : {}),
        ...(input.anchorLabel ? { anchorLabel: input.anchorLabel } : {})
      };
      this.ctx.storage.sql.exec(
        `INSERT INTO org_notifications (id, recipient_user_id, kind, chat_id, actor_user_id, payload_json, created_at, read_at)
         VALUES (?, ?, 'review_request', ?, ?, ?, ?, NULL)`,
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
        kind: "review_request",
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

  async recordPendingDecisionNotifications(
    input: PendingDecisionNotificationInput,
    callerIsRunner = false
  ): Promise<number> {
    if (this.checkPurged()) return 0;
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    const live = this.resolveLiveShareForChat(input.chatId);
    if (!live || live.share.frozen !== 0 || (live.share.archived ?? 0) !== 0) return 0;
    const { share, members } = live;

    if (!callerIsRunner) {
      const callerAccess = await this.resolveChatAccess(input.chatId, input.actorUserId);
      if (!callerAccess || (callerAccess.role !== "owner" && callerAccess.role !== "driver")) {
        return 0;
      }
    }

    const ownerOnly =
      input.decisionKind === "control_request" ||
      (input.decisionKind === "approval" &&
        (share.host_kind === "local" || share.owner_only_approvals !== 0));

    const recipients = new Set<string>([share.owner_user_id]);
    if (!ownerOnly) {
      for (const m of members) {
        if (m.role === "driver") {
          recipients.add(m.userId);
        }
      }
    }

    const now = Date.now();
    const existingDecision = this.ctx.storage.sql
      .exec(
        "SELECT decision_kind, resolved_at FROM org_pending_decisions WHERE chat_id = ? AND decision_id = ?",
        input.chatId,
        input.decisionId
      )
      .toArray()[0] as { decision_kind: string; resolved_at: number | null } | undefined;
    if (existingDecision && existingDecision.resolved_at !== null) {
      return 0;
    }
    this.ctx.storage.sql.exec(
      `INSERT OR IGNORE INTO org_pending_decisions (chat_id, decision_id, decision_kind, resolved_at, updated_at)
       VALUES (?, ?, ?, NULL, ?)`,
      input.chatId,
      input.decisionId,
      input.decisionKind,
      now
    );

    const created: OrgNotification[] = [];
    for (const recipient of recipients) {
      const access = await this.resolveChatAccess(input.chatId, recipient);
      if (!access) continue;
      if (ownerOnly && access.role !== "owner") continue;
      if (!ownerOnly && access.role !== "owner" && access.role !== "driver") continue;

      const existing = this.ctx.storage.sql
        .exec(
          `SELECT id, payload_json FROM org_notifications
           WHERE recipient_user_id = ? AND chat_id = ? AND kind = 'pending_decision'`,
          recipient,
          input.chatId
        )
        .toArray() as Array<{ id: string; payload_json: string }>;
      const alreadyRecorded = existing.some((row) => {
        try {
          const p = JSON.parse(row.payload_json) as Record<string, unknown>;
          return p.decisionId === input.decisionId;
        } catch {
          return false;
        }
      });
      if (alreadyRecorded) continue;

      const id = `notif_${crypto.randomUUID().replaceAll("-", "")}`;
      const payload: Record<string, unknown> = {
        decisionId: input.decisionId,
        decisionKind: input.decisionKind,
        title: share.title,
        ...(input.promptPreview !== undefined ? { bodyPreview: input.promptPreview } : {}),
        ...(input.toolName !== undefined ? { toolName: input.toolName } : {}),
        ...(input.messageId !== undefined && input.messageId !== null ? { replyToMessageId: input.messageId } : {})
      };
      this.ctx.storage.sql.exec(
        `INSERT INTO org_notifications (id, recipient_user_id, kind, chat_id, actor_user_id, payload_json, created_at, read_at)
         VALUES (?, ?, 'pending_decision', ?, ?, ?, ?, NULL)`,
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
        kind: "pending_decision",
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

  private clearPendingDecisionNotifications(
    chatId: string,
    decisionId: string,
    decisionKind: PendingDecisionKind = "approval"
  ): number {
    const rows = this.ctx.storage.sql
      .exec(
        `SELECT id, recipient_user_id, payload_json FROM org_notifications
         WHERE chat_id = ? AND kind = 'pending_decision'`,
        chatId
      )
      .toArray() as Array<{ id: string; recipient_user_id: string; payload_json: string }>;
    const clearedByUser = new Map<string, string[]>();
    let removed = 0;
    const now = Date.now();
    this.ctx.storage.transactionSync(() => {
      this.ctx.storage.sql.exec(
        `INSERT INTO org_pending_decisions (chat_id, decision_id, decision_kind, resolved_at, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (chat_id, decision_id) DO UPDATE SET
           resolved_at = COALESCE(resolved_at, excluded.resolved_at),
           updated_at = excluded.updated_at`,
        chatId,
        decisionId,
        decisionKind,
        now,
        now
      );
      for (const row of rows) {
        let matches = false;
        try {
          const p = JSON.parse(row.payload_json) as Record<string, unknown>;
          matches = p.decisionId === decisionId;
        } catch {
        }
        if (!matches) continue;
        this.ctx.storage.sql.exec("DELETE FROM org_notifications WHERE id = ?", row.id);
        const list = clearedByUser.get(row.recipient_user_id) ?? [];
        list.push(row.id);
        clearedByUser.set(row.recipient_user_id, list);
        removed += 1;
      }
    });
    for (const [uid, clearedIds] of clearedByUser) {
      this.sendNotificationsSyncToUser(uid, {
        unreadCount: this.countUnreadNotifications(uid),
        clearedIds
      });
    }
    return removed;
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
    this.broadcast({ type: "policy_update", policies: next });
    return next;
  }

  async isSessionAbandoned(
    chatId: string,
    ownerUserId: string
  ): Promise<{ readonly abandoned: boolean; readonly frozen: boolean; readonly ownerRevoked: boolean }> {
    if (this.checkPurged()) {
      return { abandoned: true, frozen: true, ownerRevoked: true };
    }
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    let ownerRevoked = Boolean(ownerUserId) && this.isRevoked(ownerUserId);
    if (!ownerRevoked && ownerUserId && orgId) {
      const membership = await this.directoryMembership(orgId, ownerUserId);
      if (
        membership.ok &&
        membership.status &&
        (membership.status.orgDeleted ||
          (membership.status.anyMembersRecorded &&
            (membership.status.memberDeleted || membership.status.memberStatus !== "active")))
      ) {
        ownerRevoked = true;
      }
    }
    const share = this.resolveRootShareForChat(chatId);
    const frozen = Boolean(share && share.frozen !== 0);
    return { abandoned: frozen || ownerRevoked, frozen, ownerRevoked };
  }

  private collectCascadeChildIds(rootChatId: string): string[] {
    const visited = new Set<string>([rootChatId]);
    const queue: string[] = [rootChatId];
    for (const cid of this.listChildIdsForRoot(rootChatId)) {
      if (!visited.has(cid)) {
        visited.add(cid);
        queue.push(cid);
      }
    }
    let idx = 0;
    while (idx < queue.length && visited.size < 2048) {
      const current = queue[idx++]!;
      const rows = this.ctx.storage.sql
        .exec("SELECT child_chat_id FROM share_children WHERE parent_chat_id = ?", current)
        .toArray() as Array<{ child_chat_id: string }>;
      for (const r of rows) {
        if (!visited.has(r.child_chat_id)) {
          visited.add(r.child_chat_id);
          queue.push(r.child_chat_id);
        }
      }
    }
    visited.delete(rootChatId);
    return [...visited];
  }

  private collectChildDescendants(chatId: string): string[] {
    const visited = new Set<string>([chatId]);
    const queue: string[] = [chatId];
    let idx = 0;
    while (idx < queue.length && visited.size < 2048) {
      const current = queue[idx++]!;
      const rows = this.ctx.storage.sql
        .exec("SELECT child_chat_id FROM share_children WHERE parent_chat_id = ?", current)
        .toArray() as Array<{ child_chat_id: string }>;
      for (const r of rows) {
        if (!visited.has(r.child_chat_id)) {
          visited.add(r.child_chat_id);
          queue.push(r.child_chat_id);
        }
      }
    }
    visited.delete(chatId);
    return [...visited];
  }

  private purgeChatStateInTx(
    chatIds: readonly string[],
    now: number
  ): {
    readonly purgedUsers: Set<string>;
    readonly deletedGrantsByChat: Map<string, ControlGrant[]>;
  } {
    const purgedUsers = new Set<string>();
    const deletedGrantsByChat = new Map<string, ControlGrant[]>();
    for (const cid of chatIds) {
      const terminated = this.terminateControlGrantsInTx({
        chatId: cid,
        status: "expired",
        reason: "share_deleted",
        now
      });
      if (terminated.updated.length > 0) {
        deletedGrantsByChat.set(cid, terminated.updated);
      }
      for (const uid of terminated.clearedUsers) purgedUsers.add(uid);

      const noteUsers = this.ctx.storage.sql
        .exec("SELECT DISTINCT recipient_user_id FROM org_notifications WHERE chat_id = ?", cid)
        .toArray() as Array<{ recipient_user_id: string }>;
      for (const r of noteUsers) purgedUsers.add(r.recipient_user_id);
      this.ctx.storage.sql.exec("DELETE FROM org_notifications WHERE chat_id = ?", cid);

      const visitUsers = this.ctx.storage.sql
        .exec("SELECT DISTINCT user_id FROM org_chat_visits WHERE chat_id = ?", cid)
        .toArray() as Array<{ user_id: string }>;
      for (const r of visitUsers) purgedUsers.add(r.user_id);
      this.ctx.storage.sql.exec("DELETE FROM org_chat_visits WHERE chat_id = ?", cid);

      this.ctx.storage.sql.exec("DELETE FROM org_pending_decisions WHERE chat_id = ?", cid);
      this.ctx.storage.sql.exec("DELETE FROM share_members WHERE chat_id = ?", cid);
    }
    return { purgedUsers, deletedGrantsByChat };
  }

  async onMemberRevoked(
    userId: string,
    options?: { readonly accountPurged?: boolean }
  ): Promise<number> {
    if (this.checkPurged()) return this.getRevocationEpoch();
    const accountPurged = options?.accountPurged === true;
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

    type PurgedShareSnapshot = {
      readonly share: ShareRow;
      readonly childIds: string[];
      readonly subagentIds: string[];
      readonly beforeRoles: Map<string, ShareRole | null>;
      readonly childSnapshots: Array<{
        readonly share: ShareRow;
        readonly beforeRoles: Map<string, ShareRole | null>;
      }>;
    };
    const purgedSnapshots: PurgedShareSnapshot[] = [];
    if (accountPurged) {
      const ownedLocalRows = this.ctx.storage.sql
        .exec(
          "SELECT * FROM shares WHERE owner_user_id = ? AND deleted_at IS NULL AND host_kind IN ('local', 'personal_cloud')",
          userId
        )
        .toArray() as unknown as ShareRow[];
      for (const ownedShare of ownedLocalRows) {
        const childIds = this.collectCascadeChildIds(ownedShare.chat_id);
        const subagentIds = this.listSubagentIdsForRoots([ownedShare.chat_id, ...childIds]);
        const members = this.readShareMembers(ownedShare.chat_id);
        const beforeRoles = this.snapshotSocketRoles(ownedShare, members);
        const childSnapshots: Array<{ share: ShareRow; beforeRoles: Map<string, ShareRole | null> }> = [];
        for (const cid of childIds) {
          const childShare = this.readShareRow(cid);
          if (childShare && childShare.deleted_at === null) {
            childSnapshots.push({
              share: childShare,
              beforeRoles: this.snapshotSocketRoles(childShare, this.readShareMembers(cid))
            });
          }
        }
        purgedSnapshots.push({ share: ownedShare, childIds, subagentIds, beforeRoles, childSnapshots });
      }
    }

    const txResult = this.ctx.storage.transactionSync(() => {
      const memberChats = this.ctx.storage.sql
        .exec("SELECT DISTINCT chat_id FROM share_members WHERE user_id = ?", userId)
        .toArray()
        .map((r) => r.chat_id as string);
      const ownedRows = this.ctx.storage.sql
        .exec("SELECT chat_id, host_kind FROM shares WHERE owner_user_id = ? AND deleted_at IS NULL", userId)
        .toArray() as Array<{ chat_id: string; host_kind: HostKind }>;

      if (accountPurged && this.isRevoked(userId) && memberChats.length === 0 && ownedRows.length === 0) {
        return {
          skipped: true as const,
          nextEpoch: this.getRevocationEpoch(),
          modifiedChatIds: [] as string[],
          allAffectedChatIds: [] as string[],
          grantSyncsByChat: [] as Array<[string, { ownerUserId: string; grants: ControlGrant[] }]>,
          purgedShareResults: [] as Array<{
            readonly snapshot: PurgedShareSnapshot;
            readonly updatedRoot: ShareRow;
            readonly updatedChildren: Map<string, ShareRow>;
            readonly purgedUsers: Set<string>;
          }>
        };
      }

      const epoch = this.getRevocationEpoch() + 1;
      this.setMeta(REVOCATION_EPOCH_META_KEY, String(epoch));
      this.ctx.storage.sql.exec(
        `INSERT INTO revocations (user_id, revoked_at, epoch) VALUES (?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET revoked_at = excluded.revoked_at, epoch = excluded.epoch`,
        userId,
        now,
        epoch
      );

      const wholeOrgChats = this.ctx.storage.sql
        .exec("SELECT chat_id FROM shares WHERE org_role != 'none' AND deleted_at IS NULL")
        .toArray()
        .map((r) => r.chat_id as string);

      this.ctx.storage.sql.exec("DELETE FROM share_members WHERE user_id = ?", userId);
      this.ctx.storage.sql.exec("DELETE FROM org_notifications WHERE recipient_user_id = ?", userId);
      this.ctx.storage.sql.exec("DELETE FROM org_chat_visits WHERE user_id = ?", userId);

      const modified = new Set<string>(memberChats);
      const deletedRootIds = new Set<string>();
      const grantSyncsByChat = new Map<string, { ownerUserId: string; grants: ControlGrant[] }>();
      const pushGrantUpdate = (chatId: string, ownerUserId: string, list: readonly ControlGrant[]) => {
        if (list.length === 0) return;
        const entry = grantSyncsByChat.get(chatId) ?? { ownerUserId, grants: [] };
        entry.grants.push(...list);
        grantSyncsByChat.set(chatId, entry);
      };

      const purgedShareResults: Array<{
        readonly snapshot: PurgedShareSnapshot;
        readonly updatedRoot: ShareRow;
        readonly updatedChildren: Map<string, ShareRow>;
        readonly purgedUsers: Set<string>;
      }> = [];

      if (accountPurged) {
        const snapshotByChat = new Map(purgedSnapshots.map((s) => [s.share.chat_id, s]));
        for (const owned of ownedRows) {
          if (owned.host_kind !== "local" && owned.host_kind !== "personal_cloud") continue;
          const liveRow = this.readShareRow(owned.chat_id);
          if (!liveRow || liveRow.deleted_at !== null) continue;
          const snap =
            snapshotByChat.get(owned.chat_id) ??
            (() => {
              const fallbackChildIds = this.collectCascadeChildIds(owned.chat_id);
              return {
                share: liveRow,
                childIds: fallbackChildIds,
                subagentIds: this.listSubagentIdsForRoots([owned.chat_id, ...fallbackChildIds]),
                beforeRoles: new Map<string, ShareRole | null>(),
                childSnapshots: []
              };
            })();
          const allTargets = [owned.chat_id, ...snap.childIds];
          const allRoomTargets = [...new Set([...allTargets, ...snap.subagentIds])];
          const rootAclVersion = this.nextAclVersionFor(owned.chat_id, liveRow);
          this.recordMaxAclVersion(owned.chat_id, rootAclVersion);
          this.ctx.storage.sql.exec(
            "UPDATE shares SET deleted_at = ?, acl_version = ?, updated_at = ? WHERE chat_id = ?",
            now,
            rootAclVersion,
            now,
            owned.chat_id
          );
          const updatedChildren = new Map<string, ShareRow>();
          for (const cid of snap.childIds) {
            const childRow = this.readShareRow(cid);
            if (childRow && childRow.deleted_at === null) {
              const childAclVersion = Math.max(this.nextAclVersionFor(cid, childRow), rootAclVersion);
              this.recordMaxAclVersion(cid, childAclVersion);
              this.ctx.storage.sql.exec(
                "UPDATE shares SET deleted_at = ?, acl_version = ?, updated_at = ? WHERE chat_id = ?",
                now,
                childAclVersion,
                now,
                cid
              );
              const freshChild = this.readShareRow(cid);
              if (freshChild) updatedChildren.set(cid, freshChild);
              deletedRootIds.add(cid);
            }
          }
          const { purgedUsers, deletedGrantsByChat } = this.purgeChatStateInTx(allRoomTargets, now);
          for (const [gChatId, grants] of deletedGrantsByChat) {
            pushGrantUpdate(gChatId, userId, grants);
          }
          for (const cid of allTargets) {
            this.ctx.storage.sql.exec(
              "DELETE FROM share_children WHERE root_chat_id = ? OR parent_chat_id = ? OR child_chat_id = ?",
              cid,
              cid,
              cid
            );
            this.ctx.storage.sql.exec("DELETE FROM share_subagents WHERE root_chat_id = ?", cid);
          }
          for (const sid of snap.subagentIds) {
            this.ctx.storage.sql.exec("DELETE FROM share_subagents WHERE child_chat_id = ?", sid);
          }
          deletedRootIds.add(owned.chat_id);
          purgedShareResults.push({
            snapshot: snap,
            updatedRoot: this.readShareRow(owned.chat_id)!,
            updatedChildren,
            purgedUsers
          });
        }
      }

      for (const owned of ownedRows) {
        if (deletedRootIds.has(owned.chat_id)) continue;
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
        if (ownedRows.some((o) => o.chat_id === chatId) || deletedRootIds.has(chatId)) continue;
        this.ctx.storage.sql.exec(
          "UPDATE shares SET acl_version = acl_version + 1, updated_at = ? WHERE chat_id = ? AND deleted_at IS NULL",
          now,
          chatId
        );
      }

      const allAffected = new Set<string>([...modified, ...wholeOrgChats]);
      for (const deletedId of deletedRootIds) {
        modified.delete(deletedId);
        allAffected.delete(deletedId);
      }

      const revokedUserGrants = this.terminateControlGrantsInTx({
        userId,
        status: "revoked",
        reason: "membership_revoked",
        now
      });
      for (const g of revokedUserGrants.updated) {
        const s = this.readShareRow(g.chatId);
        if (s) pushGrantUpdate(g.chatId, s.owner_user_id, [g]);
      }
      if (!accountPurged) {
        for (const owned of ownedRows) {
          if (owned.host_kind === "local" || owned.host_kind === "personal_cloud") {
            const frozenGrants = this.terminateControlGrantsInTx({
              chatId: owned.chat_id,
              status: "expired",
              reason: "share_frozen",
              now
            });
            pushGrantUpdate(owned.chat_id, userId, frozenGrants.updated);
          }
        }
      }
      for (const affectedChatId of modified) {
        const updatedRow = this.readShareRow(affectedChatId);
        if (updatedRow) this.recordMaxAclVersion(affectedChatId, updatedRow.acl_version);
      }
      return {
        skipped: false as const,
        nextEpoch: epoch,
        modifiedChatIds: [...modified],
        allAffectedChatIds: [...allAffected],
        grantSyncsByChat: [...grantSyncsByChat.entries()],
        purgedShareResults
      };
    });

    if (txResult.skipped) {
      return txResult.nextEpoch;
    }

    const { nextEpoch, modifiedChatIds, allAffectedChatIds, grantSyncsByChat, purgedShareResults } = txResult;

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
    const chatPurgeTargets: Array<{ readonly chatId: string; readonly ownerUserId: string }> = [];

    const purgedGrantExtraTargets = new Map<string, string[]>();
    for (const purged of purgedShareResults) {
      const { snapshot, updatedRoot, updatedChildren, purgedUsers } = purged;
      const rootChatId = updatedRoot.chat_id;
      const childIds = snapshot.childIds;
      const allTargets = [rootChatId, ...childIds];
      purgedGrantExtraTargets.set(rootChatId, [...childIds, ...snapshot.subagentIds]);
      for (const cid of childIds) {
        purgedGrantExtraTargets.set(
          cid,
          snapshot.subagentIds.filter((sid) => (sid.split("--sub--", 1)[0] || sid) === cid)
        );
      }
      for (const cid of allTargets) this.isolated.delete(cid);

      this.broadcastShareDelta(rootChatId, orgId, snapshot.beforeRoles, updatedRoot, [], {
        reason: "chat_deleted",
        childChatIds: childIds
      });
      for (const childSnap of snapshot.childSnapshots) {
        const updatedChild = updatedChildren.get(childSnap.share.chat_id);
        if (updatedChild) {
          this.broadcastShareDelta(childSnap.share.chat_id, orgId, childSnap.beforeRoles, updatedChild, [], {
            reason: "chat_deleted",
            childChatIds: []
          });
        }
      }

      const notifyUsers = new Set<string>([...purgedUsers, ...snapshot.beforeRoles.keys()]);
      for (const childSnap of snapshot.childSnapshots) {
        for (const uid of childSnap.beforeRoles.keys()) notifyUsers.add(uid);
      }
      for (const uid of notifyUsers) {
        if (this.isRevoked(uid)) continue;
        const unreadCount = this.countUnreadNotifications(uid);
        for (const cid of allTargets) {
          this.sendNotificationsSyncToUser(uid, { unreadCount, clearedChatId: cid });
        }
      }

      const rootSyncTargets = [
        rootChatId,
        ...childIds.filter((cid) => !updatedChildren.has(cid)),
        ...snapshot.subagentIds
      ];
      syncTasks.push(
        this.pushChatAclSync(
          rootSyncTargets,
          orgId,
          this.syncPayloadForShare(updatedRoot, [], userId, "chat_deleted")
        )
      );
      for (const [cid, updatedChild] of updatedChildren) {
        syncTasks.push(
          this.pushChatAclSync([cid], orgId, this.syncPayloadForShare(updatedChild, [], userId, "chat_deleted"))
        );
      }

      peerRevocations.push({
        ...(updatedRoot.host_device_id ? { deviceId: updatedRoot.host_device_id } : {}),
        chatId: rootChatId,
        childChatIds: [...childIds, ...snapshot.subagentIds],
        ownerUserId: updatedRoot.owner_user_id,
        body: { chatId: updatedRoot.root_chat_id, reason: "chat_deleted" }
      });
      for (const [, updatedChild] of updatedChildren) {
        if (updatedChild.host_device_id && updatedChild.host_device_id !== updatedRoot.host_device_id) {
          peerRevocations.push({
            deviceId: updatedChild.host_device_id,
            ownerUserId: updatedChild.owner_user_id,
            body: { chatId: updatedChild.root_chat_id, reason: "chat_deleted" }
          });
        }
      }

      const allRoomTargets = [...new Set([...allTargets, ...snapshot.subagentIds])];
      for (const cid of allRoomTargets) {
        const parentCid = cid.split("--sub--", 1)[0] || cid;
        const childShare = updatedChildren.get(cid) ?? updatedChildren.get(parentCid);
        chatPurgeTargets.push({
          chatId: cid,
          ownerUserId: childShare?.owner_user_id ?? updatedRoot.owner_user_id
        });
      }
    }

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

    for (const chatId of allAffectedChatIds) {
      const share = this.readShareRow(chatId);
      if (!share || share.deleted_at !== null) continue;
      const members = this.readShareMembers(chatId);
      const childIds = this.listFanoutChildIdsForRoot(chatId);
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
    for (const [grantChatId, entry] of grantSyncsByChat) {
      if (!this.hasDirectDrivers(grantChatId)) this.isolated.delete(grantChatId);
      syncTasks.push(
        this.pushControlGrantSync(
          grantChatId,
          orgId,
          entry.ownerUserId,
          entry.grants,
          purgedGrantExtraTargets.get(grantChatId) ?? []
        )
      );
    }
    syncTasks.push(this.revokePeerSockets(peerRevocations, orgId));
    await Promise.allSettled(syncTasks);
    if (chatPurgeTargets.length > 0) {
      await this.purgeChatRooms(chatPurgeTargets, orgId, "chat_deleted");
    }

    return nextEpoch;
  }

  clearRevocation(userId: string): void {
    if (this.checkPurged()) return;
    this.ctx.storage.sql.exec("DELETE FROM revocations WHERE user_id = ?", userId);
  }

  async purgeOrg(): Promise<void> {
    if (this.checkPurged()) return;
    const orgId = this.getMeta(ORG_ID_META_KEY) ?? "";
    const activeShares = this.ctx.storage.sql
      .exec("SELECT * FROM shares WHERE deleted_at IS NULL")
      .toArray() as unknown as ShareRow[];
    if (activeShares.length > 0) {
      const now = Date.now();
      const syncTasks: Promise<void>[] = [];
      for (const share of activeShares) {
        const targets = [share.chat_id, ...this.listFanoutChildIdsForRoot(share.chat_id)];
        const deletedShare: ShareRow = {
          ...share,
          deleted_at: now,
          acl_version: this.nextAclVersionFor(share.chat_id, share)
        };
        syncTasks.push(
          this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(deletedShare, [], undefined, "org_deleted"))
        );
      }
      await Promise.allSettled(syncTasks);
    }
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
          unreadNotifications: this.listUnreadNotifications(userId, 50),
          unreadCount: this.countUnreadNotifications(userId),
          visits: this.listVisitsForUser(userId),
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
      const priorPolicies = this.readPolicies();
      const policies = this.updatePolicies(patch, userId);
      this.broadcast({ type: "policy_update", policies });
      const revocations: Array<{
        readonly deviceId?: string;
        readonly chatId?: string;
        readonly childChatIds?: readonly string[];
        readonly ownerUserId: string;
        readonly body: { readonly chatId?: string; readonly excludeUserIds?: readonly string[]; readonly reason?: string };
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
          const { updated: revokedGrants, clearedUsers } = this.ctx.storage.transactionSync(() =>
            this.terminateControlGrantsInTx({
              chatId: s.chat_id,
              status: "revoked",
              reason: "policy_denied",
              actorUserId: userId,
              now: Date.now()
            })
          );
          for (const uid of clearedUsers) {
            this.sendNotificationsSyncToUser(uid, {
              unreadCount: this.countUnreadNotifications(uid),
              clearedChatId: s.chat_id
            });
          }
          if (revokedGrants.length > 0) {
            syncs.push(this.pushControlGrantSync(s.chat_id, orgId, s.owner_user_id, revokedGrants));
          }
          if (s.org_role === "driver" || members.some(m => m.role === "driver")) {
            const before = this.snapshotSocketRoles(s, members, priorPolicies.allowWholeOrgShare);
            const version = this.nextAclVersionFor(s.chat_id, s);
            this.ctx.storage.sql.exec("UPDATE share_members SET role = 'viewer' WHERE chat_id = ? AND role = 'driver'", s.chat_id);
            this.ctx.storage.sql.exec(
              "UPDATE shares SET org_role = CASE WHEN org_role = 'driver' THEN 'viewer' ELSE org_role END, acl_version = ? WHERE chat_id = ?",
              version, s.chat_id
            );
            this.recordMaxAclVersion(s.chat_id, version);
            const saved = this.readShareRow(s.chat_id)!;
            const updated = this.readShareMembers(s.chat_id);
            const purgedUsers = this.ctx.storage.transactionSync(() =>
              this.purgeInaccessibleDataForChat(s.chat_id, saved, updated)
            );
            for (const uid of purgedUsers) {
              this.sendNotificationsSyncToUser(uid, {
                unreadCount: this.countUnreadNotifications(uid),
                clearedChatId: s.chat_id
              });
            }
            this.broadcastShareDelta(s.chat_id, orgId, before, saved, updated);
            syncs.push(this.pushChatAclSync([s.chat_id, ...this.listFanoutChildIdsForRoot(s.chat_id)], orgId, this.syncPayloadForShare(saved, updated)));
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
            "SELECT * FROM shares WHERE deleted_at IS NULL AND org_role != 'none'"
          )
          .toArray() as unknown as ShareRow[];
        const orgPolicySyncs: Promise<void>[] = [];
        for (const s of orgShares) {
          const members = this.readShareMembers(s.chat_id);
          const before = this.snapshotSocketRoles(s, members, priorPolicies.allowWholeOrgShare);
          const now = Date.now();
          const { updated: revokedGrants, clearedUsers } = this.ctx.storage.transactionSync(() =>
            this.terminateControlGrantsInTx({
              chatId: s.chat_id,
              excludeUserIds: [s.owner_user_id, ...members.map((m) => m.userId)],
              status: "revoked",
              reason: "policy_denied",
              actorUserId: userId,
              now
            })
          );
          for (const uid of clearedUsers) {
            this.sendNotificationsSyncToUser(uid, {
              unreadCount: this.countUnreadNotifications(uid),
              clearedChatId: s.chat_id
            });
          }
          if (revokedGrants.length > 0) {
            orgPolicySyncs.push(this.pushControlGrantSync(s.chat_id, orgId, s.owner_user_id, revokedGrants));
          }
          const version = this.nextAclVersionFor(s.chat_id, s);
          this.ctx.storage.sql.exec(
            "UPDATE shares SET org_role = 'none', acl_version = ? WHERE chat_id = ?",
            version,
            s.chat_id
          );
          this.recordMaxAclVersion(s.chat_id, version);
          const saved = this.readShareRow(s.chat_id)!;
          const updated = this.readShareMembers(s.chat_id);
          const purgedUsers = this.ctx.storage.transactionSync(() =>
            this.purgeInaccessibleDataForChat(s.chat_id, saved, updated)
          );
          for (const uid of purgedUsers) {
            this.sendNotificationsSyncToUser(uid, {
              unreadCount: this.countUnreadNotifications(uid),
              clearedChatId: s.chat_id
            });
          }
          if (!this.hasDirectDrivers(s.chat_id)) this.isolated.delete(s.chat_id);
          this.broadcastShareDelta(s.chat_id, orgId, before, saved, updated);
          const childIds = this.listFanoutChildIdsForRoot(s.chat_id);
          orgPolicySyncs.push(
            this.pushChatAclSync([s.chat_id, ...childIds], orgId, this.syncPayloadForShare(saved, updated))
          );
          revocations.push({
            chatId: s.chat_id,
            childChatIds: childIds,
            ownerUserId: s.owner_user_id,
            body: {
              chatId: s.root_chat_id,
              excludeUserIds: [s.owner_user_id, ...updated.map((m) => m.userId)],
              reason: "policy_denied"
            }
          });
          if (s.host_device_id) {
            const allowedDeviceUsers = [
              s.owner_user_id,
              ...updated
                .filter(
                  (m) =>
                    m.role === "driver" ||
                    this.readActiveControlGrantForUser(s.chat_id, m.userId, now, saved) !== null
                )
                .map((m) => m.userId)
            ];
            revocations.push({
              deviceId: s.host_device_id,
              ownerUserId: s.owner_user_id,
              body: {
                chatId: s.root_chat_id,
                excludeUserIds: allowedDeviceUsers,
                reason: "policy_denied"
              }
            });
          }
        }
        await Promise.all(orgPolicySyncs);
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

    if (url.pathname === "/internal/chat-deleted" && request.method === "POST") {
      return this.handleInternalChatDeleted(request, userId, orgId);
    }

    if (url.pathname === "/internal/chat-archived" && request.method === "POST") {
      return this.handleInternalChatArchived(request, userId, orgId);
    }

    if (url.pathname === "/shares" && request.method === "GET") {
      if (!isRunner) await this.repairViewerInvites(request, orgId, userId);
      return json({ shares: this.listVisibleShares(userId, orgId) });
    }

    if (url.pathname === "/shares/children" && request.method === "POST") {
      return this.handleRegisterChild(request, userId, orgId);
    }

    const shareChildDeleteMatch = url.pathname.match(/^\/shares\/children\/([A-Za-z0-9_-]{1,128})$/);
    if (shareChildDeleteMatch && request.method === "DELETE") {
      return this.handleDeleteChild(request, url, shareChildDeleteMatch[1]!, userId, orgId);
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

    const pendingDecisionDeleteMatch = url.pathname.match(
      /^\/shares\/([A-Za-z0-9_-]{1,128})\/pending-decision\/([A-Za-z0-9_.:-]{1,128})$/
    );
    if (pendingDecisionDeleteMatch && request.method === "DELETE") {
      return this.handleDeletePendingDecisionHttp(
        pendingDecisionDeleteMatch[1]!,
        pendingDecisionDeleteMatch[2]!,
        userId,
        isRunner
      );
    }

    const pendingDecisionMatch = url.pathname.match(/^\/shares\/([A-Za-z0-9_-]{1,128})\/pending-decision$/);
    if (pendingDecisionMatch && request.method === "POST") {
      return this.handlePostPendingDecisionHttp(request, pendingDecisionMatch[1]!, userId, isRunner);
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
        return this.handleDeleteShare(request, url, chatId, userId, orgId, hintedAdmin);
      }
    }

    if (url.pathname === "/notifications" && request.method === "GET") {
      const limitRaw = url.searchParams.get("limit");
      let limit = 50;
      if (limitRaw !== null) {
        const parsedLimit = Number.parseInt(limitRaw, 10);
        if (!Number.isFinite(parsedLimit) || parsedLimit < 1) {
          return json({ error: "invalid", message: "Invalid limit." }, 400);
        }
        limit = Math.min(parsedLimit, 100);
      }
      const beforeCreatedRaw = url.searchParams.get("beforeCreatedAt");
      let beforeCreatedAt: number | undefined;
      if (beforeCreatedRaw !== null && beforeCreatedRaw !== "") {
        const parsedBefore = Number.parseInt(beforeCreatedRaw, 10);
        if (!Number.isFinite(parsedBefore) || parsedBefore < 0) {
          return json({ error: "invalid", message: "Invalid beforeCreatedAt." }, 400);
        }
        beforeCreatedAt = parsedBefore;
      }
      const beforeIdRaw = url.searchParams.get("beforeId");
      const beforeId =
        beforeIdRaw && ID_RE.test(beforeIdRaw) ? beforeIdRaw : undefined;
      const unreadOnly = url.searchParams.get("unreadOnly") === "1" || url.searchParams.get("unreadOnly") === "true";
      const kindRaw = url.searchParams.get("kind");
      let kinds: Set<string> | undefined;
      if (kindRaw && kindRaw.trim().length > 0) {
        kinds = new Set(
          kindRaw
            .split(",")
            .map((k) => k.trim())
            .filter((k) => k.length > 0)
        );
      }
      const page = this.listNotificationsPage(userId, {
        limit,
        beforeCreatedAt,
        beforeId,
        unreadOnly,
        kinds
      });
      const unreadCount = this.countUnreadNotifications(userId);
      return json({
        notifications: page.notifications,
        unreadCount,
        hasMore: page.hasMore,
        nextCursor: page.nextCursor
      });
    }

    if (url.pathname === "/notifications/read-all" && request.method === "POST") {
      return this.handleMarkAllNotificationsReadHttp(request, userId);
    }

    const notifReadMatch = url.pathname.match(/^\/notifications\/([A-Za-z0-9_-]{1,128})\/read$/);
    if (notifReadMatch && request.method === "POST") {
      const id = notifReadMatch[1]!;
      const existing = this.ctx.storage.sql
        .exec("SELECT * FROM org_notifications WHERE id = ? AND recipient_user_id = ?", id, userId)
        .toArray()[0] as unknown as NotificationRow | undefined;
      if (!existing || !this.canReadNotificationRow(userId, existing)) {
        return json({ error: "not_found" }, 404);
      }
      const now = Date.now();
      const updated = this.ctx.storage.sql
        .exec(
          "UPDATE org_notifications SET read_at = COALESCE(read_at, ?) WHERE id = ? AND recipient_user_id = ? RETURNING read_at",
          now,
          id,
          userId
        )
        .toArray()[0] as { read_at: number } | undefined;
      if (!updated) return json({ error: "not_found" }, 404);
      const unreadCount = this.countUnreadNotifications(userId);
      this.sendNotificationsSyncToUser(userId, {
        unreadCount,
        readIds: [id],
        readAt: updated.read_at
      });
      return json({ ok: true, id, readAt: updated.read_at, unreadCount });
    }

    if (url.pathname === "/visits" && request.method === "GET") {
      return json({ visits: this.listVisitsForUser(userId) });
    }

    const visitMatch = url.pathname.match(/^\/visits\/([A-Za-z0-9_-]{1,128})$/);
    if (visitMatch && request.method === "PUT") {
      return this.handlePutChatVisitHttp(request, visitMatch[1]!, userId);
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

    for (const key of ["localTerminalOptIn", "localWriteOptIn", "ownerOnlyApprovals", "frozen", "archived"] as const) {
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
    const archived =
      (raw.archived as boolean | undefined) ?? (activeExisting ? (activeExisting.archived ?? 0) !== 0 : false);
    const hostChanged = Boolean(
      activeExisting &&
        (activeExisting.host_device_id !== hostDeviceId || activeExisting.host_kind !== hostKind)
    );
    const supportsControlGrants =
      typeof raw.supportsControlGrants === "boolean"
        ? raw.supportsControlGrants
        : hostChanged
          ? false
          : activeExisting
            ? (activeExisting.supports_control_grants ?? 0) !== 0
            : false;

    let ownerDrivenReason: OwnerDrivenReason | null;
    if (raw.ownerDrivenReason === undefined) {
      ownerDrivenReason =
        hostChanged || hostKind === "org_cloud"
          ? null
          : activeExisting
            ? shareOwnerDrivenReason(activeExisting)
            : null;
    } else if (raw.ownerDrivenReason === null || raw.ownerDrivenReason === "") {
      ownerDrivenReason = null;
    } else if (isOwnerDrivenReason(raw.ownerDrivenReason)) {
      if (hostKind === "org_cloud") {
        return json(
          { error: "invalid_owner_driven_reason", message: "Org Cloud sessions cannot set ownerDrivenReason." },
          400
        );
      }
      ownerDrivenReason = raw.ownerDrivenReason;
    } else {
      return json(
        { error: "invalid_owner_driven_reason", message: "Invalid ownerDrivenReason." },
        400
      );
    }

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

    const existingDrivers = new Set(existingMembers.filter(m => m.role === "driver").map(m => m.userId));
    const grantingDriver = (orgRole === "driver" && activeExisting?.org_role !== "driver") ||
      effectiveMemberRoles.some(m => m.role === "driver" && !existingDrivers.has(m.userId));
    if (ownerDrivenReason !== null && grantingDriver) {
      return json(providerTosOwnerOnlyError(ownerDrivenReason), 403);
    }

    const invited = new Set(activeExisting ? existingMembers.map((m) => m.userId) : []);
    if (
      (orgRole === "driver" && (!activeExisting || activeExisting.org_role === "none")) ||
      validatedMembers?.some((m) => m.role === "driver" && !invited.has(m.userId))
    ) {
      return json({ error: "viewer_first", message: "Share as Viewer before promoting to Driver." }, 403);
    }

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
    const grantUpdates: ControlGrant[] = [];
    const grantClearedUsers = new Set<string>();
    this.ctx.storage.transactionSync(() => {
      this.recordMaxAclVersion(chatId, nextAclVersion);
      this.ctx.storage.sql.exec(
        `INSERT INTO shares (
           chat_id, root_chat_id, owner_user_id, host_device_id, host_kind,
           space_id, repo_id, github_repo, branch, title, org_role,
           local_terminal_opt_in, local_write_opt_in, owner_only_approvals,
           frozen, archived, acl_version, updated_at, deleted_at, supports_control_grants,
           owner_driven_reason
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?)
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
           archived = excluded.archived,
           acl_version = excluded.acl_version,
           updated_at = excluded.updated_at,
           deleted_at = NULL,
           supports_control_grants = excluded.supports_control_grants,
           owner_driven_reason = excluded.owner_driven_reason`,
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
        archived ? 1 : 0,
        nextAclVersion,
        now,
        supportsControlGrants ? 1 : 0,
        ownerDrivenReason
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
    const savedOwnerDrivenReason = shareOwnerDrivenReason(saved);
    const purgedUsers = this.ctx.storage.transactionSync(() => {
      if (saved.frozen !== 0) {
        const res = this.terminateControlGrantsInTx({
          chatId,
          status: "expired",
          reason: "share_frozen",
          now
        });
        grantUpdates.push(...res.updated);
        for (const u of res.clearedUsers) grantClearedUsers.add(u);
      } else if ((saved.archived ?? 0) !== 0) {
        const res = this.terminateControlGrantsInTx({
          chatId,
          status: "expired",
          reason: "share_archived",
          now
        });
        grantUpdates.push(...res.updated);
        for (const u of res.clearedUsers) grantClearedUsers.add(u);
      } else if (hostChanged) {
        const res = this.terminateControlGrantsInTx({
          chatId,
          status: "expired",
          reason: "host_incompatible",
          now
        });
        grantUpdates.push(...res.updated);
        for (const u of res.clearedUsers) grantClearedUsers.add(u);
      } else if (savedOwnerDrivenReason !== null) {
        const res = this.terminateControlGrantsInTx({
          chatId,
          status: "expired",
          reason: "policy_denied",
          now
        });
        grantUpdates.push(...res.updated);
        for (const u of res.clearedUsers) grantClearedUsers.add(u);
      } else if ((saved.supports_control_grants ?? 0) === 0) {
        const res = this.terminateControlGrantsInTx({
          chatId,
          status: "expired",
          reason: "host_incompatible",
          now
        });
        grantUpdates.push(...res.updated);
        for (const u of res.clearedUsers) grantClearedUsers.add(u);
      } else {
        const activeRows = this.ctx.storage.sql
          .exec(
            "SELECT DISTINCT requester_user_id FROM control_grants WHERE chat_id = ? AND status IN ('pending', 'approved')",
            chatId
          )
          .toArray() as Array<{ requester_user_id: string }>;
        for (const row of activeRows) {
          const uid = row.requester_user_id;
          const afterRole = this.resolveRoleForShareRow(saved, savedMembers, uid);
          const beforeRole = activeExisting
            ? this.resolveRoleForShareRow(activeExisting, existingMembers, uid)
            : null;
          if (afterRole === null || (beforeRole === "driver" && afterRole === "viewer")) {
            const res = this.terminateControlGrantsInTx({
              chatId,
              userId: uid,
              status: "revoked",
              reason: "role_changed",
              actorUserId: userId,
              now
            });
            grantUpdates.push(...res.updated);
            for (const u of res.clearedUsers) grantClearedUsers.add(u);
          } else if (afterRole === "driver" || afterRole === "owner") {
            const res = this.terminateControlGrantsInTx({
              chatId,
              userId: uid,
              status: "expired",
              reason: "superseded",
              now
            });
            grantUpdates.push(...res.updated);
            for (const u of res.clearedUsers) grantClearedUsers.add(u);
          }
        }
      }
      return this.purgeInaccessibleDataForChat(chatId, saved, savedMembers);
    });
    if (!this.hasDirectDrivers(chatId)) this.isolated.delete(chatId);

    this.broadcastShareDelta(chatId, orgId, beforeRoles, saved, savedMembers);
    for (const uid of new Set([...purgedUsers, ...grantClearedUsers])) {
      this.sendNotificationsSyncToUser(uid, {
        unreadCount: this.countUnreadNotifications(uid),
        clearedChatId: chatId
      });
    }
    for (const note of createdNotifications) {
      this.sendNotificationToUser(note);
    }
    this.dispatchSharePushNotifications(orgId, createdNotifications);

    const childIds = this.listFanoutChildIdsForRoot(chatId);
    const targets = [chatId, ...childIds];
    await this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(saved, savedMembers));
    if (grantUpdates.length > 0) {
      await this.pushControlGrantSync(chatId, orgId, saved.owner_user_id, grantUpdates);
    }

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
          readonly onlyTemporary?: boolean;
          readonly reason?: string;
        };
      }> = [];
      const becameFrozen = activeExisting.frozen === 0 && saved.frozen !== 0;
      const becameArchived = (activeExisting.archived ?? 0) === 0 && (saved.archived ?? 0) !== 0;
      const tightenedNonCloud =
        saved.host_kind !== "org_cloud" &&
        ((activeExisting.local_write_opt_in !== 0 && !localWriteOptIn) ||
          (activeExisting.local_terminal_opt_in !== 0 && !localTerminalOptIn) ||
          (activeExisting.owner_only_approvals === 0 && ownerOnlyApprovals));

      if (becameFrozen || becameArchived) {
        revocations.push({
          ...(saved.host_device_id ? { deviceId: saved.host_device_id } : {}),
          chatId,
          childChatIds: childIds,
          ownerUserId: saved.owner_user_id,
          body: {
            chatId: saved.root_chat_id,
            ...(becameArchived && !becameFrozen ? { reason: "share_archived" } : {})
          }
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
            body: { chatId: saved.root_chat_id, reason: "host_changed" }
          });
        }
        if (savedOwnerDrivenReason !== null && saved.host_device_id) {
          revocations.push({
            deviceId: saved.host_device_id,
            ownerUserId: saved.owner_user_id,
            body: {
              chatId: saved.root_chat_id,
              excludeUserIds: [saved.owner_user_id],
              reason: "policy_denied"
            }
          });
        } else if (
          (hostChanged || (saved.supports_control_grants ?? 0) === 0) &&
          saved.host_device_id
        ) {
          revocations.push({
            deviceId: saved.host_device_id,
            ownerUserId: saved.owner_user_id,
            body: {
              chatId: saved.root_chat_id,
              onlyTemporary: true,
              reason: hostChanged ? "host_changed" : "incompatible_host"
            }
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

  private async parseDeleteShareOptions(
    request: Request,
    url: URL
  ): Promise<
    | { readonly ok: true; readonly reason: "chat_deleted" | "unshared"; readonly purgeRoom: boolean }
    | { readonly ok: false; readonly response: Response }
  > {
    let rawReason: unknown = url.searchParams.get("reason") ?? undefined;
    const rawPurgeParam = url.searchParams.get("purgeRoom");
    let purgeRoom: boolean | undefined;
    if (rawPurgeParam !== null) {
      if (rawPurgeParam === "1" || rawPurgeParam === "true") purgeRoom = true;
      else if (rawPurgeParam === "0" || rawPurgeParam === "false") purgeRoom = false;
      else return { ok: false, response: json({ error: "invalid", message: "Invalid purgeRoom query param." }, 400) };
    }
    const rawText = await request.text();
    if (rawText.trim().length > 0) {
      if (rawText.length > 4096) {
        return { ok: false, response: json({ error: "too_large" }, 413) };
      }
      let parsed: unknown;
      try {
        parsed = JSON.parse(rawText);
      } catch {
        return { ok: false, response: json({ error: "invalid", message: "Malformed JSON body." }, 400) };
      }
      if (!isPlainObject(parsed)) {
        return { ok: false, response: json({ error: "invalid", message: "Expected JSON object." }, 400) };
      }
      if (parsed.reason !== undefined && rawReason === undefined) {
        rawReason = parsed.reason;
      }
      if (parsed.purgeRoom !== undefined) {
        if (typeof parsed.purgeRoom !== "boolean") {
          return { ok: false, response: json({ error: "invalid", message: "purgeRoom must be boolean." }, 400) };
        }
        if (purgeRoom === undefined) purgeRoom = parsed.purgeRoom;
      }
    }
    let reason: "chat_deleted" | "unshared" = "unshared";
    if (rawReason !== undefined) {
      if (rawReason !== "chat_deleted" && rawReason !== "unshared") {
        return { ok: false, response: json({ error: "invalid", message: "Invalid reason." }, 400) };
      }
      reason = rawReason;
    }
    return { ok: true, reason, purgeRoom: Boolean(purgeRoom) };
  }

  private async executeDeleteShareCascade(
    share: ShareRow,
    orgId: string,
    opts: { readonly reason: "chat_deleted" | "unshared"; readonly purgeRoom: boolean }
  ): Promise<{ readonly aclVersion: number; readonly childIds: string[] }> {
    const chatId = share.chat_id;
    const existingMembers = this.readShareMembers(chatId);
    const beforeRoles = this.snapshotSocketRoles(share, existingMembers);
    const childIds = this.collectCascadeChildIds(chatId);
    const allTargets = [chatId, ...childIds];
    const subagentIds = this.listSubagentIdsForRoots(allTargets);
    const allRoomTargets = [...new Set([...allTargets, ...subagentIds])];

    const childSnapshots: Array<{
      readonly share: ShareRow;
      readonly beforeRoles: Map<string, ShareRole | null>;
    }> = [];
    for (const cid of childIds) {
      const childShare = this.readShareRow(cid);
      if (childShare && childShare.deleted_at === null) {
        childSnapshots.push({
          share: childShare,
          beforeRoles: this.snapshotSocketRoles(childShare, this.readShareMembers(cid))
        });
      }
    }

    const now = Date.now();
    const nextAclVersion = this.nextAclVersionFor(chatId, share);

    const deleteOutcome = this.ctx.storage.transactionSync(() => {
      this.recordMaxAclVersion(chatId, nextAclVersion);
      this.ctx.storage.sql.exec(
        "UPDATE shares SET deleted_at = ?, acl_version = ?, updated_at = ? WHERE chat_id = ?",
        now,
        nextAclVersion,
        now,
        chatId
      );
      const updatedChildren = new Map<string, ShareRow>();
      for (const cid of childIds) {
        const childShare = this.readShareRow(cid);
        if (childShare && childShare.deleted_at === null) {
          const childNextVer = Math.max(this.nextAclVersionFor(cid, childShare), nextAclVersion);
          this.recordMaxAclVersion(cid, childNextVer);
          this.ctx.storage.sql.exec(
            "UPDATE shares SET deleted_at = ?, acl_version = ?, updated_at = ? WHERE chat_id = ?",
            now,
            childNextVer,
            now,
            cid
          );
          const freshChild = this.readShareRow(cid);
          if (freshChild) updatedChildren.set(cid, freshChild);
        }
      }
      const { purgedUsers, deletedGrantsByChat } = this.purgeChatStateInTx(allRoomTargets, now);
      for (const cid of allTargets) {
        this.ctx.storage.sql.exec(
          "DELETE FROM share_children WHERE root_chat_id = ? OR parent_chat_id = ? OR child_chat_id = ?",
          cid,
          cid,
          cid
        );
        this.ctx.storage.sql.exec("DELETE FROM share_subagents WHERE root_chat_id = ?", cid);
      }
      for (const sid of subagentIds) {
        this.ctx.storage.sql.exec("DELETE FROM share_subagents WHERE child_chat_id = ?", sid);
      }
      return { purgedUsers, deletedGrantsByChat, updatedChildren };
    });

    const updated = this.readShareRow(chatId)!;
    for (const cid of allTargets) this.isolated.delete(cid);

    this.broadcastShareDelta(chatId, orgId, beforeRoles, updated, [], {
      reason: opts.reason,
      childChatIds: childIds
    });
    for (const childSnap of childSnapshots) {
      const updatedChild = deleteOutcome.updatedChildren.get(childSnap.share.chat_id);
      if (updatedChild) {
        this.broadcastShareDelta(childSnap.share.chat_id, orgId, childSnap.beforeRoles, updatedChild, [], {
          reason: opts.reason,
          childChatIds: []
        });
      }
    }

    const notifyUsers = new Set<string>([...deleteOutcome.purgedUsers, ...beforeRoles.keys()]);
    for (const childSnap of childSnapshots) {
      for (const uid of childSnap.beforeRoles.keys()) notifyUsers.add(uid);
    }
    for (const uid of notifyUsers) {
      const unreadCount = this.countUnreadNotifications(uid);
      for (const cid of allTargets) {
        this.sendNotificationsSyncToUser(uid, {
          unreadCount,
          clearedChatId: cid
        });
      }
    }

    const rootSyncTargets = [
      chatId,
      ...childIds.filter((cid) => !deleteOutcome.updatedChildren.has(cid)),
      ...subagentIds
    ];
    await this.pushChatAclSync(
      rootSyncTargets,
      orgId,
      this.syncPayloadForShare(updated, [], undefined, opts.reason)
    );
    for (const [cid, updatedChild] of deleteOutcome.updatedChildren) {
      await this.pushChatAclSync(
        [cid],
        orgId,
        this.syncPayloadForShare(updatedChild, [], undefined, opts.reason)
      );
    }

    for (const [gChatId, grants] of deleteOutcome.deletedGrantsByChat) {
      const ownerForGrant =
        deleteOutcome.updatedChildren.get(gChatId)?.owner_user_id ?? updated.owner_user_id;
      const extraTargets =
        gChatId === chatId
          ? [...childIds, ...subagentIds]
          : subagentIds.filter((sid) => (sid.split("--sub--", 1)[0] || sid) === gChatId);
      await this.pushControlGrantSync(gChatId, orgId, ownerForGrant, grants, extraTargets);
    }

    const peerReason = opts.reason === "chat_deleted" ? "chat_deleted" : "peer_access_revoked";
    const peerRevocations: Array<{
      readonly deviceId?: string;
      readonly chatId?: string;
      readonly childChatIds?: readonly string[];
      readonly ownerUserId: string;
      readonly body: { readonly chatId?: string; readonly reason?: string };
    }> = [
      {
        ...(updated.host_device_id ? { deviceId: updated.host_device_id } : {}),
        chatId,
        childChatIds: [...childIds, ...subagentIds],
        ownerUserId: updated.owner_user_id,
        body: { chatId: updated.root_chat_id, reason: peerReason }
      }
    ];
    for (const [, updatedChild] of deleteOutcome.updatedChildren) {
      if (updatedChild.host_device_id && updatedChild.host_device_id !== updated.host_device_id) {
        peerRevocations.push({
          deviceId: updatedChild.host_device_id,
          ownerUserId: updatedChild.owner_user_id,
          body: { chatId: updatedChild.root_chat_id, reason: peerReason }
        });
      }
    }
    await this.revokePeerSockets(peerRevocations, orgId);

    if (opts.reason === "chat_deleted" || opts.purgeRoom) {
      await this.purgeChatRooms(
        allRoomTargets.map((cid) => {
          const parentCid = cid.split("--sub--", 1)[0] || cid;
          return {
            chatId: cid,
            ownerUserId:
              deleteOutcome.updatedChildren.get(cid)?.owner_user_id ??
              deleteOutcome.updatedChildren.get(parentCid)?.owner_user_id ??
              updated.owner_user_id
          };
        }),
        orgId,
        "chat_deleted"
      );
    }

    return { aclVersion: nextAclVersion, childIds };
  }

  private async handleDeleteShare(
    request: Request,
    url: URL,
    chatId: string,
    userId: string,
    orgId: string,
    hintedAdmin?: boolean
  ): Promise<Response> {
    const share = this.readShareRow(chatId);
    if (!share || share.deleted_at !== null) return json({ error: "not_found" }, 404);
    if (share.owner_user_id !== userId) {
      if (share.frozen === 0) return json({ error: "forbidden" }, 403);
      const { active, isAdmin } = await this.resolveIsAdmin(orgId, userId, hintedAdmin);
      if (!active || !isAdmin) return json({ error: "forbidden" }, 403);
    }

    const parsedOpts = await this.parseDeleteShareOptions(request, url);
    if (!parsedOpts.ok) return parsedOpts.response;

    const { aclVersion } = await this.executeDeleteShareCascade(share, orgId, {
      reason: parsedOpts.reason,
      purgeRoom: parsedOpts.purgeRoom
    });

    return json({ ok: true, aclVersion });
  }

  private async executeDeleteChild(
    childChatId: string,
    userId: string,
    orgId: string,
    opts: { readonly reason: "chat_deleted" | "unshared"; readonly purgeRoom: boolean }
  ): Promise<Response> {
    const childLink = this.ctx.storage.sql
      .exec("SELECT parent_chat_id, root_chat_id FROM share_children WHERE child_chat_id = ?", childChatId)
      .toArray()[0] as { parent_chat_id: string; root_chat_id: string } | undefined;
    const directShare = this.readShareRow(childChatId);
    const liveDirectShare = directShare && directShare.deleted_at === null ? directShare : undefined;
    const rootShare = childLink ? this.readShareRow(childLink.root_chat_id) : undefined;
    const liveRootShare = rootShare && rootShare.deleted_at === null ? rootShare : undefined;

    if (!liveRootShare && !liveDirectShare) {
      return json({ error: "not_found" }, 404);
    }

    const ownerUserId = liveRootShare?.owner_user_id ?? liveDirectShare!.owner_user_id;
    if (ownerUserId !== userId) {
      return json({ error: "forbidden" }, 403);
    }

    const descendants = this.collectChildDescendants(childChatId);
    const targets = [childChatId, ...descendants];
    const subagentIds = this.listSubagentIdsForParents(
      liveRootShare ? [liveRootShare.chat_id, ...targets] : targets,
      targets
    );
    const allRoomTargets = [...new Set([...targets, ...subagentIds])];

    const rootBeforeRoles = liveRootShare
      ? this.snapshotSocketRoles(liveRootShare, this.readShareMembers(liveRootShare.chat_id))
      : new Map<string, ShareRole | null>();
    const directSnapshots: Array<{
      readonly share: ShareRow;
      readonly beforeRoles: Map<string, ShareRole | null>;
    }> = [];
    for (const cid of targets) {
      const row = this.readShareRow(cid);
      if (row && row.deleted_at === null) {
        directSnapshots.push({
          share: row,
          beforeRoles: this.snapshotSocketRoles(row, this.readShareMembers(cid))
        });
      }
    }

    const now = Date.now();
    const minAclVersion = Math.max(liveRootShare?.acl_version ?? 0, liveDirectShare?.acl_version ?? 0) + 1;

    const outcome = this.ctx.storage.transactionSync(() => {
      const updatedDirect = new Map<string, ShareRow>();
      const aclVersionByChat = new Map<string, number>();
      for (const cid of targets) {
        const row = this.readShareRow(cid);
        const nextVer = Math.max(this.nextAclVersionFor(cid, row), minAclVersion);
        this.recordMaxAclVersion(cid, nextVer);
        aclVersionByChat.set(cid, nextVer);
        if (row && row.deleted_at === null) {
          this.ctx.storage.sql.exec(
            "UPDATE shares SET deleted_at = ?, acl_version = ?, updated_at = ? WHERE chat_id = ?",
            now,
            nextVer,
            now,
            cid
          );
          const fresh = this.readShareRow(cid);
          if (fresh) updatedDirect.set(cid, fresh);
        }
      }
      const { purgedUsers, deletedGrantsByChat } = this.purgeChatStateInTx(allRoomTargets, now);
      for (const cid of targets) {
        this.ctx.storage.sql.exec(
          "DELETE FROM share_children WHERE child_chat_id = ? OR parent_chat_id = ?",
          cid,
          cid
        );
        this.ctx.storage.sql.exec("DELETE FROM share_subagents WHERE root_chat_id = ?", cid);
      }
      for (const sid of subagentIds) {
        this.ctx.storage.sql.exec("DELETE FROM share_subagents WHERE child_chat_id = ?", sid);
      }
      return { purgedUsers, deletedGrantsByChat, updatedDirect, aclVersionByChat };
    });

    for (const cid of targets) this.isolated.delete(cid);

    for (const snap of directSnapshots) {
      const updated = outcome.updatedDirect.get(snap.share.chat_id);
      if (updated) {
        this.broadcastShareDelta(snap.share.chat_id, orgId, snap.beforeRoles, updated, [], {
          reason: opts.reason,
          childChatIds: snap.share.chat_id === childChatId ? descendants : []
        });
      }
    }

    const notifyUsers = new Set<string>([...outcome.purgedUsers, ...rootBeforeRoles.keys()]);
    for (const snap of directSnapshots) {
      for (const uid of snap.beforeRoles.keys()) notifyUsers.add(uid);
    }
    for (const uid of notifyUsers) {
      const unreadCount = this.countUnreadNotifications(uid);
      for (const cid of targets) {
        this.sendNotificationsSyncToUser(uid, { unreadCount, clearedChatId: cid });
      }
    }

    const hostKind = liveRootShare?.host_kind ?? liveDirectShare!.host_kind;
    const hostDeviceId = liveRootShare?.host_device_id ?? liveDirectShare!.host_device_id;
    const rootChatIdForSync = liveRootShare?.root_chat_id ?? liveDirectShare!.root_chat_id;

    for (const cid of allRoomTargets) {
      const parentCid = cid.split("--sub--", 1)[0] || cid;
      const updatedDirect = outcome.updatedDirect.get(cid);
      const aclPayload = updatedDirect
        ? this.syncPayloadForShare(updatedDirect, [], undefined, opts.reason)
        : {
            rootChatId: rootChatIdForSync,
            ownerUserId,
            hostKind,
            orgRole: "none" as const,
            frozen: false,
            archived: false,
            aclVersion:
              outcome.aclVersionByChat.get(cid) ?? outcome.aclVersionByChat.get(parentCid) ?? minAclVersion,
            deleted: true,
            deleteReason: opts.reason,
            members: [],
            revokedUserIds: this.listRevokedUserIds(),
            supportsControlGrants: false,
            ownerDrivenReason: null
          };
      await this.pushChatAclSync([cid], orgId, aclPayload);
    }

    for (const [gChatId, grants] of outcome.deletedGrantsByChat) {
      const extraTargets =
        gChatId === childChatId
          ? [...descendants, ...subagentIds]
          : subagentIds.filter((sid) => (sid.split("--sub--", 1)[0] || sid) === gChatId);
      await this.pushControlGrantSync(gChatId, orgId, ownerUserId, grants, extraTargets);
    }

    const peerReason = opts.reason === "chat_deleted" ? "chat_deleted" : "peer_access_revoked";
    const peerRevocations: Array<{
      readonly deviceId?: string;
      readonly chatId?: string;
      readonly childChatIds?: readonly string[];
      readonly ownerUserId: string;
      readonly body: { readonly chatId?: string; readonly reason?: string };
    }> = [];
    for (const cid of allRoomTargets) {
      const parentCid = cid.split("--sub--", 1)[0] || cid;
      const directDevice =
        outcome.updatedDirect.get(cid)?.host_device_id ??
        outcome.updatedDirect.get(parentCid)?.host_device_id;
      const devId = directDevice || hostDeviceId;
      peerRevocations.push({
        ...(devId ? { deviceId: devId } : {}),
        chatId: cid,
        ownerUserId,
        body: { chatId: cid, reason: peerReason }
      });
    }
    await this.revokePeerSockets(peerRevocations, orgId);

    if (opts.reason === "chat_deleted" || opts.purgeRoom) {
      await this.purgeChatRooms(
        allRoomTargets.map((cid) => {
          const parentCid = cid.split("--sub--", 1)[0] || cid;
          return {
            chatId: cid,
            ownerUserId:
              outcome.updatedDirect.get(cid)?.owner_user_id ??
              outcome.updatedDirect.get(parentCid)?.owner_user_id ??
              ownerUserId
          };
        }),
        orgId,
        "chat_deleted"
      );
    }

    return json({ ok: true, childChatId, removedChatIds: targets });
  }

  private async handleDeleteChild(
    request: Request,
    url: URL,
    childChatId: string,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const parsedOpts = await this.parseDeleteShareOptions(request, url);
    if (!parsedOpts.ok) return parsedOpts.response;
    return this.executeDeleteChild(childChatId, userId, orgId, {
      reason: parsedOpts.reason,
      purgeRoom: parsedOpts.purgeRoom
    });
  }

  private async setShareArchived(
    share: ShareRow,
    orgId: string,
    archived: boolean
  ): Promise<ShareRecord> {
    const chatId = share.chat_id;
    const existingMembers = this.readShareMembers(chatId);
    const beforeRoles = this.snapshotSocketRoles(share, existingMembers);
    const now = Date.now();
    const nextAclVersion = this.nextAclVersionFor(chatId, share);
    const becameArchived = (share.archived ?? 0) === 0 && archived;

    const grantUpdates: ControlGrant[] = [];
    const grantClearedUsers = new Set<string>();
    this.ctx.storage.transactionSync(() => {
      this.recordMaxAclVersion(chatId, nextAclVersion);
      this.ctx.storage.sql.exec(
        "UPDATE shares SET archived = ?, acl_version = ?, updated_at = ? WHERE chat_id = ?",
        archived ? 1 : 0,
        nextAclVersion,
        now,
        chatId
      );
      if (archived && share.frozen === 0) {
        const res = this.terminateControlGrantsInTx({
          chatId,
          status: "expired",
          reason: "share_archived",
          now
        });
        grantUpdates.push(...res.updated);
        for (const uid of res.clearedUsers) grantClearedUsers.add(uid);
      }
    });

    const saved = this.readShareRow(chatId)!;
    const savedMembers = this.readShareMembers(chatId);
    if (!this.hasDirectDrivers(chatId)) this.isolated.delete(chatId);

    this.broadcastShareDelta(chatId, orgId, beforeRoles, saved, savedMembers);
    for (const uid of grantClearedUsers) {
      this.sendNotificationsSyncToUser(uid, {
        unreadCount: this.countUnreadNotifications(uid),
        clearedChatId: chatId
      });
    }

    const childIds = this.listFanoutChildIdsForRoot(chatId);
    const targets = [chatId, ...childIds];
    await this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(saved, savedMembers));
    if (grantUpdates.length > 0) {
      await this.pushControlGrantSync(chatId, orgId, saved.owner_user_id, grantUpdates);
    }

    if (becameArchived) {
      await this.revokePeerSockets(
        [
          {
            ...(saved.host_device_id ? { deviceId: saved.host_device_id } : {}),
            chatId,
            childChatIds: childIds,
            ownerUserId: saved.owner_user_id,
            body: { chatId: saved.root_chat_id, reason: "share_archived" }
          }
        ],
        orgId
      );
    }

    return toShareRecord(saved, orgId, savedMembers, "owner");
  }

  private async handleInternalChatDeleted(
    request: Request,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const raw = await readJsonBody(request, 8 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const chatId = typeof raw.chatId === "string" ? raw.chatId : "";
    if (!ID_RE.test(chatId)) return json({ error: "invalid", message: "Invalid chatId." }, 400);
    const reason = raw.reason === "unshared" ? "unshared" : "chat_deleted";
    const purgeRoom = typeof raw.purgeRoom === "boolean" ? raw.purgeRoom : reason === "chat_deleted";

    const childLink = this.ctx.storage.sql
      .exec("SELECT root_chat_id FROM share_children WHERE child_chat_id = ?", chatId)
      .toArray()[0] as { root_chat_id: string } | undefined;
    if (childLink) {
      const rootShare = this.readShareRow(childLink.root_chat_id);
      if (!rootShare || rootShare.deleted_at !== null) {
        return json({ ok: true, handled: false });
      }
      if (rootShare.owner_user_id !== userId) {
        return json({ error: "forbidden" }, 403);
      }
      const res = await this.executeDeleteChild(chatId, userId, orgId, { reason, purgeRoom });
      if (!res.ok) return res;
      return json({ ok: true, handled: true, scope: "child", chatId });
    }

    const share = this.readShareRow(chatId);
    if (!share || share.deleted_at !== null) {
      return json({ ok: true, handled: false });
    }
    if (share.owner_user_id !== userId) {
      return json({ error: "forbidden" }, 403);
    }
    const { aclVersion, childIds } = await this.executeDeleteShareCascade(share, orgId, {
      reason,
      purgeRoom
    });
    return json({ ok: true, handled: true, scope: "root", chatId, aclVersion, childChatIds: childIds });
  }

  private async handleInternalChatArchived(
    request: Request,
    userId: string,
    orgId: string
  ): Promise<Response> {
    const raw = await readJsonBody(request, 8 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const chatId = typeof raw.chatId === "string" ? raw.chatId : "";
    if (!ID_RE.test(chatId) || typeof raw.archived !== "boolean") {
      return json({ error: "invalid", message: "Expected { chatId, archived: boolean }." }, 400);
    }
    const share = this.readShareRow(chatId);
    if (!share || share.deleted_at !== null) {
      return json({ ok: true, handled: false });
    }
    if (share.owner_user_id !== userId) {
      return json({ error: "forbidden" }, 403);
    }
    if (((share.archived ?? 0) !== 0) === raw.archived) {
      return json({ ok: true, handled: false, archived: raw.archived });
    }
    const updated = await this.setShareArchived(share, orgId, raw.archived);
    return json({ ok: true, handled: true, share: updated });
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

    const ownerDrivenReason = shareOwnerDrivenReason(share);
    if (role === "driver" && ownerDrivenReason !== null) {
      return json(providerTosOwnerOnlyError(ownerDrivenReason), 403);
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

    const priorRole = this.resolveRoleForShareRow(share, existingMembers, targetUserId);
    const saveGrantUpdates: ControlGrant[] = [];
    const saveGrantCleared = new Set<string>();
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
      if (role === "driver") {
        const res = this.terminateControlGrantsInTx({
          chatId,
          userId: targetUserId,
          status: "expired",
          reason: "superseded",
          now
        });
        saveGrantUpdates.push(...res.updated);
        for (const u of res.clearedUsers) saveGrantCleared.add(u);
      } else if (role === "viewer" && (priorRole === "driver" || this.hasActiveControlGrants(chatId, now))) {
        const res = this.terminateControlGrantsInTx({
          chatId,
          userId: targetUserId,
          status: "revoked",
          reason: "role_changed",
          actorUserId: userId,
          now
        });
        saveGrantUpdates.push(...res.updated);
        for (const u of res.clearedUsers) saveGrantCleared.add(u);
      }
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

    const targets = [chatId, ...this.listFanoutChildIdsForRoot(chatId)];
    await this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(saved, savedMembers));
    for (const uid of saveGrantCleared) {
      this.sendNotificationsSyncToUser(uid, {
        unreadCount: this.countUnreadNotifications(uid),
        clearedChatId: chatId
      });
    }
    if (saveGrantUpdates.length > 0) {
      await this.pushControlGrantSync(chatId, orgId, saved.owner_user_id, saveGrantUpdates);
    }

    if (role === "viewer" && saved.host_device_id && (priorRole === "driver" || saveGrantUpdates.length > 0)) {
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

    const removeOutcome = this.ctx.storage.transactionSync(() => {
      this.recordMaxAclVersion(chatId, nextAclVersion);
      this.ctx.storage.sql.exec(
        "DELETE FROM share_members WHERE chat_id = ? AND user_id = ?",
        chatId,
        memberUserId
      );
      this.ctx.storage.sql.exec(
        "UPDATE shares SET acl_version = ?, updated_at = ? WHERE chat_id = ?",
        nextAclVersion,
        now,
        chatId
      );
      const savedNow = this.readShareRow(chatId)!;
      const savedMembersNow = this.readShareMembers(chatId);
      const afterRoleNow = this.resolveRoleForShareRow(savedNow, savedMembersNow, memberUserId);
      const revokedGrants =
        afterRoleNow === null || afterRoleNow === "viewer"
          ? this.terminateControlGrantsInTx({
              chatId,
              userId: memberUserId,
              status: "revoked",
              reason: "role_changed",
              actorUserId: userId,
              now
            })
          : { updated: [], clearedUsers: new Set<string>() };
      return {
        purgedUsers: this.purgeInaccessibleDataForChat(chatId, savedNow, savedMembersNow),
        revokedGrants: revokedGrants.updated,
        clearedUsers: revokedGrants.clearedUsers
      };
    });

    const saved = this.readShareRow(chatId)!;
    const savedMembers = this.readShareMembers(chatId);
    if (!this.hasDirectDrivers(chatId)) this.isolated.delete(chatId);

    this.broadcastShareDelta(chatId, orgId, beforeRoles, saved, savedMembers);
    for (const uid of new Set([...removeOutcome.purgedUsers, ...removeOutcome.clearedUsers])) {
      this.sendNotificationsSyncToUser(uid, {
        unreadCount: this.countUnreadNotifications(uid),
        clearedChatId: chatId
      });
    }

    const childIds = this.listFanoutChildIdsForRoot(chatId);
    const targets = [chatId, ...childIds];
    await this.pushChatAclSync(targets, orgId, this.syncPayloadForShare(saved, savedMembers));
    if (removeOutcome.revokedGrants.length > 0) {
      await this.pushControlGrantSync(chatId, orgId, saved.owner_user_id, removeOutcome.revokedGrants);
    }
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
    const reparentedSubagents: string[] = [];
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
      const oldSubs = this.ctx.storage.sql
        .exec("SELECT child_chat_id, seen_at FROM share_subagents WHERE root_chat_id = ?", childChatId)
        .toArray() as Array<{ child_chat_id: string; seen_at: number }>;
      for (const sub of oldSubs) {
        reparentedSubagents.push(sub.child_chat_id);
        this.ctx.storage.sql.exec(
          `INSERT INTO share_subagents (root_chat_id, child_chat_id, seen_at)
           VALUES (?, ?, ?)
           ON CONFLICT (root_chat_id, child_chat_id) DO UPDATE SET seen_at = MAX(share_subagents.seen_at, excluded.seen_at)`,
          resolvedRoot,
          sub.child_chat_id,
          sub.seen_at
        );
      }
      if (oldSubs.length > 0) {
        this.ctx.storage.sql.exec("DELETE FROM share_subagents WHERE root_chat_id = ?", childChatId);
      }
    });

    await this.pushChatAclSync(
      [childChatId, ...reparentedSubagents],
      orgId,
      this.syncPayloadForShare(rootShare, members)
    );

    return json({ childChatId, parentChatId, rootChatId: resolvedRoot });
  }

  private async handleMarkAllNotificationsReadHttp(request: Request, userId: string): Promise<Response> {
    if (this.checkPurged() || this.isRevoked(userId)) {
      return json({ error: "forbidden" }, 403);
    }
    let chatId: string | undefined;
    let kind: string | undefined;
    let upToCreatedAt: number | undefined;
    const rawText = await request.text();
    if (rawText.trim().length > 0) {
      if (rawText.length > 16 * 1024) return json({ error: "too_large" }, 413);
      let raw: unknown;
      try {
        raw = JSON.parse(rawText);
      } catch {
        return json({ error: "invalid" }, 400);
      }
      if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
      if (raw.chatId !== undefined && raw.chatId !== null) {
        if (typeof raw.chatId !== "string" || !ID_RE.test(raw.chatId)) {
          return json({ error: "invalid", message: "Invalid chatId." }, 400);
        }
        chatId = raw.chatId;
      }
      if (raw.kind !== undefined && raw.kind !== null) {
        if (typeof raw.kind !== "string" || raw.kind.length === 0 || raw.kind.length > 64) {
          return json({ error: "invalid", message: "Invalid kind." }, 400);
        }
        kind = raw.kind;
      }
      if (raw.upToCreatedAt !== undefined && raw.upToCreatedAt !== null) {
        if (typeof raw.upToCreatedAt !== "number" || !Number.isFinite(raw.upToCreatedAt) || raw.upToCreatedAt < 0) {
          return json({ error: "invalid", message: "Invalid upToCreatedAt." }, 400);
        }
        upToCreatedAt = Math.floor(raw.upToCreatedAt);
      }
    }

    const now = Date.now();
    const shareCache = new Map<string, { share: ShareRow; members: ShareMemberRecord[] } | null>();
    const markedIds: string[] = [];
    this.ctx.storage.transactionSync(() => {
      const rows = this.ctx.storage.sql
        .exec(
          "SELECT * FROM org_notifications WHERE recipient_user_id = ? AND read_at IS NULL",
          userId
        )
        .toArray() as unknown as NotificationRow[];
      for (const row of rows) {
        if (chatId !== undefined && row.chat_id !== chatId) continue;
        if (kind !== undefined && row.kind !== kind) continue;
        if (upToCreatedAt !== undefined && row.created_at > upToCreatedAt) continue;
        if (!this.canReadNotificationRow(userId, row, shareCache)) continue;
        this.ctx.storage.sql.exec(
          "UPDATE org_notifications SET read_at = COALESCE(read_at, ?) WHERE id = ? AND recipient_user_id = ?",
          now,
          row.id,
          userId
        );
        markedIds.push(row.id);
      }
    });
    const unreadCount = this.countUnreadNotifications(userId);
    this.sendNotificationsSyncToUser(userId, {
      unreadCount,
      readIds: markedIds,
      readAll: chatId === undefined && kind === undefined && upToCreatedAt === undefined,
      readAt: now,
      ...(chatId !== undefined ? { chatId } : {}),
      ...(kind !== undefined ? { kind } : {}),
      ...(upToCreatedAt !== undefined ? { upToCreatedAt } : {})
    });
    return json({ ok: true, markedCount: markedIds.length, readAt: now, unreadCount });
  }

  private async handlePostPendingDecisionHttp(
    request: Request,
    chatId: string,
    userId: string,
    isRunner: boolean
  ): Promise<Response> {
    if (this.checkPurged()) return json({ error: "gone" }, 410);
    const live = this.resolveLiveShareForChat(chatId);
    if (!live) return json({ error: "not_found" }, 404);
    if (live.share.frozen !== 0 || (live.share.archived ?? 0) !== 0) {
      return json({ error: "frozen", message: (live.share.archived ?? 0) !== 0 ? "Share is archived." : "Share is frozen." }, 403);
    }
    if (!isRunner) {
      const access = await this.resolveChatAccess(chatId, userId);
      if (!access || (access.role !== "owner" && access.role !== "driver")) {
        return json({ error: "forbidden" }, 403);
      }
    }
    const raw = await readJsonBody(request, 16 * 1024);
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const decisionId = typeof raw.decisionId === "string" ? raw.decisionId.trim() : "";
    if (!decisionId || !USER_ID_RE.test(decisionId)) {
      return json({ error: "invalid", message: "Invalid decisionId." }, 400);
    }
    const decisionKindRaw = raw.decisionKind;
    if (decisionKindRaw !== "approval" && decisionKindRaw !== "question") {
      return json({ error: "invalid", message: "Invalid decisionKind." }, 400);
    }
    const decisionKind: PendingDecisionKind = decisionKindRaw;
    const promptPreview =
      typeof raw.promptPreview === "string" ? raw.promptPreview.trim().slice(0, 200) : undefined;
    const toolName =
      typeof raw.toolName === "string" ? raw.toolName.trim().slice(0, 128) : undefined;
    let messageId: string | null | undefined;
    if (raw.messageId !== undefined && raw.messageId !== null) {
      if (typeof raw.messageId !== "string" || raw.messageId.length === 0 || raw.messageId.length > 128) {
        return json({ error: "invalid", message: "Invalid messageId." }, 400);
      }
      messageId = raw.messageId;
    }
    const notified = await this.recordPendingDecisionNotifications(
      {
        chatId,
        decisionId,
        decisionKind,
        actorUserId: userId,
        ...(promptPreview ? { promptPreview } : {}),
        ...(toolName ? { toolName } : {}),
        ...(messageId !== undefined ? { messageId } : {})
      },
      isRunner
    );
    return json({ ok: true, notified });
  }

  private async handleDeletePendingDecisionHttp(
    chatId: string,
    decisionId: string,
    userId: string,
    isRunner: boolean
  ): Promise<Response> {
    if (this.checkPurged()) return json({ error: "gone" }, 410);
    const live = this.resolveLiveShareForChat(chatId);
    if (!live) return json({ error: "not_found" }, 404);

    // Determine decisionKind from persisted decision state or active notification payloads;
    // default conservatively to "approval" so owner-only protections fail closed.
    let decisionKind: PendingDecisionKind = "approval";
    const tracked = this.ctx.storage.sql
      .exec(
        "SELECT decision_kind FROM org_pending_decisions WHERE chat_id = ? AND decision_id = ?",
        chatId,
        decisionId
      )
      .toArray()[0] as { decision_kind: string } | undefined;
    if (tracked?.decision_kind === "question" || tracked?.decision_kind === "control_request") {
      decisionKind = tracked.decision_kind;
    } else if (!tracked) {
      const existingRows = this.ctx.storage.sql
        .exec(
          "SELECT payload_json FROM org_notifications WHERE chat_id = ? AND kind = 'pending_decision'",
          chatId
        )
        .toArray() as Array<{ payload_json: string }>;
      for (const r of existingRows) {
        try {
          const p = JSON.parse(r.payload_json) as Record<string, unknown>;
          if (p.decisionId === decisionId && (p.decisionKind === "question" || p.decisionKind === "control_request")) {
            decisionKind = p.decisionKind;
            break;
          }
        } catch {
        }
      }
    }

    const ownerOnly =
      decisionKind === "control_request" ||
      (decisionKind === "approval" &&
        (live.share.host_kind === "local" || live.share.owner_only_approvals !== 0));

    if (!isRunner) {
      const access = await this.resolveChatAccess(chatId, userId);
      if (!access) {
        return json({ error: "forbidden" }, 403);
      }
      if (ownerOnly) {
        if (access.role !== "owner") {
          return json({ error: "forbidden", message: "Only the owner can clear owner-only approval alerts." }, 403);
        }
      } else if (access.role !== "owner" && access.role !== "driver") {
        return json({ error: "forbidden" }, 403);
      }
    }
    const cleared = this.clearPendingDecisionNotifications(chatId, decisionId, decisionKind);
    return json({ ok: true, cleared });
  }

  private async handlePutChatVisitHttp(
    request: Request,
    chatId: string,
    userId: string
  ): Promise<Response> {
    if (this.checkPurged() || this.isRevoked(userId)) {
      return json({ error: "forbidden" }, 403);
    }
    const access = await this.resolveChatAccess(chatId, userId);
    if (!access) {
      return json({ error: "not_found" }, 404);
    }
    const rawText = await request.text();
    let raw: Record<string, unknown> = {};
    if (rawText.trim().length > 0) {
      if (rawText.length > 16 * 1024) return json({ error: "too_large" }, 413);
      let parsed: unknown;
      try {
        parsed = JSON.parse(rawText);
      } catch {
        return json({ error: "invalid" }, 400);
      }
      if (!isPlainObject(parsed)) return json({ error: "invalid" }, 400);
      raw = parsed;
    }

    const now = Date.now();
    let visitedAt = now;
    if (raw.visitedAt !== undefined) {
      if (typeof raw.visitedAt !== "number" || !Number.isFinite(raw.visitedAt) || raw.visitedAt < 0) {
        return json({ error: "invalid", message: "Invalid visitedAt." }, 400);
      }
      visitedAt = Math.min(Math.floor(raw.visitedAt), now + 60_000);
    }
    let lastMessageId: string | null | undefined;
    if (raw.lastMessageId !== undefined) {
      if (raw.lastMessageId === null) {
        lastMessageId = null;
      } else if (typeof raw.lastMessageId === "string" && raw.lastMessageId.length > 0 && raw.lastMessageId.length <= 128) {
        lastMessageId = raw.lastMessageId;
      } else {
        return json({ error: "invalid", message: "Invalid lastMessageId." }, 400);
      }
    }
    let lastCommentSeq = 0;
    if (raw.lastCommentSeq !== undefined) {
      if (typeof raw.lastCommentSeq !== "number" || !Number.isInteger(raw.lastCommentSeq) || raw.lastCommentSeq < 0) {
        return json({ error: "invalid", message: "Invalid lastCommentSeq." }, 400);
      }
      lastCommentSeq = raw.lastCommentSeq;
    }
    let lastReactionSeq = 0;
    if (raw.lastReactionSeq !== undefined) {
      if (typeof raw.lastReactionSeq !== "number" || !Number.isInteger(raw.lastReactionSeq) || raw.lastReactionSeq < 0) {
        return json({ error: "invalid", message: "Invalid lastReactionSeq." }, 400);
      }
      lastReactionSeq = raw.lastReactionSeq;
    }

    const hasExplicitCommentSeq = raw.lastCommentSeq !== undefined;
    const hasExplicitReactionSeq = raw.lastReactionSeq !== undefined;
    const saved = this.ctx.storage.transactionSync(() => {
      const existing = this.ctx.storage.sql
        .exec("SELECT * FROM org_chat_visits WHERE chat_id = ? AND user_id = ?", chatId, userId)
        .toArray()[0] as unknown as ChatVisitRow | undefined;
      const mergedVisitedAt = existing ? Math.max(existing.last_visited_at, visitedAt) : visitedAt;
      const mergedCommentSeq = existing ? Math.max(existing.last_comment_seq, lastCommentSeq) : lastCommentSeq;
      const mergedReactionSeq = existing ? Math.max(existing.last_reaction_seq, lastReactionSeq) : lastReactionSeq;
      let mergedMessageId: string | null = existing?.last_message_id ?? null;
      if (lastMessageId !== undefined && lastMessageId !== null) {
        if (!existing) {
          mergedMessageId = lastMessageId;
        } else {
          const regressedWatermarks =
            (hasExplicitCommentSeq && lastCommentSeq < existing.last_comment_seq) ||
            (hasExplicitReactionSeq && lastReactionSeq < existing.last_reaction_seq);
          const strictlyAdvancedWatermarks =
            (hasExplicitCommentSeq && lastCommentSeq > existing.last_comment_seq) ||
            (hasExplicitReactionSeq && lastReactionSeq > existing.last_reaction_seq);
          if (visitedAt > existing.last_visited_at && !regressedWatermarks) {
            mergedMessageId = lastMessageId;
          } else if (visitedAt === existing.last_visited_at && !regressedWatermarks) {
            if (strictlyAdvancedWatermarks || existing.last_message_id === null) {
              mergedMessageId = lastMessageId;
            }
          }
        }
      }
      const row = this.ctx.storage.sql
        .exec(
          `INSERT INTO org_chat_visits
             (chat_id, user_id, last_visited_at, last_message_id, last_comment_seq, last_reaction_seq, updated_at)
           VALUES (?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT (chat_id, user_id) DO UPDATE SET
             last_visited_at = excluded.last_visited_at,
             last_message_id = excluded.last_message_id,
             last_comment_seq = excluded.last_comment_seq,
             last_reaction_seq = excluded.last_reaction_seq,
             updated_at = excluded.updated_at
           RETURNING *`,
          chatId,
          userId,
          mergedVisitedAt,
          mergedMessageId,
          mergedCommentSeq,
          mergedReactionSeq,
          now
        )
        .toArray()[0] as unknown as ChatVisitRow;
      return toChatVisit(row);
    });

    this.sendVisitUpdateToUser(userId, saved);
    return json({ visit: saved });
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
