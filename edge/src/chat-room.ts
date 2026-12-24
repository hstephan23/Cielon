import { createBlobStore, type BlobStore } from "./blobs";
import { textDecoder, textEncoder } from "./blobs";
import { readCapped } from "./read-capped";
import { deleteOwnedSharedPrefix, deletePrefix, isPurged, PURGE_PATH, purgedResponse, wipeRoom } from "./room-purge";
import {
  appendRow,
  CHECKPOINT_BLOB,
  commitCheckpoint,
  commitStagedCheckpoint,
  ensureChatLog,
  flushHeadSeq,
  FRONTIER_BLOB,
  getMeta,
  headSeq,
  logStats,
  MAX_ROW_BYTES,
  rowsAfter,
  seqFloor,
  setMeta,
  stagedCheckpointBlob
} from "./chat-log";
import { decodeFrame, encodeFrame, FRAME, RELAY_FRAME_TYPES } from "./chat-frames";
import {
  decodeVersion, drainQueueIntoRows, enqueueRow, ensureRelayQueue, hasRelayQueue, markDelivered,
  markDeliveredByOthers, queueHolds, queueLength, queueRows, versionIncludes
} from "./chat-relay";
import { AUTH_ORG_HEADER, AUTH_USER_HEADER, ORG_FEATURES_HEADER, RUNNER_DEVICE_HEADER, type Env } from "./env";
import { callOrgRoom } from "./org-room";
import {
  featureDisabledResponse,
  intersectOrgFeatures,
  orgFeatures,
  parseOrgFeaturesHeader,
  type OrgFeatures
} from "./org-features";
import {
  isCommandAuthorKind,
  isHostKind,
  isOrgShareRole,
  isOwnerDrivenReason,
  isPresenceState,
  isShareMemberRole,
  ownerDrivenTosMessage,
  providerTosOwnerOnlyError,
  type AclSyncPayload,
  type CommandAuthorKind,
  type CommandAuthorRecord,
  type CommentAnchor,
  type CommentDiffSide,
  type ControlGrant,
  type ControlGrantSyncPayload,
  type HostKind,
  type MessageReaction,
  type OrgShareRole,
  type OwnerDrivenReason,
  type PresenceMember,
  type PresenceNormalizedRect,
  type PresencePointer,
  type PresenceState,
  type PresenceViewport,
  type ProposalChange,
  type ProposalStatus,
  type ResolvedChatAccess,
  type SessionComment,
  type SessionProposal,
  type ShareMemberRole,
  type ShareRole
} from "./share-types";
import { RUNNER_DROP_PATH, admittedRunner, applyDrop, parseDrop, revoked, runnerDroppedKey, type RunnerDrop } from "./runner-revocation";
import {
  ensureChatWakes, finishChatWake, MAX_WAKE_ATTEMPTS, PERMANENT_WAKE_REJECTIONS,
  pendingChatWake, queueChatWake, retryChatWake, validWakeRoute
} from "./chat-wakes";

const DAY_MS = 24 * 60 * 60 * 1000;
const MAX_FRAME_BYTES = MAX_ROW_BYTES + 8192;
const MAX_SIDECAR_BYTES = 4 * 1024 * 1024;
const MAX_COMMENT_BYTES = 16 * 1024;
const MAX_COMMENT_MENTIONS = 100;
const MAX_ANCHOR_EXCERPT_CHARS = 1000;
const MAX_ANCHOR_PATH_CHARS = 512;
const MAX_ANCHOR_SELECTOR_CHARS = 512;
const MAX_ANCHOR_URL_CHARS = 1024;
const MAX_ANCHOR_LABEL_CHARS = 256;
const MAX_ANCHOR_HUNK_CHARS = 256;
const MAX_ANCHOR_REV_CHARS = 128;
const MAX_REACTION_EMOJI_BYTES = 32;
const COMMENT_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const DEVICE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const USER_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const COMMAND_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const MESSAGE_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const CONTROL_CHAR_RE = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/;
const SINGLE_LINE_CONTROL_RE = /[\u0000-\u001f\u007f]/;
export const MAX_CHECKPOINT_BYTES = 32 * 1024 * 1024;
export const MAX_CHECKPOINT_PART_BYTES = 8 * 1024 * 1024;
export const MAX_STAGED_CHECKPOINT_BYTES = 256 * 1024 * 1024;
const BACKUP_INLINE_CHECKPOINT_BYTES = 8 * 1024 * 1024;
const PRESENCE_TTL_MS = 30_000;
const QUOTA_WINDOW_MS = 60_000;
const QUOTA_MAX_PUSHES = 300;
const QUOTA_MAX_BYTES = 8 * 1024 * 1024;
const BOOKKEEPING_FLUSH_MS = 5 * 60_000;
const RELAY_QUOTA_MAX_FRAMES = 6000;
const RELAY_QUOTA_MAX_BYTES = 256 * 1024 * 1024;
const LEGACY_READ_SIGNAL_MS = 30_000;
const LEGACY_READ_TTL_MS = 2 * 60_000;
const MAX_DELIVERED_IDS = 100;
const HOST_WAKE_MIN_MS = 60_000;
const RELAY_DIRTY = "relayDirty";
const STAGED_UPLOADS_META = "stagedUploads";
const STAGED_UPLOAD_TTL_MS = 15 * 60_000;
const MAX_STAGED_UPLOADS = 8;
const ACL_STATE_META = "aclState";
const COMMENT_REV_SEQ_META = "commentRevSeq";
const REACTION_REV_SEQ_META = "reactionRevSeq";
const PROPOSAL_REV_SEQ_META = "proposalRevSeq";
const MAX_PROPOSAL_BODY_BYTES = 96 * 1024;
const MAX_PROPOSAL_TITLE_CHARS = 200;
const MAX_PROPOSAL_RATIONALE_CHARS = 4000;
const MAX_PROPOSAL_EVIDENCE_CHARS = 8000;
const MAX_PROPOSAL_DECISION_NOTE_CHARS = 1000;
const MAX_PROPOSAL_CHANGES = 20;
const MAX_PROPOSAL_DIFF_CHARS = 16000;
const MAX_PROPOSAL_NOTE_CHARS = 4000;
const PROPOSAL_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

interface CachedAclState {
  orgId: string;
  rootChatId: string;
  ownerUserId: string;
  hostDeviceId?: string;
  hostKind: HostKind;
  orgRole: OrgShareRole;
  frozen: boolean;
  archived?: boolean;
  aclVersion: number;
  deleted: boolean;
  deleteReason?: string;
  revokedUserIds?: string[];
  supportsControlGrants?: boolean;
  ownerDrivenReason?: OwnerDrivenReason | null;
}

interface CallerAccess {
  role: ShareRole;
  frozen: boolean;
  archived?: boolean;
  deleteReason?: string;
  isShared: boolean;
  orgId?: string;
  ownerUserId: string;
  hostDeviceId?: string;
  supportsControlGrants?: boolean;
  ownerDrivenReason?: OwnerDrivenReason | null;
  activeControlGrant?: ControlGrant | null;
}

interface CommentRow {
  seq: number;
  rev_seq: number;
  id: string;
  chat_id: string;
  author_user_id: string;
  body: string;
  reply_to_message_id: string | null;
  mentions_json: string;
  created_at: number;
  edited_at: number | null;
  deleted_at: number | null;
  anchor_json: string | null;
  resolved_at: number | null;
  resolved_by_user_id: string | null;
  reopened_at: number | null;
  reopened_by_user_id: string | null;
  reviewed_request_message_id: string | null;
  reviewed_result_message_id: string | null;
  reviewed_by_user_id: string | null;
  reviewed_at: number | null;
}

interface ReactionRow {
  seq: number;
  rev_seq: number;
  chat_id: string;
  message_id: string;
  user_id: string;
  emoji: string;
  created_at: number;
  removed_at: number | null;
}

interface CommandAuthorRow {
  command_id: string;
  author_user_id: string;
  role: string;
  created_at: number;
  command_kind?: string | null;
}

interface ProposalRow {
  seq: number;
  rev_seq: number;
  id: string;
  client_request_id: string | null;
  chat_id: string;
  author_user_id: string;
  title: string;
  rationale: string;
  test_evidence: string | null;
  base_message_id: string | null;
  base_head_seq: number | null;
  base_branch: string | null;
  changes_json: string;
  status: string;
  created_at: number;
  updated_at: number;
  decided_at: number | null;
  decided_by_user_id: string | null;
  decision_note: string | null;
  applied_request_message_id: string | null;
  applied_result_message_id: string | null;
  applied_by_user_id: string | null;
  applied_at: number | null;
}

interface SocketState {
  userId: string;
  device: string;
  ready?: boolean;
  chatId?: string;
  hostDevice?: string;
  relay?: boolean;
  orgId?: string;
  runner?: RunnerDrop;
  isRunner?: boolean;
  runnerDevice?: string;
  role?: ShareRole;
  frozen?: boolean;
  archived?: boolean;
  isShared?: boolean;
  wsFeatureDriving?: boolean;
  driverAccessChecked?: boolean;
  activeControlGrant?: ControlGrant | null;
  ownerDrivenReason?: OwnerDrivenReason | null;
  presenceState?: PresenceState;
  presenceAt?: number;
  presenceViewport?: PresenceViewport;
  presenceOpenDoor?: boolean;
}

interface PushOutcome {
  ok: number;
  rejected: number;
  lastOkAt: number;
}

interface QuotaWindow {
  since: number;
  pushes: number;
  bytes: number;
}

export class ChatRoom implements DurableObject {
  private readonly ctx: DurableObjectState;
  private readonly env: Env;
  private readonly blobs: BlobStore;
  private readonly presence = new Map<string, number>();
  private readonly presenceMembers = new Map<string, PresenceMember>();
  private readonly presenceHighWater = new Map<
    string,
    { viewportSeq: number; pointerSeq: number; pointerCleared: boolean }
  >();
  private readonly presenceAnnounced = new Set<WebSocket>();
  private readonly quotas = new Map<string, QuotaWindow>();
  private readonly unflushedOutcomes = new Map<string, PushOutcome>();
  private flushAt?: number;
  private alarmAt?: number | null;
  private alarmEpoch = 0;
  private roomGeneration = 0;
  private backupDueAt?: number | null;
  private wakeNextAt?: number | null;
  private stagedUploadExpiry?: number;
  private wakeFlight?: Promise<void>;
  private readonly relayQuotas = new Map<string, QuotaWindow>();
  private relayQueueReady = false;
  private legacyReadAt = 0;
  private legacySignaledAt = 0;
  private hostWokenAt = 0;
  private relayDirtyMarked = false;
  private staleQueueChecked = false;
  private sharedActivityTouchedAt = 0;

  constructor(ctx: DurableObjectState, env: Env) {
    this.ctx = ctx;
    this.env = env;
    ensureChatLog(ctx.storage.sql);
    ensureChatWakes(ctx.storage.sql);
    ensureChatMultiplayer(ctx.storage.sql);
    this.blobs = createBlobStore(ctx.storage.sql);
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);
    const userId = request.headers.get(AUTH_USER_HEADER);
    if (!userId) return json({ error: "unauthenticated" }, 401);

    const sql = this.ctx.storage.sql;
    if (isPurged(sql)) return url.pathname === PURGE_PATH ? json({ ok: true }) : purgedResponse();
    const owner = getMeta(sql, "owner");
    const isRunner = request.headers.has(RUNNER_DEVICE_HEADER);
    const runnerDevice = request.headers.get(RUNNER_DEVICE_HEADER) ?? undefined;
    const runner = admittedRunner(request);

    if (url.pathname === PURGE_PATH && request.method === "POST") {
      if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot purge chat rooms." }, 403);
      let purgeReason: string | undefined = url.searchParams.get("reason")?.trim() || undefined;
      let bodyOwnerUserId: string | undefined;
      const rawText = await request.text();
      if (rawText.trim().length > 0 && rawText.length <= 4096) {
        try {
          const parsed = JSON.parse(rawText) as unknown;
          if (isPlainObject(parsed)) {
            if (typeof parsed.reason === "string" && parsed.reason.trim().length > 0) {
              purgeReason = parsed.reason.trim();
            }
            if (typeof parsed.ownerUserId === "string" && parsed.ownerUserId.length > 0) {
              bodyOwnerUserId = parsed.ownerUserId;
            }
          }
        } catch {
        }
      }
      if (bodyOwnerUserId && bodyOwnerUserId !== userId) return json({ error: "forbidden" }, 403);
      if (owner && owner !== userId) return json({ error: "forbidden" }, 403);
      const chatId = url.searchParams.get("chatId") ?? getMeta(sql, "chatId");
      const backupCheckpointObject = getMeta(sql, "backupCheckpointObject");
      this.roomGeneration += 1;
      const prefix = `backup/chat2/${this.ctx.id.toString()}`;
      if (this.env.BLOBS) {
        const keysToDelete = [`${prefix}/latest.json`, `${prefix}/checkpoint.bin`];
        if (backupCheckpointObject) keysToDelete.push(backupCheckpointObject);
        await this.env.BLOBS.delete(keysToDelete);
        if (typeof this.env.BLOBS.list === "function") {
          await deletePrefix(this.env.BLOBS, `${prefix}/`);
        }
      }
      if (chatId && this.env.BLOBS) {
        const verifiedOwner = owner === userId;
        await deleteOwnedSharedPrefix(this.env.BLOBS, `attachments/chat/${chatId}/`, userId, verifiedOwner);
        await deleteOwnedSharedPrefix(this.env.BLOBS, `blob/chat/${chatId}/`, userId, verifiedOwner);
      }
      if (purgeReason) {
        await wipeRoom(this.ctx, purgeReason, 4403);
      } else {
        await wipeRoom(this.ctx);
      }
      this.relayQueueReady = false;
      this.relayDirtyMarked = false;
      this.staleQueueChecked = false;
      this.sharedActivityTouchedAt = 0;
      this.unflushedOutcomes.clear();
      this.presence.clear();
      this.presenceMembers.clear();
      this.presenceHighWater.clear();
      this.presenceAnnounced.clear();
      this.flushAt = undefined;
      this.alarmEpoch += 1;
      this.alarmAt = null;
      this.backupDueAt = null;
      this.wakeNextAt = null;
      this.stagedUploadExpiry = Infinity;
      return json({ ok: true });
    }

    if (url.pathname === "/claim-owner" && request.method === "POST") {
      if (isRunner) return json({ error: "forbidden" }, 403);
      if (owner && owner !== userId) return json({ error: "forbidden" }, 403);
      if (!owner) setMeta(sql, "owner", userId);
      return new Response(null, { status: 204 });
    }

    if (url.pathname === "/acl-owner" && request.method === "GET") {
      const aclState = this.readAclState();
      const boundOrgId =
        aclState?.orgId && (!aclState.deleted || aclState.hostKind === "org_cloud")
          ? aclState.orgId
          : null;
      return json({
        owner: owner ?? null,
        orgId: boundOrgId,
        hostKind: aclState?.hostKind ?? null
      });
    }

    if (url.pathname === "/acl-sync" && request.method === "POST") {
      return this.handleAclSync(request);
    }

    if (url.pathname === "/control-grant-sync" && request.method === "POST") {
      return this.handleControlGrantSync(request);
    }

    if (url.pathname === "/transfer-owner" && request.method === "POST") {
      return this.handleTransferOwner(request);
    }

    if (url.pathname === RUNNER_DROP_PATH && request.method === "POST") {
      if (isRunner) return json({ error: "forbidden" }, 403);
      if (owner && owner !== userId) return json({ error: "forbidden" }, 403);
      const drop = parseDrop(await request.json().catch(() => null));
      if (!drop) return json({ error: "bad_request" }, 400);
      const closed = applyDrop(
        drop,
        { get: (key) => getMeta(sql, key), set: (key, value) => setMeta(sql, key, value) },
        this.ctx.getWebSockets(),
        (socket) => (socket.deserializeAttachment() as SocketState | null)?.runner
      );
      return json({ closed });
    }

    if (runner && revoked(runner, getMeta(sql, runnerDroppedKey(runner.device)))) {
      return json({ error: "forbidden" }, 403);
    }

    const requestChatId = url.searchParams.get("chatId") ?? getMeta(sql, "chatId") ?? "";
    const resolved = await this.resolveCallerAccess(
      userId,
      request.headers.get(AUTH_ORG_HEADER) ?? undefined,
      requestChatId,
      url.pathname === "/ws"
    );
    if (resolved.denied) return resolved.denied;
    const access = resolved.access;
    if (requestChatId && !getMeta(sql, "chatId")) setMeta(sql, "chatId", requestChatId);
    const features = this.effectiveFeatures(request, access.orgId, userId);
    const hasActiveTempGrant =
      access.role === "viewer" && this.isControlGrantLive(access.activeControlGrant);
    const driverFeatureBlocked = (access.role === "driver" || hasActiveTempGrant) && !features.driving;

    if (url.pathname === "/ws") {
      if (access.role === "driver" && !features.driving) return featureDisabledResponse("driving");
      const rawDevice = url.searchParams.get("device") ?? "";
      const device = rawDevice && DEVICE_ID_RE.test(rawDevice) ? rawDevice : "";
      const chatId = requestChatId;
      const hint = url.searchParams.get("hostDevice") ?? "";
      const resolvedHost = hint || access.hostDeviceId || "";
      const hostDevice = resolvedHost && validWakeRoute(chatId, resolvedHost) ? resolvedHost : "";
      const pair = new WebSocketPair();
      this.ctx.acceptWebSocket(pair[1]);
      const state: SocketState = {
        userId,
        device,
        chatId,
        hostDevice,
        role: access.role,
        frozen: access.frozen,
        archived: Boolean(access.archived),
        isShared: access.isShared,
        wsFeatureDriving: features.driving,
        driverAccessChecked: true,
        ...(access.activeControlGrant ? { activeControlGrant: access.activeControlGrant } : {}),
        ...(access.ownerDrivenReason ? { ownerDrivenReason: access.ownerDrivenReason } : {}),
        ...(runner ? { runner } : {}),
        ...(isRunner ? { isRunner: true, ...(runnerDevice ? { runnerDevice } : {}) } : {}),
        ...(access.orgId ? { orgId: access.orgId } : {})
      };
      pair[1].serializeAttachment(state);
      return new Response(null, { status: 101, webSocket: pair[0] });
    }

    if (url.pathname === "/comments") {
      if (request.method === "GET") return this.handleGetCommentsHttp(url);
      if (request.method === "POST") {
        if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot mutate comments." }, 403);
        return this.handlePostCommentHttp(request, access, requestChatId);
      }
    }

    const commentMatch = url.pathname.match(/^\/comments\/([A-Za-z0-9_-]{1,128})$/);
    if (commentMatch) {
      if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot mutate comments." }, 403);
      const commentId = commentMatch[1]!;
      if (request.method === "PATCH") {
        return this.handlePatchCommentHttp(request, commentId, access, driverFeatureBlocked);
      }
      if (request.method === "DELETE") return this.handleDeleteCommentHttp(request, commentId, access);
    }

    const reviewReqMatch = url.pathname.match(/^\/comments\/([A-Za-z0-9_-]{1,128})\/request-review$/);
    if (reviewReqMatch && request.method === "POST") {
      if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot request comment review." }, 403);
      return this.handleRequestCommentReviewHttp(request, reviewReqMatch[1]!, access, requestChatId);
    }

    if (url.pathname === "/reactions") {
      if (request.method === "GET") return this.handleGetReactionsHttp(url);
      if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot mutate reactions." }, 403);
      if (request.method === "POST") {
        return this.handleMutateReactionHttp(request, access, requestChatId, "add");
      }
      if (request.method === "DELETE") {
        return this.handleMutateReactionHttp(request, access, requestChatId, "remove");
      }
    }

    if (url.pathname === "/proposals") {
      if (request.method === "GET") return this.handleGetProposalsHttp(url, access);
      if (request.method === "POST") {
        if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot mutate proposals." }, 403);
        return this.handlePostProposalHttp(request, access, requestChatId);
      }
    }

    const proposalMatch = url.pathname.match(/^\/proposals\/([A-Za-z0-9_-]{1,128})$/);
    if (proposalMatch && request.method === "PATCH") {
      if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot mutate proposals." }, 403);
      return this.handlePatchProposalHttp(request, proposalMatch[1]!, access, driverFeatureBlocked);
    }

    if (url.pathname === "/control-grants") {
      if (request.method === "GET") return this.handleGetControlGrantsHttp(url, access, userId, requestChatId);
      if (request.method === "POST") {
        if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot create control grants." }, 403);
        return this.handlePostControlGrantHttp(request, access, userId, requestChatId, features.driving);
      }
    }

    if (url.pathname === "/control-grants/authorize-command" && request.method === "POST") {
      return this.handleAuthorizeCommandHttp(request, access, userId, requestChatId, features.driving);
    }

    const controlGrantMatch = url.pathname.match(/^\/control-grants\/([A-Za-z0-9_-]{1,128})$/);
    if (controlGrantMatch && request.method === "PATCH") {
      if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot update control grants." }, 403);
      return this.handlePatchControlGrantHttp(request, controlGrantMatch[1]!, access, userId, requestChatId, features.driving);
    }

    if (url.pathname === "/command-authors" && request.method === "POST") {
      if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot record command authors." }, 403);
      if (driverFeatureBlocked) return featureDisabledResponse("driving");
      return this.handlePostCommandAuthorHttp(request, access, requestChatId, features.driving);
    }

    if (url.pathname === "/mentions" && request.method === "POST") {
      if (isRunner) return json({ error: "forbidden", message: "Runner tokens cannot create mentions." }, 403);
      return this.handlePostMentionsHttp(request, access, requestChatId);
    }

    const commandAuthorMatch = url.pathname.match(/^\/command-authors\/([^/]+)$/);
    if (commandAuthorMatch && request.method === "GET") {
      let commandId: string;
      try {
        commandId = decodeURIComponent(commandAuthorMatch[1]!);
      } catch {
        return json({ error: "not_found" }, 404);
      }
      return this.handleGetCommandAuthorHttp(commandId);
    }

    const readOnly = this.isAccessReadOnly(access);
    const httpOwnerDrivenReason = this.effectiveOwnerDrivenReason(access.role, access.ownerDrivenReason);

    if (
      (url.pathname === "/checkpoint" || url.pathname === "/checkpoint-upload-commit")
      && request.method === "POST"
    ) {
      if (driverFeatureBlocked) return featureDisabledResponse("driving");
      if (readOnly) return json({ error: "forbidden", message: "Read-only session access." }, 403);
      if (httpOwnerDrivenReason) return json(providerTosOwnerOnlyError(httpOwnerDrivenReason), 403);
      const seqCovered = Number(url.searchParams.get("seqCovered") ?? "");
      if (!Number.isInteger(seqCovered) || seqCovered < 0) {
        return json({ error: "bad_seq_covered" }, 400);
      }
      const frontier = decodeBase64(request.headers.get("x-chat2-frontier") ?? "");
      if (frontier === undefined) return json({ error: "bad_frontier" }, 400);
      if (frontier.byteLength === 0 && seqCovered > 0) {
        return json({ error: "bad_frontier", message: "empty frontier on a content checkpoint" }, 400);
      }
      const versionedCommit = url.pathname === "/checkpoint-upload-commit";
      const relayEra = url.searchParams.get("atFloor") === "1";
      const staged = url.searchParams.get("staged");
      let outcome: ReturnType<typeof commitCheckpoint>;
      if (versionedCommit || staged !== null) {
        const size = Number(staged ?? "");
        if (!Number.isSafeInteger(size) || size <= 0) return json({ error: "bad_staged" }, 400);
        const uploadParam = url.searchParams.get("upload");
        if (versionedCommit && uploadParam === null) return json({ error: "bad_upload" }, 400);
        const stagedBlob = stagedCheckpointBlob(uploadParam);
        if (!stagedBlob) return json({ error: "bad_upload" }, 400);
        const isolated = uploadParam !== null;
        if (!this.checkpointMovesForward(frontier)) {
          if (isolated) {
            this.dropStagedUpload(stagedBlob);
            await this.syncStagedUploadAlarm();
          }
          return json({ error: "stale" }, 409);
        }
        const atFloor = this.relayEnabled() && relayEra;
        const covered = atFloor ? seqFloor(sql) : seqCovered;
        outcome = this.ctx.storage.transactionSync(() => {
          const committed = commitStagedCheckpoint(sql, this.blobs, covered, frontier, size, Date.now(), stagedBlob);
          if (committed.ok) {
            this.finishStagedUpload(stagedBlob);
          }
          return committed;
        });
        if (!outcome.ok && isolated && (outcome.error === "floor_regression" || outcome.error === "ahead_of_head")) {
          this.dropStagedUpload(stagedBlob);
          await this.syncStagedUploadAlarm();
        }
      } else {
        const body = await readCapped(request, MAX_CHECKPOINT_BYTES);
        if (!body) return json({ error: "too_large" }, 413);
        if (!this.checkpointMovesForward(frontier)) {
          return json({ error: "stale" }, 409);
        }
        const atFloor = this.relayEnabled() && relayEra;
        const covered = atFloor ? seqFloor(sql) : seqCovered;
        outcome = this.ctx.storage.transactionSync(() =>
          commitCheckpoint(sql, this.blobs, covered, frontier, body, Date.now())
        );
      }
      if (!outcome.ok) return json({ error: outcome.error }, 409);
      await this.markBackupDirty();
      if (versionedCommit || staged !== null) await this.syncStagedUploadAlarm();
      const atFloor = this.relayEnabled() && relayEra;
      if (relayEra && url.searchParams.get("heal") === "1") this.healed();
      else if (url.searchParams.get("notify") === "1") {
        this.resyncSockets(url.searchParams.get("device") ?? undefined);
      } else if (atFloor) this.resyncLegacySockets();
      return json({ ok: true, seqFloor: outcome.seqFloor, pruned: outcome.pruned });
    }

    if (
      (url.pathname === "/checkpoint-part" || url.pathname === "/checkpoint-upload-part")
      && request.method === "POST"
    ) {
      if (driverFeatureBlocked) return featureDisabledResponse("driving");
      if (readOnly) return json({ error: "forbidden", message: "Read-only session access." }, 403);
      if (httpOwnerDrivenReason) return json(providerTosOwnerOnlyError(httpOwnerDrivenReason), 403);
      const offset = Number(url.searchParams.get("offset") ?? "");
      if (!Number.isSafeInteger(offset) || offset < 0) return json({ error: "bad_offset" }, 400);
      const uploadParam = url.searchParams.get("upload");
      if (url.pathname === "/checkpoint-upload-part" && uploadParam === null) {
        return json({ error: "bad_upload" }, 400);
      }
      const stagedBlob = stagedCheckpointBlob(uploadParam);
      if (!stagedBlob) return json({ error: "bad_upload" }, 400);
      const body = await readCapped(request, MAX_CHECKPOINT_PART_BYTES);
      if (!body) return json({ error: "too_large" }, 413);
      if (body.byteLength === 0) return json({ error: "empty" }, 400);
      const now = Date.now();
      const uploads = this.loadStagedUploads();
      const pruned = this.pruneExpiredStagedUploads(uploads, now);
      if (offset === 0) {
        if (!(stagedBlob in uploads)) {
          this.evictExcessStagedUploads(uploads);
        }
        this.blobs.delete(stagedBlob);
      }
      const staged = this.blobs.size(stagedBlob) ?? 0;
      if (offset !== staged) {
        if (pruned) {
          this.saveStagedUploads(uploads);
          await this.syncStagedUploadAlarm();
        }
        return json({ error: "offset", staged }, 409);
      }
      if (staged + body.byteLength > MAX_STAGED_CHECKPOINT_BYTES) {
        this.blobs.delete(stagedBlob);
        delete uploads[stagedBlob];
        this.saveStagedUploads(uploads);
        await this.syncStagedUploadAlarm();
        return json({ error: "too_large" }, 413);
      }
      this.blobs.append(stagedBlob, body);
      uploads[stagedBlob] = now;
      this.saveStagedUploads(uploads);
      await this.syncStagedUploadAlarm();
      return json({
        ok: true,
        staged: staged + body.byteLength,
        ...(uploadParam !== null ? { upload: uploadParam } : {})
      });
    }

    if (url.pathname === "/checkpoint" && request.method === "GET") {
      const size = this.blobs.size(CHECKPOINT_BLOB);
      if (size === undefined) return json({ error: "not_found" }, 404);
      const rev = this.currentCheckpointRev(size);
      const etag = `"${rev}"`;
      const ifRange = request.headers.get("if-range")?.trim();
      const bareRangeSafe = getMeta(sql, "checkpointSameSeqReplaced") !== "1";
      const rangeAllowed = ifRange !== undefined ? ifRange === etag : bareRangeSafe;
      const range = rangeAllowed ? parseRangeStart(request.headers.get("range")) : null;
      if (range !== null && range >= size) {
        return new Response(null, {
          status: 416,
          headers: { "content-range": `bytes */${size}`, etag }
        });
      }
      const headers = new Headers({
        "content-type": "application/octet-stream",
        "content-length": String(size - (range ?? 0)),
        "accept-ranges": "bytes",
        etag,
        "x-chat2-checkpoint-seq": getMeta(sql, "checkpointSeq") ?? "0"
      });
      if (range !== null) {
        headers.set("content-range", `bytes ${range}-${size - 1}/${size}`);
      }
      const body = this.blobs
        .stream(CHECKPOINT_BLOB, range ?? 0, () => this.currentCheckpointRev() === rev)
        .pipeThrough(new FixedLengthStream(size - (range ?? 0)));
      return new Response(body, { status: range !== null ? 206 : 200, headers });
    }

