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

export type NormalizedForkOrigin = {
	source_chat_id: string,
	at_message_id: string?,
	forked_at_ms: number?,
	forked_by_user_id: string?,
	base_head_seq: number?,
	base_branch: string?,
}

export type CandidateItem = {
	id: string,
	kind: "diff" | "note",
	label: string,
	file_path: string?,
	hunk_header: string?,
	diff_text: string?,
	added: number?,
	removed: number?,
	title: string?,
	content: string?,
	message_id: string?,
}

export type ExtractedCandidates = {
	items: { CandidateItem },
	skipped_unsafe_paths: number,
	boundary_unproven: boolean,
}

export type ProposalStaleInfo = {
	stale_base: boolean,
	base_head_seq: number?,
	current_room_head_seq: number,
	intervening_messages: number,
	conflicting_files: { string },
	conflicting_proposal_ids: { string },
	has_conflict: boolean,
	needs_ack: boolean,
}

local modal_used = ui.shared("chat.propose_modal_used", false)
local open = ui.state("chat_propose_modal_open", false)
local fork_chat_id_state = ui.state("chat_propose_fork_chat_id", "")
local source_chat_id_state = ui.state("chat_propose_source_chat_id", "")
local base_message_id_state = ui.state("chat_propose_base_message_id", nil :: string?)
local base_head_seq_state = ui.state("chat_propose_base_head_seq", nil :: number?)
local base_branch_state = ui.state("chat_propose_base_branch", nil :: string?)
local candidates_state = ui.state("chat_propose_candidates", {} :: { CandidateItem })
local skipped_unsafe_state = ui.state("chat_propose_skipped_unsafe", 0)
local boundary_unproven_state = ui.state("chat_propose_boundary_unproven", false)
local selected_ids_state = ui.state("chat_propose_selected_ids", {} :: { [string]: boolean })
local title_draft = ui.state("chat_propose_title", "")
local rationale_draft = ui.state("chat_propose_rationale", "")
local evidence_draft = ui.state("chat_propose_evidence", "")
local custom_note_draft = ui.state("chat_propose_custom_note", "")
local busy_state = ui.state("chat_propose_busy", false)
local error_state = ui.state("chat_propose_error", nil :: string?)
local posted_state = ui.state("chat_propose_posted", nil :: { id: string, source_chat_id: string, title: string }?)

-- Panel-level highlight / deep-link state for Proposals tab inside Team Notes.
M.highlight = ui.state("multiplayer_proposal_highlight", {
	seq = 0,
	chat_id = nil :: string?,
	proposal_id = nil :: string?,
	org_id = nil :: string?,
})
M.active_panel_tab = ui.state("team_notes_active_subtab", "notes" :: "notes" | "proposals")

local open_org: string? = nil
local open_user_id: string? = nil
local open_fork_chat_id: string? = nil
local open_source_chat_id: string? = nil
local open_signed_in = false
local request_seq = 0
local draft_client_req_id = ""
local draft_payload_key = ""
local highlight_seq = 0

local MAX_PROPOSAL_TITLE_CHARS = 200
local MAX_PROPOSAL_RATIONALE_CHARS = 4000
local MAX_PROPOSAL_EVIDENCE_CHARS = 8000
local MAX_PROPOSAL_CHANGES = 20
local MAX_PROPOSAL_DIFF_CHARS = 16000
local MAX_PROPOSAL_NOTE_CHARS = 4000
local MAX_PROPOSAL_BODY_BYTES = 96 * 1024

local function new_client_request_id(): string
	local function hex(n: number): string
		local out = {}
		for _ = 1, n do
			table.insert(out, string.format("%x", math.random(0, 15)))
		end
		return table.concat(out)
	end
	return `prop_{hex(8)}-{hex(4)}-4{hex(3)}-{string.format("%x", math.random(8, 11))}{hex(3)}-{hex(12)}`
end

local function utf8_char_len(s: string): number
	local n = utf8.len(s)
	return if n ~= nil then n else #s
end

local function utf8_truncate(s: string, max_chars: number): string
	local n = utf8.len(s)
	if n ~= nil then
		if n <= max_chars then
			return s
		end
		local cut = utf8.offset(s, max_chars + 1)
		if cut then
			return string.sub(s, 1, cut - 1) .. "…"
		end
	end
	if #s <= max_chars then
		return s
	end
	return string.sub(s, 1, max_chars) .. "…"
end

local function auth_org_peek(): string?
	local a: any = auth.account:peek()
	return if type(a) == "table" then a.organization_id else nil
end

local function auth_org_get(): string?
	local a: any = auth.account:get()
	return if type(a) == "table" then a.organization_id else nil
end

local function my_user_id_get(): string?
	local a: any = auth.account:get()
	local me: any = if type(a) == "table" then a.user else nil
	return if type(me) == "table" and type(me.id) == "string" and me.id ~= "" then me.id else nil
end

local function my_user_id_peek(): string?
	local a: any = auth.account:peek()
	local me: any = if type(a) == "table" then a.user else nil
	return if type(me) == "table" and type(me.id) == "string" and me.id ~= "" then me.id else nil
end

local function trim(s: string?): string
	if type(s) ~= "string" then
		return ""
	end
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local function truncate(s: string, max_len: number): string
	return utf8_truncate(s, max_len)
end

function M.is_safe_relative_path(raw: any): boolean
	if type(raw) ~= "string" then
		return false
	end
	local trimmed = trim(raw)
	if trimmed == "" or #trimmed > 512 then
		return false
	end
	if string.sub(trimmed, 1, 1) == "/" or string.sub(trimmed, 1, 1) == "~" or string.find(trimmed, "\\", 1, true) then
		return false
	end
	if string.match(trimmed, "^[A-Za-z]:") or string.find(trimmed, "[%c]") then
		return false
	end
	for seg in string.gmatch(trimmed, "[^/]+") do
		if seg == ".." or seg == "." then
			return false
		end
	end
	return true
end

function M.fork_origin(session: any): NormalizedForkOrigin?
	if type(session) ~= "table" then
		return nil
	end
	local raw = session.forked_from or session.forkedFrom
	if type(raw) ~= "table" then
		return nil
	end
	local src = raw.source_chat_id or raw.sourceChatId
	if type(src) ~= "string" or trim(src) == "" then
		return nil
	end
	local at_msg = raw.at_message_id or raw.atMessageId
	local forked_at = raw.forked_at_ms or raw.forkedAtMs
	local forked_by = raw.forked_by_user_id or raw.forkedByUserId
	local base_seq = raw.base_head_seq or raw.baseHeadSeq
	local base_branch = raw.base_branch or raw.baseBranch
	return {
		source_chat_id = trim(src),
		at_message_id = if type(at_msg) == "string" and trim(at_msg) ~= "" then trim(at_msg) else nil,
		forked_at_ms = if type(forked_at) == "number" then forked_at else nil,
		forked_by_user_id = if type(forked_by) == "string" and trim(forked_by) ~= "" then trim(forked_by) else nil,
		base_head_seq = if type(base_seq) == "number" and base_seq >= 0 then base_seq else nil,
		base_branch = if type(base_branch) == "string" and trim(base_branch) ~= "" then trim(base_branch) else nil,
	}
end

local function list_from_messages(messages: any): { any }
	local out: { any } = {}
	if messages == nil then
		return out
	end
	local ok_len, n = pcall(function(): number?
		if type(messages.len) == "function" and type(messages.at) == "function" then
			return messages:len()
		end
		return nil
	end)
	if ok_len and type(n) == "number" then
		for i = 1, n do
			local m = messages:at(i)
			if m ~= nil then
				table.insert(out, m)
			end
		end
		return out
	end
	if type(messages) == "table" then
		for _, m in messages do
			if m ~= nil then
				table.insert(out, m)
			end
		end
	end
	return out
end

local function format_diff_lines(diff: any): (string, string?, number, number)
	local lines_out: { string } = {}
	local first_hunk: string? = nil
	local added = 0
	local removed = 0
	if type(diff) ~= "table" then
		return "", nil, 0, 0
	end
	if type(diff.diff_text) == "string" and trim(diff.diff_text) ~= "" then
		local text = diff.diff_text
		local hunk = string.match(text, "(@@ [^@\n]+ @@)")
		return text, hunk, tonumber(diff.added) or 0, tonumber(diff.removed) or 0
	end
	if type(diff.lines) == "table" then
		for _, ln in diff.lines do
			if type(ln) == "table" then
				local kind = tostring(ln.kind or "context")
				local text = tostring(ln.text or "")
				if kind == "hunk" then
					if string.match(text, "^@@") then
						if not first_hunk then
							first_hunk = text
						end
						table.insert(lines_out, text)
					end
				elseif kind == "add" or kind == "+" then
					added += 1
					table.insert(lines_out, "+" .. text)
				elseif kind == "del" or kind == "-" then
					removed += 1
					table.insert(lines_out, "-" .. text)
				else
					table.insert(lines_out, " " .. text)
				end
			end
		end
	end
	if type(diff.added) == "number" then
		added = diff.added
	end
	if type(diff.removed) == "number" then
		removed = diff.removed
	end
	return table.concat(lines_out, "\n"), first_hunk, added, removed
