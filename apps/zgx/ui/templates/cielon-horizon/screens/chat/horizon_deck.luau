-- Horizon Fleet Observatory. A Navigator sits at the center of the fleet.
-- Click the Navigator or a station to message it, double-click to open its chat.

local ds = require("@ds")
local Menu = require("@ds/menu")
local ContextMenu = require("@ds/context_menu")
local toast = require("@ds/toast")
local control = require("@ds/control")
local field = require("@ds/field")
local motion = require("@ds/motion")
local Quote = require("@ds/quote")
local redact = require("@ds/redact")
local status = require("@ds/status")
local lanes = require("@app/screens/chat/lanes")
local keys = require("@app/screens/shell/keys")
local Travel = require("@app/screens/shell/mission_travel")
local NavIdentity = require("@app/screens/chat/navigator_identity")
local streamer = require("@app/screens/shell/streamer")
local Orbits = require("@app/screens/chat/horizon_orbits")
local chat_store = require("@app/screens/chat/store")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local route = require("@app/screens/shell/route")
local splits = require("@app/screens/shell/split")
local view = require("@app/screens/shell/view")
local boundary = require("@app/screens/shell/boundary")

local M = {}

M.observatory_open = ui.state("horizon_observatory_open", true)
M.folded = ui.state("horizon_deck_folded", false)
ui.state("horizon_chrome_active", false):set(true)
ui.state("horizon_deck_docked", false):set(false)

local orbit: { key: (KeyEvent) -> boolean, focus_composer: () -> () }? = nil

function M.orbit_key(e: KeyEvent): boolean
	local active = orbit
	return active ~= nil and M.is_observatory_open() and active.key(e)
end

function M.focus_composer(): boolean
	local active = orbit
	if not active or not M.is_observatory_open() then return false end
	active.focus_composer()
	return true
end

local startup_nonce = ui.state("horizon_startup_nonce", 0)

local child_asks = ui.shared("chat.asks", {} :: { [string]: string })
local child_ask_details = ui.shared("chat.ask_details", {} :: { [string]: any })

-- Cache full Navigator session snapshots so the breadcrumb & Observatory stay
-- live even while inspecting a worker chat.
local nav_cache: { [string]: { navigator: any?, mission: any?, title: string?, api_usage: any?, access: string? } } = {}
local last_chat_by_nav: { [string]: string } = {}
local worker_to_nav: { [string]: string } = {}
local seen_navs: { [string]: boolean } = {}
local direct_chat: string? = nil

-- =============================================================================
-- Data Normalization & Helpers
-- =============================================================================

local HARNESS_MARKS: { [string]: string } = {
	["claude-code"] = "claude",
	claude = "claude",
	codex = "openai",
	openai = "openai",
	antigravity = "antigravity",
	cursor = "cursor",
	grok = "grok",
	devin = "devin",
	opencode = "opencode",
	pi = "pi",
	omp = "omp",
	hermes = "hermes",
	muse = "muse",
}

local function harness_to_mark(harness: string?): string?
	if type(harness) ~= "string" or harness == "" then
		return nil
	end
	local lower = string.lower(harness)
	if HARNESS_MARKS[lower] then
		return HARNESS_MARKS[lower]
	end
	if string.sub(lower, 1, 4) == "acp." then
		return harness
	end
	return nil
end

local function format_usd(usage: any): string?
	if type(usage) ~= "table" then
		return nil
	end
	local usd = usage.total_usd or usage.usd
	if type(usd) ~= "number" or usd <= 0 then
		return nil
	end
	if usd < 0.01 then
		return "<$0.01"
	end
	return string.format("$%.2f", usd)
end

local function pause_label(reason: any): string
	if type(reason) ~= "table" then
		return "Navigator paused by a guardrail."
	end
	if reason.kind == "concurrencyCap" then
		return `Reached concurrency limit ({reason.limit} workers).`
	elseif reason.kind == "retryLimit" then
		return `Task "{reason.taskId}" reached {reason.attempts} fix waves.`
	elseif reason.kind == "depthLimit" then
		return `Reached max delegation depth ({reason.maxDepth}).`
	elseif reason.kind == "softBudget" then
		return `Soft budget reached (${string.format("%.2f", reason.spentUsd or 0)} / ${string.format("%.2f", reason.capUsd or 0)}).`
	elseif reason.kind == "rateLimitExhausted" then
		return `Provider "{reason.harness}" rate limit exhausted.`
	end
	return "Navigator paused by a guardrail."
end

local function guardrail_action(reason: any): (string, { [string]: any })
	local kind = if type(reason) == "table" then reason.kind else nil
	if kind == "retryLimit" then
		return "Add 2 retries", { extraRetries = 2 }
	elseif kind == "softBudget" then
		return "Raise +$2", { extraBudgetUsd = 2.0 }
	elseif kind == "concurrencyCap" then
		return "Allow +2 workers", { extraConcurrency = 2 }
	elseif kind == "depthLimit" then
		return "Allow deeper", { extraDepth = 1 }
	end
	return "Continue", {}
end

local function err_message(err: any): string
	if type(err) == "string" and err ~= "" then
		return err
	elseif type(err) == "table" then
		if type(err.message) == "string" and err.message ~= "" then
			return err.message
		elseif type(err.error) == "string" and err.error ~= "" then
			return err.error
		end
	end
	return "Unknown error"
end

type StationVM = {
	id: string,
	title: string,
	role: string,
	branch: string?,
	model: string?,
	since: number?,
	updated: number?,
	added: number?,
	removed: number?,
	snippet: string?,
	mark: string?,
	state: "approval" | "working" | "failed" | "planned" | "done" | "cancelled",
	sublabel: string,
	chat_id: string?,
	priority: number,
	can_land: boolean,
	can_cancel: boolean,
	depends_on: { string }?,
}

type ApprovalVM = {
	child_id: string,
	title: string,
	is_approval: boolean,
	req_id: string,
	prompt: string,
}

type ComposerTarget = { chat_id: string, name: string, mark: string?, navigator: boolean }

local function words(value: any): string?
	return if type(value) == "string" and string.find(value, "%S") then value else nil
end

local function request_text(ask: any): string?
	if type(ask) ~= "table" then return nil end
	local approval = if type(ask.approval) == "table" then ask.approval else ask
	local question = if type(ask.question) == "table" then ask.question.text else ask.question
	return words(approval.command) or words(approval.detail) or words(question) or words(approval.title)
end

-- Resolve which Navigator owns the current session / split view (if any).
local resolved_nav = ui.computed(function(): string?
	local rc = route.chat:get()
	if rc.name ~= "session" or not rc.session then
		return nil
	end
	local sid = rc.session
	local s = chat_store.session:get()
	if type(s) == "table" and s.id == sid then
		if s.kind == "navigator" then
			nav_cache[sid] = {
				navigator = s.navigator,
				mission = s.mission,
				title = s.title,
				api_usage = s.api_usage,
				access = s.access,
			}
			if type(s.mission) == "table" and type(s.mission.tasks) == "table" then
				for _, tk in s.mission.tasks do
					if type(tk) == "table" then
						if type(tk.workerChatId) == "string" and tk.workerChatId ~= "" then
							worker_to_nav[tk.workerChatId] = sid
						end
						if type(tk.reviewerChatId) == "string" and tk.reviewerChatId ~= "" then
							worker_to_nav[tk.reviewerChatId] = sid
						end
					end
				end
			end
			return sid
		elseif type(s.parent_navigator_id) == "string" and s.parent_navigator_id ~= "" then
			worker_to_nav[sid] = s.parent_navigator_id
			return s.parent_navigator_id
		end
	end
	local now = sessions.now:get()
	local by_id: { [string]: any } = {}
	for _, c in now.chats or {} do
		by_id[c.id] = c
	end
	local cur_chat = by_id[sid]
	if cur_chat and cur_chat.kind == "navigator" then
		return sid
	end
	for _, mid in splits.members:get() do
		local mc = by_id[mid]
		if mc and mc.kind == "navigator" then
			return mid
		end
	end
	for parent_id, list in now.children or {} do
		local pc = by_id[parent_id]
		if pc and pc.kind == "navigator" then
			for _, child in list do
				if child.id == sid then
					return parent_id
				end
			end
		end
	end
	if worker_to_nav[sid] then
		return worker_to_nav[sid]
	end
	return nil
end)

-- A worker may be allowed independently of its parent in Streamer Mode.
M.active_nav_id = ui.computed(function(): string?
	local id = resolved_nav:get()
	return if id and streamer.chat_visible(id) then id else nil
end)

