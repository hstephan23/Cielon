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
local proposals_map = ui.state("multiplayer_stub_proposals", {} :: { [string]: { multiplayer.SessionProposal } })
local proposals_room_head_map = ui.state("multiplayer_stub_proposals_room_head", {} :: { [string]: number })
local proposals_client_reqs: { [string]: string } = {}
local control_grants_map = ui.state("multiplayer_stub_control_grants", {} :: { [string]: { multiplayer.ControlGrant } })
local control_grants_state_val = ui.state("multiplayer_stub_control_grants_state", nil :: string?)
local control_grants_error_val = ui.state("multiplayer_stub_control_grants_error", nil :: string?)
local control_grants_client_reqs: { [string]: { grant_id: string, fingerprint: string } } = {}
local control_grants_consumed_cmds: { [string]: { user_id: string, grant_id: string } } = {}
local seen_non_owner_shares: { [string]: boolean } = {}
local inbox_store = ui.state("multiplayer_stub_inbox_notifications", {} :: { multiplayer.OrgNotification })
local inbox_state_val = ui.state("multiplayer_stub_inbox_state", "ready")
local inbox_error_val = ui.state("multiplayer_stub_inbox_error", nil :: string?)
local inbox_live_override = ui.state("multiplayer_stub_inbox_live_override", nil :: any)
local inbox_sync_seq = 0
local last_inbox_scope = ""
local last_inbox_by_id: { [string]: multiplayer.OrgNotification } = {}
local last_inbox_count = 0
local pending_inbox_last_sync: multiplayer.InboxLastSync? = nil
local visits_store = ui.state("multiplayer_stub_visits", {} :: { [string]: multiplayer.ChatVisitCursor })
local visits_state_val = ui.state("multiplayer_stub_visits_state", nil :: string?)
local record_visit_calls = ui.state("multiplayer_stub_record_visit_calls", {} :: { any })
local presence_sent = ui.state("multiplayer_stub_presence_sent", {} :: { any })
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
local proposals_state_val = ui.state("multiplayer_stub_proposals_state", nil :: string?)
local proposals_error_val = ui.state("multiplayer_stub_proposals_error", nil :: string?)
local fixture_chats = ui.shared("fixture.chats", {} :: { [string]: any })
local send_error_override = ui.state("multiplayer_stub_send_error", nil :: string?)
local share_error_override = ui.state("multiplayer_stub_share_error", nil :: string?)
local next_seq = 100
local next_reaction_seq = 100
local next_proposal_seq = 100
local next_control_grant_seq = 100
local next_notif_seq = 1000
local next_fork = 0
local fork_fail_next: string? = nil
local fork_hold = false
local pending_fork: { ok: ((any) -> ())?, bad: ((any) -> ())?, finish: () -> any }? = nil
local hold_next_op = false
local pending_ops: { { ok: ((any) -> ())?, bad: ((any) -> ())?, finish: () -> any, err: string? } } = {}

local function is_owner_driven_reason(reason: any): boolean
	return type(reason) == "string" and reason ~= ""
end

local function provider_tos_err(reason: any): string
	if type(reason) == "string" and reason ~= "" then
		return `provider_tos_owner_only:{reason}`
	end
	return "provider_tos_owner_only"
end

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
	local function run_finish(ok: ((any) -> ())?, bad: ((any) -> ())?)
		local res = finish()
		if type(res) == "table" and type(res.__err) == "string" then
			if bad then
				bad({ message = res.__err })
			end
		elseif ok then
			ok(res)
		end
	end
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
	local p = { done = true }
	function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
		run_finish(ok, bad)
	end
	return p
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

local function is_read_notif(n: multiplayer.OrgNotification): boolean
	return n.read_at ~= nil and n.read_at ~= "" and n.read_at ~= false
end

local function notif_org_id(n: multiplayer.OrgNotification): string?
	local p = n.payload
	if type(p) == "table" then
		local v = p.orgId or p.org_id
		if type(v) == "string" and v ~= "" then
			return v
		end
	end
	return nil
end

local function notif_created_ms(n: multiplayer.OrgNotification): number
	if type(n.created_at) == "number" then
		return n.created_at
	end
	return multiplayer.parse_timestamp(n.created_at) or 0
end

local function visit_key(org_id: string?, user_id: string, chat_id: string): string
	return `{org_id or ""}:{user_id}:{chat_id}`
end

local function can_read_notif(n: multiplayer.OrgNotification, org: string?, uid: string, shares: { [string]: multiplayer.ShareSummary }): boolean
	if not org or org == "" then
		return false
	end
	if n.recipient_user_id ~= "" and n.recipient_user_id ~= uid then
		return false
	end
	local norg = notif_org_id(n)
	if norg and norg ~= org then
		return false
	end
	if n.chat_id and n.chat_id ~= "" then
		local share = shares[n.chat_id]
		if not share then
			return false
		end
		if share.org_id and share.org_id ~= "" and share.org_id ~= org then
			return false
		end
	end
	return true
end

local function visible_inbox_for(org: string?, uid: string): ({ multiplayer.OrgNotification }, number)
	local shares = shares_map:peek()
	local visible: { multiplayer.OrgNotification } = {}
	local unread = 0
	for _, n in inbox_store:peek() do
		if can_read_notif(n, org, uid, shares) then
			table.insert(visible, table.clone(n))
			if not is_read_notif(n) then
				unread += 1
			end
		end
	end
	table.sort(visible, function(a, b)
		local ta, tb = notif_created_ms(a), notif_created_ms(b)
		if ta ~= tb then
			return ta > tb
		end
		return a.id > b.id
	end)
	return visible, unread
end

