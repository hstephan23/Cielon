--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local chat_store = require("@app/screens/chat/store")
local Comments = require("@app/screens/chat/thread_comments")
local route = require("@app/screens/shell/route")
local settings_store = require("@app/screens/settings/store")
local boundary = require("@app/screens/shell/boundary")
local ds = require("@ds")
local locale = require("@ds/locale")

local M = {}

export type CatchUpItem = {
	id: string,
	section: "decisions" | "work" | "questions",
	kind: string,
	headline: string,
	body: string?,
	actor_id: string?,
	actor_name: string?,
	actor_avatar: string?,
	detail: string?,
	detail_mono: boolean?,
	comment_id: string?,
	proposal_id: string?,
	message_id: string?,
	result_message_id: string?,
}

export type CatchUpSummary = {
	decisions: { CatchUpItem },
	work: { CatchUpItem },
	questions: { CatchUpItem },
	total: number,
	first_visit: boolean,
}

type ActiveScope = {
	key: string,
	org_id: string,
	user_id: string,
	chat_id: string,
	baseline_captured: boolean,
	baseline: multiplayer.ChatVisitCursor?,
	fully_loaded: boolean,
	clean: boolean,
	recorded: boolean,
	can_advance: boolean,
	has_streaming: boolean,
	earliest_streaming_ms: number?,
	last_message_id: string?,
	last_comment_seq: number,
	last_reaction_seq: number,
}

local modal_used = ui.shared("chat.catch_up_modal_used", false)
local open = ui.state("chat_catch_up_open", false)
local modal_chat_id = ui.state("chat_catch_up_chat_id", "" :: string)
local busy = ui.state("chat_catch_up_busy", false)
local error_msg = ui.state("chat_catch_up_error", nil :: string?)

-- Reactive snapshot of the active thread's captured baseline and load readiness.
local tracker_state = ui.state("chat_catch_up_tracker", {
	scope_key = "",
	chat_id = nil :: string?,
	baseline_captured = false,
	baseline = nil :: multiplayer.ChatVisitCursor?,
	ready = false,
	last_message_id = nil :: string?,
	last_comment_seq = 0,
	last_reaction_seq = 0,
})

local active_scope: ActiveScope? = nil
local record_seq = 0

M.is_open = open

local function auth_org_peek(): string?
	local a: any = auth.account:peek()
	return if type(a) == "table" then a.organization_id else nil
end

local function auth_org_get(): string?
	local a: any = auth.account:get()
	return if type(a) == "table" then a.organization_id else nil
end

local function auth_uid_peek(): string?
	local u: any = auth.user:peek()
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function auth_uid_get(): string?
	local u: any = auth.user:get()
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function has_timestamp(val: any): boolean
	return val ~= nil and val ~= "" and val ~= false
end

local function parse_ms(val: any): number
	if type(val) == "number" then
		return if val > 1e12 then math.floor(val) else math.floor(val * 1000)
	end
	local secs = multiplayer.parse_timestamp(val)
	return if secs then secs * 1000 else 0
end

local function message_time_ms(m: any): number
	if type(m) ~= "table" then
		return 0
	end
	if type(m.created_at) == "number" and m.created_at > 0 then
		return parse_ms(m.created_at)
	end
	if type(m.started) == "number" and m.started > 0 then
		return parse_ms(m.started)
	end
	if m.timestamp ~= nil then
		local t = parse_ms(m.timestamp)
		if t > 0 then
			return t
		end
	end
	return parse_ms(m.created_at or m.at)
end

local function is_durable_transcript_row(m: any): boolean
	if type(m) ~= "table" then
		return false
	end
	if type(m.id) ~= "string" or m.id == "" then
		return false
	end
	if m.role ~= "user" and m.role ~= "assistant" then
		return false
	end
	if m.held == true or m.here == true then
		return false
	end
	if type(m.waiting) == "string" and m.waiting ~= "" then
		return false
	end
	return true
end

local function is_completed_durable_message(m: any): boolean
	return is_durable_transcript_row(m) and m.streaming ~= true
end

local function is_incomplete_session(sess: any): boolean
	if type(sess) ~= "table" then
		return true
	end
	return sess.partial == true
		or sess.truncated == true
		or sess.incomplete == true
		or sess.has_more_history == true
end

local function compute_seen_cursor(
	msgs: { any },
	baseline: multiplayer.ChatVisitCursor?
): (string?, boolean, boolean, number?)
	local base_id = if baseline and type(baseline.last_message_id) == "string" and baseline.last_message_id ~= ""
		then baseline.last_message_id
		else nil
	local base_idx: number? = nil
	local has_streaming = false
	local earliest_streaming_ms: number? = nil
	local last_completed: any = nil
	local last_completed_idx: number? = nil
	local any_completed_timestamped = false

	for i, m in msgs do
		if type(m) == "table" then
			if base_id and m.id == base_id then
				base_idx = i
			end
			if m.streaming == true then
				has_streaming = true
				local ts = message_time_ms(m)
				if ts > 0 and (earliest_streaming_ms == nil or ts < earliest_streaming_ms) then
					earliest_streaming_ms = ts
				end
			elseif is_completed_durable_message(m) then
				last_completed = m
				last_completed_idx = i
				if message_time_ms(m) > 0 then
					any_completed_timestamped = true
				end
			end
		end
	end

	if not baseline or not base_id then
		local id = if last_completed then last_completed.id else nil
		return id, true, has_streaming, earliest_streaming_ms
	end

	if base_idx ~= nil then
		if last_completed and last_completed_idx ~= nil and last_completed_idx > base_idx then
			return last_completed.id, true, has_streaming, earliest_streaming_ms
		end
		return base_id, true, has_streaming, earliest_streaming_ms
	end

	-- Baseline message is outside the loaded window: only advance when loaded completed rows
	-- provide explicit timestamp evidence at or past the previous visit timestamp.
	if last_completed and any_completed_timestamped then
		local last_ts = message_time_ms(last_completed)
		if last_ts > 0 and last_ts >= baseline.last_visited_at then
			return last_completed.id, true, has_streaming, earliest_streaming_ms
		end
	end
	return base_id, false, has_streaming, earliest_streaming_ms
end

