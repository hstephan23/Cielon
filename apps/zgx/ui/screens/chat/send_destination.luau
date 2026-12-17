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
local settings_store = require("@app/screens/settings/store")
local Completions = require("@app/screens/chat/completions")
local MentionAccess = require("@app/screens/chat/mention_access")
local Quote = require("@ds/quote")
local locale = require("@ds/locale")
local Icon = require("@ds/icon")

local M = {}

export type Tone = "neutral" | "info" | "warning"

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
	quotes: { [string]: string }?
): { human_only: boolean, mentions: { string }, mentions_zeron: boolean }
	local own_text = Quote.strip(text or "", Quote.kept(text or "", quotes or {}))
	return Completions.analyze_mentions(own_text, atoms or {})
end

function M.resolve(opts: ResolveOpts): Destination?
	-- Track reactive auth & member state so @handle resolution updates live when
	-- org members finish loading or the active org changes.
	local _signed_in = auth.signed_in:get()
	local _members = settings_store.members:get()
	local _me = auth.user:get()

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
	local mention_info = M.classify_mentions(opts.text or "", opts.atoms or {}, opts.quotes)
	local plan = opts.access_plan
	if not is_shared and not mention_info.human_only and plan == nil then
		return nil
	end

	local hint = if plan then MentionAccess.hint(plan) else nil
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

function M.is_human_only(text: string, atoms: { any }?, quotes: { [string]: string }?): boolean
	local _signed_in = auth.signed_in:get()
	local _members = settings_store.members:get()
	local _me = auth.user:get()
	if text == "" and (atoms == nil or #atoms == 0) then
		return false
	end
	return M.classify_mentions(text, atoms, quotes).human_only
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