end

local function is_fork_seam_message(m: any): boolean
	if type(m) ~= "table" then
		return false
	end
	if m.role == "fork" or m.fork == true then
		return true
	end
	if type(m.id) == "string" and string.sub(m.id, 1, 5) == "fork:" then
		return true
	end
	if type(m.blocks) == "table" then
		for _, b in m.blocks do
			if type(b) == "table" and b.kind == "fork" then
				return true
			end
		end
	end
	return false
end

local function extract_message_plain_text(m: any): string
	if type(m) ~= "table" then
		return ""
	end
	if type(m.copy) == "string" and trim(m.copy) ~= "" then
		return trim(m.copy)
	end
	if type(m.text) == "string" and trim(m.text) ~= "" then
		return trim(m.text)
	end
	if type(m.blocks) == "table" then
		local parts: { string } = {}
		for _, b in m.blocks do
			if type(b) == "table" and b.kind == "text" and type(b.text) == "string" and trim(b.text) ~= "" then
				table.insert(parts, trim(b.text))
			end
		end
		return table.concat(parts, "\n")
	end
	return ""
end

local function extract_tool_diffs_from_message(m: any): { { file_path: string, hunk_header: string?, diff_text: string, added: number, removed: number } }
	local out: { { file_path: string, hunk_header: string?, diff_text: string, added: number, removed: number } } = {}
	if type(m) ~= "table" then
		return out
	end
	local seen_tool_ids: { [string]: boolean } = {}
	local seen_content: { [string]: boolean } = {}
	local function visit_tool(tool: any)
		if type(tool) ~= "table" then
			return
		end
		local diff = if type(tool.diff) == "table" then tool.diff else nil
		if not diff then
			return
		end
		local fp = if type(diff.path) == "string" and trim(diff.path) ~= ""
			then trim(diff.path)
			elseif type(tool.target) == "string" and trim(tool.target) ~= "" then trim(tool.target)
			else ""
		if fp == "" then
			return
		end
		local diff_text, hunk_header, added, removed = format_diff_lines(diff)
		if trim(diff_text) == "" then
			return
		end
		local tid = if type(tool.id) == "string" and trim(tool.id) ~= "" then trim(tool.id) else nil
		local content_key = `{fp}\0{hunk_header or ""}\0{diff_text}`
		if (tid and seen_tool_ids[tid]) or seen_content[content_key] then
			return
		end
		if tid then
			seen_tool_ids[tid] = true
		end
		seen_content[content_key] = true
		table.insert(out, {
			file_path = fp,
			hunk_header = hunk_header,
			diff_text = diff_text,
			added = added,
			removed = removed,
		})
	end
	if type(m.blocks) == "table" then
		for _, b in m.blocks do
			if type(b) == "table" then
				if b.kind == "tool" then
					visit_tool(b.tool or b)
				elseif b.kind == "tools" then
					if type(b.tools) == "table" then
						for _, t in b.tools do
							visit_tool(t)
						end
					end
					if type(b.items) == "table" then
						for _, t in b.items do
							visit_tool(t)
						end
					end
				elseif b.kind == "diff" then
					visit_tool({ diff = b, target = b.path })
				end
			end
		end
	end
	if type(m.tools) == "table" then
		for _, t in m.tools do
			visit_tool(t)
		end
	end
	return out
end

-- Extract ONLY post-fork candidates; skip unsafe host-absolute paths so private local paths never leak.
-- When neither the fork seam nor origin.at_message_id is loaded in the current window, mark boundary_unproven
-- so inherited diffs are never assumed post-fork or preselected.
function M.extract_candidates(fork_chat_id: string, origin: NormalizedForkOrigin?, messages: any): ExtractedCandidates
	local list = list_from_messages(messages)
	local start_idx = 1
	local boundary_found = false
	for i, m in list do
		if is_fork_seam_message(m) then
			start_idx = i + 1
			boundary_found = true
		end
	end
	if not boundary_found and origin and origin.at_message_id then
		for i, m in list do
			if type(m) == "table" and m.id == origin.at_message_id then
				start_idx = i + 1
				boundary_found = true
				break
			end
		end
	end
	local boundary_unproven = not boundary_found and #list > 0

	local items: { CandidateItem } = {}
	local skipped_unsafe = 0
	local seq = 0
	for i = start_idx, #list do
		local m = list[i]
		if type(m) ~= "table" or m.role == "switch" or m.role == "wake" or m.role == "system" or is_fork_seam_message(m) then
			continue
		end
		if m.streaming == true or m.held == true or m.here == true then
			continue
		end
		local mid = if type(m.id) == "string" and m.id ~= "" then m.id else `row_{i}`
		local diffs = extract_tool_diffs_from_message(m)
		for _, d in diffs do
			if not M.is_safe_relative_path(d.file_path) then
				skipped_unsafe += 1
			else
				seq += 1
				table.insert(items, {
					id = `diff_{seq}`,
					kind = "diff",
					label = `{d.file_path} (+{d.added}/-{d.removed})`,
					file_path = d.file_path,
					hunk_header = d.hunk_header,
					diff_text = d.diff_text,
					added = d.added,
					removed = d.removed,
					message_id = mid,
				})
			end
		end
		-- Offer post-fork assistant text replies strictly as opt-in notes (never preselected, never silently truncated).
		if m.role == "assistant" then
			local txt = extract_message_plain_text(m)
			if txt ~= "" then
				seq += 1
				table.insert(items, {
					id = `note_{seq}`,
					kind = "note",
					label = truncate(txt, 72),
					title = locale.s("multiplayer.propose.note_from_reply"),
					content = txt,
					message_id = mid,
				})
			end
		end
	end

	return {
		items = items,
		skipped_unsafe_paths = skipped_unsafe,
		boundary_unproven = boundary_unproven,
	}
end

local function is_durable_source_row(m: any): boolean
	if type(m) ~= "table" then
		return false
	end
	if m.role ~= "user" and m.role ~= "assistant" then
		return false
	end
	if m.human_only == true or m.held == true or m.here == true or m.streaming == true then
		return false
	end
	if type(m.waiting) == "string" and m.waiting ~= "" then
		return false
	end
	return type(m.id) == "string" and m.id ~= ""
end

-- Live stale-base & file-conflict analysis against server room head, intervening source transcript edits,
-- and other accepted/applied proposals on the same thread.
function M.analyze_proposal_state(
	proposal: multiplayer.SessionProposal,
	all_proposals: { multiplayer.SessionProposal },
	current_room_head_seq: number,
	source_messages: any
): ProposalStaleInfo
	local my_files: { [string]: boolean } = {}
	for _, ch in proposal.changes or {} do
		if ch.kind == "diff" and type(ch.file_path) == "string" and ch.file_path ~= "" then
			my_files[ch.file_path] = true
		end
	end

	local conflict_file_set: { [string]: boolean } = {}
	local conflict_prop_ids: { string } = {}
	for _, other in all_proposals do
		if other.id ~= proposal.id and (other.status == "accepted" or other.status == "applied") then
			local hit = false
			for _, oc in other.changes or {} do
				if oc.kind == "diff" and type(oc.file_path) == "string" and my_files[oc.file_path] then
					conflict_file_set[oc.file_path] = true
					hit = true
				end
			end
			if hit then
				table.insert(conflict_prop_ids, other.id)
			end
		end
	end

	local intervening = 0
	if type(proposal.base_message_id) == "string" and proposal.base_message_id ~= "" then
		local msgs = list_from_messages(source_messages)
		local base_idx: number? = nil
		for i, m in msgs do
			if type(m) == "table" and m.id == proposal.base_message_id then
				base_idx = i
				break
			end
		end
		if base_idx ~= nil then
			for i = base_idx + 1, #msgs do
				local m = msgs[i]
				if is_durable_source_row(m) then
					intervening += 1
					for _, d in extract_tool_diffs_from_message(m) do
						if my_files[d.file_path] then
							conflict_file_set[d.file_path] = true
						end
					end
				end
			end
		end
	end

	local conflicting_files: { string } = {}
	for fp, _ in conflict_file_set do
		table.insert(conflicting_files, fp)
	end
	table.sort(conflicting_files)

	local seq_stale = type(proposal.base_head_seq) == "number" and current_room_head_seq > proposal.base_head_seq
	local stale_base = seq_stale or intervening > 0
	local has_conflict = #conflicting_files > 0
	return {
		stale_base = stale_base,
		base_head_seq = proposal.base_head_seq,
		current_room_head_seq = current_room_head_seq,
		intervening_messages = intervening,
		conflicting_files = conflicting_files,
		conflicting_proposal_ids = conflict_prop_ids,
		has_conflict = has_conflict,
		needs_ack = stale_base or has_conflict,
	}