local function effective_visit_timestamp(scope: ActiveScope): number
	local now_ms = os.time() * 1000
	if not scope.has_streaming then
		return now_ms
	end
	local floor_ms = if scope.baseline then scope.baseline.last_visited_at else 0
	local ceil_ms = if scope.earliest_streaming_ms and scope.earliest_streaming_ms > 0
		then scope.earliest_streaming_ms - 1
		else (now_ms - 1)
	local clamped = math.min(now_ms, ceil_ms)
	if clamped < floor_ms then
		return floor_ms
	end
	return clamped
end

local function message_text(m: any): string
	if not m then
		return ""
	end
	if type(m.copy) == "string" and m.copy ~= "" then
		return m.copy
	end
	if type(m.text) == "string" and m.text ~= "" then
		return m.text
	end
	if type(m.blocks) == "table" then
		local parts: { string } = {}
		for _, b in m.blocks do
			if b.kind == "text" and type(b.text) == "string" and b.text ~= "" then
				table.insert(parts, b.text)
			end
		end
		return table.concat(parts, " ")
	end
	return ""
end

local function ask_preview(ask: chat_store.Ask): string
	if ask.kind == "approval" and type(ask.approval) == "table" then
		local ap: any = ask.approval
		local tool = if type(ap.tool) == "string" and ap.tool ~= "" then ap.tool else nil
		local summary = if type(ap.summary) == "string" and ap.summary ~= ""
			then ap.summary
			elseif type(ap.command) == "string" and ap.command ~= "" then ap.command
			elseif type(ap.title) == "string" and ap.title ~= "" then ap.title
			else nil
		if tool and summary then
			return `{tool}: {Comments.normalize_excerpt(summary)}`
		elseif summary then
			return Comments.normalize_excerpt(summary)
		elseif tool then
			return tool
		end
	elseif type(ask.question) == "table" then
		local q: any = ask.question
		local first = if type(q.questions) == "table" then q.questions[1] else q
		if type(first) == "table" then
			local text = first.question or first.header or first.title
			if type(text) == "string" and text ~= "" then
				return Comments.normalize_excerpt(text)
			end
		end
	end
	return locale.s("ds.status.input_long")
end

local function publish_tracker(s: ActiveScope?, ready_now: boolean)
	if not s then
		tracker_state:set({
			scope_key = "",
			chat_id = nil,
			baseline_captured = false,
			baseline = nil,
			ready = false,
			last_message_id = nil,
			last_comment_seq = 0,
			last_reaction_seq = 0,
		})
		return
	end
	tracker_state:set({
		scope_key = s.key,
		chat_id = s.chat_id,
		baseline_captured = s.baseline_captured,
		baseline = if s.baseline then table.clone(s.baseline) else nil,
		ready = ready_now,
		last_message_id = s.last_message_id,
		last_comment_seq = s.last_comment_seq,
		last_reaction_seq = s.last_reaction_seq,
	})
end

local function maybe_record_departure(prev: ActiveScope?)
	if not prev or not prev.fully_loaded or not prev.clean or prev.recorded then
		return
	end
	if not auth.signed_in:peek() then
		return
	end
	if auth_org_peek() ~= prev.org_id or auth_uid_peek() ~= prev.user_id then
		return
	end
	if multiplayer.peek_share_for(prev.chat_id) == nil then
		return
	end
	local base = prev.baseline
	local msg_advanced = if base
		then (prev.last_message_id ~= nil and prev.last_message_id ~= base.last_message_id)
		else (prev.last_message_id ~= nil)
	local comments_advanced = prev.last_comment_seq > (if base then base.last_comment_seq else 0)
	local reactions_advanced = prev.last_reaction_seq > (if base then base.last_reaction_seq else 0)
	if not prev.can_advance and not comments_advanced and not reactions_advanced then
		return
	end
	if base and prev.has_streaming and not msg_advanced and not comments_advanced and not reactions_advanced then
		return
	end
	if not base and prev.has_streaming and not msg_advanced and not comments_advanced and not reactions_advanced then
		return
	end
	prev.recorded = true
	multiplayer
		.record_visit(prev.chat_id, {
			visited_at = effective_visit_timestamp(prev),
			last_message_id = prev.last_message_id,
			last_comment_seq = prev.last_comment_seq,
			last_reaction_seq = prev.last_reaction_seq,
		})
		:after(function() end, function() end)
end