    if (url.pathname === "/rows" && request.method === "GET") {
      const afterRaw = Number(url.searchParams.get("after") ?? "0");
      const after = Number.isInteger(afterRaw) && afterRaw >= 0 ? afterRaw : 0;
      const device = url.searchParams.get("device") ?? "";
      const exclude =
        url.searchParams.get("excludeOwn") === "1" && device !== "" ? device : undefined;
      if (readOnly || url.searchParams.get("relay") !== "1" || url.searchParams.get("fallback") === "1") {
        this.noteLegacyRead(device);
        const orgId = access.orgId ?? request.headers.get(AUTH_ORG_HEADER);
        if (!readOnly && orgId && this.relayEnabled() && this.relayDirty()) {
          this.wakeAbsentHost({ userId, device, chatId: url.searchParams.get("chatId") ?? "", orgId });
        }
      } else {
        this.drainStaleQueue();
      }
      const stats = logStats(sql);
      const frontier = this.blobs.get(FRONTIER_BLOB) ?? new Uint8Array(0);
      const includeRole = Boolean(
        access.isShared || access.orgId || access.role !== "owner" || access.frozen
      );
      const frames: Uint8Array[] = [
        encodeFrame(
          FRAME.state,
          {
            headSeq: stats.headSeq,
            seqFloor: stats.seqFloor,
            checkpointSeq: stats.checkpointSeq,
            checkpointSize: stats.checkpointSize,
            rowCount: stats.rowCount,
            rowBytes: stats.rowBytes,
            ...(includeRole ? { role: access.role, frozen: access.frozen } : {})
          },
          frontier
        )
      ];
      const ROWS_BODY_CAP = 4 * 1024 * 1024;
      let bodyBytes = 0;
      let truncated = false;
      for (const row of rowsAfter(sql, after, exclude)) {
        const frame = encodeFrame(
          FRAME.row,
          { seq: row.seq, device: row.device, batchId: row.batchId },
          row.bytes
        );
        bodyBytes += 4 + frame.length;
        if (bodyBytes > ROWS_BODY_CAP) {
          truncated = true;
          break;
        }
        frames.push(frame);
      }
      if (!truncated) {
        frames.push(encodeFrame(FRAME.rowsDone, { headSeq: headSeq(sql) }));
      }
      const total = frames.reduce((n, f) => n + 4 + f.length, 0);
      const body = new Uint8Array(total);
      const view = new DataView(body.buffer);
      let off = 0;
      for (const f of frames) {
        view.setUint32(off, f.length, true);
        body.set(f, off + 4);
        off += 4 + f.length;
      }
      return new Response(body, {
        headers: { "content-type": "application/octet-stream" }
      });
    }

    if (url.pathname === "/rows" && request.method === "POST") {
      if (driverFeatureBlocked) return featureDisabledResponse("driving");
      if (readOnly) return json({ error: "forbidden", message: "Read-only session access." }, 403);
      if (httpOwnerDrivenReason) return json(providerTosOwnerOnlyError(httpOwnerDrivenReason), 403);
      const device = url.searchParams.get("device") ?? "";
      const batchId = url.searchParams.get("batchId") ?? "";
      const chatId = url.searchParams.get("chatId") ?? "";
      const hint = url.searchParams.get("hostDevice") ?? "";
      const hostDevice = hint && validWakeRoute(chatId, hint) ? hint : "";
      if (batchId === "" || batchId.length > 128) {
        this.recordPush(device, false);
        return json({ error: "bad_push" }, 400);
      }
      const payload = await readCapped(request, MAX_ROW_BYTES);
      if (!payload) {
        this.recordPush(device, false);
        return json({ error: "too_large" }, 413);
      }
      if (!this.admitQuota(device, payload.byteLength)) {
        this.recordPush(device, false);
        return json({ error: "quota" }, 429);
      }
      const outcome = await this.acceptRow(
        device,
        batchId,
        payload,
        userId,
        chatId,
        hostDevice,
        access.orgId ?? request.headers.get(AUTH_ORG_HEADER) ?? null
      );
      if (!outcome.ok) {
        this.recordPush(device, false);
        return json({ error: outcome.error }, outcome.error === "too_large" ? 413 : 400);
      }
      this.recordPush(device, true);
      if (!outcome.dup) {
        for (const socket of this.ctx.getWebSockets()) {
          const socketState = socket.deserializeAttachment() as SocketState | null;
          if (!socketState?.ready) continue;
          send(socket, FRAME.row, { seq: outcome.seq, device, batchId }, payload);
        }
      }
      return json({ batchId, seq: outcome.seq, dup: outcome.dup });
    }

    if ((url.pathname === "/tail" || url.pathname === "/diff") && request.method === "PUT") {
      if (driverFeatureBlocked) return featureDisabledResponse("driving");
      if (readOnly) return json({ error: "forbidden", message: "Read-only session access." }, 403);
      if (httpOwnerDrivenReason) return json(providerTosOwnerOnlyError(httpOwnerDrivenReason), 403);
      const name = url.pathname === "/tail" ? "sidecar-tail" : "sidecar-diff";
      const body = await readCapped(request, MAX_SIDECAR_BYTES);
      if (!body) return json({ error: "too_large" }, 413);
      this.blobs.put(name, body);
      setMeta(sql, `${name}-type`, request.headers.get("content-type") ?? "application/json");
      return json({ ok: true, bytes: body.byteLength });
    }

    if ((url.pathname === "/tail" || url.pathname === "/diff") && request.method === "GET") {
      const name = url.pathname === "/tail" ? "sidecar-tail" : "sidecar-diff";
      const bytes = this.blobs.get(name);
      if (!bytes) return json({ error: "not_found" }, 404);
      return new Response(bytes, {
        headers: {
          "content-type": getMeta(sql, `${name}-type`) ?? "application/json",
          "content-length": String(bytes.byteLength)
        }
      });
    }

    if (url.pathname === "/stats" && request.method === "GET") {
      const livePresence = this.collectLivePresence();
      return json({
        ...logStats(sql),
        ...(this.relayEnabled()
          ? { relayQueue: queueLength(this.relaySql()), relayDirty: this.relayDirty() }
          : {}),
        connectedSockets: this.ctx.getWebSockets().length,
        presence: Object.fromEntries(this.presence),
        ...(livePresence.length > 0 ? { presenceMembers: livePresence } : {}),
        pushOutcomes: this.mergedOutcomes(),
        lastBackupSeq: Number(getMeta(sql, "backupSeq") ?? "0")
      });
    }

    if (url.pathname === "/reset" && request.method === "POST") {
      if (isRunner) {
        return json({ error: "forbidden", message: "Runner tokens cannot reset chat rooms." }, 403);
      }
      if (readOnly || access.role !== "owner") {
        return json({ error: "forbidden", message: "Only the session owner can reset." }, 403);
      }
      const savedAcl = getMeta(sql, ACL_STATE_META);
      const savedOwner = getMeta(sql, "owner");
      const savedChatId = getMeta(sql, "chatId");
      const prevBackupCheckpointObject = getMeta(sql, "backupCheckpointObject");
      this.ctx.storage.transactionSync(() => {
        const prevCheckpointSeq =
          this.blobs.size(CHECKPOINT_BLOB) !== undefined ? getMeta(sql, "checkpointSeq") : undefined;
        const existingResetSeq = getMeta(sql, "resetCheckpointSeq");
        const nextResetSeq =
          prevCheckpointSeq !== undefined && existingResetSeq !== undefined
            ? String(Math.max(Number(prevCheckpointSeq), Number(existingResetSeq)))
            : prevCheckpointSeq ?? existingResetSeq;
        sql.exec("DELETE FROM rows");
        sql.exec("DELETE FROM meta");
        sql.exec("DELETE FROM blobs");
        sql.exec("DELETE FROM chat_wake");
        sql.exec("DROP TABLE IF EXISTS relay_queue");
        if (nextResetSeq !== undefined) setMeta(sql, "resetCheckpointSeq", nextResetSeq);
        if (savedAcl !== undefined) {
          setMeta(sql, ACL_STATE_META, savedAcl);
          if (savedOwner !== undefined) setMeta(sql, "owner", savedOwner);
          if (savedChatId !== undefined) setMeta(sql, "chatId", savedChatId);
        }
      });
      this.relayQueueReady = false;
      this.relayDirtyMarked = false;
      this.staleQueueChecked = false;
      this.sharedActivityTouchedAt = 0;
      this.unflushedOutcomes.clear();
      this.presence.clear();
      this.presenceMembers.clear();
      this.presenceHighWater.clear();
      this.presenceAnnounced.clear();
      this.flushAt = undefined;
      this.roomGeneration += 1;
      if (prevBackupCheckpointObject && this.env.BLOBS) {
        await this.env.BLOBS.delete(prevBackupCheckpointObject).catch(() => {});
      }
      this.backupDueAt = null;
      this.wakeNextAt = null;
      this.stagedUploadExpiry = Infinity;
      const epoch = ++this.alarmEpoch;
      try {
        await this.ctx.storage.deleteAlarm();
        this.alarmAt = this.alarmEpoch === epoch ? null : undefined;
      } catch (err) {
        this.alarmAt = undefined;
        throw err;
      }
      for (const ws of this.ctx.getWebSockets()) {
        try {
          ws.close(4410, "chat room reset");
        } catch {
        }
      }
      return json({ ok: true });
    }