end

function M.review_snapshot_key(proposal: multiplayer.SessionProposal, stale_info: ProposalStaleInfo): string
	local rev = proposal.rev_seq or proposal.seq or 0
	local pids = table.clone(stale_info.conflicting_proposal_ids or {})
	table.sort(pids)
	return `{rev}|{stale_info.current_room_head_seq}|{stale_info.intervening_messages}|{table.concat(stale_info.conflicting_files or {}, ",")}|{table.concat(pids, ",")}`
end

local function proposal_error_message(err: any): string
	local s = if type(err) == "table" and type(err.message) == "string"
		then err.message
		elseif type(err) == "string" then err
		else tostring(err or "")
	if s == "forbidden" or s == "policy_denied" then
		return locale.s("multiplayer.proposals.error_forbidden")
	elseif s == "frozen" then
		return locale.s("multiplayer.proposals.error_frozen")
	elseif s == "stale_base" then
		return locale.s("multiplayer.proposals.error_stale_base")
	elseif s == "proposal_conflict" then
		return locale.s("multiplayer.proposals.error_conflict")
	elseif s == "proposal_declined" then
		return locale.s("multiplayer.proposals.error_declined")
	elseif s == "proposal_request_conflict" then
		return locale.s("multiplayer.proposals.error_request_conflict")
	elseif s == "stale_proposal" then
		return locale.s("multiplayer.proposals.error_stale_proposal")
	elseif s == "stale_proposal_apply" then
		return locale.s("multiplayer.proposals.error_stale_apply")
	elseif s == "already_applied" then
		return locale.s("multiplayer.proposals.error_already_applied")
	elseif s == "too_large" then
		return locale.s("multiplayer.proposals.error_too_large")
	elseif s == "invalid_proposal" or s == "invalid" then
		return locale.s("multiplayer.proposals.error_invalid")
	elseif s == "offline" then
		return locale.s("multiplayer.error.offline")
	end
	return locale.s("multiplayer.proposals.error_generic")
end

function M.open_proposals_tab(chat_id: string?, proposal_id: string?)
	M.active_panel_tab:set("proposals")
	if chat_id and chat_id ~= "" and proposal_id and proposal_id ~= "" then
		highlight_seq += 1
		M.highlight:set({
			seq = highlight_seq,
			chat_id = chat_id,
			proposal_id = proposal_id,
			org_id = auth_org_peek(),
		})
	end
	local panel: any = boundary.load("@app/screens/panel")
	if panel and panel.show_notes then
		panel.show_notes()
	end
end

local function wipe_private_modal_state()
	request_seq += 1
	open_org = nil
	open_user_id = nil
	open_fork_chat_id = nil
	open_source_chat_id = nil
	open_signed_in = false
	draft_client_req_id = ""
	draft_payload_key = ""
	ui.batch(function()
		fork_chat_id_state:set("")
		source_chat_id_state:set("")
		base_message_id_state:set(nil)
		base_head_seq_state:set(nil)
		base_branch_state:set(nil)
		candidates_state:set({})
		skipped_unsafe_state:set(0)
		boundary_unproven_state:set(false)
		selected_ids_state:set({})
		title_draft:set("")
		rationale_draft:set("")
		evidence_draft:set("")
		custom_note_draft:set("")
		busy_state:set(false)
		error_state:set(nil)
		posted_state:set(nil)
		open:set(false)
		modal_used:set(false)
	end)
end

local function compute_payload_fingerprint(
	src: string,
	title: string,
	rationale: string,
	evidence: string,
	base_msg: string?,
	base_seq: number?,
	base_branch: string?,
	changes: { multiplayer.ProposalChange }
): string
	local parts: { string } = {
		src,
		title,
		rationale,
		evidence,
		tostring(base_msg or ""),
		tostring(base_seq or ""),
		tostring(base_branch or ""),
	}
	for _, ch in changes do
		table.insert(parts, `{ch.id}\1{ch.kind}\1{ch.file_path or ""}\1{ch.hunk_header or ""}\1{ch.title or ""}\1{ch.diff_text or ch.content or ""}`)
	end
	return table.concat(parts, "\0")
end

local function validate_outgoing_payload(
	title: string,
	rationale: string,
	evidence: string,
	changes: { multiplayer.ProposalChange }
): string?
	if utf8_char_len(title) > MAX_PROPOSAL_TITLE_CHARS then
		return locale.s("multiplayer.propose.validation_title_too_long", { max = MAX_PROPOSAL_TITLE_CHARS })
	end
	if utf8_char_len(rationale) > MAX_PROPOSAL_RATIONALE_CHARS then
		return locale.s("multiplayer.propose.validation_rationale_too_long", { max = MAX_PROPOSAL_RATIONALE_CHARS })
	end
	if utf8_char_len(evidence) > MAX_PROPOSAL_EVIDENCE_CHARS then
		return locale.s("multiplayer.propose.validation_evidence_too_long", { max = MAX_PROPOSAL_EVIDENCE_CHARS })
	end
	if #changes > MAX_PROPOSAL_CHANGES then
		return locale.s("multiplayer.propose.validation_too_many_changes", { max = MAX_PROPOSAL_CHANGES })
	end
	local approx_bytes = #title + #rationale + #evidence + 512
	for _, ch in changes do
		if ch.kind == "diff" then
			local dt = ch.diff_text or ""
			if utf8_char_len(dt) > MAX_PROPOSAL_DIFF_CHARS then
				return locale.s("multiplayer.propose.validation_diff_too_long", {
					file = ch.file_path or ch.id,
					max = MAX_PROPOSAL_DIFF_CHARS,
				})
			end
			approx_bytes += #(ch.file_path or "") + #(ch.hunk_header or "") + #dt + 128
		else
			local ct = ch.content or ""
			if utf8_char_len(ct) > MAX_PROPOSAL_NOTE_CHARS then
				return locale.s("multiplayer.propose.validation_note_too_long", { max = MAX_PROPOSAL_NOTE_CHARS })
			end
			approx_bytes += #(ch.title or "") + #ct + 96
		end
	end
	if approx_bytes > MAX_PROPOSAL_BODY_BYTES then
		return locale.s("multiplayer.propose.validation_payload_too_large", {
			max = math.floor(MAX_PROPOSAL_BODY_BYTES / 1024),
		})
	end
	return nil
end

function M.open_propose_modal(fork_chat_id: string, session: any?, messages: any?)
	if fork_chat_id == "" then
		return
	end
	local sess = session or chat_store.session:peek()
	local origin = M.fork_origin(sess)
	if not origin then
		return
	end
	local msgs = messages or chat_store.messages
	local extracted = M.extract_candidates(fork_chat_id, origin, msgs)

	-- Default selection: pre-select safe relative diff items ONLY when the fork boundary is proven.
	-- Prose notes are ALWAYS opt-in so unrelated private fork discussion stays private.
	local default_selected: { [string]: boolean } = {}
	if not extracted.boundary_unproven then
		for _, item in extracted.items do
			if item.kind == "diff" then
				default_selected[item.id] = true
			end
		end
	end

	local default_title = ""
	if sess and type(sess.title) == "string" and trim(sess.title) ~= "" then
		default_title = string.gsub(trim(sess.title), "^Fork:%s*", "")
	end
	if default_title == "" and not extracted.boundary_unproven and #extracted.items > 0 and extracted.items[1].file_path then
		default_title = `Update {extracted.items[1].file_path}`
	end

	local acc: any = auth.account:peek()
	request_seq += 1
	draft_client_req_id = new_client_request_id()
	draft_payload_key = ""
	open_org = if type(acc) == "table" then acc.organization_id else nil
	open_user_id = my_user_id_peek()
	open_fork_chat_id = fork_chat_id
	open_source_chat_id = origin.source_chat_id
	open_signed_in = type(acc) == "table" and acc.state == "signed_in"

	ui.batch(function()
		fork_chat_id_state:set(fork_chat_id)
		source_chat_id_state:set(origin.source_chat_id)
		base_message_id_state:set(origin.at_message_id)
		base_head_seq_state:set(origin.base_head_seq)
		base_branch_state:set(origin.base_branch)
		candidates_state:set(extracted.items)
		skipped_unsafe_state:set(extracted.skipped_unsafe_paths)
		boundary_unproven_state:set(extracted.boundary_unproven)
		selected_ids_state:set(default_selected)
		title_draft:set(default_title)
		rationale_draft:set("")
		evidence_draft:set("")
		custom_note_draft:set("")
		busy_state:set(false)
		error_state:set(nil)
		posted_state:set(nil)
		modal_used:set(true)
		open:set(true)
	end)
