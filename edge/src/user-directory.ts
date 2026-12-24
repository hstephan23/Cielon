import { DurableObject } from "cloudflare:workers";
import { CARD_SCENES, HOLOS, cardFirstName, deriveCard, type CardFace, type Holo } from "./card";
import { forgetCard } from "./card-cache";
import { b64urlEncode, pluginKeyFingerprint } from "./cloud/crypto";
import type { NativeChallengePurpose, NativeDeviceTier } from "./native-auth";
import { EARNED_BADGES, V3_BETA, earnsV3Beta, isEarnedBadge } from "./earned-badges";
import type { Env } from "./env";
import { CloudflareInternalDurableObjectError, TransientDurableObjectError } from "./errors";
import { callDurableObjectRpc } from "./forward";
import { json, jsonError } from "./http";
import { adminAuthorized } from "./cloud/billing";
import { foldUsername } from "./username";
import { deleteUserBlobs } from "./user-images";
import { ensureAccountPurge } from "./account-purge";
import { orgRoomStub } from "./org-room";

export const USER_DIRECTORY_NAME = "users1";

const LEADING_BADGE = "maintainer";

const NEXT_USER_NUMBER = "(SELECT COALESCE(MAX(user_number), 0) + 1 FROM users)";

export const ORG_CLAIM_STALE_MS = 5 * 60_000;
export const MAX_CREATED_ORGS_PER_USER = 10;

export const INVITES_PER_HOUR = 20;
export const INVITES_PER_DAY = 50;
export const MAX_ONBOARDING_PAGES = 500;
export const PLUGIN_KEYS_PER_DAY = 20;
export const MAX_IMAGES_PER_USER = 100;
export const MAX_IMAGE_BYTES_PER_USER = 20_000_000;
export const IMAGE_UPLOADS_PER_DAY = 200;
export const ORG_LOCK_MS = 30_000;

const USERNAME_ATTEMPTS_PER_MINUTE = 60;
const MAX_TRACKED_ATTEMPTS = 10_000;
export const MAX_LIVE_CHALLENGES = 10_000;
export const MAX_LIVE_CHALLENGES_PER_CLIENT = 64;
const MAX_ACTIVE_TEAM_INVITES = 50;
const TEAM_INVITE_RETENTION_MS = 30 * 86_400_000;

export interface WorkOsUser {
  readonly id: string;
  readonly email: string;
  readonly first_name: string | null;
  readonly last_name: string | null;
  readonly profile_picture_url: string | null;
  readonly created_at: string;
  readonly updated_at: string;
}

export interface DirectoryUser {
  readonly userId: string;
  readonly userNumber: number;
  readonly email: string | null;
  readonly name: string | null;
  readonly firstName: string | null;
  readonly lastName: string | null;
  readonly profilePictureUrl: string | null;
  readonly joinedAt: string;
  readonly updatedAt: string;
  readonly deletedAt: string | null;
  readonly username: string | null;
  readonly firstClaimedAt: string | null;
  readonly badges: readonly UserBadge[];
  readonly onboardingDone: readonly string[];
  readonly createdOrgId: string | null;
}

export interface PublicCard extends CardFace {
  readonly username: string;
  readonly firstName: string;
  readonly userNumber: number;
  readonly joinedOn: string;
  readonly badges: readonly { readonly id: string; readonly name: string; readonly icon: string | null }[];
}

export type UsernameError =
  | "rate_limited"
  | "unknown_user"
  | "deleted_user"
  | "already_claimed"
  | "username_taken"
  | "username_retired";

export type UsernameResult = { readonly error?: undefined; readonly card: PublicCard } | { readonly error: UsernameError };

export interface Badge {
  readonly id: string;
  readonly name: string;
  readonly description: string | null;
  readonly icon: string | null;
  readonly createdAt: number;
  readonly holders: number;
}

export interface UserBadge {
  readonly id: string;
  readonly grantedAt: number;
  readonly note: string | null;
}

export interface WorkOsOrganization {
  readonly id: string;
  readonly name: string;
  readonly external_id: string | null;
  readonly domains: readonly string[];
  readonly created_at: string;
  readonly updated_at: string;
}

export interface WorkOsMembership {
  readonly id: string;
  readonly organization_id: string;
  readonly user_id: string;
  readonly role: string | null;
  readonly status: string;
  readonly created_at: string;
  readonly updated_at: string;
}

export type OrgCreationClaim =
  | { readonly claimId: string }
  | { readonly error: "org_limit"; readonly limit: number }
  | { readonly error: "busy" };

export interface OrgMembershipStatus {
  readonly orgKnown: boolean;
  readonly orgDeleted: boolean;
  readonly memberRole: string | null;
  readonly memberStatus: string | null;
  readonly memberDeleted: boolean;
  readonly anyMembersRecorded: boolean;
}

export interface OrganizationMember {
  readonly membershipId: string;
  readonly userId: string;
  readonly userNumber: number | null;
  readonly email: string | null;
  readonly name: string | null;
  readonly profilePictureUrl: string | null;
  readonly role: string | null;
  readonly status: string;
  readonly joinedAt: string;
}

export interface DirectoryOrganization {
  readonly orgId: string;
  readonly name: string | null;
  readonly externalId: string | null;
  readonly domains: readonly string[];
  readonly createdAt: string;
  readonly updatedAt: string;
  readonly deletedAt: string | null;
  readonly createdBy: string | null;
  readonly memberCount: number;
  readonly members: readonly OrganizationMember[];
}

export interface MemberProfile {
  readonly email: string | null;
  readonly firstName: string | null;
  readonly lastName: string | null;
  readonly profilePictureUrl: string | null;
  readonly username: string | null;
  readonly title: string | null;
  readonly photoKey: string | null;
}

export type PluginKeyRegistration =
  | "registered"
  | "key_taken"
  | "key_revoked"
  | "deleted_user"
  | "rate_limited"
  | "step_up_required";

export interface PluginKeyLookup {
  readonly key: string;
  readonly username: string | null;
  readonly mine: boolean;
  readonly revoked: boolean;
  readonly verified: boolean;
  readonly fingerprint: string;
  readonly firstSeen: number;
  readonly revokedAt: number | null;
}

export interface PluginKeyRow {
  readonly key: string;
  readonly fingerprint: string;
  readonly deviceId: string | null;
  readonly createdAt: number;
  readonly revokedAt: number | null;
}

export { pluginKeyFingerprint };

export type ImageReservation = "ok" | "too_many" | "too_large" | "rate_limited" | "deleted_user";

const fullName = (first: string | null, last: string | null): string | null =>
  [first, last].filter(Boolean).join(" ") || null;

export type AccountDeletionSource = "self" | "admin" | "workos";

export interface AccountDeletion {
  readonly id: string;
  readonly userId: string;
  readonly source: AccountDeletionSource;
  readonly requestedBy: string;
  readonly requestedAt: number;
  readonly status: "running" | "done" | "failed";
  readonly finishedAt: number | null;
  readonly report: Readonly<Record<string, number>> | null;
  readonly error: string | null;
}

export interface NativeChallenge {
  readonly nonce: string;
  readonly expiresAt: number;
}

export interface NativeDeviceRecord {
  readonly deviceId: string;
  readonly devicePubKey: string;
  readonly deviceName: string | null;
  readonly platform: string | null;
  readonly tier: NativeDeviceTier;
  readonly issuedAt: number;
  readonly firstSeenAt: number;
  readonly lastSeenAt: number;
  readonly revokedAt: number | null;
}

export interface NativeUserProfile {
  readonly id: string;
  readonly email: string | null;
  readonly firstName: string | null;
  readonly lastName: string | null;
  readonly profilePictureUrl: string | null;
  readonly title: string | null;
  readonly photoKey: string | null;
  readonly username: string | null;
  readonly createdAt: string;
  readonly updatedAt: string;
}

export type NativeIdentityUpsertResult =
  | { readonly ok: true; readonly profile: NativeUserProfile }
  | { readonly ok: false; readonly error: "deleted_user" | "key_conflict" | "device_revoked" };

export interface NativeOrgMembershipRow {
  readonly id: string;
  readonly organizationId: string;
  readonly name: string;
  readonly role: string | null;
}

export interface NativeOrgMember {
  readonly membershipId: string;
  readonly userId: string;
  readonly role: string | null;
  readonly status: string;
  readonly createdAt: string;
  readonly email: string | null;
  readonly firstName: string | null;
  readonly lastName: string | null;
  readonly profilePictureUrl: string | null;
  readonly title: string | null;
  readonly photoKey: string | null;
  readonly username: string | null;
}

export interface NativeMembershipRef {
  readonly membershipId: string;
  readonly organizationId: string;
  readonly userId: string;
  readonly role: string | null;
  readonly status: string;
  readonly createdAt: string;
}

export interface TeamInviteRecord {
  readonly id: string;
  readonly orgId: string;
  readonly codeHint: string;
  readonly role: "admin" | "member";
  readonly createdBy: string;
  readonly createdAt: number;
  readonly expiresAt: number | null;
  readonly maxUses: number | null;
  readonly useCount: number;
  readonly requireApproval: boolean;
  readonly revokedAt: number | null;
  readonly state: "active" | "expired" | "exhausted" | "revoked";
}

export type TeamInviteCreateResult =
  | { readonly ok: true; readonly invite: TeamInviteRecord }
  | { readonly ok: false; readonly error: "org_not_found" | "too_many_invites" };

export type TeamInvitePreviewResult =
  | {
      readonly ok: true;
      readonly orgId: string;
      readonly orgName: string;
      readonly memberCount: number;
      readonly role: "admin" | "member";
      readonly requireApproval: boolean;
      readonly expiresAt: number | null;
    }
  | { readonly ok: false; readonly error: "not_found" | "revoked" | "expired" | "exhausted" | "org_deleted" };

export type TeamInviteRedeemResult =
  | {
      readonly status: "joined" | "already_member";
      readonly organizationId: string;
      readonly name: string;
      readonly role: string;
      readonly membershipId?: string;
    }
  | {
      readonly status: "pending";
      readonly requestId: string;
      readonly organizationId: string;
      readonly name: string;
      readonly role: "admin" | "member";
    }
  | {
      readonly status: "error";
      readonly error: "not_found" | "revoked" | "expired" | "exhausted" | "org_deleted" | "deleted_user";
    };

export interface TeamJoinRequestRecord {
  readonly id: string;
  readonly orgId: string;
  readonly inviteId: string;
  readonly userId: string;
  readonly displayName: string | null;
  readonly role: "admin" | "member";
  readonly status: "pending" | "approved" | "denied";
  readonly createdAt: number;
  readonly resolvedBy: string | null;
  readonly resolvedAt: number | null;
}

export type ResolveJoinRequestResult =
  | { readonly ok: true; readonly status: "approved" | "denied"; readonly userId: string; readonly role: "admin" | "member" }
  | { readonly ok: false; readonly error: "not_found" | "not_pending" | "org_deleted" | "deleted_user" | "exhausted" };

export interface NativePairingSessionRecord {
  readonly sessionId: string;
  readonly shortCode: string;
  readonly initiatorUserId: string;
  readonly initiatorDeviceId: string;
  readonly initiatorEphemeralPub: string;
  readonly requesterDeviceId: string | null;
  readonly requesterPubKey: string | null;
  readonly requesterEphemeralPub: string | null;
  readonly requesterName: string | null;
  readonly requesterPlatform: string | null;
  readonly status: "open" | "requested" | "approved" | "denied" | "completed" | "expired";
  readonly createdAt: number;
  readonly expiresAt: number;
}

export interface NativeBookmarksRecord {
  readonly ciphertext: string;
  readonly nonce: string;
  readonly version: number;
  readonly updatedAt: number;
}

