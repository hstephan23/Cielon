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

export type JumpRequest = {
	seq: number,
	chat_id: string,
	comment_id: string?,
	message_id: string?,
	org_id: string?,
	at: number?,
}

export type HighlightState = {
	seq: number,
	chat_id: string,
	org_id: string?,
	message_id: string?,
	comment_id: string?,
}

M.reply_target = ui.state("multiplayer_comment_reply_target", nil :: ReplyTarget?)
M.focus_input = ui.state("multiplayer_comment_focus_input", nil :: FocusRequest?)
M.jump_request = route.link_target
M.highlight = ui.state("multiplayer_comment_highlight", { seq = 0 } :: {
	seq: number,
	chat_id: string?,
	org_id: string?,
	message_id: string?,
	comment_id: string?,
})
local focus_seq = 0
local highlight_gen = 0
local bind_jump_seq = 0
local comment_refs: { [string]: { [string]: Ref } } = {}

local last_cleared = 0
ui.effect(function()
	local req = M.jump_request:get()
	local cleared = if req and type(req.cleared) == "number" then req.cleared else 0
	if req and req.seq == 0 and cleared ~= last_cleared then
		last_cleared = cleared
		highlight_gen += 1
		M.highlight:set({ seq = 0 })
	end
end)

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
		route.clear_link_target()
		highlight_gen += 1
		M.highlight:set({ seq = 0 })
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
		local cur_hl = M.highlight:peek()
		if cur_hl and cur_hl.chat_id and cur_hl.chat_id ~= next_chat then
			highlight_gen += 1
			M.highlight:set({ seq = 0 })
		end
		local cur_jump = M.jump_request:peek()
		if cur_jump and cur_jump.chat_id and cur_jump.chat_id ~= next_chat then
			route.clear_link_target()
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

function M.jump_to_message(chat_id: string?, message_id: string?)
	if not chat_id or chat_id == "" or type(message_id) ~= "string" or message_id == "" then
		return
	end
	route.request_link_target({
		chat_id = chat_id,
		message_id = message_id,
		org_id = auth_org_peek(),
	})
end

function M.comment_rect(chat_id: string?, comment_id: string?): { y: number?, height: number? }?
	if not chat_id or not comment_id then
		return nil
	end
	local by_chat = comment_refs[chat_id]
	local r = if by_chat then by_chat[comment_id] else nil
	local el = if r then r:peek() else nil
	if not el or el.y == nil or el.height == nil then
		return nil
	end
	return { y = el.y, height = el.height }
end

function M.highlighted_message(chat_id: string?): string?
	if not chat_id or chat_id == "" then
		return nil
	end
	local hl = M.highlight:get()
	if not hl or hl.chat_id ~= chat_id or not hl.message_id then
		return nil
	end
	if hl.org_id ~= nil and hl.org_id ~= auth_org_get() then
		return nil
	end
	return hl.message_id
end

function M.is_comment_highlighted(chat_id: string?, comment_id: string?): boolean
	if not chat_id or chat_id == "" or not comment_id or comment_id == "" then
		return false
	end
	local hl = M.highlight:get()
	if not hl or hl.chat_id ~= chat_id or hl.comment_id ~= comment_id then
		return false
	end
	if hl.org_id ~= nil and hl.org_id ~= auth_org_get() then
		return false
	end
	return true
end