-- Pure local summary builder: never calls any model and never reads private notes or other chats.
function M.compute_summary(opts: {
	chat_id: string,
	baseline: multiplayer.ChatVisitCursor?,
	messages: { any },
	comments: { multiplayer.ChatComment },
	proposals: { multiplayer.SessionProposal }?,
	ask: chat_store.Ask?,
	members: { any }?,
	me: any?,
}): CatchUpSummary
	local decisions: { CatchUpItem } = {}
	local work: { CatchUpItem } = {}
	local questions: { CatchUpItem } = {}
	local baseline = opts.baseline
	local first_visit = baseline == nil

	-- 1. Identify transcript messages strictly after baseline.
	local new_messages: { any } = {}
	local new_msg_ids: { [string]: boolean } = {}
	local seen_old_msg_ids: { [string]: boolean } = {}
	local msgs = opts.messages or {}
	local base_idx: number? = nil
	if baseline and baseline.last_message_id and baseline.last_message_id ~= "" then
		for i, m in msgs do
			if m and m.id == baseline.last_message_id then
				base_idx = i
				break
			end
		end
	end
	for i, m in msgs do
		if m and is_durable_transcript_row(m) then
			local include = false
			if first_visit then
				include = true
			elseif base_idx ~= nil then
				include = i > base_idx
			else
				local base = baseline :: multiplayer.ChatVisitCursor
				local ts = message_time_ms(m)
				if not base.last_message_id or base.last_message_id == "" then
					include = ts == 0 or ts > base.last_visited_at
				else
					include = ts > base.last_visited_at
				end
			end
			if include then
				table.insert(new_messages, m)
				if type(m.id) == "string" and m.id ~= "" then
					new_msg_ids[m.id] = true
				end
			elseif type(m.id) == "string" and m.id ~= "" then
				seen_old_msg_ids[m.id] = true
			end
		end
	end

	-- 2. Identify shared Team Notes strictly changed since baseline.
	local new_comments: { multiplayer.ChatComment } = {}
	for _, c in opts.comments or {} do
		if c.chat_id == opts.chat_id and not has_timestamp(c.deleted_at) then
			local include = false
			if first_visit then
				include = true
			else
				local base = baseline :: multiplayer.ChatVisitCursor
				local wm = c.rev_seq or c.seq or 0
				if base.last_comment_seq > 0 then
					include = wm > base.last_comment_seq
				else
					local ts = math.max(
						parse_ms(c.created_at),
						parse_ms(c.edited_at),
						parse_ms(c.resolved_at),
						parse_ms(c.reopened_at),
						parse_ms(c.reviewed_at)
					)
					include = wm > 0 and ts > base.last_visited_at
				end
			end
			if include then
				table.insert(new_comments, c)
			end
		end
	end

	local members = opts.members or {}
	local me = opts.me

	-- 3. Decisions: live pending approval + resolved/reopened notes.
	if opts.ask and opts.ask.kind == "approval" then
		local preview = ask_preview(opts.ask)
		table.insert(decisions, {
			id = `ask-{opts.ask.request}`,
			section = "decisions",
			kind = "pending_approval",
			headline = locale.s("multiplayer.catch_up.pending_approval", { text = preview }),
			body = preview,
			detail = nil,
			comment_id = nil,
			message_id = nil,
			result_message_id = nil,
		})
	end

	for _, c in new_comments do
		local excerpt = Comments.normalize_excerpt(c.body)
		local wm = c.rev_seq or c.seq or 0
		if Comments.is_resolved(c) then
			local resolved_ms = parse_ms(c.resolved_at)
			local resolution_is_new = first_visit
				or (
					if resolved_ms > 0
						then resolved_ms > (baseline :: multiplayer.ChatVisitCursor).last_visited_at
						else wm > (baseline :: multiplayer.ChatVisitCursor).last_comment_seq
				)
			if resolution_is_new then
				local actor = multiplayer.resolve_member(c.resolved_by_user_id or c.author_user_id, members, me)
				table.insert(decisions, {
					id = `resolved-{c.id}`,
					section = "decisions",
					kind = "resolved",
					headline = locale.s("multiplayer.catch_up.resolved_item", { name = actor.name, text = excerpt }),
					body = excerpt,
					actor_id = actor.user_id,
					actor_name = actor.name,
					actor_avatar = actor.avatar,
					detail = if c.anchor then Comments.anchor_headline(c.anchor) else nil,
					detail_mono = c.anchor ~= nil,
					comment_id = c.id,
					message_id = c.reply_to_message_id,
					result_message_id = nil,
				})
			end
		elseif has_timestamp(c.reopened_at) then
			local reopened_ms = parse_ms(c.reopened_at)
			local reopen_is_new = first_visit
				or (
					if reopened_ms > 0
						then reopened_ms > (baseline :: multiplayer.ChatVisitCursor).last_visited_at
						else wm > (baseline :: multiplayer.ChatVisitCursor).last_comment_seq
				)
			if reopen_is_new then
				local actor = multiplayer.resolve_member(c.reopened_by_user_id or c.author_user_id, members, me)
				table.insert(decisions, {
					id = `reopened-{c.id}`,
					section = "decisions",
					kind = "reopened",
					headline = locale.s("multiplayer.catch_up.reopened_item", { name = actor.name, text = excerpt }),
					body = excerpt,
					actor_id = actor.user_id,
					actor_name = actor.name,
					actor_avatar = actor.avatar,
					detail = if c.anchor then Comments.anchor_headline(c.anchor) else nil,
					detail_mono = c.anchor ~= nil,
					comment_id = c.id,
					message_id = c.reply_to_message_id,
					result_message_id = nil,
				})
			end
		end
	end

	-- 4. Work done: reviewed note results + new completed assistant replies.
	local covered_results: { [string]: boolean } = {}
	for _, c in new_comments do
		if type(c.reviewed_result_message_id) == "string" and c.reviewed_result_message_id ~= "" then
			local res_id = c.reviewed_result_message_id
			local reviewed_ms = parse_ms(c.reviewed_at)
			local wm = c.rev_seq or c.seq or 0
			local result_is_new = first_visit
				or new_msg_ids[res_id] == true
				or (
					not seen_old_msg_ids[res_id]
					and (
						if reviewed_ms > 0
							then reviewed_ms > (baseline :: multiplayer.ChatVisitCursor).last_visited_at
							else wm > (baseline :: multiplayer.ChatVisitCursor).last_comment_seq
					)
				)
			if result_is_new then
				covered_results[res_id] = true
				local excerpt = Comments.normalize_excerpt(c.body)
				local reviewer = if type(c.reviewed_by_user_id) == "string" and c.reviewed_by_user_id ~= ""
					then multiplayer.resolve_member(c.reviewed_by_user_id, members, me)
					else nil
				table.insert(work, {
					id = `review_result-{c.id}`,
					section = "work",
					kind = "reviewed_result",
					headline = locale.s("multiplayer.catch_up.reviewed_result_item", { text = excerpt }),
					body = excerpt,
					actor_id = if reviewer then reviewer.user_id else nil,
					actor_name = if reviewer then reviewer.name else nil,
					actor_avatar = if reviewer then reviewer.avatar else nil,
					detail = if c.anchor then Comments.anchor_headline(c.anchor) else nil,
					detail_mono = c.anchor ~= nil,
					comment_id = c.id,
					message_id = c.reviewed_request_message_id or c.reply_to_message_id,
					result_message_id = res_id,
				})
			end
		end
	end

	-- Also check comments created before baseline whose reviewed_result landed in new_messages.
	for _, c in opts.comments or {} do
		if
			c.chat_id == opts.chat_id
			and not has_timestamp(c.deleted_at)
			and type(c.reviewed_result_message_id) == "string"
			and c.reviewed_result_message_id ~= ""
			and new_msg_ids[c.reviewed_result_message_id]
			and not covered_results[c.reviewed_result_message_id]
		then
			covered_results[c.reviewed_result_message_id] = true
			local excerpt = Comments.normalize_excerpt(c.body)
			local reviewer = if type(c.reviewed_by_user_id) == "string" and c.reviewed_by_user_id ~= ""
				then multiplayer.resolve_member(c.reviewed_by_user_id, members, me)
				else nil
			table.insert(work, {
				id = `review_result-{c.id}`,
				section = "work",
				kind = "reviewed_result",
				headline = locale.s("multiplayer.catch_up.reviewed_result_item", { text = excerpt }),
				body = excerpt,
				actor_id = if reviewer then reviewer.user_id else nil,
				actor_name = if reviewer then reviewer.name else nil,
				actor_avatar = if reviewer then reviewer.avatar else nil,
				detail = if c.anchor then Comments.anchor_headline(c.anchor) else nil,
				detail_mono = c.anchor ~= nil,
				comment_id = c.id,
				message_id = c.reviewed_request_message_id or c.reply_to_message_id,
				result_message_id = c.reviewed_result_message_id,
			})
		end
	end

	for _, m in new_messages do
		if
			m.role == "assistant"
			and not m.human_only
			and not m.streaming
			and type(m.id) == "string"
			and m.id ~= ""
			and not covered_results[m.id]
		then
			local excerpt = Comments.normalize_excerpt(message_text(m))
			if excerpt ~= "" then
				table.insert(work, {
					id = `work_msg-{m.id}`,
					section = "work",
					kind = "assistant_reply",
					headline = locale.s("multiplayer.catch_up.assistant_update", { text = excerpt }),
					body = excerpt,
					detail = nil,
					comment_id = nil,
					message_id = m.id,
					result_message_id = nil,
				})
			end
		end
	end

	-- 5. Questions still open: live pending question + unresolved Team Notes + inline human questions.
	if opts.ask and opts.ask.kind == "question" then
		local preview = ask_preview(opts.ask)
		table.insert(questions, {
			id = `ask-{opts.ask.request}`,
			section = "questions",
			kind = "pending_question",
			headline = locale.s("multiplayer.catch_up.pending_question", { text = preview }),
			body = preview,
			detail = nil,
			comment_id = nil,
			message_id = nil,
			result_message_id = nil,
		})
	end

	for _, c in new_comments do
		if not Comments.is_resolved(c) then
			local author = multiplayer.resolve_member(c.author_user_id, members, me)
			local excerpt = Comments.normalize_excerpt(c.body)
			table.insert(questions, {
				id = `open_note-{c.id}`,
				section = "questions",
				kind = "open_note",
				headline = locale.s("multiplayer.catch_up.open_note_item", { name = author.name, text = excerpt }),
				body = excerpt,
				actor_id = author.user_id,
				actor_name = author.name,
				actor_avatar = author.avatar,
				detail = if c.anchor then Comments.anchor_headline(c.anchor) else nil,
				detail_mono = c.anchor ~= nil,
				comment_id = c.id,
				message_id = c.reply_to_message_id,
				result_message_id = nil,
			})
		end
	end

	for _, m in new_messages do
		if m.human_only == true and type(m.id) == "string" and m.id ~= "" then
			local txt = message_text(m)
			if string.find(txt, "?", 1, true) ~= nil or string.find(txt, "@", 1, true) ~= nil then
				local who = if type(m.author_name) == "string" and m.author_name ~= ""
					then m.author_name
					else locale.s("ds.transcript.you")
				local excerpt = Comments.normalize_excerpt(txt)
				table.insert(questions, {
					id = `human_q-{m.id}`,
					section = "questions",
					kind = "open_thread_question",
					headline = locale.s("multiplayer.catch_up.open_thread_question", {
						name = who,
						text = excerpt,
					}),
					body = excerpt,
					actor_id = if type(m.author_user_id) == "string" and m.author_user_id ~= "" then m.author_user_id else nil,
					actor_name = who,
					detail = nil,
					comment_id = nil,
					proposal_id = nil,
					message_id = m.id,
					result_message_id = nil,
				})
			end
		end
	end

	-- 6. Fork & Propose activity strictly changed since baseline (local summary, never exposes private forks).
	for _, p in opts.proposals or {} do
		if p.chat_id == opts.chat_id then
			local updated_ms = math.max(parse_ms(p.updated_at), parse_ms(p.created_at), parse_ms(p.decided_at), parse_ms(p.applied_at))
			local include = first_visit or (baseline ~= nil and updated_ms > baseline.last_visited_at)
			if include then
				local author = multiplayer.resolve_member(p.author_user_id, members, me)
				if p.status == "applied" then
					table.insert(work, {
						id = `proposal_applied-{p.id}`,
						section = "work",
						kind = "proposal_applied",
						headline = locale.s("multiplayer.catch_up.proposal_applied", { title = p.title }),
						body = p.title,
						actor_id = author.user_id,
						actor_name = author.name,
						actor_avatar = author.avatar,
						detail = Comments.normalize_excerpt(p.rationale),
						detail_mono = false,
						comment_id = nil,
						proposal_id = p.id,
						message_id = p.applied_request_message_id,
						result_message_id = p.applied_result_message_id,
					})
				elseif p.status == "accepted" or p.status == "declined" then
					local decider = multiplayer.resolve_member(p.decided_by_user_id or p.author_user_id, members, me)
					table.insert(decisions, {
						id = `proposal_decision-{p.id}`,
						section = "decisions",
						kind = `proposal_{p.status}`,
						headline = locale.s(
							if p.status == "accepted" then "multiplayer.catch_up.proposal_accepted" else "multiplayer.catch_up.proposal_declined",
							{ name = decider.name, title = p.title }
						),
						body = p.title,
						actor_id = decider.user_id,
						actor_name = decider.name,
						actor_avatar = decider.avatar,
						detail = Comments.normalize_excerpt(p.rationale),
						detail_mono = false,
						comment_id = nil,
						proposal_id = p.id,
						message_id = p.base_message_id,
						result_message_id = nil,
					})
				else
					table.insert(questions, {
						id = `proposal_open-{p.id}`,
						section = "questions",
						kind = "proposal_open",
						headline = locale.s("multiplayer.catch_up.proposal_open", { name = author.name, title = p.title }),
						body = p.title,
						actor_id = author.user_id,
						actor_name = author.name,
						actor_avatar = author.avatar,
						detail = Comments.normalize_excerpt(p.rationale),
						detail_mono = false,
						comment_id = nil,
						proposal_id = p.id,
						message_id = p.base_message_id,
						result_message_id = nil,
					})
				end
			end
		end
	end

	return {
		decisions = decisions,
		work = work,
		questions = questions,
		total = #decisions + #work + #questions,
		first_visit = first_visit,
	}
