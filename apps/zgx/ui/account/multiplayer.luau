--!strict

local auth = require("@account/auth")
local agents = require("@account/agents")
local sessions = require("@account/sessions")

local chat_session_now = ui.shared("chat.session", nil :: any)

export type HostKind = "local" | "personal_cloud" | "org_cloud"
export type OrgRole = "none" | "viewer" | "driver"
export type ShareRole = "owner" | "driver" | "viewer"
export type MemberRole = "viewer" | "driver"
export type PresenceState = "viewing" | "typing" | "commenting" | "left"

export type ShareMember = {
	user_id: string,
	role: MemberRole,
	invited_by: string?,
	created_at: any?,
}

export type ShareSummary = {
	chat_id: string,
	root_chat_id: string?,
	org_id: string,
	owner_user_id: string,
	host_device_id: string?,
	host_kind: HostKind,
	space_id: string?,
	repo_id: string?,
	github_repo: string?,
	branch: string?,
	title: string?,
	org_role: OrgRole,
	local_terminal_opt_in: boolean,
	local_write_opt_in: boolean,
	owner_only_approvals: boolean,
	frozen: boolean,
	archived: boolean?,
	acl_version: number,
	updated_at: any?,
	role: ShareRole,
	members: { ShareMember },
	supports_control_grants: boolean?,
	owner_driven_reason: string?,
}

export type PresenceViewportKind = "message" | "diff" | "preview" | "code"

export type PresenceViewport = {
	kind: PresenceViewportKind,
	message_id: string?,
	artifact_id: string?,
	file_path: string?,
	preview_id: string?,
	preview_path: string?,
	hunk_header: string?,
	line: number?,
	revision: string?,
	seq: number?,
	updated_at: number?,
}

export type PresenceNormalizedRect = {
	x: number,
	y: number,
	w: number,
	h: number,
}

export type PresencePointer = {
	kind: "preview" | "diff",
	target_id: string,
	subtarget: string?,
	revision: string?,
	x: number,
	y: number,
	rect: PresenceNormalizedRect?,
	label: string?,
	seq: number?,
	ttl_ms: number?,
	expires_at: number?,
}

export type PresenceMember = {
	user_id: string,
	device_id: string?,
	state: PresenceState,
	role: string?,
	updated_at: any?,
	viewport: PresenceViewport?,
	pointer: PresencePointer?,
	open_door: boolean?,
	typing_draft: string?,
}

export type PanePresenceSlot = {
	members: { PresenceMember }?,
	state: string?,
	error: string?,
}

export type PanePresenceFeed = {
	org_id: string?,
	chats: { [string]: PanePresenceSlot }?,
}

export type CommentAnchor = {
	kind: "message" | "code" | "diff" | "preview",
	message_id: string?,
	file_path: string?,
	start_line: number?,
	end_line: number?,
	side: ("old" | "new" | "context")?,
	hunk_header: string?,
	preview_id: string?,
	url: string?,
	selector: string?,
	label: string?,
	excerpt: string?,
	start_offset: number?,
	end_offset: number?,
	x: number?,
	y: number?,
	revision: string?,
}

export type ChatComment = {
	seq: number,
	rev_seq: number?,
	id: string,
	chat_id: string,
	author_user_id: string,
	body: string,
	reply_to_message_id: string?,
	mentions: { string },
	created_at: any?,
	edited_at: any?,
	deleted_at: any?,
	anchor: CommentAnchor?,
	resolved_at: any?,
	resolved_by_user_id: string?,
	reopened_at: any?,
	reopened_by_user_id: string?,
	reviewed_request_message_id: string?,
	reviewed_result_message_id: string?,
	reviewed_by_user_id: string?,
	reviewed_at: any?,
}

export type MessageReaction = {
	seq: number,
	rev_seq: number?,
	chat_id: string,
	message_id: string,
	user_id: string,
	emoji: string,
	created_at: any?,
	removed_at: any?,
}

export type GroupedReaction = {
	emoji: string,
	count: number,
	user_ids: { string },
	reacted_by_me: boolean,
}

export type ReactionsFeed = {
	org_id: string?,
	chat_id: string?,
	reactions: { MessageReaction },
	state: string,
	error: string?,
}

export type ProposalStatus = "open" | "accepted" | "declined" | "applied"

export type ProposalChange = {
	id: string,
	kind: "diff" | "note",
	file_path: string?,
	hunk_header: string?,
	diff_text: string?,
	added: number?,
	removed: number?,
	title: string?,
	content: string?,
}

export type SessionProposal = {
	seq: number,
	rev_seq: number?,
	id: string,
	chat_id: string,
	author_user_id: string,
	title: string,
	rationale: string,
	test_evidence: string?,
	base_message_id: string?,
	base_head_seq: number?,
	base_branch: string?,
	changes: { ProposalChange },
	status: ProposalStatus,
	created_at: any?,
	updated_at: any?,
	decided_at: any?,
	decided_by_user_id: string?,
	decision_note: string?,
	applied_request_message_id: string?,
	applied_result_message_id: string?,
	applied_by_user_id: string?,
	applied_at: any?,
}

export type ProposalsFeed = {
	org_id: string?,
	chat_id: string?,
	proposals: { SessionProposal },
	current_room_head_seq: number,
	state: string,
	error: string?,
}

export type ControlGrantScope = "one_turn" | "fifteen_minutes" | "session"
export type ControlGrantStatus = "pending" | "approved" | "declined" | "revoked" | "expired"
export type ControlGrantExpireReason =
	"turn_consumed"
	| "time_elapsed"
	| "superseded"
	| "share_frozen"
	| "share_archived"
	| "share_deleted"
	| "role_changed"
	| "membership_revoked"
	| "policy_denied"
	| "host_incompatible"
	| "unknown"

export type ControlGrant = {
	seq: number,
	rev_seq: number?,
	id: string,
	chat_id: string,
	requester_user_id: string,
	scope: ControlGrantScope,
	status: ControlGrantStatus,
	reason: string?,
	created_at: any?,
	updated_at: any?,
	decided_at: any?,
	decided_by_user_id: string?,
	decision_note: string?,
	expires_at: any?,
	max_turns: number?,
	used_turns: number?,
	consumed_command_id: string?,
	revoked_at: any?,
	revoked_by_user_id: string?,
	expire_reason: ControlGrantExpireReason?,
}

export type ControlGrantsFeed = {
	org_id: string?,
	chat_id: string?,
	grants: { ControlGrant },
	active_grant: ControlGrant?,
	supports_control_grants: boolean?,
	state: string,
	error: string?,
}

export type OrgNotification = {
	id: string,
	recipient_user_id: string,
	actor_user_id: string,
	kind: string,
	chat_id: string?,
	payload: { [string]: any }?,
	created_at: any?,
	read_at: any?,
}

export type InboxLastSync = {
	unread_count: number?,
	read_ids: { string }?,
	read_all: boolean?,
	read_at: any?,
	chat_id: string?,
	kind: string?,
	up_to_created_at: number?,
	cleared_ids: { string }?,
	cleared_chat_id: string?,
}

export type InboxFeed = {
	org_id: string?,
	notifications: { OrgNotification },
	unread_count: number,
	sync_seq: number?,
	last_sync: InboxLastSync?,
	state: string,
	error: string?,
}

export type NotificationCursor = {
	before_created_at: number,
	before_id: string,
}

export type InboxNotificationsPage = {
	notifications: { OrgNotification },
	unread_count: number,
	has_more: boolean,
	next_cursor: NotificationCursor?,
}

export type ChatVisitCursor = {
	chat_id: string,
	user_id: string,
	last_visited_at: number,
	last_message_id: string?,
	last_comment_seq: number,
	last_reaction_seq: number,
	updated_at: number,
}

export type VisitsFeed = {
	org_id: string?,
	visits: { ChatVisitCursor },
	state: string,
	error: string?,
}

export type SubscriptionState = "idle" | "loading" | "ready" | "disconnected" | "failed" | "unavailable"

export type SharesFeed = {
	org_id: string?,
	shares: { ShareSummary },
	removed_reasons: { [string]: string }?,
	state: string,
	error: string?,
}

export type PresenceFeed = {
	org_id: string?,
	chat_id: string?,
	members: { PresenceMember },
	state: string,
	error: string?,
}

export type CommentsFeed = {
	org_id: string?,
	chat_id: string?,
	comments: { ChatComment },
	state: string,
	error: string?,
}

export type ResolvedMember = {
	user_id: string,
	name: string,
	email: string?,
	handle: string?,
	avatar: string?,
	role: string?,
	you: boolean?,
}

