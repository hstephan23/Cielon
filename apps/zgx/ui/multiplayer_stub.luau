--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local settings_store = require("@app/screens/settings/store")

local M = {}

local calls = ui.state("multiplayer_stub_calls", {} :: { string })
local shares_map = ui.state("multiplayer_stub_shares", {} :: { [string]: multiplayer.ShareSummary })
local share_order = ui.state("multiplayer_stub_order", {} :: { string })
local presence_map = ui.state("multiplayer_stub_presence", {} :: { [string]: { multiplayer.PresenceMember } })
local comments_map = ui.state("multiplayer_stub_comments", {} :: { [string]: { multiplayer.ChatComment } })
local reactions_map = ui.state("multiplayer_stub_reactions", {} :: { [string]: { multiplayer.MessageReaction } })
local forks_log = ui.state("multiplayer_stub_forks", {} :: { any })
local active_chat = ui.state("multiplayer_stub_active_chat", nil :: string?)
local shares_state_val = ui.state("multiplayer_stub_shares_state", "ready")
local shares_error_val = ui.state("multiplayer_stub_shares_error", nil :: string?)
local presence_state_val = ui.state("multiplayer_stub_presence_state", nil :: string?)
local presence_error_val = ui.state("multiplayer_stub_presence_error", nil :: string?)
local comments_state_val = ui.state("multiplayer_stub_comments_state", nil :: string?)
local comments_error_val = ui.state("multiplayer_stub_comments_error", nil :: string?)
local reactions_state_val = ui.state("multiplayer_stub_reactions_state", nil :: string?)
local reactions_error_val = ui.state("multiplayer_stub_reactions_error", nil :: string?)
local fixture_chats = ui.shared("fixture.chats", {} :: { [string]: any })
local next_seq = 100
local next_reaction_seq = 100
local next_fork = 0
local fork_fail_next: string? = nil
local fork_hold = false
local pending_fork: { ok: ((any) -> ())?, bad: ((any) -> ())?, finish: () -> any }? = nil
local hold_next_op = false
local pending_ops: { { ok: ((any) -> ())?, bad: ((any) -> ())?, finish: () -> any, err: string? } } = {}

local function log(entry: string)
	calls:push(entry)
end

local function settled(value: any, word: string?): any
	local p = { done = true }
	function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
		if word then
			if bad then
				bad({ message = word })
			end
		elseif ok then
			ok(value)
		end
	end
	return p
end

local function maybe_hold(finish: () -> any, word: string?): any
	if hold_next_op then
		hold_next_op = false
		local p: { [string]: any } = { done = false }
		function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
			table.insert(pending_ops, { ok = ok, bad = bad, finish = finish, err = word })
		end
		return p
	end
	if word then
		return settled(nil, word)
	end
	return settled(finish())
end

local function auth_org_id(): string?
	local acc: any = auth.account:peek()
	return if type(acc) == "table" then acc.organization_id else nil
end

local function my_user_id(): string
	local me: any = auth.user:peek()
	if me and type(me.id) == "string" and me.id ~= "" then
		return me.id
	end
	return "user_ada"
end

local function sync()
	local org = auth_org_id()
	local map = shares_map:peek()
	local order = share_order:peek()
	local list: { multiplayer.ShareSummary } = {}
	for _, id in order do
		if map[id] then
			table.insert(list, table.clone(map[id]))
		end
	end
	multiplayer.shares_now:set({
		org_id = org,
		shares = list,
		state = shares_state_val:peek() or "ready",
		error = shares_error_val:peek(),
	})

	local chat_id = active_chat:peek()
	if chat_id and chat_id ~= "" then
		local p_state = presence_state_val:peek() or "ready"
		local c_state = comments_state_val:peek() or "ready"
		local r_state = reactions_state_val:peek() or "ready"
		local p = if p_state == "ready" then (presence_map:peek()[chat_id] or {}) else {}
		local c = comments_map:peek()[chat_id] or {}
		local r = reactions_map:peek()[chat_id] or {}
		multiplayer.presence_now:set({
			org_id = org,
			chat_id = chat_id,
			members = table.clone(p),
			state = p_state,
			error = presence_error_val:peek(),
		})
		multiplayer.comments_now:set({
			org_id = org,
			chat_id = chat_id,
			comments = table.clone(c),
			state = c_state,
			error = comments_error_val:peek(),
		})
		multiplayer.reactions_now:set({
			org_id = org,
			chat_id = chat_id,
			reactions = table.clone(r),
			state = r_state,
			error = reactions_error_val:peek(),
		})
	else
		multiplayer.presence_now:set({
			org_id = org,
			chat_id = nil,
			members = {},
			state = "idle",
			error = nil,
		})
		multiplayer.comments_now:set({
			org_id = org,
			chat_id = nil,
			comments = {},
			state = "idle",
			error = nil,
		})
		multiplayer.reactions_now:set({
			org_id = org,
			chat_id = nil,
			reactions = {},
			state = "idle",
			error = nil,
		})
	end
