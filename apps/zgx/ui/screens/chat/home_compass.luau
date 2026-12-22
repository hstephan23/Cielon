-- The quiet horizon behind the Captain and above a draft. The switch stays in
-- layout throughout, so the send light can land on the actual icon even after
-- the session has replaced Home.
local ds = require("@ds")
local AgentMark = require("@ds/agent_mark")
local motion = require("@ds/motion")
local navigator = require("@account/navigator")
local HorizonArc = require("@app/screens/chat/horizon_arc")

local M = {}

local STAR = ui.shader(HorizonArc.POLARIS .. [[
fn fill(input: FillInput) -> vec4<f32> {
	let light = step(dot(input.params[0].rgb, vec3(0.2126, 0.7152, 0.0722)), 0.5);
	let offset = input.p - input.size * 0.5;
	let star = polaris(offset, 7., light, 0.);
	return vec4(star.rgb / max(star.a, 0.0001), star.a * (1. - smoothstep(5., 10., length(offset))));
}
]])

local COMPASS = ui.shader(HorizonArc.POLARIS .. [[
fn fill(input: FillInput) -> vec4<f32> {
	// Work relative to the center of the mode switch. The last 36pt
	// below it leave enough room for the light to dissipate on arrival.
	let p = input.p - vec2(input.size.x * 0.5, input.size.y - 36.);
	let crest = input.params[0].x;
	let star_y = input.params[0].y;
	let folded = input.params[0].z;
	let light = step(dot(input.params[1].rgb, vec3(0.2126, 0.7152, 0.0722)), 0.5);
	let span = min(input.size.x * 0.5, mix(300., 276., folded));
	let edge = 1. - smoothstep(0.26, 1., abs(p.x) / span);
	// Leave the headline below the wings, even with a 70pt Captain.
	let k = mix(clamp((crest - 60.) * 0.000021, 0.00024, 0.00072), 0.00099, folded);
	let dy = p.y + crest - k * p.x * p.x;
	let line = 1. - smoothstep(0.12, 1.02, abs(dy));
	let inner = 1. - smoothstep(0., 0.9, abs(dy - 6.));
	let tick = p.x / 7.6;
	let idx = abs(round(tick));
	let major = select(0., 1., idx % 6. == 0.);
	let len = select(3., 5., idx % 3. == 0.) + 4. * major;
	let width = abs(7.6 * (tick - round(tick)) + dy * 2. * k * p.x);
	let marks = (1. - smoothstep(0.1, 0.91, width)) * smoothstep(-len - 0.6, -len + 0.6, dy)
		* (1. - smoothstep(0., 1. + major * 2., dy)) * step(3., idx);
	let silver = mix(vec3(0.61, 0.78, 1.), vec3(0.17, 0.29, 0.46), light);
	let grid = edge * (0.58 * line + 0.16 * inner + (0.39 + 0.29 * major) * marks);
	let sky = vec2(p.x / 228., (p.y + crest) / 82.);
	let haze = 0.22 * exp(-dot(sky, sky) * 1.4) * edge
		* smoothstep(0., 50., input.size.y - input.p.y) * smoothstep(0., 32., input.p.y);
	var col = vec4(vec3(0.31, 0.56, 0.95) * haze, haze);
	col = mix(col, vec4(silver, 1.), min(1., grid));
	let star = polaris(p + vec2(0., star_y), 11., light, 0.) * input.params[0].w;
	col = star + col * (1. - star.a);

	// Only a new session has a clock. Sweep along the curve, turn at
	// Polaris and fall into the chosen agent. No animation runs at rest.
	let time = input.params[2].x;
	if time > 0. {
		let dest = vec2(input.params[2].y, 0.);
		let t = time * 1.55;
		let x = span * 0.93 * max(0., 1. - t / 0.76);
		let fall = smoothstep(0.76, 1., t);
		let head = mix(vec2(x, k*x*x - crest), dest, fall);
		let d = distance(p, head);
		let tail = (p.x - x) / 86.;
		let streak = step(0., tail) * (1. - smoothstep(0., 1., tail)) * (1. - smoothstep(0.4, 1.9, abs(dy))) * (1. - fall);
		let strength = smoothstep(0., 0.09, t) * (1. - smoothstep(0.94, 1.1, t));
		let ring = smoothstep(0.91, 1.55, t);
		let r = abs(distance(p, dest) - (11. + 15. * ring));
		let echo = (1. - smoothstep(0.25, 1.55, r)) * sin(3.14159 * sqrt(ring)) * (1. - ring);
		let glow = (streak + 0.5 * exp(-d / 13.) + 0.86 * exp(-d / 5.)) * strength;
		col = mix(col, vec4(1., 0.8, 0.43, 1.), min(1., glow + echo));
		col = mix(col, vec4(1., 0.98, 0.84, 1.), (1. - smoothstep(2.3, 3.5, d)) * strength);
	}
	return vec4(col.rgb / max(col.a, 0.0001), col.a);
}
]])