export type ForkTarget = {
	kind: "local_space" | "localSpace" | "cloud",
	space_id: string?,
	spaceId: string?,
	branch: string?,
	create_worktree: boolean?,
	createWorktree: boolean?,
	repo_url: string?,
	repoUrl: string?,
	scope: ("personal" | "org")?,
}

export type ForkChatParams = {
	source_chat_id: string?,
	sourceChatId: string?,
	at_message_id: string?,
	atMessageId: string?,
	target: ForkTarget,
	title: string?,
}

export type ForkOrigin = {
	sourceChatId: string?,
	source_chat_id: string?,
	atMessageId: string?,
	at_message_id: string?,
	forkedAtMs: number?,
	forked_at_ms: number?,
	forkedByUserId: string?,
	forked_by_user_id: string?,
	baseHeadSeq: number?,
	base_head_seq: number?,
	baseBranch: string?,
	base_branch: string?,
}

export type ForkChatResult = {
	chat_id: string,
	chat: any?,
	forked_from: ForkOrigin?,
	copied_messages: number,
}

local M = {}

local function normalize_state(state: string?): string
	if state == "offline" then
		return "disconnected"
	end
	return state or "idle"
end

local function auth_org_get(): string?
	local a = auth.account:get() :: any
	return if type(a) == "table" then a.organization_id else nil
end

local function auth_org_peek(): string?
	local a = auth.account:peek() :: any
	return if type(a) == "table" then a.organization_id else nil
end

M.shares_now = ui.shared("multiplayer.shares", {
	org_id = nil,
	shares = {} :: { ShareSummary },
	removed_reasons = {} :: { [string]: string },
	state = "idle",
	error = nil,
} :: SharesFeed)

M.presence_now = ui.shared("multiplayer.presence", {
	org_id = nil,
	chat_id = nil,
	members = {} :: { PresenceMember },
	state = "idle",
	error = nil,
} :: PresenceFeed)

M.pane_presence_now = ui.shared("multiplayer.pane_presence", {
	org_id = nil,
	chats = {} :: { [string]: PanePresenceSlot },
} :: PanePresenceFeed)

M.open_doors = ui.state("multiplayer_open_doors", {} :: { [string]: boolean })

M.comments_now = ui.shared("multiplayer.comments", {
	org_id = nil,
	chat_id = nil,
	comments = {} :: { ChatComment },
	state = "idle",
	error = nil,
} :: CommentsFeed)

M.reactions_now = ui.shared("multiplayer.reactions", {
	org_id = nil,
	chat_id = nil,
	reactions = {} :: { MessageReaction },
	state = "idle",
	error = nil,
} :: ReactionsFeed)

M.proposals_now = ui.shared("multiplayer.proposals", {
	org_id = nil,
	chat_id = nil,
	proposals = {} :: { SessionProposal },
	current_room_head_seq = 0,
	state = "idle",
	error = nil,
} :: ProposalsFeed)

M.control_grants_now = ui.shared("multiplayer.control_grants", {
	org_id = nil,
	chat_id = nil,
	grants = {} :: { ControlGrant },
	active_grant = nil,
	supports_control_grants = false,
	state = "idle",
	error = nil,
} :: ControlGrantsFeed)

local control_clock_offset_ms = ui.state("multiplayer_control_clock_offset_ms", 0)
local control_clock_tick = ui.state("multiplayer_control_clock_tick", 0)
local control_epoch_offset_ms = os.time() * 1000 - ui.now()
local control_timer_gen = 0

function M.now_ms(): number
	local wall = os.time() * 1000
	local derived = math.floor(control_epoch_offset_ms + ui.now())
	if math.abs(derived - wall) > 1500 then
		control_epoch_offset_ms = wall - ui.now()
		derived = wall
	end
	return derived + (control_clock_offset_ms:peek() or 0)
end

function M._set_clock_offset_ms(delta_ms: number)
	control_clock_offset_ms:set(delta_ms)
	control_clock_tick:add(1)
end

function M._advance_clock_ms(delta_ms: number)
	control_clock_offset_ms:set((control_clock_offset_ms:peek() or 0) + delta_ms)
	control_clock_tick:add(1)
end

function M.parse_timestamp_ms(raw: any): number?
	if type(raw) == "number" then
		if raw <= 0 then
			return nil
		end
		return if raw > 1e12 then math.floor(raw) else math.floor(raw * 1000)
	end
	if type(raw) == "string" and raw ~= "" then
		local as_num = tonumber(raw)
		if as_num and as_num > 0 then
			return if as_num > 1e12 then math.floor(as_num) else math.floor(as_num * 1000)
		end
		local secs = M.parse_timestamp(raw)
		if secs then
			return secs * 1000
		end
	end
	return nil
end

function M.is_control_grant_active(grant: ControlGrant?, now_override: number?): boolean
	if type(grant) ~= "table" or grant.status ~= "approved" then
		return false
	end
	local now = if type(now_override) == "number" then now_override else M.now_ms()
	local exp_ms = M.parse_timestamp_ms(grant.expires_at)
	if exp_ms ~= nil and exp_ms <= now then
		return false
	end
	local max_turns = tonumber(grant.max_turns)
	local used_turns = tonumber(grant.used_turns) or 0
	if max_turns ~= nil and used_turns >= max_turns then
		return false
	end
	return true
end

M.inbox_now = ui.shared("multiplayer.inbox", {
	org_id = nil,
	notifications = {} :: { OrgNotification },
	unread_count = 0,
	state = "idle",
	error = nil,
} :: InboxFeed)

M.visits_now = ui.shared("multiplayer.visits", {
	org_id = nil,
	visits = {} :: { ChatVisitCursor },
	state = "idle",
	error = nil,
} :: VisitsFeed)

M.org_id = ui.computed(function(): string?
	return M.shares_now:get().org_id
end)

local seen_non_owner_shares: { [string]: boolean } = {}

local function seen_share_key(org: string?, uid: string?, chat_id: string?): string?
	if not chat_id or chat_id == "" then
		return nil
	end
	local o = if type(org) == "string" and org ~= "" then org else "_"
	local u = if type(uid) == "string" and uid ~= "" then uid else "_"
	return `{o}|{u}|{chat_id}`
end

local function record_seen_shares(list: { ShareSummary }?, org: string?, uid: string?)
	if not list then
		return
	end
	for _, share in list do
		local k = seen_share_key(org or share.org_id, uid, share.chat_id)
		if k then
			if share.role == "owner" then
				seen_non_owner_shares[k] = nil
			elseif share.role == "viewer" or share.role == "driver" then
				seen_non_owner_shares[k] = true
			end
		end
	end
end

function M._reset_seen_non_owner_shares()
	table.clear(seen_non_owner_shares)
end

M.shares = ui.computed(function(): { ShareSummary }
	local feed = M.shares_now:get()
	local active_org = auth_org_get()
	local me: any = auth.user:get()
	local uid = if type(me) == "table" and type(me.id) == "string" and me.id ~= "" then me.id else nil
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	local list = feed.shares or {}
	if not active_org then
		record_seen_shares(list, feed.org_id, uid)
		return list
	end
	local filtered: { ShareSummary } = {}
	for _, share in list do
		if not share.org_id or share.org_id == "" or share.org_id == active_org then
			table.insert(filtered, share)
		end
	end
	record_seen_shares(filtered, active_org, uid)
	return filtered
end)

-- Keep the full feed for authorization, version checks and subsequent invites.
-- An owner-only record may remain after the last person is removed.
function M.has_audience(share: ShareSummary): boolean
	return share.role ~= "owner" or share.org_role ~= "none" or #(share.members or {}) > 0
end

M.sidebar_shares = ui.computed(function(): { ShareSummary }
	local visible: { ShareSummary } = {}
	for _, share in M.shares:get() do
		if M.has_audience(share) and not (share.archived == true and share.role ~= "owner") then
			table.insert(visible, share)
		end
	end
	return visible
end)

M.state = ui.computed(function(): string
	return normalize_state(M.shares_now:get().state)
end)

M.shares_error = ui.computed(function(): string?
	return M.shares_now:get().error
end)

M.presence = ui.computed(function(): { PresenceMember }
	local feed = M.presence_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	return feed.members or {}
end)

M.presence_state = ui.computed(function(): string
	return normalize_state(M.presence_now:get().state)
end)

M.presence_error = ui.computed(function(): string?
	return M.presence_now:get().error
end)

