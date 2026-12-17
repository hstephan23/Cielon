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

-- Centralized agent mention alias so generated prompts integrate cleanly across aliases.
M.AGENT_MENTION = "@cielon"

export type ReplyTarget = {
	seq: number?,
	chat_id: string,
	org_id: string?,
	kind: "message" | "code" | "diff" | "preview",
	message_id: string?,
	author: string,
	excerpt: string,
	selection: string?,
	draft_body: string?,
	anchor: multiplayer.CommentAnchor,
}

export type StagedReview = {
	comment_id: string,
	author: string,
	base_request_message_id: string?,
	proposal_id: string?,
	proposal_title: string?,
	acknowledge_stale: boolean?,
	expected_rev_seq: number?,
	reviewed_room_head_seq: number?,
	reviewed_intervening_messages: number?,
	reviewed_conflict_files: { string }?,
	reviewed_conflict_proposal_ids: { string }?,
	org_id: string?,
	user_id: string?,
}

export type PendingReviewResult = {
	comment_id: string,
	request_message_id: string,
	base_request_message_id: string,
	proposal_id: string?,
	acknowledge_stale: boolean?,
	expected_rev_seq: number?,
	reviewed_room_head_seq: number?,
	reviewed_conflict_files: { string }?,
	reviewed_conflict_proposal_ids: { string }?,
	queued: boolean,
	request_linked: boolean,
	request_linking: boolean?,
	request_failed: boolean?,
	result_linking: boolean?,
	result_failed: boolean?,
	org_id: string?,
	user_id: string?,
}

