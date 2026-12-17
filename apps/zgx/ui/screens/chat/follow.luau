--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings_store = require("@app/screens/settings/store")
local boundary = require("@app/screens/shell/boundary")
local ds = require("@ds")
local people = require("@ds/people")
local locale = require("@ds/locale")

local M = {}

export type FollowTarget = {
	org_id: string?,
	chat_id: string,
	user_id: string,
	device_id: string,
	name: string,
	multi_device: boolean,
}

export type TeammateDevice = {
	key: string,
	user_id: string,
	device_id: string,
	name: string,
	role: string?,
	state: multiplayer.PresenceState,
	multi_device: boolean,
	viewport: multiplayer.PresenceViewport?,
	pointer: multiplayer.PresencePointer?,
	avatar_url: string?,
}

export type ResolvedPointer = {
	key: string,
	user_id: string,
	device_id: string,
	name: string,
	x: number,
	y: number,
	rect: multiplayer.PresenceNormalizedRect?,
	label: string?,
	seq: number,
	expires_at: number,
}

local VIEWPORT_COALESCE_MS = 80
local POINTER_COALESCE_MS = 60
local POINTER_TTL_MS = 4500

local following = ui.state("chat_follow_target", nil :: FollowTarget?)
local status_note = ui.state("chat_follow_status_note", nil :: string?)
local pointer_clock = ui.state("chat_follow_pointer_clock", 0)
local preview_follow_target = ui.state("chat_follow_preview_target", nil :: {
	seq: number,
	chat_id: string,
	preview_id: string,
	preview_path: string?,
	revision: string?,
}?)

M.following = following
M.status_note = status_note
M.preview_follow_target = preview_follow_target

local follow_scroll_seq = 0
local preview_follow_seq = 0
local outbound_vp_seq = 0
local outbound_ptr_seq = 0

local last_vp_flush_ms = 0
local pending_vp_chat: string? = nil
local pending_vp: multiplayer.PresenceViewport? = nil
local pending_vp_timer = false
local last_sent_vp_sig: { [string]: string } = {}

local last_ptr_flush_ms = 0
local pending_ptr_chat: string? = nil
local pending_ptr: multiplayer.PresencePointer? = nil
local pending_ptr_timer = false

local next_expiry_at_ms: number? = nil
local expiry_timer_gen = 0
local max_ptr_seq_by_key: { [string]: number } = {}

local epoch_offset_ms = os.time() * 1000 - ui.now()

local function now_ms(): number
	-- Sub-second wall-clock ms anchored to unix epoch for matching server-stamped expires_at.
	local wall = os.time() * 1000
	local derived = math.floor(epoch_offset_ms + ui.now())
	if math.abs(derived - wall) > 1500 then
		epoch_offset_ms = wall - ui.now()
		return wall
	end
	return derived
end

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

local function has_private_pattern(s: string): boolean
	if string.find(s, "://", 1, true) ~= nil then
		return true
	end
	if
		string.find(s, "/Users/", 1, true) ~= nil
		or string.find(s, "/home/", 1, true) ~= nil
		or string.find(s, "/var/", 1, true) ~= nil
		or string.find(s, "/tmp/", 1, true) ~= nil
		or string.find(s, "/etc/", 1, true) ~= nil
		or string.find(s, "/private/", 1, true) ~= nil
		or string.match(s, "[A-Za-z]:\\") ~= nil
		or string.find(s, "\\\\", 1, true) ~= nil
	then
		return true
	end
	return false
end

local function is_safe_id(s: any): boolean
	if type(s) ~= "string" or #s == 0 or #s > 128 then
		return false
	end
	if string.find(s, "..", 1, true) ~= nil or has_private_pattern(s) then
		return false
	end
	return string.match(s, "^[A-Za-z0-9._:@%-]+$") ~= nil
end