local nav_snapshot = ui.computed(function(): any
	local nav_id = M.active_nav_id:get()
	if not nav_id then
		return nil
	end
	local now = sessions.now:get()
	local nav_chat: any = nil
	for _, c in now.chats or {} do
		if c.id == nav_id then
			nav_chat = c
			break
		end
	end
	local proj_name: string? = nil
	local pid = if nav_chat then nav_chat.project else nil
	if pid and streamer.project_visible(pid) then
		for _, p in now.projects or {} do
			if p.id == pid then
				proj_name = p.name
				break
			end
		end
	end
	local live_s = chat_store.session:get()
	local cached = nav_cache[nav_id]
	local is_live = type(live_s) == "table" and live_s.id == nav_id
	-- A worker can outlive the last cached Navigator snapshot. Prefer the
	-- current session feed over that cache for renames, recolors and resets.
	local nav_cfg = if is_live and live_s.navigator then live_s.navigator
		elseif nav_chat and nav_chat.navigator then nav_chat.navigator
		elseif cached then cached.navigator else nil
	local board = if is_live and live_s.mission then live_s.mission elseif cached and cached.mission then cached.mission else nil
	local api_usage = if is_live then live_s.api_usage elseif cached then cached.api_usage else nil
	local access = if is_live then live_s.access elseif cached then cached.access else nil
	local title = if is_live and type(live_s.title) == "string" and live_s.title ~= ""
		then live_s.title
		elseif nav_chat and type(nav_chat.title) == "string" and nav_chat.title ~= ""
		then nav_chat.title
		elseif cached and type(cached.title) == "string" and cached.title ~= ""
		then cached.title
		else "Navigator"

	local nav_settings = navigator.settings:get()
	local preset_id = if type(nav_cfg) == "table" and type(nav_cfg.crewPresetId) == "string" and nav_cfg.crewPresetId ~= ""
		then nav_cfg.crewPresetId
		else (nav_settings and nav_settings.defaultCrewPresetId) or "auto-crew"
	local preset = navigator.preset_by_id(preset_id)
	local preset_label = navigator.preset_name(preset_id)

	local avatar_id = if type(nav_cfg) == "table" and type(nav_cfg.avatar) == "string" and nav_cfg.avatar ~= ""
		then nav_cfg.avatar
		elseif nav_chat and type(nav_chat.navigator) == "table" and type(nav_chat.navigator.avatar) == "string" and nav_chat.navigator.avatar ~= ""
		then nav_chat.navigator.avatar
		elseif nav_chat and type(nav_chat.navigator_avatar) == "string" and nav_chat.navigator_avatar ~= ""
		then nav_chat.navigator_avatar
		else nil
	local avatar_spec = navigator.avatar_for(avatar_id, nav_id)
	nav_chat = nav_chat or { id = nav_id }
	local palette = navigator.chat_palette(nav_chat, nav_cfg)

	local children_list = if type(now.children) == "table" and type(now.children[nav_id]) == "table" then now.children[nav_id] else {}
	local child_by_id: { [string]: any } = {}
	for _, c in children_list do
		if type(c) == "table" and type(c.id) == "string" then
			child_by_id[c.id] = c
		end
	end

	local asks = child_asks:get() or {}
	local details = child_ask_details:get() or {}

	local stations: { StationVM } = {}
	local approvals: { ApprovalVM } = {}
	local seen_approval: { [string]: boolean } = {}
	local seen_chat: { [string]: boolean } = {}
	local chat_count = 0
	local seen_crew: { [string]: boolean } = { [nav_id] = true }

	local function add_crew(cid: string?)
		if type(cid) == "string" and cid ~= "" and not seen_crew[cid] then
			seen_crew[cid] = true
			chat_count += 1
		end
	end

	local function consider_approval(cid: string?, fallback_title: string?)
		if type(cid) ~= "string" or cid == "" or seen_approval[cid] then
			return
		end
		seen_approval[cid] = true
		local kind = asks[cid]
		if kind == "approval" or kind == "question" or kind == "input" then
			local ch = child_by_id[cid]
			local t = if ch and type(ch.title) == "string" and ch.title ~= "" then ch.title else (fallback_title or "Worker")
			local det = details[cid]
			local req_id = if type(det) == "table" and type(det.request) == "string" then det.request else ""
			local prompt = request_text(det) or t
			table.insert(approvals, {
				child_id = cid,
				title = t,
				is_approval = kind == "approval",
				req_id = req_id,
				prompt = prompt,
			})
		end
	end

	local active_count = 0
	local done_count = 0

	local raw_tasks = if type(board) == "table" and type(board.tasks) == "table" then board.tasks else {}
	for idx, tk in raw_tasks do
		if type(tk) ~= "table" then
			continue
		end
		local tid = if type(tk.id) == "string" and tk.id ~= "" then tk.id else `task-{idx}`
		local tk_title = if type(tk.title) == "string" and tk.title ~= "" then tk.title else tid
		local wid = if type(tk.workerChatId) == "string" and tk.workerChatId ~= "" then tk.workerChatId else nil
		local rid = if type(tk.reviewerChatId) == "string" and tk.reviewerChatId ~= "" then tk.reviewerChatId else nil
		local cid = wid or rid
		add_crew(wid)
		add_crew(rid)
		consider_approval(wid, tk_title)
		consider_approval(rid, `Reviewer · {tk_title}`)
		if wid then seen_chat[wid] = true end
		if rid and not wid then seen_chat[rid] = true end

		local ch = if cid then child_by_id[cid] else nil
		local ask = if cid then asks[cid] else nil
		local harness = if type(tk.harness) == "string" and tk.harness ~= ""
			then tk.harness
			elseif ch and type(ch.harness_name) == "string" and ch.harness_name ~= ""
			then ch.harness_name
			elseif ch and type(ch.harness) == "string" and ch.harness ~= ""
			then ch.harness
			else nil

		local st: "approval" | "working" | "failed" | "planned" | "done" | "cancelled" = "planned"
		local prio = 4
		local sub = "Planned"
		if ask == "approval" or ask == "question" or ask == "input" then
			st, prio, sub = "approval", 1, if ask == "approval" then "Approval pending" else "Input needed"
			active_count += 1
		elseif tk.status == "failed" or (tk.status == "running" and ch and ch.status == "failed") then
			st, prio, sub = "failed", 3, "Failed"
		elseif tk.status == "running" or tk.status == "reviewing" or tk.status == "landing" or tk.status == "fixRequested" or tk.status == "awaitingInput" then
			st, prio = "working", if tk.status == "reviewing" then 2 else 2
			sub = if tk.status == "reviewing" then "Verified · Ready to land" elseif tk.status == "landing" then "Landing" elseif tk.status == "fixRequested" then "Fix wave" else "Working"
			active_count += 1
		elseif tk.status == "landed" then
			st, prio, sub = "done", 5, "Landed"
			done_count += 1
		elseif tk.status == "cancelled" then
			st, prio, sub = "cancelled", 6, "Discarded"
		end

		local status_landable = tk.status == "reviewing" or tk.status == "fixRequested" or tk.status == "awaitingInput"
		local has_target = tk.isolation == "worktree" or tk.isolation == "cloud" or tk.isolation == "remote"
			or (type(tk.branch) == "string" and tk.branch ~= "")
			or (tk.isolation == "shared" and wid ~= nil)
		local is_terminal = tk.status == "landed" or tk.status == "failed" or tk.status == "cancelled"
		local can_land = status_landable and has_target
		if can_land and prio > 1 then
			prio = 1.5
		end

		table.insert(stations, {
			id = tid,
			title = tk_title,
			role = if type(tk.roleName) == "string" and tk.roleName ~= "" then tk.roleName elseif type(tk.role) == "string" and tk.role ~= "" then tk.role else "Worker",
			branch = words(tk.branch) or (ch and words(ch.branch)),
			model = (ch and words(ch.model)) or words(tk.model),
			since = ch and ch.since,
			updated = ch and ch.updated,
			added = if type(tk.diffAdded) == "number" then tk.diffAdded else nil,
			removed = if type(tk.diffRemoved) == "number" then tk.diffRemoved else nil,
			snippet = words(tk.summary) or words(tk.description) or (if st == "planned" then "Queued for the next dispatch wave." else nil),
			mark = harness_to_mark(harness),
			state = st,
			sublabel = sub,
			chat_id = cid,
			priority = prio,
			can_land = can_land,
			can_cancel = not is_terminal,
			depends_on = if type(tk.dependsOn) == "table" then tk.dependsOn else nil,
		})
	end

	for _, ch in children_list do
		if type(ch) == "table" and type(ch.id) == "string" and not seen_chat[ch.id] then
			add_crew(ch.id)
			consider_approval(ch.id, ch.title)
			local ask = asks[ch.id]
			local st: "approval" | "working" | "failed" | "planned" | "done" | "cancelled" = "done"
			local prio = 5
			local sub = "Done"
			if ask == "approval" or ask == "question" or ask == "input" then
				st, prio, sub = "approval", 1, if ask == "approval" then "Approval pending" else "Input needed"
				active_count += 1
			elseif ch.status == "failed" then
				st, prio, sub = "failed", 3, "Failed"
			elseif ch.status == "working" or ch.status == "connecting" or ch.status == "waiting" then
				st, prio, sub = "working", 2, "Working"
				active_count += 1
			else
				done_count += 1
			end
			table.insert(stations, {
				id = `child-{ch.id}`,
				title = if type(ch.title) == "string" and ch.title ~= "" then ch.title else "Worker",
				role = if ch.child_kind == "subagent" then "Subagent" else "Worker",
				branch = if type(ch.branch) == "string" and ch.branch ~= "" then ch.branch else nil,
				model = words(ch.model), since = ch.since, updated = ch.updated,
				snippet = if ch.status == "waiting" then "Waiting for a response" else nil,
				mark = harness_to_mark(ch.harness_name or ch.harness or ch.agent),
				state = st,
				sublabel = sub,
				chat_id = ch.id,
				priority = prio,
				can_land = false,
				can_cancel = false,
			})
		end
	end

	local ordered = table.clone(stations)
	table.sort(ordered, function(a, b)
		if a.priority ~= b.priority then
			return a.priority < b.priority
		end
		return a.id < b.id
	end)

	local is_paused = type(board) == "table" and board.status == "pausedGuardrail"
	local pause_reason = if is_paused then board.pauseReason else nil
	local eff_policy = navigator.effective_worker_access_policy(nav_cfg, preset)
	local access_label = if eff_policy == "inherit"
		then navigator.resolve_worker_access_label("inherit", access)
		else `Workers: {navigator.access_label(eff_policy)}`

	return {
		nav_id = nav_id,
		title = title,
		project_name = proj_name,
		nav = nav_cfg,
		board = board,
		goal = if type(board) == "table" and type(board.goal) == "string" then board.goal else "",
		wave = if type(board) == "table" and type(board.wave) == "number" then board.wave else nil,
		preset_id = preset_id,
		preset_label = preset_label,
		access_label = access_label,
		navigator_name = navigator.chat_name(nav_chat, nav_cfg),
		avatar_src = avatar_spec.src,
		palette = palette,
		glow = palette.glow,
		accent_color = palette.color,
		accent_hue = navigator.chat_accent_hue(nav_chat, nav_cfg),
		cost = format_usd(api_usage),
		stations = ordered,
		approvals = approvals,
		is_paused = is_paused,
		pause_reason = pause_reason,
		active_count = active_count,
		done_count = done_count,
		total_tasks = #stations,
		chat_count = chat_count,
		has_alert = is_paused or #approvals > 0,
	}
end)

local function is_mission_panel_open(): boolean
	local panel: any = boundary.load("@app/screens/panel")
	return panel ~= nil and panel.is_mission_open ~= nil and (panel.is_mission_open :: any)() == true
end

local function close_redundant_mission_panel()
	local panel: any = boundary.load("@app/screens/panel")
	if panel and panel.is_mission_open and (panel.is_mission_open :: any)() == true and panel.toggle_mission then
		panel.toggle_mission()
	end
end

local function collapse_active_splits()
	local members = table.clone(splits.members:peek())
	if #members < 2 then
		return
	end
	local keep = splits.focused:peek() or members[1]
	for _, mid in members do
		if mid ~= keep then
			splits.close(mid)
		end
	end
end

local function open_worker_beside(nav_id: string, worker_id: string)
	if nav_id == worker_id then
		M.open_chat(worker_id, nav_id)
		return
	end
	M.observatory_open:set(false)
	last_chat_by_nav[nav_id] = worker_id
	worker_to_nav[worker_id] = nav_id
	local members = splits.members:peek()
	if table.find(members, worker_id) then
		splits.focus(worker_id)
		return
	end
	local focused = splits.focused:peek()
	if focused == nav_id and #members < 2 then
		splits.drop(worker_id, nav_id, "right", true)
		return
	elseif focused == worker_id and #members < 2 then
		splits.drop(nav_id, worker_id, "left", false)
		return
	end
	splits.open_many({ nav_id, worker_id }, "columns")
	ui.after(0, function()
		splits.focus(worker_id)
	end)
end

local function close_all_splits_for(nav_id: string, target_id: string, to_orbit: boolean?)
	collapse_active_splits()
	if to_orbit then
		route.open_orbit(target_id)
	else
		route.open_session(target_id)
	end
end

-- Public navigation API for Constellation Rail, Shortcuts, and Observatory cards
function M.is_docked(): boolean
	return false
end

function M.is_observatory_open(): boolean
	return M.active_nav_id:get() ~= nil
		and route.current:get().name == "session"
		and M.observatory_open:get()
end

function M.open_observatory(nav_id: string?, play_startup: boolean?)
	local target = nav_id or M.active_nav_id:peek()
	if target and not streamer.chat_visible_peek(target) then return end
	direct_chat = nil
	if target then
		local cur = route.current:peek()
		if cur.name ~= "session" or cur.session ~= target or cur.orbit ~= true or #splits.members:peek() >= 2 then
			close_all_splits_for(target, target, true)
		end
		seen_navs[target] = true
	end
	close_redundant_mission_panel()
	M.observatory_open:set(true)
	if play_startup then
		startup_nonce:set(startup_nonce:peek() + 1)
	end
end

function M.open_chat(session_id: string, owner_nav_id: string?)
	if not streamer.chat_visible_peek(session_id) then return end
	local cur = route.current:peek()
	local prev_nav = M.active_nav_id:peek()
	local nid = owner_nav_id or prev_nav
	local from_outside_fleet = nid ~= nil and (cur.name ~= "session" or prev_nav ~= nid)
	-- When arriving from Mission Control, the default for a new Navigator
	-- is the orbit. An explicit review request should go straight to chat.
	direct_chat = if session_id == nid and from_outside_fleet then session_id else nil
	if nid then
		last_chat_by_nav[nid] = session_id
		if session_id ~= nid then
			worker_to_nav[session_id] = nid
		end
		seen_navs[nid] = true
	end
	M.observatory_open:set(false)
	if #splits.members:peek() >= 2 then
		collapse_active_splits()
	end
	if nid and from_outside_fleet and streamer.chat_visible_peek(nid) then
		route.open_session_after_orbit(nid, session_id)
	else
		route.open_session(session_id)
	end
end

function M.toggle_observatory()
	local nid = M.active_nav_id:peek()
	if not nid then
		return
	end
	if M.observatory_open:peek() then
		local target = last_chat_by_nav[nid] or nid
		M.open_chat(target, nid)
	else
		M.open_observatory(nid, false)
	end
end

function M.trigger_startup()
	startup_nonce:set(startup_nonce:peek() + 1)
end

local function station_text_color(st: string): string
	if st == "approval" then
		return "$zeron.status.approval"
	elseif st == "failed" then
		return "$danger"
	elseif st == "working" then
		return "$zeron.status.working"
	elseif st == "done" then
		return "$zeron.status.done"
	end
	return "$text.tertiary"
end

-- Ordered as the four ports in Orbits.Links. Only live paths carry signals.
local function station_slot_mode(vm: StationVM?): number
	if not vm then return 0 end
	if vm.state == "approval" then return 3 end
	if vm.state == "planned" then return 4 end
	if vm.state == "failed" then return 5 end
	if vm.can_land then return 2 end
	return 1
end

-- =============================================================================
-- Titlebar controls
-- =============================================================================

local function edit_navigator(nav_id: string)
	local Control: any = boundary.load("@app/screens/shell/mission_control")
	if Control then Control.edit_navigator(nav_id) end
end

local function observatory_avatar(size: (() -> number)?): Node
	return ui.presence(function(): string
		local st = nav_snapshot:get()
		return if st then st.avatar_src else ""
	end, function(src: string): Node
		if src == "" then
			return ds.Icon { name = "star", size = if size then 24 else 12, color = "$accent" }
		end
		if size then
			return NavIdentity.HubPortrait { src = src, size = size, snapshot = nav_snapshot }
		end
		return ui.image {
			src = src, w = 16, h = 16, fit = "cover", rounded = "$radius.full", shrink = 0,
			layer_shader = NavIdentity.PORTRAIT_TINT,
			layer_on = function(): boolean
				local st = nav_snapshot:get()
				return st ~= nil and st.palette.is_custom
			end,
			layer_params = function(): { { number } }
				local st = nav_snapshot:get()
				return if st then NavIdentity.tint_params(st.palette) else {}
			end,
		}
	end)
end

local function return_to_observatory()
	M.open_observatory(nil, false)
end

local function shortcut_tip(label: string, id: string, fallback: string): Node
	return ui.text {
		function(): string
			local combo = if keys.combo then keys.combo(id) else nil
			if combo == "" and keys.customized and keys.customized(id) then return label end
			return `{label} ({ui.shortcut_text(words(combo) or fallback)})`
		end,
		literal = true,
	}
end

