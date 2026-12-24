--!strict

local auth = require("@account/auth")
local api = require("@account/api")
local multiplayer = require("@account/multiplayer")
local sessions = require("@account/sessions")
local chat_store = require("@app/screens/chat/store")
local CatchUp = require("@app/screens/chat/catch_up")
local ControlGrants = require("@app/screens/chat/control_grants")
local Typing = require("@app/screens/chat/typing")
local Follow = require("@app/screens/chat/follow")
local boundary = require("@app/screens/shell/boundary")
local route = require("@app/screens/shell/route")
local fit = require("@app/screens/shell/fit")
local settings_store = require("@app/screens/settings/store")
local ds = require("@ds")
local people = require("@ds/people")
local Menu = require("@ds/menu")
local Tooltip = require("@ds/tooltip")
local locale = require("@ds/locale")

local M = {}

local POPOVER_W = ui.raw(340, "share settings popover width")
local function auth_org_get(): string?
	local a = auth.account:get() :: any
	return if type(a) == "table" then a.organization_id else nil
end

local function auth_org_peek(): string?
	local a = auth.account:peek() :: any
	return if type(a) == "table" then a.organization_id else nil
end

type ActivePresence = { org_id: string?, chat_id: string }

local function current_chat_meta(chat_id: string?): { [string]: any }?
	if not chat_id or chat_id == "" then
		return nil
	end
	local function infer_host_kind(row: any): multiplayer.HostKind
		if type(row) ~= "table" then
			return "local"
		end
		if row.host_kind == "org_cloud" or row.host_kind == "personal_cloud" or row.host_kind == "local" then
			return row.host_kind :: multiplayer.HostKind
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
	local now = sessions.now:peek()
	for _, c in now.chats do
		if c.id == chat_id then
			return {
				chat_id = c.id,
				title = c.title,
				host_device_id = c.device,
				space_id = c.project,
				branch = (c :: any).branch,
				host_kind = infer_host_kind(c),
			}
		end
	end
	local sess = chat_store.session:peek()
	if sess and sess.id == chat_id then
		return {
			chat_id = sess.id,
			title = sess.title,
			host_device_id = sess.device,
			space_id = sess.project,
			branch = sess.branch,
			host_kind = infer_host_kind(sess),
		}
	end
	return {
		chat_id = chat_id,
		host_kind = "local",
	}
end

M.current_chat_meta = current_chat_meta

local function owner_driven_notice_text(reason: string?): string
	if reason == "antigravity_consumer_oauth" then
		return locale.s("multiplayer.share.antigravity_owner_driven_notice")
	elseif reason == "codex_consumer_oauth" then
		return locale.s("multiplayer.share.codex_owner_driven_notice")
	elseif reason == "claude_consumer_oauth" then
		return locale.s("multiplayer.share.claude_owner_driven_notice")
	elseif reason == "unverified_provider_auth" then
		return locale.s("multiplayer.share.unverified_provider_auth_owner_driven_notice")
	end
	return locale.s("multiplayer.share.provider_tos_owner_driven_notice")
end

local function owner_driven_error_text(reason: string?): string
	if reason == "antigravity_consumer_oauth" then
		return locale.s("multiplayer.share.error_antigravity_owner_only")
	elseif reason == "codex_consumer_oauth" then
		return locale.s("multiplayer.share.error_codex_owner_only")
	elseif reason == "claude_consumer_oauth" then
		return locale.s("multiplayer.share.error_claude_owner_only")
	elseif reason == "unverified_provider_auth" then
		return locale.s("multiplayer.share.error_unverified_provider_auth_owner_only")
	end
	return locale.s("multiplayer.share.error_provider_tos_owner_only")
end

local function detect_share_tos_reason(code: string, fallback_reason: string?): (boolean, string?)
	local lower = string.lower(code)
	if
		string.find(lower, "antigravity_consumer_oauth", 1, true) ~= nil
		or (
			string.find(lower, "antigravity", 1, true) ~= nil
			and (
				string.find(lower, "terms of service", 1, true) ~= nil
				or string.find(lower, "individual antigravity account", 1, true) ~= nil
			)
		)
	then
		return true, "antigravity_consumer_oauth"
	end
	if
		string.find(lower, "codex_consumer_oauth", 1, true) ~= nil
		or (string.find(lower, "openai", 1, true) ~= nil and string.find(lower, "terms of use", 1, true) ~= nil)
		or string.find(lower, "individual chatgpt/codex account", 1, true) ~= nil
		or string.find(lower, "individual codex account", 1, true) ~= nil
		or string.find(lower, "individual chatgpt account", 1, true) ~= nil
	then
		return true, "codex_consumer_oauth"
	end
	if
		string.find(lower, "claude_consumer_oauth", 1, true) ~= nil
		or (string.find(lower, "anthropic", 1, true) ~= nil and string.find(lower, "consumer terms", 1, true) ~= nil)
		or string.find(lower, "individual claude account", 1, true) ~= nil
	then
		return true, "claude_consumer_oauth"
	end
	if
		string.find(lower, "unverified_provider_auth", 1, true) ~= nil
		or string.find(lower, "credential provenance cannot be verified", 1, true) ~= nil
		or string.find(lower, "cannot be verified as shareable across users", 1, true) ~= nil
	then
		return true, "unverified_provider_auth"
	end
	if string.find(lower, "provider_tos_owner_only", 1, true) ~= nil then
		return true, fallback_reason
	end
	return false, nil
end

local function error_message(err: any, reason_hint: string?): string
	local s = if type(err) == "table" and type(err.message) == "string"
		then err.message
		elseif type(err) == "string" then err
		else tostring(err or "")
	local is_tos, detected_reason = detect_share_tos_reason(s, reason_hint)
	if is_tos then
		return owner_driven_error_text(detected_reason)
	elseif s == "policy_denied" then
		return locale.s("multiplayer.error.policy_denied")
	elseif s == "forbidden" then
		return locale.s("multiplayer.error.forbidden")
	elseif s == "frozen" then
		return locale.s("multiplayer.error.frozen")
	elseif s == "offline" then
		return locale.s("multiplayer.error.offline")
	elseif s == "stale" then
		return locale.s("multiplayer.error.stale")
	end
	return locale.s("multiplayer.error.generic")
end

local function open_notes_panel()
	local panel: any = boundary.load("@app/screens/panel")
	if panel and panel.show_notes then
		panel.show_notes()
	end
end

local function open_fork_modal(id: string)
	local modal: any = boundary.load("@app/screens/chat/fork_modal")
	if modal and modal.open_for then
		modal.open_for(id)
	end
end

local function open_propose_modal(id: string)
	local mod: any = boundary.load("@app/screens/chat/proposals")
	if mod and mod.open_propose_modal then
		mod.open_propose_modal(id, chat_store.session:peek(), chat_store.messages)
	end