local function is_safe_relative_path(path: any): boolean
	if type(path) ~= "string" or path == "" or #path > 260 then
		return false
	end
	if has_private_pattern(path) then
		return false
	end
	local norm = string.gsub(path, "\\", "/")
	if
		string.sub(norm, 1, 1) == "/"
		or string.sub(norm, 1, 1) == "~"
		or string.match(norm, "^[A-Za-z]:") ~= nil
		or string.find(norm, "//", 1, true) ~= nil
	then
		return false
	end
	for seg in string.gmatch(norm, "[^/]+") do
		if seg == "." or seg == ".." then
			return false
		end
	end
	return true
end

local function is_safe_preview_path(path: any): boolean
	if type(path) ~= "string" or path == "" or #path > 256 then
		return false
	end
	if string.sub(path, 1, 1) ~= "/" or string.sub(path, 1, 2) == "//" then
		return false
	end
	if
		string.find(path, "?", 1, true) ~= nil
		or string.find(path, "#", 1, true) ~= nil
		or string.find(path, "\\", 1, true) ~= nil
		or has_private_pattern(path)
	then
		return false
	end
	for seg in string.gmatch(path, "[^/]+") do
		if seg == ".." then
			return false
		end
	end
	return true
end

local function sanitize_short_text(raw: any, max_len: number): string?
	if type(raw) ~= "string" then
		return nil
	end
	local trimmed = (string.gsub(raw, "^%s*(.-)%s*$", "%1"))
	if trimmed == "" or #trimmed > max_len then
		return nil
	end
	if string.match(trimmed, "[%z\1-\31\127]") ~= nil or has_private_pattern(trimmed) then
		return nil
	end
	return trimmed
end

function M.sanitize_viewport(raw: any): multiplayer.PresenceViewport?
	if type(raw) ~= "table" then
		return nil
	end
	local kind = raw.kind
	if kind ~= "message" and kind ~= "diff" and kind ~= "preview" and kind ~= "code" then
		return nil
	end
	local revision = if raw.revision ~= nil then sanitize_short_text(raw.revision, 128) else nil
	if raw.revision ~= nil and not revision then
		return nil
	end
	local line: number? = nil
	if raw.line ~= nil then
		if type(raw.line) ~= "number" or raw.line < 1 or raw.line > 1000000 then
			return nil
		end
		line = math.floor(raw.line)
	end

	if kind == "message" then
		if not is_safe_id(raw.message_id) then
			return nil
		end
		return {
			kind = "message",
			message_id = raw.message_id,
			revision = revision,
		}
	elseif kind == "preview" then
		if not is_safe_id(raw.preview_id) then
			return nil
		end
		local ppath: string? = nil
		if raw.preview_path ~= nil then
			if not is_safe_preview_path(raw.preview_path) then
				return nil
			end
			ppath = raw.preview_path
		end
		return {
			kind = "preview",
			preview_id = raw.preview_id,
			preview_path = ppath,
			revision = revision,
		}
	elseif kind == "code" then
		if not is_safe_relative_path(raw.file_path) then
			return nil
		end
		return {
			kind = "code",
			file_path = raw.file_path,
			line = line,
			revision = revision,
		}
	end

	-- kind == "diff"
	local mid: string? = nil
	if raw.message_id ~= nil then
		if not is_safe_id(raw.message_id) then
			return nil
		end
		mid = raw.message_id
	end
	local aid: string? = nil
	if raw.artifact_id ~= nil then
		if not is_safe_id(raw.artifact_id) then
			return nil
		end
		aid = raw.artifact_id
	end
	local fp: string? = nil
	if raw.file_path ~= nil then
		if not is_safe_relative_path(raw.file_path) then
			return nil
		end
		fp = raw.file_path
	end
	local hh = if raw.hunk_header ~= nil then sanitize_short_text(raw.hunk_header, 128) else nil
	if raw.hunk_header ~= nil and not hh then
		return nil
	end
	if not mid and not aid and not fp then
		return nil
	end
	return {
		kind = "diff",
		message_id = mid,
		artifact_id = aid,
		file_path = fp,
		hunk_header = hh,
		line = line,
		revision = revision,
	}