M.comments = ui.computed(function(): { ChatComment }
	local feed = M.comments_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	return feed.comments or {}
end)

M.comments_state = ui.computed(function(): string
	return normalize_state(M.comments_now:get().state)
end)

M.comments_error = ui.computed(function(): string?
	return M.comments_now:get().error
end)

M.reactions = ui.computed(function(): { MessageReaction }
	local feed = M.reactions_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	return feed.reactions or {}
end)

M.reactions_state = ui.computed(function(): string
	return normalize_state(M.reactions_now:get().state)
end)

M.reactions_error = ui.computed(function(): string?
	return M.reactions_now:get().error
end)

M.proposals = ui.computed(function(): { SessionProposal }
	local feed = M.proposals_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	return feed.proposals or {}
end)

M.proposals_state = ui.computed(function(): string
	return normalize_state(M.proposals_now:get().state)
end)

M.proposals_error = ui.computed(function(): string?
	return M.proposals_now:get().error
end)

M.control_grants = ui.computed(function(): { ControlGrant }
	local feed = M.control_grants_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	return feed.grants or {}
end)

M.control_grants_state = ui.computed(function(): string
	return normalize_state(M.control_grants_now:get().state)
end)

M.control_grants_error = ui.computed(function(): string?
	return M.control_grants_now:get().error
end)

-- Lightweight UI display ticker: runs ONLY while an active timed grant exists so
-- countdowns refresh and expiry transitions happen promptly; never extends grants
-- because every check validates live wall-clock now_ms() directly against expires_at.
ui.effect(function()
	local feed = M.control_grants_now:get()
	local _tick = control_clock_tick:get()
	local _off = control_clock_offset_ms:get()
	control_timer_gen += 1
	local gen = control_timer_gen
	if normalize_state(feed.state) ~= "ready" then
		return
	end
	local now = M.now_ms()
	local soonest_ms: number? = nil
	local function consider(g: ControlGrant?)
		if type(g) ~= "table" or g.status ~= "approved" then
			return
		end
		local exp = M.parse_timestamp_ms(g.expires_at)
		if exp and exp > now then
			local rem = exp - now
			if soonest_ms == nil or rem < soonest_ms then
				soonest_ms = rem
			end
		end
	end
	consider(feed.active_grant)
	for _, g in feed.grants or {} do
		consider(g)
	end
	if soonest_ms ~= nil then
		local delay = math.max(250, math.min(1000, soonest_ms + 25))
		ui.after(delay, function()
			if control_timer_gen == gen then
				control_clock_tick:add(1)
			end
		end)
	end
end)

M.inbox_state = ui.computed(function(): string
	return normalize_state(M.inbox_now:get().state)
end)

M.inbox_error = ui.computed(function(): string?
	return M.inbox_now:get().error
end)

M.unread_count = ui.computed(function(): number
	local feed = M.inbox_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return 0
	end
	if not auth.signed_in:get() then
		return 0
	end
	return math.max(0, math.floor(tonumber(feed.unread_count) or 0))
end)

M.inbox_notifications = ui.computed(function(): { OrgNotification }
	local feed = M.inbox_now:get()
	local active_org = auth_org_get()
	if not auth.signed_in:get() then
		return {}
	end
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	local list = feed.notifications or {}
	if not active_org then
		return list
	end
	local out: { OrgNotification } = {}
	for _, n in list do
		local p = n.payload
		local porg = if type(p) == "table" then (p.orgId or p.org_id) else nil
		if porg == nil or porg == "" or porg == active_org then
			table.insert(out, n)
		end
	end
	return out
end)

M.visits_state = ui.computed(function(): string
	return normalize_state(M.visits_now:get().state)
end)

M.visits = ui.computed(function(): { ChatVisitCursor }
	local feed = M.visits_now:get()
	local active_org = auth_org_get()
	if not auth.signed_in:get() then
		return {}
	end
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	return feed.visits or {}
end)

function M.visit_for(chat_id: string?): ChatVisitCursor?
	if not chat_id or chat_id == "" then
		return nil
	end
	local me: any = auth.user:get()
	local my_id = if type(me) == "table" and type(me.id) == "string" then me.id else nil
	for _, v in M.visits:get() do
		if v.chat_id == chat_id and (my_id == nil or v.user_id == "" or v.user_id == my_id) then
			return v
		end
	end
	return nil
end

function M.peek_visit_for(chat_id: string?): ChatVisitCursor?
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return nil
	end
	local feed = M.visits_now:peek()
	local active_org = auth_org_peek()
	if active_org and feed and feed.org_id and feed.org_id ~= active_org then
		return nil
	end
	local me: any = auth.user:peek()
	local my_id = if type(me) == "table" and type(me.id) == "string" then me.id else nil
	for _, v in (if feed then feed.visits else nil) or {} do
		if v.chat_id == chat_id and (my_id == nil or v.user_id == "" or v.user_id == my_id) then
			return v
		end
	end
	return nil
end

local function find_share(list: { ShareSummary }?, chat_id: string?): ShareSummary?
	if not chat_id or chat_id == "" or not list then
		return nil
	end
	for _, share in list do
		if share.chat_id == chat_id then
			return share
		end
	end
	return nil
end

function M.share_for(chat_id: string?): ShareSummary?
	return find_share(M.shares:get(), chat_id)
end

function M.peek_share_for(chat_id: string?): ShareSummary?
	local feed = M.shares_now:peek()
	local active_org = auth_org_peek()
	if active_org and feed and feed.org_id and feed.org_id ~= active_org then
		return nil
	end
	local list = if feed then feed.shares else nil
	local share = find_share(list, chat_id)
	if share and active_org and share.org_id and share.org_id ~= "" and share.org_id ~= active_org then
		return nil
	end
	if share then
		local me: any = auth.user:peek()
		local uid = if type(me) == "table" and type(me.id) == "string" and me.id ~= "" then me.id else nil
		record_seen_shares({ share }, active_org or (if feed then feed.org_id else nil), uid)
	end
	return share
end

function M.role_for(chat_id: string?): ShareRole?
	local share = M.share_for(chat_id)
	if not share then
		return nil
	end
	return share.role
end

function M.owner_driven_reason(share: ShareSummary?): string?
	if type(share) ~= "table" then
		return nil
	end
	local reason = share.owner_driven_reason
	if type(reason) == "string" and reason ~= "" then
		return reason
	end
	return nil
end

local KNOWN_MODEL_PREFIX_HARNESSES: { [string]: boolean } = {
	antigravity = true,
	codex = true,
	["claude-code"] = true,
	cursor = true,
	devin = true,
	grok = true,
	hermes = true,
	fx = true,
	pi = true,
	opencode = true,
	muse = true,
	omp = true,
	mock = true,
}

function M.owner_driven_reason_for_harness(harness: string?): string?
	if type(harness) ~= "string" then
		return nil
	end
	local trimmed = string.match(harness, "^%s*(.-)%s*$") or ""
	if trimmed == "" then
		return nil
	end
	local lower = string.lower(trimmed)
	if lower == "antigravity" then
		return "antigravity_consumer_oauth"
	elseif lower == "codex" then
		return "codex_consumer_oauth"
	elseif lower == "claude-code" then
		return "claude_consumer_oauth"
	elseif lower == "mock" then
		return nil
	end
	return "unverified_provider_auth"
end

local function extract_harness(row: any): string?
	if type(row) ~= "table" then
		return nil
	end
	if type(row.harness) == "string" and row.harness ~= "" then
		return string.lower(row.harness)
	end
	if type(row.model) == "string" then
		local prefix = string.match(row.model, "^([^/]+)/")
		if prefix and prefix ~= "" then
			local lower = string.lower(prefix)
			if KNOWN_MODEL_PREFIX_HARNESSES[lower] or string.sub(lower, 1, 4) == "acp." then
				return lower
			end
		end
	end
	if type(row.agent) == "string" and string.lower(row.agent) == "antigravity" then
		return "antigravity"
	end
	return nil
end

local function infer_host_kind(row: any): HostKind
	if type(row) ~= "table" then
		return "local"
	end
	if row.host_kind == "org_cloud" or row.host_kind == "personal_cloud" or row.host_kind == "local" then
		return row.host_kind :: HostKind
	end
	if row.cloud_scope == "org" or row.scope == "org" then
		return "org_cloud"
	end
	local dev = if type(row.device) == "string" then row.device else ""
	if dev == "org-cloud" or string.sub(dev, 1, 10) == "org-cloud-" then
		return "org_cloud"
	elseif dev == "cloud" or string.sub(dev, 1, 6) == "cloud-" or row.cloud == true then
		return "personal_cloud"
	end
	return "local"