export class UserDirectory extends DurableObject<Env> {
  private readonly usernameAttempts = new Map<string, { windowStart: number; count: number }>();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS users (
      user_id TEXT PRIMARY KEY, email TEXT, first_name TEXT, last_name TEXT,
      profile_picture_url TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
      deleted_at TEXT, recorded_at INTEGER NOT NULL, user_number INTEGER)`);
    const columns = [...this.ctx.storage.sql.exec("SELECT name FROM pragma_table_info('users')")].map((row) => row.name);
    if (!columns.includes("user_number")) this.ctx.storage.sql.exec("ALTER TABLE users ADD COLUMN user_number INTEGER");
    this.ctx.storage.sql.exec("CREATE UNIQUE INDEX IF NOT EXISTS users_by_number ON users (user_number)");
    this.numberUsers();
    if (!columns.includes("card_scenes")) this.ctx.storage.sql.exec("ALTER TABLE users ADD COLUMN card_scenes INTEGER");
    if (!columns.includes("card_scene")) this.ctx.storage.sql.exec("ALTER TABLE users ADD COLUMN card_scene INTEGER");
    if (!columns.includes("card_holo")) this.ctx.storage.sql.exec("ALTER TABLE users ADD COLUMN card_holo TEXT");
    if (!columns.includes("title")) this.ctx.storage.sql.exec("ALTER TABLE users ADD COLUMN title TEXT");
    if (!columns.includes("photo_key")) this.ctx.storage.sql.exec("ALTER TABLE users ADD COLUMN photo_key TEXT");
    if (!columns.includes("first_claimed_at")) this.ctx.storage.sql.exec("ALTER TABLE users ADD COLUMN first_claimed_at INTEGER");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS usernames (
      username TEXT PRIMARY KEY, user_id TEXT NOT NULL, claimed_at INTEGER NOT NULL, retired_at INTEGER,
      CHECK (length(username) BETWEEN 3 AND 20 AND username GLOB '[a-z0-9]*' AND username NOT GLOB '*[^a-z0-9_-]*'))`);
    this.ctx.storage.sql.exec(
      "CREATE UNIQUE INDEX IF NOT EXISTS usernames_live_by_user ON usernames (user_id) WHERE retired_at IS NULL"
    );
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS badges (
      badge_id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, icon TEXT,
      created_at INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS user_badges (
      user_id TEXT NOT NULL, badge_id TEXT NOT NULL, granted_at INTEGER NOT NULL, note TEXT,
      PRIMARY KEY (user_id, badge_id))`);
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS user_badges_by_badge ON user_badges (badge_id)");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS earned_badge_waivers (
      user_id TEXT NOT NULL, badge_id TEXT NOT NULL, waived_at INTEGER NOT NULL, PRIMARY KEY (user_id, badge_id))`);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS organizations (
      org_id TEXT PRIMARY KEY, name TEXT, external_id TEXT, domains TEXT NOT NULL DEFAULT '[]',
      created_at TEXT NOT NULL, updated_at TEXT NOT NULL, deleted_at TEXT, recorded_at INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS organization_memberships (
      membership_id TEXT PRIMARY KEY, org_id TEXT NOT NULL, user_id TEXT NOT NULL, role TEXT, status TEXT NOT NULL,
      created_at TEXT NOT NULL, updated_at TEXT NOT NULL, deleted_at TEXT, recorded_at INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS org_memberships_org_user ON organization_memberships(org_id, user_id)"
    );
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS org_creation_claims (
      user_id TEXT PRIMARY KEY, claim_id TEXT NOT NULL, claimed_at INTEGER NOT NULL)`);
    const orgCreationsCols = [...this.ctx.storage.sql.exec("SELECT name, pk FROM pragma_table_info('org_creations')")];
    if (orgCreationsCols.length === 0) {
      this.ctx.storage.sql.exec(`CREATE TABLE org_creations (
        org_id TEXT PRIMARY KEY, user_id TEXT NOT NULL, claim_id TEXT NOT NULL, created_at INTEGER NOT NULL)`);
      this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS org_creations_user ON org_creations(user_id, created_at)");
    } else if (orgCreationsCols.some((c) => c.name === "user_id" && c.pk === 1)) {
      this.ctx.storage.transactionSync(() => {
        this.ctx.storage.sql.exec(
          `INSERT OR IGNORE INTO org_creation_claims (user_id, claim_id, claimed_at)
           SELECT user_id, claim_id, claimed_at FROM org_creations WHERE org_id IS NULL`
        );
        this.ctx.storage.sql.exec(`CREATE TABLE org_creations_v2 (
          org_id TEXT PRIMARY KEY, user_id TEXT NOT NULL, claim_id TEXT NOT NULL, created_at INTEGER NOT NULL)`);
        this.ctx.storage.sql.exec(
          `INSERT OR IGNORE INTO org_creations_v2 (org_id, user_id, claim_id, created_at)
           SELECT org_id, user_id, claim_id, COALESCE(created_at, claimed_at) FROM org_creations WHERE org_id IS NOT NULL`
        );
        this.ctx.storage.sql.exec("DROP TABLE org_creations");
        this.ctx.storage.sql.exec("ALTER TABLE org_creations_v2 RENAME TO org_creations");
        this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS org_creations_user ON org_creations(user_id, created_at)");
      });
    } else {
      this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS org_creations_user ON org_creations(user_id, created_at)");
    }
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS invite_quota (
      user_id TEXT PRIMARY KEY, window_start INTEGER NOT NULL, sent INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS onboarding_done (
      user_id TEXT NOT NULL, page_id TEXT NOT NULL, done_at INTEGER NOT NULL,
      PRIMARY KEY (user_id, page_id))`);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS plugin_keys (
      key TEXT PRIMARY KEY, user_id TEXT NOT NULL, device_id TEXT,
      created_at INTEGER NOT NULL, revoked_at INTEGER)`);
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS plugin_keys_user ON plugin_keys(user_id)");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS step_ups (
      token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS step_ups_user ON step_ups(user_id)");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS user_images (
      image_key TEXT PRIMARY KEY, user_id TEXT NOT NULL, bytes INTEGER NOT NULL,
      created_at INTEGER NOT NULL, deleted_at INTEGER)`);
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS user_images_user ON user_images(user_id)");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS org_locks (
      org_id TEXT PRIMARY KEY, holder TEXT NOT NULL, expires_at INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS invite_quota_day (
      user_id TEXT PRIMARY KEY, window_start INTEGER NOT NULL, sent INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS account_deletions (
      id TEXT PRIMARY KEY, user_id TEXT NOT NULL, source TEXT NOT NULL, requested_by TEXT NOT NULL,
      requested_at INTEGER NOT NULL, status TEXT NOT NULL, finished_at INTEGER, report TEXT, error TEXT)`);
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS account_deletions_user ON account_deletions(user_id)");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS native_identities (
      user_id TEXT PRIMARY KEY, root_pub_key TEXT UNIQUE NOT NULL,
      created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS native_devices (
      user_id TEXT NOT NULL, device_id TEXT NOT NULL, device_pub_key TEXT NOT NULL,
      device_name TEXT, platform TEXT, tier TEXT NOT NULL DEFAULT 'delegate',
      issued_at INTEGER NOT NULL, first_seen_at INTEGER NOT NULL, last_seen_at INTEGER NOT NULL,
      revoked_at INTEGER, PRIMARY KEY (user_id, device_id))`);
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS native_devices_pub_key ON native_devices(device_pub_key)");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS native_challenges (
      nonce TEXT PRIMARY KEY, purpose TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, client_key TEXT)`);
    const challengeCols = this.ctx.storage.sql
      .exec("PRAGMA table_info(native_challenges)")
      .toArray()
      .map((r) => String(r.name));
    if (!challengeCols.includes("client_key")) {
      this.ctx.storage.sql.exec("ALTER TABLE native_challenges ADD COLUMN client_key TEXT");
    }
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS native_challenges_expires ON native_challenges(expires_at)");
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS native_challenges_client ON native_challenges(client_key)");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS team_invites (
      invite_id TEXT PRIMARY KEY, org_id TEXT NOT NULL, code_hash TEXT UNIQUE NOT NULL, code_hint TEXT NOT NULL,
      role TEXT NOT NULL DEFAULT 'member', created_by TEXT NOT NULL, created_at INTEGER NOT NULL,
      expires_at INTEGER, max_uses INTEGER, use_count INTEGER NOT NULL DEFAULT 0,
      require_approval INTEGER NOT NULL DEFAULT 0, revoked_at INTEGER)`);
    this.ctx.storage.sql.exec("CREATE INDEX IF NOT EXISTS team_invites_org ON team_invites(org_id, created_at DESC)");
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS team_join_requests (
      request_id TEXT PRIMARY KEY, org_id TEXT NOT NULL, invite_id TEXT NOT NULL, user_id TEXT NOT NULL,
      display_name TEXT, role TEXT NOT NULL DEFAULT 'member', status TEXT NOT NULL DEFAULT 'pending',
      created_at INTEGER NOT NULL, resolved_by TEXT, resolved_at INTEGER)`);
    this.ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS team_join_requests_org ON team_join_requests(org_id, status, created_at DESC)"
    );
    this.ctx.storage.sql.exec(
      "CREATE UNIQUE INDEX IF NOT EXISTS team_join_requests_pending_unique ON team_join_requests(org_id, user_id) WHERE status = 'pending'"
    );
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS native_pairing_sessions (
      session_id TEXT PRIMARY KEY,
      short_code TEXT UNIQUE NOT NULL,
      initiator_user_id TEXT NOT NULL,
      initiator_device_id TEXT NOT NULL,
      initiator_ephemeral_pub TEXT NOT NULL,
      requester_device_id TEXT,
      requester_pub_key TEXT,
      requester_ephemeral_pub TEXT,
      requester_name TEXT,
      requester_platform TEXT,
      encrypted_payload TEXT,
      status TEXT NOT NULL DEFAULT 'open',
      created_at INTEGER NOT NULL,
      expires_at INTEGER NOT NULL)`);
    this.ctx.storage.sql.exec(
      "CREATE INDEX IF NOT EXISTS native_pairing_expires ON native_pairing_sessions(expires_at)"
    );
    this.ctx.storage.sql.exec(`CREATE TABLE IF NOT EXISTS native_team_bookmarks (
      user_id TEXT PRIMARY KEY,
      ciphertext TEXT NOT NULL,
      nonce TEXT NOT NULL,
      version INTEGER NOT NULL DEFAULT 1,
      updated_at INTEGER NOT NULL)`);
    this.backfillEarnedBadges();
  }

  /** Every username this user has held, live or retired (public card images are filed under them). */
  usernamesOf(userId: string): string[] {
    return [...this.ctx.storage.sql.exec("SELECT username FROM usernames WHERE user_id = ?", userId)].map(
      (row) => row.username as string
    );
  }

  /** Every organization the directory has seen this user in, live or since removed. */
  knownOrgIds(userId: string): string[] {
    return [
      ...this.ctx.storage.sql.exec("SELECT DISTINCT org_id FROM organization_memberships WHERE user_id = ?", userId)
    ].map((row) => row.org_id as string);
  }

  // The account deletion log keeps only the pseudonymous user ID, who asked
  // (the user themselves, or the admin's email), and what was removed — never
  // the deleted user's email or name.
  recordDeletion(entry: { id: string; userId: string; source: AccountDeletionSource; requestedBy: string }): void {
    this.ctx.storage.sql.exec(
      `INSERT INTO account_deletions (id, user_id, source, requested_by, requested_at, status)
       VALUES (?, ?, ?, ?, ?, 'running') ON CONFLICT (id) DO NOTHING`,
      entry.id,
      entry.userId,
      entry.source,
      entry.requestedBy,
      Date.now()
    );
  }

  finishDeletion(id: string, status: "done" | "failed", report: Readonly<Record<string, number>> | null, error?: string): void {
    this.ctx.storage.sql.exec(
      "UPDATE account_deletions SET status = ?, finished_at = ?, report = ?, error = ? WHERE id = ?",
      status,
      Date.now(),
      JSON.stringify(report ?? null),
      error ?? null,
      id
    );
  }

  deletions(limit = 50, userId?: string): AccountDeletion[] {
    const capped = Math.max(1, Math.min(limit, 500));
    const rows = userId
      ? this.ctx.storage.sql.exec("SELECT * FROM account_deletions WHERE user_id = ? ORDER BY requested_at DESC LIMIT ?", userId, capped)
      : this.ctx.storage.sql.exec("SELECT * FROM account_deletions ORDER BY requested_at DESC LIMIT ?", capped);
    return [...rows].map((row) => ({
      id: row.id as string,
      userId: row.user_id as string,
      source: row.source as AccountDeletionSource,
      requestedBy: row.requested_by as string,
      requestedAt: row.requested_at as number,
      status: row.status as AccountDeletion["status"],
      finishedAt: (row.finished_at as number | null) ?? null,
      report: typeof row.report === "string" ? (JSON.parse(row.report) as Record<string, number> | null) : null,
      error: (row.error as string | null) ?? null
    }));
  }

  private backfillEarnedBadges(): void {
    this.ctx.storage.transactionSync(() => {
      for (const b of EARNED_BADGES) {
        this.ctx.storage.sql.exec(
          `INSERT INTO badges (badge_id, name, description, icon, created_at) VALUES (?, ?, ?, ?, ?)
           ON CONFLICT (badge_id) DO UPDATE SET
             name = excluded.name, description = excluded.description, icon = excluded.icon`,
          b.id,
          b.name,
          b.description,
          b.icon,
          Date.now()
        );
      }
      this.ctx.storage.sql.exec(
        `UPDATE users SET first_claimed_at = COALESCE((SELECT MIN(n.claimed_at) FROM usernames n WHERE n.user_id = users.user_id), ?)
         WHERE first_claimed_at IS NULL AND (card_scenes IS NOT NULL OR user_id IN (SELECT user_id FROM usernames))`,
        Date.now()
      );
      const unawarded = this.ctx.storage.sql
        .exec(
          `SELECT user_id FROM users u WHERE u.deleted_at IS NULL AND u.first_claimed_at IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM user_badges ub WHERE ub.user_id = u.user_id AND ub.badge_id = ?)
             AND NOT EXISTS (SELECT 1 FROM earned_badge_waivers w WHERE w.user_id = u.user_id AND w.badge_id = ?)`,
          V3_BETA.id,
          V3_BETA.id
        )
        .toArray();
      for (const row of unawarded) this.awardEarnedBadges(row.user_id as string);
    });
  }

  private awardEarnedBadges(userId: string): void {
    const [row] = this.ctx.storage.sql.exec("SELECT first_claimed_at, deleted_at FROM users WHERE user_id = ?", userId).toArray();
    if (!row || row.deleted_at !== null) return;
    const firstClaimedAt = row.first_claimed_at as number | null;
    if (!earnsV3Beta(firstClaimedAt)) return;
    if (this.ctx.storage.sql.exec("SELECT 1 FROM earned_badge_waivers WHERE user_id = ? AND badge_id = ?", userId, V3_BETA.id).toArray().length) {
      return;
    }
    this.ctx.storage.sql.exec(
      "INSERT OR IGNORE INTO user_badges (user_id, badge_id, granted_at, note) VALUES (?, ?, ?, NULL)",
      userId,
      V3_BETA.id,
      firstClaimedAt
    );
  }

  private numberUsers(): void {
    this.ctx.storage.transactionSync(() => {
      let next = (this.ctx.storage.sql.exec("SELECT COALESCE(MAX(user_number), 0) AS n FROM users").one().n as number) + 1;
      const unnumbered = [
        ...this.ctx.storage.sql.exec("SELECT user_id FROM users WHERE user_number IS NULL ORDER BY created_at, user_id")
      ];
      for (const row of unnumbered) {
        this.ctx.storage.sql.exec("UPDATE users SET user_number = ? WHERE user_id = ?", next++, row.user_id);
      }
    });
  }

  defineBadge(badge: { readonly id: string; readonly name: string; readonly description: string | null; readonly icon: string | null }): Badge {
    this.ctx.storage.sql.exec(
      `INSERT INTO badges (badge_id, name, description, icon, created_at) VALUES (?, ?, ?, ?, ?)
       ON CONFLICT (badge_id) DO UPDATE SET
         name = excluded.name, description = excluded.description, icon = excluded.icon`,
      badge.id,
      badge.name,
      badge.description,
      badge.icon,
      Date.now()
    );
    return this.listBadges().find((b) => b.id === badge.id)!;
  }

  listBadges(): Badge[] {
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT b.*, (SELECT COUNT(*) FROM user_badges ub WHERE ub.badge_id = b.badge_id) AS holders
         FROM badges b ORDER BY b.created_at`
      )
    ].map((row) => ({
      id: row.badge_id as string,
      name: row.name as string,
      description: row.description as string | null,
      icon: row.icon as string | null,
      createdAt: row.created_at as number,
      holders: row.holders as number
    }));
  }

  grantBadge(badgeId: string, userIds: readonly string[] | "all", note: string | null): number | undefined {
    if (!this.badgeExists(badgeId)) return undefined;
    const now = Date.now();
    if (userIds === "all") {
      return [
        ...this.ctx.storage.sql.exec(
          `INSERT OR IGNORE INTO user_badges (user_id, badge_id, granted_at, note)
           SELECT user_id, ?, ?, ? FROM users WHERE deleted_at IS NULL RETURNING user_id`,
          badgeId,
          now,
          note
        )
      ].length;
    }
    let granted = 0;
    this.ctx.storage.transactionSync(() => {
      for (const userId of userIds) {
        granted += [
          ...this.ctx.storage.sql.exec(
            "INSERT OR IGNORE INTO user_badges (user_id, badge_id, granted_at, note) VALUES (?, ?, ?, ?) RETURNING user_id",
            userId,
            badgeId,
            now,
            note
          )
        ].length;
      }
    });
    return granted;
  }

  revokeBadge(badgeId: string, userIds: readonly string[]): number {
    let revoked = 0;
    const earned = isEarnedBadge(badgeId);
    this.ctx.storage.transactionSync(() => {
      for (const userId of userIds) {
        if (earned) {
          this.ctx.storage.sql.exec(
            "INSERT OR IGNORE INTO earned_badge_waivers (user_id, badge_id, waived_at) VALUES (?, ?, ?)",
            userId,
            badgeId,
            Date.now()
          );
        }
        revoked += [
          ...this.ctx.storage.sql.exec(
            "DELETE FROM user_badges WHERE user_id = ? AND badge_id = ? RETURNING user_id",
            userId,
            badgeId
          )
        ].length;
      }
    });
    return revoked;
  }

  restoreEarnedBadge(badgeId: string, userIds: readonly string[]): number {
    let restored = 0;
    this.ctx.storage.transactionSync(() => {
      for (const userId of userIds) {
        this.ctx.storage.sql.exec("DELETE FROM earned_badge_waivers WHERE user_id = ? AND badge_id = ?", userId, badgeId);
        const held = () =>
          this.ctx.storage.sql.exec("SELECT 1 FROM user_badges WHERE user_id = ? AND badge_id = ?", userId, badgeId).toArray().length > 0;
        if (held()) continue;
        this.awardEarnedBadges(userId);
        if (held()) restored += 1;
      }
    });
    return restored;
  }

  private badgeExists(badgeId: string): boolean {
    return [...this.ctx.storage.sql.exec("SELECT 1 FROM badges WHERE badge_id = ?", badgeId)].length > 0;
  }

  upsert(user: WorkOsUser): boolean {
    const cursor = this.ctx.storage.sql.exec(
      `INSERT INTO users (user_id, email, first_name, last_name, profile_picture_url, created_at, updated_at, recorded_at, user_number)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ${NEXT_USER_NUMBER})
       ON CONFLICT (user_id) DO UPDATE SET
         email = excluded.email, first_name = excluded.first_name, last_name = excluded.last_name,
         profile_picture_url = excluded.profile_picture_url, created_at = excluded.created_at,
         updated_at = excluded.updated_at, recorded_at = excluded.recorded_at
       WHERE users.deleted_at IS NULL AND excluded.updated_at >= users.updated_at`,
      user.id,
      user.email,
      user.first_name,
      user.last_name,
      user.profile_picture_url,
      user.created_at,
      user.updated_at,
      Date.now()
    );
    return cursor.rowsWritten > 0;
  }

  remove(user: WorkOsUser, deletedAt: string): string | null {
    const username = this.username(user.id);
    this.retireUsername(user.id);
    this.ctx.storage.sql.exec("DELETE FROM user_badges WHERE user_id = ?", user.id);
    this.ctx.storage.sql.exec("DELETE FROM earned_badge_waivers WHERE user_id = ?", user.id);
    this.ctx.storage.sql.exec("DELETE FROM onboarding_done WHERE user_id = ?", user.id);
    this.ctx.storage.sql.exec("UPDATE plugin_keys SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL", Date.now(), user.id);
    this.ctx.storage.sql.exec("UPDATE native_devices SET revoked_at = COALESCE(revoked_at, ?) WHERE user_id = ?", Date.now(), user.id);
    this.ctx.storage.sql.exec(
      "UPDATE team_join_requests SET status = 'denied', resolved_at = ? WHERE user_id = ? AND status = 'pending'",
      Date.now(),
      user.id
    );
    this.ctx.storage.sql.exec("DELETE FROM step_ups WHERE user_id = ?", user.id);
    this.ctx.storage.sql.exec("DELETE FROM native_pairing_sessions WHERE initiator_user_id = ?", user.id);
    this.ctx.storage.sql.exec("DELETE FROM native_team_bookmarks WHERE user_id = ?", user.id);
    this.ctx.storage.sql.exec(
      "UPDATE organization_memberships SET status = 'inactive', deleted_at = COALESCE(deleted_at, ?) WHERE user_id = ? AND deleted_at IS NULL",
      deletedAt,
      user.id
    );
    this.ctx.storage.sql.exec(
      `INSERT INTO users (user_id, created_at, updated_at, deleted_at, recorded_at, user_number)
       VALUES (?, ?, ?, ?, ?, ${NEXT_USER_NUMBER})
       ON CONFLICT (user_id) DO UPDATE SET
         email = NULL, first_name = NULL, last_name = NULL, profile_picture_url = NULL,
         title = NULL, photo_key = NULL,
         deleted_at = excluded.deleted_at, recorded_at = excluded.recorded_at`,
      user.id,
      user.created_at,
      user.updated_at,
      deletedAt,
      Date.now()
    );
    return username;
  }

  photoKey(userId: string): string | null {
    const [row] = this.ctx.storage.sql.exec("SELECT photo_key FROM users WHERE user_id = ?", userId).toArray();
    return (row?.photo_key as string | null | undefined) ?? null;
  }

  username(userId: string): string | null {
    const [row] = this.ctx.storage.sql
      .exec("SELECT username FROM usernames WHERE user_id = ? AND retired_at IS NULL", userId)
      .toArray();
    return (row?.username as string | undefined) ?? null;
  }

  profiles(userIds: readonly string[]): Record<string, MemberProfile> {
    const found: Record<string, MemberProfile> = {};
    for (const userId of new Set(userIds)) {
      const [row] = this.ctx.storage.sql
        .exec(
          `SELECT u.email, u.first_name, u.last_name, u.profile_picture_url, u.title, u.photo_key, n.username FROM users u
           LEFT JOIN usernames n ON n.user_id = u.user_id AND n.retired_at IS NULL
           WHERE u.user_id = ? AND u.deleted_at IS NULL`,
          userId
        )
        .toArray();
      if (!row) continue;
      found[userId] = {
        email: row.email as string | null,
        firstName: row.first_name as string | null,
        lastName: row.last_name as string | null,
        profilePictureUrl: row.profile_picture_url as string | null,
        username: row.username as string | null,
        title: row.title as string | null,
        photoKey: row.photo_key as string | null
      };
    }
    return found;
  }

  setTitle(userId: string, title: string | null): boolean {
    return (
      [...this.ctx.storage.sql.exec("UPDATE users SET title = ? WHERE user_id = ? AND deleted_at IS NULL RETURNING user_id", title, userId)]
        .length > 0
    );
  }

  setPhoto(userId: string, key: string | null): { readonly replaced: string | null } | undefined {
    let answer: { readonly replaced: string | null } | undefined;
    this.ctx.storage.transactionSync(() => {
      const [row] = this.ctx.storage.sql.exec("SELECT photo_key FROM users WHERE user_id = ? AND deleted_at IS NULL", userId).toArray();
      if (!row) return;
      this.ctx.storage.sql.exec("UPDATE users SET photo_key = ? WHERE user_id = ?", key, userId);
      answer = { replaced: (row.photo_key as string | null) ?? null };
    });
    return answer;
  }

  private retireUsername(userId: string): void {
    this.ctx.storage.sql.exec("UPDATE usernames SET retired_at = ? WHERE user_id = ? AND retired_at IS NULL", Date.now(), userId);
  }

  private overAttemptLimit(userId: string): boolean {
    const now = Date.now();
    const seen = this.usernameAttempts.get(userId);
    if (seen && now - seen.windowStart < 60_000) return ++seen.count > USERNAME_ATTEMPTS_PER_MINUTE;
    if (this.usernameAttempts.size >= MAX_TRACKED_ATTEMPTS) this.usernameAttempts.clear();
    this.usernameAttempts.set(userId, { windowStart: now, count: 1 });
    return false;
  }

  private userRefusal(userId: string): "unknown_user" | "deleted_user" | undefined {
    const [row] = this.ctx.storage.sql.exec("SELECT deleted_at FROM users WHERE user_id = ?", userId).toArray();
    if (!row) return "unknown_user";
    return row.deleted_at === null ? undefined : "deleted_user";
  }

  private recordName(userId: string, scenes: number, now: number): void {
    this.ctx.storage.sql.exec(
      "UPDATE users SET card_scenes = COALESCE(card_scenes, ?), first_claimed_at = COALESCE(first_claimed_at, ?) WHERE user_id = ?",
      scenes,
      now,
      userId
    );
    this.awardEarnedBadges(userId);
  }

  checkUsername(userId: string, username: string): boolean | undefined {
    if (this.overAttemptLimit(userId)) return undefined;
    return this.ctx.storage.sql.exec("SELECT 1 FROM usernames WHERE username = ?", username).toArray().length === 0;
  }

  claimUsername(userId: string, username: string, scenes: number): UsernameResult {
    if (this.overAttemptLimit(userId)) return { error: "rate_limited" };
    return this.ctx.storage.transactionSync((): UsernameResult => {
      const refusal = this.userRefusal(userId);
      if (refusal) return { error: refusal };
      const held = this.username(userId);
      if (held) return held === username ? { card: this.card(username)! } : { error: "already_claimed" };
      const now = Date.now();
      const taken =
        this.ctx.storage.sql
          .exec(
            "INSERT INTO usernames (username, user_id, claimed_at) VALUES (?, ?, ?) ON CONFLICT DO NOTHING RETURNING username",
            username,
            userId,
            now
          )
          .toArray().length === 0;
      if (taken) return { error: "username_taken" };
      this.recordName(userId, scenes, now);
      return { card: this.card(username)! };
    });
  }

  setUsername(userId: string, username: string, scenes: number): UsernameResult {
    return this.ctx.storage.transactionSync((): UsernameResult => {
      const refusal = this.userRefusal(userId);
      if (refusal) return { error: refusal };
      const [row] = this.ctx.storage.sql.exec("SELECT user_id, retired_at FROM usernames WHERE username = ?", username).toArray();
      if (row && row.user_id !== userId) return { error: row.retired_at === null ? "username_taken" : "username_retired" };
      this.retireUsername(userId);
      const now = Date.now();
      this.ctx.storage.sql.exec(
        `INSERT INTO usernames (username, user_id, claimed_at) VALUES (?, ?, ?)
         ON CONFLICT (username) DO UPDATE SET retired_at = NULL`,
        username,
        userId,
        now
      );
      this.recordName(userId, scenes, now);
      return { card: this.card(username)! };
    });
  }

  setCardFace(userId: string, scene: number | null, holo: Holo | null): string | null | undefined {
    if (this.userRefusal(userId)) return undefined;
    this.ctx.storage.sql.exec("UPDATE users SET card_scene = ?, card_holo = ? WHERE user_id = ?", scene, holo, userId);
    return this.username(userId);
  }

  clearUsername(userId: string, release: boolean): string | null {
    const username = this.username(userId);
    if (!username) return null;
    if (release) this.ctx.storage.sql.exec("DELETE FROM usernames WHERE username = ?", username);
    else this.retireUsername(userId);
    return username;
  }

  card(username: string): PublicCard | undefined {
    const [row] = this.ctx.storage.sql
      .exec(
        `SELECT u.user_id, u.user_number, u.first_name, u.created_at, u.card_scenes, u.card_scene, u.card_holo
         FROM usernames n JOIN users u ON u.user_id = n.user_id
         WHERE n.username = ? AND n.retired_at IS NULL AND u.deleted_at IS NULL`,
        username
      )
      .toArray();
    if (!row) return undefined;
    const badges = this.ctx.storage.sql
      .exec(
        `SELECT b.badge_id, b.name, b.icon FROM user_badges ub JOIN badges b ON b.badge_id = ub.badge_id
         WHERE ub.user_id = ? ORDER BY b.badge_id = ? DESC, b.created_at, b.rowid`,
        row.user_id,
        LEADING_BADGE
      )
      .toArray();
    const seeded = deriveCard(row.user_id as string, row.card_scenes as number);
    const scene = row.card_scene === null ? seeded.scene : (row.card_scene as number);
    const holo = row.card_holo === null ? seeded.holo : (row.card_holo as Holo);
    const sky = seeded.sky;
    return {
      username,
      firstName: cardFirstName(row.first_name as string | null, username),
      userNumber: row.user_number as number,
      joinedOn: new Date(row.created_at as string).toISOString().slice(0, 10),
      badges: badges.map((b) => ({ id: b.badge_id as string, name: b.name as string, icon: b.icon as string | null })),
      scene,
      holo,
      sky
    };
  }

  claimOrgCreation(userId: string): OrgCreationClaim {
    return this.ctx.storage.transactionSync((): OrgCreationClaim => {
      const now = Date.now();
      const [inFlight] = this.ctx.storage.sql
        .exec("SELECT claim_id, claimed_at FROM org_creation_claims WHERE user_id = ?", userId)
        .toArray();
      if (inFlight && now - (inFlight.claimed_at as number) < ORG_CLAIM_STALE_MS) {
        return { error: "busy" };
      }
      const createdCount = this.ctx.storage.sql
        .exec(
          `SELECT COUNT(*) AS n
           FROM org_creations c
           LEFT JOIN organizations o ON o.org_id = c.org_id
           WHERE c.user_id = ?
             AND o.deleted_at IS NULL
             AND NOT EXISTS (
               SELECT 1 FROM organization_memberships m
               WHERE m.org_id = c.org_id AND m.user_id = c.user_id AND m.deleted_at IS NOT NULL
                 AND NOT EXISTS (
                   SELECT 1 FROM organization_memberships m2
                   WHERE m2.org_id = c.org_id AND m2.user_id = c.user_id AND m2.deleted_at IS NULL
                 )
             )`,
          userId
        )
        .one().n as number;
      if (createdCount >= MAX_CREATED_ORGS_PER_USER) {
        return { error: "org_limit", limit: MAX_CREATED_ORGS_PER_USER };
      }
      const claimId = crypto.randomUUID();
      this.ctx.storage.sql.exec(
        `INSERT INTO org_creation_claims (user_id, claim_id, claimed_at) VALUES (?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET claim_id = excluded.claim_id, claimed_at = excluded.claimed_at`,
        userId,
        claimId,
        now
      );
      return { claimId };
    });
  }

  finishOrgCreation(userId: string, claimId: string, orgId: string): void {
    this.ctx.storage.transactionSync(() => {
      const released = this.ctx.storage.sql
        .exec(
          "DELETE FROM org_creation_claims WHERE user_id = ? AND claim_id = ? RETURNING claim_id",
          userId,
          claimId
        )
        .toArray();
      if (released.length === 0) return;
      this.ctx.storage.sql.exec(
        "INSERT OR IGNORE INTO org_creations (org_id, user_id, claim_id, created_at) VALUES (?, ?, ?, ?)",
        orgId,
        userId,
        claimId,
        Date.now()
      );
    });
  }

  releaseOrgCreation(userId: string, claimId: string): void {
    this.ctx.storage.sql.exec("DELETE FROM org_creation_claims WHERE user_id = ? AND claim_id = ?", userId, claimId);
  }

  takeInviteQuota(userId: string, count: number): boolean {
    return this.ctx.storage.transactionSync(() => {
      const now = Date.now();
      const windows = [
        { table: "invite_quota", span: 3_600_000, cap: INVITES_PER_HOUR },
        { table: "invite_quota_day", span: 86_400_000, cap: INVITES_PER_DAY }
      ].map(({ table, span, cap }) => {
        const [row] = this.ctx.storage.sql.exec(`SELECT window_start, sent FROM ${table} WHERE user_id = ?`, userId).toArray();
        const fresh = !row || now - (row.window_start as number) >= span;
        return { table, cap, start: fresh ? now : (row.window_start as number), sent: fresh ? 0 : (row.sent as number) };
      });
      if (windows.some((w) => w.sent + count > w.cap)) return false;
      for (const w of windows) {
        this.ctx.storage.sql.exec(
          `INSERT INTO ${w.table} (user_id, window_start, sent) VALUES (?, ?, ?)
           ON CONFLICT (user_id) DO UPDATE SET window_start = excluded.window_start, sent = excluded.sent`,
          userId,
          w.start,
          w.sent + count
        );
      }
      return true;
    });
  }

  issueStepUp(userId: string, tokenHash: string, ttlMs: number, max: number): number {
    const now = Date.now();
    const expiresAt = now + ttlMs;
    this.ctx.storage.transactionSync(() => {
      this.ctx.storage.sql.exec("DELETE FROM step_ups WHERE expires_at <= ?", now);
      this.ctx.storage.sql.exec(
        "INSERT INTO step_ups (token_hash, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)",
        tokenHash,
        userId,
        now,
        expiresAt
      );
      this.ctx.storage.sql.exec(
        `DELETE FROM step_ups WHERE user_id = ? AND token_hash NOT IN
           (SELECT token_hash FROM step_ups WHERE user_id = ? ORDER BY created_at DESC, token_hash LIMIT ?)`,
        userId,
        userId,
        max
      );
    });
    return expiresAt;
  }

  hasStepUp(userId: string, tokenHash: string | undefined): boolean {
    if (!tokenHash) return false;
    return (
      this.ctx.storage.sql
        .exec("SELECT 1 FROM step_ups WHERE token_hash = ? AND user_id = ? AND expires_at > ?", tokenHash, userId, Date.now())
        .toArray().length > 0
    );
  }

  useStepUp(userId: string, tokenHash: string | undefined): boolean {
    if (!tokenHash) return false;
    return (
      this.ctx.storage.sql
        .exec(
          "DELETE FROM step_ups WHERE token_hash = ? AND user_id = ? AND expires_at > ? RETURNING token_hash",
          tokenHash,
          userId,
          Date.now()
        )
        .toArray().length > 0
    );
  }

  reserveImage(userId: string, imageKey: string, bytes: number): ImageReservation {
    return this.ctx.storage.transactionSync((): ImageReservation => {
      if (this.userRefusal(userId) === "deleted_user") return "deleted_user";
      const now = Date.now();
      this.ctx.storage.sql.exec("DELETE FROM user_images WHERE deleted_at IS NOT NULL AND deleted_at <= ?", now - 86_400_000);
      const held = this.ctx.storage.sql
        .exec("SELECT COUNT(*) AS n, COALESCE(SUM(bytes), 0) AS b FROM user_images WHERE user_id = ? AND deleted_at IS NULL", userId)
        .one();
      const today = this.ctx.storage.sql
        .exec("SELECT COUNT(*) AS n FROM user_images WHERE user_id = ? AND created_at > ?", userId, now - 86_400_000)
        .one().n as number;
      if (today >= IMAGE_UPLOADS_PER_DAY) return "rate_limited";
      if ((held.n as number) >= MAX_IMAGES_PER_USER) return "too_many";
      if ((held.b as number) + bytes > MAX_IMAGE_BYTES_PER_USER) return "too_large";
      this.ctx.storage.sql.exec(
        "INSERT INTO user_images (image_key, user_id, bytes, created_at) VALUES (?, ?, ?, ?)",
        imageKey,
        userId,
        bytes,
        now
      );
      return "ok";
    });
  }

  dropImage(userId: string, imageKey: string): boolean {
    const rows = this.ctx.storage.sql
      .exec(
        "UPDATE user_images SET deleted_at = ? WHERE image_key = ? AND user_id = ? AND deleted_at IS NULL RETURNING image_key",
        Date.now(),
        imageKey,
        userId
      )
      .toArray();
    return rows.length > 0;
  }

  takeImages(userId: string): string[] {
    return this.ctx.storage.sql
      .exec("UPDATE user_images SET deleted_at = ? WHERE user_id = ? AND deleted_at IS NULL RETURNING image_key", Date.now(), userId)
      .toArray()
      .map((row) => row.image_key as string);
  }

  lockOrg(orgId: string, holder: string): boolean {
    const now = Date.now();
    return (
      this.ctx.storage.sql
        .exec(
          `INSERT INTO org_locks (org_id, holder, expires_at) VALUES (?, ?, ?)
           ON CONFLICT (org_id) DO UPDATE SET holder = excluded.holder, expires_at = excluded.expires_at
           WHERE org_locks.expires_at <= ? OR org_locks.holder = excluded.holder
           RETURNING org_id`,
          orgId,
          holder,
          now + ORG_LOCK_MS,
          now
        )
        .toArray().length > 0
    );
  }

  unlockOrg(orgId: string, holder: string): void {
    this.ctx.storage.sql.exec("DELETE FROM org_locks WHERE org_id = ? AND holder = ?", orgId, holder);
  }

  onboarding(userId: string): Record<string, string> {
    const done: Record<string, string> = {};
    for (const row of this.ctx.storage.sql.exec(
      "SELECT page_id, done_at FROM onboarding_done WHERE user_id = ? ORDER BY done_at, page_id",
      userId
    )) {
      done[row.page_id as string] = new Date(row.done_at as number).toISOString();
    }
    return done;
  }

  markOnboarding(userId: string, pageIds: readonly string[]): Record<string, string> | undefined {
    const recorded = this.ctx.storage.transactionSync(() => {
      const held = new Set(
        this.ctx.storage.sql.exec("SELECT page_id FROM onboarding_done WHERE user_id = ?", userId).toArray().map((r) => r.page_id as string)
      );
      const fresh = [...new Set(pageIds)].filter((id) => !held.has(id));
      if (held.size + fresh.length > MAX_ONBOARDING_PAGES) return false;
      const now = Date.now();
      for (const pageId of fresh) {
        this.ctx.storage.sql.exec("INSERT INTO onboarding_done (user_id, page_id, done_at) VALUES (?, ?, ?)", userId, pageId, now);
      }
      return true;
    });
    return recorded ? this.onboarding(userId) : undefined;
  }

  registerPluginKey(userId: string, key: string, deviceId: string | null, stepUpHash?: string): PluginKeyRegistration {
    return this.ctx.storage.transactionSync((): PluginKeyRegistration => {
      const [row] = this.ctx.storage.sql.exec("SELECT user_id, revoked_at FROM plugin_keys WHERE key = ?", key).toArray();
      if (row) {
        if (row.user_id !== userId) return "key_taken";
        return row.revoked_at === null ? "registered" : "key_revoked";
      }
      if (this.userRefusal(userId) === "deleted_user") return "deleted_user";
      const now = Date.now();
      const today = this.ctx.storage.sql
        .exec("SELECT COUNT(*) AS n FROM plugin_keys WHERE user_id = ? AND created_at > ?", userId, now - 86_400_000)
        .one().n as number;
      if (today >= PLUGIN_KEYS_PER_DAY) return "rate_limited";
      if (!this.useStepUp(userId, stepUpHash)) return "step_up_required";
      this.ctx.storage.sql.exec(
        "INSERT INTO plugin_keys (key, user_id, device_id, created_at) VALUES (?, ?, ?, ?)",
        key,
        userId,
        deviceId,
        now
      );
      return "registered";
    });
  }

  async pluginKey(key: string, viewerId: string): Promise<PluginKeyLookup | undefined> {
    const [row] = this.ctx.storage.sql.exec("SELECT user_id, created_at, revoked_at FROM plugin_keys WHERE key = ?", key).toArray();
    if (!row) return undefined;
    const username = this.username(row.user_id as string);
    const mine = row.user_id === viewerId;
    const revoked = row.revoked_at !== null;
    if (!mine && !revoked && username === null) return undefined;
    return {
      key,
      username,
      mine,
      revoked,
      verified: !revoked && username !== null,
      fingerprint: await pluginKeyFingerprint(key),
      firstSeen: row.created_at as number,
      revokedAt: row.revoked_at as number | null
    };
  }

  pluginKeyDevice(key: string, userId: string): string | null {
    const [row] = this.ctx.storage.sql
      .exec("SELECT device_id FROM plugin_keys WHERE key = ? AND user_id = ? AND revoked_at IS NULL", key, userId)
      .toArray();
    return (row?.device_id as string | null | undefined) ?? null;
  }

  async pluginKeys(userId: string, since?: number): Promise<PluginKeyRow[]> {
    const rows = this.ctx.storage.sql
      .exec(
        `SELECT key, device_id, created_at, revoked_at FROM plugin_keys WHERE user_id = ?
           AND (? IS NULL OR created_at > ? OR revoked_at > ?) ORDER BY created_at, key`,
        userId,
        since ?? null,
        since ?? null,
        since ?? null
      )
      .toArray();
    return Promise.all(
      rows.map(async (row) => ({
        key: row.key as string,
        fingerprint: await pluginKeyFingerprint(row.key as string),
        deviceId: row.device_id as string | null,
        createdAt: row.created_at as number,
        revokedAt: row.revoked_at as number | null
      }))
    );
  }

  revokePluginKey(userId: string, key: string): boolean {
    const [row] = this.ctx.storage.sql.exec("SELECT user_id FROM plugin_keys WHERE key = ?", key).toArray();
    if (row?.user_id !== userId) return false;
    this.ctx.storage.sql.exec("UPDATE plugin_keys SET revoked_at = COALESCE(revoked_at, ?) WHERE key = ?", Date.now(), key);
    return true;
  }

  list(): DirectoryUser[] {
    const onboarding = new Map<string, string[]>();
    for (const row of this.ctx.storage.sql.exec("SELECT user_id, page_id FROM onboarding_done ORDER BY done_at, page_id")) {
      const done = onboarding.get(row.user_id as string) ?? [];
      done.push(row.page_id as string);
      onboarding.set(row.user_id as string, done);
    }
    const badges = new Map<string, UserBadge[]>();
    for (const row of this.ctx.storage.sql.exec("SELECT * FROM user_badges ORDER BY granted_at, badge_id")) {
      const userId = row.user_id as string;
      const held = badges.get(userId) ?? [];
      held.push({ id: row.badge_id as string, grantedAt: row.granted_at as number, note: row.note as string | null });
      badges.set(userId, held);
    }
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT u.*, n.username,
          (SELECT c.org_id FROM org_creations c
           LEFT JOIN organizations o ON o.org_id = c.org_id
           WHERE c.user_id = u.user_id AND o.deleted_at IS NULL
           ORDER BY c.created_at ASC, c.org_id ASC LIMIT 1) AS created_org_id
         FROM users u
         LEFT JOIN usernames n ON n.user_id = u.user_id AND n.retired_at IS NULL
         ORDER BY u.created_at`
      )
    ].map((row) => {
      const first = row.first_name as string | null;
      const last = row.last_name as string | null;
      return {
        userId: row.user_id as string,
        userNumber: row.user_number as number,
        email: row.email as string | null,
        name: fullName(first, last),
        firstName: first,
        lastName: last,
        profilePictureUrl: row.profile_picture_url as string | null,
        joinedAt: row.created_at as string,
        updatedAt: row.updated_at as string,
        deletedAt: row.deleted_at as string | null,
        username: row.username as string | null,
        firstClaimedAt: row.first_claimed_at === null ? null : new Date(row.first_claimed_at as number).toISOString(),
        badges: badges.get(row.user_id as string) ?? [],
        onboardingDone: onboarding.get(row.user_id as string) ?? [],
        createdOrgId: row.created_org_id as string | null
      };
    });
  }

  upsertOrganization(org: WorkOsOrganization): boolean {
    const cursor = this.ctx.storage.sql.exec(
      `INSERT INTO organizations (org_id, name, external_id, domains, created_at, updated_at, recorded_at)
       VALUES (?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT (org_id) DO UPDATE SET
         name = excluded.name, external_id = excluded.external_id, domains = excluded.domains,
         created_at = excluded.created_at, updated_at = excluded.updated_at, recorded_at = excluded.recorded_at
       WHERE organizations.deleted_at IS NULL AND excluded.updated_at >= organizations.updated_at`,
      org.id,
      org.name,
      org.external_id,
      JSON.stringify(org.domains),
      org.created_at,
      org.updated_at,
      Date.now()
    );
    return cursor.rowsWritten > 0;
  }

  removeOrganization(org: WorkOsOrganization, deletedAt: string): void {
    const now = Date.now();
    this.ctx.storage.transactionSync(() => {
      this.ctx.storage.sql.exec(
        `INSERT INTO organizations (org_id, created_at, updated_at, deleted_at, recorded_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (org_id) DO UPDATE SET
           name = NULL, external_id = NULL, domains = '[]',
           deleted_at = excluded.deleted_at, recorded_at = excluded.recorded_at`,
        org.id,
        org.created_at,
        org.updated_at,
        deletedAt,
        now
      );
      this.ctx.storage.sql.exec(
        "UPDATE organization_memberships SET status = 'inactive', deleted_at = COALESCE(deleted_at, ?) WHERE org_id = ? AND deleted_at IS NULL",
        deletedAt,
        org.id
      );
      this.ctx.storage.sql.exec(
        "UPDATE team_invites SET revoked_at = COALESCE(revoked_at, ?) WHERE org_id = ?",
        now,
        org.id
      );
      this.ctx.storage.sql.exec(
        "UPDATE team_join_requests SET status = 'denied', resolved_at = ? WHERE org_id = ? AND status = 'pending'",
        now,
        org.id
      );
    });
  }

  upsertMembership(membership: WorkOsMembership): boolean {
    const cursor = this.ctx.storage.sql.exec(
      `INSERT INTO organization_memberships (membership_id, org_id, user_id, role, status, created_at, updated_at, recorded_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT (membership_id) DO UPDATE SET
         role = excluded.role, status = excluded.status, created_at = excluded.created_at,
         updated_at = excluded.updated_at, recorded_at = excluded.recorded_at
       WHERE organization_memberships.deleted_at IS NULL AND excluded.updated_at >= organization_memberships.updated_at`,
      membership.id,
      membership.organization_id,
      membership.user_id,
      membership.role,
      membership.status,
      membership.created_at,
      membership.updated_at,
      Date.now()
    );
    return cursor.rowsWritten > 0;
  }

  removeMembership(membership: WorkOsMembership, deletedAt: string): void {
    this.ctx.storage.sql.exec(
      `INSERT INTO organization_memberships (membership_id, org_id, user_id, role, status, created_at, updated_at, deleted_at, recorded_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT (membership_id) DO UPDATE SET
         deleted_at = excluded.deleted_at, recorded_at = excluded.recorded_at`,
      membership.id,
      membership.organization_id,
      membership.user_id,
      membership.role,
      membership.status,
      membership.created_at,
      membership.updated_at,
      deletedAt,
      Date.now()
    );
  }

  listOrganizations(): DirectoryOrganization[] {
    const members = new Map<string, OrganizationMember[]>();
    for (const row of this.ctx.storage.sql.exec(
      `SELECT m.*, u.user_number, u.email, u.first_name, u.last_name, u.profile_picture_url
       FROM organization_memberships m LEFT JOIN users u ON u.user_id = m.user_id
       WHERE m.deleted_at IS NULL AND u.deleted_at IS NULL
       ORDER BY m.created_at, m.membership_id`
    )) {
      const orgId = row.org_id as string;
      const held = members.get(orgId) ?? [];
      held.push({
        membershipId: row.membership_id as string,
        userId: row.user_id as string,
        userNumber: row.user_number as number | null,
        email: row.email as string | null,
        name: fullName(row.first_name as string | null, row.last_name as string | null),
        profilePictureUrl: row.profile_picture_url as string | null,
        role: row.role as string | null,
        status: row.status as string,
        joinedAt: row.created_at as string
      });
      members.set(orgId, held);
    }
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT o.*, c.user_id AS created_by FROM organizations o
         LEFT JOIN org_creations c ON c.org_id = o.org_id
         ORDER BY o.created_at, o.org_id`
      )
    ].map((row) => {
      const held = row.deleted_at === null ? (members.get(row.org_id as string) ?? []) : [];
      return {
        orgId: row.org_id as string,
        name: row.name as string | null,
        externalId: row.external_id as string | null,
        domains: JSON.parse(row.domains as string) as string[],
        createdAt: row.created_at as string,
        updatedAt: row.updated_at as string,
        deletedAt: row.deleted_at as string | null,
        createdBy: row.created_by as string | null,
        memberCount: held.filter((m) => m.status === "active").length,
        members: held
      };
    });
  }

  orgMembershipStatus(orgId: string, userId: string): OrgMembershipStatus {
    const [org] = this.ctx.storage.sql
      .exec("SELECT deleted_at FROM organizations WHERE org_id = ?", orgId)
      .toArray();
    const [anyMember] = this.ctx.storage.sql
      .exec("SELECT 1 AS ok FROM organization_memberships WHERE org_id = ? LIMIT 1", orgId)
      .toArray();
    const [member] = this.ctx.storage.sql
      .exec(
        `SELECT role, status, deleted_at FROM organization_memberships
         WHERE org_id = ? AND user_id = ?
         ORDER BY (deleted_at IS NOT NULL) ASC, updated_at DESC, recorded_at DESC
         LIMIT 1`,
        orgId,
        userId
      )
      .toArray();
    return {
      orgKnown: org !== undefined,
      orgDeleted: org !== undefined && org.deleted_at !== null,
      memberRole: (member?.role as string | null | undefined) ?? null,
      memberStatus: (member?.status as string | null | undefined) ?? null,
      memberDeleted: member !== undefined && member.deleted_at !== null,
      anyMembersRecorded: anyMember !== undefined
    };
  }

  orgNames(orgIds: readonly string[]): Record<string, string> {
    const names: Record<string, string> = {};
    for (const orgId of new Set(orgIds)) {
      const [row] = this.ctx.storage.sql
        .exec("SELECT name FROM organizations WHERE org_id = ? AND deleted_at IS NULL AND name IS NOT NULL", orgId)
        .toArray();
      if (row?.name) names[orgId] = row.name as string;
    }
    return names;
  }

  orgMemberIds(orgId: string): string[] {
    return [
      ...this.ctx.storage.sql.exec("SELECT DISTINCT user_id FROM organization_memberships WHERE org_id = ?", orgId)
    ].map((row) => row.user_id as string);
  }

  activeOrgAdmins(orgId: string): string[] {
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT DISTINCT m.user_id FROM organization_memberships m
         LEFT JOIN users u ON u.user_id = m.user_id
         WHERE m.org_id = ? AND m.role = 'admin' AND m.status = 'active' AND m.deleted_at IS NULL
           AND (u.user_id IS NULL OR u.deleted_at IS NULL)
         ORDER BY m.created_at ASC, m.membership_id ASC`,
        orgId
      )
    ].map((row) => row.user_id as string);
  }

  activeOrgMembers(orgId: string): string[] {
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT DISTINCT m.user_id FROM organization_memberships m
         LEFT JOIN users u ON u.user_id = m.user_id
         WHERE m.org_id = ? AND m.status = 'active' AND m.deleted_at IS NULL
           AND (u.user_id IS NULL OR u.deleted_at IS NULL)
         ORDER BY m.created_at ASC, m.membership_id ASC`,
        orgId
      )
    ].map((row) => row.user_id as string);
  }

  markUserMembershipsDeleted(userId: string, deletedAt: string): void {
    this.ctx.storage.sql.exec(
      "UPDATE organization_memberships SET status = 'inactive', deleted_at = COALESCE(deleted_at, ?) WHERE user_id = ? AND deleted_at IS NULL",
      deletedAt,
      userId
    );
  }

  // ── Native accountless identity, devices, orgs & shareable team invites ──

  issueNativeChallenge(
    purpose: NativeChallengePurpose,
    ttlMs = 60_000,
    clientKey?: string
  ): NativeChallenge | null {
    const now = Date.now();
    const expiresAt = now + ttlMs;
    const nonce = b64urlEncode(crypto.getRandomValues(new Uint8Array(32)));
    const normalizedClientKey =
      typeof clientKey === "string" && clientKey.length > 0 ? clientKey.slice(0, 128) : null;
    const issued = this.ctx.storage.transactionSync(() => {
      this.ctx.storage.sql.exec("DELETE FROM native_challenges WHERE expires_at <= ?", now);
      if (normalizedClientKey !== null) {
        const clientCount = this.ctx.storage.sql
          .exec("SELECT COUNT(*) AS n FROM native_challenges WHERE client_key = ?", normalizedClientKey)
          .one().n as number;
        if (clientCount >= MAX_LIVE_CHALLENGES_PER_CLIENT) {
          return false;
        }
      }
      const count = this.ctx.storage.sql.exec("SELECT COUNT(*) AS n FROM native_challenges").one().n as number;
      if (count >= MAX_LIVE_CHALLENGES) {
        return false;
      }
      this.ctx.storage.sql.exec(
        "INSERT INTO native_challenges (nonce, purpose, created_at, expires_at, client_key) VALUES (?, ?, ?, ?, ?)",
        nonce,
        purpose,
        now,
        expiresAt,
        normalizedClientKey
      );
      return true;
    });
    return issued ? { nonce, expiresAt } : null;
  }

  consumeNativeChallenge(nonce: string, purpose: NativeChallengePurpose): boolean {
    const now = Date.now();
    return (
      this.ctx.storage.sql
        .exec(
          "DELETE FROM native_challenges WHERE nonce = ? AND purpose = ? AND expires_at > ? RETURNING nonce",
          nonce,
          purpose,
          now
        )
        .toArray().length > 0
    );
  }

  private readNativeProfile(userId: string): NativeUserProfile | undefined {
    const [row] = this.ctx.storage.sql
      .exec(
        `SELECT u.user_id, u.email, u.first_name, u.last_name, u.profile_picture_url,
                u.title, u.photo_key, u.created_at, u.updated_at, n.username
         FROM users u
         LEFT JOIN usernames n ON n.user_id = u.user_id AND n.retired_at IS NULL
         WHERE u.user_id = ? AND u.deleted_at IS NULL`,
        userId
      )
      .toArray();
    if (!row) return undefined;
    return {
      id: row.user_id as string,
      email: (row.email as string | null) ?? null,
      firstName: (row.first_name as string | null) ?? null,
      lastName: (row.last_name as string | null) ?? null,
      profilePictureUrl: (row.profile_picture_url as string | null) ?? null,
      title: (row.title as string | null) ?? null,
      photoKey: (row.photo_key as string | null) ?? null,
      username: (row.username as string | null) ?? null,
      createdAt: row.created_at as string,
      updatedAt: row.updated_at as string
    };
  }

  upsertNativeIdentityAndDevice(input: {
    readonly userId: string;
    readonly rootPubKey: string;
    readonly deviceId: string;
    readonly devicePubKey: string;
    readonly deviceName: string | null;
    readonly platform: string | null;
    readonly tier: NativeDeviceTier;
    readonly issuedAt: number;
    readonly firstName: string | null;
    readonly lastName: string | null;
    readonly title: string | null;
  }): NativeIdentityUpsertResult {
    return this.ctx.storage.transactionSync((): NativeIdentityUpsertResult => {
      if (this.userRefusal(input.userId) === "deleted_user") {
        return { ok: false, error: "deleted_user" };
      }
      const [existingIdentity] = this.ctx.storage.sql
        .exec("SELECT root_pub_key FROM native_identities WHERE user_id = ?", input.userId)
        .toArray();
      if (existingIdentity && existingIdentity.root_pub_key !== input.rootPubKey) {
        return { ok: false, error: "key_conflict" };
      }
      const [keyOwner] = this.ctx.storage.sql
        .exec("SELECT user_id FROM native_identities WHERE root_pub_key = ?", input.rootPubKey)
        .toArray();
      if (keyOwner && keyOwner.user_id !== input.userId) {
        return { ok: false, error: "key_conflict" };
      }
      const [foreignDeviceKey] = this.ctx.storage.sql
        .exec("SELECT user_id FROM native_devices WHERE device_pub_key = ? AND user_id != ? LIMIT 1", input.devicePubKey, input.userId)
        .toArray();
      if (foreignDeviceKey) {
        return { ok: false, error: "key_conflict" };
      }
      const [existingDevice] = this.ctx.storage.sql
        .exec(
          "SELECT device_pub_key, revoked_at FROM native_devices WHERE user_id = ? AND device_id = ?",
          input.userId,
          input.deviceId
        )
        .toArray();
      if (existingDevice) {
        if (existingDevice.revoked_at !== null) {
          return { ok: false, error: "device_revoked" };
        }
        if (existingDevice.device_pub_key !== input.devicePubKey) {
          return { ok: false, error: "key_conflict" };
        }
      }
      const [revokedKey] = this.ctx.storage.sql
        .exec(
          "SELECT 1 FROM native_devices WHERE user_id = ? AND device_pub_key = ? AND revoked_at IS NOT NULL LIMIT 1",
          input.userId,
          input.devicePubKey
        )
        .toArray();
      if (revokedKey) {
        return { ok: false, error: "device_revoked" };
      }

      const now = Date.now();
      const iso = new Date(now).toISOString();
      this.ctx.storage.sql.exec(
        `INSERT INTO users (user_id, email, first_name, last_name, profile_picture_url, created_at, updated_at, recorded_at, user_number, title)
         VALUES (?, NULL, ?, ?, NULL, ?, ?, ?, ${NEXT_USER_NUMBER}, ?)
         ON CONFLICT (user_id) DO UPDATE SET
           first_name = COALESCE(users.first_name, excluded.first_name),
           last_name = CASE WHEN users.first_name IS NULL THEN excluded.last_name ELSE users.last_name END,
           title = COALESCE(users.title, excluded.title),
           updated_at = excluded.updated_at,
           recorded_at = excluded.recorded_at
         WHERE users.deleted_at IS NULL`,
        input.userId,
        input.firstName,
        input.lastName,
        iso,
        iso,
        now,
        input.title
      );
      this.ctx.storage.sql.exec(
        `INSERT INTO native_identities (user_id, root_pub_key, created_at, updated_at)
         VALUES (?, ?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET updated_at = excluded.updated_at`,
        input.userId,
        input.rootPubKey,
        now,
        now
      );
      this.ctx.storage.sql.exec(
        `INSERT INTO native_devices (user_id, device_id, device_pub_key, device_name, platform, tier, issued_at, first_seen_at, last_seen_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (user_id, device_id) DO UPDATE SET
           device_name = COALESCE(excluded.device_name, native_devices.device_name),
           platform = COALESCE(excluded.platform, native_devices.platform),
           tier = excluded.tier,
           last_seen_at = excluded.last_seen_at`,
        input.userId,
        input.deviceId,
        input.devicePubKey,
        input.deviceName,
        input.platform,
        input.tier,
        input.issuedAt,
        now,
        now
      );
      const profile = this.readNativeProfile(input.userId)!;
      return { ok: true, profile };
    });
  }

  nativeRootPubKey(userId: string): string | null {
    const [row] = this.ctx.storage.sql
      .exec(
        `SELECT i.root_pub_key FROM native_identities i
         JOIN users u ON u.user_id = i.user_id
         WHERE i.user_id = ? AND u.deleted_at IS NULL`,
        userId
      )
      .toArray();
    return (row?.root_pub_key as string | undefined) ?? null;
  }

  listNativeDevices(userId: string): NativeDeviceRecord[] {
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT device_id, device_pub_key, device_name, platform, tier, issued_at, first_seen_at, last_seen_at, revoked_at
         FROM native_devices WHERE user_id = ? ORDER BY first_seen_at ASC, device_id ASC`,
        userId
      )
    ].map((row) => ({
      deviceId: row.device_id as string,
      devicePubKey: row.device_pub_key as string,
      deviceName: (row.device_name as string | null) ?? null,
      platform: (row.platform as string | null) ?? null,
      tier: (row.tier === "full" ? "full" : "delegate") as NativeDeviceTier,
      issuedAt: row.issued_at as number,
      firstSeenAt: row.first_seen_at as number,
      lastSeenAt: row.last_seen_at as number,
      revokedAt: (row.revoked_at as number | null) ?? null
    }));
  }

  revokeNativeDevice(userId: string, deviceId: string): "revoked" | "already_revoked" | "not_found" {
    return this.ctx.storage.transactionSync(() => {
      const [row] = this.ctx.storage.sql
        .exec("SELECT revoked_at FROM native_devices WHERE user_id = ? AND device_id = ?", userId, deviceId)
        .toArray();
      if (!row) return "not_found";
      if (row.revoked_at !== null) return "already_revoked";
      this.ctx.storage.sql.exec(
        "UPDATE native_devices SET revoked_at = ? WHERE user_id = ? AND device_id = ?",
        Date.now(),
        userId,
        deviceId
      );
      return "revoked";
    });
  }

  isNativeDeviceRevoked(userId: string, deviceId: string): boolean {
    const [row] = this.ctx.storage.sql
      .exec("SELECT revoked_at FROM native_devices WHERE user_id = ? AND device_id = ?", userId, deviceId)
      .toArray();
    return row !== undefined && row.revoked_at !== null;
  }

  nativeDeviceByKey(devicePubKey: string, userId: string): string | null {
    const [row] = this.ctx.storage.sql
      .exec(
        "SELECT device_id FROM native_devices WHERE device_pub_key = ? AND user_id = ? AND revoked_at IS NULL",
        devicePubKey,
        userId
      )
      .toArray();
    return (row?.device_id as string | undefined) ?? null;
  }

  getNativeUser(userId: string): NativeUserProfile | undefined {
    return this.readNativeProfile(userId);
  }

  updateNativeUserName(userId: string, firstName: string, lastName: string): NativeUserProfile | undefined {
    const now = Date.now();
    const iso = new Date(now).toISOString();
    const updated = this.ctx.storage.sql
      .exec(
        `UPDATE users SET first_name = ?, last_name = ?, updated_at = ?, recorded_at = ?
         WHERE user_id = ? AND deleted_at IS NULL RETURNING user_id`,
        firstName,
        lastName || null,
        iso,
        now,
        userId
      )
      .toArray();
    return updated.length > 0 ? this.readNativeProfile(userId) : undefined;
  }

  listUserOrgs(userId: string): NativeOrgMembershipRow[] {
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT m.membership_id, m.org_id, o.name, m.role
         FROM organization_memberships m
         JOIN organizations o ON o.org_id = m.org_id
         WHERE m.user_id = ? AND m.status = 'active' AND m.deleted_at IS NULL AND o.deleted_at IS NULL
         ORDER BY m.created_at ASC, m.membership_id ASC`,
        userId
      )
    ].map((row) => ({
      id: row.membership_id as string,
      organizationId: row.org_id as string,
      name: (row.name as string | null) ?? (row.org_id as string),
      role: (row.role as string | null) ?? null
    }));
  }

  createNativeOrg(userId: string, name: string): { readonly organizationId: string; readonly membershipId: string; readonly name: string } {
    const now = Date.now();
    const iso = new Date(now).toISOString();
    const organizationId = `org_${crypto.randomUUID().replace(/-/g, "")}`;
    const membershipId = `om_${crypto.randomUUID().replace(/-/g, "")}`;
    this.ctx.storage.transactionSync(() => {
      this.ctx.storage.sql.exec(
        `INSERT INTO organizations (org_id, name, external_id, domains, created_at, updated_at, recorded_at)
         VALUES (?, ?, NULL, '[]', ?, ?, ?)`,
        organizationId,
        name,
        iso,
        iso,
        now
      );
      this.ctx.storage.sql.exec(
        `INSERT INTO organization_memberships (membership_id, org_id, user_id, role, status, created_at, updated_at, recorded_at)
         VALUES (?, ?, ?, 'admin', 'active', ?, ?, ?)`,
        membershipId,
        organizationId,
        userId,
        iso,
        iso,
        now
      );
    });
    return { organizationId, membershipId, name };
  }

  getNativeOrg(orgId: string): { readonly id: string; readonly name: string } | undefined {
    const [row] = this.ctx.storage.sql
      .exec("SELECT org_id, name FROM organizations WHERE org_id = ? AND deleted_at IS NULL", orgId)
      .toArray();
    if (!row) return undefined;
    return { id: row.org_id as string, name: (row.name as string | null) ?? (row.org_id as string) };
  }

  renameNativeOrg(orgId: string, name: string): { readonly organizationId: string; readonly name: string } | undefined {
    const now = Date.now();
    const iso = new Date(now).toISOString();
    const rows = this.ctx.storage.sql
      .exec(
        `UPDATE organizations SET name = ?, updated_at = ?, recorded_at = ?
         WHERE org_id = ? AND deleted_at IS NULL RETURNING org_id`,
        name,
        iso,
        now,
        orgId
      )
      .toArray();
    return rows.length > 0 ? { organizationId: orgId, name } : undefined;
  }

  listNativeOrgMembers(orgId: string): NativeOrgMember[] {
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT m.membership_id, m.user_id, m.role, m.status, m.created_at,
                u.email, u.first_name, u.last_name, u.profile_picture_url, u.title, u.photo_key, n.username
         FROM organization_memberships m
         LEFT JOIN users u ON u.user_id = m.user_id
         LEFT JOIN usernames n ON n.user_id = m.user_id AND n.retired_at IS NULL
         WHERE m.org_id = ? AND m.status = 'active' AND m.deleted_at IS NULL
           AND (u.user_id IS NULL OR u.deleted_at IS NULL)
         ORDER BY m.created_at ASC, m.membership_id ASC`,
        orgId
      )
    ].map((row) => ({
      membershipId: row.membership_id as string,
      userId: row.user_id as string,
      role: (row.role as string | null) ?? null,
      status: row.status as string,
      createdAt: row.created_at as string,
      email: (row.email as string | null) ?? null,
      firstName: (row.first_name as string | null) ?? null,
      lastName: (row.last_name as string | null) ?? null,
      profilePictureUrl: (row.profile_picture_url as string | null) ?? null,
      title: (row.title as string | null) ?? null,
      photoKey: (row.photo_key as string | null) ?? null,
      username: (row.username as string | null) ?? null
    }));
  }

  getNativeMembership(membershipId: string): NativeMembershipRef | undefined {
    const [row] = this.ctx.storage.sql
      .exec(
        `SELECT membership_id, org_id, user_id, role, status, created_at
         FROM organization_memberships
         WHERE membership_id = ? AND deleted_at IS NULL AND status = 'active'`,
        membershipId
      )
      .toArray();
    if (!row) return undefined;
    return {
      membershipId: row.membership_id as string,
      organizationId: row.org_id as string,
      userId: row.user_id as string,
      role: (row.role as string | null) ?? null,
      status: row.status as string,
      createdAt: row.created_at as string
    };
  }

  setNativeMembershipRole(membershipId: string, role: string): boolean {
    const now = Date.now();
    const iso = new Date(now).toISOString();
    return (
      this.ctx.storage.sql
        .exec(
          `UPDATE organization_memberships SET role = ?, updated_at = ?, recorded_at = ?
           WHERE membership_id = ? AND deleted_at IS NULL AND status = 'active' RETURNING membership_id`,
          role,
          iso,
          now,
          membershipId
        )
        .toArray().length > 0
    );
  }

  removeNativeMembership(membershipId: string, deletedAt: string): NativeMembershipRef | undefined {
    return this.ctx.storage.transactionSync(() => {
      const ref = this.getNativeMembership(membershipId);
      if (!ref) return undefined;
      const now = Date.now();
      this.ctx.storage.sql.exec(
        `UPDATE organization_memberships SET status = 'inactive', deleted_at = ?, updated_at = ?, recorded_at = ?
         WHERE membership_id = ? AND deleted_at IS NULL`,
        deletedAt,
        deletedAt,
        now,
        membershipId
      );
      return ref;
    });
  }

  private toTeamInviteRecord(row: Record<string, SqlStorageValue>, now: number): TeamInviteRecord {
    const revokedAt = (row.revoked_at as number | null) ?? null;
    const expiresAt = (row.expires_at as number | null) ?? null;
    const maxUses = (row.max_uses as number | null) ?? null;
    const useCount = row.use_count as number;
    const state: TeamInviteRecord["state"] =
      revokedAt !== null
        ? "revoked"
        : expiresAt !== null && expiresAt <= now
          ? "expired"
          : maxUses !== null && useCount >= maxUses
            ? "exhausted"
            : "active";
    return {
      id: row.invite_id as string,
      orgId: row.org_id as string,
      codeHint: row.code_hint as string,
      role: row.role === "admin" ? "admin" : "member",
      createdBy: row.created_by as string,
      createdAt: row.created_at as number,
      expiresAt,
      maxUses,
      useCount,
      requireApproval: (row.require_approval as number) !== 0,
      revokedAt,
      state
    };
  }

  createTeamInvite(input: {
    readonly orgId: string;
    readonly codeHash: string;
    readonly codeHint: string;
    readonly role: "admin" | "member";
    readonly createdBy: string;
    readonly expiresAt: number | null;
    readonly maxUses: number | null;
    readonly requireApproval: boolean;
  }): TeamInviteCreateResult {
    return this.ctx.storage.transactionSync((): TeamInviteCreateResult => {
      const org = this.getNativeOrg(input.orgId);
      if (!org) return { ok: false, error: "org_not_found" };
      const now = Date.now();
      const activeCount = this.ctx.storage.sql
        .exec(
          `SELECT COUNT(*) AS n FROM team_invites
           WHERE org_id = ? AND revoked_at IS NULL
             AND (expires_at IS NULL OR expires_at > ?)
             AND (max_uses IS NULL OR use_count < max_uses)`,
          input.orgId,
          now
        )
        .one().n as number;
      if (activeCount >= MAX_ACTIVE_TEAM_INVITES) {
        return { ok: false, error: "too_many_invites" };
      }
      const inviteId = `inv_${crypto.randomUUID().replace(/-/g, "")}`;
      this.ctx.storage.sql.exec(
        `INSERT INTO team_invites (invite_id, org_id, code_hash, code_hint, role, created_by, created_at, expires_at, max_uses, use_count, require_approval)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)`,
        inviteId,
        input.orgId,
        input.codeHash,
        input.codeHint,
        input.role,
        input.createdBy,
        now,
        input.expiresAt,
        input.maxUses,
        input.requireApproval ? 1 : 0
      );
      const [row] = this.ctx.storage.sql.exec("SELECT * FROM team_invites WHERE invite_id = ?", inviteId).toArray();
      return { ok: true, invite: this.toTeamInviteRecord(row!, now) };
    });
  }

  listTeamInvites(orgId: string): TeamInviteRecord[] {
    const now = Date.now();
    const cutoff = now - TEAM_INVITE_RETENTION_MS;
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT * FROM team_invites
         WHERE org_id = ? AND (revoked_at IS NULL OR revoked_at >= ?)
         ORDER BY created_at DESC`,
        orgId,
        cutoff
      )
    ]
      .map((row) => this.toTeamInviteRecord(row, now))
      .filter((inv) => inv.state === "active" || inv.createdAt >= cutoff);
  }

  revokeTeamInvite(orgId: string, inviteId: string): boolean {
    const now = Date.now();
    return (
      this.ctx.storage.sql
        .exec(
          "UPDATE team_invites SET revoked_at = COALESCE(revoked_at, ?) WHERE invite_id = ? AND org_id = ? RETURNING invite_id",
          now,
          inviteId,
          orgId
        )
        .toArray().length > 0
    );
  }

  previewTeamInvite(codeHash: string): TeamInvitePreviewResult {
    const now = Date.now();
    const [row] = this.ctx.storage.sql.exec("SELECT * FROM team_invites WHERE code_hash = ?", codeHash).toArray();
    if (!row) return { ok: false, error: "not_found" };
    const invite = this.toTeamInviteRecord(row, now);
    if (invite.state === "revoked") return { ok: false, error: "revoked" };
    if (invite.state === "expired") return { ok: false, error: "expired" };
    if (invite.state === "exhausted") return { ok: false, error: "exhausted" };
    const org = this.getNativeOrg(invite.orgId);
    if (!org) return { ok: false, error: "org_deleted" };
    const memberCount = this.activeOrgMembers(invite.orgId).length;
    return {
      ok: true,
      orgId: org.id,
      orgName: org.name,
      memberCount,
      role: invite.role,
      requireApproval: invite.requireApproval,
      expiresAt: invite.expiresAt
    };
  }

  redeemTeamInvite(codeHash: string, userId: string, displayName: string | null): TeamInviteRedeemResult {
    return this.ctx.storage.transactionSync((): TeamInviteRedeemResult => {
      if (this.userRefusal(userId) === "deleted_user") {
        return { status: "error", error: "deleted_user" };
      }
      const now = Date.now();
      const [row] = this.ctx.storage.sql.exec("SELECT * FROM team_invites WHERE code_hash = ?", codeHash).toArray();
      if (!row) return { status: "error", error: "not_found" };
      const invite = this.toTeamInviteRecord(row, now);
      if (invite.state === "revoked") return { status: "error", error: "revoked" };
      if (invite.state === "expired") return { status: "error", error: "expired" };
      if (invite.state === "exhausted") return { status: "error", error: "exhausted" };
      const org = this.getNativeOrg(invite.orgId);
      if (!org) return { status: "error", error: "org_deleted" };

      const [existing] = this.ctx.storage.sql
        .exec(
          `SELECT membership_id, role FROM organization_memberships
           WHERE org_id = ? AND user_id = ? AND status = 'active' AND deleted_at IS NULL LIMIT 1`,
          org.id,
          userId
        )
        .toArray();
      if (existing) {
        return {
          status: "already_member",
          organizationId: org.id,
          name: org.name,
          role: (existing.role as string | null) ?? "member",
          membershipId: existing.membership_id as string
        };
      }

      if (invite.requireApproval) {
        const [pending] = this.ctx.storage.sql
          .exec(
            `SELECT request_id, role FROM team_join_requests
             WHERE org_id = ? AND user_id = ? AND status = 'pending' LIMIT 1`,
            org.id,
            userId
          )
          .toArray();
        if (pending) {
          return {
            status: "pending",
            requestId: pending.request_id as string,
            organizationId: org.id,
            name: org.name,
            role: pending.role === "admin" ? "admin" : "member"
          };
        }
        const requestId = `jr_${crypto.randomUUID().replace(/-/g, "")}`;
        const profile = this.readNativeProfile(userId);
        const resolvedName =
          displayName ?? fullName(profile?.firstName ?? null, profile?.lastName ?? null) ?? profile?.username ?? null;
        this.ctx.storage.sql.exec(
          `INSERT INTO team_join_requests (request_id, org_id, invite_id, user_id, display_name, role, status, created_at)
           VALUES (?, ?, ?, ?, ?, ?, 'pending', ?)`,
          requestId,
          org.id,
          invite.id,
          userId,
          resolvedName,
          invite.role,
          now
        );
        return {
          status: "pending",
          requestId,
          organizationId: org.id,
          name: org.name,
          role: invite.role
        };
      }

      const iso = new Date(now).toISOString();
      const membershipId = `om_${crypto.randomUUID().replace(/-/g, "")}`;
      this.ctx.storage.sql.exec(
        "UPDATE team_invites SET use_count = use_count + 1 WHERE invite_id = ?",
        invite.id
      );
      this.ctx.storage.sql.exec(
        `INSERT INTO organization_memberships (membership_id, org_id, user_id, role, status, created_at, updated_at, recorded_at)
         VALUES (?, ?, ?, ?, 'active', ?, ?, ?)`,
        membershipId,
        org.id,
        userId,
        invite.role,
        iso,
        iso,
        now
      );
      return {
        status: "joined",
        organizationId: org.id,
        name: org.name,
        role: invite.role,
        membershipId
      };
    });
  }

  listJoinRequests(orgId: string): TeamJoinRequestRecord[] {
    return [
      ...this.ctx.storage.sql.exec(
        `SELECT * FROM team_join_requests WHERE org_id = ? AND status = 'pending' ORDER BY created_at ASC`,
        orgId
      )
    ].map((row) => ({
      id: row.request_id as string,
      orgId: row.org_id as string,
      inviteId: row.invite_id as string,
      userId: row.user_id as string,
      displayName: (row.display_name as string | null) ?? null,
      role: row.role === "admin" ? "admin" : "member",
      status: row.status as TeamJoinRequestRecord["status"],
      createdAt: row.created_at as number,
      resolvedBy: (row.resolved_by as string | null) ?? null,
      resolvedAt: (row.resolved_at as number | null) ?? null
    }));
  }

  resolveJoinRequest(
    orgId: string,
    requestId: string,
    adminUserId: string,
    approve: boolean
  ): ResolveJoinRequestResult {
    return this.ctx.storage.transactionSync((): ResolveJoinRequestResult => {
      const org = this.getNativeOrg(orgId);
      if (!org) return { ok: false, error: "org_deleted" };
      const [req] = this.ctx.storage.sql
        .exec("SELECT * FROM team_join_requests WHERE request_id = ? AND org_id = ?", requestId, orgId)
        .toArray();
      if (!req) return { ok: false, error: "not_found" };
      if (req.status !== "pending") return { ok: false, error: "not_pending" };
      const userId = req.user_id as string;
      const role: "admin" | "member" = req.role === "admin" ? "admin" : "member";
      const now = Date.now();
      if (!approve) {
        this.ctx.storage.sql.exec(
          "UPDATE team_join_requests SET status = 'denied', resolved_by = ?, resolved_at = ? WHERE request_id = ?",
          adminUserId,
          now,
          requestId
        );
        return { ok: true, status: "denied", userId, role };
      }
      if (this.userRefusal(userId) === "deleted_user") {
        return { ok: false, error: "deleted_user" };
      }
      const [invRow] = this.ctx.storage.sql
        .exec("SELECT max_uses, use_count FROM team_invites WHERE invite_id = ?", req.invite_id)
        .toArray();
      if (invRow && invRow.max_uses !== null && (invRow.use_count as number) >= (invRow.max_uses as number)) {
        return { ok: false, error: "exhausted" };
      }
      if (invRow) {
        this.ctx.storage.sql.exec("UPDATE team_invites SET use_count = use_count + 1 WHERE invite_id = ?", req.invite_id);
      }
      const [existing] = this.ctx.storage.sql
        .exec(
          `SELECT membership_id FROM organization_memberships
           WHERE org_id = ? AND user_id = ? AND status = 'active' AND deleted_at IS NULL LIMIT 1`,
          orgId,
          userId
        )
        .toArray();
      if (!existing) {
        const iso = new Date(now).toISOString();
        const membershipId = `om_${crypto.randomUUID().replace(/-/g, "")}`;
        this.ctx.storage.sql.exec(
          `INSERT INTO organization_memberships (membership_id, org_id, user_id, role, status, created_at, updated_at, recorded_at)
           VALUES (?, ?, ?, ?, 'active', ?, ?, ?)`,
          membershipId,
          orgId,
          userId,
          role,
          iso,
          iso,
          now
        );
      }
      this.ctx.storage.sql.exec(
        "UPDATE team_join_requests SET status = 'approved', resolved_by = ?, resolved_at = ? WHERE request_id = ?",
        adminUserId,
        now,
        requestId
      );
      return { ok: true, status: "approved", userId, role };
    });
  }

  private toPairingRecord(row: Record<string, SqlStorageValue>, now: number): NativePairingSessionRecord {
    const expiresAt = row.expires_at as number;
    const rawStatus = row.status as NativePairingSessionRecord["status"];
    const status =
      rawStatus === "open" || rawStatus === "requested" || rawStatus === "approved"
        ? expiresAt <= now
          ? "expired"
          : rawStatus
        : rawStatus;
    return {
      sessionId: row.session_id as string,
      shortCode: row.short_code as string,
      initiatorUserId: row.initiator_user_id as string,
      initiatorDeviceId: row.initiator_device_id as string,
      initiatorEphemeralPub: row.initiator_ephemeral_pub as string,
      requesterDeviceId: (row.requester_device_id as string | null) ?? null,
      requesterPubKey: (row.requester_pub_key as string | null) ?? null,
      requesterEphemeralPub: (row.requester_ephemeral_pub as string | null) ?? null,
      requesterName: (row.requester_name as string | null) ?? null,
      requesterPlatform: (row.requester_platform as string | null) ?? null,
      status,
      createdAt: row.created_at as number,
      expiresAt
    };
  }

  startNativePairing(input: {
    readonly sessionId: string;
    readonly shortCode: string;
    readonly initiatorUserId: string;
    readonly initiatorDeviceId: string;
    readonly initiatorEphemeralPub: string;
    readonly ttlMs: number;
  }): NativePairingSessionRecord {
    return this.ctx.storage.transactionSync(() => {
      const now = Date.now();
      this.ctx.storage.sql.exec("DELETE FROM native_pairing_sessions WHERE expires_at <= ?", now - 60_000);
      const expiresAt = now + input.ttlMs;
      this.ctx.storage.sql.exec(
        `INSERT INTO native_pairing_sessions
           (session_id, short_code, initiator_user_id, initiator_device_id, initiator_ephemeral_pub, status, created_at, expires_at)
         VALUES (?, ?, ?, ?, ?, 'open', ?, ?)`,
        input.sessionId,
        input.shortCode,
        input.initiatorUserId,
        input.initiatorDeviceId,
        input.initiatorEphemeralPub,
        now,
        expiresAt
      );
      return {
        sessionId: input.sessionId,
        shortCode: input.shortCode,
        initiatorUserId: input.initiatorUserId,
        initiatorDeviceId: input.initiatorDeviceId,
        initiatorEphemeralPub: input.initiatorEphemeralPub,
        requesterDeviceId: null,
        requesterPubKey: null,
        requesterEphemeralPub: null,
        requesterName: null,
        requesterPlatform: null,
        status: "open",
        createdAt: now,
        expiresAt
      };
    });
  }

  lookupNativePairing(query: { readonly sessionId?: string; readonly shortCode?: string }): {
    readonly sessionId: string;
    readonly shortCode: string;
    readonly initiatorEphemeralPub: string;
    readonly status: NativePairingSessionRecord["status"];
    readonly expiresAt: number;
  } | null {
    const now = Date.now();
    const [row] = query.sessionId
      ? this.ctx.storage.sql
          .exec("SELECT * FROM native_pairing_sessions WHERE session_id = ?", query.sessionId)
          .toArray()
      : query.shortCode
        ? this.ctx.storage.sql
            .exec("SELECT * FROM native_pairing_sessions WHERE short_code = ?", query.shortCode)
            .toArray()
        : [];
    if (!row) return null;
    const rec = this.toPairingRecord(row, now);
    return {
      sessionId: rec.sessionId,
      shortCode: rec.shortCode,
      initiatorEphemeralPub: rec.initiatorEphemeralPub,
      status: rec.status,
      expiresAt: rec.expiresAt
    };
  }

  requestNativePairing(input: {
    readonly sessionId: string;
    readonly requesterDeviceId: string;
    readonly requesterPubKey: string;
    readonly requesterEphemeralPub: string;
    readonly requesterName: string | null;
    readonly requesterPlatform: string | null;
  }): { readonly ok: true; readonly session: NativePairingSessionRecord } | { readonly ok: false; readonly error: "not_found" | "expired" | "already_requested" } {
    return this.ctx.storage.transactionSync(() => {
      const now = Date.now();
      const [row] = this.ctx.storage.sql
        .exec("SELECT * FROM native_pairing_sessions WHERE session_id = ?", input.sessionId)
        .toArray();
      if (!row) return { ok: false, error: "not_found" };
      const rec = this.toPairingRecord(row, now);
      if (rec.status === "expired") return { ok: false, error: "expired" };
      if (rec.status !== "open") return { ok: false, error: "already_requested" };
      this.ctx.storage.sql.exec(
        `UPDATE native_pairing_sessions
         SET requester_device_id = ?, requester_pub_key = ?, requester_ephemeral_pub = ?,
             requester_name = ?, requester_platform = ?, status = 'requested'
         WHERE session_id = ?`,
        input.requesterDeviceId,
        input.requesterPubKey,
        input.requesterEphemeralPub,
        input.requesterName,
        input.requesterPlatform,
        input.sessionId
      );
      const [updated] = this.ctx.storage.sql
        .exec("SELECT * FROM native_pairing_sessions WHERE session_id = ?", input.sessionId)
        .toArray();
      return { ok: true, session: this.toPairingRecord(updated!, now) };
    });
  }

  getNativePairingStatus(sessionId: string, initiatorUserId: string): NativePairingSessionRecord | null {
    const now = Date.now();
    const [row] = this.ctx.storage.sql
      .exec(
        "SELECT * FROM native_pairing_sessions WHERE session_id = ? AND initiator_user_id = ?",
        sessionId,
        initiatorUserId
      )
      .toArray();
    return row ? this.toPairingRecord(row, now) : null;
  }

  approveNativePairing(
    sessionId: string,
    initiatorUserId: string,
    encryptedPayload: string
  ): { readonly ok: true } | { readonly ok: false; readonly error: "not_found" | "expired" | "invalid_state" } {
    return this.ctx.storage.transactionSync(() => {
      const now = Date.now();
      const [row] = this.ctx.storage.sql
        .exec(
          "SELECT * FROM native_pairing_sessions WHERE session_id = ? AND initiator_user_id = ?",
          sessionId,
          initiatorUserId
        )
        .toArray();
      if (!row) return { ok: false, error: "not_found" };
      const rec = this.toPairingRecord(row, now);
      if (rec.status === "expired") return { ok: false, error: "expired" };
      if (rec.status !== "requested") return { ok: false, error: "invalid_state" };
      this.ctx.storage.sql.exec(
        "UPDATE native_pairing_sessions SET encrypted_payload = ?, status = 'approved' WHERE session_id = ?",
        encryptedPayload,
        sessionId
      );
      return { ok: true };
    });
  }

  denyNativePairing(sessionId: string, initiatorUserId: string): boolean {
    return (
      this.ctx.storage.sql
        .exec(
          `UPDATE native_pairing_sessions SET status = 'denied', encrypted_payload = NULL
           WHERE session_id = ? AND initiator_user_id = ? AND status IN ('open', 'requested') RETURNING session_id`,
          sessionId,
          initiatorUserId
        )
        .toArray().length > 0
    );
  }

  consumeNativePairingResult(
    sessionId: string,
    requesterPubKey: string
  ): {
    readonly status: NativePairingSessionRecord["status"] | "not_found";
    readonly encryptedPayload: string | null;
  } {
    return this.ctx.storage.transactionSync(() => {
      const now = Date.now();
      const [row] = this.ctx.storage.sql
        .exec(
          "SELECT * FROM native_pairing_sessions WHERE session_id = ? AND requester_pub_key = ?",
          sessionId,
          requesterPubKey
        )
        .toArray();
      if (!row) return { status: "not_found", encryptedPayload: null };
      const rec = this.toPairingRecord(row, now);
      if (rec.status === "approved") {
        const payload = (row.encrypted_payload as string | null) ?? null;
        this.ctx.storage.sql.exec(
          "UPDATE native_pairing_sessions SET status = 'completed', encrypted_payload = NULL WHERE session_id = ?",
          sessionId
        );
        return { status: "approved", encryptedPayload: payload };
      }
      return { status: rec.status, encryptedPayload: null };
    });
  }

  getNativeBookmarks(userId: string): NativeBookmarksRecord | null {
    const [row] = this.ctx.storage.sql
      .exec("SELECT ciphertext, nonce, version, updated_at FROM native_team_bookmarks WHERE user_id = ?", userId)
      .toArray();
    if (!row) return null;
    return {
      ciphertext: row.ciphertext as string,
      nonce: row.nonce as string,
      version: row.version as number,
      updatedAt: row.updated_at as number
    };
  }

  putNativeBookmarks(input: {
    readonly userId: string;
    readonly ciphertext: string;
    readonly nonce: string;
    readonly expectedVersion?: number;
  }): { readonly ok: true; readonly record: NativeBookmarksRecord } | { readonly ok: false; readonly error: "version_conflict"; readonly currentVersion: number } {
    return this.ctx.storage.transactionSync(() => {
      const now = Date.now();
      const [existing] = this.ctx.storage.sql
        .exec("SELECT version FROM native_team_bookmarks WHERE user_id = ?", input.userId)
        .toArray();
      const currentVersion = (existing?.version as number | undefined) ?? 0;
      if (input.expectedVersion !== undefined && input.expectedVersion !== currentVersion) {
        return { ok: false, error: "version_conflict", currentVersion };
      }
      const nextVersion = currentVersion + 1;
      this.ctx.storage.sql.exec(
        `INSERT INTO native_team_bookmarks (user_id, ciphertext, nonce, version, updated_at)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET
           ciphertext = excluded.ciphertext,
           nonce = excluded.nonce,
           version = excluded.version,
           updated_at = excluded.updated_at`,
        input.userId,
        input.ciphertext,
        input.nonce,
        nextVersion,
        now
      );
      return {
        ok: true,
        record: {
          ciphertext: input.ciphertext,
          nonce: input.nonce,
          version: nextVersion,
          updatedAt: now
        }
      };
    });
  }
}

export const userDirectoryStub = (env: Pick<Env, "USER_DIRECTORY">) =>
  env.USER_DIRECTORY ? env.USER_DIRECTORY.get(env.USER_DIRECTORY.idFromName(USER_DIRECTORY_NAME)) : undefined;

/** Invoke a `UserDirectory` DO RPC with DO-boundary transient disconnect
 * handling and explicit replay safety (fresh stub retry on safe reads,
 * single-attempt 503 + grouped warning on writes). */
export const callUserDirectory = <R>(
  env: Pick<Env, "USER_DIRECTORY">,
  call: (directory: DurableObjectStub<UserDirectory>) => R,
  options: { readonly safeToRetry: boolean }
): Promise<Awaited<R>> =>
  callDurableObjectRpc(
    () => {
      const stub = userDirectoryStub(env);
      if (!stub) throw new Error("USER_DIRECTORY binding unavailable");
      return stub;
    },
    call,
    options
  );

// ── webhook signature ───────────────────────────────────────────────────────

/** How far a webhook's signed timestamp may drift (the WorkOS SDK default). */
export const WORKOS_SIGNATURE_TOLERANCE_MS = 180_000;

const hex = (bytes: ArrayBuffer): string =>
  [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, "0")).join("");

const timingSafeEqual = (a: string, b: string): boolean => {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
};

export const signWorkOsPayload = async (secret: string, timestampMs: number, payload: string): Promise<string> => {
  const key = await crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  return hex(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(`${timestampMs}.${payload}`)));
};

export const verifyWorkOsSignature = async (
  secret: string,
  header: string | null,
  payload: string,
  nowMs = Date.now()
): Promise<boolean> => {
  if (!header) return false;
  let timestamp: number | undefined;
  let signature: string | undefined;
  for (const part of header.split(",")) {
    const [key, value] = part.trim().split("=", 2);
    if (key === "t" && value) timestamp = Number(value);
    if (key === "v1" && value) signature = value;
  }
  if (!timestamp || !Number.isFinite(timestamp) || !signature) return false;
  if (Math.abs(nowMs - timestamp) > WORKOS_SIGNATURE_TOLERANCE_MS) return false;
  return timingSafeEqual(signature, await signWorkOsPayload(secret, timestamp, payload));
};

const MAX_WEBHOOK_BODY = 256 * 1024;

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const optionalString = (value: unknown): string | null => (typeof value === "string" && value ? value : null);

const parseUser = (data: unknown): WorkOsUser | undefined => {
  if (!isObject(data)) return undefined;
  const { id, email, created_at, updated_at } = data;
  if (typeof id !== "string" || !id.startsWith("user_")) return undefined;
  if (typeof email !== "string" || typeof created_at !== "string" || typeof updated_at !== "string") return undefined;
  return {
    id,
    email,
    first_name: optionalString(data.first_name),
    last_name: optionalString(data.last_name),
    profile_picture_url: optionalString(data.profile_picture_url),
    created_at,
    updated_at
  };
};

const parseOrganization = (data: unknown): WorkOsOrganization | undefined => {
  if (!isObject(data)) return undefined;
  const { id, name, domains, created_at, updated_at } = data;
  if (typeof id !== "string" || !id.startsWith("org_")) return undefined;
  if (typeof name !== "string" || typeof created_at !== "string" || typeof updated_at !== "string") return undefined;
  return {
    id,
    name,
    external_id: optionalString(data.external_id),
    domains: Array.isArray(domains)
      ? domains.flatMap((d: unknown) => (isObject(d) && typeof d.domain === "string" ? [d.domain] : []))
      : [],
    created_at,
    updated_at
  };
};

const parseMembership = (data: unknown): WorkOsMembership | undefined => {
  if (!isObject(data)) return undefined;
  const { id, organization_id, user_id, role, status, created_at, updated_at } = data;
  if (typeof id !== "string" || !id.startsWith("om_")) return undefined;
  if (typeof organization_id !== "string" || !organization_id.startsWith("org_")) return undefined;
  if (typeof user_id !== "string" || !user_id.startsWith("user_")) return undefined;
  if (typeof status !== "string" || typeof created_at !== "string" || typeof updated_at !== "string") return undefined;
  return {
    id,
    organization_id,
    user_id,
    role: isObject(role) ? optionalString(role.slug) : null,
    status,
    created_at,
    updated_at
  };
};

const csvField = (value: string | null): string =>
  value === null ? "" : /[",\n]/.test(value) ? `"${value.replace(/"/g, '""')}"` : value;

