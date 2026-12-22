-- Celestial Horizon Arc for New Chat: the connected agents ride a wheel along a
-- quiet compass arc, the active one at its top, with a subtle "+" station at its
-- end to add more. A drag turns the wheel and a flick spins it; it comes to rest
-- on an agent, which the new chat then starts with. Mirrors Navigator's hero
-- slot. Home keeps the compass visible after the wheel folds away.

local ds = require("@ds")
local AgentMark = require("@ds/agent_mark")
local material = require("@ds/material")
local motion = require("@ds/motion")
local locale = require("@ds/locale")
local finish = require("@ds/decoration").glass
local store = require("@app/screens/chat/store")
local shared = require("@app/screens/chat/shared")
local route = require("@app/screens/shell/route")

local M = {}

-- Both the wheel and the drafting compass use the same eight-point star.
M.POLARIS = [[
fn sd_star4(p: vec2<f32>, r: f32) -> f32 {
	let ap = abs(p);
	let w = max(r * 0.24, 0.8);
	let inv_len = 1.0 / length(vec2<f32>(1.0 / max(r, 1.0), 1.0 / w));
	let d_h = (ap.x / max(r, 1.0) + ap.y / w - 1.0) * inv_len;
	let d_v = (ap.y / max(r, 1.0) + ap.x / w - 1.0) * inv_len;
	return min(d_h, d_v);
}

fn polaris(sp: vec2<f32>, star_r: f32, is_light: f32, breath: f32) -> vec4<f32> {
	let rot = vec2<f32>(sp.x + sp.y, sp.y - sp.x) * 0.70710678;
	let d_major = sd_star4(sp, star_r);
	let d_minor = sd_star4(rot, star_r * 0.58);
	let s_major = 1.0 - smoothstep(-0.55, 0.75, d_major);
	let s_minor = (1.0 - smoothstep(-0.5, 0.7, d_minor)) * 0.62;
	let star_shape = clamp(max(s_major, s_minor), 0.0, 1.0);
	let star_glow = exp(-length(sp) / max(star_r * 1.35, 1.0)) * (0.24 + breath * 0.07);
	let gold = mix(vec3<f32>(0.97, 0.80, 0.36), vec3<f32>(0.76, 0.52, 0.10), is_light);
	let core = mix(vec3<f32>(1.0, 0.96, 0.84), vec3<f32>(0.96, 0.82, 0.46), is_light);
	let core_mix = 1.0 - smoothstep(0.0, star_r * 0.32, length(sp));

	let ga = clamp(star_glow, 0.0, 1.0);
	let halo = vec4<f32>(gold * ga, ga);

	let sa = star_shape * 0.94;
	let star_rgb = mix(gold, core, core_mix * 0.7);
	return vec4<f32>(star_rgb * sa, sa) + halo * (1.0 - sa);
}
]]