end

local function is_api_key_account(acc: any): boolean
	if type(acc) ~= "table" then
		return false
	end
	if acc.key == true then
		return true
	end
	local kind = acc.auth_kind or acc.authKind
	if type(kind) == "string" then
		local lower = string.lower(kind)
		if lower == "api_key" or lower == "api-key" then
			return true
		end
	end
	return false
end

local function pick_active_account(accounts: any): any?
	if type(accounts) ~= "table" or #accounts == 0 then
		return nil
	end
	for _, a in accounts do
		if type(a) == "table" and a.active == true then
			return a
		end
	end
	if type(accounts[1]) == "table" then
		return accounts[1]
	end
	return nil
end

local function find_active_provider_account(
	harness_id: string,
	device: string?,
	here_id: string?,
	is_personal_cloud: boolean,
	peek: boolean
): any?
	local on_device = if peek then agents.on_device:peek() else agents.on_device:get()
	if type(on_device) == "table" then
		local dev_key = if is_personal_cloud
			then "cloud"
			elseif device == nil or device == "" or (here_id ~= nil and device == here_id) then ""
			else device
		local slot = on_device[dev_key]
		if not is_personal_cloud and slot == nil and dev_key ~= "" and here_id == nil then
			slot = on_device[""]
		end
		local list = if type(slot) == "table" then slot[harness_id] else nil
		local active_acc = pick_active_account(list)
		if active_acc ~= nil then
			return active_acc
		end
	end

	local now = if peek then agents.now:peek() else agents.now:get()
	if type(now) == "table" and type(now.list) == "table" then
		local target = now.target
		local target_matches: boolean
		if is_personal_cloud then
			target_matches = target == "cloud"
		else
			local is_here = device == nil or device == "" or here_id == nil or device == here_id
			target_matches = if is_here
				then (target == nil or target == "" or (here_id ~= nil and target == here_id))
				else (target == device)
		end
		if target_matches then
			for _, agent in now.list do
				if type(agent) == "table" and agent.id == harness_id then
					return pick_active_account(agent.accounts)
				end
			end
		end
	end

	return nil
end

local function resolve_owner_driven_reason(
	chat_id: string?,
	share_arg: ShareSummary?,
	session_arg: any?,
	peek: boolean
): string?
	local share = if share_arg ~= nil
		then share_arg
		elseif chat_id and chat_id ~= "" then (if peek then M.peek_share_for(chat_id) else M.share_for(chat_id))
		else nil
	if share ~= nil and share.host_kind == "org_cloud" then
		return nil
	end
	local explicit = M.owner_driven_reason(share)
	if explicit ~= nil then
		return explicit
	end
	if not chat_id or chat_id == "" then
		return nil
	end

	-- Only evaluate local / Personal Cloud account state when the current user owns this non-org_cloud chat.
	if share ~= nil then
		if share.role ~= "owner" or (share.host_kind ~= "local" and share.host_kind ~= "personal_cloud") then
			return nil
		end
	end

	local sess = if session_arg ~= nil
		then session_arg
		else (if peek then chat_session_now:peek() else chat_session_now:get())
	local matched_sess = if type(sess) == "table" and sess.id == chat_id then sess else nil
	if share == nil then
		if matched_sess ~= nil and matched_sess.role ~= nil and matched_sess.role ~= "owner" then
			return nil
		end
		if if peek then M.peek_is_former_non_owner_share(chat_id) else M.is_former_non_owner_share(chat_id) then
			return nil
		end
	end

	local s_now = if peek then sessions.now:peek() else sessions.now:get()
	local chat_row: any = nil
	if type(s_now) == "table" then
		for _, c in s_now.chats or {} do
			if c.id == chat_id then
				chat_row = c
				break
			end
		end
		if chat_row == nil and type(s_now.children) == "table" then
			for _, list in s_now.children do
				for _, c in list or {} do
					if c.id == chat_id then
						chat_row = c
						break
					end
				end
				if chat_row ~= nil then
					break
				end
			end
		end
	end

	local host_kind: HostKind
	if share ~= nil then
		host_kind = share.host_kind
	else
		if matched_sess == nil and chat_row == nil then
			return nil
		end
		host_kind = infer_host_kind(matched_sess or chat_row)
		if host_kind ~= "local" and host_kind ~= "personal_cloud" then
			return nil
		end
	end

	local harness = extract_harness(matched_sess) or extract_harness(chat_row)
	local mapped_reason = M.owner_driven_reason_for_harness(harness)
	if not harness or not mapped_reason then
		return nil
	end

	-- Harnesses without a verified credential provenance checker fail closed on both
	-- local and Personal Cloud hosts (Org Cloud already returned nil above).
	if mapped_reason == "unverified_provider_auth" then
		return mapped_reason
	end

	if host_kind == "personal_cloud" then
		-- For Personal Cloud, only flag consumer OAuth when Cloud account data is loaded and
		-- explicitly shows a non-API-key active account (avoids false positives on unloaded Cloud
		-- accounts, especially Antigravity which uses GEMINI_API_KEY on Cloud).
		local active_acc = find_active_provider_account(harness, "cloud", nil, true, peek)
		if active_acc == nil or is_api_key_account(active_acc) then
			return nil
		end
		return mapped_reason
	end

	local here_id: string? = nil
	if type(s_now) == "table" then
		here_id = s_now.here
		if not here_id then
			for _, d in s_now.devices or {} do
				if d.here then
					here_id = d.id
					break
				end
			end
		end
	end
	local device: string? = if share and share.host_device_id
		then share.host_device_id
		elseif matched_sess and type(matched_sess.device) == "string" then matched_sess.device
		elseif chat_row and type(chat_row.device) == "string" then chat_row.device
		else nil

	local active_acc = find_active_provider_account(harness, device, here_id, false, peek)
	if active_acc ~= nil and is_api_key_account(active_acc) then
		return nil
	end
	return mapped_reason
end

function M.resolved_owner_driven_reason(chat_id: string?, share: ShareSummary?, session: any?): string?
	return resolve_owner_driven_reason(chat_id, share, session, false)
end

function M.peek_resolved_owner_driven_reason(chat_id: string?, share: ShareSummary?, session: any?): string?
	return resolve_owner_driven_reason(chat_id, share, session, true)
end

function M.is_owner_driven(chat_id: string?, share: ShareSummary?, session: any?): boolean
	return resolve_owner_driven_reason(chat_id, share, session, false) ~= nil
end

function M.peek_is_owner_driven(chat_id: string?, share: ShareSummary?, session: any?): boolean
	return resolve_owner_driven_reason(chat_id, share, session, true) ~= nil
end

function M.is_antigravity_consumer_oauth(chat_id: string?, share: ShareSummary?, session: any?): boolean
	return resolve_owner_driven_reason(chat_id, share, session, false) == "antigravity_consumer_oauth"
end

function M.peek_is_antigravity_consumer_oauth(chat_id: string?, share: ShareSummary?, session: any?): boolean
	return resolve_owner_driven_reason(chat_id, share, session, true) == "antigravity_consumer_oauth"
end

local function my_user_id_get(): string?
	local u: any = auth.user:get()
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function my_user_id_peek(): string?
	local u: any = auth.user:peek()
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function grant_watermark(g: ControlGrant): number
	return tonumber(g.rev_seq) or tonumber(g.seq) or 0
end

function M.control_grants_for(chat_id: string?): { ControlGrant }
	if not chat_id or chat_id == "" then
		return {}
	end
	local feed = M.control_grants_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	if feed.chat_id ~= chat_id then
		return {}
	end
	return feed.grants or {}
end

function M.peek_control_grants_for(chat_id: string?): { ControlGrant }
	if not chat_id or chat_id == "" then
		return {}
	end
	local feed = M.control_grants_now:peek()
	local active_org = auth_org_peek()
	if active_org and feed and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	if not feed or feed.chat_id ~= chat_id then
		return {}
	end
	return feed.grants or {}
end

function M.supports_control_grants(chat_id: string?): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	local share = M.share_for(chat_id)
	if not share or share.supports_control_grants ~= true then
		return false
	end
	local feed = M.control_grants_now:get()
	if feed.chat_id == chat_id and normalize_state(feed.state) == "ready" and feed.supports_control_grants == false then
		return false
	end
	return true
end