    return json({ error: "not found" }, 404);
  }

  async webSocketMessage(ws: WebSocket, message: ArrayBuffer | string): Promise<void> {
    if (isPurged(this.ctx.storage.sql)) {
      ws.close(4410, "account deleted");
      return;
    }
    if (typeof message === "string") {
      ws.close(1003, "binary frames only");
      return;
    }
    if (message.byteLength > MAX_FRAME_BYTES) {
      ws.close(1009, "frame too large");
      return;
    }
    const frame = decodeFrame(new Uint8Array(message));
    const state = ws.deserializeAttachment() as SocketState;
    const readOnly = this.isSocketReadOnly(state);
    const hasTempGrant =
      state.role === "viewer" && this.isControlGrantLive(state.activeControlGrant);
    const driverFeatureBlocked =
      (state.role === "driver" || hasTempGrant) && !this.isDrivingEnabledForSocket(state);
    if (
      frame &&
      driverFeatureBlocked &&
      (frame.type === FRAME.push ||
        frame.type === FRAME.driverCmd ||
        frame.type === FRAME.enqueue ||
        RELAY_FRAME_TYPES.has(frame.type))
    ) {
      const batchId = typeof frame.header.batchId === "string" ? frame.header.batchId : undefined;
      send(ws, FRAME.error, {
        code: "feature_disabled",
        feature: "driving",
        message: "Driving is disabled by feature flag.",
        ...(batchId ? { batchId } : {})
      });
      return;
    }
    if (
      frame &&
      readOnly &&
      (frame.type === FRAME.push ||
        frame.type === FRAME.driverCmd ||
        frame.type === FRAME.enqueue ||
        RELAY_FRAME_TYPES.has(frame.type))
    ) {
      const batchId = typeof frame.header.batchId === "string" ? frame.header.batchId : undefined;
      send(ws, FRAME.error, {
        code:
          frame.type === FRAME.driverCmd
            ? state.frozen
              ? "session_frozen"
              : "forbidden"
            : "read_only",
        message: state.frozen ? "Session is frozen (read-only)." : "Viewers have read-only access.",
        ...(batchId ? { batchId } : {})
      });
      return;
    }
    const wsOwnerDrivenReason = this.effectiveOwnerDrivenReason(state.role, state.ownerDrivenReason, true);
    if (
      frame &&
      wsOwnerDrivenReason &&
      (frame.type === FRAME.push || frame.type === FRAME.enqueue || RELAY_FRAME_TYPES.has(frame.type))
    ) {
      const batchId = typeof frame.header.batchId === "string" ? frame.header.batchId : undefined;
      send(ws, FRAME.error, {
        code: "provider_tos_owner_only",
        reason: wsOwnerDrivenReason,
        message: ownerDrivenTosMessage(wsOwnerDrivenReason),
        ...(batchId ? { batchId } : {})
      });
      return;
    }
    if (frame && state.relay && !this.relayEnabled()) {
      ws.close(1012, "relay layer off");
      return;
    }
    if (!frame || (RELAY_FRAME_TYPES.has(frame.type) && !this.relayEnabled())) {
      send(ws, FRAME.error, { code: "bad_frame", message: "malformed frame" });
      return;
    }
    switch (frame.type) {
      case FRAME.hello:
        this.handleHello(ws, state, frame.header);
        return;
      case FRAME.rowsReq:
        this.handleRowsReq(ws, state, frame.header);
        return;
      case FRAME.push:
        await this.handlePush(ws, state, frame.header, frame.payload);
        return;
      case FRAME.presence:
        this.handlePresence(ws, state, frame.header, frame.payload);
        return;
      case FRAME.probe:
        send(ws, FRAME.probeOk, { headSeq: headSeq(this.ctx.storage.sql) });
        return;
      case FRAME.commentPost:
        if (state.isRunner || state.runner) {
          send(ws, FRAME.error, { code: "forbidden", message: "Runner tokens cannot post comments." });
          return;
        }
        await this.handleCommentPostWs(ws, state, frame.header, frame.payload);
        return;
      case FRAME.commentsSync:
        this.handleCommentsSyncWs(ws, state, frame.header);
        return;
      case FRAME.reactionsSync:
        this.handleReactionsSyncWs(ws, state, frame.header);
        return;
      case FRAME.proposalsSync:
        this.handleProposalsSyncWs(ws, state, frame.header);
        return;
      case FRAME.controlGrantsSync:
        await this.handleControlGrantsSyncWs(ws, state, frame.header);
        return;
      case FRAME.driverCmd:
        if (state.isRunner || state.runner) {
          const commandId = typeof frame.header.commandId === "string" ? frame.header.commandId : undefined;
          send(ws, FRAME.error, {
            code: "forbidden",
            message: "Runner tokens cannot dispatch driver commands.",
            ...(commandId ? { commandId } : {})
          });
          return;
        }
        await this.handleDriverCmdWs(ws, state, frame.header, frame.payload);
        return;
      case FRAME.relay:
      case FRAME.announce:
      case FRAME.syncReq:
      case FRAME.syncData:
        this.handleRelayFrame(ws, state, frame.type, frame.header, frame.payload);
        return;
      case FRAME.enqueue:
        await this.handleEnqueue(ws, state, frame.header, frame.payload);
        return;
      case FRAME.queueReq:
        this.handleQueueReq(ws, state);
        return;
      case FRAME.queueDone:
        send(ws, FRAME.error, { code: "bad_frame", message: `unexpected type ${frame.type}` });
        return;
      case FRAME.delivered:
        await this.handleDelivered(state, frame.header);
        return;
      default:
        send(ws, FRAME.error, { code: "bad_frame", message: `unexpected type ${frame.type}` });
    }
  }

  async webSocketClose(ws: WebSocket): Promise<void> {
    const state = ws.deserializeAttachment() as SocketState | null;
    const announcedInMemory = this.presenceAnnounced.delete(ws);
    const hasPersistedPresence = Boolean(state?.presenceState && state.presenceState !== "left");
    if (!announcedInMemory && !hasPersistedPresence) return;
    if (state) {
      delete state.presenceState;
      delete state.presenceAt;
      delete state.presenceViewport;
      delete state.presenceOpenDoor;
      try {
        ws.serializeAttachment(state);
      } catch {
      }
    }
    if (state?.ready && state.device) {
      const key = `${state.userId}:${state.device}`;
      this.presenceMembers.delete(key);
      this.presenceHighWater.delete(key);
      const at = Date.now();
      const role: ShareRole = state.role ?? "owner";
      for (const socket of this.ctx.getWebSockets()) {
        if (socket === ws) continue;
        const peer = socket.deserializeAttachment() as SocketState | null;
        if (!peer?.ready) continue;
        send(socket, FRAME.presence, {
          userId: state.userId,
          device: state.device,
          state: "left",
          role,
          at
        });
      }
    }
  }

  async webSocketError(ws: WebSocket): Promise<void> {
    await this.webSocketClose(ws);
  }

  private handleHello(ws: WebSocket, state: SocketState, header: Record<string, unknown>): void {
    if (header.device !== undefined) {
      if (typeof header.device !== "string" || !DEVICE_ID_RE.test(header.device)) {
        send(ws, FRAME.error, { code: "bad_device", message: "Invalid device ID in hello." });
        return;
      }
    }
    const nextDevice = typeof header.device === "string" ? header.device : state.device;
    if (!nextDevice || !DEVICE_ID_RE.test(nextDevice)) {
      send(ws, FRAME.error, { code: "bad_device", message: "Missing or invalid device ID." });
      return;
    }
    if (state.ready && state.device && nextDevice !== state.device) {
      send(ws, FRAME.error, { code: "device_mismatch", message: "Device ID cannot change mid-session." });
      return;
    }
    if (state.runnerDevice && state.runnerDevice !== "-" && nextDevice !== state.runnerDevice) {
      send(ws, FRAME.error, { code: "forbidden", message: "Runner device ID mismatch." });
      return;
    }
    if (state.role !== "owner") {
      const acl = this.readAclState();
      const knownHostDevice = (acl && !acl.deleted ? acl.hostDeviceId : undefined) || state.hostDevice || undefined;
      if (knownHostDevice && nextDevice === knownHostDevice) {
        send(ws, FRAME.error, { code: "forbidden", message: "Non-owner peer cannot spoof host device ID." });
        return;
      }
      for (const other of this.ctx.getWebSockets()) {
        if (other === ws) continue;
        const peer = other.deserializeAttachment() as SocketState | null;
        if (peer?.role === "owner" && (peer.device === nextDevice || peer.hostDevice === nextDevice)) {
          send(ws, FRAME.error, { code: "forbidden", message: "Non-owner peer cannot spoof host device ID." });
          return;
        }
      }
    }
    state.device = nextDevice;
    state.ready = true;
    const readOnly = this.isSocketReadOnly(state);
    const ownerDriven = Boolean(this.effectiveOwnerDrivenReason(state.role, state.ownerDrivenReason, true));
    const layer = this.relayEnabled();
    state.relay = !readOnly && !ownerDriven && layer && header.relay === 1;
    if (!state.relay) delete state.relay;
    ws.serializeAttachment(state);
    if (state.relay && header.relaying === 1) this.markRelayDirty();
    // A viewer can only consume checkpoints and stored rows. Tell the host
    // to publish those even when the viewer's client advertised relay support.
    if (layer && !state.relay) {
      this.drainQueueForLegacy();
      this.signalLegacyPeer(state.device);
    } else if (!layer) {
      this.drainStaleQueue();
    }
    if (!readOnly && !state.relay) this.drainForLegacyHost(state);
    if (!readOnly && layer && (header.gen === 3 || this.relayDirty())) this.wakeAbsentHost(state);
    const sql = this.ctx.storage.sql;
    const stats = logStats(sql);
    const frontier = this.blobs.get(FRONTIER_BLOB) ?? new Uint8Array(0);
    const includeRole = Boolean(
      state.isShared ||
        state.orgId ||
        (state.role && state.role !== "owner") ||
        state.frozen
    );
    send(
      ws,
      FRAME.state,
      {
        headSeq: stats.headSeq,
        seqFloor: stats.seqFloor,
        checkpointSeq: stats.checkpointSeq,
        checkpointSize: stats.checkpointSize,
        rowCount: stats.rowCount,
        rowBytes: stats.rowBytes,
        ...(includeRole ? { role: state.role ?? "owner", frozen: Boolean(state.frozen) } : {}),
        ...(state.relay
          ? {
              relay: 1,
              legacyPeers: this.legacyPeerCount(),
              ...(this.relayDirty() ? { relayDirty: 1 } : {})
            }
          : {})
      },
      frontier
    );
    const livePeers = this.collectLivePresence(ws);
    for (const member of livePeers) {
      const peerPayload = encodePresencePayload(
        member.viewport,
        member.pointer,
        false,
        false,
        member.openDoor,
        member.state === "typing" ? member.typingDraft : undefined
      );
      send(
        ws,
        FRAME.presence,
        {
          userId: member.userId,
          device: member.deviceId,
          state: member.state,
          role: member.role,
          at: member.updatedAt
        },
        peerPayload
      );
    }
  }

  private relayEnabled(): boolean {
    const flag = this.env.CHAT_RELAY_LAYER ?? "";
    if (flag === "" || flag === "1") return flag === "1";
    const owner = getMeta(this.ctx.storage.sql, "owner");
    return !!owner && flag.split(",").some((id) => id.trim() === owner);
  }

  private relaySql(): SqlStorage {
    const sql = this.ctx.storage.sql;
    if (!this.relayQueueReady) {
      ensureRelayQueue(sql);
      this.relayQueueReady = true;
    }
    return sql;
  }

  private relaySockets(except?: WebSocket): Array<{ socket: WebSocket; device: string }> {
    const sockets: Array<{ socket: WebSocket; device: string }> = [];
    for (const socket of this.ctx.getWebSockets()) {
      if (socket === except) continue;
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (peer?.ready && peer.relay) sockets.push({ socket, device: peer.device });
    }
    return sockets;
  }

  private legacyPeerCount(): number {
    let count = Date.now() - this.legacyReadAt < LEGACY_READ_TTL_MS ? 1 : 0;
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (peer?.ready && !peer.relay) count += 1;
    }
    return count;
  }

  private signalLegacyPeer(device: string): void {
    for (const { socket } of this.relaySockets()) send(socket, FRAME.legacyPeer, { device });
  }

  private wakeAbsentHost(state: SocketState): void {
    const hint = state.hostDevice ?? "";
    if (hint) {
      this.wakeIfAbsent(state, hint);
      return;
    }
    if (state.relay || !state.orgId) return;
    this.ctx.waitUntil(
      this.chatHost(state).then(host => {
        if (host) this.wakeIfAbsent(state, host);
      })
    );
  }

  private wakeIfAbsent(state: SocketState, host: string): void {
    const chat = state.chatId ?? "";
    if (host === state.device || !validWakeRoute(chat, host)) return;
    const now = Date.now();
    if (now - this.hostWokenAt < HOST_WAKE_MIN_MS) return;
    const sql = this.ctx.storage.sql;
    const owner = getMeta(sql, "owner");
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (peer?.ready && peer.device === host && (!owner || peer.userId === owner)) return;
    }
    this.hostWokenAt = now;
    const wakeUser = owner ?? state.userId;
    const wakeOrgId = state.orgId ?? this.readAclState()?.orgId ?? null;
    this.wakeNextAt = this.ctx.storage.transactionSync(() =>
      queueChatWake(sql, chat, host, wakeUser, now, wakeOrgId)
    );
    const alarm = this.scheduleAlarm();
    this.ctx.waitUntil(alarm ? alarm.then(() => this.flushWake()) : this.flushWake());
  }

  private relayDirty(): boolean {
    return getMeta(this.ctx.storage.sql, RELAY_DIRTY) === "1";
  }

  private markRelayDirty(): void {
    if (this.relayDirtyMarked) return;
    this.relayDirtyMarked = true;
    if (!this.relayDirty()) setMeta(this.ctx.storage.sql, RELAY_DIRTY, "1");
  }

  private healed(): void {
    this.relayDirtyMarked = false;
    this.ctx.storage.sql.exec("DELETE FROM meta WHERE key = ?", RELAY_DIRTY);
    if (this.relayEnabled()) {
      if (this.legacyPeerCount() > 0) this.drainQueueForLegacy();
    } else {
      this.staleQueueChecked = false;
      this.drainStaleQueue();
    }
    this.resyncLegacySockets();
  }

  private checkpointMovesForward(frontier: Uint8Array): boolean {
    const held = this.blobs.get(FRONTIER_BLOB);
    if (!held || held.byteLength === 0) return true;
    const next = decodeVersion(frontier);
    if (frontier.byteLength === 0 || next?.size === 0) return false;
    const previous = decodeVersion(held);
    if (!previous) return true;
    return next !== null && versionIncludes(next, previous);
  }

  private loadStagedUploads(): Record<string, number> {
    const raw = getMeta(this.ctx.storage.sql, STAGED_UPLOADS_META);
    if (!raw) return {};
    try {
      const parsed = JSON.parse(raw) as unknown;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
      const out: Record<string, number> = {};
      for (const [blob, touchedAt] of Object.entries(parsed as Record<string, unknown>)) {
        if (typeof touchedAt === "number" && Number.isFinite(touchedAt)) out[blob] = touchedAt;
      }
      return out;
    } catch {
      return {};
    }
  }

  private saveStagedUploads(uploads: Record<string, number>): void {
    const values = Object.values(uploads);
    if (values.length === 0) {
      this.ctx.storage.sql.exec("DELETE FROM meta WHERE key = ?", STAGED_UPLOADS_META);
      this.stagedUploadExpiry = Infinity;
    } else {
      setMeta(this.ctx.storage.sql, STAGED_UPLOADS_META, JSON.stringify(uploads));
      let earliest = Infinity;
      for (const touchedAt of values) {
        const expiresAt = touchedAt + STAGED_UPLOAD_TTL_MS;
        if (expiresAt < earliest) earliest = expiresAt;
      }
      this.stagedUploadExpiry = earliest;
    }
  }

  private pruneExpiredStagedUploads(uploads: Record<string, number>, now: number): boolean {
    let changed = false;
    for (const [blob, touchedAt] of Object.entries(uploads)) {
      if (now - touchedAt >= STAGED_UPLOAD_TTL_MS) {
        this.blobs.delete(blob);
        delete uploads[blob];
        changed = true;
      }
    }
    return changed;
  }

  private sweepExpiredStagedUploads(): void {
    const uploads = this.loadStagedUploads();
    if (this.pruneExpiredStagedUploads(uploads, Date.now())) {
      this.saveStagedUploads(uploads);
    }
  }

  private nextStagedUploadExpiry(): number {
    if (this.stagedUploadExpiry !== undefined) return this.stagedUploadExpiry;
    const uploads = this.loadStagedUploads();
    let earliest = Infinity;
    for (const touchedAt of Object.values(uploads)) {
      const expiresAt = touchedAt + STAGED_UPLOAD_TTL_MS;
      if (expiresAt < earliest) earliest = expiresAt;
    }
    this.stagedUploadExpiry = earliest;
    return earliest;
  }

  private evictExcessStagedUploads(uploads: Record<string, number>): void {
    const entries = Object.entries(uploads).sort((a, b) => a[1] - b[1]);
    while (entries.length >= MAX_STAGED_UPLOADS) {
      const [oldest] = entries.shift()!;
      this.blobs.delete(oldest);
      delete uploads[oldest];
    }
  }

  private dropStagedUpload(blob: string): void {
    this.blobs.delete(blob);
    const uploads = this.loadStagedUploads();
    const had = blob in uploads;
    delete uploads[blob];
    const pruned = this.pruneExpiredStagedUploads(uploads, Date.now());
    if (had || pruned) this.saveStagedUploads(uploads);
  }

  private finishStagedUpload(blob: string): void {
    const uploads = this.loadStagedUploads();
    const had = blob in uploads;
    delete uploads[blob];
    const pruned = this.pruneExpiredStagedUploads(uploads, Date.now());
    if (had || pruned) this.saveStagedUploads(uploads);
  }

  private drainQueueForLegacy(): void {
    if (this.relayDirty()) return;
    const sql = this.relaySql();
    this.storeDrained(drainQueueIntoRows(sql, Date.now()));
  }

  private drainForLegacyHost(state: SocketState): void {
    if (!this.relayDirty() || !state.orgId) return;
    const sql = this.ctx.storage.sql;
    if (!hasRelayQueue(sql)) return;
    this.ctx.waitUntil(
      this.chatHost(state).then(host => {
        if (host !== state.device || !hasRelayQueue(sql)) return;
        this.storeDrained(drainQueueIntoRows(sql, Date.now()));
        if (!this.relayEnabled()) {
          sql.exec("DROP TABLE relay_queue");
          this.relayQueueReady = false;
        }
      })
    );
  }

  private drainStaleQueue(): void {
    if (this.relayEnabled() || this.staleQueueChecked) return;
    this.staleQueueChecked = true;
    const sql = this.ctx.storage.sql;
    if (!hasRelayQueue(sql) || this.relayDirty()) return;
    this.storeDrained(drainQueueIntoRows(sql, Date.now()));
    sql.exec("DROP TABLE relay_queue");
    this.relayQueueReady = false;
  }

  private storeDrained(rows: ReturnType<typeof drainQueueIntoRows>): void {
    if (rows.length === 0) return;
    if (this.env.CHAT_ROOM_WRITE_THROUGH === "1") flushHeadSeq(this.ctx.storage.sql);
    this.flushAt ??= Date.now() + BOOKKEEPING_FLUSH_MS;
    this.ctx.waitUntil(this.markBackupDirty());
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (!peer?.ready) continue;
      for (const row of rows) {
        send(socket, FRAME.row, { seq: row.seq, device: row.device, batchId: row.batchId }, row.bytes);
      }
    }
  }

  private resyncLegacySockets(): void {
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (peer?.ready && !peer.relay) {
        try {
          socket.close(1012, "checkpoint updated");
        } catch {
        }
      }
    }
  }

  private resyncSockets(excludeDevice?: string): void {
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (!peer?.ready) continue;
      if (excludeDevice && peer.device === excludeDevice) continue;
      try {
        socket.close(1012, "checkpoint updated");
      } catch {
      }
    }
  }

  private noteLegacyRead(device: string): void {
    if (!this.relayEnabled()) {
      this.drainStaleQueue();
      return;
    }
    const now = Date.now();
    this.legacyReadAt = now;
    this.drainQueueForLegacy();
    if (now - this.legacySignaledAt < LEGACY_READ_SIGNAL_MS) return;
    this.legacySignaledAt = now;
    this.signalLegacyPeer(device);
  }

  private handleRelayFrame(
    ws: WebSocket,
    state: SocketState,
    type: typeof FRAME.relay | typeof FRAME.announce | typeof FRAME.syncReq | typeof FRAME.syncData,
    header: Record<string, unknown>,
    payload: Uint8Array
  ): void {
    if (!state.ready || !state.relay) {
      send(ws, FRAME.error, { code: "hello_first", message: "relay before a relay hello" });
      return;
    }
    if (!this.admitRelay(state.device, payload.byteLength)) return;
    if (type === FRAME.relay) {
      this.markRelayDirty();
      this.noteSharedActivity(state.orgId, state.chatId, state.isShared);
    }
    const { to, ...rest } = header;
    const forwarded = { ...rest, device: state.device };
    if (type === FRAME.syncReq || type === FRAME.syncData) {
      if (typeof to !== "string") return;
      let delivered = false;
      for (const peer of this.relaySockets(ws)) {
        if (peer.device === to) {
          send(peer.socket, type, forwarded, payload);
          delivered = true;
        }
      }
      if (!delivered && type === FRAME.syncReq && to === state.hostDevice) this.wakeIfAbsent(state, to);
      return;
    }
    for (const peer of this.relaySockets(ws)) send(peer.socket, type, forwarded, payload);
    if (type === FRAME.announce && this.legacyPeerCount() > 0) {
      send(ws, FRAME.legacyPeer, { device: "" });
    }
  }

  private admitRelay(device: string, bytes: number): boolean {
    const now = Date.now();
    let window = this.relayQuotas.get(device);
    if (!window || now - window.since > QUOTA_WINDOW_MS) {
      window = { since: now, pushes: 0, bytes: 0 };
      this.relayQuotas.set(device, window);
    }
    window.pushes += 1;
    window.bytes += bytes;
    return window.pushes <= RELAY_QUOTA_MAX_FRAMES && window.bytes <= RELAY_QUOTA_MAX_BYTES;
  }

  private async handleEnqueue(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>,
    payload: Uint8Array
  ): Promise<void> {
    const batchId = typeof header.batchId === "string" ? header.batchId : "";
    if (!state.ready || !state.relay || batchId === "" || batchId.length > 128) {
      this.recordPush(state.device, false);
      send(ws, FRAME.error, { code: "bad_push", message: "relay hello first / malformed enqueue", batchId });
      return;
    }
    if (!this.admitQuota(state.device, payload.byteLength)) {
      this.recordPush(state.device, false);
      send(ws, FRAME.error, { code: "quota", message: "per-device push quota exceeded", batchId });
      return;
    }
    const sql = this.ctx.storage.sql;
    const early =
      payload.byteLength > 0 &&
      payload.byteLength <= MAX_ROW_BYTES &&
      !((this.relayQueueReady || hasRelayQueue(sql)) && queueHolds(sql, batchId));
    if (early) {
      for (const peer of this.relaySockets(ws)) {
        send(peer.socket, FRAME.relay, { device: state.device, queued: true, batchId }, payload);
      }
    }
    this.relaySql();
    const host = state.hostDevice ?? "";
    const chat = state.chatId ?? "";
    const now = Date.now();
    const tx = this.ctx.storage.transactionSync(() => {
      const result = enqueueRow(sql, state.device, batchId, payload, now);
      if (!result.ok) return { result, wakeAt: undefined as number | undefined };
      const wakeUser = getMeta(sql, "owner") ?? state.userId;
      const wakeOrgId = state.orgId ?? this.readAclState()?.orgId ?? null;
      const wakeAt = host && host !== state.device ? queueChatWake(sql, chat, host, wakeUser, now, wakeOrgId) : undefined;
      return { result, wakeAt };
    });
    const outcome = tx.result;
    if (!outcome.ok) {
      this.recordPush(state.device, false);
      send(ws, FRAME.error, { code: outcome.error, message: `push rejected: ${outcome.error}`, batchId });
      return;
    }
    this.flushAt ??= now + BOOKKEEPING_FLUSH_MS;
    if (tx.wakeAt !== undefined) this.wakeNextAt = tx.wakeAt;
    const alarm = this.scheduleAlarm();
    if (alarm) await alarm;
    if (host && host !== state.device) this.ctx.waitUntil(this.flushWake());
    this.recordPush(state.device, true);
    if (!outcome.dup) {
      this.noteSharedActivity(state.orgId, state.chatId, state.isShared);
      if (!early) {
        for (const peer of this.relaySockets(ws)) {
          send(peer.socket, FRAME.relay, { device: state.device, queued: true, batchId }, payload);
        }
      }
      if (this.hasLegacySocket()) this.drainQueueForLegacy();
    }
    send(ws, FRAME.queued, { batchId, dup: outcome.dup });
  }

  private handleQueueReq(ws: WebSocket, state: SocketState): void {
    if (!state.ready || !state.relay) {
      send(ws, FRAME.error, { code: "hello_first", message: "queue before a relay hello" });
      return;
    }
    let count = 0;
    for (const row of queueRows(this.relaySql())) {
      send(ws, FRAME.relay, { device: row.device, queued: true, batchId: row.batchId }, row.bytes);
      count += 1;
    }
    send(ws, FRAME.queueDone, { count });
  }

  private hasLegacySocket(): boolean {
    return this.ctx.getWebSockets().some(socket => {
      const peer = socket.deserializeAttachment() as SocketState | null;
      return peer?.ready === true && !peer.relay;
    });
  }

  private async handleDelivered(state: SocketState, header: Record<string, unknown>): Promise<void> {
    if (!state.ready || !state.relay || !Array.isArray(header.batchIds)) return;
    const ids = header.batchIds
      .filter((id): id is string => typeof id === "string")
      .slice(0, MAX_DELIVERED_IDS);
    const ownerUserId = getMeta(this.ctx.storage.sql, "owner");
    const isOwner = !ownerUserId || ownerUserId === state.userId;
    if (!isOwner) {
      console.warn("chat relay: delivered from a non-owner peer", state.userId, state.device);
      return;
    }
    if (!state.orgId) {
      markDeliveredByOthers(this.relaySql(), state.device, ids);
      return;
    }
    const host = await this.chatHost(state);
    if (host === undefined) return;
    if (host === null) {
      markDeliveredByOthers(this.relaySql(), state.device, ids);
    } else if (host === state.device) {
      markDelivered(this.relaySql(), ids);
    } else {
      console.warn("chat relay: delivered from a device that doesn't host this chat", state.device);
    }
  }

  private async chatHost(state: SocketState): Promise<string | null | undefined> {
    const ownerUserId = getMeta(this.ctx.storage.sql, "owner") ?? state.userId;
    try {
      const room = this.env.REGISTRY_ROOMS.get(
        this.env.REGISTRY_ROOMS.idFromName(`reg1/${state.orgId}/${ownerUserId}`)
      );
      const reply = await room.fetch(`https://registry/chat-host?chat=${encodeURIComponent(state.chatId ?? "")}`, {
        headers: { [AUTH_USER_HEADER]: ownerUserId }
      });
      if (!reply.ok) return undefined;
      const { deviceId } = (await reply.json()) as { deviceId?: string | null };
      return deviceId ?? null;
    } catch (error) {
      console.warn("chat relay: registry unavailable", String(error));
      return undefined;
    }
  }

  private handleRowsReq(ws: WebSocket, state: SocketState, header: Record<string, unknown>): void {
    if (!state.ready) {
      send(ws, FRAME.error, { code: "hello_first", message: "rows before hello" });
      return;
    }
    const after = typeof header.after === "number" && header.after >= 0 ? header.after : 0;
    const exclude = header.excludeOwn === true ? state.device : undefined;
    const sql = this.ctx.storage.sql;
    for (const row of rowsAfter(sql, after, exclude)) {
      send(ws, FRAME.row, { seq: row.seq, device: row.device, batchId: row.batchId }, row.bytes);
    }
    send(ws, FRAME.rowsDone, { headSeq: headSeq(sql) });
  }

  private async handlePush(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>,
    payload: Uint8Array
  ): Promise<void> {
    const batchId = typeof header.batchId === "string" ? header.batchId : "";
    if (!state.ready || batchId === "" || batchId.length > 128) {
      this.recordPush(state.device, false);
      send(ws, FRAME.error, { code: "bad_push", message: "hello first / malformed push", batchId });
      return;
    }
    if (!this.admitQuota(state.device, payload.byteLength)) {
      this.recordPush(state.device, false);
      send(ws, FRAME.error, { code: "quota", message: "per-device push quota exceeded", batchId });
      return;
    }
    const outcome = await this.acceptRow(
      state.device,
      batchId,
      payload,
      state.userId,
      state.chatId ?? "",
      state.hostDevice ?? "",
      state.orgId ?? null
    );
    if (!outcome.ok) {
      this.recordPush(state.device, false);
      send(ws, FRAME.error, {
        code: outcome.error,
        message: `push rejected: ${outcome.error}`,
        batchId
      });
      return;
    }
    this.recordPush(state.device, true);
    if (!outcome.dup) {
      this.noteSharedActivity(state.orgId, state.chatId, state.isShared);
      for (const socket of this.ctx.getWebSockets()) {
        if (socket === ws) continue;
        const socketState = socket.deserializeAttachment() as SocketState | null;
        if (!socketState?.ready) continue;
        send(
          socket,
          FRAME.row,
          { seq: outcome.seq, device: state.device, batchId },
          payload
        );
      }
    }
    send(ws, FRAME.ack, { batchId, seq: outcome.seq, dup: outcome.dup });
  }

  private handlePresence(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>,
    payload: Uint8Array
  ): void {
    if (!state.ready || state.device === "") return;
    const now = Date.now();
    const at = typeof header.at === "number" && Number.isFinite(header.at) ? header.at : now;
    let parsedPayload: Record<string, unknown> | null = null;
    if (payload.byteLength > 0 && payload.byteLength <= 4096) {
      try {
        const parsed = JSON.parse(textDecoder.decode(payload)) as unknown;
        if (isPlainObject(parsed)) parsedPayload = parsed;
      } catch {
      }
    }
    let rawState: unknown = header.state;
    if (!isPresenceState(rawState) && parsedPayload) {
      rawState = parsedPayload.state;
    }
    const presenceState: PresenceState = isPresenceState(rawState) ? rawState : "viewing";
    const effectiveRole: ShareRole = state.role ?? "owner";

    this.presence.set(state.device, at);
    const memberKey = `${state.userId}:${state.device}`;
    const prev = this.presenceMembers.get(memberKey);

    const hasStructuredM4Fields =
      parsedPayload !== null &&
      (Object.prototype.hasOwnProperty.call(parsedPayload, "viewport") ||
        Object.prototype.hasOwnProperty.call(parsedPayload, "pointer") ||
        Object.prototype.hasOwnProperty.call(parsedPayload, "openDoor") ||
        Object.prototype.hasOwnProperty.call(parsedPayload, "typingDraft"));

    let nextViewport: PresenceViewport | undefined;
    let clearViewport = false;
    let nextPointer: PresencePointer | undefined;
    let clearPointer = false;
    let nextOpenDoor: boolean | undefined;
    let openDoorChanged = false;
    let nextTypingDraft: string | undefined;
    let clearTypingDraft = false;
    let typingDraftChanged = false;
    let viewportStaleOrInvalid = false;
    let pointerStaleOrInvalid = false;
    let openDoorInvalid = false;
    let typingDraftInvalid = false;
    const prevState = prev?.state ?? state.presenceState;

    if (presenceState === "left") {
      this.presenceMembers.delete(memberKey);
      this.presenceHighWater.delete(memberKey);
      this.presenceAnnounced.delete(ws);
      delete state.presenceState;
      delete state.presenceAt;
      delete state.presenceViewport;
      delete state.presenceOpenDoor;
    } else {
      const prevViewport = prev ? prev.viewport : state.presenceViewport;
      const hw = this.presenceHighWater.get(memberKey) ?? {
        viewportSeq: prevViewport?.seq ?? 0,
        pointerSeq: prev?.pointer?.seq ?? 0,
        pointerCleared: false
      };
      // Viewport: update if explicitly sent, clear on explicit null, preserve previous on pointer-only or legacy frames.
      if (parsedPayload && Object.prototype.hasOwnProperty.call(parsedPayload, "viewport")) {
        if (parsedPayload.viewport === null) {
          nextViewport = undefined;
          clearViewport = true;
        } else {
          const clean = sanitizePresenceViewport(parsedPayload.viewport, now);
          if (clean) {
            const nextSeq = clean.seq ?? 0;
            if (hw.viewportSeq > 0 && nextSeq > 0 && nextSeq < hw.viewportSeq) {
              nextViewport = prevViewport;
              viewportStaleOrInvalid = true;
            } else {
              nextViewport = clean;
              if (nextSeq > hw.viewportSeq) hw.viewportSeq = nextSeq;
            }
          } else {
            // Invalid / unsafe viewport payload is rejected rather than forwarding raw fields.
            nextViewport = prevViewport;
            viewportStaleOrInvalid = true;
          }
        }
      } else {
        nextViewport = prevViewport;
      }

      // Pointer: short-lived & strictly monotonic per sender device across expiry and explicit clear.
      const prevActivePointer = prev?.pointer && prev.pointer.expiresAt > now ? prev.pointer : undefined;
      if (parsedPayload && Object.prototype.hasOwnProperty.call(parsedPayload, "pointer")) {
        if (parsedPayload.pointer === null) {
          nextPointer = undefined;
          clearPointer = true;
          hw.pointerCleared = true;
        } else {
          const clean = sanitizePresencePointer(parsedPayload.pointer, now);
          if (clean) {
            if (clean.seq > 0 && hw.pointerSeq > 0 && clean.seq < hw.pointerSeq) {
              // Delayed older pointer cannot resurrect after clear/expiry or regress a newer pointer.
              nextPointer = prevActivePointer;
              pointerStaleOrInvalid = true;
            } else if (clean.seq > 0 && hw.pointerSeq > 0 && clean.seq === hw.pointerSeq) {
              // Duplicate pointer seq can never renew its original lifetime or resurrect a cleared/expired pointer.
              nextPointer =
                !hw.pointerCleared && prevActivePointer && prevActivePointer.seq === clean.seq
                  ? prevActivePointer
                  : undefined;
              pointerStaleOrInvalid = true;
            } else {
              nextPointer = clean;
              if (clean.seq > hw.pointerSeq) hw.pointerSeq = clean.seq;
              hw.pointerCleared = false;
            }
          } else {
            nextPointer = prevActivePointer;
            pointerStaleOrInvalid = true;
          }
        }
      } else {
        nextPointer = prevActivePointer;
      }
      const prevOpenDoor = prev ? prev.openDoor === true : state.presenceOpenDoor === true;
      if (parsedPayload && Object.prototype.hasOwnProperty.call(parsedPayload, "openDoor")) {
        if (typeof parsedPayload.openDoor !== "boolean") {
          openDoorInvalid = true;
          nextOpenDoor = prevOpenDoor ? true : undefined;
        } else {
          const wantDoor = parsedPayload.openDoor ? true : undefined;
          openDoorChanged = prevOpenDoor !== (wantDoor === true);
          nextOpenDoor = wantDoor;
        }
      } else {
        nextOpenDoor = prevOpenDoor ? true : undefined;
      }
      if (presenceState !== "typing") {
        nextTypingDraft = undefined;
        clearTypingDraft = prev?.typingDraft !== undefined;
        typingDraftChanged = clearTypingDraft;
      } else if (parsedPayload && Object.prototype.hasOwnProperty.call(parsedPayload, "typingDraft")) {
        if (parsedPayload.typingDraft === null || parsedPayload.typingDraft === false) {
          nextTypingDraft = undefined;
          clearTypingDraft = true;
          typingDraftChanged = prev?.typingDraft !== undefined;
        } else {
          const cleanDraft = sanitizeTypingDraft(parsedPayload.typingDraft);
          nextTypingDraft = cleanDraft;
          clearTypingDraft = cleanDraft === undefined;
          typingDraftChanged = prev?.typingDraft !== cleanDraft;
          if (cleanDraft === undefined && !typingDraftChanged) {
            typingDraftInvalid = true;
          }
        }
      } else {
        nextTypingDraft = prev?.typingDraft;
      }
      this.presenceHighWater.set(memberKey, hw);

      this.presenceMembers.set(memberKey, {
        userId: state.userId,
        deviceId: state.device,
        state: presenceState,
        role: effectiveRole,
        updatedAt: now,
        ...(nextViewport ? { viewport: nextViewport } : {}),
        ...(nextPointer ? { pointer: nextPointer } : {}),
        ...(nextOpenDoor ? { openDoor: true } : {}),
        ...(nextTypingDraft ? { typingDraft: nextTypingDraft } : {})
      });
      this.presenceAnnounced.add(ws);
      state.presenceState = presenceState;
      state.presenceAt = now;
      if (nextViewport) {
        state.presenceViewport = nextViewport;
      } else {
        delete state.presenceViewport;
      }
      if (nextOpenDoor) {
        state.presenceOpenDoor = true;
      } else {
        delete state.presenceOpenDoor;
      }
    }
    ws.serializeAttachment(state);
    this.sweepPresence();

    // If a structured M4 frame carried ONLY stale/invalid fields with no state change,
    // drop the broadcast instead of rebroadcasting stale or unsafe payloads.
    // Valid openDoor / typingDraft refresh heartbeats (no stale/invalid fields) are NOT dropped.
    const anyStaleOrInvalid =
      viewportStaleOrInvalid || pointerStaleOrInvalid || openDoorInvalid || typingDraftInvalid;
    if (
      presenceState !== "left" &&
      hasStructuredM4Fields &&
      anyStaleOrInvalid &&
      !clearViewport &&
      !clearPointer &&
      !openDoorChanged &&
      !typingDraftChanged &&
      (viewportStaleOrInvalid || !Object.prototype.hasOwnProperty.call(parsedPayload, "viewport")) &&
      (pointerStaleOrInvalid || !Object.prototype.hasOwnProperty.call(parsedPayload, "pointer")) &&
      prevState === presenceState
    ) {
      return;
    }

    const broadcastHeader = {
      userId: state.userId,
      device: state.device,
      state: presenceState,
      role: effectiveRole,
      at
    };
    // Structured M4 payloads are strictly re-encoded from allowlisted sanitized fields only.
    // Legacy non-M4 opaque payloads without viewport/pointer stay backwards-compatible.
    const broadcastPayload =
      presenceState === "left"
        ? new Uint8Array(0)
        : hasStructuredM4Fields
          ? encodePresencePayload(
              nextViewport,
              nextPointer,
              clearViewport,
              clearPointer,
              openDoorChanged ? nextOpenDoor === true : nextOpenDoor,
              nextTypingDraft,
              clearTypingDraft
            )
          : payload.byteLength > 0 && payload.byteLength <= 4096
            ? payload
            : encodePresencePayload(
                nextViewport,
                nextPointer,
                false,
                false,
                nextOpenDoor,
                nextTypingDraft,
                clearTypingDraft
              );
    for (const socket of this.ctx.getWebSockets()) {
      if (socket === ws) continue;
      const socketState = socket.deserializeAttachment() as SocketState | null;
      if (!socketState?.ready) continue;
      send(socket, FRAME.presence, broadcastHeader, broadcastPayload);
    }
  }

  private collectLivePresence(exclude?: WebSocket): PresenceMember[] {
    this.sweepPresence();
    const now = Date.now();
    const horizon = now - PRESENCE_TTL_MS;
    const excludeState = exclude?.deserializeAttachment() as SocketState | null | undefined;
    const excludeKey = excludeState?.device ? `${excludeState.userId}:${excludeState.device}` : undefined;
    const byKey = new Map<string, PresenceMember>();

    for (const [key, member] of this.presenceMembers) {
      if (member.updatedAt < horizon) continue;
      if (excludeKey && key === excludeKey) continue;
      const activePointer = member.pointer && member.pointer.expiresAt > now ? member.pointer : undefined;
      byKey.set(key, {
        userId: member.userId,
        deviceId: member.deviceId,
        state: member.state,
        role: member.role,
        updatedAt: member.updatedAt,
        ...(member.viewport ? { viewport: member.viewport } : {}),
        ...(activePointer ? { pointer: activePointer } : {}),
        ...(member.openDoor ? { openDoor: true } : {}),
        ...(member.state === "typing" && member.typingDraft ? { typingDraft: member.typingDraft } : {})
      });
    }

    for (const socket of this.ctx.getWebSockets()) {
      if (socket === exclude) continue;
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (!peer?.ready || !peer.device || !peer.presenceState || peer.presenceState === "left") {
        continue;
      }
      const at = peer.presenceAt;
      if (typeof at !== "number" || !Number.isFinite(at) || at < horizon) continue;
      const key = `${peer.userId}:${peer.device}`;
      const memExisting = this.presenceMembers.get(key);
      const useMem = memExisting !== undefined && memExisting.updatedAt >= at;
      const activePointer =
        memExisting?.pointer && memExisting.pointer.expiresAt > now ? memExisting.pointer : undefined;
      const openDoor = useMem ? memExisting.openDoor === true : peer.presenceOpenDoor === true;
      const typingDraft =
        peer.presenceState === "typing" && useMem ? memExisting.typingDraft : undefined;
      const member: PresenceMember = {
        userId: peer.userId,
        deviceId: peer.device,
        state: peer.presenceState,
        role: peer.role ?? "owner",
        updatedAt: at,
        ...(peer.presenceViewport ? { viewport: peer.presenceViewport } : {}),
        ...(activePointer ? { pointer: activePointer } : {}),
        ...(openDoor ? { openDoor: true } : {}),
        ...(typingDraft ? { typingDraft } : {})
      };
      const existing = byKey.get(key);
      if (!existing || member.updatedAt >= existing.updatedAt) {
        byKey.set(key, member);
      }
      if (!memExisting || member.updatedAt >= memExisting.updatedAt) {
        this.presenceMembers.set(key, member);
        this.presenceAnnounced.add(socket);
        if (!this.presence.has(peer.device)) {
          this.presence.set(peer.device, at);
        }
      }
    }

    return [...byKey.values()];
  }

  private sweepPresence(): void {
    const now = Date.now();
    const horizon = now - PRESENCE_TTL_MS;
    for (const [device, at] of this.presence) {
      if (at < horizon) this.presence.delete(device);
    }
    for (const [key, member] of this.presenceMembers) {
      if (member.updatedAt < horizon) {
        this.presenceMembers.delete(key);
        this.presenceHighWater.delete(key);
      } else if (member.pointer && member.pointer.expiresAt <= now) {
        this.presenceMembers.set(key, {
          userId: member.userId,
          deviceId: member.deviceId,
          state: member.state,
          role: member.role,
          updatedAt: member.updatedAt,
          ...(member.viewport ? { viewport: member.viewport } : {}),
          ...(member.openDoor ? { openDoor: true } : {}),
          ...(member.state === "typing" && member.typingDraft ? { typingDraft: member.typingDraft } : {})
        });
      }
    }
  }

  private effectiveFeatures(request: Request, orgId: string | undefined, userId: string): OrgFeatures {
    const targetOrgId = orgId ?? this.readAclState()?.orgId;
    const doFeatures = orgFeatures(this.env, { userId, orgId: targetOrgId });
    const headerFeatures = parseOrgFeaturesHeader(request.headers.get(ORG_FEATURES_HEADER));
    return headerFeatures ? intersectOrgFeatures(doFeatures, headerFeatures) : doFeatures;
  }

  private isDrivingEnabledForSocket(state: SocketState): boolean {
    if (state.wsFeatureDriving === false) return false;
    const targetOrgId = state.orgId ?? this.readAclState()?.orgId;
    return orgFeatures(this.env, { userId: state.userId, orgId: targetOrgId }).driving;
  }

  private isControlGrantLive(grant: ControlGrant | null | undefined, now = Date.now()): boolean {
    if (!grant || grant.status !== "approved") return false;
    if (grant.expiresAt !== null && grant.expiresAt <= now) return false;
    if (grant.maxTurns !== null && grant.usedTurns >= grant.maxTurns) return false;
    return true;
  }

  private isAccessReadOnly(access: CallerAccess): boolean {
    if (access.frozen) return true;
    if (access.role !== "viewer") return false;
    return !this.isControlGrantLive(access.activeControlGrant);
  }

  private effectiveOwnerDrivenReason(
    role: ShareRole | undefined,
    accessReason?: OwnerDrivenReason | null,
    preferAcl = false
  ): OwnerDrivenReason | null {
    if (role === "owner") return null;
    if (preferAcl) {
      const acl = this.readAclState();
      if (acl && !acl.deleted) {
        return acl.hostKind !== "org_cloud" && isOwnerDrivenReason(acl.ownerDrivenReason)
          ? acl.ownerDrivenReason
          : null;
      }
    }
    return isOwnerDrivenReason(accessReason) ? accessReason : null;
  }

  private isSocketReadOnly(state: SocketState | null | undefined): boolean {
    if (!state || state.frozen === true) return true;
    if (state.role === "owner") return false;
    if (state.role === "driver") return !state.driverAccessChecked;
    if (state.role === "viewer") {
      return !this.isControlGrantLive(state.activeControlGrant);
    }
    return true;
  }

  private readAclState(): CachedAclState | undefined {
    const raw = getMeta(this.ctx.storage.sql, ACL_STATE_META);
    if (!raw) return undefined;
    try {
      const parsed = JSON.parse(raw) as unknown;
      return isPlainObject(parsed) ? (parsed as unknown as CachedAclState) : undefined;
    } catch {
      return undefined;
    }
  }

  private effectiveFrozen(rawFrozen: boolean, archived: boolean | undefined, role: ShareRole): boolean {
    return rawFrozen || (Boolean(archived) && role !== "owner");
  }

  private cacheResolvedAcl(access: ResolvedChatAccess): void {
    const sql = this.ctx.storage.sql;
    this.ctx.storage.transactionSync(() => {
      if (!getMeta(sql, "owner")) setMeta(sql, "owner", access.ownerUserId);
      setMeta(
        sql,
        ACL_STATE_META,
        JSON.stringify({
          orgId: access.orgId,
          rootChatId: access.rootChatId,
          ownerUserId: access.ownerUserId,
          ...(access.hostDeviceId ? { hostDeviceId: access.hostDeviceId } : {}),
          hostKind: access.hostKind,
          orgRole: access.orgRole,
          frozen: access.frozen,
          archived: Boolean(access.archived),
          aclVersion: access.aclVersion,
          deleted: false,
          revokedUserIds: [],
          supportsControlGrants: Boolean(access.supportsControlGrants),
          ownerDrivenReason: access.ownerDrivenReason ?? null
        } satisfies CachedAclState)
      );
      sql.exec("DELETE FROM acl_members");
      for (const m of access.members) {
        sql.exec("INSERT INTO acl_members (user_id, role) VALUES (?, ?)", m.userId, m.role);
      }
    });
  }

  private async resolveCallerAccess(
    userId: string,
    requestOrgId: string | undefined,
    chatId: string,
    isWsUpgrade: boolean
  ): Promise<{ readonly denied: Response; readonly access?: undefined } | { readonly denied?: undefined; readonly access: CallerAccess }> {
    const sql = this.ctx.storage.sql;
    const owner = getMeta(sql, "owner");
    const aclState = this.readAclState();
    const persistedOrgId = aclState?.orgId || undefined;
    const hasBoundOrg = Boolean(persistedOrgId && (!aclState?.deleted || aclState.hostKind === "org_cloud"));
    if (hasBoundOrg && requestOrgId && requestOrgId !== persistedOrgId) {
      return { denied: json({ error: "forbidden" }, 403) };
    }
    const effectiveOrgId = (hasBoundOrg ? persistedOrgId : undefined) || requestOrgId || persistedOrgId || undefined;

    if (!owner) {
      if (effectiveOrgId && this.env.ORG_ROOMS && chatId) {
        const detail = await callOrgRoom(
          this.env,
          effectiveOrgId,
          (room) => room.resolveChatAccessDetail(chatId, userId),
          { safeToRetry: true }
        );
        if (detail.revoked) return { denied: json({ error: "membership_revoked" }, 403) };
        if (detail.access) {
          this.cacheResolvedAcl(detail.access);
          const archived = Boolean(detail.access.archived);
          return {
            access: {
              role: detail.access.role,
              frozen: this.effectiveFrozen(detail.access.frozen, archived, detail.access.role),
              archived,
              isShared: true,
              orgId: effectiveOrgId,
              ownerUserId: detail.access.ownerUserId,
              ...(detail.access.hostDeviceId ? { hostDeviceId: detail.access.hostDeviceId } : {}),
              supportsControlGrants: Boolean(detail.access.supportsControlGrants),
              ownerDrivenReason: detail.access.ownerDrivenReason ?? null,
              activeControlGrant: detail.access.activeControlGrant ?? null
            }
          };
        }
        if (detail.shareExists) {
          return { denied: json({ error: "forbidden" }, 403) };
        }
      }
      // A cloud reservation or another first connection can win during ACL lookup.
      const claimed = getMeta(sql, "owner");
      if (claimed && claimed !== userId) return { denied: json({ error: "forbidden" }, 403) };
      setMeta(sql, "owner", userId);
      return {
        access: {
          role: "owner",
          frozen: false,
          archived: false,
          isShared: false,
          orgId: effectiveOrgId,
          ownerUserId: userId
        }
      };
    }

    if (owner === userId) {
      if (isWsUpgrade && effectiveOrgId && this.env.ORG_ROOMS && chatId) {
        const detail = await callOrgRoom(
          this.env,
          effectiveOrgId,
          (room) => room.resolveChatAccessDetail(chatId, userId),
          { safeToRetry: true }
        );
        if (detail.revoked) return { denied: json({ error: "membership_revoked" }, 403) };
        if (detail.access) {
          this.cacheResolvedAcl(detail.access);
          const archived = Boolean(detail.access.archived);
          return {
            access: {
              role: detail.access.role,
              frozen: this.effectiveFrozen(detail.access.frozen, archived, detail.access.role),
              archived,
              isShared: true,
              orgId: effectiveOrgId,
              ownerUserId: detail.access.ownerUserId,
              ...(detail.access.hostDeviceId ? { hostDeviceId: detail.access.hostDeviceId } : {}),
              supportsControlGrants: Boolean(detail.access.supportsControlGrants),
              ownerDrivenReason: detail.access.ownerDrivenReason ?? null,
              activeControlGrant: detail.access.activeControlGrant ?? null
            }
          };
        }
        if (detail.shareExists) {
          return { denied: json({ error: "forbidden" }, 403) };
        }
        if (aclState && !aclState.deleted && effectiveOrgId === aclState.orgId) {
          setMeta(sql, ACL_STATE_META, JSON.stringify({ ...aclState, frozen: false, archived: false, deleted: true }));
          sql.exec("DELETE FROM acl_members");
        }
      } else if (aclState && !aclState.deleted) {
        if (aclState.revokedUserIds?.includes(userId)) {
          return { denied: json({ error: "membership_revoked" }, 403) };
        }
        const archived = Boolean(aclState.archived);
        return {
          access: {
            role: "owner",
            frozen: this.effectiveFrozen(aclState.frozen, archived, "owner"),
            archived,
            isShared: true,
            orgId: effectiveOrgId,
            ownerUserId: owner,
            ...(aclState.hostDeviceId ? { hostDeviceId: aclState.hostDeviceId } : {}),
            supportsControlGrants: Boolean(aclState.supportsControlGrants),
            ownerDrivenReason: aclState.ownerDrivenReason ?? null
          }
        };
      }
      return {
        access: {
          role: "owner",
          frozen: false,
          archived: false,
          ...(aclState?.deleteReason ? { deleteReason: aclState.deleteReason } : {}),
          isShared: false,
          orgId: effectiveOrgId,
          ownerUserId: owner
        }
      };
    }

    if (effectiveOrgId && this.env.ORG_ROOMS && chatId) {
      const detail = await callOrgRoom(
        this.env,
        effectiveOrgId,
        (room) => room.resolveChatAccessDetail(chatId, userId),
        { safeToRetry: true }
      );
      if (detail.revoked) {
        sql.exec("DELETE FROM acl_members WHERE user_id = ?", userId);
        return { denied: json({ error: "membership_revoked" }, 403) };
      }
      if (detail.access) {
        if (detail.access.ownerUserId !== owner) return { denied: json({ error: "forbidden" }, 403) };
        this.cacheResolvedAcl(detail.access);
        const archived = Boolean(detail.access.archived);
        return {
          access: {
            role: detail.access.role,
            frozen: this.effectiveFrozen(detail.access.frozen, archived, detail.access.role),
            archived,
            isShared: true,
            orgId: effectiveOrgId,
            ownerUserId: detail.access.ownerUserId,
            ...(detail.access.hostDeviceId ? { hostDeviceId: detail.access.hostDeviceId } : {}),
            supportsControlGrants: Boolean(detail.access.supportsControlGrants),
            ownerDrivenReason: detail.access.ownerDrivenReason ?? null,
            activeControlGrant: detail.access.activeControlGrant ?? null
          }
        };
      }
      sql.exec("DELETE FROM acl_members WHERE user_id = ?", userId);
      return { denied: json({ error: "forbidden" }, 403) };
    }

    if (!aclState || aclState.deleted) {
      return { denied: json({ error: "forbidden" }, 403) };
    }
    if (aclState.revokedUserIds?.includes(userId)) {
      return { denied: json({ error: "membership_revoked" }, 403) };
    }
    const memberRow = sql
      .exec("SELECT role FROM acl_members WHERE user_id = ?", userId)
      .toArray()[0] as { role: ShareMemberRole } | undefined;
    if (!memberRow && aclState.orgRole === "none") {
      return { denied: json({ error: "forbidden" }, 403) };
    }
    // Cached grants alone cannot establish local consent or cloud isolation.
    const archived = Boolean(aclState.archived);
    return {
      access: {
        role: "viewer",
        frozen: this.effectiveFrozen(aclState.frozen, archived, "viewer"),
        archived,
        isShared: true,
        orgId: effectiveOrgId,
        ownerUserId: owner,
        ...(aclState.hostDeviceId ? { hostDeviceId: aclState.hostDeviceId } : {}),
        ownerDrivenReason: aclState.ownerDrivenReason ?? null
      }
    };
  }

  private async handleAclSync(request: Request): Promise<Response> {
    let raw: unknown;
    try {
      raw = await request.json();
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const {
      orgId,
      chatId,
      rootChatId,
      ownerUserId,
      hostDeviceId,
      hostKind,
      orgRole,
      frozen,
      archived,
      aclVersion,
      deleted,
      deleteReason,
      members,
      revokedUserId,
      revokedUserIds,
      supportsControlGrants,
      ownerDrivenReason
    } = raw as unknown as Partial<AclSyncPayload>;
    if (
      typeof orgId !== "string" ||
      typeof chatId !== "string" ||
      typeof rootChatId !== "string" ||
      typeof ownerUserId !== "string" ||
      !isHostKind(hostKind) ||
      !isOrgShareRole(orgRole) ||
      typeof frozen !== "boolean" ||
      typeof aclVersion !== "number" ||
      !Number.isFinite(aclVersion) ||
      typeof deleted !== "boolean" ||
      !Array.isArray(members)
    ) {
      return json({ error: "invalid" }, 400);
    }
    const normalizedArchived = typeof archived === "boolean" ? archived : false;
    const normalizedDeleteReason =
      typeof deleteReason === "string" && deleteReason.trim().length > 0 ? deleteReason.trim() : undefined;

    const sql = this.ctx.storage.sql;
    const owner = getMeta(sql, "owner");
    if (owner && owner !== ownerUserId) {
      return json({ error: "forbidden" }, 403);
    }

    const existingAcl = this.readAclState();
    if (existingAcl && existingAcl.orgId === orgId && aclVersion < existingAcl.aclVersion && !revokedUserId) {
      return json({ ok: true, stale: true });
    }

    const validMembers: Array<{ userId: string; role: ShareMemberRole }> = [];
    for (const m of members) {
      if (isPlainObject(m) && typeof m.userId === "string" && isShareMemberRole(m.role)) {
        validMembers.push({ userId: m.userId, role: m.role });
      }
    }
    const revokedList = Array.isArray(revokedUserIds)
      ? revokedUserIds.filter((id): id is string => typeof id === "string")
      : [];
    if (typeof revokedUserId === "string" && !revokedList.includes(revokedUserId)) {
      revokedList.push(revokedUserId);
    }
    const normalizedOwnerDrivenReason: OwnerDrivenReason | null | undefined =
      ownerDrivenReason === undefined
        ? undefined
        : ownerDrivenReason === null
          ? null
          : isOwnerDrivenReason(ownerDrivenReason)
            ? ownerDrivenReason
            : undefined;

    this.ctx.storage.transactionSync(() => {
      if (!owner) setMeta(sql, "owner", ownerUserId);
      if (chatId && !getMeta(sql, "chatId")) setMeta(sql, "chatId", chatId);
      setMeta(
        sql,
        ACL_STATE_META,
        JSON.stringify({
          orgId,
          rootChatId,
          ownerUserId,
          ...(typeof hostDeviceId === "string" && hostDeviceId.length > 0
            ? { hostDeviceId }
            : existingAcl?.hostDeviceId
              ? { hostDeviceId: existingAcl.hostDeviceId }
              : {}),
          hostKind,
          orgRole,
          frozen,
          archived: normalizedArchived,
          aclVersion,
          deleted,
          ...(normalizedDeleteReason ? { deleteReason: normalizedDeleteReason } : {}),
          revokedUserIds: revokedList,
          ...(typeof supportsControlGrants === "boolean" ? { supportsControlGrants } : {}),
          ...(normalizedOwnerDrivenReason !== undefined ? { ownerDrivenReason: normalizedOwnerDrivenReason } : {})
        } satisfies CachedAclState)
      );
      sql.exec("DELETE FROM acl_members");
      if (!deleted) {
        for (const m of validMembers) {
          sql.exec("INSERT INTO acl_members (user_id, role) VALUES (?, ?)", m.userId, m.role);
        }
      }
    });

    const revokedSet = new Set(revokedList);
    const memberRoleMap = new Map(validMembers.map((m) => [m.userId, m.role]));
    const stats = logStats(sql);
    const frontier = this.blobs.get(FRONTIER_BLOB) ?? new Uint8Array(0);

    const removedPresence: Array<{ userId: string; deviceId: string; role: ShareRole }> = [];
    const roleUpdatedPresence: Array<{ ws: WebSocket; member: PresenceMember }> = [];
    const revokedSockets = new Set<WebSocket>();

    for (const ws of this.ctx.getWebSockets()) {
      const sock = ws.deserializeAttachment() as SocketState | null;
      if (!sock) continue;
      if (revokedSet.has(sock.userId)) {
        revokedSockets.add(ws);
        if (sock.device) {
          const key = `${sock.userId}:${sock.device}`;
          const prev = this.presenceMembers.get(key);
          const hadPresence = Boolean(prev || this.presenceAnnounced.has(ws) || (sock.presenceState && sock.presenceState !== "left"));
          this.presenceMembers.delete(key);
          this.presenceHighWater.delete(key);
          this.presenceAnnounced.delete(ws);
          delete sock.presenceState;
          delete sock.presenceAt;
          delete sock.presenceViewport;
          delete sock.presenceOpenDoor;
          try {
            ws.serializeAttachment(sock);
          } catch {
          }
          if (hadPresence) {
            removedPresence.push({
              userId: sock.userId,
              deviceId: sock.device,
              role: prev?.role ?? sock.role ?? "viewer"
            });
          }
        }
        try {
          ws.close(4403, "membership_revoked");
        } catch {
        }
        continue;
      }
      let nextRole: ShareRole | null = null;
      let nextFrozen = false;
      const nextShared = !deleted;
      if (deleted) {
        if (sock.userId === ownerUserId) {
          nextRole = "owner";
          nextFrozen = false;
        } else {
          nextRole = null;
        }
      } else {
        if (sock.userId === ownerUserId) {
          nextRole = "owner";
        } else {
          const mr = memberRoleMap.get(sock.userId);
          if (mr || orgRole !== "none") {
            nextRole = mr ?? (orgRole === "driver" ? "driver" : "viewer");
          }
        }
        if (nextRole !== null) {
          nextFrozen = this.effectiveFrozen(frozen, normalizedArchived, nextRole);
        }
      }
      if (nextRole === null) {
        revokedSockets.add(ws);
        if (sock.device) {
          const key = `${sock.userId}:${sock.device}`;
          const prev = this.presenceMembers.get(key);
          const hadPresence = Boolean(prev || this.presenceAnnounced.has(ws) || (sock.presenceState && sock.presenceState !== "left"));
          this.presenceMembers.delete(key);
          this.presenceHighWater.delete(key);
          this.presenceAnnounced.delete(ws);
          delete sock.presenceState;
          delete sock.presenceAt;
          delete sock.presenceViewport;
          delete sock.presenceOpenDoor;
          try {
            ws.serializeAttachment(sock);
          } catch {
          }
          if (hadPresence) {
            removedPresence.push({
              userId: sock.userId,
              deviceId: sock.device,
              role: prev?.role ?? sock.role ?? "viewer"
            });
          }
        }
        const closeReason = deleted && normalizedDeleteReason === "chat_deleted" ? "chat_deleted" : "access_revoked";
        try {
          ws.close(4403, closeReason);
        } catch {
        }
        continue;
      }
      const roleChanged = sock.role !== nextRole;
      const changed = roleChanged || Boolean(sock.frozen) !== nextFrozen;
      sock.role = nextRole;
      sock.frozen = nextFrozen;
      sock.archived = deleted ? false : normalizedArchived;
      sock.isShared = nextShared;
      if (orgId) sock.orgId = orgId;
      if (normalizedOwnerDrivenReason !== undefined) {
        if (normalizedOwnerDrivenReason && !deleted) {
          sock.ownerDrivenReason = normalizedOwnerDrivenReason;
        } else {
          delete sock.ownerDrivenReason;
        }
      } else if (deleted) {
        delete sock.ownerDrivenReason;
      }
      if (
        nextRole === "viewer" ||
        nextFrozen ||
        (nextRole !== "owner" && Boolean(sock.ownerDrivenReason))
      ) {
        delete sock.relay;
      }
      if (
        nextFrozen ||
        deleted ||
        supportsControlGrants === false ||
        Boolean(normalizedOwnerDrivenReason) ||
        nextRole !== "viewer" ||
        (roleChanged && nextRole === "viewer")
      ) {
        delete sock.activeControlGrant;
      }
      ws.serializeAttachment(sock);
      if (roleChanged && sock.ready && sock.device) {
        const key = `${sock.userId}:${sock.device}`;
        const prev = this.presenceMembers.get(key);
        if (prev) {
          const updated: PresenceMember = {
            ...prev,
            role: nextRole,
            updatedAt: Date.now()
          };
          this.presenceMembers.set(key, updated);
          roleUpdatedPresence.push({ ws, member: updated });
        }
      }
      if (sock.ready && changed) {
        send(
          ws,
          FRAME.state,
          {
            headSeq: stats.headSeq,
            seqFloor: stats.seqFloor,
            checkpointSeq: stats.checkpointSeq,
            checkpointSize: stats.checkpointSize,
            rowCount: stats.rowCount,
            rowBytes: stats.rowBytes,
            role: nextRole,
            frozen: nextFrozen
          },
          frontier
        );
      }
    }

    // Purge any cached presence entries for users who no longer have access (e.g. hibernated sockets).
    for (const [key, member] of this.presenceMembers) {
      const stillAllowed =
        !revokedSet.has(member.userId) &&
        (member.userId === ownerUserId || (!deleted && (memberRoleMap.has(member.userId) || orgRole !== "none")));
      if (!stillAllowed) {
        this.presenceMembers.delete(key);
        this.presenceHighWater.delete(key);
        removedPresence.push({
          userId: member.userId,
          deviceId: member.deviceId,
          role: member.role
        });
      }
    }

    if (removedPresence.length > 0 || roleUpdatedPresence.length > 0) {
      const now = Date.now();
      for (const socket of this.ctx.getWebSockets()) {
        if (revokedSockets.has(socket)) continue;
        const peer = socket.deserializeAttachment() as SocketState | null;
        if (!peer?.ready) continue;
        for (const gone of removedPresence) {
          send(socket, FRAME.presence, {
            userId: gone.userId,
            device: gone.deviceId,
            state: "left",
            role: gone.role,
            at: now
          });
        }
        for (const { ws: srcWs, member } of roleUpdatedPresence) {
          if (socket === srcWs) continue;
          const activePointer = member.pointer && member.pointer.expiresAt > now ? member.pointer : undefined;
          send(
            socket,
            FRAME.presence,
            {
              userId: member.userId,
              device: member.deviceId,
              state: member.state,
              role: member.role,
              at: member.updatedAt
            },
            encodePresencePayload(
              member.viewport,
              activePointer,
              false,
              false,
              member.openDoor,
              member.state === "typing" ? member.typingDraft : undefined
            )
          );
        }
      }
    }

    // Start catching up as soon as access is granted, including a live
    // Driver-to-Viewer downgrade where there will be no new socket hello.
    if (!deleted && !frozen && !normalizedArchived && this.relayEnabled() &&
        (orgRole === "viewer" || validMembers.some(m => m.role === "viewer"))) {
      this.signalLegacyPeer("");
    }
    return json({ ok: true });
  }

  private async handleTransferOwner(request: Request): Promise<Response> {
    let raw: unknown;
    try {
      raw = await request.json();
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const newOwnerUserId = typeof raw.newOwnerUserId === "string" ? raw.newOwnerUserId : "";
    const oldOwnerUserId = typeof raw.oldOwnerUserId === "string" ? raw.oldOwnerUserId : undefined;
    if (!newOwnerUserId) return json({ error: "invalid" }, 400);
    const sql = this.ctx.storage.sql;
    this.ctx.storage.transactionSync(() => {
      const currentOwner = getMeta(sql, "owner");
      if (!currentOwner || !oldOwnerUserId || currentOwner === oldOwnerUserId) {
        setMeta(sql, "owner", newOwnerUserId);
      }
      const existingAcl = this.readAclState();
      if (existingAcl && (!oldOwnerUserId || existingAcl.ownerUserId === oldOwnerUserId)) {
        setMeta(sql, ACL_STATE_META, JSON.stringify({ ...existingAcl, ownerUserId: newOwnerUserId }));
      }
    });
    let closed = 0;
    if (oldOwnerUserId) {
      for (const ws of this.ctx.getWebSockets()) {
        const sock = ws.deserializeAttachment() as SocketState | null;
        if (!sock || sock.userId !== oldOwnerUserId) continue;
        try {
          ws.close(4403, "membership_revoked");
          closed += 1;
        } catch {
        }
      }
    }
    return json({ ok: true, owner: newOwnerUserId, closed });
  }

  private commentsAfter(afterSeq: number): { comments: SessionComment[]; headSeq: number } {
    const sql = this.ctx.storage.sql;
    const rows = sql
      .exec(
        "SELECT * FROM comments WHERE COALESCE(NULLIF(rev_seq, 0), seq) > ? ORDER BY seq ASC",
        afterSeq
      )
      .toArray() as unknown as CommentRow[];
    const headRow = sql
      .exec("SELECT COALESCE(MAX(COALESCE(NULLIF(rev_seq, 0), seq)), 0) AS head FROM comments")
      .toArray()[0] as { head: number } | undefined;
    return {
      comments: rows.map(toSessionComment),
      headSeq: headRow?.head ?? 0
    };
  }

  private validateCommentCreateInput(raw: Record<string, unknown>):
    | {
        ok: true;
        body: string;
        replyToMessageId: string | null;
        mentions: string[];
        anchor: CommentAnchor | null;
        clientId?: string;
        requestReview?: boolean;
        reviewers?: string[];
      }
    | { ok: false; message: string } {
    const body = raw.body;
    if (typeof body !== "string" || body.trim().length === 0 || body.length > MAX_COMMENT_BYTES) {
      return { ok: false, message: "Comment body must be a non-empty string up to 16 KiB." };
    }
    const replyRaw = raw.replyToMessageId;
    let replyToMessageId: string | null = null;
    if (replyRaw !== undefined && replyRaw !== null) {
      if (typeof replyRaw !== "string" || !MESSAGE_ID_RE.test(replyRaw)) {
        return { ok: false, message: "Invalid replyToMessageId." };
      }
      replyToMessageId = replyRaw;
    }
    const anchorParsed = parseCommentAnchor(raw.anchor);
    if (!anchorParsed.ok) return anchorParsed;
    const anchor = anchorParsed.anchor;
    if (anchor?.kind === "message") {
      if (replyToMessageId === null) {
        replyToMessageId = anchor.messageId;
      } else if (replyToMessageId !== anchor.messageId) {
        return { ok: false, message: "replyToMessageId must match message anchor messageId." };
      }
    }
    const mentionsParsed = parseMentions(raw.mentions);
    if (!mentionsParsed.ok) return mentionsParsed;
    const clientId = typeof raw.clientId === "string" && raw.clientId.length <= 128 ? raw.clientId : undefined;
    const requestReview = raw.requestReview === true;
    let reviewers: string[] | undefined;
    if (raw.reviewers !== undefined) {
      const parsedReviewers = parseMentions(raw.reviewers);
      if (!parsedReviewers.ok) return parsedReviewers;
      reviewers = parsedReviewers.mentions;
    }
    return {
      ok: true,
      body,
      replyToMessageId,
      mentions: mentionsParsed.mentions,
      anchor,
      clientId,
      requestReview,
      reviewers
    };
  }

  private async createAndBroadcastComment(
    chatId: string,
    authorUserId: string,
    orgId: string | undefined,
    input: {
      body: string;
      replyToMessageId: string | null;
      mentions: string[];
      anchor: CommentAnchor | null;
      clientId?: string;
      requestReview?: boolean;
      reviewers?: string[];
    }
  ): Promise<SessionComment> {
    const sql = this.ctx.storage.sql;
    const id = `cmt_${crypto.randomUUID().replaceAll("-", "")}`;
    const now = Date.now();
    const mentionsJson = JSON.stringify(input.mentions);
    const anchorJson = input.anchor ? JSON.stringify(input.anchor) : null;
    const inserted = this.ctx.storage.transactionSync(() => {
      const revSeq = nextCommentRevSeq(sql);
      return sql
        .exec(
          `INSERT INTO comments (id, chat_id, author_user_id, body, reply_to_message_id, mentions_json, created_at, edited_at, deleted_at, rev_seq, anchor_json)
           VALUES (?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?) RETURNING *`,
          id,
          chatId,
          authorUserId,
          input.body,
          input.replyToMessageId,
          mentionsJson,
          now,
          revSeq,
          anchorJson
        )
        .toArray()[0] as unknown as CommentRow;
    });
    const comment = toSessionComment(inserted);

    this.broadcastCommentEvent("add", comment, input.clientId);
    this.noteSharedActivity(orgId, chatId);

    if (input.mentions.length > 0 && orgId && this.env.ORG_ROOMS) {
      try {
        await callOrgRoom(
          this.env,
          orgId,
          (room) =>
            room.recordMentionNotifications({
              chatId,
              commentId: comment.id,
              actorUserId: authorUserId,
              mentions: comment.mentions,
              bodyPreview: comment.body.slice(0, 200),
              replyToMessageId: comment.replyToMessageId
            }),
          { safeToRetry: false }
        );
      } catch (err) {
        console.warn("chat2 mention notification failed", String(err));
      }
    }
    if (input.requestReview && orgId && this.env.ORG_ROOMS) {
      const anchorLabel =
        comment.anchor?.kind === "code" || comment.anchor?.kind === "diff"
          ? `${comment.anchor.filePath}:L${comment.anchor.startLine}`
          : comment.anchor?.kind === "preview"
            ? comment.anchor.label ?? comment.anchor.selector ?? comment.anchor.url ?? "preview"
            : null;
      try {
        await callOrgRoom(
          this.env,
          orgId,
          (room) =>
            room.recordReviewRequestNotifications({
              chatId,
              commentId: comment.id,
              actorUserId: authorUserId,
              ...(input.reviewers !== undefined ? { reviewers: input.reviewers } : {}),
              bodyPreview: comment.body.slice(0, 200),
              replyToMessageId: comment.replyToMessageId,
              anchorKind: comment.anchor?.kind ?? null,
              anchorLabel
            }),
          { safeToRetry: false }
        );
      } catch (err) {
        console.warn("chat2 review request notification failed", String(err));
      }
    }
    return comment;
  }

  private broadcastCommentEvent(op: "add" | "edit" | "delete", comment: SessionComment, clientId?: string): void {
    const revSeq = comment.revSeq ?? comment.seq;
    const payload = textEncoder.encode(JSON.stringify({ op, comment }));
    const header: Record<string, unknown> = {
      op,
      seq: comment.seq,
      revSeq,
      id: comment.id,
      ...(clientId ? { clientId } : {})
    };
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (!peer?.ready) continue;
      send(socket, FRAME.commentEvent, header, payload);
    }
  }

  private handleGetCommentsHttp(url: URL): Response {
    const afterRaw = url.searchParams.get("afterSeq");
    let afterSeq = 0;
    if (afterRaw !== null) {
      if (!/^\d{1,15}$/.test(afterRaw)) return json({ error: "bad_after_seq" }, 400);
      afterSeq = Number(afterRaw);
    }
    return json(this.commentsAfter(afterSeq));
  }

  private async handlePostCommentHttp(
    request: Request,
    access: CallerAccess,
    chatId: string
  ): Promise<Response> {
    if (access.frozen) {
      return json({ error: "share_frozen", message: "Shared session is frozen." }, 403);
    }
    const rawText = await request.text();
    if (rawText.length > MAX_COMMENT_BYTES + 4096) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const parsed = this.validateCommentCreateInput(raw);
    if (!parsed.ok) return json({ error: "invalid", message: parsed.message }, 400);
    const comment = await this.createAndBroadcastComment(
      chatId,
      request.headers.get(AUTH_USER_HEADER)!,
      access.orgId,
      parsed
    );
    return json({ comment });
  }

  private async handleRequestCommentReviewHttp(
    request: Request,
    commentId: string,
    access: CallerAccess,
    chatId: string
  ): Promise<Response> {
    if (!COMMENT_ID_RE.test(commentId)) return json({ error: "not_found" }, 404);
    if (access.frozen) {
      return json({ error: "frozen", message: "Shared session is frozen." }, 403);
    }
    let reviewers: string[] | undefined;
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
      if (raw.reviewers !== undefined) {
        const parsed = parseMentions(raw.reviewers);
        if (!parsed.ok) return json({ error: "invalid", message: parsed.message }, 400);
        reviewers = parsed.mentions;
      }
    }
    const existing = this.ctx.storage.sql
      .exec("SELECT * FROM comments WHERE id = ? AND deleted_at IS NULL", commentId)
      .toArray()[0] as unknown as CommentRow | undefined;
    if (!existing) return json({ error: "not_found" }, 404);
    const comment = toSessionComment(existing);
    const actorUserId = request.headers.get(AUTH_USER_HEADER)!;
    const orgId = access.orgId ?? getMeta(this.ctx.storage.sql, "orgId") ?? undefined;
    let notified = 0;
    if (access.isShared && orgId && this.env.ORG_ROOMS) {
      const anchorLabel =
        comment.anchor?.kind === "code" || comment.anchor?.kind === "diff"
          ? `${comment.anchor.filePath}:L${comment.anchor.startLine}`
          : comment.anchor?.kind === "preview"
            ? comment.anchor.label ?? comment.anchor.selector ?? comment.anchor.url ?? "preview"
            : null;
      notified = await callOrgRoom(
        this.env,
        orgId,
        (room) =>
          room.recordReviewRequestNotifications({
            chatId,
            commentId: comment.id,
            actorUserId,
            ...(reviewers !== undefined ? { reviewers } : {}),
            bodyPreview: comment.body.slice(0, 200),
            replyToMessageId: comment.replyToMessageId,
            anchorKind: comment.anchor?.kind ?? null,
            anchorLabel
          }),
        { safeToRetry: false }
      );
    }
    return json({ ok: true, notified, comment });
  }

  private async handlePatchCommentHttp(
    request: Request,
    commentId: string,
    access: CallerAccess,
    driverFeatureBlocked: boolean
  ): Promise<Response> {
    if (!COMMENT_ID_RE.test(commentId)) return json({ error: "not_found" }, 404);
    const callerUserId = request.headers.get(AUTH_USER_HEADER)!;
    // Read and validate the entire request body before reading SQLite so concurrent
    // PATCH requests cannot interleave across `await request.text()` with stale rows.
    const rawText = await request.text();
    if (rawText.length > MAX_COMMENT_BYTES + 4096) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);

    const hasBodyEdit = raw.body !== undefined || raw.mentions !== undefined;
    const hasResolvedEdit = raw.resolved !== undefined;
    const hasReviewEdit = raw.review !== undefined;
    if (!hasBodyEdit && !hasResolvedEdit && !hasReviewEdit) {
      return json({ error: "invalid", message: "No mutable comment fields provided." }, 400);
    }

    let validatedBody: string | undefined;
    let validatedMentionsJson: string | undefined;
    if (hasBodyEdit) {
      if (access.frozen) {
        return json({ error: "share_frozen", message: "Shared session is frozen." }, 403);
      }
      const body = raw.body;
      if (typeof body !== "string" || body.trim().length === 0 || body.length > MAX_COMMENT_BYTES) {
        return json({ error: "invalid", message: "Comment body must be a non-empty string up to 16 KiB." }, 400);
      }
      validatedBody = body;
      if (raw.mentions !== undefined) {
        const parsed = parseMentions(raw.mentions);
        if (!parsed.ok) return json({ error: "invalid", message: parsed.message }, 400);
        validatedMentionsJson = JSON.stringify(parsed.mentions);
      }
    }

    let validatedResolved: boolean | undefined;
    if (hasResolvedEdit) {
      if (typeof raw.resolved !== "boolean") {
        return json({ error: "invalid", message: "resolved must be a boolean." }, 400);
      }
      if (access.frozen) {
        return json({ error: "session_frozen", message: "Session is frozen (read-only)." }, 403);
      }
      validatedResolved = raw.resolved;
    }

    let reqId: string | undefined;
    let resId: string | undefined;
    let expectedReqId: string | undefined;
    let prevReqId: string | null = null;
    let checkPrevReqId = false;
    if (hasReviewEdit) {
      if (driverFeatureBlocked) return featureDisabledResponse("driving");
      if (access.frozen) {
        return json({ error: "session_frozen", message: "Session is frozen (read-only)." }, 403);
      }
      if (access.role !== "owner" && access.role !== "driver") {
        return json({ error: "forbidden", message: "Only the owner or a driver can link reviewed runs." }, 403);
      }
      if (!isPlainObject(raw.review)) {
        return json({ error: "invalid", message: "review must be an object." }, 400);
      }
      const rawReqId = raw.review.requestMessageId;
      const rawResId = raw.review.resultMessageId;
      const rawExpectedReqId = raw.review.expectedRequestMessageId;
      const hasPrevReqId = Object.prototype.hasOwnProperty.call(raw.review, "previousRequestMessageId");
      const rawPrevReqId = raw.review.previousRequestMessageId;
      if (rawReqId === undefined && rawResId === undefined) {
        return json({ error: "invalid", message: "review requires requestMessageId or resultMessageId." }, 400);
      }
      if (rawReqId !== undefined) {
        if (typeof rawReqId !== "string" || !MESSAGE_ID_RE.test(rawReqId)) {
          return json({ error: "invalid", message: "Invalid review.requestMessageId." }, 400);
        }
        reqId = rawReqId;
      }
      if (rawResId !== undefined) {
        if (typeof rawResId !== "string" || !MESSAGE_ID_RE.test(rawResId)) {
          return json({ error: "invalid", message: "Invalid review.resultMessageId." }, 400);
        }
        resId = rawResId;
      }
      if (rawExpectedReqId !== undefined) {
        if (typeof rawExpectedReqId !== "string" || !MESSAGE_ID_RE.test(rawExpectedReqId)) {
          return json({ error: "invalid", message: "Invalid review.expectedRequestMessageId." }, 400);
        }
        expectedReqId = rawExpectedReqId;
      }
      if (hasPrevReqId) {
        if (rawPrevReqId === null || rawPrevReqId === "") {
          prevReqId = null;
        } else if (typeof rawPrevReqId === "string" && MESSAGE_ID_RE.test(rawPrevReqId)) {
          prevReqId = rawPrevReqId;
        } else {
          return json({ error: "invalid", message: "Invalid review.previousRequestMessageId." }, 400);
        }
        checkPrevReqId = true;
      }
    }

    const sql = this.ctx.storage.sql;
    type PatchOutcome =
      | { readonly kind: "error"; readonly status: number; readonly body: Record<string, unknown> }
      | { readonly kind: "unchanged"; readonly comment: SessionComment }
      | { readonly kind: "updated"; readonly comment: SessionComment };

    const outcome: PatchOutcome = this.ctx.storage.transactionSync(() => {
      const existing = sql
        .exec("SELECT * FROM comments WHERE id = ?", commentId)
        .toArray()[0] as unknown as CommentRow | undefined;
      if (!existing || existing.deleted_at !== null) {
        return { kind: "error", status: 404, body: { error: "not_found" } };
      }

      const now = Date.now();
      let nextBody = existing.body;
      let nextMentionsJson = existing.mentions_json;
      let nextEditedAt = existing.edited_at;
      let changed = false;

      if (hasBodyEdit) {
        if (existing.author_user_id !== callerUserId && access.role !== "owner") {
          return { kind: "error", status: 403, body: { error: "forbidden" } };
        }
        nextBody = validatedBody!;
        if (validatedMentionsJson !== undefined) {
          nextMentionsJson = validatedMentionsJson;
        }
        nextEditedAt = now;
        changed = true;
      }

      let nextResolvedAt = existing.resolved_at;
      let nextResolvedBy = existing.resolved_by_user_id;
      let nextReopenedAt = existing.reopened_at;
      let nextReopenedBy = existing.reopened_by_user_id;

      if (validatedResolved !== undefined) {
        const canResolve =
          access.role === "owner" ||
          access.role === "driver" ||
          existing.author_user_id === callerUserId;
        if (!canResolve) {
          return {
            kind: "error",
            status: 403,
            body: {
              error: "forbidden",
              message: "Only the owner, a driver, or the comment author can resolve or reopen."
            }
          };
        }
        if (validatedResolved) {
          if (existing.resolved_at === null) {
            nextResolvedAt = now;
            nextResolvedBy = callerUserId;
            changed = true;
          }
        } else if (existing.resolved_at !== null) {
          nextResolvedAt = null;
          nextResolvedBy = null;
          nextReopenedAt = now;
          nextReopenedBy = callerUserId;
          changed = true;
        }
      }

      let nextReviewReq = existing.reviewed_request_message_id;
      let nextReviewRes = existing.reviewed_result_message_id;
      let nextReviewBy = existing.reviewed_by_user_id;
      let nextReviewAt = existing.reviewed_at;

      if (hasReviewEdit) {
        if (reqId !== undefined) {
          if (nextReviewReq !== reqId) {
            if (checkPrevReqId) {
              if (nextReviewReq !== prevReqId) {
                return {
                  kind: "error",
                  status: 409,
                  body: { error: "stale_review_request", comment: toSessionComment(existing) }
                };
              }
            } else if (expectedReqId !== undefined) {
              // When recovering an initial link (`requestMessageId === expectedRequestMessageId`),
              // allow linking ONLY if the comment is still unlinked (null); never overwrite a newer request.
              const allowed =
                expectedReqId === reqId ? nextReviewReq === null : nextReviewReq === expectedReqId;
              if (!allowed) {
                return {
                  kind: "error",
                  status: 409,
                  body: { error: "stale_review_request", comment: toSessionComment(existing) }
                };
              }
            }
            nextReviewReq = reqId;
            // Starting a new review run invalidates any previous run's result unless
            // a matching resultMessageId is explicitly supplied alongside reqId.
            nextReviewRes = null;
            nextReviewBy = callerUserId;
            nextReviewAt = now;
            changed = true;
          }
        }
        if (resId !== undefined) {
          const requiredReq = expectedReqId ?? reqId;
          if (requiredReq !== undefined) {
            if (nextReviewReq !== requiredReq) {
              return {
                kind: "error",
                status: 409,
                body: { error: "stale_review_request", comment: toSessionComment(existing) }
              };
            }
          } else if (nextReviewReq === null) {
            return {
              kind: "error",
              status: 409,
              body: { error: "stale_review_request", comment: toSessionComment(existing) }
            };
          }
          if (nextReviewRes !== resId) {
            nextReviewRes = resId;
            if (!nextReviewBy) nextReviewBy = callerUserId;
            if (nextReviewAt === null) nextReviewAt = now;
            changed = true;
          }
        }
      }

      if (!changed) {
        return { kind: "unchanged", comment: toSessionComment(existing) };
      }

      const revSeq = nextCommentRevSeq(sql);
      const updated = sql
        .exec(
          `UPDATE comments
           SET body = ?, mentions_json = ?, edited_at = ?, rev_seq = ?,
               resolved_at = ?, resolved_by_user_id = ?,
               reopened_at = ?, reopened_by_user_id = ?,
               reviewed_request_message_id = ?, reviewed_result_message_id = ?,
               reviewed_by_user_id = ?, reviewed_at = ?
           WHERE id = ? RETURNING *`,
          nextBody,
          nextMentionsJson,
          nextEditedAt,
          revSeq,
          nextResolvedAt,
          nextResolvedBy,
          nextReopenedAt,
          nextReopenedBy,
          nextReviewReq,
          nextReviewRes,
          nextReviewBy,
          nextReviewAt,
          commentId
        )
        .toArray()[0] as unknown as CommentRow;
      return { kind: "updated", comment: toSessionComment(updated) };
    });

    if (outcome.kind === "error") {
      return json(outcome.body, outcome.status);
    }
    if (outcome.kind === "updated") {
      this.broadcastCommentEvent("edit", outcome.comment);
    }
    return json({ comment: outcome.comment });
  }

  private handleDeleteCommentHttp(
    request: Request,
    commentId: string,
    access: CallerAccess
  ): Response {
    if (!COMMENT_ID_RE.test(commentId)) return json({ error: "not_found" }, 404);
    if (access.frozen) {
      return json({ error: "share_frozen", message: "Shared session is frozen." }, 403);
    }
    const sql = this.ctx.storage.sql;
    const existing = sql
      .exec("SELECT * FROM comments WHERE id = ?", commentId)
      .toArray()[0] as unknown as CommentRow | undefined;
    if (!existing) return json({ error: "not_found" }, 404);
    const callerUserId = request.headers.get(AUTH_USER_HEADER)!;
    if (existing.author_user_id !== callerUserId && access.role !== "owner") {
      return json({ error: "forbidden" }, 403);
    }
    if (existing.deleted_at !== null) {
      return json({ comment: toSessionComment(existing) });
    }
    const now = Date.now();
    const updated = this.ctx.storage.transactionSync(() => {
      const revSeq = nextCommentRevSeq(sql);
      return sql
        .exec(
          "UPDATE comments SET body = '', anchor_json = NULL, deleted_at = ?, rev_seq = ? WHERE id = ? RETURNING *",
          now,
          revSeq,
          commentId
        )
        .toArray()[0] as unknown as CommentRow;
    });
    const comment = toSessionComment(updated);
    this.broadcastCommentEvent("delete", comment);
    return json({ comment });
  }

  private async handleCommentPostWs(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>,
    payload: Uint8Array
  ): Promise<void> {
    if (!state.ready) {
      send(ws, FRAME.error, { code: "hello_first", message: "commentPost before hello" });
      return;
    }
    if (state.frozen) {
      send(ws, FRAME.error, { code: "session_frozen", message: "Session is frozen (read-only)." });
      return;
    }
    if (payload.byteLength > MAX_COMMENT_BYTES + 4096) {
      send(ws, FRAME.error, { code: "bad_comment", message: "comment too large" });
      return;
    }
    let bodyObj: Record<string, unknown> = {};
    if (payload.byteLength > 0) {
      const decoded = textDecoder.decode(payload);
      try {
        const parsed = JSON.parse(decoded) as unknown;
        if (isPlainObject(parsed)) bodyObj = parsed;
        else if (typeof header.body !== "string") bodyObj = { body: decoded };
      } catch {
        if (typeof header.body !== "string") bodyObj = { body: decoded };
      }
    }
    const merged = { ...bodyObj, ...header };
    const validated = this.validateCommentCreateInput(merged);
    if (!validated.ok) {
      send(ws, FRAME.error, { code: "bad_comment", message: validated.message });
      return;
    }
    const chatId = state.chatId || getMeta(this.ctx.storage.sql, "chatId") || "";
    const orgId = state.orgId ?? this.readAclState()?.orgId;
    await this.createAndBroadcastComment(chatId, state.userId, orgId, validated);
  }

  private handleCommentsSyncWs(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>
  ): void {
    if (!state.ready) {
      send(ws, FRAME.error, { code: "hello_first", message: "commentsSync before hello" });
      return;
    }
    const afterRaw = header.afterSeq ?? header.after ?? 0;
    const afterSeq =
      typeof afterRaw === "number" && Number.isInteger(afterRaw) && afterRaw >= 0 ? afterRaw : 0;
    const result = this.commentsAfter(afterSeq);
    send(
      ws,
      FRAME.commentsSync,
      { headSeq: result.headSeq, afterSeq, count: result.comments.length },
      textEncoder.encode(JSON.stringify(result))
    );
  }

  private reactionsAfter(afterSeq: number): { reactions: MessageReaction[]; headSeq: number } {
    const sql = this.ctx.storage.sql;
    const rows = sql
      .exec(
        "SELECT * FROM message_reactions WHERE COALESCE(NULLIF(rev_seq, 0), seq) > ? ORDER BY seq ASC",
        afterSeq
      )
      .toArray() as unknown as ReactionRow[];
    const headRow = sql
      .exec("SELECT COALESCE(MAX(COALESCE(NULLIF(rev_seq, 0), seq)), 0) AS head FROM message_reactions")
      .toArray()[0] as { head: number } | undefined;
    return {
      reactions: rows.map(toMessageReaction),
      headSeq: headRow?.head ?? 0
    };
  }

  private broadcastReactionEvent(op: "add" | "remove", reaction: MessageReaction): void {
    const payload = textEncoder.encode(JSON.stringify({ op, reaction }));
    const header: Record<string, unknown> = {
      op,
      seq: reaction.seq,
      revSeq: reaction.revSeq,
      messageId: reaction.messageId,
      userId: reaction.userId,
      emoji: reaction.emoji
    };
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (!peer?.ready) continue;
      send(socket, FRAME.reactionEvent, header, payload);
    }
  }

  private handleGetReactionsHttp(url: URL): Response {
    const afterRaw = url.searchParams.get("afterSeq");
    let afterSeq = 0;
    if (afterRaw !== null) {
      if (!/^\d{1,15}$/.test(afterRaw)) return json({ error: "bad_after_seq" }, 400);
      afterSeq = Number(afterRaw);
    }
    return json(this.reactionsAfter(afterSeq));
  }

  private async handleMutateReactionHttp(
    request: Request,
    access: CallerAccess,
    chatId: string,
    defaultAction: "add" | "remove"
  ): Promise<Response> {
    if (access.frozen) {
      return json({ error: "session_frozen", message: "Session is frozen (read-only)." }, 403);
    }
    const url = new URL(request.url);
    let raw: Record<string, unknown> = {};
    const rawText = await request.text();
    if (rawText.length > 4096) return json({ error: "too_large" }, 413);
    if (rawText.trim().length > 0) {
      let parsed: unknown;
      try {
        parsed = JSON.parse(rawText);
      } catch {
        return json({ error: "invalid" }, 400);
      }
      if (!isPlainObject(parsed)) return json({ error: "invalid" }, 400);
      raw = parsed;
    } else if (defaultAction === "remove") {
      raw = {
        messageId: url.searchParams.get("messageId") ?? undefined,
        emoji: url.searchParams.get("emoji") ?? undefined
      };
    }

    const parsedInput = parseReactionInput(raw, defaultAction);
    if (!parsedInput.ok) return json({ error: "invalid", message: parsedInput.message }, 400);

    const callerUserId = request.headers.get(AUTH_USER_HEADER)!;
    const sql = this.ctx.storage.sql;
    const resolvedChatId = chatId || getMeta(sql, "chatId") || "";
    const now = Date.now();

    if (parsedInput.action === "add") {
      const outcome = this.ctx.storage.transactionSync(() => {
        const existing = sql
          .exec(
            "SELECT * FROM message_reactions WHERE message_id = ? AND user_id = ? AND emoji = ?",
            parsedInput.messageId,
            callerUserId,
            parsedInput.emoji
          )
          .toArray()[0] as unknown as ReactionRow | undefined;
        if (existing) {
          if (existing.removed_at === null) {
            return { reaction: toMessageReaction(existing), changed: false };
          }
          const revSeq = nextReactionRevSeq(sql);
          const updated = sql
            .exec(
              `UPDATE message_reactions
               SET removed_at = NULL, created_at = ?, rev_seq = ?
               WHERE seq = ? RETURNING *`,
              now,
              revSeq,
              existing.seq
            )
            .toArray()[0] as unknown as ReactionRow;
          return { reaction: toMessageReaction(updated), changed: true };
        }
        const revSeq = nextReactionRevSeq(sql);
        const inserted = sql
          .exec(
            `INSERT INTO message_reactions (rev_seq, chat_id, message_id, user_id, emoji, created_at, removed_at)
             VALUES (?, ?, ?, ?, ?, ?, NULL) RETURNING *`,
            revSeq,
            resolvedChatId,
            parsedInput.messageId,
            callerUserId,
            parsedInput.emoji,
            now
          )
          .toArray()[0] as unknown as ReactionRow;
        return { reaction: toMessageReaction(inserted), changed: true };
      });
      if (outcome.changed) {
        this.broadcastReactionEvent("add", outcome.reaction);
      }
      return json({ ok: true, reaction: outcome.reaction, changed: outcome.changed });
    }

    const outcome = this.ctx.storage.transactionSync(() => {
      const existing = sql
        .exec(
          "SELECT * FROM message_reactions WHERE message_id = ? AND user_id = ? AND emoji = ?",
          parsedInput.messageId,
          callerUserId,
          parsedInput.emoji
        )
        .toArray()[0] as unknown as ReactionRow | undefined;
      if (!existing) {
        return { reaction: null as MessageReaction | null, changed: false };
      }
      if (existing.removed_at !== null) {
        return { reaction: toMessageReaction(existing), changed: false };
      }
      const revSeq = nextReactionRevSeq(sql);
      const updated = sql
        .exec(
          `UPDATE message_reactions
           SET removed_at = ?, rev_seq = ?
           WHERE seq = ? RETURNING *`,
          now,
          revSeq,
          existing.seq
        )
        .toArray()[0] as unknown as ReactionRow;
      return { reaction: toMessageReaction(updated), changed: true };
    });
    if (outcome.changed && outcome.reaction) {
      this.broadcastReactionEvent("remove", outcome.reaction);
    }
    return json({ ok: true, reaction: outcome.reaction, changed: outcome.changed });
  }

  private handleReactionsSyncWs(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>
  ): void {
    if (!state.ready) {
      send(ws, FRAME.error, { code: "hello_first", message: "reactionsSync before hello" });
      return;
    }
    const afterRaw = header.afterSeq ?? header.after ?? 0;
    const afterSeq =
      typeof afterRaw === "number" && Number.isInteger(afterRaw) && afterRaw >= 0 ? afterRaw : 0;
    const result = this.reactionsAfter(afterSeq);
    send(
      ws,
      FRAME.reactionsSync,
      { headSeq: result.headSeq, afterSeq, count: result.reactions.length },
      textEncoder.encode(JSON.stringify(result))
    );
  }

  private proposalsAfter(afterSeq: number): {
    proposals: SessionProposal[];
    headSeq: number;
    currentRoomHeadSeq: number;
  } {
    const sql = this.ctx.storage.sql;
    const rows = sql
      .exec(
        "SELECT * FROM proposals WHERE COALESCE(NULLIF(rev_seq, 0), seq) > ? ORDER BY seq ASC",
        afterSeq
      )
      .toArray() as unknown as ProposalRow[];
    const headRow = sql
      .exec("SELECT COALESCE(MAX(COALESCE(NULLIF(rev_seq, 0), seq)), 0) AS head FROM proposals")
      .toArray()[0] as { head: number } | undefined;
    return {
      proposals: rows.map(toSessionProposal),
      headSeq: headRow?.head ?? 0,
      currentRoomHeadSeq: headSeq(sql)
    };
  }

  private broadcastProposalEvent(
    op: "created" | "updated",
    proposal: SessionProposal,
    currentRoomHeadSeq: number
  ): void {
    const payload = textEncoder.encode(JSON.stringify({ op, proposal, currentRoomHeadSeq }));
    const header: Record<string, unknown> = {
      op,
      seq: proposal.seq,
      revSeq: proposal.revSeq,
      id: proposal.id,
      status: proposal.status,
      currentRoomHeadSeq
    };
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (!peer?.ready) continue;
      send(socket, FRAME.proposalEvent, header, payload);
    }
  }

  private handleProposalsSyncWs(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>
  ): void {
    if (!state.ready) {
      send(ws, FRAME.error, { code: "hello_first", message: "proposalsSync before hello" });
      return;
    }
    const afterRaw = header.afterSeq ?? header.after ?? 0;
    const afterSeq =
      typeof afterRaw === "number" && Number.isInteger(afterRaw) && afterRaw >= 0 ? afterRaw : 0;
    const result = this.proposalsAfter(afterSeq);
    send(
      ws,
      FRAME.proposalsSync,
      {
        headSeq: result.headSeq,
        currentRoomHeadSeq: result.currentRoomHeadSeq,
        afterSeq,
        count: result.proposals.length
      },
      textEncoder.encode(JSON.stringify(result))
    );
  }

  private handleGetProposalsHttp(url: URL, access: CallerAccess): Response {
    const afterRaw = url.searchParams.get("afterSeq");
    let afterSeq = 0;
    if (afterRaw !== null) {
      if (!/^\d{1,15}$/.test(afterRaw)) return json({ error: "bad_after_seq" }, 400);
      afterSeq = Number(afterRaw);
    }
    const result = this.proposalsAfter(afterSeq);
    return json({
      ...result,
      role: access.role,
      frozen: access.frozen
    });
  }

  private async handlePostProposalHttp(
    request: Request,
    access: CallerAccess,
    chatId: string
  ): Promise<Response> {
    if (access.frozen) {
      return json({ error: "frozen", message: "Shared session is frozen (read-only)." }, 409);
    }
    const rawText = await request.text();
    if (rawText.length > MAX_PROPOSAL_BODY_BYTES) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid", message: "Malformed JSON payload." }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid", message: "Expected JSON object." }, 400);
    const parsed = parseProposalCreateInput(raw);
    if (!parsed.ok) {
      return json({ error: "invalid_proposal", message: parsed.message }, 400);
    }

    const callerUserId = request.headers.get(AUTH_USER_HEADER)!;
    const sql = this.ctx.storage.sql;
    const resolvedChatId = chatId || getMeta(sql, "chatId") || "";
    const now = Date.now();
    const roomHead = headSeq(sql);

    type CreateOutcome =
      | { ok: true; proposal: SessionProposal; duplicate: boolean }
      | { ok: false; status: number; body: Record<string, unknown> };

    const outcome: CreateOutcome = this.ctx.storage.transactionSync(() => {
      if (parsed.clientRequestId) {
        const byReq = sql
          .exec(
            "SELECT * FROM proposals WHERE author_user_id = ? AND client_request_id = ?",
            callerUserId,
            parsed.clientRequestId
          )
          .toArray()[0] as unknown as ProposalRow | undefined;
        if (byReq) {
          const existing = toSessionProposal(byReq);
          if (proposalCreateMatchesExisting(existing, parsed)) {
            return { ok: true as const, proposal: existing, duplicate: true as const };
          }
          return {
            ok: false as const,
            status: 409,
            body: {
              error: "proposal_request_conflict",
              message: "A different proposal was already posted with this request ID.",
              proposal: existing,
              currentRoomHeadSeq: roomHead
            }
          };
        }
      }
      if (parsed.id) {
        const byId = sql
          .exec("SELECT * FROM proposals WHERE id = ?", parsed.id)
          .toArray()[0] as unknown as ProposalRow | undefined;
        if (byId) {
          if (byId.author_user_id === callerUserId) {
            const existing = toSessionProposal(byId);
            if (proposalCreateMatchesExisting(existing, parsed)) {
              return { ok: true as const, proposal: existing, duplicate: true as const };
            }
            return {
              ok: false as const,
              status: 409,
              body: {
                error: "proposal_request_conflict",
                message: "A different proposal already exists with this ID.",
                proposal: existing,
                currentRoomHeadSeq: roomHead
              }
            };
          }
          return {
            ok: false as const,
            status: 409,
            body: { error: "conflict", message: "Proposal ID already belongs to another participant." }
          };
        }
      }
      const id = parsed.id ?? `prop_${crypto.randomUUID().replaceAll("-", "").slice(0, 16)}`;
      const revSeq = nextProposalRevSeq(sql);
      const inserted = sql
        .exec(
          `INSERT INTO proposals (
            rev_seq, id, client_request_id, chat_id, author_user_id,
            title, rationale, test_evidence, base_message_id, base_head_seq, base_branch,
            changes_json, status, created_at, updated_at
          ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'open', ?, ?)
          RETURNING *`,
          revSeq,
          id,
          parsed.clientRequestId,
          resolvedChatId,
          callerUserId,
          parsed.title,
          parsed.rationale,
          parsed.testEvidence,
          parsed.baseMessageId,
          parsed.baseHeadSeq,
          parsed.baseBranch,
          JSON.stringify(parsed.changes),
          now,
          now
        )
        .toArray()[0] as unknown as ProposalRow;
      return { ok: true as const, proposal: toSessionProposal(inserted), duplicate: false as const };
    });

    if (!outcome.ok) {
      return json(outcome.body, outcome.status);
    }

    if (!outcome.duplicate) {
      this.broadcastProposalEvent("created", outcome.proposal, roomHead);
      const orgId = access.orgId ?? getMeta(sql, "orgId") ?? undefined;
      if (access.isShared && orgId && this.env.ORG_ROOMS && resolvedChatId) {
        await callOrgRoom(
          this.env,
          orgId,
          (room) =>
            room.recordReviewRequestNotifications({
              chatId: resolvedChatId,
              commentId: outcome.proposal.id,
              proposalId: outcome.proposal.id,
              proposalTitle: outcome.proposal.title,
              actorUserId: callerUserId,
              bodyPreview: `${outcome.proposal.title}: ${outcome.proposal.rationale}`.slice(0, 200),
              replyToMessageId: outcome.proposal.baseMessageId,
              anchorKind: "proposal",
              anchorLabel: outcome.proposal.title
            }),
          { safeToRetry: false }
        ).catch(() => 0);
      }
    }

    return json(
      { proposal: outcome.proposal, duplicate: outcome.duplicate, currentRoomHeadSeq: roomHead },
      outcome.duplicate ? 200 : 201
    );
  }

  private async handlePatchProposalHttp(
    request: Request,
    proposalId: string,
    access: CallerAccess,
    driverFeatureBlocked: boolean
  ): Promise<Response> {
    if (!PROPOSAL_ID_RE.test(proposalId)) return json({ error: "not_found" }, 404);
    if (access.frozen) {
      return json({ error: "frozen", message: "Shared session is frozen (read-only)." }, 409);
    }
    const rawText = await request.text();
    if (rawText.length > 16 * 1024) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);

    const action = raw.action;
    if (action !== "accept" && action !== "decline" && action !== "reopen" && action !== "link_apply") {
      return json({ error: "invalid", message: "Unsupported proposal action." }, 400);
    }

    let expectedRevSeq: number | null = null;
    if (raw.expectedRevSeq !== undefined && raw.expectedRevSeq !== null) {
      if (
        typeof raw.expectedRevSeq !== "number" ||
        !Number.isSafeInteger(raw.expectedRevSeq) ||
        raw.expectedRevSeq < 0
      ) {
        return json({ error: "invalid", message: "expectedRevSeq must be a non-negative integer." }, 400);
      }
      expectedRevSeq = raw.expectedRevSeq;
    }

    const acknowledgeStale = raw.acknowledgeStale === true;
    let acknowledgedRoomHeadSeq: number | null = null;
    if (raw.acknowledgedRoomHeadSeq !== undefined && raw.acknowledgedRoomHeadSeq !== null) {
      if (
        typeof raw.acknowledgedRoomHeadSeq !== "number" ||
        !Number.isSafeInteger(raw.acknowledgedRoomHeadSeq) ||
        raw.acknowledgedRoomHeadSeq < 0
      ) {
        return json({ error: "invalid", message: "acknowledgedRoomHeadSeq must be a non-negative integer." }, 400);
      }
      acknowledgedRoomHeadSeq = raw.acknowledgedRoomHeadSeq;
    }
    let acknowledgedConflictFiles: ReadonlySet<string> | null = null;
    if (raw.acknowledgedConflictFiles !== undefined && raw.acknowledgedConflictFiles !== null) {
      if (!Array.isArray(raw.acknowledgedConflictFiles) || raw.acknowledgedConflictFiles.length > 100) {
        return json({ error: "invalid", message: "Invalid acknowledgedConflictFiles." }, 400);
      }
      const files = new Set<string>();
      for (const f of raw.acknowledgedConflictFiles) {
        if (typeof f !== "string" || f.length > 512) {
          return json({ error: "invalid", message: "Invalid acknowledgedConflictFiles entry." }, 400);
        }
        files.add(f);
      }
      acknowledgedConflictFiles = files;
    }
    let acknowledgedConflictProposalIds: ReadonlySet<string> | null = null;
    if (raw.acknowledgedConflictProposalIds !== undefined && raw.acknowledgedConflictProposalIds !== null) {
      if (!Array.isArray(raw.acknowledgedConflictProposalIds) || raw.acknowledgedConflictProposalIds.length > 100) {
        return json({ error: "invalid", message: "Invalid acknowledgedConflictProposalIds." }, 400);
      }
      const pids = new Set<string>();
      for (const pid of raw.acknowledgedConflictProposalIds) {
        if (typeof pid !== "string" || !PROPOSAL_ID_RE.test(pid)) {
          return json({ error: "invalid", message: "Invalid acknowledgedConflictProposalIds entry." }, 400);
        }
        pids.add(pid);
      }
      acknowledgedConflictProposalIds = pids;
    }
    const noteRes = parseOptionalMultilineText(raw.decisionNote, "decisionNote", MAX_PROPOSAL_DECISION_NOTE_CHARS);
    if (!noteRes.ok) return json({ error: "invalid", message: noteRes.message }, 400);

    let appliedRequestMessageId: string | null = null;
    let appliedResultMessageId: string | null = null;
    if (action === "link_apply") {
      if (typeof raw.appliedRequestMessageId !== "string" || !MESSAGE_ID_RE.test(raw.appliedRequestMessageId)) {
        return json({ error: "invalid", message: "appliedRequestMessageId is required for link_apply." }, 400);
      }
      appliedRequestMessageId = raw.appliedRequestMessageId;
      if (raw.appliedResultMessageId !== undefined && raw.appliedResultMessageId !== null) {
        if (typeof raw.appliedResultMessageId !== "string" || !MESSAGE_ID_RE.test(raw.appliedResultMessageId)) {
          return json({ error: "invalid", message: "Invalid appliedResultMessageId." }, 400);
        }
        appliedResultMessageId = raw.appliedResultMessageId;
      }
    }

    const callerUserId = request.headers.get(AUTH_USER_HEADER)!;
    const canReview = access.role === "owner" || access.role === "driver";
    if ((action === "accept" || action === "reopen" || action === "link_apply") && !canReview) {
      return json(
        { error: "forbidden", message: "Only the session owner or an invited Driver can decide or apply proposals." },
        403
      );
    }
    if (action === "link_apply" && driverFeatureBlocked) {
      return featureDisabledResponse("driving");
    }

    const sql = this.ctx.storage.sql;
    const now = Date.now();
    const roomHead = headSeq(sql);

    type PatchOutcome =
      | { ok: true; proposal: SessionProposal; changed: boolean; idempotent: boolean }
      | { ok: false; status: number; body: Record<string, unknown> };

    const outcome: PatchOutcome = this.ctx.storage.transactionSync(() => {
      const existingRow = sql
        .exec("SELECT * FROM proposals WHERE id = ?", proposalId)
        .toArray()[0] as unknown as ProposalRow | undefined;
      if (!existingRow) {
        return { ok: false, status: 404, body: { error: "not_found" } };
      }
      const existing = toSessionProposal(existingRow);

      if (action === "decline" && !canReview) {
        // A viewer may withdraw their own open proposal, or idempotently repeat if already declined by them.
        const isOwn = existing.authorUserId === callerUserId;
        if (!isOwn || (existing.status !== "open" && existing.status !== "declined")) {
          return {
            ok: false,
            status: 403,
            body: { error: "forbidden", message: "Only reviewers or the author of an open proposal can decline it." }
          };
        }
      }

      // Idempotent checks before stale-rev rejection so duplicate requests across devices converge cleanly.
      if (action === "accept" && existing.status === "accepted") {
        return { ok: true, proposal: existing, changed: false, idempotent: true };
      }
      if (action === "decline" && existing.status === "declined") {
        return { ok: true, proposal: existing, changed: false, idempotent: true };
      }
      if (action === "reopen" && existing.status === "open") {
        return { ok: true, proposal: existing, changed: false, idempotent: true };
      }
      if (action === "link_apply" && existing.status === "applied") {
        if (existing.appliedRequestMessageId !== appliedRequestMessageId) {
          return {
            ok: false,
            status: 409,
            body: {
              error: "stale_proposal_apply",
              message: "Proposal was already applied by another request.",
              proposal: existing,
              currentRoomHeadSeq: roomHead
            }
          };
        }
        if (
          appliedResultMessageId !== null &&
          existing.appliedResultMessageId !== null &&
          existing.appliedResultMessageId !== appliedResultMessageId
        ) {
          return {
            ok: false,
            status: 409,
            body: {
              error: "stale_proposal_apply",
              message: "Proposal already linked a different result message.",
              proposal: existing,
              currentRoomHeadSeq: roomHead
            }
          };
        }
        if (
          appliedResultMessageId &&
          existing.appliedResultMessageId === null
        ) {
          const revSeq = nextProposalRevSeq(sql);
          const updated = sql
            .exec(
              `UPDATE proposals
                 SET rev_seq = ?, updated_at = ?, applied_result_message_id = ?
               WHERE id = ?
               RETURNING *`,
              revSeq,
              now,
              appliedResultMessageId,
              proposalId
            )
            .toArray()[0] as unknown as ProposalRow;
          return { ok: true, proposal: toSessionProposal(updated), changed: true, idempotent: false };
        }
        return { ok: true, proposal: existing, changed: false, idempotent: true };
      }

      // Applied proposals cannot be reopened or silently reverted to accepted/declined.
      if (existing.status === "applied") {
        return {
          ok: false,
          status: 409,
          body: {
            error: "already_applied",
            message: "Applied proposals cannot be changed.",
            proposal: existing,
            currentRoomHeadSeq: roomHead
          }
        };
      }

      // Optimistic concurrency guard for competing transitions across devices.
      if (expectedRevSeq !== null && expectedRevSeq !== existing.revSeq) {
        return {
          ok: false,
          status: 409,
          body: {
            error: "stale_proposal",
            message: "Proposal was updated on another device. Refresh and review the latest state.",
            proposal: existing,
            currentRoomHeadSeq: roomHead
          }
        };
      }

      // Declined proposals must be reopened explicitly before accepting or applying.
      if (existing.status === "declined" && (action === "accept" || action === "link_apply")) {
        return {
          ok: false,
          status: 409,
          body: {
            error: "proposal_declined",
            message: "Declined proposals must be reopened before accepting or applying.",
            proposal: existing,
            currentRoomHeadSeq: roomHead
          }
        };
      }

      // Server-enforced stale-base and file-conflict detection on accept / initial apply,
      // binding acknowledgment to the exact reviewed head and conflict set when provided.
      if (action === "accept" || action === "link_apply") {
        const myFiles = new Set<string>();
        for (const ch of existing.changes) {
          if (ch.kind === "diff") myFiles.add(ch.filePath);
        }
        const conflictingFiles = new Set<string>();
        const conflictingProposalIds: string[] = [];
        if (myFiles.size > 0) {
          const others = sql
            .exec(
              "SELECT id, changes_json FROM proposals WHERE id != ? AND status IN ('accepted', 'applied')",
              proposalId
            )
            .toArray() as Array<{ id: string; changes_json: string }>;
          for (const other of others) {
            let hit = false;
            try {
              const otherChanges = JSON.parse(other.changes_json) as ProposalChange[];
              for (const oc of otherChanges) {
                if (oc.kind === "diff" && myFiles.has(oc.filePath)) {
                  conflictingFiles.add(oc.filePath);
                  hit = true;
                }
              }
            } catch {
            }
            if (hit) conflictingProposalIds.push(other.id);
          }
        }
        const sortedConflictFiles = [...conflictingFiles].sort();
        const sortedConflictIds = [...conflictingProposalIds].sort();
        const baseStale = existing.baseHeadSeq !== null && roomHead > existing.baseHeadSeq;

        if (sortedConflictFiles.length > 0) {
          const filesCovered =
            acknowledgedConflictFiles === null ||
            sortedConflictFiles.every((f) => acknowledgedConflictFiles.has(f));
          const idsCovered =
            acknowledgedConflictProposalIds === null ||
            sortedConflictIds.every((pid) => acknowledgedConflictProposalIds.has(pid));
          if (!acknowledgeStale || !filesCovered || !idsCovered) {
            return {
              ok: false,
              status: 409,
              body: {
                error: "proposal_conflict",
                message: "Another accepted or applied proposal already modifies overlapping files.",
                baseHeadSeq: existing.baseHeadSeq,
                currentRoomHeadSeq: roomHead,
                conflictingFiles: sortedConflictFiles,
                conflictingProposalIds: sortedConflictIds,
                proposal: existing
              }
            };
          }
        }
        if (baseStale) {
          // On accept, a racing source-room update beyond the reviewed head invalidates the old acknowledgment.
          // On link_apply, sending the apply prompt itself legitimately advances roomHead, so head advancement is allowed
          // while conflict-set and expectedRevSeq guards above still protect against competing proposals/decisions.
          const headCovered =
            action === "link_apply" ||
            acknowledgedRoomHeadSeq === null ||
            roomHead <= acknowledgedRoomHeadSeq;
          if (!acknowledgeStale || !headCovered) {
            return {
              ok: false,
              status: 409,
              body: {
                error: "stale_base",
                message: "Source thread has advanced since this proposal was forked.",
                baseHeadSeq: existing.baseHeadSeq,
                currentRoomHeadSeq: roomHead,
                conflictingFiles: sortedConflictFiles,
                conflictingProposalIds: sortedConflictIds,
                proposal: existing
              }
            };
          }
        }
      }

      const revSeq = nextProposalRevSeq(sql);
      if (action === "accept") {
        const updated = sql
          .exec(
            `UPDATE proposals
               SET rev_seq = ?, status = 'accepted', updated_at = ?,
                   decided_at = ?, decided_by_user_id = ?, decision_note = ?
             WHERE id = ?
             RETURNING *`,
            revSeq,
            now,
            now,
            callerUserId,
            noteRes.value,
            proposalId
          )
          .toArray()[0] as unknown as ProposalRow;
        return { ok: true, proposal: toSessionProposal(updated), changed: true, idempotent: false };
      }
      if (action === "decline") {
        const updated = sql
          .exec(
            `UPDATE proposals
               SET rev_seq = ?, status = 'declined', updated_at = ?,
                   decided_at = ?, decided_by_user_id = ?, decision_note = ?
             WHERE id = ?
             RETURNING *`,
            revSeq,
            now,
            now,
            callerUserId,
            noteRes.value,
            proposalId
          )
          .toArray()[0] as unknown as ProposalRow;
        return { ok: true, proposal: toSessionProposal(updated), changed: true, idempotent: false };
      }
      if (action === "reopen") {
        const updated = sql
          .exec(
            `UPDATE proposals
               SET rev_seq = ?, status = 'open', updated_at = ?,
                   decided_at = ?, decided_by_user_id = ?, decision_note = ?
             WHERE id = ?
             RETURNING *`,
            revSeq,
            now,
            now,
            callerUserId,
            noteRes.value,
            proposalId
          )
          .toArray()[0] as unknown as ProposalRow;
        return { ok: true, proposal: toSessionProposal(updated), changed: true, idempotent: false };
      }

      // action === "link_apply"
      const updated = sql
        .exec(
          `UPDATE proposals
             SET rev_seq = ?, status = 'applied', updated_at = ?,
                 decided_at = COALESCE(decided_at, ?),
                 decided_by_user_id = COALESCE(decided_by_user_id, ?),
                 applied_request_message_id = ?,
                 applied_result_message_id = ?,
                 applied_by_user_id = ?,
                 applied_at = ?
           WHERE id = ?
           RETURNING *`,
          revSeq,
          now,
          now,
          callerUserId,
          appliedRequestMessageId,
          appliedResultMessageId,
          callerUserId,
          now,
          proposalId
        )
        .toArray()[0] as unknown as ProposalRow;
      return { ok: true, proposal: toSessionProposal(updated), changed: true, idempotent: false };
    });

    if (!outcome.ok) {
      return json(outcome.body, outcome.status);
    }
    if (outcome.changed) {
      this.broadcastProposalEvent("updated", outcome.proposal, roomHead);
    }
    return json({
      proposal: outcome.proposal,
      changed: outcome.changed,
      idempotent: outcome.idempotent,
      currentRoomHeadSeq: roomHead
    });
  }

  private readCommandAuthor(commandId: string): CommandAuthorRecord | undefined {
    const row = this.ctx.storage.sql
      .exec(
        "SELECT command_id, author_user_id, role, created_at, command_kind FROM command_authors WHERE command_id = ?",
        commandId
      )
      .toArray()[0] as unknown as CommandAuthorRow | undefined;
    if (!row) return undefined;
    return {
      commandId: row.command_id,
      authorUserId: row.author_user_id,
      role: row.role === "driver" ? "driver" : "owner",
      createdAt: row.created_at,
      ...(isCommandAuthorKind(row.command_kind) ? { commandKind: row.command_kind } : {})
    };
  }

  private recordCommandAuthor(
    commandId: string,
    authorUserId: string,
    role: "owner" | "driver",
    commandKind?: CommandAuthorKind
  ):
    | { ok: true; inserted: boolean; record: CommandAuthorRecord }
    | { ok: false; conflict: "author" | "kind" } {
    const sql = this.ctx.storage.sql;
    return this.ctx.storage.transactionSync(() => {
      const existing = sql
        .exec(
          "SELECT command_id, author_user_id, role, created_at, command_kind FROM command_authors WHERE command_id = ?",
          commandId
        )
        .toArray()[0] as unknown as CommandAuthorRow | undefined;
      if (existing) {
        if (existing.author_user_id !== authorUserId) {
          return { ok: false as const, conflict: "author" as const };
        }
        const existingKind = isCommandAuthorKind(existing.command_kind) ? existing.command_kind : undefined;
        if (existingKind && commandKind && existingKind !== commandKind) {
          return { ok: false as const, conflict: "kind" as const };
        }
        return {
          ok: true as const,
          inserted: false,
          record: {
            commandId: existing.command_id,
            authorUserId: existing.author_user_id,
            role: existing.role === "driver" ? "driver" : "owner",
            createdAt: existing.created_at,
            ...(existingKind ? { commandKind: existingKind } : {})
          }
        };
      }
      const createdAt = Date.now();
      sql.exec(
        "INSERT INTO command_authors (command_id, author_user_id, role, created_at, command_kind) VALUES (?, ?, ?, ?, ?)",
        commandId,
        authorUserId,
        role,
        createdAt,
        commandKind ?? null
      );
      return {
        ok: true as const,
        inserted: true,
        record: {
          commandId,
          authorUserId,
          role,
          createdAt,
          ...(commandKind ? { commandKind } : {})
        }
      };
    });
  }

  private broadcastDriverCmd(record: CommandAuthorRecord): void {
    const payload = textEncoder.encode(JSON.stringify(record));
    const header: Record<string, unknown> = {
      commandId: record.commandId,
      authorUserId: record.authorUserId,
      role: record.role,
      createdAt: record.createdAt,
      ...(record.commandKind ? { commandKind: record.commandKind } : {})
    };
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (!peer?.ready) continue;
      send(socket, FRAME.driverCmdBroadcast, header, payload);
    }
  }

  private async handleDriverCmdWs(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>,
    payload: Uint8Array
  ): Promise<void> {
    if (!state.ready) {
      send(ws, FRAME.error, { code: "hello_first", message: "driverCmd before hello" });
      return;
    }
    if (payload.byteLength > 4096) {
      send(ws, FRAME.error, { code: "bad_command", message: "driverCmd payload too large" });
      return;
    }
    let bodyObj: Record<string, unknown> = {};
    if (payload.byteLength > 0) {
      try {
        const parsed = JSON.parse(textDecoder.decode(payload)) as unknown;
        if (isPlainObject(parsed)) bodyObj = parsed;
      } catch {
        send(ws, FRAME.error, { code: "bad_command", message: "Malformed driverCmd JSON." });
        return;
      }
    }
    const merged = { ...bodyObj, ...header };
    const commandId = merged.commandId;
    if (typeof commandId !== "string" || !COMMAND_ID_RE.test(commandId)) {
      send(ws, FRAME.error, { code: "bad_command", message: "Invalid commandId." });
      return;
    }
    let commandKind: CommandAuthorKind = "run";
    if (merged.commandKind !== undefined) {
      if (!isCommandAuthorKind(merged.commandKind)) {
        send(ws, FRAME.error, { code: "bad_command", message: "Invalid commandKind.", commandId });
        return;
      }
      commandKind = merged.commandKind;
    }
    const preExisting = this.readCommandAuthor(commandId);
    if (preExisting) {
      if (preExisting.authorUserId !== state.userId) {
        send(ws, FRAME.error, {
          code: "forbidden",
          message: "commandId already claimed by another user.",
          commandId
        });
        return;
      }
      if (preExisting.commandKind && preExisting.commandKind !== commandKind) {
        send(ws, FRAME.error, {
          code: "command_kind_conflict",
          message: "commandId already claimed with a different commandKind.",
          commandId
        });
        return;
      }
    }
    const role: "owner" | "driver" = state.role === "driver" ? "driver" : "owner";
    let recordedRole: "owner" | "driver" = role;
    let reservedTurn = false;
    let reservedOrgId: string | undefined;
    let reservedChatId: string | undefined;
    if (state.role === "viewer") {
      const orgId = state.orgId ?? this.readAclState()?.orgId;
      const chatId = state.chatId || getMeta(this.ctx.storage.sql, "chatId") || "";
      if (!orgId || !chatId || !this.env.ORG_ROOMS) {
        send(ws, FRAME.error, { code: "forbidden", message: "No active control grant.", commandId });
        return;
      }
      const phase: "reserve" | "check" = commandKind === "run" || commandKind === "steer" ? "reserve" : "check";
      const auth = await callOrgRoom(
        this.env,
        orgId,
        (room) =>
          room.authorizeCommandDispatch({
            chatId,
            orgId,
            userId: state.userId,
            commandId,
            phase,
            commandKind,
            drivingFeatureEnabled: this.isDrivingEnabledForSocket(state)
          }),
        { safeToRetry: false }
      );
      if (!auth.allowed) {
        send(ws, FRAME.error, {
          code: auth.reason ?? "forbidden",
          message: auth.message ?? "Control grant is not active.",
          commandId
        });
        return;
      }
      recordedRole = "driver";
      if (phase === "reserve" && !auth.idempotent) {
        reservedTurn = true;
        reservedOrgId = orgId;
        reservedChatId = chatId;
      }
    } else if (state.role === "driver" && (commandKind === "run" || commandKind === "steer")) {
      const aclState = this.readAclState();
      const ownerDrivenReason =
        aclState && aclState.hostKind !== "org_cloud" && isOwnerDrivenReason(aclState.ownerDrivenReason)
          ? aclState.ownerDrivenReason
          : null;
      if (ownerDrivenReason) {
        send(ws, FRAME.error, {
          code: "provider_tos_owner_only",
          reason: ownerDrivenReason,
          message: ownerDrivenTosMessage(ownerDrivenReason),
          commandId
        });
        return;
      }
    }
    const result = this.recordCommandAuthor(commandId, state.userId, recordedRole, commandKind);
    if (!result.ok) {
      if (reservedTurn && reservedOrgId && reservedChatId && this.env.ORG_ROOMS) {
        await callOrgRoom(
          this.env,
          reservedOrgId,
          (room) => room.releaseCommandReservation({ chatId: reservedChatId!, userId: state.userId, commandId }),
          { safeToRetry: true }
        ).catch(() => {});
      }
      send(ws, FRAME.error, {
        code: result.conflict === "kind" ? "command_kind_conflict" : "forbidden",
        message:
          result.conflict === "kind"
            ? "commandId already claimed with a different commandKind."
            : "commandId already claimed by another user.",
        commandId
      });
      return;
    }
    if (result.inserted) {
      this.noteSharedActivity(state.orgId, state.chatId, state.isShared);
    }
    this.broadcastDriverCmd(result.record);
  }

  private async handlePostCommandAuthorHttp(
    request: Request,
    access: CallerAccess,
    chatId: string,
    drivingFeatureEnabled: boolean
  ): Promise<Response> {
    if (access.frozen) {
      return json(
        {
          error: "session_frozen",
          message: "Session is frozen (read-only)."
        },
        403
      );
    }
    const rawText = await request.text();
    if (rawText.length > 4096) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw) || typeof raw.commandId !== "string" || !COMMAND_ID_RE.test(raw.commandId)) {
      return json({ error: "invalid", message: "Invalid commandId." }, 400);
    }
    let commandKind: CommandAuthorKind = "run";
    if (raw.commandKind !== undefined) {
      if (!isCommandAuthorKind(raw.commandKind)) {
        return json({ error: "invalid", message: "Invalid commandKind." }, 400);
      }
      commandKind = raw.commandKind;
    }
    const callerUserId = request.headers.get(AUTH_USER_HEADER)!;
    const preExisting = this.readCommandAuthor(raw.commandId);
    if (preExisting) {
      if (preExisting.authorUserId !== callerUserId) {
        return json({ error: "conflict", message: "commandId already claimed by another user." }, 409);
      }
      if (preExisting.commandKind && preExisting.commandKind !== commandKind) {
        return json(
          { error: "command_kind_conflict", message: "commandId already claimed with a different commandKind." },
          409
        );
      }
    }
    let role: "owner" | "driver" = access.role === "driver" ? "driver" : "owner";
    let reservedTurn = false;
    let reservedOrgId: string | undefined;
    if (access.role === "viewer") {
      if (access.ownerDrivenReason) {
        return json(providerTosOwnerOnlyError(access.ownerDrivenReason), 403);
      }
      if (!access.supportsControlGrants) {
        return json({ error: "forbidden", message: "Viewers have read-only access." }, 403);
      }
      const orgId = access.orgId ?? getMeta(this.ctx.storage.sql, "orgId") ?? this.readAclState()?.orgId;
      if (!orgId || !chatId || !this.env.ORG_ROOMS) {
        return json({ error: "forbidden", message: "Viewers have read-only access." }, 403);
      }
      const phase: "reserve" | "check" = commandKind === "run" || commandKind === "steer" ? "reserve" : "check";
      const auth = await callOrgRoom(
        this.env,
        orgId,
        (room) =>
          room.authorizeCommandDispatch({
            chatId,
            orgId,
            userId: callerUserId,
            commandId: raw.commandId as string,
            phase,
            commandKind,
            drivingFeatureEnabled
          }),
        { safeToRetry: false }
      );
      if (!auth.allowed) {
        return json(
          {
            error: auth.reason ?? "forbidden",
            message: auth.message ?? "Viewers have read-only access.",
            ...(auth.grant !== undefined ? { grant: auth.grant } : {})
          },
          auth.statusCode
        );
      }
      role = "driver";
      if (phase === "reserve" && !auth.idempotent) {
        reservedTurn = true;
        reservedOrgId = orgId;
      }
    } else if (
      access.role === "driver" &&
      access.ownerDrivenReason &&
      (commandKind === "run" || commandKind === "steer")
    ) {
      return json(providerTosOwnerOnlyError(access.ownerDrivenReason), 403);
    } else if (this.isAccessReadOnly(access)) {
      return json({ error: "forbidden", message: "Viewers have read-only access." }, 403);
    }
    const result = this.recordCommandAuthor(raw.commandId, callerUserId, role, commandKind);
    if (!result.ok) {
      if (reservedTurn && reservedOrgId && this.env.ORG_ROOMS) {
        await callOrgRoom(
          this.env,
          reservedOrgId,
          (room) =>
            room.releaseCommandReservation({
              chatId,
              userId: callerUserId,
              commandId: raw.commandId as string
            }),
          { safeToRetry: true }
        ).catch(() => {});
      }
      return json(
        {
          error: result.conflict === "kind" ? "command_kind_conflict" : "conflict",
          message:
            result.conflict === "kind"
              ? "commandId already claimed with a different commandKind."
              : "commandId already claimed by another user."
        },
        409
      );
    }
    if (result.inserted) {
      this.broadcastDriverCmd(result.record);
      this.noteSharedActivity(access.orgId, chatId, access.isShared);
    }
    return json(result.record);
  }

  private broadcastControlGrantEvent(grant: ControlGrant): void {
    const payload = textEncoder.encode(JSON.stringify(grant));
    const header: Record<string, unknown> = {
      id: grant.id,
      seq: grant.seq,
      revSeq: grant.revSeq,
      status: grant.status
    };
    for (const socket of this.ctx.getWebSockets()) {
      const peer = socket.deserializeAttachment() as SocketState | null;
      if (!peer?.ready) continue;
      send(socket, FRAME.controlGrantEvent, header, payload);
    }
  }

  private async handleControlGrantSync(request: Request): Promise<Response> {
    let raw: unknown;
    try {
      raw = await request.json();
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const payload = raw as unknown as Partial<ControlGrantSyncPayload>;
    if (
      typeof payload.chatId !== "string" ||
      typeof payload.ownerUserId !== "string" ||
      !Array.isArray(payload.grants)
    ) {
      return json({ error: "invalid" }, 400);
    }
    const owner = getMeta(this.ctx.storage.sql, "owner");
    if (owner && owner !== payload.ownerUserId) {
      return json({ error: "forbidden" }, 403);
    }
    const activeByUser = isPlainObject(payload.activeByUser)
      ? (payload.activeByUser as Record<string, ControlGrant | null>)
      : {};
    for (const ws of this.ctx.getWebSockets()) {
      const sock = ws.deserializeAttachment() as SocketState | null;
      if (!sock || sock.role !== "viewer") continue;
      if (Object.prototype.hasOwnProperty.call(activeByUser, sock.userId)) {
        const nextGrant = activeByUser[sock.userId] ?? null;
        if (nextGrant && this.isControlGrantLive(nextGrant)) {
          sock.activeControlGrant = nextGrant;
        } else {
          delete sock.activeControlGrant;
          delete sock.relay;
        }
        try {
          ws.serializeAttachment(sock);
        } catch {
        }
      }
    }
    for (const grant of payload.grants) {
      this.broadcastControlGrantEvent(grant);
    }
    return json({ ok: true, count: payload.grants.length });
  }

  private async handleControlGrantsSyncWs(
    ws: WebSocket,
    state: SocketState,
    header: Record<string, unknown>
  ): Promise<void> {
    if (!state.ready) {
      send(ws, FRAME.error, { code: "hello_first", message: "controlGrantsSync before hello" });
      return;
    }
    const orgId = state.orgId ?? this.readAclState()?.orgId;
    const chatId = state.chatId || getMeta(this.ctx.storage.sql, "chatId") || "";
    const afterSeq =
      typeof header.afterSeq === "number" && Number.isInteger(header.afterSeq) && header.afterSeq >= 0
        ? header.afterSeq
        : 0;
    if (!orgId || !chatId || !this.env.ORG_ROOMS) {
      const payload = textEncoder.encode(JSON.stringify([]));
      send(ws, FRAME.controlGrantsSync, { headSeq: 0, afterSeq, count: 0 }, payload);
      return;
    }
    const result = await callOrgRoom(
      this.env,
      orgId,
      (room) => room.listControlGrants(chatId, state.userId, afterSeq),
      { safeToRetry: true }
    );
    if (!result.ok) {
      send(ws, FRAME.error, { code: result.error ?? "forbidden", message: "Cannot sync control grants." });
      return;
    }
    if (state.role === "viewer") {
      if (result.activeGrant && this.isControlGrantLive(result.activeGrant)) {
        state.activeControlGrant = result.activeGrant;
      } else {
        delete state.activeControlGrant;
        delete state.relay;
      }
      try {
        ws.serializeAttachment(state);
      } catch {
      }
    }
    const payload = textEncoder.encode(JSON.stringify(result.grants));
    send(
      ws,
      FRAME.controlGrantsSync,
      {
        headSeq: result.headSeq,
        afterSeq,
        count: result.grants.length,
        supportsControlGrants: result.supportsControlGrants,
        ownerDrivenReason: result.ownerDrivenReason
      },
      payload
    );
  }

  private async handleGetControlGrantsHttp(
    url: URL,
    access: CallerAccess,
    userId: string,
    chatId: string
  ): Promise<Response> {
    const orgId = access.orgId ?? this.readAclState()?.orgId;
    if (!orgId || !chatId || !this.env.ORG_ROOMS) {
      return json({
        grants: [],
        headSeq: 0,
        activeGrant: null,
        supportsControlGrants: false,
        ownerDrivenReason: null
      });
    }
    const afterRaw = Number(url.searchParams.get("afterSeq") ?? "0");
    const afterSeq = Number.isInteger(afterRaw) && afterRaw >= 0 ? afterRaw : 0;
    const result = await callOrgRoom(
      this.env,
      orgId,
      (room) => room.listControlGrants(chatId, userId, afterSeq),
      { safeToRetry: true }
    );
    if (!result.ok) return json({ error: result.error ?? "forbidden" }, result.status);
    return json({
      grants: result.grants,
      headSeq: result.headSeq,
      activeGrant: result.activeGrant,
      supportsControlGrants: result.supportsControlGrants,
      ownerDrivenReason: result.ownerDrivenReason
    });
  }

  private async handlePostControlGrantHttp(
    request: Request,
    access: CallerAccess,
    userId: string,
    chatId: string,
    drivingFeatureEnabled: boolean
  ): Promise<Response> {
    if (access.frozen) {
      return json(
        {
          error: "session_frozen",
          message: access.archived ? "Session is archived (read-only)." : "Session is frozen (read-only)."
        },
        403
      );
    }
    const orgId = access.orgId ?? this.readAclState()?.orgId;
    if (!orgId || !chatId || !this.env.ORG_ROOMS) {
      return json({ error: "forbidden", message: "Control requests are only available on shared threads." }, 403);
    }
    const rawText = await request.text();
    if (rawText.length > 8192) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const result = await callOrgRoom(
      this.env,
      orgId,
      (room) =>
        room.createControlGrantRequest({
          chatId,
          orgId,
          requesterUserId: userId,
          scope: raw.scope,
          reason: raw.reason,
          clientRequestId: raw.clientRequestId,
          drivingFeatureEnabled
        }),
      { safeToRetry: false }
    );
    if (!result.ok) {
      return json(
        {
          error: result.error ?? "forbidden",
          ...(result.reason ? { reason: result.reason } : {}),
          ...(result.message ? { message: result.message } : {}),
          ...(result.grant ? { grant: result.grant } : {})
        },
        result.status
      );
    }
    return json(
      { grant: result.grant, idempotent: Boolean(result.idempotent) },
      result.status
    );
  }

  private async handlePatchControlGrantHttp(
    request: Request,
    grantId: string,
    access: CallerAccess,
    userId: string,
    chatId: string,
    drivingFeatureEnabled: boolean
  ): Promise<Response> {
    const orgId = access.orgId ?? this.readAclState()?.orgId;
    if (!orgId || !chatId || !this.env.ORG_ROOMS) {
      return json({ error: "forbidden", message: "Control grants are only available on shared threads." }, 403);
    }
    const rawText = await request.text();
    if (rawText.length > 8192) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw)) return json({ error: "invalid" }, 400);
    const result = await callOrgRoom(
      this.env,
      orgId,
      (room) =>
        room.updateControlGrant({
          chatId,
          orgId,
          grantId,
          actorUserId: userId,
          action: raw.action,
          expectedRevSeq: raw.expectedRevSeq,
          decisionNote: raw.decisionNote,
          confirmLocalDriver: raw.confirmLocalDriver,
          drivingFeatureEnabled
        }),
      { safeToRetry: false }
    );
    if (!result.ok) {
      return json(
        {
          error: result.error ?? "forbidden",
          ...(result.reason ? { reason: result.reason } : {}),
          ...(result.message ? { message: result.message } : {}),
          ...(result.grant ? { grant: result.grant } : {})
        },
        result.status
      );
    }
    return json({
      grant: result.grant,
      changed: Boolean(result.changed),
      idempotent: Boolean(result.idempotent)
    });
  }

  private async handleAuthorizeCommandHttp(
    request: Request,
    access: CallerAccess,
    callerUserId: string,
    chatId: string,
    drivingFeatureEnabled: boolean
  ): Promise<Response> {
    const orgId = access.orgId ?? this.readAclState()?.orgId;
    if (!orgId || !chatId || !this.env.ORG_ROOMS) {
      return json({ error: "forbidden", message: "Shared thread not found." }, 403);
    }
    const rawText = await request.text();
    if (rawText.length > 4096) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw) || typeof raw.commandId !== "string" || !COMMAND_ID_RE.test(raw.commandId)) {
      return json({ error: "invalid", message: "Invalid commandId." }, 400);
    }
    const phase =
      raw.phase === "reserve"
        ? "reserve"
        : raw.phase === "dispatch"
          ? "dispatch"
          : raw.phase === "check"
            ? "check"
            : raw.phase === "release"
              ? "release"
              : null;
    if (!phase) {
      return json({ error: "invalid", message: "phase must be reserve, dispatch, check, or release." }, 400);
    }
    let commandKind: CommandAuthorKind = "run";
    if (raw.commandKind !== undefined) {
      if (!isCommandAuthorKind(raw.commandKind)) {
        return json({ error: "invalid", message: "Invalid commandKind." }, 400);
      }
      commandKind = raw.commandKind;
    }
    const targetUserId =
      typeof raw.userId === "string" && raw.userId.length > 0 ? raw.userId : callerUserId;
    const isRunner = request.headers.has(RUNNER_DEVICE_HEADER);
    if (phase === "dispatch" || phase === "release") {
      // Only the session owner (or authenticated host runner) may dispatch/consume or release a participant's grant.
      if (access.role !== "owner" && !isRunner) {
        return json(
          {
            error: "forbidden",
            message:
              phase === "release"
                ? "Only the session host or owner can release a command reservation."
                : "Only the session host or owner can authorize command dispatch."
          },
          403
        );
      }
    } else if (phase === "check") {
      if (access.role !== "owner" && !isRunner && targetUserId !== callerUserId) {
        return json(
          { error: "forbidden", message: "Cannot check control grant on behalf of another user." },
          403
        );
      }
    } else if (targetUserId !== callerUserId) {
      return json(
        { error: "forbidden", message: "Cannot reserve a command on behalf of another user." },
        403
      );
    }
    if (phase === "release") {
      await callOrgRoom(
        this.env,
        orgId,
        (room) =>
          room.releaseCommandReservation({
            chatId,
            userId: targetUserId,
            commandId: raw.commandId as string
          }),
        { safeToRetry: true }
      );
      return json({ allowed: false, released: true }, 200);
    }
    const preExisting = this.readCommandAuthor(raw.commandId);
    if (preExisting) {
      if (preExisting.authorUserId !== targetUserId) {
        return json(
          {
            allowed: false,
            statusCode: 409,
            role: null,
            grantId: null,
            grantScope: null,
            consumed: false,
            idempotent: false,
            ownerOnlyApprovals: true,
            allowFileWrite: false,
            allowTerminal: false,
            reason: "command_id_conflict",
            message: "Command ID was already claimed by another participant."
          },
          409
        );
      }
      if (preExisting.commandKind) {
        if (
          (commandKind === "run" || commandKind === "steer") &&
          preExisting.commandKind !== "run" &&
          preExisting.commandKind !== "steer"
        ) {
          return json(
            {
              allowed: false,
              statusCode: 403,
              role: null,
              grantId: null,
              grantScope: null,
              consumed: false,
              idempotent: false,
              ownerOnlyApprovals: true,
              allowFileWrite: false,
              allowTerminal: false,
              reason: "command_kind_mismatch",
              message: "Command was not reserved for running or steering a turn."
            },
            403
          );
        }
        if (phase === "reserve" && preExisting.commandKind !== commandKind) {
          return json(
            {
              allowed: false,
              statusCode: 409,
              role: null,
              grantId: null,
              grantScope: null,
              consumed: false,
              idempotent: false,
              ownerOnlyApprovals: true,
              allowFileWrite: false,
              allowTerminal: false,
              reason: "command_kind_conflict",
              message: "Command ID was already claimed with a different commandKind."
            },
            409
          );
        }
      }
    }
    const result = await callOrgRoom(
      this.env,
      orgId,
      (room) =>
        room.authorizeCommandDispatch({
          chatId,
          orgId,
          userId: targetUserId,
          commandId: raw.commandId as string,
          phase,
          commandKind,
          drivingFeatureEnabled
        }),
      { safeToRetry: false }
    );
    if (!result.allowed) {
      return json(result, result.statusCode);
    }
    if (phase === "reserve" && result.role) {
      const rec = this.recordCommandAuthor(raw.commandId, targetUserId, result.role, commandKind);
      if (!rec.ok) {
        if (!result.idempotent && (commandKind === "run" || commandKind === "steer")) {
          await callOrgRoom(
            this.env,
            orgId,
            (room) =>
              room.releaseCommandReservation({
                chatId,
                userId: targetUserId,
                commandId: raw.commandId as string
              }),
            { safeToRetry: true }
          ).catch(() => {});
        }
        return json(
          {
            allowed: false,
            statusCode: 409,
            role: null,
            grantId: null,
            grantScope: null,
            consumed: false,
            idempotent: false,
            ownerOnlyApprovals: true,
            allowFileWrite: false,
            allowTerminal: false,
            reason: rec.conflict === "kind" ? "command_kind_conflict" : "command_id_conflict",
            message:
              rec.conflict === "kind"
                ? "Command ID was already claimed with a different commandKind."
                : "Command ID was already claimed by another participant."
          },
          409
        );
      }
      if (rec.inserted) {
        this.broadcastDriverCmd(rec.record);
      }
    }
    return json(result, 200);
  }

  private noteSharedActivity(orgIdHint?: string | null, chatIdHint?: string | null, isSharedHint?: boolean): void {
    if (!this.env.ORG_ROOMS) return;
    const acl = this.readAclState();
    const isKnownShared = isSharedHint === true || (acl !== undefined && !acl.deleted && Boolean(acl.orgId));
    if (!isKnownShared) return;
    const orgId = (acl && !acl.deleted ? acl.orgId : undefined) || orgIdHint || undefined;
    const chatId =
      (acl && !acl.deleted ? acl.rootChatId : undefined) ||
      chatIdHint ||
      getMeta(this.ctx.storage.sql, "chatId") ||
      undefined;
    if (!orgId || !chatId) return;
    const now = Date.now();
    if (now - this.sharedActivityTouchedAt < 15_000) return;
    this.sharedActivityTouchedAt = now;
    this.ctx.waitUntil(
      callOrgRoom(this.env, orgId, (room) => room.touchShareActivity(chatId, now), {
        safeToRetry: true
      }).catch((err) => {
        console.warn("chat2 share activity touch failed", String(err));
      })
    );
  }
  private async handlePostMentionsHttp(
    request: Request,
    access: CallerAccess,
    chatId: string
  ): Promise<Response> {
    if (this.isAccessReadOnly(access)) {
      return json(
        {
          error: access.frozen ? "session_frozen" : "forbidden",
          message: access.frozen ? "Session is frozen (read-only)." : "Viewers have read-only access."
        },
        403
      );
    }
    const rawText = await request.text();
    if (rawText.length > 8192) return json({ error: "too_large" }, 413);
    let raw: unknown;
    try {
      raw = JSON.parse(rawText);
    } catch {
      return json({ error: "invalid" }, 400);
    }
    if (!isPlainObject(raw) || typeof raw.messageId !== "string" || !COMMAND_ID_RE.test(raw.messageId)) {
      return json({ error: "invalid", message: "Invalid messageId." }, 400);
    }
    const mentionsParsed = parseMentions(raw.mentions);
    if (!mentionsParsed.ok) return json({ error: "invalid", message: mentionsParsed.message }, 400);
    const bodyPreview = typeof raw.bodyPreview === "string" ? raw.bodyPreview.slice(0, 200) : "";
    const actorUserId = request.headers.get(AUTH_USER_HEADER)!;
    const orgId = access.orgId ?? getMeta(this.ctx.storage.sql, "orgId") ?? undefined;
    let notified = 0;
    if (access.isShared && mentionsParsed.mentions.length > 0 && orgId && this.env.ORG_ROOMS) {
      notified = await callOrgRoom(
        this.env,
        orgId,
        (room) =>
          room.recordMentionNotifications({
            chatId,
            commentId: raw.messageId as string,
            actorUserId,
            mentions: mentionsParsed.mentions,
            bodyPreview
          }),
        { safeToRetry: false }
      );
    }
    return json({ ok: true, notified });
  }

  private handleGetCommandAuthorHttp(commandId: string): Response {
    if (!COMMAND_ID_RE.test(commandId)) return json({ error: "not_found" }, 404);
    const record = this.readCommandAuthor(commandId);
    if (!record) return json({ error: "not_found" }, 404);
    return json(record);
  }

  private admitQuota(device: string, bytes: number): boolean {
    const now = Date.now();
    const key = device === "" ? "(unknown)" : device;
    let window = this.quotas.get(key);
    if (!window || now - window.since > QUOTA_WINDOW_MS) {
      window = { since: now, pushes: 0, bytes: 0 };
      this.quotas.set(key, window);
    }
    window.pushes += 1;
    window.bytes += bytes;
    return window.pushes <= QUOTA_MAX_PUSHES && window.bytes <= QUOTA_MAX_BYTES;
  }

  private recordPush(device: string, ok: boolean): void {
    const key = device === "" ? "(unknown)" : device;
    const entry = this.unflushedOutcomes.get(key) ?? { ok: 0, rejected: 0, lastOkAt: 0 };
    if (ok) {
      entry.ok += 1;
      entry.lastOkAt = Date.now();
    } else {
      entry.rejected += 1;
    }
    this.unflushedOutcomes.set(key, entry);
    if (!ok && this.flushAt === undefined) {
      this.flushAt = Date.now() + BOOKKEEPING_FLUSH_MS;
      const alarm = this.scheduleAlarm();
      if (alarm) this.ctx.waitUntil(alarm);
    }
  }

  private mergedOutcomes(): Record<string, PushOutcome> {
    const outcomes = JSON.parse(getMeta(this.ctx.storage.sql, "pushOutcomes") ?? "{}") as Record<
      string,
      PushOutcome
    >;
    for (const [key, delta] of this.unflushedOutcomes) {
      const entry = outcomes[key] ?? { ok: 0, rejected: 0, lastOkAt: 0 };
      entry.ok += delta.ok;
      entry.rejected += delta.rejected;
      entry.lastOkAt = Math.max(entry.lastOkAt, delta.lastOkAt);
      outcomes[key] = entry;
    }
    return outcomes;
  }

  private flushBookkeeping(): void {
    const sql = this.ctx.storage.sql;
    flushHeadSeq(sql);
    if (this.unflushedOutcomes.size > 0) {
      setMeta(sql, "pushOutcomes", JSON.stringify(this.mergedOutcomes()));
      this.unflushedOutcomes.clear();
    }
    this.flushAt = undefined;
  }

  private async acceptRow(
    device: string,
    batch: string,
    payload: Uint8Array,
    user: string,
    chat: string,
    host: string,
    orgId: string | null = null
  ) {
    const sql = this.ctx.storage.sql;
    const now = Date.now();
    const tx = this.ctx.storage.transactionSync(() => {
      const result = appendRow(sql, device, batch, payload, now);
      if (!result.ok) {
        return { result, backupDue: undefined as number | undefined, wakeAt: undefined as number | undefined };
      }
      let backupDue: number | undefined;
      if (!result.dup) {
        backupDue = this.ensureBackupDirty(now);
        if (this.env.CHAT_ROOM_WRITE_THROUGH === "1") flushHeadSeq(sql);
      }
      const wakeUser = getMeta(sql, "owner") ?? user;
      const wakeOrgId = orgId ?? this.readAclState()?.orgId ?? null;
      const wakeAt = host && host !== device ? queueChatWake(sql, chat, host, wakeUser, now, wakeOrgId) : undefined;
      return { result, backupDue, wakeAt };
    });
    const outcome = tx.result;
    if (!outcome.ok) return outcome;
    if (!outcome.dup) {
      if (tx.backupDue !== undefined) this.backupDueAt = tx.backupDue;
      this.flushAt ??= now + BOOKKEEPING_FLUSH_MS;
    }
    if (tx.wakeAt !== undefined) this.wakeNextAt = tx.wakeAt;
    const alarm = this.scheduleAlarm();
    if (alarm) await alarm;
    if (host && host !== device) this.ctx.waitUntil(this.flushWake());
    return outcome;
  }

  private ensureBackupDirty(now: number): number {
    if (this.backupDueAt !== undefined && this.backupDueAt !== null) {
      return this.backupDueAt;
    }
    const sql = this.ctx.storage.sql;
    const dueRaw = getMeta(sql, "backupDue");
    const parsedDue = dueRaw !== undefined && dueRaw !== "" ? Number(dueRaw) : NaN;
    if (getMeta(sql, "backupDirty") === "1" && Number.isFinite(parsedDue)) {
      return parsedDue;
    }
    setMeta(sql, "backupDirty", "1");
    if (Number.isFinite(parsedDue)) return parsedDue;
    const due = now + DAY_MS;
    setMeta(sql, "backupDue", String(due));
    return due;
  }

  private async markBackupDirty(): Promise<void> {
    const now = Date.now();
    const due = this.ctx.storage.transactionSync(() => this.ensureBackupDirty(now));
    this.backupDueAt = due;
    const alarm = this.scheduleAlarm();
    if (alarm) await alarm;
  }

  private nextAlarmAt(): number {
    const sql = this.ctx.storage.sql;
    if (this.wakeNextAt === undefined) {
      this.wakeNextAt = pendingChatWake(sql)?.next_at ?? null;
    }
    if (this.backupDueAt === undefined) {
      if (getMeta(sql, "backupDirty") === "1") {
        const dueRaw = getMeta(sql, "backupDue");
        const parsed = dueRaw !== undefined && dueRaw !== "" ? Number(dueRaw) : NaN;
        this.backupDueAt = Number.isFinite(parsed) ? parsed : Date.now() + DAY_MS;
      } else {
        this.backupDueAt = null;
      }
    }
    return Math.min(
      this.wakeNextAt ?? Infinity,
      this.backupDueAt ?? Infinity,
      this.flushAt ?? Infinity,
      this.nextStagedUploadExpiry()
    );
  }

  private scheduleAlarm(): Promise<void> | void {
    const next = this.nextAlarmAt();
    if (!Number.isFinite(next)) return;
    if (
      this.alarmAt !== undefined &&
      this.alarmAt !== null &&
      this.alarmAt > Date.now() &&
      next >= this.alarmAt
    ) {
      return;
    }
    return this.ensureAlarm(next);
  }

  private async ensureAlarm(next: number): Promise<void> {
    const epoch = this.alarmEpoch;
    try {
      let existing =
        this.alarmAt !== undefined && this.alarmAt !== null && this.alarmAt <= Date.now()
          ? undefined
          : this.alarmAt;
      if (existing === undefined) {
        existing = await this.ctx.storage.getAlarm();
        if (this.alarmEpoch !== epoch) {
          const latest = this.nextAlarmAt();
          if (
            Number.isFinite(latest) &&
            (this.alarmAt === undefined ||
              this.alarmAt === null ||
              this.alarmAt <= Date.now() ||
              latest < this.alarmAt)
          ) {
            await this.ensureAlarm(latest);
          }
          return;
        }
        this.alarmAt = existing;
      }
      if (existing === null || next < existing) {
        const target = Math.min(next, this.nextAlarmAt());
        const setEpoch = ++this.alarmEpoch;
        await this.ctx.storage.setAlarm(target);
        this.alarmAt = this.alarmEpoch === setEpoch ? target : undefined;
      }
    } catch (err) {
      this.alarmAt = undefined;
      throw err;
    }
  }

  private async syncStagedUploadAlarm(): Promise<void> {
    const next = this.nextAlarmAt();
    if (!Number.isFinite(next)) {
      if (this.alarmAt === null) return;
      const epoch = ++this.alarmEpoch;
      try {
        await this.ctx.storage.deleteAlarm();
        this.alarmAt = this.alarmEpoch === epoch ? null : undefined;
      } catch (err) {
        this.alarmAt = undefined;
        throw err;
      }
      return;
    }
    if (this.alarmAt === next && next > Date.now()) return;
    const epoch = this.alarmEpoch;
    try {
      const existing =
        this.alarmAt !== undefined && (this.alarmAt === null || this.alarmAt > Date.now())
          ? this.alarmAt
          : await this.ctx.storage.getAlarm();
      if (this.alarmEpoch === epoch) this.alarmAt = existing;
      const target = this.nextAlarmAt();
      if (!Number.isFinite(target)) {
        if (existing !== null) {
          const delEpoch = ++this.alarmEpoch;
          await this.ctx.storage.deleteAlarm();
          this.alarmAt = this.alarmEpoch === delEpoch ? null : undefined;
        }
        return;
      }
      if (existing !== target) {
        const setEpoch = ++this.alarmEpoch;
        await this.ctx.storage.setAlarm(target);
        this.alarmAt = this.alarmEpoch === setEpoch ? target : undefined;
      }
    } catch (err) {
      this.alarmAt = undefined;
      throw err;
    }
  }

  private flushWake(): Promise<void> {
    if (this.wakeFlight) return this.wakeFlight;
    this.wakeFlight = this.deliverWake().finally(() => { this.wakeFlight = undefined; });
    return this.wakeFlight;
  }

  private async deliverWake(): Promise<void> {
    const sql = this.ctx.storage.sql;
    const wake = pendingChatWake(sql);
    if (!wake) return;
    let accepted = false;
    let rejected = false;
    const sendNudge = async (roomName: string) => {
      const room = this.env.DEVICE_ROOMS.get(this.env.DEVICE_ROOMS.idFromName(roomName));
      const response = await room.fetch("https://device/nudge", {
        method: "POST",
        headers: { [AUTH_USER_HEADER]: wake.user_id },
        body: JSON.stringify({ chatId: wake.chat_id }),
        signal: AbortSignal.timeout(5000)
      });
      await response.arrayBuffer();
      return response.status;
    };
    try {
      const wakeOrgId = wake.org_id || this.readAclState()?.orgId || null;
      let status = await sendNudge(wakeOrgId ? `d3/${wakeOrgId}/${wake.host_device}` : `d2/${wake.host_device}`);
      if (wakeOrgId && status === 404) {
        status = await sendNudge(`d2/${wake.host_device}`);
      }
      accepted = status >= 200 && status < 300;
      rejected = PERMANENT_WAKE_REJECTIONS.has(status);
    } catch {
    }
    const exhausted = !accepted && wake.attempts + 1 >= MAX_WAKE_ATTEMPTS;
    if (rejected || exhausted) {
      console.warn("chat2 host wake dropped", {
        chat: wake.chat_id, host: wake.host_device, rejected, attempts: wake.attempts + 1
      });
    }
    this.ctx.storage.transactionSync(() => {
      if (accepted || rejected || exhausted) finishChatWake(sql, wake.token);
      else retryChatWake(sql, wake);
    });
    this.wakeNextAt = undefined;
    const alarm = this.scheduleAlarm();
    if (alarm) await alarm;
  }

  async alarm(): Promise<void> {
    if (isPurged(this.ctx.storage.sql)) return;
    this.alarmEpoch += 1;
    this.alarmAt = null;
    this.backupDueAt = undefined;
    this.wakeNextAt = undefined;
    this.stagedUploadExpiry = undefined;
    try {
      this.flushBookkeeping();
      this.sweepExpiredStagedUploads();
      const wake = pendingChatWake(this.ctx.storage.sql);
      if (wake && wake.next_at <= Date.now()) await this.flushWake();
      const due = Number(getMeta(this.ctx.storage.sql, "backupDue") ?? "0");
      if (due <= Date.now()) {
        const generation = this.roomGeneration;
        try { await this.backup(generation); }
        catch (error) {
          if (this.roomGeneration === generation && getMeta(this.ctx.storage.sql, "backupDirty") === "1") {
            const retryAt = Date.now() + 60_000;
            setMeta(this.ctx.storage.sql, "backupDue", String(retryAt));
            this.backupDueAt = retryAt;
          }
          console.warn("chat2 backup retrying", error);
        }
      }
    } finally {
      if (!isPurged(this.ctx.storage.sql)) {
        const alarm = this.scheduleAlarm();
        if (alarm) await alarm;
      }
    }
  }

  private currentCheckpointRev(knownSize?: number): string {
    const sql = this.ctx.storage.sql;
    const rev = getMeta(sql, "checkpointRev");
    if (rev !== undefined) return rev;
    const size = knownSize ?? this.blobs.size(CHECKPOINT_BLOB);
    if (size === undefined) return "";
    return `${getMeta(sql, "checkpointSeq") ?? "0"}-${getMeta(sql, "checkpointAt") ?? "0"}-${size}`;
  }

  private async backup(generation = this.roomGeneration): Promise<void> {
    const sql = this.ctx.storage.sql;
    if (getMeta(sql, "backupDirty") !== "1") return;
    const head = headSeq(sql);
    const rev = this.currentCheckpointRev();
    if (head > Number(getMeta(sql, "backupSeq") ?? "0") || rev !== (getMeta(sql, "backupRev") ?? "")) {
      const stats = logStats(sql);
      const rows = [...rowsAfter(sql, 0)].map((row) => ({
        seq: row.seq,
        device: row.device,
        batchId: row.batchId,
        bytes: encodeBase64(row.bytes)
      }));
      const size = this.blobs.size(CHECKPOINT_BLOB) ?? 0;
      const inline = size <= BACKUP_INLINE_CHECKPOINT_BYTES;
      const checkpoint = inline ? this.blobs.get(CHECKPOINT_BLOB) : undefined;
      const frontier = this.blobs.get(FRONTIER_BLOB);
      const prefix = `backup/chat2/${this.ctx.id.toString()}`;
      const prevObject = getMeta(sql, "backupCheckpointObject");
      const prevRev = getMeta(sql, "backupRev") ?? "";
      const alreadyUploaded = !inline && prevObject !== undefined && prevRev === rev;
      const checkpointObject = inline
        ? undefined
        : alreadyUploaded
          ? prevObject
          : `${prefix}/checkpoint-${rev}-${crypto.randomUUID()}.bin`;
      if (checkpointObject && !alreadyUploaded) {
        await this.env.BLOBS.put(
          checkpointObject,
          this.blobs
            .stream(CHECKPOINT_BLOB, 0, () => this.currentCheckpointRev() === rev)
            .pipeThrough(new FixedLengthStream(size))
        );
        if (this.roomGeneration !== generation || isPurged(sql)) {
          await this.env.BLOBS.delete(checkpointObject).catch(() => {});
          return;
        }
        if (this.currentCheckpointRev() !== rev) {
          await this.env.BLOBS.delete(checkpointObject).catch(() => {});
          if (this.roomGeneration === generation && getMeta(sql, "backupDirty") === "1") {
            const retryAt = Date.now() + 60_000;
            setMeta(sql, "backupDue", String(retryAt));
            this.backupDueAt = retryAt;
          }
          return;
        }
      }
      if (this.roomGeneration !== generation || isPurged(sql)) {
        if (checkpointObject && !alreadyUploaded) {
          await this.env.BLOBS.delete(checkpointObject).catch(() => {});
        }
        return;
      }
      await this.env.BLOBS.put(
        `${prefix}/latest.json`,
        JSON.stringify({
          at: Date.now(),
          ...stats,
          checkpoint: checkpoint ? encodeBase64(checkpoint) : null,
          ...(checkpointObject ? { checkpointObject } : {}),
          frontier: frontier ? encodeBase64(frontier) : null,
          rows
        })
      );
      if (this.roomGeneration !== generation || isPurged(sql)) {
        const toDelete = [`${prefix}/latest.json`];
        if (checkpointObject) toDelete.push(checkpointObject);
        await this.env.BLOBS.delete(toDelete).catch(() => {});
        return;
      }
      setMeta(sql, "backupSeq", String(head));
      setMeta(sql, "backupRev", rev);
      if (checkpointObject) {
        setMeta(sql, "backupCheckpointObject", checkpointObject);
      } else {
        sql.exec("DELETE FROM meta WHERE key = 'backupCheckpointObject'");
      }
      if (prevObject && prevObject !== checkpointObject) {
        await this.env.BLOBS.delete(prevObject).catch(() => {});
        if (this.roomGeneration !== generation || isPurged(sql)) return;
      }
    }
    if (this.roomGeneration !== generation || isPurged(sql)) return;
    if (headSeq(sql) === head && this.currentCheckpointRev() === rev) {
      setMeta(sql, "backupDirty", "0");
      sql.exec("DELETE FROM meta WHERE key='backupDue'");
      this.backupDueAt = null;
    } else if (getMeta(sql, "backupDirty") === "1") {
      const nextDue = Date.now() + DAY_MS;
      setMeta(sql, "backupDue", String(nextDue));
      this.backupDueAt = nextDue;
    }
  }
}

