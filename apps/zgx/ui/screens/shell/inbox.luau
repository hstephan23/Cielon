--!strict

local auth = require("@account/auth")
local streamer = require("@app/screens/shell/streamer")
local multiplayer = require("@account/multiplayer")
local route = require("@app/screens/shell/route")
local settings_store = require("@app/screens/settings/store")
local boundary = require("@app/screens/shell/boundary")
local Comments = require("@app/screens/chat/thread_comments")
local chat_store = require("@app/screens/chat/store")
local ds = require("@ds")
local locale = require("@ds/locale")

local M = {}

export type FilterKind = "all" | "unread" | "mention" | "share_invited" | "review_request" | "pending_decision"

type PendingJumpRead = {
	seq: number,
	notif_id: string,
	chat_id: string,
	org_id: string,
	user_id: string,
}

local PAGE_SIZE = 50

local modal_used = ui.shared("shell.inbox_modal_used", false)
local open = ui.state("shell_inbox_open", false)
local filter = ui.state("shell_inbox_filter", "all" :: FilterKind)
local items = ui.state("shell_inbox_items", {} :: { multiplayer.OrgNotification })
local has_more = ui.state("shell_inbox_has_more", false)
local next_cursor = ui.state("shell_inbox_next_cursor", nil :: multiplayer.NotificationCursor?)
local loading = ui.state("shell_inbox_loading", false)
local loading_more = ui.state("shell_inbox_loading_more", false)
local busy = ui.state("shell_inbox_busy", false)
local error_msg = ui.state("shell_inbox_error", nil :: string?)
local pending_jump_read = ui.state("shell_inbox_pending_jump_read", nil :: PendingJumpRead?)

local request_seq = 0
local jump_read_seq = 0
local live_gen = 0
local last_applied_sync_seq = -1
local reconcile_scheduled = false
local last_scope_key = ""
local last_inbox_state = "idle"

M.is_open = open

local function current_org_peek(): string?
	local a: any = auth.account:peek()
	return if type(a) == "table" then a.organization_id else nil
end

local function current_org_get(): string?
	local a: any = auth.account:get()
	return if type(a) == "table" then a.organization_id else nil
end

local function current_uid_peek(): string?
	local u: any = auth.user:peek()
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function current_uid_get(): string?
	local u: any = auth.user:get()
	return if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
end

local function scope_key_peek(): string
	return `{tostring(auth.signed_in:peek())}:{current_org_peek() or ""}:{current_uid_peek() or ""}`
end

local function is_read(n: multiplayer.OrgNotification): boolean
	return n.read_at ~= nil and n.read_at ~= "" and n.read_at ~= false
end

local function payload_str(n: multiplayer.OrgNotification, keys: { string }): string?
	local p = n.payload
	if type(p) ~= "table" then
		return nil
	end
	for _, k in keys do
		local v = p[k]
		if type(v) == "string" and v ~= "" then
			return v
		end
	end
	return nil
end

local function filter_query(f: FilterKind): (boolean, string?)
	if f == "unread" then
		return true, nil
	elseif f == "all" then
		return false, nil
	end
	return false, f
end

local function clear_loaded()
	request_seq += 1
	live_gen += 1
	last_applied_sync_seq = -1
	reconcile_scheduled = false
	pending_jump_read:set(nil)
	items:set({})
	has_more:set(false)
	next_cursor:set(nil)
	loading:set(false)
	loading_more:set(false)
	busy:set(false)
	error_msg:set(nil)
end

local function notif_ts_ms(n: multiplayer.OrgNotification): number
	if type(n.created_at) == "number" then
		return if n.created_at > 1e12 then math.floor(n.created_at) else math.floor(n.created_at * 1000)
	end
	local secs = multiplayer.parse_timestamp(n.created_at)
	return if secs then secs * 1000 else 0
end

local function role_allows_notification(n: multiplayer.OrgNotification, share: multiplayer.ShareSummary?): boolean
	if not share then
		return false
	end
	if n.kind == "review_request" then
		return share.role == "owner" or share.role == "driver"
	end
	if n.kind == "pending_decision" then
		if share.role == "viewer" then
			return false
		end
		local dec_kind = payload_str(n, { "decisionKind", "decision_kind" })
		if dec_kind == "control_request" and share.role ~= "owner" then
			return false
		end
		if dec_kind == "approval" and share.host_kind == "local" and share.role ~= "owner" then
			return false
		end
		return true
	end
	return true
end