end

local function open_proposals_panel(id: string)
	local mod: any = boundary.load("@app/screens/chat/proposals")
	if mod and mod.open_proposals_tab then
		mod.open_proposals_tab(id, nil)
	else
		open_notes_panel()
	end
end

local function has_fork_origin(sess: any): boolean
	if type(sess) ~= "table" then
		return false
	end
	local origin = sess.forked_from or sess.forkedFrom
	if type(origin) ~= "table" then
		return false
	end
	local src = origin.source_chat_id or origin.sourceChatId
	return type(src) == "string" and src ~= ""
end

function M.View(): Node
	local popover_open = ui.use_state(false)
	local follow_popover_open = ui.use_state(false)
	local busy = ui.use_state(false)
	local notice = ui.use_state(nil :: any)
	local pending_driver = ui.use_state(nil :: { name: string, user_id: string?, chat: string, org: string?, version: number }?)
	local promote_team_name = ui.use_state("")
	local promote_team_secret = ui.use_state("")
	local promote_busy = ui.use_state(false)
	local promote_error = ui.use_state(nil :: string?)

	local is_personal_local = ui.computed(function(): boolean
		return auth.is_native:get() and auth_org_get() == nil
	end)

	ui.effect(function()
		if auth.signed_in:get() and auth_org_get() ~= nil then
			settings_store.ensure_members()
			if not settings_store.org:peek() then
				settings_store.load_org()
			end
			if not settings_store.policies:peek() then
				settings_store.load_policies()
			end
		end
	end)

	local chat_id = ui.computed(function(): string?
		local cur = route.current:get()
		if cur.name ~= "session" then
			return nil
		end
		return cur.session
	end)

	local share = ui.computed(function(): multiplayer.ShareSummary?
		return multiplayer.share_for(chat_id:get())
	end)

	local presence_list = ui.computed(function(): { multiplayer.PresenceMember }
		return multiplayer.presence_for(chat_id:get())
	end)

	local notes_list = ui.computed(function(): { multiplayer.ChatComment }
		return multiplayer.comments_for(chat_id:get())
	end)

	local features = ui.computed(function(): settings_store.OrgFeatures
		return settings_store.features:get()
	end)

	local can_manage = ui.computed(function(): boolean
		local id = chat_id:get()
		if not id or id == "" then
			return false
		end
		local s = share:get()
		if s then
			return s.role == "owner"
		end
		if not features:get().multiplayer then
			return false
		end
		if multiplayer.is_former_non_owner_share(id) or multiplayer.removed_reason_for(id) == "chat_deleted" then
			return false
		end
		local sess = chat_store.session:get()
		if sess and sess.id == id then
			if sess.state == "deleted" or sess.state == "revoked" or sess.state == "missing" then
				return false
			end
			if sess.role ~= nil and sess.role ~= "owner" then
				return false
			end
			if sess.role == "owner" then
				return true
			end
		end
		for _, c in sessions.now:get().chats do
			if c.id == id then
				return true
			end
		end
		return false
	end)

	local function resolved_host_kind(): multiplayer.HostKind
		local s = share:get()
		if s then
			return s.host_kind
		end
		local meta = current_chat_meta(chat_id:peek())
		if meta and meta.host_kind then
			return meta.host_kind :: multiplayer.HostKind
		end
		return "local"
	end

	local function resolved_host_kind_peek(): multiplayer.HostKind
		local s = share:peek()
		if s then
			return s.host_kind
		end
		local meta = current_chat_meta(chat_id:peek())
		if meta and meta.host_kind then
			return meta.host_kind :: multiplayer.HostKind
		end
		return "local"
	end

	local function owner_driven_reason(): string?
		return multiplayer.resolved_owner_driven_reason(chat_id:get(), share:get(), chat_store.session:get())
	end

	local function owner_driven_reason_peek(): string?
		return multiplayer.peek_resolved_owner_driven_reason(chat_id:peek(), share:peek(), chat_store.session:peek())
	end

	local function is_owner_driven(): boolean
		return owner_driven_reason() ~= nil
	end

	local function is_owner_driven_peek(): boolean
		return owner_driven_reason_peek() ~= nil
	end

	-- Per-view presence tracker so simultaneous split panes never clobber each other's active presence
	local presence_tracker: { active: ActivePresence?, prev_state: string } = {
		active = nil,
		prev_state = "idle",
	}

	-- Broadcast viewing / left presence scoped by (org_id, chat_id) and re-announce when ready
	ui.effect(function()
		local signed = auth.signed_in:get()
		local org = auth_org_get()
		local id = chat_id:get()
		local s = if id then multiplayer.share_for(id) else nil
		local p_state = multiplayer.presence_state:get()
		local became_ready = presence_tracker.prev_state ~= "ready" and p_state == "ready"
		presence_tracker.prev_state = p_state

		local active = presence_tracker.active
		if active and (not signed or active.org_id ~= org or active.chat_id ~= id or not s) then
			presence_tracker.active = nil
			local splits_mod: any = boundary.load("@app/screens/shell/split")
			local kept_in_split = signed
				and active.org_id == org
				and splits_mod ~= nil
				and splits_mod.members ~= nil
				and table.find(splits_mod.members:peek(), active.chat_id) ~= nil
			if Follow and Follow.on_leave_chat then
				Follow.on_leave_chat(active.chat_id)
			end
			if signed and active.org_id == org and not kept_in_split and multiplayer.peek_share_for(active.chat_id) then
				pcall(multiplayer.set_presence, active.chat_id, "left")
			end
		end

		if signed and id and s then
			local cur = presence_tracker.active
			local same_target = cur ~= nil and cur.org_id == org and cur.chat_id == id
			if not same_target or became_ready then
				presence_tracker.active = { org_id = org, chat_id = id }
				if became_ready and Follow and Follow.on_presence_ready then
					Follow.on_presence_ready(id)
				end
				pcall(multiplayer.set_presence, id, "viewing")
			end
		end
	end)

	ui.on_cleanup(function()
		local active = presence_tracker.active
		if active and Follow and Follow.on_leave_chat then
			Follow.on_leave_chat(active.chat_id)
		end
		if active and auth_org_peek() == active.org_id and multiplayer.peek_share_for(active.chat_id) then
			pcall(multiplayer.set_presence, active.chat_id, "left")
		end
		presence_tracker.active = nil
		presence_tracker.prev_state = "idle"
	end)

	local prev_view_scope: string? = nil
	ui.effect(function()
		local scope = `{auth_org_get() or ""}:{chat_id:get() or ""}`
		if prev_view_scope ~= nil and prev_view_scope ~= scope then
			busy:set(false)
			notice:set(nil)
			popover_open:set(false)
			follow_popover_open:set(false)
		end
		prev_view_scope = scope
	end)

	local function same_scope(req_org: string?, req_chat: string): boolean
		return auth_org_peek() == req_org and chat_id:peek() == req_chat
	end

	local function ensure_org_data()
		if not settings_store.org:peek() then
			settings_store.load_org()
		end
		if not settings_store.policies:peek() then
			settings_store.load_policies()
		end
		settings_store.ensure_members(15)
		local id = chat_id:peek()
		if id and id ~= "" then
			pcall(multiplayer.get_share, id)
		end
	end

	local function run_update(patch: { [string]: any })
		local id = chat_id:peek()
		if not id or id == "" or busy:peek() then
			return
		end
		local s = multiplayer.peek_share_for(id)
		local meta = current_chat_meta(id) or {}
		local host_kind = if s then s.host_kind else meta.host_kind
		local payload: { [string]: any } = {
			chat_id = id,
			org_role = if s then s.org_role else "none",
			host_kind = host_kind,
			host_device_id = if s then s.host_device_id else meta.host_device_id,
			space_id = if s then s.space_id else meta.space_id,
			branch = if s then s.branch else meta.branch,
			title = if s then s.title else meta.title,
		}
		local odr = owner_driven_reason_peek()
		if host_kind ~= "org_cloud" and odr ~= nil then
			payload.owner_driven_reason = odr
		end
		for k, v in patch do
			payload[k] = v
		end
		local req_org = auth_org_peek()
		local req_chat = id
		busy:set(true)
		notice:set(nil)
		multiplayer
			.update_share(payload)
			:after(function()
				if not same_scope(req_org, req_chat) then
					return
				end
				busy:set(false)
			end, function(err: any)
				if not same_scope(req_org, req_chat) then
					return
				end
				busy:set(false)
				notice:set(error_message(err, owner_driven_reason_peek()))
			end)
	end

	local function whole_org_allowed(): boolean
		local policies: any = settings_store.policies:get()
		local whole_org = if policies and policies.allowWholeOrgShare ~= nil
			then policies.allowWholeOrgShare == true
			elseif policies and policies.allow_whole_org_share ~= nil then policies.allow_whole_org_share == true
			else true
		return whole_org
	end

	local function drivers_allowed(): boolean
		if is_owner_driven() then
			return false
		end
		local policies = settings_store.policies:get()
		return resolved_host_kind() ~= "local" or not policies or policies.allowLocalHostDrivers ~= false
	end

	local function drivers_allowed_peek(): boolean
		if is_owner_driven_peek() then
			return false
		end
		local policies = settings_store.policies:peek()
		return resolved_host_kind_peek() ~= "local" or not policies or policies.allowLocalHostDrivers ~= false
	end

	ui.effect(function()
		local current = share:get()
		if not popover_open:get() or not current or not drivers_allowed() or not features:get().driving then
			pending_driver:set(nil)
		end
	end)

	local function set_role(id: string, user_id: string?, role: multiplayer.MemberRole, confirmed: boolean)
		if not user_id then
			run_update({ org_role = role, confirm_local_driver = confirmed })
			return
		end
		local org = auth_org_peek()
		notice:set(nil)
		multiplayer.add_member(id, user_id, role, confirmed):after(function() end, function(err: any)
			if same_scope(org, id) then notice:set(error_message(err, owner_driven_reason_peek())) end
		end)
	end

	local function promote(name: string, user_id: string?)
		local current = share:peek()
		if not current or current.role ~= "owner" or is_owner_driven_peek() or not drivers_allowed_peek() or busy:peek() then return end
		if current.host_kind ~= "local" then
			set_role(current.chat_id, user_id, "driver", false)
			return
		end
		pending_driver:set({
			name = name,
			user_id = user_id,
			chat = current.chat_id,
			org = auth_org_peek(),
			version = current.acl_version,
		})
	end

	local function confirm_driver()
		local pending = pending_driver:peek()
		pending_driver:set(nil)
		if not pending or not same_scope(pending.org, pending.chat) then return end
		local latest = multiplayer.peek_share_for(pending.chat)
		local flags = settings_store.features:peek()
		if latest and latest.role == "owner" and latest.host_kind == "local"
			and latest.acl_version == pending.version and flags.multiplayer and flags.driving
			and not is_owner_driven_peek()
			and drivers_allowed_peek() and (pending.user_id ~= nil or whole_org_allowed()) then
			set_role(pending.chat, pending.user_id, "driver", true)
		end
	end

	local presence_people = ui.computed(function(): { people.Who }
		local list = presence_list:get()
		local members = settings_store.members:get()
		local me: any = auth.user:get()
		local my_id = if me and type(me.id) == "string" then me.id else nil
		local out: { people.Who } = {}
		local others: { people.Who } = {}
		for _, entry in list do
			local who = multiplayer.resolve_member(entry.user_id, members, me)
			local item: people.Who = {
				id = who.user_id,
				name = who.name,
				src = who.avatar,
			}
			if my_id and entry.user_id == my_id then
				table.insert(others, item)
			else
				table.insert(out, item)
			end
		end
		if #out == 0 then
			return others
		end
		return out
	end)

	local active_status_text = ui.computed(function(): string
		local list = presence_list:get()
		local members = settings_store.members:get()
		local me: any = auth.user:get()
		for _, entry in list do
			if entry.state == "typing" then
				local who = multiplayer.resolve_member(entry.user_id, members, me)
				return locale.s("multiplayer.presence.typing", { name = who.name })
			elseif entry.state == "commenting" then
				local who = multiplayer.resolve_member(entry.user_id, members, me)
				return locale.s("multiplayer.presence.commenting", { name = who.name })
			end
		end
		return ""
	end)

	local function share_popover(anchor_node: Node): Node
		local function org_row(id: string, role_value: multiplayer.OrgRole, title_msg: any, desc_msg: any, is_disabled: boolean): Node
			return Menu.Row {
				id = id,
				label = title_msg,
				description = desc_msg,
				disabled = is_disabled,
				checked = function(): boolean
					local s = share:get()
					local current = if s then s.org_role else "none"
					return current == role_value
				end,
				on_click = function()
					if is_disabled then return end
					pending_driver:set(nil)
					if role_value == "driver" then
						if is_owner_driven_peek() then return end
						local current = share:peek()
						if not current or current.org_role ~= "viewer" then return end
						promote(locale.s("multiplayer.share.whole_org"), nil)
					elseif share:peek() or role_value ~= "none" then
						run_update({ org_role = role_value })
					end
				end,
			}
		end

		local function member_row(member: multiplayer.ShareMember): Node
			local members = settings_store.members:get()
			local who = multiplayer.resolve_member(member.user_id, members)
			local next_role: multiplayer.MemberRole = if member.role == "driver" then "viewer" else "driver"

			return ui.row {
				id = `share-member-{member.user_id}`,
				w_full = true,
				items = "center",
				gap = "$space.2",
				px = "$space.2",
				py = "$space.1",
				ds.Avatar {
					seed = member.user_id,
					size = 20,
					src = who.avatar,
					label = who.name,
				},
				ui.column {
					grow = 1,
					min_w = 0,
					ds.FadeText {
						who.name,
						text_size = "$font.size.sm",
						color = "$text.primary",
					},
					ui.text {
						if member.role == "driver" then locale.t("multiplayer.role.driver") else locale.t("multiplayer.role.viewer"),
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				},
				ui.show(function(): boolean
					local f = features:get()
					return next_role == "viewer" or (drivers_allowed() and f.multiplayer and f.driving)
				end, ds.Button {
					id = `share-member-role-{member.user_id}`,
					size = "xs",
					tone = "secondary",
					on_click = function()
						local id = chat_id:peek()
						if not id then
							return
						end
						local f_now = settings_store.features:peek()
						if next_role == "driver" and (not f_now.multiplayer or not f_now.driving or is_owner_driven_peek()) then
							return
						end
						pending_driver:set(nil)
						if next_role == "driver" then
							promote(who.name, member.user_id)
						else
							set_role(id, member.user_id, "viewer", false)
						end
					end,
					if member.role == "driver"
						then locale.t("multiplayer.share.make_viewer")
						else locale.t("multiplayer.share.make_driver"),
				}),
				ds.IconButton {
					id = `share-remove-{member.user_id}`,
					icon = "close-thin",
					size = "sm",
					tone = "quiet",
					label = locale.t("multiplayer.share.remove_member"),
					on_click = function()
						local id = chat_id:peek()
						if not id then
							return
						end
						local req_org = auth_org_peek()
						local req_chat = id
						notice:set(nil)
						multiplayer.remove_member(id, member.user_id):after(function()
							if not same_scope(req_org, req_chat) then
								return
							end
						end, function(err: any)
							if not same_scope(req_org, req_chat) then
								return
							end
							notice:set(error_message(err, owner_driven_reason_peek()))
						end)
					end,
				},
			}
		end

		local function invite_candidate_row(candidate: any): Node
			local me: any = auth.user:get()
			local my_id = if me and type(me.id) == "string" then me.id else nil
			local uid = multiplayer.member_user_id(candidate, my_id) or ""
			local who = multiplayer.resolve_member(uid, settings_store.members:get(), me)

			local function invite_viewer()
				local id = chat_id:peek()
				if not id or uid == "" or not settings_store.features:peek().multiplayer then
					return
				end
				if multiplayer.peek_share_for(id) == nil then
					run_update({ org_role = "none", members = { { user_id = uid, role = "viewer" } } })
					return
				end
				local req_org = auth_org_peek()
				local req_chat = id
				notice:set(nil)
				multiplayer.add_member(id, uid, "viewer"):after(function()
					if not same_scope(req_org, req_chat) then
						return
					end
				end, function(err: any)
					if not same_scope(req_org, req_chat) then
						return
					end
					notice:set(error_message(err, owner_driven_reason_peek()))
				end)
			end

			return ui.row {
				id = `share-candidate-{uid}`,
				w_full = true,
				items = "center",
				gap = "$space.2",
				px = "$space.2",
				py = "$space.1",
				ds.Avatar {
					seed = uid,
					size = 20,
					src = who.avatar,
					label = who.name,
				},
				ds.FadeText {
					who.name,
					grow = 1,
					min_w = 0,
					text_size = "$font.size.sm",
					color = "$text.primary",
				},
				ds.Button {
					id = `share-add-viewer-{uid}`,
					size = "xs",
					tone = "secondary",
					on_click = invite_viewer,
					locale.t("multiplayer.share.invite_viewer"),
				},
			}
		end

		local current_members = ui.computed(function(): { multiplayer.ShareMember }
			local s = share:get()
			return if s and s.members then s.members else {}
		end)

		local addable_members = ui.computed(function(): { any }
			if not features:get().multiplayer then
				return {}
			end
			local members = settings_store.members:get()
			local s = share:get()
			local me: any = auth.user:get()
			local my_id = if me and type(me.id) == "string" then me.id else nil
			local owner_id = if s then s.owner_user_id else my_id
			local present: { [string]: boolean } = {}
			if s and s.members then
				for _, m in s.members do
					present[m.user_id] = true
				end
			end
			local out: { any } = {}
			for _, m in members do
				local uid = multiplayer.member_user_id(m, my_id)
				if uid and uid ~= "" and uid ~= owner_id and m.you ~= true and not present[uid] then
					table.insert(out, m)
				end
			end
			return out
		end)

		local function can_open_door(): boolean
			local id = chat_id:get()
			if not id or id == "" then
				return false
			end
			local s = share:get()
			return s ~= nil and s.frozen ~= true and s.archived ~= true and (s.role == "owner" or s.role == "driver")
		end

		local function can_fork(): boolean
			if not features:get().driving then
				return false
			end
			local id = chat_id:get()
			if not id or id == "" then
				return false
			end
			local active_share = share:get()
			if active_share then
				return multiplayer.has_audience(active_share)
			end
			local sess = chat_store.session:get()
			return sess ~= nil and sess.id == id and sess.shared == true
		end

		return ui.popover(Menu.panel {
			id = "share-popover",
			open = popover_open,
			anchor = anchor_node,
			placement = { side = "bottom", align = "end", offset = 6 },
			w = POPOVER_W,
			ui.show(function(): boolean
				return share:get() ~= nil
			end, function(): Node
				return Menu.Group {
					heading = locale.t("multiplayer.share.session_heading"),
					ui.show(can_open_door, function(): Node
						return Menu.Row {
							id = "share-menu-open-door",
							icon = "hand-shake",
							label = locale.t("multiplayer.open_door.button"),
							description = locale.t("multiplayer.open_door.tooltip"),
							checked = function(): boolean
								return multiplayer.is_open_door_mine(chat_id:get())
							end,
							on_click = function()
								local id = chat_id:peek()
								if id and id ~= "" then
									local on = multiplayer.open_doors:peek()[id] == true
									multiplayer.set_open_door(id, not on)
								end
							end,
						}
					end),
					ui.show(function(): boolean
						return Typing.can_toggle_share_draft(chat_id:get())
					end, function(): Node
						return Menu.Row {
							id = "share-menu-share-draft",
							icon = "eye",
							label = locale.t("multiplayer.typing_draft.share"),
							description = locale.t("multiplayer.typing_draft.private_tooltip"),
							checked = function(): boolean
								return Typing.is_sharing_draft(chat_id:get())
							end,
							on_click = function()
								local id = chat_id:peek()
								if id and id ~= "" then
									local shared_mod: any = boundary.load("@app/screens/chat/shared")
									local current_draft = if shared_mod and shared_mod.text then shared_mod.text:peek() else nil
									Typing.toggle_share_draft(id, current_draft)
								end
							end,
						}
					end),
					Menu.Row {
						id = "share-menu-catch-up",
						icon = "clock-circle",
						label = locale.t("multiplayer.catch_up.button"),
						on_click = function()
							popover_open:set(false)
							local id = chat_id:peek()
							if id and id ~= "" then
								CatchUp.open(id)
							end
						end,
					},
					ui.show(can_fork, function(): Node
						return Menu.Row {
							id = "share-fork-btn",
							icon = "git-branch",
							label = locale.t("multiplayer.fork.button"),
							on_click = function()
								popover_open:set(false)
								local id = chat_id:peek()
								if id and id ~= "" then
									open_fork_modal(id)
								end
							end,
						}
					end),
				}
			end),
			ui.show(function(): boolean
				return share:get() ~= nil and not can_manage:get() and is_owner_driven()
			end, function(): Node
				return ui.column {
					w_full = true,
					Menu.Rule {},
					ui.div {
						w_full = true,
						p = "$space.2",
						ui.div {
							id = "share-provider-tos-notice",
							w_full = true,
							p = "$space.2",
							rounded = "$radius.md",
							bg = "$surface.raised",
							border = 1,
							border_color = "$zeron.tone.warning.edge",
							ui.text {
								function(): string
									return owner_driven_notice_text(owner_driven_reason())
								end,
								literal = true,
								wrap = true,
								w_full = true,
								text_size = "$font.size.xs",
								color = "$zeron.tone.warning.ink",
							},
						},
					},
				}
			end),
			ui.show(function(): boolean
				return share:get() ~= nil and can_manage:get()
			end, function(): Node
				return Menu.Rule {}
			end),
			ui.show(can_manage, function(): Node
				return ui.column {
					w_full = true,
					ui.div {
						id = "share-execution",
						w_full = true,
						p = "$space.2",
						ui.show(function(): boolean
							return not is_owner_driven() or pending_driver:get() ~= nil
						end, ui.text {
							function(): string
								local pending = pending_driver:get()
								if pending then
									return locale.s("multiplayer.share.local_warning", { name = pending.name })
								end
								local host = resolved_host_kind()
								if host == "org_cloud" then
									return locale.s("multiplayer.share.org_hint")
								elseif host == "personal_cloud" then
									return locale.s("multiplayer.share.personal_hint")
								end
								return locale.s("multiplayer.share.local_hint")
							end,
							wrap = true,
							literal = true,
							w_full = true,
							text_size = "$font.size.sm",
							color = "$text.secondary",
						}),
						ui.show(is_owner_driven, ui.div {
							id = "share-provider-tos-notice",
							w_full = true,
							p = "$space.2",
							rounded = "$radius.md",
							bg = "$surface.raised",
							border = 1,
							border_color = "$zeron.tone.warning.edge",
							ui.text {
								function(): string
									return owner_driven_notice_text(owner_driven_reason())
								end,
								literal = true,
								wrap = true,
								w_full = true,
								text_size = "$font.size.xs",
								color = "$zeron.tone.warning.ink",
							},
						}),
					},
					ui.show(function(): boolean
						return pending_driver:get() ~= nil
					end, ui.row {
						id = "share-driver-warning",
						gap = "$space.2",
						p = "$space.2",
						ds.Button {
							id = "share-driver-cancel",
							size = "sm",
							tone = "secondary",
							on_click = function() pending_driver:set(nil) end,
							locale.t("common.cancel"),
						},
						ds.Button {
							id = "share-driver-confirm",
							size = "sm",
							on_click = confirm_driver,
							locale.t("multiplayer.share.confirm_driver"),
						},
					}),
					Menu.Rule {},
					ui.show(function(): boolean
						local s = share:get()
						return features:get().multiplayer or (s ~= nil and s.org_role ~= "none")
					end, Menu.Group {
						heading = locale.t("multiplayer.share.org_access"),
						ui.presence(function(): string
							local whole_org = whole_org_allowed()
							local f = features:get()
							local s = share:get()
							local cur_org_role = if s then s.org_role else "none"
							return `{resolved_host_kind()}:{tostring(drivers_allowed())}:{tostring(whole_org)}:{tostring(f.multiplayer)}:{tostring(f.driving)}:{cur_org_role}`
						end, function(): Node
							local whole_org = whole_org_allowed()
							local f = features:get()
							local s = share:get()
							local cur_org_role = if s then s.org_role else "none"
							local viewer_disabled = not whole_org
							local viewer_desc = if viewer_disabled
								then locale.t("multiplayer.policy.whole_org_disabled")
								else locale.t("multiplayer.share.org_viewer_desc")
							local driver_desc = if not whole_org
								then locale.t("multiplayer.policy.whole_org_disabled")
								else locale.t("multiplayer.share.org_driver_desc")
							local rows: { Node } = {
								org_row(
									"share-org-none",
									"none",
									locale.t("multiplayer.share.org_none"),
									locale.t("multiplayer.share.org_none_desc"),
									false
								),
							}
							if f.multiplayer then
								table.insert(rows, org_row(
									"share-org-viewer",
									"viewer",
									locale.t("multiplayer.share.org_viewer"),
									viewer_desc,
									viewer_disabled
								))
								if f.driving and cur_org_role ~= "none" and drivers_allowed() then
									table.insert(rows, org_row(
										"share-org-driver",
										"driver",
										locale.t("multiplayer.share.org_driver"),
										driver_desc,
										viewer_disabled
									))
								end
							elseif cur_org_role ~= "none" then
								table.insert(rows, ui.div {
									id = "share-org-existing-status",
									px = "$space.2",
									py = "$space.1",
									ui.text {
										if cur_org_role == "driver"
											then locale.t("multiplayer.share.org_driver")
											else locale.t("multiplayer.share.org_viewer"),
										text_size = "$font.size.xs",
										color = "$text.tertiary",
									},
								})
							end
							return ui.column {
								w_full = true,
								table.unpack(rows),
							}
						end),
					}),
					ui.show(function(): boolean
						local has_people = #current_members:get() > 0 or #addable_members:get() > 0
						local has_org = features:get().multiplayer or (share:get() ~= nil and (share:get() :: multiplayer.ShareSummary).org_role ~= "none")
						return has_people and has_org
					end, Menu.Rule {}),
					ui.show(function(): boolean
						return #current_members:get() > 0 or #addable_members:get() > 0
					end, Menu.Group {
						heading = locale.t("multiplayer.share.people_heading"),
						ui.each(current_members, member_row, {
							key = function(m: multiplayer.ShareMember): string
								local f = features:get()
								return `{m.user_id}:{m.role}:{resolved_host_kind()}:{tostring(f.multiplayer)}:{tostring(f.driving)}`
							end,
						}),
						ui.each(addable_members, invite_candidate_row, {
							key = function(m: any): string
								local f = features:get()
								return `{multiplayer.member_user_id(m) or ""}:{resolved_host_kind()}:{tostring(f.multiplayer)}:{tostring(f.driving)}`
							end,
						}),
					}),
					ui.show(function(): boolean
						return notice:get() ~= nil
					end, ui.div {
						id = "share-popover-error",
						w_full = true,
						px = "$space.2",
						py = "$space.1",
						ui.text {
							function(): string
								return notice:get() or ""
							end,
							wrap = true,
							literal = true,
							w_full = true,
							text_size = "$font.size.xs",
							color = "$zeron.tone.danger.ink",
						},
					}),
					ui.show(function(): boolean
						return share:get() ~= nil
					end, Menu.Rule {}),
					ui.show(function(): boolean
						return share:get() ~= nil
					end, Menu.Row {
						id = "share-stop-btn",
						icon = "eye-closed",
						label = locale.t("multiplayer.share.stop_sharing"),
						description = locale.t("multiplayer.share.private_desc"),
						danger = true,
						on_click = function()
							local id = chat_id:peek()
							if not id then
								return
							end
							local req_org = auth_org_peek()
							local req_chat = id
							notice:set(nil)
							multiplayer
								.unshare(id)
								:after(function()
									if not same_scope(req_org, req_chat) then
										return
									end
									popover_open:set(false)
									ds.toast.show { title = locale.s("multiplayer.share.private_done"), tone = "success", min_bottom = 120 }
								end, function(err: any)
									if not same_scope(req_org, req_chat) then
										return
									end
									notice:set(error_message(err, owner_driven_reason_peek()))
								end)
						end,
					}),
				}
			end),
		})
	end

	local horizon_chrome = ui.state("horizon_chrome_active", false)

	-- Leave room for the active tab even with updates, presence and the panel open.
	-- In Horizon, keep top-right share & notes controls icon-only so the titlebar breathes.
	local function show_labels(): boolean
		return not horizon_chrome:get() and fit.viewport:get() >= 1000
	end

	local followable_teammates = ui.computed(function(): { Follow.TeammateDevice }
		return Follow.teammates(chat_id:get())
	end)

	local function follow_popover(anchor_node: Node): Node
		return ui.popover(Menu.panel {
			id = "presence-follow-menu",
			open = follow_popover_open,
			anchor = anchor_node,
			placement = { side = "bottom", align = "end", offset = 6 },
			w = ui.raw(280, "follow teammate popover width"),
			ui.column {
				w_full = true,
				gap = "$space.2",
				p = "$space.2",
				ui.text {
					locale.t("multiplayer.follow.menu_title"),
					text_size = "$font.size.xs",
					weight = "$font.weight.semibold",
					color = "$text.secondary",
				},
				ui.show(function(): boolean
					return #followable_teammates:get() == 0
				end, ui.text {
					id = "presence-follow-empty",
					locale.t("multiplayer.follow.menu_empty"),
					text_size = "$font.size.xs",
					color = "$text.tertiary",
					wrap = true,
				}),
				ui.show(function(): boolean
					return #followable_teammates:get() > 0
				end, function(): Node
					return ui.each(followable_teammates, function(_tm: Follow.TeammateDevice, _i: number, tm_state: State<Follow.TeammateDevice>): Node
						local initial = tm_state:peek()
						local safe_dev = string.gsub(initial.device_id, "[^A-Za-z0-9_%-]", "_")
						local btn_id = if initial.device_id ~= ""
							then `presence-follow-btn-{initial.user_id}-{safe_dev}`
							else `presence-follow-btn-{initial.user_id}`
						local function is_active(): boolean
							local cur = tm_state:get()
							return Follow.is_following_target(chat_id:get(), cur.user_id, cur.device_id)
						end
						local function is_active_peek(): boolean
							local cur = tm_state:peek()
							local f = Follow.following:peek()
							return f ~= nil
								and f.chat_id == chat_id:peek()
								and f.user_id == cur.user_id
								and f.device_id == (cur.device_id or "")
						end
						return ui.row {
							id = `presence-follow-row-{initial.user_id}-{safe_dev}`,
							w_full = true,
							items = "center",
							gap = "$space.2",
							px = "$space.1",
							py = "$space.1",
							rounded = "$radius.md",
							bg = function(): string
								return if is_active() then "$zeron.tone.accent.wash" else "#00000000"
							end,
							ds.Avatar {
								seed = initial.user_id,
								size = 20,
								src = initial.avatar_url,
								label = initial.name,
							},
							ui.column {
								grow = 1,
								min_w = 0,
								ds.FadeText {
									function(): string
										return tm_state:get().name
									end,
									literal = true,
									text_size = "$font.size.sm",
									weight = "$font.weight.medium",
									color = "$text.primary",
								},
								ui.show(function(): boolean
									local cur = tm_state:get()
									return cur.multi_device and cur.device_id ~= ""
								end, function(): Node
									return ui.text {
										function(): string
											return locale.s("multiplayer.follow.device_label", { device = tm_state:get().device_id })
										end,
										literal = true,
										text_size = "$font.size.xs",
										color = "$text.tertiary",
										truncate = true,
									}
								end),
							},
							ds.Button {
								id = btn_id,
								size = "xs",
								tone = function(): any
									return if is_active() then "secondary" else "primary"
								end :: any,
								on_click = function()
									if is_active_peek() then
										Follow.stop("menu")
									else
										Follow.follow(chat_id:peek(), tm_state:peek())
									end
									follow_popover_open:set(false)
								end,
								function(): string
									return if is_active() then locale.s("multiplayer.follow.stop") else locale.s("multiplayer.follow.button")
								end,
							},
						}
					end, {
						key = function(tm: Follow.TeammateDevice): string
							return `{tm.user_id}:{tm.device_id}:{tm.avatar_url or ""}`
						end,
						w_full = true,
						gap = "$space.1",
					})
				end),
			},
		})
	end

	local function promote_to_team(target_org_id: string, target_org_name: string)
		local id = chat_id:peek()
		if not id or id == "" or promote_busy:peek() then
			return
		end
		local sess = chat_store.session:peek()
		local is_working = sess ~= nil and sess.id == id and (sess :: any).working == true
		promote_busy:set(true)
		promote_error:set(nil)
		api.promote_local_chat(id, target_org_id, is_working):after(function(promoted: any)
			promote_busy:set(false)
			popover_open:set(false)
			local next_chat_id = if type(promoted) == "table" and type(promoted.chatId) == "string" then promoted.chatId else id
			local was_forked = type(promoted) == "table" and promoted.forked == true
			require("@ds/toast").show {
				title = ui.t(
					if was_forked then "multiplayer.share.promote_forked_success" else "multiplayer.share.promote_success",
					{ org = target_org_name }
				):get(),
				tone = "success",
			}
			settings_store.load_org(true)
			settings_store.load_policies(target_org_id)
			if route.open_session then
				route.open_session(next_chat_id)
			end
		end, function(err: any)
			promote_busy:set(false)
			local msg = if type(err) == "table" and type(err.message) == "string" then err.message else tostring(err or "failed")
			promote_error:set(msg)
		end)
	end

	local function create_team_and_promote()
		local name = string.match(promote_team_name:peek(), "^%s*(.-)%s*$") or ""
		if name == "" or promote_busy:peek() then
			return
		end
		local secret = string.match(promote_team_secret:peek(), "^%s*(.-)%s*$") or ""
		local opts: { edge_url: string?, server_secret: string? }? = nil
		if secret ~= "" then
			opts = { server_secret = secret }
		end
		promote_busy:set(true)
		promote_error:set(nil)
		api.create_org(name, opts):after(function(created: any)
			promote_busy:set(false)
			local new_id = if type(created) == "table" then created.organization_id else nil
			if type(new_id) == "string" and new_id ~= "" then
				promote_team_name:set("")
				promote_team_secret:set("")
				promote_to_team(new_id, name)
			else
				promote_error:set(settings_store.says("failed"))
			end
		end, function(err: any)
			promote_busy:set(false)
			local msg = if type(err) == "table" and type(err.message) == "string" then err.message else tostring(err or "failed")
			promote_error:set(settings_store.says(msg))
		end)
	end

	local function local_promote_popover(anchor_node: Node): Node
		return ui.menu(Menu.panel {
			open = popover_open,
			anchor = anchor_node,
			placement = { side = "bottom", align = "end", offset = 6 },
			w = POPOVER_W,
			ui.column {
				w_full = true,
				p = "$space.3",
				gap = "$space.3",
				ui.column {
					w_full = true,
					gap = "$space.1",
					ui.text {
						locale.t("multiplayer.share.promote_title"),
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.text {
						locale.t("multiplayer.share.promote_desc"),
						text_size = "$font.size.xs",
						color = "$text.secondary",
						wrap = true,
					},
				},
				ui.show(function(): boolean
					local id = chat_id:get()
					local sess = chat_store.session:get()
					return id ~= nil and sess ~= nil and sess.id == id and (sess :: any).working == true
				end, ds.Callout {
					tone = "info",
					body = ui.t("multiplayer.share.promote_active_note") :: any,
				}),
				ui.show(function(): boolean
					return #settings_store.orgs:get() > 0
				end, Menu.Group {
					heading = locale.s("multiplayer.share.promote_choose_team"),
					ui.each(settings_store.orgs, function(_o: settings_store.Org, _i: number, o: State<settings_store.Org>): Node
						return Menu.Row {
							icon = "users-group-rounded",
							label = function()
								return o:get().name
							end,
							disabled = function()
								return promote_busy:get()
							end,
							on_click = function()
								local cur = o:peek()
								promote_to_team(cur.organization_id, cur.name)
							end,
						}
					end, {
						key = function(o: settings_store.Org): string
							return o.organization_id
						end,
					}),
				}),
				ui.column {
					w_full = true,
					gap = "$space.2",
					ui.text {
						locale.t("multiplayer.share.promote_or_create"),
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
					ui.row {
						w_full = true,
						gap = "$space.2",
						items = "center",
						ds.TextField {
							value = promote_team_name,
							placeholder = ui.t("multiplayer.share.promote_create_placeholder"),
							grow = 1,
						},
						ds.Button {
							ui.t("multiplayer.share.promote_create_button"),
							size = "sm",
							tone = "secondary",
							disabled = function(): boolean
								local n = string.match(promote_team_name:get(), "^%s*(.-)%s*$") or ""
								return promote_busy:get() or n == ""
							end,
							on_click = create_team_and_promote,
						},
					},
					ds.TextField {
						value = promote_team_secret,
						label = ui.t("shell.org_switcher.server_secret_label"),
						placeholder = ui.t("shell.org_switcher.server_secret_placeholder"),
						password = true,
						w_full = true,
					},
				},
				ui.show(function(): boolean
					return promote_error:get() ~= nil
				end, ui.text {
					function(): string
						return promote_error:get() or ""
					end,
					text_size = "$font.size.xs",
					color = "$zeron.tone.danger.ink",
					wrap = true,
				}),
			},
		})
	end

	return ui.row {
		id = "titlebar-share-controls",
		items = "center",
		gap = "$space.1",
		ui.show(function(): boolean
			return not is_personal_local:get() and #presence_people:get() > 0
		end, function(): Node
			local avatar_trigger = ui.button {
				id = "presence-follow-trigger",
				label = locale.s("multiplayer.presence.stack_label"),
				cursor = "pointer",
				bg = "#00000000",
				border = 0,
				p = 0,
				rounded = "$radius.full",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				on_click = function()
					follow_popover_open:set(not follow_popover_open:peek())
				end,
				ui.presence(function(): string?
					local keys = {}
					for _, p in presence_people:get() do
						table.insert(keys, `{p.id}:{p.name}:{p.src or ""}`)
					end
					return if #keys > 0 then table.concat(keys, "|") else nil
				end, function(): Node
					return ds.AvatarStack {
						people = presence_people:peek(),
						size = 20,
						max = 4,
						label = locale.s("multiplayer.presence.stack_label"),
					}
				end),
			}
			return ui.row {
				id = "presence-stack",
				items = "center",
				gap = "$space.1",
				mr = "$space.1",
				follow_popover(avatar_trigger),
				ui.show(function(): boolean
					return active_status_text:get() ~= ""
				end, ui.row {
					items = "center",
					gap = "$space.1",
					tooltip = Tooltip { function(): string
						return active_status_text:get()
					end },
					ds.Dot { tone = "success", pulse = true, size = 6 },
					ui.show(show_labels, ds.FadeText {
						function(): string
							return active_status_text:get()
						end,
						max_w = 180,
						text_size = "$font.size.xs",
						color = "$text.secondary",
					}),
				}),
			}
		end),
		ui.show(function(): boolean
			local id = chat_id:get()
			if not id or id == "" then
				return false
			end
			local s = share:get()
			return s ~= nil
				and s.frozen ~= true
				and s.archived ~= true
				and (s.role == "owner" or s.role == "driver")
				and multiplayer.is_open_door_mine(id)
		end, function(): Node
			return ds.Button {
				id = "share-open-door-btn",
				label = locale.t("multiplayer.open_door.button"),
				tooltip = locale.s("multiplayer.open_door.tooltip"),
				tooltip_side = "bottom",
				size = "xs",
				tone = "secondary",
				on_click = function()
					local id = chat_id:peek()
					if id and id ~= "" then
						multiplayer.set_open_door(id, false)
					end
				end,
				ui.row {
					items = "center",
					gap = "$space.1",
					ds.Dot {
						tone = "success",
						pulse = true,
						size = 6,
					},
					ui.show(show_labels, ui.text {
						locale.t("multiplayer.open_door.button"),
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
						color = "$zeron.tone.success.ink",
					}),
				},
			}
		end),
		ui.show(function(): boolean
			return not is_personal_local:get()
		end, ds.Button {
			id = "share-team-notes-btn",
			label = locale.t("multiplayer.notes.button"),
			tooltip = locale.s("multiplayer.notes.button"),
			tooltip_side = "bottom",
			size = "xs",
			tone = "ghost",
			on_click = open_notes_panel,
			ui.row {
				items = "center",
				gap = "$space.1",
				ds.Icon { name = "chat-round-line", size = 14 },
				ui.show(show_labels, ui.text {
					locale.t("multiplayer.notes.button"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
				}),
				ui.show(function(): boolean
					return #notes_list:get() > 0
				end, ds.Count {
					n = function(): number
						return #notes_list:get()
					end,
					tone = "accent",
				}),
			},
		}),
		ui.show(function(): boolean
			local id = chat_id:get()
			if not id or id == "" then
				return false
			end
			return share:get() ~= nil and #multiplayer.proposals_for(id) > 0
		end, ds.Button {
			id = "share-proposals-btn",
			label = locale.t("multiplayer.proposals.button"),
			tooltip = locale.s("multiplayer.proposals.button"),
			tooltip_side = "bottom",
			size = "xs",
			tone = "ghost",
			on_click = function()
				local id = chat_id:peek()
				if id and id ~= "" then
					open_proposals_panel(id)
				end
			end,
			ui.row {
				items = "center",
				gap = "$space.1",
				ds.Icon { name = "git-branch", size = 14 },
				ui.show(show_labels, ui.text {
					locale.t("multiplayer.proposals.button"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
				}),
				ui.show(function(): boolean
					return multiplayer.open_proposals_count(chat_id:get()) > 0
				end, ui.div {
					id = "share-proposals-badge",
					ds.Count {
						n = function(): number
							return multiplayer.open_proposals_count(chat_id:get())
						end,
						tone = "accent",
					},
				}),
			},
		}),
		ui.show(function(): boolean
			local id = chat_id:get()
			if not id or id == "" or share:get() ~= nil then
				return false
			end
			local sess = chat_store.session:get()
			return sess ~= nil and sess.id == id and has_fork_origin(sess)
		end, ds.Button {
			id = "fork-propose-btn",
			label = locale.t("multiplayer.propose.button"),
			tooltip = locale.s("multiplayer.propose.button_tooltip"),
			tooltip_side = "bottom",
			size = "xs",
			tone = "secondary",
			on_click = function()
				local id = chat_id:peek()
				if id and id ~= "" then
					open_propose_modal(id)
				end
			end,
			ui.row {
				items = "center",
				gap = "$space.1",
				ds.Icon { name = "git-branch", size = 14 },
				ui.text {
					locale.t("multiplayer.propose.button"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
				},
			},
		}),
		ui.show(function(): boolean
			local id = chat_id:get()
			if not id or id == "" then
				return false
			end
			return share:get() ~= nil and CatchUp.unseen_count(id) > 0
		end, ds.Button {
			id = "share-catch-up-btn",
			label = locale.t("multiplayer.catch_up.button"),
			tooltip = locale.s("multiplayer.catch_up.button"),
			tooltip_side = "bottom",
			size = "xs",
			tone = "ghost",
			on_click = function()
				local id = chat_id:peek()
				if id and id ~= "" then
					CatchUp.open(id)
				end
			end,
			ui.row {
				items = "center",
				gap = "$space.1",
				ds.Icon { name = "clock-circle", size = 14 },
				ui.show(show_labels, ui.text {
					locale.t("multiplayer.catch_up.button"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
				}),
				ui.show(function(): boolean
					return CatchUp.unseen_count(chat_id:get()) > 0
				end, ui.div {
					id = "share-catch-up-badge",
					ds.Count {
						n = function(): number
							return CatchUp.unseen_count(chat_id:get())
						end,
						tone = "accent",
					},
				}),
			},
		}),
		ui.show(function(): boolean
			local id = chat_id:get()
			if not id or id == "" then
				return false
			end
			return ControlGrants.can_request_control(id) and multiplayer.active_control_grant_for(id) == nil
		end, ds.Button {
			id = "share-request-control-btn",
			label = locale.t("multiplayer.control.request_button"),
			tooltip = locale.s("multiplayer.control.request_tooltip"),
			tooltip_side = "bottom",
			size = "xs",
			tone = "secondary",
			on_click = function()
				local id = chat_id:peek()
				if id and id ~= "" then
					ControlGrants.open_request_modal(id)
				end
			end,
			ui.row {
				items = "center",
				gap = "$space.1",
				ds.Icon { name = "shield-check", size = 14 },
				ui.show(show_labels, ui.text {
					locale.t("multiplayer.control.request_button"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
				}),
			},
		}),
		ui.show(function(): boolean
			return can_manage:get() or share:get() ~= nil
		end, function(): Node
			local trigger = ds.Button {
				id = "share-popover-trigger",
				label = locale.t("multiplayer.share.button"),
				tooltip = locale.s("multiplayer.share.button"),
				tooltip_side = "bottom",
				size = "xs",
				tone = "ghost",
				on_click = function()
					local next_open = not popover_open:peek()
					popover_open:set(next_open)
					if next_open then
						if is_personal_local:peek() then
							promote_error:set(nil)
							settings_store.load_orgs()
						elseif can_manage:peek() then
							ensure_org_data()
						end
					end
				end,
				ui.row {
					items = "center",
					gap = "$space.1",
					ui.show(function(): boolean
						local active_share = share:get()
						if active_share ~= nil then
							return multiplayer.has_audience(active_share)
						end
						local id = chat_id:get()
						local sess = chat_store.session:get()
						return id ~= nil and sess ~= nil and sess.id == id and sess.shared == true
					end, ui.div {
						w = 5,
						h = 5,
						shrink = 0,
						rounded = "$radius.full",
						bg = function(): string
							local active_share = share:get()
							return if active_share and active_share.frozen then "$zeron.tone.warning.ink" else "$zeron.tone.success.ink"
						end,
					}),
					ds.Icon { name = "users-group-rounded", size = 14 },
					ui.show(show_labels, ui.text {
						locale.t("multiplayer.share.button"),
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
					}),
				},
			}
			return if is_personal_local:get() then local_promote_popover(trigger) else share_popover(trigger)
		end),
		ui.show(function(): boolean
			return not horizon_chrome:get()
		end, ui.div {
			w = 1,
			h = 14,
			shrink = 0,
			mx = "$space.1",
			bg = "$border.subtle",
			aria_hidden = true,
		}),
	}
end

return M
