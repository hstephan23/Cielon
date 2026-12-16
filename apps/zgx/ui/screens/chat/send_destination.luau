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
	running: boolean,
	running_mode: string?,
	can_steer: boolean?,
	disabled: boolean?,
	asking: boolean?,
	editing: boolean?,
	local_command: boolean?,
	access_plan: MentionAccess.Plan?,
	is_unsent: boolean?,
}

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
	local is_read_only = opts.disabled == true
		or (id ~= nil and multiplayer.is_read_only(id))
		or (same_session and (session.role == "viewer" or session.frozen == true))
	if is_read_only or opts.asking == true or opts.editing == true or opts.local_command == true then
		return nil
	end

	local shares_ready = multiplayer.state:get() == "ready" and multiplayer.org_id:get() ~= nil
	local is_shared = (share ~= nil and multiplayer.has_audience(share))
		or (not shares_ready and same_session and session.shared == true)
	local mention_info = Completions.analyze_mentions(opts.text or "", opts.atoms or {})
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

	if opts.running and opts.is_unsent ~= true then
		local mode = opts.running_mode or "queue"
		if mode == "steer" then
			return {
				kind = "agent_steer",
				icon = "magic-stick",
				badge = locale.s("multiplayer.destination.agent_steer_badge"),
				detail = locale.s(if opts.can_steer == false
					then "multiplayer.destination.agent_steer_interrupt_detail"
					else "multiplayer.destination.agent_steer_detail"),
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

function M.is_human_only(text: string, atoms: { any }?): boolean
	local _signed_in = auth.signed_in:get()
	local _members = settings_store.members:get()
	local _me = auth.user:get()
	if text == "" and (atoms == nil or #atoms == 0) then
		return false
	end
	return Completions.analyze_mentions(text, atoms).human_only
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