local CREST = 58
local PAD = 36
local SIZE = 20
M.pane = ui.ref()
M.origin = ui.ref()
M.standard = ui.ref()
M.navigator = ui.ref()

local function badge(avatar: string?, agent: ds.Harness?): Node
	if avatar then
		return ui.image {
			id = `home-badge-{avatar}`,
			src = navigator.avatar_src(avatar, nil),
			decode = "sync", w = ui.raw(SIZE, "Captain portrait"), h = ui.raw(SIZE, "Captain portrait"),
			rounded = "$radius.full", aria_hidden = true,
		}
	end
	if agent then
		return ui.div {
			id = `home-badge-{agent.id}`,
			AgentMark { label = agent.label, mark = agent.mark, icon = agent.icon, seed = agent.id, size = 16, bare = true },
		}
	end
	return ds.Icon { name = "chat-round-line", size = 13, glyph_stroke = true }
end

function M.portrait_opacity(progress: number): number
	return math.clamp((progress - 0.66) / 0.18, 0, 1)
end

-- Hold the slot open for both glyphs. Changing the selection or starting a
-- draft must never shift either label or the two keyboard targets.
function M.slot(nav: boolean, chosen: () -> boolean, progress: Readable<number>, icon: Node): Node
	local slot = if nav then M.navigator else M.standard
	local function amount(): number
		return if chosen() then progress:get() else 0
	end
	-- Meet the fading station or the Captain's face on the way down.
	-- Measuring the slot also accounts for the active font and layout.
	local function travel(): (number, number)
		local p = amount()
		if p <= 0 or p >= 1 then return 0, 0 end
		local origin, target = M.origin:peek(), slot:peek()
		if not origin or not target then return 0, 0 end
		local dx = (origin.x or 0) + (origin.width or 0) / 2 - (target.x or 0) - SIZE / 2
		local dy = (origin.y or 0) + (origin.height or 0) * (if nav then 0.43 else 0.5) - (target.y or 0) - SIZE / 2
		return dx * (1 - p), dy * (1 - p)
	end
	return ui.overlay {
		ref = slot,
		relative = true,
		w = ui.raw(SIZE, "space for the Captain portrait"),
		h = ui.raw(SIZE, "space for the Captain portrait"),
		shrink = 0, pointer_events = "none", aria_hidden = true,
		ui.row {
			w_full = true, h_full = true, items = "center", justify = "center",
			opacity = function(): number return math.max(0, 1 - amount() * 1.7) end,
			if nav then ui.presence(chosen, function(selected: boolean): Node
				return if selected then ui.div {
					w_full = true, h_full = true, bg_shader = STAR, shader_params = { "$text.primary" },
				} else icon
			end) else icon,
		},
		ui.row {
			id = if nav then "home-captain-badge" else "home-agent-badge",
			absolute = true, left = 0, right = 0, top = 0, bottom = 0,
			items = "center", justify = "center",
			x = function(): number
				local x = travel()
				return x
			end,
			y = function(): number
				local _, y = travel()
				return y
			end,
			opacity = function(): number
				return if nav then M.portrait_opacity(amount()) else math.min(1, amount() * 2.4)
			end,
			scale = function(): number return 1 + (if nav then 3 else 0.65) * (1 - amount()) end,
			ui.presence(function(): string
				if nav then return navigator.home_avatar_id() end
				local h = HorizonArc.active:get().harness
				return if h then `{h.id}:{h.mark or ""}:{h.icon or ""}` else ""
			end, function(key: string): Node
				return if nav then badge(key, nil) else badge(nil, HorizonArc.active:peek().harness)
			end),
		},
	}