const csvResponse = (filename: string, header: string, rows: readonly (readonly (string | null)[])[]): Response =>
  new Response(`${[header, ...rows.map((row) => row.map(csvField).join(","))].join("\n")}\n`, {
    headers: {
      "content-type": "text/csv; charset=utf-8",
      "content-disposition": `attachment; filename="${filename}"`
    }
  });

const BADGE_ID_RE = /^[a-z0-9][a-z0-9-]{0,63}$/;
const USER_ID_RE = /^(?:user_|cid_)[A-Za-z0-9]{1,64}$/;
const MAX_BADGE_USERS = 5000;

const readJson = async (request: Request): Promise<Record<string, unknown> | undefined> => {
  try {
    const body: unknown = await request.json();
    return isObject(body) ? body : undefined;
  } catch {
    return undefined;
  }
};

const optionalText = (value: unknown, max: number): string | null | false =>
  value === undefined || value === null ? null : typeof value === "string" && value.length <= max ? value || null : false;

const earnedBadgeError = (id: string): Response =>
  jsonError(409, "earned_badge", `${id} is earned: never defined, nor granted to "all" (earned-badges.ts).`);

const handleBadgeRoute = async (
  request: Request,
  env: Env,
  action: string
): Promise<Response> => {
  if (action === "") {
    if (request.method === "GET") {
      return json({ badges: await callUserDirectory(env, (d) => d.listBadges(), { safeToRetry: true }) });
    }
    if (request.method !== "POST") return jsonError(405, "method_not_allowed", "GET or POST only.");
    const body = await readJson(request);
    const description = optionalText(body?.description, 500);
    const icon = optionalText(body?.icon, 64);
    if (
      !body ||
      typeof body.id !== "string" ||
      !BADGE_ID_RE.test(body.id) ||
      typeof body.name !== "string" ||
      !body.name.trim() ||
      body.name.length > 80 ||
      description === false ||
      icon === false
    ) {
      return jsonError(400, "bad_request", "Expected {id (a-z, 0-9, -), name, description?, icon?}.");
    }
    if (isEarnedBadge(body.id)) return earnedBadgeError(body.id);
    const badgeInput = { id: body.id, name: body.name.trim(), description, icon };
    return json(await callUserDirectory(env, (d) => d.defineBadge(badgeInput), { safeToRetry: false }));
  }
  if (action !== "grant" && action !== "revoke") return jsonError(404, "not_found", "Not found.");
  if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
  const body = await readJson(request);
  const note = optionalText(body?.note, 500);
  const userIds = body?.userIds;
  const validIds =
    Array.isArray(userIds) &&
    userIds.length > 0 &&
    userIds.length <= MAX_BADGE_USERS &&
    userIds.every((id) => typeof id === "string" && USER_ID_RE.test(id));
  if (
    !body ||
    typeof body.badgeId !== "string" ||
    !BADGE_ID_RE.test(body.badgeId) ||
    note === false ||
    !(validIds || (action === "grant" && userIds === "all"))
  ) {
    return jsonError(
      400,
      "bad_request",
      `Expected {badgeId, userIds (1–${MAX_BADGE_USERS} user ids${action === "grant" ? ' or "all"' : ""})${action === "grant" ? ", note?" : ""}}.`
    );
  }
  const badgeId = body.badgeId;
  const ids = userIds === "all" ? "all" : [...new Set(userIds as string[])];
  if (action === "revoke") {
    return json({
      revoked: await callUserDirectory(env, (d) => d.revokeBadge(badgeId, ids as string[]), { safeToRetry: false })
    });
  }
  if (isEarnedBadge(badgeId)) {
    if (ids === "all") return earnedBadgeError(badgeId);
    return json({
      granted: await callUserDirectory(env, (d) => d.restoreEarnedBadge(badgeId, ids), { safeToRetry: false })
    });
  }
  const granted = await callUserDirectory(env, (d) => d.grantBadge(badgeId, ids, note), { safeToRetry: false });
  if (granted === undefined) return jsonError(404, "unknown_badge", "Define the badge first (POST /admin/badges).");
  return json({ granted });
};

