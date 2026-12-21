--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings_store = require("@app/screens/settings/store")
local boundary = require("@app/screens/shell/boundary")
local streamer = require("@app/screens/shell/streamer")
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
export type DiffFollowTarget = {
	seq: number,
	chat_id: string,
	message_id: string?,
	artifact_id: string?,
	file_path: string?,
	hunk_header: string?,
	line: number?,
	revision: string?,
}
local diff_follow_target = ui.state("chat_follow_diff_target", nil :: DiffFollowTarget?)

M.following = following
M.status_note = status_note
M.preview_follow_target = preview_follow_target
M.diff_follow_target = diff_follow_target

local follow_scroll_seq = 0
local preview_follow_seq = 0
local diff_follow_seq = 0
local outbound_vp_seq = 0
local outbound_ptr_seq = 0

local last_vp_flush_ms = 0
local pending_vp_chat: string? = nil
local pending_vp_org: string? = nil
local pending_vp_uid: string? = nil
local pending_vp: multiplayer.PresenceViewport? = nil
local pending_vp_timer = false
local last_sent_vp_sig: { [string]: string } = {}

local last_ptr_flush_ms = 0
local pending_ptr_chat: string? = nil
local pending_ptr_org: string? = nil
local pending_ptr_uid: string? = nil
local pending_ptr: multiplayer.PresencePointer? = nil
local pending_ptr_timer = false

local next_expiry_at_ms: number? = nil
local expiry_timer_gen = 0
local ptr_hw_by_key: { [string]: { seq: number, expires_at: number, cleared: boolean } } = {}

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

local function normalize_safe_preview_path(path: any): string?
	if type(path) ~= "string" or path == "" or #path > 256 then
		return nil
	end
	if string.sub(path, 1, 1) ~= "/" or string.sub(path, 1, 2) == "//" then
		return nil
	end
	if
		string.find(path, "?", 1, true) ~= nil
		or string.find(path, "#", 1, true) ~= nil
		or string.find(path, "\\", 1, true) ~= nil
		or string.find(path, "//", 1, true) ~= nil
		or string.match(path, "[%z\1-\31\127%s]") ~= nil
		or has_private_pattern(path)
	then
		return nil
	end
	local lower = string.lower(path)
	if
		string.find(lower, "%2e", 1, true) ~= nil
		or string.find(lower, "%2f", 1, true) ~= nil
		or string.find(lower, "%5c", 1, true) ~= nil
		or string.find(lower, "%00", 1, true) ~= nil
	then
		return nil
	end
	local segs: { string } = {}
	for seg in string.gmatch(path, "[^/]+") do
		if seg == "." or seg == ".." then
			return nil
		end
		table.insert(segs, seg)
	end
	local norm = if #segs == 0 then "/" else "/" .. table.concat(segs, "/")
	if has_private_pattern(norm) then
		return nil
	end
	return norm
end

