--!strict
-- Computes the pre-send destination shown before Send on shared threads (and
-- whenever a teammate is mentioned), reflecting actual engine dispatch behavior:
--   - Team Notes stay out of agent context.
--   - Inline @person discussion does not run an agent turn and may be included
--     as context on the next agent prompt.
--   - Agent prompts run, queue, steer, or wait according to the running-agent
--     setting.

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local navigator = require("@account/navigator")
local sessions = require("@account/sessions")
local settings_store = require("@app/screens/settings/store")
local Completions = require("@app/screens/chat/completions")
local FleetLinks = require("@app/screens/chat/fleet_links")
local MentionAccess = require("@app/screens/chat/mention_access")
local store = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")
local Quote = require("@ds/quote")
local locale = require("@ds/locale")
local Icon = require("@ds/icon")
local toast = require("@ds/toast")

local M = {}

export type Tone = "neutral" | "info" | "warning"
export type FleetRouteMode = "route_navigator" | "dispatch_role" | "navigator_prompt"

export type Destination = {
	kind: string,
	icon: Icon.Name,
	badge: string,
	detail: string,
	hint: string?,
	tone: Tone?,
}

export type ResolveOpts = {
	chat_id: string?,
	session: any,
	text: string,
	atoms: { any }?,
	quotes: { [string]: string }?,
	running: boolean,
	running_mode: string?,
	can_steer: boolean?,
	reconfigures: boolean?,
	disabled: boolean?,
	asking: boolean?,
	editing: boolean?,
	local_command: boolean?,
	access_plan: MentionAccess.Plan?,
	is_unsent: boolean?,
}

local function equal_options(a: any, b: any): boolean
	if a == b then
		return true
	end
	local a_empty = a == nil or (type(a) == "table" and next(a) == nil)
	local b_empty = b == nil or (type(b) == "table" and next(b) == nil)
	if a_empty and b_empty then
		return true
	end
	if type(a) ~= "table" or type(b) ~= "table" then
		return false
	end
	for k, v in a do
		if b[k] ~= v then
			return false
		end
	end
	for k, v in b do
		if a[k] ~= v then
			return false
		end
	end
	return true
end

function M.reconfigures(
	session: any,
	picked: { model: string?, effort: string?, fast: boolean?, options: { [string]: any }? }?,
	pick_override: any?
): boolean
	if type(pick_override) == "table" then
		if
			pick_override.harness ~= nil
			or pick_override.model ~= nil
			or pick_override.effort ~= nil
			or pick_override.fast ~= nil
			or (pick_override.options ~= nil and next(pick_override.options) ~= nil)
		then
			return true
		end
	end
	if not session or not picked then
		return false
	end
	if picked.model ~= nil and session.model ~= nil and picked.model ~= session.model then
		return true
	end
	if picked.effort ~= nil and session.effort ~= nil and picked.effort ~= session.effort then
		return true
	end
	if picked.fast ~= nil and session.fast ~= nil and picked.fast ~= session.fast then
		return true
	end
	if not equal_options(picked.options, session.options) then
		return true
	end
	return false
end

-- Classify routing directives strictly from the user's own draft text (with kept
-- quote placeholders removed) and live mention atoms. Never parse expanded quote
-- bodies or attachment/quote-chip text as person/agent directives.
function M.classify_mentions(
	text: string,
	atoms: { any }?,
	quotes: { [string]: string }?,
	session: any?,
	chat_id: string?,
	reactive: boolean?
): Completions.MentionAnalysis
	local own_text = Quote.strip(text or "", Quote.kept(text or "", quotes or {}))
	return Completions.analyze_mentions(own_text, atoms or {}, {
		session = session,
		chat_id = chat_id,
		reactive = reactive,
	})
end

function M.fleet_route_mode(
	mention_info: Completions.MentionAnalysis,
	session: any?,
	chat_id: string?,
	is_unsent_home: boolean?,
	reactive: boolean?
): (FleetRouteMode?, string?, string?)
	local parent_nav_id, parent_nav_title = Completions.parent_navigator(chat_id, session, reactive)
	local has_roles = #mention_info.role_mentions > 0
	if parent_nav_id ~= nil and (mention_info.mentions_navigator or has_roles) then
		return "route_navigator", parent_nav_id, parent_nav_title
	end
	local nav_new = if reactive then navigator.new_kind:get() == "navigator" else navigator.new_kind:peek() == "navigator"
	local is_navigator = (type(session) == "table" and session.kind == "navigator")
		or (is_unsent_home == true and nav_new)
	if is_navigator and has_roles then
		return "navigator_prompt", nil, nil
	end
	if has_roles then
		return "dispatch_role", nil, nil
	end
	return nil, parent_nav_id, parent_nav_title