end

local function collect_messages(messages_shared: any): { any }
	local out: { any } = {}
	local n = messages_shared:len()
	for i = 1, n do
		local m = messages_shared:at(i)
		if m then
			table.insert(out, m)
		end
	end
	return out
end

function M.bind_tracker(which: () -> string?, messages: any, session_getter: () -> any)
	ui.effect(function()
		local chat_id = which()
		local signed = auth.signed_in:get()
		local org = auth_org_get()
		local uid = auth_uid_get()
		local share = if chat_id and chat_id ~= "" then multiplayer.share_for(chat_id) else nil
		local sess = session_getter()
		local comments_feed = multiplayer.comments_now:get()
		local comments_state = multiplayer.comments_state:get()
		local reactions_feed = multiplayer.reactions_now:get()
		local reactions_state = multiplayer.reactions_state:get()
		local visits_feed = multiplayer.visits_now:get()
		local visits_state = multiplayer.visits_state:get()
		local msg_len = messages:len()

		local next_key = if signed and org and uid and chat_id and chat_id ~= "" and share ~= nil
			then `{org}:{uid}:{chat_id}`
			else ""

		local cur = active_scope
		if (cur and cur.key or "") ~= next_key then
			maybe_record_departure(cur)
			if open:peek() and (next_key == "" or (cur and cur.chat_id ~= chat_id)) then
				open:set(false)
			end
			if next_key == "" then
				active_scope = nil
				publish_tracker(nil, false)
				return
			end
			active_scope = {
				key = next_key,
				org_id = org :: string,
				user_id = uid :: string,
				chat_id = chat_id :: string,
				baseline_captured = false,
				baseline = nil,
				fully_loaded = false,
				clean = true,
				recorded = false,
				can_advance = false,
				has_streaming = false,
				earliest_streaming_ms = nil,
				last_message_id = nil,
				last_comment_seq = 0,
				last_reaction_seq = 0,
			}
			cur = active_scope
		end

		if not cur then
			publish_tracker(nil, false)
			return
		end

		local visits_ready = visits_state == "ready" and (visits_feed.org_id == nil or visits_feed.org_id == org)
		if visits_ready and not cur.baseline_captured then
			local existing = multiplayer.peek_visit_for(cur.chat_id)
			cur.baseline = if existing then table.clone(existing) else nil
			cur.baseline_captured = true
		end

		local transcript_ready = sess ~= nil
			and sess.id == cur.chat_id
			and sess.state == "ready"
			and not is_incomplete_session(sess)
		local comments_ready = comments_feed.chat_id == cur.chat_id and comments_state == "ready"
		local reactions_ok = reactions_feed.chat_id ~= cur.chat_id
			or (reactions_state ~= "loading" and reactions_state ~= "disconnected" and reactions_state ~= "failed")
		local ready_now = visits_ready and cur.baseline_captured and transcript_ready and comments_ready and reactions_ok

		-- Read message items reactively so streaming -> completed transitions always refresh watermarks.
		local loaded_msgs: { any } = {}
		for i = 1, msg_len do
			local m = messages:at(i)
			if m then
				table.insert(loaded_msgs, m)
			end
		end

		if ready_now then
			local last_msg_id, can_advance, has_streaming, earliest_streaming_ms =
				compute_seen_cursor(loaded_msgs, cur.baseline)
			local max_c_seq = 0
			for _, c in comments_feed.comments or {} do
				local wm = c.rev_seq or c.seq or 0
				if wm > max_c_seq then
					max_c_seq = wm
				end
			end
			local max_r_seq = 0
			if reactions_feed.chat_id == cur.chat_id and reactions_state == "ready" then
				for _, r in reactions_feed.reactions or {} do
					local wm = r.rev_seq or r.seq or 0
					if wm > max_r_seq then
						max_r_seq = wm
					end
				end
			end
			cur.last_message_id = last_msg_id
			cur.can_advance = can_advance
			cur.has_streaming = has_streaming
			cur.earliest_streaming_ms = earliest_streaming_ms
			cur.last_comment_seq = math.max(cur.last_comment_seq, max_c_seq)
			cur.last_reaction_seq = math.max(cur.last_reaction_seq, max_r_seq)
			cur.fully_loaded = true
			cur.clean = true
		elseif
			comments_state == "disconnected"
			or comments_state == "failed"
			or visits_state == "disconnected"
			or visits_state == "failed"
			or (sess ~= nil and sess.id == cur.chat_id and (sess.state == "offline" or sess.state == "missing" or is_incomplete_session(sess)))
		then
			cur.clean = false
		end

		publish_tracker(cur, ready_now)
	end)

	ui.on_cleanup(function()
		maybe_record_departure(active_scope)
		active_scope = nil
		publish_tracker(nil, false)
	end)
