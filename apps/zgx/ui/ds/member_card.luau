-- Cielon Fleet Member Card (512x314 horizontal celestial pass with per-member
-- Navigator colorway, blurred scenic backdrop, WGSL horizon arc & dashed orbit,
-- waving Captain cutout rig, 3 orbiting companion crew chips, Instrument Serif
-- italic display name, and interactive 3D spring tilt & specular sheen).

export type BadgeStyle = "ink" | "outline" | "foil"
export type Badge = { label: string, glyph: string?, style: BadgeStyle? }

export type Layer = { src: string, depth: number }

export type Holo = "aurora" | "reverse" | "secret" | "starlight" | "glyph"

export type Props = {
	number: number,
	name: string | () -> string,
	username: (string | () -> string)?,
	title: (string | () -> string)?,
	role: string?,
	workspace: (string | () -> string)?,
	agents: (string | () -> string)?,
	tagline: string?,
	since: string,
	navigator: string?,
	layers: { Layer }?,
	art: string?,
	seed: string?,
	scenes: number?,
	scene: number?,
	sky: number?,
	art_number: number?,
	art_title: string?,
	finish: string?,
	badges: { Badge }?,
	holo: Holo?,
	still: boolean?,
	shadow: string?,
	on_hover: ((inside: boolean) -> ())?,
	arrive: boolean?,
	glint: (() -> boolean)?,
}

local motion = require("@self/motion")
local card_seed = require("@self/card_seed")

local W, H = 512, 314
local RADIUS = 22
local TILT = 9
local TWO_16 = 0x10000
local TWO_32 = 0x100000000

local function mul32(a: number, b: number): number
	local a_lo = a % TWO_16
	local a_hi = (a - a_lo) / TWO_16
	local lo = (a_lo * b) % TWO_32
	local hi = ((a_hi * b) % TWO_16) * TWO_16
	return (lo + hi) % TWO_32
end

type NavTheme = {
	id: string,
	label: string,
	pivot_x: number,
	pivot_y: number,
	glow: { number },
	glow_hex: string,
	bg: { number },
	bg_hex: string,
	bg2: { number },
	accent2: { number },
}

local function nav(
	id: string,
	label: string,
	px: number,
	py: number,
	glow: { number },
	glow_hex: string,
	bg: { number },
	bg_hex: string,
	bg2: { number },
	accent2: { number }
): NavTheme
	return {
		id = id,
		label = label,
		pivot_x = px,
		pivot_y = py,
		glow = glow,
		glow_hex = glow_hex,
		bg = bg,
		bg_hex = bg_hex,
		bg2 = bg2,
		accent2 = accent2,
	}
end