const handleUsernameAdminRoute = async (
  request: Request,
  env: Env,
  action: string
): Promise<Response> => {
  if (action !== "set" && action !== "clear" && action !== "face") return jsonError(404, "not_found", "Not found.");
  if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
  const body = await readJson(request);
  const userId = body?.userId;
  if (typeof userId !== "string" || !USER_ID_RE.test(userId)) return jsonError(400, "bad_request", "Expected {userId, …}.");
  if (action === "face") {
    const scene: unknown = body?.scene ?? null;
    const holo: unknown = body?.holo ?? null;
    if (scene !== null && !(typeof scene === "number" && Number.isInteger(scene) && scene >= 0 && scene < CARD_SCENES))
      return jsonError(400, "bad_request", `Expected scene: null or 0–${CARD_SCENES - 1}.`);
    if (holo !== null && !(HOLOS as readonly unknown[]).includes(holo))
      return jsonError(400, "bad_request", `Expected holo: null or one of ${HOLOS.join(", ")}.`);
    const username = await callUserDirectory(
      env,
      (d) => d.setCardFace(userId, scene as number | null, holo as Holo | null),
      { safeToRetry: false }
    );
    if (username === undefined) return jsonError(404, "unknown_user", "That user isn't in the directory.");
    if (!username) return json({ username: null });
    await forgetCard(username);
    try {
      return json(await callUserDirectory(env, (d) => d.card(username), { safeToRetry: true }));
    } catch (err) {
      if (err instanceof TransientDurableObjectError) {
        throw new TransientDurableObjectError(err.cause, { safeToRetry: false, afterRetry: err.afterRetry });
      }
      if (err instanceof CloudflareInternalDurableObjectError) {
        throw new CloudflareInternalDurableObjectError(err.cause, { safeToRetry: false, afterRetry: err.afterRetry });
      }
      throw err;
    }
  }
  if (action === "clear") {
    const release = body?.release === true;
    const cleared = await callUserDirectory(env, (d) => d.clearUsername(userId, release), { safeToRetry: false });
    if (cleared) await forgetCard(cleared);
    return json({ cleared });
  }
  const username = foldUsername(body?.username);
  if (!username) return jsonError(400, "bad_request", "Expected {userId, username (3–20 letters, digits, _ or -)}.");
  const previous = await callUserDirectory(env, (d) => d.username(userId), { safeToRetry: true });
  const result = await callUserDirectory(env, (d) => d.setUsername(userId, username, CARD_SCENES), {
    safeToRetry: false
  });
  if (result.error === "unknown_user") return jsonError(404, result.error, "That user isn't in the directory.");
  if (result.error) return jsonError(409, result.error, "That username can't go to this user.");
  await Promise.all([forgetCard(username), previous && forgetCard(previous)]);
  return json(result.card);
};