end

function M.canonicalize_fleet_text(
	text: string,
	mention_info: Completions.MentionAnalysis,
	session: any?,
	chat_id: string?
): string
	local role_set: { [string]: boolean } = {}
	for _, slug in mention_info.role_mentions do
		role_set[string.lower(slug)] = true
	end
	local parent_nav_id = mention_info.navigator_chat_id
	if not parent_nav_id then
		parent_nav_id = Completions.parent_navigator(chat_id, session, false)
	end
	return FleetLinks.canonicalize(text, role_set, parent_nav_id)
end

local function format_role_badge(roles: { string }): string
	if #roles <= 1 then
		return `@{roles[1] or ""}`
	end
	return `@{roles[1]} +{#roles - 1}`
end

local function format_role_list(roles: { string }): string
	local out: { string } = {}
	for _, slug in roles do
		table.insert(out, `@{slug}`)
	end
	return table.concat(out, ", ")
end

export type FleetSendOpts = {
	mode: FleetRouteMode,
	chat_id: string,
	text: string,
	attachments: { any }?,
	appshots: { any }?,
	mention_info: Completions.MentionAnalysis,
	parent_nav_id: string?,
	parent_nav_title: string?,
	open_child: ((child_id: string, title: string) -> ())?,
	on_success: (() -> ())?,
	on_error: ((err: any) -> ())?,
}

function M.send_fleet(opts: FleetSendOpts)
	if opts.mode == "route_navigator" then
		store.route_to_navigator({
			from_chat_id = opts.chat_id,
			text = opts.text,
			attachments = opts.attachments,
			appshots = opts.appshots,
			role_mentions = opts.mention_info.role_mentions,
			record_in_subagent = true,
		}):after(function(res: any)
			if opts.on_success then
				opts.on_success()
			end
			local nav_id = if type(res) == "table" and type(res.navigator_chat_id) == "string" and res.navigator_chat_id ~= ""
				then res.navigator_chat_id
				else opts.parent_nav_id
			local nav_title = if type(res) == "table" and type(res.navigator_title) == "string" and res.navigator_title ~= ""
				then res.navigator_title
				else opts.parent_nav_title
			local title = if type(nav_title) == "string" and nav_title ~= ""
				then locale.s("chat.fleet.toast_sent_to_named", { title = nav_title })
				else locale.s("chat.fleet.toast_sent_to_navigator")
			toast.show {
				title = title,
				tone = "success",
				min_bottom = 120,
				action = if type(nav_id) == "string" and nav_id ~= ""
					then {
						label = locale.s("chat.fleet.toast_open_navigator"),
						run = function()
							route.open_session(nav_id)
						end,
					}
					else nil,
			}
		end, function(err: any)
			if opts.on_error then
				opts.on_error(err)
			end
		end)
		return
	end

	local succeeded = false
	local failed_once = false
	for _, role in opts.mention_info.role_mentions do
		store.dispatch_fleet_role({
			parent_chat_id = opts.chat_id,
			role = role,
			prompt = opts.text,
			attachments = opts.attachments,
			appshots = opts.appshots,
		}):after(function(res: any)
			if not succeeded then
				succeeded = true
				if opts.on_success then
					opts.on_success()
				end
			end
			local child_id = if type(res) == "table" and type(res.child_chat_id) == "string" and res.child_chat_id ~= ""
				then res.child_chat_id
				else nil
			local child_title = if type(res) == "table" and type(res.title) == "string" and res.title ~= ""
				then res.title
				else `@{role}`
			local detail_parts: { string } = {}
			if type(res) == "table" and type(res.harness) == "string" and res.harness ~= "" then
				table.insert(detail_parts, navigator.harness_label(res.harness))
			end
			if type(res) == "table" and type(res.model) == "string" and res.model ~= "" then
				table.insert(detail_parts, res.model)
			end
			toast.show {
				title = locale.s("chat.fleet.toast_dispatched_role", { role = `@{role}` }),
				body = if #detail_parts > 0 then table.concat(detail_parts, " · ") else nil,
				tone = "success",
				min_bottom = 120,
				action = if child_id
					then {
						label = locale.s("chat.fleet.toast_open_specialist"),
						run = function()
							if opts.open_child then
								opts.open_child(child_id, child_title)
							else
								route.open_session(child_id)
							end
						end,
					}
					else nil,
			}
		end, function(err: any)
			if not failed_once then
				failed_once = true
				if opts.on_error then
					opts.on_error(err)
				end
			end
		end)
	end