const send = (
  ws: WebSocket,
  type: (typeof FRAME)[keyof typeof FRAME],
  header: Record<string, unknown>,
  payload?: Uint8Array
): void => {
  try {
    const frame = encodeFrame(type, header, payload);
    ws.send(frame.buffer.slice(frame.byteOffset, frame.byteOffset + frame.byteLength) as ArrayBuffer);
  } catch {
  }
};

const json = (value: unknown, status = 200): Response =>
  new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json" }
  });

const parseRangeStart = (header: string | null): number | null => {
  const match = header?.match(/^bytes=(\d+)-$/);
  if (!match) return null;
  const start = Number(match[1]);
  return Number.isSafeInteger(start) && start > 0 ? start : null;
};

const encodeBase64 = (bytes: Uint8Array): string => {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(bin);
};

const ensureChatMultiplayer = (sql: SqlStorage): void => {
  sql.exec(
    "CREATE TABLE IF NOT EXISTS acl_members (user_id TEXT PRIMARY KEY, role TEXT NOT NULL)"
  );
  sql.exec(
    `CREATE TABLE IF NOT EXISTS comments (
      seq INTEGER PRIMARY KEY AUTOINCREMENT,
      id TEXT UNIQUE NOT NULL,
      chat_id TEXT NOT NULL,
      author_user_id TEXT NOT NULL,
      body TEXT NOT NULL,
      reply_to_message_id TEXT,
      mentions_json TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      edited_at INTEGER,
      deleted_at INTEGER,
      rev_seq INTEGER NOT NULL DEFAULT 0,
      anchor_json TEXT,
      resolved_at INTEGER,
      resolved_by_user_id TEXT,
      reopened_at INTEGER,
      reopened_by_user_id TEXT,
      reviewed_request_message_id TEXT,
      reviewed_result_message_id TEXT,
      reviewed_by_user_id TEXT,
      reviewed_at INTEGER
    )`
  );
  const commentColumns = new Set([...sql.exec("PRAGMA table_info(comments)")].map((col) => String(col.name)));
  const commentMigrations: ReadonlyArray<readonly [string, string]> = [
    ["rev_seq", "INTEGER NOT NULL DEFAULT 0"],
    ["anchor_json", "TEXT"],
    ["resolved_at", "INTEGER"],
    ["resolved_by_user_id", "TEXT"],
    ["reopened_at", "INTEGER"],
    ["reopened_by_user_id", "TEXT"],
    ["reviewed_request_message_id", "TEXT"],
    ["reviewed_result_message_id", "TEXT"],
    ["reviewed_by_user_id", "TEXT"],
    ["reviewed_at", "INTEGER"]
  ];
  for (const [col, def] of commentMigrations) {
    if (!commentColumns.has(col)) {
      sql.exec(`ALTER TABLE comments ADD COLUMN ${col} ${def}`);
    }
  }
  if (getMeta(sql, COMMENT_REV_SEQ_META) === undefined) {
    const row = sql
      .exec(
        "SELECT COALESCE(MAX(seq), 0) AS max_seq, COALESCE(MAX(rev_seq), 0) AS max_rev_seq FROM comments"
      )
      .toArray()[0] as { max_seq: number; max_rev_seq: number } | undefined;
    const baseline = Math.max(row?.max_seq ?? 0, row?.max_rev_seq ?? 0);
    if (baseline > 0) {
      setMeta(sql, COMMENT_REV_SEQ_META, String(baseline));
    }
  }
  sql.exec(
    `CREATE TABLE IF NOT EXISTS message_reactions (
      seq INTEGER PRIMARY KEY AUTOINCREMENT,
      rev_seq INTEGER NOT NULL DEFAULT 0,
      chat_id TEXT NOT NULL,
      message_id TEXT NOT NULL,
      user_id TEXT NOT NULL,
      emoji TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      removed_at INTEGER,
      UNIQUE(message_id, user_id, emoji)
    )`
  );
  sql.exec("CREATE INDEX IF NOT EXISTS idx_message_reactions_rev ON message_reactions(rev_seq)");
  if (getMeta(sql, REACTION_REV_SEQ_META) === undefined) {
    const row = sql
      .exec(
        "SELECT COALESCE(MAX(seq), 0) AS max_seq, COALESCE(MAX(rev_seq), 0) AS max_rev_seq FROM message_reactions"
      )
      .toArray()[0] as { max_seq: number; max_rev_seq: number } | undefined;
    const baseline = Math.max(row?.max_seq ?? 0, row?.max_rev_seq ?? 0);
    if (baseline > 0) {
      setMeta(sql, REACTION_REV_SEQ_META, String(baseline));
    }
  }
  sql.exec(
    `CREATE TABLE IF NOT EXISTS command_authors (
      command_id TEXT PRIMARY KEY,
      author_user_id TEXT NOT NULL,
      role TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      command_kind TEXT
    )`
  );
  try {
    sql.exec("ALTER TABLE command_authors ADD COLUMN command_kind TEXT");
  } catch {
  }
  sql.exec(
    `CREATE TABLE IF NOT EXISTS proposals (
      seq INTEGER PRIMARY KEY AUTOINCREMENT,
      rev_seq INTEGER NOT NULL DEFAULT 0,
      id TEXT UNIQUE NOT NULL,
      client_request_id TEXT,
      chat_id TEXT NOT NULL,
      author_user_id TEXT NOT NULL,
      title TEXT NOT NULL,
      rationale TEXT NOT NULL,
      test_evidence TEXT,
      base_message_id TEXT,
      base_head_seq INTEGER,
      base_branch TEXT,
      changes_json TEXT NOT NULL,
      status TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      updated_at INTEGER NOT NULL,
      decided_at INTEGER,
      decided_by_user_id TEXT,
      decision_note TEXT,
      applied_request_message_id TEXT,
      applied_result_message_id TEXT,
      applied_by_user_id TEXT,
      applied_at INTEGER
    )`
  );
  sql.exec("CREATE INDEX IF NOT EXISTS idx_proposals_rev ON proposals(rev_seq)");
  sql.exec(
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_proposals_author_client_req ON proposals(author_user_id, client_request_id) WHERE client_request_id IS NOT NULL"
  );
  if (getMeta(sql, PROPOSAL_REV_SEQ_META) === undefined) {
    const row = sql
      .exec("SELECT COALESCE(MAX(seq), 0) AS max_seq, COALESCE(MAX(rev_seq), 0) AS max_rev_seq FROM proposals")
      .toArray()[0] as { max_seq: number; max_rev_seq: number } | undefined;
    const baseline = Math.max(row?.max_seq ?? 0, row?.max_rev_seq ?? 0);
    if (baseline > 0) {
      setMeta(sql, PROPOSAL_REV_SEQ_META, String(baseline));
    }
  }
};

