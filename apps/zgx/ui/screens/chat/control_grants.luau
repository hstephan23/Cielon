--!strict
-- Consented Request Control UI:
--   - Viewers request temporary control (1 turn, 15 minutes, or this session)
--     with explicit fail-closed messaging when a host is unsupported, frozen, or
--     disallowed by org policy.
--   - Owners approve (with mandatory local-host confirmation on local shares),
--     decline, or immediately revoke active temporary grants.
--   - Clear banners distinguish all five states: pending, approved, declined,
--     revoked, and expired (with specific expire reasons).

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings_store = require("@app/screens/settings/store")
local streamer = require("@app/screens/shell/streamer")
local ds = require("@ds")
local locale = require("@ds/locale")

local M = {}

local modal_used = ui.shared("chat.control_modal_used", false)
local open = ui.state("chat_control_modal_open", false)
local target_chat_id = ui.state("chat_control_modal_chat_id", "")
local selected_scope = ui.state("chat_control_modal_scope", "one_turn" :: multiplayer.ControlGrantScope)
local reason_draft = ui.state("chat_control_modal_reason", "")
local busy_state = ui.state("chat_control_modal_busy", false)
local modal_error = ui.state("chat_control_modal_error", nil :: string?)

-- Per-grant local-host confirmation toggles (keyed by identity|chat_id|grant_id).
local local_confirmed = ui.state("chat_control_local_confirmed", {} :: { [string]: boolean })
-- Per-grant owner/viewer banner action busy & error state.
local action_busy = ui.state("chat_control_action_busy", {} :: { [string]: boolean })
local banner_error = ui.state("chat_control_banner_error", {} :: { [string]: string })
-- Dismissed terminal viewer status banners keyed by identity|chat_id -> "grant_id:watermark".
local dismissed_viewer = ui.state("chat_control_viewer_dismissed", {} :: { [string]: string })

local open_org: string? = nil
local open_user_id: string? = nil
local open_signed_in = false
local request_seq = 0
local draft_client_req_id = ""
local draft_payload_key = ""

local MAX_REASON_CHARS = 500

local function trim(s: string?): string
	if type(s) ~= "string" then
		return ""
	end
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local function new_client_request_id(): string
	local function hex(n: number): string
		local out = {}
		for _ = 1, n do
			table.insert(out, string.format("%x", math.random(0, 15)))
		end
		return table.concat(out)
	end
	return `cg_{hex(8)}-{hex(4)}-4{hex(3)}-{string.format("%x", math.random(8, 11))}{hex(3)}-{hex(12)}`
end

local function auth_org_get(): string?
	local a: any = auth.account:get()
	return if type(a) == "table" then a.organization_id else nil
end

local function auth_org_peek(): string?
	local a: any = auth.account:peek()
	return if type(a) == "table" then a.organization_id else nil
end

local function my_user_id_get(): string?
	local a: any = auth.account:get()
	local u: any = if type(a) == "table" then a.user else nil
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function my_user_id_peek(): string?
	local a: any = auth.account:peek()
	local u: any = if type(a) == "table" then a.user else nil
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function identity_key_get(): string
	return `{auth_org_get() or ""}|{my_user_id_get() or ""}`
end

local function identity_key_peek(): string
	return `{auth_org_peek() or ""}|{my_user_id_peek() or ""}`
end

local function grant_watermark(g: multiplayer.ControlGrant): number
	return tonumber(g.rev_seq) or tonumber(g.seq) or 0
end

local function wipe_modal_state()
	request_seq += 1
	draft_client_req_id = ""
	draft_payload_key = ""
	open_org = nil
	open_user_id = nil
	open_signed_in = false
	ui.batch(function()
		open:set(false)
		modal_used:set(false)
		target_chat_id:set("")
		selected_scope:set("one_turn")
		reason_draft:set("")
		busy_state:set(false)
		modal_error:set(nil)
	end)
end

-- Strict identity isolation: close & wipe modal and local confirmation toggles on
-- sign-out, org switch, or same-org user switch.
local last_id_scope: string? = nil
ui.effect(function()
	local signed = auth.signed_in:get()
	local scope = `{tostring(signed)}|{auth_org_get() or ""}|{my_user_id_get() or ""}`
	if last_id_scope ~= nil and last_id_scope ~= scope then
		wipe_modal_state()
		local_confirmed:set({})
		action_busy:set({})
		banner_error:set({})
	end
	last_id_scope = scope
end)

function M.scope_label(scope: string?): string
	if scope == "one_turn" then
		return locale.s("multiplayer.control.scope_one_turn")
	elseif scope == "fifteen_minutes" then
		return locale.s("multiplayer.control.scope_fifteen_minutes")
	elseif scope == "session" then
		return locale.s("multiplayer.control.scope_session")
	end
	return locale.s("multiplayer.control.scope_one_turn")
end

