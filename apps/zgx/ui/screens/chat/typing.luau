--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings_store = require("@app/screens/settings/store")
local streamer = require("@app/screens/shell/streamer")
local ds = require("@ds")
local locale = require("@ds/locale")

local M = {}

export type ActiveTyper = {
	key: string,
	user_id: string,
	device_id: string,
	name: string,
	avatar_url: string?,
	draft: string?,
}

local TYPING_COALESCE_MS = 120
local IDLE_STOP_MS = 4000
local MAX_DRAFT_CHARS = 240

-- Explicit per-chat opt-in/pause override for streaming live draft text.
-- When unset (nil), defaults to whether Open door is active for that chat.
M.share_draft_override = ui.state("chat_typing_share_draft", {} :: { [string]: boolean })

local typing_active: { [string]: boolean } = {}
local last_sent_sig: { [string]: string } = {}
local last_flush_ms: { [string]: number } = {}
local pending_draft: { [string]: { text: string, org: string?, uid: string? } } = {}
local flush_timer_gen: { [string]: number } = {}
local idle_timer_gen: { [string]: number } = {}

local function auth_org_peek(): string?
	local a: any = auth.account:peek()
	return if type(a) == "table" then a.organization_id else nil
end

local function auth_org_get(): string?
	local a: any = auth.account:get()
	return if type(a) == "table" then a.organization_id else nil
end

local function my_uid_peek(): string?
	local u: any = auth.user:peek()
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function my_uid_get(): string?
	local u: any = auth.user:get()
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function truncate_utf8(s: string, max_chars: number): string
	if #s <= max_chars then
		return s
	end
	local ok, cut = pcall(utf8.offset, s, max_chars + 1)
	if ok and type(cut) == "number" then
		return string.sub(s, 1, cut - 1)
	end
	if ok and cut == nil then
		return s
	end
	local out = table.create(max_chars)
	local count = 0
	for ch in string.gmatch(s, utf8.charpattern) do
		count += 1
		if count > max_chars then
			break
		end
		table.insert(out, ch)
	end
	return table.concat(out)
end

function M.sanitize_draft(raw: string?): string?
	if type(raw) ~= "string" then
		return nil
	end
	local cleaned = string.gsub(raw, "[%z\1-\8\11\12\14-\31\127]", "")
	cleaned = string.gsub(cleaned, "%s+", " ")
	cleaned = string.match(cleaned, "^%s*(.-)%s*$") or ""
	if cleaned == "" then
		return nil
	end
	return truncate_utf8(cleaned, MAX_DRAFT_CHARS)
end

local function can_share_draft_on(share: multiplayer.ShareSummary?): boolean
	if not share or share.frozen == true then
		return false
	end
	if share.role == "owner" or share.role == "driver" then
		return true
	end
	return multiplayer.active_control_grant_for(share.chat_id) ~= nil
end

local function can_share_draft_peek(share: multiplayer.ShareSummary?): boolean
	if not share or share.frozen == true then
		return false
	end
	if share.role == "owner" or share.role == "driver" then
		return true
	end
	return multiplayer.peek_active_control_grant_for(share.chat_id) ~= nil
end

function M.can_toggle_share_draft(chat_id: string?): boolean
	if not chat_id or chat_id == "" or streamer.active:get() or not auth.signed_in:get() then
		return false
	end
	return can_share_draft_on(multiplayer.share_for(chat_id))
end

function M.is_sharing_draft(chat_id: string?): boolean
	if not chat_id or chat_id == "" or streamer.active:get() or not auth.signed_in:get() then
		return false
	end
	if not can_share_draft_on(multiplayer.share_for(chat_id)) then
		return false
	end
	local override = M.share_draft_override:get()[chat_id]
	if override ~= nil then
		return override == true
	end
	return multiplayer.is_open_door_mine(chat_id)
end

function M.is_sharing_draft_peek(chat_id: string?): boolean
	if not chat_id or chat_id == "" or streamer.active:peek() or not auth.signed_in:peek() then
		return false
	end
	if not can_share_draft_peek(multiplayer.peek_share_for(chat_id)) then
		return false
	end
	local override = M.share_draft_override:peek()[chat_id]
	if override ~= nil then
		return override == true
	end
	return multiplayer.open_doors:peek()[chat_id] == true
end