end

function M.current_summary(chat_id: string?): (CatchUpSummary?, boolean)
	if not chat_id or chat_id == "" or not auth.signed_in:get() then
		return nil, false
	end
	local share = multiplayer.share_for(chat_id)
	if not share then
		return nil, false
	end
	local t = tracker_state:get()
	local ready = t.chat_id == chat_id and t.ready == true
	if not ready then
		return nil, false
	end
	local sess = chat_store.session:get()
	if not sess or sess.id ~= chat_id then
		return nil, false
	end
	local summary = M.compute_summary({
		chat_id = chat_id,
		baseline = t.baseline,
		messages = collect_messages(chat_store.messages),
		comments = multiplayer.comments_for(chat_id),
		proposals = multiplayer.proposals_for(chat_id),
		ask = sess.ask,
		members = settings_store.members:get(),
		me = auth.user:get(),
	})
	return summary, true
end

function M.unseen_count(chat_id: string?): number
	local summary, ready = M.current_summary(chat_id)
	if not ready or not summary then
		return 0
	end
	return summary.total
end

function M.open(chat_id: string)
	if chat_id == "" or not auth.signed_in:peek() then
		return
	end
	if multiplayer.peek_share_for(chat_id) == nil then
		return
	end
	modal_used:set(true)
	modal_chat_id:set(chat_id)
	error_msg:set(nil)
	open:set(true)
end

function M.close()
	open:set(false)
end

-- Always close Catch me up immediately on sign-out, org switch, or user switch.
local last_modal_scope = ""
ui.effect(function()
	local signed = auth.signed_in:get()
	local org = auth_org_get()
	local uid = auth_uid_get()
	local key = `{tostring(signed)}:{org or ""}:{uid or ""}`
	if last_modal_scope ~= "" and key ~= last_modal_scope and open:peek() then
		open:set(false)
	end
	last_modal_scope = key
end)

