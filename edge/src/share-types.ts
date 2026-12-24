export type HostKind = "local" | "personal_cloud" | "org_cloud";
export type OwnerDrivenReason =
  | "antigravity_consumer_oauth"
  | "codex_consumer_oauth"
  | "claude_consumer_oauth"
  | "unverified_provider_auth";
export type OrgShareRole = "none" | "viewer" | "driver";
export type ShareMemberRole = "viewer" | "driver";
export type ShareRole = "owner" | "driver" | "viewer";
export type PresenceState = "viewing" | "typing" | "commenting" | "left";

export interface ShareMemberRecord {
  readonly userId: string;
  readonly role: ShareMemberRole;
  readonly invitedBy: string;
  readonly createdAt: number;
}

export interface ShareRecord {
  readonly chatId: string;
  readonly rootChatId: string;
  readonly orgId: string;
  readonly ownerUserId: string;
  readonly hostDeviceId: string;
  readonly hostKind: HostKind;
  readonly spaceId: string | null;
  readonly repoId: string | null;
  readonly githubRepo: string | null;
  readonly branch: string | null;
  readonly title: string;
  readonly orgRole: OrgShareRole;
  readonly localTerminalOptIn: boolean;
  readonly localWriteOptIn: boolean;
  readonly ownerOnlyApprovals: boolean;
  readonly frozen: boolean;
  readonly archived: boolean;
  readonly aclVersion: number;
  readonly updatedAt: number;
  readonly role: ShareRole;
  readonly members: ShareMemberRecord[];
  readonly supportsControlGrants?: boolean;
  readonly ownerDrivenReason?: OwnerDrivenReason | null;
}

export type CommentDiffSide = "old" | "new" | "context";

export type CommentAnchor =
  | {
      readonly kind: "message";
      readonly messageId: string;
      readonly excerpt?: string | null;
      readonly startOffset?: number | null;
      readonly endOffset?: number | null;
      readonly revision?: string | null;
    }
  | {
      readonly kind: "code";
      readonly filePath: string;
      readonly startLine: number;
      readonly endLine?: number | null;
      readonly revision?: string | null;
      readonly excerpt?: string | null;
    }
  | {
      readonly kind: "diff";
      readonly filePath: string;
      readonly startLine: number;
      readonly endLine?: number | null;
      readonly side?: CommentDiffSide | null;
      readonly hunkHeader?: string | null;
      readonly revision?: string | null;
      readonly excerpt?: string | null;
    }
  | {
      readonly kind: "preview";
      readonly previewId?: string | null;
      readonly url?: string | null;
      readonly selector?: string | null;
      readonly label?: string | null;
      readonly excerpt?: string | null;
      readonly x?: number | null;
      readonly y?: number | null;
      readonly revision?: string | null;
    };

export interface SessionComment {
  readonly seq: number;
  readonly revSeq?: number;
  readonly id: string;
  readonly chatId: string;
  readonly authorUserId: string;
  readonly body: string;
  readonly replyToMessageId: string | null;
  readonly mentions: string[];
  readonly createdAt: number;
  readonly editedAt: number | null;
  readonly deletedAt: number | null;
  readonly anchor?: CommentAnchor | null;
  readonly resolvedAt?: number | null;
  readonly resolvedByUserId?: string | null;
  readonly reopenedAt?: number | null;
  readonly reopenedByUserId?: string | null;
  readonly reviewedRequestMessageId?: string | null;
  readonly reviewedResultMessageId?: string | null;
  readonly reviewedByUserId?: string | null;
  readonly reviewedAt?: number | null;
}

export interface MessageReaction {
  readonly seq: number;
  readonly revSeq: number;
  readonly chatId: string;
  readonly messageId: string;
  readonly userId: string;
  readonly emoji: string;
  readonly createdAt: number;
  readonly removedAt: number | null;
}

export type ProposalStatus = "open" | "accepted" | "declined" | "applied";

export type ProposalChange =
  | {
      readonly id: string;
      readonly kind: "diff";
      readonly filePath: string;
      readonly hunkHeader?: string | null;
      readonly diffText: string;
      readonly added?: number;
      readonly removed?: number;
    }
  | {
      readonly id: string;
      readonly kind: "note";
      readonly title?: string | null;
      readonly content: string;
    };