end

local function build_selected_changes(): { multiplayer.ProposalChange }
	local out: { multiplayer.ProposalChange } = {}
	local sel = selected_ids_state:get()
	for _, item in candidates_state:get() do
		if sel[item.id] then
			if item.kind == "diff" and item.file_path and item.diff_text and M.is_safe_relative_path(item.file_path) then
				table.insert(out, {
					id = item.id,
					kind = "diff",
					file_path = item.file_path,
					hunk_header = item.hunk_header,
					diff_text = item.diff_text,
					added = item.added,
					removed = item.removed,
				})
			elseif item.kind == "note" and item.content and trim(item.content) ~= "" then
				table.insert(out, {
					id = item.id,
					kind = "note",
					title = item.title,
					content = trim(item.content),
				})
			end
		end
	end
	local custom_note = trim(custom_note_draft:get())
	if custom_note ~= "" then
		table.insert(out, {
			id = "custom_note",
			kind = "note",
			title = locale.s("multiplayer.propose.custom_note_title"),
			content = custom_note,
		})
	end
	return out
end

local function build_selected_changes_peek(): { multiplayer.ProposalChange }
	local out: { multiplayer.ProposalChange } = {}
	local sel = selected_ids_state:peek()
	for _, item in candidates_state:peek() do
		if sel[item.id] then
			if item.kind == "diff" and item.file_path and item.diff_text and M.is_safe_relative_path(item.file_path) then
				table.insert(out, {
					id = item.id,
					kind = "diff",
					file_path = item.file_path,
					hunk_header = item.hunk_header,
					diff_text = item.diff_text,
					added = item.added,
					removed = item.removed,
				})
			elseif item.kind == "note" and item.content and trim(item.content) ~= "" then
				table.insert(out, {
					id = item.id,
					kind = "note",
					title = item.title,
					content = trim(item.content),
				})
			end
		end
	end
	local custom_note = trim(custom_note_draft:peek())
	if custom_note ~= "" then
		table.insert(out, {
			id = "custom_note",
			kind = "note",
			title = locale.s("multiplayer.propose.custom_note_title"),
			content = custom_note,
		})
	end
	return out
end