local function schedule_idle_stop(chat_id: string, org: string?, uid: string?)
	local gen = (idle_timer_gen[chat_id] or 0) + 1
	idle_timer_gen[chat_id] = gen
	ui.after(IDLE_STOP_MS, function()
		if idle_timer_gen[chat_id] ~= gen then
			return
		end
		if auth_org_peek() ~= org or my_uid_peek() ~= uid then
			typing_active[chat_id] = nil
			last_sent_sig[chat_id] = nil
			return
		end
		M.stop(chat_id)
	end)
end

local function flush(chat_id: string)
	local item = pending_draft[chat_id]
	pending_draft[chat_id] = nil
	if not item then
		return
	end
	if not auth.signed_in:peek() or auth_org_peek() ~= item.org or my_uid_peek() ~= item.uid then
		return
	end
	local share = multiplayer.peek_share_for(chat_id)
	if not can_share_draft_peek(share) then
		typing_active[chat_id] = nil
		last_sent_sig[chat_id] = nil
		return
	end
	local clean = M.sanitize_draft(item.text)
	if not clean then
		M.stop(chat_id)
		return
	end
	local share_text = M.is_sharing_draft_peek(chat_id)
	local payload_draft: (string | boolean) = if share_text then clean else false
	local sig = if share_text then `t:{clean}` else "t:"
	typing_active[chat_id] = true
	schedule_idle_stop(chat_id, item.org, item.uid)
	if last_sent_sig[chat_id] == sig then
		return
	end
	last_sent_sig[chat_id] = sig
	last_flush_ms[chat_id] = ui.now()
	pcall(multiplayer.set_presence, chat_id, "typing", { typing_draft = payload_draft })
end

function M.stop(chat_id: string?)
	if not chat_id or chat_id == "" then
		return
	end
	pending_draft[chat_id] = nil
	flush_timer_gen[chat_id] = (flush_timer_gen[chat_id] or 0) + 1
	idle_timer_gen[chat_id] = (idle_timer_gen[chat_id] or 0) + 1
	local was = typing_active[chat_id] == true
	typing_active[chat_id] = nil
	last_sent_sig[chat_id] = nil
	if was and auth.signed_in:peek() and multiplayer.peek_share_for(chat_id) ~= nil then
		pcall(multiplayer.set_presence, chat_id, "viewing", { typing_draft = false })
	end
end

function M.on_draft_change(chat_id: string?, text: string, can_type: boolean)
	if not chat_id or chat_id == "" then
		return
	end
	if not can_type or streamer.active:peek() or not auth.signed_in:peek() then
		M.stop(chat_id)
		return
	end
	local share = multiplayer.peek_share_for(chat_id)
	if not can_share_draft_peek(share) then
		M.stop(chat_id)
		return
	end
	local clean = M.sanitize_draft(text)
	if not clean then
		M.stop(chat_id)
		return
	end
	local org = auth_org_peek()
	local uid = my_uid_peek()
	pending_draft[chat_id] = { text = clean, org = org, uid = uid }
	local share_now = M.is_sharing_draft_peek(chat_id)
	local was_sharing = last_sent_sig[chat_id] ~= nil and last_sent_sig[chat_id] ~= "t:"
	local mode_flipped = typing_active[chat_id] == true and (share_now ~= was_sharing)
	local elapsed = ui.now() - (last_flush_ms[chat_id] or -TYPING_COALESCE_MS)
	if mode_flipped or elapsed >= TYPING_COALESCE_MS then
		flush_timer_gen[chat_id] = (flush_timer_gen[chat_id] or 0) + 1
		flush(chat_id)
	else
		local gen = (flush_timer_gen[chat_id] or 0) + 1
		flush_timer_gen[chat_id] = gen
		ui.after(math.max(16, math.floor(TYPING_COALESCE_MS - elapsed)), function()
			if flush_timer_gen[chat_id] ~= gen then
				return
			end
			flush(chat_id)
		end)
	end
end

function M.toggle_share_draft(chat_id: string?, current_draft: string?)
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return
	end
	local share = multiplayer.peek_share_for(chat_id)
	if not can_share_draft_peek(share) then
		return
	end
	local next_on = not M.is_sharing_draft_peek(chat_id)
	M.share_draft_override:set_key(chat_id, next_on)
	if not next_on then
		if typing_active[chat_id] == true then
			last_sent_sig[chat_id] = "t:"
			pcall(multiplayer.set_presence, chat_id, "typing", { typing_draft = false })
		elseif multiplayer.peek_share_for(chat_id) ~= nil then
			pcall(multiplayer.set_presence, chat_id, "viewing", { typing_draft = false })
		end
	else
		local clean = M.sanitize_draft(current_draft)
		if clean then
			pending_draft[chat_id] = { text = clean, org = auth_org_peek(), uid = my_uid_peek() }
			flush(chat_id)
		end
	end
