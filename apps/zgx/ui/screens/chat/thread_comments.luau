--!strict
-- Comments are rendered alongside turns, never appended to the agent's message store.
local ds = require("@ds")
local locale = require("@ds/locale")
local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings = require("@app/screens/settings/store")
local shared = require("@app/screens/chat/shared")
local route = require("@app/screens/shell/route")
local boundary = require("@app/screens/shell/boundary")

local M = {}

export type ReplyTarget = {
	chat_id: string,
	org_id: string?,
	message_id: string,
	author: string,
	excerpt: string,
	selection: string?,
}

export type FocusRequest = {
	seq: number,
	chat_id: string,
	target: "inline" | "panel",
	at: number,
}

M.reply_target = ui.state("multiplayer_comment_reply_target", nil :: ReplyTarget?)
M.focus_input = ui.state("multiplayer_comment_focus_input", nil :: FocusRequest?)
local focus_seq = 0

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
		M.reply_target:set(nil)
	end
	last_signed_in = signed_in
	last_org = org
end)

local last_route_chat: string? = nil
ui.effect(function()
	local cur = route.current:get()
	local next_chat = if cur.name == "session" then cur.session else nil
	if last_route_chat ~= nil and next_chat ~= last_route_chat then
		local cur_target = M.reply_target:peek()
		if cur_target and cur_target.chat_id == last_route_chat then
			M.reply_target:set(nil)
		end
	end
	last_route_chat = next_chat
end)

function M.normalize_excerpt(text: string): string
	local collapsed = string.gsub(text, "%s+", " ")
	local trimmed = string.match(collapsed, "^%s*(.-)%s*$") or ""
	if trimmed == "" then
		return ""
	end
	local chars = utf8.len(trimmed)
	if chars and chars > 140 then
		local cut = utf8.offset(trimmed, 141)
		if cut then
			return string.sub(trimmed, 1, cut - 1) .. "…"
		end
	elseif not chars and #trimmed > 140 then
		return string.sub(trimmed, 1, 140) .. "…"
	end
	return trimmed
end

function M.message_summary(messages: any, message_id: string?): { author: string, excerpt: string }?
	if not messages or type(message_id) ~= "string" or message_id == "" then
		return nil
	end
	local _n = messages:len()
	local idx = messages:index_of("id", message_id)
	if not idx then
		return nil
	end
	local m = messages:at(idx)
	if not m then
		return nil
	end
	local author = if type(m.author_name) == "string" and m.author_name ~= ""
		then m.author_name
		elseif m.role == "user" then locale.s("ds.transcript.you")
		else (m.model or locale.s("ds.transcript.agent"))
	local raw = ""
	if type(m.copy) == "string" and m.copy ~= "" then
		raw = m.copy
	elseif type(m.text) == "string" and m.text ~= "" then
		raw = m.text
	elseif type(m.blocks) == "table" then
		local parts: { string } = {}
		for _, b in m.blocks do
			if b.kind == "text" and type(b.text) == "string" and b.text ~= "" then
				table.insert(parts, b.text)
			end
		end
		raw = table.concat(parts, " ")
	end
	return {
		author = author,
		excerpt = M.normalize_excerpt(raw),
	}
end

function M.viewer(id: string?, session: any): boolean
	if not id then return false end
	local share = multiplayer.share_for(id)
	local current = if session and session.id == id then session else nil
	if share ~= nil then
		return not (share.frozen or (current and current.frozen)) and share.role == "viewer"
	end
	if multiplayer.state:get() == "ready" and multiplayer.org_id:get() ~= nil then
		return false
	end
	return current ~= nil and not current.frozen and current.role == "viewer"
end

local function viewer_peek(id: string?, session: any): boolean
	if not id then return false end
	local share = multiplayer.peek_share_for(id)
	local current = if session and session.id == id then session else nil
	if share ~= nil then
		return not (share.frozen or (current and current.frozen)) and share.role == "viewer"
	end
	local feed = multiplayer.shares_now:peek()
	if feed and feed.state == "ready" and feed.org_id ~= nil then
		return false
	end
	return current ~= nil and not current.frozen and current.role == "viewer"
end

function M.can_comment(id: string?, session: any): boolean
	if not id or id == "" or not auth.signed_in:get() then
		return false
	end
	local share = multiplayer.share_for(id)
	if share ~= nil then
		return multiplayer.has_audience(share) or #multiplayer.comments_for(id) > 0
	end
	if multiplayer.state:get() == "ready" and multiplayer.org_id:get() ~= nil then
		return false
	end
	return session ~= nil and session.id == id and session.shared == true
end

local function can_comment_peek(id: string?, session: any): boolean
	if not id or id == "" or not auth.signed_in:peek() then
		return false
	end
	local share = multiplayer.peek_share_for(id)
	if share ~= nil then
		return multiplayer.has_audience(share) or #multiplayer.comments_for(id) > 0
	end
	local feed = multiplayer.shares_now:peek()
	if feed and feed.state == "ready" and feed.org_id ~= nil then
		return false
	end
	return session ~= nil and session.id == id and session.shared == true
end

function M.target_for(chat_id: string?, org_id: string?): ReplyTarget?
	local t = M.reply_target:get()
	if not t or not chat_id or chat_id == "" then
		return nil
	end
	if t.chat_id ~= chat_id or t.org_id ~= org_id then
		return nil
	end
	return t
end