const nextCommentRevSeq = (sql: SqlStorage): number => {
  const row = sql
    .exec(
      "SELECT COALESCE(MAX(seq), 0) AS max_seq, COALESCE(MAX(rev_seq), 0) AS max_rev_seq FROM comments"
    )
    .toArray()[0] as { max_seq: number; max_rev_seq: number } | undefined;
  const storedRaw = Number(getMeta(sql, COMMENT_REV_SEQ_META) ?? "0");
  const stored = Number.isFinite(storedRaw) && storedRaw > 0 ? storedRaw : 0;
  const maxSeq = row?.max_seq ?? 0;
  const maxRevSeq = row?.max_rev_seq ?? 0;
  const next = Math.max(stored, maxSeq, maxRevSeq) + 1;
  setMeta(sql, COMMENT_REV_SEQ_META, String(next));
  return next;
};

const nextReactionRevSeq = (sql: SqlStorage): number => {
  const row = sql
    .exec(
      "SELECT COALESCE(MAX(seq), 0) AS max_seq, COALESCE(MAX(rev_seq), 0) AS max_rev_seq FROM message_reactions"
    )
    .toArray()[0] as { max_seq: number; max_rev_seq: number } | undefined;
  const storedRaw = Number(getMeta(sql, REACTION_REV_SEQ_META) ?? "0");
  const stored = Number.isFinite(storedRaw) && storedRaw > 0 ? storedRaw : 0;
  const maxSeq = row?.max_seq ?? 0;
  const maxRevSeq = row?.max_rev_seq ?? 0;
  const next = Math.max(stored, maxSeq, maxRevSeq) + 1;
  setMeta(sql, REACTION_REV_SEQ_META, String(next));
  return next;
};