export interface SessionProposal {
  readonly seq: number;
  readonly revSeq: number;
  readonly id: string;
  readonly chatId: string;
  readonly authorUserId: string;
  readonly title: string;
  readonly rationale: string;
  readonly testEvidence: string | null;
  readonly baseMessageId: string | null;
  readonly baseHeadSeq: number | null;
  readonly baseBranch: string | null;
  readonly changes: ProposalChange[];
  readonly status: ProposalStatus;
  readonly createdAt: number;
  readonly updatedAt: number;
  readonly decidedAt: number | null;
  readonly decidedByUserId: string | null;
  readonly decisionNote: string | null;
  readonly appliedRequestMessageId: string | null;
  readonly appliedResultMessageId: string | null;
  readonly appliedByUserId: string | null;
  readonly appliedAt: number | null;
}

export type PresenceViewportKind = "message" | "diff" | "preview" | "code";

export interface PresenceViewport {
  readonly kind: PresenceViewportKind;
  readonly messageId?: string;
  readonly artifactId?: string;
  readonly filePath?: string;
  readonly previewId?: string;
  readonly previewPath?: string;
  readonly hunkHeader?: string;
  readonly line?: number;
  readonly revision?: string;
  readonly seq?: number;
  readonly updatedAt: number;
}

export type PresencePointerKind = "preview" | "diff";

