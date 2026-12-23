-- Cielon Horizon: overhead Orbital Fleet Horizon Deck & compact Bridge Pill.
-- Carries Home's celestial compass & Polaris arc directly into active Navigator
-- missions, replacing the heavy 50/50 right drawer with live orbiting worker
-- stations above an unbroken full-width stage.

local ds = require("@ds")
local Menu = require("@ds/menu")
local toast = require("@ds/toast")
local control = require("@ds/control")
local material = require("@ds/material")
local finish = require("@ds/decoration").glass
local HorizonArc = require("@app/screens/chat/horizon_arc")
local chat_store = require("@app/screens/chat/store")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local route = require("@app/screens/shell/route")
local splits = require("@app/screens/shell/split")
local view = require("@app/screens/shell/view")
local boundary = require("@app/screens/shell/boundary")
local constellation = require("@app/screens/shell/constellation")

local M = {}

M.folded = ui.state("horizon_deck_folded", false)

local child_asks = ui.shared("chat.asks", {} :: { [string]: string })
local child_ask_details = ui.shared("chat.ask_details", {} :: { [string]: any })

-- Cache full Navigator session snapshots so the Horizon Deck stays live even
-- while the user focuses into a split worker pane beside the Captain.
local nav_cache: { [string]: { navigator: any?, mission: any?, title: string?, api_usage: any?, access: string? } } = {}

local DECK_SHADER = ui.shader(HorizonArc.POLARIS .. [[
fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p;
	let sz = input.size;
	let glow = input.params[0].rgb;
	let span_half = max(input.params[0].w, 0.06);
	let ink = input.params[1].rgb;
	let arc_r = max(input.params[2].x, 120.0);
	let arc_cy = input.params[2].y;
	let zenith_y = input.params[2].z;
	let polaris_y = input.params[2].w;
	let alert = input.params[3].x;

	let ink_luma = dot(ink, vec3<f32>(0.2126, 0.7152, 0.0722));
	let is_light = step(ink_luma, 0.5);

	let cx = sz.x * 0.5;
	let dp = p - vec2<f32>(cx, arc_cy);
	let dist = length(dp);
	let angle = atan2(dp.x, -dp.y);
	let abs_a = abs(angle);
	let span_fade = 1.0 - smoothstep(span_half * 0.52, span_half, abs_a);

	var pm = vec3<f32>(0.0);
	var alpha = 0.0;

	// 1. Soft atmospheric Captain zenith glow, feathered smoothly inside bounds
	let edge_fade = smoothstep(0.0, 22.0, p.y)
		* smoothstep(0.0, 26.0, sz.y - p.y)
		* smoothstep(0.0, 36.0, p.x)
		* smoothstep(0.0, 36.0, sz.x - p.x);
	let hz = p - vec2<f32>(cx, zenith_y);
	let hd = length(vec2<f32>(hz.x * 0.52, hz.y * 1.15)) / 58.0;
	let halo_env = exp(-hd * hd * 1.95) * edge_fade;
	let halo_col = mix(glow, vec3<f32>(0.98, 0.72, 0.24), alert * 0.35);
	let halo_a = halo_env * mix(0.24, 0.14, is_light);
	pm = halo_col * halo_a;
	alpha = halo_a;

	// 2. Primary orbital horizon arc, subtle inner hairline, and degree ticks
	let d_main = abs(dist - arc_r);
	let main_line = (1.0 - smoothstep(0.42, 1.28, d_main)) * span_fade;

	let inner_fade = 1.0 - smoothstep(span_half * 0.36, span_half * 0.76, abs_a);
	let d_inner = abs(dist - (arc_r - 10.0));
	let inner_line = (1.0 - smoothstep(0.32, 1.05, d_inner)) * inner_fade;

	let tick_spacing = 13.0;
	let arc_len = angle * dist;
	let tick_pos = arc_len / tick_spacing;
	let tick_idx = round(tick_pos);
	let tick_d = abs(tick_pos - tick_idx) * tick_spacing;
	let is_major = 1.0 - step(0.5, abs(tick_idx - floor(tick_idx / 4.0) * 4.0));
	let tick_half = mix(2.4, 4.6, is_major);
	let tick_rad = 1.0 - smoothstep(tick_half - 0.55, tick_half + 0.55, d_main);
	let tick_w = 1.0 - smoothstep(0.35, 1.02, tick_d);
	let tick_fade = 1.0 - smoothstep(span_half * 0.42, span_half * 0.88, abs_a);
	let ticks = tick_rad * tick_w * tick_fade * mix(0.45, 0.85, is_major);

	let line_col = mix(vec3<f32>(0.80, 0.88, 1.0), vec3<f32>(0.20, 0.26, 0.40), is_light);
	let zenith_sheen = exp(-abs_a * abs_a * 11.0);
	let arc_rgb = mix(line_col, halo_col, zenith_sheen * 0.55);
	let arc_a = clamp(
		main_line * mix(0.28, 0.22, is_light)
		+ inner_line * mix(0.11, 0.09, is_light)
		+ ticks * mix(0.22, 0.18, is_light),
		0.0,
		1.0
	);
	pm = arc_rgb * arc_a + pm * (1.0 - arc_a);
	alpha = arc_a + alpha * (1.0 - arc_a);

	// 3. Subtle feathered bottom separator line
	let bx = abs(p.x - cx) / max(sz.x * 0.5, 1.0);
	let b_fade = 1.0 - smoothstep(0.55, 0.98, bx);
	let b_line = (1.0 - smoothstep(0.0, 1.15, sz.y - p.y)) * b_fade * mix(0.14, 0.11, is_light);
	pm = line_col * b_line + pm * (1.0 - b_line);
	alpha = b_line + alpha * (1.0 - b_line);

	// 4. Golden 8-point Polaris star above Captain zenith
	if polaris_y > 2.0 {
		let sp = p - vec2<f32>(cx, polaris_y);
		let star = polaris(sp, 6.5, is_light, 0.0);
		pm = star.rgb + pm * (1.0 - star.a);
		alpha = star.a + alpha * (1.0 - star.a);
	}

	let out_a = clamp(alpha, 0.0, 1.0);
	let out_rgb = select(vec3<f32>(0.0), clamp(pm / max(out_a, 0.0001), vec3<f32>(0.0), vec3<f32>(1.0)), out_a > 0.0001);
	return vec4<f32>(out_rgb, out_a);
}
]])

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
	mark: string?,
	state: "approval" | "working" | "failed" | "planned" | "done" | "cancelled",
	shelf: "needs" | "working" | "planned" | "completed",
	sublabel: string,
	chat_id: string?,
	priority: number,
	can_land: boolean,
	can_cancel: boolean,
}