const nextProposalRevSeq = (sql: SqlStorage): number => {
  const row = sql
    .exec("SELECT COALESCE(MAX(seq), 0) AS max_seq, COALESCE(MAX(rev_seq), 0) AS max_rev_seq FROM proposals")
    .toArray()[0] as { max_seq: number; max_rev_seq: number } | undefined;
  const storedRaw = Number(getMeta(sql, PROPOSAL_REV_SEQ_META) ?? "0");
  const stored = Number.isFinite(storedRaw) && storedRaw > 0 ? storedRaw : 0;
  const maxSeq = row?.max_seq ?? 0;
  const maxRevSeq = row?.max_rev_seq ?? 0;
  const next = Math.max(stored, maxSeq, maxRevSeq) + 1;
  setMeta(sql, PROPOSAL_REV_SEQ_META, String(next));
  return next;
};

const parseOptionalMultilineText = (
  raw: unknown,
  field: string,
  maxLen: number
): { ok: true; value: string | null } | { ok: false; message: string } => {
  if (raw === undefined || raw === null) return { ok: true, value: null };
  if (typeof raw !== "string") return { ok: false, message: `${field} must be a string.` };
  const trimmed = raw.trim();
  if (trimmed.length === 0) return { ok: true, value: null };
  if (trimmed.length > maxLen) return { ok: false, message: `${field} exceeds ${maxLen} characters.` };
  if (CONTROL_CHAR_RE.test(trimmed)) return { ok: false, message: `${field} contains invalid control characters.` };
  return { ok: true, value: trimmed };
};

