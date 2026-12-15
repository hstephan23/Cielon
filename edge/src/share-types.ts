export type HostKind = "local" | "personal_cloud" | "org_cloud";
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
  readonly aclVersion: number;
  readonly updatedAt: number;
  readonly role: ShareRole;
  readonly members: ShareMemberRecord[];
}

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
}

export interface PresenceMember {
  readonly userId: string;
  readonly deviceId: string;
  readonly state: PresenceState;
  readonly role: ShareRole;
  readonly updatedAt: number;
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
  readonly localTerminalOptIn: boolean;
  readonly localWriteOptIn: boolean;
  readonly ownerOnlyApprovals: boolean;
  readonly aclVersion: number;
  readonly members: readonly ShareMemberRecord[];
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
}

export interface CommandAuthorRecord {
  readonly commandId: string;
  readonly authorUserId: string;
  readonly role: "owner" | "driver";
  readonly createdAt: number;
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
  readonly hostKind: HostKind;
  readonly orgRole: OrgShareRole;
  readonly frozen: boolean;
  readonly aclVersion: number;
  readonly deleted: boolean;
  readonly members: ReadonlyArray<{ readonly userId: string; readonly role: ShareMemberRole }>;
  readonly revokedUserId?: string;
  readonly revokedUserIds?: readonly string[];
}

export interface MentionNotificationInput {
  readonly chatId: string;
  readonly commentId: string;
  readonly actorUserId: string;
  readonly mentions: readonly string[];
  readonly bodyPreview?: string;
  readonly replyToMessageId?: string | null;
}

export const HOST_KINDS = new Set<HostKind>(["local", "personal_cloud", "org_cloud"]);
export const ORG_SHARE_ROLES = new Set<OrgShareRole>(["none", "viewer", "driver"]);
export const SHARE_MEMBER_ROLES = new Set<ShareMemberRole>(["viewer", "driver"]);
export const PRESENCE_STATES = new Set<PresenceState>(["viewing", "typing", "commenting", "left"]);

export const isHostKind = (value: unknown): value is HostKind =>
  typeof value === "string" && HOST_KINDS.has(value as HostKind);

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
    typeof v.ownerOnlyApprovals === "boolean"
  );
};