export type StagedProposalCheck = {
	ok: boolean,
	reason: string?,
	message: string?,
	can_rereview: boolean?,
	acknowledge_stale: boolean?,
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
M.staged_review = ui.state("multiplayer_comment_staged_review", {} :: { [string]: StagedReview })
M.pending_review_results = ui.state("multiplayer_comment_pending_review_results", {} :: { [string]: { PendingReviewResult } })
M.proposal_link_errors = ui.state("multiplayer_proposal_link_errors", {} :: { [string]: string })
M.jump_request = route.link_target
M.highlight = ui.state("multiplayer_comment_highlight", { seq = 0 } :: {
	seq: number,
	chat_id: string?,
	org_id: string?,
	message_id: string?,
	comment_id: string?,
})
local focus_seq = 0
local reply_target_seq = 0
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

local function auth_user_get(): string?
	local a = auth.account:get() :: any
	local u = if type(a) == "table" then a.user else nil
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function auth_user_peek(): string?
	local a = auth.account:peek() :: any
	local u = if type(a) == "table" then a.user else nil
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local last_org: string? = nil
local last_user: string? = nil
local last_signed_in = false
local staged_review_stash: { [string]: { [string]: StagedReview } } = {}
local function identity_stash_key(org: string?, uid: string?, signed_in: boolean): string
	return `{org or ""}|{uid or ""}|{if signed_in then "in" else "out"}`
end
ui.effect(function()
	local signed_in = auth.signed_in:get()
	local org = auth_org_get()
	local uid = auth_user_get()
	local changed = (last_signed_in and not signed_in)
		or (last_org ~= nil and org ~= last_org)
		or (last_user ~= nil and uid ~= last_user)
	local next_key = identity_stash_key(org, uid, signed_in)
	if changed then
		local prev_key = identity_stash_key(last_org, last_user, last_signed_in)
		local cur_staged = M.staged_review:peek()
		if next(cur_staged) ~= nil and (last_signed_in or last_user ~= nil or last_org ~= nil) then
			staged_review_stash[prev_key] = table.clone(cur_staged)
		else
			staged_review_stash[prev_key] = nil
		end
		M.reply_target:set(nil)
		M.staged_review:set(if signed_in and staged_review_stash[next_key] then table.clone(staged_review_stash[next_key]) else {})
		M.pending_review_results:set({})
		M.proposal_link_errors:set({})
		route.clear_link_target()
		highlight_gen += 1
		M.highlight:set({ seq = 0 })
	elseif not last_signed_in and signed_in and staged_review_stash[next_key] ~= nil and next(M.staged_review:peek()) == nil then
		M.staged_review:set(table.clone(staged_review_stash[next_key]))
	end
	last_signed_in = signed_in
	last_org = org
	last_user = uid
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
M.can_comment_peek = can_comment_peek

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

function M.anchor_headline(anchor: multiplayer.CommentAnchor): string
	if anchor.kind == "code" then
		local path = anchor.file_path or ""
		local start_line = anchor.start_line or 1
		local lines = if anchor.end_line and anchor.end_line > start_line
			then `L{start_line}-L{anchor.end_line}`
			else `L{start_line}`
		return locale.s("multiplayer.notes.anchor_code", { path = path, lines = lines })
	elseif anchor.kind == "diff" then
		local path = anchor.file_path or ""
		local start_line = anchor.start_line or 1
		local lines = if anchor.end_line and anchor.end_line > start_line
			then `L{start_line}-L{anchor.end_line}`
			else `L{start_line}`
		return locale.s("multiplayer.notes.anchor_diff", { path = path, lines = lines })
	elseif anchor.kind == "preview" then
		local target = anchor.label or anchor.selector or anchor.url or anchor.preview_id or "preview"
		return locale.s("multiplayer.notes.anchor_preview", { target = target })
	end
	return anchor.message_id or ""
end

function M.consume_target_draft(chat_id: string?, seq: number?): string?
	local cur = M.reply_target:peek()
	if not cur or cur.chat_id ~= chat_id or (seq ~= nil and cur.seq ~= seq) then
		return nil
	end
	local body = cur.draft_body
	if type(body) ~= "string" or body == "" then
		return nil
	end
	local next_t = table.clone(cur)
	next_t.draft_body = nil
	M.reply_target:set(next_t)
	return body
end

function M.select_target(
	chat_id: string?,
	target: {
		message_id: string,
		who: string?,
		text: string?,
		selection: string?,
		start_offset: number?,
		end_offset: number?,
		revision: string?,
	},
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
	local start_off = target.start_offset
	local end_off = target.end_offset
	if start_off == nil and type(target.selection) == "string" and target.selection ~= "" and type(target.text) == "string" and target.text ~= "" then
		local s, e = string.find(target.text, target.selection, 1, true)
		if s and e then
			start_off = s - 1
			end_off = e
		end
	end
	local anchor: multiplayer.CommentAnchor = {
		kind = "message",
		message_id = target.message_id,
		excerpt = if excerpt ~= "" then excerpt else nil,
		start_offset = start_off,
		end_offset = end_off,
		revision = target.revision,
	}
	reply_target_seq += 1
	M.reply_target:set({
		seq = reply_target_seq,
		chat_id = chat_id,
		org_id = auth_org_peek(),
		kind = "message",
		message_id = target.message_id,
		author = target.who or "",
		excerpt = excerpt,
		selection = raw_sel,
		anchor = anchor,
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

local function is_safe_relative_anchor_path(path: string?): boolean
	if type(path) ~= "string" or path == "" then
		return false
	end
	local norm = string.gsub(path, "\\", "/")
	if string.sub(norm, 1, 1) == "/" or string.sub(norm, 1, 1) == "~" or string.match(norm, "^[A-Za-z]:") or string.find(norm, "//", 1, true) then
		return false
	end
	for seg in string.gmatch(norm, "[^/]+") do
		if seg == ".." or seg == "." then
			return false
		end
	end
	return true
end

function M.select_anchor(
	chat_id: string?,
	anchor: multiplayer.CommentAnchor,
	label: string?,
	session: any?,
	opts: { draft_body: string? }?
): boolean
	if not chat_id or chat_id == "" or type(anchor) ~= "table" then
		return false
	end
	if (anchor.kind == "code" or anchor.kind == "diff") and not is_safe_relative_anchor_path(anchor.file_path) then
		return false
	end
	if anchor.kind == "preview" then
		local has_id = type(anchor.preview_id) == "string" and anchor.preview_id ~= ""
		local has_url = type(anchor.url) == "string" and anchor.url ~= ""
		if not has_id and not has_url then
			return false
		end
	end
	if not can_comment_peek(chat_id, session) then
		return false
	end
	local is_viewer = viewer_peek(chat_id, session)
	if not is_viewer then
		local cur = route.current:peek()
		if cur.name ~= "session" or cur.session ~= chat_id then
			route.open_session(chat_id)
		end
	end
	local cloned = table.clone(anchor)
	if type(cloned.excerpt) == "string" and cloned.excerpt ~= "" then
		cloned.excerpt = M.normalize_excerpt(cloned.excerpt)
	end
	local heading = if type(label) == "string" and label ~= "" then label else M.anchor_headline(cloned)
	local raw_draft = if opts and type(opts.draft_body) == "string" then string.match(opts.draft_body, "^%s*(.-)%s*$") else nil
	local draft_body = if type(raw_draft) == "string" and raw_draft ~= "" then raw_draft else nil
	reply_target_seq += 1
	M.reply_target:set({
		seq = reply_target_seq,
		chat_id = chat_id,
		org_id = auth_org_peek(),
		kind = cloned.kind,
		message_id = if cloned.kind == "message" then cloned.message_id else nil,
		author = heading,
		excerpt = cloned.excerpt or "",
		selection = nil,
		draft_body = draft_body,
		anchor = cloned,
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
	return true
end

function M.is_resolved(comment: multiplayer.ChatComment): boolean
	return comment.resolved_at ~= nil and comment.resolved_at ~= "" and comment.resolved_at ~= false
end

function M.can_resolve(comment: multiplayer.ChatComment, share: multiplayer.ShareSummary?, my_id: string?): boolean
	if share == nil or share.frozen == true then
		return false
	end
	if share.role == "owner" or share.role == "driver" then
		return true
	end
	return my_id ~= nil and my_id ~= "" and comment.author_user_id == my_id
end

function M.can_review(share: multiplayer.ShareSummary?): boolean
	return share ~= nil and not share.frozen and (share.role == "owner" or share.role == "driver")
end

function M.staged_review_for(chat_id: string?): StagedReview?
	if not chat_id or chat_id == "" then
		return nil
	end
	local all = M.staged_review:get()
	local entry = all[chat_id]
	if not entry then
		return nil
	end
	local cur_org = auth_org_get()
	local cur_user = auth_user_get()
	if (entry.org_id ~= nil and entry.org_id ~= cur_org)
		or (entry.user_id ~= nil and entry.user_id ~= cur_user)
	then
		return nil
	end
	return entry
end

function M.clear_staged_review(chat_id: string?)
	if not chat_id or chat_id == "" then
		return
	end
	local all = M.staged_review:peek()
	if all[chat_id] ~= nil then
		local next_all = table.clone(all)
		next_all[chat_id] = nil
		M.staged_review:set(next_all)
	end
end

function M.take_staged_review(chat_id: string?): StagedReview?
	if not chat_id or chat_id == "" then
		return nil
	end
	local all = M.staged_review:peek()
	local entry = all[chat_id]
	if not entry then
		return nil
	end
	local cur_org = auth_org_peek()
	local cur_user = auth_user_peek()
	local next_all = table.clone(all)
	next_all[chat_id] = nil
	M.staged_review:set(next_all)
	if (entry.org_id ~= nil and entry.org_id ~= cur_org)
		or (entry.user_id ~= nil and entry.user_id ~= cur_user)
	then
		return nil
	end
	return entry
end

function M.restore_staged_review(chat_id: string?, entry: StagedReview?)
	if not chat_id or chat_id == "" or not entry then
		return
	end
	local cur_org = auth_org_peek()
	local cur_user = auth_user_peek()
	if (entry.org_id ~= nil and entry.org_id ~= cur_org)
		or (entry.user_id ~= nil and entry.user_id ~= cur_user)
	then
		return
	end
	local next_all = table.clone(M.staged_review:peek())
	next_all[chat_id] = entry
	M.staged_review:set(next_all)
end

local proposal_helpers: {
	analyze: ((proposal: multiplayer.SessionProposal, all: { multiplayer.SessionProposal }, room_head: number, messages: any) -> any)?,
	open_tab: ((chat_id: string, proposal_id: string) -> ())?,
	error_message: ((err: any) -> string)?,
} = {}

function M.register_proposal_helpers(helpers: {
	analyze: ((proposal: multiplayer.SessionProposal, all: { multiplayer.SessionProposal }, room_head: number, messages: any) -> any)?,
	open_tab: ((chat_id: string, proposal_id: string) -> ())?,
	error_message: ((err: any) -> string)?,
})
	proposal_helpers = helpers
end

local function set_proposal_link_error(proposal_id: string?, msg: string?)
	if not proposal_id or proposal_id == "" then
		return
	end
	local next_errs = table.clone(M.proposal_link_errors:peek())
	next_errs[proposal_id] = msg
	M.proposal_link_errors:set(next_errs)
end

function M.clear_proposal_link_error(proposal_id: string?)
	set_proposal_link_error(proposal_id, nil)
end

local function sorted_key(list: { string }?): string
	if not list or #list == 0 then
		return ""
	end
	local copy = table.clone(list)
	table.sort(copy)
	return table.concat(copy, ",")
end

function M.check_staged_proposal_send(
	chat_id: string?,
	messages: any,
	override_staged: StagedReview?,
	reactive: boolean?
): StagedProposalCheck
	if not chat_id or chat_id == "" then
		return { ok = true }
	end
	local staged = override_staged
		or (if reactive then M.staged_review_for(chat_id) else M.staged_review:peek()[chat_id])
	if not staged or not staged.proposal_id or staged.proposal_id == "" then
		return { ok = true }
	end
	local cur_org = if reactive then auth_org_get() else auth_org_peek()
	local cur_user = if reactive then auth_user_get() else auth_user_peek()
	if (staged.org_id ~= nil and staged.org_id ~= cur_org)
		or (staged.user_id ~= nil and staged.user_id ~= cur_user)
	then
		return {
			ok = false,
			reason = "scope_changed",
			message = locale.s("multiplayer.proposals.staged_blocked_permission"),
			can_rereview = false,
		}
	end
	local share = if reactive then multiplayer.share_for(chat_id) else multiplayer.peek_share_for(chat_id)
	if not M.can_review(share) then
		return {
			ok = false,
			reason = "permission_changed",
			message = locale.s("multiplayer.proposals.staged_blocked_permission"),
			can_rereview = share ~= nil,
		}
	end
	local feed = if reactive then multiplayer.proposals_now:get() else multiplayer.peek_proposals_feed()
	local pstate = if reactive then multiplayer.proposals_state:get() else multiplayer.proposals_state:peek()
	if pstate ~= "ready"
		or not feed
		or feed.chat_id ~= chat_id
		or (cur_org ~= nil and feed.org_id ~= nil and feed.org_id ~= cur_org)
	then
		return {
			ok = false,
			reason = "proposals_unavailable",
			message = locale.s("multiplayer.proposals.staged_blocked_unavailable"),
			can_rereview = true,
		}
	end
	local all_proposals = if reactive then multiplayer.proposals_for(chat_id) else multiplayer.peek_proposals_for(chat_id)
	local live: multiplayer.SessionProposal? = nil
	for _, p in all_proposals do
		if p.id == staged.proposal_id then
			live = p
			break
		end
	end
	if not live then
		return {
			ok = false,
			reason = "not_found",
			message = locale.s("multiplayer.proposals.staged_blocked_rev"),
			can_rereview = true,
		}
	end
	if live.status == "declined" then
		return {
			ok = false,
			reason = "declined",
			message = locale.s("multiplayer.proposals.staged_blocked_declined"),
			can_rereview = true,
		}
	end
	if live.status == "applied" then
		return {
			ok = false,
			reason = "applied",
			message = locale.s("multiplayer.proposals.staged_blocked_applied"),
			can_rereview = true,
		}
	end
	local live_rev = live.rev_seq or live.seq
	if staged.expected_rev_seq ~= nil and live_rev ~= staged.expected_rev_seq then
		return {
			ok = false,
			reason = "rev_changed",
			message = locale.s("multiplayer.proposals.staged_blocked_rev"),
			can_rereview = true,
		}
	end
	local live_head = if reactive
		then multiplayer.proposals_room_head_seq(chat_id)
		else multiplayer.peek_proposals_room_head_seq(chat_id)
	if reactive and messages ~= nil then
		pcall(function()
			if type(messages.len) == "function" then
				local _ = messages:len()
			end
		end)
	end
	local stale_info: any = if proposal_helpers.analyze
		then proposal_helpers.analyze(live, all_proposals, live_head, messages)
		else {
			stale_base = type(live.base_head_seq) == "number" and live_head > live.base_head_seq,
			current_room_head_seq = live_head,
			intervening_messages = 0,
			conflicting_files = {},
			conflicting_proposal_ids = {},
			has_conflict = false,
			needs_ack = type(live.base_head_seq) == "number" and live_head > live.base_head_seq,
		}
	if staged.reviewed_conflict_files ~= nil then
		if sorted_key(stale_info.conflicting_files) ~= sorted_key(staged.reviewed_conflict_files) then
			return {
				ok = false,
				reason = "conflicts_changed",
				message = locale.s("multiplayer.proposals.staged_blocked_conflict"),
				can_rereview = true,
			}
		end
	end
	if staged.reviewed_conflict_proposal_ids ~= nil then
		if sorted_key(stale_info.conflicting_proposal_ids) ~= sorted_key(staged.reviewed_conflict_proposal_ids) then
			return {
				ok = false,
				reason = "conflicts_changed",
				message = locale.s("multiplayer.proposals.staged_blocked_conflict"),
				can_rereview = true,
			}
		end
	end
	if staged.reviewed_room_head_seq ~= nil and live_head ~= staged.reviewed_room_head_seq then
		return {
			ok = false,
			reason = "source_moved",
			message = locale.s("multiplayer.proposals.staged_blocked_moved"),
			can_rereview = true,
		}
	end
	if staged.reviewed_intervening_messages ~= nil and stale_info.intervening_messages ~= staged.reviewed_intervening_messages then
		return {
			ok = false,
			reason = "source_moved",
			message = locale.s("multiplayer.proposals.staged_blocked_moved"),
			can_rereview = true,
		}
	end
	if stale_info.needs_ack and not staged.acknowledge_stale then
		return {
			ok = false,
			reason = if stale_info.has_conflict then "conflicts_changed" else "source_moved",
			message = if stale_info.has_conflict
				then locale.s("multiplayer.proposals.staged_blocked_conflict")
				else locale.s("multiplayer.proposals.staged_blocked_moved"),
			can_rereview = true,
		}
	end
	return { ok = true, acknowledge_stale = true }
end

function M.staged_review_link(chat_id: string?, messages: any): ds.ComposerReviewLink?
	if not chat_id or chat_id == "" then
		return nil
	end
	local staged = M.staged_review_for(chat_id)
	if not staged then
		return nil
	end
	local label = M.staged_review_label(staged)
	local on_clear = function()
		M.clear_staged_review(chat_id)
	end
	if staged.proposal_id and staged.proposal_id ~= "" then
		local pid = staged.proposal_id
		local check = M.check_staged_proposal_send(chat_id, messages, staged, true)
		if not check.ok then
			return {
				label = label,
				on_clear = on_clear,
				warning = check.message,
				action_label = if check.can_rereview then locale.s("multiplayer.proposals.rereview_btn") else nil,
				on_action = if check.can_rereview then function()
					if proposal_helpers.open_tab then
						proposal_helpers.open_tab(chat_id, pid)
					else
						local proposals_mod: any = boundary.load("@app/screens/chat/proposals")
						if proposals_mod and proposals_mod.open_proposals_tab then
							proposals_mod.open_proposals_tab(chat_id, pid)
						end
					end
				end else nil,
				clear_label = locale.s("multiplayer.proposals.unlink_btn"),
			}
		end
	end
	return {
		label = label,
		on_clear = on_clear,
	}
end

function M.proposal_apply_binding(staged: StagedReview?): { [string]: any }?
	if not staged or not staged.proposal_id or staged.proposal_id == "" then
		return nil
	end
	return {
		proposal_id = staged.proposal_id,
		expected_rev_seq = staged.expected_rev_seq or 0,
		reviewed_room_head_seq = staged.reviewed_room_head_seq,
		reviewed_conflict_files = if staged.reviewed_conflict_files then table.clone(staged.reviewed_conflict_files) else {},
		reviewed_conflict_proposal_ids = if staged.reviewed_conflict_proposal_ids then table.clone(staged.reviewed_conflict_proposal_ids) else {},
		acknowledge_stale = staged.acknowledge_stale == true,
	}
end

function M.staged_review_label(staged: StagedReview): string
	if staged.proposal_id and staged.proposal_id ~= "" then
		return locale.s("multiplayer.proposals.applying_proposal", {
			title = staged.proposal_title or staged.proposal_id,
		})
	end
	return locale.s("multiplayer.notes.reviewing_note", { name = staged.author })
end

local function is_permanent_review_link_error(err: any): boolean
	local s = string.lower(tostring(err or ""))
	return string.find(s, "forbidden", 1, true) ~= nil
		or string.find(s, "not_found", 1, true) ~= nil
		or string.find(s, "frozen", 1, true) ~= nil
		or string.find(s, "stale_review_request", 1, true) ~= nil
		or string.find(s, "stale_proposal_apply", 1, true) ~= nil
		or string.find(s, "proposal_declined", 1, true) ~= nil
		or string.find(s, "proposal_request_conflict", 1, true) ~= nil
		or string.find(s, "stale_proposal", 1, true) ~= nil
		or string.find(s, "stale_base", 1, true) ~= nil
		or string.find(s, "proposal_conflict", 1, true) ~= nil
		or string.find(s, "already_applied", 1, true) ~= nil
		or string.find(s, "stale", 1, true) ~= nil
end

local function update_pending_review_list(chat_id: string, mutate: (list: { PendingReviewResult }) -> { PendingReviewResult })
	local cur_all = M.pending_review_results:peek()
	local cur_list = cur_all[chat_id] or {}
	local next_list = mutate(table.clone(cur_list))
	local next_all = table.clone(cur_all)
	if #next_list == 0 then
		next_all[chat_id] = nil
	else
		next_all[chat_id] = next_list
	end
	M.pending_review_results:set(next_all)
end

local function patch_pending_entry(
	chat_id: string,
	comment_id: string,
	request_message_id: string,
	transform: (entry: PendingReviewResult) -> PendingReviewResult?
)
	update_pending_review_list(chat_id, function(list)
		local out: { PendingReviewResult } = {}
		for _, item in list do
			if item.comment_id == comment_id and item.request_message_id == request_message_id then
				local updated = transform(table.clone(item))
				if updated then
					table.insert(out, updated)
				end
			else
				table.insert(out, item)
			end
		end
		return out
	end)
end

local function dispatch_request_link(chat_id: string, entry: PendingReviewResult)
	local cid = entry.comment_id
	local req_id = entry.request_message_id
	local prev_req = entry.base_request_message_id
	local proposal_id = entry.proposal_id
	local expected_org = entry.org_id
	local expected_user = entry.user_id
	patch_pending_entry(chat_id, cid, req_id, function(it)
		it.request_linking = true
		it.request_failed = nil
		return it
	end)
	local ok = pcall(function()
		local call = if proposal_id and proposal_id ~= ""
			then multiplayer.update_proposal(chat_id, proposal_id, {
				action = "link_apply",
				applied_request_message_id = req_id,
				-- Pre-dispatch check already verified head/conflicts/acknowledgment right before send;
				-- pass acknowledge_stale = true with the exact reviewed conflict set so the send itself
				-- advancing roomHead never causes a false 409 stale_base while competing conflicts still reject.
				acknowledge_stale = true,
				acknowledged_room_head_seq = entry.reviewed_room_head_seq,
				acknowledged_conflict_files = entry.reviewed_conflict_files,
				acknowledged_conflict_proposal_ids = entry.reviewed_conflict_proposal_ids,
				expected_rev_seq = entry.expected_rev_seq,
			})
			else multiplayer.link_comment_review(chat_id, cid, {
				request_message_id = req_id,
				previous_request_message_id = prev_req,
			})
		call:after(function()
			if (expected_org ~= nil and auth_org_peek() ~= expected_org)
				or (expected_user ~= nil and auth_user_peek() ~= expected_user)
			then
				return
			end
			if proposal_id and proposal_id ~= "" then
				set_proposal_link_error(proposal_id, nil)
			end
			patch_pending_entry(chat_id, cid, req_id, function(it)
				it.request_linked = true
				it.request_linking = nil
				it.request_failed = nil
				return it
			end)
		end, function(err: any)
			if (expected_org ~= nil and auth_org_peek() ~= expected_org)
				or (expected_user ~= nil and auth_user_peek() ~= expected_user)
			then
				return
			end
			patch_pending_entry(chat_id, cid, req_id, function(it)
				if is_permanent_review_link_error(err) then
					if proposal_id and proposal_id ~= "" then
						local msg = if proposal_helpers.error_message
							then proposal_helpers.error_message(err)
							else locale.s("multiplayer.proposals.error_generic")
						set_proposal_link_error(proposal_id, msg)
					end
					return nil
				end
				it.request_linking = nil
				it.request_failed = true
				return it
			end)
		end)
	end)
	if not ok then
		patch_pending_entry(chat_id, cid, req_id, function(it)
			it.request_linking = nil
			it.request_failed = true
			return it
		end)
	end
end

function M.extract_send_id(res: any, fallback_id: string?): (string?, boolean)
	if type(res) == "table" then
		local mid = if type(res.message_id) == "string" and res.message_id ~= ""
			then res.message_id
			elseif type(res.id) == "string" and res.id ~= "" then res.id
			else fallback_id
		return mid, res.queued == true
	elseif type(res) == "string" and res ~= "" then
		return res, fallback_id == nil
	end
	return fallback_id, fallback_id == nil
end

function M.on_review_sent(
	chat_id: string,
	comment_id: string,
	request_message_id: string?,
	opts: {
		queued: boolean?,
		base_request_message_id: string?,
		proposal_id: string?,
		acknowledge_stale: boolean?,
		expected_rev_seq: number?,
		reviewed_room_head_seq: number?,
		reviewed_conflict_files: { string }?,
		reviewed_conflict_proposal_ids: { string }?,
	}?
)
	if chat_id == "" or comment_id == "" or type(request_message_id) ~= "string" or request_message_id == "" then
		return
	end
	local org = auth_org_peek()
	local uid = auth_user_peek()
	local is_queued = opts ~= nil and opts.queued == true
	local proposal_id = if opts and type(opts.proposal_id) == "string" and opts.proposal_id ~= ""
		then opts.proposal_id
		else string.match(comment_id, "^proposal:(.+)$")
	local base_req = if opts and type(opts.base_request_message_id) == "string" then opts.base_request_message_id else nil
	if base_req == nil and not proposal_id then
		for _, live in multiplayer.comments_for(chat_id) do
			if live.id == comment_id then
				base_req = if type(live.reviewed_request_message_id) == "string" then live.reviewed_request_message_id else ""
				break
			end
		end
	end
	local entry: PendingReviewResult = {
		comment_id = comment_id,
		request_message_id = request_message_id,
		base_request_message_id = base_req or "",
		proposal_id = proposal_id,
		acknowledge_stale = true,
		expected_rev_seq = if opts then opts.expected_rev_seq else nil,
		reviewed_room_head_seq = if opts then opts.reviewed_room_head_seq else nil,
		reviewed_conflict_files = if opts and opts.reviewed_conflict_files then table.clone(opts.reviewed_conflict_files) else nil,
		reviewed_conflict_proposal_ids = if opts and opts.reviewed_conflict_proposal_ids then table.clone(opts.reviewed_conflict_proposal_ids) else nil,
		queued = is_queued,
		request_linked = false,
		request_linking = nil,
		result_linking = nil,
		org_id = org,
		user_id = uid,
	}
	update_pending_review_list(chat_id, function(list)
		local out: { PendingReviewResult } = {}
		for _, item in list do
			-- Re-reviewing the same comment replaces its older pending link while preserving
			-- independent pending reviews for other comments in the same chat.
			if item.comment_id ~= comment_id and item.request_message_id ~= request_message_id then
				table.insert(out, item)
			end
		end
		table.insert(out, entry)
		return out
	end)
	if not is_queued then
		dispatch_request_link(chat_id, entry)
	end
end

function M.on_queue_cancelled(chat_id: string?, queue_item_id: string?)
	if not chat_id or chat_id == "" or type(queue_item_id) ~= "string" or queue_item_id == "" then
		return
	end
	update_pending_review_list(chat_id, function(list)
		local out: { PendingReviewResult } = {}
		for _, item in list do
			if not (item.queued and item.request_message_id == queue_item_id) then
				table.insert(out, item)
			end
		end
		return out
	end)
end

function M.bind_review_results(which: () -> string?, messages: any)
	local prev_cstate: string? = nil
	local prev_pstate: string? = nil
	ui.effect(function()
		local id = which()
		if not id or id == "" then
			return
		end
		local list = M.pending_review_results:get()[id]
		if not list or #list == 0 then
			return
		end
		local cur_org = auth_org_get()
		local cur_user = auth_user_get()
		local cstate = multiplayer.comments_state:get()
		local pstate = multiplayer.proposals_state:get()
		local comments_reconnected = cstate == "ready" and prev_cstate ~= nil and prev_cstate ~= "ready"
		local proposals_reconnected = pstate == "ready" and prev_pstate ~= nil and prev_pstate ~= "ready"
		prev_cstate = cstate
		prev_pstate = pstate
		local n = messages:len()

		for _, pending in table.clone(list) do
			local reconnected = if pending.proposal_id and pending.proposal_id ~= ""
				then proposals_reconnected or comments_reconnected
				else comments_reconnected
			if (pending.org_id ~= nil and pending.org_id ~= cur_org)
				or (pending.user_id ~= nil and pending.user_id ~= cur_user)
			then
				patch_pending_entry(id, pending.comment_id, pending.request_message_id, function()
					return nil
				end)
				continue
			end

			local req_idx = if n > 0 then messages:index_of("id", pending.request_message_id) else nil
			if not req_idx then
				-- Queued reviews wait strictly for their own stable request_message_id;
				-- never guess by list position or attach to another participant's message.
				if not pending.queued and not pending.request_linked and not pending.request_linking and (reconnected or not pending.request_failed) then
					dispatch_request_link(id, pending)
				end
				continue
			end

			-- The exact reviewed user prompt has landed in the transcript.
			if pending.queued then
				patch_pending_entry(id, pending.comment_id, pending.request_message_id, function(it)
					it.queued = false
					return it
				end)
				if not pending.request_linked and not pending.request_linking then
					dispatch_request_link(id, pending)
				end
			elseif not pending.request_linked and not pending.request_linking and reconnected then
				dispatch_request_link(id, pending)
			end

			-- Correlate only the immediate assistant reply for this exact request_message_id.
			-- If another non-human-only user prompt starts before any assistant reply finishes,
			-- the turn was interrupted/superseded and must NEVER link a later unrelated answer.
			for i = req_idx + 1, n do
				local m = messages:at(i)
				if not m or m.role == "switch" or m.role == "wake" or m.human_only == true then
					continue
				end
				if m.role == "user" then
					patch_pending_entry(id, pending.comment_id, pending.request_message_id, function()
						return nil
					end)
					break
				end
				if m.role == "assistant" then
					if m.streaming then
						break
					end
					if m.waiting == "failed" then
						patch_pending_entry(id, pending.comment_id, pending.request_message_id, function()
							return nil
						end)
						break
					end
					if type(m.id) == "string" and m.id ~= "" and not pending.result_linking and (reconnected or not pending.result_failed) then
						local cid = pending.comment_id
						local req_id = pending.request_message_id
						local res_id = m.id
						local need_req = not pending.request_linked
						local proposal_id = pending.proposal_id
						local expected_org = pending.org_id
						local expected_user = pending.user_id
						patch_pending_entry(id, cid, req_id, function(it)
							it.result_linking = true
							it.result_failed = nil
							return it
						end)
						local ok = pcall(function()
							local call = if proposal_id and proposal_id ~= ""
								then multiplayer.update_proposal(id, proposal_id, {
									action = "link_apply",
									applied_request_message_id = req_id,
									applied_result_message_id = res_id,
									acknowledge_stale = true,
									acknowledged_room_head_seq = pending.reviewed_room_head_seq,
									acknowledged_conflict_files = pending.reviewed_conflict_files,
									acknowledged_conflict_proposal_ids = pending.reviewed_conflict_proposal_ids,
									expected_rev_seq = if need_req then pending.expected_rev_seq else nil,
								})
								else multiplayer.link_comment_review(id, cid, {
									request_message_id = if need_req then req_id else nil,
									expected_request_message_id = req_id,
									previous_request_message_id = if need_req then pending.base_request_message_id else nil,
									result_message_id = res_id,
								})
							call:after(function()
								if (expected_org ~= nil and auth_org_peek() ~= expected_org)
									or (expected_user ~= nil and auth_user_peek() ~= expected_user)
								then
									return
								end
								if proposal_id and proposal_id ~= "" then
									set_proposal_link_error(proposal_id, nil)
								end
								patch_pending_entry(id, cid, req_id, function()
									return nil
								end)
							end, function(err: any)
								if (expected_org ~= nil and auth_org_peek() ~= expected_org)
									or (expected_user ~= nil and auth_user_peek() ~= expected_user)
								then
									return
								end
								patch_pending_entry(id, cid, req_id, function(it)
									if is_permanent_review_link_error(err) then
										if proposal_id and proposal_id ~= "" then
											local msg = if proposal_helpers.error_message
												then proposal_helpers.error_message(err)
												else locale.s("multiplayer.proposals.error_generic")
											set_proposal_link_error(proposal_id, msg)
										end
										return nil
									end
									it.result_linking = nil
									it.result_failed = true
									return it
								end)
							end)
						end)
						if not ok then
							patch_pending_entry(id, cid, req_id, function(it)
								it.result_linking = nil
								it.result_failed = true
								return it
							end)
						end
					end
					break
				end
			end
		end
	end)
end

function M.review(comment: multiplayer.ChatComment, name: string)
	local id = comment.chat_id
	if not M.can_review(multiplayer.peek_share_for(id)) then return end
	for _, live in multiplayer.comments_for(id) do
		if live.id == comment.id and live.body == comment.body then
			local draft = shared.peek_text_of(id)
			local sep = if draft == "" then "" else "\n\n"
			local title = locale.s("multiplayer.notes.suggestion", { name = name })
			shared.set_draft_of(id, "text", draft .. sep .. M.AGENT_MENTION .. " " .. title .. "\n" .. comment.body)
			local next_staged = table.clone(M.staged_review:peek())
			next_staged[id] = {
				comment_id = comment.id,
				author = name,
				base_request_message_id = if type(live.reviewed_request_message_id) == "string"
					then live.reviewed_request_message_id
					else "",
				org_id = auth_org_peek(),
				user_id = auth_user_peek(),
			}
			M.staged_review:set(next_staged)
			if shared.showing() == id then shared.focus:add(1) end
			return
		end
	end
end

function M.stage_proposal_review(
	chat_id: string,
	proposal: multiplayer.SessionProposal,
	author_name: string,
	opts: {
		prompt_text: string,
		acknowledge_stale: boolean?,
		reviewed_room_head_seq: number?,
		reviewed_intervening_messages: number?,
		reviewed_conflict_files: { string }?,
		reviewed_conflict_proposal_ids: { string }?,
	}
)
	if chat_id == "" or not M.can_review(multiplayer.peek_share_for(chat_id)) then
		return
	end
	if proposal.status == "applied" or proposal.status == "declined" then
		return
	end
	local cur_staged = M.staged_review:peek()[chat_id]
	local cur_org = auth_org_peek()
	local cur_user = auth_user_peek()
	local same_staged = cur_staged ~= nil
		and cur_staged.proposal_id == proposal.id
		and (cur_staged.org_id == nil or cur_staged.org_id == cur_org)
		and (cur_staged.user_id == nil or cur_staged.user_id == cur_user)
	local draft = shared.peek_text_of(chat_id)
	-- When re-reviewing an already staged proposal whose draft is still present,
	-- preserve user edits and refresh the staged snapshot without duplicating the prompt text.
	if not (same_staged and draft ~= "") then
		local sep = if draft == "" then "" else "\n\n"
		shared.set_draft_of(chat_id, "text", draft .. sep .. opts.prompt_text)
	end
	local next_staged = table.clone(M.staged_review:peek())
	next_staged[chat_id] = {
		comment_id = `proposal:{proposal.id}`,
		author = author_name,
		proposal_id = proposal.id,
		proposal_title = proposal.title,
		acknowledge_stale = opts.acknowledge_stale == true,
		expected_rev_seq = proposal.rev_seq or proposal.seq,
		reviewed_room_head_seq = opts.reviewed_room_head_seq,
		reviewed_intervening_messages = opts.reviewed_intervening_messages,
		reviewed_conflict_files = if opts.reviewed_conflict_files then table.clone(opts.reviewed_conflict_files) else {},
		reviewed_conflict_proposal_ids = if opts.reviewed_conflict_proposal_ids then table.clone(opts.reviewed_conflict_proposal_ids) else {},
		org_id = cur_org,
		user_id = cur_user,
	}
	M.staged_review:set(next_staged)
	if shared.showing() == chat_id then
		shared.focus:add(1)
	end
end

function M.card_anchor(
	comment: multiplayer.ChatComment,
	opts: {
		prefix: string,
		messages: any?,
		has_messages: boolean?,
		can_open_files: boolean?,
		code_status: ((anchor: multiplayer.CommentAnchor) -> ("available" | "stale" | "unavailable"))?,
		on_open_code: ((file_path: string, line: number, anchor: multiplayer.CommentAnchor) -> ())?,
		on_open_preview: ((url: string, anchor: multiplayer.CommentAnchor) -> ())?,
		permitted_preview_url: ((anchor: multiplayer.CommentAnchor) -> string?)?,
		preview_status: ((anchor: multiplayer.CommentAnchor) -> { url: string?, stale: boolean }?)?,
	}
): Node?
	local anchor = comment.anchor
	local reply_id = comment.reply_to_message_id
	if anchor and anchor.kind ~= "message" then
		local headline = M.anchor_headline(anchor)
		local rev_text = if type(anchor.revision) == "string" and anchor.revision ~= ""
			then locale.s("multiplayer.notes.anchor_revision", { revision = anchor.revision })
			else nil
		local excerpt = if type(anchor.excerpt) == "string" and anchor.excerpt ~= "" then anchor.excerpt else nil
		local hunk = if anchor.kind == "diff" and type(anchor.hunk_header) == "string" and anchor.hunk_header ~= ""
			then anchor.hunk_header
			else nil
		local on_activate: (() -> ())? = nil
		local stale_or_unavailable = false
		if anchor.kind == "code" then
			local status: "available" | "stale" | "unavailable" = if opts.can_open_files == true
					and opts.on_open_code ~= nil
					and is_safe_relative_anchor_path(anchor.file_path)
				then (if opts.code_status then opts.code_status(anchor) else "available")
				else "unavailable"
			if status == "available" or status == "stale" then
				on_activate = function()
					(opts.on_open_code :: any)(anchor.file_path, anchor.start_line or 1, anchor)
				end
				if status == "stale" then
					stale_or_unavailable = true
				end
			else
				stale_or_unavailable = true
			end
		elseif anchor.kind == "diff" then
			local target_msg = if type(reply_id) == "string" and reply_id ~= ""
				then reply_id
				elseif type(anchor.revision) == "string" and opts.messages and opts.has_messages and opts.messages:index_of("id", anchor.revision) ~= nil then anchor.revision
				else nil
			if target_msg and opts.messages and opts.has_messages and opts.messages:index_of("id", target_msg) ~= nil then
				on_activate = function()
					M.jump_to_message(comment.chat_id, target_msg)
				end
			else
				stale_or_unavailable = true
			end
		elseif anchor.kind == "preview" then
			if opts.preview_status then
				local pstatus = opts.preview_status(anchor)
				if pstatus and pstatus.url and not pstatus.stale and opts.on_open_preview then
					on_activate = function()
						(opts.on_open_preview :: any)(pstatus.url, anchor)
					end
				else
					stale_or_unavailable = true
				end
			else
				local permitted_url = if opts.permitted_preview_url then opts.permitted_preview_url(anchor) else nil
				if permitted_url and opts.on_open_preview then
					on_activate = function()
						(opts.on_open_preview :: any)(permitted_url, anchor)
					end
				else
					stale_or_unavailable = true
				end
			end
		end

		local body_col = ui.column {
			w_full = true,
			min_w = 0,
			gap = "$space.1",
			ui.row {
				w_full = true,
				min_w = 0,
				gap = "$space.2",
				items = "center",
				ui.text {
					headline,
					literal = true,
					grow = 1,
					min_w = 0,
					truncate = true,
					font = "$font.mono",
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
				if rev_text
					then ui.text {
						rev_text,
						literal = true,
						shrink = 0,
						font = "$font.mono",
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					}
					else nil,
			},
			if hunk
				then ui.text {
					hunk,
					literal = true,
					truncate = true,
					font = "$font.mono",
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				}
				else nil,
			if excerpt
				then ui.text {
					excerpt,
					literal = true,
					wrap = true,
					font = if anchor.kind == "preview" then nil else "$font.mono",
					text_size = "$font.size.xs",
					color = "$text.primary",
				}
				else nil,
			if stale_or_unavailable
				then ui.text {
					id = `{opts.prefix}-anchor-stale-{comment.id}`,
					locale.t("multiplayer.notes.anchor_unavailable"),
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				}
				else nil,
		}
		if on_activate then
			return ui.button {
				id = `{opts.prefix}-anchor-{anchor.kind}-{comment.id}`,
				class = `comment-anchor-{anchor.kind}`,
				label = headline,
				w_full = true,
				px = "$space.2",
				py = "$space.1",
				rounded = "$radius.sm",
				border = 0,
				bg = "$zeron.secondary.bg",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				cursor = "pointer",
				on_click = on_activate,
				body_col,
			}
		end
		return ui.div {
			id = `{opts.prefix}-anchor-{anchor.kind}-{comment.id}`,
			class = `comment-anchor-{anchor.kind}`,
			w_full = true,
			px = "$space.2",
			py = "$space.1",
			rounded = "$radius.sm",
			bg = "$zeron.secondary.bg",
			body_col,
		}
	end

	local anchor_id = if type(reply_id) == "string" and reply_id ~= ""
		then reply_id
		elseif anchor and anchor.kind == "message" and type(anchor.message_id) == "string" and anchor.message_id ~= "" then anchor.message_id
		else nil
	local saved_excerpt = if anchor and anchor.kind == "message" and type(anchor.excerpt) == "string" and anchor.excerpt ~= ""
		then anchor.excerpt
		else nil

	if not anchor_id then
		return nil
	end
	if opts.has_messages and opts.messages then
		local summary = M.message_summary(opts.messages, anchor_id)
		if summary then
			local shown_excerpt = saved_excerpt or summary.excerpt
			local label = if shown_excerpt ~= ""
				then locale.s("multiplayer.notes.anchored_to", { name = summary.author, excerpt = shown_excerpt })
				else locale.s("multiplayer.notes.anchored_to_author", { name = summary.author })
			return ui.button {
				id = `{opts.prefix}-anchor-{comment.id}`,
				class = "team-note-anchor",
				label = label,
				w_full = true,
				px = "$space.2",
				py = "$space.1",
				gap = "$space.2",
				items = "center",
				justify = "start",
				rounded = "$radius.sm",
				border = 0,
				bg = "$zeron.secondary.bg",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				cursor = "pointer",
				on_click = function()
					M.jump_to_message(comment.chat_id, anchor_id)
				end,
				ui.div {
					w = 2,
					h = 12,
					shrink = 0,
					rounded = "$radius.full",
					bg = "$border.strong",
					aria_hidden = true,
				},
				ui.text {
					label,
					literal = true,
					grow = 1,
					min_w = 0,
					truncate = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			}
		end
		return ui.column {
			id = `{opts.prefix}-anchor-missing-{comment.id}`,
			class = "team-note-anchor-missing",
			w_full = true,
			px = "$space.2",
			py = "$space.1",
			gap = "$space.1",
			rounded = "$radius.sm",
			bg = "$zeron.secondary.bg",
			if saved_excerpt
				then ui.text {
					saved_excerpt,
					literal = true,
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				}
				else nil,
			ui.text {
				locale.t("multiplayer.notes.target_not_loaded"),
				truncate = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		}
	end
	if saved_excerpt then
		return ui.row {
			id = `{opts.prefix}-anchor-excerpt-{comment.id}`,
			w_full = true,
			px = "$space.2",
			py = "$space.1",
			gap = "$space.2",
			items = "center",
			rounded = "$radius.sm",
			bg = "$zeron.secondary.bg",
			ui.div { w = 2, h = 12, shrink = 0, rounded = "$radius.full", bg = "$border.strong", aria_hidden = true },
			ui.text {
				saved_excerpt,
				literal = true,
				grow = 1,
				min_w = 0,
				truncate = true,
				text_size = "$font.size.xs",
				color = "$text.secondary",
			},
		}
	end
	return nil
end

function M.card_footer(comment: multiplayer.ChatComment, members: { any }, me: any?, prefix: string): Node?
	local resolved = M.is_resolved(comment)
	local reopened = not resolved
		and comment.reopened_at ~= nil
		and comment.reopened_at ~= ""
		and comment.reopened_at ~= false
	local req_id = if type(comment.reviewed_request_message_id) == "string" and comment.reviewed_request_message_id ~= ""
		then comment.reviewed_request_message_id
		else nil
	local res_id = if type(comment.reviewed_result_message_id) == "string" and comment.reviewed_result_message_id ~= ""
		then comment.reviewed_result_message_id
		else nil
	if not resolved and not reopened and not req_id and not res_id then
		return nil
	end
	local resolver_name = if resolved and type(comment.resolved_by_user_id) == "string" and comment.resolved_by_user_id ~= ""
		then multiplayer.resolve_member(comment.resolved_by_user_id, members, me).name
		else nil
	local reopener_name = if reopened and type(comment.reopened_by_user_id) == "string" and comment.reopened_by_user_id ~= ""
		then multiplayer.resolve_member(comment.reopened_by_user_id, members, me).name
		else nil
	return ui.row {
		w_full = true,
		pt = "$space.1",
		gap = "$space.2",
		flex_wrap = true,
		items = "center",
		if resolved
			then ui.row {
				id = `{prefix}-resolved-{comment.id}`,
				class = "comment-resolved-badge",
				px = "$space.2",
				py = "$space.0_5",
				gap = "$space.1",
				items = "center",
				rounded = "$radius.full",
				bg = "$zeron.tone.success.wash",
				ds.Icon { name = "check-circle", size = 11, color = "$zeron.tone.success.ink" },
				ui.text {
					if resolver_name
						then locale.s("multiplayer.notes.resolved_by", { name = resolver_name })
						else locale.s("ds.comment.resolved"),
					literal = true,
					text_size = "$font.size.xs",
					color = "$zeron.tone.success.ink",
				},
			}
			elseif reopened and reopener_name then ui.row {
				id = `{prefix}-reopened-{comment.id}`,
				class = "comment-reopened-badge",
				px = "$space.2",
				py = "$space.0_5",
				gap = "$space.1",
				items = "center",
				rounded = "$radius.full",
				bg = "$zeron.secondary.bg",
				ds.Icon { name = "refresh", size = 11, color = "$text.secondary" },
				ui.text {
					locale.s("multiplayer.notes.reopened_by", { name = reopener_name }),
					literal = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			}
			else nil,
		if req_id
			then ui.button {
				id = `{prefix}-review-request-{comment.id}`,
				class = "comment-review-link",
				label = locale.t("multiplayer.notes.reviewed_prompt"),
				px = "$space.2",
				py = "$space.0_5",
				gap = "$space.1",
				items = "center",
				rounded = "$radius.full",
				border = 0,
				bg = "$zeron.secondary.bg",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				cursor = "pointer",
				on_click = function()
					M.jump_to_message(comment.chat_id, req_id)
				end,
				ds.Icon { name = "arrow-up-right", size = 11, color = "$text.secondary" },
				ui.text {
					locale.t("multiplayer.notes.reviewed_prompt"),
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			}
			else nil,
		if res_id
			then ui.button {
				id = `{prefix}-review-result-{comment.id}`,
				class = "comment-review-link",
				label = locale.t("multiplayer.notes.reviewed_result"),
				px = "$space.2",
				py = "$space.0_5",
				gap = "$space.1",
				items = "center",
				rounded = "$radius.full",
				border = 0,
				bg = "$zeron.secondary.bg",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				cursor = "pointer",
				on_click = function()
					M.jump_to_message(comment.chat_id, res_id)
				end,
				ds.Icon { name = "check", size = 11, color = "$text.secondary" },
				ui.text {
					locale.t("multiplayer.notes.reviewed_result"),
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			}
			else nil,
	}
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
				local non_msg_anchor = found_comment.anchor ~= nil and found_comment.anchor.kind ~= "message"
				local explicit_anchor = if type(found_comment.reply_to_message_id) == "string"
					and found_comment.reply_to_message_id ~= ""
					then found_comment.reply_to_message_id
					else nil
				local anchor = explicit_anchor or message_id
				if anchor and messages:index_of("id", anchor) ~= nil then
					fire_scroll(anchor, found_comment.id)
					activate_highlight(id, cur_org, nil, found_comment.id)
				elseif explicit_anchor == nil and not non_msg_anchor then
					local latest = M.anchor(messages)
					if latest then
						fire_scroll(latest, found_comment.id)
					end
					activate_highlight(id, cur_org, nil, found_comment.id)
				else
					-- Anchored comment whose target is not loaded or targets code/diff/preview:
					-- open Team Notes and highlight it there rather than scrolling to an unrelated message.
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
			local non_msg_anchor = c.anchor ~= nil and c.anchor.kind ~= "message"
			local key: string? = nil
			if type(anchor) == "string" and anchor ~= "" then
				if messages:index_of("id", anchor) ~= nil then
					key = anchor
				end
			elseif not non_msg_anchor then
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
				local share = multiplayer.share_for(c.chat_id)
				local me: any = auth.user:get()
				local my_id = if me and type(me.id) == "string" then me.id else nil
				local author = multiplayer.resolve_member(c.author_user_id, settings.members:get(), me)
				return `{author.name}:{tostring(M.can_review(share))}:{tostring(M.can_resolve(c, share, my_id))}:{tostring(c.resolved_at)}:{tostring(c.resolved_by_user_id)}:{tostring(c.reviewed_request_message_id)}:{tostring(c.reviewed_result_message_id)}`
			end, function(): Node
				local members = settings.members:peek()
				local me: any = auth.user:peek()
				local my_id = if me and type(me.id) == "string" then me.id else nil
				local author = multiplayer.resolve_member(c.author_user_id, members, me)
				local share = multiplayer.peek_share_for(c.chat_id)
				local review = M.can_review(share)
				local resolvable = M.can_resolve(c, share, my_id)
				local resolved = M.is_resolved(c)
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
				local card_actions: { any } = {}
				if resolvable then
					table.insert(card_actions, {
						id = `thread-resolve-{c.id}`,
						icon = if resolved then "refresh" else "check-circle",
						label = locale.t(if resolved then "multiplayer.notes.reopen" else "multiplayer.notes.resolve"),
						on_click = function()
							pcall(function()
								multiplayer.resolve_comment(c.chat_id, c.id, not resolved):after(function() end, function() end)
							end)
						end,
					})
				end
				if review then
					table.insert(card_actions, {
						id = `thread-review-{c.id}`,
						icon = "pen",
						label = locale.t("multiplayer.notes.review"),
						on_click = function() M.review(c, author.name) end,
					})
				end
				local quote_excerpt = if c.anchor
						and c.anchor.kind == "message"
						and (c.anchor.start_offset ~= nil or c.anchor.end_offset ~= nil)
						and type(c.anchor.excerpt) == "string"
						and c.anchor.excerpt ~= ""
					then ui.row {
						id = `thread-comment-excerpt-{c.id}`,
						w_full = true,
						px = "$space.2",
						py = "$space.1",
						gap = "$space.2",
						items = "center",
						rounded = "$radius.sm",
						bg = "$zeron.secondary.bg",
						ui.div { w = 2, h = 12, shrink = 0, rounded = "$radius.full", bg = "$border.strong", aria_hidden = true },
						ui.text {
							c.anchor.excerpt,
							literal = true,
							grow = 1,
							min_w = 0,
							truncate = true,
							text_size = "$font.size.xs",
							color = "$text.secondary",
						},
					}
					else nil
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
							quote = quote_excerpt,
							mine = author.you == true,
							edited = c.edited_at ~= nil and c.edited_at ~= false and c.edited_at ~= "",
							badge = ui.text { locale.t("multiplayer.notes.comment"), text_size = "$font.size.xs", color = "$text.tertiary" },
							actions = card_actions,
							footer = M.card_footer(c, members, me, "thread-comment"),
						},
					},
				}
			end)
		end, {
			key = function(c: multiplayer.ChatComment): string
				return `{c.chat_id}:{c.id}:{tostring(c.rev_seq)}:{tostring(c.edited_at)}:{tostring(c.resolved_at)}:{tostring(c.reviewed_request_message_id)}:{tostring(c.reviewed_result_message_id)}:{c.body}`
			end,
		})
	end
end

return M