local HORIZON_ARC_SHADER = ui.shader(M.POLARIS .. [[
fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p;
	let sz = input.size;
	let glow = input.params[0].rgb;
	let ink = input.params[1].rgb;
	let arc_r = max(input.params[2].x, 40.0);
	let arc_cy = input.params[2].y;
	let span_half = max(input.params[2].z, 0.35);
	let zenith_r = max(input.params[2].w, 16.0);
	let breath = input.params[3].x;
	let polaris_y = input.params[3].y;
	// Radians from the top to the next agent, and from there to each one after
	let step_inner = max(input.params[0].w, 0.01);
	let step_outer = max(input.params[3].z, 0.01);
	let turn = input.params[3].w;

	let ink_luma = dot(ink, vec3<f32>(0.2126, 0.7152, 0.0722));
	let is_light = step(ink_luma, 0.5);

	let cx = sz.x * 0.5;
	let zenith_y = arc_cy - arc_r;

	let dp = p - vec2<f32>(cx, arc_cy);
	let dist = length(dp);
	let angle = atan2(dp.x, -dp.y);
	let abs_a = abs(angle);
	let span_fade = 1.0 - smoothstep(span_half * 0.58, span_half, abs_a);

	// Porter-Duff premultiplied accumulation for clean dark/light/glass compositing
	var pm = vec3<f32>(0.0);
	var alpha = 0.0;

	// 1. Soft radial zenith halo behind the active agent (feathered smoothly inside box bounds)
	let edge_fade = smoothstep(0.0, 26.0, p.y)
		* smoothstep(0.0, 22.0, sz.y - p.y)
		* smoothstep(0.0, 28.0, p.x)
		* smoothstep(0.0, 28.0, sz.x - p.x);
	let hz = p - vec2<f32>(cx, zenith_y);
	let halo_r = zenith_r * (2.45 + breath * 0.22);
	let hd = length(vec2<f32>(hz.x * 0.84, hz.y * 1.08)) / max(halo_r, 1.0);
	let halo_env = exp(-hd * hd * 2.55) * edge_fade;
	let halo_a = halo_env * mix(0.26 + breath * 0.06, 0.16 + breath * 0.04, is_light);
	pm = glow * halo_a;
	alpha = halo_a;

	// 2. Primary horizon arc, concentric inner hairline, and graduated degree ticks
	let d_main = abs(dist - arc_r);
	let main_line = (1.0 - smoothstep(0.45, 1.35, d_main)) * span_fade;

	let inner_fade = 1.0 - smoothstep(span_half * 0.42, span_half * 0.80, abs_a);
	let d_inner = abs(dist - (arc_r - 12.0));
	let inner_line = (1.0 - smoothstep(0.35, 1.15, d_inner)) * inner_fade;

	// Ticks are cut into the wheel, four to an agent and the long one halfway between two, so they turn with it
	let beyond = step(step_inner, abs_a);
	let from_top = mix(abs_a / step_inner, 1.0 + (abs_a - step_inner) / step_outer, beyond);
	let along = (from_top * sign(angle) + turn) * 4.0;
	let tick_idx = round(along);
	let tick_d_ang = abs(along - tick_idx) * 0.25 * mix(step_inner, step_outer, beyond) * dist;
	let is_major = 1.0 - step(0.5, abs(tick_idx - floor(tick_idx / 4.0) * 4.0 - 2.0));
	let tick_half_len = mix(3.0, 5.5, is_major);
	let tick_radial = 1.0 - smoothstep(tick_half_len - 0.6, tick_half_len + 0.6, d_main);
	let tick_width = 1.0 - smoothstep(0.38, 1.08, tick_d_ang);
	let tick_fade = 1.0 - smoothstep(span_half * 0.50, span_half * 0.90, abs_a);
	let ticks = tick_radial * tick_width * tick_fade * mix(0.55, 0.90, is_major);

	let line_col = mix(vec3<f32>(0.84, 0.89, 1.0), vec3<f32>(0.22, 0.27, 0.40), is_light);
	let zenith_sheen = exp(-abs_a * abs_a * 9.0);
	let arc_rgb = mix(line_col, glow, zenith_sheen * 0.48);
	let arc_a = clamp(
		main_line * mix(0.26, 0.22, is_light)
		+ inner_line * mix(0.11, 0.10, is_light)
		+ ticks * mix(0.24, 0.20, is_light),
		0.0,
		1.0
	);
	pm = arc_rgb * arc_a + pm * (1.0 - arc_a);
	alpha = arc_a + alpha * (1.0 - arc_a);

	// 3. Golden 8-point Polaris glint perched subtly above the zenith crest
	if polaris_y > 2.0 {
		let sp = p - vec2<f32>(cx, polaris_y);
		let star_r = clamp(zenith_r * 0.34, 5.0, 9.0) * (1.0 + breath * 0.05);
		let star = polaris(sp, star_r, is_light, breath);
		pm = star.rgb + pm * (1.0 - star.a);
		alpha = star.a + alpha * (1.0 - star.a);
	}

	let out_a = clamp(alpha, 0.0, 1.0);
	let out_rgb = select(vec3<f32>(0.0), clamp(pm / max(out_a, 0.0001), vec3<f32>(0.0), vec3<f32>(1.0)), out_a > 0.0001);
	return vec4<f32>(out_rgb, out_a);
}
]])

local GLOWS: { [string]: { number } } = {
	claude = { 0.88, 0.50, 0.36 },
	["claude-code"] = { 0.88, 0.50, 0.36 },
	["provider-anthropic"] = { 0.88, 0.50, 0.36 },
	openai = { 0.28, 0.76, 0.96 },
	codex = { 0.28, 0.76, 0.96 },
	["provider-openai"] = { 0.28, 0.76, 0.96 },
	["provider-gemini"] = { 0.52, 0.57, 0.98 },
	gemini = { 0.52, 0.57, 0.98 },
	antigravity = { 0.52, 0.57, 0.98 },
	cursor = { 0.38, 0.65, 0.98 },
	opencode = { 0.66, 0.56, 0.98 },
	grok = { 0.95, 0.44, 0.46 },
	["provider-xai"] = { 0.95, 0.44, 0.46 },
	devin = { 0.18, 0.83, 0.75 },
	hermes = { 0.96, 0.74, 0.22 },
	pi = { 0.95, 0.47, 0.72 },
	omp = { 0.28, 0.84, 0.58 },
	["provider-deepseek"] = { 0.25, 0.53, 0.96 },
	["provider-openrouter"] = { 0.46, 0.48, 0.96 },
	nvidia = { 0.46, 0.76, 0.18 },
	cohere = { 0.82, 0.56, 0.88 },
}

local DEFAULT_GLOW = { 0.46, 0.66, 0.98 }

local function glow_for(h: ds.Harness?): { number }
	if not h then
		return DEFAULT_GLOW
	end
	return (if h.mark then GLOWS[h.mark] else nil) or GLOWS[h.id] or DEFAULT_GLOW
end

local function is_light_theme(): boolean
	local kind = ui.theme.kind()
	return kind == "light" or kind == "high-contrast-light"
end

-- Remember the user's last picked model per harness so hopping between agents
-- on the arc returns to the exact model they were using for each one.
local last_model_by_harness: { [string]: string } = {}