function M.peek_supports_control_grants(chat_id: string?): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	local share = M.peek_share_for(chat_id)
	if not share or share.supports_control_grants ~= true then
		return false
	end
	local feed = M.control_grants_now:peek()
	if feed and feed.chat_id == chat_id and normalize_state(feed.state) == "ready" and feed.supports_control_grants == false then
		return false
	end
	return true
end

local function resolve_active_grant(
	chat_id: string?,
	share: ShareSummary?,
	feed: ControlGrantsFeed?,
	active_org: string?,
	uid: string?
): ControlGrant?
	if not chat_id or chat_id == "" or not share or share.frozen == true or share.archived == true or share.role ~= "viewer" then
		return nil
	end
	if M.owner_driven_reason(share) ~= nil then
		return nil
	end
	if share.supports_control_grants ~= true then
		return nil
	end
	if not feed or feed.chat_id ~= chat_id then
		return nil
	end
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return nil
	end
	if normalize_state(feed.state) ~= "ready" or feed.supports_control_grants == false then
		return nil
	end
	local now = M.now_ms()
	local best: ControlGrant? = nil
	for _, g in feed.grants or {} do
		if (uid == nil or g.requester_user_id == uid) and M.is_control_grant_active(g, now) then
			if best == nil or grant_watermark(g) >= grant_watermark(best) then
				best = g
			end
		end
	end
	if best ~= nil then
		return best
	end
	if feed.active_grant and (uid == nil or feed.active_grant.requester_user_id == uid) and M.is_control_grant_active(feed.active_grant, now) then
		return feed.active_grant
	end
	return nil
end

function M.active_control_grant_for(chat_id: string?, user_id: string?): ControlGrant?
	local _tick = control_clock_tick:get()
	local _off = control_clock_offset_ms:get()
	local share = M.share_for(chat_id)
	local feed = M.control_grants_now:get()
	local uid = user_id or my_user_id_get()
	return resolve_active_grant(chat_id, share, feed, auth_org_get(), uid)
end

function M.peek_active_control_grant_for(chat_id: string?, user_id: string?): ControlGrant?
	local share = M.peek_share_for(chat_id)
	local feed = M.control_grants_now:peek()
	local uid = user_id or my_user_id_peek()
	return resolve_active_grant(chat_id, share, feed, auth_org_peek(), uid)
end

function M.pending_control_requests_for(chat_id: string?): { ControlGrant }
	local out: { ControlGrant } = {}
	for _, g in M.control_grants_for(chat_id) do
		if g.status == "pending" then
			table.insert(out, g)
		end
	end
	return out
end

function M.active_control_grants_for(chat_id: string?): { ControlGrant }
	local _tick = control_clock_tick:get()
	local _off = control_clock_offset_ms:get()
	local now = M.now_ms()
	local out: { ControlGrant } = {}
	for _, g in M.control_grants_for(chat_id) do
		if M.is_control_grant_active(g, now) then
			table.insert(out, g)
		end
	end
	return out
end

function M.latest_control_grant_for_user(chat_id: string?, user_id: string?): ControlGrant?
	local _tick = control_clock_tick:get()
	local _off = control_clock_offset_ms:get()
	local uid = user_id or my_user_id_get()
	if not uid or uid == "" then
		return nil
	end
	local latest: ControlGrant? = nil
	for _, g in M.control_grants_for(chat_id) do
		if g.requester_user_id == uid then
			if latest == nil or grant_watermark(g) >= grant_watermark(latest) then
				latest = g
			end
		end
	end
	return latest
end

function M.removed_reason_for(chat_id: string?): string?
	if not chat_id or chat_id == "" then
		return nil
	end
	if M.share_for(chat_id) ~= nil then
		return nil
	end
	local feed = M.shares_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return nil
	end
	local reasons = feed.removed_reasons
	if type(reasons) == "table" and type(reasons[chat_id]) == "string" and reasons[chat_id] ~= "" then
		return reasons[chat_id]
	end
	return nil
end

function M.peek_removed_reason_for(chat_id: string?): string?
	if not chat_id or chat_id == "" then
		return nil
	end
	if M.peek_share_for(chat_id) ~= nil then
		return nil
	end
	local feed = M.shares_now:peek()
	local active_org = auth_org_peek()
	if active_org and feed and feed.org_id and feed.org_id ~= active_org then
		return nil
	end
	local reasons = if feed then feed.removed_reasons else nil
	if type(reasons) == "table" and type(reasons[chat_id]) == "string" and reasons[chat_id] ~= "" then
		return reasons[chat_id]
	end
	return nil
end

function M.is_former_non_owner_share(chat_id: string?): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	if M.share_for(chat_id) ~= nil then
		return false
	end
	local k = seen_share_key(auth_org_get() or M.org_id:get(), my_user_id_get(), chat_id)
	return k ~= nil and seen_non_owner_shares[k] == true
end

function M.peek_is_former_non_owner_share(chat_id: string?): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	if M.peek_share_for(chat_id) ~= nil then
		return false
	end
	local feed = M.shares_now:peek()
	local k = seen_share_key(auth_org_peek() or (if feed then feed.org_id else nil), my_user_id_peek(), chat_id)
	return k ~= nil and seen_non_owner_shares[k] == true
end

function M.is_read_only(chat_id: string?): boolean
	local share = M.share_for(chat_id)
	if not share then
		return M.is_former_non_owner_share(chat_id) or M.removed_reason_for(chat_id) == "chat_deleted"
	end
	if share.frozen == true or (share.archived == true and share.role ~= "owner") then
		return true
	end
	if share.role == "viewer" then
		return M.active_control_grant_for(chat_id) == nil
	end
	return false
end

function M.peek_is_read_only(chat_id: string?): boolean
	local share = M.peek_share_for(chat_id)
	if not share then
		return M.peek_is_former_non_owner_share(chat_id) or M.peek_removed_reason_for(chat_id) == "chat_deleted"
	end
	if share.frozen == true or (share.archived == true and share.role ~= "owner") then
		return true
	end
	if share.role == "viewer" then
		return M.peek_active_control_grant_for(chat_id) == nil
	end
	return false
end

function M.is_viewer_read_only(chat_id: string?, session: any): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	local share = M.share_for(chat_id)
	local current = if session and session.id == chat_id then session else nil
	if current ~= nil and (current.state == "deleted" or current.state == "revoked" or current.state == "missing") then
		return false
	end
	if share ~= nil then
		if share.frozen == true or (share.archived == true and share.role ~= "owner") or (current ~= nil and current.frozen == true) then
			return false
		end
		if share.role ~= "viewer" then
			return false
		end
		return M.active_control_grant_for(chat_id) == nil
	end
	if M.state:get() == "ready" and M.org_id:get() ~= nil then
		return false
	end
	return current ~= nil and not current.frozen and current.role == "viewer"
end

function M.peek_is_viewer_read_only(chat_id: string?, session: any): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	local share = M.peek_share_for(chat_id)
	local current = if session and session.id == chat_id then session else nil
	if current ~= nil and (current.state == "deleted" or current.state == "revoked" or current.state == "missing") then
		return false
	end
	if share ~= nil then
		if share.frozen == true or (share.archived == true and share.role ~= "owner") or (current ~= nil and current.frozen == true) then
			return false
		end
		if share.role ~= "viewer" then
			return false
		end
		return M.peek_active_control_grant_for(chat_id) == nil
	end
	local feed = M.shares_now:peek()
	if feed and feed.state == "ready" and feed.org_id ~= nil then
		return false
	end
	return current ~= nil and not current.frozen and current.role == "viewer"
end

function M.is_composer_blocked(chat_id: string?, session: any): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	local current = if session and session.id == chat_id then session else nil
	if current ~= nil and (current.state == "missing" or current.state == "offline" or current.state == "deleted" or current.state == "revoked" or current.frozen == true) then
		return true
	end
	local share = M.share_for(chat_id)
	if share ~= nil then
		if share.frozen == true or (share.archived == true and share.role ~= "owner") then
			return true
		end
		if share.role == "viewer" then
			return M.active_control_grant_for(chat_id) == nil
		end
		return false
	end
	if (current ~= nil and current.role == "viewer") or M.is_former_non_owner_share(chat_id) or M.removed_reason_for(chat_id) == "chat_deleted" then
		return true
	end
	return false
end

