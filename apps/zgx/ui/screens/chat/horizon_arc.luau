-- Celestial Horizon Arc for New Chat: shows connected agents along a quiet
-- compass arc centered on the active agent, with a subtle "+" station to add
-- more. Mirrors Navigator's hero slot, breathing halo, and draft fade.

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

local HORIZON_ARC_SHADER = ui.shader([[
fn sd_star4(p: vec2<f32>, r: f32) -> f32 {
	let ap = abs(p);
	let w = max(r * 0.24, 0.8);
	let inv_len = 1.0 / length(vec2<f32>(1.0 / max(r, 1.0), 1.0 / w));
	let d_h = (ap.x / max(r, 1.0) + ap.y / w - 1.0) * inv_len;
	let d_v = (ap.y / max(r, 1.0) + ap.x / w - 1.0) * inv_len;
	return min(d_h, d_v);
}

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

	let tick_step = 0.078539816; // pi / 40 (~4.5 deg)
	let tick_idx = round(angle / tick_step);
	let tick_a = tick_idx * tick_step;
	let tick_d_ang = abs(angle - tick_a) * dist;
	let is_major = 1.0 - step(0.5, abs(tick_idx - round(tick_idx / 4.0) * 4.0));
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
		pm = gold * ga + pm * (1.0 - ga);
		alpha = ga + alpha * (1.0 - ga);

		let sa = star_shape * 0.94;
		let star_rgb = mix(gold, core, core_mix * 0.7);
		pm = star_rgb * sa + pm * (1.0 - sa);
		alpha = sa + alpha * (1.0 - sa);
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

local function resolve_active_harness(harnesses: { ds.Harness }, models: { ds.Model }, selected_model: string?): (ds.Harness?, ds.Model?)
	if #harnesses == 0 then
		return nil, nil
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
		for _, h in harnesses do
			if h.id == hid then
				return h, active_model
			end
		end
	end
	local first = harnesses[1]
	return first, model_for_harness(first.id, models)
end

type Station = {
	key: string,
	kind: "zenith" | "agent" | "add",
	harness: ds.Harness?,
	model_label: string?,
	angle: number,
	size: number,
}

type Layout = {
	w: number,
	h: number,
	arc_r: number,
	arc_cy: number,
	span_half: number,
	zenith_r: number,
	polaris_y: number,
	glow: { number },
	stations: { Station },
}

local function compute_layout(
	box_h: number,
	pane_w: number,
	harnesses: { ds.Harness },
	models: { ds.Model },
	selected_model: string?
): Layout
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

	local active, active_model = resolve_active_harness(harnesses, models, selected_model)
	local others: { ds.Harness } = {}
	for _, item in harnesses do
		if not active or item.id ~= active.id then
			table.insert(others, item)
		end
	end

	local stations: { Station } = {}
	local max_used = 0.0

	if not active then
		table.insert(stations, {
			key = "add",
			kind = "add",
			angle = 0,
			size = zenith_d,
		})
	else
		table.insert(stations, {
			key = `z:{active.id}`,
			kind = "zenith",
			harness = active,
			model_label = if active_model then active_model.label else nil,
			angle = 0,
			size = zenith_d,
		})

		-- How many side pairs fit cleanly inside max_a?
		local can_two_pairs = (step_inner + step_outer) <= max_a
		local can_add_third = (step_inner + step_outer + step_add) <= max_a
		local max_others = if can_two_pairs then (if can_add_third then 4 else 3) else 1
		local shown_others = math.min(#others, max_others)

		if shown_others == 0 then
			local a = math.min(step_add_from_zenith, max_a)
			table.insert(stations, { key = "add", kind = "add", angle = a, size = add_d })
			max_used = a
		elseif shown_others == 1 then
			local a1 = math.min(step_inner, max_a)
			table.insert(stations, { key = `a:{others[1].id}`, kind = "agent", harness = others[1], angle = -a1, size = side_d })
			table.insert(stations, { key = "add", kind = "add", angle = a1, size = add_d })
			max_used = a1
		elseif shown_others == 2 then
			local a1 = math.min(step_inner, max_a)
			table.insert(stations, { key = `a:{others[1].id}`, kind = "agent", harness = others[1], angle = -a1, size = side_d })
			table.insert(stations, { key = `a:{others[2].id}`, kind = "agent", harness = others[2], angle = a1, size = side_d })
			local a_add = math.min(a1 + step_add, max_a)
			table.insert(stations, { key = "add", kind = "add", angle = a_add, size = add_d })
			max_used = a_add
		elseif shown_others == 3 then
			local a1 = step_inner
			local a2 = math.min(step_inner + step_outer, max_a)
			table.insert(stations, { key = `a:{others[2].id}`, kind = "agent", harness = others[2], angle = -a2, size = side_d })
			table.insert(stations, { key = `a:{others[1].id}`, kind = "agent", harness = others[1], angle = -a1, size = side_d })
			table.insert(stations, { key = `a:{others[3].id}`, kind = "agent", harness = others[3], angle = a1, size = side_d })
			table.insert(stations, { key = "add", kind = "add", angle = a2, size = add_d })
			max_used = a2
		else
			local a1 = step_inner
			local a2 = step_inner + step_outer
			local a_add = math.min(a2 + step_add, max_a)
			table.insert(stations, { key = `a:{others[2].id}`, kind = "agent", harness = others[2], angle = -a2, size = side_d })
			table.insert(stations, { key = `a:{others[1].id}`, kind = "agent", harness = others[1], angle = -a1, size = side_d })
			table.insert(stations, { key = `a:{others[3].id}`, kind = "agent", harness = others[3], angle = a1, size = side_d })
			table.insert(stations, { key = `a:{others[4].id}`, kind = "agent", harness = others[4], angle = a2, size = side_d })
			table.insert(stations, { key = "add", kind = "add", angle = a_add, size = add_d })
			max_used = a_add
		end
	end

	local span_half = math.clamp(math.max(max_used + 0.24, 0.56), 0.52, math.min(max_a + 0.22, 0.96))

	return {
		w = w,
		h = h,
		arc_r = arc_r,
		arc_cy = arc_cy,
		span_half = span_half,
		zenith_r = zenith_r,
		polaris_y = polaris_y,
		glow = glow_for(active),
		stations = stations,
	}
end

export type Props = {
	height: Readable<number>,
	pane_w: Readable<number>,
	drafting: Readable<boolean>,
}

local model_state = shared.model

M.HorizonArc = ui.component(function(props: Props): Node
	local visible = ui.use_state(false)
	local backdrop_ref = ui.ref()
	local breath_anim: any = nil
	local glow_anim: any = nil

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

	local layout = ui.computed(function(): Layout
		local cat = store.catalog:get()
		return compute_layout(
			props.height:get(),
			props.pane_w:get(),
			cat.harnesses or {},
			cat.models or {},
			model_state:get()
		)
	end)

	local stations_list = ui.computed(function(): { Station }
		return layout:get().stations
	end)

	local function select_harness(h: ds.Harness)
		local models = store.catalog:peek().models or {}
		local target = model_for_harness(h.id, models)
		if target then
			last_model_by_harness[h.id] = target.value
			model_state:set(target.value)
		else
			shared.open_model_picker()
		end
	end

	local function activate_station(st: Station)
		if props.drafting:peek() then
			return
		end
		if st.kind == "zenith" then
			shared.open_model_picker()
		elseif st.kind == "agent" and st.harness then
			select_harness(st.harness)
		elseif st.kind == "add" then
			route.settings("providers")
		end
	end

	local function sync_geometry(node: Element, l: Layout)
		anime.utils.set(node, {
			shaderParam8 = l.arc_r,
			shaderParam9 = l.arc_cy,
			shaderParam10 = l.span_half,
			shaderParam11 = l.zenith_r,
			shaderParam13 = l.polaris_y,
		})
	end

	local last_glow = layout:peek().glow
	ui.effect(function()
		local l = layout:get()
		local node = backdrop_ref:peek()
		if not node then
			last_glow = l.glow
			return
		end
		sync_geometry(node, l)
		local g = l.glow
		if g[1] ~= last_glow[1] or g[2] ~= last_glow[2] or g[3] ~= last_glow[3] then
			last_glow = g
			if glow_anim then
				glow_anim:cancel()
				glow_anim = nil
			end
			if motion.reduced_now() then
				anime.utils.set(node, { shaderParam0 = g[1], shaderParam1 = g[2], shaderParam2 = g[3] })
			else
				glow_anim = anime.animate(node, {
					shaderParam0 = g[1],
					shaderParam1 = g[2],
					shaderParam2 = g[3],
					duration = motion.ms(280),
					ease = "out(3)",
				})
			end
		end
	end)

	local can_breathe = ui.computed(function(): boolean
		return visible:get() and not motion.reduced() and not props.drafting:get()
	end)

	ui.effect(function()
		local active = can_breathe:get()
		local reduced = motion.reduced()
		local node = backdrop_ref:peek()
		if breath_anim then
			breath_anim:cancel()
			breath_anim = nil
		end
		if reduced and glow_anim then
			glow_anim:cancel()
			glow_anim = nil
		end
		if not node then
			return
		end
		if reduced then
			local g = layout:peek().glow
			anime.utils.set(node, { shaderParam0 = g[1], shaderParam1 = g[2], shaderParam2 = g[3], shaderParam12 = 0 })
		elseif not active then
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
		if breath_anim then
			breath_anim:cancel()
			breath_anim = nil
		end
		if glow_anim then
			glow_anim:cancel()
			glow_anim = nil
		end
	end)

	local init_l = layout:peek()

	local function station_node(_initial: Station, _idx: State<number>, st_state: State<Station>): Node
		local hovered = ui.use_state(false)
		local function st(): Station
			return st_state:get()
		end
		local function is_zenith(): boolean
			return st().kind == "zenith"
		end
		local function is_add(): boolean
			return st().kind == "add"
		end
		local function label_text(): string
			local cur = st()
			if cur.kind == "zenith" and cur.harness then
				return locale.s("chat.home.horizon_active", { agent = cur.harness.label })
			elseif cur.kind == "agent" and cur.harness then
				return locale.s("chat.home.horizon_switch", { agent = cur.harness.label })
			end
			return locale.s("chat.home.horizon_add")
		end
		local function tip_text(): string
			local cur = st()
			if cur.kind == "zenith" and cur.harness then
				if cur.model_label and cur.model_label ~= "" then
					return locale.s("chat.home.horizon_active_model", { agent = cur.harness.label, model = cur.model_label })
				end
				return locale.s("chat.home.horizon_active", { agent = cur.harness.label })
			elseif cur.kind == "agent" and cur.harness then
				return locale.s("chat.home.horizon_switch", { agent = cur.harness.label })
			end
			return locale.s("chat.home.horizon_add")
		end

		local init_st = st_state:peek()
		local node_id = if init_st.kind == "zenith"
			then "home-horizon-zenith"
			elseif init_st.kind == "add" then "home-horizon-add"
			else nil
		local node_class = if init_st.kind == "zenith"
			then "home-horizon-station home-horizon-zenith"
			elseif init_st.kind == "add" then "home-horizon-station home-horizon-add"
			else "home-horizon-station home-horizon-agent"

		return ui.row {
			id = node_id,
			class = node_class,
			role = "button",
			label = label_text,
			tooltip = ds.Tooltip { tip_text },
			focusable = true,
			disabled = props.drafting,
			cursor = "pointer",
			pointer_events = function(): string
				return if props.drafting:get() then "none" else "auto"
			end,
			absolute = true,
			left = function(): number
				local l = layout:get()
				local cur = st()
				local cx = l.w * 0.5 + math.sin(cur.angle) * l.arc_r
				return ui.raw(math.floor(cx - cur.size * 0.5 + 0.5), "station horizontal anchor along the horizon arc")
			end,
			top = function(): number
				local l = layout:get()
				local cur = st()
				local cy = l.arc_cy - math.cos(cur.angle) * l.arc_r
				return ui.raw(math.floor(cy - cur.size * 0.5 + 0.5), "station vertical anchor along the horizon arc")
			end,
			w = function(): number
				return ui.raw(st().size, "station circle diameter")
			end,
			h = function(): number
				return ui.raw(st().size, "station circle diameter")
			end,
			rounded = "$radius.full",
			items = "center",
			justify = "center",
			border = 1,
			border_color = function(): string
				if hovered:get() then
					return if is_zenith() then "$accent" else "$border"
				end
				if is_zenith() then
					return if is_light_theme() then "$border" else "$zeron.composer.edge"
				end
				return "$border.subtle"
			end,
			bg = function(): string
				if hovered:get() then
					return if is_zenith() then "$zeron.selected.bg" else "$hover"
				end
				if is_zenith() then
					if is_light_theme() then
						return "$zeron.selected.bg"
					end
					return if material.see_through() then "$zeron.composer.tint" else "$zeron.composer.solid"
				end
				if is_light_theme() then
					return "$zeron.secondary.bg"
				end
				return if material.see_through() then "$zeron.composer.tint" else "$zeron.composer.solid"
			end,
			backdrop_blur = function(): number
				if finish and finish.clear() then
					return 0
				end
				return if material.see_through() then 14 else 0
			end,
			shadow = function(): string?
				if is_zenith() then
					return if material.see_through() then "$zeron.island.shadow" else "$shadow.md"
				end
				return "$shadow.sm"
			end,
			inset_shadow = if finish
				then function(): string?
					return if is_zenith() then "$zeron.selected.highlight" else "$zeron.highlight"
				end
				else nil,
			opacity = function(): number
				if hovered:get() or is_zenith() then
					return 1
				end
				return if is_add() then 0.72 else 0.86
			end,
			color = function(): string
				if is_zenith() or hovered:get() then
					return "$text.primary"
				end
				return if is_add() then "$text.tertiary" else "$text.secondary"
			end,
			focus = { outline = "$zeron.focus.width", outline_color = "$zeron.focus.ring", outline_offset = "$zeron.focus.offset" },
			on_hover = function(inside: boolean)
				hovered:set(inside)
			end,
			on_click = function()
				activate_station(st_state:peek())
			end,
			on_key = function(e): boolean
				if e.key == " " or e.key == "Enter" then
					activate_station(st_state:peek())
					return true
				end
				return false
			end,
			ui.presence(function(): string
				local cur = st()
				if cur.kind == "add" then
					return `add:{cur.size}`
				end
				local h = cur.harness
				local g = math.floor(cur.size * (if cur.kind == "zenith" then 0.52 else 0.50) + 0.5)
				return if h then `h:{h.id}:{h.mark or ""}:{g}` else "none"
			end, function(sig: string): Node
				local cur = st_state:peek()
				if cur.kind == "add" then
					local icon_size = math.max(12, math.floor(cur.size * 0.42 + 0.5))
					return ds.Icon { name = "plus", size = icon_size, glyph_stroke = true }
				end
				local h = cur.harness
				if not h then
					return ui.div {}
				end
				local glyph_size = math.floor(cur.size * (if cur.kind == "zenith" then 0.52 else 0.50) + 0.5)
				return AgentMark {
					label = h.label,
					mark = h.mark,
					icon = h.icon,
					seed = h.id,
					size = glyph_size,
					bare = true,
				}
			end),
		}
	end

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
		pointer_events = "none",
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
				{ init_l.glow[1], init_l.glow[2], init_l.glow[3], 1 },
				"$text.primary",
				{ init_l.arc_r, init_l.arc_cy, init_l.span_half, init_l.zenith_r },
				{ 0, init_l.polaris_y, 0, 0 },
			},
			on_mount = function(node: Element)
				local l = layout:peek()
				sync_geometry(node, l)
				anime.utils.set(node, {
					shaderParam0 = l.glow[1],
					shaderParam1 = l.glow[2],
					shaderParam2 = l.glow[3],
				})
			end,
			on_visible = function(shown: boolean)
				visible:set(shown)
			end,
		},
		-- Interactive agent & "+" stations anchored directly on the arc
		ui.each(stations_list, station_node, {
			key = function(st: Station): string
				return st.key
			end,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
		}),
	}
end)

return M