local function model_for_harness(harness_id: string, models: { ds.Model }): ds.Model?
	local remembered = last_model_by_harness[harness_id]
	if remembered then
		for _, m in models do
			if m.harness == harness_id and m.value == remembered then
				return m
			end
		end
	end
	local first: ds.Model? = nil
	for _, m in models do
		if m.harness == harness_id then
			if m.default then
				return m
			end
			first = first or m
		end
	end
	return first
end

-- Where the active agent is in `harnesses` (0 for the first), and its model.
local function resolve_active(harnesses: { ds.Harness }, models: { ds.Model }, selected_model: string?): (number, ds.Model?)
	if #harnesses == 0 then
		return 0, nil
	end
	local active_model: ds.Model? = nil
	if selected_model and selected_model ~= "" then
		for _, m in models do
			if m.value == selected_model then
				active_model = m
				break
			end
		end
	end
	local hid = if active_model
		then active_model.harness
		elseif selected_model then string.match(selected_model, "^([^/]+)/")
		else nil
	if hid then
		for i, h in harnesses do
			if h.id == hid then
				return i - 1, active_model
			end
		end
	end
	return 0, model_for_harness(harnesses[1].id, models)
end

type Layout = {
	w: number,
	h: number,
	arc_r: number,
	arc_cy: number,
	span_half: number,
	polaris_y: number,
	zenith_d: number,
	side_d: number,
	add_d: number,
	-- Radians from the top to the agent beside it, and from there to each one after.
	step_inner: number,
	step_outer: number,
	-- How many agents rest on each side of the top, and where "+" stands.
	left: number,
	right: number,
	add_angle: number,
	-- How far round an agent goes before it is out of sight on the right, and comes back into it on the left.
	leave: number,
	enter: number,
}

local function compute_layout(box_h: number, pane_w: number, count: number): Layout
	local h = math.max(60, box_h)
	local scale = math.clamp((h - 64) / (156 - 64), 0, 1)
	local w = math.min(math.max(240, pane_w - 48), math.max(300, math.floor(h * 3.05)))

	local zenith_d = math.floor(38 + scale * 16 + 0.5)
	local side_d = math.floor(28 + scale * 10 + 0.5)
	local add_d = math.floor(24 + scale * 8 + 0.5)
	local top_pad = math.floor(scale * 18 + 0.5)
	local polaris_room = math.floor(14 + scale * 12 + 0.5)
	local zenith_r = zenith_d * 0.5
	local zenith_y = top_pad + polaris_room + zenith_r
	local polaris_y = if polaris_room >= 16 then top_pad + math.floor(polaris_room * 0.44 + 0.5) else 0

	local arc_r = math.floor(195 + scale * 105 + 0.5)
	local arc_cy = zenith_y + arc_r

	local gap = math.floor(14 + scale * 14 + 0.5)
	local step_inner = (zenith_r + side_d * 0.5 + gap) / arc_r
	local step_outer = (side_d + gap * 0.92) / arc_r
	local step_add = (side_d * 0.5 + add_d * 0.5 + gap * 0.82) / arc_r
	local step_add_from_zenith = (zenith_r + add_d * 0.5 + gap * 0.95) / arc_r

	local drop_budget = math.max(10, h - zenith_y - side_d * 0.5 - 6)
	local max_a_y = math.acos(math.clamp(1 - drop_budget / arc_r, 0.35, 0.996))
	local max_a_x = math.asin(math.clamp((w * 0.5 - side_d * 0.5 - 12) / arc_r, 0.22, 0.95))
	local max_a = math.min(max_a_y, max_a_x, 0.86)

	-- How many side pairs fit cleanly inside max_a?
	local can_two_pairs = (step_inner + step_outer) <= max_a
	local can_add_third = (step_inner + step_outer + step_add) <= max_a
	local max_others = if can_two_pairs then (if can_add_third then 4 else 3) else 1
	local shown_others = math.clamp(count - 1, 0, max_others)
	local left, right = math.ceil(shown_others / 2), math.floor(shown_others / 2)
	step_inner = math.min(step_inner, max_a)

	local add_angle = 0
	if count == 0 then
		add_d = zenith_d
	elseif shown_others == 0 then
		add_angle = step_add_from_zenith
	elseif shown_others == 1 then
		add_angle = step_inner
	elseif shown_others == 2 then
		add_angle = step_inner + step_add
	elseif shown_others == 3 then
		add_angle = step_inner + step_outer
	else
		add_angle = step_inner + step_outer + step_add
	end
	add_angle = math.min(add_angle, max_a)

	-- "+" is beside the top where nothing rests between them, and an agent slides under it.
	local leave = right + (if right == 0 then 0.65 else 0.5)

	return {
		w = w,
		h = h,
		arc_r = arc_r,
		arc_cy = arc_cy,
		span_half = math.clamp(math.max(add_angle + 0.24, 0.56), 0.52, math.min(max_a + 0.22, 0.96)),
		polaris_y = polaris_y,
		zenith_d = zenith_d,
		side_d = side_d,
		add_d = add_d,
		step_inner = step_inner,
		step_outer = step_outer,
		left = left,
		right = right,
		add_angle = add_angle,
		leave = leave,
		enter = math.clamp(count - leave, left, left + 0.5),
	}