function M.remaining_label(grant: multiplayer.ControlGrant): string
	if grant.scope == "one_turn" then
		local max_t = tonumber(grant.max_turns) or 1
		local used_t = tonumber(grant.used_turns) or 0
		local rem = math.max(0, max_t - used_t)
		return locale.s("multiplayer.control.remaining_turns", { count = rem })
	elseif grant.scope == "fifteen_minutes" then
		local exp = multiplayer.parse_timestamp_ms(grant.expires_at)
		if exp then
			local rem_s = math.max(0, math.ceil((exp - multiplayer.now_ms()) / 1000))
			local mins = math.floor(rem_s / 60)
			local secs = rem_s % 60
			if mins > 0 then
				return locale.s("multiplayer.control.remaining_minutes", {
					minutes = mins,
					seconds = string.format("%02d", secs),
				})
			end
			return locale.s("multiplayer.control.remaining_seconds", { seconds = secs })
		end
		return locale.s("multiplayer.control.scope_fifteen_minutes")
	end
	return locale.s("multiplayer.control.scope_session")
end

local function detect_provider_tos_reason(code: string, fallback_reason: string?): (boolean, string?)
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

function M.is_provider_tos_error(err: any): boolean
	local code = if type(err) == "table" and type(err.message) == "string"
		then err.message
		elseif type(err) == "string" then err
		else tostring(err or "")
	local matched = detect_provider_tos_reason(code, nil)
	return matched
end

function M.provider_tos_message(reason: string?): string
	if reason == "antigravity_consumer_oauth" then
		return locale.s("multiplayer.control.error_antigravity_owner_only")
	elseif reason == "codex_consumer_oauth" then
		return locale.s("multiplayer.control.error_codex_owner_only")
	elseif reason == "claude_consumer_oauth" then
		return locale.s("multiplayer.control.error_claude_owner_only")
	elseif reason == "unverified_provider_auth" then
		return locale.s("multiplayer.control.error_unverified_provider_auth_owner_only")
	end
	return locale.s("multiplayer.control.error_provider_tos_owner_only")
end

function M.owner_driven_viewer_message(reason: string?): any
	if reason == "antigravity_consumer_oauth" then
		return locale.t("multiplayer.readonly.owner_driven_antigravity_banner")
	elseif reason == "codex_consumer_oauth" then
		return locale.t("multiplayer.readonly.owner_driven_codex_banner")
	elseif reason == "claude_consumer_oauth" then
		return locale.t("multiplayer.readonly.owner_driven_claude_banner")
	elseif reason == "unverified_provider_auth" then
		return locale.t("multiplayer.readonly.owner_driven_unverified_provider_auth_banner")
	end
	return locale.t("multiplayer.readonly.owner_driven_generic_banner")
end

function M.owner_driven_driver_message(reason: string?): any
	if reason == "antigravity_consumer_oauth" then
		return locale.t("multiplayer.readonly.driver_paused_antigravity_banner")
	elseif reason == "codex_consumer_oauth" then
		return locale.t("multiplayer.readonly.driver_paused_codex_banner")
	elseif reason == "claude_consumer_oauth" then
		return locale.t("multiplayer.readonly.driver_paused_claude_banner")
	elseif reason == "unverified_provider_auth" then
		return locale.t("multiplayer.readonly.driver_paused_unverified_provider_auth_banner")
	end
	return locale.t("multiplayer.readonly.driver_paused_generic_banner")
end

function M.error_message(err: any, reason_hint: string?): string
	local code = if type(err) == "table" and type(err.message) == "string"
		then err.message
		elseif type(err) == "string" then err
		else tostring(err or "")
	local is_tos, detected_reason = detect_provider_tos_reason(code, reason_hint)
	if is_tos then
		return M.provider_tos_message(detected_reason)
	end
	local lower = string.lower(code)
	if string.find(lower, "incompatible_host", 1, true) then
		return locale.s("multiplayer.control.error_incompatible_host")
	elseif string.find(lower, "pending_request_exists", 1, true) then
		return locale.s("multiplayer.control.error_pending_exists")
	elseif string.find(lower, "control_grant_request_conflict", 1, true) then
		return locale.s("multiplayer.control.error_request_conflict")
	elseif string.find(lower, "stale_control_grant", 1, true) then
		return locale.s("multiplayer.control.error_stale")
	elseif string.find(lower, "already_has_control", 1, true) then
		return locale.s("multiplayer.control.error_already_has_control")
	elseif string.find(lower, "local_driver_confirmation_required", 1, true) then
		return locale.s("multiplayer.control.error_local_confirm_required")
	elseif string.find(lower, "turn_already_used", 1, true) then
		return locale.s("multiplayer.control.error_turn_used")
	elseif string.find(lower, "grant_expired", 1, true) then
		return locale.s("multiplayer.control.error_grant_expired")
	elseif string.find(lower, "grant_revoked", 1, true) then
		return locale.s("multiplayer.control.error_grant_revoked")
	elseif string.find(lower, "command_already_dispatched", 1, true) then
		return locale.s("multiplayer.control.error_duplicate_command")
	elseif string.find(lower, "policy_denied", 1, true) or string.find(lower, "policy", 1, true) then
		return locale.s("multiplayer.control.error_policy_denied")
	elseif string.find(lower, "frozen", 1, true) then
		return locale.s("multiplayer.error.frozen")
	elseif string.find(lower, "forbidden", 1, true) then
		return locale.s("multiplayer.error.forbidden")
	elseif string.find(lower, "offline", 1, true) then
		return locale.s("multiplayer.error.offline")
	elseif string.find(lower, "stale", 1, true) then
		return locale.s("multiplayer.error.stale")
	end
	return locale.s("multiplayer.error.generic")