end

ui.effect(function()
	local cur = route.current:get()
	local next_id = if cur.name == "session" then cur.session else nil
	if active_chat:peek() ~= next_id then
		active_chat:set(next_id)
		sync()
	end
end)

local last_stub_org: string? = nil
ui.effect(function()
	local acc: any = auth.account:get()
	local org = if type(acc) == "table" then acc.organization_id else nil
	if last_stub_org ~= org then
		last_stub_org = org
		sync()
	end
end)

ui.effect(function()
	shares_state_val:get()
	shares_error_val:get()
	presence_state_val:get()
	presence_error_val:get()
	comments_state_val:get()
	comments_error_val:get()
	reactions_map:get()
	reactions_state_val:get()
	reactions_error_val:get()
	sync()
end)

local function clone_share(s: multiplayer.ShareSummary): multiplayer.ShareSummary
	local copy = table.clone(s)
	copy.members = if s.members then table.clone(s.members) else {}
	return copy
end

local function upsert_share(s: multiplayer.ShareSummary)
	local map = table.clone(shares_map:peek())
	local order = table.clone(share_order:peek())
	map[s.chat_id] = s
	if not table.find(order, s.chat_id) then
		table.insert(order, s.chat_id)
	end
	shares_map:set(map)
	share_order:set(order)
	sync()
end

local function check_policy(host_kind: string, org_role: string?, adding_driver: boolean?): string?
	local policies: any = settings_store.policies:peek()
	local whole_org = if policies and policies.allowWholeOrgShare ~= nil then policies.allowWholeOrgShare == true else true
	if org_role and org_role ~= "none" and not whole_org then
		return "policy_denied"
	end
	if host_kind == "local" and policies and policies.allowLocalHostDrivers == false and (org_role == "driver" or adding_driver == true) then
		return "policy_denied"
	end
	return nil
end

local mp = multiplayer :: any

mp.get_share = function(chat_id: string): any
	log(`multiplayer.get_share:{chat_id}`)
	local s = shares_map:peek()[chat_id]
	return settled({ share = if s then clone_share(s) else nil })
end

mp.update_share = function(params: { [string]: any }): any
	local chat_id = tostring(params.chat_id or params.chatId or "")
	local org_role = params.org_role or params.orgRole
	log(`multiplayer.update_share:{chat_id}:{tostring(org_role or "-")}:lw={tostring(params.local_write_opt_in)}:lt={tostring(params.local_terminal_opt_in)}:oa={tostring(params.owner_only_approvals)}`)
	if chat_id == "" then
		return settled(nil, "invalid")
	end
	local prev = shares_map:peek()[chat_id]
	local host_kind = tostring(params.host_kind or (if prev then prev.host_kind else "local"))
	local adding_driver = false
	if type(params.members) == "table" then
		for _, entry in params.members do
			if type(entry) == "table" and entry.role == "driver" then
				adding_driver = true
			end
		end
	end
	if host_kind == "local" and org_role == "driver" and not params.confirm_local_driver then
		return maybe_hold(function() return nil end, "policy_denied")
	end
	local denied = check_policy(host_kind, org_role, adding_driver)
	if denied then
		return settled(nil, denied)
	end
	local s: multiplayer.ShareSummary = if prev
		then clone_share(prev)
		else {
			chat_id = chat_id,
			org_id = auth_org_id() or "org_1",
			owner_user_id = my_user_id(),
			host_device_id = params.host_device_id or "mac",
			host_kind = host_kind :: multiplayer.HostKind,
			space_id = params.space_id,
			branch = params.branch,
			title = params.title or "Shared session",
			org_role = "none",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 1,
			role = "owner",
			members = {},
		}
	if org_role then
		s.org_role = org_role
	end
	if type(params.members) == "table" then
		local next_members: { multiplayer.ShareMember } = {}
		for _, entry in params.members do
			local uid = if type(entry) == "table" then tostring(entry.user_id or entry.userId or "") else ""
			if uid ~= "" then
				local role = if tostring(entry.role) == "driver" then "driver" else "viewer"
				table.insert(next_members, { user_id = uid, role = role :: multiplayer.MemberRole, invited_by = my_user_id() })
			end
		end
		s.members = next_members
	end
	if params.local_write_opt_in ~= nil then
		s.local_write_opt_in = params.local_write_opt_in == true
	end
	if params.local_terminal_opt_in ~= nil then
		s.local_terminal_opt_in = params.local_terminal_opt_in == true
	end
	if params.owner_only_approvals ~= nil then
		s.owner_only_approvals = params.owner_only_approvals == true
	end
	if params.frozen ~= nil then
		s.frozen = params.frozen == true
	end
	s.acl_version = (s.acl_version or 0) + 1
	return maybe_hold(function()
		upsert_share(s)
		return { share = clone_share(s) }
	end)