end

local function smoothstep(t: number): number
	return t * t * (3 - 2 * t)
end

-- An agent's angle on the arc, `off` agents round from the top (to its left, below 0).
local function angle_at(l: Layout, off: number): number
	local far = math.abs(off)
	local angle = if far < 1 then far * l.step_inner else l.step_inner + (far - 1) * l.step_outer
	return if off < 0 then -angle else angle
end

-- The arc falls away from the pointer past this angle: a drag goes on out to the
-- window's edges as far round for each point as it went here.
local STEEP = 0.6

-- `angle_at` the other way: how far round from the top the wheel is under the
-- pointer, `x` points across the arc's box.
local function off_at(l: Layout, x: number): number
	local far = math.abs(x - l.w * 0.5)
	local steep = l.arc_r * math.sin(STEEP)
	local angle = if far < steep then math.asin(far / l.arc_r) else STEEP + (far - steep) / (l.arc_r * math.cos(STEEP))
	local off = if angle < l.step_inner then angle / l.step_inner else 1 + (angle - l.step_inner) / l.step_outer
	return if x < l.w * 0.5 then -off else off
end

-- What a station `size` across is at, `angle` round the arc: its left and top.
local function corner(l: Layout, angle: number, size: number): (number, number)
	return l.w * 0.5 + math.sin(angle) * l.arc_r - size * 0.5, l.arc_cy - math.cos(angle) * l.arc_r - size * 0.5
end

local function whole(v: number): number
	return math.floor(v + 0.5)
end

type Active = { at: number, harness: ds.Harness?, model_label: string? }

type Press = {
	x: number,
	ms: number,
	-- What of the wheel is under the pointer, in agents round it.
	from: number,
	turned: boolean,
	trail: { { at: number, ms: number } },
}

-- Points the pointer goes before its press turns the wheel; less is a click.
local SLOP = 4
-- A press on the wheel while it has this far to go still catches it, and clicks nothing.
local CAUGHT = 0.35
-- Let go at more than FLICK agents a second, the wheel spins on; FASTEST caps it.
local FLICK, FASTEST = 2.5, 30
-- The hand's speed is over its last TRAIL_MS, and none once it has held still for STILL_MS.
local TRAIL_MS, STILL_MS = 100, 60
local SETTLE_MS = 320
local WHEEL_SETTLE_MS = 140

local function noop() end

-- How many agents further round a flick takes the wheel: a light one the next or
-- two, a hard one all of them a few times over.
local function carry(rate: number): number
	return (rate - FLICK) * (0.28 + rate * 0.008)
end

export type Props = {
	origin: Ref,
	height: Readable<number>,
	pane_w: Readable<number>,
	drafting: Readable<boolean>,
}

local model_state = shared.model

local agents = ui.computed(function(): { ds.Harness }
	return store.catalog:get().harnesses or {}
end)

M.active = ui.computed(function(): Active
	local list = agents:get()
	local at, model = resolve_active(list, store.catalog:get().models or {}, model_state:get())
	return { at = at, harness = list[at + 1], model_label = if model then model.label else nil }
end)