end

function M.sanitize_pointer(raw: any): multiplayer.PresencePointer?
	if type(raw) ~= "table" then
		return nil
	end
	local kind = raw.kind
	if kind ~= "preview" and kind ~= "diff" then
		return nil
	end
	if not is_safe_id(raw.target_id) then
		return nil
	end
	if type(raw.x) ~= "number" or type(raw.y) ~= "number" or raw.x ~= raw.x or raw.y ~= raw.y then
		return nil
	end
	local x = math.clamp(raw.x, 0, 1)
	local y = math.clamp(raw.y, 0, 1)
	local subtarget: string? = nil
	if raw.subtarget ~= nil then
		if kind == "preview" then
			if not is_safe_preview_path(raw.subtarget) then
				return nil
			end
			subtarget = raw.subtarget
		else
			if not is_safe_relative_path(raw.subtarget) then
				return nil
			end
			subtarget = raw.subtarget
		end
	end
	local revision = if raw.revision ~= nil then sanitize_short_text(raw.revision, 128) else nil
	if raw.revision ~= nil and not revision then
		return nil
	end
	local label = if raw.label ~= nil then sanitize_short_text(raw.label, 48) else nil
	local rect: multiplayer.PresenceNormalizedRect? = nil
	if type(raw.rect) == "table" then
		local rx, ry, rw, rh = raw.rect.x, raw.rect.y, raw.rect.w, raw.rect.h
		if
			type(rx) == "number"
			and type(ry) == "number"
			and type(rw) == "number"
			and type(rh) == "number"
			and rw > 0
			and rh > 0
		then
			local cx = math.clamp(rx, 0, 1)
			local cy = math.clamp(ry, 0, 1)
			rect = {
				x = cx,
				y = cy,
				w = math.clamp(rw, 0.001, math.max(0.001, 1 - cx)),
				h = math.clamp(rh, 0.001, math.max(0.001, 1 - cy)),
			}
		end
	end
	return {
		kind = kind,
		target_id = raw.target_id,
		subtarget = subtarget,
		revision = revision,
		x = x,
		y = y,
		rect = rect,
		label = label,
	}
end

local function viewport_sig(vp: multiplayer.PresenceViewport): string
	return `{vp.kind}|{vp.message_id or ""}|{vp.artifact_id or ""}|{vp.file_path or ""}|{vp.preview_id or ""}|{vp.preview_path or ""}|{vp.hunk_header or ""}|{tostring(vp.line or "")}|{vp.revision or ""}`
end

local function flush_viewport()
	pending_vp_timer = false
	local cid = pending_vp_chat
	local vp = pending_vp
	pending_vp_chat = nil
	pending_vp = nil
	if not cid or not vp then
		return
	end
	if not auth.signed_in:peek() or multiplayer.peek_share_for(cid) == nil then
		return
	end
	-- Never echo viewport updates back while actively following a teammate in this thread!
	local cur_f = following:peek()
	if cur_f and cur_f.chat_id == cid then
		return
	end
	local sig = viewport_sig(vp)
	if last_sent_vp_sig[cid] == sig then
		return
	end
	last_sent_vp_sig[cid] = sig
	last_vp_flush_ms = ui.now()
	outbound_vp_seq += 1
	local payload = table.clone(vp)
	payload.seq = outbound_vp_seq
	payload.updated_at = now_ms()
	pcall(multiplayer.set_presence, cid, "viewing", { viewport = payload })
end

function M.publish_viewport(chat_id: string?, raw_viewport: any)
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return
	end
	if multiplayer.peek_share_for(chat_id) == nil then
		return
	end
	-- Anti-feedback-loop guard: never publish local viewport while following someone in this thread.
	local cur_f = following:peek()
	if cur_f and cur_f.chat_id == chat_id then
		return
	end
	local clean = M.sanitize_viewport(raw_viewport)
	if not clean then
		return
	end
	if last_sent_vp_sig[chat_id] == viewport_sig(clean) and pending_vp == nil then
		return
	end
	pending_vp_chat = chat_id
	pending_vp = clean
	local elapsed = ui.now() - last_vp_flush_ms
	if elapsed >= VIEWPORT_COALESCE_MS then
		flush_viewport()
	elseif not pending_vp_timer then
		pending_vp_timer = true
		ui.after(math.max(16, math.floor(VIEWPORT_COALESCE_MS - elapsed)), flush_viewport)
	end