end

local function local_drivers_disallowed(share: multiplayer.ShareSummary?): boolean
	if not share or share.host_kind ~= "local" then
		return false
	end
	local pol: any = settings_store.policies:get()
	return pol ~= nil and (pol.allowLocalHostDrivers == false or pol.allow_local_host_drivers == false)
end

local function local_drivers_disallowed_peek(share: multiplayer.ShareSummary?): boolean
	if not share or share.host_kind ~= "local" then
		return false
	end
	local pol: any = settings_store.policies:peek()
	return pol ~= nil and (pol.allowLocalHostDrivers == false or pol.allow_local_host_drivers == false)
end

local function provider_tos_owner_only_reason(chat_id: string?, share: multiplayer.ShareSummary?): string?
	return multiplayer.resolved_owner_driven_reason(chat_id, share)
end

local function provider_tos_owner_only_reason_peek(chat_id: string?, share: multiplayer.ShareSummary?): string?
	return multiplayer.peek_resolved_owner_driven_reason(chat_id, share)
end

function M.can_request_control(chat_id: string?): boolean
	if not chat_id or chat_id == "" or not auth.signed_in:get() then
		return false
	end
	if not settings_store.features:get().driving then
		return false
	end
	local share = multiplayer.share_for(chat_id)
	if not share or share.role ~= "viewer" or share.frozen == true or share.archived == true then
		return false
	end
	if provider_tos_owner_only_reason(chat_id, share) ~= nil then
		return false
	end
	return true
end

function M.open_request_modal(chat_id: string)
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return
	end
	local share = multiplayer.peek_share_for(chat_id)
	if not share or share.role ~= "viewer" or share.archived == true then
		return
	end
	if provider_tos_owner_only_reason_peek(chat_id, share) ~= nil then
		return
	end
	modal_used:set(true)
	if not settings_store.policies:peek() then
		settings_store.load_policies()
	end
	request_seq += 1
	draft_client_req_id = ""
	draft_payload_key = ""
	open_org = auth_org_peek()
	open_user_id = my_user_id_peek()
	open_signed_in = true
	ui.batch(function()
		target_chat_id:set(chat_id)
		selected_scope:set("one_turn")
		reason_draft:set("")
		busy_state:set(false)
		modal_error:set(nil)
		open:set(true)
	end)
end

function M.close_request_modal()
	wipe_modal_state()
end

local function effective_viewer_status(grant: multiplayer.ControlGrant): (string, string?)
	if grant.status == "approved" then
		if multiplayer.is_control_grant_active(grant) then
			return "approved", nil
		end
		local max_t = tonumber(grant.max_turns)
		local used_t = tonumber(grant.used_turns) or 0
		if max_t ~= nil and used_t >= max_t then
			return "expired", "turn_consumed"
		end
		local exp = multiplayer.parse_timestamp_ms(grant.expires_at)
		if exp ~= nil and exp <= multiplayer.now_ms() then
			return "expired", "time_elapsed"
		end
		return "expired", grant.expire_reason
	end
	return grant.status, grant.expire_reason
end

local function expired_title_for(reason: string?): string
	if reason == "turn_consumed" then
		return locale.s("multiplayer.control.expired_turn_consumed")
	elseif reason == "time_elapsed" then
		return locale.s("multiplayer.control.expired_time_elapsed")
	elseif reason == "share_frozen" then
		return locale.s("multiplayer.control.expired_frozen")
	elseif reason == "share_deleted" then
		return locale.s("multiplayer.control.expired_deleted")
	elseif reason == "share_archived" then
		return locale.s("multiplayer.control.expired_archived")
	elseif reason == "policy_denied" then
		return locale.s("multiplayer.control.expired_policy")
	elseif reason == "host_incompatible" then
		return locale.s("multiplayer.control.expired_incompatible_host")
	elseif reason == "superseded" then
		return locale.s("multiplayer.control.expired_superseded")
	end
	return locale.s("multiplayer.control.expired_generic")
end

local function host_usage_note(host_kind: string?): string
	if host_kind == "local" then
		return locale.s("multiplayer.control.active_local_note")
	elseif host_kind == "org_cloud" then
		return locale.s("multiplayer.share.org_usage")
	end
	return locale.s("multiplayer.share.personal_usage")
end