end

-- Clear local typing/share-draft state on sign-out, org switch, share revocation, or freeze.
local last_scope = ""
ui.effect(function()
	local signed = auth.signed_in:get()
	local org = auth_org_get()
	local uid = my_uid_get()
	local scope = `{tostring(signed)}:{org or ""}:{uid or ""}`
	if last_scope ~= "" and scope ~= last_scope then
		table.clear(typing_active)
		table.clear(last_sent_sig)
		table.clear(pending_draft)
		M.share_draft_override:set({})
	end
	last_scope = scope
	if not signed then
		if next(M.share_draft_override:peek()) ~= nil then
			M.share_draft_override:set({})
		end
		return
	end
	local shares_feed = multiplayer.shares_now:get()
	if shares_feed.state == "ready" and (shares_feed.org_id == nil or shares_feed.org_id == org) then
		for cid in table.clone(M.share_draft_override:peek()) do
			if not can_share_draft_peek(multiplayer.peek_share_for(cid)) then
				M.share_draft_override:set_key(cid, nil)
			end
		end
		for cid in table.clone(typing_active) do
			if not can_share_draft_peek(multiplayer.peek_share_for(cid)) then
				typing_active[cid] = nil
				last_sent_sig[cid] = nil
				pending_draft[cid] = nil
			end
		end
	end
end)

function M.active_typers(chat_id: string?): { ActiveTyper }
	if not chat_id or chat_id == "" or streamer.active:get() or not auth.signed_in:get() then
		return {}
	end
	if multiplayer.share_for(chat_id) == nil then
		return {}
	end
	local my_id = my_uid_get()
	local me = auth.user:get()
	local members = settings_store.members:get()
	local out: { ActiveTyper } = {}
	local seen: { [string]: boolean } = {}
	for _, entry in multiplayer.presence_for(chat_id) do
		if entry.state == "typing" and (not my_id or entry.user_id ~= my_id) then
			local dev = entry.device_id or ""
			local key = `{entry.user_id}:{dev}`
			if not seen[key] then
				seen[key] = true
				local resolved = multiplayer.resolve_member(entry.user_id, members, me)
				table.insert(out, {
					key = key,
					user_id = entry.user_id,
					device_id = dev,
					name = resolved.name,
					avatar_url = if resolved.avatar and resolved.avatar ~= "" then settings_store.photo_file(resolved.avatar) else nil,
					draft = M.sanitize_draft(entry.typing_draft),
				})
			end
		end
	end
	table.sort(out, function(a, b)
		if a.name ~= b.name then
			return a.name < b.name
		end
		return a.device_id < b.device_id
	end)
	return out
end