end

function M.resolve(opts: ResolveOpts): Destination?
	-- Track reactive auth, member, navigator preset, and session tree state so
	-- @handle and Fleet routing destinations update live.
	local _signed_in = auth.signed_in:get()
	local _members = settings_store.members:get()
	local _me = auth.user:get()
	local _presets = navigator.presets:get()
	local _nav_settings = navigator.settings:get()
	local _new_kind = navigator.new_kind:get()
	local _new_crew = navigator.new_crew:get()
	local _sessions = sessions.now:get()

	local id = opts.chat_id
	local session = opts.session
	local share = multiplayer.share_for(id)
	local same_session = session ~= nil and id ~= nil and session.id == id
	local active_grant = if id ~= nil and share ~= nil and share.role == "viewer"
		then multiplayer.active_control_grant_for(id)
		else nil
	local is_read_only = opts.disabled == true
		or (id ~= nil and multiplayer.is_composer_blocked(id, session))
	if is_read_only or opts.asking == true or opts.editing == true or opts.local_command == true then
		return nil
	end

	local shares_ready = multiplayer.state:get() == "ready" and multiplayer.org_id:get() ~= nil
	local is_shared = (share ~= nil and multiplayer.has_audience(share))
		or (not shares_ready and same_session and session.shared == true)
	local mention_info = M.classify_mentions(opts.text or "", opts.atoms or {}, opts.quotes, session, id, true)
	local fleet_mode, parent_nav_id, parent_nav_title = M.fleet_route_mode(
		mention_info,
		session,
		id,
		id == nil or opts.is_unsent == true,
		true
	)
	local plan = opts.access_plan
	if not is_shared and not mention_info.human_only and fleet_mode == nil and plan == nil then
		return nil
	end

	local hint = if plan then MentionAccess.hint(plan) else nil
	if fleet_mode == "route_navigator" then
		local nav_name = if type(parent_nav_title) == "string" and parent_nav_title ~= ""
			then parent_nav_title
			else locale.s("chat.fleet.parent_navigator")
		if #mention_info.role_mentions > 0 then
			local role_badge = format_role_badge(mention_info.role_mentions)
			local role_list = format_role_list(mention_info.role_mentions)
			return {
				kind = "fleet_navigator_role",
				icon = FleetLinks.NAVIGATOR_ICON,
				badge = locale.s("chat.fleet.dest_navigator_role_badge", { role = role_badge }),
				detail = locale.s("chat.fleet.dest_navigator_role_detail", { navigator = nav_name, role = role_list }),
				hint = hint,
				tone = "info",
			}
		end
		return {
			kind = "fleet_navigator",
			icon = FleetLinks.NAVIGATOR_ICON,
			badge = locale.s("chat.fleet.dest_navigator_badge"),
			detail = locale.s("chat.fleet.dest_navigator_detail", { navigator = nav_name }),
			hint = hint,
			tone = "info",
		}
	elseif fleet_mode == "navigator_prompt" then
		local role_badge = format_role_badge(mention_info.role_mentions)
		local role_list = format_role_list(mention_info.role_mentions)
		return {
			kind = "fleet_role_navigator",
			icon = FleetLinks.role_icon(mention_info.role_mentions[1]),
			badge = role_badge,
			detail = locale.s("chat.fleet.dest_role_navigator_detail", { role = role_list }),
			hint = hint,
			tone = "info",
		}
	elseif fleet_mode == "dispatch_role" then
		local role_badge = format_role_badge(mention_info.role_mentions)
		local role_list = format_role_list(mention_info.role_mentions)
		local role_sess = Completions.role_session_of(id, session, true)
		local spec = navigator.role_by_slug(mention_info.role_mentions[1], role_sess)
		local target_label = navigator.role_target_label(spec)
		local detail = if target_label and #mention_info.role_mentions == 1
			then locale.s("chat.fleet.dest_role_spawn_target_detail", { role = role_list, target = target_label })
			else locale.s("chat.fleet.dest_role_spawn_detail", { role = role_list })
		return {
			kind = "fleet_role_spawn",
			icon = FleetLinks.role_icon(mention_info.role_mentions[1]),
			badge = role_badge,
			detail = detail,
			hint = hint,
			tone = "info",
		}
	end

	if mention_info.human_only then
		return {
			kind = "discussion",
			icon = "chat-round-line",
			badge = locale.s("multiplayer.destination.discussion_badge"),
			detail = locale.s("multiplayer.destination.discussion_detail"),
			hint = hint,
			tone = "info",
		}
	end

	if active_grant ~= nil then
		local scope = active_grant.scope
		local badge_key = if scope == "one_turn"
			then "multiplayer.control.dest_one_turn_badge"
			elseif scope == "fifteen_minutes" then "multiplayer.control.dest_15m_badge"
			else "multiplayer.control.dest_session_badge"
		local detail_key = if scope == "one_turn"
			then "multiplayer.control.dest_one_turn_detail"
			elseif scope == "fifteen_minutes" then "multiplayer.control.dest_15m_detail"
			else "multiplayer.control.dest_session_detail"
		return {
			kind = "agent_control_grant",
			icon = "shield-check",
			badge = locale.s(badge_key),
			detail = locale.s(detail_key),
			hint = hint,
			tone = "info",
		}
	end

	if opts.running and opts.is_unsent ~= true then
		local mode = opts.running_mode or "queue"
		if mode == "steer" then
			local steers_now = opts.can_steer ~= false and opts.reconfigures ~= true
			return {
				kind = "agent_steer",
				icon = "magic-stick",
				badge = locale.s("multiplayer.destination.agent_steer_badge"),
				detail = locale.s(if steers_now
					then "multiplayer.destination.agent_steer_detail"
					else "multiplayer.destination.agent_steer_interrupt_detail"),
				hint = hint,
				tone = "neutral",
			}
		elseif mode == "wait" then
			return {
				kind = "agent_wait",
				icon = "clock-circle",
				badge = locale.s("multiplayer.destination.agent_wait_badge"),
				detail = locale.s("multiplayer.destination.agent_wait_detail"),
				hint = hint,
				tone = "warning",
			}
		else
			return {
				kind = "agent_queue",
				icon = "list",
				badge = locale.s("multiplayer.destination.agent_queue_badge"),
				detail = locale.s("multiplayer.destination.agent_queue_detail"),
				hint = hint,
				tone = "neutral",
			}
		end
	end

	return {
		kind = "agent_run",
		icon = "magic-stick",
		badge = locale.s("multiplayer.destination.agent_badge"),
		detail = locale.s("multiplayer.destination.agent_run_detail"),
		hint = hint,
		tone = "neutral",
	}