-- Exact mirror of apps/zgx/ui/account/navigator.luau so @ds stays self-contained
local NAVIGATORS: { NavTheme } = {
	nav("navigator_agent_01_glacier_blue", "Glacier Blue", 0.79492, 0.65820, { 0.24, 0.85, 1.00 }, "#3dd9ff", { 0.027, 0.094, 0.141 }, "#071824", { 0.063, 0.196, 0.286 }, { 0.431, 0.906, 0.718 }),
	nav("navigator_agent_02_golden_amber", "Golden Amber", 0.80469, 0.60742, { 1.00, 0.72, 0.18 }, "#ffb82e", { 0.102, 0.067, 0.024 }, "#1a1106", { 0.231, 0.149, 0.047 }, { 0.984, 0.573, 0.235 }),
	nav("navigator_agent_03_lime_mint", "Lime Mint", 0.80176, 0.68555, { 0.42, 0.94, 0.56 }, "#6bf08f", { 0.027, 0.102, 0.071 }, "#071a12", { 0.059, 0.220, 0.145 }, { 0.369, 0.918, 0.831 }),
	nav("navigator_agent_04_cyberpunk_violet", "Cyberpunk Violet", 0.78613, 0.67969, { 0.24, 0.88, 1.00 }, "#3de0ff", { 0.078, 0.043, 0.141 }, "#140b24", { 0.173, 0.082, 0.290 }, { 0.753, 0.518, 0.988 }),
	nav("navigator_agent_05_sakura_pink", "Sakura Pink", 0.79688, 0.69922, { 1.00, 0.45, 0.74 }, "#ff73bd", { 0.110, 0.051, 0.106 }, "#1c0d1b", { 0.231, 0.106, 0.220 }, { 0.769, 0.710, 0.992 }),
	nav("navigator_agent_06_coral_sunset", "Coral Sunset", 0.79785, 0.66992, { 1.00, 0.56, 0.36 }, "#ff8f5c", { 0.118, 0.055, 0.043 }, "#1e0e0b", { 0.259, 0.122, 0.094 }, { 0.957, 0.447, 0.714 }),
	nav("navigator_agent_07_volcanic_ruby", "Volcanic Ruby", 0.82617, 0.65625, { 1.00, 0.32, 0.24 }, "#ff523d", { 0.114, 0.031, 0.035 }, "#1d0809", { 0.243, 0.075, 0.082 }, { 0.984, 0.573, 0.235 }),
	nav("navigator_agent_08_ocean_teal", "Ocean Teal", 0.79785, 0.62109, { 0.26, 0.92, 0.98 }, "#42ebfa", { 0.024, 0.098, 0.110 }, "#06191c", { 0.055, 0.208, 0.231 }, { 0.506, 0.549, 0.973 }),
	nav("navigator_agent_09_cyber_charcoal", "Cyber Charcoal", 0.80566, 0.62109, { 0.24, 0.82, 1.00 }, "#3dd1ff", { 0.043, 0.055, 0.078 }, "#0b0e14", { 0.102, 0.133, 0.188 }, { 0.580, 0.639, 0.722 }),
	nav("navigator_agent_10_steampunk_bronze", "Steampunk Bronze", 0.78906, 0.68945, { 0.98, 0.68, 0.24 }, "#faad3d", { 0.094, 0.063, 0.031 }, "#181008", { 0.212, 0.141, 0.075 }, { 0.961, 0.620, 0.043 }),
	nav("navigator_agent_11_lavender_sky", "Lavender Sky", 0.80176, 0.66992, { 0.86, 0.56, 1.00 }, "#db8fff", { 0.075, 0.055, 0.141 }, "#130e24", { 0.165, 0.118, 0.294 }, { 0.576, 0.773, 0.992 }),
	nav("navigator_agent_12_forest_moss", "Forest Moss", 0.81055, 0.61523, { 0.44, 0.92, 0.52 }, "#70eb85", { 0.031, 0.090, 0.055 }, "#08170e", { 0.078, 0.200, 0.122 }, { 0.639, 0.902, 0.208 }),
	nav("navigator_agent_13_snow_white", "Snow White", 0.80273, 0.66211, { 0.45, 0.84, 1.00 }, "#73d6ff", { 0.055, 0.078, 0.125 }, "#0e1420", { 0.122, 0.173, 0.259 }, { 0.886, 0.910, 0.941 }),
	nav("navigator_agent_14_cosmic_navy", "Cosmic Navy", 0.79395, 0.64844, { 0.28, 0.86, 1.00 }, "#47dbff", { 0.031, 0.051, 0.122 }, "#080d1f", { 0.075, 0.125, 0.275 }, { 0.655, 0.545, 0.980 }),
	nav("navigator_agent_15_autumn_amber", "Autumn Amber", 0.79590, 0.69336, { 0.98, 0.62, 0.24 }, "#fa9e3d", { 0.110, 0.055, 0.027 }, "#1c0e07", { 0.235, 0.118, 0.063 }, { 0.984, 0.749, 0.141 }),
	nav("navigator_agent_16_matrix_green", "Matrix Green", 0.80469, 0.63770, { 0.24, 1.00, 0.38 }, "#3dff61", { 0.024, 0.078, 0.047 }, "#06140c", { 0.055, 0.169, 0.098 }, { 0.204, 0.827, 0.600 }),
}

local NAV_INDEX_BY_ID: { [string]: number } = {}
for i, n in NAVIGATORS do
	NAV_INDEX_BY_ID[n.id] = i
end