M.TitleActions = ui.component(function(): Node
	local size = ds.island.metrics().control
	return ui.show(function(): boolean
		return M.active_nav_id:get() ~= nil
			and route.current:get().name == "session"
			and not M.observatory_open:get()
	end, function(): Node
		return ui.row {
			id = "horizon-title-actions",
			shrink = 0,
			items = "center",
			gap = "$zeron.space.hair",
			-- When viewing a worker chat solo, offer Split with Navigator
			ui.show(function(): boolean
				local nav_id = M.active_nav_id:get()
				local sid = route.chat:get().session
				return nav_id ~= nil and sid ~= nil and sid ~= nav_id and #splits.members:get() < 2
			end, function(): Node
				return ui.button {
					id = "horizon-split-captain",
					h = ui.raw(size, "split with Navigator toggle"),
					px = "$space.2",
					gap = ui.raw(4, "split icon to label gap"),
					shrink = 0,
					items = "center",
					rounded = "$radius.full",
					cursor = "pointer",
					border = 1,
					border_color = "$border.subtle",
					bg = "#00000000",
					color = "$zeron.bar.ink",
					hover = { bg = "$hover", color = "$text.primary" },
					active = { bg = "$pressed" },
					focus = control.ring,
					label = "Split with Navigator",
					tooltip = "Open Navigator beside this worker",
					tooltip_placement = { side = "bottom", align = "center", offset = 6 },
					on_click = function()
						local nav_id = M.active_nav_id:peek()
						local sid = route.chat:peek().session
						if nav_id and sid and sid ~= nav_id then
							open_worker_beside(nav_id, sid)
						end
					end,
					ds.Icon { name = "split-columns", size = 12, color = "$text.tertiary" },
					ui.text {
						"Split",
						literal = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
					},
				}
			end),
			-- When in Split view, offer Solo Navigator
			ui.show(function(): boolean
				return #splits.members:get() >= 2
			end, ds.IconButton {
				id = "horizon-solo-captain",
				icon = "collapse-arrows",
				label = "Solo Navigator",
				tooltip = "Return to solo Navigator view",
				tooltip_side = "bottom",
				w = size,
				h = size,
				tone = "bar",
				on_click = function()
					local st = nav_snapshot:peek()
					if st then
						M.open_chat(st.nav_id, st.nav_id)
					end
				end,
			}),
			-- Tabs replace the breadcrumb, so keep this route back in the actions.
			ui.button {
				id = "horizon-open-observatory", label = "Observatory",
				tooltip = shortcut_tip("Return to Fleet Observatory", "horizon.toggle_deck", "cmd+shift+d"),
				tooltip_placement = { side = "bottom", align = "center", offset = 6 },
				h = size, px = "$space.2", gap = "$space.1", shrink = 0, items = "center",
				cursor = "pointer", rounded = "$radius.full", focus = control.ring,
				border = 1, border_color = "$zeron.tone.accent.edge", bg = "$zeron.tone.accent.wash",
				hover = { border_color = "$accent" }, active = { bg = "$pressed" },
				on_click = return_to_observatory,
				observatory_avatar(),
				ui.text { "Observatory", literal = true, text_size = "$font.size.xs",
					weight = "$font.weight.medium", color = "$text.primary" },
			},
			-- Companion slim Mission Board toggle (only inside Chat view)
			ui.button {
				id = "horizon-open-mission",
				h = ui.raw(size, "mission toggle aligned with titlebar controls"),
				px = "$space.2",
				gap = ui.raw(4, "mission icon to label gap"),
				shrink = 0,
				items = "center",
				rounded = "$radius.full",
				cursor = "pointer",
				border = 1,
				border_color = function(): string
					return if is_mission_panel_open() then "$accent" else "$border.subtle"
				end,
				bg = function(): string
					return if is_mission_panel_open() then "$zeron.tone.accent.wash" else "#00000000"
				end,
				color = function(): string
					return if is_mission_panel_open() then "$text.primary" else "$zeron.bar.ink"
				end,
				hover = { bg = "$hover", color = "$text.primary" },
				active = { bg = "$pressed" },
				focus = control.ring,
				label = "Mission Board",
				tooltip = shortcut_tip("Toggle Mission Board", "horizon.toggle_mission", "cmd+shift+m"),
				tooltip_placement = { side = "bottom", align = "center", offset = 6 },
				on_click = function()
					local panel: any = boundary.load("@app/screens/panel")
					if panel and panel.toggle_mission then
						panel.toggle_mission()
					end
				end,
				ds.Icon { name = "star", size = 11, color = function(): string
					return if is_mission_panel_open() then "$accent" else "$text.tertiary"
				end },
				ui.text {
					"Mission",
					literal = true,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
				},
			},
		}
	end)
end)

-- =============================================================================
-- Full-Page Live 3D Fleet Observatory
-- =============================================================================

-- Read only the tail of the current turn. The host publishes token deltas
-- through draft, and marks the last tool *group* live, not each tool.
local HOVER_SLOT = "horizon-hover"
local TOOL_LABELS: { [string]: string } = {
	exec = "Shell", read = "Read", edit = "Edit", write = "Write", search = "Search",
	glob = "Files", web = "Web", todo = "Plan", agent = "Agent", cloud = "Cloud", git = "Git",
}

local function excerpt(text: string): string
	-- Bound Markdown cleanup even for long pasted code or streaming replies.
	local cut = utf8.offset(text, 513)
	if cut then text = string.sub(text, 1, cut - 1) end
	local s = string.gsub(text, "```[%w_+%.%-]*[ \t]*\r?\n", " ")
	s = string.gsub(s, "`+", "")
	s = string.gsub(s, "%*%*", "")
	s = string.gsub(s, "^%s*#+%s+", "")
	s = string.gsub(s, "%[([^%]]+)%]%([^%)]+%)", "%1")
	return Quote.excerpt(redact.text(s), 210)
end

local function latest_reply(messages: any): any
	for i = messages:len(), 1, -1 do
		local m = messages:at(i)
		if m.role == "assistant" then return m end
		-- Don't present a previous turn's work as the current assignment.
		if m.role == "user" and not m.human_only then break end
	end
	return nil
end

