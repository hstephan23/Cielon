--!strict

local auth = require("@account/auth")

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
	acl_version: number,
	updated_at: any?,
	role: ShareRole,
	members: { ShareMember },
}

export type PresenceMember = {
	user_id: string,
	device_id: string?,
	state: PresenceState,
	role: string?,
	updated_at: any?,
}

export type ChatComment = {
	seq: number,
	id: string,
	chat_id: string,
	author_user_id: string,
	body: string,
	reply_to_message_id: string?,
	mentions: { string },
	created_at: any?,
	edited_at: any?,
	deleted_at: any?,
}

export type SubscriptionState = "idle" | "loading" | "ready" | "disconnected" | "failed" | "unavailable"

export type SharesFeed = {
	org_id: string?,
	shares: { ShareSummary },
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
	atMessageId: string?,
	forkedAtMs: number?,
	forkedByUserId: string?,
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

M.comments_now = ui.shared("multiplayer.comments", {
	org_id = nil,
	chat_id = nil,
	comments = {} :: { ChatComment },
	state = "idle",
	error = nil,
} :: CommentsFeed)

M.org_id = ui.computed(function(): string?
	return M.shares_now:get().org_id
end)

M.shares = ui.computed(function(): { ShareSummary }
	local feed = M.shares_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	local list = feed.shares or {}
	if not active_org then
		return list
	end
	local filtered: { ShareSummary } = {}
	for _, share in list do
		if not share.org_id or share.org_id == "" or share.org_id == active_org then
			table.insert(filtered, share)
		end
	end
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
		if M.has_audience(share) then table.insert(visible, share) end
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
	local share = find_share(if feed then feed.shares else nil, chat_id)
	if share and active_org and share.org_id and share.org_id ~= "" and share.org_id ~= active_org then
		return nil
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

function M.is_read_only(chat_id: string?): boolean
	local share = M.share_for(chat_id)
	if not share then
		return false
	end
	return share.frozen == true or share.role == "viewer"
end

function M.presence_for(chat_id: string?): { PresenceMember }
	if not chat_id or chat_id == "" then
		return {}
	end
	local feed = M.presence_now:get()
	local active_org = auth_org_get()
	if active_org and feed.org_id and feed.org_id ~= active_org then
		return {}
	end
	if feed.chat_id ~= chat_id then
		return {}
	end
	local active: { PresenceMember } = {}
	for _, entry in feed.members or {} do
		if entry.state ~= "left" then
			table.insert(active, entry)
		end
	end
	return active
end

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
			if resolved_id == uid or (member.you == true and my_id == uid) then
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

function M.parse_timestamp(raw: any): number?
	if type(raw) == "number" then
		return if raw > 1e12 then math.floor(raw / 1000) else math.floor(raw)
	end
	if type(raw) ~= "string" or raw == "" then
		return nil
	end
	local y, mo, d, h, mi, sec = string.match(raw, "^(%d%d%d%d)-(%d%d)-(%d%d)[T ](%d%d):(%d%d):(%d%d)")
	if not y then
		return nil
	end
	return os.time({
		year = tonumber(y) :: number,
		month = tonumber(mo) :: number,
		day = tonumber(d) :: number,
		hour = tonumber(h) :: number,
		min = tonumber(mi) :: number,
		sec = tonumber(sec) :: number,
	})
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

function M.set_presence(chat_id: string, state: PresenceState): any
	return ui.call("multiplayer.set_presence", {
		chat_id = chat_id,
		state = state,
	})
end

function M.post_comment(chat_id: string, body: string, opts: { reply_to_message_id: string?, mentions: { string }? }?): any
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
	end
	return ui.call("multiplayer.post_comment", payload)
end

function M.edit_comment(chat_id: string, comment_id: string, body: string): any
	return ui.call("multiplayer.edit_comment", {
		chat_id = chat_id,
		comment_id = comment_id,
		body = body,
	})
end

function M.delete_comment(chat_id: string, comment_id: string): any
	return ui.call("multiplayer.delete_comment", {
		chat_id = chat_id,
		comment_id = comment_id,
	})
end

function M.fork_chat(params: ForkChatParams): any
	return ui.call("multiplayer.fork_chat", params)
end

function M.retry_shares(): any
	return ui.call("multiplayer.retry_shares", {})
end

function M.retry_active(): any
	return ui.call("multiplayer.retry_active", {})
end

return M