function M.mark_caught_up()
	local cur = active_scope
	local t = tracker_state:peek()
	if busy:peek() or not cur or not t.ready or t.chat_id ~= modal_chat_id:peek() then
		return
	end
	if not auth.signed_in:peek() or auth_org_peek() ~= cur.org_id or auth_uid_peek() ~= cur.user_id then
		return
	end
	if multiplayer.peek_share_for(cur.chat_id) == nil then
		return
	end
	record_seq += 1
	local seq = record_seq
	local scope_key = cur.key
	busy:set(true)
	error_msg:set(nil)
	multiplayer
		.record_visit(cur.chat_id, {
			visited_at = effective_visit_timestamp(cur),
			last_message_id = cur.last_message_id,
			last_comment_seq = cur.last_comment_seq,
			last_reaction_seq = cur.last_reaction_seq,
		})
		:after(function(res: any)
			if seq ~= record_seq or not active_scope or active_scope.key ~= scope_key then
				return
			end
			busy:set(false)
			active_scope.recorded = true
			if type(res) == "table" and type(res.visit) == "table" then
				active_scope.baseline = table.clone(res.visit)
			end
			publish_tracker(active_scope, tracker_state:peek().ready)
			ds.toast.show { title = locale.s("multiplayer.catch_up.caught_up_done"), tone = "success", min_bottom = 120 }
		end, function(err: any)
			if seq ~= record_seq or not active_scope or active_scope.key ~= scope_key then
				return
			end
			busy:set(false)
			local s = if type(err) == "table" and type(err.message) == "string" then err.message else tostring(err or "")
			error_msg:set(if s == "offline" then locale.s("multiplayer.error.offline") else locale.s("multiplayer.error.generic"))
		end)
end

local function jump_to_source(chat_id: string, item: CatchUpItem, prefer_result: boolean)
	local org = auth_org_peek()
	open:set(false)
	if prefer_result and item.result_message_id and item.result_message_id ~= "" then
		Comments.jump_to_message(chat_id, item.result_message_id)
		return
	end
	if item.proposal_id and item.proposal_id ~= "" then
		local proposals_mod: any = boundary.load("@app/screens/chat/proposals")
		if proposals_mod and proposals_mod.open_proposals_tab then
			proposals_mod.open_proposals_tab(chat_id, item.proposal_id)
		end
		route.request_link_target({
			chat_id = chat_id,
			proposal_id = item.proposal_id,
			message_id = item.message_id,
			org_id = org,
		})
		return
	end
	if item.comment_id and item.comment_id ~= "" then
		local sess = chat_store.session:peek()
		if not Comments.viewer(chat_id, sess) then
			local panel: any = boundary.load("@app/screens/panel")
			if panel and panel.show_notes then
				panel.show_notes()
			end
		end
		route.request_link_target({
			chat_id = chat_id,
			comment_id = item.comment_id,
			message_id = item.message_id,
			org_id = org,
		})
		return
	end
	if item.message_id and item.message_id ~= "" then
		Comments.jump_to_message(chat_id, item.message_id)
	end
end

type KindStyle = {
	label_key: string,
	icon: any,
	tone: "neutral" | "accent" | "info" | "success" | "warning" | "danger",
	wash: boolean,
	avatar: boolean?,
}

local KIND_STYLE: { [string]: KindStyle } = {
	pending_approval = { label_key = "multiplayer.catch_up.kind_approval", icon = "status-approval", tone = "warning", wash = true },
	resolved = { label_key = "multiplayer.catch_up.kind_resolved", icon = "check-circle", tone = "success", wash = false },
	reopened = { label_key = "multiplayer.catch_up.kind_reopened", icon = "restart", tone = "warning", wash = false },
	reviewed_result = { label_key = "multiplayer.catch_up.kind_reviewed", icon = "shield-check", tone = "accent", wash = false },
	assistant_reply = { label_key = "multiplayer.catch_up.kind_agent", icon = "bot", tone = "neutral", wash = false },
	pending_question = { label_key = "multiplayer.catch_up.kind_input", icon = "status-input", tone = "accent", wash = true },
	open_note = { label_key = "multiplayer.catch_up.kind_note", icon = "chat-round-line", tone = "neutral", wash = false, avatar = true },
	open_thread_question = { label_key = "multiplayer.catch_up.kind_question", icon = "chat-round-line", tone = "info", wash = false },
	proposal_open = { label_key = "multiplayer.catch_up.kind_proposal_open", icon = "git-branch", tone = "accent", wash = false },
	proposal_accepted = { label_key = "multiplayer.catch_up.kind_proposal_accepted", icon = "check-circle", tone = "success", wash = false },
	proposal_declined = { label_key = "multiplayer.catch_up.kind_proposal_declined", icon = "close-circle", tone = "danger", wash = false },
	proposal_applied = { label_key = "multiplayer.catch_up.kind_proposal_applied", icon = "git-merge", tone = "accent", wash = false },
}

local DEFAULT_KIND_STYLE: KindStyle = {
	label_key = "multiplayer.catch_up.kind_agent",
	icon = "info-circle",
	tone = "neutral",
	wash = false,
}

local MAX_SECTIONS_H = 380

local SummaryScroll = ui.component(function(props: { build: () -> Node }): Node
	local content_h = ui.use_state(0)
	local function measure(size: { w: number, h: number })
		if math.abs(content_h:peek() - size.h) > 0.5 then
			content_h:set(size.h)
		end
	end
	return ui.scroll {
		id = "catch-up-sections",
		w_full = true,
		h = function(): number?
			local h = content_h:get()
			return if h > 0 then math.min(h, MAX_SECTIONS_H) else nil
		end,
		fade = { 12, 12 },
		fade_overflow = true,
		ui.column {
			w_full = true,
			gap = "$space.4",
			on_resize = measure,
			props.build(),
		},
	}
end)