function M.bind_jump(
	which: () -> string?,
	messages: any,
	session_fn: () -> any
): State<{ seq: number, id: string, comment_id: string? }?>
	bind_jump_seq += 1
	local scroll_to = ui.state(
		`multiplayer_comment_scroll_{bind_jump_seq}`,
		nil :: { seq: number, id: string, comment_id: string? }?
	)
	local handled_seq = 0
	local scroll_seq = 0
	local last_chat: string? = nil

	local function activate_highlight(chat_id: string, org_id: string?, message_id: string?, comment_id: string?)
		highlight_gen += 1
		local gen = highlight_gen
		M.highlight:set({
			seq = gen,
			chat_id = chat_id,
			org_id = org_id,
			message_id = message_id,
			comment_id = comment_id,
		})
		ui.after(4500, function()
			if highlight_gen == gen then
				M.highlight:set({ seq = 0 })
			end
		end)
	end

	local function fire_scroll(message_id: string, comment_id: string?)
		scroll_seq += 1
		scroll_to:set({ seq = scroll_seq, id = message_id, comment_id = comment_id })
	end

	ui.effect(function()
		local id = which()
		if id ~= last_chat then
			last_chat = id
			scroll_to:set(nil)
		end
		local req = M.jump_request:get()
		if not req or req.seq == 0 or req.seq == handled_seq or not id or req.chat_id ~= id then
			return
		end
		local cur_org = auth_org_get()
		local signed_in = auth.signed_in:get()
		if req.org_id ~= nil then
			if not signed_in or cur_org ~= req.org_id then
				route.clear_link_target()
				return
			end
		end
		local sess = session_fn()
		if not sess or sess.id ~= id or sess.state == "loading" then
			return
		end
		if sess.state == "missing" or sess.state == "offline" then
			handled_seq = req.seq
			return
		end
		-- Only subscribe to message list length & feeds once an active target exists.
		local _n = messages:len()

		local comment_id = req.comment_id
		local message_id = req.message_id
		if comment_id and comment_id ~= "" then
			local cfeed = multiplayer.comments_now:get()
			local found_comment: multiplayer.ChatComment? = nil
			for _, c in multiplayer.comments_for(id) do
				if c.id == comment_id then
					found_comment = c
					break
				end
			end
			if found_comment then
				handled_seq = req.seq
				local explicit_anchor = if type(found_comment.reply_to_message_id) == "string"
					and found_comment.reply_to_message_id ~= ""
					then found_comment.reply_to_message_id
					else nil
				local anchor = explicit_anchor or message_id
				if anchor and messages:index_of("id", anchor) ~= nil then
					fire_scroll(anchor, found_comment.id)
					activate_highlight(id, cur_org, nil, found_comment.id)
				elseif explicit_anchor == nil then
					local latest = M.anchor(messages)
					if latest then
						fire_scroll(latest, found_comment.id)
					end
					activate_highlight(id, cur_org, nil, found_comment.id)
				else
					-- Anchored comment whose message is not loaded: open Team Notes and highlight it there
					-- rather than silently scrolling to an unrelated message.
					local panel: any = boundary.load("@app/screens/panel")
					if panel and panel.show_notes then
						panel.show_notes()
					end
					activate_highlight(id, cur_org, nil, found_comment.id)
				end
				return
			end

			-- Inline @person transcript mentions encode messageId in commentId.
			if messages:index_of("id", comment_id) ~= nil then
				handled_seq = req.seq
				fire_scroll(comment_id, nil)
				activate_highlight(id, cur_org, comment_id, nil)
				return
			end

			local cstate = multiplayer.comments_state:get()
			local share = multiplayer.share_for(id)
			local waiting_for_comments = cstate == "loading"
				or (share ~= nil and cfeed.chat_id ~= id and cstate ~= "failed" and cstate ~= "unavailable")
				or (cfeed.chat_id == id and cstate == "idle")
			if waiting_for_comments then
				return
			end

			handled_seq = req.seq
			if message_id and message_id ~= "" and messages:index_of("id", message_id) ~= nil then
				fire_scroll(message_id, nil)
				activate_highlight(id, cur_org, message_id, nil)
			else
				highlight_gen += 1
				M.highlight:set({ seq = 0 })
			end
			return
		end

		handled_seq = req.seq
		if message_id and message_id ~= "" and messages:index_of("id", message_id) ~= nil then
			fire_scroll(message_id, nil)
			activate_highlight(id, cur_org, message_id, nil)
		else
			highlight_gen += 1
			M.highlight:set({ seq = 0 })
		end
	end)

	return scroll_to
end

function M.rows(which: () -> string?, messages: any): (string) -> Node
	local groups = ui.computed(function(): { [string]: { multiplayer.ChatComment } }
		local id = which()
		local out: { [string]: { multiplayer.ChatComment } } = {}
		if not multiplayer.share_for(id) then return out end
		local list = multiplayer.comments_for(id)
		if #list == 0 then return out end
		local _n = messages:len()
		local fallback: string? = nil
		for _, c in list do
			if c.chat_id ~= id then continue end
			local anchor = c.reply_to_message_id
			local key: string? = nil
			if type(anchor) == "string" and anchor ~= "" then
				if messages:index_of("id", anchor) ~= nil then
					key = anchor
				end
			else
				if fallback == nil then
					fallback = M.anchor(messages) or ""
				end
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
				local function is_highlighted(): boolean
					return M.is_comment_highlighted(c.chat_id, c.id)
				end
				local card_ref = ui.ref()
				local by_chat = comment_refs[c.chat_id]
				if not by_chat then
					by_chat = {}
					comment_refs[c.chat_id] = by_chat
				end
				by_chat[c.id] = card_ref
				ui.on_cleanup(function()
					local map = comment_refs[c.chat_id]
					if map and map[c.id] == card_ref then
						map[c.id] = nil
						if next(map) == nil then
							comment_refs[c.chat_id] = nil
						end
					end
				end)
				return ui.column {
					id = `thread-comment-{c.id}`,
					ref = card_ref,
					w_full = true,
					pt = "$space.3",
					ui.div {
						w_full = true,
						relative = true,
						rounded = "$radius.md",
						bg = function(): string
							return if is_highlighted() then "$zeron.tone.accent.wash" else "#00000000"
						end,
						ui.show(is_highlighted, ui.div {
							id = `comment-highlight-{c.id}`,
							class = "comment-highlighted",
							absolute = true,
							left = 0,
							right = 0,
							top = 0,
							bottom = 0,
							rounded = "$radius.md",
							border = 1,
							border_color = "$zeron.tone.accent.edge",
							pointer_events = "none",
						}),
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