end

function M.is_human_only(text: string, atoms: { any }?, quotes: { [string]: string }?, session: any?, chat_id: string?): boolean
	local _signed_in = auth.signed_in:get()
	local _members = settings_store.members:get()
	local _me = auth.user:get()
	local _presets = navigator.presets:get()
	local _nav_settings = navigator.settings:get()
	if text == "" and (atoms == nil or #atoms == 0) then
		return false
	end
	return M.classify_mentions(text, atoms, quotes, session, chat_id, true).human_only
end

function M.bypasses_running_wait(text: string, atoms: { any }?, quotes: { [string]: string }?, session: any?, chat_id: string?): boolean
	local _signed_in = auth.signed_in:get()
	local _members = settings_store.members:get()
	local _me = auth.user:get()
	local _presets = navigator.presets:get()
	local _nav_settings = navigator.settings:get()
	local _sessions = sessions.now:get()
	if text == "" and (atoms == nil or #atoms == 0) then
		return false
	end
	local info = M.classify_mentions(text, atoms, quotes, session, chat_id, true)
	if info.human_only then
		return true
	end
	local fleet_mode = M.fleet_route_mode(info, session, chat_id, false, true)
	return fleet_mode == "route_navigator" or fleet_mode == "dispatch_role"
end

function M.team_note(inline: boolean, access_plan: MentionAccess.Plan?): Destination
	return {
		kind = "team_note",
		icon = "eye-closed",
		badge = locale.s("multiplayer.destination.team_note_badge"),
		detail = locale.s(if inline
			then "multiplayer.destination.team_note_inline_detail"
			else "multiplayer.destination.team_note_detail"),
		hint = if access_plan then MentionAccess.hint(access_plan) else nil,
		tone = "neutral",
	}
end

return M