export const handleUserDirectoryRoute = async (
  request: Request,
  env: Env,
  url: URL
): Promise<Response | undefined> => {
  const badgeAction =
    url.pathname === "/admin/badges" ? "" : url.pathname.startsWith("/admin/badges/") ? url.pathname.slice(14) : undefined;
  const usernameAction = url.pathname.startsWith("/admin/usernames/") ? url.pathname.slice(17) : undefined;
  if (
    url.pathname === "/admin/users" ||
    url.pathname === "/admin/organizations" ||
    badgeAction !== undefined ||
    usernameAction !== undefined
  ) {
    if (!env.ADMIN_TOKEN) return json({ error: "not_found" }, 404);
    if (!(await adminAuthorized(request, env.ADMIN_TOKEN))) {
      return jsonError(401, "unauthenticated", "Admin token required.");
    }
    if (!env.USER_DIRECTORY) return jsonError(503, "unavailable", "The user directory isn't set up on this server.");
    if (badgeAction !== undefined) return handleBadgeRoute(request, env, badgeAction);
    if (usernameAction !== undefined) return handleUsernameAdminRoute(request, env, usernameAction);
    if (request.method !== "GET") return jsonError(405, "method_not_allowed", "GET only.");
    const csv = url.searchParams.get("format") === "csv";
    if (url.pathname === "/admin/organizations") {
      const organizations = await callUserDirectory(env, (d) => d.listOrganizations(), { safeToRetry: true });
      if (!csv) return json({ count: organizations.length, organizations });
      return csvResponse(
        "cielon-organizations.csv",
        "org_id,name,external_id,domains,member_count,members,created_at,updated_at,deleted_at,created_by",
        organizations.map((o) => [
          o.orgId,
          o.name,
          o.externalId,
          o.domains.join(";") || null,
          String(o.memberCount),
          o.members
            .filter((m) => m.status === "active")
            .map((m) => m.email ?? m.userId)
            .join(";") || null,
          o.createdAt,
          o.updatedAt,
          o.deletedAt,
          o.createdBy
        ])
      );
    }
    const users = await callUserDirectory(env, (d) => d.list(), { safeToRetry: true });
    if (!csv) return json({ count: users.length, users });
    return csvResponse(
      "cielon-users.csv",
      "user_number,user_id,email,name,first_name,last_name,profile_picture_url,joined_at,updated_at,deleted_at,badges,username,created_org_id,onboarding_done",
      users.map((u) => [
        String(u.userNumber),
        u.userId,
        u.email,
        u.name,
        u.firstName,
        u.lastName,
        u.profilePictureUrl,
        u.joinedAt,
        u.updatedAt,
        u.deletedAt,
        u.badges.map((b) => b.id).join(";") || null,
        u.username,
        u.createdOrgId,
        u.onboardingDone.join(";") || null
      ])
    );
  }

  if (url.pathname !== "/workos/webhook") return undefined;
  if (request.method !== "POST") return jsonError(405, "method_not_allowed", "POST only.");
  const directory = userDirectoryStub(env);
  if (!env.WORKOS_WEBHOOK_SECRET || !directory) {
    return jsonError(503, "unavailable", "WorkOS webhooks aren't set up on this server.");
  }
  const payload = await request.text();
  if (payload.length > MAX_WEBHOOK_BODY) return jsonError(413, "too_large", "Body too large.");
  if (!(await verifyWorkOsSignature(env.WORKOS_WEBHOOK_SECRET, request.headers.get("workos-signature"), payload))) {
    return jsonError(400, "bad_signature", "Signature check failed.");
  }
  let event: unknown;
  try {
    event = JSON.parse(payload);
  } catch {
    return jsonError(400, "bad_request", "Body must be JSON.");
  }
  if (!isObject(event) || typeof event.event !== "string") {
    return jsonError(400, "bad_request", "Body must be a WorkOS event.");
  }
  const eventId = event.id;
  const deletedAt = typeof event.created_at === "string" ? event.created_at : new Date().toISOString();
  const apply = async (write: () => Promise<boolean | void>): Promise<Response> => {
    try {
      return json({ received: true, applied: (await write()) ?? true });
    } catch (e) {
      console.error("users: applying a webhook failed", eventId, String(e));
      return jsonError(503, "unavailable", "Try again.");
    }
  };
  switch (event.event) {
    case "user.created":
    case "user.updated":
    case "user.deleted": {
      const user = parseUser(event.data);
      if (!user) return jsonError(400, "bad_request", "Event data must be a WorkOS user.");
      if (event.event !== "user.deleted") return apply(() => directory.upsert(user));
      return apply(async () => {
        const orgIds = await directory.knownOrgIds(user.id);
        const photoKey = await directory.photoKey(user.id);
        const images = await directory.takeImages(user.id);
        const username = await directory.remove(user, deletedAt);
        if (username) await forgetCard(username);
        await deleteUserBlobs(env, user.id, photoKey, images);
        for (const orgId of orgIds) {
          await orgRoomStub(env, orgId)?.onMemberRevoked(user.id, { accountPurged: true }).catch(() => undefined);
        }
        // A user deleted straight from the WorkOS dashboard still gets their
        // chats, devices and credentials purged; for deletions we started this
        // finds the run already recorded and does nothing.
        await ensureAccountPurge(env, {
          userId: user.id,
          orgIds: [],
          source: "workos",
          requestedBy: "workos:user.deleted",
          email: user.email
        });
      });
    }
    case "organization.created":
    case "organization.updated":
    case "organization.deleted": {
      const org = parseOrganization(event.data);
      if (!org) return jsonError(400, "bad_request", "Event data must be a WorkOS organization.");
      return apply(async () => {
        if (event.event === "organization.deleted") {
          const memberUserIds = await directory.orgMemberIds(org.id);
          await directory.removeOrganization(org, deletedAt);
          await orgRoomStub(env, org.id)?.purgeOrg();
          if (env.ORG_PURGE) {
            const workflowId = `orgdel_wh_${org.id}`;
            try {
              await env.ORG_PURGE.create({
                id: workflowId,
                params: {
                  orgId: org.id,
                  memberUserIds,
                  requestedBy: "workos:organization.deleted"
                }
              });
            } catch (e: unknown) {
              const msg = e instanceof Error ? e.message : String(e);
              const alreadyExists =
                /already[\s_-]*exists|already[\s_-]*used|duplicate/i.test(msg) ||
                (await env.ORG_PURGE.get(workflowId)
                  .then((inst) => inst.status())
                  .then(() => true, () => false));
              if (!alreadyExists) throw e;
            }
          }
          return;
        }
        return directory.upsertOrganization(org);
      });
    }
    case "organization_membership.created":
    case "organization_membership.updated":
    case "organization_membership.deleted": {
      const membership = parseMembership(event.data);
      if (!membership) return jsonError(400, "bad_request", "Event data must be a WorkOS organization membership.");
      return apply(async () => {
        if (event.event === "organization_membership.deleted") {
          await directory.removeMembership(membership, deletedAt);
          await orgRoomStub(env, membership.organization_id)?.onMemberRevoked(membership.user_id);
          return;
        }
        const applied = await directory.upsertMembership(membership);
        if (applied) {
          if (membership.status === "active") {
            await orgRoomStub(env, membership.organization_id)?.clearRevocation(membership.user_id);
          } else {
            await orgRoomStub(env, membership.organization_id)?.onMemberRevoked(membership.user_id);
          }
        }
        return applied;
      });
    }
    default:
      return json({ received: true });
  }
};