end

mp.unshare = function(chat_id: string): any
	log(`multiplayer.unshare:{chat_id}`)
	return maybe_hold(function()
		local map = table.clone(shares_map:peek())
		map[chat_id] = nil
		local order: { string } = {}
		for _, id in share_order:peek() do
			if id ~= chat_id then
				table.insert(order, id)
			end
		end
		shares_map:set(map)
		share_order:set(order)
		sync()
		return { ok = true }
	end)
end

mp.add_member = function(chat_id: string, user_id: string, role: multiplayer.MemberRole, confirmed: boolean?): any
	log(`multiplayer.add_member:{chat_id}:{user_id}:{role}`)
	local prev = shares_map:peek()[chat_id]
	if not prev then
		return maybe_hold(function() return nil end, "not_found")
	end
	if prev.host_kind == "local" and role == "driver" and not confirmed then
		return maybe_hold(function() return nil end, "policy_denied")
	end
	local denied = check_policy(prev.host_kind, nil, role == "driver")
	if denied then
		return maybe_hold(function() return nil end, denied)
	end
	local s: multiplayer.ShareSummary = clone_share(prev)
	local replaced = false
	for i, m in s.members do
		if m.user_id == user_id then
			s.members[i] = { user_id = user_id, role = role, invited_by = my_user_id() }
			replaced = true
			break
		end
	end
	if not replaced then
		table.insert(s.members, { user_id = user_id, role = role, invited_by = my_user_id() })
	end
	s.acl_version = (s.acl_version or 0) + 1
	return maybe_hold(function()
		upsert_share(s)
		return { share = clone_share(s) }
	end)
end

mp.remove_member = function(chat_id: string, user_id: string): any
	log(`multiplayer.remove_member:{chat_id}:{user_id}`)
	local prev = shares_map:peek()[chat_id]
	if not prev then
		return maybe_hold(function() return nil end, "not_found")
	end
	local s = clone_share(prev)
	local kept: { multiplayer.ShareMember } = {}
	for _, m in s.members do
		if m.user_id ~= user_id then
			table.insert(kept, m)
		end
	end
	s.members = kept
	s.acl_version = (s.acl_version or 0) + 1
	return maybe_hold(function()
		upsert_share(s)
		return { share = clone_share(s) }
	end)
end

mp.set_presence = function(chat_id: string, state: multiplayer.PresenceState): any
	log(`multiplayer.set_presence:{chat_id}:{state}`)
	local all = table.clone(presence_map:peek())
	local list = table.clone(all[chat_id] or {})
	local uid = my_user_id()
	local filtered: { multiplayer.PresenceMember } = {}
	for _, entry in list do
		if entry.user_id ~= uid then
			table.insert(filtered, entry)
		end
	end
	if state ~= "left" then
		table.insert(filtered, { user_id = uid, state = state, updated_at = os.time() })
	end
	all[chat_id] = filtered
	presence_map:set(all)
	sync()
	return settled({ ok = true })
end

mp.post_comment = function(
	chat_id: string,
	body: string,
	opts: { reply_to_message_id: string?, mentions: { string }?, anchor: multiplayer.CommentAnchor? }?
): any
	local mentions = if opts and opts.mentions then opts.mentions else {}
	log(`multiplayer.post_comment:{chat_id}:{table.concat(mentions, ",")}:{body}`)
	return maybe_hold(function()
		next_seq += 1
		local anchor = if opts and opts.anchor then table.clone(opts.anchor) else nil
		local reply_to = if opts then opts.reply_to_message_id else nil
		if (not reply_to or reply_to == "") and anchor and anchor.kind == "message" and anchor.message_id then
			reply_to = anchor.message_id
		end
		local comment: multiplayer.ChatComment = {
			seq = next_seq,
			rev_seq = next_seq,
			id = `note_{next_seq}`,
			chat_id = chat_id,
			author_user_id = my_user_id(),
			body = body,
			reply_to_message_id = reply_to,
			mentions = table.clone(mentions),
			created_at = os.time(),
			edited_at = nil,
			deleted_at = nil,
			anchor = anchor,
			resolved_at = nil,
			resolved_by_user_id = nil,
		}
		local all = table.clone(comments_map:peek())
		local list = table.clone(all[chat_id] or {})
		table.insert(list, comment)
		all[chat_id] = list
		comments_map:set(all)
		sync()
		return { comment = comment }
	end)
end