export interface PresenceNormalizedRect {
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

export interface PresencePointer {
  readonly kind: PresencePointerKind;
  readonly targetId: string;
  readonly subtarget?: string;
  readonly revision?: string;
  readonly x: number;
  readonly y: number;
  readonly rect?: PresenceNormalizedRect;
  readonly label?: string;
  readonly seq: number;
  readonly expiresAt: number;
}

export interface PresenceMember {
  readonly userId: string;
  readonly deviceId: string;
  readonly state: PresenceState;
  readonly role: ShareRole;
  readonly updatedAt: number;
  readonly viewport?: PresenceViewport;
  readonly pointer?: PresencePointer;
  readonly openDoor?: boolean;
  readonly typingDraft?: string;
}

export type NotificationKind = "mention" | "share_invited" | "review_request" | "pending_decision";
export type PendingDecisionKind = "approval" | "question" | "control_request";

export type ControlGrantScope = "one_turn" | "fifteen_minutes" | "session";
export type ControlGrantStatus = "pending" | "approved" | "declined" | "revoked" | "expired";
export type ControlGrantExpireReason =
  | "turn_consumed"
  | "time_elapsed"
  | "superseded"
  | "share_frozen"
  | "share_archived"
  | "share_deleted"
  | "role_changed"
  | "membership_revoked"
  | "policy_denied"
  | "host_incompatible";

export interface ControlGrant {
  readonly seq: number;
  readonly revSeq: number;
  readonly id: string;
  readonly chatId: string;
  readonly requesterUserId: string;
  readonly scope: ControlGrantScope;
  readonly status: ControlGrantStatus;
  readonly reason: string | null;
  readonly createdAt: number;
  readonly updatedAt: number;
  readonly decidedAt: number | null;
  readonly decidedByUserId: string | null;
  readonly decisionNote: string | null;
  readonly expiresAt: number | null;
  readonly maxTurns: number | null;
  readonly usedTurns: number;
  readonly consumedCommandId: string | null;
  readonly revokedAt: number | null;
  readonly revokedByUserId: string | null;
  readonly expireReason: ControlGrantExpireReason | null;
}

export interface ControlCommandAuthResult {
  readonly allowed: boolean;
  readonly statusCode: number;
  readonly role: "owner" | "driver" | null;
  readonly grantId: string | null;
  readonly grantScope: ControlGrantScope | null;
  readonly consumed: boolean;
  readonly idempotent: boolean;
  readonly ownerOnlyApprovals: boolean;
  readonly allowFileWrite: boolean;
  readonly allowTerminal: boolean;
  readonly reason?: string;
  readonly message?: string;
  readonly grant?: ControlGrant | null;
}

export interface ControlGrantSyncPayload {
  readonly chatId: string;
  readonly orgId: string;
  readonly ownerUserId: string;
  readonly grants: readonly ControlGrant[];
  readonly activeByUser?: Readonly<Record<string, ControlGrant | null>>;
}

export interface OrgNotification {
  readonly id: string;
  readonly recipientUserId: string;
  readonly kind: string;
  readonly chatId: string | null;
  readonly actorUserId: string;
  readonly payload: Record<string, unknown>;
  readonly createdAt: number;
  readonly readAt: number | null;
}

export interface NotificationCursor {
  readonly beforeCreatedAt: number;
  readonly beforeId: string;
}

export interface ChatVisitCursor {
  readonly chatId: string;
  readonly userId: string;
  readonly lastVisitedAt: number;
  readonly lastMessageId: string | null;
  readonly lastCommentSeq: number;
  readonly lastReactionSeq: number;
  readonly updatedAt: number;
}

export interface ResolvedChatAccess {
  readonly chatId: string;
  readonly rootChatId: string;
  readonly orgId: string;
  readonly ownerUserId: string;
  readonly hostDeviceId: string;
  readonly hostKind: HostKind;
  readonly spaceId: string | null;
  readonly orgRole: OrgShareRole;
  readonly role: ShareRole;
  readonly frozen: boolean;
  readonly archived?: boolean;
  readonly localTerminalOptIn: boolean;
  readonly localWriteOptIn: boolean;
  readonly ownerOnlyApprovals: boolean;
  readonly aclVersion: number;
  readonly members: readonly ShareMemberRecord[];
  readonly supportsControlGrants?: boolean;
  readonly ownerDrivenReason?: OwnerDrivenReason | null;
  readonly activeControlGrant?: ControlGrant | null;
}

export interface SharedPeerGrant {
  readonly userId: string;
  readonly orgId: string;
  readonly chatId: string;
  readonly rootChatId: string;
  readonly spaceId: string | null;
  readonly role: "owner" | "driver";
  readonly hostKind: HostKind;
  readonly allowFileWrite: boolean;
  readonly allowTerminal: boolean;
  readonly ownerOnlyApprovals: boolean;
  readonly controlGrantId?: string;
  readonly expiresAt?: number;
  readonly hostDeviceId?: string;
}

export type CommandAuthorKind = "run" | "steer" | "human_only" | "other";

export const COMMAND_AUTHOR_KINDS = new Set<CommandAuthorKind>(["run", "steer", "human_only", "other"]);

export const isCommandAuthorKind = (value: unknown): value is CommandAuthorKind =>
  typeof value === "string" && COMMAND_AUTHOR_KINDS.has(value as CommandAuthorKind);

export interface CommandAuthorRecord {
  readonly commandId: string;
  readonly authorUserId: string;
  readonly role: "owner" | "driver";
  readonly createdAt: number;
  readonly commandKind?: CommandAuthorKind;
}

export interface ChatAccessDetail {
  readonly shareExists: boolean;
  readonly revoked: boolean;
  readonly access: ResolvedChatAccess | null;
}

export interface AclSyncPayload {
  readonly orgId: string;
  readonly chatId: string;
  readonly rootChatId: string;
  readonly ownerUserId: string;
  readonly hostDeviceId?: string;
  readonly hostKind: HostKind;
  readonly orgRole: OrgShareRole;
  readonly frozen: boolean;
  readonly archived?: boolean;
  readonly aclVersion: number;
  readonly deleted: boolean;
  readonly deleteReason?: string;
  readonly members: ReadonlyArray<{ readonly userId: string; readonly role: ShareMemberRole }>;
  readonly revokedUserId?: string;
  readonly revokedUserIds?: readonly string[];
  readonly supportsControlGrants?: boolean;
  readonly ownerDrivenReason?: OwnerDrivenReason | null;
}

export interface MentionNotificationInput {
  readonly chatId: string;
  readonly commentId: string;
  readonly actorUserId: string;
  readonly mentions: readonly string[];
  readonly bodyPreview?: string;
  readonly replyToMessageId?: string | null;
}

export interface ReviewRequestNotificationInput {
  readonly chatId: string;
  readonly commentId: string;
  readonly proposalId?: string | null;
  readonly proposalTitle?: string | null;
  readonly actorUserId: string;
  readonly reviewers?: readonly string[];
  readonly bodyPreview?: string;
  readonly replyToMessageId?: string | null;
  readonly anchorKind?: string | null;
  readonly anchorLabel?: string | null;
}

export interface PendingDecisionNotificationInput {
  readonly chatId: string;
  readonly decisionId: string;
  readonly decisionKind: PendingDecisionKind;
  readonly actorUserId: string;
  readonly promptPreview?: string;
  readonly toolName?: string;
  readonly messageId?: string | null;
}

export const HOST_KINDS = new Set<HostKind>(["local", "personal_cloud", "org_cloud"]);
export const OWNER_DRIVEN_REASONS = new Set<OwnerDrivenReason>([
  "antigravity_consumer_oauth",
  "codex_consumer_oauth",
  "claude_consumer_oauth",
  "unverified_provider_auth"
]);
export const ORG_SHARE_ROLES = new Set<OrgShareRole>(["none", "viewer", "driver"]);
export const SHARE_MEMBER_ROLES = new Set<ShareMemberRole>(["viewer", "driver"]);
export const PRESENCE_STATES = new Set<PresenceState>(["viewing", "typing", "commenting", "left"]);

export const isHostKind = (value: unknown): value is HostKind =>
  typeof value === "string" && HOST_KINDS.has(value as HostKind);

export const isOwnerDrivenReason = (value: unknown): value is OwnerDrivenReason =>
  typeof value === "string" && OWNER_DRIVEN_REASONS.has(value as OwnerDrivenReason);

export const OWNER_DRIVEN_TOS_MESSAGE =
  "Google Antigravity Terms of Service do not allow sharing an individual Antigravity account across users. Keep teammates as Viewers (Team Notes and Fork & Propose remain available), or configure GEMINI_API_KEY / enterprise auth / Org Cloud for shared driving.";

export const CODEX_OWNER_DRIVEN_TOS_MESSAGE =
  "OpenAI Terms of Use do not allow sharing an individual ChatGPT/Codex account across users. Keep teammates as Viewers (Team Notes and Fork & Propose remain available), or configure OPENAI_API_KEY / Org Cloud for shared driving.";

export const CLAUDE_OWNER_DRIVEN_TOS_MESSAGE =
  "Anthropic Consumer Terms do not allow sharing an individual Claude account across users. Keep teammates as Viewers (Team Notes and Fork & Propose remain available), or configure ANTHROPIC_API_KEY / enterprise auth / Org Cloud for shared driving.";

export const UNVERIFIED_PROVIDER_AUTH_OWNER_DRIVEN_MESSAGE =
  "This agent's credential provenance cannot be verified as shareable across users. Keep teammates as Viewers (Team Notes and Fork & Propose remain available), or use a verified API key / enterprise auth / Org Cloud for shared driving.";

export const ownerDrivenTosMessage = (reason: OwnerDrivenReason): string => {
  switch (reason) {
    case "antigravity_consumer_oauth":
      return OWNER_DRIVEN_TOS_MESSAGE;
    case "codex_consumer_oauth":
      return CODEX_OWNER_DRIVEN_TOS_MESSAGE;
    case "claude_consumer_oauth":
      return CLAUDE_OWNER_DRIVEN_TOS_MESSAGE;
    case "unverified_provider_auth":
      return UNVERIFIED_PROVIDER_AUTH_OWNER_DRIVEN_MESSAGE;
  }
};

export const providerTosOwnerOnlyError = (reason: OwnerDrivenReason) => ({
  error: "provider_tos_owner_only" as const,
  reason,
  message: ownerDrivenTosMessage(reason)
});

export const isOrgShareRole = (value: unknown): value is OrgShareRole =>
  typeof value === "string" && ORG_SHARE_ROLES.has(value as OrgShareRole);

export const isShareMemberRole = (value: unknown): value is ShareMemberRole =>
  typeof value === "string" && SHARE_MEMBER_ROLES.has(value as ShareMemberRole);

export const isPresenceState = (value: unknown): value is PresenceState =>
  typeof value === "string" && PRESENCE_STATES.has(value as PresenceState);

export const isSharedPeerGrant = (value: unknown): value is SharedPeerGrant => {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.userId === "string" &&
    v.userId.length > 0 &&
    typeof v.orgId === "string" &&
    v.orgId.length > 0 &&
    typeof v.chatId === "string" &&
    v.chatId.length > 0 &&
    typeof v.rootChatId === "string" &&
    v.rootChatId.length > 0 &&
    (v.spaceId === null || typeof v.spaceId === "string") &&
    (v.role === "owner" || v.role === "driver") &&
    isHostKind(v.hostKind) &&
    typeof v.allowFileWrite === "boolean" &&
    typeof v.allowTerminal === "boolean" &&
    typeof v.ownerOnlyApprovals === "boolean" &&
    (v.controlGrantId === undefined || (typeof v.controlGrantId === "string" && v.controlGrantId.length > 0)) &&
    (v.expiresAt === undefined || (typeof v.expiresAt === "number" && Number.isFinite(v.expiresAt))) &&
    (v.hostDeviceId === undefined || (typeof v.hostDeviceId === "string" && v.hostDeviceId.length > 0))
  );
};