end

local function flush_pointer()
	pending_ptr_timer = false
	local cid = pending_ptr_chat
	local ptr = pending_ptr
	pending_ptr_chat = nil
	pending_ptr = nil
	if not cid or not ptr then
		return
	end
	if not auth.signed_in:peek() or multiplayer.peek_share_for(cid) == nil then
		return
	end
	last_ptr_flush_ms = ui.now()
	outbound_ptr_seq += 1
	local payload = table.clone(ptr)
	payload.seq = outbound_ptr_seq
	payload.ttl_ms = POINTER_TTL_MS
	payload.expires_at = now_ms() + POINTER_TTL_MS
	pcall(multiplayer.set_presence, cid, "viewing", { pointer = payload })
end

function M.publish_pointer(chat_id: string?, raw_pointer: any)
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return
	end
	if multiplayer.peek_share_for(chat_id) == nil then
		return
	end
	local clean = M.sanitize_pointer(raw_pointer)
	if not clean then
		return
	end
	pending_ptr_chat = chat_id
	pending_ptr = clean
	local elapsed = ui.now() - last_ptr_flush_ms
	if elapsed >= POINTER_COALESCE_MS then
		flush_pointer()
	elseif not pending_ptr_timer then
		pending_ptr_timer = true
		ui.after(math.max(16, math.floor(POINTER_COALESCE_MS - elapsed)), flush_pointer)
	end
end

function M.clear_pointer(chat_id: string?)
	pending_ptr_chat = nil
	pending_ptr = nil
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return
	end
	if multiplayer.peek_share_for(chat_id) == nil then
		return
	end
	pcall(multiplayer.set_presence, chat_id, "viewing", { pointer = false })
end