mp.resolve_comment = function(chat_id: string, comment_id: string, resolved: boolean): any
	log(`multiplayer.resolve_comment:{chat_id}:{comment_id}:{tostring(resolved == true)}`)
	local share = shares_map:peek()[chat_id]
	if share and share.frozen then
		return maybe_hold(function() return nil end, "frozen")
	end
	local all = table.clone(comments_map:peek())
	local list = table.clone(all[chat_id] or {})
	local found_idx: number? = nil
	local me = my_user_id()
	for i, c in list do
		if c.id == comment_id then
			local allowed = (share and (share.role == "owner" or share.role == "driver")) or c.author_user_id == me
			if not allowed then
				return maybe_hold(function() return nil end, "forbidden")
			end
			found_idx = i
			break
		end
	end
	if not found_idx then
		return maybe_hold(function() return nil end, "not_found")
	end
	return maybe_hold(function()
		local copy = table.clone(list[found_idx :: number])
		if resolved == true then
			if copy.resolved_at == nil then
				next_seq += 1
				copy.rev_seq = next_seq
				copy.resolved_at = os.time()
				copy.resolved_by_user_id = me
			end
		elseif copy.resolved_at ~= nil then
			next_seq += 1
			copy.rev_seq = next_seq
			copy.resolved_at = nil
			copy.resolved_by_user_id = nil
			copy.reopened_at = os.time()
			copy.reopened_by_user_id = me
		end
		list[found_idx :: number] = copy
		all[chat_id] = list
		comments_map:set(all)
		sync()
		return { comment = copy }
	end)
end

mp.link_comment_review = function(
	chat_id: string,
	comment_id: string,
	opts: {
		request_message_id: string?,
		result_message_id: string?,
		expected_request_message_id: string?,
		previous_request_message_id: string?,
	}
): any
	log(`multiplayer.link_comment_review:{chat_id}:{comment_id}:{opts.request_message_id or ""}:{opts.result_message_id or ""}`)
	local share = shares_map:peek()[chat_id]
	if share and share.frozen then
		return maybe_hold(function() return nil end, "frozen")
	end
	if share and share.role ~= "owner" and share.role ~= "driver" then
		return maybe_hold(function() return nil end, "forbidden")
	end
	local all = table.clone(comments_map:peek())
	local list = table.clone(all[chat_id] or {})
	local found_idx: number? = nil
	for i, c in list do
		if c.id == comment_id then
			found_idx = i
			break
		end
	end
	if not found_idx then
		return maybe_hold(function() return nil end, "not_found")
	end
	local function validate_review_state(existing: any): boolean
		local cur_req = existing.reviewed_request_message_id
		if opts.request_message_id and opts.request_message_id ~= "" and cur_req ~= opts.request_message_id then
			if opts.previous_request_message_id ~= nil then
				local want_prev = if opts.previous_request_message_id == "" then nil else opts.previous_request_message_id
				if cur_req ~= want_prev then
					return false
				end
			elseif opts.expected_request_message_id and opts.expected_request_message_id ~= "" then
				local ok_cond = if opts.expected_request_message_id == opts.request_message_id
					then cur_req == nil
					else cur_req == opts.expected_request_message_id
				if not ok_cond then
					return false
				end
			end
			cur_req = opts.request_message_id
		end
		if opts.result_message_id and opts.result_message_id ~= "" then
			local required = opts.expected_request_message_id or opts.request_message_id
			if required and cur_req ~= required then
				return false
			end
			if not cur_req or cur_req == "" then
				return false
			end
		end
		return true
	end
	if not validate_review_state(list[found_idx :: number]) then
		return maybe_hold(function() return nil end, "stale_review_request")
	end
	return maybe_hold(function()
		local cur_all = table.clone(comments_map:peek())
		local cur_list = table.clone(cur_all[chat_id] or {})
		local cur_idx: number? = nil
		for i, c in cur_list do
			if c.id == comment_id then
				cur_idx = i
				break
			end
		end
		if not cur_idx then
			return nil
		end
		local copy = table.clone(cur_list[cur_idx :: number])
		if not validate_review_state(copy) then
			return nil
		end
		local me = my_user_id()
		local changed = false
		if opts.request_message_id and opts.request_message_id ~= "" and copy.reviewed_request_message_id ~= opts.request_message_id then
			copy.reviewed_request_message_id = opts.request_message_id
			copy.reviewed_result_message_id = nil
			copy.reviewed_by_user_id = me
			copy.reviewed_at = os.time()
			changed = true
		end
		if opts.result_message_id and opts.result_message_id ~= "" then
			local required = opts.expected_request_message_id or opts.request_message_id
			if required and copy.reviewed_request_message_id ~= required then
				return { comment = copy }
			end
			if copy.reviewed_result_message_id ~= opts.result_message_id then
				copy.reviewed_result_message_id = opts.result_message_id
				if not copy.reviewed_by_user_id then
					copy.reviewed_by_user_id = me
				end
				if copy.reviewed_at == nil then
					copy.reviewed_at = os.time()
				end
				changed = true
			end
		end
		if changed then
			next_seq += 1
			copy.rev_seq = next_seq
		end
		cur_list[cur_idx :: number] = copy
		cur_all[chat_id] = cur_list
		comments_map:set(cur_all)
		sync()
		return { comment = copy }
	end)