-- Deterministic assignment shared term-for-term with apps/card-web/site/card.js
local function fleet_seed_hash(props: Props, fallback_name: string): number
	if props.sky ~= nil then
		local sc = math.max(0, math.floor(props.scene or 0))
		local sk = math.floor(props.sky) % TWO_32
		return card_seed.mix(bit32.bxor(sk, mul32(sc + 1, 0x9e3779b1)))
	end
	if type(props.seed) == "string" and props.seed ~= "" then
		return card_seed.hash(props.seed)
	end
	local u = if type(props.username) == "string" and props.username ~= "" then props.username else fallback_name
	return card_seed.hash(tostring(math.floor(props.number or 0)) .. ":" .. u)
end

local function pick_fleet(props: Props, fallback_name: string): (NavTheme, { NavTheme })
	local count = #NAVIGATORS
	local h = fleet_seed_hash(props, fallback_name)
	local lead_idx = (h % count) + 1
	if type(props.navigator) == "string" and NAV_INDEX_BY_ID[props.navigator] then
		lead_idx = NAV_INDEX_BY_ID[props.navigator]
	end
	local lead = NAVIGATORS[lead_idx]
	local pool: { NavTheme } = {}
	for i, item in NAVIGATORS do
		if i ~= lead_idx then
			table.insert(pool, item)
		end
	end
	local crew: { NavTheme } = {}
	local s = h
	for _ = 1, 3 do
		s = card_seed.mix(bit32.bxor(s, 0x9e3779b9))
		local pick = (s % #pool) + 1
		table.insert(crew, pool[pick])
		table.remove(pool, pick)
	end
	return lead, crew
end

-- Base deep radial tint + readability wash behind the blurred Navigator backdrop
local fleet_base = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / max(input.size, vec2<f32>(1.0));
	let bg = input.params[0].rgb;
	let bg2 = input.params[1].rgb;
	let d = length((uv - vec2<f32>(0.74, 0.46)) * vec2<f32>(1.15, 1.35));
	let mid = exp(-d * d * 2.1);
	let deep = bg * 0.42;
	var col = mix(deep, bg, smoothstep(0.05, 0.95, 1.0 - length(uv - vec2<f32>(0.42, 0.45))));
	col = mix(col, bg2, mid * 0.92);
	return vec4<f32>(col, 1.0);
}
]])

-- Smooth left-to-right dark readability wash laid over the blurred scenic portrait
local fleet_scrim = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / max(input.size, vec2<f32>(1.0));
	let bg = input.params[0].rgb;
	let k = mix(0.98, 0.24, smoothstep(0.37, 0.86, uv.x));
	let top_fade = smoothstep(0.0, 0.22, uv.y);
	let alpha = max(k, (1.0 - top_fade) * 0.34);
	return vec4<f32>(bg, clamp(alpha, 0.0, 0.99));
}
]])