local function preview_path_in_scope(base_path: string, target_path: string): boolean
	if base_path == "/" then
		return true
	end
	return target_path == base_path or string.sub(target_path, 1, #base_path + 1) == base_path .. "/"
end

M.normalize_preview_path = normalize_safe_preview_path
M.preview_path_in_scope = preview_path_in_scope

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
			local norm_p = normalize_safe_preview_path(raw.preview_path)
			if not norm_p then
				return nil
			end
			ppath = norm_p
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
			local norm_sub = normalize_safe_preview_path(raw.subtarget)
			if not norm_sub then
				return nil
			end
			subtarget = norm_sub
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
	local org = pending_vp_org
	local uid = pending_vp_uid
	local vp = pending_vp
	pending_vp_chat = nil
	pending_vp_org = nil
	pending_vp_uid = nil
	pending_vp = nil
	if not cid or not vp then
		return
	end
	if not auth.signed_in:peek() or auth_org_peek() ~= org or my_uid_peek() ~= uid then
		return
	end
	if multiplayer.peek_share_for(cid) == nil then
		return
	end
	local p_feed = multiplayer.presence_now:peek()
	if p_feed and type(p_feed.chat_id) == "string" and p_feed.chat_id ~= "" and p_feed.chat_id ~= cid then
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

function M.on_leave_chat(chat_id: string?)
	if not chat_id or chat_id == "" then
		return
	end
	if pending_vp_chat == chat_id then
		pending_vp_chat = nil
		pending_vp_org = nil
		pending_vp_uid = nil
		pending_vp = nil
	end
	if pending_ptr_chat == chat_id then
		pending_ptr_chat = nil
		pending_ptr_org = nil
		pending_ptr_uid = nil
		pending_ptr = nil
	end
	last_sent_vp_sig[chat_id] = nil
end

function M.on_presence_ready(chat_id: string?)
	if not chat_id or chat_id == "" then
		return
	end
	last_sent_vp_sig[chat_id] = nil
end

function M.publish_viewport(chat_id: string?, raw_viewport: any)
	if not chat_id or chat_id == "" or not auth.signed_in:peek() then
		return
	end
	if multiplayer.peek_share_for(chat_id) == nil then
		return
	end
	local p_feed = multiplayer.presence_now:peek()
	if p_feed and type(p_feed.chat_id) == "string" and p_feed.chat_id ~= "" and p_feed.chat_id ~= chat_id then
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
	if last_sent_vp_sig[chat_id] == viewport_sig(clean) and (pending_vp == nil or pending_vp_chat ~= chat_id) then
		return
	end
	pending_vp_chat = chat_id
	pending_vp_org = auth_org_peek()
	pending_vp_uid = my_uid_peek()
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
	local org = pending_ptr_org
	local uid = pending_ptr_uid
	local ptr = pending_ptr
	pending_ptr_chat = nil
	pending_ptr_org = nil
	pending_ptr_uid = nil
	pending_ptr = nil
	if not cid or not ptr then
		return
	end
	if not auth.signed_in:peek() or auth_org_peek() ~= org or my_uid_peek() ~= uid then
		return
	end
	if multiplayer.peek_share_for(cid) == nil then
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
	pending_ptr_org = auth_org_peek()
	pending_ptr_uid = my_uid_peek()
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
	pending_ptr_org = nil
	pending_ptr_uid = nil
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
	if not chat_id or chat_id == "" or streamer.active:peek() or not auth.signed_in:peek() then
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
	if diff_follow_target:peek() ~= nil then
		diff_follow_target:set(nil)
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
	if streamer.active:get() or not auth.signed_in:get() then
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

	local norm_local_sub: string? = subtarget
	if kind == "preview" then
		norm_local_sub = normalize_safe_preview_path(subtarget)
		if not norm_local_sub or type(revision) ~= "string" or revision == "" then
			return {}
		end
	elseif kind == "diff" then
		if type(subtarget) ~= "string" or subtarget == "" or type(revision) ~= "string" or revision == "" then
			return {}
		end
	end

	for _, m in multiplayer.presence_for(chat_id) do
		if m.state ~= "left" and (not my_id or m.user_id ~= my_id) and type(m.pointer) == "table" then
			local ptr = m.pointer :: multiplayer.PresencePointer
			local raw_exp = if type(ptr.expires_at) == "number" then ptr.expires_at else 0
			local pseq = if type(ptr.seq) == "number" then ptr.seq else 0
			local pkey = `{chat_id}:{m.user_id}:{m.device_id or ""}`
			local hw = ptr_hw_by_key[pkey]
			-- Never display non-expiring (expires_at <= 0) or already-expired pointers!
			if raw_exp > now then
				local effective_exp = raw_exp
				local seq_ok = true
				if pseq > 0 and hw and hw.seq > 0 then
					if pseq < hw.seq then
						seq_ok = false
					elseif pseq == hw.seq then
						if hw.cleared or hw.expires_at <= now then
							seq_ok = false
						else
							effective_exp = math.min(raw_exp, hw.expires_at)
							if effective_exp <= now then
								seq_ok = false
							end
						end
					end
				end
				if seq_ok then
					if earliest_exp == nil or effective_exp < earliest_exp then
						earliest_exp = effective_exp
					end
					local clean = M.sanitize_pointer(ptr)
					local matched = clean ~= nil
						and clean.kind == kind
						and clean.target_id == target_id
						-- Require exact non-empty revision and subtarget on both sides (fail closed).
						and type(clean.revision) == "string"
						and clean.revision ~= ""
						and clean.revision == revision
						and type(clean.subtarget) == "string"
						and clean.subtarget ~= ""
						and clean.subtarget == norm_local_sub
					if matched and clean then
						if pseq > 0 and (not hw or pseq > hw.seq) then
							ptr_hw_by_key[pkey] = { seq = pseq, expires_at = effective_exp, cleared = false }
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
							expires_at = effective_exp,
						})
					end
				end
			elseif pseq > 0 and (not hw or pseq > hw.seq) then
				ptr_hw_by_key[pkey] = { seq = pseq, expires_at = raw_exp, cleared = true }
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
		ptr_hw_by_key = {}
		pending_vp_chat = nil
		pending_vp_org = nil
		pending_vp_uid = nil
		pending_vp = nil
		pending_ptr_chat = nil
		pending_ptr_org = nil
		pending_ptr_uid = nil
		pending_ptr = nil
		M.stop("scope_change")
	end
	last_follow_scope = scope

	-- Maintain per-device pointer high-water marks independently of active rendered pointers
	-- across explicit clear and expiry; retire ONLY when the presence session ends (leave/disconnect/chat switch).
	local p_state_all = multiplayer.presence_state:get()
	local p_feed_all = multiplayer.presence_now:get()
	local pane_feed_all = multiplayer.pane_presence_now:get()
	local pane_org_ok = pane_feed_all ~= nil and (org == nil or pane_feed_all.org_id == nil or pane_feed_all.org_id == org)
	local pane_chats = if pane_org_ok and type(pane_feed_all.chats) == "table" then pane_feed_all.chats else nil
	local live_member_keys: { [string]: boolean } = {}
	local any_live_feed = false
	local now = now_ms()
	local function absorb_presence(cid_p: string, members_p: { multiplayer.PresenceMember }?)
		any_live_feed = true
		local prefix = `{cid_p}:`
		for _, m in members_p or {} do
			if m.state ~= "left" then
				local pkey = `{prefix}{m.user_id}:{m.device_id or ""}`
				live_member_keys[pkey] = true
				local hw = ptr_hw_by_key[pkey]
				if type(m.pointer) == "table" then
					local ptr = m.pointer :: multiplayer.PresencePointer
					local pseq = if type(ptr.seq) == "number" then ptr.seq else 0
					local exp = if type(ptr.expires_at) == "number" then ptr.expires_at else 0
					if pseq > 0 then
						if not hw or pseq > hw.seq then
							ptr_hw_by_key[pkey] = {
								seq = pseq,
								expires_at = exp,
								cleared = exp <= now,
							}
						end
					end
				elseif hw then
					-- Explicit clear / pointer absent while device remains connected preserves seq high-water mark!
					hw.cleared = true
				end
			end
		end
	end
	if p_state_all ~= "failed" and p_state_all ~= "idle" and p_state_all ~= "disconnected" then
		if p_feed_all and type(p_feed_all.chat_id) == "string" and p_feed_all.chat_id ~= "" then
			absorb_presence(p_feed_all.chat_id, p_feed_all.members)
		end
	end
	if pane_chats then
		for cid_p, slot in pane_chats do
			if type(slot) == "table" and slot.state ~= "failed" and slot.state ~= "idle" and slot.state ~= "disconnected" then
				absorb_presence(cid_p, slot.members)
			end
		end
	end
	if not any_live_feed then
		ptr_hw_by_key = {}
		last_sent_vp_sig = {}
		pending_vp_chat = nil
		pending_vp_org = nil
		pending_vp_uid = nil
		pending_vp = nil
		pending_ptr_chat = nil
		pending_ptr_org = nil
		pending_ptr_uid = nil
		pending_ptr = nil
	else
		for k in ptr_hw_by_key do
			if not live_member_keys[k] then
				ptr_hw_by_key[k] = nil
			end
		end
	end

	-- Cancel pending flushes and clear dedup for any share that was revoked.
	local shares_all = multiplayer.shares_now:get()
	if shares_all.state == "ready" and (shares_all.org_id == nil or shares_all.org_id == org) then
		if pending_vp_chat and multiplayer.peek_share_for(pending_vp_chat) == nil then
			M.on_leave_chat(pending_vp_chat)
		end
		if pending_ptr_chat and multiplayer.peek_share_for(pending_ptr_chat) == nil then
			M.on_leave_chat(pending_ptr_chat)
		end
		for cid_k in last_sent_vp_sig do
			if multiplayer.peek_share_for(cid_k) == nil then
				last_sent_vp_sig[cid_k] = nil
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
	local p_feed = multiplayer.presence_now:get()
	local on_active = p_feed.chat_id == f.chat_id
	local pane_slot = if pane_chats then pane_chats[f.chat_id] else nil
	if not on_active and pane_slot == nil then
		local p_state = multiplayer.presence_state:get()
		if p_state == "failed" or p_state == "idle" or p_state == "disconnected" then
			M.stop("disconnected")
			return
		end
		if p_feed.chat_id ~= nil and p_feed.chat_id ~= "" and p_feed.chat_id ~= f.chat_id then
			M.stop("chat_switched")
			return
		end
		return
	end
	local target_state = multiplayer.presence_state_for(f.chat_id)
	if target_state == "failed" or target_state == "idle" or target_state == "disconnected" then
		M.stop("disconnected")
		return
	end
	if target_state == "ready" then
		local found = false
		for _, m in multiplayer.presence_for(f.chat_id) do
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
			if vp_seq > last_applied_vp_seq then
				last_applied_vp_seq = vp_seq
			end
			if diff_follow_target:peek() ~= nil then
				diff_follow_target:set(nil)
			end
			local idx = messages:index_of("id", clean_vp.message_id)
			if idx ~= nil then
				last_applied_vp_sig = sig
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
			if vp_seq > last_applied_vp_seq then
				last_applied_vp_seq = vp_seq
			end
			if clean_vp.message_id and messages:index_of("id", clean_vp.message_id) ~= nil then
				last_applied_vp_sig = sig
				status_note:set(nil)
				follow_scroll_seq += 1
				combined:set({
					seq = follow_scroll_seq,
					id = clean_vp.message_id,
					comment_id = nil,
				})
				diff_follow_seq += 1
				diff_follow_target:set({
					seq = diff_follow_seq,
					chat_id = cid,
					message_id = clean_vp.message_id,
					artifact_id = clean_vp.artifact_id,
					file_path = clean_vp.file_path,
					hunk_header = clean_vp.hunk_header,
					line = clean_vp.line,
					revision = clean_vp.revision,
				})
			elseif clean_vp.message_id then
				if diff_follow_target:peek() ~= nil then
					diff_follow_target:set(nil)
				end
				status_note:set(locale.s("multiplayer.follow.target_unloaded", { name = f.name }))
			end
		elseif clean_vp.kind == "preview" and clean_vp.preview_id then
			if vp_seq > last_applied_vp_seq then
				last_applied_vp_seq = vp_seq
			end
			if diff_follow_target:peek() ~= nil then
				diff_follow_target:set(nil)
			end
			local svc, rev_mismatch = find_active_shared_preview(cid, clean_vp.preview_id, clean_vp.revision)
			local opened_ok = false
			if svc and not rev_mismatch and clean_vp.preview_path and clean_vp.revision then
				local svc_url = if type(svc.url) == "string" and svc.url ~= ""
					then svc.url
					elseif type(svc.proxy_url) == "string" and svc.proxy_url ~= "" then svc.proxy_url
					else nil
				if svc_url then
					local base, svc_rest = string.match(svc_url, "^(https?://[^/?#]+)(.*)$")
					local raw_svc_path = string.match(svc_rest or "", "^([^?#]*)") or ""
					local norm_svc_path = if raw_svc_path == "" then "/" else normalize_safe_preview_path(raw_svc_path)
					if base and norm_svc_path and preview_path_in_scope(norm_svc_path, clean_vp.preview_path) then
						opened_ok = true
						last_applied_vp_sig = sig
						status_note:set(nil)
						preview_follow_seq += 1
						preview_follow_target:set({
							seq = preview_follow_seq,
							chat_id = cid,
							preview_id = clean_vp.preview_id,
							preview_path = clean_vp.preview_path,
							revision = clean_vp.revision,
						})
						local panel: any = boundary.load("@app/screens/panel")
						if panel and type(panel.open_url) == "function" then
							pcall(panel.open_url, cid, `{base}{clean_vp.preview_path}`)
						end
					end
				end
			end
			if not opened_ok then
				-- Never navigate even to the base page on invalid, missing, or out-of-scope preview routes!
				status_note:set(locale.s("multiplayer.follow.preview_unavailable", { name = f.name }))
			end
		elseif clean_vp.kind == "code" and clean_vp.file_path then
			if vp_seq > last_applied_vp_seq then
				last_applied_vp_seq = vp_seq
			end
			if diff_follow_target:peek() ~= nil then
				diff_follow_target:set(nil)
			end
			last_applied_vp_sig = sig
			local label = if clean_vp.line then `{clean_vp.file_path}:{clean_vp.line}` else clean_vp.file_path
			status_note:set(locale.s("multiplayer.follow.code_viewing", { name = f.name, path = label }))
		end
	end)

	return combined