end

mp.add_reaction = function(chat_id: string, message_id: string, emoji: string): any
	log(`multiplayer.add_reaction:{chat_id}:{message_id}:{emoji}`)
	local share = shares_map:peek()[chat_id]
	if share and share.frozen then
		return maybe_hold(function() return nil end, "frozen")
	end
	return maybe_hold(function()
		local me = my_user_id()
		local all = table.clone(reactions_map:peek())
		local list = table.clone(all[chat_id] or {})
		for i, r in list do
			if r.message_id == message_id and r.user_id == me and r.emoji == emoji then
				if r.removed_at == nil then
					return { ok = true, reaction = table.clone(r) }
				end
				next_reaction_seq += 1
				local copy = table.clone(r)
				copy.rev_seq = next_reaction_seq
				copy.created_at = os.time()
				copy.removed_at = nil
				list[i] = copy
				all[chat_id] = list
				reactions_map:set(all)
				sync()
				return { ok = true, reaction = copy }
			end
		end
		next_reaction_seq += 1
		local created: multiplayer.MessageReaction = {
			seq = next_reaction_seq,
			rev_seq = next_reaction_seq,
			chat_id = chat_id,
			message_id = message_id,
			user_id = me,
			emoji = emoji,
			created_at = os.time(),
			removed_at = nil,
		}
		table.insert(list, created)
		all[chat_id] = list
		reactions_map:set(all)
		sync()
		return { ok = true, reaction = created }
	end)
end

mp.remove_reaction = function(chat_id: string, message_id: string, emoji: string): any
	log(`multiplayer.remove_reaction:{chat_id}:{message_id}:{emoji}`)
	local share = shares_map:peek()[chat_id]
	if share and share.frozen then
		return maybe_hold(function() return nil end, "frozen")
	end
	return maybe_hold(function()
		local me = my_user_id()
		local all = table.clone(reactions_map:peek())
		local list = table.clone(all[chat_id] or {})
		for i, r in list do
			if r.message_id == message_id and r.user_id == me and r.emoji == emoji then
				if r.removed_at ~= nil then
					return { ok = true, reaction = table.clone(r) }
				end
				next_reaction_seq += 1
				local copy = table.clone(r)
				copy.rev_seq = next_reaction_seq
				copy.removed_at = os.time()
				list[i] = copy
				all[chat_id] = list
				reactions_map:set(all)
				sync()
				return { ok = true, reaction = copy }
			end
		end
		return { ok = true, reaction = nil }
	end)
end

mp.edit_comment = function(chat_id: string, comment_id: string, body: string): any
	log(`multiplayer.edit_comment:{chat_id}:{comment_id}:{body}`)
	local all = table.clone(comments_map:peek())
	local list = table.clone(all[chat_id] or {})
	local found_idx: number? = nil
	for i, c in list do
		if c.id == comment_id then
			if c.author_user_id ~= my_user_id() then
				return maybe_hold(function() return nil end, "forbidden")
			end
			found_idx = i
			break
		end
	end
	if not found_idx then
		return maybe_hold(function() return nil end, "not_found")
	end
	return maybe_hold(function()
		local copy = table.clone(list[found_idx :: number])
		copy.body = body
		copy.edited_at = os.time()
		list[found_idx :: number] = copy
		all[chat_id] = list
		comments_map:set(all)
		sync()
		return { comment = copy }
	end)
end

mp.delete_comment = function(chat_id: string, comment_id: string): any
	log(`multiplayer.delete_comment:{chat_id}:{comment_id}`)
	local all = table.clone(comments_map:peek())
	local list = table.clone(all[chat_id] or {})
	local found_idx: number? = nil
	for i, c in list do
		if c.id == comment_id then
			if c.author_user_id ~= my_user_id() then
				return maybe_hold(function() return nil end, "forbidden")
			end
			found_idx = i
			break
		end
	end
	if not found_idx then
		return maybe_hold(function() return nil end, "not_found")
	end
	return maybe_hold(function()
		local copy = table.clone(list[found_idx :: number])
		copy.deleted_at = os.time()
		list[found_idx :: number] = copy
		all[chat_id] = list
		comments_map:set(all)
		sync()
		return { comment = copy }
	end)
end