function M.peek_target_for(chat_id: string?, org_id: string?): ReplyTarget?
	local t = M.reply_target:peek()
	if not t or not chat_id or chat_id == "" then
		return nil
	end
	if t.chat_id ~= chat_id or t.org_id ~= org_id then
		return nil
	end
	return t
end

function M.clear_target(chat_id: string?, message_id: string?)
	if chat_id == nil then
		M.reply_target:set(nil)
		return
	end
	local cur = M.reply_target:peek()
	if not cur or cur.chat_id ~= chat_id then
		return
	end
	if message_id ~= nil and cur.message_id ~= message_id then
		return
	end
	M.reply_target:set(nil)
end

function M.select_target(
	chat_id: string?,
	target: { message_id: string, who: string?, text: string?, selection: string? },
	session: any?
)
	if not chat_id or chat_id == "" then
		return
	end
	if type(target.message_id) ~= "string" or #target.message_id == 0 or #target.message_id > 128 then
		return
	end
	if not can_comment_peek(chat_id, session) then
		return
	end
	local is_viewer = viewer_peek(chat_id, session)
	if not is_viewer then
		local cur = route.current:peek()
		if cur.name ~= "session" or cur.session ~= chat_id then
			route.open_session(chat_id)
		end
	end
	local raw_sel = if type(target.selection) == "string" and target.selection ~= "" then M.normalize_excerpt(target.selection) else nil
	local excerpt = raw_sel or M.normalize_excerpt(target.text or "")
	M.reply_target:set({
		chat_id = chat_id,
		org_id = auth_org_peek(),
		message_id = target.message_id,
		author = target.who or "",
		excerpt = excerpt,
		selection = raw_sel,
	})
	if not is_viewer then
		local panel: any = boundary.load("@app/screens/panel")
		if panel and panel.show_notes then
			panel.show_notes()
		end
	end
	focus_seq += 1
	M.focus_input:set({
		seq = focus_seq,
		chat_id = chat_id,
		target = if is_viewer then "inline" else "panel",
		at = ui.now(),
	})
end

function M.can_review(share: multiplayer.ShareSummary?): boolean
	return share ~= nil and not share.frozen and (share.role == "owner" or share.role == "driver")
end

function M.review(comment: multiplayer.ChatComment, name: string)
	local id = comment.chat_id
	if not M.can_review(multiplayer.peek_share_for(id)) then return end
	for _, live in multiplayer.comments_for(id) do
		if live.id == comment.id and live.body == comment.body then
			local draft = shared.peek_text_of(id)
			local sep = if draft == "" then "" else "\n\n"
			local title = locale.s("multiplayer.notes.suggestion", { name = name })
			shared.set_draft_of(id, "text", draft .. sep .. "@zeron " .. title .. "\n" .. comment.body)
			if shared.showing() == id then shared.focus:add(1) end
			return
		end
	end
end

function M.anchor(messages: any): string?
	local n = messages:len()
	local last = if n > 0 then messages:at(n) else nil
	return if last and type(last.id) == "string" and #last.id > 0 and #last.id <= 128 then last.id else nil
end

function M.rows(which: () -> string?, messages: any): (string) -> Node
	local groups = ui.computed(function(): { [string]: { multiplayer.ChatComment } }
		local id = which()
		local out: { [string]: { multiplayer.ChatComment } } = {}
		if not multiplayer.share_for(id) then return out end
		local _all = messages:get()
		local fallback = M.anchor(messages) or ""
		for _, c in multiplayer.comments_for(id) do
			if c.chat_id ~= id then continue end
			local anchor = c.reply_to_message_id
			local key: string? = nil
			if type(anchor) == "string" and anchor ~= "" then
				if messages:index_of("id", anchor) ~= nil then
					key = anchor
				end
			else
				key = fallback
			end
			if key ~= nil then
				out[key] = out[key] or {}
				table.insert(out[key], c)
			end
		end
		return out
	end)
	return function(key: string): Node
		local entries = ui.computed(function(): { multiplayer.ChatComment }
			return groups:get()[key] or {}
		end)
		return ui.each(entries, function(c: multiplayer.ChatComment): Node
			return ui.presence(function(): string
				local author = multiplayer.resolve_member(c.author_user_id, settings.members:get(), auth.user:get())
				return `{author.name}:{tostring(M.can_review(multiplayer.share_for(c.chat_id)))}`
			end, function(): Node
				local author = multiplayer.resolve_member(c.author_user_id, settings.members:peek(), auth.user:peek())
				local review = M.can_review(multiplayer.peek_share_for(c.chat_id))
				return ui.column {
					id = `thread-comment-{c.id}`,
					w_full = true,
					pt = "$space.3",
					ds.CommentCard {
						author = { id = author.user_id, name = author.name, src = author.avatar },
						at = multiplayer.parse_timestamp(c.created_at),
						body = c.body,
						mine = author.you == true,
						edited = c.edited_at ~= nil and c.edited_at ~= false and c.edited_at ~= "",
						badge = ui.text { locale.t("multiplayer.notes.comment"), text_size = "$font.size.xs", color = "$text.tertiary" },
						actions = if review then { {
							id = `thread-review-{c.id}`,
							icon = "pen",
							label = locale.t("multiplayer.notes.review"),
							on_click = function() M.review(c, author.name) end,
						} } else {},
					},
				}
			end)
		end, {
			key = function(c: multiplayer.ChatComment): string
				return `{c.chat_id}:{c.id}:{tostring(c.edited_at)}:{c.body}`
			end,
		})
	end
end

return M