local function latest_activity(m: any): (string?, any, boolean)
	local text: string? = nil
	local step, live = nil :: any, false
	local function tools(list: { any }, active: boolean)
		for i = #list, 1, -1 do
			local tool = list[i]
			if tool.kind == "thought" then
				text = text or words(tool.call)
			elseif not step then
				step, live = tool, active and i == #list
			end
			if text and step then break end
		end
	end
	local function scan(blocks: { any })
		for i = #blocks, 1, -1 do
			local b = blocks[i]
			if b.kind == "text" then text = text or words(b.text) end
			if b.blocks then scan(b.blocks) end
			if b.tools then tools(b.tools, b.live == true) end
			if text and step then break end
		end
	end
	if m.blocks then
		scan(m.blocks)
	elseif m.runs and #m.runs > 0 then
		-- Long finished replies keep their blocks in the host. Read only the last run.
		local ok, tail = pcall(ui.call_sync, "chat.reply_run", { id = m.id, key = m.runs[#m.runs].key })
		if ok and type(tail) == "table" then scan(tail) end
	end
	if not step and m.tools then tools(m.tools, m.streaming == true) end
	return text or words(m.text), step, live
end

local function tool_step(tool: any, live: boolean): (string, string, string)
	local state = tool.status or (tool.subagent and tool.subagent.status)
	local failed = tool.failed or state == "failed" or (tool.exit_code and tool.exit_code ~= 0)
	local running = state == "running" or tool.live or (live and state == nil and tool.exit_code == nil)
	local name = words(tool.name) or (if tool.verb == "Used" then "Tool" else TOOL_LABELS[tool.kind])
		or words(tool.verb) or words(tool.title) or "Tool"
	local target = words(tool.target) or words(tool.command) or words(tool.path) or words(tool.summary)
		or (tool.subagent and words(tool.subagent.title)) or words(tool.call)
	local detail = if target then `{name} · {target}` else name
	return Quote.excerpt(redact.text(detail), 120),
		if failed then "Failed" elseif running then "Running" else "Done",
		if failed then "$danger" elseif running then "$zeron.status.working" else "$success"
end

local function activity(vm: StationVM): any
	local lane = lanes.view(HOVER_SLOT)
	local session = lane.session:get()
	local cid = vm.chat_id
	local visible = not cid or streamer.chat_visible(cid)
	-- Lane replacement and a station reorder can coincide. Never show a
	-- different worker's data, even for a frame while the new lane connects.
	if not visible or not cid or not session or session.id ~= cid or session.state == "loading"
		or session.state == "missing" or session.state == "deleted" or session.state == "revoked" then
		session = nil
	end
	local m = if session then latest_reply(lane.messages) else nil
	local ask = if session then session.ask else nil
	local prompt = request_text(ask)
	if vm.state == "approval" and cid then
		prompt = prompt or request_text(child_ask_details:get()[cid]) or vm.sublabel
	end
	local snippet, tool, live = nil :: string?, nil :: any, false
	if m then snippet, tool, live = latest_activity(m) end
	local step, result, color = "", "", ""
	if tool then
		step, result, color = tool_step(tool, live and not prompt and session.running ~= false)
		-- A finished task's summary supersedes its last successful tool call.
		if (vm.state == "done" or vm.state == "cancelled") and result == "Done" then step = "" end
	end
	local model = (session and words(session.model_label)) or (m and words(m.model))
	if not model then
		local raw = (session and words(session.model)) or vm.model
		if raw then model = string.gsub(raw, "^[^/]+/", "") end
	end
	local label = if ask then (if ask.kind == "approval" then "Approval pending" else "Input needed") else vm.sublabel
	local since = if vm.state == "working" and (not session or session.running ~= false)
		then vm.since or (if m and m.streaming then m.started else nil) else nil
	local updated = vm.updated or (if m and m.started then m.started + (m.worked or 0) else nil)
	local summary = excerpt(snippet or vm.snippet or "")
	if summary == "" and not prompt and step == "" and session and session.state == "offline" then
		summary = "Chat offline"
	end
	return {
		title = if visible then vm.title else "Worker",
		mark = (session and harness_to_mark(session.harness)) or vm.mark,
		identity = if visible and model then `{vm.role} · {model}` else vm.role,
		label = label, color = station_text_color(if prompt then "approval" else vm.state),
		branch = if visible then redact.text(vm.branch or (session and session.branch) or "") else "",
		added = vm.added or 0, removed = vm.removed or 0,
		at = since or updated, elapsed = since ~= nil,
		step = step, result = result, step_color = color,
		prompt = if prompt and visible then Quote.excerpt(redact.text(prompt), 160) else "",
		snippet = if visible then summary else "Hidden in Streamer Mode",
		streaming = if m and m.streaming then m.id else nil,
	}
end

local function change_counts(current: () -> StationVM?): Node
	local function added(): number
		local vm = current()
		return if vm then vm.added or 0 else 0
	end
	local function removed(): number
		local vm = current()
		return if vm then vm.removed or 0 else 0
	end
	return ui.show(function() return added() > 0 or removed() > 0 end, function(): Node
		return ui.row {
			items = "center", shrink = 0, gap = "$space.1",
			ui.text { function() return `+{added()}` end, literal = true, tabular = true, text_size = "$font.size.xs", color = "$success" },
			ui.text { function() return `−{removed()}` end, literal = true, tabular = true, text_size = "$font.size.xs", color = "$danger" },
		}
	end)
end

-- Keep one layout for the Inspector and hover preview. On a short map,
-- keep the live step or question visible ahead of secondary details.
local function activity_block(current: () -> StationVM?, room: (() -> number)?): Node
	local first = current()
	if not first then return ui.div {} end
	local info = ui.computed(function() return activity(current() or first) end)
	-- Draft tokens update only this line, without rereading tools or the message.
	local latest = ui.computed(function(): string
		local a = info:get()
		if a.streaming then
			local draft = lanes.view(HOVER_SLOT).draft:get()
			if draft and draft.id == a.streaming then
				local text = words(draft.thought_text) or words(draft.part_text) or words(draft.text)
				if text then return words(excerpt(text)) or a.snippet end
			end
		end
		return a.snippet
	end)
	local function space(): number return if room then room() else math.huge end
	local function has_prompt(): boolean return info:get().prompt ~= "" end
	local function has_step(): boolean return not has_prompt() and info:get().step ~= "" end
	local function preview_text(): string
		-- A small marker has no title of its own. If the preview cannot fit
		-- its header, use the available lines to identify the task.
		return if space() < 108 then info:get().title else latest:get()
	end
	local function snippet(text: () -> string, lines: () -> number, color: string, mono: boolean?): Node
		local box = ui.ref()
		-- An ellipsis belongs at a whole word on the last visible line. The
		-- source is already bounded, including for very long streaming text.
		local function fitted(): string
			local s, width, height = text(), box.width or 0, 17 * lines()
			if width <= 0 or s == "" then return s end
			local style = {
				size = ui.theme.get(if mono then "font.size.xs" else "font.size.sm"),
				font = if mono then ui.theme.get("font.mono") else nil, line_height = 17, max_w = width,
			}
			if ui.measure_text(s, style).h <= height then return s end
			local lo, hi = 1, utf8.len(s) or 1
			while lo < hi do
				local mid = math.ceil((lo + hi) / 2)
				if ui.measure_text(Quote.excerpt(s, mid), style).h <= height then lo = mid else hi = mid - 1 end
			end
			return Quote.excerpt(s, lo)
		end
		return ui.div {
			ref = box, w_full = true, overflow = "hidden",
			max_h = function(): number return ui.raw(17 * lines(), "whole lines of worker activity") end,
			ui.text {
				fitted, literal = true, wrap = true, w_full = true, shrink = 0,
				font = if mono then "$font.mono" else nil, text_size = if mono then "$font.size.xs" else "$font.size.sm",
				line_height = ui.raw(17, "worker preview leading"), color = color,
			},
		}
	end
	return ui.column {
		w_full = true, min_w = 0, gap = if room then ui.raw(6, "worker preview rows") else "$space.3",
		ui.show(function() return space() >= 108 end, function(): Node
			return ui.row {
				w_full = true, min_w = 0, items = "center", gap = "$space.2",
				ui.div {
					w = 28, h = 28, shrink = 0, bg = "$hover", rounded = "$radius.md", items = "center", justify = "center",
					ui.presence(function(): string return info:get().mark or "" end, function(mark: string): Node
						if mark == "" then return ds.Icon { name = "chat-round-line", size = 15, color = "$text.secondary" } end
						return ds.Mark { name = mark :: any, size = 16, bare = true }
					end),
				},
				ui.column {
					grow = 1, basis = 0, min_w = 0, gap = "$space.1",
					ui.text {
						function() return info:get().title end, literal = true, w_full = true,
						truncate = room ~= nil, wrap = room == nil,
						text_size = if room then "$font.size.sm" else "$font.size.md",
						weight = "$font.weight.semibold", color = "$text.primary",
					},
					ui.text {
						function() return info:get().identity end, literal = true, w_full = true, truncate = true,
						text_size = "$font.size.xs", color = "$text.secondary",
					},
				},
				if room then ui.row {
					shrink = 0, items = "center", gap = "$space.1",
					ui.div { w = 6, h = 6, rounded = "$radius.full", bg = function() return info:get().color end },
					ui.text {
						function() return info:get().label end, literal = true, truncate = true,
						max_w = ui.raw(108, "reserve room for the title"),
						text_size = "$font.size.xs", color = function() return info:get().color end,
					},
				} else nil,
			}
		end),
		ui.show(has_prompt, function(): Node
			return ui.div {
				w_full = true, px = "$space.2", py = "$space.1",
				rounded = "$radius.md", bg = "$zeron.tone.warning.wash",
				snippet(function() return info:get().prompt end, function()
					return if space() >= 120 then 2 else 1
				end, "$zeron.status.approval"),
			}
		end),
		ui.show(has_step, function(): Node
			return ui.row {
				w_full = true, min_w = 0, items = "center", gap = "$space.2",
				ui.div {
					shrink = 0, px = "$space.2", py = "$space.1", rounded = "$radius.full", bg = "$hover",
					ui.text {
						function() return info:get().result end, literal = true, text_size = "$font.size.xs",
						weight = "$font.weight.medium", color = function() return info:get().step_color end,
					},
				},
				ui.div {
					grow = 1, min_w = 0, basis = 0,
					snippet(function() return info:get().step end, function()
						return if space() >= 120 then 2 else 1
					end, "$text.primary", true),
				},
			}
		end),
		ui.show(function()
			return preview_text() ~= "" and ((not has_prompt() and not has_step()) or space() >= 150)
		end, function(): Node
			return snippet(preview_text, function()
				if not room then return 5 end
				return if space() >= 216 then 3 elseif space() >= 72 then 2 else 1
			end, if room then "$text.primary" else "$text.secondary")
		end),
		ui.show(function()
			local a = info:get()
			return space() >= 180 and (a.branch ~= "" or a.at ~= nil or (room ~= nil and (a.added > 0 or a.removed > 0)))
		end, function(): Node
			return ui.row {
				w_full = true, min_w = 0, items = "center", gap = "$space.1",
				ui.show(function() return info:get().branch ~= "" end,
					ds.Icon { name = "git-branch", size = 12, color = "$text.tertiary" }),
				ui.text {
					function() return info:get().branch end, min_w = 0, grow = 1, basis = 0, literal = true, truncate = true,
					tooltip = if room then nil else ui.text {
						function() return info:get().branch end, literal = true, wrap = true, max_w = ui.raw(320, "branch name"),
					},
					text_size = "$font.size.xs", color = "$text.secondary",
				},
				if room then change_counts(current) else nil,
				ui.text {
					function()
						local a = info:get()
						if not a.at or a.at <= 0 then return "" end
						local age = status.since(a.at)
						if not a.elapsed then return if age < 60 then "Just now" else `{status.ago(age)} ago` end
						return if age < 60 then "<1m elapsed" else `{status.ago(age)} elapsed`
					end,
					shrink = 0, literal = true, text_size = "$font.size.xs", tabular = true, color = "$text.tertiary",
				},
			}
		end),
		if room then ui.show(function() return space() >= 200 end, function(): Node
			return ui.text {
				function(): string
					if has_prompt() then return "Click to review" end
					return if (current() or first).chat_id then "Click to message · Double-click to open" else "Click to inspect"
				end,
				w_full = true, truncate = true, literal = true, text_size = "$font.size.xs", color = "$text.tertiary",
			}
		end) else nil,
	}
end

local WorkerCard = ui.component(function(props: {
	size: (() -> { w: number, h: number })?,
	port: number?,
	hover: ((string, boolean) -> ())?,
	picked: State<string>,
	inspect: (string) -> (),
	enter: () -> boolean,
	vm: () -> StationVM?,
	nav_id: () -> string,
}): Node
	local busy = ui.use_state(false)
	local function cur(): StationVM?
		return props.vm()
	end

	return ui.presence(function(): string
		local vm = cur()
		return if vm then vm.id else ""
	end, function(tid: string): Node
		if tid == "" then
			-- Don't count an absent worker when spacing the column.
			return ui.div { absolute = true }
		end
		local function do_land()
			local vm = cur()
			local nid = props.nav_id()
			if not vm or not vm.can_land or busy:peek() then
				return
			end
			busy:set(true)
			navigator.mission_land(nid, vm.id):after(function()
				busy:set(false)
				toast.show { title = `Landed {vm.title}`, tone = "success" }
			end, function(err: any)
				busy:set(false)
				toast.show { title = `Could not land: {err_message(err)}`, tone = "danger" }
			end)
		end

		local function do_cancel()
			local vm = cur()
			local nid = props.nav_id()
			if not vm or not vm.can_cancel or busy:peek() then
				return
			end
			busy:set(true)
			navigator.mission_cancel(nid, vm.id):after(function()
				busy:set(false)
				toast.show { title = `Discarded {vm.title}`, tone = "info" }
			end, function(err: any)
				busy:set(false)
				toast.show { title = `Could not discard: {err_message(err)}`, tone = "danger" }
			end)
		end

		local function open_worker()
			local vm = cur()
			if vm and vm.id == tid and vm.chat_id and props.enter() then
				M.open_chat(vm.chat_id, props.nav_id())
			end
		end
		local function status(): string
			local vm = cur()
			return if vm then station_text_color(vm.state) else "$text.tertiary"
		end
		local function compact(): Node
			local size = assert(props.size)
			local function marker(): boolean
				local box = size()
				return box.w < 68 or box.h < 38
			end
			local function detailed(): boolean
				return size().w >= 180 and not marker()
			end
			local function hover(inside: boolean)
				if props.hover then props.hover(tid, inside) end
			end
			ui.on_cleanup(function() hover(false) end)
			return ui.row {
				id = if (props.port or 0) <= 4 then `horizon-station-{tid}` else `horizon-orbit-extra-{tid}`,
				w_full = true, h_full = true, min_w = 0, items = "center", justify = "center",
				px = function() return if marker() then 0 else "$space.2" end,
				gap = "$space.2", rounded = "$radius.xl", border = 1,
				bg = "$surface.raised", cursor = "grab", overflow = "hidden",
				border_color = function(): string
					local vm = cur()
					if props.picked:get() == tid then return "$accent" end
					return if vm and vm.state == "approval" then "$zeron.tone.warning.edge" else "$border"
				end,
				hover = { border_color = "$accent" },
				on_hover = hover,
				focus = control.ring, focusable = true, label = function(): string
					local vm = cur()
					return if vm then `{vm.title} · {vm.sublabel}` else ""
				end,
				on_press = function() end,
				on_release = function() end,
				on_click = function() props.inspect(tid) end,
				on_double_click = open_worker,
				on_key = function(e): boolean
					if e.key == "Enter" then
						open_worker()
						return true
					elseif e.key == " " then
						props.inspect(tid)
						return true
					end
					return false
				end,
				ui.show(function() return marker() or detailed() end, function(): Node
					return ui.div {
						w = 28, h = 28, relative = true,
						rounded = "$radius.md", bg = "$hover", shrink = 0,
						justify = "center", items = "center",
						ui.show(marker, function(): Node
							return ui.div { absolute = true, top = 1, right = 1, w = 5, h = 5, rounded = "$radius.full", bg = status }
						end),
						ui.presence(function(): string
							local vm = cur()
							return if vm and vm.mark then vm.mark else ""
						end, function(mark: string): Node
							if mark == "" then return ds.Icon { name = "chat-round-line", size = 14, color = status } end
							return ds.Mark { name = mark :: any, size = 15, bare = true }
						end),
					}
				end),
				ui.show(function() return not marker() end, function(): Node
					return ui.column {
						min_w = 0, grow = 1, basis = 0, gap = "$space.1",
						ui.text {
							function(): string
								local vm = cur()
								return if vm then vm.title else ""
							end,
							literal = true, w_full = true, truncate = true,
							lines = function() return if size().h >= 58 then 2 else 1 end,
							line_height = ui.raw(16, "two lines on a full-size station"),
							text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.primary",
						},
						ui.row {
							w_full = true, min_w = 0, items = "center", gap = "$space.1",
							ui.div { w = 5, h = 5, shrink = 0, rounded = "$radius.full", bg = status },
							ui.text {
								function(): string
									local vm = cur()
									if not vm then return "" end
									return if vm.can_land and vm.state ~= "approval" then "Ready" else vm.sublabel
								end,
								literal = true, truncate = true, min_w = 0, grow = 1,
								text_size = "$font.size.xs", color = "$text.secondary",
							},
							ui.show(function(): boolean
								local vm = cur()
								return detailed() and vm ~= nil and vm.state ~= "approval"
							end, function() return change_counts(cur) end),
						},
					}
				end),
				ui.show(function(): boolean
					local vm = cur()
					return vm ~= nil and vm.can_land and not marker()
				end, function(): Node
					return ds.IconButton {
						id = `horizon-station-land-{tid}`, icon = "check-circle", label = "Land into main",
						size = "sm", disabled = busy, on_click = do_land,
					}
				end),
			}
		end
		local card_body = if props.port then compact() else ui.column {
			id = `horizon-inspected-{tid}`,
			w_full = true,
			min_w = 0, gap = "$space.3",
			cursor = function(): string
				local vm = cur()
				return if vm and vm.chat_id then "pointer" else "default"
			end,
			focus = control.ring,
			on_click = function()
				local vm = cur()
				local nid = props.nav_id()
				if vm and vm.chat_id then
					M.open_chat(vm.chat_id, nid)
				end
			end,
			activity_block(cur, nil),
			ui.show(function(): boolean
				local vm = cur()
				return vm ~= nil and vm.state == "approval"
			end, function(): Node
				return ds.Button {
					id = `horizon-station-approve-{tid}`, tone = "primary", size = "sm", w_full = true,
					on_click = open_worker, "Review request",
				}
			end),
			ui.show(function(): boolean
				local vm = cur()
				return vm ~= nil and vm.can_land
			end, function(): Node
				return ds.Button {
					id = `horizon-inspected-land-{tid}`, tone = "primary", size = "sm", w_full = true,
					disabled = busy, on_click = do_land, "Land into main",
				}
			end),
		}

		return ContextMenu {
			w_full = true, h_full = if props.port then true else nil,
			items = function(): { ContextMenu.Entry }
				local vm = cur()
				local nid = props.nav_id()
				local entries: { ContextMenu.Entry } = {}
				if vm and vm.chat_id then
					table.insert(entries, {
						icon = "chat-round-line",
						label = "Open worker chat",
						on_select = function()
							if vm.chat_id then
								M.open_chat(vm.chat_id, nid)
							end
						end,
					})
					table.insert(entries, {
						icon = "split-columns",
						label = "Split beside Navigator",
						on_select = function()
							if vm.chat_id then
								open_worker_beside(nid, vm.chat_id)
							end
						end,
					})
				end
				if vm and vm.can_land then
					table.insert(entries, {
						icon = "check-circle",
						label = "Land into main",
						on_select = do_land,
					})
				end
				if vm and vm.can_cancel then
					if #entries > 0 then
						table.insert(entries, { separator = true })
					end
					table.insert(entries, {
						icon = "trash",
						label = "Discard task",
						danger = true,
						on_select = do_cancel,
					})
				end
				return entries
			end,
			card_body,
		}
	end, { w_full = true, h_full = if props.port then true else nil })
end)

M.Observatory = ui.component(function(): Node
	local field_ref = ui.ref()
	local cap_shader_ref = ui.ref()
	local pane = ui.ref()
	local input_ref = ui.ref()
	local input_focused = ui.use_state(false)

	local alert_pop_open = ui.use_state(false)
	local landed_pop_open = ui.use_state(false)
	local overflow_pop_open = ui.use_state(false)
	local cap_hovered = ui.use_state(false)
	local captain_selected = ui.use_state(false)
	local drafts_by_chat: { [string]: string } = {}
	local busy = ui.use_state(false)

	local last_nav_seen: string? = nil

	-- Keep Observatory state synced to the route (including Back/Forward history)
	-- and give a fresh Navigator a longer opening sweep. Controls stay available.
	ui.effect(function()
		local nav_id = M.active_nav_id:get()
		local rc = route.chat:get()
		local sid = rc.session
		if not nav_id then
			last_nav_seen = nil
			return
		end
		local switched = nav_id ~= last_nav_seen
		local explicit_chat = sid == direct_chat
		direct_chat = nil
		if rc.orbit == true then
			last_nav_seen = nav_id
			if #splits.members:peek() >= 2 then
				collapse_active_splits()
			end
			close_redundant_mission_panel()
			if not M.observatory_open:peek() then
				M.observatory_open:set(true)
			end
			local msgs = chat_store.messages:peek()
			local st = nav_snapshot:peek()
			local is_brand_new = switched
				and not seen_navs[nav_id]
				and (not msgs or #msgs == 0)
				and (not st or st.total_tasks == 0)
			seen_navs[nav_id] = true
			if is_brand_new and not motion.reduced() then
				startup_nonce:set(startup_nonce:peek() + 1)
			end
		else
			if switched and sid == nav_id and not explicit_chat and not route.from_history() then
				if route.current:peek().name == "session" then
					route.open_orbit(nav_id, true)
					return
				end
			end
			last_nav_seen = nav_id
			seen_navs[nav_id] = true
			last_chat_by_nav[nav_id] = sid or nav_id
			if M.observatory_open:peek() then
				M.observatory_open:set(false)
			end
		end
	end)

	local startup_seen = startup_nonce:peek()
	local shown_nav: string? = nil
	ui.effect(function()
		local n = startup_nonce:get()
		local el = cap_shader_ref:get()
		local nav = M.active_nav_id:get()
		if not el or not nav then
			shown_nav = nil
			cap_hovered:set(false)
			return
		end
		if motion.reduced() then
			anime.utils.set(el, { shaderParam10 = 1, shaderParam11 = 0 })
			local chart = field_ref:get()
			if chart then anime.utils.set(chart, { shaderParam3 = 0 }) end
		elseif shown_nav ~= nav or n ~= startup_seen then
			anime.animate(el, {
				shaderParam10 = { 0, 1 },
				duration = if n ~= startup_seen then 1200 else 840,
				ease = "linear",
			})
		end
		shown_nav = nav
		startup_seen = n
	end)

	local function dispatch_wave()
		if motion.reduced_now() then return end
		local chart, hub = field_ref:peek(), cap_shader_ref:peek()
		if chart then
			anime.animate(chart, { shaderParam3 = { 0, 1 }, duration = 980, ease = "linear" })
		end
		if hub then
			anime.animate(hub, { shaderParam11 = { 0, 1 }, duration = 620, ease = "outQuad" })
		end
	end

	-- Close approval popover automatically when alerts clear
	ui.effect(function()
		local st = nav_snapshot:get()
		if (not st or not st.has_alert) and alert_pop_open:peek() then
			alert_pop_open:set(false)
		end
	end)

	-- The four primary stations carry live traffic. Use remaining seats for
	-- more workers, then completed chats. The lists retain every task.
	local layout_vm = ui.computed(function()
		local st = nav_snapshot:get()
		local live: { StationVM } = {}
		local landed: { StationVM } = {}
		local seats: { StationVM } = {}
		local overflow: { StationVM } = {}
		if st then
			for _, vm in st.stations do
				if vm.state == "done" or vm.state == "cancelled" then
					table.insert(landed, vm)
				else
					table.insert(live, vm)
					if #live > 4 then table.insert(overflow, vm) end
					if #seats < 8 then table.insert(seats, vm) end
				end
			end
			for _, vm in landed do
				if #seats >= 8 then break end
				if vm.chat_id then table.insert(seats, vm) end
			end
		end
		return { live = live, overflow = overflow, landed = landed, seats = seats }
	end)

	local function nav_id_getter(): string
		local st = nav_snapshot:get()
		return if st then st.nav_id else ""
	end
	local function count(): number
		return #layout_vm:get().seats
	end
	local axis = Orbits.axis(field_ref, nav_id_getter, function()
		return layout_vm:get().seats
	end, function()
		local st = nav_snapshot:get()
		return if st then st.board else nil
	end)
	local cap_visible = Orbits.clock(cap_shader_ref, 60, function(): boolean return count() == 0 end)
	local function selected(): StationVM?
		local tid = axis.pick:get()
		if tid ~= "" then
			for _, vm in layout_vm:get().seats do
				if vm.id == tid then return vm end
			end
		end
		return nil
	end
	-- Closing the inspector would move the hub out from under the second
	-- click. Hold its space for the same interval as axis.inspect.
	local inspector_gap = ui.use_state(0)
	local function select_captain()
		if axis.pick:peek() ~= "" and pane.width and field_ref.width then
			inspector_gap:set(math.max(0, pane.width - field_ref.width))
			ui.after(255, function() inspector_gap:set(0) end)
		end
		axis.select("")
		captain_selected:set(true)
	end
	local function dismiss_selection()
		local el = input_ref:peek()
		if el and input_focused:peek() then el:blur() end
		captain_selected:set(false)
		axis.select("")
	end
	-- Wait for axis.inspect to commit the click before moving the map under
	-- the pointer. A double-click or a drag can cancel a pending inspection.
	ui.effect(function()
		if axis.pick:get() ~= "" then captain_selected:set(false) end
	end)
	local target = ui.computed(function(): ComposerTarget?
		local st = nav_snapshot:get()
		if not st then return nil end
		if captain_selected:get() then
			return { chat_id = st.nav_id, name = words(st.navigator_name) or "Navigator", navigator = true }
		end
		local vm = selected()
		if vm and vm.chat_id and streamer.chat_visible(vm.chat_id) then
			return { chat_id = vm.chat_id, name = vm.title, mark = vm.mark, navigator = false }
		end
		return nil
	end)
	local function focus_composer()
		if not target:peek() then select_captain() end
		ui.after(0, function()
			local el = input_ref:peek()
			if el then el:focus() end
		end)
	end
	local function blocked(): boolean
		return input_focused:peek() or alert_pop_open:peek() or overflow_pop_open:peek() or landed_pop_open:peek()
	end
	local travel = Travel.navigation(nav_id_getter, function(id: string)
		M.open_observatory(id, false)
	end, function(): boolean
		return blocked() or axis.held:peek() or #splits.members:peek() > 1
	end)
	local entering = ui.use_state(0)
	local was_open = false
	ui.effect(function()
		local shown = M.is_observatory_open()
		local level = motion.level()
		if shown ~= was_open then dismiss_selection() end
		if not shown or level == 0 then
			travel.reset(shown)
			anime.utils.remove(entering)
			entering:set(0)
		elseif not was_open then
			anime.animate(entering, { value = { 1, 0 }, duration = if level == 2 then 490 else 330, ease = "out(3)" })
		end
		was_open = shown
	end)
	ui.on_cleanup(function() anime.utils.remove(entering) end)
	local function handle_key(e: KeyEvent): boolean
		if e.key == "Escape" and not (e.shift or e.alt or e.cmd or e.ctrl or e.meta)
			and (captain_selected:peek() or axis.pick:peek() ~= "") then
			dismiss_selection()
			return true
		end
		if blocked() then return false end
		if e.alt and not e.shift and (e.key == "ArrowLeft" or e.key == "ArrowRight") then
			return e["repeat"] or travel.step(if e.key == "ArrowLeft" then -1 else 1)
		end
		return axis.key(e)
	end
	local handlers = { key = handle_key, focus_composer = focus_composer }
	orbit = handlers
	ui.on_cleanup(function()
		if orbit == handlers then orbit = nil end
	end)
	local function hub_size(): number
		return ui.raw(axis.layout:get().diameter, "Navigator compass diameter")
	end
	local function portrait_size(): number
		local l = axis.layout:get()
		return ui.raw(l.diameter * (if l.count == 0 then 90 / 256 else 0.63), "full portrait inside the orbit")
	end

	local function captain_hub(): Node
		local function open_navigator()
			local st = nav_snapshot:peek()
			if st and axis.enter() then M.open_chat(st.nav_id, st.nav_id) end
		end
		local function menu(): { ContextMenu.Entry }
			local st = nav_snapshot:peek()
			if not st then return {} end
			return {
				{ label = "Open Navigator chat", icon = "chat-round-line", on_select = function()
					M.open_chat(st.nav_id, st.nav_id)
				end },
				{ label = "Rename & color…", icon = "pen", on_select = function()
					edit_navigator(st.nav_id)
				end },
			}
		end
		return ContextMenu {
			shrink = 0, items = menu,
			ui.button {
				id = "horizon-obs-captain",
				w = hub_size, h = hub_size, shrink = 0, relative = true,
				items = "center", justify = "center", rounded = "$radius.full",
				cursor = "pointer", bg = "#00000000", focus = control.ring,
				label = "Message Navigator", tooltip = "Click to message · Double-click to open",
				tooltip_placement = { side = "bottom", align = "center", offset = 6 },
				on_hover = function(inside: boolean) cap_hovered:set(inside) end,
				on_click = function()
					if axis.enter() then select_captain() end
				end,
				on_double_click = open_navigator,
				on_key = function(e): boolean
					if e.key == "Enter" then
						open_navigator()
						return true
					elseif e.key == " " then
						select_captain()
						return true
					end
					return false
				end,
				outline = function(): number return if captain_selected:get() then 1 else 0 end,
				outline_color = "$accent",
				ui.column {
					items = "center", justify = "center", w_full = true,
					y = function(): number return if count() == 0 then 0 else -8 end,
					ui.presence(nav_id_getter, function(id: string): Node
						return ui.div {
							w = portrait_size, h = portrait_size, pointer_events = "none",
							Travel.portrait(id, "horizon-hub-portrait", observatory_avatar(portrait_size)),
						}
					end),
				},
				ui.div {
					id = "horizon-instrument", ref = cap_shader_ref,
					absolute = true, left = 0, right = 0, top = 0, bottom = 0,
					pointer_events = "none", aria_hidden = true, bg_shader = Orbits.instrument,
					shader_params = { { 0.24, 0.85, 1, 0 }, "$text.primary", { 0, 0, 1, 0 }, {} },
					on_visible = cap_visible,
				},
				-- Keep the name below the animated rings for an empty fleet
				-- and just beneath the portrait inside a populated hub.
				ui.text {
					function(): string
						local st = nav_snapshot:get()
						return if st then st.navigator_name else "Navigator"
					end,
					absolute = true, left = "12.5%", w = "75%", align = "center",
					top = function(): number
						local l = axis.layout:get()
						return ui.raw(if l.count == 0 then l.diameter + 2 else l.diameter * 0.79 - 8, "Navigator label")
					end,
					literal = true, text_size = "$font.size.sm", weight = "$font.weight.semibold",
					color = "$text.primary", truncate = true, pointer_events = "none",
				},
			},
		}
	end

	-- Leave the theme's entire RGBA vector to the theme resolver. The
	-- Navigator's status occupies separate slots, including on initial mount.
	ui.effect(function()
		local st = nav_snapshot:get()
		local chart, hub = field_ref:get(), cap_shader_ref:get()
		if not st then return end
		local g = st.palette.glow
		if chart then
			anime.utils.set(chart, { shaderParam0 = g[1], shaderParam1 = g[2], shaderParam2 = g[3] })
		end
		if hub then
			anime.utils.set(hub, {
				shaderParam0 = g[1], shaderParam1 = g[2], shaderParam2 = g[3],
				shaderParam3 = if st.active_count > 0 then 1 else 0,
				shaderParam9 = if st.has_alert then 1 else 0,
				shaderParam12 = if count() > 0 then 1 else 0,
			})
		end
	end)
	ui.effect(function()
		local hub = cap_shader_ref:get()
		local over = cap_hovered:get()
		if not hub then return end
		if motion.reduced() then
			anime.utils.set(hub, { shaderParam8 = 0 })
		else
			anime.animate(hub, { shaderParam8 = if over then 1 else 0, duration = 220, ease = "outCubic" })
		end
	end)

	local function approve_primary()
		local st = nav_snapshot:peek()
		if not st or busy:peek() then
			return
		end
		if st.is_paused then
			local _, patch = guardrail_action(st.pause_reason)
			busy:set(true)
			navigator.mission_resume(st.nav_id, patch):after(function()
				busy:set(false)
				alert_pop_open:set(false)
				toast.show { title = "Mission resumed", tone = "success" }
			end, function(err: any)
				busy:set(false)
				toast.show { title = `Could not resume: {err_message(err)}`, tone = "danger" }
			end)
			return
		end
		local first = st.approvals[1]
		if not first then
			return
		end
		if first.is_approval and first.req_id ~= "" then
			chat_store.approve(first.child_id, first.req_id, "once")
			alert_pop_open:set(false)
			toast.show { title = `Approved {first.title}`, tone = "success" }
		else
			alert_pop_open:set(false)
			M.open_chat(first.child_id, st.nav_id)
		end
	end

	local function deny_secondary()
		local st = nav_snapshot:peek()
		if not st or busy:peek() then
			return
		end
		if st.is_paused then
			busy:set(true)
			navigator.mission_stop(st.nav_id):after(function()
				busy:set(false)
				alert_pop_open:set(false)
				toast.show { title = "Mission stopped", tone = "info" }
			end, function(err: any)
				busy:set(false)
				toast.show { title = `Could not stop: {err_message(err)}`, tone = "danger" }
			end)
			return
		end
		local first = st.approvals[1]
		if not first then
			return
		end
		if first.is_approval and first.req_id ~= "" then
			chat_store.deny(first.child_id, first.req_id)
			alert_pop_open:set(false)
			toast.show { title = `Denied {first.title}`, tone = "info" }
		else
			alert_pop_open:set(false)
			M.open_chat(first.child_id, st.nav_id)
		end
	end

	-- A chat change gets its own input (including its undo history). Keep only
	-- the unsent text while that chat is off screen.
	local function composer(chat_id: string): Node
		local draft = ui.use_state(drafts_by_chat[chat_id] or "")
		ui.on_cleanup(function()
			drafts_by_chat[chat_id] = if draft:peek() ~= "" then draft:peek() else nil
			input_focused:set(false)
		end)
		local function name(): string
			local t = target:get()
			return if t then t.name else ""
		end
		local function placeholder(): string
			local t = target:get()
			local mission = t and t.navigator and count() == 0
			local hint = if mission then `Describe the mission for {name()}…` else `Message {name()}…`
			-- Long task names are already in the recipient chip. Keep the field
			-- on one line even when a split or sidebar leaves very little space.
			local room = (input_ref.width or 300) - 8
			local style = { size = ui.theme.get("font.size.md") }
			if ui.measure_text(hint, style).w <= math.min(room, 220) then return hint end
			return if mission and room >= 180 then "Describe the mission…" else "Message…"
		end
		local function empty(): boolean
			return not string.find(draft:get(), "%S")
		end
		local function submit()
			local t = target:peek()
			if not t or t.chat_id ~= chat_id or not streamer.chat_visible_peek(chat_id) then return end
			local text = string.match(draft:peek(), "^%s*(.-)%s*$") or ""
			if text == "" then return end
			draft:set("")
			if t.navigator then dispatch_wave() end
			chat_store.send({ session = chat_id, text = text }):after(function()
				toast.show { title = `Sent to {t.name}`, tone = "success" }
			end, function(err: any)
				toast.show { title = `Could not send: {err_message(err)}`, tone = "danger" }
			end)
		end
		return ui.row {
			w_full = true, px = "$space.4", pb = "$space.4", justify = "center",
			ui.row {
				id = "horizon-obs-composer",
				w_full = true, max_w = ui.raw(620, "observatory floating composer max width"),
				h = ui.raw(44, "observatory floating composer height"),
				px = "$space.2", gap = "$space.2", items = "center",
				rounded = "$radius.xl", bg = "$surface.overlay", border = 1,
				border_color = function(): string
					return if input_focused:get() then "$accent" else "$border"
				end,
				on_mount = function(el: Element)
					if not motion.reduced() then
						anime.animate(el, { opacity = { 0, 1 }, y = { 4, 0 }, duration = 125, ease = "out(3)" })
					end
				end,
				ui.row {
					id = "horizon-obs-target", items = "center", gap = "$space.1",
					rounded = "$radius.md", bg = "$hover",
					h = 28, px = "$space.2", min_w = 0, shrink = 0,
					max_w = function()
						return ui.raw(math.clamp((pane.width or 900) * 0.3, 72, 192), "composer recipient")
					end,
					tooltip = ui.text { name, literal = true, wrap = true, max_w = ui.raw(320, "recipient name") },
					ui.presence(function(): string
						local t = target:get()
						return if t and t.navigator then "star" elseif t and t.mark then t.mark else ""
					end, function(mark: string): Node
						if mark == "star" then return ds.Icon { name = "star", size = 13, color = "$accent" } end
						if mark == "" then return ds.Icon { name = "chat-round-line", size = 13, color = "$accent" } end
						return ds.Mark { name = mark :: any, size = 14, bare = true }
					end),
					ui.text {
						name, literal = true, truncate = true, min_w = 0, text_size = "$font.size.xs",
						weight = "$font.weight.medium", color = "$text.primary",
					},
				},
				ui.input(field.input({
					id = "horizon-obs-input", ref = input_ref, value = draft, basis = 0,
					label = function(): string return `Message {name()}` end,
					placeholder = placeholder,
					-- A commit also fires on blur. Only Enter and Send should post.
					on_key = function(e): boolean
						if e.key == "Escape" then return handle_key(e) end
						if e.key ~= "Enter" then return false end
						if not e["repeat"] then submit() end
						return true
					end,
				}, "md", input_focused)),
				ui.button {
					id = "horizon-obs-send", w = 28, h = 28, shrink = 0,
					items = "center", justify = "center", rounded = "$radius.full", cursor = "pointer",
					disabled = empty, hover = { opacity = 0.88 },
					bg = function() return if empty() then "$hover" else "$accent" end,
					color = function() return if empty() then "$text.primary" else "$accent.text" end,
					label = function(): string return `Send to {name()}` end,
					on_click = submit,
					ds.Icon { name = "arrow-up", size = 14 },
				},
				ds.IconButton {
					id = "horizon-obs-composer-close", icon = "close", label = "Close composer", size = "sm",
					on_click = dismiss_selection,
				},
			},
		}
	end

	local poses = {}
	for i = 1, 8 do poses[i] = axis.pose(i) end

	local hovered_tid = ui.use_state("")
	local hovered_port = ui.use_state(0)
	local preview_port = ui.use_state(0)
	local function hover(port: number, tid: string, inside: boolean)
		if not inside and (hovered_port:peek() ~= port or hovered_tid:peek() ~= tid) then return end
		ui.batch(function()
			hovered_port:set(if inside then port else 0)
			hovered_tid:set(if inside then tid else "")
		end)
	end
	local function hovered(): StationVM?
		local port = preview_port:get()
		if port == 0 or port ~= hovered_port:get() then return nil end
		local vm = layout_vm:get().seats[port]
		return if vm and vm.id == hovered_tid:get() and vm.id ~= axis.pick:get() then vm else nil
	end
	-- A timer belongs to this effect run. Leaving a station, opening a menu
	-- or moving the orbit cancels it, including a wheel turn or inertial spin.
	ui.effect(function()
		preview_port:set(0)
		local port = hovered_port:get()
		if port == 0 or not M.is_observatory_open() or ui.window.active:get() == false or axis.held:get()
			or entering:get() ~= 0 or travel.offset:get() ~= 0
			or alert_pop_open:get() or landed_pop_open:get() or overflow_pop_open:get() then return end
		for _, popup in ui.window.popups:get() do
			if popup.kind == "menu" or popup.kind == "popover" then return end
		end
		hovered_tid:get()
		axis.phase:get()
		axis.zoom:get()
		ui.after(120, function() preview_port:set(port) end)
	end)

	-- One read-only lane. During the enter delay, the Inspector keeps its
	-- existing subscription. A planned task has no stream to open.
	local watched: string? = nil
	ui.effect(function()
		local vm = if M.is_observatory_open() then hovered() or selected() else nil
		local id = if vm and vm.chat_id and streamer.chat_visible(vm.chat_id) then vm.chat_id else nil
		if watched == id then return end
		watched = id
		if id then
			lanes.watch(HOVER_SLOT, id, nil, nil, { preview = true })
		else
			lanes.watch(HOVER_SLOT, nil)
		end
	end)
	ui.on_cleanup(function()
		if watched then lanes.watch(HOVER_SLOT, nil) end
	end)

	local function hover_card(): Node
		local bounds = ui.computed(function()
			local port = preview_port:get()
			if port == 0 then return { x = 0, y = 0, w = 0, h = 0, align = "start" } end
			return Orbits.preview_bounds(poses[port]:get(), axis.x:get(), axis.y:get(),
				math.min(pane.width or 0, field_ref.width or 0), pane.height or 0)
		end)
		return ui.show(function(): boolean
			return hovered() ~= nil and bounds:get().w >= 150 and bounds:get().h >= 56
		end, function(): Node
			local function height(): number return bounds:get().h end
			return ui.column {
				absolute = true, pointer_events = "none", aria_hidden = true,
				left = function() return ui.raw(bounds:get().x, "preview inside the orbit") end,
				top = function() return ui.raw(bounds:get().y, "preview inside the orbit") end,
				w = function() return ui.raw(bounds:get().w, "worker preview width") end,
				h = function() return ui.raw(height(), "clear space beside the worker") end,
				justify = function() return bounds:get().align end,
				ui.column {
					id = "horizon-orbit-hover-card", pointer_events = "none", w_full = true,
					max_h = height, overflow = "hidden", p = "$space.3", rounded = "$radius.xl",
					bg = "$surface.raised", border = 1, border_color = "$border",
					inset_shadow = "$zeron.highlight", shadow = "$shadow.md",
					on_mount = function(el: Element)
						if not motion.reduced() then
							anime.animate(el, { opacity = { 0, 1 }, y = { 4, 0 }, duration = 125, ease = "out(3)" })
						end
					end,
					activity_block(hovered, height),
				},
			}
		end)
	end

	local function station(i: number): Node
		local pose = poses[i]
		return ui.show(function(): boolean return count() >= i end, function(): Node
			return ui.div {
				absolute = true,
				left = function(): number return ui.raw(pose:get().x, "chat orbit x") end,
				top = function(): number return ui.raw(pose:get().y, "chat orbit y") end,
				w = function(): number return ui.raw(pose:get().w, "projected chat width") end,
				h = function(): number return ui.raw(pose:get().h, "projected chat height") end,
				x = function(): number
					local p = pose:get()
					return (axis.layout:get().cx - p.x - p.w / 2) * entering:get() * 0.36 + travel.offset:get() * 26
				end,
				y = function(): number
					local p = pose:get()
					return (axis.layout:get().cy - p.y - p.h / 2) * entering:get() * 0.36
				end,
				opacity = function(): number return 1 - entering:get() end,
				WorkerCard {
					port = i, nav_id = nav_id_getter,
					hover = function(tid, inside) hover(i, tid, inside) end,
					size = function() return pose:get() end,
					vm = function(): StationVM? return layout_vm:get().seats[i] end,
					picked = axis.pick, enter = axis.enter, inspect = axis.inspect,
				},
			}
		end)
	end

	local function inspector(): Node
		return ui.show(function(): boolean return selected() ~= nil end, function(): Node
			local function short(): boolean return (pane.height or 500) < 340 end
			local function status_color(): string
				local vm = selected()
				return if vm then station_text_color(vm.state) else "$text.tertiary"
			end
			return ui.column {
				id = "horizon-orbit-inspector",
				w = function()
					local w = pane.width or 900
					return ui.raw(math.min(w * 0.5, math.clamp(w * 0.28, 260, 324)), "worker inspector")
				end,
				shrink = 0, mr = "$space.4",
				p = function() return if short() then "$space.3" else "$space.4" end,
				gap = function() return if short() then "$space.2" else "$space.3" end,
				bg = "$surface.raised", rounded = "$radius.xl", border = 1, border_color = "$border",
				ui.row {
					w_full = true, items = "center", gap = "$space.2",
					ui.div { w = 6, h = 6, shrink = 0, rounded = "$radius.full", bg = status_color },
					ui.text {
						function()
							local vm = selected()
							return if vm then vm.sublabel else ""
						end,
						grow = 1, min_w = 0, literal = true, truncate = true,
						text_size = "$font.size.xs", weight = "$font.weight.medium", color = status_color,
					},
					change_counts(selected),
					ds.IconButton {
						id = "horizon-orbit-close", label = "Close inspector", icon = "close", size = "sm",
						on_click = dismiss_selection,
					},
				},
				ui.scroll {
					w_full = true,
					max_h = function()
						local chrome = if short() then 108 else 128
						return ui.raw(math.max(48, (pane.height or 500) - chrome), "keep inspector actions in the map")
					end,
					WorkerCard {
						vm = selected, nav_id = nav_id_getter, picked = axis.pick,
						enter = axis.enter, inspect = axis.inspect,
					},
				},
				ui.show(function(): boolean
					local vm = selected()
					return vm ~= nil and vm.chat_id ~= nil
				end, function(): Node
					return ds.Button {
						id = "horizon-orbit-open", tone = "secondary", size = "md", w_full = true,
						on_click = function()
							local vm = selected()
							if vm and vm.chat_id then M.open_chat(vm.chat_id, nav_id_getter()) end
						end,
						ds.Icon { name = "chat-round-line", size = 15 }, "Open chat",
					}
				end),
			}
		end)
	end

	local function compact_station_row(vm: StationVM): Node
		return ui.row {
			w_full = true,
			min_w = 0,
			px = "$space.2",
			py = "$space.1",
			gap = "$space.2",
			items = "center",
			rounded = "$radius.md",
			cursor = if vm.chat_id then "pointer" else "default",
			hover = { bg = "$hover" },
			on_click = function()
				local st = nav_snapshot:peek()
				if vm.chat_id and st then
					landed_pop_open:set(false)
					overflow_pop_open:set(false)
					M.open_chat(vm.chat_id, st.nav_id)
				end
			end,
			ui.div {
				w = 6,
				h = 6,
				shrink = 0,
				rounded = "$radius.full",
				bg = station_text_color(vm.state),
			},
			ui.column {
				grow = 1,
				min_w = 0,
				ui.text {
					vm.title, literal = true, w_full = true, truncate = true, lines = 2,
					text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.primary",
				},
				ui.text {
					`{vm.role} · {vm.sublabel}`,
					literal = true, w_full = true, truncate = true,
					text_size = "$font.size.xs",
					color = station_text_color(vm.state),
				},
			},
		}
	end

	local function task_list(title: string, tasks: { StationVM }): Node
		local rows: { Node } = {}
		for _, vm in tasks do
			table.insert(rows, compact_station_row(vm))
		end
		return ui.column {
			w_full = true, gap = "$space.1",
			ui.text {
				title, literal = true, px = "$space.2", pb = "$space.1", text_size = "$font.size.xs",
				weight = "$font.weight.semibold", color = "$text.tertiary",
			},
			ui.scroll {
				w_full = true,
				max_h = function() return ui.raw(math.min(360, (pane.height or 500) * 0.8), "visible tasks") end,
				ui.column(rows),
			},
		}
	end

	local function mission_details(): string
		local st = nav_snapshot:get()
		if not st then return "" end
		local details = { st.navigator_name, st.project_name or st.preset_label }
		table.insert(details, if st.wave then `Wave {st.wave}` else st.access_label)
		local n = st.chat_count
		table.insert(details, if n == 1 then "1 agent chat" else `{n} agent chats`)
		if st.active_count > 0 then table.insert(details, `{st.active_count} active`) end
		if st.cost then table.insert(details, st.cost) end
		return table.concat(details, "   ·   ")
	end

	local function wide_toolbar(): boolean return (pane.width or 900) >= 760 end
	local function orbit_controls(): Node
		return ui.row {
			items = "center", shrink = 0, h = 32, px = "$space.1", rounded = "$radius.lg",
			bg = "$surface.overlay", border = 1, border_color = "$border.subtle",
			ds.IconButton {
				id = "horizon-orbit-left", icon = "alt-arrow-left", label = "Turn chats left",
				on_click = function() axis.step(-1) end,
			},
			ds.IconButton {
				id = "horizon-orbit-right", icon = "alt-arrow-right", label = "Turn chats right",
				on_click = function() axis.step(1) end,
			},
			ui.div { w = 1, h = 14, mx = "$space.1", bg = "$border" },
			ds.IconButton {
				id = "horizon-orbit-links", icon = "git-branch", label = "Toggle dependencies",
				lit = axis.links,
				on_click = function() axis.links:set(not axis.links:peek()) end,
			},
			ui.div { w = 1, h = 14, mx = "$space.1", bg = "$border" },
			ds.IconButton {
				id = "horizon-orbit-smaller", icon = "minus", label = "Zoom out",
				on_click = function() axis.resize(-0.1) end,
			},
			ui.button {
				id = "horizon-orbit-fit", cursor = "pointer", h = 24,
				label = "Fit orbit", tooltip = "Fit orbit · Shift-drag to pan",
				rounded = "$radius.md", hover = { bg = "$hover" }, px = "$space.2",
				on_click = function() axis.resize(0) end,
				ui.text {
					function() return `{math.round(axis.zoom:get() * 100)}%` end,
					literal = true, tabular = true, text_size = "$font.size.xs", color = "$text.secondary",
				},
			},
			ds.IconButton {
				id = "horizon-orbit-larger", icon = "plus", label = "Zoom in",
				on_click = function() axis.resize(0.1) end,
			},
			ds.IconButton {
				id = "horizon-orbit-reset", icon = "restart", label = "Reset orbit",
				on_click = axis.reset,
			},
		}
	end

	-- Approval command peek popover anchor
	local approval_anchor = ui.button {
		id = "horizon-alert-bar",
		h = 32, px = "$space.2", gap = "$space.1", items = "center", rounded = "$radius.lg",
		cursor = "pointer",
		bg = "$zeron.tone.warning.wash",
		border = 1,
		border_color = "$zeron.tone.warning.edge",
		hover = { bg = "$hover" },
		on_click = function()
			alert_pop_open:set(not alert_pop_open:peek())
		end,
		ds.Dot { color = "$zeron.status.approval", size = 6, pulse = true },
		ui.text {
			function(): string
				local st = nav_snapshot:get()
				if st and st.is_paused then
					return "Paused guardrail"
				end
				local n = if st then #st.approvals else 0
				return if n == 1 then "1 approval" else `{n} approvals`
			end,
			literal = true,
			text_size = "$font.size.xs",
			weight = "$font.weight.semibold",
			color = "$zeron.status.approval",
		},
	}

	local landed_anchor = ui.button {
		id = "horizon-landed-toggle",
		h = 32, px = "$space.2", gap = "$space.1", items = "center", rounded = "$radius.lg",
		cursor = "pointer", bg = "$surface.overlay", border = 1, border_color = "$border.subtle",
		hover = { bg = "$hover" }, focus = control.ring,
		on_click = function()
			landed_pop_open:set(not landed_pop_open:peek())
		end,
		ui.text {
			function(): string return `{#layout_vm:get().landed} finished` end,
			literal = true, text_size = "$font.size.xs", weight = "$font.weight.medium",
			color = "$text.secondary", tabular = true,
		},
		ds.Icon { name = "alt-arrow-down", size = 12, color = "$text.secondary" },
	}

	local overflow_anchor = ui.button {
		id = "horizon-overflow-toggle",
		h = ui.raw(26, "observatory overflow workers pill"),
		px = "$space.3",
		gap = ui.raw(5, "overflow pill gap"),
		items = "center",
		rounded = "$radius.full",
		cursor = "pointer",
		bg = "$surface.overlay",
		border = 1,
		border_color = "$border",
		hover = { bg = "$hover", border_color = "$accent" },
		on_click = function()
			overflow_pop_open:set(not overflow_pop_open:peek())
		end,
		ui.text {
			function(): string
				local n = #layout_vm:get().overflow
				return `+{n} more orbiting ›`
			end,
			literal = true,
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
			color = "$text.secondary",
			tabular = true,
		},
	}

	return ui.show(M.is_observatory_open, function(): Node
		return ui.div {
			id = "horizon-observatory",
			w_full = true,
			grow = 1,
			min_w = 0,
			min_h = 0,
			relative = true,
			overflow = "hidden",
			rounded = "$zeron.inset.radius",
			ui.column {
				w_full = true,
				h_full = true,
				justify = "between",
				-- 1. Floating Top Mission Bar
				ui.row {
					w_full = true,
					px = "$space.4",
					pt = "$space.3",
					items = "center",
					justify = "between",
					gap = "$space.3",
					ui.div {
						id = "horizon-obs-mission-pill", grow = 1, basis = 0, min_w = 0,
						ui.column {
							w_full = true, min_w = 0,
							pl = "$space.2", gap = "$space.1",
							tooltip = ui.text {
								function(): string
									local st = nav_snapshot:get()
									if not st then return "" end
									local note = if st.goal ~= "" then st.goal else st.access_label
									return `{mission_details()}\n{note}`
								end,
								literal = true, wrap = true, max_w = ui.raw(368, "mission goal preview"),
							},
							ui.text {
								function(): string
									local st = nav_snapshot:get()
									return if st then st.title else "Navigator"
								end,
								w_full = true, literal = true, truncate = true,
								text_size = function() return ui.raw(if (pane.width or 900) < 840 then 20 else 24, "mission title") end,
								weight = "$font.weight.medium", color = "$text.primary",
							},
							ui.text {
								mission_details,
								w_full = true, literal = true, truncate = true, text_size = "$font.size.xs", color = "$text.secondary",
							},
						},
					},
					-- Navigator customization, orbit controls and mission status.
					ui.row {
						shrink = 0,
						items = "center",
						gap = "$space.2",
						ui.button {
							id = "horizon-obs-customize", label = "Customize Navigator", tooltip = "Rename or change color",
							h = 32, px = "$space.2", gap = "$space.2", items = "center", cursor = "pointer",
							rounded = "$radius.lg", bg = "$surface.overlay", border = 1, border_color = "$border.subtle",
							hover = { bg = "$hover" }, focus = control.ring,
							on_click = function()
								local st = nav_snapshot:peek()
								if st then edit_navigator(st.nav_id) end
							end,
							ui.div {
								w = 10, h = 10, rounded = "$radius.full",
								bg = function(): string
									local st = nav_snapshot:get()
									return if st then ui.raw(st.palette.color, "Navigator portrait accent") else "$accent"
								end,
							},
							ui.show(function(): boolean return (pane.width or 900) >= 840 end, ui.text {
								"Customize", literal = true, text_size = "$font.size.xs", color = "$text.secondary",
							}),
							ds.Icon { name = "pen", size = 12, color = "$text.secondary" },
						},
						ui.show(function() return count() > 0 and wide_toolbar() end, orbit_controls),
						ui.show(function(): boolean
							local st = nav_snapshot:get()
							return st ~= nil and st.has_alert
						end, function(): Node
							return ui.popover(Menu.panel {
								id = "horizon-alert-popover",
								open = alert_pop_open,
								anchor = approval_anchor,
								placement = { side = "bottom", align = "end", offset = 6 },
								w = ui.raw(360, "observatory approval command popover"),
								p = "$space.2",
								build = function(): Node
									return ui.column {
										w_full = true,
										gap = "$space.2",
										ui.row {
											w_full = true,
											items = "center",
											justify = "between",
											ds.Badge {
												function(): string
													local st = nav_snapshot:get()
													if st and st.is_paused then
														return "Paused guardrail"
													end
													local first = st and st.approvals[1]
													return if first and first.is_approval then "Approval required" else "Input needed"
												end,
												tone = "warning",
												size = "sm",
											},
											ui.text {
												function(): string
													local st = nav_snapshot:get()
													local first = st and st.approvals[1]
													return if first then first.title else "Navigator"
												end,
												literal = true,
												text_size = "$font.size.xs",
												color = "$text.tertiary",
												truncate = true,
											},
										},
										ui.div {
											w_full = true,
											p = "$space.2",
											rounded = "$radius.md",
											bg = "$surface.raised",
											border = 1,
											border_color = "$border.subtle",
											ui.text {
												function(): string
													local st = nav_snapshot:get()
													if not st then
														return ""
													end
													if st.is_paused then
														return pause_label(st.pause_reason)
													end
													local first = st.approvals[1]
													return if first then first.prompt else ""
												end,
												literal = true,
												w_full = true,
												wrap = true,
												font = "$font.mono",
												text_size = "$font.size.xs",
												color = "$text.primary",
											},
										},
										ui.row {
											w_full = true,
											items = "center",
											justify = "between",
											ds.Button {
												tone = "ghost",
												size = "xs",
												on_click = function()
													local st = nav_snapshot:peek()
													local first = st and st.approvals[1]
													alert_pop_open:set(false)
													if first and st then
														M.open_chat(first.child_id, st.nav_id)
													end
												end,
												"Inspect chat →",
											},
											ui.row {
												gap = "$space.1",
												ds.Button {
													tone = "ghost",
													size = "xs",
													disabled = busy,
													on_click = deny_secondary,
													function(): string
														local st = nav_snapshot:get()
														return if st and st.is_paused then "Stop" else "Deny"
													end,
												},
												ds.Button {
													tone = "primary",
													size = "xs",
													disabled = busy,
													on_click = approve_primary,
													function(): string
														local st = nav_snapshot:get()
														if st and st.is_paused then
															local lbl = guardrail_action(st.pause_reason)
															return lbl
														end
														return "Allow once"
													end,
												},
											},
										},
									}
								end,
							})
						end),
						ui.show(function(): boolean
							return #layout_vm:get().landed > 0
						end, function(): Node
							return ui.popover(Menu.panel {
								id = "horizon-landed-popover",
								open = landed_pop_open,
								anchor = landed_anchor,
								placement = { side = "bottom", align = "end", offset = 6 },
								w = ui.raw(320, "task list width"), p = "$space.2",
								build = function(): Node
									return task_list("Finished tasks", layout_vm:peek().landed)
								end,
							})
						end),
					},
				},

				ui.row {
					ref = pane, w_full = true, min_h = 0, grow = 1,
					relative = true, items = "center", overflow = "hidden",
					ui.row {
						id = "horizon-chart",
						x = function(): number return travel.offset:get() * math.min(156, (pane.width or 900) * .18) end,
						scale = function(): number return 1 - .045 * math.abs(travel.offset:get()) end,
						rotate_y = function(): number return -travel.offset:get() * (if motion.level() == 2 then 13 else 7) end,
						opacity = function(): number return 1 - .7 * math.abs(travel.offset:get()) end,
						left = function(): number return ui.raw(axis.x:get(), "orbit pan x") end,
						top = function(): number return ui.raw(axis.y:get(), "orbit pan y") end,
						ref = field_ref, relative = true, grow = 1, min_w = 0, h_full = true,
						mr = function(): number
							return if captain_selected:get() then ui.raw(inspector_gap:get(), "keep the Navigator under the pointer") else 0
						end,
						bg_shader = Orbits.chart, shader_params = { { 0.24, 0.85, 1, 0 }, "$text.primary", {}, {} },
						items = "center", justify = "center",
						cursor = function(): Cursor
							if count() == 0 then return "default" end
							return if axis.held:get() then "grabbing" else "grab"
						end,
						on_press = axis.press, on_pointer_move = axis.move,
						on_click = function()
							if axis.enter() then dismiss_selection() end
						end,
						on_release = axis.release, on_wheel = function(e: WheelEvent): boolean?
							return travel.wheel(e) or axis.wheel(e)
						end,
						Orbits.Links {
							endpoint = function(i: number): (number, number)
								local l, card = axis.layout:get(), poses[i]:get()
								local x = card.x + card.w / 2 - l.cx
								local edge = math.sign(x) * math.max(0, math.abs(x) - card.w / 2)
								return edge, card.y + card.h / 2 - l.cy
							end,
							modes = function(): { number }
								if not axis.links:get() then return { 0, 0, 0, 0 } end
								local v = layout_vm:get().live
								return {
									station_slot_mode(v[1]), station_slot_mode(v[2]),
									station_slot_mode(v[3]), station_slot_mode(v[4]),
								}
							end,
						},

						captain_hub(),
						station(1), station(2), station(3), station(4),
						station(5), station(6), station(7), station(8),
					},
					inspector(),
					hover_card(),
				},

				ui.row {
					w_full = true, shrink = 0, gap = "$space.2", px = "$space.3", pb = "$space.2",
					justify = "center", items = "center",
					ui.show(function() return count() > 0 and not wide_toolbar() end, orbit_controls),
					ui.show(function()
						return count() > 0 and wide_toolbar() and target:get() == nil
					end, function(): Node
						return ui.text {
							"Drag to rotate  ·  Click to message  ·  Double-click to open",
							literal = true, text_size = "$font.size.xs", color = "$text.tertiary",
						}
					end),
					ui.show(function(): boolean return count() == 0 end, function(): Node
						return ui.button {
							id = "horizon-obs-captain-label", cursor = "pointer", rounded = "$radius.full",
							bg = "$surface.overlay", hover = { bg = "$hover" }, px = "$space.3", py = "$space.1",
							on_click = function()
								local st = nav_snapshot:peek()
								if st then M.open_chat(st.nav_id, st.nav_id) end
							end,
							ui.text {
								"Open Navigator chat →", literal = true, text_size = "$font.size.xs",
								weight = "$font.weight.medium", color = "$accent",
							},
						}
					end),
					ui.show(function(): boolean
						return #layout_vm:get().overflow > 0
					end, function(): Node
						return ui.popover(Menu.panel {
							id = "horizon-overflow-popover",
							open = overflow_pop_open,
							anchor = overflow_anchor,
							placement = { side = "top", align = "center", offset = 6 },
							w = ui.raw(320, "task list width"), p = "$space.2",
							build = function(): Node
								return task_list("More orbiting workers", layout_vm:peek().overflow)
							end,
						})
					end),
				},

				ui.presence(function(): string?
					local t = target:get()
					return if t then t.chat_id else nil
				end, composer, { w_full = true, shrink = 0 }),
			},
		}
	end)
end)

-- Backward-compatible alias so callers referencing Deck won't error
M.Deck = ui.component(function(): Node
	return ui.div {}
end)

-- =============================================================================
-- Left-Aligned Editorial Breadcrumb in the 38pt Titlebar
-- 1) Observatory Page -> project / Navigator Title · Fleet Observatory
-- 2) Navigator Chat   -> [← Observatory · live status] / [Navigator or Worker ▾]
-- 3) Regular Chat     -> project / Title · branch
-- =============================================================================

M.BridgePill = ui.component(function(): Node
	-- The rail also resolves this deck when it mounts existing Navigators.
	local constellation = require("@app/screens/shell/constellation")
	local switcher_open = ui.use_state(false)
	local recent_pop_open = ui.use_state(false)

	local function build_recent_chats_menu(): Node
		local items = ui.computed(function()
			local recent = constellation.recent:get()
			return if #recent <= 12 then recent else { table.unpack(recent, 1, 12) }
		end)
		local rows: { Node } = {
			ui.each(items, function(first, _, row)
				local function cur() return row:get() or first end
				return Menu.Row {
					id = `horizon-recent-item-{first.id}`,
					icon = "chat-round-line",
					lead = if first.is_navigator then constellation.portrait(cur, 18) else nil,
					label = function(): string
						local it = cur()
						local title = constellation.entry_title(it)
						if it.project_name then
							title ..= ` · {it.project_name}`
							if it.branch then title ..= ` · {it.branch}` end
						end
						return title
					end,
					checked = function() return route.chat:get().session == first.id end,
					on_click = function()
						recent_pop_open:set(false)
						if cur().is_navigator then
							M.open_observatory(first.id, false)
						else
							route.open_session(first.id)
						end
					end,
				}
			end, { key = function(item) return if item.is_navigator then "nav:" .. item.id else item.id end, w_full = true }),
			ui.show(function() return #items:get() > 0 end, Menu.Rule {}),
		}
		table.insert(rows, Menu.Row {
			id = "horizon-recent-open-palette",
			icon = "search",
			label = `Search all chats ({ui.shortcut_text("cmd+k")})`,
			on_click = function()
				recent_pop_open:set(false)
				view.palette:set(true)
			end,
		})
		table.insert(rows, Menu.Row {
			id = "horizon-recent-open-sidebar",
			icon = "list",
			label = "Open full sidebar",
			on_click = function()
				recent_pop_open:set(false)
				constellation.open_drawer()
			end,
		})
		return ui.column {
			w_full = true,
			ui.scroll {
				w_full = true,
				max_h = ui.raw(340, "recent chats breadcrumb switcher height"),
				overscroll = "contain",
				ui.column(rows),
			},
		}
	end

	local regular_info = ui.computed(function(): { project: string?, title: string, branch: string? }?
		if M.active_nav_id:get() ~= nil then
			return nil
		end
		local rc = route.current:get()
		if rc.name ~= "session" or not rc.session then
			return nil
		end
		if #splits.tabs:get() > 1 then
			return nil
		end
		local sid = rc.session
		local live = chat_store.session:get()
		local now = sessions.now:get()
		local c: any = nil
		for _, ch in now.chats or {} do
			if ch.id == sid then
				c = ch
				break
			end
		end
		local title = if live and live.id == sid and type(live.title) == "string" and live.title ~= ""
			then live.title
			elseif c and type(c.title) == "string" and c.title ~= ""
			then c.title
			else "Session"
		local proj_id = if live and live.id == sid then live.project elseif c then c.project else nil
		local branch = if live and live.id == sid then live.branch elseif c then c.branch else nil
		local proj_name: string? = nil
		if proj_id then
			for _, p in now.projects or {} do
				if p.id == proj_id then
					proj_name = p.name
					break
				end
			end
		end
		return {
			project = proj_name,
			title = title,
			branch = if type(branch) == "string" and branch ~= "" then branch else nil,
		}
	end)

	local current_chat_label = ui.computed(function(): string
		local st = nav_snapshot:get()
		if not st then
			return "Navigator"
		end
		local sid = route.chat:get().session
		if not sid or sid == st.nav_id then
			return st.navigator_name
		end
		for _, vm in st.stations do
			if vm.chat_id == sid then
				return vm.title
			end
		end
		local live = chat_store.session:get()
		if live and live.id == sid and type(live.title) == "string" and live.title ~= "" then
			return live.title
		end
		return "Worker"
	end)

	local mode = ui.computed(function(): string
		if constellation.drawer_open:get() or route.current:get().name ~= "session" then
			return "none"
		end
		if #splits.tabs:get() > 1 then
			return "none"
		end
		if M.active_nav_id:get() ~= nil then
			return if M.observatory_open:get() then "nav_obs" else "nav_chat"
		end
		return if regular_info:get() ~= nil then "regular" else "none"
	end)

	local switcher_anchor = ui.button {
		id = "horizon-chat-switcher",
		h = ui.raw(24, "chat sibling switcher trigger"),
		px = "$space.2",
		gap = ui.raw(4, "switcher label to chevron gap"),
		items = "center",
		rounded = "$radius.md",
		cursor = "pointer",
		pointer_events = "auto",
		bg = function(): string
			return if switcher_open:get() then "$zeron.selected.flat.bg" else "#00000000"
		end,
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		label = "Switch between Navigator and workers",
		tooltip = "Jump to Navigator or sibling worker",
		tooltip_placement = { side = "bottom", align = "start", offset = 6 },
		on_click = function()
			switcher_open:set(not switcher_open:peek())
		end,
		ds.FadeText {
			function(): string
				return current_chat_label:get()
			end,
			max_w = ui.raw(200, "current worker or Navigator title"),
			text_size = "$font.size.xs",
			weight = "$font.weight.semibold",
			color = "$text.primary",
		},
		ds.Icon { name = "alt-arrow-down", size = 10, color = "$text.tertiary" },
	}

	return ui.row {
		id = "horizon-bridge-pill-wrap",
		absolute = true,
		left = function(): number
			return ui.raw(ds.TitleBar.last_control_end() + 10, "left-aligned editorial breadcrumb after titlebar controls")
		end,
		right = function(): number
			return ui.raw(ds.TitleBar.actions_right() + view.titlebar_actions_width:get() + 16, "clear of right titlebar actions")
		end,
		top = function(): number
			return ui.raw(ds.TitleBar.middle() - 13, "aligned with titlebar center line")
		end,
		h = ui.raw(26, "editorial breadcrumb bar slot"),
		items = "center",
		pointer_events = "none",
		ui.presence(mode, function(which: string): Node
			if which == "none" then
				return ui.div {}
			end
			if which == "nav_obs" then
				local obs_crumb = ui.button {
					id = "horizon-breadcrumb",
					h = ui.raw(24, "editorial observatory breadcrumb"),
					px = "$space.2",
					gap = ui.raw(5, "breadcrumb segment gap"),
					max_w = "100%",
					items = "center",
					rounded = "$radius.md",
					cursor = "pointer",
					pointer_events = "auto",
					bg = function(): string
						return if recent_pop_open:get() then "$zeron.selected.flat.bg" else "#00000000"
					end,
					hover = { bg = "$hover" },
					active = { bg = "$pressed" },
					focus = control.ring,
					label = "Navigator Observatory breadcrumb",
					tooltip = "Switch chat or Navigator",
					tooltip_placement = { side = "bottom", align = "start", offset = 6 },
					on_click = function()
						recent_pop_open:set(not recent_pop_open:peek())
					end,
					ui.show(function(): boolean
						local st = nav_snapshot:get()
						return st ~= nil and st.project_name ~= nil and st.project_name ~= ""
					end, ui.row {
						shrink = 0,
						items = "center",
						gap = ui.raw(5, "project slash gap"),
						ui.text {
							function(): string
								local st = nav_snapshot:get()
								return if st and st.project_name then st.project_name else ""
							end,
							literal = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						},
						ui.text {
							"/",
							literal = true,
							text_size = "$font.size.xs",
							color = "$text.disabled",
						},
					}),
					ds.FadeText {
						function(): string
							local st = nav_snapshot:get()
							return if st then st.title else "Navigator"
						end,
						max_w = ui.raw(240, "editorial breadcrumb title"),
						shrink = 1,
						min_w = 0,
						text_size = "$font.size.xs",
						weight = "$font.weight.semibold",
						color = "$text.primary",
					},
					ui.text {
						"· Fleet Observatory",
						literal = true,
						shrink = 0,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
					ds.Icon { name = "alt-arrow-down", size = 10, color = "$text.tertiary" },
				}
				return ui.popover(Menu.panel {
					id = "horizon-recent-chats-popover",
					open = recent_pop_open,
					anchor = obs_crumb,
					placement = { side = "bottom", align = "start", offset = 6 },
					w = ui.raw(312, "breadcrumb recent chats switcher width"),
					p = "$space.1",
					build = build_recent_chats_menu,
				})
			end
			if which == "nav_chat" then
				-- Two-part breadcrumb: [← Observatory · live status] / [Navigator or Worker ▾]
				return ui.row {
					id = "horizon-chat-breadcrumb",
					h = ui.raw(26, "two-part chat breadcrumb"),
					items = "center",
					gap = ui.raw(6, "breadcrumb part gap"),
					pointer_events = "auto",
					ui.button {
						id = "horizon-back-observatory",
						h = ui.raw(24, "back to observatory pill"),
						pl = ui.raw(7, "back pill left pad"),
						pr = "$space.2",
						gap = ui.raw(5, "back pill content gap"),
						items = "center",
						rounded = "$radius.full",
						cursor = "pointer",
						border = 1,
						border_color = function(): string
							local st = nav_snapshot:get()
							return if st and st.has_alert then "$zeron.tone.warning.edge" else "$border.subtle"
						end,
						bg = "$surface.raised",
						hover = { bg = "$hover", border_color = "$accent" },
						active = { bg = "$pressed" },
						focus = control.ring,
						label = "Back to Fleet Observatory",
						tooltip = shortcut_tip("Return to Fleet Observatory", "horizon.toggle_deck", "cmd+shift+d"),
						tooltip_placement = { side = "bottom", align = "start", offset = 6 },
						on_click = return_to_observatory,
						ds.Icon { name = "arrow-left", size = 11, color = "$text.tertiary" },
						observatory_avatar(),
						ui.text {
							"Observatory",
							literal = true,
							text_size = "$font.size.xs",
							weight = "$font.weight.medium",
							color = "$text.primary",
						},
						ui.text {
							function(): string
								local st = nav_snapshot:get()
								if not st then
									return ""
								end
								if st.is_paused then
									return "· Paused"
								elseif #st.approvals > 0 then
									return `· {#st.approvals} approval`
								elseif st.active_count > 0 then
									return `· {st.active_count} active`
								elseif st.total_tasks > 0 then
									return `· {st.done_count}/{st.total_tasks}`
								end
								return ""
							end,
							literal = true,
							text_size = "$font.size.xs",
							color = function(): string
								local st = nav_snapshot:get()
								if st and st.has_alert then
									return "$zeron.status.approval"
								elseif st and st.active_count > 0 then
									return "$zeron.status.working"
								end
								return "$text.tertiary"
							end,
							tabular = true,
						},
					},
					ui.text {
						"/",
						literal = true,
						text_size = "$font.size.xs",
						color = "$text.disabled",
					},
					ui.popover(Menu.panel {
						id = "horizon-fleet-switcher-popover",
						open = switcher_open,
						anchor = switcher_anchor,
						placement = { side = "bottom", align = "start", offset = 6 },
						w = ui.raw(260, "fleet chat switcher popover width"),
						p = "$space.1",
						build = function(): Node
							local st = nav_snapshot:peek()
							if not st then
								return ui.div {}
							end
							local cur_sid = route.chat:peek().session
							local rows: { Node } = {
								Menu.Row {
									id = "horizon-switch-captain",
									lead = observatory_avatar(),
									label = if st.title == st.navigator_name then st.navigator_name else `{st.navigator_name} · {st.title}`,
									checked = cur_sid == st.nav_id,
									on_click = function()
										switcher_open:set(false)
										M.open_chat(st.nav_id, st.nav_id)
									end,
								},
								Menu.Row {
									id = "horizon-switch-customize", icon = "pen", label = "Rename & color…",
									on_click = function()
										switcher_open:set(false)
										edit_navigator(st.nav_id)
									end,
								},
							}
							if #st.stations > 0 then
								table.insert(rows, Menu.Rule {})
								for _, vm in st.stations do
									if vm.chat_id then
										table.insert(rows, Menu.Row {
											id = `horizon-switch-{vm.id}`,
											icon = "bolt",
											label = `{vm.title} · {vm.sublabel}`,
											checked = cur_sid == vm.chat_id,
											on_click = function()
												switcher_open:set(false)
												if vm.chat_id then
													M.open_chat(vm.chat_id, st.nav_id)
												end
											end,
										})
									end
								end
							end
							return ui.column(rows)
						end,
					}),
				}
			end
			-- Regular solo chat: matching left-aligned Editorial Breadcrumb with instant Recent Chats switcher
			local regular_crumb = ui.button {
				id = "horizon-regular-pill",
				h = ui.raw(24, "quiet editorial regular-chat breadcrumb"),
				px = "$space.2",
				gap = ui.raw(5, "breadcrumb segment gap"),
				max_w = "100%",
				items = "center",
				rounded = "$radius.md",
				cursor = "pointer",
				pointer_events = "auto",
				bg = function(): string
					return if recent_pop_open:get() then "$zeron.selected.flat.bg" else "#00000000"
				end,
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = control.ring,
				label = "Jump to chat",
				tooltip = "Switch chat or Navigator",
				tooltip_placement = { side = "bottom", align = "start", offset = 6 },
				on_click = function()
					recent_pop_open:set(not recent_pop_open:peek())
				end,
				ui.show(function(): boolean
					local info = regular_info:get()
					return info ~= nil and info.project ~= nil and info.project ~= ""
				end, ui.row {
					shrink = 0,
					items = "center",
					gap = ui.raw(5, "project slash gap"),
					ui.text {
						function(): string
							local info = regular_info:get()
							return if info and info.project then info.project else ""
						end,
						literal = true,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
					ui.text {
						"/",
						literal = true,
						text_size = "$font.size.xs",
						color = "$text.disabled",
					},
				}),
				ds.FadeText {
					function(): string
						local info = regular_info:get()
						return if info then info.title else ""
					end,
					max_w = ui.raw(260, "regular session title in breadcrumb"),
					shrink = 1,
					min_w = 0,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ui.show(function(): boolean
					local info = regular_info:get()
					return info ~= nil and info.branch ~= nil
				end, ui.text {
					function(): string
						local info = regular_info:get()
						return if info and info.branch then `· {info.branch}` else ""
					end,
					literal = true,
					max_w = ui.raw(140, "branch breadcrumb suffix"),
					truncate = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				}),
				ds.Icon { name = "alt-arrow-down", size = 10, color = "$text.tertiary" },
			}
			return ui.popover(Menu.panel {
				id = "horizon-recent-chats-popover",
				open = recent_pop_open,
				anchor = regular_crumb,
				placement = { side = "bottom", align = "start", offset = 6 },
				w = ui.raw(312, "breadcrumb recent chats switcher width"),
				p = "$space.1",
				build = build_recent_chats_menu,
			})
		end),
	}
end)

return M