mp.fork_chat = function(params: multiplayer.ForkChatParams): any
	local source_chat_id = tostring(params.source_chat_id or params.sourceChatId or "")
	local target = params.target
	if source_chat_id == "" or type(target) ~= "table" then
		return settled(nil, "invalid")
	end
	local raw_kind = tostring(target.kind or "")
	local is_local = raw_kind == "local_space" or raw_kind == "localSpace"
	local is_cloud = raw_kind == "cloud"
	if not is_local and not is_cloud then
		return settled(nil, "invalid")
	end
	local space_id = if target.space_id and target.space_id ~= ""
		then target.space_id
		elseif target.spaceId and target.spaceId ~= "" then target.spaceId
		else nil
	if is_local and not space_id then
		return settled(nil, "invalid")
	end
	local branch = if target.branch and target.branch ~= "" then target.branch else nil
	local create_worktree = target.create_worktree == true or target.createWorktree == true
	local repo_url = if target.repo_url and target.repo_url ~= ""
		then target.repo_url
		elseif target.repoUrl and target.repoUrl ~= "" then target.repoUrl
		else nil
	local scope = if target.scope == "personal" or target.scope == "org" then target.scope else nil
	local at_message_id = if params.at_message_id and params.at_message_id ~= ""
		then params.at_message_id
		elseif params.atMessageId and params.atMessageId ~= "" then params.atMessageId
		else nil
	local title = if params.title and params.title ~= "" then params.title else nil

	if is_local then
		log(`multiplayer.fork_chat:{source_chat_id}:local:{space_id or ""}:{branch or ""}:{tostring(create_worktree)}`)
	elseif scope then
		log(`multiplayer.fork_chat:{source_chat_id}:cloud:{repo_url or ""}:{branch or ""}:{scope}`)
	else
		log(`multiplayer.fork_chat:{source_chat_id}:cloud:{repo_url or ""}:{branch or ""}`)
	end

	if fork_fail_next then
		local err = fork_fail_next
		fork_fail_next = nil
		return settled(nil, err)
	end

	local function finish(): any
		next_fork += 1
		local new_id = `fork_{next_fork}`
		local prev_share = shares_map:peek()[source_chat_id]
		local resolved_title = title or `Fork of {if prev_share and prev_share.title then prev_share.title else source_chat_id}`
		local source_fixture = fixture_chats:peek()[source_chat_id]
		local copied_messages = if source_fixture and type(source_fixture.messages) == "table" then #source_fixture.messages else 2
		local chat_record = {
			id = new_id,
			title = resolved_title,
			project = if is_local then space_id else nil,
			device = if is_cloud then "cloud-1" else "mac",
			branch = branch,
			cloud = is_cloud,
			updated = os.time(),
			created = os.time(),
			agent = "claude",
		}
		local origin: multiplayer.ForkOrigin = {
			sourceChatId = source_chat_id,
			atMessageId = at_message_id,
			forkedAtMs = os.time() * 1000,
			forkedByUserId = my_user_id(),
		}
		local req_entry = {
			chat_id = new_id,
			source_chat_id = source_chat_id,
			at_message_id = at_message_id,
			title = title,
			target = if is_local
				then { kind = "localSpace", spaceId = space_id, branch = branch, createWorktree = create_worktree }
				else { kind = "cloud", repoUrl = repo_url, branch = branch, scope = scope },
		}
		forks_log:push(req_entry)

		local next_fixtures = table.clone(fixture_chats:peek())
		next_fixtures[new_id] = {
			session = {
				id = new_id,
				state = "ready",
				title = resolved_title,
				project = if is_local then space_id else nil,
				device = if is_cloud then "cloud-1" else "mac",
				branch = branch,
				cloud = is_cloud,
				shared = false,
				role = "owner",
			},
			messages = if source_fixture and type(source_fixture.messages) == "table"
				then table.clone(source_fixture.messages)
				else { { id = `{new_id}-m1`, role = "assistant", text = `Forked from {source_chat_id}` } },
		}
		fixture_chats:set(next_fixtures)

		local now = sessions.now:peek()
		if now and now.state == "ready" then
			local next_now = table.clone(now) :: any
			local next_chats = table.clone(now.chats or {})
			table.insert(next_chats, 1, chat_record)
			next_now.chats = next_chats
			sessions.now:set(next_now)
		end

		return {
			chat_id = new_id,
			chat = chat_record,
			forked_from = origin,
			copied_messages = copied_messages,
		}
	end

	if fork_hold then
		local p: { [string]: any } = { done = false }
		function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
			pending_fork = { ok = ok, bad = bad, finish = finish }
		end
		return p
	end

	return settled(finish())
end

function M.set_shares_state(state: string, err: string?)
	shares_error_val:set(err)
	shares_state_val:set(state)
	sync()
end

function M.set_comments_state(state: string, err: string?)
	comments_error_val:set(err)
	comments_state_val:set(state)
	sync()
end

function M.set_presence_state(state: string, err: string?)
	presence_error_val:set(err)
	presence_state_val:set(state)
	sync()
end

function M.retry_shares(): any
	log("multiplayer.retry_shares")
	shares_error_val:set(nil)
	shares_state_val:set("ready")
	sync()
	return settled({ ok = true })
end

function M.retry_active(): any
	log("multiplayer.retry_active")
	presence_error_val:set(nil)
	comments_error_val:set(nil)
	reactions_error_val:set(nil)
	presence_state_val:set(nil)
	comments_state_val:set(nil)
	reactions_state_val:set(nil)
	sync()
	return settled({ ok = true })