local function shares_map_from_feed(active_org: string?, shares_feed: any): (boolean, { [string]: multiplayer.ShareSummary })
	local by_chat: { [string]: multiplayer.ShareSummary } = {}
	if not active_org or type(shares_feed) ~= "table" then
		return false, by_chat
	end
	local ready = shares_feed.state == "ready"
		and (shares_feed.org_id == nil or shares_feed.org_id == active_org)
	if ready and type(shares_feed.shares) == "table" then
		for _, s in shares_feed.shares do
			if type(s) == "table" and type(s.chat_id) == "string" and s.chat_id ~= "" then
				by_chat[s.chat_id] = s
			end
		end
	end
	return ready, by_chat
end

local function reconcile_rows_with_feed(
	cur_rows: { multiplayer.OrgNotification },
	feed: multiplayer.InboxFeed,
	apply_sync: multiplayer.InboxLastSync?,
	shares_ready: boolean,
	shares_by_chat: { [string]: multiplayer.ShareSummary },
	unread_only: boolean
): ({ multiplayer.OrgNotification }, boolean, boolean)
	local cleared_ids: { [string]: boolean } = {}
	local cleared_chat_id: string? = nil
	local read_ids: { [string]: boolean } = {}
	local sync_read_all = false
	local sync_chat_id: string? = nil
	local sync_kind: string? = nil
	local sync_up_to: number? = nil
	local sync_read_at: any = nil
	if type(apply_sync) == "table" then
		if type(apply_sync.cleared_ids) == "table" then
			for _, id in apply_sync.cleared_ids do
				cleared_ids[id] = true
			end
		end
		if type(apply_sync.cleared_chat_id) == "string" and apply_sync.cleared_chat_id ~= "" then
			cleared_chat_id = apply_sync.cleared_chat_id
		end
		if type(apply_sync.read_ids) == "table" then
			for _, id in apply_sync.read_ids do
				read_ids[id] = true
			end
		end
		sync_read_all = apply_sync.read_all == true
		if type(apply_sync.chat_id) == "string" and apply_sync.chat_id ~= "" then
			sync_chat_id = apply_sync.chat_id
		end
		if type(apply_sync.kind) == "string" and apply_sync.kind ~= "" then
			sync_kind = apply_sync.kind
		end
		if type(apply_sync.up_to_created_at) == "number" then
			sync_up_to = apply_sync.up_to_created_at
		end
		sync_read_at = apply_sync.read_at or (os.time() * 1000)
	end
	local has_bulk_read = sync_read_all or sync_chat_id ~= nil or sync_kind ~= nil or sync_up_to ~= nil

	local by_id: { [string]: multiplayer.OrgNotification } = {}
	local unread_in_feed: { [string]: boolean } = {}
	local feed_unread_len = 0
	for _, n in feed.notifications or {} do
		by_id[n.id] = n
		if not is_read(n) then
			unread_in_feed[n.id] = true
			feed_unread_len += 1
		end
	end
	-- OrgRoom hello carries up to 100 unread notifications alongside authoritative unread_count.
	-- Whenever unread_count <= feed_unread_len, every currently unread notification on the server
	-- is present in unread_in_feed. Already-read rows are NEVER dropped merely for being absent
	-- from an unread-only snapshot.
	local unread_snapshot_complete = feed.state == "ready" and (feed.unread_count or 0) <= feed_unread_len

	local changed = false
	local needs_reconcile = false
	local updated: { multiplayer.OrgNotification } = {}
	for _, row in cur_rows do
		if cleared_chat_id and row.chat_id == cleared_chat_id then
			changed = true
		elseif cleared_ids[row.id] then
			changed = true
		elseif shares_ready and row.chat_id and row.chat_id ~= "" and not role_allows_notification(row, shares_by_chat[row.chat_id]) then
			changed = true
		else
			local bulk_read_match = has_bulk_read
				and (sync_chat_id == nil or row.chat_id == sync_chat_id)
				and (sync_kind == nil or row.kind == sync_kind)
				and (sync_up_to == nil or notif_ts_ms(row) <= sync_up_to)
			if not is_read(row) and (read_ids[row.id] or bulk_read_match) then
				changed = true
				if not unread_only then
					local copy = table.clone(row)
					copy.read_at = sync_read_at
					table.insert(updated, copy)
				end
			else
				local live = by_id[row.id]
				if live ~= nil then
					if is_read(live) ~= is_read(row) then
						changed = true
						local copy = table.clone(row)
						copy.read_at = live.read_at
						if not unread_only or not is_read(copy) then
							table.insert(updated, copy)
						end
					else
						table.insert(updated, row)
					end
				elseif not is_read(row) and unread_snapshot_complete and not unread_in_feed[row.id] then
					if row.kind == "pending_decision" then
						-- Server deletes cleared/resolved pending decisions immediately.
						changed = true
					else
						-- An unread row disappeared from the complete unread set (remote read or server clear).
						-- Drop immediately from Unread view; in All/kind views trigger a server reconcile
						-- without blindly deleting historical read records.
						needs_reconcile = true
						if unread_only then
							changed = true
						else
							table.insert(updated, row)
						end
					end
				else
					table.insert(updated, row)
				end
			end
		end
	end
	return updated, changed, needs_reconcile