function M.Modal(): Node
	-- Scope private fork modal strictly to (org, user, signed_in) and wipe all private contents on identity change.
	ui.effect(function()
		local acc = auth.account:get() :: auth.Account
		local cur_uid = my_user_id_get()
		if not open:peek() then
			return
		end
		if acc.organization_id ~= open_org
			or cur_uid ~= open_user_id
			or (open_signed_in and acc.state ~= "signed_in")
		then
			wipe_private_modal_state()
		end
	end)

	ui.effect(function()
		if not open:get() then
			request_seq += 1
			open_org = nil
			open_user_id = nil
			open_fork_chat_id = nil
			open_source_chat_id = nil
			open_signed_in = false
			if busy_state:peek() then
				busy_state:set(false)
			end
		end
	end)

	local source_share = ui.computed(function(): multiplayer.ShareSummary?
		local src = source_chat_id_state:get()
		if src == "" then
			return nil
		end
		return multiplayer.share_for(src)
	end)

	local access_block_reason = ui.computed(function(): string?
		if not auth.signed_in:get() then
			return locale.s("multiplayer.proposals.error_forbidden")
		end
		local src = source_chat_id_state:get()
		if src == "" then
			return locale.s("multiplayer.proposals.error_forbidden")
		end
		local s = source_share:get()
		if s == nil then
			local shares_st = multiplayer.state:get()
			if shares_st == "ready" then
				return locale.s("multiplayer.propose.access_revoked")
			end
			return nil
		end
		if s.frozen then
			return locale.s("multiplayer.propose.source_frozen")
		end
		return nil
	end)

	local selected_changes = ui.computed(build_selected_changes)

	local validation_error = ui.computed(function(): string?
		return validate_outgoing_payload(
			trim(title_draft:get()),
			trim(rationale_draft:get()),
			trim(evidence_draft:get()),
			selected_changes:get()
		)
	end)

	local function is_busy(): boolean
		return busy_state:get()
	end

	local function can_submit(): boolean
		if busy_state:get() or posted_state:get() ~= nil then
			return false
		end
		if access_block_reason:get() ~= nil then
			return false
		end
		if validation_error:get() ~= nil then
			return false
		end
		if trim(title_draft:get()) == "" or trim(rationale_draft:get()) == "" then
			return false
		end
		return #selected_changes:get() > 0
	end

	local function submit()
		if not open:peek() or busy_state:peek() or posted_state:peek() ~= nil then
			return
		end
		local src = source_chat_id_state:peek()
		local fork_id = fork_chat_id_state:peek()
		if src == "" then
			return
		end
		local live_share = multiplayer.peek_share_for(src)
		if live_share == nil and multiplayer.state:peek() == "ready" then
			error_state:set(locale.s("multiplayer.propose.access_revoked"))
			return
		end
		if live_share and live_share.frozen then
			error_state:set(locale.s("multiplayer.propose.source_frozen"))
			return
		end
		local title = trim(title_draft:peek())
		local rationale = trim(rationale_draft:peek())
		local evidence = trim(evidence_draft:peek())
		local base_msg = base_message_id_state:peek()
		local base_seq = base_head_seq_state:peek()
		local base_br = base_branch_state:peek()
		local changes = build_selected_changes_peek()
		if title == "" or rationale == "" or #changes == 0 then
			error_state:set(locale.s("multiplayer.proposals.error_invalid"))
			return
		end
		local val_err = validate_outgoing_payload(title, rationale, evidence, changes)
		if val_err ~= nil then
			error_state:set(val_err)
			return
		end

		-- Reuse exact client_request_id for identical retries; rotate to a fresh UUID v4 if the author edited the payload.
		local payload_key = compute_payload_fingerprint(src, title, rationale, evidence, base_msg, base_seq, base_br, changes)
		if draft_client_req_id == "" or (draft_payload_key ~= "" and draft_payload_key ~= payload_key) then
			draft_client_req_id = new_client_request_id()
		end
		draft_payload_key = payload_key

		local req_id = request_seq + 1
		request_seq = req_id
		local req_org = auth_org_peek()
		local req_user = my_user_id_peek()
		busy_state:set(true)
		error_state:set(nil)
		multiplayer
			.create_proposal(src, {
				client_request_id = draft_client_req_id,
				title = title,
				rationale = rationale,
				test_evidence = if evidence ~= "" then evidence else nil,
				base_message_id = base_msg,
				base_head_seq = base_seq,
				base_branch = base_br,
				changes = changes,
			})
			:after(function(res: any)
				if request_seq ~= req_id
					or not open:peek()
					or auth_org_peek() ~= req_org
					or my_user_id_peek() ~= req_user
					or fork_chat_id_state:peek() ~= fork_id
					or source_chat_id_state:peek() ~= src
				then
					return
				end
				busy_state:set(false)
				local prop = if type(res) == "table" and type(res.proposal) == "table" then res.proposal else nil
				local pid = if prop and type(prop.id) == "string" then prop.id else ""
				posted_state:set({
					id = pid,
					source_chat_id = src,
					title = title,
				})
			end, function(err: any)
				if request_seq ~= req_id
					or not open:peek()
					or auth_org_peek() ~= req_org
					or my_user_id_peek() ~= req_user
					or fork_chat_id_state:peek() ~= fork_id
					or source_chat_id_state:peek() ~= src
				then
					return
				end
				busy_state:set(false)
				local code = if type(err) == "table" and type(err.message) == "string"
					then err.message
					elseif type(err) == "string" then err
					else tostring(err or "")
				if code == "proposal_request_conflict" then
					-- Rotate request ID on conflict so the author can immediately retry without losing their draft.
					draft_client_req_id = new_client_request_id()
					draft_payload_key = ""
				end
				-- Preserve draft intact so the author never loses work on access change, conflict, or network error.
				error_state:set(proposal_error_message(err))
			end)
	end

	return ds.Dialog {
		open = open,
		title = locale.t("multiplayer.propose.modal_title"),
		body = locale.t("multiplayer.propose.modal_body"),
		icon = "git-branch",
		size = "lg",
		hold = is_busy,
		confirm = {
			label = function(): string
				return if busy_state:get() then locale.s("multiplayer.propose.busy") else locale.s("multiplayer.propose.submit")
			end,
			keep_open = true,
			busy = is_busy,
			disabled = function(): boolean
				return not can_submit()
			end,
			on_click = submit,
		},
		ui.scroll {
			id = "propose-modal-scroll",
			w_full = true,
			h = 420,
			overscroll = "contain",
			ui.column {
				id = "propose-modal-body",
				w_full = true,
				gap = "$space.3",
				-- Provenance & privacy guarantee banner
				ui.div {
					id = "propose-privacy-banner",
					w_full = true,
					ds.Banner {
						tone = "info",
						icon = "eye-closed",
						title = function(): any
							local s = source_share:get()
							local target_name = if s and s.title and s.title ~= "" then s.title else source_chat_id_state:get()
							return locale.s("multiplayer.propose.privacy_banner", { target = target_name })
						end,
					},
				},
				ui.show(function(): boolean
					return access_block_reason:get() ~= nil
				end, ui.div {
					id = "propose-access-blocked",
					w_full = true,
					ds.Callout {
						tone = "danger",
						title = locale.t("multiplayer.propose.access_blocked_title"),
						body = function(): any
							return access_block_reason:get() or ""
						end,
					},
				}),
				ui.show(function(): boolean
					return posted_state:get() ~= nil
				end, ui.div {
					id = "propose-posted-success",
					w_full = true,
					ds.Callout {
						tone = "success",
						title = locale.t("multiplayer.propose.posted_title"),
						body = locale.t("multiplayer.propose.posted_body"),
						action = {
							label = locale.t("multiplayer.propose.open_source"),
							primary = true,
							on_click = function()
								local done = posted_state:peek()
								if not done then
									return
								end
								open:set(false)
								route.request_link_target({
									chat_id = done.source_chat_id,
									proposal_id = if done.id ~= "" then done.id else nil,
									org_id = auth_org_peek(),
								})
								route.open_session(done.source_chat_id)
								M.open_proposals_tab(done.source_chat_id, if done.id ~= "" then done.id else nil)
							end,
						},
					},
				}),
				-- Title & Rationale & Test evidence
				ui.column {
					id = "propose-title-field",
					w_full = true,
					ds.TextField {
						value = title_draft,
						label = locale.t("multiplayer.propose.title_label"),
						placeholder = locale.t("multiplayer.propose.title_placeholder"),
						disabled = is_busy,
						w_full = true,
					},
				},
				ui.column {
					id = "propose-rationale-field",
					w_full = true,
					ds.TextArea {
						value = rationale_draft,
						label = locale.t("multiplayer.propose.rationale_label"),
						placeholder = locale.t("multiplayer.propose.rationale_placeholder"),
						rows = 2,
						max_rows = 4,
						disabled = is_busy,
						w_full = true,
					},
				},
				ui.column {
					id = "propose-evidence-field",
					w_full = true,
					ds.TextArea {
						value = evidence_draft,
						label = locale.t("multiplayer.propose.evidence_label"),
						placeholder = locale.t("multiplayer.propose.evidence_placeholder"),
						rows = 2,
						max_rows = 4,
						disabled = is_busy,
						w_full = true,
					},
				},
				-- Candidate selector: explicitly pick what leaves the private fork
				ui.column {
					id = "propose-candidates-section",
					w_full = true,
					gap = "$space.2",
					ui.text {
						locale.t("multiplayer.propose.select_changes"),
						text_size = "$font.size.xs",
						weight = "$font.weight.semibold",
						color = "$text.secondary",
					},
					ui.show(function(): boolean
						return boundary_unproven_state:get()
					end, ui.div {
						id = "propose-boundary-unproven-notice",
						w_full = true,
						ds.Banner {
							tone = "warning",
							icon = "danger-triangle",
							title = locale.t("multiplayer.propose.boundary_unproven"),
						},
					}),
					ui.show(function(): boolean
						return skipped_unsafe_state:get() > 0
					end, ui.div {
						id = "propose-skipped-unsafe-notice",
						w_full = true,
						ui.text {
							function(): string
								return locale.s("multiplayer.propose.skipped_unsafe_paths", { n = skipped_unsafe_state:get() })
							end,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
							wrap = true,
						},
					}),
					ui.each(candidates_state, function(item: CandidateItem): Node
						return ui.row {
							id = `propose-candidate-row-{item.id}`,
							w_full = true,
							items = "center",
							gap = "$space.2",
							p = "$space.2",
							rounded = "$radius.md",
							bg = "$surface.sunken",
							border = 1,
							border_color = "$border.subtle",
							ds.Button {
								id = `propose-candidate-{item.id}`,
								size = "xs",
								tone = function(): any
									return if selected_ids_state:get()[item.id] then "primary" else "secondary"
								end,
								disabled = is_busy,
								on_click = function()
									local next_sel = table.clone(selected_ids_state:peek())
									next_sel[item.id] = not (next_sel[item.id] == true)
									selected_ids_state:set(next_sel)
								end,
								function(): string
									return if selected_ids_state:get()[item.id]
										then locale.s("multiplayer.propose.included")
										else locale.s("multiplayer.propose.excluded")
								end,
							},
							ds.Badge {
								tone = if item.kind == "diff" then "accent" else "neutral",
								if item.kind == "diff"
									then locale.s("multiplayer.propose.kind_diff")
									else locale.s("multiplayer.propose.kind_note"),
							},
							ui.text {
								item.label,
								grow = 1,
								min_w = 0,
								text_size = "$font.size.xs",
								color = "$text.primary",
								wrap = true,
							},
						}
					end, {
						key = function(item: CandidateItem): string
							return item.id
						end,
					}),
					ui.column {
						id = "propose-custom-note-field",
						w_full = true,
						ds.TextArea {
							value = custom_note_draft,
							label = locale.t("multiplayer.propose.custom_note_label"),
							placeholder = locale.t("multiplayer.propose.custom_note_placeholder"),
							rows = 2,
							max_rows = 4,
							disabled = is_busy,
							w_full = true,
						},
					},
				},
				-- Exact Preview of everything that will be sent to the source thread
				ui.column {
					id = "propose-preview",
					w_full = true,
					gap = "$space.2",
					p = "$space.3",
					rounded = "$radius.lg",
					bg = "$surface.raised",
					border = 1,
					border_color = "$border.subtle",
					ui.row {
						w_full = true,
						items = "center",
						justify = "between",
						ui.text {
							locale.t("multiplayer.propose.preview_heading"),
							text_size = "$font.size.xs",
							weight = "$font.weight.semibold",
							color = "$text.primary",
						},
						ui.text {
							function(): string
								local base_m = base_message_id_state:get()
								local base_s = base_head_seq_state:get()
								local base_b = base_branch_state:get()
								local parts: { string } = {}
								if base_m and base_s then
									table.insert(parts, locale.s("multiplayer.propose.preview_base_full", { msg = base_m, seq = base_s }))
								elseif base_m then
									table.insert(parts, locale.s("multiplayer.propose.preview_base_msg", { msg = base_m }))
								end
								if base_b and base_b ~= "" then
									table.insert(parts, locale.s("multiplayer.propose.preview_base_branch", { branch = base_b }))
								end
								if #parts > 0 then
									return table.concat(parts, " · ")
								end
								return locale.s("multiplayer.propose.preview_private_excluded")
							end,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						},
					},
					ui.text {
						function(): string
							local t = trim(title_draft:get())
							return if t ~= "" then t else locale.s("multiplayer.propose.preview_untitled")
						end,
						text_size = "$font.size.sm",
						weight = "$font.weight.semibold",
						color = "$text.primary",
						wrap = true,
					},
					ui.show(function(): boolean
						return trim(rationale_draft:get()) ~= ""
					end, ui.text {
						function(): string
							return trim(rationale_draft:get())
						end,
						text_size = "$font.size.xs",
						color = "$text.secondary",
						wrap = true,
					}),
					ui.show(function(): boolean
						return trim(evidence_draft:get()) ~= ""
					end, ui.column {
						w_full = true,
						gap = "$zeron.space.hair",
						ui.text {
							locale.t("multiplayer.propose.evidence_label"),
							text_size = "$font.size.xs",
							weight = "$font.weight.medium",
							color = "$text.tertiary",
						},
						ui.text {
							function(): string
								return trim(evidence_draft:get())
							end,
							text_size = "$font.size.xs",
							color = "$text.secondary",
							wrap = true,
						},
					}),
					ui.each(selected_changes, function(ch: multiplayer.ProposalChange): Node
						return ui.column {
							id = `propose-preview-change-{ch.id}`,
							w_full = true,
							gap = "$space.1",
							p = "$space.2",
							rounded = "$radius.md",
							bg = "$surface.sunken",
							border = 1,
							border_color = "$border.subtle",
							ui.text {
								if ch.kind == "diff" then (ch.file_path or "") else (ch.title or locale.s("multiplayer.propose.kind_note")),
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$text.primary",
							},
							ui.scroll {
								id = `propose-preview-change-scroll-{ch.id}`,
								w_full = true,
								max_h = 220,
								ui.text {
									if ch.kind == "diff" then (ch.diff_text or "") else (ch.content or ""),
									text_size = "$font.size.xs",
									color = "$text.secondary",
									wrap = true,
								},
							},
						}
					end, {
						key = function(ch: multiplayer.ProposalChange): string
							return `{ch.id}:{ch.kind}:{ch.file_path or ch.title or ""}:{ch.diff_text or ch.content or ""}`
						end,
					}),
					ui.show(function(): boolean
						return #selected_changes:get() == 0
					end, ui.text {
						locale.t("multiplayer.propose.preview_empty"),
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					}),
				},
				ui.show(function(): boolean
					return validation_error:get() ~= nil
				end, ui.div {
					id = "propose-validation-error",
					w_full = true,
					ds.Callout {
						tone = "danger",
						title = locale.t("multiplayer.propose.error_title"),
						body = function(): any
							return validation_error:get() or ""
						end,
					},
				}),
				ui.show(function(): boolean
					return error_state:get() ~= nil
				end, ui.div {
					id = "propose-error",
					w_full = true,
					ds.Callout {
						tone = "danger",
						title = locale.t("multiplayer.propose.error_title"),
						body = function(): any
							return error_state:get() or ""
						end,
					},
				}),
			},
		},
	}