end

local function is_durable_viewport_message(m: any): boolean
	if type(m) ~= "table" or type(m.id) ~= "string" or m.id == "" or #m.id > 128 then
		return false
	end
	if m.role ~= "user" and m.role ~= "assistant" then
		return false
	end
	if m.held == true or m.here == true or m.streaming == true then
		return false
	end
	if type(m.waiting) == "string" and m.waiting ~= "" then
		return false
	end
	return is_safe_id(m.id)
end

-- Room-isolated leader viewport publisher: binds strictly to the matching chat session,
-- active membership/org/user scope, and view lifetime. Publishes the visible durable row
-- both when scrolled up (`anchor ~= nil`) and at the live end (`anchor == nil`, including
-- initial open, Jump to latest, and new durable messages), without modifying `anchor`.
function M.bind_leader_viewport(
	which: () -> string?,
	messages: any,
	anchor: State<{ id: string, dy: number }?>,
	session_fn: () -> any,
	is_active_fn: (() -> boolean)?
)
	local prev_bound_cid: string? = nil
	local last_leader_key = ""
	ui.effect(function()
		local cid = which()
		if prev_bound_cid ~= nil and prev_bound_cid ~= cid then
			M.on_leave_chat(prev_bound_cid)
			last_leader_key = ""
		end
		prev_bound_cid = cid

		local signed = auth.signed_in:get()
		local org = auth_org_get()
		local uid = my_uid_get()
		local sess = session_fn()
		local share = if cid and cid ~= "" then multiplayer.share_for(cid) else nil
		local p_state = multiplayer.presence_state:get()
		local p_feed = multiplayer.presence_now:peek()
		local cur_follow = following:get()
		local anc = anchor:get()
		local msg_len = messages:len()
		local active_ok = if is_active_fn then is_active_fn() else true

		if not signed or not cid or cid == "" or not share or not active_ok then
			last_leader_key = ""
			return
		end
		if type(sess) ~= "table" or sess.id ~= cid then
			return
		end
		if p_state == "disconnected" or p_state == "failed" then
			last_leader_key = ""
			return
		end
		if p_feed and type(p_feed.chat_id) == "string" and p_feed.chat_id ~= "" and p_feed.chat_id ~= cid then
			return
		end
		if cur_follow and cur_follow.chat_id == cid then
			last_leader_key = ""
			return
		end
		if msg_len <= 0 then
			return
		end

		local target_id: string? = nil
		if anc and type(anc.id) == "string" and anc.id ~= "" then
			-- Verify the scrolled anchor actually belongs to THIS chat's messages before publishing!
			local idx = messages:index_of("id", anc.id)
			if idx ~= nil then
				local row = messages:at(idx)
				if is_durable_viewport_message(row) then
					target_id = row.id
				end
			else
				-- Stale anchor from a prior chat mid-transition: wait until anchor resets.
				return
			end
		else
			-- At the live end (initial open, Jump to latest, or new durable message): publish latest durable row.
			for i = msg_len, 1, -1 do
				local row = messages:at(i)
				if is_durable_viewport_message(row) then
					target_id = row.id
					break
				end
			end
		end

		if target_id then
			local lkey = `{org or ""}:{uid or ""}:{cid}:{target_id}:{p_state}`
			if lkey == last_leader_key then
				return
			end
			last_leader_key = lkey
			M.publish_viewport(cid, {
				kind = "message",
				message_id = target_id,
			})
		end
	end)

	ui.on_cleanup(function()
		if prev_bound_cid then
			M.on_leave_chat(prev_bound_cid)
			prev_bound_cid = nil
			last_leader_key = ""
		end
	end)
end

function M.Banner(which: () -> string?): Node
	return ui.show(function(): boolean
		if streamer.active:get() then
			return false
		end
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