local function set_grant_busy(grant_id: string, val: boolean)
	local next_map = table.clone(action_busy:peek())
	next_map[grant_id] = if val then true else nil
	action_busy:set(next_map)
end

local function set_chat_banner_error(chat_id: string, msg: string?)
	local next_map = table.clone(banner_error:peek())
	next_map[chat_id] = msg
	banner_error:set(next_map)
end

local function perform_grant_update(
	chat_id: string,
	grant: multiplayer.ControlGrant,
	action: "approve" | "decline" | "revoke",
	confirm_local: boolean?
)
	if action_busy:peek()[grant.id] then
		return
	end
	local req_org = auth_org_peek()
	local req_uid = my_user_id_peek()
	set_grant_busy(grant.id, true)
	set_chat_banner_error(chat_id, nil)
	multiplayer.update_control_grant(chat_id, grant.id, {
		action = action,
		expected_rev_seq = grant_watermark(grant),
		confirm_local_driver = confirm_local == true,
	}):after(function()
		if auth_org_peek() ~= req_org or my_user_id_peek() ~= req_uid then
			return
		end
		set_grant_busy(grant.id, false)
		if action == "approve" or action == "decline" then
			local key = `{identity_key_peek()}|{chat_id}|{grant.id}`
			local next_c = table.clone(local_confirmed:peek())
			next_c[key] = nil
			local_confirmed:set(next_c)
		end
	end, function(err: any)
		if auth_org_peek() ~= req_org or my_user_id_peek() ~= req_uid then
			return
		end
		set_grant_busy(grant.id, false)
		set_chat_banner_error(chat_id, M.error_message(err, provider_tos_owner_only_reason_peek(chat_id, multiplayer.peek_share_for(chat_id))))
	end)
end