function M.peek_is_composer_blocked(chat_id: string?, session: any): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	local current = if session and session.id == chat_id then session else nil
	if current ~= nil and (current.state == "missing" or current.state == "offline" or current.state == "deleted" or current.state == "revoked" or current.frozen == true) then
		return true
	end
	local share = M.peek_share_for(chat_id)
	if share ~= nil then
		if share.frozen == true or (share.archived == true and share.role ~= "owner") then
			return true
		end
		if share.role == "viewer" then
			return M.peek_active_control_grant_for(chat_id) == nil
		end
		return false
	end
	if (current ~= nil and current.role == "viewer") or M.peek_is_former_non_owner_share(chat_id) or M.peek_removed_reason_for(chat_id) == "chat_deleted" then
		return true
	end
	return false
end

local function pane_slot_for(chat_id: string): PanePresenceSlot?
	local feed = M.pane_presence_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return nil
	end
	local chats = feed.chats
	return if type(chats) == "table" then chats[chat_id] else nil
end

function M.has_pane_presence(chat_id: string?): boolean
	if not chat_id or chat_id == "" then
		return false
	end
	return pane_slot_for(chat_id) ~= nil
end

function M.presence_state_for(chat_id: string?): string
	if not chat_id or chat_id == "" then
		return "idle"
	end
	local feed = M.presence_now:get()
	local active_org = auth_org_get()
	if (not active_org or not feed.org_id or feed.org_id == active_org) and feed.chat_id == chat_id then
		return normalize_state(feed.state)
	end
	local slot = pane_slot_for(chat_id)
	if slot then
		return normalize_state(slot.state)
	end
	return "idle"
end

function M.presence_for(chat_id: string?): { PresenceMember }
	if not chat_id or chat_id == "" then
		return {}
	end
	local feed = M.presence_now:get()
	local active_org = auth_org_get()
	local members: { PresenceMember }? = nil
	if (not active_org or not feed.org_id or feed.org_id == active_org) and feed.chat_id == chat_id then
		members = feed.members
	else
		local slot = pane_slot_for(chat_id)
		if slot then
			members = slot.members
		end
	end
	if not members then
		return {}
	end
	local active: { PresenceMember } = {}
	for _, entry in members do
		if entry.state ~= "left" then
			table.insert(active, entry)
		end
	end
	return active
end

function M.watch_pane_presence(chat_ids: { string })
	pcall(function()
		ui.invoke("multiplayer.watch_pane_presence", { chat_ids = chat_ids })
	end)
end

function M.is_open_door_mine(chat_id: string?): boolean
	if not chat_id or chat_id == "" or not auth.signed_in:get() then
		return false
	end
	local share = M.share_for(chat_id)
	if not share or share.frozen == true or share.archived == true then
		return false
	end
	return M.open_doors:get()[chat_id] == true
end

function M.has_open_door(chat_id: string?): boolean
	if not chat_id or chat_id == "" or not auth.signed_in:get() then
		return false
	end
	local share = M.share_for(chat_id)
	if not share or share.frozen == true or share.archived == true then
		return false
	end
	if M.open_doors:get()[chat_id] == true then
		return true
	end
	for _, entry in M.presence_for(chat_id) do
		if entry.open_door == true then
			return true
		end
	end
	return false
end

function M.set_open_door(chat_id: string?, on: boolean)
	if not chat_id or chat_id == "" then
		return
	end
	if on then
		local share = M.peek_share_for(chat_id)
		if not share or share.frozen == true or share.archived == true or share.role == "viewer" then
			return
		end
	end
	local next_val: boolean? = if on then true else nil
	if M.open_doors:peek()[chat_id] ~= next_val then
		M.open_doors:set_key(chat_id, next_val)
	end
	pcall(M.set_presence, chat_id, "viewing", { open_door = on })
end

local last_door_scope = ""
ui.effect(function()
	local signed = auth.signed_in:get()
	local org = auth_org_get()
	local scope = `{tostring(signed)}:{org or ""}`
	if last_door_scope ~= "" and scope ~= last_door_scope then
		M.open_doors:set({})
	end
	last_door_scope = scope
	local shares_feed = M.shares_now:get()
	if not signed then
		if next(M.open_doors:peek()) ~= nil then
			M.open_doors:set({})
		end
		return
	end
	if shares_feed.state == "ready" and (shares_feed.org_id == nil or shares_feed.org_id == org) then
		for cid in table.clone(M.open_doors:peek()) do
			local s = M.peek_share_for(cid)
			if not s or s.frozen == true or s.archived == true or s.role == "viewer" then
				M.open_doors:set_key(cid, nil)
			end
		end
	end
end)

local function is_deleted(comment: ChatComment): boolean
	return comment.deleted_at ~= nil and comment.deleted_at ~= "" and comment.deleted_at ~= false
end

function M.comments_for(chat_id: string?): { ChatComment }
	if not chat_id or chat_id == "" then
		return {}
	end
	local feed = M.comments_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	if feed.chat_id ~= chat_id then
		return {}
	end
	local visible: { ChatComment } = {}
	for _, comment in feed.comments or {} do
		if not is_deleted(comment) then
			table.insert(visible, comment)
		end
	end
	return visible
end

local function is_removed_reaction(r: MessageReaction): boolean
	return r.removed_at ~= nil and r.removed_at ~= "" and r.removed_at ~= false
end

function M.reactions_for(chat_id: string?): { MessageReaction }
	if not chat_id or chat_id == "" then
		return {}
	end
	local feed = M.reactions_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	if feed.chat_id ~= chat_id then
		return {}
	end
	local active: { MessageReaction } = {}
	for _, r in feed.reactions or {} do
		if not is_removed_reaction(r) then
			table.insert(active, r)
		end
	end
	return active
end

function M.proposals_for(chat_id: string?): { SessionProposal }
	if not chat_id or chat_id == "" then
		return {}
	end
	local feed = M.proposals_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	if feed.chat_id ~= chat_id then
		return {}
	end
	return feed.proposals or {}
end

function M.peek_proposals_for(chat_id: string?): { SessionProposal }
	if not chat_id or chat_id == "" then
		return {}
	end
	local feed = M.proposals_now:peek()
	local active_org = auth_org_peek()
	if active_org and feed and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	if not feed or feed.chat_id ~= chat_id then
		return {}
	end
	return feed.proposals or {}
end

function M.peek_proposals_feed(): ProposalsFeed
	return M.proposals_now:peek()
end

function M.proposals_room_head_seq(chat_id: string?): number
	if not chat_id or chat_id == "" then
		return 0
	end
	local feed = M.proposals_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return 0
	end
	if feed.chat_id ~= chat_id then
		return 0
	end
	return tonumber(feed.current_room_head_seq) or 0
end

function M.peek_proposals_room_head_seq(chat_id: string?): number
	if not chat_id or chat_id == "" then
		return 0
	end
	local feed = M.proposals_now:peek()
	local active_org = auth_org_peek()
	if active_org and feed and feed.org_id and feed.org_id ~= active_org then
		return 0
	end
	if not feed or feed.chat_id ~= chat_id then
		return 0
	end
	return tonumber(feed.current_room_head_seq) or 0
end

function M.open_proposals_count(chat_id: string?): number
	local count = 0
	for _, p in M.proposals_for(chat_id) do
		if p.status == "open" then
			count += 1
		end
	end
	return count
end

function M.reactions_for_message(chat_id: string?, message_id: string?): { GroupedReaction }
	if not chat_id or chat_id == "" or not message_id or message_id == "" then
		return {}
	end
	local all = M.reactions_for(chat_id)
	if #all == 0 then
		return {}
	end
	local me: any = auth.user:get()
	local my_id = if me and type(me.id) == "string" then me.id else nil
	local by_emoji: { [string]: GroupedReaction } = {}
	local order: { string } = {}
	for _, r in all do
		if r.message_id == message_id and type(r.emoji) == "string" and r.emoji ~= "" then
			local group = by_emoji[r.emoji]
			if not group then
				group = {
					emoji = r.emoji,
					count = 0,
					user_ids = {},
					reacted_by_me = false,
				}
				by_emoji[r.emoji] = group
				table.insert(order, r.emoji)
			end
			if not table.find(group.user_ids, r.user_id) then
				table.insert(group.user_ids, r.user_id)
				group.count += 1
			end
			if my_id ~= nil and r.user_id == my_id then
				group.reacted_by_me = true
			end
		end
	end
	local out: { GroupedReaction } = {}
	for _, emoji in order do
		table.insert(out, by_emoji[emoji])
	end
	return out
end

function M.member_user_id(member: any, you_user_id: string?): string?
	if not member then
		return nil
	end
	if type(member.user_id) == "string" and member.user_id ~= "" then
		return member.user_id
	end
	if type(member.userId) == "string" and member.userId ~= "" then
		return member.userId
	end
	if member.you == true and type(you_user_id) == "string" and you_user_id ~= "" then
		return you_user_id
	end
	-- A WorkOS membership key cannot receive chat access or notifications.
	if type(member.id) == "string" and string.sub(member.id, 1, 5) == "user_" then
		return member.id
	end
	return nil