const parseProposalCreateInput = (
  raw: Record<string, unknown>
):
  | {
      ok: true;
      id: string | null;
      clientRequestId: string | null;
      title: string;
      rationale: string;
      testEvidence: string | null;
      baseMessageId: string | null;
      baseHeadSeq: number | null;
      baseBranch: string | null;
      changes: ProposalChange[];
    }
  | { ok: false; message: string } => {
  let id: string | null = null;
  if (raw.id !== undefined && raw.id !== null) {
    if (typeof raw.id !== "string" || !PROPOSAL_ID_RE.test(raw.id)) {
      return { ok: false, message: "Invalid proposal id." };
    }
    id = raw.id;
  }
  let clientRequestId: string | null = null;
  if (raw.clientRequestId !== undefined && raw.clientRequestId !== null) {
    if (typeof raw.clientRequestId !== "string" || !PROPOSAL_ID_RE.test(raw.clientRequestId)) {
      return { ok: false, message: "Invalid clientRequestId." };
    }
    clientRequestId = raw.clientRequestId;
  }
  const titleRes = parseOptionalSingleLineText(raw.title, "title", MAX_PROPOSAL_TITLE_CHARS);
  if (!titleRes.ok || !titleRes.value) {
    return { ok: false, message: titleRes.ok ? "Proposal title is required." : titleRes.message };
  }
  const rationaleRes = parseOptionalMultilineText(raw.rationale, "rationale", MAX_PROPOSAL_RATIONALE_CHARS);
  if (!rationaleRes.ok || !rationaleRes.value) {
    return { ok: false, message: rationaleRes.ok ? "Proposal rationale is required." : rationaleRes.message };
  }
  const evidenceRes = parseOptionalMultilineText(raw.testEvidence, "testEvidence", MAX_PROPOSAL_EVIDENCE_CHARS);
  if (!evidenceRes.ok) return evidenceRes;

  let baseMessageId: string | null = null;
  if (raw.baseMessageId !== undefined && raw.baseMessageId !== null) {
    if (typeof raw.baseMessageId !== "string" || !MESSAGE_ID_RE.test(raw.baseMessageId)) {
      return { ok: false, message: "Invalid baseMessageId." };
    }
    baseMessageId = raw.baseMessageId;
  }
  let baseHeadSeq: number | null = null;
  if (raw.baseHeadSeq !== undefined && raw.baseHeadSeq !== null) {
    if (typeof raw.baseHeadSeq !== "number" || !Number.isSafeInteger(raw.baseHeadSeq) || raw.baseHeadSeq < 0) {
      return { ok: false, message: "baseHeadSeq must be a non-negative integer." };
    }
    baseHeadSeq = raw.baseHeadSeq;
  }
  const branchRes = parseOptionalSingleLineText(raw.baseBranch, "baseBranch", 128);
  if (!branchRes.ok) return branchRes;
  if (branchRes.value && PRIVATE_PATH_OR_URL_RE.test(branchRes.value)) {
    return { ok: false, message: "Invalid baseBranch." };
  }

  if (!Array.isArray(raw.changes) || raw.changes.length === 0 || raw.changes.length > MAX_PROPOSAL_CHANGES) {
    return { ok: false, message: `Proposal requires 1 to ${MAX_PROPOSAL_CHANGES} explicit changes.` };
  }
  const changes: ProposalChange[] = [];
  for (let i = 0; i < raw.changes.length; i += 1) {
    const item = raw.changes[i];
    if (!isPlainObject(item) || (item.kind !== "diff" && item.kind !== "note")) {
      return { ok: false, message: `changes[${i}] must have kind 'diff' or 'note'.` };
    }
    const chId =
      typeof item.id === "string" && PROPOSAL_ID_RE.test(item.id) ? item.id : `chg_${i + 1}`;
    if (item.kind === "diff") {
      if (typeof item.filePath !== "string" || !isSafeWorkspaceRelativePath(item.filePath)) {
        return { ok: false, message: `changes[${i}].filePath must be a safe workspace-relative path.` };
      }
      const hunkRes = parseOptionalSingleLineText(item.hunkHeader, `changes[${i}].hunkHeader`, MAX_ANCHOR_HUNK_CHARS);
      if (!hunkRes.ok) return hunkRes;
      const diffRes = parseOptionalMultilineText(item.diffText, `changes[${i}].diffText`, MAX_PROPOSAL_DIFF_CHARS);
      if (!diffRes.ok || !diffRes.value) {
        return { ok: false, message: diffRes.ok ? `changes[${i}].diffText is required.` : diffRes.message };
      }
      const added =
        typeof item.added === "number" && Number.isSafeInteger(item.added) && item.added >= 0
          ? item.added
          : undefined;
      const removed =
        typeof item.removed === "number" && Number.isSafeInteger(item.removed) && item.removed >= 0
          ? item.removed
          : undefined;
      changes.push({
        id: chId,
        kind: "diff",
        filePath: item.filePath,
        ...(hunkRes.value !== null ? { hunkHeader: hunkRes.value } : {}),
        diffText: diffRes.value,
        ...(added !== undefined ? { added } : {}),
        ...(removed !== undefined ? { removed } : {})
      });
    } else {
      const noteTitle = parseOptionalSingleLineText(item.title, `changes[${i}].title`, 160);
      if (!noteTitle.ok) return noteTitle;
      const contentRes = parseOptionalMultilineText(item.content, `changes[${i}].content`, MAX_PROPOSAL_NOTE_CHARS);
      if (!contentRes.ok || !contentRes.value) {
        return { ok: false, message: contentRes.ok ? `changes[${i}].content is required.` : contentRes.message };
      }
      changes.push({
        id: chId,
        kind: "note",
        ...(noteTitle.value !== null ? { title: noteTitle.value } : {}),
        content: contentRes.value
      });
    }
  }
  return {
    ok: true,
    id,
    clientRequestId,
    title: titleRes.value,
    rationale: rationaleRes.value,
    testEvidence: evidenceRes.value,
    baseMessageId,
    baseHeadSeq,
    baseBranch: branchRes.value,
    changes
  };
};

