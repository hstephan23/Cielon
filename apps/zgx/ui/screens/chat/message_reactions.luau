--!strict
-- Synced message reactions for shared threads. Reactions are purely social metadata:
-- they never modify composer drafts or synthesize agent messages.
local ds = require("@ds")
local control = require("@ds/control")
local locale = require("@ds/locale")
local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings = require("@app/screens/settings/store")
local route = require("@app/screens/shell/route")

local M = {}

export type QuickEmoji = {
	slug: string,
	emoji: string,
}

M.QUICK_EMOJIS = {
	{ slug = "thumbs_up", emoji = "👍" },
	{ slug = "heart", emoji = "❤️" },
	{ slug = "tada", emoji = "🎉" },
	{ slug = "rocket", emoji = "🚀" },
	{ slug = "eyes", emoji = "👀" },
	{ slug = "check", emoji = "✅" },
} :: { QuickEmoji }

local EMOJI_SLUGS: { [string]: string } = {}
for _, item in M.QUICK_EMOJIS do
	EMOJI_SLUGS[item.emoji] = item.slug
end

function M.emoji_slug(emoji: string): string
	local known = EMOJI_SLUGS[emoji]
	if known then
		return known
	end
	local hex: { string } = {}
	for i = 1, math.min(#emoji, 16) do
		table.insert(hex, string.format("%02x", string.byte(emoji, i)))
	end
	return `u_{table.concat(hex)}`
end

export type PickerTarget = {
	chat_id: string,
	message_id: string,
	org_id: string?,
}

M.open_picker = ui.state("multiplayer_reaction_picker", nil :: PickerTarget?)

local function auth_org_get(): string?
	local a = auth.account:get() :: any
	return if type(a) == "table" then a.organization_id else nil
end

local function auth_org_peek(): string?
	local a = auth.account:peek() :: any
	return if type(a) == "table" then a.organization_id else nil
end

local last_org: string? = nil
local last_signed_in = false
ui.effect(function()
	local signed_in = auth.signed_in:get()
	local org = auth_org_get()
	if (last_signed_in and not signed_in) or (last_org ~= nil and org ~= last_org) then
		M.open_picker:set(nil)
	end
	last_signed_in = signed_in
	last_org = org
end)

local last_route_chat: string? = nil
ui.effect(function()
	local cur = route.current:get()
	local next_chat = if cur.name == "session" then cur.session else nil
	if last_route_chat ~= nil and next_chat ~= last_route_chat then
		local open = M.open_picker:peek()
		if open and open.chat_id ~= next_chat then
			M.open_picker:set(nil)
		end
	end
	last_route_chat = next_chat
end)

function M.can_react(chat_id: string?, session: any?): boolean
	if not chat_id or chat_id == "" or not auth.signed_in:get() then
		return false
	end
	local share = multiplayer.share_for(chat_id)
	if share == nil then
		return false
	end
	if share.frozen == true or (session ~= nil and session.id == chat_id and session.frozen == true) then
		return false
	end
	return multiplayer.has_audience(share) or share.role ~= "owner" or #multiplayer.reactions_for(chat_id) > 0
end

function M.can_react_peek(chat_id: string?, session: any?): boolean
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return false
	end
	local share = multiplayer.peek_share_for(chat_id)
	if share == nil then
		return false
	end
	if share.frozen == true or (session ~= nil and session.id == chat_id and session.frozen == true) then
		return false
	end
	return multiplayer.has_audience(share) or share.role ~= "owner" or #multiplayer.reactions_for(chat_id) > 0
end

function M.toggle_picker(chat_id: string?, message_id: string?, session: any?)
	if not chat_id or chat_id == "" or not message_id or message_id == "" then
		return
	end
	if not M.can_react_peek(chat_id, session) then
		M.open_picker:set(nil)
		return
	end
	local cur = M.open_picker:peek()
	if cur and cur.chat_id == chat_id and cur.message_id == message_id then
		M.open_picker:set(nil)
	else
		M.open_picker:set({
			chat_id = chat_id,
			message_id = message_id,
			org_id = auth_org_peek(),
		})
	end
end

function M.close_picker()
	if M.open_picker:peek() ~= nil then
		M.open_picker:set(nil)
	end
end

function M.toggle(chat_id: string?, message_id: string?, emoji: string, session: any?)
	if not chat_id or chat_id == "" or not message_id or message_id == "" or emoji == "" then
		return
	end
	if not M.can_react_peek(chat_id, session) then
		return
	end
	pcall(function()
		multiplayer.toggle_reaction(chat_id, message_id, emoji):after(function() end, function() end)
	end)
end

function M.bar(which: () -> string?, session_of: () -> any): (string, boolean) -> Node
	local by_message = ui.computed(function(): { [string]: { multiplayer.GroupedReaction } }
		local id = which()
		local out: { [string]: { multiplayer.GroupedReaction } } = {}
		if not id or id == "" then
			return out
		end
		if not multiplayer.share_for(id) then
			return out
		end
		local list = multiplayer.reactions_for(id)
		if #list == 0 then
			return out
		end
		local me: any = auth.user:get()
		local my_id = if me and type(me.id) == "string" then me.id else nil
		local seen_by_msg: { [string]: { [string]: multiplayer.GroupedReaction } } = {}
		for _, r in list do
			if type(r.message_id) == "string" and r.message_id ~= "" and type(r.emoji) == "string" and r.emoji ~= "" then
				local map = seen_by_msg[r.message_id]
				if not map then
					map = {}
					seen_by_msg[r.message_id] = map
					out[r.message_id] = {}
				end
				local group = map[r.emoji]
				if not group then
					group = {
						emoji = r.emoji,
						count = 0,
						user_ids = {},
						reacted_by_me = false,
					}
					map[r.emoji] = group
					table.insert(out[r.message_id], group)
				end
				if not table.find(group.user_ids, r.user_id) then
					group.count += 1
					table.insert(group.user_ids, r.user_id)
					if my_id and r.user_id == my_id then
						group.reacted_by_me = true
					end
				end
			end
		end
		return out
	end)

	return function(message_id: string, mine: boolean): Node
		local function picker_open(): boolean
			local id = which()
			local cur = M.open_picker:get()
			if not id or not cur or cur.chat_id ~= id or cur.message_id ~= message_id then
				return false
			end
			if cur.org_id ~= nil and cur.org_id ~= auth_org_get() then
				return false
			end
			return M.can_react(id, session_of())
		end

		local groups = ui.computed(function(): { multiplayer.GroupedReaction }
			return by_message:get()[message_id] or {}
		end)

		local function has_any(): boolean
			return #groups:get() > 0 or picker_open()
		end

		return ui.show(has_any, function(): Node
			return ui.column {
				id = `message-reactions-wrap-{message_id}`,
				w_full = true,
				pt = "$space.1",
				gap = "$space.1",
				items = if mine then "end" else "start",
				selectable = false,
				ui.show(function(): boolean
					return #groups:get() > 0
				end, ui.row {
					id = `message-reactions-{message_id}`,
					class = "message-reactions",
					w_full = true,
					flex_wrap = true,
					gap = "$space.1",
					items = "center",
					justify = if mine then "end" else "start",
					ui.each(groups, function(g: multiplayer.GroupedReaction): Node
						local slug = M.emoji_slug(g.emoji)
						return ui.presence(function(): string
							local id = which()
							local interactive = M.can_react(id, session_of())
							local members = settings.members:get()
							local me: any = auth.user:get()
							local names: { string } = {}
							for _, uid in g.user_ids do
								table.insert(names, multiplayer.resolve_member(uid, members, me).name)
							end
							return `{g.emoji}:{g.count}:{tostring(g.reacted_by_me)}:{tostring(interactive)}:{table.concat(names, ",")}`
						end, function(): Node
							local id = which()
							local interactive = M.can_react(id, session_of())
							local members = settings.members:peek()
							local me: any = auth.user:peek()
							local names: { string } = {}
							for _, uid in g.user_ids do
								table.insert(names, multiplayer.resolve_member(uid, members, me).name)
							end
							local names_str = table.concat(names, ", ")
							local tip = locale.s("ds.transcript.reaction_by", { emoji = g.emoji, names = names_str })
							return ui.button {
								id = `reaction-pill-{message_id}-{slug}`,
								class = if g.reacted_by_me then "reaction-pill reaction-pill-mine" else "reaction-pill",
								label = `{g.emoji} {g.count} ({names_str})`,
								tooltip = tip,
								disabled = not interactive,
								h = 24,
								px = "$space.2",
								gap = "$space.1",
								items = "center",
								rounded = "$radius.full",
								border = 1,
								border_color = if g.reacted_by_me then "$zeron.tone.accent.edge" else "$border.subtle",
								bg = if g.reacted_by_me then "$zeron.tone.accent.wash" else "$zeron.secondary.bg",
								color = if g.reacted_by_me then "$text.primary" else "$text.secondary",
								hover = if interactive then { bg = "$hover" } else nil,
								active = if interactive then { bg = "$pressed" } else nil,
								focus = control.ring,
								cursor = if interactive then "pointer" else "default",
								on_click = function()
									if not interactive then
										return
									end
									M.toggle(which(), message_id, g.emoji, session_of())
								end,
								ui.text {
									g.emoji,
									literal = true,
									text_size = "$font.size.xs",
								},
								ui.text {
									tostring(g.count),
									literal = true,
									tabular = true,
									text_size = "$font.size.xs",
									weight = "$font.weight.medium",
								},
							}
						end)
					end, {
						key = function(g: multiplayer.GroupedReaction): string
							return `{g.emoji}:{g.count}:{tostring(g.reacted_by_me)}:{table.concat(g.user_ids, ",")}`
						end,
					}),
					ui.show(function(): boolean
						return M.can_react(which(), session_of())
					end, ui.button {
						id = `reaction-add-more-{message_id}`,
						label = locale.t("ds.transcript.add_reaction"),
						tooltip = locale.s("ds.transcript.add_reaction"),
						w = 24,
						h = 24,
						p = 0,
						items = "center",
						justify = "center",
						rounded = "$radius.full",
						border = 1,
						border_color = "$border.subtle",
						bg = "#00000000",
						color = "$text.tertiary",
						hover = { bg = "$zeron.secondary.bg", color = "$text.primary" },
						active = { bg = "$pressed" },
						focus = control.ring,
						cursor = "pointer",
						on_click = function()
							M.toggle_picker(which(), message_id, session_of())
						end,
						ds.Icon { name = "plus", size = 12 },
					}),
				}),
				ui.show(picker_open, function(): Node
					local buttons: ContainerProps = {
						id = `reaction-picker-{message_id}`,
						class = "reaction-picker",
						px = "$space.1",
						py = "$space.1",
						gap = "$space.1",
						items = "center",
						rounded = "$radius.full",
						border = 1,
						border_color = "$border.subtle",
						bg = "$surface.raised",
						shadow = "$shadow.sm",
					}
					for _, item in M.QUICK_EMOJIS do
						table.insert(buttons, ui.button {
							id = `reaction-pick-{message_id}-{item.slug}`,
							label = item.emoji,
							w = 26,
							h = 26,
							p = 0,
							items = "center",
							justify = "center",
							rounded = "$radius.full",
							border = 0,
							bg = "#00000000",
							hover = { bg = "$hover" },
							active = { bg = "$pressed" },
							focus = control.ring,
							cursor = "pointer",
							on_click = function()
								M.close_picker()
								M.toggle(which(), message_id, item.emoji, session_of())
							end,
							ui.text {
								item.emoji,
								literal = true,
								text_size = "$font.size.sm",
							},
						})
					end
					table.insert(buttons, ui.button {
						id = `reaction-picker-close-{message_id}`,
						label = locale.t("common.close"),
						w = 22,
						h = 22,
						p = 0,
						items = "center",
						justify = "center",
						rounded = "$radius.full",
						border = 0,
						bg = "#00000000",
						color = "$text.tertiary",
						hover = { bg = "$hover", color = "$text.primary" },
						active = { bg = "$pressed" },
						focus = control.ring,
						cursor = "pointer",
						on_click = function()
							M.close_picker()
						end,
						ds.Icon { name = "close", size = 11 },
					})
					return ui.row(buttons)
				end),
			}
		end)
	end
end

return M