local function visible_visits_for(org: string?, uid: string): { multiplayer.ChatVisitCursor }
	local shares = shares_map:peek()
	local out: { multiplayer.ChatVisitCursor } = {}
	if not org or org == "" then
		return out
	end
	local prefix = `{org}:{uid}:`
	for k, v in visits_store:peek() do
		if string.sub(k, 1, #prefix) == prefix then
			local share = shares[v.chat_id]
			if share and (not share.org_id or share.org_id == "" or share.org_id == org) then
				table.insert(out, table.clone(v))
			end
		end
	end
	return out
end

local watched_pane_chats = ui.state("multiplayer_stub_pane_chats", {} :: { string })
local pane_watch_log = ui.state("multiplayer_stub_pane_watch_log", {} :: { string })

local function sync_pane_presence()
	local org = auth_org_id()
	local ids = watched_pane_chats:peek()
	local p_state = presence_state_val:peek() or "ready"
	local p_err = presence_error_val:peek()
	local all = presence_map:peek()
	local shares = shares_map:peek()
	local chats: { [string]: multiplayer.PanePresenceSlot } = {}
	for _, cid in ids do
		local share = shares[cid]
		if share and (not share.org_id or share.org_id == "" or share.org_id == org) then
			local members = if p_state == "ready" then table.clone(all[cid] or {}) else {}
			chats[cid] = {
				members = members,
				state = p_state,
				error = p_err,
			}
		end
	end
	multiplayer.pane_presence_now:set({
		org_id = org,
		chats = chats,
	})
end

local function sync_presence_only()
	local org = auth_org_id()
	local chat_id = active_chat:peek()
	if chat_id and chat_id ~= "" then
		local p_state = presence_state_val:peek() or "ready"
		local p = if p_state == "ready" then (presence_map:peek()[chat_id] or {}) else {}
		multiplayer.presence_now:set({
			org_id = org,
			chat_id = chat_id,
			members = table.clone(p),
			state = p_state,
			error = presence_error_val:peek(),
		})
	else
		multiplayer.presence_now:set({
			org_id = org,
			chat_id = nil,
			members = {},
			state = "idle",
			error = nil,
		})
	end
	sync_pane_presence()
end

local function sync()
	local org = auth_org_id()
	local uid = my_user_id()
	local map = shares_map:peek()
	local order = share_order:peek()
	local list: { multiplayer.ShareSummary } = {}
	for _, id in order do
		if map[id] then
			local copy = table.clone(map[id])
			table.insert(list, copy)
			local skey = `{org or ""}|{uid or ""}|{id}`
			if copy.role == "owner" then
				seen_non_owner_shares[skey] = nil
			elseif copy.role == "viewer" or copy.role == "driver" then
				seen_non_owner_shares[skey] = true
			end
		end
	end
	multiplayer.shares_now:set({
		org_id = org,
		shares = list,
		state = shares_state_val:peek() or "ready",
		error = shares_error_val:peek(),
	})

	local i_state = inbox_state_val:peek() or "ready"
	local v_state = visits_state_val:peek() or i_state
	local vis_notifs, unread_count = visible_inbox_for(org, uid)
	local live_override: any = inbox_live_override:peek()
	if type(live_override) == "table" then
		if type(live_override.notifications) == "table" then
			vis_notifs = table.clone(live_override.notifications)
		end
		if type(live_override.unread_count) == "number" then
			unread_count = live_override.unread_count
		end
	end
	if not auth.signed_in:peek() or not org then
		vis_notifs = {}
		unread_count = 0
		i_state = "idle"
		v_state = "idle"
	end
	local scope_key = `{tostring(auth.signed_in:peek())}:{org or ""}:{uid}`
	local cur_by_id: { [string]: multiplayer.OrgNotification } = {}
	for _, n in vis_notifs do
		cur_by_id[n.id] = n
	end
	local derived_sync: multiplayer.InboxLastSync? = pending_inbox_last_sync
	pending_inbox_last_sync = nil
	if type(live_override) == "table" and live_override.last_sync ~= nil then
		derived_sync = if live_override.last_sync == false then nil else live_override.last_sync
	end
	if scope_key ~= last_inbox_scope then
		inbox_sync_seq += 1
		derived_sync = nil
	else
		local cleared_ids: { string } = {}
		local read_ids: { string } = {}
		local read_at_val: any = nil
		if derived_sync == nil and not (type(live_override) == "table" and live_override.unread_only_hello == true) then
			for id, prev_n in last_inbox_by_id do
				local cur_n = cur_by_id[id]
				if not cur_n then
					table.insert(cleared_ids, id)
				elseif not is_read_notif(prev_n) and is_read_notif(cur_n) then
					table.insert(read_ids, id)
					read_at_val = cur_n.read_at
				end
			end
			if #cleared_ids > 0 or #read_ids > 0 then
				derived_sync = {
					unread_count = unread_count,
					cleared_ids = if #cleared_ids > 0 then cleared_ids else nil,
					read_ids = if #read_ids > 0 then read_ids else nil,
					read_at = read_at_val,
				}
			end
		end
		if derived_sync ~= nil or #vis_notifs ~= last_inbox_count or type(live_override) == "table" then
			inbox_sync_seq += 1
		end
	end
	last_inbox_scope = scope_key
	last_inbox_by_id = cur_by_id
	last_inbox_count = #vis_notifs
	multiplayer.inbox_now:set({
		org_id = org,
		notifications = vis_notifs,
		unread_count = unread_count,
		sync_seq = inbox_sync_seq,
		last_sync = derived_sync,
		state = i_state,
		error = inbox_error_val:peek(),
	})
	multiplayer.visits_now:set({
		org_id = org,
		visits = if auth.signed_in:peek() and org then visible_visits_for(org, uid) else {},
		state = v_state,
		error = inbox_error_val:peek(),
	})

	local chat_id = active_chat:peek()
	if chat_id and chat_id ~= "" then
		local p_state = presence_state_val:peek() or "ready"
		local c_state = comments_state_val:peek() or "ready"
		local r_state = reactions_state_val:peek() or "ready"
		local pr_state = proposals_state_val:peek() or "ready"
		local p = if p_state == "ready" then (presence_map:peek()[chat_id] or {}) else {}
		local c = comments_map:peek()[chat_id] or {}
		local r = reactions_map:peek()[chat_id] or {}
		local pr = proposals_map:peek()[chat_id] or {}
		local rh = proposals_room_head_map:peek()[chat_id] or 0
		local cg_state = control_grants_state_val:peek() or "ready"
		local cg = control_grants_map:peek()[chat_id] or {}
		local active_share = map[chat_id]
		local supports_cg = active_share ~= nil and active_share.supports_control_grants == true and not is_owner_driven_reason(active_share.owner_driven_reason)
		local active_cg: multiplayer.ControlGrant? = nil
		if supports_cg and active_share and active_share.role == "viewer" and not active_share.frozen and active_share.archived ~= true then
			local now_ms = multiplayer.now_ms()
			for _, g in cg do
				if g.requester_user_id == uid and multiplayer.is_control_grant_active(g, now_ms) then
					active_cg = table.clone(g)
				end
			end
		end
		multiplayer.presence_now:set({
			org_id = org,
			chat_id = chat_id,
			members = table.clone(p),
			state = p_state,
			error = presence_error_val:peek(),
		})
		sync_pane_presence()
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
		multiplayer.proposals_now:set({
			org_id = org,
			chat_id = chat_id,
			proposals = table.clone(pr),
			current_room_head_seq = rh,
			state = pr_state,
			error = proposals_error_val:peek(),
		})
		multiplayer.control_grants_now:set({
			org_id = org,
			chat_id = chat_id,
			grants = table.clone(cg),
			active_grant = active_cg,
			supports_control_grants = supports_cg,
			state = cg_state,
			error = control_grants_error_val:peek(),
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
		multiplayer.proposals_now:set({
			org_id = org,
			chat_id = nil,
			proposals = {},
			current_room_head_seq = 0,
			state = "idle",
			error = nil,
		})
		multiplayer.control_grants_now:set({
			org_id = org,
			chat_id = nil,
			grants = {},
			active_grant = nil,
			supports_control_grants = false,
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
local last_stub_uid: string? = nil
ui.effect(function()
	local acc: any = auth.account:get()
	local me: any = auth.user:get()
	local org = if type(acc) == "table" then acc.organization_id else nil
	local uid = if type(me) == "table" and type(me.id) == "string" then me.id else nil
	if last_stub_org ~= org or last_stub_uid ~= uid then
		last_stub_org = org
		last_stub_uid = uid
		sync()
	end
end)

ui.effect(function()
	shares_state_val:get()
	shares_error_val:get()
	inbox_store:get()
	inbox_state_val:get()
	inbox_error_val:get()
	inbox_live_override:get()
	visits_store:get()
	visits_state_val:get()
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
	local forced_share_err = share_error_override:peek()
	if type(forced_share_err) == "string" and forced_share_err ~= "" then
		return settled(nil, forced_share_err)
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
	local next_owner_driven_reason: string? = if prev then prev.owner_driven_reason else nil
	local raw_reason = if params.owner_driven_reason ~= nil then params.owner_driven_reason else params.ownerDrivenReason
	if raw_reason ~= nil then
		if type(raw_reason) == "string" and raw_reason ~= "" then
			next_owner_driven_reason = raw_reason
		else
			next_owner_driven_reason = nil
		end
	elseif prev and params.host_device_id ~= nil and params.host_device_id ~= prev.host_device_id then
		next_owner_driven_reason = nil
	end
	if is_owner_driven_reason(next_owner_driven_reason) and (org_role == "driver" or adding_driver) then
		return settled(nil, provider_tos_err(next_owner_driven_reason))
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
	s.owner_driven_reason = next_owner_driven_reason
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
		local kept_notifs: { multiplayer.OrgNotification } = {}
		for _, n in inbox_store:peek() do
			if n.chat_id ~= chat_id then
				table.insert(kept_notifs, n)
			end
		end
		inbox_store:set(kept_notifs)
		local next_visits = table.clone(visits_store:peek())
		for k, v in next_visits do
			if v.chat_id == chat_id then
				next_visits[k] = nil
			end
		end
		visits_store:set(next_visits)
		local _, next_unread = visible_inbox_for(auth_org_id(), my_user_id())
		pending_inbox_last_sync = {
			unread_count = next_unread,
			cleared_chat_id = chat_id,
		}
		sync()
		return { ok = true }
	end)
end

mp.add_member = function(chat_id: string, user_id: string, role: multiplayer.MemberRole, confirmed: boolean?): any
	log(`multiplayer.add_member:{chat_id}:{user_id}:{role}`)
	local forced_share_err = share_error_override:peek()
	if type(forced_share_err) == "string" and forced_share_err ~= "" then
		return maybe_hold(function() return nil end, forced_share_err)
	end
	local prev = shares_map:peek()[chat_id]
	if not prev then
		return maybe_hold(function() return nil end, "not_found")
	end
	if role == "driver" and is_owner_driven_reason(prev.owner_driven_reason) then
		return maybe_hold(function() return nil end, provider_tos_err(prev.owner_driven_reason))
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

mp.watch_pane_presence = function(chat_ids: { string })
	local next_ids: { string } = {}
	for _, id in chat_ids or {} do
		if type(id) == "string" and id ~= "" and not table.find(next_ids, id) then
			table.insert(next_ids, id)
			if #next_ids >= 6 then
				break
			end
		end
	end
	watched_pane_chats:set(next_ids)
	pane_watch_log:push(table.concat(next_ids, ","))
	sync_pane_presence()
end

mp.set_presence = function(
	chat_id: string,
	state: multiplayer.PresenceState,
	opts: {
		viewport: (multiplayer.PresenceViewport | boolean)?,
		pointer: (multiplayer.PresencePointer | boolean)?,
		open_door: boolean?,
		typing_draft: (string | boolean)?,
	}?
): any
	if opts == nil or (opts.viewport == nil and opts.pointer == nil and opts.open_door == nil and opts.typing_draft == nil) then
		log(`multiplayer.set_presence:{chat_id}:{state}`)
	end
	presence_sent:push({
		chat_id = chat_id,
		state = state,
		viewport = if opts then opts.viewport else nil,
		pointer = if opts then opts.pointer else nil,
		open_door = if opts then opts.open_door else nil,
		typing_draft = if opts then opts.typing_draft else nil,
	})
	local all = table.clone(presence_map:peek())
	local list = table.clone(all[chat_id] or {})
	local uid = my_user_id()
	local prev_mine: multiplayer.PresenceMember? = nil
	local filtered: { multiplayer.PresenceMember } = {}
	for _, entry in list do
		if entry.user_id == uid and (entry.device_id == nil or entry.device_id == "dev-local") then
			prev_mine = entry
		else
			table.insert(filtered, entry)
		end
	end
	if state ~= "left" then
		local vp: multiplayer.PresenceViewport? = if opts and opts.viewport == false
			then nil
			elseif opts and type(opts.viewport) == "table" then table.clone(opts.viewport :: any)
			elseif prev_mine then prev_mine.viewport
			else nil
		local ptr: multiplayer.PresencePointer? = if opts and opts.pointer == false
			then nil
			elseif opts and type(opts.pointer) == "table" then table.clone(opts.pointer :: any)
			else nil
		local door: boolean? = if opts and opts.open_door ~= nil
			then (if opts.open_door == true then true else nil)
			elseif prev_mine then prev_mine.open_door
			else nil
		local draft: string? = if state ~= "typing"
			then nil
			elseif opts and opts.typing_draft == false then nil
			elseif opts and type(opts.typing_draft) == "string" then opts.typing_draft
			elseif prev_mine then prev_mine.typing_draft
			else nil
		table.insert(filtered, {
			user_id = uid,
			device_id = "dev-local",
			state = state,
			updated_at = os.time() * 1000,
			viewport = vp,
			pointer = ptr,
			open_door = door,
			typing_draft = draft,
		})
	end
	all[chat_id] = filtered
	presence_map:set(all)
	sync_presence_only()
	return settled({ ok = true })
end

mp.post_comment = function(
	chat_id: string,
	body: string,
	opts: {
		reply_to_message_id: string?,
		mentions: { string }?,
		anchor: multiplayer.CommentAnchor?,
		request_review: boolean?,
		reviewers: { string }?,
	}?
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
		if opts and opts.request_review == true then
			log(`multiplayer.post_comment.request_review:{chat_id}:{comment.id}`)
		end
		sync()
		return { comment = comment }
	end)
end

mp.request_comment_review = function(chat_id: string, comment_id: string, reviewers: { string }?): any
	log(`multiplayer.request_comment_review:{chat_id}:{comment_id}`)
	local share = shares_map:peek()[chat_id]
	if not share then
		return maybe_hold(function() return nil end, "not_found")
	end
	if share.frozen then
		return maybe_hold(function() return nil end, "frozen")
	end
	return maybe_hold(function()
		local me = my_user_id()
		local org = auth_org_id() or share.org_id or "org_1"
		local recipients: { string } = {}
		if reviewers and #reviewers > 0 then
			for _, r in reviewers do
				if r ~= me and not table.find(recipients, r) then
					table.insert(recipients, r)
				end
			end
		else
			if share.owner_user_id ~= "" and share.owner_user_id ~= me then
				table.insert(recipients, share.owner_user_id)
			end
			for _, m in share.members or {} do
				if m.user_id ~= me and not table.find(recipients, m.user_id) then
					table.insert(recipients, m.user_id)
				end
			end
		end
		local next_inbox = table.clone(inbox_store:peek())
		local now_ms = os.time() * 1000
		for _, uid in recipients do
			next_notif_seq += 1
			table.insert(next_inbox, {
				id = `rev_{next_notif_seq}`,
				recipient_user_id = uid,
				actor_user_id = me,
				kind = "review_request",
				chat_id = chat_id,
				payload = {
					orgId = org,
					commentId = comment_id,
					bodyPreview = "Review requested",
				},
				created_at = now_ms + next_notif_seq,
				read_at = nil,
			})
		end
		inbox_store:set(next_inbox)
		sync()
		return { ok = true, notified = #recipients }
	end)
end

mp.list_notifications = function(opts: {
	limit: number?,
	before_created_at: number?,
	before_id: string?,
	unread_only: boolean?,
	kind: string?,
}?): any
	local limit = math.clamp(if opts and opts.limit then math.floor(opts.limit) else 50, 1, 100)
	local unread_only = opts ~= nil and opts.unread_only == true
	local kind = if opts and opts.kind and opts.kind ~= "" then opts.kind else nil
	local before_ts = if opts then opts.before_created_at else nil
	local before_id = if opts and opts.before_id and opts.before_id ~= "" then opts.before_id else nil
	log(`multiplayer.list_notifications:{kind or "all"}:{tostring(unread_only)}:{tostring(before_id or "")}`)
	if inbox_state_val:peek() == "disconnected" then
		return settled(nil, "offline")
	elseif inbox_state_val:peek() == "failed" then
		return settled(nil, inbox_error_val:peek() or "failed")
	end
	local org = auth_org_id()
	local uid = my_user_id()
	local all, unread_count = visible_inbox_for(org, uid)
	local matched: { multiplayer.OrgNotification } = {}
	for _, n in all do
		local ok = true
		if unread_only and is_read_notif(n) then
			ok = false
		end
		if ok and kind and n.kind ~= kind then
			ok = false
		end
		if ok and before_ts ~= nil then
			local ts = notif_created_ms(n)
			if before_id then
				if not (ts < before_ts or (ts == before_ts and n.id < before_id)) then
					ok = false
				end
			elseif not (ts < before_ts) then
				ok = false
			end
		end
		if ok then
			table.insert(matched, n)
		end
	end
	local has_more = #matched > limit
	local page_items: { multiplayer.OrgNotification } = {}
	for i = 1, math.min(limit, #matched) do
		table.insert(page_items, matched[i])
	end
	local next_cursor: multiplayer.NotificationCursor? = nil
	if has_more and #page_items > 0 then
		local last = page_items[#page_items]
		next_cursor = {
			before_created_at = notif_created_ms(last),
			before_id = last.id,
		}
	end
	return maybe_hold(function()
		return {
			notifications = page_items,
			unread_count = unread_count,
			has_more = has_more,
			next_cursor = next_cursor,
		}
	end)
end

mp.mark_notification_read = function(id: string): any
	log(`multiplayer.mark_notification_read:{id}`)
	return maybe_hold(function()
		local org = auth_org_id()
		local uid = my_user_id()
		local now_ms = os.time() * 1000
		local next_list = table.clone(inbox_store:peek())
		for i, n in next_list do
			if n.id == id and (n.recipient_user_id == "" or n.recipient_user_id == uid) then
				local copy = table.clone(n)
				if not is_read_notif(copy) then
					copy.read_at = now_ms
				end
				next_list[i] = copy
			end
		end
		inbox_store:set(next_list)
		local _, unread_count = visible_inbox_for(org, uid)
		pending_inbox_last_sync = {
			unread_count = unread_count,
			read_ids = { id },
			read_at = now_ms,
		}
		sync()
		return { ok = true, id = id, read_at = now_ms, unread_count = unread_count }
	end)
end

mp.mark_all_notifications_read = function(opts: {
	chat_id: string?,
	kind: string?,
	up_to_created_at: number?,
}?): any
	local chat_id = if opts and opts.chat_id and opts.chat_id ~= "" then opts.chat_id else nil
	local kind = if opts and opts.kind and opts.kind ~= "" then opts.kind else nil
	local up_to = if opts then opts.up_to_created_at else nil
	log(`multiplayer.mark_all_notifications_read:{chat_id or ""}:{kind or ""}`)
	return maybe_hold(function()
		local org = auth_org_id()
		local uid = my_user_id()
		local shares = shares_map:peek()
		local now_ms = os.time() * 1000
		local marked = 0
		local next_list = table.clone(inbox_store:peek())
		for i, n in next_list do
			if can_read_notif(n, org, uid, shares) and not is_read_notif(n) then
				local match = (chat_id == nil or n.chat_id == chat_id)
					and (kind == nil or n.kind == kind)
					and (up_to == nil or notif_created_ms(n) <= up_to)
				if match then
					local copy = table.clone(n)
					copy.read_at = now_ms
					next_list[i] = copy
					marked += 1
				end
			end
		end
		inbox_store:set(next_list)
		local _, unread_count = visible_inbox_for(org, uid)
		pending_inbox_last_sync = {
			unread_count = unread_count,
			read_all = chat_id == nil and kind == nil and up_to == nil,
			read_at = now_ms,
			chat_id = chat_id,
			kind = kind,
			up_to_created_at = up_to,
		}
		sync()
		return { ok = true, marked_count = marked, read_at = now_ms, unread_count = unread_count }
	end)
end

mp.list_visits = function(): any
	log("multiplayer.list_visits")
	return maybe_hold(function()
		local org = auth_org_id()
		local uid = my_user_id()
		local list = visible_visits_for(org, uid)
		sync()
		return { visits = list }
	end)
end

mp.record_visit = function(chat_id: string, opts: {
	visited_at: number?,
	last_message_id: string?,
	last_comment_seq: number?,
	last_reaction_seq: number?,
}?): any
	local visited_at = if opts and type(opts.visited_at) == "number" then math.floor(opts.visited_at) else os.time() * 1000
	local last_message_id = if opts and type(opts.last_message_id) == "string" and opts.last_message_id ~= "" then opts.last_message_id else nil
	local last_comment_seq = if opts and type(opts.last_comment_seq) == "number" then math.max(0, math.floor(opts.last_comment_seq)) else 0
	local last_reaction_seq = if opts and type(opts.last_reaction_seq) == "number" then math.max(0, math.floor(opts.last_reaction_seq)) else 0
	log(`multiplayer.record_visit:{chat_id}:{last_message_id or ""}:{tostring(last_comment_seq)}`)
	record_visit_calls:push({
		chat_id = chat_id,
		user_id = my_user_id(),
		org_id = auth_org_id(),
		visited_at = visited_at,
		last_message_id = last_message_id,
		last_comment_seq = last_comment_seq,
		last_reaction_seq = last_reaction_seq,
	})
	local share = shares_map:peek()[chat_id]
	if not share then
		return maybe_hold(function() return nil end, "forbidden")
	end
	return maybe_hold(function()
		local org = auth_org_id() or share.org_id or "org_1"
		local uid = my_user_id()
		local k = visit_key(org, uid, chat_id)
		local map = table.clone(visits_store:peek())
		local existing = map[k]
		local merged: multiplayer.ChatVisitCursor
		if existing then
			local regressed = last_comment_seq < existing.last_comment_seq or last_reaction_seq < existing.last_reaction_seq
			local strictly_newer = visited_at > existing.last_visited_at
				or (visited_at == existing.last_visited_at
					and (last_comment_seq > existing.last_comment_seq or last_reaction_seq > existing.last_reaction_seq))
			local next_msg = existing.last_message_id
			if last_message_id ~= nil and not regressed and (strictly_newer or existing.last_message_id == nil) then
				next_msg = last_message_id
			end
			merged = {
				chat_id = chat_id,
				user_id = uid,
				last_visited_at = math.max(existing.last_visited_at, visited_at),
				last_message_id = next_msg,
				last_comment_seq = math.max(existing.last_comment_seq, last_comment_seq),
				last_reaction_seq = math.max(existing.last_reaction_seq, last_reaction_seq),
				updated_at = math.max(existing.updated_at, os.time() * 1000),
			}
		else
			merged = {
				chat_id = chat_id,
				user_id = uid,
				last_visited_at = visited_at,
				last_message_id = last_message_id,
				last_comment_seq = last_comment_seq,
				last_reaction_seq = last_reaction_seq,
				updated_at = os.time() * 1000,
			}
		end
		map[k] = merged
		visits_store:set(map)
		sync()
		return { visit = table.clone(merged) }
	end)
end

mp.retry_inbox = function(): any
	log("multiplayer.retry_inbox")
	inbox_error_val:set(nil)
	inbox_state_val:set("ready")
	visits_state_val:set("ready")
	sync()
	return settled({ ok = true })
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

local function is_safe_proposal_rel_path(path: any): boolean
	if type(path) ~= "string" then
		return false
	end
	local trimmed = string.match(path, "^%s*(.-)%s*$") or ""
	if trimmed == "" or #trimmed > 512 then
		return false
	end
	if string.sub(trimmed, 1, 1) == "/" or string.sub(trimmed, 1, 1) == "~" or string.find(trimmed, "\\", 1, true) then
		return false
	end
	if string.match(trimmed, "^[A-Za-z]:") or string.find(trimmed, "[%c]") then
		return false
	end
	for seg in string.gmatch(trimmed, "[^/]+") do
		if seg == ".." or seg == "." then
			return false
		end
	end
	return true
end

local function stub_share_for_active_org(chat_id: string): multiplayer.ShareSummary?
	local org = auth_org_id()
	local share = shares_map:peek()[chat_id]
	if not share then
		return nil
	end
	if org and share.org_id and share.org_id ~= "" and share.org_id ~= org then
		return nil
	end
	return share
end

mp.list_proposals = function(chat_id: string, _after_seq: number?): any
	log(`multiplayer.list_proposals:{chat_id}`)
	local share = stub_share_for_active_org(chat_id)
	if not share then
		return settled(nil, "forbidden")
	end
	local list = proposals_map:peek()[chat_id] or {}
	local rh = proposals_room_head_map:peek()[chat_id] or 0
	return settled({
		ok = true,
		proposals = table.clone(list),
		current_room_head_seq = rh,
	})
end

mp.create_proposal = function(chat_id: string, params: { [string]: any }): any
	log(`multiplayer.create_proposal:{chat_id}`)
	local share = stub_share_for_active_org(chat_id)
	if not share then
		return maybe_hold(function() return nil end, "forbidden")
	end
	if share.frozen then
		return maybe_hold(function() return nil end, "frozen")
	end
	local title = if type(params.title) == "string" then (string.match(params.title, "^%s*(.-)%s*$") or "") else ""
	local rationale = if type(params.rationale) == "string" then (string.match(params.rationale, "^%s*(.-)%s*$") or "") else ""
	if title == "" or rationale == "" or type(params.changes) ~= "table" or #params.changes == 0 or #params.changes > 20 then
		return maybe_hold(function() return nil end, "invalid_proposal")
	end
	local sanitized: { multiplayer.ProposalChange } = {}
	for i, ch in params.changes do
		if type(ch) ~= "table" then
			return maybe_hold(function() return nil end, "invalid_proposal")
		end
		local cid = if type(ch.id) == "string" and ch.id ~= "" then ch.id else `chg-{i}`
		if ch.kind == "diff" then
			if not is_safe_proposal_rel_path(ch.file_path) or type(ch.diff_text) ~= "string" or ch.diff_text == "" then
				return maybe_hold(function() return nil end, "invalid_proposal")
			end
			table.insert(sanitized, {
				id = cid,
				kind = "diff",
				file_path = string.match(ch.file_path, "^%s*(.-)%s*$") or ch.file_path,
				hunk_header = if type(ch.hunk_header) == "string" and ch.hunk_header ~= "" then ch.hunk_header else nil,
				diff_text = ch.diff_text,
				added = if type(ch.added) == "number" then ch.added else nil,
				removed = if type(ch.removed) == "number" then ch.removed else nil,
			})
		elseif ch.kind == "note" then
			local body = if type(ch.content) == "string" then (string.match(ch.content, "^%s*(.-)%s*$") or "") else ""
			if body == "" then
				return maybe_hold(function() return nil end, "invalid_proposal")
			end
			table.insert(sanitized, {
				id = cid,
				kind = "note",
				title = if type(ch.title) == "string" and ch.title ~= "" then ch.title else nil,
				content = body,
			})
		else
			return maybe_hold(function() return nil end, "invalid_proposal")
		end
	end
	return maybe_hold(function()
		local live_share = stub_share_for_active_org(chat_id)
		if not live_share then
			return { __err = "forbidden" }
		end
		if live_share.frozen then
			return { __err = "frozen" }
		end
		local me = my_user_id()
		local rh = proposals_room_head_map:peek()[chat_id] or 0
		local all = table.clone(proposals_map:peek())
		local list = table.clone(all[chat_id] or {})
		local function same_proposal_payload(existing: multiplayer.SessionProposal): boolean
			local exp_evidence = if type(params.test_evidence) == "string" and params.test_evidence ~= "" then params.test_evidence else nil
			local exp_base_msg = if type(params.base_message_id) == "string" and params.base_message_id ~= "" then params.base_message_id else nil
			local exp_base_seq = if type(params.base_head_seq) == "number" then params.base_head_seq else nil
			local exp_base_br = if type(params.base_branch) == "string" and params.base_branch ~= "" then params.base_branch else nil
			if existing.title ~= title
				or existing.rationale ~= rationale
				or existing.test_evidence ~= exp_evidence
				or existing.base_message_id ~= exp_base_msg
				or existing.base_head_seq ~= exp_base_seq
				or existing.base_branch ~= exp_base_br
			then
				return false
			end
			local ex_changes = existing.changes or {}
			if #ex_changes ~= #sanitized then
				return false
			end
			for i = 1, #sanitized do
				local a, b = ex_changes[i], sanitized[i]
				if a.id ~= b.id
					or a.kind ~= b.kind
					or a.file_path ~= b.file_path
					or a.hunk_header ~= b.hunk_header
					or a.diff_text ~= b.diff_text
					or a.title ~= b.title
					or a.content ~= b.content
				then
					return false
				end
			end
			return true
		end
		local req_id = if type(params.client_request_id) == "string" and params.client_request_id ~= "" then params.client_request_id else nil
		if req_id then
			local existing_id = proposals_client_reqs[`{chat_id}:{me}:{req_id}`]
			if existing_id then
				for _, p in list do
					if p.id == existing_id then
						if same_proposal_payload(p) then
							return { ok = true, proposal = table.clone(p), duplicate = true, changed = false, idempotent = true, current_room_head_seq = rh }
						end
						return { __err = "proposal_request_conflict" }
					end
				end
			end
		end
		if type(params.id) == "string" and params.id ~= "" then
			for _, p in list do
				if p.id == params.id and p.author_user_id == me then
					if same_proposal_payload(p) then
						return { ok = true, proposal = table.clone(p), duplicate = true, changed = false, idempotent = true, current_room_head_seq = rh }
					end
					return { __err = "proposal_request_conflict" }
				end
			end
		end
		next_proposal_seq += 1
		local pid = if type(params.id) == "string" and params.id ~= "" then params.id else `prop_{next_proposal_seq}`
		local now_ms = os.time() * 1000
		local created: multiplayer.SessionProposal = {
			seq = next_proposal_seq,
			rev_seq = next_proposal_seq,
			id = pid,
			chat_id = chat_id,
			author_user_id = me,
			title = title,
			rationale = rationale,
			test_evidence = if type(params.test_evidence) == "string" and params.test_evidence ~= "" then params.test_evidence else nil,
			base_message_id = if type(params.base_message_id) == "string" and params.base_message_id ~= "" then params.base_message_id else nil,
			base_head_seq = if type(params.base_head_seq) == "number" then params.base_head_seq else nil,
			base_branch = if type(params.base_branch) == "string" and params.base_branch ~= "" then params.base_branch else nil,
			changes = sanitized,
			status = "open",
			created_at = now_ms,
			updated_at = now_ms,
			decided_at = nil,
			decided_by_user_id = nil,
			decision_note = nil,
			applied_request_message_id = nil,
			applied_result_message_id = nil,
			applied_by_user_id = nil,
			applied_at = nil,
		}
		table.insert(list, created)
		all[chat_id] = list
		proposals_map:set(all)
		if req_id then
			proposals_client_reqs[`{chat_id}:{me}:{req_id}`] = pid
		end
		-- Emit review_request notification to owner/drivers other than the author.
		local recipients: { [string]: boolean } = {}
		if live_share.owner_user_id and live_share.owner_user_id ~= "" and live_share.owner_user_id ~= me then
			recipients[live_share.owner_user_id] = true
		end
		for _, m in live_share.members or {} do
			if m.role == "driver" and m.user_id ~= me then
				recipients[m.user_id] = true
			end
		end
		local next_inbox = table.clone(inbox_store:peek())
		for uid, _ in recipients do
			next_notif_seq += 1
			table.insert(next_inbox, 1, {
				id = `notif_prop_{next_notif_seq}`,
				recipient_user_id = uid,
				actor_user_id = me,
				kind = "review_request",
				chat_id = chat_id,
				payload = {
					orgId = live_share.org_id,
					commentId = pid,
					proposalId = pid,
					proposalTitle = title,
					bodyPreview = `{title}: {rationale}`,
					replyToMessageId = created.base_message_id,
					anchorKind = "proposal",
					anchorLabel = title,
				},
				created_at = now_ms,
				read_at = nil,
			})
		end
		inbox_store:set(next_inbox)
		sync()
		return { ok = true, proposal = created, duplicate = false, changed = true, idempotent = false, current_room_head_seq = rh }
	end)
end

mp.update_proposal = function(chat_id: string, proposal_id: string, params: { [string]: any }): any
	local action = tostring(params.action or "")
	log(`multiplayer.update_proposal:{chat_id}:{proposal_id}:{action}`)
	local share = stub_share_for_active_org(chat_id)
	if not share then
		return maybe_hold(function() return nil end, "forbidden")
	end
	if share.frozen then
		return maybe_hold(function() return nil end, "frozen")
	end
	if action ~= "accept" and action ~= "decline" and action ~= "reopen" and action ~= "link_apply" then
		return maybe_hold(function() return nil end, "invalid")
	end
	local me = my_user_id()
	local can_review = share.role == "owner" or share.role == "driver"
	if (action == "accept" or action == "reopen" or action == "link_apply") and not can_review then
		return maybe_hold(function() return nil end, "forbidden")
	end
	local all0 = proposals_map:peek()
	local list0 = all0[chat_id] or {}
	local idx0: number? = nil
	for i, p in list0 do
		if p.id == proposal_id then
			idx0 = i
			break
		end
	end
	if not idx0 then
		return maybe_hold(function() return nil end, "not_found")
	end
	local cur0 = list0[idx0]
	if action == "decline" and not can_review then
		if cur0.author_user_id ~= me or (cur0.status ~= "open" and cur0.status ~= "declined") then
			return maybe_hold(function() return nil end, "forbidden")
		end
	end
	local rh = proposals_room_head_map:peek()[chat_id] or 0
	-- Idempotent repeats before stale checks
	if (action == "accept" and cur0.status == "accepted")
		or (action == "decline" and cur0.status == "declined")
		or (action == "reopen" and cur0.status == "open")
	then
		return maybe_hold(function()
			return { ok = true, proposal = table.clone(cur0), changed = false, idempotent = true, current_room_head_seq = rh }
		end)
	end
	if action == "link_apply" and cur0.status == "applied" then
		local req_id = params.applied_request_message_id
		if type(req_id) ~= "string" or req_id == "" then
			return maybe_hold(function() return nil end, "invalid")
		end
		if cur0.applied_request_message_id ~= req_id then
			return maybe_hold(function() return nil end, "stale_proposal_apply")
		end
		local res_id = params.applied_result_message_id
		if type(res_id) == "string" and res_id ~= "" and cur0.applied_result_message_id ~= nil and cur0.applied_result_message_id ~= res_id then
			return maybe_hold(function() return nil end, "stale_proposal_apply")
		end
		if type(res_id) == "string" and res_id ~= "" and cur0.applied_result_message_id == nil then
			return maybe_hold(function()
				local all = table.clone(proposals_map:peek())
				local list = table.clone(all[chat_id] or {})
				local copy = table.clone(list[idx0 :: number])
				next_proposal_seq += 1
				copy.rev_seq = next_proposal_seq
				copy.updated_at = os.time() * 1000
				copy.applied_result_message_id = res_id
				list[idx0 :: number] = copy
				all[chat_id] = list
				proposals_map:set(all)
				sync()
				return { ok = true, proposal = copy, changed = true, idempotent = false, current_room_head_seq = rh }
			end)
		end
		return maybe_hold(function()
			return { ok = true, proposal = table.clone(cur0), changed = false, idempotent = true, current_room_head_seq = rh }
		end)
	end
	if cur0.status == "applied" then
		return maybe_hold(function() return nil end, "already_applied")
	end
	local cur_rev = cur0.rev_seq or cur0.seq
	if type(params.expected_rev_seq) == "number" and params.expected_rev_seq ~= cur_rev then
		sync()
		return maybe_hold(function() return nil end, "stale_proposal")
	end
	if cur0.status == "declined" and (action == "accept" or action == "link_apply") then
		return maybe_hold(function() return nil end, "proposal_declined")
	end
	if action == "accept" or action == "link_apply" then
		local my_files: { [string]: boolean } = {}
		for _, ch in cur0.changes or {} do
			if ch.kind == "diff" and ch.file_path and ch.file_path ~= "" then
				my_files[ch.file_path] = true
			end
		end
		local conflict_files: { [string]: boolean } = {}
		local conflict_ids: { [string]: boolean } = {}
		for _, other in list0 do
			if other.id ~= proposal_id and (other.status == "accepted" or other.status == "applied") then
				local hit = false
				for _, oc in other.changes or {} do
					if oc.kind == "diff" and oc.file_path and my_files[oc.file_path] then
						conflict_files[oc.file_path] = true
						hit = true
					end
				end
				if hit then
					conflict_ids[other.id] = true
				end
			end
		end
		local has_conflict = next(conflict_files) ~= nil
		if has_conflict then
			local files_covered = true
			if type(params.acknowledged_conflict_files) == "table" then
				local ack_f: { [string]: boolean } = {}
				for _, f in params.acknowledged_conflict_files do
					ack_f[tostring(f)] = true
				end
				for fp, _ in conflict_files do
					if not ack_f[fp] then
						files_covered = false
						break
					end
				end
			end
			local ids_covered = true
			if type(params.acknowledged_conflict_proposal_ids) == "table" then
				local ack_id: { [string]: boolean } = {}
				for _, pid in params.acknowledged_conflict_proposal_ids do
					ack_id[tostring(pid)] = true
				end
				for pid, _ in conflict_ids do
					if not ack_id[pid] then
						ids_covered = false
						break
					end
				end
			end
			if params.acknowledge_stale ~= true or not files_covered or not ids_covered then
				sync()
				return maybe_hold(function() return nil end, "proposal_conflict")
			end
		end
		if type(cur0.base_head_seq) == "number" and rh > cur0.base_head_seq then
			local head_covered = action == "link_apply"
				or type(params.acknowledged_room_head_seq) ~= "number"
				or rh <= params.acknowledged_room_head_seq
			if params.acknowledge_stale ~= true or not head_covered then
				sync()
				return maybe_hold(function() return nil end, "stale_base")
			end
		end
	end
	return maybe_hold(function()
		local all = table.clone(proposals_map:peek())
		local list = table.clone(all[chat_id] or {})
		local copy = table.clone(list[idx0 :: number])
		next_proposal_seq += 1
		local now_ms = os.time() * 1000
		copy.rev_seq = next_proposal_seq
		copy.updated_at = now_ms
		local note = if type(params.decision_note) == "string" and params.decision_note ~= "" then params.decision_note else nil
		if action == "accept" then
			copy.status = "accepted"
			copy.decided_at = now_ms
			copy.decided_by_user_id = me
			copy.decision_note = note
		elseif action == "decline" then
			copy.status = "declined"
			copy.decided_at = now_ms
			copy.decided_by_user_id = me
			copy.decision_note = note
		elseif action == "reopen" then
			copy.status = "open"
			copy.decided_at = nil
			copy.decided_by_user_id = nil
			copy.decision_note = note
		elseif action == "link_apply" then
			local req_id = params.applied_request_message_id
			copy.status = "applied"
			copy.applied_request_message_id = req_id
			copy.applied_result_message_id = if type(params.applied_result_message_id) == "string" and params.applied_result_message_id ~= "" then params.applied_result_message_id else copy.applied_result_message_id
			copy.applied_by_user_id = me
			copy.applied_at = now_ms
			if copy.decided_at == nil then
				copy.decided_at = now_ms
				copy.decided_by_user_id = me
			end
		end
		list[idx0 :: number] = copy
		all[chat_id] = list
		proposals_map:set(all)
		sync()
		return { ok = true, proposal = copy, changed = true, idempotent = false, current_room_head_seq = rh }
	end)
end

local function clear_control_request_notifications(chat_id: string, grant_id: string)
	local kept: { multiplayer.OrgNotification } = {}
	local removed: { string } = {}
	for _, n in inbox_store:peek() do
		local p = n.payload
		local dec_id = if type(p) == "table" then (p.decisionId or p.decision_id or p.grantId or p.grant_id) else nil
		if n.kind == "pending_decision" and n.chat_id == chat_id and dec_id == grant_id then
			table.insert(removed, n.id)
		else
			table.insert(kept, n)
		end
	end
	if #removed > 0 then
		inbox_store:set(kept)
		pending_inbox_last_sync = {
			cleared_ids = removed,
			cleared_chat_id = chat_id,
		}
	end
end

local function emit_control_request_notification(share: multiplayer.ShareSummary, grant: multiplayer.ControlGrant)
	next_notif_seq += 1
	local list = table.clone(inbox_store:peek())
	table.insert(list, {
		id = `notif_cg_{next_notif_seq}`,
		recipient_user_id = share.owner_user_id,
		actor_user_id = grant.requester_user_id,
		kind = "pending_decision",
		chat_id = share.chat_id,
		payload = {
			orgId = share.org_id,
			decisionKind = "control_request",
			decisionId = grant.id,
			grantId = grant.id,
			scope = grant.scope,
			reason = grant.reason,
			title = share.title,
		},
		created_at = multiplayer.now_ms(),
		read_at = nil,
	})
	inbox_store:set(list)
end

mp.list_control_grants = function(chat_id: string, after_seq: number?): any
	log(`list_control_grants:{chat_id}:{tostring(after_seq or 0)}`)
	local share = shares_map:peek()[chat_id]
	if not share then
		return maybe_hold(function() return nil end, "forbidden")
	end
	local list = control_grants_map:peek()[chat_id] or {}
	local min_seq = tonumber(after_seq) or 0
	local filtered: { multiplayer.ControlGrant } = {}
	local now_ms = multiplayer.now_ms()
	local uid = my_user_id()
	local active: multiplayer.ControlGrant? = nil
	for _, g in list do
		local wm = tonumber(g.rev_seq) or tonumber(g.seq) or 0
		if wm > min_seq then
			table.insert(filtered, table.clone(g))
		end
		if share.role == "viewer" and not share.frozen and share.supports_control_grants == true and g.requester_user_id == uid and multiplayer.is_control_grant_active(g, now_ms) then
			active = table.clone(g)
		end
	end
	return maybe_hold(function()
		sync()
		return {
			ok = true,
			grants = filtered,
			active_grant = active,
			supports_control_grants = share.supports_control_grants == true,
		}
	end)
end

mp.request_control = function(chat_id: string, params: any): any
	local scope = if type(params) == "table" then tostring(params.scope or "") else ""
	log(`request_control:{chat_id}:{scope}`)
	local share = shares_map:peek()[chat_id]
	if not share then
		return maybe_hold(function() return nil end, "forbidden")
	end
	if share.frozen == true then
		return maybe_hold(function() return nil end, "frozen")
	end
	if is_owner_driven_reason(share.owner_driven_reason) then
		return maybe_hold(function() return nil end, provider_tos_err(share.owner_driven_reason))
	end
	if share.supports_control_grants ~= true then
		return maybe_hold(function() return nil end, "incompatible_host")
	end
	if share.role ~= "viewer" then
		return maybe_hold(function() return nil end, "already_has_control")
	end
	if scope ~= "one_turn" and scope ~= "fifteen_minutes" and scope ~= "session" then
		return maybe_hold(function() return nil end, "invalid")
	end
	local pol: any = settings_store.policies:peek()
	if share.host_kind == "local" and pol and (pol.allowLocalHostDrivers == false or pol.allow_local_host_drivers == false) then
		return maybe_hold(function() return nil end, "policy_denied")
	end
	local uid = my_user_id()
	local reason = if type(params) == "table" and type(params.reason) == "string" then string.match(params.reason, "^%s*(.-)%s*$") else ""
	local req_id = if type(params) == "table" and type(params.client_request_id) == "string" and params.client_request_id ~= "" then params.client_request_id else nil
	local fp = `{chat_id}|{uid}|{scope}|{reason or ""}`
	if req_id then
		local prev = control_grants_client_reqs[`{chat_id}:{req_id}`]
		if prev then
			if prev.fingerprint ~= fp then
				return maybe_hold(function() return nil end, "control_grant_request_conflict")
			end
			for _, g in control_grants_map:peek()[chat_id] or {} do
				if g.id == prev.grant_id then
					return maybe_hold(function()
						sync()
						return { ok = true, grant = table.clone(g), idempotent = true }
					end)
				end
			end
		end
	end
	for _, g in control_grants_map:peek()[chat_id] or {} do
		if g.requester_user_id == uid and g.status == "pending" then
			return maybe_hold(function() return nil end, "pending_request_exists")
		end
	end
	return maybe_hold(function()
		next_control_grant_seq += 1
		local seq = next_control_grant_seq
		local now_ms = multiplayer.now_ms()
		local grant: multiplayer.ControlGrant = {
			seq = seq,
			rev_seq = seq,
			id = `cg_{seq}`,
			chat_id = chat_id,
			requester_user_id = uid,
			scope = scope :: multiplayer.ControlGrantScope,
			status = "pending",
			reason = if reason and reason ~= "" then reason else nil,
			created_at = now_ms,
			updated_at = now_ms,
			max_turns = if scope == "one_turn" then 1 else nil,
			used_turns = 0,
		}
		local all = table.clone(control_grants_map:peek())
		local list = table.clone(all[chat_id] or {})
		table.insert(list, grant)
		all[chat_id] = list
		control_grants_map:set(all)
		if req_id then
			control_grants_client_reqs[`{chat_id}:{req_id}`] = { grant_id = grant.id, fingerprint = fp }
		end
		emit_control_request_notification(share, grant)
		sync()
		return { ok = true, grant = grant, idempotent = false }
	end)
end

mp.update_control_grant = function(chat_id: string, grant_id: string, params: any): any
	local action = if type(params) == "table" then tostring(params.action or "") else ""
	log(`update_control_grant:{chat_id}:{grant_id}:{action}`)
	local share = shares_map:peek()[chat_id]
	if not share then
		return maybe_hold(function() return nil end, "forbidden")
	end
	if action == "approve" and not is_owner_driven_reason(share.owner_driven_reason) and share.supports_control_grants ~= true then
		return maybe_hold(function() return nil end, "incompatible_host")
	end
	local uid = my_user_id()
	local is_owner = share.role == "owner" or share.owner_user_id == uid
	local list0 = control_grants_map:peek()[chat_id] or {}
	local idx0: number? = nil
	for i, g in list0 do
		if g.id == grant_id then
			idx0 = i
			break
		end
	end
	if not idx0 then
		return maybe_hold(function() return nil end, "not_found")
	end
	local cur = list0[idx0]
	if action == "approve" or action == "decline" then
		if not is_owner then
			return maybe_hold(function() return nil end, "forbidden")
		end
	elseif action == "revoke" then
		if not is_owner and cur.requester_user_id ~= uid then
			return maybe_hold(function() return nil end, "forbidden")
		end
	else
		return maybe_hold(function() return nil end, "invalid")
	end
	local exp_rev = if type(params) == "table" then tonumber(params.expected_rev_seq) else nil
	local cur_wm = tonumber(cur.rev_seq) or tonumber(cur.seq) or 0
	if exp_rev ~= nil and exp_rev ~= cur_wm then
		return maybe_hold(function() return nil end, "stale_control_grant")
	end
	if action == "approve" then
		if share.frozen == true then
			return maybe_hold(function() return nil end, "frozen")
		end
		if is_owner_driven_reason(share.owner_driven_reason) then
			return maybe_hold(function() return nil end, provider_tos_err(share.owner_driven_reason))
		end
		local pol: any = settings_store.policies:peek()
		if share.host_kind == "local" then
			if pol and (pol.allowLocalHostDrivers == false or pol.allow_local_host_drivers == false) then
				return maybe_hold(function() return nil end, "policy_denied")
			end
			if not (type(params) == "table" and params.confirm_local_driver == true) then
				return maybe_hold(function() return nil end, "local_driver_confirmation_required")
			end
		end
		if cur.status == "approved" then
			return maybe_hold(function()
				sync()
				return { ok = true, grant = table.clone(cur), changed = false, idempotent = true }
			end)
		end
		if cur.status ~= "pending" then
			return maybe_hold(function() return nil end, "invalid_transition")
		end
	elseif action == "decline" then
		if cur.status == "declined" then
			return maybe_hold(function()
				sync()
				return { ok = true, grant = table.clone(cur), changed = false, idempotent = true }
			end)
		end
		if cur.status ~= "pending" then
			return maybe_hold(function() return nil end, "invalid_transition")
		end
	elseif action == "revoke" then
		if cur.status == "revoked" then
			return maybe_hold(function()
				sync()
				return { ok = true, grant = table.clone(cur), changed = false, idempotent = true }
			end)
		end
		if cur.status ~= "pending" and cur.status ~= "approved" then
			return maybe_hold(function() return nil end, "invalid_transition")
		end
	end

	return maybe_hold(function()
		local all = table.clone(control_grants_map:peek())
		local list = table.clone(all[chat_id] or {})
		local copy = table.clone(list[idx0 :: number])
		local now_ms = multiplayer.now_ms()
		next_control_grant_seq += 1
		copy.rev_seq = next_control_grant_seq
		copy.updated_at = now_ms
		local note = if type(params) == "table" and type(params.decision_note) == "string" and params.decision_note ~= "" then params.decision_note else nil
		if action == "approve" then
			-- Supersede any prior active grant for the same requester.
			for i, other in list do
				if i ~= idx0 and other.requester_user_id == copy.requester_user_id and other.status == "approved" then
					next_control_grant_seq += 1
					local sup = table.clone(other)
					sup.status = "expired"
					sup.expire_reason = "superseded"
					sup.rev_seq = next_control_grant_seq
					sup.updated_at = now_ms
					list[i] = sup
				end
			end
			copy.status = "approved"
			copy.decided_at = now_ms
			copy.decided_by_user_id = uid
			copy.decision_note = note
			if copy.scope == "fifteen_minutes" then
				copy.expires_at = now_ms + 15 * 60 * 1000
			elseif copy.scope == "one_turn" then
				copy.max_turns = 1
				copy.used_turns = 0
			end
		elseif action == "decline" then
			copy.status = "declined"
			copy.decided_at = now_ms
			copy.decided_by_user_id = uid
			copy.decision_note = note
		elseif action == "revoke" then
			copy.status = "revoked"
			copy.revoked_at = now_ms
			copy.revoked_by_user_id = uid
		end
		list[idx0 :: number] = copy
		all[chat_id] = list
		control_grants_map:set(all)
		clear_control_request_notifications(chat_id, grant_id)
		sync()
		return { ok = true, grant = copy, changed = true, idempotent = false }
	end)
end

-- Mirrors Edge authorizeCommandDispatch + host dispatch enforcement for UI tests:
-- atomically consumes one_turn grants, enforces server clock for fifteen_minutes,
-- rejects duplicate command IDs, and fails closed on revocation/freeze/incompatible host.
function M.authorize_send(req: any, command_id: string?): { ok: boolean, err: string? }
	if type(req) ~= "table" then
		return { ok = true }
	end
	local forced_err = send_error_override:peek()
	if type(forced_err) == "string" and forced_err ~= "" then
		return { ok = false, err = forced_err }
	end
	local chat_id = req.session
	if type(chat_id) ~= "string" or chat_id == "" then
		return { ok = true }
	end
	local org = auth_org_id()
	local uid = my_user_id()
	local share = shares_map:peek()[chat_id]
	if not share then
		if seen_non_owner_shares[`{org or ""}|{uid or ""}|{chat_id}`] == true or multiplayer.peek_is_former_non_owner_share(chat_id) then
			return { ok = false, err = "forbidden" }
		end
		return { ok = true }
	end
	if share.frozen == true then
		return { ok = false, err = "frozen" }
	end
	if share.role == "owner" then
		return { ok = true }
	end
	if share.role == "driver" then
		if req.human_only ~= true and is_owner_driven_reason(share.owner_driven_reason) then
			return { ok = false, err = provider_tos_err(share.owner_driven_reason) }
		end
		return { ok = true }
	end
	if req.human_only == true then
		if share.supports_control_grants ~= true then
			return { ok = false, err = "incompatible_host" }
		end
		if multiplayer.peek_active_control_grant_for(chat_id) == nil then
			return { ok = false, err = "forbidden" }
		end
		return { ok = true }
	end
	if is_owner_driven_reason(share.owner_driven_reason) then
		return { ok = false, err = provider_tos_err(share.owner_driven_reason) }
	end
	if share.supports_control_grants ~= true then
		return { ok = false, err = "incompatible_host" }
	end
	local cmd_id = if type(command_id) == "string" and command_id ~= "" then command_id else ""
	if cmd_id ~= "" then
		local prior = control_grants_consumed_cmds[`{chat_id}:{cmd_id}`]
		if prior then
			if prior.user_id ~= uid then
				return { ok = false, err = "command_id_conflict" }
			end
			return { ok = false, err = "command_already_dispatched" }
		end
	end
	local now_ms = multiplayer.now_ms()
	local all = table.clone(control_grants_map:peek())
	local list = table.clone(all[chat_id] or {})
	local active_idx: number? = nil
	local saw_expired = false
	local saw_revoked = false
	for i, g in list do
		if g.requester_user_id == uid then
			if g.status == "approved" then
				local exp = multiplayer.parse_timestamp_ms(g.expires_at)
				local max_t = tonumber(g.max_turns)
				local used_t = tonumber(g.used_turns) or 0
				if exp ~= nil and exp <= now_ms then
					next_control_grant_seq += 1
					local expired = table.clone(g)
					expired.status = "expired"
					expired.expire_reason = "time_elapsed"
					expired.rev_seq = next_control_grant_seq
					expired.updated_at = now_ms
					list[i] = expired
					saw_expired = true
				elseif max_t ~= nil and used_t >= max_t then
					saw_expired = true
				else
					active_idx = i
				end
			elseif g.status == "expired" then
				saw_expired = true
			elseif g.status == "revoked" then
				saw_revoked = true
			end
		end
	end
	if active_idx == nil then
		if saw_expired then
			all[chat_id] = list
			control_grants_map:set(all)
			sync()
			return { ok = false, err = "grant_expired" }
		end
		if saw_revoked then
			return { ok = false, err = "grant_revoked" }
		end
		return { ok = false, err = "forbidden" }
	end
	local g = table.clone(list[active_idx])
	if g.scope == "one_turn" then
		next_control_grant_seq += 1
		g.used_turns = (tonumber(g.used_turns) or 0) + 1
		g.consumed_command_id = if cmd_id ~= "" then cmd_id else g.consumed_command_id
		g.status = "expired"
		g.expire_reason = "turn_consumed"
		g.rev_seq = next_control_grant_seq
		g.updated_at = now_ms
		list[active_idx] = g
		all[chat_id] = list
		control_grants_map:set(all)
		if cmd_id ~= "" then
			control_grants_consumed_cmds[`{chat_id}:{cmd_id}`] = { user_id = uid, grant_id = g.id }
		end
		sync()
	elseif cmd_id ~= "" then
		control_grants_consumed_cmds[`{chat_id}:{cmd_id}`] = { user_id = uid, grant_id = g.id }
	end
	return { ok = true }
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
		local base_head = proposals_room_head_map:peek()[source_chat_id]
		local origin: multiplayer.ForkOrigin = {
			sourceChatId = source_chat_id,
			source_chat_id = source_chat_id,
			atMessageId = at_message_id,
			at_message_id = at_message_id,
			forkedAtMs = os.time() * 1000,
			forked_at_ms = os.time() * 1000,
			forkedByUserId = my_user_id(),
			forked_by_user_id = my_user_id(),
			baseHeadSeq = if base_head and base_head > 0 then base_head else nil,
			base_head_seq = if base_head and base_head > 0 then base_head else nil,
			baseBranch = if prev_share and prev_share.branch then prev_share.branch else branch,
			base_branch = if prev_share and prev_share.branch then prev_share.branch else branch,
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

		-- Private fork stays unshared (never added to shares_map) and carries forked_from provenance.
		local next_fixtures = table.clone(fixture_chats:peek())
		local fork_messages = if source_fixture and type(source_fixture.messages) == "table"
			then table.clone(source_fixture.messages)
			else { { id = `{new_id}-m1`, role = "assistant", text = `Forked from {source_chat_id}` } }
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
				forked_from = origin,
			},
			messages = fork_messages,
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
	proposals_error_val:set(nil)
	presence_state_val:set(nil)
	comments_state_val:set(nil)
	reactions_state_val:set(nil)
	proposals_state_val:set(nil)
	sync()
	return settled({ ok = true })
end

function M.set_proposals_state(state: string, err: string?)
	proposals_error_val:set(err)
	proposals_state_val:set(state)
	sync()
end

function M.set_proposals(chat_id: string, list: { multiplayer.SessionProposal }, room_head_seq: number?)
	local all = table.clone(proposals_map:peek())
	all[chat_id] = table.clone(list)
	proposals_map:set(all)
	if room_head_seq ~= nil then
		local heads = table.clone(proposals_room_head_map:peek())
		heads[chat_id] = room_head_seq
		proposals_room_head_map:set(heads)
	end
	sync()
end

function M.set_room_head_seq(chat_id: string, room_head_seq: number)
	local heads = table.clone(proposals_room_head_map:peek())
	heads[chat_id] = room_head_seq
	proposals_room_head_map:set(heads)
	sync()
end

function M.proposals_of(chat_id: string): { multiplayer.SessionProposal }
	return table.clone(proposals_map:peek()[chat_id] or {})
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
	proposals_map:set({})
	proposals_room_head_map:set({})
	proposals_client_reqs = {}
	control_grants_map:set({})
	control_grants_client_reqs = {}
	control_grants_consumed_cmds = {}
	seen_non_owner_shares = {}
	multiplayer._reset_seen_non_owner_shares()
	multiplayer._set_clock_offset_ms(0)
	forks_log:set({})
	shares_state_val:set("ready")
	shares_error_val:set(nil)
	presence_state_val:set(nil)
	presence_error_val:set(nil)
	comments_state_val:set(nil)
	comments_error_val:set(nil)
	reactions_state_val:set(nil)
	reactions_error_val:set(nil)
	proposals_state_val:set(nil)
	proposals_error_val:set(nil)
	control_grants_state_val:set(nil)
	control_grants_error_val:set(nil)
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
			supports_control_grants = true,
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
			supports_control_grants = true,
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
			supports_control_grants = true,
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
		supports_control_grants = true,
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
				local res = item.finish()
				if type(res) == "table" and type(res.__err) == "string" then
					if item.bad then
						item.bad({ message = res.__err })
					end
				else
					item.ok(res)
				end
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

ui.command {
	id = "multiplayer_stub.sync_inbox",
	title = "Force sync of inbox and visits feeds",
	run = function()
		sync()
	end,
}

ui.command {
	id = "multiplayer_stub.sync_presence",
	title = "Force sync of live presence feed only",
	run = function()
		sync_presence_only()
	end,
}

ui.command {
	id = "multiplayer_stub.sync_control_grants",
	title = "Force sync of control grants feed",
	run = function()
		sync()
	end,
}

return M