function M.Banner(chat_id_fn: () -> string?): Node
	local function resolve_name(uid: string?): string
		return multiplayer.resolve_member(uid, settings_store.members:get()).name
	end

	local render_key = ui.computed(function(): string
		if streamer.active:get() then
			return ""
		end
		local id = chat_id_fn()
		if not id or id == "" or not auth.signed_in:get() then
			return ""
		end
		local share = multiplayer.share_for(id)
		if not share then
			return ""
		end
		if share.role == "owner" then
			local pending = multiplayer.pending_control_requests_for(id)
			local active = multiplayer.active_control_grants_for(id)
			if #pending == 0 and #active == 0 then
				return ""
			end
			local parts = { "owner", id, share.host_kind, tostring(share.frozen), tostring(local_drivers_disallowed(share)), provider_tos_owner_only_reason(id, share) or "" }
			for _, g in pending do
				table.insert(parts, `p:{g.id}:{grant_watermark(g)}`)
			end
			for _, g in active do
				table.insert(parts, `a:{g.id}:{grant_watermark(g)}`)
			end
			return table.concat(parts, "|")
		elseif share.role == "viewer" then
			local latest = multiplayer.latest_control_grant_for_user(id)
			if not latest then
				return ""
			end
			local eff_status, eff_reason = effective_viewer_status(latest)
			local dismiss_key = `{identity_key_get()}|{id}`
			local sig = `{latest.id}:{grant_watermark(latest)}:{eff_status}`
			if (eff_status == "declined" or eff_status == "revoked" or eff_status == "expired") and dismissed_viewer:get()[dismiss_key] == sig then
				return ""
			end
			return `viewer|{id}|{latest.id}|{grant_watermark(latest)}|{eff_status}|{eff_reason or ""}|{share.host_kind}|{tostring(share.frozen)}|{tostring(share.archived == true)}|{tostring(multiplayer.supports_control_grants(id))}|{tostring(settings_store.features:get().driving == true)}|{tostring(local_drivers_disallowed(share))}|{provider_tos_owner_only_reason(id, share) or ""}`
		end
		return ""
	end)

	return ui.presence(function(): string?
		local k = render_key:get()
		return if k ~= "" then k else nil
	end, function(_k: string): Node
		local id = chat_id_fn()
		if not id or id == "" then
			return ui.div {}
		end
		local share = multiplayer.share_for(id)
		if not share then
			return ui.div {}
		end

		if share.role == "owner" then
			local pending = multiplayer.pending_control_requests_for(id)
			local active = multiplayer.active_control_grants_for(id)
			local is_local = share.host_kind == "local"
			local policy_blocked = local_drivers_disallowed(share)
			local tos_reason = provider_tos_owner_only_reason(id, share)
			local tos_blocked = tos_reason ~= nil
			local cards: { Node } = {}

			if #pending > 0 then
				local rows: { Node } = {}
				for _, g in pending do
					local gid = g.id
					local requester = resolve_name(g.requester_user_id)
					local confirm_key = `{identity_key_get()}|{id}|{gid}`
					local confirm_checked = ui.computed(function(): boolean
						return local_confirmed:get()[confirm_key] == true
					end)
					local row_busy = ui.computed(function(): boolean
						return action_busy:get()[gid] == true
					end)
					table.insert(rows, ui.column {
						id = `control-pending-row-{gid}`,
						w_full = true,
						gap = "$space.2",
						p = "$space.2",
						rounded = "$radius.md",
						bg = "$surface.raised",
						border = 1,
						border_color = "$border.subtle",
						ui.row {
							w_full = true,
							items = "center",
							justify = "between",
							gap = "$space.2",
							ui.column {
								grow = 1,
								min_w = 0,
								gap = "$space.1",
								ui.row {
									items = "center",
									gap = "$space.2",
									ui.text {
										locale.s("multiplayer.control.owner_request_headline", {
											actor = requester,
											scope = M.scope_label(g.scope),
										}),
										literal = true,
										text_size = "$font.size.sm",
										weight = "$font.weight.medium",
										color = "$text.primary",
									},
									ds.Badge {
										tone = "accent",
										M.scope_label(g.scope),
									},
								},
								if type(g.reason) == "string" and trim(g.reason) ~= ""
									then ui.text {
										g.reason,
										literal = true,
										text_size = "$font.size.xs",
										color = "$text.secondary",
									}
									else nil,
							},
							ui.row {
								items = "center",
								gap = "$space.1",
								shrink = 0,
								ds.Button {
									id = `control-decline-{gid}`,
									size = "xs",
									tone = "ghost",
									disabled = row_busy,
									on_click = function()
										perform_grant_update(id, g, "decline", false)
									end,
									locale.t("multiplayer.control.decline"),
								},
								ds.Button {
									id = `control-approve-{gid}`,
									size = "xs",
									tone = "primary",
									busy = row_busy,
									disabled = function(): boolean
										if row_busy:get() or share.frozen or policy_blocked or tos_blocked then
											return true
										end
										if is_local and not confirm_checked:get() then
											return true
										end
										return false
									end,
									on_click = function()
										if tos_blocked or provider_tos_owner_only_reason_peek(id, share) ~= nil then
											return
										end
										perform_grant_update(id, g, "approve", is_local and local_confirmed:peek()[confirm_key] == true)
									end,
									locale.t("multiplayer.control.approve"),
								},
							},
						},
						if tos_blocked
							then ui.text {
								id = `control-tos-blocked-{gid}`,
								M.provider_tos_message(tos_reason),
								literal = true,
								wrap = true,
								text_size = "$font.size.xs",
								color = "$zeron.tone.warning.ink",
							}
							elseif is_local and policy_blocked
							then ui.text {
								locale.t("multiplayer.control.error_policy_denied"),
								wrap = true,
								text_size = "$font.size.xs",
								color = "$zeron.tone.warning.ink",
							}
							elseif is_local then ds.Button {
								id = `control-confirm-local-{gid}`,
								size = "xs",
								tone = function(): string
									return if confirm_checked:get() then "secondary" else "ghost"
								end,
								disabled = row_busy,
								on_click = function()
									local next_c = table.clone(local_confirmed:peek())
									next_c[confirm_key] = not (next_c[confirm_key] == true)
									local_confirmed:set(next_c)
								end,
								ui.row {
									items = "center",
									gap = "$zeron.space.tight",
									ds.Icon {
										name = function(): any
											return if confirm_checked:get() then "check-circle" else "shield-check"
										end,
										size = 13,
										color = function(): string
											return if confirm_checked:get() then "$zeron.tone.success.ink" else "$text.secondary"
										end,
									},
									ui.text {
										locale.t("multiplayer.control.local_confirm_label"),
										text_size = "$font.size.xs",
										color = "$text.secondary",
									},
								},
							}
							else nil,
					})
				end
				table.insert(cards, ui.column {
					id = "control-owner-pending-banner",
					w_full = true,
					gap = "$space.2",
					px = "$space.4",
					pt = "$space.2",
					table.unpack(rows),
				})
			end

			if #active > 0 then
				local active_rows: { Node } = {}
				for _, g in active do
					local gid = g.id
					local grantee = resolve_name(g.requester_user_id)
					local row_busy = ui.computed(function(): boolean
						return action_busy:get()[gid] == true
					end)
					table.insert(active_rows, ui.row {
						id = `control-active-row-{gid}`,
						w_full = true,
						items = "center",
						justify = "between",
						gap = "$space.2",
						px = "$space.3",
						py = "$space.2",
						rounded = "$radius.md",
						bg = "$surface.raised",
						border = 1,
						border_color = "$border.subtle",
						ui.row {
							items = "center",
							gap = "$space.2",
							grow = 1,
							min_w = 0,
							ds.Dot { tone = "success", pulse = true, size = 6 },
							ui.text {
								function(): string
									return locale.s("multiplayer.control.owner_active_headline", {
										actor = grantee,
										remaining = M.remaining_label(g),
									})
								end,
								literal = true,
								text_size = "$font.size.sm",
								color = "$text.primary",
							},
						},
						ds.Button {
							id = `control-revoke-{gid}`,
							size = "xs",
							tone = "danger",
							busy = row_busy,
							disabled = row_busy,
							on_click = function()
								perform_grant_update(id, g, "revoke", false)
							end,
							locale.t("multiplayer.control.revoke"),
						},
					})
				end
				table.insert(cards, ui.column {
					id = "control-owner-active-banner",
					w_full = true,
					gap = "$space.1",
					px = "$space.4",
					pt = "$space.2",
					table.unpack(active_rows),
				})
			end

			table.insert(cards, ui.show(function(): boolean
				return banner_error:get()[id] ~= nil
			end, ui.div {
				id = "control-banner-error",
				w_full = true,
				px = "$space.4",
				pt = "$space.1",
				ui.text {
					function(): string
						return banner_error:get()[id] or ""
					end,
					literal = true,
					text_size = "$font.size.xs",
					color = "$zeron.tone.danger.ink",
				},
			}))

			return ui.column {
				w_full = true,
				table.unpack(cards),
			}
		end

		-- Viewer status banner covering all 5 states: pending, approved, declined, revoked, expired.
		local latest = multiplayer.latest_control_grant_for_user(id)
		if not latest then
			return ui.div {}
		end
		local eff_status, eff_reason = effective_viewer_status(latest)
		local gid = latest.id
		local row_busy = ui.computed(function(): boolean
			return action_busy:get()[gid] == true
		end)
		local dismiss_key = `{identity_key_peek()}|{id}`
		local dismiss_sig = `{latest.id}:{grant_watermark(latest)}:{eff_status}`
		local can_retry = not share.frozen
			and share.archived ~= true
			and provider_tos_owner_only_reason(id, share) == nil
			and multiplayer.supports_control_grants(id)
			and settings_store.features:get().driving == true
			and not local_drivers_disallowed(share)

		local tone: ds.BannerTone = "info"
		local icon: any = "shield-check"
		local title_text: any = ""
		local body_text: any = nil
		local action_nodes: { Node } = {}
		local dismiss_btn: Node? = nil

		if eff_status == "pending" then
			tone = "info"
			icon = "clock-circle"
			title_text = locale.s("multiplayer.control.status_pending_title", {
				scope = M.scope_label(latest.scope),
			})
			body_text = locale.s("multiplayer.control.status_pending_body")
			table.insert(action_nodes, ds.Button {
				id = `control-viewer-cancel-{gid}`,
				size = "xs",
				tone = "ghost",
				busy = row_busy,
				disabled = row_busy,
				on_click = function()
					perform_grant_update(id, latest, "revoke", false)
				end,
				locale.t("multiplayer.control.cancel_request"),
			})
		elseif eff_status == "approved" then
			tone = "success"
			icon = "check-circle"
			title_text = function(): string
				return locale.s("multiplayer.control.status_approved_title", {
					remaining = M.remaining_label(latest),
				})
			end
			body_text = host_usage_note(share.host_kind)
			table.insert(action_nodes, ds.Button {
				id = `control-viewer-release-{gid}`,
				size = "xs",
				tone = "secondary",
				busy = row_busy,
				disabled = row_busy,
				on_click = function()
					perform_grant_update(id, latest, "revoke", false)
				end,
				locale.t("multiplayer.control.release"),
			})
		elseif eff_status == "declined" then
			tone = "warning"
			icon = "danger-triangle"
			title_text = locale.s("multiplayer.control.status_declined_title")
			body_text = if type(latest.decision_note) == "string" and trim(latest.decision_note) ~= ""
				then latest.decision_note
				else locale.s("multiplayer.control.status_declined_body")
		elseif eff_status == "revoked" then
			tone = "warning"
			icon = "shield-check"
			title_text = locale.s("multiplayer.control.status_revoked_title")
			body_text = locale.s("multiplayer.control.status_revoked_body")
		else
			tone = "neutral"
			icon = "clock-circle"
			title_text = expired_title_for(eff_reason)
			body_text = locale.s("multiplayer.control.status_expired_body")
		end

		if eff_status == "declined" or eff_status == "revoked" or eff_status == "expired" then
			if can_retry then
				table.insert(action_nodes, ds.Button {
					id = "control-viewer-request-again",
					size = "xs",
					tone = "secondary",
					on_click = function()
						M.open_request_modal(id)
					end,
					locale.t("multiplayer.control.request_again"),
				})
			end
			dismiss_btn = ds.Button {
				id = "control-viewer-dismiss",
				size = "xs",
				tone = "ghost",
				on_click = function()
					local next_d = table.clone(dismissed_viewer:peek())
					next_d[dismiss_key] = dismiss_sig
					dismissed_viewer:set(next_d)
				end,
				locale.t("common.dismiss"),
			}
			table.insert(action_nodes, dismiss_btn :: Node)
		end

		local border_tok = if tone == "success"
			then "$zeron.tone.success.edge"
			elseif tone == "warning" then "$zeron.tone.warning.edge"
			elseif tone == "info" then "$zeron.tone.info.edge"
			else "$border.subtle"
		local ink_tok = if tone == "success"
			then "$zeron.tone.success.ink"
			elseif tone == "warning" then "$zeron.tone.warning.ink"
			elseif tone == "info" then "$zeron.tone.info.ink"
			else "$text.secondary"

		return ui.column {
			id = "control-viewer-banner",
			w_full = true,
			px = "$space.4",
			pt = "$space.2",
			gap = "$space.1",
			ui.row {
				w_full = true,
				items = "center",
				justify = "between",
				gap = "$space.2",
				px = "$space.3",
				py = "$space.2",
				rounded = "$radius.md",
				bg = "$surface.raised",
				border = 1,
				border_color = border_tok,
				ui.row {
					items = "center",
					gap = "$space.2",
					grow = 1,
					min_w = 0,
					ds.Icon { name = icon, size = 15, color = ink_tok },
					ui.column {
						grow = 1,
						min_w = 0,
						gap = "$zeron.space.hair",
						ui.text {
							title_text,
							literal = true,
							text_size = "$font.size.sm",
							weight = "$font.weight.medium",
							color = "$text.primary",
						},
						if body_text
							then ui.text {
								body_text,
								literal = true,
								text_size = "$font.size.xs",
								color = "$text.secondary",
							}
							else nil,
					},
				},
				ui.row {
					items = "center",
					gap = "$space.1",
					shrink = 0,
					table.unpack(action_nodes),
				},
			},
			ui.show(function(): boolean
				return banner_error:get()[id] ~= nil
			end, ui.div {
				id = "control-banner-error",
				ui.text {
					function(): string
						return banner_error:get()[id] or ""
					end,
					literal = true,
					text_size = "$font.size.xs",
					color = "$zeron.tone.danger.ink",
				},
			}),
		}
	end)