M.HorizonArc = ui.component(function(props: Props): Node
	local visible = ui.use_state(false)
	local backdrop_ref = ui.ref()
	local breath_anim: any = nil

	ui.effect(function()
		local mval = model_state:get()
		if not mval or mval == "" then
			return
		end
		for _, m in store.catalog:peek().models do
			if m.value == mval then
				last_model_by_harness[m.harness] = m.value
				break
			end
		end
	end)

	local active = M.active
	local layout = ui.computed(function(): Layout
		return compute_layout(props.height:get(), props.pane_w:get(), #agents:get())
	end)

	local can_turn = ui.computed(function(): boolean
		return #agents:get() > 1 and not props.drafting:get()
	end)

	-- How far round the wheel is, in agents: the first is at the top at 0, the
	-- second at 1, and on past the last to the first again. `rest` is the whole turn
	-- it stands at, or is on its way to.
	local rest = active:peek().at
	local turn = ui.use_state(rest)
	local held = ui.use_state(false)
	local press: Press? = nil
	-- The last press turned the wheel: the click that ends it isn't one.
	local dragged = false
	local spin: any = nil
	local wheel_gen = 0
	local wheel_acc = 0
	local last_detent = whole(rest)

	local function stop()
		if spin then
			spin:cancel()
			spin = nil
		end
	end

	local function cancel_wheel()
		wheel_gen += 1
		wheel_acc = 0
	end

	-- Brings the wheel to rest at `to`; let go at `rate` agents a second, it slows from that.
	local function settle(to: number, rate: number?)
		stop()
		rest = to
		local way = math.abs(to - turn:peek())
		if way < 0.001 or motion.reduced_now() then
			turn:set(to)
			return
		end
		local ms = SETTLE_MS * math.sqrt(math.max(way, 1))
		if rate then
			-- `out(3)` sets off at three times its average speed.
			ms = math.clamp(3000 * way / rate, 240, 420 + 280 * math.sqrt(way))
		end
		spin = anime.animate(turn, { value = to, duration = ms, ease = "out(3)" })
	end

	-- The turn nearest `rest` with the active agent at the top.
	local function home(): number
		local n = #agents:peek()
		if n == 0 then
			return 0
		end
		local way = (active:peek().at - rest) % n
		return rest + (if way > n / 2 then way - n else way)
	end

	local function select_harness(h: ds.Harness): boolean
		local models = store.catalog:peek().models or {}
		local target = model_for_harness(h.id, models)
		if target then
			last_model_by_harness[h.id] = target.value
			model_state:set(target.value)
			return true
		end
		shared.open_model_picker()
		return false
	end

	-- Brings the agent at `to` to the top and starts new chats with it.
	local function choose(to: number, rate: number?)
		local list = agents:peek()
		if #list == 0 then
			return
		end
		local h = list[to % #list + 1]
		local now = active:peek().harness
		rest = to
		if h and (not now or h.id ~= now.id) and not select_harness(h) then
			to = home()
		end
		settle(to, rate)
	end

	local ring: string? = nil
	ui.effect(function()
		local ids: { string } = {}
		for _, h in agents:get() do
			table.insert(ids, h.id)
		end
		local at = active:get().at
		local now = table.concat(ids, "\n")
		if now ~= ring then
			-- Other agents than before: it stands as they need, without turning there.
			ring = now
			press = nil
			cancel_wheel()
			stop()
			held:set(false)
			rest = at
			last_detent = whole(at)
			turn:set(at)
		elseif not press and home() ~= rest then
			-- Chosen elsewhere, as in the model picker.
			cancel_wheel()
			settle(home())
		end
	end)

	local function on_press(e: PointerEvent)
		dragged = false
		if not can_turn:peek() then
			return
		end
		cancel_wheel()
		local at = turn:peek()
		local caught = math.abs(rest - at) > CAUGHT
		stop()
		local now = ui.now()
		press = {
			x = e.local_x,
			ms = now,
			from = at + off_at(layout:peek(), e.local_x),
			turned = caught,
			trail = { { at = at, ms = now } },
		}
		held:set(caught)
	end

	local function on_pointer_move(e: PointerEvent)
		local p = press
		if not p then
			return
		end
		local l = layout:peek()
		local was, under = turn:peek(), off_at(l, e.local_x)
		local now = ui.now()
		if not p.turned then
			local dx = e.local_x - p.x
			if math.abs(dx) < SLOP then
				return
			end
			p.turned = true
			-- Anchor just past the slop threshold so slow drags have zero jump and fast single-frame flicks still track immediately.
			local edge = p.x + (if dx > 0 then SLOP else -SLOP)
			p.from = was + off_at(l, edge)
			local base_ms = if now - p.ms <= TRAIL_MS then p.ms else now
			p.trail = { { at = was, ms = base_ms } }
			held:set(true)
		end
		local at = p.from - under
		turn:set(at)
		table.insert(p.trail, { at = at, ms = now })
		while #p.trail > 2 and now - p.trail[1].ms > TRAIL_MS do
			table.remove(p.trail, 1)
		end
	end

	local function on_release()
		local p = press
		press = nil
		if not p then
			return
		end
		held:set(false)
		if not p.turned then
			settle(home())
			return
		end
		dragged = true
		ui.after(0, function()
			dragged = false
		end)

		local at = turn:peek()
		local first, last = p.trail[1], p.trail[#p.trail]
		local speed = 0
		if last.ms > first.ms and ui.now() - last.ms < STILL_MS then
			speed = (last.at - first.at) / (last.ms - first.ms) * 1000
		end
		local rate = math.min(math.abs(speed), FASTEST)
		if rate <= FLICK or motion.reduced_now() then
			choose(whole(at))
		elseif speed > 0 then
			choose(math.max(whole(at + carry(rate)), math.ceil(at)), rate)
		else
			choose(math.min(whole(at - carry(rate)), math.floor(at)), rate)
		end
	end

	local function on_wheel(e: WheelEvent): boolean?
		if not can_turn:peek() or press or e.cmd or e.ctrl then
			return nil
		end
		local delta = if math.abs(e.dx) >= math.abs(e.dy) then e.dx else e.dy
		if delta == 0 then
			return nil
		end
		local l = layout:peek()
		local step_px = math.max(l.step_inner * l.arc_r, 32)
		if motion.reduced_now() then
			wheel_acc += delta / step_px
			if math.abs(wheel_acc) >= 0.45 then
				local dir = if wheel_acc > 0 then 1 else -1
				wheel_acc = 0
				choose(rest + dir)
			end
			return true
		end
		stop()
		local was = turn:peek()
		local at = was + delta / step_px
		turn:set(at)
		if whole(at) ~= whole(was) then
			last_detent = whole(at)
			pcall(ui.invoke, "haptic.step")
		end
		wheel_gen += 1
		local gen = wheel_gen
		ui.after(WHEEL_SETTLE_MS, function()
			if wheel_gen == gen and not press and can_turn:peek() then
				choose(whole(turn:peek()))
			end
		end)
		return true
	end

	-- A press the window or a draft takes away turns nothing: the wheel goes back.
	ui.effect(function()
		if ui.window.active:get() == false or props.drafting:get() then
			cancel_wheel()
			if press then
				press = nil
				held:set(false)
				settle(home())
			end
		end
	end)

	local function activate_seat(k: number)
		if props.drafting:peek() then
			return
		end
		if k == 0 then
			shared.open_model_picker()
		else
			choose(rest + k)
		end
	end

	local function activate_add()
		if not props.drafting:peek() then
			route.settings("providers")
		end
	end

	local function sync_geometry(node: Element, l: Layout)
		anime.utils.set(node, {
			shaderParam3 = l.step_inner,
			shaderParam8 = l.arc_r,
			shaderParam9 = l.arc_cy,
			shaderParam10 = l.span_half,
			shaderParam11 = l.zenith_d * 0.5,
			shaderParam13 = l.polaris_y,
			shaderParam14 = l.step_outer,
		})
	end

	-- The ticks go round with the wheel, and the glow from one agent's to the next's.
	local function sync_turn(node: Element, list: { ds.Harness }, at: number)
		local from = math.floor(at)
		local part = smoothstep(at - from)
		local n = math.max(#list, 1)
		local a, b = glow_for(list[from % n + 1]), glow_for(list[(from + 1) % n + 1])
		anime.utils.set(node, {
			shaderParam0 = a[1] + (b[1] - a[1]) * part,
			shaderParam1 = a[2] + (b[2] - a[2]) * part,
			shaderParam2 = a[3] + (b[3] - a[3]) * part,
			shaderParam15 = at - from,
		})
	end

	ui.effect(function()
		local l = layout:get()
		local node = backdrop_ref:peek()
		if node then
			sync_geometry(node, l)
		end
	end)

	ui.effect(function()
		local list, at = agents:get(), turn:get()
		local node = backdrop_ref:peek()
		if node then
			sync_turn(node, list, at)
		end
		local detent = whole(at)
		if detent ~= last_detent then
			last_detent = detent
			if (press ~= nil or spin ~= nil) and not motion.reduced_now() then
				pcall(ui.invoke, "haptic.step")
			end
		end
	end)

	local can_breathe = ui.computed(function(): boolean
		return visible:get() and not motion.reduced() and not props.drafting:get()
	end)

	ui.effect(function()
		local breathes = can_breathe:get()
		local node = backdrop_ref:peek()
		if breath_anim then
			breath_anim:cancel()
			breath_anim = nil
		end
		if not node then
			return
		end
		if not breathes then
			anime.utils.set(node, { shaderParam12 = 0 })
		else
			breath_anim = anime.animate(node, {
				shaderParam12 = { 0, 1 },
				duration = 2600,
				ease = "inOutSine",
				frameRate = 60,
				loop = true,
				alternate = true,
			})
		end
	end)

	ui.on_cleanup(function()
		cancel_wheel()
		stop()
		if breath_anim then
			breath_anim:cancel()
			breath_anim = nil
		end
	end)

	-- A station's circle: raised at the top (`top`), lit under the pointer (`hot`).
	local function disc(node: ContainerProps, top: () -> boolean, hot: () -> boolean): ContainerProps
		node.absolute = true
		node.rounded = "$radius.full"
		node.items = "center"
		node.justify = "center"
		node.border = 1
		node.border_color = function(): string
			if hot() then
				return if top() then "$accent" else "$border"
			end
			if top() then
				return if is_light_theme() then "$border" else "$zeron.composer.edge"
			end
			return "$border.subtle"
		end
		node.bg = function(): string
			if hot() then
				return if top() then "$zeron.selected.bg" else "$hover"
			end
			if is_light_theme() then
				return if top() then "$zeron.selected.bg" else "$zeron.secondary.bg"
			end
			return if material.see_through() then "$zeron.composer.tint" else "$zeron.composer.solid"
		end
		node.backdrop_blur = function(): number
			if finish and finish.clear() then
				return 0
			end
			return if material.see_through() then 14 else 0
		end
		node.shadow = function(): string?
			if top() then
				return if material.see_through() then "$zeron.island.shadow" else "$shadow.md"
			end
			return "$shadow.sm"
		end
		if finish then
			node.inset_shadow = function(): string?
				return if top() then "$zeron.selected.highlight" else "$zeron.highlight"
			end
		end
		return node
	end

	local FOCUS = { outline = "$zeron.focus.width", outline_color = "$zeron.focus.ring", outline_offset = "$zeron.focus.offset" }

	local function reachable(): string
		return if props.drafting:get() then "none" else "auto"
	end

	local function station_cursor(): Cursor
		if props.drafting:get() then
			return "default"
		end
		return if held:get() then "grabbing" else "pointer"
	end

	-- The seat under the pointer, by how far round from the top it is.
	local hovered: State<number?> = ui.use_state(nil :: number?)

	-- An agent on the wheel. It is only drawn: the seat it rests at is what takes the
	-- pointer and the keys, so nothing pressed or focused ever moves away.
	local function station_node(initial: ds.Harness, _i: number, item: State<ds.Harness>): Node
		local at = ui.computed(function(): number
			for i, h in agents:get() do
				if h.id == initial.id then
					return i - 1
				end
			end
			return 0
		end)
		-- How far round from the top it is: out of sight on the right, it comes back on the left.
		local off = ui.computed(function(): number
			local enter = layout:get().enter
			return (at:get() - turn:get() + enter) % math.max(#agents:get(), 1) - enter
		end)
		local top = ui.computed(function(): boolean
			return math.abs(off:get()) < 0.5
		end)
		local hot = ui.computed(function(): boolean
			local k = hovered:get()
			return k ~= nil and not held:get() and (active:get().at + k - at:get()) % math.max(#agents:get(), 1) == 0
		end)
		-- 1 at the top, down to 0 at the places beside it.
		local function rise(): number
			return 1 - smoothstep(math.min(math.abs(off:get()), 1))
		end
		local function size(): number
			local l = layout:get()
			return l.side_d + (l.zenith_d - l.side_d) * rise()
		end
		local function place(): (number, number)
			return corner(layout:get(), angle_at(layout:get(), off:get()), size())
		end
		local function glyph_size(): number
			return whole(layout:get().side_d * 0.5)
		end

		return ui.row(disc({
			left = function(): number
				local x = place()
				return ui.raw(whole(x), "station horizontal anchor along the horizon arc")
			end,
			top = function(): number
				local _, y = place()
				return ui.raw(whole(y), "station vertical anchor along the horizon arc")
			end,
			w = function(): number
				return ui.raw(size(), "station circle diameter")
			end,
			h = function(): number
				return ui.raw(size(), "station circle diameter")
			end,
			opacity = function(): number
				local l, o = layout:get(), off:get()
				local seen = math.min((l.leave - o) / (l.leave - l.right - 0.1), (o + l.enter) / math.max(l.enter - l.left, 0.01), 1)
				return smoothstep(math.max(seen, 0)) * (if hot:get() then 1 else 0.86 + 0.14 * rise())
			end,
			color = function(): string
				return if top:get() or hot:get() then "$text.primary" else "$text.secondary"
			end,
			pointer_events = "none",
			aria_hidden = true,
			ui.div {
				shrink = 0,
				scale = function(): number
					local l = layout:get()
					return 1 + (whole(l.zenith_d * 0.52) / glyph_size() - 1) * rise()
				end,
				ui.presence(function(): string
					local h = item:get()
					return `{h.id}:{h.mark or ""}:{h.icon or ""}:{glyph_size()}`
				end, function(): Node
					local h = item:peek()
					return AgentMark {
						label = h.label,
						mark = h.mark,
						icon = h.icon,
						seed = h.id,
						size = glyph_size(),
						bare = true,
					}
				end),
			},
		}, function()
			return top:get()
		end, function()
			return hot:get()
		end))
	end

	-- Where agents come to rest, `k` round from the top: at the top the active one,
	-- which opens its models, and beside it those to switch to.
	local function seat_node(k: number): Node
		local zenith = k == 0
		local function agent(): ds.Harness?
			local list = agents:get()
			return list[(active:get().at + k) % math.max(#list, 1) + 1]
		end
		local function label_text(): string
			local h = agent()
			return locale.s(if zenith then "chat.home.horizon_active" else "chat.home.horizon_switch", { agent = if h then h.label else "" })
		end
		local function tip_text(): string
			local h, model = agent(), active:get().model_label
			if zenith and h and model and model ~= "" then
				return locale.s("chat.home.horizon_active_model", { agent = h.label, model = model })
			end
			return label_text()
		end
		local function size(): number
			local l = layout:get()
			return if zenith then l.zenith_d else l.side_d
		end
		return ui.div {
			id = if zenith then "home-horizon-zenith" else nil,
			ref = if zenith then props.origin else nil,
			class = if zenith then "home-horizon-station home-horizon-zenith" else "home-horizon-station home-horizon-agent",
			role = "button",
			label = label_text,
			tooltip = ds.Tooltip { tip_text },
			focusable = true,
			disabled = props.drafting,
			cursor = station_cursor,
			pointer_events = reachable,
			absolute = true,
			left = function(): number
				local l = layout:get()
				local x = corner(l, angle_at(l, k), size())
				return ui.raw(whole(x), "station horizontal anchor along the horizon arc")
			end,
			top = function(): number
				local l = layout:get()
				local _, y = corner(l, angle_at(l, k), size())
				return ui.raw(whole(y), "station vertical anchor along the horizon arc")
			end,
			w = function(): number
				return ui.raw(size(), "station circle diameter")
			end,
			h = function(): number
				return ui.raw(size(), "station circle diameter")
			end,
			rounded = "$radius.full",
			focus = FOCUS,
			on_hover = function(inside: boolean)
				if inside then
					hovered:set(k)
				elseif hovered:peek() == k then
					hovered:set(nil)
				end
			end,
			-- Captures pointer on press so dragging from a station continues outside the arc box.
			on_press = noop,
			on_release = noop,
			on_click = function()
				if not dragged then
					activate_seat(k)
				end
			end,
			on_key = function(e): boolean
				if e.key == " " or e.key == "Enter" then
					activate_seat(k)
					return true
				elseif can_turn:peek() and e.key == "ArrowLeft" then
					choose(rest - 1)
					return true
				elseif can_turn:peek() and e.key == "ArrowRight" then
					choose(rest + 1)
					return true
				end
				return false
			end,
		}
	end

	local seats = ui.computed(function(): { number }
		local l = layout:get()
		local out: { number } = {}
		if #agents:get() > 0 then
			for k = -l.left, l.right do
				table.insert(out, k)
			end
		end
		return out
	end)

	local add_hovered = ui.use_state(false)
	local function add_hot(): boolean
		return add_hovered:get() and not held:get()
	end
	local add = ui.row(disc({
		id = "home-horizon-add",
		class = "home-horizon-station home-horizon-add",
		role = "button",
		label = function(): string
			return locale.s("chat.home.horizon_add")
		end,
		tooltip = ds.Tooltip {
			function(): string
				return locale.s("chat.home.horizon_add")
			end,
		},
		focusable = true,
		disabled = props.drafting,
		cursor = station_cursor,
		pointer_events = reachable,
		left = function(): number
			local l = layout:get()
			local x = corner(l, l.add_angle, l.add_d)
			return ui.raw(whole(x), "station horizontal anchor along the horizon arc")
		end,
		top = function(): number
			local l = layout:get()
			local _, y = corner(l, l.add_angle, l.add_d)
			return ui.raw(whole(y), "station vertical anchor along the horizon arc")
		end,
		w = function(): number
			return ui.raw(layout:get().add_d, "station circle diameter")
		end,
		h = function(): number
			return ui.raw(layout:get().add_d, "station circle diameter")
		end,
		opacity = function(): number
			return if add_hot() then 1 else 0.72
		end,
		color = function(): string
			return if add_hot() then "$text.primary" else "$text.tertiary"
		end,
		focus = FOCUS,
		on_hover = function(inside: boolean)
			add_hovered:set(inside)
		end,
		on_press = noop,
		on_release = noop,
		on_click = function()
			if not dragged then
				activate_add()
			end
		end,
		on_key = function(e): boolean
			if e.key == " " or e.key == "Enter" then
				activate_add()
				return true
			end
			return false
		end,
		ui.presence(function(): number
			return math.max(12, whole(layout:get().add_d * 0.42))
		end, function(size: number): Node
			return ds.Icon { name = "plus", size = size, glyph_stroke = true }
		end),
	}, function()
		return false
	end, add_hot))

	local init_l = layout:peek()
	local init_glow = glow_for(active:peek().harness)

	return ui.overlay {
		id = "home-horizon-arc",
		relative = true,
		w = function(): number
			return ui.raw(layout:get().w, "responsive Horizon Arc container width")
		end,
		h = function(): number
			return ui.raw(layout:get().h, "responsive Horizon Arc container height")
		end,
		shrink = 0,
		pointer_events = function(): string
			return if can_turn:get() then "auto" else "none"
		end,
		cursor = function(): Cursor
			if not can_turn:get() then
				return "default"
			end
			return if held:get() then "grabbing" else "grab"
		end,
		-- The caret stays in the composer: spin to an agent, and type.
		focus_on_press = false,
		on_press = on_press,
		on_pointer_move = on_pointer_move,
		on_release = on_release,
		on_wheel = on_wheel,
		-- Shader backdrop: zenith halo, celestial compass arc, degree ticks, Polaris glint
		ui.div {
			id = "home-horizon-backdrop",
			ref = backdrop_ref,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
			aria_hidden = true,
			bg_shader = HORIZON_ARC_SHADER,
			shader_params = {
				{ init_glow[1], init_glow[2], init_glow[3], init_l.step_inner },
				"$text.primary",
				{ init_l.arc_r, init_l.arc_cy, init_l.span_half, init_l.zenith_d * 0.5 },
				{ 0, init_l.polaris_y, init_l.step_outer, 0 },
			},
			on_mount = function(node: Element)
				sync_geometry(node, layout:peek())
				sync_turn(node, agents:peek(), turn:peek())
			end,
			on_visible = function(shown: boolean)
				visible:set(shown)
			end,
		},
		-- The agents on the wheel, then what they rest at and "+", which stay put
		ui.each(agents, station_node, {
			key = function(h: ds.Harness): string
				return h.id
			end,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
		}),
		ui.each(seats, seat_node, {
			key = function(k: number): number
				return k
			end,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
		}),
		-- Wrap "+" in a pass-through layer so its tooltip wrapper isn't stretched by the overlay over the seats.
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
			add,
		},
	}
end)

return M