end

type Props = {
	center: () -> number,
	captain_top: () -> number,
	captain_size: Readable<number>,
	navigator: Readable<boolean>,
	progress: Readable<number>,
}

M.Sky = ui.component(function(props: Props): Node
	local surface = ui.ref()
	local function sync(node: Element)
		local p = props.progress:get()
		local top = props.captain_top()
		local center = props.center()
		local crest = center - top - 0.9 * props.captain_size:get()
		local rise = if props.navigator:get() then 1 - p else 0
		anime.utils.set(node, {
			shaderParam0 = CREST + rise * (crest - CREST),
			shaderParam1 = CREST + rise * (center - top - CREST),
			shaderParam2 = p,
			shaderParam3 = if top < 14 then 1 - rise else 1,
		})
	end
	ui.effect(function()
		local node = surface:get()
		if node then sync(node) end
	end)
	return ui.row {
		absolute = true, left = 0, right = 0,
		top = function(): number return math.max(0, props.center() - 340) end,
		h = function(): number return ui.raw(math.min(props.center(), 340) + PAD, "bounded compass above the mode switch") end,
		justify = "center", pointer_events = "none", aria_hidden = true,
		ui.div {
			id = "home-compass", ref = surface, w_full = true, h_full = true,
			max_w = ui.raw(600, "fade the horizon inside the composer width"),
			opacity = function(): number return if props.navigator:get() then 1 else props.progress:get() end,
			bg_shader = COMPASS,
			shader_params = { { CREST, CREST, 1, 1 }, "$text.primary", { 0, 0, 0, 0 } },
			on_mount = sync,
		},
	}
end)

export type Launch = { x: number, y: number, avatar: string?, agent: ds.Harness?, session: string? }

-- Measure before clearing the draft. Attachment removal can move the dock,
-- and creating a Navigator may choose a different random Captain next time.
function M.capture(nav: boolean): Launch?
	if motion.reduced_now() then return nil end
	local pane = M.pane:peek()
	local slot = (if nav then M.navigator else M.standard):peek()
	if not pane or not slot or not pane.width or not slot.x or not slot.y then return nil end
	return {
		x = slot.x + SIZE / 2 - (pane.x or 0) - pane.width / 2,
		y = slot.y + SIZE / 2 - (pane.y or 0),
		avatar = if nav then navigator.home_avatar_id() else nil,
		agent = if nav then nil else HorizonArc.active:peek().harness,
	}
end

function M.departure(launch: State<Launch?>, session: Readable<string?>): Node
	ui.effect(function()
		local shot = launch:get()
		if shot and (motion.reduced() or session:get() ~= shot.session) then
			launch:set(nil)
		end
	end)
	return ui.show(function(): boolean return launch:get() ~= nil end, function(): Node
		local shot = launch:peek() :: Launch
		local duration = 820
		return ui.row {
			id = "home-departure",
			absolute = true, left = 0, right = 0,
			top = ui.raw(shot.y - 144, "keep the arc anchored during the composer slide"),
			h = ui.raw(144 + PAD, "only the folded compass and its arrival ring"),
			justify = "center", pointer_events = "none", aria_hidden = true,
			on_mount = function(node: Element)
				anime.animate(node, {
					opacity = { 1, 0 }, delay = 520, duration = duration - 520, ease = "outQuad",
					onComplete = function() launch:set(nil) end,
				})
			end,
			ui.overlay {
				w_full = true, max_w = ui.raw(600, "match the Home compass"), h_full = true,
				items = "center", justify = "center",
				bg_shader = COMPASS,
				shader_params = { { CREST, CREST, 1, 1 }, "$text.primary", { 0, shot.x, 0, 0 } },
				on_mount = function(node: Element)
					anime.animate(node, { shaderParam8 = { 0, 1 }, duration = duration, ease = "linear" })
				end,
				ui.row {
					w = ui.raw(SIZE, "match the selected glyph"), h = ui.raw(SIZE, "match the selected glyph"),
					x = shot.x, y = (144 - PAD) / 2, items = "center", justify = "center",
					rounded = "$radius.full", bg = "$zeron.composer.tint",
					badge(shot.avatar, shot.agent),
				},
			},
		}
	end)
end

return M