function M.teammates(chat_id: string?): { TeammateDevice }
	if not chat_id or chat_id == "" or not auth.signed_in:get() then
		return {}
	end
	local raw = multiplayer.presence_for(chat_id)
	local me = auth.user:get()
	local my_id = my_uid_get()
	local members = settings_store.members:get()

	local device_counts: { [string]: number } = {}
	for _, m in raw do
		if m.state ~= "left" and (not my_id or m.user_id ~= my_id) then
			device_counts[m.user_id] = (device_counts[m.user_id] or 0) + 1
		end
	end

	local out: { TeammateDevice } = {}
	local seen: { [string]: boolean } = {}
	for _, m in raw do
		if m.state ~= "left" and (not my_id or m.user_id ~= my_id) then
			local dev = m.device_id or ""
			local key = `{m.user_id}:{dev}`
			if not seen[key] then
				seen[key] = true
				local resolved = multiplayer.resolve_member(m.user_id, members, me)
				table.insert(out, {
					key = key,
					user_id = m.user_id,
					device_id = dev,
					name = resolved.name,
					role = m.role,
					state = m.state,
					multi_device = (device_counts[m.user_id] or 0) > 1,
					viewport = m.viewport,
					pointer = m.pointer,
					avatar_url = resolved.avatar_url,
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

function M.is_following_target(chat_id: string?, user_id: string, device_id: string?): boolean
	local cur = following:get()
	if not cur or cur.chat_id ~= chat_id then
		return false
	end
	return cur.user_id == user_id and cur.device_id == (device_id or "")
end

function M.follow(chat_id: string?, teammate: TeammateDevice)
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return
	end
	local my_id = my_uid_peek()
	if my_id and teammate.user_id == my_id then
		return
	end
	if multiplayer.peek_share_for(chat_id) == nil then
		return
	end
	-- Cancel any queued local viewport echo when entering follow mode.
	if pending_vp_chat == chat_id then
		pending_vp_chat = nil
		pending_vp = nil
	end
	status_note:set(nil)
	following:set({
		org_id = auth_org_peek(),
		chat_id = chat_id,
		user_id = teammate.user_id,
		device_id = teammate.device_id,
		name = teammate.name,
		multi_device = teammate.multi_device,
	})
end

function M.stop(_reason: string?)
	if following:peek() ~= nil then
		following:set(nil)
	end
	if status_note:peek() ~= nil then
		status_note:set(nil)
	end
end

function M.on_local_scroll(chat_id: string?)
	local cur = following:peek()
	if cur and (chat_id == nil or cur.chat_id == chat_id) then
		M.stop("scroll")
	end
end

function M.on_escape(): boolean
	if following:peek() ~= nil then
		M.stop("escape")
		return true
	end
	return false
end

local function schedule_pointer_expiry(earliest_ms: number)
	local now = now_ms()
	if earliest_ms <= now then
		return
	end
	if next_expiry_at_ms ~= nil and next_expiry_at_ms <= earliest_ms then
		return
	end
	next_expiry_at_ms = earliest_ms
	expiry_timer_gen += 1
	local gen = expiry_timer_gen
	local delay = math.clamp(earliest_ms - now + 30, 50, 7000)
	ui.after(delay, function()
		if expiry_timer_gen ~= gen then
			return
		end
		next_expiry_at_ms = nil
		pointer_clock:add(1)
	end)
end

-- Returns strictly matched, non-expired teammate pointers for an actively shared artifact.
function M.active_pointers(
	chat_id: string?,
	kind: "preview" | "diff",
	target_id: string?,
	revision: string?,
	subtarget: string?
): { ResolvedPointer }
	local _tick = pointer_clock:get()
	if not chat_id or chat_id == "" or not target_id or target_id == "" then
		return {}
	end
	if not auth.signed_in:get() then
		return {}
	end
	-- Never show live pointer overlays on unshared / revoked chats.
	if multiplayer.share_for(chat_id) == nil then
		return {}
	end
	local my_id = my_uid_get()
	local members = settings_store.members:get()
	local me = auth.user:get()
	local now = now_ms()
	local earliest_exp: number? = nil
	local out: { ResolvedPointer } = {}

	for _, m in multiplayer.presence_for(chat_id) do
		if m.state ~= "left" and (not my_id or m.user_id ~= my_id) and type(m.pointer) == "table" then
			local ptr = m.pointer :: multiplayer.PresencePointer
			local exp = if type(ptr.expires_at) == "number" then ptr.expires_at else 0
			if exp == 0 or exp > now then
				if exp > 0 and (earliest_exp == nil or exp < earliest_exp) then
					earliest_exp = exp
				end
				local matched = ptr.kind == kind and ptr.target_id == target_id
				local pseq = if type(ptr.seq) == "number" then ptr.seq else 0
				local pkey = `{chat_id}:{m.user_id}:{m.device_id or ""}`
				local seen_seq = max_ptr_seq_by_key[pkey] or 0
				if matched and pseq > 0 and seen_seq > 0 and pseq < seen_seq then
					-- Drop delayed stale pointer frame from this device.
					matched = false
				end
				-- Fail closed on revision mismatch whenever the pointer specifies a revision.
				if matched and type(ptr.revision) == "string" and ptr.revision ~= "" then
					if ptr.revision ~= revision then
						matched = false
					end
				end
				-- Fail closed on subtarget mismatch (e.g. different preview route or different file path).
				if matched and type(ptr.subtarget) == "string" and ptr.subtarget ~= "" then
					if ptr.subtarget ~= subtarget then
						matched = false
					end
				end
				if matched and type(ptr.x) == "number" and type(ptr.y) == "number" then
					local clean = M.sanitize_pointer(ptr)
					if clean then
						if pseq > seen_seq then
							max_ptr_seq_by_key[pkey] = pseq
						end
						local resolved = multiplayer.resolve_member(m.user_id, members, me)
						local dev = m.device_id or ""
						table.insert(out, {
							key = `{m.user_id}:{dev}`,
							user_id = m.user_id,
							device_id = dev,
							name = resolved.name,
							x = clean.x,
							y = clean.y,
							rect = clean.rect,
							label = clean.label,
							seq = pseq,
							expires_at = exp,
						})
					end
				end
			end
		end
	end
	if earliest_exp ~= nil then
		schedule_pointer_expiry(earliest_exp)
	end
	table.sort(out, function(a, b)
		return a.key < b.key
	end)
	return out
end

-- Auto-retire active Follow on sign-out, org switch, share revocation, or teammate leave/disconnect.
local last_follow_scope = ""
ui.effect(function()
	local signed = auth.signed_in:get()
	local org = auth_org_get()
	local uid = my_uid_get()
	local scope = `{tostring(signed)}:{org or ""}:{uid or ""}`
	if last_follow_scope ~= "" and scope ~= last_follow_scope then
		last_sent_vp_sig = {}
		max_ptr_seq_by_key = {}
		pending_vp_chat = nil
		pending_vp = nil
		pending_ptr_chat = nil
		pending_ptr = nil
		M.stop("scope_change")
	end
	last_follow_scope = scope

	-- Retire stale pointer sequence watermarks whenever a device leaves or clears its pointer.
	local p_feed_all = multiplayer.presence_now:get()
	if p_feed_all and type(p_feed_all.chat_id) == "string" and p_feed_all.chat_id ~= "" then
		local prefix = `{p_feed_all.chat_id}:`
		local live_ptr_keys: { [string]: boolean } = {}
		for _, m in p_feed_all.members or {} do
			if m.state ~= "left" and type(m.pointer) == "table" then
				local pkey = `{prefix}{m.user_id}:{m.device_id or ""}`
				live_ptr_keys[pkey] = true
			end
		end
		for k in max_ptr_seq_by_key do
			if string.sub(k, 1, #prefix) == prefix and not live_ptr_keys[k] then
				max_ptr_seq_by_key[k] = nil
			end
		end
	end

	local f = following:get()
	if not f then
		return
	end
	if not signed or org ~= f.org_id then
		M.stop("auth_change")
		return
	end
	local shares_feed = multiplayer.shares_now:get()
	if shares_feed.state == "ready" and (shares_feed.org_id == nil or shares_feed.org_id == org) then
		if multiplayer.peek_share_for(f.chat_id) == nil then
			M.stop("revoked")
			return
		end
	end
	local p_state = multiplayer.presence_state:get()
	if p_state == "failed" or p_state == "idle" or p_state == "disconnected" then
		M.stop("disconnected")
		return
	end
	local p_feed = multiplayer.presence_now:get()
	if p_feed.chat_id ~= nil and p_feed.chat_id ~= "" and p_feed.chat_id ~= f.chat_id then
		M.stop("chat_switched")
		return
	end
	if p_feed.chat_id == f.chat_id and p_state == "ready" then
		local found = false
		for _, m in p_feed.members or {} do
			if m.user_id == f.user_id and (m.device_id or "") == f.device_id and m.state ~= "left" then
				found = true
				break
			end
		end
		if not found then
			M.stop("teammate_left")
		end
	end
end)

local function find_active_shared_preview(chat_id: string, preview_id: string, wanted_revision: string?): (any?, boolean)
	local previews_mod: any = boundary.load("@app/screens/panel/previews")
	if not previews_mod or type(previews_mod.services) ~= "function" then
		return nil, false
	end
	local list = previews_mod.services(chat_id)
	if type(list) ~= "table" then
		return nil, false
	end
	for _, svc in list do
		if type(svc) == "table" and svc.closed ~= true and svc.id == preview_id then
			local cur_rev: string? = nil
			if type(svc.revision) == "string" and svc.revision ~= "" then
				cur_rev = svc.revision
			elseif svc.started ~= nil then
				cur_rev = tostring(svc.started)
			end
			if type(wanted_revision) == "string" and wanted_revision ~= "" and cur_rev ~= wanted_revision then
				return nil, true -- revision mismatch (fail closed)
			end
			return svc, false
		end
	end
	return nil, false
end

-- Combines Comments.bind_jump with Follow viewport jumps onto a single scroll_to state,
-- keeping Follow reactive to presence_now ONLY (never touching durable visits or CatchUp).
function M.bind_scroll(
	which: () -> string?,
	messages: any,
	comments_jump: State<{ seq: number, id: string, comment_id: string? }?>
): State<{ seq: number, id: string, comment_id: string? }?>
	local combined = ui.use_state(nil :: { seq: number, id: string, comment_id: string? }?)
	local last_comment_seq = 0
	local last_follow_key = ""
	local last_applied_vp_sig = ""
	local last_applied_vp_seq = 0

	ui.effect(function()
		local c_req = comments_jump:get()
		if c_req and c_req.seq ~= last_comment_seq then
			last_comment_seq = c_req.seq
			follow_scroll_seq += 1
			combined:set({
				seq = follow_scroll_seq,
				id = c_req.id,
				comment_id = c_req.comment_id,
			})
		end
	end)

	ui.effect(function()
		local cid = which()
		local f = following:get()
		if not cid or cid == "" or not f or f.chat_id ~= cid then
			last_follow_key = ""
			last_applied_vp_sig = ""
			last_applied_vp_seq = 0
			return
		end
		local fkey = `{f.chat_id}:{f.user_id}:{f.device_id}`
		if fkey ~= last_follow_key then
			last_follow_key = fkey
			last_applied_vp_sig = ""
			last_applied_vp_seq = 0
		end

		local _msg_len = messages:len()
		local peers = multiplayer.presence_for(cid)
		local target_member: multiplayer.PresenceMember? = nil
		for _, m in peers do
			if m.user_id == f.user_id and (m.device_id or "") == f.device_id and m.state ~= "left" then
				target_member = m
				break
			end
		end
		if not target_member or type(target_member.viewport) ~= "table" then
			return
		end
		local raw_vp = target_member.viewport :: multiplayer.PresenceViewport
		local clean_vp = M.sanitize_viewport(raw_vp)
		if not clean_vp then
			return
		end
		local vp_seq = if type(raw_vp.seq) == "number" then raw_vp.seq else 0
		if last_applied_vp_seq > 0 and vp_seq > 0 and vp_seq < last_applied_vp_seq then
			-- Ignore delayed stale viewport frames from the followed device.
			return
		end
		local sig = `{viewport_sig(clean_vp)}:{tostring(vp_seq)}`
		if sig == last_applied_vp_sig then
			return
		end

		if clean_vp.kind == "message" and clean_vp.message_id then
			local idx = messages:index_of("id", clean_vp.message_id)
			if idx ~= nil then
				last_applied_vp_sig = sig
				if vp_seq > 0 then
					last_applied_vp_seq = vp_seq
				end
				status_note:set(nil)
				follow_scroll_seq += 1
				combined:set({
					seq = follow_scroll_seq,
					id = clean_vp.message_id,
					comment_id = nil,
				})
			else
				status_note:set(locale.s("multiplayer.follow.target_unloaded", { name = f.name }))
			end
		elseif clean_vp.kind == "diff" then
			if clean_vp.message_id and messages:index_of("id", clean_vp.message_id) ~= nil then
				last_applied_vp_sig = sig
				if vp_seq > 0 then
					last_applied_vp_seq = vp_seq
				end
				status_note:set(nil)
				follow_scroll_seq += 1
				combined:set({
					seq = follow_scroll_seq,
					id = clean_vp.message_id,
					comment_id = nil,
				})
			elseif clean_vp.message_id then
				status_note:set(locale.s("multiplayer.follow.target_unloaded", { name = f.name }))
			end
		elseif clean_vp.kind == "preview" and clean_vp.preview_id then
			local svc, rev_mismatch = find_active_shared_preview(cid, clean_vp.preview_id, clean_vp.revision)
			if svc and not rev_mismatch then
				last_applied_vp_sig = sig
				if vp_seq > 0 then
					last_applied_vp_seq = vp_seq
				end
				status_note:set(nil)
				preview_follow_seq += 1
				preview_follow_target:set({
					seq = preview_follow_seq,
					chat_id = cid,
					preview_id = clean_vp.preview_id,
					preview_path = clean_vp.preview_path,
					revision = clean_vp.revision,
				})
				-- Only open/focus an already-permitted active shared preview; NEVER navigate to arbitrary URLs.
				local panel: any = boundary.load("@app/screens/panel")
				local svc_url = if type(svc.url) == "string" and svc.url ~= ""
					then svc.url
					elseif type(svc.proxy_url) == "string" and svc.proxy_url ~= "" then svc.proxy_url
					else nil
				if panel and type(panel.open_url) == "function" and svc_url then
					local base, svc_rest = string.match(svc_url, "^(https?://[^/?#]+)(.*)$")
					local svc_path = string.match(svc_rest or "", "^([^?#]*)") or ""
					if svc_path == "" then
						svc_path = "/"
					end
					local dest = svc_url
					if base and clean_vp.preview_path then
						local path_ok = svc_path == "/"
							or clean_vp.preview_path == svc_path
							or string.sub(clean_vp.preview_path, 1, #svc_path + 1) == svc_path .. "/"
						if path_ok then
							dest = `{base}{clean_vp.preview_path}`
						end
					end
					pcall(panel.open_url, cid, dest)
				end
			else
				status_note:set(locale.s("multiplayer.follow.preview_unavailable", { name = f.name }))
			end
		elseif clean_vp.kind == "code" and clean_vp.file_path then
			last_applied_vp_sig = sig
			if vp_seq > 0 then
				last_applied_vp_seq = vp_seq
			end
			local label = if clean_vp.line then `{clean_vp.file_path}:{clean_vp.line}` else clean_vp.file_path
			status_note:set(locale.s("multiplayer.follow.code_viewing", { name = f.name, path = label }))
		end
	end)

	return combined
end

function M.Banner(which: () -> string?): Node
	return ui.show(function(): boolean
		local cid = which()
		local f = following:get()
		return cid ~= nil and f ~= nil and f.chat_id == cid
	end, function(): Node
		return ui.row {
			id = "follow-active-banner",
			w_full = true,
			px = "$space.4",
			py = "$space.2",
			gap = "$space.2",
			items = "center",
			bg = "$zeron.tone.accent.wash",
			border_sides = { 0, 0, 1, 0 },
			border_color = "$zeron.tone.accent.edge",
			ds.Dot { tone = "accent", pulse = true, size = 6 },
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$zeron.space.hair",
				ui.row {
					items = "center",
					gap = "$space.2",
					min_w = 0,
					ui.text {
						function(): string
							local f = following:get()
							if not f then
								return ""
							end
							if f.multi_device and f.device_id ~= "" then
								return locale.s("multiplayer.follow.following_device", { name = f.name, device = f.device_id })
							end
							return locale.s("multiplayer.follow.following", { name = f.name })
						end,
						literal = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.semibold",
						color = "$text.primary",
					},
					ui.text {
						locale.t("multiplayer.follow.hint"),
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				},
				ui.show(function(): boolean
					local note = status_note:get()
					return type(note) == "string" and note ~= ""
				end, ui.text {
					id = "follow-status-note",
					function(): string
						return status_note:get() or ""
					end,
					literal = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				}),
			},
			ds.Button {
				id = "follow-stop-btn",
				size = "xs",
				tone = "secondary",
				on_click = function()
					M.stop("button")
				end,
				locale.t("multiplayer.follow.stop"),
			},
		}
	end)
end

return M