end

local function build_apply_prompt(proposal: multiplayer.SessionProposal, author_name: string, stale_info: ProposalStaleInfo): string
	local lines: { string } = {
		`{Comments.AGENT_MENTION} {locale.s("multiplayer.proposals.apply_prompt_header", { title = proposal.title, author = author_name })}`,
		`Rationale: {proposal.rationale}`,
	}
	if proposal.test_evidence and trim(proposal.test_evidence) ~= "" then
		table.insert(lines, `Test evidence: {proposal.test_evidence}`)
	end
	if stale_info.has_conflict then
		table.insert(lines, `Note: Review carefully — overlapping files changed since fork: {table.concat(stale_info.conflicting_files, ", ")}`)
	elseif stale_info.stale_base then
		table.insert(lines, "Note: The source thread has advanced since this proposal was forked; verify hunks against the current workspace before applying.")
	end
	for _, ch in proposal.changes or {} do
		if ch.kind == "diff" and ch.file_path and ch.diff_text then
			table.insert(lines, "")
			table.insert(lines, `File: {ch.file_path}`)
			table.insert(lines, "```diff")
			table.insert(lines, ch.diff_text)
			table.insert(lines, "```")
		elseif ch.kind == "note" and ch.content then
			table.insert(lines, "")
			if ch.title and ch.title ~= "" then
				table.insert(lines, `{ch.title}: {ch.content}`)
			else
				table.insert(lines, ch.content)
			end
		end
	end
	return table.concat(lines, "\n")
end