-- Glowing bottom horizon arc, pinpoint stars, dashed outer orbit & inner ring
local fleet_orbit = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p;
	let sz = max(input.size, vec2<f32>(1.0));
	let uv = p / sz;
	let glow = input.params[0].rgb;
	let accent2 = input.params[1].rgb;
	let still = input.params[2].x;
	let seed = input.params[2].y;
	let t = select(input.time, 0.85, still > 0.5);

	var rgb = vec3<f32>(0.0);
	var a = 0.0;

	// Bottom ambient horizon glow
	let hy = 1.0 - uv.y;
	let hx = (uv.x - 0.5) * 1.45;
	let hglow = exp(-(hx * hx * 1.6 + hy * hy * 14.0)) * 0.26;
	rgb += glow * hglow;
	a = max(a, hglow);

	// Curved bottom horizon arc matching quadratic (-20,322)->(256,268)->(532,322)
	let u_arc = (p.x + 20.0) / 552.0;
	let arc_y = 322.0 * (1.0 - u_arc) * (1.0 - u_arc) + 2.0 * 268.0 * (1.0 - u_arc) * u_arc + 322.0 * u_arc * u_arc;
	let d_arc = abs(p.y - arc_y);
	let arc_line = exp(-d_arc * 1.35) * smoothstep(0.0, 0.45, uv.x) * smoothstep(1.0, 0.55, uv.x) * 0.72;
	let arc_col = mix(glow, accent2, clamp(uv.x, 0.0, 1.0));
	rgb += arc_col * arc_line;
	a = max(a, arc_line);

	// Concentric orbital rings around the lead Captain portal (364, 158)
	let rel = p - vec2<f32>(364.0, 158.0);
	let r = length(rel);
	let ang = atan2(rel.y, rel.x);

	// Inner solid ring (r = 78)
	let inner = exp(-abs(r - 78.0) * 1.45) * 0.34;
	// Outer dashed ring (r = 102)
	let dash = smoothstep(0.0, 0.14, sin(ang * 40.0 + t * 0.08));
	let outer = exp(-abs(r - 102.0) * 1.55) * 0.28 * dash;
	let ring_k = max(inner, outer);
	rgb += glow * ring_k;
	a = max(a, ring_k);

	// Soft luminous halo behind the lead portal
	let portal_glow = exp(-(r * r) / (112.0 * 112.0)) * 0.20;
	rgb += glow * portal_glow;
	a = max(a, portal_glow);

	// Twinkling pinpoint stars
	let stars = array<vec2<f32>, 6>(
		vec2<f32>(54.0, 92.0),
		vec2<f32>(152.0, 46.0),
		vec2<f32>(222.0, 84.0),
		vec2<f32>(478.0, 68.0),
		vec2<f32>(486.0, 248.0),
		vec2<f32>(196.0, 258.0)
	);
	for (var i = 0; i < 6; i = i + 1) {
		let ds = length(p - stars[i]);
		let tw = 0.62 + 0.38 * sin(t * (1.6 + f32(i) * 0.31) + f32(i) * 2.0 + seed * 6.28);
		let s = (exp(-ds * 0.95) * 0.72 + exp(-ds * 0.28) * 0.18) * tw;
		let sc = select(vec3<f32>(0.90, 0.95, 1.0), glow, i == 2 || i == 4);
		rgb += sc * s;
		a = max(a, s);
	}

	return vec4<f32>(rgb, clamp(a, 0.0, 1.0));
}
]])

-- Subtle interactive diagonal glass Fresnel sheen on hover / arrival sweep
local pass_sheen = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / max(input.size, vec2<f32>(1.0));
	let at = input.params[0].xy;
	let k = input.params[0].z;
	let glow = input.params[1].rgb;
	if (k <= 0.001) { return vec4<f32>(0.0); }
	let d = length((uv - at) * vec2<f32>(1.35, 1.0));
	let spot = exp(-d * d * 5.0) * 0.18;
	let band = exp(-pow((uv.x - at.x) * 1.2 + (uv.y - at.y) * 0.85, 2.0) * 20.0) * 0.20;
	let tint = mix(vec3<f32>(0.92, 0.96, 1.0), glow, 0.32);
	return vec4<f32>(tint, (spot + band) * k);
}
]])

local function rgba_hex(rgb_hex: string, alpha_hex: string): any
	return ui.raw(rgb_hex .. alpha_hex, "Cielon Fleet Pass Navigator-tinted color")
end

local function format_number(n: number): string
	return string.format("#%04d", math.max(0, math.floor(n)))
end

local function format_joined(since: string): string
	local y, m = string.match(since, "^(%d%d%d%d)%-(%d%d)%-%d%d$")
	if y and m then
		local months = { "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC" }
		local idx = tonumber(m) or 0
		if idx >= 1 and idx <= 12 then
			return `{months[idx]} {y}`
		end
	end
	local mon, yr = string.match(since, "^([A-Za-z]+)%s+%d+,?%s+(%d%d%d%d)$")
	if mon and yr then
		return `{string.upper(string.sub(mon, 1, 3))} {yr}`
	end
	return string.upper(since)
end

local function resolve_str(v: (string | () -> string)?, fallback: string): () -> string
	if type(v) == "function" then
		return function(): string
			local s = (v :: () -> string)()
			return if s and s ~= "" then s else fallback
		end
	end
	local fixed = if type(v) == "string" and v ~= "" then v else fallback
	return function(): string
		return fixed
	end
end