function M.Modal(): Node
	local ready_state = ui.computed(function(): boolean
		local cid = modal_chat_id:get()
		local t = tracker_state:get()
		return cid ~= "" and t.chat_id == cid and t.ready == true
	end)

	local summary_state = ui.computed(function(): CatchUpSummary?
		if not ready_state:get() then
			return nil
		end
		local cid = modal_chat_id:get()
		local summary = (M.current_summary(cid))
		return summary
	end)

	local decisions_list = ui.computed(function(): { CatchUpItem }
		local s = summary_state:get()
		return if s then s.decisions else {}
	end)

	local work_list = ui.computed(function(): { CatchUpItem }
		local s = summary_state:get()
		return if s then s.work else {}
	end)

	local questions_list = ui.computed(function(): { CatchUpItem }
		local s = summary_state:get()
		return if s then s.questions else {}
	end)

	local total_count = ui.computed(function(): number
		local s = summary_state:get()
		return if s then s.total else 0
	end)

	local view_mode = ui.computed(function(): string?
		if not ready_state:get() then
			return nil
		end
		return if total_count:get() == 0 then "empty" else "summary"
	end)

	local function render_item(item: CatchUpItem, _idx: number, item_state: State<CatchUpItem>, section_items: Readable<{ CatchUpItem }>): Node
		local style = KIND_STYLE[item.kind] or DEFAULT_KIND_STYLE
		local is_wash = style.wash
		local use_avatar = style.avatar == true and item.actor_id ~= nil and item.actor_id ~= ""

		local leading: Node
		if use_avatar then
			leading = ui.div {
				shrink = 0,
				pt = "$zeron.space.hair",
				ds.Avatar {
					seed = item.actor_id :: string,
					size = 24,
					src = item.actor_avatar,
					label = item.actor_name or "",
				},
			}
		else
			local tone = style.tone
			leading = ui.row {
				w = 24,
				h = 24,
				shrink = 0,
				mt = "$zeron.space.hair",
				aria_hidden = true,
				items = "center",
				justify = "center",
				rounded = "$radius.md",
				bg = if tone == "neutral" then "$zeron.secondary.bg" else `$zeron.tone.{tone}.wash`,
				border = if is_wash then 1 else nil,
				border_color = if is_wash then `$zeron.tone.{tone}.edge` else nil,
				color = if tone == "neutral" then "$text.secondary" else `$zeron.tone.{tone}.ink`,
				ds.Icon { name = style.icon, size = 13 },
			}
		end

		local has_note = item.comment_id ~= nil and item.comment_id ~= ""
		local has_proposal = item.proposal_id ~= nil and item.proposal_id ~= ""
		local has_msg = item.message_id ~= nil and item.message_id ~= ""
		local has_res = item.result_message_id ~= nil and item.result_message_id ~= ""
		local jump_key = if has_proposal
			then "multiplayer.catch_up.jump_to_proposal"
			elseif has_note then "multiplayer.catch_up.jump_to_note"
			else "multiplayer.catch_up.jump_to_source"

		return ui.column {
			w_full = true,
			ui.show(function(): boolean
				local list = section_items:get()
				return list[1] ~= nil and list[1].id ~= item.id
			end, function(): Node
				return ui.div { h = 1, w_full = true, bg = "$border.subtle", aria_hidden = true }
			end),
			ui.row {
				id = `catch-up-item-{item.id}`,
				w_full = true,
				items = "start",
				gap = "$space.3",
				px = "$space.3",
				py = "$zeron.space.snug",
				bg = if is_wash then `$zeron.tone.{style.tone}.wash` else "#00000000",
				hover = if is_wash then nil else { bg = "$hover" },
				leading,
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$space.1",
					ui.row {
						w_full = true,
						items = "center",
						gap = "$zeron.space.tight",
						flex_wrap = true,
						ds.Badge {
							locale.t(style.label_key),
							tone = style.tone,
							look = "soft",
							size = "sm",
						},
						ui.show(function(): boolean
							local who = item_state:get().actor_name
							return who ~= nil and who ~= ""
						end, function(): Node
							local cur = item_state:peek()
							local show_mini_avatar = not use_avatar and cur.actor_id ~= nil and cur.actor_id ~= ""
							return ui.row {
								items = "center",
								gap = "$space.1",
								if show_mini_avatar
									then ds.Avatar {
										seed = cur.actor_id :: string,
										size = 14,
										src = cur.actor_avatar,
										label = cur.actor_name or "",
									}
									else nil,
								ui.text {
									function(): string
										return item_state:get().actor_name or ""
									end,
									literal = true,
									text_size = "$font.size.xs",
									weight = "$font.weight.medium",
									color = "$text.secondary",
								},
							}
						end),
					},
					ui.text {
						function(): string
							local cur = item_state:get()
							return cur.body or cur.headline
						end,
						literal = true,
						wrap = true,
						text_size = "$font.size.sm",
						line_height = "$font.line.md",
						weight = if is_wash then "$font.weight.medium" else nil,
						color = "$text.primary",
					},
					ui.show(function(): boolean
						local d = item_state:get().detail
						return d ~= nil and d ~= ""
					end, function(): Node
						local mono = item_state:peek().detail_mono == true
						return ui.row {
							w_full = true,
							min_w = 0,
							items = "center",
							gap = "$space.1",
							if mono
								then ui.div {
									shrink = 0,
									color = "$text.tertiary",
									aria_hidden = true,
									ds.Icon { name = "file-code", size = 12 },
								}
								else nil,
							ui.text {
								function(): string
									return item_state:get().detail or ""
								end,
								literal = true,
								truncate = true,
								font = if mono then "$font.mono" else nil,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							},
						}
					end),
				},
				if has_note or has_proposal or has_msg or has_res
					then ui.row {
						shrink = 0,
						self = "center",
						items = "center",
						gap = "$space.1",
						if has_note or has_proposal or has_msg
							then ds.Button {
								id = `catch-up-jump-{item.id}`,
								size = "xs",
								tone = "ghost",
								on_click = function()
									jump_to_source(modal_chat_id:peek(), item_state:peek(), false)
								end,
								ui.row {
									items = "center",
									gap = "$space.1",
									ui.text {
										locale.t(jump_key),
										text_size = "$font.size.xs",
										weight = "$font.weight.medium",
									},
									ds.Icon { name = "arrow-up-right", size = 11 },
								},
							}
							else nil,
						if has_res
							then ds.Button {
								id = `catch-up-jump-result-{item.id}`,
								size = "xs",
								tone = "secondary",
								on_click = function()
									jump_to_source(modal_chat_id:peek(), item_state:peek(), true)
								end,
								ui.row {
									items = "center",
									gap = "$space.1",
									ui.text {
										locale.t("multiplayer.catch_up.jump_to_result"),
										text_size = "$font.size.xs",
										weight = "$font.weight.medium",
									},
									ds.Icon { name = "arrow-up-right", size = 11 },
								},
							}
							else nil,
					}
					else nil,
			},
		}
	end

	local function render_section(
		section_id: string,
		title_key: string,
		section_icon: any,
		count_tone: "neutral" | "accent" | "warning",
		section_items: Readable<{ CatchUpItem }>
	): Node
		return ui.show(function(): boolean
			return #section_items:get() > 0
		end, function(): Node
			return ui.column {
				id = `catch-up-section-{section_id}`,
				w_full = true,
				gap = "$space.2",
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					px = "$space.1",
					ui.div {
						shrink = 0,
						color = "$text.tertiary",
						aria_hidden = true,
						ds.Icon { name = section_icon, size = 13 },
					},
					ui.text {
						locale.t(title_key),
						text_size = "$font.size.xs",
						weight = "$font.weight.semibold",
						color = "$text.secondary",
					},
					ds.Count {
						n = function(): number
							return #section_items:get()
						end,
						tone = count_tone,
					},
				},
				ui.column {
					w_full = true,
					rounded = "$radius.xl",
					bg = "$surface.base",
					border = 1,
					border_color = "$border.subtle",
					overflow = "hidden",
					ui.each(section_items, function(item: CatchUpItem, idx: number, item_state: State<CatchUpItem>): Node
						return render_item(item, idx, item_state, section_items)
					end, {
						key = function(item: CatchUpItem): string
							return item.id
						end,
					}),
				},
			}
		end)
	end

	local function is_busy(): boolean
		return busy:get()
	end

	return ds.Dialog {
		open = open,
		framed = true,
		title = locale.t("multiplayer.catch_up.title"),
		title_trail = ui.show(function(): boolean
			return ready_state:get() and total_count:get() > 0
		end, function(): Node
			return ds.Badge {
				function(): string
					return locale.s("multiplayer.catch_up.new_count", { n = total_count:get() })
				end,
				tone = "accent",
				look = "soft",
				size = "sm",
				shape = "pill",
				tabular = true,
			}
		end),
		body = function(): string
			local t = tracker_state:get()
			if t.baseline ~= nil then
				local visited_ms = t.baseline.last_visited_at
				if type(visited_ms) == "number" and visited_ms > 0 then
					local ago = locale.ago(math.max(0, os.time() - math.floor(visited_ms / 1000)))
					return locale.s("multiplayer.catch_up.subtitle_since_ago", { ago = ago })
				end
				return locale.s("multiplayer.catch_up.subtitle_since")
			end
			return locale.s("multiplayer.catch_up.subtitle_first_visit")
		end,
		icon = "clock-circle",
		size = "lg",
		hold = is_busy,
		cancel = locale.t("common.close"),
		foot_aside = ui.row {
			id = "catch-up-local-note",
			w_full = true,
			min_w = 0,
			items = "start",
			gap = "$zeron.space.tight",
			ui.div {
				shrink = 0,
				pt = "$zeron.space.hair",
				color = "$text.tertiary",
				aria_hidden = true,
				ds.Icon { name = "shield-check", size = 12 },
			},
			ui.text {
				locale.t("multiplayer.catch_up.local_only_note"),
				grow = 1,
				min_w = 0,
				wrap = true,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
		},
		confirm = {
			id = "catch-up-mark-seen-btn",
			label = locale.t("multiplayer.catch_up.mark_caught_up"),
			keep_open = true,
			busy = is_busy,
			visible = function(): boolean
				return (not ready_state:get()) or total_count:get() > 0
			end,
			disabled = function(): boolean
				return busy:get() or not ready_state:get()
			end,
			on_click = M.mark_caught_up,
		},
		ui.column {
			id = "catch-up-modal-body",
			w_full = true,
			gap = "$space.3",
			ui.show(function(): boolean
				return not ready_state:get()
			end, function(): Node
				return ui.div {
					id = "catch-up-partial-notice",
					w_full = true,
					ds.Callout {
						tone = "warning",
						title = locale.t("multiplayer.catch_up.partial_load_title"),
						body = locale.t("multiplayer.catch_up.partial_load_body"),
					},
				}
			end),
			ui.show(function(): boolean
				return error_msg:get() ~= nil
			end, function(): Node
				return ui.div {
					id = "catch-up-error",
					w_full = true,
					ds.Callout {
						tone = "danger",
						title = function(): string
							return error_msg:get() or ""
						end,
					},
				}
			end),
			ui.presence(view_mode, function(mode: string): Node
				if mode == "empty" then
					return ui.column {
						id = "catch-up-empty",
						w_full = true,
						items = "center",
						justify = "center",
						gap = "$space.3",
						py = "$space.5",
						ui.row {
							w = 40,
							h = 40,
							shrink = 0,
							aria_hidden = true,
							items = "center",
							justify = "center",
							rounded = "$radius.full",
							bg = "$zeron.tone.success.wash",
							border = 1,
							border_color = "$zeron.tone.success.edge",
							color = "$zeron.tone.success.ink",
							ds.Icon { name = "check", size = 18 },
						},
						ui.column {
							items = "center",
							gap = "$space.1",
							max_w = 380,
							ui.text {
								locale.t("multiplayer.catch_up.empty_title"),
								align = "center",
								text_size = "$font.size.lg",
								line_height = "$font.line.lg",
								weight = "$font.weight.medium",
								color = "$text.primary",
								wrap = true,
							},
							ui.text {
								locale.t("multiplayer.catch_up.empty_body"),
								align = "center",
								text_size = "$font.size.sm",
								line_height = "$font.line.md",
								color = "$text.secondary",
								wrap = true,
							},
						},
					}
				end
				return SummaryScroll {
					build = function(): Node
						return ui.column {
							w_full = true,
							gap = "$space.4",
							render_section("decisions", "multiplayer.catch_up.section_decisions", "flag", "warning", decisions_list),
							render_section("work", "multiplayer.catch_up.section_work", "checklist", "neutral", work_list),
							render_section("questions", "multiplayer.catch_up.section_questions", "chat-round-line", "accent", questions_list),
						}
					end,
				}
			end, { w_full = true }),
		},
	}
end

return M