type ApprovalVM = {
	child_id: string,
	title: string,
	is_approval: boolean,
	req_id: string,
	prompt: string,
}

type ArcLayout = {
	w: number,
	arc_r: number,
	arc_cy: number,
	zenith_y: number,
	st_w: number,
	d1: number,
	d2: number,
	max_pairs: number,
	max_stations: number,
	show_left_caption: boolean,
}

-- Overlap-free orbital geometry across all viewport widths (400px..3000px).
-- Keeps the celestial horizon curve gentle so outer stations never drop past the deck floor.
local DECK_H = 114
local ZENITH_Y = 34
local MAX_ARC_DROP = 20

local function compute_arc_layout(raw_w: number, station_count: number): ArcLayout
	local w = math.max(raw_w, 340)
	local compact = w < 780
	local st_w = if compact then 74 else 84
	local st_half = st_w * 0.5
	local cap_half = 52
	local gap = if compact then 6 else 10
	local d1 = cap_half + st_half + gap
	local d2 = st_w + gap
	-- Reserve clear room on the right for the control pill (+N, split/solo, fold) and matching left margin.
	local wing = if compact then 116 else 132
	local usable = math.max(0, w * 0.5 - wing - st_half)

	local max_pairs = 0
	if usable >= d1 + d2 * 2 then
		max_pairs = 3
	elseif usable >= d1 + d2 then
		max_pairs = 2
	elseif usable >= d1 then
		max_pairs = 1
	end

	-- Spread comfortably when there is extra width without colliding with wings.
	if max_pairs > 0 then
		local slack = usable - (d1 + d2 * (max_pairs - 1))
		local extra = math.min(slack / max_pairs, 18)
		d1 += extra * 0.7
		d2 += extra * 0.9
	end

	local shown = math.min(station_count, max_pairs * 2)
	local left_count = math.ceil(shown / 2)
	local leftmost_edge = if left_count > 0
		then w * 0.5 - (d1 + (left_count - 1) * d2) - st_half
		else w * 0.5 - cap_half
	-- Left caption sits at x=16 with max_w=160 -> right edge 176; require >= 192 for clean gap.
	local show_left_caption = leftmost_edge >= 192

	local max_dx = if max_pairs > 0 then d1 + (max_pairs - 1) * d2 else 160
	local min_r_for_drop = (max_dx * max_dx) / (2 * MAX_ARC_DROP) + MAX_ARC_DROP * 0.5
	local arc_r = math.max(w * 1.15, min_r_for_drop, 560)
	return {
		w = w,
		arc_r = arc_r,
		arc_cy = ZENITH_Y + arc_r,
		zenith_y = ZENITH_Y,
		st_w = st_w,
		d1 = d1,
		d2 = d2,
		max_pairs = max_pairs,
		max_stations = max_pairs * 2,
		show_left_caption = show_left_caption,
	}
end

