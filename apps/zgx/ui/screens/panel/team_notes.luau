--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local settings_store = require("@app/screens/settings/store")
local MentionAccess = require("@app/screens/chat/mention_access")
local SendDestination = require("@app/screens/chat/send_destination")
local Comments = require("@app/screens/chat/thread_comments")
local Proposals = require("@app/screens/chat/proposals")
local chat_store = require("@app/screens/chat/store")
local Previews = require("@app/screens/panel/previews")
local boundary = require("@app/screens/shell/boundary")
local ds = require("@ds")
local comment_ds = require("@ds/comment")
local mention_tokens = require("@ds/mention_tokens")
local locale = require("@ds/locale")
local FilesMod: any = nil
do
	local ok_f, found_f = pcall(function(): any
		return (require :: any)("@app/screens/files")
	end)
	if ok_f then
		FilesMod = found_f
	end
end

local M = {}

local function parse_origin_and_path(raw: string?): (string?, string?)
	if type(raw) ~= "string" or raw == "" then
		return nil, nil
	end
	local trimmed = string.match(raw, "^%s*(.-)%s*$") or ""
	local scheme, authority, rest = string.match(trimmed, "^([a-zA-Z][%w%+%-%.]*)://([^/%?#]+)(.*)$")
	if not scheme or not authority then
		return nil, nil
	end
	local low_scheme = string.lower(scheme)
	if low_scheme ~= "http" and low_scheme ~= "https" then
		return nil, nil
	end
	if string.find(authority, "@", 1, true) or string.find(authority, "%s") then
		return nil, nil
	end
	local norm_auth = string.lower(authority)
	if low_scheme == "http" then
		norm_auth = string.gsub(norm_auth, ":80$", "")
	elseif low_scheme == "https" then
		norm_auth = string.gsub(norm_auth, ":443$", "")
	end
	if norm_auth == "" then
		return nil, nil
	end
	local path_part = string.match(rest or "", "^([^%?#]*)") or ""
	if path_part == "" then
		path_part = "/"
	elseif string.sub(path_part, 1, 1) ~= "/" then
		path_part = "/" .. path_part
	end
	if string.find(path_part, "[%c%s]") then
		return nil, nil
	end
	return `{low_scheme}://{norm_auth}`, path_part
end

local function safe_relative_pathname(raw: string?): string?
	if type(raw) ~= "string" or raw == "" then
		return nil
	end
	if string.sub(raw, 1, 1) ~= "/" or string.sub(raw, 1, 2) == "//" then
		return nil
	end
	local path_part = string.match(raw, "^([^%?#]*)") or ""
	if path_part == "" or string.find(path_part, "[%c%s]") then
		return nil
	end
	return path_part
end

type PreviewAnchorResolution = {
	url: string?,
	stale: boolean,
	live_rev: string?,
}

local function service_revision(sv: any): string?
	if type(sv) ~= "table" then
		return nil
	end
	if type(sv.revision) == "string" and sv.revision ~= "" then
		return sv.revision
	end
	if sv.started ~= nil then
		local s = tostring(sv.started)
		if s ~= "" then
			return s
		end
	end
	return nil
end

local function is_preview_revision_stale(anchor_rev: string?, live_rev: string?): boolean
	if type(anchor_rev) ~= "string" or anchor_rev == "" or string.sub(anchor_rev, 1, 1) == "/" then
		return false
	end
	if type(live_rev) ~= "string" or live_rev == "" then
		return false
	end
	return anchor_rev ~= live_rev
end