local function resolve_opt_str(v: (string | () -> string)?): () -> string
	if type(v) == "function" then
		return function(): string
			local s = (v :: () -> string)()
			return if type(s) == "string" then s else ""
		end
	end
	local fixed = if type(v) == "string" then v else ""
	return function(): string
		return fixed
	end
end

local PASS_FONT_SERIF = ui.raw("Instrument Serif", "Cielon Fleet Pass editorial italic serif display font")
local PASS_INK_BRIGHT = ui.raw("#ffffff", "Cielon Fleet Pass primary name ink")
local PASS_INK_LIGHT = ui.raw("#f5f8ff", "Cielon Fleet Pass brand wordmark ink")
local PASS_INK_HANDLE = ui.raw("#e6eeff", "Cielon Fleet Pass handle ink")
local PASS_INK_MUTED = ui.raw("#b8c4e0", "Cielon Fleet Pass quiet title & dot ink")
local PASS_INK_FLEET = ui.raw("#d6e0f590", "Cielon Fleet Pass header FLEET label")
local PASS_INK_FOOTER = ui.raw("#dee8ffa8", "Cielon Fleet Pass footer date & Navigator label")
local PASS_CARD_BORDER = ui.raw("#ffffff33", "Cielon Fleet Pass outer glass border")
local PASS_PILL_BG = ui.raw("#00000056", "Cielon Fleet Pass dark frosted pill fill")

local function crew_chip(member: NavTheme, right_px: number, top_px: number): Node
	return ui.div {
		absolute = true,
		right = right_px,
		top = top_px,
		w = 36,
		h = 36,
		rounded = "$radius.full",
		overflow = "hidden",
		border = 1.5,
		border_color = rgba_hex(member.glow_hex, "cc"),
		shadow = "$shadow.lg",
		pointer_events = "none",
		ui.image {
			src = `assets/navigator_agents/{member.id}.png`,
			w_full = true,
			h_full = true,
			fit = "cover",
			aria_hidden = true,
		},
	}
end

local function badge_pill(b: Badge, lead: NavTheme, primary: boolean): Node
	local children: { Node } = {}
	if primary then
		table.insert(children, ui.text {
			"✦",
			literal = true,
			text_size = ui.raw(10, "badge spark size"),
			line_height = 10,
			color = ui.raw(lead.glow_hex, "Navigator glow badge spark"),
		})
	end
	table.insert(children, ui.text {
		b.label,
		literal = true,
		font = "$font.sans",
		text_size = ui.raw(10, "Fleet Pass badge label size"),
		line_height = 12,
		weight = "$font.weight.medium",
		color = ui.raw("#edf1ff", "Fleet Pass badge text"),
	})
	return ui.row {
		h = 22,
		px = ui.raw(10, "Fleet Pass badge pill horizontal padding"),
		gap = ui.raw(5, "Fleet Pass badge icon to label gap"),
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		bg = if primary then ui.raw("#00000048", "primary badge frosted fill") else ui.raw("#ffffff14", "secondary badge frosted fill"),
		border = 1,
		border_color = if primary then rgba_hex(lead.glow_hex, "6b") else ui.raw("#ffffff2e", "secondary badge border"),
		table.unpack(children),
	}
end

local REST_ANGLE = 6
local WAVE_IN, WAVE_OUT = -10, 15