end

function M.Modal(): Node
	ui.effect(function()
		if not open:get() then
			return
		end
		local cid = target_chat_id:get()
		if cid == "" then
			return
		end
		if multiplayer.state:get() == "ready" then
			local share = multiplayer.share_for(cid)
			if not share or share.archived == true then
				wipe_modal_state()
			end
		end
	end)

	local function current_share(): multiplayer.ShareSummary?
		local cid = target_chat_id:get()
		if cid == "" then
			return nil
		end
		return multiplayer.share_for(cid)
	end

	local function blocker_reason(): string?
		local cid = target_chat_id:get()
		if cid == "" then
			return locale.s("multiplayer.error.generic")
		end
		local share = current_share()
		if not share then
			if multiplayer.removed_reason_for(cid) == "chat_deleted" then
				return locale.s("multiplayer.error.deleted")
			end
			return locale.s("multiplayer.error.forbidden")
		end
		if share.archived == true then
			return locale.s("multiplayer.error.archived")
		end
		if share.role ~= "viewer" then
			return locale.s("multiplayer.control.error_already_has_control")
		end
		if share.frozen == true then
			return locale.s("multiplayer.error.frozen")
		end
		local tos_reason = provider_tos_owner_only_reason(cid, share)
		if tos_reason ~= nil then
			return M.provider_tos_message(tos_reason)
		end
		if not multiplayer.supports_control_grants(cid) then
			return locale.s("multiplayer.control.error_incompatible_host")
		end
		if local_drivers_disallowed(share) then
			return locale.s("multiplayer.control.error_policy_denied")
		end
		local my_uid = my_user_id_get()
		for _, g in multiplayer.pending_control_requests_for(cid) do
			if my_uid == nil or g.requester_user_id == my_uid then
				return locale.s("multiplayer.control.error_pending_exists")
			end
		end
		return nil
	end

	local function is_busy(): boolean
		return busy_state:get()
	end

	local function can_submit(): boolean
		if busy_state:get() then
			return false
		end
		if blocker_reason() ~= nil then
			return false
		end
		if #trim(reason_draft:get()) > MAX_REASON_CHARS then
			return false
		end
		return true
	end

	local function submit()
		if busy_state:peek() then
			return
		end
		local cid = target_chat_id:peek()
		local share = multiplayer.peek_share_for(cid)
		if not share then
			modal_error:set(if multiplayer.peek_removed_reason_for(cid) == "chat_deleted"
				then locale.s("multiplayer.error.deleted")
				else locale.s("multiplayer.error.forbidden"))
			return
		end
		if share.archived == true then
			modal_error:set(locale.s("multiplayer.error.archived"))
			return
		end
		if share.role ~= "viewer" then
			modal_error:set(locale.s("multiplayer.control.error_already_has_control"))
			return
		end
		if share.frozen == true then
			modal_error:set(locale.s("multiplayer.error.frozen"))
			return
		end
		local tos_reason = provider_tos_owner_only_reason_peek(cid, share)
		if tos_reason ~= nil then
			modal_error:set(M.provider_tos_message(tos_reason))
			return
		end
		if not multiplayer.peek_supports_control_grants(cid) then
			modal_error:set(locale.s("multiplayer.control.error_incompatible_host"))
			return
		end
		if local_drivers_disallowed_peek(share) then
			modal_error:set(locale.s("multiplayer.control.error_policy_denied"))
			return
		end
		local scope = selected_scope:peek()
		local reason = trim(reason_draft:peek())
		if #reason > MAX_REASON_CHARS then
			modal_error:set(locale.s("multiplayer.control.error_reason_too_long"))
			return
		end
		local payload_key = `{cid}|{scope}|{reason}`
		if draft_payload_key ~= payload_key or draft_client_req_id == "" then
			draft_payload_key = payload_key
			draft_client_req_id = new_client_request_id()
		end
		local req_id = draft_client_req_id
		request_seq += 1
		local my_seq = request_seq
		local req_org = open_org
		local req_uid = open_user_id

		busy_state:set(true)
		modal_error:set(nil)

		multiplayer.request_control(cid, {
			scope = scope,
			reason = if reason ~= "" then reason else nil,
			client_request_id = req_id,
		}):after(function()
			if my_seq ~= request_seq or not open_signed_in or auth_org_peek() ~= req_org or my_user_id_peek() ~= req_uid then
				return
			end
			wipe_modal_state()
		end, function(err: any)
			if my_seq ~= request_seq or not open_signed_in or auth_org_peek() ~= req_org or my_user_id_peek() ~= req_uid then
				return
			end
			busy_state:set(false)
			modal_error:set(M.error_message(err, provider_tos_owner_only_reason_peek(cid, multiplayer.peek_share_for(cid))))
		end)
	end

	local function scope_option(scope: multiplayer.ControlGrantScope, title_key: string, desc_key: string): Node
		return ds.Button {
			id = `control-scope-{scope}`,
			w_full = true,
			size = "md",
			tone = function(): string
				return if selected_scope:get() == scope then "secondary" else "ghost"
			end,
			disabled = is_busy,
			on_click = function()
				selected_scope:set(scope)
				modal_error:set(nil)
			end,
			ui.column {
				w_full = true,
				items = "start",
				gap = "$zeron.space.hair",
				ui.row {
					w_full = true,
					items = "center",
					justify = "between",
					ui.text {
						locale.t(title_key),
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.show(function(): boolean
						return selected_scope:get() == scope
					end, ds.Badge {
						tone = "accent",
						locale.t("multiplayer.control.selected"),
					}),
				},
				ui.text {
					locale.t(desc_key),
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			},
		}
	end

	return ds.Dialog {
		open = open,
		title = locale.t("multiplayer.control.modal_title"),
		body = locale.t("multiplayer.control.modal_body"),
		icon = "shield-check",
		size = "md",
		hold = is_busy,
		confirm = {
			label = function(): string
				return if busy_state:get() then locale.s("multiplayer.control.submitting") else locale.s("multiplayer.control.submit")
			end,
			keep_open = true,
			busy = is_busy,
			disabled = function(): boolean
				return not can_submit()
			end,
			on_click = submit,
		},
		ui.column {
			id = "control-request-modal-body",
			w_full = true,
			gap = "$space.3",
			ui.show(function(): boolean
				return blocker_reason() ~= nil
			end, ui.div {
				id = "control-request-blocker",
				w_full = true,
				p = "$space.2",
				rounded = "$radius.md",
				bg = "$surface.raised",
				border = 1,
				border_color = "$zeron.tone.warning.edge",
				ui.text {
					function(): string
						return blocker_reason() or ""
					end,
					wrap = true,
					literal = true,
					text_size = "$font.size.xs",
					color = "$zeron.tone.warning.ink",
				},
			}),
			ui.column {
				w_full = true,
				gap = "$space.1",
				ui.text {
					locale.t("multiplayer.control.scope_heading"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
				scope_option("one_turn", "multiplayer.control.scope_one_turn", "multiplayer.control.scope_one_turn_desc"),
				scope_option("fifteen_minutes", "multiplayer.control.scope_fifteen_minutes", "multiplayer.control.scope_fifteen_minutes_desc"),
				scope_option("session", "multiplayer.control.scope_session", "multiplayer.control.scope_session_desc"),
			},
			ui.column {
				id = "control-request-reason",
				w_full = true,
				gap = "$space.1",
				ui.text {
					locale.t("multiplayer.control.reason_label"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
				ds.TextField {
					value = reason_draft,
					placeholder = locale.s("multiplayer.control.reason_placeholder"),
					disabled = is_busy,
				},
			},
			ui.show(function(): boolean
				local sh = current_share()
				return sh ~= nil and sh.host_kind == "local"
			end, ui.text {
				locale.t("multiplayer.control.modal_local_note"),
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			}),
			ui.show(function(): boolean
				return modal_error:get() ~= nil
			end, ui.div {
				id = "control-request-error",
				w_full = true,
				ui.text {
					function(): string
						return modal_error:get() or ""
					end,
					literal = true,
					text_size = "$font.size.xs",
					color = "$zeron.tone.danger.ink",
				},
			}),
		},
	}
end

return M