end

mp.retry_shares = M.retry_shares
mp.retry_active = M.retry_active

local function reset_all()
	calls:set({})
	shares_map:set({})
	share_order:set({})
	presence_map:set({})
	comments_map:set({})
	reactions_map:set({})
	forks_log:set({})
	shares_state_val:set("ready")
	shares_error_val:set(nil)
	presence_state_val:set(nil)
	presence_error_val:set(nil)
	comments_state_val:set(nil)
	comments_error_val:set(nil)
	reactions_state_val:set(nil)
	reactions_error_val:set(nil)
	next_fork = 0
	fork_fail_next = nil
	fork_hold = false
	pending_fork = nil
	hold_next_op = false
	pending_ops = {}
	sync()
end

ui.command {
	id = "multiplayer_stub.reset",
	title = "Reset multiplayer stub state",
	run = reset_all,
}

ui.command {
	id = "multiplayer_stub.seed_default",
	title = "Seed multiplayer M2 sessions, presence, and notes",
	run = function()
		reset_all()
		local s1: multiplayer.ShareSummary = {
			chat_id = "sh_org_cloud_driver",
			org_id = "org_1",
			owner_user_id = "user_grace",
			host_device_id = "cloud-org-1",
			host_kind = "org_cloud",
			space_id = "atlas",
			branch = "feat/multiplayer",
			title = "Org auth refactor",
			org_role = "driver",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 2,
			role = "driver",
			members = {},
		}
		local s2: multiplayer.ShareSummary = {
			chat_id = "sh_direct_viewer",
			org_id = "org_1",
			owner_user_id = "user_alan",
			host_device_id = "cloud-personal-1",
			host_kind = "personal_cloud",
			space_id = "borealis",
			branch = "main",
			title = "Billing webhook audit",
			org_role = "none",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 1,
			role = "viewer",
			members = {
				{ user_id = "user_ada", role = "viewer", invited_by = "user_alan" },
			},
		}
		local s3: multiplayer.ShareSummary = {
			chat_id = "sh_frozen_local",
			org_id = "org_1",
			owner_user_id = "user_grace",
			host_device_id = "grace-mbp",
			host_kind = "local",
			space_id = "atlas",
			branch = "hotfix/lock",
			title = "Frozen prod trace",
			org_role = "viewer",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = true,
			acl_version = 4,
			role = "driver",
			members = {},
		}
		shares_map:set({
			sh_org_cloud_driver = s1,
			sh_direct_viewer = s2,
			sh_frozen_local = s3,
		})
		share_order:set({ "sh_org_cloud_driver", "sh_direct_viewer", "sh_frozen_local" })
		presence_map:set({
			sh_org_cloud_driver = {
				{ user_id = "user_grace", state = "typing", role = "owner", updated_at = os.time() },
				{ user_id = "user_alan", state = "viewing", role = "viewer", updated_at = os.time() },
			},
			sh_direct_viewer = {
				{ user_id = "user_alan", state = "viewing", role = "owner", updated_at = os.time() },
			},
		})
		comments_map:set({
			sh_org_cloud_driver = {
				{
					seq = 1,
					id = "note_grace_1",
					chat_id = "sh_org_cloud_driver",
					author_user_id = "user_grace",
					body = "Please check token expiry handling",
					mentions = { "user_ada" },
					created_at = os.time() - 120,
					edited_at = nil,
					deleted_at = nil,
				},
			},
		})
		sync()
	end,
}

local function owned_share(cloud: boolean): multiplayer.ShareSummary
	return {
		chat_id = "a1",
		org_id = "org_1",
		owner_user_id = "user_ada",
		host_device_id = if cloud then "org-cloud-test" else "mac",
		host_kind = if cloud then "org_cloud" else "local",
		space_id = "atlas",
		branch = "fix/build",
		title = "Fix the build",
		org_role = if cloud then "viewer" else "none",
		local_terminal_opt_in = false,
		local_write_opt_in = false,
		owner_only_approvals = true,
		frozen = false,
		acl_version = 1,
		role = "owner",
		members = if cloud then {} else { { user_id = "user_alan", role = "viewer", invited_by = "user_ada" } },
	}
end

ui.command {
	id = "multiplayer_stub.seed_local_driver",
	title = "Seed a local thread where Ada is a Driver",
	run = function()
		local s = owned_share(false)
		s.owner_user_id = "user_grace"
		s.host_device_id = "grace-mbp"
		s.role = "driver"
		s.members = { { user_id = "user_ada", role = "driver", invited_by = "user_grace" } }
		upsert_share(s)
	end,
}