end

function M.resolve_member(user_id: string?, members: { any }?, me_override: any?): ResolvedMember
	local uid = if type(user_id) == "string" and user_id ~= "" then user_id else "unknown"
	local auth_user: any = me_override or auth.user:get()
	local my_id = if auth_user and type(auth_user.id) == "string" then auth_user.id else nil
	if members then
		for _, member in members do
			local resolved_id = M.member_user_id(member, my_id)
			if resolved_id == uid or (resolved_id == nil and member.you == true and my_id == uid) then
				local display = if type(member.name) == "string" and member.name ~= ""
					then member.name
					elseif type(member.username) == "string" and member.username ~= "" then member.username
					elseif type(member.email) == "string" and member.email ~= "" then member.email
					else uid
				return {
					user_id = uid,
					name = display,
					email = member.email,
					handle = member.username or member.handle,
					avatar = member.avatar,
					role = member.role,
					you = member.you == true or (my_id ~= nil and my_id == uid),
				}
			end
		end
	end
	if auth_user and my_id == uid then
		local display = if type(auth_user.name) == "string" and auth_user.name ~= ""
			then auth_user.name
			elseif type(auth_user.handle) == "string" and auth_user.handle ~= "" then auth_user.handle
			elseif type(auth_user.email) == "string" and auth_user.email ~= "" then auth_user.email
			else uid
		return {
			user_id = uid,
			name = display,
			email = auth_user.email,
			handle = auth_user.handle,
			avatar = auth_user.avatar,
			you = true,
		}
	end
	return {
		user_id = uid,
		name = uid,
	}
end

function M.mention_handle(member: any, you_user_id: string?): string
	if type(member) == "table" then
		if type(member.username) == "string" and member.username ~= "" then
			local clean = string.gsub(member.username, "^@+", "")
			if clean ~= "" then
				return clean
			end
		end
		if type(member.handle) == "string" and member.handle ~= "" then
			local clean = string.gsub(member.handle, "^@+", "")
			if clean ~= "" then
				return clean
			end
		end
		if type(member.email) == "string" and member.email ~= "" then
			local local_part = string.match(member.email, "^([^@]+)@")
			if local_part and local_part ~= "" then
				return local_part
			end
		end
		if type(member.name) == "string" and member.name ~= "" then
			local compact = string.lower((string.gsub(member.name, "%s+", "")))
			if compact ~= "" then
				return compact
			end
		end
	end
	return M.member_user_id(member, you_user_id) or "member"
end

local function utc_epoch(y: number, mo: number, d: number, h: number, mi: number, sec: number): number
	local adj_y = if mo <= 2 then y - 1 else y
	local era = math.floor(adj_y / 400)
	local yoe = adj_y - era * 400
	local doy = math.floor((153 * (mo + if mo > 2 then -3 else 9) + 2) / 5) + d - 1
	local doe = yoe * 365 + math.floor(yoe / 4) - math.floor(yoe / 100) + doy
	local days = era * 146097 + doe - 719468
	return days * 86400 + h * 3600 + mi * 60 + sec
end

function M.parse_timestamp(raw: any): number?
	if type(raw) == "number" then
		if raw ~= raw or raw == math.huge or raw == -math.huge or raw < 0 then
			return nil
		end
		return if raw >= 1e11 then math.floor(raw / 1000) else math.floor(raw)
	end
	if type(raw) ~= "string" or raw == "" then
		return nil
	end
	local y, mo, d, h, mi, sec, tail = string.match(raw, "^(%d%d%d%d)-(%d%d)-(%d%d)[T ](%d%d):(%d%d):(%d%d)(.*)$")
	if not y then
		local numeric = tonumber(raw)
		if numeric then
			return M.parse_timestamp(numeric)
		end
		return nil
	end
	local epoch = utc_epoch(
		tonumber(y) :: number,
		tonumber(mo) :: number,
		tonumber(d) :: number,
		tonumber(h) :: number,
		tonumber(mi) :: number,
		tonumber(sec) :: number
	)
	local sign, oh, om = string.match(tail or "", "([+-])(%d%d):?(%d%d)$")
	if sign and oh and om then
		local offset = (tonumber(oh) :: number) * 3600 + (tonumber(om) :: number) * 60
		epoch = if sign == "-" then epoch + offset else epoch - offset
	end
	return epoch
end

function M.get_share(chat_id: string): any
	return ui.call("multiplayer.get_share", { chat_id = chat_id })
end

function M.update_share(params: { [string]: any }): any
	return ui.call("multiplayer.update_share", params)
end

function M.unshare(chat_id: string): any
	return ui.call("multiplayer.unshare", { chat_id = chat_id })
end

function M.add_member(chat_id: string, user_id: string, role: MemberRole, confirm_local_driver: boolean?): any
	return ui.call("multiplayer.add_member", {
		chat_id = chat_id,
		user_id = user_id,
		confirm_local_driver = confirm_local_driver == true,
		role = role,
	})
end

function M.remove_member(chat_id: string, user_id: string): any
	return ui.call("multiplayer.remove_member", {
		chat_id = chat_id,
		user_id = user_id,
	})
end

function M.set_presence(
	chat_id: string,
	state: PresenceState,
	opts: {
		viewport: (PresenceViewport | boolean)?,
		pointer: (PresencePointer | boolean)?,
		open_door: boolean?,
		typing_draft: (string | boolean)?,
	}?
): any
	local payload: { [string]: any } = {
		chat_id = chat_id,
		state = state,
	}
	if opts then
		if opts.viewport ~= nil then
			payload.viewport = opts.viewport
		end
		if opts.pointer ~= nil then
			payload.pointer = opts.pointer
		end
		if opts.open_door ~= nil then
			payload.open_door = opts.open_door
		end
		if opts.typing_draft ~= nil then
			payload.typing_draft = opts.typing_draft
		end
	end
	return ui.call("multiplayer.set_presence", payload)
end

function M.post_comment(
	chat_id: string,
	body: string,
	opts: {
		reply_to_message_id: string?,
		mentions: { string }?,
		anchor: CommentAnchor?,
		request_review: boolean?,
		reviewers: { string }?,
	}?
): any
	local payload: { [string]: any } = {
		chat_id = chat_id,
		body = body,
	}
	if opts then
		if opts.reply_to_message_id and opts.reply_to_message_id ~= "" then
			payload.reply_to_message_id = opts.reply_to_message_id
		end
		if opts.mentions then
			payload.mentions = opts.mentions
		end
		if opts.anchor then
			payload.anchor = opts.anchor
		end
		if opts.request_review == true then
			payload.request_review = true
		end
		if opts.reviewers then
			payload.reviewers = opts.reviewers
		end
	end
	return ui.call("multiplayer.post_comment", payload)
end

function M.request_comment_review(chat_id: string, comment_id: string, reviewers: { string }?): any
	local payload: { [string]: any } = {
		chat_id = chat_id,
		comment_id = comment_id,
	}
	if reviewers then
		payload.reviewers = reviewers
	end
	return ui.call("multiplayer.request_comment_review", payload)
end

function M.edit_comment(chat_id: string, comment_id: string, body: string): any
	return ui.call("multiplayer.edit_comment", {
		chat_id = chat_id,
		comment_id = comment_id,
		body = body,
	})
end

function M.resolve_comment(chat_id: string, comment_id: string, resolved: boolean): any
	return ui.call("multiplayer.resolve_comment", {
		chat_id = chat_id,
		comment_id = comment_id,
		resolved = resolved == true,
	})
end

function M.link_comment_review(
	chat_id: string,
	comment_id: string,
	opts: {
		request_message_id: string?,
		result_message_id: string?,
		expected_request_message_id: string?,
		previous_request_message_id: string?,
	}
): any
	local payload: { [string]: any } = {
		chat_id = chat_id,
		comment_id = comment_id,
	}
	if opts.request_message_id and opts.request_message_id ~= "" then
		payload.request_message_id = opts.request_message_id
	end
	if opts.result_message_id and opts.result_message_id ~= "" then
		payload.result_message_id = opts.result_message_id
	end
	if opts.expected_request_message_id and opts.expected_request_message_id ~= "" then
		payload.expected_request_message_id = opts.expected_request_message_id
	end
	if opts.previous_request_message_id ~= nil then
		payload.previous_request_message_id = opts.previous_request_message_id
	end
	return ui.call("multiplayer.link_comment_review", payload)