const proposalCreateMatchesExisting = (
  existing: SessionProposal,
  parsed: Extract<ReturnType<typeof parseProposalCreateInput>, { ok: true }>
): boolean =>
  existing.title === parsed.title &&
  existing.rationale === parsed.rationale &&
  (existing.testEvidence ?? null) === parsed.testEvidence &&
  (existing.baseMessageId ?? null) === parsed.baseMessageId &&
  (existing.baseHeadSeq ?? null) === parsed.baseHeadSeq &&
  (existing.baseBranch ?? null) === parsed.baseBranch &&
  JSON.stringify(existing.changes) === JSON.stringify(parsed.changes);

const toSessionProposal = (row: ProposalRow): SessionProposal => {
  let changes: ProposalChange[] = [];
  try {
    const parsed = JSON.parse(row.changes_json);
    if (Array.isArray(parsed)) changes = parsed as ProposalChange[];
  } catch {
  }
  const status: ProposalStatus =
    row.status === "accepted" || row.status === "declined" || row.status === "applied" ? row.status : "open";
  return {
    seq: row.seq,
    revSeq: row.rev_seq && row.rev_seq > 0 ? row.rev_seq : row.seq,
    id: row.id,
    chatId: row.chat_id,
    authorUserId: row.author_user_id,
    title: row.title,
    rationale: row.rationale,
    testEvidence: row.test_evidence ?? null,
    baseMessageId: row.base_message_id ?? null,
    baseHeadSeq: row.base_head_seq ?? null,
    baseBranch: row.base_branch ?? null,
    changes,
    status,
    createdAt: row.created_at,
    updatedAt: row.updated_at,
    decidedAt: row.decided_at ?? null,
    decidedByUserId: row.decided_by_user_id ?? null,
    decisionNote: row.decision_note ?? null,
    appliedRequestMessageId: row.applied_request_message_id ?? null,
    appliedResultMessageId: row.applied_result_message_id ?? null,
    appliedByUserId: row.applied_by_user_id ?? null,
    appliedAt: row.applied_at ?? null
  };
};

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const parseOptionalSingleLineText = (
  raw: unknown,
  field: string,
  maxLen: number
): { ok: true; value: string | null } | { ok: false; message: string } => {
  if (raw === undefined || raw === null) return { ok: true, value: null };
  if (typeof raw !== "string") return { ok: false, message: `${field} must be a string.` };
  const trimmed = raw.trim();
  if (trimmed.length === 0) return { ok: true, value: null };
  if (trimmed.length > maxLen || SINGLE_LINE_CONTROL_RE.test(trimmed)) {
    return { ok: false, message: `Invalid ${field}.` };
  }
  return { ok: true, value: trimmed };
};

const parseOptionalExcerpt = (
  raw: unknown
): { ok: true; value: string | null } | { ok: false; message: string } => {
  if (raw === undefined || raw === null) return { ok: true, value: null };
  if (typeof raw !== "string") return { ok: false, message: "anchor.excerpt must be a string." };
  const trimmed = raw.trim();
  if (trimmed.length === 0) return { ok: true, value: null };
  if (trimmed.length > MAX_ANCHOR_EXCERPT_CHARS || CONTROL_CHAR_RE.test(trimmed)) {
    return { ok: false, message: "Invalid anchor.excerpt." };
  }
  return { ok: true, value: trimmed };
};

const isSafeWorkspaceRelativePath = (rawPath: string): boolean => {
  if (!rawPath || rawPath.includes("\\") || rawPath.includes("//")) return false;
  if (rawPath.startsWith("/") || rawPath.startsWith("~") || /^[A-Za-z]:/.test(rawPath)) return false;
  for (const seg of rawPath.split("/")) {
    if (seg === "" || seg === "." || seg === "..") return false;
  }
  return true;
};

const parseCommentAnchor = (
  raw: unknown
): { ok: true; anchor: CommentAnchor | null } | { ok: false; message: string } => {
  if (raw === undefined || raw === null) return { ok: true, anchor: null };
  if (!isPlainObject(raw) || typeof raw.kind !== "string") {
    return { ok: false, message: "Invalid comment anchor." };
  }
  const revision = parseOptionalSingleLineText(raw.revision, "anchor.revision", MAX_ANCHOR_REV_CHARS);
  if (!revision.ok) return revision;
  const excerpt = parseOptionalExcerpt(raw.excerpt);
  if (!excerpt.ok) return excerpt;

  if (raw.kind === "message") {
    if (typeof raw.messageId !== "string" || !MESSAGE_ID_RE.test(raw.messageId)) {
      return { ok: false, message: "Invalid message anchor messageId." };
    }
    let startOffset: number | null = null;
    if (raw.startOffset !== undefined && raw.startOffset !== null) {
      if (typeof raw.startOffset !== "number" || !Number.isSafeInteger(raw.startOffset) || raw.startOffset < 0) {
        return { ok: false, message: "Invalid anchor.startOffset." };
      }
      startOffset = raw.startOffset;
    }
    let endOffset: number | null = null;
    if (raw.endOffset !== undefined && raw.endOffset !== null) {
      if (typeof raw.endOffset !== "number" || !Number.isSafeInteger(raw.endOffset) || raw.endOffset < 0) {
        return { ok: false, message: "Invalid anchor.endOffset." };
      }
      endOffset = raw.endOffset;
    }
    if (startOffset !== null && endOffset !== null && endOffset < startOffset) {
      return { ok: false, message: "anchor.endOffset must be >= anchor.startOffset." };
    }
    return {
      ok: true,
      anchor: {
        kind: "message",
        messageId: raw.messageId,
        ...(excerpt.value !== null ? { excerpt: excerpt.value } : {}),
        ...(startOffset !== null ? { startOffset } : {}),
        ...(endOffset !== null ? { endOffset } : {}),
        ...(revision.value !== null ? { revision: revision.value } : {})
      }
    };
  }

  if (raw.kind === "code" || raw.kind === "diff") {
    const filePath = parseOptionalSingleLineText(raw.filePath, "anchor.filePath", MAX_ANCHOR_PATH_CHARS);
    if (!filePath.ok || filePath.value === null) {
      return { ok: false, message: filePath.ok ? "anchor.filePath is required." : filePath.message };
    }
    if (!isSafeWorkspaceRelativePath(filePath.value)) {
      return { ok: false, message: "anchor.filePath must be a workspace-relative path." };
    }
    if (typeof raw.startLine !== "number" || !Number.isSafeInteger(raw.startLine) || raw.startLine < 1) {
      return { ok: false, message: "anchor.startLine must be a positive integer." };
    }
    let endLine: number | null = null;
    if (raw.endLine !== undefined && raw.endLine !== null) {
      if (
        typeof raw.endLine !== "number" ||
        !Number.isSafeInteger(raw.endLine) ||
        raw.endLine < raw.startLine
      ) {
        return { ok: false, message: "anchor.endLine must be an integer >= startLine." };
      }
      endLine = raw.endLine;
    }
    if (raw.kind === "code") {
      return {
        ok: true,
        anchor: {
          kind: "code",
          filePath: filePath.value,
          startLine: raw.startLine,
          ...(endLine !== null ? { endLine } : {}),
          ...(revision.value !== null ? { revision: revision.value } : {}),
          ...(excerpt.value !== null ? { excerpt: excerpt.value } : {})
        }
      };
    }
    let side: CommentDiffSide | null = null;
    if (raw.side !== undefined && raw.side !== null) {
      if (raw.side !== "old" && raw.side !== "new" && raw.side !== "context") {
        return { ok: false, message: "Invalid diff anchor side." };
      }
      side = raw.side;
    }
    const hunkHeader = parseOptionalSingleLineText(raw.hunkHeader, "anchor.hunkHeader", MAX_ANCHOR_HUNK_CHARS);
    if (!hunkHeader.ok) return hunkHeader;
    return {
      ok: true,
      anchor: {
        kind: "diff",
        filePath: filePath.value,
        startLine: raw.startLine,
        ...(endLine !== null ? { endLine } : {}),
        ...(side !== null ? { side } : {}),
        ...(hunkHeader.value !== null ? { hunkHeader: hunkHeader.value } : {}),
        ...(revision.value !== null ? { revision: revision.value } : {}),
        ...(excerpt.value !== null ? { excerpt: excerpt.value } : {})
      }
    };
  }

  if (raw.kind === "preview") {
    const previewId = parseOptionalSingleLineText(raw.previewId, "anchor.previewId", 128);
    if (!previewId.ok) return previewId;
    const url = parseOptionalSingleLineText(raw.url, "anchor.url", MAX_ANCHOR_URL_CHARS);
    if (!url.ok) return url;
    if (
      url.value !== null &&
      !/^(https?:\/\/|\/)/i.test(url.value)
    ) {
      return { ok: false, message: "anchor.url must use http(s) or a relative path." };
    }
    const selector = parseOptionalSingleLineText(raw.selector, "anchor.selector", MAX_ANCHOR_SELECTOR_CHARS);
    if (!selector.ok) return selector;
    const label = parseOptionalSingleLineText(raw.label, "anchor.label", MAX_ANCHOR_LABEL_CHARS);
    if (!label.ok) return label;
    if (!previewId.value && !url.value && !selector.value && !label.value) {
      return { ok: false, message: "Preview anchor requires at least one stable identifier." };
    }
    let x: number | null = null;
    if (raw.x !== undefined && raw.x !== null) {
      if (typeof raw.x !== "number" || !Number.isFinite(raw.x) || raw.x < 0 || raw.x > 1) {
        return { ok: false, message: "anchor.x must be a number in [0, 1]." };
      }
      x = raw.x;
    }
    let y: number | null = null;
    if (raw.y !== undefined && raw.y !== null) {
      if (typeof raw.y !== "number" || !Number.isFinite(raw.y) || raw.y < 0 || raw.y > 1) {
        return { ok: false, message: "anchor.y must be a number in [0, 1]." };
      }
      y = raw.y;
    }
    return {
      ok: true,
      anchor: {
        kind: "preview",
        ...(previewId.value !== null ? { previewId: previewId.value } : {}),
        ...(url.value !== null ? { url: url.value } : {}),
        ...(selector.value !== null ? { selector: selector.value } : {}),
        ...(label.value !== null ? { label: label.value } : {}),
        ...(excerpt.value !== null ? { excerpt: excerpt.value } : {}),
        ...(x !== null ? { x } : {}),
        ...(y !== null ? { y } : {}),
        ...(revision.value !== null ? { revision: revision.value } : {})
      }
    };
  }

  return { ok: false, message: "Unsupported anchor kind." };
};

const parseReactionInput = (
  raw: Record<string, unknown>,
  defaultAction: "add" | "remove"
):
  | { ok: true; messageId: string; emoji: string; action: "add" | "remove" }
  | { ok: false; message: string } => {
  const messageId = raw.messageId;
  if (typeof messageId !== "string" || !MESSAGE_ID_RE.test(messageId)) {
    return { ok: false, message: "Invalid messageId." };
  }
  const emojiRaw = raw.emoji;
  if (typeof emojiRaw !== "string") {
    return { ok: false, message: "Invalid reaction emoji." };
  }
  const emoji = emojiRaw.trim();
  const emojiBytes = textEncoder.encode(emoji).byteLength;
  if (
    emoji.length === 0 ||
    emojiBytes > MAX_REACTION_EMOJI_BYTES ||
    /\s/.test(emoji) ||
    SINGLE_LINE_CONTROL_RE.test(emoji)
  ) {
    return { ok: false, message: "Invalid reaction emoji." };
  }
  let action = defaultAction;
  if (raw.action !== undefined) {
    if (raw.action !== "add" && raw.action !== "remove") {
      return { ok: false, message: "Invalid reaction action." };
    }
    action = raw.action;
  }
  return { ok: true, messageId, emoji, action };
};

const parseMentions = (
  raw: unknown
): { ok: true; mentions: string[] } | { ok: false; message: string } => {
  if (raw === undefined || raw === null) return { ok: true, mentions: [] };
  if (!Array.isArray(raw) || raw.length > MAX_COMMENT_MENTIONS) {
    return { ok: false, message: "Invalid mentions list." };
  }
  const unique: string[] = [];
  const seen = new Set<string>();
  for (const item of raw) {
    if (typeof item !== "string" || !USER_ID_RE.test(item)) {
      return { ok: false, message: "Invalid userId in mentions." };
    }
    if (!seen.has(item)) {
      seen.add(item);
      unique.push(item);
    }
  }
  return { ok: true, mentions: unique };
};

const toSessionComment = (row: CommentRow): SessionComment => {
  let mentions: string[] = [];
  try {
    const parsed = JSON.parse(row.mentions_json) as unknown;
    if (Array.isArray(parsed)) {
      mentions = parsed.filter((m): m is string => typeof m === "string");
    }
  } catch {
  }
  let anchor: CommentAnchor | null = null;
  if (typeof row.anchor_json === "string" && row.anchor_json.length > 0) {
    try {
      const parsed = parseCommentAnchor(JSON.parse(row.anchor_json));
      if (parsed.ok) anchor = parsed.anchor;
    } catch {
    }
  }
  return {
    seq: row.seq,
    revSeq: typeof row.rev_seq === "number" && row.rev_seq > 0 ? row.rev_seq : row.seq,
    id: row.id,
    chatId: row.chat_id,
    authorUserId: row.author_user_id,
    body: row.body,
    replyToMessageId: row.reply_to_message_id,
    mentions,
    createdAt: row.created_at,
    editedAt: row.edited_at,
    deletedAt: row.deleted_at,
    ...(anchor ? { anchor } : {}),
    resolvedAt: row.resolved_at ?? null,
    resolvedByUserId: row.resolved_by_user_id ?? null,
    ...(row.reopened_at !== null && row.reopened_at !== undefined ? { reopenedAt: row.reopened_at } : {}),
    ...(row.reopened_by_user_id ? { reopenedByUserId: row.reopened_by_user_id } : {}),
    ...(row.reviewed_request_message_id ? { reviewedRequestMessageId: row.reviewed_request_message_id } : {}),
    ...(row.reviewed_result_message_id ? { reviewedResultMessageId: row.reviewed_result_message_id } : {}),
    ...(row.reviewed_by_user_id ? { reviewedByUserId: row.reviewed_by_user_id } : {}),
    ...(row.reviewed_at !== null && row.reviewed_at !== undefined ? { reviewedAt: row.reviewed_at } : {})
  };
};

const toMessageReaction = (row: ReactionRow): MessageReaction => ({
  seq: row.seq,
  revSeq: typeof row.rev_seq === "number" && row.rev_seq > 0 ? row.rev_seq : row.seq,
  chatId: row.chat_id,
  messageId: row.message_id,
  userId: row.user_id,
  emoji: row.emoji,
  createdAt: row.created_at,
  removedAt: row.removed_at
});

const decodeBase64 = (text: string): Uint8Array | undefined => {
  try {
    const bin = atob(text);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  } catch {
    return undefined;
  }
};

const POINTER_TTL_DEFAULT_MS = 4_500;
const POINTER_TTL_MIN_MS = 500;
const POINTER_TTL_MAX_MS = 6_000;
const PRESENCE_ID_RE = /^[A-Za-z0-9._:@-]{1,128}$/;
const PRIVATE_PATH_OR_URL_RE =
  /(?:[a-zA-Z][a-zA-Z0-9+.-]*:\/\/|(?:^|[\s"'`])(?:\/Users\/|\/home\/|\/var\/|\/tmp\/|\/etc\/|\/private\/|[A-Za-z]:\\|\\\\))/;

const isSafePresenceId = (raw: unknown): raw is string =>
  typeof raw === "string" &&
  PRESENCE_ID_RE.test(raw) &&
  !raw.includes("..") &&
  !PRIVATE_PATH_OR_URL_RE.test(raw);

const normalizeSafePreviewPath = (raw: unknown): string | null => {
  if (typeof raw !== "string") return null;
  if (raw.length === 0 || raw.length > 256) return null;
  if (!raw.startsWith("/") || raw.startsWith("//")) return null;
  if (/[\x00-\x1f\x7f\s\\?#]/.test(raw) || raw.includes("://") || raw.includes("//")) return null;
  if (/%2e|%2f|%5c|%00/i.test(raw)) return null;
  const parts = raw.split("/").filter((s) => s.length > 0);
  if (parts.some((seg) => seg === "." || seg === "..")) return null;
  const normalized = parts.length === 0 ? "/" : `/${parts.join("/")}`;
  if (PRIVATE_PATH_OR_URL_RE.test(normalized)) return null;
  return normalized;
};

const sanitizeSafeShortText = (raw: unknown, maxLen: number): string | undefined => {
  if (typeof raw !== "string") return undefined;
  const trimmed = raw.trim();
  if (trimmed.length === 0 || trimmed.length > maxLen) return undefined;
  if (/[\x00-\x1f\x7f]/.test(trimmed)) return undefined;
  if (PRIVATE_PATH_OR_URL_RE.test(trimmed)) return undefined;
  return trimmed;
};

const sanitizePresenceViewport = (raw: unknown, now: number): PresenceViewport | null => {
  if (!isPlainObject(raw) || typeof raw.kind !== "string") return null;
  const kind = raw.kind;
  if (kind !== "message" && kind !== "diff" && kind !== "preview" && kind !== "code") return null;

  const revision =
    raw.revision !== undefined && raw.revision !== null
      ? sanitizeSafeShortText(raw.revision, 128)
      : undefined;
  if (raw.revision !== undefined && raw.revision !== null && !revision) return null;

  const line =
    raw.line !== undefined && raw.line !== null
      ? typeof raw.line === "number" && Number.isSafeInteger(raw.line) && raw.line >= 1 && raw.line <= 1_000_000
        ? raw.line
        : null
      : undefined;
  if (line === null) return null;

  const seq =
    raw.seq !== undefined && raw.seq !== null
      ? typeof raw.seq === "number" && Number.isSafeInteger(raw.seq) && raw.seq >= 0
        ? raw.seq
        : null
      : undefined;
  if (seq === null) return null;

  if (kind === "message") {
    if (typeof raw.messageId !== "string" || !MESSAGE_ID_RE.test(raw.messageId)) return null;
    return {
      kind,
      messageId: raw.messageId,
      ...(revision ? { revision } : {}),
      ...(seq !== undefined ? { seq } : {}),
      updatedAt: now
    };
  }

  if (kind === "preview") {
    if (!isSafePresenceId(raw.previewId)) return null;
    const previewPath =
      raw.previewPath !== undefined && raw.previewPath !== null
        ? normalizeSafePreviewPath(raw.previewPath)
        : undefined;
    if (previewPath === null) return null;
    return {
      kind,
      previewId: raw.previewId,
      ...(previewPath ? { previewPath } : {}),
      ...(revision ? { revision } : {}),
      ...(seq !== undefined ? { seq } : {}),
      updatedAt: now
    };
  }

  if (kind === "code") {
    if (typeof raw.filePath !== "string" || !isSafeWorkspaceRelativePath(raw.filePath)) return null;
    return {
      kind,
      filePath: raw.filePath,
      ...(line !== undefined ? { line } : {}),
      ...(revision ? { revision } : {}),
      ...(seq !== undefined ? { seq } : {}),
      updatedAt: now
    };
  }

  // kind === "diff"
  const messageId =
    raw.messageId !== undefined && raw.messageId !== null
      ? typeof raw.messageId === "string" && MESSAGE_ID_RE.test(raw.messageId)
        ? raw.messageId
        : null
      : undefined;
  if (messageId === null) return null;
  const artifactId =
    raw.artifactId !== undefined && raw.artifactId !== null
      ? isSafePresenceId(raw.artifactId)
        ? raw.artifactId
        : null
      : undefined;
  if (artifactId === null) return null;
  const filePath =
    raw.filePath !== undefined && raw.filePath !== null
      ? typeof raw.filePath === "string" && isSafeWorkspaceRelativePath(raw.filePath)
        ? raw.filePath
        : null
      : undefined;
  if (filePath === null) return null;
  const hunkHeader =
    raw.hunkHeader !== undefined && raw.hunkHeader !== null
      ? sanitizeSafeShortText(raw.hunkHeader, 128)
      : undefined;
  if (raw.hunkHeader !== undefined && raw.hunkHeader !== null && !hunkHeader) return null;
  if (!messageId && !artifactId && !filePath) return null;
  return {
    kind,
    ...(messageId ? { messageId } : {}),
    ...(artifactId ? { artifactId } : {}),
    ...(filePath ? { filePath } : {}),
    ...(hunkHeader ? { hunkHeader } : {}),
    ...(line !== undefined ? { line } : {}),
    ...(revision ? { revision } : {}),
    ...(seq !== undefined ? { seq } : {}),
    updatedAt: now
  };
};

const sanitizePresencePointer = (raw: unknown, now: number): PresencePointer | null => {
  if (!isPlainObject(raw) || (raw.kind !== "preview" && raw.kind !== "diff")) return null;
  if (!isSafePresenceId(raw.targetId)) return null;
  if (
    typeof raw.x !== "number" ||
    !Number.isFinite(raw.x) ||
    raw.x < 0 ||
    raw.x > 1 ||
    typeof raw.y !== "number" ||
    !Number.isFinite(raw.y) ||
    raw.y < 0 ||
    raw.y > 1
  ) {
    return null;
  }

  let subtarget: string | undefined;
  if (raw.subtarget !== undefined && raw.subtarget !== null) {
    if (raw.kind === "preview") {
      const normalized = normalizeSafePreviewPath(raw.subtarget);
      if (!normalized) return null;
      subtarget = normalized;
    } else {
      if (typeof raw.subtarget !== "string" || !isSafeWorkspaceRelativePath(raw.subtarget)) return null;
      subtarget = raw.subtarget;
    }
  }

  const revision =
    raw.revision !== undefined && raw.revision !== null
      ? sanitizeSafeShortText(raw.revision, 128)
      : undefined;
  if (raw.revision !== undefined && raw.revision !== null && !revision) return null;

  const label =
    raw.label !== undefined && raw.label !== null ? sanitizeSafeShortText(raw.label, 48) : undefined;
  if (raw.label !== undefined && raw.label !== null && !label) return null;

  let rect: PresenceNormalizedRect | undefined;
  if (raw.rect !== undefined && raw.rect !== null) {
    if (!isPlainObject(raw.rect)) return null;
    const { x, y, w, h } = raw.rect;
    if (
      typeof x !== "number" ||
      typeof y !== "number" ||
      typeof w !== "number" ||
      typeof h !== "number" ||
      !Number.isFinite(x) ||
      !Number.isFinite(y) ||
      !Number.isFinite(w) ||
      !Number.isFinite(h) ||
      x < 0 ||
      x > 1 ||
      y < 0 ||
      y > 1 ||
      w <= 0 ||
      h <= 0 ||
      w > 1 ||
      h > 1
    ) {
      return null;
    }
    rect = {
      x,
      y,
      w: Math.min(w, Math.max(0, 1 - x)),
      h: Math.min(h, Math.max(0, 1 - y))
    };
  }

  let seq = 0;
  if (raw.seq !== undefined && raw.seq !== null) {
    if (typeof raw.seq !== "number" || !Number.isSafeInteger(raw.seq) || raw.seq < 0) return null;
    seq = raw.seq;
  }

  let ttl = POINTER_TTL_DEFAULT_MS;
  if (typeof raw.ttlMs === "number" && Number.isFinite(raw.ttlMs)) {
    ttl = Math.min(POINTER_TTL_MAX_MS, Math.max(POINTER_TTL_MIN_MS, Math.floor(raw.ttlMs)));
  } else if (typeof raw.expiresAt === "number" && Number.isFinite(raw.expiresAt)) {
    const requested = raw.expiresAt - now;
    ttl = Math.min(POINTER_TTL_MAX_MS, Math.max(POINTER_TTL_MIN_MS, Math.floor(requested)));
  }

  return {
    kind: raw.kind,
    targetId: raw.targetId,
    ...(subtarget ? { subtarget } : {}),
    ...(revision ? { revision } : {}),
    x: raw.x,
    y: raw.y,
    ...(rect ? { rect } : {}),
    ...(label ? { label } : {}),
    seq,
    expiresAt: now + ttl
  };
};

const MAX_TYPING_DRAFT_CHARS = 240;

const sanitizeTypingDraft = (raw: unknown): string | undefined => {
  if (typeof raw !== "string") return undefined;
  const cleaned = raw
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, "")
    .replace(/\s+/g, " ")
    .trim();
  if (cleaned === "") return undefined;
  return cleaned.length > MAX_TYPING_DRAFT_CHARS
    ? cleaned.slice(0, MAX_TYPING_DRAFT_CHARS)
    : cleaned;
};

const encodePresencePayload = (
  viewport: PresenceViewport | undefined,
  pointer: PresencePointer | undefined,
  clearViewport = false,
  clearPointer = false,
  openDoor?: boolean,
  typingDraft?: string,
  clearTypingDraft = false
): Uint8Array => {
  const obj: Record<string, unknown> = {};
  if (viewport) {
    obj.viewport = viewport;
  } else if (clearViewport) {
    obj.viewport = null;
  }
  if (pointer) {
    obj.pointer = pointer;
  } else if (clearPointer) {
    obj.pointer = null;
  }
  if (openDoor !== undefined) {
    obj.openDoor = openDoor;
  }
  if (typingDraft) {
    obj.typingDraft = typingDraft;
  } else if (clearTypingDraft) {
    obj.typingDraft = null;
  }
  if (Object.keys(obj).length === 0) return new Uint8Array(0);
  return textEncoder.encode(JSON.stringify(obj));
};