-- Proposals tab rendered inside Team Notes panel on shared threads.
M.Panel = ui.component(function(props: { session: string?, messages: any? }): Node
	local filter_mode = ui.use_state("all" :: "all" | "open" | "decided")
	local ack_map = ui.use_state({} :: { [string]: string })
	local busy_id = ui.use_state(nil :: string?)
	local card_errors = ui.use_state({} :: { [string]: string })

	local chat_id = ui.computed(function(): string?
		if props.session and props.session ~= "" then
			return props.session
		end
		local cur = route.current:get()
		if cur.name == "session" then
			return cur.session
		end
		return nil
	end)

	local all_proposals = ui.computed(function(): { multiplayer.SessionProposal }
		return multiplayer.proposals_for(chat_id:get())
	end)

	local proposals_state = ui.computed(function(): string
		return multiplayer.proposals_state:get()
	end)

	local filtered_proposals = ui.computed(function(): { multiplayer.SessionProposal }
		local mode = filter_mode:get()
		local all = all_proposals:get()
		if mode == "all" then
			return all
		end
		local out: { multiplayer.SessionProposal } = {}
		for _, p in all do
			if mode == "open" and p.status == "open" then
				table.insert(out, p)
			elseif mode == "decided" and p.status ~= "open" then
				table.insert(out, p)
			end
		end
		return out
	end)

	-- Reset filter if a deep-linked proposal is hidden by the active filter.
	ui.effect(function()
		local hl = M.highlight:get()
		local id = chat_id:get()
		if hl and hl.seq > 0 and hl.chat_id == id and hl.proposal_id then
			if filter_mode:peek() ~= "all" then
				filter_mode:set("all")
			end
		end
	end)

	local function set_card_error(pid: string, msg: string?)
		local next_err = table.clone(card_errors:peek())
		next_err[pid] = msg
		card_errors:set(next_err)
	end

	local function run_action(
		cid: string,
		proposal: multiplayer.SessionProposal,
		action: "accept" | "decline" | "reopen",
		ack_stale: boolean,
		stale_snapshot: ProposalStaleInfo?
	)
		if busy_id:peek() ~= nil then
			return
		end
		local req_org = auth_org_peek()
		local req_user = my_user_id_peek()
		busy_id:set(proposal.id)
		set_card_error(proposal.id, nil)
		Comments.clear_proposal_link_error(proposal.id)
		local payload: any = {
			action = action,
			expected_rev_seq = proposal.rev_seq or proposal.seq,
			acknowledge_stale = ack_stale,
		}
		if action == "accept" and stale_snapshot ~= nil then
			payload.acknowledged_room_head_seq = stale_snapshot.current_room_head_seq
			payload.acknowledged_conflict_files = table.clone(stale_snapshot.conflicting_files)
			payload.acknowledged_conflict_proposal_ids = table.clone(stale_snapshot.conflicting_proposal_ids)
		end
		multiplayer
			.update_proposal(cid, proposal.id, payload)
			:after(function()
				if auth_org_peek() ~= req_org or my_user_id_peek() ~= req_user then
					return
				end
				busy_id:set(nil)
			end, function(err: any)
				if auth_org_peek() ~= req_org or my_user_id_peek() ~= req_user then
					return
				end
				busy_id:set(nil)
				set_card_error(proposal.id, proposal_error_message(err))
			end)
	end

	local function proposal_card(proposal: multiplayer.SessionProposal): Node
		return ui.presence(function(): string
			local id = chat_id:get()
			local share = multiplayer.share_for(id)
			local room_head = multiplayer.proposals_room_head_seq(id)
			local all = all_proposals:get()
			local msgs = props.messages or chat_store.messages
			local ok_mlen, mlen = pcall(function(): number
				return if msgs and type(msgs.len) == "function" then msgs:len() else 0
			end)
			local msg_len = if ok_mlen and type(mlen) == "number" then mlen else 0
			local live_stale = M.analyze_proposal_state(proposal, all, room_head, msgs)
			local live_sig = M.review_snapshot_key(proposal, live_stale)
			local hl = M.highlight:get()
			local is_hl = hl ~= nil and hl.seq > 0 and hl.chat_id == id and hl.proposal_id == proposal.id
			local ack_sig = ack_map:get()[proposal.id] or ""
			local err_str = card_errors:get()[proposal.id] or ""
			local link_err_str = Comments.proposal_link_errors:get()[proposal.id] or ""
			local is_busy = busy_id:get() == proposal.id
			local my_uid = my_user_id_get() or ""
			return `{proposal.id}:{tostring(proposal.rev_seq)}:{proposal.status}:{tostring(proposal.applied_request_message_id)}:{tostring(proposal.applied_result_message_id)}:{tostring(proposal.decided_by_user_id)}:{if share then share.role else ""}:{tostring(share and share.frozen)}:{room_head}:{live_sig}:{msg_len}:{tostring(is_hl)}:{ack_sig}:{tostring(is_busy)}:{my_uid}:{err_str}:{link_err_str}`
		end, function(): Node
			local id = chat_id:get()
			local share = multiplayer.share_for(id)
			local members = settings_store.members:get()
			local me: any = auth.user:get()
			local my_uid = my_user_id_get()
			local author = multiplayer.resolve_member(proposal.author_user_id, members, me)
			local can_review = share ~= nil and not share.frozen and (share.role == "owner" or share.role == "driver")
			local can_withdraw = share ~= nil
				and not share.frozen
				and not can_review
				and proposal.status == "open"
				and my_uid ~= nil
				and proposal.author_user_id == my_uid

			local all = all_proposals:get()
			local room_head = multiplayer.proposals_room_head_seq(id)
			local msgs = props.messages or chat_store.messages
			local stale_info = M.analyze_proposal_state(proposal, all, room_head, msgs)
			local current_ack_sig = M.review_snapshot_key(proposal, stale_info)
			local acked = ack_map:get()[proposal.id] == current_ack_sig
			local needs_ack_now = stale_info.needs_ack and proposal.status ~= "applied" and proposal.status ~= "declined"
			local blocked_by_ack = needs_ack_now and not acked

			local hl = M.highlight:get()
			local is_highlighted = hl ~= nil and hl.seq > 0 and hl.chat_id == id and hl.proposal_id == proposal.id
			local err_msg = card_errors:get()[proposal.id] or Comments.proposal_link_errors:get()[proposal.id]
			local is_busy = busy_id:get() == proposal.id

			local status_tone: any = if proposal.status == "applied"
				then "success"
				elseif proposal.status == "accepted" then "accent"
				elseif proposal.status == "declined" then "neutral"
				else "warning"

			local decider_label: string? = nil
			if proposal.decided_by_user_id and proposal.decided_by_user_id ~= "" then
				local decider = multiplayer.resolve_member(proposal.decided_by_user_id, members, me)
				if proposal.status == "accepted" then
					decider_label = locale.s("multiplayer.proposals.accepted_by", { name = decider.name })
				elseif proposal.status == "declined" then
					decider_label = locale.s("multiplayer.proposals.declined_by", { name = decider.name })
				end
			end

			local applier_label: string? = nil
			if proposal.status == "applied" and proposal.applied_by_user_id and proposal.applied_by_user_id ~= "" then
				local applier = multiplayer.resolve_member(proposal.applied_by_user_id, members, me)
				applier_label = locale.s("multiplayer.proposals.applied_by", { name = applier.name })
			end

			return ui.column {
				id = `proposal-card-{proposal.id}`,
				w_full = true,
				gap = "$space.2",
				p = "$space.3",
				rounded = "$radius.lg",
				bg = if is_highlighted then "$zeron.tone.accent.wash" else "$surface.raised",
				border = 1,
				border_color = if is_highlighted then "$zeron.tone.accent.edge" else "$border.subtle",
				-- Header: title + status badge + author attribution
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.text {
						proposal.title,
						grow = 1,
						min_w = 0,
						text_size = "$font.size.sm",
						weight = "$font.weight.semibold",
						color = "$text.primary",
						wrap = true,
					},
					ui.div {
						id = `proposal-status-{proposal.id}`,
						ds.Badge {
							tone = status_tone,
							locale.s(`multiplayer.proposals.status_{proposal.status}`),
						},
					},
				},
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.text {
						locale.s("multiplayer.proposals.by_author", { name = author.name }),
						text_size = "$font.size.xs",
						color = "$text.secondary",
					},
					if proposal.base_message_id
						then ui.text {
							locale.s("multiplayer.proposals.base_msg", { id = proposal.base_message_id }),
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						}
						else nil,
					if proposal.base_branch
						then ui.text {
							proposal.base_branch,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						}
						else nil,
				},
				-- Rationale
				ui.text {
					proposal.rationale,
					text_size = "$font.size.xs",
					color = "$text.primary",
					wrap = true,
				},
				-- Test evidence
				if proposal.test_evidence and trim(proposal.test_evidence) ~= ""
					then ui.column {
						id = `proposal-evidence-{proposal.id}`,
						w_full = true,
						gap = "$zeron.space.hair",
						p = "$space.2",
						rounded = "$radius.md",
						bg = "$surface.sunken",
						ui.text {
							locale.t("multiplayer.proposals.test_evidence"),
							text_size = "$font.size.xs",
							weight = "$font.weight.medium",
							color = "$text.tertiary",
						},
						ui.text {
							proposal.test_evidence,
							text_size = "$font.size.xs",
							color = "$text.secondary",
							wrap = true,
						},
					}
					else nil,
				-- Reviewable changes (diffs & explicit notes)
				(function(): Node
					local change_nodes: { Node } = {}
					for _, ch in proposal.changes or {} do
						table.insert(change_nodes, ui.column {
							id = `proposal-change-{proposal.id}-{ch.id}`,
							w_full = true,
							gap = "$zeron.space.hair",
							p = "$space.2",
							rounded = "$radius.md",
							bg = "$surface.sunken",
							border = 1,
							border_color = "$border.subtle",
							ui.row {
								w_full = true,
								items = "center",
								gap = "$space.1",
								ds.Badge {
									tone = if ch.kind == "diff" then "accent" else "neutral",
									if ch.kind == "diff"
										then locale.s("multiplayer.propose.kind_diff")
										else locale.s("multiplayer.propose.kind_note"),
								},
								ui.text {
									if ch.kind == "diff" then (ch.file_path or "") else (ch.title or ""),
									text_size = "$font.size.xs",
									weight = "$font.weight.medium",
									color = "$text.primary",
									wrap = true,
								},
							},
							ui.text {
								if ch.kind == "diff" then (ch.diff_text or "") else (ch.content or ""),
								text_size = "$font.size.xs",
								color = "$text.secondary",
								wrap = true,
							},
						})
					end
					return ui.column {
						w_full = true,
						gap = "$space.1",
						table.unpack(change_nodes),
					}
				end)(),
				-- Stale-base & conflict warning + explicit acknowledgment
				if needs_ack_now
					then ui.column {
						id = if stale_info.has_conflict then `proposal-conflict-{proposal.id}` else `proposal-stale-{proposal.id}`,
						w_full = true,
						gap = "$space.2",
						ds.Banner {
							tone = if stale_info.has_conflict then "danger" else "warning",
							icon = "danger-triangle",
							title = if stale_info.has_conflict
								then locale.s("multiplayer.proposals.conflict_banner", {
									files = table.concat(stale_info.conflicting_files, ", "),
								})
								else locale.s("multiplayer.proposals.stale_base_banner"),
						},
						if can_review
							then ds.Button {
								id = `proposal-ack-stale-{proposal.id}`,
								size = "xs",
								tone = if acked then "secondary" else "ghost",
								on_click = function()
									local next_ack = table.clone(ack_map:peek())
									if next_ack[proposal.id] == current_ack_sig then
										next_ack[proposal.id] = nil
									else
										next_ack[proposal.id] = current_ack_sig
									end
									ack_map:set(next_ack)
								end,
								if acked
									then locale.s("multiplayer.proposals.stale_acked")
									else locale.s("multiplayer.proposals.ack_stale_btn"),
							}
							else nil,
					}
					else nil,
				-- Decision / Applied attribution + jump chips
				if decider_label
					then ui.text {
						id = `proposal-decision-{proposal.id}`,
						decider_label,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					}
					else nil,
				if proposal.status == "applied"
					then ui.row {
						id = `proposal-applied-meta-{proposal.id}`,
						w_full = true,
						items = "center",
						gap = "$space.2",
						if applier_label
							then ui.text {
								applier_label,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							}
							else nil,
						if proposal.applied_request_message_id and id
							then ds.Button {
								id = `proposal-applied-req-{proposal.id}`,
								size = "xs",
								tone = "ghost",
								on_click = function()
									Comments.jump_to(id, nil, proposal.applied_request_message_id)
								end,
								locale.t("multiplayer.proposals.jump_request"),
							}
							else nil,
						if proposal.applied_result_message_id and id
							then ds.Button {
								id = `proposal-applied-res-{proposal.id}`,
								size = "xs",
								tone = "ghost",
								on_click = function()
									Comments.jump_to(id, nil, proposal.applied_result_message_id)
								end,
								locale.t("multiplayer.proposals.jump_result"),
							}
							else nil,
					}
					else nil,
				-- Per-card error message
				if err_msg and err_msg ~= ""
					then ui.text {
						id = `proposal-error-{proposal.id}`,
						err_msg,
						text_size = "$font.size.xs",
						color = "$zeron.tone.danger.ink",
						wrap = true,
					}
					else nil,
				-- Role-gated actions
				if (can_review or can_withdraw) and proposal.status ~= "applied" and id
					then ui.row {
						w_full = true,
						items = "center",
						gap = "$space.1",
						if can_review and proposal.status == "open"
							then ds.Button {
								id = `proposal-accept-{proposal.id}`,
								size = "xs",
								tone = "primary",
								disabled = is_busy or blocked_by_ack,
								on_click = function()
									local live_all = multiplayer.peek_proposals_for(id)
									local live_head = multiplayer.peek_proposals_room_head_seq(id)
									local live_prop: multiplayer.SessionProposal = proposal
									for _, lp in live_all do
										if lp.id == proposal.id then
											live_prop = lp
											break
										end
									end
									local live_stale = M.analyze_proposal_state(live_prop, live_all, live_head, msgs)
									local live_sig = M.review_snapshot_key(live_prop, live_stale)
									local live_acked = ack_map:peek()[proposal.id] == live_sig
									if live_stale.needs_ack and not live_acked then
										local next_ack = table.clone(ack_map:peek())
										next_ack[proposal.id] = nil
										ack_map:set(next_ack)
										set_card_error(
											proposal.id,
											if live_stale.has_conflict
												then locale.s("multiplayer.proposals.error_conflict")
												else locale.s("multiplayer.proposals.error_stale_base")
										)
										return
									end
									run_action(id, live_prop, "accept", live_acked, live_stale)
								end,
								locale.t("multiplayer.proposals.accept"),
							}
							else nil,
						if can_review and (proposal.status == "open" or proposal.status == "accepted")
							then ds.Button {
								id = `proposal-apply-composer-{proposal.id}`,
								size = "xs",
								tone = "secondary",
								disabled = is_busy or blocked_by_ack,
								on_click = function()
									local live_all = multiplayer.peek_proposals_for(id)
									local live_head = multiplayer.peek_proposals_room_head_seq(id)
									local live_prop: multiplayer.SessionProposal = proposal
									for _, lp in live_all do
										if lp.id == proposal.id then
											live_prop = lp
											break
										end
									end
									local live_stale = M.analyze_proposal_state(live_prop, live_all, live_head, msgs)
									local live_sig = M.review_snapshot_key(live_prop, live_stale)
									local live_acked = ack_map:peek()[proposal.id] == live_sig
									if live_stale.needs_ack and not live_acked then
										local next_ack = table.clone(ack_map:peek())
										next_ack[proposal.id] = nil
										ack_map:set(next_ack)
										set_card_error(
											proposal.id,
											if live_stale.has_conflict
												then locale.s("multiplayer.proposals.error_conflict")
												else locale.s("multiplayer.proposals.error_stale_base")
										)
										return
									end
									Comments.clear_proposal_link_error(live_prop.id)
									local prompt_text = build_apply_prompt(live_prop, author.name, live_stale)
									Comments.stage_proposal_review(id, live_prop, author.name, {
										prompt_text = prompt_text,
										acknowledge_stale = live_acked,
										reviewed_room_head_seq = live_stale.current_room_head_seq,
										reviewed_intervening_messages = live_stale.intervening_messages,
										reviewed_conflict_files = live_stale.conflicting_files,
										reviewed_conflict_proposal_ids = live_stale.conflicting_proposal_ids,
									})
								end,
								locale.t("multiplayer.proposals.apply_in_composer"),
							}
							else nil,
						if (can_review and proposal.status ~= "declined") or can_withdraw
							then ds.Button {
								id = `proposal-decline-{proposal.id}`,
								size = "xs",
								tone = "ghost",
								disabled = is_busy,
								on_click = function()
									run_action(id, proposal, "decline", false)
								end,
								if can_withdraw
									then locale.t("multiplayer.proposals.withdraw")
									else locale.t("multiplayer.proposals.decline"),
							}
							else nil,
						if can_review and (proposal.status == "accepted" or proposal.status == "declined")
							then ds.Button {
								id = `proposal-reopen-{proposal.id}`,
								size = "xs",
								tone = "ghost",
								disabled = is_busy,
								on_click = function()
									run_action(id, proposal, "reopen", false)
								end,
								locale.t("multiplayer.proposals.reopen"),
							}
							else nil,
					}
					else nil,
			}
		end)
	end

	return ui.column {
		id = "proposals-panel",
		w_full = true,
		grow = 1,
		min_h = 0,
		gap = "$space.2",
		ui.row {
			id = "proposals-filter-bar",
			w_full = true,
			shrink = 0,
			gap = "$space.1",
			items = "center",
			ds.Button {
				id = "proposals-filter-all",
				size = "xs",
				tone = function(): any
					return if filter_mode:get() == "all" then "secondary" else "ghost"
				end,
				on_click = function() filter_mode:set("all") end,
				locale.t("multiplayer.proposals.filter_all"),
			},
			ds.Button {
				id = "proposals-filter-open",
				size = "xs",
				tone = function(): any
					return if filter_mode:get() == "open" then "secondary" else "ghost"
				end,
				on_click = function() filter_mode:set("open") end,
				locale.t("multiplayer.proposals.filter_open"),
			},
			ds.Button {
				id = "proposals-filter-decided",
				size = "xs",
				tone = function(): any
					return if filter_mode:get() == "decided" then "secondary" else "ghost"
				end,
				on_click = function() filter_mode:set("decided") end,
				locale.t("multiplayer.proposals.filter_decided"),
			},
		},
		ui.show(function(): boolean
			return proposals_state:get() == "disconnected"
		end, ui.div {
			id = "proposals-disconnected-banner",
			w_full = true,
			shrink = 0,
			ds.Banner {
				tone = "warning",
				icon = "wifi-off",
				title = locale.t("multiplayer.proposals.disconnected_banner"),
				action = {
					label = locale.t("common.retry"),
					on_click = function()
						multiplayer.retry_active()
					end,
				},
			},
		}),
		ui.scroll {
			id = "proposals-stream",
			grow = 1,
			w_full = true,
			min_h = 0,
			overscroll = "contain",
			ui.column {
				w_full = true,
				gap = "$space.2",
				ui.show(function(): boolean
					return proposals_state:get() == "loading"
				end, ui.row {
					id = "proposals-loading",
					w_full = true,
					items = "center",
					justify = "center",
					gap = "$space.2",
					py = "$space.4",
					ds.ProgressRing { size = 14, tone = "neutral", label = locale.t("multiplayer.proposals.loading") },
					ui.text {
						locale.t("multiplayer.proposals.loading"),
						text_size = "$font.size.sm",
						color = "$text.secondary",
					},
				}),
				ui.each(filtered_proposals, proposal_card, {
					key = function(p: multiplayer.SessionProposal): string
						return `{p.id}:{tostring(p.rev_seq)}:{p.status}:{tostring(p.applied_request_message_id)}:{tostring(p.applied_result_message_id)}`
					end,
				}),
				ui.show(function(): boolean
					local st = proposals_state:get()
					return #filtered_proposals:get() == 0 and st ~= "loading" and st ~= "disconnected" and st ~= "failed"
				end, ui.div {
					id = "proposals-empty",
					w_full = true,
					py = "$space.6",
					ds.EmptyState {
						icon = "git-branch",
						size = "sm",
						title = locale.t("multiplayer.proposals.empty_title") :: any,
						body = locale.t("multiplayer.proposals.empty_body") :: any,
					},
				}),
			},
		},
	}
end)

local last_identity_key: string? = nil
ui.effect(function()
	local acc = auth.account:get() :: auth.Account
	local cur_org = if type(acc) == "table" then tostring(acc.organization_id or "") else ""
	local cur_uid = my_user_id_get() or ""
	local cur_state = if type(acc) == "table" then tostring(acc.state or "") else ""
	local next_key = `{cur_org}|{cur_uid}|{cur_state}`
	if last_identity_key ~= nil and next_key ~= last_identity_key then
		wipe_private_modal_state()
	end
	last_identity_key = next_key
end)

Comments.register_proposal_helpers({
	analyze = M.analyze_proposal_state,
	open_tab = M.open_proposals_tab,
	error_message = proposal_error_message,
})

return M