-- Resolve which Navigator owns the current session / split view (if any).
M.active_nav_id = ui.computed(function(): string?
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
			return sid
		elseif type(s.parent_navigator_id) == "string" and s.parent_navigator_id ~= "" then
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
	return nil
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
	local live_s = chat_store.session:get()
	local cached = nav_cache[nav_id]
	local is_live = type(live_s) == "table" and live_s.id == nav_id
	local nav_cfg = if is_live and live_s.navigator then live_s.navigator elseif cached and cached.navigator then cached.navigator elseif nav_chat then nav_chat.navigator else nil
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
		elseif nav_chat and type(nav_chat.navigator_avatar) == "string" and nav_chat.navigator_avatar ~= ""
		then nav_chat.navigator_avatar
		else nil
	local avatar_spec = navigator.avatar_for(avatar_id, nav_id)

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
	local crew_ids: { string } = { nav_id }
	local seen_crew: { [string]: boolean } = { [nav_id] = true }

	local function add_crew(cid: string?)
		if type(cid) == "string" and cid ~= "" and not seen_crew[cid] and #crew_ids < splits.MAX then
			seen_crew[cid] = true
			table.insert(crew_ids, cid)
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
			local prompt = if type(det) == "table" and type(det.command) == "string" and det.command ~= ""
				then det.command
				elseif type(det) == "table" and type(det.detail) == "string" and det.detail ~= ""
				then det.detail
				else t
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
		if rid then seen_chat[rid] = true end

		local ch = if cid then child_by_id[cid] else nil
		local ask = (if wid then asks[wid] else nil) or (if rid then asks[rid] else nil)
		local harness = if type(tk.harness) == "string" and tk.harness ~= ""
			then tk.harness
			elseif ch and type(ch.harness_name) == "string" and ch.harness_name ~= ""
			then ch.harness_name
			elseif ch and type(ch.harness) == "string" and ch.harness ~= ""
			then ch.harness
			else nil

		local st: "approval" | "working" | "failed" | "planned" | "done" | "cancelled" = "planned"
		local shelf: "needs" | "working" | "planned" | "completed" = "planned"
		local prio = 4
		local sub = "Planned"
		if ask == "approval" or ask == "question" or ask == "input" then
			st, shelf, prio, sub = "approval", "needs", 1, if ask == "approval" then "Approval" else "Question"
			active_count += 1
		elseif tk.status == "failed" or (tk.status == "running" and ch and ch.status == "failed") then
			st, shelf, prio, sub = "failed", "completed", 3, "Failed"
		elseif tk.status == "running" or tk.status == "reviewing" or tk.status == "landing" or tk.status == "fixRequested" or tk.status == "awaitingInput" then
			st, shelf, prio = "working", "working", 2
			sub = if tk.status == "reviewing" then "Reviewing" elseif tk.status == "landing" then "Landing" elseif tk.status == "fixRequested" then "Fix wave" else "Working"
			active_count += 1
		elseif tk.status == "landed" then
			st, shelf, prio, sub = "done", "completed", 5, "Landed"
			done_count += 1
		elseif tk.status == "cancelled" then
			st, shelf, prio, sub = "cancelled", "completed", 6, "Discarded"
		end

		if type(tk.diffAdded) == "number" or type(tk.diffRemoved) == "number" then
			local add = if type(tk.diffAdded) == "number" then tk.diffAdded else 0
			local rem = if type(tk.diffRemoved) == "number" then tk.diffRemoved else 0
			if add > 0 or rem > 0 then
				sub = `+{add} −{rem}`
			end
		end

		local status_landable = tk.status == "reviewing" or tk.status == "fixRequested" or tk.status == "awaitingInput"
		local has_target = tk.isolation == "worktree" or tk.isolation == "cloud" or tk.isolation == "remote"
			or (type(tk.branch) == "string" and tk.branch ~= "")
			or (tk.isolation == "shared" and wid ~= nil)
		local is_terminal = tk.status == "landed" or tk.status == "failed" or tk.status == "cancelled"

		table.insert(stations, {
			id = tid,
			title = tk_title,
			role = if type(tk.roleName) == "string" and tk.roleName ~= "" then tk.roleName elseif type(tk.role) == "string" and tk.role ~= "" then tk.role else "Worker",
			mark = harness_to_mark(harness),
			state = st,
			shelf = shelf,
			sublabel = sub,
			chat_id = cid,
			priority = prio,
			can_land = status_landable and has_target,
			can_cancel = not is_terminal,
		})
	end

	for _, ch in children_list do
		if type(ch) == "table" and type(ch.id) == "string" and not seen_chat[ch.id] then
			add_crew(ch.id)
			consider_approval(ch.id, ch.title)
			local ask = asks[ch.id]
			local st: "approval" | "working" | "failed" | "planned" | "done" | "cancelled" = "done"
			local shelf: "needs" | "working" | "planned" | "completed" = "completed"
			local prio = 5
			local sub = "Done"
			if ask == "approval" or ask == "question" or ask == "input" then
				st, shelf, prio, sub = "approval", "needs", 1, if ask == "approval" then "Approval" else "Question"
				active_count += 1
			elseif ch.status == "failed" then
				st, shelf, prio, sub = "failed", "completed", 3, "Failed"
			elseif ch.status == "working" or ch.status == "connecting" or ch.status == "waiting" then
				st, shelf, prio, sub = "working", "working", 2, "Working"
				active_count += 1
			else
				done_count += 1
			end
			table.insert(stations, {
				id = `child-{ch.id}`,
				title = if type(ch.title) == "string" and ch.title ~= "" then ch.title else "Worker",
				role = if ch.child_kind == "subagent" then "Subagent" else "Worker",
				mark = harness_to_mark(ch.harness_name or ch.harness or ch.agent),
				state = st,
				shelf = shelf,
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
		nav = nav_cfg,
		board = board,
		goal = if type(board) == "table" and type(board.goal) == "string" then board.goal else "",
		wave = if type(board) == "table" and type(board.wave) == "number" then board.wave else nil,
		preset_id = preset_id,
		preset_label = preset_label,
		access_label = access_label,
		avatar_src = avatar_spec.src,
		glow = avatar_spec.rig.glow,
		cost = format_usd(api_usage),
		stations = ordered,
		all_stations = stations,
		approvals = approvals,
		is_paused = is_paused,
		pause_reason = pause_reason,
		active_count = active_count,
		done_count = done_count,
		total_tasks = #stations,
		crew_ids = crew_ids,
		has_alert = is_paused or #approvals > 0,
	}
end)

local function open_worker_beside(nav_id: string, worker_id: string)
	local members = splits.members:peek()
	if table.find(members, worker_id) then
		splits.focus(worker_id)
		return
	end
	splits.open_many({ nav_id, worker_id }, "columns")
	ui.after(0, function()
		splits.focus(worker_id)
	end)
end

local function station_ring_color(st: string, selected: boolean): string
	if st == "approval" then
		return "$zeron.status.approval"
	elseif st == "failed" then
		return "$zeron.status.failed"
	elseif st == "working" then
		return if selected then "$accent" else "$zeron.status.working"
	elseif st == "done" then
		return if selected then "$accent" else "$zeron.status.done"
	end
	return if selected then "$accent" else "$border"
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

local function orbit_slot(idx: number): number
	-- 1 -> -1, 2 -> +1, 3 -> -2, 4 -> +2, 5 -> -3, 6 -> +3
	local mag = math.ceil(idx / 2)
	return if idx % 2 == 1 then -mag else mag
end

local function pill_blur(): any
	return if finish and finish.clear() then 0 elseif material.see_through() then "$zeron.island.blur" else 0
end

local function deck_surface_bg(): string
	return if finish and finish.enabled() then "$zeron.inset.bg" else "$zeron.window"
end

M.Deck = ui.component(function(): Node
	local deck_w = ui.use_state(920)
	local backdrop_ref = ui.ref()
	local popover_open = ui.use_state(false)
	local busy = ui.use_state(false)

	local shown = ui.computed(function(): boolean
		return M.active_nav_id:get() ~= nil and not M.folded:get()
	end)

	local arc_layout = ui.computed(function(): ArcLayout
		local st = nav_snapshot:get()
		local n = if st then st.total_tasks else 0
		return compute_arc_layout(deck_w:get(), n)
	end)

	local function sync_shader(node: Element)
		local st = nav_snapshot:peek()
		if not st then
			return
		end
		local l = arc_layout:peek()
		local span_half = math.clamp((l.w * 0.44) / l.arc_r, 0.06, 0.78)
		local g = st.glow or { 0.28, 0.86, 1.0 }
		anime.utils.set(node, {
			shaderParam0 = g[1],
			shaderParam1 = g[2],
			shaderParam2 = g[3],
			shaderParam3 = span_half,
			shaderParam8 = l.arc_r,
			shaderParam9 = l.arc_cy,
			shaderParam10 = l.zenith_y,
			shaderParam11 = 9,
			shaderParam12 = if st.has_alert then 1 else 0,
		})
	end

	ui.effect(function()
		nav_snapshot:get()
		arc_layout:get()
		local node = backdrop_ref:peek()
		if node and shown:get() then
			sync_shader(node)
		end
	end)

	local visible_stations = ui.computed(function(): { { idx: number, vm: StationVM } }
		local st = nav_snapshot:get()
		if not st then
			return {}
		end
		local cap = arc_layout:get().max_stations
		local out: { { idx: number, vm: StationVM } } = {}
		for i = 1, math.min(#st.stations, cap) do
			table.insert(out, { idx = i, vm = st.stations[i] })
		end
		return out
	end)

	local function station_coords(slot_k: number): (number, number)
		local l = arc_layout:get()
		local mag = math.abs(slot_k)
		local dx = if mag <= 1 then l.d1 else l.d1 + (mag - 1) * l.d2
		local ang = math.asin(math.clamp(dx / l.arc_r, 0, 0.92))
		if slot_k < 0 then
			ang = -ang
		end
		local sx = l.w * 0.5 + math.sin(ang) * l.arc_r
		local sy = l.arc_cy - math.cos(ang) * l.arc_r
		return sx, sy
	end

	local function popover_task_row(first: StationVM, row: State<StationVM>): Node
		local function cur(): StationVM
			return row:get() or first
		end
		return ui.row {
			w_full = true,
			min_w = 0,
			px = "$space.2",
			py = "$space.1",
			gap = "$space.2",
			items = "center",
			rounded = "$radius.md",
			cursor = function(): string
				return if cur().chat_id then "pointer" else "default"
			end,
			hover = { bg = "$hover" },
			on_click = function()
				local vm = row:peek() or first
				local st = nav_snapshot:peek()
				if vm.chat_id and st then
					popover_open:set(false)
					open_worker_beside(st.nav_id, vm.chat_id)
				end
			end,
			ui.div {
				w = 16,
				h = 16,
				shrink = 0,
				items = "center",
				justify = "center",
				ui.presence(function(): string
					return cur().mark or ""
				end, function(mark_name: string): Node
					if mark_name == "" then
						return ui.div {
							w = 6,
							h = 6,
							rounded = "$radius.full",
							bg = function(): string
								return station_text_color(cur().state)
							end,
						}
					end
					return ds.Mark { name = mark_name :: any, size = 13, bare = true }
				end),
			},
			ui.column {
				grow = 1,
				min_w = 0,
				ds.FadeText {
					function(): string
						return cur().title
					end,
					w_full = true,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
				},
				ui.text {
					function(): string
						local vm = cur()
						return `{vm.role} · {vm.sublabel}`
					end,
					literal = true,
					text_size = "$font.size.xs",
					color = function(): string
						return station_text_color(cur().state)
					end,
					truncate = true,
				},
			},
			ui.show(function(): boolean
				return cur().can_land
			end, ds.Button {
				tone = "secondary",
				size = "xs",
				on_click = function()
					local vm = row:peek() or first
					local st = nav_snapshot:peek()
					if not st then
						return
					end
					local p = navigator.land_task(st.nav_id, vm.id)
					if p and p.after then
						p:after(function()
							toast.show { title = "Task landed", body = vm.title, tone = "success" }
						end, function(err: any)
							toast.show { title = "Could not land task", body = err_message(err), tone = "danger" }
						end)
					end
				end,
				"Land",
			}),
			ui.show(function(): boolean
				local vm = cur()
				return vm.can_cancel and not vm.can_land
			end, ds.IconButton {
				icon = "close",
				label = "Cancel task",
				tooltip = "Cancel task",
				size = "sm",
				tone = "quiet",
				on_click = function()
					local vm = row:peek() or first
					local st = nav_snapshot:peek()
					if not st then
						return
					end
					local p = navigator.discard_task(st.nav_id, vm.id, "Cancelled from Horizon")
					if p and p.after then
						p:after(function() end, function(err: any)
							toast.show { title = "Could not cancel task", body = err_message(err), tone = "danger" }
						end)
					end
				end,
			}),
		}
	end

	local function mission_popover_body(): Node
		local function cur_st(): any
			return nav_snapshot:get()
		end
		local function save_preset(pid: string)
			local st = nav_snapshot:peek()
			if not st then
				return
			end
			local cur_nav = st.nav
			local next_nav: { [string]: any } = if type(cur_nav) == "table" then table.clone(cur_nav) else {}
			next_nav.crewPresetId = pid
			popover_open:set(false)
			local p = navigator.set_chat_navigator(st.nav_id, "navigator", next_nav)
			if p and p.after then
				p:after(function() end, function(err: any)
					toast.show { title = "Could not switch fleet preset", body = err_message(err), tone = "danger" }
				end)
			end
		end
		local function shelf_list(kind: string): any
			return ui.computed(function(): { StationVM }
				local st = cur_st()
				if not st then
					return {}
				end
				local out: { StationVM } = {}
				for _, vm in st.all_stations do
					if vm.shelf == kind then
						table.insert(out, vm)
					end
				end
				return out
			end)
		end
		local function shelf_section(title: string, kind: string, hue: string): Node
			local list = shelf_list(kind)
			return ui.show(function(): boolean
				return #list:get() > 0
			end, ui.column {
				w_full = true,
				gap = "$zeron.list.gap",
				ui.row {
					w_full = true,
					px = "$space.2",
					pt = "$space.1",
					items = "center",
					justify = "between",
					ui.text {
						title,
						literal = true,
						text_size = ui.raw(10, "mission popover shelf heading"),
						weight = "$font.weight.semibold",
						color = hue,
					},
					ui.text {
						function(): string
							return tostring(#list:get())
						end,
						literal = true,
						text_size = ui.raw(10, "mission popover shelf count"),
						color = "$text.tertiary",
						tabular = true,
					},
				},
				ui.each(list, function(vm: StationVM, _i: number, row: State<StationVM>): Node
					return popover_task_row(vm, row)
				end, {
					key = function(vm: StationVM): string
						return vm.id
					end,
					w_full = true,
					gap = "$zeron.list.gap",
				}),
			})
		end
		return ui.column {
			w_full = true,
			gap = "$space.2",
			p = "$space.2",
			-- Mission header
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.presence(function(): string
					local st = cur_st()
					return if st then st.avatar_src else ""
				end, function(src: string): Node
					if src == "" then
						return ds.Icon { name = "star", size = 16, color = "$accent" }
					end
					return ui.image {
						src = src,
						w = 34,
						h = 34,
						fit = "cover",
						rounded = "$radius.full",
						shrink = 0,
					}
				end),
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					ds.FadeText {
						function(): string
							local st = cur_st()
							if not st then
								return "Navigator"
							end
							return if st.wave then `{st.title} · Wave {st.wave}` else st.title
						end,
						w_full = true,
						text_size = "$font.size.sm",
						weight = "$font.weight.semibold",
					},
					ui.text {
						function(): string
							local st = cur_st()
							return if st then `{st.preset_label} · {st.access_label}` else ""
						end,
						literal = true,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
						truncate = true,
					},
				},
				ds.IconButton {
					icon = "tuning",
					label = "Configure fleet",
					tooltip = "Configure fleet & guardrails",
					size = "sm",
					tone = "quiet",
					on_click = function()
						local st = nav_snapshot:peek()
						popover_open:set(false)
						navigator.open_crew_settings(if st then st.preset_id else nil)
					end,
				},
			},
			-- Goal text
			ui.show(function(): boolean
				local st = cur_st()
				return st ~= nil and st.goal ~= ""
			end, ui.text {
				function(): string
					local st = cur_st()
					return if st then st.goal else ""
				end,
				literal = true,
				w_full = true,
				wrap = true,
				lines = 3,
				truncate = true,
				text_size = "$font.size.xs",
				color = "$text.secondary",
			}),
			Menu.Rule {},
			-- Grouped reactive task shelves
			ui.show(function(): boolean
				local st = cur_st()
				return st ~= nil and #st.all_stations > 0
			end, ui.scroll {
				w_full = true,
				max_h = ui.raw(240, "bounded task list inside mission popover"),
				overscroll = "contain",
				ui.column {
					w_full = true,
					gap = "$space.1",
					shelf_section("Needs you", "needs", "$zeron.status.approval"),
					shelf_section("Working", "working", "$zeron.status.working"),
					shelf_section("Planned", "planned", "$text.tertiary"),
					shelf_section("Completed", "completed", "$zeron.status.done"),
				},
			}, ui.text {
				"No tasks planned yet — send a goal to dispatch your fleet.",
				literal = true,
				px = "$space.1",
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				wrap = true,
			}),
			Menu.Rule {},
			-- Fleet preset quick switcher
			Menu.Group {
				heading = "Fleet preset",
				ui.each(navigator.presets, function(p: any): Node
					local pid = p.id
					return Menu.Row {
						label = p.name,
						checked = function(): boolean
							local st = cur_st()
							return st ~= nil and st.preset_id == pid
						end,
						on_click = function()
							save_preset(pid)
						end,
					}
				end, {
					key = function(p: any): string
						return p.id
					end,
					w_full = true,
					gap = "$zeron.list.gap",
				}),
			},
			Menu.Rule {},
			-- Quick footer actions
			ui.row {
				w_full = true,
				gap = "$space.1",
				ds.Button {
					tone = "secondary",
					size = "xs",
					grow = 1,
					disabled = function(): boolean
						local st = cur_st()
						return not st or #st.crew_ids < 2
					end,
					on_click = function()
						local st = nav_snapshot:peek()
						popover_open:set(false)
						if st and #st.crew_ids >= 2 then
							local ids = st.crew_ids
							local preset_layout: any = if #ids == 3 then "studio" elseif #ids >= 4 then "grid" else "columns"
							splits.open_many(ids, preset_layout)
						end
					end,
					function(): string
						local st = cur_st()
						local n = if st then #st.crew_ids else 0
						return if n >= 2 then `Split fleet ({n})` else "Split fleet"
					end,
				},
				ds.Button {
					tone = "ghost",
					size = "xs",
					on_click = function()
						popover_open:set(false)
						local panel: any = boundary.load("@app/screens/panel")
						if panel and panel.show_mission then
							panel.show_mission()
						end
					end,
					"Mission tab",
				},
				ds.Button {
					tone = "ghost",
					size = "xs",
					on_click = function()
						popover_open:set(false)
						M.folded:set(true)
					end,
					"Fold",
				},
			},
		}
	end

	local captain_zenith = ui.button {
		id = "horizon-deck-captain",
		absolute = true,
		left = function(): number
			return math.floor(arc_layout:get().w * 0.5 - 52)
		end,
		top = ui.raw(14, "captain zenith perched on arc crest"),
		w = ui.raw(104, "centered captain zenith slot"),
		items = "center",
		gap = "$zeron.space.hair",
		cursor = "pointer",
		bg = "#00000000",
		rounded = "$radius.xl",
		py = "$zeron.space.hair",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		label = "Mission control",
		tooltip = "Mission control & fleet",
		expanded = popover_open,
		on_click = function()
			local st = nav_snapshot:peek()
			if st then
				local focused = splits.focused:peek()
				if focused and focused ~= st.nav_id and table.find(splits.members:peek(), st.nav_id) then
					splits.focus(st.nav_id)
					return
				end
			end
			popover_open:set(not popover_open:peek())
		end,
		ui.column {
			w_full = true,
			items = "center",
			gap = ui.raw(3, "portrait to captain caption gap"),
			ui.div {
				w = ui.raw(40, "captain zenith ring"),
				h = ui.raw(40, "captain zenith ring"),
				rounded = "$radius.full",
				items = "center",
				justify = "center",
				border = 1.5,
				border_color = function(): string
					local st = nav_snapshot:get()
					if st and st.has_alert then
						return "$zeron.status.approval"
					end
					local focused = splits.focused:get()
					if st and (not focused or focused == st.nav_id) then
						return "$accent"
					end
					return "$border"
				end,
				bg = "$zeron.composer.tint",
				shadow = "$shadow.sm",
				ui.presence(function(): string
					local st = nav_snapshot:get()
					return if st then st.avatar_src else ""
				end, function(src: string): Node
					if src == "" then
						return ds.Icon { name = "star", size = 16, color = "$accent" }
					end
					return ui.image {
						src = src,
						w = ui.raw(34, "captain zenith avatar"),
						h = ui.raw(34, "captain zenith avatar"),
						fit = "cover",
						rounded = "$radius.full",
					}
				end),
			},
			ui.row {
				items = "center",
				gap = ui.raw(3, "label and chevron"),
				max_w = ui.raw(100, "cap zenith caption"),
				ds.FadeText {
					function(): string
						local st = nav_snapshot:get()
						if not st then
							return "Navigator"
						end
						return if st.wave then `Wave {st.wave}` else st.preset_label
					end,
					shrink = 1,
					text_size = "$font.size.xs",
					weight = "$font.weight.semibold",
					color = "$text.primary",
				},
				ds.Icon { name = "alt-arrow-down", size = 9, color = "$text.tertiary" },
			},
			ui.text {
				function(): string
					local st = nav_snapshot:get()
					if not st then
						return ""
					end
					if st.total_tasks == 0 then
						return "On deck"
					end
					if st.active_count > 0 then
						return `{st.active_count} active · {st.total_tasks}`
					end
					return `{st.done_count}/{st.total_tasks} landed`
				end,
				literal = true,
				text_size = ui.raw(10, "micro orbital telemetry"),
				color = "$text.tertiary",
				tabular = true,
			},
		},
	}

	return ui.show(shown, function(): Node
		return ui.column {
			id = "horizon-fleet-deck",
			w_full = true,
			shrink = 0,
			relative = true,
			on_resize = function(size: { w: number, h: number })
				if size.w >= 100 and math.abs(deck_w:peek() - size.w) >= 2 then
					deck_w:set(size.w)
				end
			end,
			-- Orbital Arc stage (bounded height so outer stations never spill behind the chat card)
			ui.div {
				w_full = true,
				h = ui.raw(DECK_H, "orbital horizon deck height"),
				relative = true,
				overflow = "hidden",
				-- WGSL Celestial Horizon backdrop
				ui.div {
					ref = backdrop_ref,
					absolute = true,
					left = 0,
					right = 0,
					top = 0,
					bottom = 0,
					pointer_events = "none",
					aria_hidden = true,
					bg_shader = DECK_SHADER,
					shader_params = { { 0.28, 0.86, 1.0, 0.26 }, "$text.primary", { 1100, 1134, 34, 9 }, { 0, 0, 0, 0 } },
					on_mount = sync_shader,
				},
				-- Left-wing subtle mission title & policy caption (auto-hides when stations extend near edge)
				ui.column {
					id = "horizon-deck-caption",
					absolute = true,
					left = ui.raw(16, "left wing caption inset"),
					top = ui.raw(14, "left wing caption"),
					max_w = ui.raw(160, "keep clear of orbiting stations"),
					gap = "$zeron.space.hair",
					hidden = function(): boolean
						return not arc_layout:get().show_left_caption
					end,
					pointer_events = "none",
					ds.FadeText {
						function(): string
							local st = nav_snapshot:get()
							return if st then st.title else ""
						end,
						w_full = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
					ui.text {
						function(): string
							local st = nav_snapshot:get()
							if not st then
								return ""
							end
							return if st.cost then `{st.preset_label} · {st.cost}` else st.preset_label
						end,
						literal = true,
						text_size = ui.raw(10, "subtle wing metadata"),
						color = "$text.tertiary",
						truncate = true,
					},
				},
				-- Orbiting Worker / Reviewer stations along the arc
				ui.each(visible_stations, function(entry: { idx: number, vm: StationVM }, _i: number, row: State<{ idx: number, vm: StationVM }>): Node
					local function cur(): { idx: number, vm: StationVM }
						return row:get() or entry
					end
					local function is_open(): boolean
						local cid = cur().vm.chat_id
						if not cid then
							return false
						end
						return table.find(splits.members:get(), cid) ~= nil or splits.focused:get() == cid
					end
					local function is_focused(): boolean
						local cid = cur().vm.chat_id
						return cid ~= nil and splits.focused:get() == cid
					end
					return ui.button {
						id = `horizon-station-{entry.vm.id}`,
						absolute = true,
						left = function(): number
							local sx = station_coords(orbit_slot(cur().idx))
							return math.floor(sx - arc_layout:get().st_w * 0.5)
						end,
						top = function(): number
							local _, sy = station_coords(orbit_slot(cur().idx))
							return math.floor(sy - 16)
						end,
						w = function(): number
							return ui.raw(arc_layout:get().st_w, "orbiting worker station slot")
						end,
						items = "center",
						cursor = function(): string
							return if cur().vm.chat_id then "pointer" else "default"
						end,
						bg = "#00000000",
						rounded = "$radius.lg",
						py = "$zeron.space.hair",
						hover = { bg = "$hover" },
						active = { bg = "$pressed" },
						focus = control.ring,
						label = function(): string
							local vm = cur().vm
							return `{vm.title} ({vm.sublabel})`
						end,
						tooltip = ds.Tooltip {
							function(): string
								local vm = cur().vm
								local action = if vm.chat_id then " · Click to inspect beside Captain" else ""
								return `{vm.title} · {vm.role} · {vm.sublabel}{action}`
							end,
						},
						on_click = function()
							local vm = (row:peek() or entry).vm
							local st = nav_snapshot:peek()
							if vm.chat_id and st then
								open_worker_beside(st.nav_id, vm.chat_id)
							else
								popover_open:set(true)
							end
						end,
						ui.column {
							w_full = true,
							items = "center",
							gap = ui.raw(3, "disc to station label"),
							ui.div {
								w = ui.raw(30, "worker orbital disc"),
								h = ui.raw(30, "worker orbital disc"),
								rounded = "$radius.full",
								relative = true,
								items = "center",
								justify = "center",
								border = function(): number
									return if is_focused() or cur().vm.state == "approval" then 1.5 else 1
								end,
								border_color = function(): string
									return station_ring_color(cur().vm.state, is_open())
								end,
								bg = function(): string
									local vm = cur().vm
									if vm.state == "approval" then
										return "$zeron.tone.warning.wash"
									elseif is_open() then
										return "$zeron.tone.accent.wash"
									end
									return if material.see_through() then "$zeron.composer.tint" else "$zeron.composer.solid"
								end,
								ui.presence(function(): string
									return cur().vm.mark or ""
								end, function(mark_name: string): Node
									if mark_name == "" then
										return ui.div {
											w = 7,
											h = 7,
											rounded = "$radius.full",
											bg = function(): string
												return station_text_color(cur().vm.state)
											end,
										}
									end
									return ds.Mark { name = mark_name :: any, size = 14, bare = true }
								end),
								ui.show(function(): boolean
									local s = cur().vm.state
									return s == "working" or s == "approval" or s == "done" or s == "failed"
								end, function(): Node
									return ui.div {
										absolute = true,
										right = ui.raw(-1, "orbital status dot"),
										bottom = ui.raw(-1, "orbital status dot"),
										w = ui.raw(9, "orbital status cutout"),
										h = ui.raw(9, "orbital status cutout"),
										rounded = "$radius.full",
										bg = deck_surface_bg,
										items = "center",
										justify = "center",
										pointer_events = "none",
										ui.div {
											w = ui.raw(5.5, "orbital status core"),
											h = ui.raw(5.5, "orbital status core"),
											rounded = "$radius.full",
											bg = function(): string
												return station_text_color(cur().vm.state)
											end,
										},
									}
								end),
							},
							ds.FadeText {
								function(): string
									return cur().vm.title
								end,
								max_w = function(): number
									return ui.raw(arc_layout:get().st_w - 4, "station label width")
								end,
								text_size = ui.raw(11, "station title"),
								weight = function(): any
									return if is_open() then "$font.weight.semibold" else "$font.weight.medium"
								end,
								color = function(): string
									return if is_open() then "$text.primary" else "$text.secondary"
								end,
							},
							ui.text {
								function(): string
									return cur().vm.sublabel
								end,
								literal = true,
								text_size = ui.raw(10, "station micro status"),
								color = function(): string
									return station_text_color(cur().vm.state)
								end,
								truncate = true,
								tabular = true,
							},
						},
					}
				end, {
					key = function(entry: { idx: number, vm: StationVM }): string
						return entry.vm.id
					end,
				}),
				-- Center Captain Zenith + Mission Control Popover
				ui.popover(Menu.panel {
					id = "horizon-mission-popover",
					open = popover_open,
					anchor = captain_zenith,
					placement = { side = "bottom", align = "center", offset = 4 },
					w = ui.raw(332, "mission control popover width"),
					p = "$space.1",
					build = mission_popover_body,
				}),
				-- Right-wing floating control pill (overflow count, Solo/Split fleet, Fold deck)
				ui.row {
					id = "horizon-deck-controls",
					absolute = true,
					right = ui.raw(16, "right wing deck controls inset"),
					top = ui.raw(12, "right wing deck controls"),
					items = "center",
					gap = "$zeron.space.hair",
					px = "$zeron.space.hair",
					py = "$zeron.space.hair",
					rounded = "$radius.full",
					border = 1,
					border_color = "$border.subtle",
					bg = function(): string
						return if material.see_through() then "$zeron.island.tint" else "$zeron.composer.solid"
					end,
					ui.show(function(): boolean
						local st = nav_snapshot:get()
						local cap = arc_layout:get().max_stations
						return st ~= nil and st.total_tasks > cap
					end, ds.Button {
						id = "horizon-overflow-tasks",
						size = "xs",
						tone = "ghost",
						on_click = function()
							popover_open:set(true)
						end,
						function(): string
							local st = nav_snapshot:get()
							local cap = arc_layout:get().max_stations
							return if st then `+{st.total_tasks - cap}` else ""
						end,
					}),
					ui.show(function(): boolean
						return #splits.members:get() >= 2
					end, ds.IconButton {
						id = "horizon-solo-captain",
						icon = "collapse-arrows",
						label = "Solo Captain",
						tooltip = "Return to solo Captain view",
						tooltip_side = "bottom",
						size = "sm",
						tone = "quiet",
						on_click = function()
							local st = nav_snapshot:peek()
							if not st then
								return
							end
							for _, mid in table.clone(splits.members:peek()) do
								if mid ~= st.nav_id then
									splits.close(mid)
								end
							end
							route.open_session(st.nav_id)
						end,
					}),
					ui.show(function(): boolean
						local st = nav_snapshot:get()
						return st ~= nil and #st.crew_ids >= 2 and #splits.members:get() < 2
					end, ds.IconButton {
						id = "horizon-split-fleet",
						icon = "split-columns",
						label = "Open fleet in Split",
						tooltip = "Open fleet in Split",
						tooltip_side = "bottom",
						size = "sm",
						tone = "quiet",
						on_click = function()
							local st = nav_snapshot:peek()
							if st and #st.crew_ids >= 2 then
								local ids = st.crew_ids
								local preset_layout: any = if #ids == 3 then "studio" elseif #ids >= 4 then "grid" else "columns"
								splits.open_many(ids, preset_layout)
							end
						end,
					}),
					ds.IconButton {
						id = "horizon-fold-deck",
						icon = "alt-arrow-up",
						label = "Fold Horizon Deck",
						tooltip = "Fold Horizon into Bridge Pill",
						tooltip_side = "bottom",
						size = "sm",
						tone = "quiet",
						on_click = function()
							popover_open:set(false)
							M.folded:set(true)
						end,
					},
				},
			},
			-- Inline Needs-You / Guardrail Beacon (only appears when action is needed)
			ui.show(function(): boolean
				local st = nav_snapshot:get()
				return st ~= nil and st.has_alert
			end, function(): Node
				return ui.row {
					id = "horizon-alert-bar",
					w_full = true,
					px = "$space.4",
					py = "$space.1",
					justify = "center",
					ui.row {
						max_w = ui.raw(640, "alert bar aligned to conversation width"),
						items = "center",
						gap = "$space.2",
						px = "$space.3",
						py = "$space.1",
						rounded = "$radius.full",
						bg = "$zeron.tone.warning.wash",
						border = 1,
						border_color = "$zeron.tone.warning.edge",
						ds.Badge {
							function(): string
								local st = nav_snapshot:get()
								if st and st.is_paused then
									return "Guardrail"
								end
								local n = if st then #st.approvals else 0
								local first = st and st.approvals[1]
								local base = if first and first.is_approval then "Approval" else "Question"
								return if n > 1 then `{base} ({n})` else base
							end,
							tone = "warning",
							size = "sm",
						},
						ds.FadeText {
							function(): string
								local st = nav_snapshot:get()
								if not st then
									return ""
								end
								if st.is_paused then
									return pause_label(st.pause_reason)
								end
								local first = st.approvals[1]
								return if first then `{first.title}: {first.prompt}` else ""
							end,
							grow = 1,
							min_w = 0,
							text_size = "$font.size.xs",
							color = "$text.primary",
						},
						ds.Button {
							tone = "primary",
							size = "xs",
							disabled = busy,
							on_click = function()
								local st = nav_snapshot:peek()
								if not st then
									return
								end
								if st.is_paused then
									local _, opts = guardrail_action(st.pause_reason)
									busy:set(true)
									local p = navigator.continue_mission(st.nav_id, opts :: any)
									if p and p.after then
										p:after(function()
											busy:set(false)
										end, function(err: any)
											busy:set(false)
											toast.show { title = "Could not continue", body = err_message(err), tone = "danger" }
										end)
									else
										busy:set(false)
									end
									return
								end
								local first = st.approvals[1]
								if not first then
									return
								end
								if first.is_approval and first.req_id ~= "" then
									busy:set(true)
									local p = chat_store.respond_child(first.child_id, first.req_id, "once")
									if p and p.after then
										p:after(function()
											busy:set(false)
										end, function(err: any)
											busy:set(false)
											toast.show { title = "Could not approve", body = err_message(err), tone = "danger" }
										end)
									else
										busy:set(false)
									end
								else
									open_worker_beside(st.nav_id, first.child_id)
								end
							end,
							function(): string
								local st = nav_snapshot:get()
								if st and st.is_paused then
									local lbl = guardrail_action(st.pause_reason)
									return lbl
								end
								local first = st and st.approvals[1]
								return if first and first.is_approval then "Allow once" else "Open"
							end,
						},
						ds.Button {
							tone = "ghost",
							size = "xs",
							disabled = busy,
							on_click = function()
								local st = nav_snapshot:peek()
								if not st then
									return
								end
								if st.is_paused then
									chat_store.interrupt(st.nav_id)
									return
								end
								local first = st.approvals[1]
								if first and first.is_approval and first.req_id ~= "" then
									busy:set(true)
									local p = chat_store.respond_child(first.child_id, first.req_id, "deny")
									if p and p.after then
										p:after(function()
											busy:set(false)
										end, function()
											busy:set(false)
										end)
									else
										busy:set(false)
									end
								elseif first then
									open_worker_beside(st.nav_id, first.child_id)
								end
							end,
							function(): string
								local st = nav_snapshot:get()
								if st and st.is_paused then
									return "Stop"
								end
								local first = st and st.approvals[1]
								return if first and first.is_approval then "Deny" else "Inspect"
							end,
						},
					},
				}
			end),
		}
	end)
end)

-- Centered top-bar Bridge Pill:
-- 1) When a Navigator's Horizon Deck is folded -> glowing Captain pill with live task dots (click to unfurl)
-- 2) When on a regular chat (with <= 1 session tab) -> ultra-quiet agent + title + project/branch capsule
M.BridgePill = ui.component(function(): Node
	local regular_info = ui.computed(function(): { title: string, mark: string?, detail: string }?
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
		local harness = if live and live.id == sid then (live.harness or live.agent) elseif c then (c.harness or c.agent) else nil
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
		local parts: { string } = {}
		if proj_name and proj_name ~= "" then
			table.insert(parts, proj_name)
		end
		if type(branch) == "string" and branch ~= "" then
			table.insert(parts, branch)
		end
		return {
			title = title,
			mark = harness_to_mark(harness),
			detail = table.concat(parts, " · "),
		}
	end)

	local mode = ui.computed(function(): string
		if constellation.drawer_open:get() or route.current:get().name ~= "session" then
			return "none"
		end
		if M.active_nav_id:get() ~= nil then
			return if M.folded:get() then "nav_folded" else "none"
		end
		return if regular_info:get() ~= nil then "regular" else "none"
	end)

	local folded_dots = ui.computed(function(): { StationVM }
		local st = nav_snapshot:get()
		if not st then
			return {}
		end
		local out: { StationVM } = {}
		for i = 1, math.min(#st.stations, 5) do
			table.insert(out, st.stations[i])
		end
		return out
	end)

	return ui.row {
		id = "horizon-bridge-pill-wrap",
		absolute = true,
		left = 0,
		right = 0,
		top = function(): number
			return ui.raw(ds.TitleBar.middle() - 14, "centered on titlebar middle")
		end,
		h = ui.raw(28, "bridge pill bar slot"),
		justify = "center",
		items = "center",
		pointer_events = "none",
		ui.presence(mode, function(which: string): Node
			if which == "none" then
				return ui.div {}
			end
			if which == "nav_folded" then
				return ui.button {
					id = "horizon-bridge-pill",
					h = ui.raw(28, "folded navigator bridge pill height"),
					pl = ui.raw(5, "concentric inset around captain mini portrait"),
					pr = "$space.2",
					gap = "$space.2",
					items = "center",
					rounded = "$radius.full",
					cursor = "pointer",
					pointer_events = "auto",
					border = 1,
					border_color = function(): string
						local st = nav_snapshot:get()
						return if st and st.has_alert then "$zeron.status.approval" else "$zeron.composer.edge"
					end,
					bg = function(): string
						return if material.see_through() then "$zeron.island.tint" else "$zeron.composer.solid"
					end,
					backdrop_blur = pill_blur,
					shadow = "$zeron.island.shadow",
					hover = { bg = "$hover" },
					active = { bg = "$pressed" },
					focus = control.ring,
					label = "Expand Horizon Deck",
					tooltip = "Expand Orbital Horizon Deck",
					tooltip_placement = { side = "bottom", align = "center", offset = 6 },
					on_click = function()
						M.folded:set(false)
					end,
					ui.presence(function(): string
						local st = nav_snapshot:get()
						return if st then st.avatar_src else ""
					end, function(src: string): Node
						if src == "" then
							return ds.Icon { name = "star", size = 14, color = "$accent" }
						end
						return ui.image {
							src = src,
							w = 20,
							h = 20,
							fit = "cover",
							rounded = "$radius.full",
							shrink = 0,
						}
					end),
					ds.FadeText {
						function(): string
							local st = nav_snapshot:get()
							return if st then st.title else "Navigator"
						end,
						max_w = ui.raw(168, "folded navigator title"),
						text_size = "$font.size.xs",
						weight = "$font.weight.semibold",
						color = "$text.primary",
					},
					ui.show(function(): boolean
						return #folded_dots:get() > 0
					end, ui.each(folded_dots, function(vm: StationVM, _i: number, row: State<StationVM>): Node
						return ui.div {
							w = ui.raw(6, "folded fleet mini status dot"),
							h = ui.raw(6, "folded fleet mini status dot"),
							shrink = 0,
							rounded = "$radius.full",
							bg = function(): string
								local cur = row:get() or vm
								return station_text_color(cur.state)
							end,
						}
					end, {
						key = function(vm: StationVM): string
							return vm.id
						end,
						direction = "row",
						items = "center",
						gap = ui.raw(3, "spacing between fleet mini dots"),
					})),
					ui.text {
						function(): string
							local st = nav_snapshot:get()
							if not st then
								return ""
							end
							if st.has_alert then
								return "Needs you"
							elseif st.active_count > 0 then
								return `{st.active_count} active`
							elseif st.total_tasks > 0 then
								return `{st.done_count}/{st.total_tasks}`
							end
							return st.preset_label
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
					ds.Icon { name = "alt-arrow-down", size = 11, color = "$text.tertiary" },
				}
			end
			-- Regular chat quiet floating Bridge Pill
			return ui.button {
				id = "horizon-regular-pill",
				h = ui.raw(26, "quiet regular-chat bridge pill"),
				px = "$space.3",
				gap = "$zeron.space.tight",
				items = "center",
				rounded = "$radius.full",
				cursor = "pointer",
				pointer_events = "auto",
				border = 1,
				border_color = "$border.subtle",
				bg = function(): string
					return if material.see_through() then "$zeron.island.tint" else "$zeron.composer.solid"
				end,
				backdrop_blur = pill_blur,
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = control.ring,
				label = "Jump to chat",
				tooltip = "Quick switch (⌘K)",
				tooltip_placement = { side = "bottom", align = "center", offset = 6 },
				on_click = function()
					view.palette:set(true)
				end,
				ui.presence(function(): string
					local info = regular_info:get()
					return if info and info.mark then info.mark else ""
				end, function(mark_name: string): Node
					if mark_name == "" then
						return ui.div { w = 6, h = 6, rounded = "$radius.full", bg = "$accent", shrink = 0 }
					end
					return ds.Mark { name = mark_name :: any, size = 13, bare = true }
				end),
				ds.FadeText {
					function(): string
						local info = regular_info:get()
						return if info then info.title else ""
					end,
					max_w = ui.raw(210, "regular session title in bridge pill"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ui.show(function(): boolean
					local info = regular_info:get()
					return info ~= nil and info.detail ~= ""
				end, ui.text {
					function(): string
						local info = regular_info:get()
						return if info then info.detail else ""
					end,
					literal = true,
					max_w = ui.raw(160, "project and branch detail"),
					truncate = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				}),
			}
		end),
	}
end)

return M