function M.Bar(
	chat_id_fn: () -> string?,
	draft_text_fn: (() -> string)?,
	can_type_fn: (() -> boolean)?,
	has_text_fn: (() -> boolean)?
): Node
	return ui.presence(function(): string
		if streamer.active:get() then
			return ""
		end
		return chat_id_fn() or ""
	end, function(cid: string): Node
		if cid == "" then
			return ui.div { hidden = true }
		end
		local typers = ui.computed(function(): { ActiveTyper }
			return M.active_typers(cid)
		end)
		local typer_keys = ui.computed(function(): { string }
			local keys: { string } = {}
			for _, t in typers:get() do
				table.insert(keys, t.key)
			end
			return keys
		end)
		local show_self_toggle = ui.computed(function(): boolean
			if not M.can_toggle_share_draft(cid) then
				return false
			end
			if can_type_fn and not can_type_fn() then
				return false
			end
			if has_text_fn then
				return has_text_fn()
			end
			local txt = if draft_text_fn then draft_text_fn() else ""
			return M.sanitize_draft(txt) ~= nil
		end)
		local function sharing(): boolean
			return M.is_sharing_draft(cid)
		end
		return ui.show(function(): boolean
			return #typers:get() > 0 or show_self_toggle:get()
		end, function(): Node
			return ui.row {
				w_full = true,
				mb = "$space.1",
				gap = "$space.2",
				items = "end",
				justify = "between",
				pointer_events = "none",
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$space.1",
					items = "start",
					ui.show(function(): boolean
						return #typers:get() > 0
					end, function(): Node
						return ui.column {
							id = `live-typing-pill-{cid}`,
							w_full = true,
							gap = "$space.1",
							items = "start",
							ui.each(typer_keys, function(key: string): Node
								local entry = ui.computed(function(): ActiveTyper?
									for _, t in typers:get() do
										if t.key == key then
											return t
										end
									end
									return nil
								end)
								local function has_draft(): boolean
									local t = entry:get()
									return t ~= nil and t.draft ~= nil and t.draft ~= ""
								end
								local initial = entry:peek()
								return ui.row {
									max_w = ui.raw(560, "live typing preview pill max width"),
									px = "$space.2",
									py = "$space.1",
									gap = "$zeron.space.tight",
									items = "center",
									rounded = "$radius.lg",
									border = 1,
									border_color = "$border.subtle",
									bg = function(): string
										return if ds.material.see_through() then "$zeron.composer.tint" else "$zeron.composer.solid"
									end,
									backdrop_blur = function(): number
										return if ds.material.see_through() then 16 else 0
									end,
									pointer_events = "auto",
									ds.Avatar {
										seed = if initial then initial.user_id else key,
										size = 16,
										src = if initial and initial.avatar_url and initial.avatar_url ~= "" then initial.avatar_url else nil,
										label = if initial then initial.name else "",
									},
									ds.Dot { tone = "accent", pulse = true, size = 5 },
									ui.show(
										has_draft,
										function(): Node
											return ui.row {
												min_w = 0,
												shrink = 1,
												gap = "$space.1",
												items = "center",
												ui.text {
													function(): string
														local t = entry:get()
														return if t then t.name else ""
													end,
													literal = true,
													shrink = 0,
													text_size = "$font.size.xs",
													weight = "$font.weight.medium",
													color = "$text.secondary",
												},
												ui.text {
													function(): string
														local t = entry:get()
														return if t and t.draft then `“{t.draft}”` else ""
													end,
													literal = true,
													min_w = 0,
													shrink = 1,
													truncate = true,
													text_size = "$font.size.xs",
													color = "$text.primary",
												},
											}
										end,
										function(): Node
											return ui.text {
												function(): string
													local t = entry:get()
													return if t then locale.s("multiplayer.presence.typing", { name = t.name }) else ""
												end,
												literal = true,
												text_size = "$font.size.xs",
												color = "$text.secondary",
											}
										end
									),
								}
							end),
						}
					end),
				},
				ui.show(show_self_toggle, function(): Node
					return ui.row {
						id = "composer-share-draft-toggle",
						role = "button",
						focusable = true,
						cursor = "pointer",
						pointer_events = "auto",
						shrink = 0,
						h = ui.raw(22, "compact live draft sharing toggle pill"),
						px = "$space.2",
						gap = "$space.1",
						items = "center",
						rounded = "$radius.full",
						border = 1,
						border_color = function(): string
							return if sharing() then "$zeron.tone.success.edge" else "$border.subtle"
						end,
						bg = function(): string
							if sharing() then
								return "$zeron.tone.success.wash"
							end
							return if ds.material.see_through() then "$zeron.composer.tint" else "$zeron.composer.solid"
						end,
						backdrop_blur = function(): number
							return if ds.material.see_through() then 16 else 0
						end,
						tooltip = ds.Tooltip.of(function(): string
							return locale.s(if sharing() then "multiplayer.typing_draft.sharing_tooltip" else "multiplayer.typing_draft.private_tooltip")
						end),
						label = function(): string
							return locale.s(if sharing() then "multiplayer.typing_draft.sharing" else "multiplayer.typing_draft.share")
						end,
						on_click = function()
							local txt = if draft_text_fn then draft_text_fn() else ""
							M.toggle_share_draft(cid, txt)
						end,
						on_key = function(e: any): boolean
							if e.key == "Enter" or e.key == " " then
								local txt = if draft_text_fn then draft_text_fn() else ""
								M.toggle_share_draft(cid, txt)
								return true
							end
							return false
						end,
						ui.show(
							sharing,
							function(): Node
								return ds.Dot { tone = "success", pulse = true, size = 5 }
							end,
							function(): Node
								return ds.Icon { name = "eye-closed", size = 11, color = "$text.tertiary" }
							end
						),
						ui.text {
							function(): string
								return locale.s(if sharing() then "multiplayer.typing_draft.sharing" else "multiplayer.typing_draft.share")
							end,
							literal = true,
							text_size = "$font.size.xs",
							weight = "$font.weight.medium",
							color = function(): string
								return if sharing() then "$zeron.tone.success.ink" else "$text.secondary"
							end,
						},
					}
				end),
			}
		end)
	end)
end

return M