end

function M.delete_comment(chat_id: string, comment_id: string): any
	return ui.call("multiplayer.delete_comment", {
		chat_id = chat_id,
		comment_id = comment_id,
	})
end

function M.add_reaction(chat_id: string, message_id: string, emoji: string): any
	return ui.call("multiplayer.add_reaction", {
		chat_id = chat_id,
		message_id = message_id,
		emoji = emoji,
	})
end

function M.remove_reaction(chat_id: string, message_id: string, emoji: string): any
	return ui.call("multiplayer.remove_reaction", {
		chat_id = chat_id,
		message_id = message_id,
		emoji = emoji,
	})
end

function M.toggle_reaction(chat_id: string, message_id: string, emoji: string): any
	local me: any = auth.user:peek()
	local my_id = if me and type(me.id) == "string" then me.id else nil
	local feed = M.reactions_now:peek()
	local already = false
	if my_id and feed and feed.chat_id == chat_id then
		for _, r in feed.reactions or {} do
			if r.message_id == message_id and r.user_id == my_id and r.emoji == emoji and not is_removed_reaction(r) then
				already = true
				break
			end
		end
	end
	if already then
		return M.remove_reaction(chat_id, message_id, emoji)
	end
	return M.add_reaction(chat_id, message_id, emoji)
end

function M.fork_chat(params: ForkChatParams): any
	return ui.call("multiplayer.fork_chat", params)
end

function M.list_proposals(chat_id: string, after_seq: number?): any
	local payload: { [string]: any } = { chat_id = chat_id }
	if after_seq ~= nil then
		payload.after_seq = after_seq
	end
	return ui.call("multiplayer.list_proposals", payload)
end

function M.create_proposal(chat_id: string, params: {
	id: string?,
	client_request_id: string?,
	title: string,
	rationale: string,
	test_evidence: string?,
	base_message_id: string?,
	base_head_seq: number?,
	base_branch: string?,
	changes: { ProposalChange },
}): any
	local payload: { [string]: any } = {
		chat_id = chat_id,
		title = params.title,
		rationale = params.rationale,
		changes = params.changes,
	}
	if params.id and params.id ~= "" then
		payload.id = params.id
	end
	if params.client_request_id and params.client_request_id ~= "" then
		payload.client_request_id = params.client_request_id
	end
	if params.test_evidence and params.test_evidence ~= "" then
		payload.test_evidence = params.test_evidence
	end
	if params.base_message_id and params.base_message_id ~= "" then
		payload.base_message_id = params.base_message_id
	end
	if params.base_head_seq ~= nil then
		payload.base_head_seq = params.base_head_seq
	end
	if params.base_branch and params.base_branch ~= "" then
		payload.base_branch = params.base_branch
	end
	return ui.call("multiplayer.create_proposal", payload)
end

function M.update_proposal(chat_id: string, proposal_id: string, params: {
	action: "accept" | "decline" | "reopen" | "link_apply",
	expected_rev_seq: number?,
	acknowledge_stale: boolean?,
	acknowledged_room_head_seq: number?,
	acknowledged_conflict_files: { string }?,
	acknowledged_conflict_proposal_ids: { string }?,
	decision_note: string?,
	applied_request_message_id: string?,
	applied_result_message_id: string?,
}): any
	local payload: { [string]: any } = {
		chat_id = chat_id,
		proposal_id = proposal_id,
		action = params.action,
	}
	if params.expected_rev_seq ~= nil then
		payload.expected_rev_seq = params.expected_rev_seq
	end
	if params.acknowledge_stale == true then
		payload.acknowledge_stale = true
	end
	if params.acknowledged_room_head_seq ~= nil then
		payload.acknowledged_room_head_seq = params.acknowledged_room_head_seq
	end
	if params.acknowledged_conflict_files ~= nil then
		payload.acknowledged_conflict_files = params.acknowledged_conflict_files
	end
	if params.acknowledged_conflict_proposal_ids ~= nil then
		payload.acknowledged_conflict_proposal_ids = params.acknowledged_conflict_proposal_ids
	end
	if params.decision_note and params.decision_note ~= "" then
		payload.decision_note = params.decision_note
	end
	if params.applied_request_message_id and params.applied_request_message_id ~= "" then
		payload.applied_request_message_id = params.applied_request_message_id
	end
	if params.applied_result_message_id and params.applied_result_message_id ~= "" then
		payload.applied_result_message_id = params.applied_result_message_id
	end
	return ui.call("multiplayer.update_proposal", payload)
end

function M.list_control_grants(chat_id: string, after_seq: number?): any
	local payload: { [string]: any } = { chat_id = chat_id }
	if after_seq ~= nil then
		payload.after_seq = after_seq
	end
	return ui.call("multiplayer.list_control_grants", payload)
end

function M.request_control(chat_id: string, params: {
	scope: ControlGrantScope,
	reason: string?,
	client_request_id: string?,
}): any
	local payload: { [string]: any } = {
		chat_id = chat_id,
		scope = params.scope,
	}
	if params.reason and params.reason ~= "" then
		payload.reason = params.reason
	end
	if params.client_request_id and params.client_request_id ~= "" then
		payload.client_request_id = params.client_request_id
	end
	return ui.call("multiplayer.request_control", payload)
end

function M.update_control_grant(chat_id: string, grant_id: string, params: {
	action: "approve" | "decline" | "revoke",
	expected_rev_seq: number?,
	decision_note: string?,
	confirm_local_driver: boolean?,
}): any
	local payload: { [string]: any } = {
		chat_id = chat_id,
		grant_id = grant_id,
		action = params.action,
	}
	if params.expected_rev_seq ~= nil then
		payload.expected_rev_seq = params.expected_rev_seq
	end
	if params.decision_note and params.decision_note ~= "" then
		payload.decision_note = params.decision_note
	end
	if params.confirm_local_driver == true then
		payload.confirm_local_driver = true
	end
	return ui.call("multiplayer.update_control_grant", payload)
end

function M.retry_shares(): any
	return ui.call("multiplayer.retry_shares", {})
end

function M.retry_active(): any
	return ui.call("multiplayer.retry_active", {})
end

function M.retry_inbox(): any
	return ui.call("multiplayer.retry_inbox", {})
end

function M.list_notifications(opts: {
	limit: number?,
	before_created_at: number?,
	before_id: string?,
	unread_only: boolean?,
	kind: string?,
}?): any
	local payload: { [string]: any } = {}
	if opts then
		if opts.limit then
			payload.limit = opts.limit
		end
		if opts.before_created_at then
			payload.before_created_at = opts.before_created_at
		end
		if opts.before_id and opts.before_id ~= "" then
			payload.before_id = opts.before_id
		end
		if opts.unread_only == true then
			payload.unread_only = true
		end
		if opts.kind and opts.kind ~= "" then
			payload.kind = opts.kind
		end
	end
	return ui.call("multiplayer.list_notifications", payload)
end

function M.mark_notification_read(id: string): any
	return ui.call("multiplayer.mark_notification_read", { id = id })
end

function M.mark_all_notifications_read(opts: {
	chat_id: string?,
	kind: string?,
	up_to_created_at: number?,
}?): any
	local payload: { [string]: any } = {}
	if opts then
		if opts.chat_id and opts.chat_id ~= "" then
			payload.chat_id = opts.chat_id
		end
		if opts.kind and opts.kind ~= "" then
			payload.kind = opts.kind
		end
		if opts.up_to_created_at then
			payload.up_to_created_at = opts.up_to_created_at
		end
	end
	return ui.call("multiplayer.mark_all_notifications_read", payload)
end

function M.list_visits(): any
	return ui.call("multiplayer.list_visits", {})
end

function M.record_visit(chat_id: string, opts: {
	visited_at: number?,
	last_message_id: string?,
	last_comment_seq: number?,
	last_reaction_seq: number?,
}?): any
	local payload: { [string]: any } = { chat_id = chat_id }
	if opts then
		if opts.visited_at then
			payload.visited_at = opts.visited_at
		end
		if opts.last_message_id and opts.last_message_id ~= "" then
			payload.last_message_id = opts.last_message_id
		end
		if opts.last_comment_seq ~= nil then
			payload.last_comment_seq = opts.last_comment_seq
		end
		if opts.last_reaction_seq ~= nil then
			payload.last_reaction_seq = opts.last_reaction_seq
		end
	end
	return ui.call("multiplayer.record_visit", payload)
end

return M