ui.command {
	id = "multiplayer_stub.seed_owned_local_share",
	title = "Seed a1 as a local shared session owned by Ada",
	run = function()
		local all = table.clone(comments_map:peek())
		all.a1 = { {
			id = "suggestion", seq = 1, chat_id = "a1", author_user_id = "user_grace",
			body = "Please run the tests", mentions = {}, created_at = os.time(),
		} }
		comments_map:set(all)
		upsert_share(owned_share(false))
	end,
}

ui.command {
	id = "multiplayer_stub.seed_owned_cloud_share",
	title = "Seed a1 as a Cloud session owned by Ada",
	run = function()
		upsert_share(owned_share(true))
	end,
}

ui.command {
	id = "multiplayer_stub.seed_uuid_local_shares",
	title = "Seed local shares with UUID host_device_id values (known and unknown)",
	run = function()
		local cur_now: any = table.clone((sessions.now:peek() or {}) :: any)
		local devs: { any } = table.clone(cur_now.devices or {})
		table.insert(devs, {
			id = "42c3145a-d8ab-4435-bc91-abe6a6ba4947",
			name = "Harrison's MacBook",
			platform = "macos",
			here = false,
		})
		cur_now.devices = devs
		sessions.now:set(cur_now)

		upsert_share({
			chat_id = "sh_known_uuid",
			org_id = "org_1",
			owner_user_id = "user_ada",
			host_device_id = "42c3145a-d8ab-4435-bc91-abe6a6ba4947",
			host_kind = "local",
			title = "Known UUID host",
			org_role = "none",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 1,
			role = "owner",
			members = { { user_id = "user_grace", role = "viewer" } },
		})
		upsert_share({
			chat_id = "sh_unknown_uuid",
			org_id = "org_1",
			owner_user_id = "user_ada",
			host_device_id = "99999999-8888-7777-6666-555555555555",
			host_kind = "local",
			title = "Unknown UUID host",
			org_role = "none",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 1,
			role = "owner",
			members = { { user_id = "user_grace", role = "viewer" } },
		})
	end,
}

ui.command {
	id = "multiplayer_stub.policy_restrict_all",
	title = "Disable whole-org sharing and local-host drivers in stub policies",
	run = function()
		local p = table.clone((settings_store.policies:peek() or {}) :: any)
		p.allowWholeOrgShare = false
		p.allowLocalHostDrivers = false
		settings_store.policies:set(p)
	end,
}

ui.command {
	id = "multiplayer_stub.policy_allow_org_no_local_drivers",
	title = "Allow org sharing while disabling local-host drivers",
	run = function()
		local p = table.clone((settings_store.policies:peek() or {}) :: any)
		p.allowWholeOrgShare = true
		p.allowLocalHostDrivers = false
		settings_store.policies:set(p)
	end,
}

ui.command {
	id = "multiplayer_stub.fork_fail_next",
	title = "Fail the next fork_chat call",
	run = function()
		fork_fail_next = "policy_denied"
	end,
}

ui.command {
	id = "multiplayer_stub.hold_fork",
	title = "Hold the next fork_chat call pending",
	run = function()
		fork_hold = true
	end,
}

ui.command {
	id = "multiplayer_stub.finish_fork",
	title = "Finish the held fork_chat call",
	run = function()
		fork_hold = false
		local held = pending_fork
		pending_fork = nil
		if held and held.ok then
			held.ok(held.finish())
		end
	end,
}

ui.command {
	id = "multiplayer_stub.set_shares_state",
	title = "Apply shares state override",
	run = function()
		sync()
	end,
}

ui.command {
	id = "multiplayer_stub.set_comments_state",
	title = "Apply comments state override",
	run = function()
		sync()
	end,
}

ui.command {
	id = "multiplayer_stub.set_presence_state",
	title = "Apply presence state override",
	run = function()
		sync()
	end,
}

ui.command {
	id = "multiplayer_stub.retry_shares",
	title = "Trigger retry_shares on multiplayer stub",
	run = function()
		M.retry_shares()
	end,
}

ui.command {
	id = "multiplayer_stub.retry_active",
	title = "Trigger retry_active on multiplayer stub",
	run = function()
		M.retry_active()
	end,
}

ui.command {
	id = "multiplayer_stub.hold_next_op",
	title = "Hold the next multiplayer mutation call pending",
	run = function()
		hold_next_op = true
	end,
}

ui.command {
	id = "multiplayer_stub.finish_held_ops",
	title = "Finish all held multiplayer mutation calls",
	run = function()
		local items = pending_ops
		pending_ops = {}
		for _, item in items do
			if item.err then
				if item.bad then
					item.bad({ message = item.err })
				end
			elseif item.ok then
				item.ok(item.finish())
			end
		end
	end,
}

ui.command {
	id = "multiplayer_stub.fail_held_ops",
	title = "Fail all held multiplayer mutation calls",
	run = function()
		local items = pending_ops
		pending_ops = {}
		for _, item in items do
			if item.bad then
				item.bad({ message = "failed" })
			end
		end
	end,
}

return M
