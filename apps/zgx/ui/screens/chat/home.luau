-- A new chat: Cielon Ribbon Horizon home stage framing the floating composer (screens/chat/composer).
-- Twin opposing horizontal agent ribbons glide continuously left (top) and right (bottom),
-- and part vertically like theater curtains as soon as you begin drafting a prompt.

local shared = require("@app/screens/chat/shared")
local Dock = require("@app/screens/chat/dock")
local Placement = require("@app/screens/chat/composer_place")
local EmptyState = require("@ds/empty_state")
local motion = require("@ds/motion")
local route = require("@app/screens/shell/route")
local boundary = require("@app/screens/shell/boundary")
local finish = require("@ds/decoration").glass

-- Midnight-indigo celestial agent card shader matching Cielon's Workspace Pass & Ribbon Horizon.
-- Draws the full card backdrop, aurora glow, orbital ring, micro stars, top-left status dot,
-- and centered frosted-glass glyph squircle in one pass to keep scene node counts tiny.
-- params[0] = top aurora glow rgba, params[1] = bottom horizon tint rgba,
-- params[2] = accent dot rgb, params[3] = $text.primary (switches dark/light card finish)
local RIBBON_CARD_SHADER = ui.shader([[
fn sd_rrect(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
	let q = abs(p) - b + vec2<f32>(r);
	return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p;
	let sz = input.size;
	let uv = p / max(sz, vec2<f32>(1.0));
	let aspect = sz.x / max(sz.y, 1.0);
	let top_glow = input.params[0];
	let bot_glow = input.params[1];
	let accent = input.params[2];
	let ink_luma = dot(input.params[3].rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
	let is_light = step(ink_luma, 0.5);

	let dt = length(vec2<f32>((uv.x - 0.5) * 1.1, uv.y * 1.35));
	let db = length(vec2<f32>((uv.x - 0.5) * 1.15, (uv.y - 1.05) * 1.45));
	let emb = vec2<f32>(0.5, 0.42);
	let de = length(vec2<f32>((uv.x - emb.x) * aspect, uv.y - emb.y));
	let px = 1.0 / max(sz.y, 1.0);
	let ring = exp(-abs(de - 0.31) / (px * 1.25));
	let tile_center = sz * 0.5;
	let d_tile = sd_rrect(p - tile_center, vec2<f32>(23.0, 23.0), 13.0);
	let tile_fill = 1.0 - smoothstep(-0.7, 0.7, d_tile);
	let tile_edge = 1.0 - smoothstep(0.0, 1.2, abs(d_tile));
	let dot_d = length(p - vec2<f32>(12.0, 12.0)) - 2.6;
	let dot_a = 1.0 - smoothstep(-0.6, 0.6, dot_d);

	// Dark: deep midnight-indigo celestial glass
	let dc0 = vec3<f32>(0.075, 0.094, 0.212);
	let dc1 = vec3<f32>(0.051, 0.067, 0.157);
	let dc2 = vec3<f32>(0.102, 0.094, 0.204);
	var dark_col = mix(dc0, dc1, smoothstep(0.0, 0.58, uv.y));
	dark_col = mix(dark_col, dc2, smoothstep(0.55, 1.0, uv.y));
	dark_col += top_glow.rgb * exp(-dt * dt * 3.8) * top_glow.a;
	dark_col += bot_glow.rgb * exp(-db * db * 3.6) * bot_glow.a;
	dark_col += vec3<f32>(0.82, 0.87, 1.0) * ring * 0.09;
	let s1 = exp(-length(vec2<f32>((uv.x - 0.24) * aspect, uv.y - 0.17)) * 75.0);
	let s2 = exp(-length(vec2<f32>((uv.x - 0.80) * aspect, uv.y - 0.21)) * 85.0);
	dark_col += vec3<f32>(0.92, 0.96, 1.0) * (s1 * 0.28 + s2 * 0.22);
	dark_col += vec3<f32>(1.0) * smoothstep(0.45, 0.0, uv.x * 0.65 + uv.y * 0.85) * 0.07;
	dark_col = mix(dark_col, dark_col + vec3<f32>(0.09, 0.10, 0.14), tile_fill * 0.85);
	dark_col += vec3<f32>(0.88, 0.92, 1.0) * tile_edge * 0.16;

	// Light: frosted porcelain-silver glass with delicate pastel aurora wash
	var light_col = mix(vec3<f32>(0.965, 0.975, 0.995), vec3<f32>(0.905, 0.925, 0.968), smoothstep(0.0, 1.0, uv.y));
	light_col = mix(light_col, top_glow.rgb, exp(-dt * dt * 3.4) * top_glow.a * 0.42);
	light_col = mix(light_col, bot_glow.rgb, exp(-db * db * 3.4) * bot_glow.a * 0.34);
	light_col = mix(light_col, vec3<f32>(0.42, 0.48, 0.64), ring * 0.13);
	light_col = mix(light_col, vec3<f32>(1.0), smoothstep(0.45, 0.0, uv.x * 0.65 + uv.y * 0.85) * 0.28);
	light_col = mix(light_col, vec3<f32>(0.99, 0.995, 1.0), tile_fill * 0.72);
	light_col = mix(light_col, vec3<f32>(0.22, 0.27, 0.42), tile_edge * 0.13);

	var col = mix(dark_col, light_col, is_light);
	col = mix(col, accent.rgb, dot_a);

	return vec4<f32>(col, 1.0);
}
]])

type AgentCardSpec = {
	name: string,
	icon: string,
	tint: boolean?,
	image: boolean?,
	glow: { number },
	horizon: { number },
	accent: { number },
}

local TOP_CARDS: { AgentCardSpec } = {
	{ name = "Claude", icon = "assets/icons/claude-mark.svg", glow = { 0.85, 0.47, 0.34, 0.36 }, horizon = { 0.65, 0.46, 0.70, 0.24 }, accent = { 0.95, 0.61, 0.49, 1 } },
	{ name = "Codex", icon = "assets/icons/openai-mark.svg", tint = true, glow = { 0.22, 0.74, 0.97, 0.32 }, horizon = { 0.39, 0.40, 0.95, 0.22 }, accent = { 0.49, 0.83, 0.99, 1 } },
	{ name = "Gemini", icon = "assets/icons/provider-gemini.svg", tint = true, glow = { 0.51, 0.55, 0.97, 0.36 }, horizon = { 0.22, 0.74, 0.97, 0.22 }, accent = { 0.65, 0.71, 0.99, 1 } },
	{ name = "Cielon", icon = "assets/art/cielon-app.webp", image = true, glow = { 0.65, 0.71, 0.99, 0.36 }, horizon = { 0.77, 0.53, 0.69, 0.28 }, accent = { 0.89, 0.91, 1.0, 1 } },
	{ name = "GitHub", icon = "assets/icons/github-mark.svg", tint = true, glow = { 0.58, 0.64, 0.72, 0.28 }, horizon = { 0.39, 0.40, 0.95, 0.20 }, accent = { 0.80, 0.84, 0.88, 1 } },
	{ name = "Cursor", icon = "assets/icons/cursor-mark.svg", tint = true, glow = { 0.38, 0.65, 0.98, 0.32 }, horizon = { 0.66, 0.33, 0.97, 0.22 }, accent = { 0.58, 0.77, 0.99, 1 } },
	{ name = "Devin", icon = "assets/icons/devin-mark.svg", tint = true, glow = { 0.18, 0.83, 0.75, 0.32 }, horizon = { 0.23, 0.51, 0.96, 0.22 }, accent = { 0.37, 0.92, 0.83, 1 } },
	{ name = "DeepSeek", icon = "assets/icons/provider-deepseek.svg", tint = true, glow = { 0.23, 0.51, 0.96, 0.36 }, horizon = { 0.51, 0.55, 0.97, 0.22 }, accent = { 0.38, 0.65, 0.98, 1 } },
}

local BOTTOM_CARDS: { AgentCardSpec } = {
	{ name = "OpenCode", icon = "assets/icons/opencode-mark-dark.svg", glow = { 0.65, 0.55, 0.98, 0.30 }, horizon = { 0.93, 0.28, 0.60, 0.18 }, accent = { 0.77, 0.71, 0.99, 1 } },
	{ name = "Grok", icon = "assets/icons/grok-mark.svg", tint = true, glow = { 0.97, 0.44, 0.44, 0.28 }, horizon = { 0.55, 0.36, 0.96, 0.22 }, accent = { 0.99, 0.65, 0.65, 1 } },
	{ name = "Hermes", icon = "assets/icons/hermes-mark.svg", tint = true, glow = { 0.98, 0.75, 0.14, 0.28 }, horizon = { 0.66, 0.33, 0.97, 0.20 }, accent = { 0.99, 0.83, 0.30, 1 } },
	{ name = "Pi", icon = "assets/icons/pi-mark.svg", glow = { 0.96, 0.45, 0.71, 0.30 }, horizon = { 0.38, 0.65, 0.98, 0.22 }, accent = { 0.98, 0.66, 0.83, 1 } },
	{ name = "OpenRouter", icon = "assets/icons/provider-openrouter.svg", tint = true, glow = { 0.39, 0.40, 0.95, 0.34 }, horizon = { 0.22, 0.74, 0.97, 0.22 }, accent = { 0.65, 0.71, 0.99, 1 } },
	{ name = "xAI", icon = "assets/icons/provider-xai.svg", tint = true, glow = { 0.58, 0.64, 0.72, 0.26 }, horizon = { 0.39, 0.40, 0.95, 0.20 }, accent = { 0.89, 0.91, 0.94, 1 } },
	{ name = "Cohere", icon = "assets/icons/cohere-mark.svg", glow = { 0.85, 0.56, 0.89, 0.30 }, horizon = { 0.22, 0.35, 0.30, 0.26 }, accent = { 0.91, 0.70, 0.95, 1 } },
	{ name = "NVIDIA", icon = "assets/icons/nvidia-mark.svg", glow = { 0.45, 0.72, 0.11, 0.32 }, horizon = { 0.22, 0.74, 0.97, 0.18 }, accent = { 0.64, 0.90, 0.21, 1 } },
}

local CARD_W = 94
local CARD_H = 98
local CARD_GAP = 24
local STEP = CARD_W + CARD_GAP
local TRACK_W = #TOP_CARDS * STEP -- 944px per seamless cycle
local COPIES = 2 -- 1888px total strip width, covers desktop viewports cleanly with minimal scene nodes

local function agent_card(spec: AgentCardSpec, tilt_deg: number): Node
	local glyph: Node = if spec.image
		then ui.image {
			src = spec.icon,
			w = 44,
			h = 44,
			rounded = ui.raw(12, "Cielon app icon radius inside WGSL tile"),
			fit = "cover",
		}
		else ui.svg {
			src = spec.icon,
			w = 26,
			h = 26,
			tint = if spec.tint then "$text.primary" else nil,
		}

	return ui.row {
		w = CARD_W,
		h = CARD_H,
		shrink = 0,
		rounded = ui.raw(16, "Ribbon Horizon celestial agent card radius"),
		overflow = "hidden",
		border = 1,
		border_color = "$border",
		shadow = "$shadow.md",
		rotate = ui.raw(tilt_deg, "Ribbon Horizon subtle opposing marquee tilt"),
		pointer_events = "none",
		items = "center",
		justify = "center",
		bg_shader = RIBBON_CARD_SHADER,
		shader_params = {
			spec.glow,
			spec.horizon,
			spec.accent,
			"$text.primary",
		},
		glyph,
	}
end

local function horizon_ribbon(props: {
	id: string,
	cards: { AgentCardSpec },
	dir: number, -- -1 = glide left (top), +1 = glide right (bottom)
	duration: number,
	top: () -> number,
	part_y: any,
	opacity: any,
}): Node
	local kids: { Node } = {}
	local tilt = if props.dir < 0 then -2.2 else 2.2
	for _copy = 1, COPIES do
		for _, spec in props.cards do
			table.insert(kids, agent_card(spec, tilt))
		end
	end

	return ui.div {
		id = `{props.id}-wrap`,
		absolute = true,
		left = 0,
		right = 0,
		top = props.top,
		h = CARD_H + 34,
		pointer_events = "none",
		y = props.part_y,
		opacity = props.opacity,
		ui.div {
			id = props.id,
			w_full = true,
			h_full = true,
			overflow = "hidden",
			fade_sides = { 0, 110, 0, 110 },
			pointer_events = "none",
			ui.row {
				h_full = true,
				gap = "$space.6",
				items = "center",
				pointer_events = "none",
				on_mount = function(el: Element)
					if motion.reduced_now() then
						return
					end
					local from_x = if props.dir < 0 then 0 else -TRACK_W
					local to_x = if props.dir < 0 then -TRACK_W else 0
					anime.animate(el, {
						x = { from_x, to_x },
						duration = props.duration,
						loop = true,
						ease = "linear",
					})
				end,
				table.unpack(kids),
			},
		},
	}
end

local function first_project(): Node
	return EmptyState {
		icon = "folder-with-files",
		title = ui.t("chat.home.title") :: any,
		body = ui.t("chat.home.body") :: any,
		action = {
			label = ui.t("chat.home.action") :: any,
			icon = "plus",
			on_click = function()
				local add: any = boundary.load("@app/screens/shell/add_project")
				if add then
					add.open()
				end
			end,
		},
	}
end

local Home = ui.component(function(): Node
	local zone = shared.drop_zone("home")
	local pane_w = ui.use_state(960)
	local pane_h = ui.use_state(680)

	local on_home = ui.computed(function(): boolean
		return route.current:get().name == "home"
	end)

	local drafting = ui.computed(function(): boolean
		if not on_home:get() then
			return false
		end
		local txt = shared.text:get() or ""
		local cargo = shared.cargo:get()
		return #txt > 0 or (cargo ~= nil and #cargo > 0)
	end)

	local part = ui.computed(function(): number
		return if drafting:get() then 1 else 0
	end)

	local show_ribbons = ui.computed(function(): boolean
		if not on_home:get() or route.needs_project:get() then
			return false
		end
		return pane_h:get() >= 500 and pane_w:get() >= 420
	end)

	local show_headline = ui.computed(function(): boolean
		return on_home:get() and (not route.needs_project:get()) and pane_h:get() >= 380
	end)

	-- Exact pixel anchor of the floating Composer (mirrors screens/chat/composer.luau)
	local function composer_top(): number
		local h = pane_h:get()
		local tall = shared.dock_h:get()
		if tall <= 0 then
			tall = Dock.REST
		end
		local offset = Placement.new_offset(h, Dock.REST, tall, Dock.GAP, Dock.hero_offset())
		return h / 2 + offset
	end

	local function composer_bottom(): number
		local tall = shared.dock_h:get()
		if tall <= 0 then
			tall = 108
		end
		return composer_top() + math.max(tall, 96)
	end

	local top_ribbon_y = ui.computed(function(): number
		local ctop = composer_top()
		return math.max(52, math.floor(ctop - 252))
	end)

	local bot_ribbon_y = ui.computed(function(): number
		local h = pane_h:get()
		local cbot = composer_bottom()
		return math.min(h - (CARD_H + 34), math.floor(cbot + 72))
	end)

	local headline_top = ui.computed(function(): number
		return math.max(48, math.floor(composer_top() - 94))
	end)

	local ribbon_opacity = motion.tween(part, { from = 0.94, to = 0.14, duration = 360, ease = "outQuad" })
	local top_part_y = motion.spring(part, { from = 0, to = -74, stiffness = 210, damping = 28 })
	local bot_part_y = motion.spring(part, { from = 0, to = 74, stiffness = 210, damping = 28 })
	local headline_opacity = motion.tween(part, { from = 1, to = 0, duration = 260, ease = "outQuad" })
	local headline_y = motion.spring(part, { from = 0, to = -16, stiffness = 240, damping = 28 })

	return ui.overlay {
		id = "chat-home",
		hook = "chat.home",
		relative = true,
		w_full = true,
		h_full = true,
		min_h = 0,
		bg = function(): string
			return if finish and finish.clear() then "$zeron.inset.bg" else "#00000000"
		end,
		on_resize = function(size: { w: number, h: number })
			if size.w >= 1 and math.abs(pane_w:peek() - size.w) >= 2 then
				pane_w:set(size.w)
			end
			if size.h >= 1 and math.abs(pane_h:peek() - size.h) >= 2 then
				pane_h:set(size.h)
			end
		end,
		on_file_hover = zone.on_file_hover,
		on_file_drop = zone.on_file_drop,
		drop_when = zone.drop_when,
		on_drag_over = zone.on_drag_over,
		on_drag_leave = zone.on_drag_leave,
		on_hover = zone.on_hover,
		on_drop = zone.on_drop,
		-- Twin opposing horizontal Cielon Agent ribbons (03 · Ribbon Horizon)
		ui.show(show_ribbons, function()
			return ui.overlay {
				id = "home-ribbon-horizon",
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = "none",
				horizon_ribbon {
					id = "home-ribbon-top",
					cards = TOP_CARDS,
					dir = -1,
					duration = 32000,
					top = function()
						return top_ribbon_y:get()
					end,
					part_y = top_part_y,
					opacity = ribbon_opacity,
				},
				horizon_ribbon {
					id = "home-ribbon-bottom",
					cards = BOTTOM_CARDS,
					dir = 1,
					duration = 35000,
					top = function()
						return bot_ribbon_y:get()
					end,
					part_y = bot_part_y,
					opacity = ribbon_opacity,
				},
			}
		end),
		-- Centered New Chat headline above the floating Composer
		ui.show(show_headline, function()
			return ui.row {
				id = "home-headline-row",
				absolute = true,
				left = 0,
				right = 0,
				top = function()
					return headline_top:get()
				end,
				px = "$space.6",
				justify = "center",
				pointer_events = "none",
				y = headline_y,
				opacity = headline_opacity,
				ui.text {
					ui.t("chat.home.headline"),
					text_size = ui.raw(28, "Ribbon Horizon centered New Chat display heading"),
					line_height = 34,
					weight = "$font.weight.medium",
					letter_spacing = -0.6,
					color = "$text.primary",
					align = "center",
					on_mount = function(el: Element)
						if not motion.reduced_now() then
							anime.animate(el, {
								opacity = { 0, 1 },
								y = { 18, 0 },
								blur = { 8, 0 },
								delay = 80,
								duration = 960,
								ease = "cubicBezier(0.22, 1, 0.36, 1)",
							})
						end
					end,
				},
			}
		end),
		-- Preserved plugin slot & zero-project EmptyState
		ui.column {
			w_full = true,
			h_full = true,
			min_h = 0,
			items = "center",
			justify = "center",
			pointer_events = "none",
			ui.show(function(): boolean
				return not route.needs_project:get()
			end, function()
				return ui.slot("chat.home", { w_full = true, items = "center", gap = "$space.3", mb = "$space.8" })
			end),
			ui.show(function(): boolean
				return route.needs_project:get()
			end, function()
				return ui.div {
					pointer_events = "auto",
					mt = ui.raw(-38, "half the title strip up: centred on the window, as the eye reads it"),
					first_project(),
				}
			end),
		},
	}
end)

return Home