end

local function format_error(err: any): string
	local s = if type(err) == "table" and type(err.message) == "string"
		then err.message
		elseif type(err) == "string" then err
		else tostring(err or "")
	if s == "offline" then
		return locale.s("multiplayer.error.offline")
	elseif s == "forbidden" then
		return locale.s("multiplayer.error.forbidden")
	elseif s == "stale" then
		return locale.s("multiplayer.error.stale")
	end
	return locale.s("multiplayer.inbox.failed_body")
end

local function load_page(append: boolean, reconcile_limit: number?)
	if not auth.signed_in:peek() or not current_org_peek() then
		clear_loaded()
		return
	end
	local cur_cursor = if append then next_cursor:peek() else nil
	if append and not cur_cursor then
		return
	end
	request_seq += 1
	local seq = request_seq
	local req_scope = scope_key_peek()
	local req_live_gen = live_gen
	local active_filter = filter:peek()
	local unread_only, kind = filter_query(active_filter)
	if append then
		loading_more:set(true)
	else
		loading:set(true)
		error_msg:set(nil)
	end
	local limit = if not append and reconcile_limit then math.clamp(reconcile_limit, PAGE_SIZE, 100) else PAGE_SIZE
	local opts: {
		limit: number?,
		before_created_at: number?,
		before_id: string?,
		unread_only: boolean?,
		kind: string?,
	} = {
		limit = limit,
		unread_only = unread_only,
		kind = kind,
	}
	if cur_cursor then
		opts.before_created_at = cur_cursor.before_created_at
		opts.before_id = cur_cursor.before_id
	end
	multiplayer
		.list_notifications(opts)
		:after(function(res: any)
			if seq ~= request_seq or scope_key_peek() ~= req_scope or filter:peek() ~= active_filter then
				return
			end
			loading:set(false)
			loading_more:set(false)
			if type(res) ~= "table" then
				error_msg:set(locale.s("multiplayer.inbox.failed_body"))
				return
			end
			local page_list: { multiplayer.OrgNotification } = if type(res.notifications) == "table" then res.notifications else {}
			local merged: { multiplayer.OrgNotification }
			if append then
				merged = table.clone(items:peek())
				local seen: { [string]: boolean } = {}
				for _, existing in merged do
					seen[existing.id] = true
				end
				for _, entry in page_list do
					if not seen[entry.id] then
						seen[entry.id] = true
						table.insert(merged, entry)
					end
				end
			else
				merged = table.clone(page_list)
			end
			local ws_raced = live_gen ~= req_live_gen
			local live_feed = multiplayer.inbox_now:peek()
			local shares_ready, shares_by_chat = shares_map_from_feed(current_org_peek(), multiplayer.shares_now:peek())
			local reconciled, _, needs_reconcile = reconcile_rows_with_feed(
				merged,
				live_feed,
				if ws_raced then live_feed.last_sync else nil,
				shares_ready,
				shares_by_chat,
				unread_only
			)
			items:set(reconciled)
			has_more:set(res.has_more == true)
			next_cursor:set(if type(res.next_cursor) == "table" then res.next_cursor else nil)
			error_msg:set(nil)
			-- If a newer WS sync arrived while this HTTP page was in flight, schedule one fresh
			-- reconciliation so older HTTP data can never resurrect cleared/read items.
			if (ws_raced or needs_reconcile) and open:peek() and not reconcile_scheduled then
				reconcile_scheduled = true
				local keep_count = math.max(PAGE_SIZE, #reconciled)
				ui.after(0, function()
					reconcile_scheduled = false
					if open:peek() and scope_key_peek() == req_scope and filter:peek() == active_filter then
						load_page(false, keep_count)
					end
				end)
			end
		end, function(err: any)
			if seq ~= request_seq or scope_key_peek() ~= req_scope or filter:peek() ~= active_filter then
				return
			end
			loading:set(false)
			loading_more:set(false)
			error_msg:set(format_error(err))
		end)
end

function M.refresh()
	load_page(false)
end

function M.open()
	if streamer.active:peek() then
		return
	end
	if not auth.signed_in:peek() or not current_org_peek() then
		return
	end
	modal_used:set(true)
	if #settings_store.members:peek() == 0 then
		settings_store.load_members()
	end
	open:set(true)
	load_page(false)
end

function M.close()
	open:set(false)
end

function M.toggle()
	if open:peek() then
		M.close()
	else
		M.open()
	end
end

function M.set_filter(next_filter: FilterKind)
	if filter:peek() == next_filter then
		return
	end
	filter:set(next_filter)
	next_cursor:set(nil)
	has_more:set(false)
	items:set({})
	if open:peek() then
		load_page(false)
	end
end

-- Reset immediately on sign-out, org switch, or user switch so stale data never flashes.
ui.effect(function()
	local signed = auth.signed_in:get()
	local org = current_org_get()
	local uid = current_uid_get()
	local key = `{tostring(signed)}:{org or ""}:{uid or ""}`
	if last_scope_key ~= "" and key ~= last_scope_key then
		clear_loaded()
		filter:set("all")
		if not signed or not org then
			open:set(false)
		elseif open:peek() then
			load_page(false)
		end
	end
	last_scope_key = key
end)

-- Converge live feed updates, role/share changes, and reconnect transitions while the inbox is open.
ui.effect(function()
	local feed = multiplayer.inbox_now:get()
	local st = multiplayer.inbox_state:get()
	local shares_feed = multiplayer.shares_now:get()
	live_gen += 1
	local prev = last_inbox_state
	last_inbox_state = st
	if not open:peek() then
		return
	end
	if st == "ready" and (prev == "disconnected" or prev == "loading" or prev == "failed" or prev == "idle") then
		load_page(false, math.max(PAGE_SIZE, #items:peek()))
		return
	end
	if st == "ready" then
		local cur = items:peek()
		local f = filter:peek()
		local unread_only, want_kind = filter_query(f)
		local sync_seq = if type(feed.sync_seq) == "number" then feed.sync_seq else -1
		local apply_sync = if sync_seq ~= last_applied_sync_seq then feed.last_sync else nil
		last_applied_sync_seq = sync_seq
		local shares_ready, shares_by_chat = shares_map_from_feed(current_org_peek(), shares_feed)
		local updated, changed, needs_reconcile =
			reconcile_rows_with_feed(cur, feed, apply_sync, shares_ready, shares_by_chat, unread_only)
		local existing_ids: { [string]: boolean } = {}
		for _, row in updated do
			existing_ids[row.id] = true
		end
		-- Merge only newly arrived live notifications (newer than the current top item, or when empty)
		-- so pagination never pulls older unpaginated history onto page 1 prematurely.
		if not loading:peek() then
			local top_ts: number? = nil
			local top_id: string? = nil
			if #cur > 0 then
				top_ts = notif_ts_ms(cur[1])
				top_id = cur[1].id
			end
			for _, live in feed.notifications or {} do
				if not existing_ids[live.id] then
					local live_ts = notif_ts_ms(live)
					local is_newer = if top_ts == nil
						then not has_more:peek()
						else (live_ts > top_ts or (live_ts == top_ts and top_id ~= nil and live.id > top_id))
					local allowed_role = not shares_ready
						or not live.chat_id
						or live.chat_id == ""
						or role_allows_notification(live, shares_by_chat[live.chat_id])
					local matches_filter = (not unread_only or not is_read(live))
						and (want_kind == nil or live.kind == want_kind)
						and allowed_role
					if is_newer and matches_filter then
						changed = true
						existing_ids[live.id] = true
						table.insert(updated, 1, table.clone(live))
					end
				end
			end
		end
		if changed then
			table.sort(updated, function(a, b)
				local ta = notif_ts_ms(a)
				local tb = notif_ts_ms(b)
				if ta ~= tb then
					return ta > tb
				end
				return a.id > b.id
			end)
			items:set(updated)
		end
		if needs_reconcile and not loading:peek() and not reconcile_scheduled then
			reconcile_scheduled = true
			local req_scope = scope_key_peek()
			local keep_count = math.max(PAGE_SIZE, #updated)
			ui.after(0, function()
				reconcile_scheduled = false
				if open:peek() and scope_key_peek() == req_scope and filter:peek() == f then
					load_page(false, keep_count)
				end
			end)
		end
	end
end)

local function kind_badge(n: multiplayer.OrgNotification): (string, any)
	if n.kind == "share_invited" then
		return locale.s("multiplayer.inbox.kind_invite"), "accent"
	elseif n.kind == "review_request" then
		return locale.s("multiplayer.inbox.kind_review"), "accent"
	elseif n.kind == "pending_decision" then
		local dec_kind = payload_str(n, { "decisionKind", "decision_kind" })
		if dec_kind == "control_request" then
			return locale.s("multiplayer.inbox.kind_control_request"), "warning"
		end
		if dec_kind == "approval" then
			return locale.s("multiplayer.inbox.kind_approval"), "warning"
		end
		return locale.s("multiplayer.inbox.kind_decision"), "warning"
	end
	return locale.s("multiplayer.inbox.kind_mention"), "neutral"
end

local function chat_title_for(n: multiplayer.OrgNotification): string
	local from_payload = payload_str(n, { "title" })
	if from_payload then
		return from_payload
	end
	if n.chat_id and n.chat_id ~= "" then
		local share = multiplayer.share_for(n.chat_id)
		if share and share.title and share.title ~= "" then
			return share.title
		end
	end
	return locale.s("multiplayer.shared.untitled")
end

local function headline_for(n: multiplayer.OrgNotification, actor_name: string): string
	local title = chat_title_for(n)
	if n.kind == "share_invited" then
		return locale.s("multiplayer.inbox.summary_invite", { actor = actor_name, title = title })
	elseif n.kind == "review_request" then
		local prop_id = payload_str(n, { "proposalId", "proposal_id" })
		if prop_id then
			local prop_title = payload_str(n, { "proposalTitle", "proposal_title", "anchorLabel" }) or title
			return locale.s("multiplayer.inbox.summary_proposal", { actor = actor_name, title = prop_title })
		end
		return locale.s("multiplayer.inbox.summary_review", { actor = actor_name })
	elseif n.kind == "pending_decision" then
		local dec_kind = payload_str(n, { "decisionKind", "decision_kind" })
		if dec_kind == "control_request" then
			return locale.s("multiplayer.inbox.summary_control_request", { actor = actor_name, title = title })
		end
		if dec_kind == "approval" then
			return locale.s("multiplayer.inbox.summary_approval", { title = title })
		end
		return locale.s("multiplayer.inbox.summary_decision", { title = title })
	end
	return locale.s("multiplayer.inbox.summary_mention", { actor = actor_name })
end

local function detail_for(n: multiplayer.OrgNotification): string?
	local preview = payload_str(n, { "bodyPreview", "body", "anchorLabel", "toolName" })
	if preview then
		return preview
	end
	if n.kind == "pending_decision" then
		local dec_kind = payload_str(n, { "decisionKind", "decision_kind" })
		if dec_kind == "control_request" then
			local scope = payload_str(n, { "scope" })
			local reason = payload_str(n, { "reason" })
			local scope_text = if scope == "one_turn"
				then locale.s("multiplayer.control.scope_one_turn")
				elseif scope == "fifteen_minutes" then locale.s("multiplayer.control.scope_fifteen_minutes")
				elseif scope == "session" then locale.s("multiplayer.control.scope_session")
				else nil
			if scope_text and reason then
				return `{scope_text} · {reason}`
			end
			return reason or scope_text
		end
	end
	if n.kind == "share_invited" then
		local role = payload_str(n, { "role" })
		if role then
			return locale.s(`multiplayer.role.{role}`)
		end
	end
	return nil
end

local function mark_one_read(id: string, silent: boolean?)
	if not silent and busy:peek() then
		return
	end
	local req_scope = scope_key_peek()
	if not silent then
		busy:set(true)
	end
	multiplayer
		.mark_notification_read(id)
		:after(function(res: any)
			if scope_key_peek() ~= req_scope then
				return
			end
			if not silent then
				busy:set(false)
			end
			local stamp = if type(res) == "table" and res.read_at ~= nil then res.read_at else os.time() * 1000
			local f = filter:peek()
			local next_items: { multiplayer.OrgNotification } = {}
			for _, row in items:peek() do
				if row.id == id then
					if f ~= "unread" then
						local copy = table.clone(row)
						copy.read_at = stamp
						table.insert(next_items, copy)
					end
				else
					table.insert(next_items, row)
				end
			end
			items:set(next_items)
		end, function(err: any)
			if scope_key_peek() ~= req_scope then
				return
			end
			if not silent then
				busy:set(false)
				error_msg:set(format_error(err))
			end
		end)
end

local function mark_all_read()
	if busy:peek() then
		return
	end
	local req_scope = scope_key_peek()
	local f = filter:peek()
	local _, kind = filter_query(f)
	busy:set(true)
	multiplayer
		.mark_all_notifications_read({ kind = kind })
		:after(function(res: any)
			if scope_key_peek() ~= req_scope then
				return
			end
			busy:set(false)
			local stamp = if type(res) == "table" and res.read_at ~= nil then res.read_at else os.time() * 1000
			if f == "unread" then
				items:set({})
				has_more:set(false)
				next_cursor:set(nil)
			else
				local next_items: { multiplayer.OrgNotification } = {}
				for _, row in items:peek() do
					local copy = table.clone(row)
					if not is_read(copy) and (kind == nil or copy.kind == kind) then
						copy.read_at = stamp
					end
					table.insert(next_items, copy)
				end
				items:set(next_items)
			end
		end, function(err: any)
			if scope_key_peek() ~= req_scope then
				return
			end
			busy:set(false)
			error_msg:set(format_error(err))
		end)
end

local function jump_to_item(n: multiplayer.OrgNotification)
	local active_org = current_org_peek()
	if not auth.signed_in:peek() or not active_org then
		return
	end
	local norg = payload_str(n, { "orgId", "org_id" })
	if norg and norg ~= active_org then
		return
	end
	local cid = n.chat_id
	if not cid or cid == "" then
		return
	end
	local shares_feed = multiplayer.shares_now:peek()
	if shares_feed and shares_feed.state == "ready" and (not shares_feed.org_id or shares_feed.org_id == active_org) then
		if multiplayer.peek_share_for(cid) == nil then
			error_msg:set(locale.s("multiplayer.inbox.access_lost"))
			return
		end
	end
	local comment_id = payload_str(n, { "commentId", "comment_id" })
	local proposal_id = payload_str(n, { "proposalId", "proposal_id" })
	local message_id = payload_str(n, { "replyToMessageId", "reply_to_message_id", "messageId", "message_id" })
	open:set(false)
	if proposal_id or comment_id or message_id then
		route.request_link_target({
			chat_id = cid,
			comment_id = if not proposal_id then comment_id else nil,
			proposal_id = proposal_id,
			message_id = message_id,
			org_id = active_org,
		})
	else
		route.clear_link_target()
	end
	route.open_session(cid)
	if proposal_id then
		local target_cid = cid
		local target_org = active_org
		local target_pid = proposal_id
		ui.after(0, function()
			if current_org_peek() ~= target_org then
				return
			end
			local cur_route = route.current:peek()
			if cur_route.name ~= "session" or cur_route.session ~= target_cid then
				return
			end
			local proposals_mod: any = boundary.load("@app/screens/chat/proposals")
			if proposals_mod and proposals_mod.open_proposals_tab then
				proposals_mod.open_proposals_tab(target_cid, target_pid)
			else
				local panel: any = boundary.load("@app/screens/panel")
				if panel and panel.show_notes then
					panel.show_notes()
				end
			end
		end)
	elseif comment_id then
		local target_cid = cid
		local target_org = active_org
		ui.after(0, function()
			if current_org_peek() ~= target_org then
				return
			end
			local cur_route = route.current:peek()
			if cur_route.name ~= "session" or cur_route.session ~= target_cid then
				return
			end
			local sess = chat_store.session:peek()
			if not Comments.viewer(target_cid, sess) then
				local panel: any = boundary.load("@app/screens/panel")
				if panel and panel.show_notes then
					panel.show_notes()
				end
			end
		end)
	end
	-- Defer durable read ack until the destination thread actually loads as ready under the same
	-- signed-in org, user, and accessible share. Explicit Mark read bypasses this gate directly.
	local active_uid = current_uid_peek()
	if not is_read(n) and active_uid ~= nil then
		jump_read_seq += 1
		pending_jump_read:set({
			seq = jump_read_seq,
			notif_id = n.id,
			chat_id = cid,
			org_id = active_org,
			user_id = active_uid,
		})
	else
		pending_jump_read:set(nil)
	end
end

-- Confirm or cancel deferred Inbox jump read acknowledgements as route, share, and session settle.
ui.effect(function()
	local pending = pending_jump_read:get()
	local signed = auth.signed_in:get()
	local org = current_org_get()
	local uid = current_uid_get()
	local cur_route = route.current:get()
	local shares_feed = multiplayer.shares_now:get()
	local sess = chat_store.session:get()
	if not pending then
		return
	end
	if not signed or org ~= pending.org_id or uid ~= pending.user_id then
		pending_jump_read:set(nil)
		return
	end
	if cur_route.name ~= "session" or cur_route.session ~= pending.chat_id then
		pending_jump_read:set(nil)
		return
	end
	if shares_feed.state == "failed" or shares_feed.state == "idle" then
		pending_jump_read:set(nil)
		return
	end
	local shares_ready = shares_feed.state == "ready"
		and (shares_feed.org_id == nil or shares_feed.org_id == pending.org_id)
	if shares_ready and multiplayer.peek_share_for(pending.chat_id) == nil then
		pending_jump_read:set(nil)
		return
	end
	if sess and sess.id == pending.chat_id then
		local st = sess.state
		if st == "missing" or st == "offline" or st == "failed" or st == "revoked" or st == "forbidden" then
			pending_jump_read:set(nil)
			return
		end
		if st == "ready" and (sess :: any).partial ~= true and shares_ready and multiplayer.peek_share_for(pending.chat_id) ~= nil then
			pending_jump_read:set(nil)
			mark_one_read(pending.notif_id, true)
		end
	end
end)

function M.Modal(): Node
	local visible_items = ui.computed(function(): { multiplayer.OrgNotification }
		if not auth.signed_in:get() then
			return {}
		end
		local active_org = current_org_get()
		local uid = current_uid_get()
		if not active_org then
			return {}
		end
		local shares_ready = multiplayer.state:get() == "ready"
			and (multiplayer.org_id:get() == nil or multiplayer.org_id:get() == active_org)
		local share_by_chat: { [string]: multiplayer.ShareSummary } = {}
		if shares_ready then
			for _, s in multiplayer.shares:get() do
				share_by_chat[s.chat_id] = s
			end
		end
		local out: { multiplayer.OrgNotification } = {}
		for _, n in items:get() do
			local ok = true
			if uid and n.recipient_user_id ~= "" and n.recipient_user_id ~= uid then
				ok = false
			end
			local norg = payload_str(n, { "orgId", "org_id" })
			if ok and norg and norg ~= active_org then
				ok = false
			end
			if ok and shares_ready and n.chat_id and n.chat_id ~= "" then
				if not role_allows_notification(n, share_by_chat[n.chat_id]) then
					ok = false
				end
			end
			if ok then
				table.insert(out, n)
			end
		end
		return out
	end)

	local function row_node(n: multiplayer.OrgNotification): Node
		local members = settings_store.members:get()
		local me: any = auth.user:get()
		local actor = multiplayer.resolve_member(n.actor_user_id, members, me)
		local unread = not is_read(n)
		local badge_text, badge_tone = kind_badge(n)
		local title_text = headline_for(n, actor.name)
		local detail_text = detail_for(n)
		local thread_title = chat_title_for(n)

		return ui.row {
			id = `inbox-row-{n.id}`,
			w_full = true,
			items = "start",
			gap = "$space.2",
			p = "$space.2",
			rounded = "$radius.md",
			bg = if unread then "$zeron.tone.accent.wash" else "$surface.raised",
			border = 1,
			border_color = if unread then "$zeron.tone.accent.edge" else "$border.subtle",
			ui.button {
				id = `inbox-item-{n.id}`,
				grow = 1,
				min_w = 0,
				cursor = "pointer",
				bg = "#00000000",
				border = 0,
				p = 0,
				hover = {},
				active = {},
				focus = { outline = 0, border = 0 },
				label = title_text,
				on_click = function()
					jump_to_item(n)
				end,
				ui.column {
					w_full = true,
					min_w = 0,
					gap = "$space.1",
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.2",
						min_w = 0,
						if unread
							then ds.Dot { tone = "accent", size = 6 }
							else nil,
						ds.Badge {
							badge_text,
							tone = badge_tone,
							look = "soft",
							size = "sm",
						},
						ds.FadeText {
							title_text,
							literal = true,
							grow = 1,
							min_w = 0,
							text_size = "$font.size.sm",
							weight = if unread then "$font.weight.semibold" else "$font.weight.medium",
							color = "$text.primary",
						},
					},
					if detail_text and detail_text ~= ""
						then ui.text {
							detail_text,
							literal = true,
							wrap = true,
							text_size = "$font.size.xs",
							color = "$text.secondary",
						}
						else nil,
					ui.text {
						thread_title,
						literal = true,
						truncate = true,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				},
			},
			if unread
				then ds.Button {
					id = `inbox-mark-read-{n.id}`,
					size = "xs",
					tone = "ghost",
					disabled = function(): boolean
						return busy:get()
					end,
					on_click = function()
						mark_one_read(n.id)
					end,
					locale.t("multiplayer.inbox.mark_read"),
				}
				else nil,
		}
	end

	local function filter_pill(id: FilterKind, label_key: string): Node
		return ds.Button {
			id = `inbox-filter-{id}`,
			size = "xs",
			tone = function(): any
				return if filter:get() == id then "secondary" else "ghost"
			end,
			on_click = function()
				M.set_filter(id)
			end,
			locale.t(label_key),
		}
	end

	return ds.Dialog {
		open = open,
		title = locale.t("multiplayer.inbox.title"),
		body = locale.t("multiplayer.inbox.subtitle"),
		icon = "inbox",
		size = "lg",
		cancel = locale.t("common.close"),
		ui.column {
			id = "inbox-modal-body",
			w_full = true,
			gap = "$space.3",
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.show(function(): boolean
					return multiplayer.unread_count:get() > 0
				end, ds.Badge {
					id = "inbox-unread-summary",
					function(): string
						return locale.s("multiplayer.inbox.unread_badge_label", { n = multiplayer.unread_count:get() })
					end,
					tone = "accent",
					look = "soft",
					size = "sm",
				}),
				ui.div { grow = 1 },
				ds.Button {
					id = "inbox-mark-all-read-btn",
					size = "xs",
					tone = "secondary",
					disabled = function(): boolean
						return busy:get() or multiplayer.unread_count:get() == 0
					end,
					on_click = mark_all_read,
					locale.t("multiplayer.inbox.mark_all_read"),
				},
			},
			ui.row {
				id = "inbox-filters",
				w_full = true,
				items = "center",
				gap = "$space.1",
				flex_wrap = true,
				filter_pill("all", "multiplayer.inbox.filter_all"),
				filter_pill("unread", "multiplayer.inbox.filter_unread"),
				filter_pill("mention", "multiplayer.inbox.filter_mentions"),
				filter_pill("share_invited", "multiplayer.inbox.filter_invites"),
				filter_pill("review_request", "multiplayer.inbox.filter_reviews"),
				filter_pill("pending_decision", "multiplayer.inbox.filter_decisions"),
			},
			ui.show(function(): boolean
				return multiplayer.inbox_state:get() == "disconnected"
			end, ui.div {
				id = "inbox-state-disconnected",
				w_full = true,
				ds.Callout {
					tone = "warning",
					title = locale.t("multiplayer.inbox.disconnected_title"),
					body = locale.t("multiplayer.inbox.disconnected_body"),
					action = {
						label = locale.t("common.retry"),
						on_click = function()
							multiplayer.retry_inbox()
							M.refresh()
						end,
					},
				},
			}),
			ui.show(function(): boolean
				return error_msg:get() ~= nil or multiplayer.inbox_state:get() == "failed"
			end, ui.div {
				id = "inbox-state-failed",
				w_full = true,
				ds.Callout {
					tone = "danger",
					title = locale.t("multiplayer.inbox.failed_title"),
					body = function(): string
						return error_msg:get() or locale.s("multiplayer.inbox.failed_body")
					end,
					action = {
						label = locale.t("common.retry"),
						on_click = function()
							multiplayer.retry_inbox()
							M.refresh()
						end,
					},
				},
			}),
			ui.show(function(): boolean
				return (loading:get() or multiplayer.inbox_state:get() == "loading") and #visible_items:get() == 0
			end, ui.row {
				id = "inbox-state-loading",
				w_full = true,
				py = "$space.4",
				items = "center",
				justify = "center",
				gap = "$space.2",
				ds.ProgressRing { size = 14, label = locale.t("multiplayer.inbox.loading") },
				ui.text {
					locale.t("multiplayer.inbox.loading"),
					text_size = "$font.size.sm",
					color = "$text.secondary",
				},
			}),
			ui.show(function(): boolean
				local st = multiplayer.inbox_state:get()
				return not loading:get()
					and st ~= "loading"
					and st ~= "disconnected"
					and st ~= "failed"
					and error_msg:get() == nil
					and #visible_items:get() == 0
			end, ui.div {
				id = "inbox-empty",
				w_full = true,
				py = "$space.4",
				ds.EmptyState {
					icon = "inbox",
					title = function(): any
						return if filter:get() == "unread"
							then locale.s("multiplayer.inbox.empty_unread_title")
							else locale.s("multiplayer.inbox.empty_title")
					end,
					body = function(): any
						return if filter:get() == "unread"
							then locale.s("multiplayer.inbox.empty_unread_body")
							else locale.s("multiplayer.inbox.empty_body")
					end,
				},
			}),
			ui.show(function(): boolean
				return #visible_items:get() > 0
			end, ui.column {
				w_full = true,
				gap = "$space.2",
				ui.scroll {
					id = "inbox-list",
					w_full = true,
					max_h = 320,
					ui.column {
						w_full = true,
						gap = "$space.2",
						ui.each(visible_items, row_node, {
							gap = "$space.2",
							key = function(n: multiplayer.OrgNotification): string
								return `{n.id}:{tostring(n.read_at or "")}`
							end,
						}),
					},
				},
				ui.show(has_more, ui.row {
					w_full = true,
					justify = "center",
					pt = "$space.1",
					ds.Button {
						id = "inbox-load-more-btn",
						size = "sm",
						tone = "secondary",
						disabled = function(): boolean
							return loading_more:get()
						end,
						on_click = function()
							load_page(true)
						end,
						locale.t("multiplayer.inbox.load_more"),
					},
				}),
			}),
		},
	}
end

return M