local function resolve_preview_anchor_for(cid: string?, anchor: multiplayer.CommentAnchor): PreviewAnchorResolution?
	if not cid or cid == "" or anchor.kind ~= "preview" then
		return nil
	end
	local rel_path = safe_relative_pathname(anchor.url)
	local anc_origin, anc_path = nil, nil
	if not rel_path and type(anchor.url) == "string" and anchor.url ~= "" then
		anc_origin, anc_path = parse_origin_and_path(anchor.url)
	end
	for _, sv in Previews.services(cid) do
		if type(sv) == "table" and sv.closed ~= true then
			local su = if type(sv.url) == "string" and sv.url ~= ""
				then sv.url
				elseif type(sv.proxy_url) == "string" and sv.proxy_url ~= "" then sv.proxy_url
				else nil
			local sv_origin, sv_path = parse_origin_and_path(su)
			if sv_origin and sv_path then
				local matched_url: string? = nil
				local id_matches = type(anchor.preview_id) == "string"
					and anchor.preview_id ~= ""
					and (sv.id == anchor.preview_id or sv.name == anchor.preview_id)
				if id_matches then
					if rel_path then
						local path_ok = sv_path == "/"
							or rel_path == sv_path
							or string.sub(rel_path, 1, #sv_path + 1) == sv_path .. "/"
						if path_ok then
							matched_url = sv_origin .. rel_path
						end
					elseif anc_origin and anc_path then
						if anc_origin == sv_origin then
							local path_ok = sv_path == "/"
								or anc_path == sv_path
								or string.sub(anc_path, 1, #sv_path + 1) == sv_path .. "/"
							if path_ok then
								matched_url = sv_origin .. anc_path
							end
						end
					elseif anchor.url == nil or anchor.url == "" then
						matched_url = sv_origin .. sv_path
					end
				elseif (anchor.preview_id == nil or anchor.preview_id == "") and anc_origin == sv_origin and anc_path then
					local path_ok = sv_path == "/"
						or anc_path == sv_path
						or string.sub(anc_path, 1, #sv_path + 1) == sv_path .. "/"
					if path_ok then
						matched_url = sv_origin .. anc_path
					end
				end
				if matched_url then
					local live_rev = service_revision(sv)
					local stale = is_preview_revision_stale(anchor.revision, live_rev)
					return {
						url = matched_url,
						stale = stale,
						live_rev = live_rev,
					}
				end
			end
		end
	end
	return nil
end

local function check_code_anchor_status(
	share: multiplayer.ShareSummary?,
	sess: any,
	cur_id: string?,
	anchor: multiplayer.CommentAnchor,
	reactive: boolean
): "available" | "stale" | "unavailable"
	local here_dev = if reactive then sessions.here:get() else sessions.here:peek()
	local can_open = (share == nil or share.role == "owner")
		and sess ~= nil
		and sess.id == cur_id
		and sess.device ~= nil
		and sess.device == here_dev
	if not can_open or type(anchor.file_path) ~= "string" or anchor.file_path == "" then
		return "unavailable"
	end
	if FilesMod and FilesMod.check_file then
		local proj = if reactive then route.project:get() else route.project:peek()
		return FilesMod.check_file(proj, sess, anchor.file_path, anchor.revision, reactive)
	end
	return "available"
end

local function resolve_chat_id(props: { session: any }): string?
	local s = props.session
	if type(s) == "function" then
		local v = s()
		if type(v) == "string" and v ~= "" then
			return v
		elseif type(v) == "table" and type(v.id) == "string" and v.id ~= "" then
			return v.id
		end
	elseif type(s) == "string" and s ~= "" then
		return s
	elseif type(s) == "table" and type(s.id) == "string" and s.id ~= "" then
		return s.id
	end
	local rs = route.session:get()
	return if rs then rs.id else nil
end

local function trailing_mention_query(text: string): string?
	local q = string.match(text, "^@([%w_%-%.]*)$")
	if q ~= nil then
		return q
	end
	return string.match(text, "%s@([%w_%-%.]*)$")
end

local function trim(text: string): string
	return string.match(text, "^%s*(.-)%s*$") or ""
end

local function collect_mentions(body: string, picked: { string }, members: { any }, my_id: string?): { string }
	local seen: { [string]: boolean } = {}
	local out: { string } = {}
	for _, uid in picked do
		if uid ~= "" and not seen[uid] then
			seen[uid] = true
			table.insert(out, uid)
		end
	end
	for _, q in mention_tokens.handles(body) do
		for _, m in members do
			local uid = multiplayer.member_user_id(m, my_id)
			if uid and not seen[uid] then
				local tok = string.lower(multiplayer.mention_handle(m, my_id))
				if tok == q or string.lower(uid) == q then
					seen[uid] = true
					table.insert(out, uid)
				end
			end
		end
	end
	return out
end

local function current_org_id(): string?
	local a = auth.account:peek() :: any
	return if type(a) == "table" then a.organization_id else nil
end

local function note_error_message(err: any): string
	local s = if type(err) == "table" and type(err.message) == "string"
		then err.message
		elseif type(err) == "string" then err
		else ""
	if s == "stale" then
		return locale.s("multiplayer.error.stale")
	elseif s == "offline" then
		return locale.s("multiplayer.error.offline")
	elseif s == "forbidden" then
		return locale.s("multiplayer.error.forbidden")
	elseif s == "frozen" then
		return locale.s("multiplayer.error.frozen")
	end
	return locale.s("multiplayer.error.generic")
end

function M.Tab(props: { session: any, key: string?, tab: any?, inline: boolean?, messages: any? }): Node
	local inline = props.inline == true
	local draft = ui.use_state("")
	local edit_draft = ui.use_state("")
	local editing_id = ui.use_state(nil :: string?)
	local selected_mentions = ui.use_state({} :: { string })
	local picker_forced = ui.use_state(false)
	local busy = ui.use_state(false)
	local error_msg = ui.use_state(nil :: any)
	local filter_mode = ui.use_state("all" :: "all" | "open" | "resolved")
	local request_review_on_post = ui.use_state(false)
	local input_ref = ui.ref()
	local stream_ref = ui.ref()
	local stream_offset = ui.use_state(0)
	local stream_wheeled_at = -math.huge
	local note_refs: { [string]: Ref } = {}

	ui.effect(function()
		if auth.signed_in:get() then
			settings_store.ensure_members(30)
		end
	end)

	local chat_id = ui.computed(function(): string?
		return resolve_chat_id(props)
	end)

	local reactive_org_id = ui.computed(function(): string?
		local a = auth.account:get() :: any
		return if type(a) == "table" then a.organization_id else nil
	end)

	local reply_target = ui.computed(function(): Comments.ReplyTarget?
		return Comments.target_for(chat_id:get(), reactive_org_id:get())
	end)

	ui.effect(function()
		local t = reply_target:get()
		if not t or type(t.draft_body) ~= "string" or trim(t.draft_body) == "" then
			return
		end
		local transferred = Comments.consume_target_draft(t.chat_id, t.seq)
		if transferred and trim(transferred) ~= "" then
			local cur = draft:peek()
			if trim(cur) == "" then
				draft:set(transferred)
			else
				draft:set(`{cur}\n{transferred}`)
			end
		end
	end)

	local last_focus_seq = 0
	ui.effect(function()
		local req = Comments.focus_input:get()
		local id = chat_id:get()
		if not req or req.seq == last_focus_seq then
			return
		end
		local want_target = if inline then "inline" else "panel"
		if req.chat_id == id and req.target == want_target and (ui.now() - req.at) < 2000 then
			last_focus_seq = req.seq
			ui.after(0, function()
				local el = input_ref:peek()
				if el then
					el:focus()
				end
			end)
		end
	end)

	local all_comments = ui.computed(function(): { multiplayer.ChatComment }
		return multiplayer.comments_for(chat_id:get())
	end)

	local has_resolved = ui.computed(function(): boolean
		for _, c in all_comments:get() do
			if Comments.is_resolved(c) then
				return true
			end
		end
		return false
	end)

	ui.effect(function()
		if not has_resolved:get() and filter_mode:peek() ~= "all" then
			filter_mode:set("all")
		end
	end)

	local comments = ui.computed(function(): { multiplayer.ChatComment }
		local list = all_comments:get()
		local mode = filter_mode:get()
		if mode == "all" then
			return list
		end
		local out: { multiplayer.ChatComment } = {}
		for _, c in list do
			local res = Comments.is_resolved(c)
			if (mode == "open" and not res) or (mode == "resolved" and res) then
				table.insert(out, c)
			end
		end
		return out
	end)

	local last_hl_scroll_seq = 0
	if not inline then
		ui.effect(function()
			local hl = Comments.highlight:get()
			local id = chat_id:get()
			local org = reactive_org_id:get()
			if
				not hl
				or hl.seq == 0
				or hl.seq == last_hl_scroll_seq
				or not id
				or hl.chat_id ~= id
				or not hl.comment_id
				or (hl.org_id ~= nil and hl.org_id ~= org)
			then
				return
			end
			last_hl_scroll_seq = hl.seq
			local cid = hl.comment_id
			local my_seq = hl.seq
			-- Ensure a deep-linked target is never hidden behind an active Open/Resolved filter.
			if filter_mode:peek() ~= "all" then
				local visible = false
				for _, c in comments:peek() do
					if c.id == cid then
						visible = true
						break
					end
				end
				if not visible then
					filter_mode:set("all")
				end
			end
			local started_at = ui.now()
			local function reveal_note()
				if last_hl_scroll_seq ~= my_seq or stream_wheeled_at >= started_at then
					return
				end
				local sc = stream_ref:peek()
				local nr = note_refs[cid]
				local el = if nr then nr:peek() else nil
				if not sc or not el or sc.y == nil or sc.height == nil or sc.height <= 0 or el.y == nil or el.height == nil then
					return
				end
				local top = sc.y :: number
				local bottom = top + (sc.height :: number)
				local ey = el.y :: number
				local eh = el.height :: number
				local visible_h = math.min(eh, sc.height :: number)
				if ey < top or (ey + visible_h) > bottom then
					local desired = math.max(0, stream_offset:peek() + (ey - top) - math.max(0, ((sc.height :: number) - visible_h) / 3))
					stream_offset:set(desired)
				end
			end
			ui.after(0, reveal_note)
			ui.after(32, reveal_note)
			ui.after(96, reveal_note)
		end)
	end

	local comments_state = multiplayer.comments_state

	local notes_readonly_reason = ui.computed(function(): string?
		local id = chat_id:get()
		if not id or id == "" then
			return nil
		end
		local sess = chat_store.session:get()
		if sess and sess.id == id then
			if sess.state == "deleted" then
				return "deleted"
			elseif sess.state == "revoked" then
				return "revoked"
			elseif sess.state == "missing" then
				return "removed"
			end
		end
		local share = multiplayer.share_for(id)
		if share ~= nil then
			if share.archived == true then
				return "archived"
			end
			return nil
		end
		if multiplayer.removed_reason_for(id) == "chat_deleted" then
			return "deleted"
		end
		if multiplayer.is_former_non_owner_share(id) then
			return "revoked"
		end
		if sess and sess.id == id and sess.archived == true then
			return "archived"
		end
		for _, c in sessions.now:get().archived or {} do
			if c.id == id then
				return "archived"
			end
		end
		return nil
	end)

	local mention_index = ui.use_state(1)

	local function ensure_members_loaded()
		settings_store.ensure_members(30)
	end

	local mention_query = ui.computed(function(): string?
		return trailing_mention_query(draft:get())
	end)

	local mention_candidates = ui.computed(function(): { any }
		local q = mention_query:get()
		local show = picker_forced:get() or q ~= nil
		if not show then
			return {}
		end
		local query = string.lower(q or "")
		local members = settings_store.members:get()
		local out: { any } = {}
		for _, m in members do
			if inline and #out >= 5 then break end
			if query == "" then
				table.insert(out, m)
			else
				local name_l = string.lower(tostring(m.name or ""))
				local handle_l = string.lower(tostring(m.username or m.handle or ""))
				local email_l = string.lower(tostring(m.email or ""))
				if string.find(name_l, query, 1, true)
					or string.find(handle_l, query, 1, true)
					or string.find(email_l, query, 1, true)
				then
					table.insert(out, m)
				end
			end
		end
		return out
	end)

	local last_mention_key = ""
	ui.effect(function()
		local q = mention_query:get()
		if q ~= nil then
			ensure_members_loaded()
		end
		local forced = picker_forced:get()
		local list = mention_candidates:get()
		local key = `{if forced then "1" else "0"}:{q or ""}:{#list}`
		if key ~= last_mention_key then
			last_mention_key = key
			mention_index:set(1)
		elseif #list > 0 and mention_index:peek() > #list then
			mention_index:set(1)
		end
	end)

	local last_commenting = ui.use_state(false)
	local prev_scope: string? = nil
	local prev_chat: string? = nil
	local prev_org: string? = nil
	ui.effect(function()
		local id = chat_id:get()
		local org = reactive_org_id:get()
		local scope = `{id or ""}:{org or ""}`
		if prev_scope ~= nil and prev_scope ~= scope then
			if prev_org ~= org then
				Comments.clear_target(nil)
			elseif prev_chat ~= nil and prev_chat ~= id then
				Comments.clear_target(prev_chat)
			end
			draft:set("")
			busy:set(false)
			error_msg:set(nil)
			editing_id:set(nil)
			edit_draft:set("")
			selected_mentions:set({})
			picker_forced:set(false)
			last_commenting:set(false)
			filter_mode:set("all")
			local pending_link = route.link_target:peek()
			local keep_proposals = pending_link ~= nil
				and pending_link.seq > 0
				and pending_link.chat_id == id
				and pending_link.proposal_id ~= nil
				and pending_link.proposal_id ~= ""
			if not keep_proposals then
				Proposals.active_panel_tab:set("notes")
			end
		end
		prev_scope = scope
		prev_chat = id
		prev_org = org
	end)

	ui.effect(function()
		if inline then
			return
		end
		local req = route.link_target:get()
		local id = chat_id:get()
		local org = reactive_org_id:get()
		if not req or req.seq == 0 or not id or req.chat_id ~= id then
			return
		end
		if req.org_id and org and req.org_id ~= org then
			return
		end
		if req.proposal_id and req.proposal_id ~= "" then
			Proposals.active_panel_tab:set("proposals")
			Proposals.highlight:set({
				seq = req.seq,
				chat_id = id,
				proposal_id = req.proposal_id,
				org_id = org,
			})
		elseif req.comment_id and req.comment_id ~= "" then
			Proposals.active_panel_tab:set("notes")
		end
	end)

	local function same_scope(req_chat: string, req_org: string?): boolean
		return chat_id:peek() == req_chat and current_org_id() == req_org
	end

	ui.effect(function()
		local id = chat_id:get()
		local typing = trim(draft:get()) ~= ""
		local is_shared = id ~= nil and multiplayer.share_for(id) ~= nil and notes_readonly_reason:get() == nil
		if is_shared and id and typing ~= last_commenting:peek() then
			last_commenting:set(typing)
			pcall(multiplayer.set_presence, id, if typing then "commenting" else "viewing")
		end
	end)

	local function insert_mention(member: any)
		local me: any = auth.user:peek()
		local my_id = if me and type(me.id) == "string" then me.id else nil
		local uid = multiplayer.member_user_id(member, my_id)
		local token = multiplayer.mention_handle(member, my_id)
		local cur = draft:peek()
		local replaced, count = string.gsub(cur, "^@([%w_%-%.]*)$", `@{token} `, 1)
		if count == 0 then
			replaced, count = string.gsub(cur, "(%s)@([%w_%-%.]*)$", `%1@{token} `, 1)
		end
		if count > 0 then
			draft:set(replaced)
		else
			local sep = if cur ~= "" and not string.match(cur, "%s$") then " " else ""
			draft:set(`{cur}{sep}@{token} `)
		end
		if uid and uid ~= "" then
			local next_mentions = table.clone(selected_mentions:peek())
			if not table.find(next_mentions, uid) then
				table.insert(next_mentions, uid)
				selected_mentions:set(next_mentions)
			end
		end
		picker_forced:set(false)
		mention_index:set(1)
	end

	-- A picker selection stops authorizing an invitation when its token disappears.
	local function still_picked(): { string }
		local picked = selected_mentions:get()
		if #picked == 0 then return {} end
		local tokens: { [string]: boolean } = {}
		for _, token in mention_tokens.handles(draft:get()) do
			tokens[token] = true
		end
		local live = {}
		local me: any = auth.user:get()
		for _, m in settings_store.members:get() do
			local uid = multiplayer.member_user_id(m, me and me.id)
			if uid and table.find(picked, uid) and tokens[string.lower(multiplayer.mention_handle(m, me and me.id))] then
				table.insert(live, uid)
			end
		end
		return live
	end
	ui.effect(function()
		local live = still_picked()
		if #live < #selected_mentions:peek() then selected_mentions:set(live) end
	end)
	local access_plan = ui.computed(function(): MentionAccess.Plan?
		return MentionAccess.plan(chat_id:get(), still_picked(), chat_store.session:get())
	end)

	local function submit_note()
		local id = chat_id:peek()
		local body = trim(draft:peek())
		if not id or id == "" or body == "" or busy:peek() then
			return
		end
		if notes_readonly_reason:peek() ~= nil then
			error_msg:set(note_error_message("forbidden"))
			return
		end
		local sh = multiplayer.peek_share_for(id)
		if inline and (not sh or sh.frozen or sh.archived == true or sh.role ~= "viewer") then
			error_msg:set(note_error_message("stale"))
			return
		end
		local messages = props.messages or chat_store.messages
		local session = chat_store.session:peek()
		local req_chat = id
		local req_org = current_org_id()
		local picked_target = Comments.peek_target_for(req_chat, req_org)
		local reply_to_id: string? = nil
		local anchor_payload: multiplayer.CommentAnchor? = nil
		if picked_target then
			anchor_payload = picked_target.anchor
			if picked_target.kind == "message" and type(picked_target.message_id) == "string" and #picked_target.message_id > 0 and #picked_target.message_id <= 128 then
				reply_to_id = picked_target.message_id
			end
		elseif props.messages or (session and session.id == id) then
			reply_to_id = Comments.anchor(messages)
		end
		local original = draft:peek()
		local invitation = access_plan:peek()
		local me: any = auth.user:peek()
		local my_id = if me and type(me.id) == "string" then me.id else nil
		local mentions = collect_mentions(body, still_picked(), settings_store.members:peek(), my_id)
		local want_review = request_review_on_post:peek() == true
		busy:set(true)
		error_msg:set(nil)
		multiplayer
			.post_comment(id, body, {
				mentions = mentions,
				reply_to_message_id = reply_to_id,
				anchor = anchor_payload,
				request_review = want_review,
			})
			:after(function()
				MentionAccess.sent(req_chat, invitation)
				if not same_scope(req_chat, req_org) then
					return
				end
				busy:set(false)
				request_review_on_post:set(false)
				if picked_target then
					Comments.clear_target(req_chat)
				end
				if draft:peek() ~= original then return end
				draft:set("")
				selected_mentions:set({})
				picker_forced:set(false)
			end, function(err: any)
				if not same_scope(req_chat, req_org) then
					return
				end
				busy:set(false)
				error_msg:set(note_error_message(err))
			end)
	end

	local function comment_row(comment: multiplayer.ChatComment): Node
		return ui.presence(function(): string
			local id = chat_id:get()
			local share = multiplayer.share_for(id)
			local anchor_id = comment.reply_to_message_id
			local anchor_key = ""
			if type(anchor_id) == "string" and anchor_id ~= "" then
				local msgs = props.messages or chat_store.messages
				local sess = chat_store.session:get()
				local has_msgs = props.messages ~= nil or (sess ~= nil and sess.id == id and sess.state == "ready")
				if has_msgs then
					local found = Comments.message_summary(msgs, anchor_id)
					anchor_key = if found then `found:{found.author}:{found.excerpt}` else "missing"
				else
					anchor_key = "pending"
				end
			elseif comment.anchor then
				local live_prev = ""
				local live_code = ""
				if comment.anchor.kind == "preview" and id then
					local pinfo = resolve_preview_anchor_for(id, comment.anchor)
					live_prev = if pinfo then `{pinfo.url or ""}:{tostring(pinfo.stale)}:{pinfo.live_rev or ""}` else ""
				elseif comment.anchor.kind == "code" and id then
					local sess = chat_store.session:get()
					live_code = check_code_anchor_status(share, sess, id, comment.anchor, true)
				end
				anchor_key = `{comment.anchor.kind}:{comment.anchor.file_path or comment.anchor.url or comment.anchor.selector or ""}:{tostring(comment.anchor.start_line)}:{tostring(comment.anchor.end_line)}:{comment.anchor.revision or ""}:{live_prev}:{live_code}`
			end
			return `{if share then share.role else ""}:{tostring(share and share.frozen)}:{notes_readonly_reason:get() or ""}:{comment.id}:{tostring(comment.rev_seq)}:{tostring(editing_id:get() == comment.id)}:{tostring(comment.edited_at)}:{tostring(comment.resolved_at)}:{tostring(comment.resolved_by_user_id)}:{tostring(comment.reopened_at)}:{tostring(comment.reopened_by_user_id)}:{tostring(comment.reviewed_request_message_id)}:{tostring(comment.reviewed_result_message_id)}:{comment.body}:{anchor_key}`
		end, function(): Node
			local members = settings_store.members:get()
			local me: any = auth.user:get()
			local my_id = if me and type(me.id) == "string" then me.id else nil
			local author = multiplayer.resolve_member(comment.author_user_id, members, me)
			local mine = my_id ~= nil and comment.author_user_id == my_id
			local is_editing = editing_id:get() == comment.id
			local is_edited = comment.edited_at ~= nil and comment.edited_at ~= "" and comment.edited_at ~= false

			local edit_content: Node? = if is_editing
				then ui.column {
					w_full = true,
					gap = "$space.2",
					ui.div {
						id = `team-note-edit-input-{comment.id}`,
						w_full = true,
						ds.TextArea {
							w_full = true,
							value = edit_draft,
							label = locale.t("multiplayer.notes.edit_placeholder"),
							rows = 2,
							max_rows = 5,
							placeholder = locale.t("multiplayer.notes.edit_placeholder"),
						},
					},
					ui.row {
						gap = "$space.2",
						items = "center",
						ds.Button {
							id = `team-note-save-{comment.id}`,
							size = "xs",
							tone = "primary",
							on_click = function()
								local id = chat_id:peek()
								local body = trim(edit_draft:peek())
								if not id or body == "" or busy:peek() then
									return
								end
								local req_chat = id
								local req_org = current_org_id()
								busy:set(true)
								error_msg:set(nil)
								multiplayer
									.edit_comment(id, comment.id, body)
									:after(function()
										if not same_scope(req_chat, req_org) then
											return
										end
										busy:set(false)
										editing_id:set(nil)
										edit_draft:set("")
									end, function(err: any)
										if not same_scope(req_chat, req_org) then
											return
										end
										busy:set(false)
										error_msg:set(note_error_message(err))
									end)
							end,
							locale.t("multiplayer.notes.save"),
						},
						ds.Button {
							id = `team-note-cancel-{comment.id}`,
							size = "xs",
							tone = "ghost",
							on_click = function()
								editing_id:set(nil)
								edit_draft:set("")
							end,
							locale.t("multiplayer.notes.cancel"),
						},
					},
				}
				else nil

			local share = multiplayer.share_for(chat_id:get())
			local readonly_now = notes_readonly_reason:get() ~= nil
			local resolved = Comments.is_resolved(comment)
			local resolvable = not readonly_now and Comments.can_resolve(comment, share, my_id)
			local actions: { comment_ds.Action } = {}
			if resolvable then
				local req_chat = comment.chat_id
				local req_org = current_org_id()
				table.insert(actions, {
					id = `team-note-resolve-{comment.id}`,
					icon = if resolved then "refresh" else "check-circle",
					label = locale.t(if resolved then "multiplayer.notes.reopen" else "multiplayer.notes.resolve"),
					on_click = function()
						if busy:peek() then
							return
						end
						busy:set(true)
						error_msg:set(nil)
						multiplayer
							.resolve_comment(req_chat, comment.id, not resolved)
							:after(function()
								if not same_scope(req_chat, req_org) then
									return
								end
								busy:set(false)
							end, function(err: any)
								if not same_scope(req_chat, req_org) then
									return
								end
								busy:set(false)
								error_msg:set(note_error_message(err))
							end)
					end,
				})
			end
			if not readonly_now and not resolved and share and not share.frozen and share.archived ~= true then
				local req_chat = comment.chat_id
				local req_org = current_org_id()
				table.insert(actions, {
					id = `team-note-request-review-{comment.id}`,
					icon = "bell",
					label = locale.t("multiplayer.notes.request_review"),
					on_click = function()
						if busy:peek() then
							return
						end
						busy:set(true)
						error_msg:set(nil)
						multiplayer
							.request_comment_review(req_chat, comment.id)
							:after(function()
								if not same_scope(req_chat, req_org) then
									return
								end
								busy:set(false)
								ds.toast.show { title = locale.s("multiplayer.notes.request_review_sent"), tone = "success", min_bottom = 120 }
							end, function(err: any)
								if not same_scope(req_chat, req_org) then
									return
								end
								busy:set(false)
								error_msg:set(note_error_message(err))
							end)
					end,
				})
			end
			if not readonly_now and mine then
				table.insert(actions, {
					id = `team-note-edit-{comment.id}`,
					icon = "pen",
					label = locale.t("multiplayer.notes.edit"),
					on_click = function()
						editing_id:set(comment.id)
						edit_draft:set(comment.body)
					end,
				})
				table.insert(actions, {
					id = `team-note-delete-{comment.id}`,
					icon = "trash-bin-minimalistic",
					label = locale.t("multiplayer.notes.delete"),
					danger = true,
					on_click = function()
						local id = chat_id:peek()
						if not id or busy:peek() then
							return
						end
						local req_chat = id
						local req_org = current_org_id()
						busy:set(true)
						error_msg:set(nil)
						multiplayer
							.delete_comment(id, comment.id)
							:after(function()
								if not same_scope(req_chat, req_org) then
									return
								end
								busy:set(false)
								if editing_id:peek() == comment.id then
									editing_id:set(nil)
								end
							end, function(err: any)
								if not same_scope(req_chat, req_org) then
									return
								end
								busy:set(false)
								error_msg:set(note_error_message(err))
							end)
					end,
				})
			elseif not readonly_now and Comments.can_review(share) then
				local org = current_org_id()
				table.insert(actions, {
					id = `team-note-review-{comment.id}`,
					icon = "pen",
					label = locale.t("multiplayer.notes.review"),
					on_click = function()
						local id = comment.chat_id
						if not same_scope(id, org) then return end
						Comments.review(comment, author.name)
					end,
				})
			end

			local cur_id = chat_id:peek()
			local cur_org = current_org_id()
			local msgs = props.messages or chat_store.messages
			local sess = chat_store.session:peek()
			local has_msgs = props.messages ~= nil or (sess ~= nil and sess.id == cur_id and sess.state == "ready")
			-- Code anchors NEVER grant local file or device access to viewers or non-local participants.
			local can_open_files = (share == nil or share.role == "owner")
				and sess ~= nil
				and sess.id == cur_id
				and sess.device ~= nil
				and sess.device == sessions.here:peek()
			local quote_node = Comments.card_anchor(comment, {
				prefix = "team-note",
				messages = msgs,
				has_messages = has_msgs,
				can_open_files = can_open_files,
				code_status = function(a: multiplayer.CommentAnchor): "available" | "stale" | "unavailable"
					return check_code_anchor_status(share, sess, cur_id, a, false)
				end,
				on_open_code = function(file_path: string, line: number, a: multiplayer.CommentAnchor)
					if not cur_id or not same_scope(cur_id, cur_org) then
						return
					end
					local live_share = multiplayer.peek_share_for(cur_id)
					local live_sess = chat_store.session:peek()
					local status = check_code_anchor_status(live_share, live_sess, cur_id, a, false)
					if status == "unavailable" then
						error_msg:set(locale.s("multiplayer.notes.anchor_unavailable"))
						return
					end
					local safe_path = if FilesMod and FilesMod.safe_relative_path
						then FilesMod.safe_relative_path(file_path, nil)
						else file_path
					if not safe_path then
						return
					end
					local panel: any = boundary.load("@app/screens/panel")
					if panel and panel.open_file then
						panel.open_file(cur_id, safe_path, route.project:peek(), { line = line })
					end
				end,
				preview_status = function(a: multiplayer.CommentAnchor): { url: string?, stale: boolean }?
					local pinfo = resolve_preview_anchor_for(cur_id, a)
					if not pinfo then
						return nil
					end
					return { url = pinfo.url, stale = pinfo.stale }
				end,
				on_open_preview = function(_url: string, a: multiplayer.CommentAnchor)
					if not cur_id or not same_scope(cur_id, cur_org) then
						return
					end
					local live_info = resolve_preview_anchor_for(cur_id, a)
					if not live_info or not live_info.url or live_info.stale then
						error_msg:set(locale.s("multiplayer.notes.anchor_unavailable"))
						return
					end
					local panel: any = boundary.load("@app/screens/panel")
					if panel and panel.open_url then
						panel.open_url(cur_id, live_info.url)
					end
				end,
			})
			local footer_node = Comments.card_footer(comment, members, me, "team-note")

			local function is_note_highlighted(): boolean
				return Comments.is_comment_highlighted(comment.chat_id, comment.id)
			end
			local note_ref = ui.ref()
			note_refs[comment.id] = note_ref
			ui.on_cleanup(function()
				if note_refs[comment.id] == note_ref then
					note_refs[comment.id] = nil
				end
			end)
			return ui.div {
				id = `team-note-{comment.id}`,
				ref = note_ref,
				w_full = true,
				relative = true,
				rounded = "$radius.md",
				bg = function(): string
					return if is_note_highlighted() then "$zeron.tone.accent.wash" else "#00000000"
				end,
				ui.show(is_note_highlighted, ui.div {
					id = `team-note-highlight-{comment.id}`,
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
					author = {
						id = author.user_id,
						name = author.name,
						src = author.avatar,
					},
					at = multiplayer.parse_timestamp(comment.created_at),
					body = comment.body,
					quote = quote_node,
					mine = mine,
					edited = is_edited,
					actions = if #actions > 0 then (actions :: any) else nil,
					content = edit_content,
					footer = footer_node,
				},
			}
		end)
	end

	local input = ui.column {
		w_full = true,
		shrink = 0,
		gap = "$space.2",
		ui.show(function(): boolean
			return #mention_candidates:get() > 0 or picker_forced:get()
		end, ui.column {
			id = if inline then "inline-comment-mention-picker" else "team-notes-mention-picker",
			w_full = true,
			shrink = 0,
			p = "$space.1",
			rounded = "$radius.md",
			bg = "$surface.raised",
			border = 1,
			border_color = "$border.subtle",
			gap = "$space.1",
			ui.each(mention_candidates, function(member: any): Node
				local me: any = auth.user:peek()
				local my_id = if me and type(me.id) == "string" then me.id else nil
				local uid = multiplayer.member_user_id(member, my_id) or ""
				local who = multiplayer.resolve_member(uid, settings_store.members:get(), me)
				local function is_selected(): boolean
					local list = mention_candidates:get()
					local idx = mention_index:get()
					return list[idx] == member
				end
				return ui.button {
					id = if inline then `inline-comment-mention-{uid}` else `team-note-mention-{uid}`,
					role = "option",
					selected = is_selected,
					w_full = true,
					px = "$space.2",
					py = "$space.1",
					rounded = "$radius.sm",
					cursor = "pointer",
					bg = function(): string
						return if is_selected() then "$hover" else "#00000000"
					end,
					border = 0,
					hover = {},
					active = { bg = "$pressed" },
					focus = { outline = 0, border = 0 },
					label = who.name,
					on_hover = function(inside: boolean)
						if inside then
							local pos = table.find(mention_candidates:peek(), member)
							if pos then
								mention_index:set(pos)
							end
						end
					end,
					on_click = function()
						insert_mention(member)
					end,
					ds.Person {
						id = who.user_id,
						name = who.name,
						src = who.avatar,
						detail = `@{multiplayer.mention_handle(member, my_id)}`,
						size = 20,
					},
				}
			end, {
				key = function(member: any): string
					return multiplayer.member_user_id(member) or tostring(member.name or "")
				end,
			}),
			ui.show(function(): boolean
				return #mention_candidates:get() == 0 and picker_forced:get()
			end, ui.row {
				id = if inline then "inline-comment-mention-empty" else "team-notes-mention-empty",
				w_full = true,
				px = "$space.2",
				py = "$space.1",
				items = "center",
				ui.text {
					function(): string
						local st = settings_store.status:get()
						if st.orgs == "loading" or st.members == "loading" then
							return locale.s("ds.mention_launcher.loading")
						end
						return locale.s("ds.mention_launcher.empty.people")
					end,
					literal = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			}),
		}),
		if not inline then ui.div { h = 1, w_full = true, shrink = 0, bg = "$border.subtle" } else nil,
		ui.column {
			w_full = true,
			shrink = 0,
			gap = "$space.2",
			pt = "$space.2",
			ui.row {
				id = if inline then "inline-comment-destination" else "team-notes-destination",
				class = "composer-destination",
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.row {
					shrink = 0,
					items = "center",
					gap = "$space.1",
					px = "$space.2",
					py = "$zeron.space.hair",
					rounded = "$radius.full",
					bg = "$zeron.secondary.bg",
					color = "$text.secondary",
					ds.Icon { name = "eye-closed", size = 12 },
					ui.text {
						function(): string
							return SendDestination.team_note(inline, nil).badge
						end,
						literal = true,
						shrink = 0,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
					},
				},
				ui.text {
					function(): string
						return SendDestination.team_note(inline, nil).detail
					end,
					literal = true,
					grow = 1,
					min_w = 0,
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			},
			ui.show(function(): boolean return access_plan:get() ~= nil end, ui.text {
				id = if inline then "inline-comment-invite-hint" else "team-notes-invite-hint",
				function(): string
					local plan = access_plan:get()
					return if plan then MentionAccess.hint(plan) else ""
				end,
				literal = true,
				text_size = "$font.size.sm",
				color = "$text.secondary",
				wrap = true,
			}),
			ui.show(function(): boolean
				return reply_target:get() ~= nil
			end, ui.row {
				id = if inline then "inline-comment-reply-target" else "team-notes-reply-target",
				class = "comment-reply-target",
				w_full = true,
				shrink = 0,
				px = "$space.2",
				py = "$space.2",
				gap = "$space.2",
				items = "start",
				rounded = "$radius.md",
				bg = "$zeron.secondary.bg",
				border = 1,
				border_color = "$border.subtle",
				ui.div {
					w = 2,
					h_full = true,
					min_h = 20,
					shrink = 0,
					rounded = "$radius.full",
					bg = "$accent",
					aria_hidden = true,
				},
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					ui.text {
						function(): string
							local t = reply_target:get()
							if not t then return "" end
							if t.kind ~= "message" then
								return if t.author ~= "" then t.author else Comments.anchor_headline(t.anchor)
							end
							local who = if t.author ~= "" then t.author else locale.s("ds.transcript.message_from")
							return locale.s("multiplayer.notes.replying_to", { name = who })
						end,
						literal = true,
						truncate = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ui.show(function(): boolean
						local t = reply_target:get()
						return t ~= nil and t.excerpt ~= ""
					end, ui.text {
						function(): string
							local t = reply_target:get()
							return if t then t.excerpt else ""
						end,
						literal = true,
						wrap = true,
						text_size = "$font.size.xs",
						color = "$text.secondary",
					}),
				},
				ds.IconButton {
					id = if inline then "inline-comment-reply-clear" else "team-notes-reply-clear",
					icon = "close",
					label = locale.t("multiplayer.notes.clear_target"),
					tooltip = locale.s("multiplayer.notes.clear_target"),
					size = "sm",
					tone = "quiet",
					on_click = function()
						Comments.clear_target(chat_id:peek())
					end,
				},
			}),
			ui.div {
				id = if inline then "inline-comment-input-wrap" else "team-notes-input-wrap",
				w_full = true,
				ds.TextArea {
					w_full = true,
					input_ref = input_ref,
					value = draft,
					label = locale.t(if inline then "multiplayer.notes.comment" else "multiplayer.notes.input_label"),
					placeholder = locale.t(if inline then "multiplayer.notes.inline_placeholder" else "multiplayer.notes.placeholder"),
					rows = if inline then 1 else 2,
					max_rows = 5,
					on_key = function(e: any): boolean
						local list = mention_candidates:peek()
						if #list == 0 then
							if inline and e.key == "Enter" and not e.shift and not e.alt then
								submit_note()
								return true
							end
							if e.key == "Escape" and picker_forced:peek() then
								picker_forced:set(false)
								return true
							end
							return false
						end
						if e.key == "ArrowDown" or e.key == "ArrowUp" then
							local step = if e.key == "ArrowDown" then 1 else -1
							mention_index:set((mention_index:peek() - 1 + step) % #list + 1)
							return true
						elseif (e.key == "Enter" and not e.cmd) or e.key == "Tab" then
							local chosen = list[mention_index:peek()] or list[1]
							if chosen then
								insert_mention(chosen)
								return true
							end
						elseif e.key == "Escape" then
							picker_forced:set(false)
							return true
						end
						return false
					end,
					on_submit = function()
						submit_note()
					end,
				},
			},
			ui.show(function(): boolean
				return error_msg:get() ~= nil
			end, ui.text {
				function(): any
					return error_msg:get() or ""
				end,
				text_size = "$font.size.xs",
				color = "$zeron.tone.danger.ink",
			}),
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ds.Button {
					id = if inline then "inline-comment-mention-btn" else "team-notes-mention-btn",
					size = "xs",
					tone = "ghost",
					on_click = function()
						local next_open = not picker_forced:peek()
						picker_forced:set(next_open)
						if next_open then
							ensure_members_loaded()
						end
					end,
					locale.t("multiplayer.notes.mention_btn"),
				},
				if not inline
					then ds.Button {
						id = "team-notes-request-review-toggle",
						size = "xs",
						tone = function(): any
							return if request_review_on_post:get() then "secondary" else "ghost"
						end,
						on_click = function()
							request_review_on_post:toggle()
						end,
						locale.t("multiplayer.notes.request_review_toggle"),
					}
					else nil,
				ui.div { grow = 1 },
				ds.Button {
					id = if inline then "inline-comment-post-btn" else "team-notes-post-btn",
					size = "sm",
					tone = "primary",
					disabled = function(): boolean
						local id = chat_id:get()
						return busy:get() or not id or trim(draft:get()) == ""
					end,
					busy = busy,
					on_click = submit_note,
					locale.t(if inline then "multiplayer.notes.post_comment" else "multiplayer.notes.post"),
				},
			},
		},
	}
	local readonly_notice = ui.presence(notes_readonly_reason, function(reason: string): Node
		local tone: ds.BannerTone = if reason == "archived" then "neutral" else "warning"
		local icon: any = if reason == "deleted"
			then "trash-bin-minimalistic"
			elseif reason == "revoked" then "shield-check"
			elseif reason == "archived" then "archive-minimalistic"
			else "info-circle"
		local title = if reason == "deleted"
			then "This shared chat was deleted. Team Notes are read-only."
			elseif reason == "revoked" then "Your access to this shared chat was removed. Team Notes are read-only."
			elseif reason == "archived" then "This chat is archived. Team Notes are read-only."
			else "This chat is no longer available. Team Notes are read-only."
		return ui.div {
			id = "team-notes-readonly-banner",
			w_full = true,
			shrink = 0,
			ds.Banner {
				tone = tone,
				icon = icon,
				title = title,
			},
		}
	end)

	local composer_area = ui.show(function(): boolean
		return notes_readonly_reason:get() == nil
	end, input, readonly_notice)

	if inline then
		return ui.column {
			id = "inline-comment-composer",
			w_full = true,
			rounded = "$radius.lg",
			p = "$space.2",
			bg = "$surface.raised",
			border = 1,
			border_color = "$border.subtle",
			composer_area,
		}
	end

	return ui.column {
		id = "team-notes-panel",
		w_full = true,
		h_full = true,
		min_h = 0,
		gap = "$space.2",
		p = "$space.3",
		ui.show(function(): boolean
			local id = chat_id:get()
			return (id ~= nil and #multiplayer.proposals_for(id) > 0) or Proposals.active_panel_tab:get() == "proposals"
		end, ui.row {
			id = "team-notes-subtabs",
			w_full = true,
			shrink = 0,
			gap = "$space.1",
			items = "center",
			ds.Button {
				id = "team-notes-tab-notes",
				size = "xs",
				tone = function(): any
					return if Proposals.active_panel_tab:get() ~= "proposals" then "secondary" else "ghost"
				end,
				on_click = function()
					Proposals.active_panel_tab:set("notes")
				end,
				locale.t("multiplayer.notes.button"),
			},
			ds.Button {
				id = "team-notes-tab-proposals",
				size = "xs",
				tone = function(): any
					return if Proposals.active_panel_tab:get() == "proposals" then "secondary" else "ghost"
				end,
				on_click = function()
					Proposals.active_panel_tab:set("proposals")
				end,
				ui.row {
					items = "center",
					gap = "$space.1",
					ui.text {
						locale.t("multiplayer.proposals.button"),
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
					},
					ui.show(function(): boolean
						return multiplayer.open_proposals_count(chat_id:get()) > 0
					end, ds.Count {
						n = function(): number
							return multiplayer.open_proposals_count(chat_id:get())
						end,
						tone = "accent",
					}),
				},
			},
		}),
		ui.show(function(): boolean
			return Proposals.active_panel_tab:get() == "proposals"
		end, function(): Node
			return Proposals.Panel { session = chat_id:get(), messages = props.messages }
		end, ui.column {
			w_full = true,
			grow = 1,
			min_h = 0,
			gap = "$space.2",
			ui.div {
				id = "team-notes-agent-notice",
				w_full = true,
				shrink = 0,
				ds.Banner {
					tone = "info",
					icon = "eye-closed",
					title = locale.t("multiplayer.notes.private_notice"),
				},
			},
			ui.show(function(): boolean
				return has_resolved:get() or filter_mode:get() ~= "all"
			end, ui.row {
				id = "team-notes-filter-bar",
				w_full = true,
				shrink = 0,
				gap = "$space.1",
				items = "center",
				ds.Button {
					id = "team-notes-filter-all",
					size = "xs",
					tone = function(): any
						return if filter_mode:get() == "all" then "secondary" else "ghost"
					end,
					on_click = function() filter_mode:set("all") end,
					locale.t("multiplayer.notes.filter_all"),
				},
				ds.Button {
					id = "team-notes-filter-open",
					size = "xs",
					tone = function(): any
						return if filter_mode:get() == "open" then "secondary" else "ghost"
					end,
					on_click = function() filter_mode:set("open") end,
					locale.t("multiplayer.notes.filter_open"),
				},
				ds.Button {
					id = "team-notes-filter-resolved",
					size = "xs",
					tone = function(): any
						return if filter_mode:get() == "resolved" then "secondary" else "ghost"
					end,
					on_click = function() filter_mode:set("resolved") end,
					locale.t("multiplayer.notes.filter_resolved"),
				},
			}),
			ui.show(function(): boolean
				return comments_state:get() == "disconnected"
			end, ui.div {
				id = "team-notes-disconnected-banner",
				w_full = true,
				shrink = 0,
				ds.Banner {
					tone = "warning",
					icon = "wifi-off",
					title = locale.t("multiplayer.notes.disconnected_banner"),
					action = {
						label = locale.t("common.retry"),
						on_click = function()
							multiplayer.retry_active()
						end,
					},
				},
			}),
			ui.show(function(): boolean
				return comments_state:get() == "failed"
			end, ui.div {
				id = "team-notes-failed-callout",
				w_full = true,
				shrink = 0,
				ds.Callout {
					tone = "danger",
					title = locale.t("multiplayer.notes.failed_title"),
					body = locale.t("multiplayer.notes.failed_body"),
					action = {
						label = locale.t("common.retry"),
						primary = true,
						on_click = function()
							multiplayer.retry_active()
						end,
					},
				},
			}),
			ui.scroll {
				id = "team-notes-stream",
				ref = stream_ref,
				offset = stream_offset,
				on_wheel = function()
					stream_wheeled_at = ui.now()
				end,
				grow = 1,
				w_full = true,
				min_h = 0,
				overscroll = "contain",
				ui.column {
					w_full = true,
					gap = "$space.2",
					ui.show(function(): boolean
						return comments_state:get() == "loading"
					end, ui.row {
						id = "team-notes-loading",
						w_full = true,
						items = "center",
						justify = "center",
						gap = "$space.2",
						py = "$space.4",
						ds.ProgressRing { size = 14, tone = "neutral", label = locale.t("multiplayer.notes.loading") },
						ui.text {
							locale.t("multiplayer.notes.loading"),
							text_size = "$font.size.sm",
							color = "$text.secondary",
						},
					}),
					ui.each(comments, comment_row, {
						key = function(c: multiplayer.ChatComment): string
							return `{c.id}:{c.seq}:{tostring(c.rev_seq)}:{tostring(c.edited_at)}:{tostring(c.resolved_at)}:{tostring(c.reviewed_request_message_id)}:{tostring(c.reviewed_result_message_id)}:{c.body}`
						end,
					}),
					ui.show(function(): boolean
						local st = comments_state:get()
						return #comments:get() == 0 and st ~= "loading" and st ~= "disconnected" and st ~= "failed"
					end, ui.div {
						id = "team-notes-empty",
						w_full = true,
						py = "$space.6",
						ds.EmptyState {
							icon = "chat-round-line",
							size = "sm",
							title = locale.t("multiplayer.notes.empty_title") :: any,
							body = locale.t("multiplayer.notes.empty_body") :: any,
						},
					}),
				},
			},
			composer_area,
		}),
	}
end

export type ViewerFooter = {
	origin: (() -> ds.ComposerOrigin?)?,
	usage: (() -> ds.ComposerUsage?)?,
	toolbar_id: string?,
}

-- A separate draft and send path prevent a comment becoming a prompt on promotion.
function M.with_viewer_input(
	id: () -> string?,
	viewer: () -> boolean,
	messages: any,
	agent: Node,
	resize: ((size: { w: number, h: number }) -> ())?,
	footer: ViewerFooter?
): Node
	return ui.column {
		w_full = true,
		ui.show(function(): boolean return not viewer() end, agent),
		ui.presence(function(): string?
			return if viewer() then id() else nil
		end, function(chat: string): Node
			return ui.column {
				w_full = true,
				on_resize = resize,
				M.Tab { session = chat, inline = true, messages = messages },
				if footer and footer.origin
					then ds.ComposerOrigin.Bar {
						origin = footer.origin,
						usage = footer.usage,
						toolbar_id = footer.toolbar_id,
						origin_id = "inline-comment-origin",
						context_id = "inline-comment-context",
					}
					else nil,
			}
		end),
	}
end

return M