return ui.component(function(props: Props): Node
	local card_el = ui.ref()
	local sheen_el = ui.ref()
	local px = ui.use_state(0.5)
	local py = ui.use_state(0.5)
	local lit = ui.use_state(false)
	local strength = ui.use_state(0)
	local wave_angle = ui.use_state(REST_ANGLE)
	local breath = ui.use_state(0)
	local inside_now = false

	local still = props.still == true or motion.reduced()
	local flat = motion.reduced()
	local seed_phase = ((props.number or 1) * 0.137) % 1.0

	local name_fn = resolve_str(props.name, "Builder")
	local handle_fn = resolve_str(props.username, function()
		local raw = string.lower(name_fn())
		local clean = string.gsub(raw, "[^%w%-_]", "")
		return if clean ~= "" then clean else "builder"
	end)
	local title_fn = resolve_opt_str(props.title or props.role)

	local lead, crew = pick_fleet(props, name_fn())

	-- Gentle ambient breath for the lead waving Captain when live
	ui.effect(function()
		anime.utils.remove(breath)
		if still then
			breath:set(0)
		else
			anime.animate(breath, {
				value = 1,
				duration = 1900,
				ease = "inOutSine",
				frameRate = 60,
				loop = true,
				alternate = true,
			})
		end
	end)

	local function wave_greet()
		if still then
			return
		end
		anime.utils.remove(wave_angle)
		local start = wave_angle:peek()
		anime.animate(wave_angle, {
			value = { start, WAVE_IN, WAVE_OUT, WAVE_IN, WAVE_OUT, REST_ANGLE },
			duration = 1050,
			ease = "inOutSine",
			frameRate = 60,
		})
	end

	ui.on_cleanup(function()
		anime.utils.remove(breath)
		anime.utils.remove(wave_angle)
	end)

	local sheen_anim: any = nil
	local function sheen_of(el: Element): any
		if not sheen_anim then
			sheen_anim = anime.createAnimatable(el, {
				shaderParam0 = { duration = 0 },
				shaderParam1 = { duration = 0 },
			})
		end
		return sheen_anim
	end

	local function aim(x: number, y: number)
		px:set(x + 0.5)
		py:set(y + 0.5)
		local s = sheen_el:peek()
		if s then
			local f = sheen_of(s)
			f.shaderParam0(x + 0.5)
			f.shaderParam1(y + 0.5)
		end
	end

	local arriving = props.arrive == true and not motion.reduced()
	local arrived = ui.use_state(not arriving)
	local function sweep()
		lit:set(true)
		ui.after(16, function()
			strength:set(1)
			local s = sheen_el:peek()
			if s then
				anime.animate(s, {
					shaderParam0 = { -0.35, 1.35 },
					shaderParam1 = 0.45,
					duration = 900,
					delay = 120,
					ease = "inOutSine",
				})
			end
		end)
		ui.after(1000, function()
			if not inside_now then
				strength:set(0)
			end
		end)
		ui.after(1200, function()
			if not inside_now then
				lit:set(false)
			end
		end)
	end

	local function arrive(el: Element)
		anime.animate(el, {
			y = { 28, 0 },
			opacity = { 0, 1 },
			duration = 760,
			ease = "out(3)",
			onComplete = function()
				arrived:set(true)
				anime.utils.cleanInlineStyles(el)
			end,
		})
		sweep()
		wave_greet()
	end

	local glint = props.glint
	if glint and not motion.reduced() then
		local was: boolean? = nil
		ui.effect(function()
			local now = glint()
			if was == false and now then
				sweep()
			end
			was = now
		end)
	end

	-- Show up to 2 real earned badges (never invent fake pills)
	local badge_nodes: { Node } = {}
	if props.badges then
		for i = 1, math.min(2, #props.badges) do
			table.insert(badge_nodes, badge_pill(props.badges[i], lead, i == 1))
		end
	end

	local robot_size = 186
	local hand_size = robot_size * 0.5
	local hand_left = robot_size * (lead.pivot_x - 0.25)
	local hand_top = robot_size * (lead.pivot_y - 0.25)
	local rig_base = `assets/navigator_agents/waving/{lead.id}`
	local joined_label = format_joined(props.since or "")
	local footer_text = if joined_label ~= "" then `{joined_label} · {string.upper(lead.label)}` else string.upper(lead.label)

	local card = ui.overlay {
		id = "cielon-workspace-pass",
		w = W,
		h = H,
		rounded = ui.raw(RADIUS, "Cielon Fleet Pass outer corner radius"),
		overflow = "hidden",
		bg = ui.raw(lead.bg_hex, "Cielon Fleet Pass base tint"),
		border = 1,
		border_color = PASS_CARD_BORDER,
		ref = card_el,
		perspective = if flat then nil else 950,
		rotate_x = if flat then nil else ui.spring(py, { from = TILT, to = -TILT, stiffness = 220, damping = 28 }),
		rotate_y = if flat then nil else ui.spring(px, { from = -TILT, to = TILT, stiffness = 220, damping = 28 }),
		-- 1. Base palette-tinted radial field
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
			bg_shader = fleet_base,
			shader_params = {
				{ lead.bg[1], lead.bg[2], lead.bg[3], 1 },
				{ lead.bg2[1], lead.bg2[2], lead.bg2[3], 1 },
				{ 0, 0, 0, 0 },
				{ 0, 0, 0, 0 },
			},
		},
		-- 2. Soft blurred scenic Navigator world behind the right orbit
		ui.div {
			absolute = true,
			right = -36,
			top = -24,
			w = 362,
			h = 362,
			opacity = 0.56,
			blur = 18,
			pointer_events = "none",
			ui.image {
				src = `assets/navigator_agents/{lead.id}.png`,
				w_full = true,
				h_full = true,
				fit = "cover",
				aria_hidden = true,
			},
		},
		-- 3. Left-to-right readability scrim
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
			bg_shader = fleet_scrim,
			shader_params = {
				{ lead.bg[1], lead.bg[2], lead.bg[3], 1 },
				{ 0, 0, 0, 0 },
				{ 0, 0, 0, 0 },
				{ 0, 0, 0, 0 },
			},
		},
		-- 4. Horizon arc, twinkling stars & concentric dashed/solid orbit rings
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
			bg_shader = fleet_orbit,
			shader_params = {
				{ lead.glow[1], lead.glow[2], lead.glow[3], 1 },
				{ lead.accent2[1], lead.accent2[2], lead.accent2[3], 1 },
				{ if still then 1 else 0, seed_phase, 0, 0 },
				{ 0, 0, 0, 0 },
			},
		},
		-- 5. Lead waving Captain cutout inside glowing orbital portal
		ui.div {
			absolute = true,
			right = 52,
			top = 58,
			w = 192,
			h = 192,
			rounded = "$radius.full",
			overflow = "hidden",
			border = 1.5,
			border_color = rgba_hex(lead.glow_hex, "66"),
			bg = rgba_hex(lead.bg_hex, "c8"),
			pointer_events = "none",
			ui.overlay {
				absolute = true,
				left = -6,
				bottom = -14,
				w = robot_size,
				h = robot_size,
				y = function(): number
					return ui.raw(-3.2 * breath:get(), "lead Captain subtle breath")
				end,
				ui.image {
					src = `{rig_base}_hand.webp`,
					decode = "sync",
					absolute = true,
					w = hand_size,
					h = hand_size,
					left = hand_left,
					top = hand_top,
					rotate = function(): number
						return ui.raw(wave_angle:get(), "lead Captain greeting wave")
					end,
					aria_hidden = true,
				},
				ui.image {
					src = `{rig_base}_body.webp`,
					decode = "sync",
					w = robot_size,
					h = robot_size,
					aria_hidden = true,
				},
			},
		},
		-- 6. Three distinct companion crew chips along the outer dashed orbit
		crew_chip(crew[1], 226, 76),
		crew_chip(crew[2], 228, 210),
		crew_chip(crew[3], 24, 140),
		-- 7. Clean editorial identity stack
		ui.column {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			px = ui.raw(26, "Fleet Pass horizontal padding"),
			py = ui.raw(22, "Fleet Pass vertical padding"),
			justify = "between",
			-- Header
			ui.row {
				w_full = true,
				items = "center",
				justify = "between",
				ui.row {
					gap = ui.raw(8, "header logo and wordmark gap"),
					items = "center",
					ui.svg { src = "assets/icons/zeron-mark.svg", w = 15, h = 15, tint = PASS_INK_LIGHT },
					ui.text {
						"Cielon",
						literal = true,
						font = "$font.sans",
						weight = "$font.weight.semibold",
						text_size = ui.raw(14, "Fleet Pass brand wordmark"),
						line_height = 18,
						color = PASS_INK_LIGHT,
					},
					ui.text {
						"· FLEET",
						literal = true,
						font = "$font.mono",
						text_size = ui.raw(10, "Fleet Pass FLEET tag"),
						line_height = 14,
						letter_spacing = 0.8,
						color = PASS_INK_FLEET,
					},
				},
				ui.row {
					h = 22,
					px = ui.raw(10, "member serial pill padding"),
					items = "center",
					justify = "center",
					rounded = "$radius.full",
					bg = PASS_PILL_BG,
					border = 1,
					border_color = rgba_hex(lead.glow_hex, "56"),
					ui.text {
						format_number(props.number),
						literal = true,
						font = "$font.mono",
						text_size = ui.raw(10, "member serial size"),
						line_height = 12,
						weight = "$font.weight.medium",
						letter_spacing = 0.6,
						color = PASS_INK_LIGHT,
					},
				},
			},
			-- Identity block
			ui.column {
				max_w = ui.raw(236, "keep display name clear of orbiting crew chips"),
				ui.text {
					name_fn,
					literal = true,
					font = PASS_FONT_SERIF,
					italic = true,
					text_size = ui.raw(48, "Fleet Pass editorial italic display name"),
					line_height = 48,
					weight = "$font.weight.medium",
					letter_spacing = -0.6,
					color = PASS_INK_BRIGHT,
					truncate = true,
				},
				ui.row {
					mt = ui.raw(8, "display name to handle spacing"),
					gap = ui.raw(5, "handle and title separator gap"),
					items = "center",
					ui.text {
						function(): string
							return `@{handle_fn()}`
						end,
						literal = true,
						font = "$font.sans",
						text_size = ui.raw(12.5, "Fleet Pass handle size"),
						line_height = 16,
						color = PASS_INK_HANDLE,
						truncate = true,
					},
					ui.show(function(): boolean
						return title_fn() ~= ""
					end, function()
						return ui.row {
							gap = ui.raw(5, "dot to title gap"),
							items = "center",
							ui.text {
								"·",
								literal = true,
								text_size = ui.raw(12, "separator dot"),
								line_height = 16,
								color = PASS_INK_MUTED,
							},
							ui.text {
								title_fn,
								literal = true,
								font = "$font.sans",
								text_size = ui.raw(12.5, "Fleet Pass title size"),
								line_height = 16,
								color = PASS_INK_MUTED,
								truncate = true,
							},
						}
					end),
				},
				if #badge_nodes > 0
					then ui.row {
						mt = ui.raw(13, "handle to badge row spacing"),
						gap = ui.raw(6, "badge horizontal gap"),
						items = "center",
						table.unpack(badge_nodes),
					}
					else nil,
			},
			-- Footer
			ui.text {
				footer_text,
				literal = true,
				font = "$font.mono",
				text_size = ui.raw(9.5, "Fleet Pass footer mono size"),
				line_height = 12,
				letter_spacing = 1.1,
				color = PASS_INK_FOOTER,
			},
		},
		-- 8. Interactive glass Fresnel sheen layer
		ui.show(lit, function()
			return ui.div {
				ref = sheen_el,
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = "none",
				opacity = ui.tween(strength, { duration = 140, ease = "outQuad" }),
				bg_shader = pass_sheen,
				shader_params = {
					{ 0.5, 0.5, 1, 0 },
					{ lead.glow[1], lead.glow[2], lead.glow[3], 1 },
					{ 0, 0, 0, 0 },
					{ 0, 0, 0, 0 },
				},
			}
		end),
	}

	return ui.column {
		items = "center",
		gap = "$space.4",
		ui.div {
			w = W,
			h = H,
			shadow = props.shadow or "$zeron.card.shadow",
			rounded = ui.raw(RADIUS, "Cielon Fleet Pass shadow wrapper radius"),
			relative = true,
			opacity = function(): number
				return if arrived:get() then 1 else 0
			end,
			on_mount = if arriving then arrive else nil,
			card,
			ui.div {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				on_pointer_move = function(e)
					aim(e.local_x / W - 0.5, e.local_y / H - 0.5)
				end,
				on_hover = function(inside: boolean)
					inside_now = inside
					if inside then
						lit:set(true)
						wave_greet()
						ui.after(16, function()
							if inside_now then
								strength:set(1)
							end
						end)
					else
						aim(0, 0)
						strength:set(0)
						ui.after(260, function()
							if not inside_now then
								lit:set(false)
							end
						end)
					end
					if props.on_hover then
						props.on_hover(inside)
					end
				end,
			},
		},
	}
end)
