-- Cielon Workspace Pass (modeled on cielon-card.gif: 512x314 midnight-indigo celestial pass,
-- live WGSL horizon clouds + concentric orbital rings + glass prism arcs + shooting comets,
-- frosted glass C squircle emblem, interactive 3D spring tilt & specular sheen).

export type BadgeStyle = "ink" | "outline" | "foil"
export type Badge = { label: string, glyph: string?, style: BadgeStyle? }

export type Layer = { src: string, depth: number }

export type Holo = "aurora" | "reverse" | "secret" | "starlight" | "glyph"

export type Props = {
	number: number,
	name: string | () -> string,
	username: (string | () -> string)?,
	role: string?,
	workspace: (string | () -> string)?,
	agents: (string | () -> string)?,
	tagline: string?,
	since: string,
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

local W, H = 512, 314
local TILT = 9

-- Live WGSL celestial sky, warm sunset clouds, concentric orbital rings, sweeping glass ribbon arcs,
-- twinkling stars, and looping shooting-star comets.
-- params[0].x = still flag (1 = freeze animation, 0 = live)
-- params[0].y = member seed phase offset (0..1)
local pass_sky = ui.shader([[
fn hash21(p: vec2<f32>) -> f32 {
	var q = fract(p * vec2<f32>(123.34, 456.21));
	q += dot(q, q + 45.32);
	return fract(q.x * q.y);
}

fn vnoise(p: vec2<f32>) -> f32 {
	let i = floor(p);
	let f = fract(p);
	let u = f * f * (3.0 - 2.0 * f);
	let a = hash21(i);
	let b = hash21(i + vec2<f32>(1.0, 0.0));
	let c = hash21(i + vec2<f32>(0.0, 1.0));
	let d = hash21(i + vec2<f32>(1.0, 1.0));
	return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm(p: vec2<f32>) -> f32 {
	var v = 0.0;
	var amp = 0.5;
	var q = p;
	for (var i = 0; i < 4; i = i + 1) {
		v += amp * vnoise(q);
		q = q * 2.06 + vec2<f32>(17.1, 9.7);
		amp *= 0.5;
	}
	return v;
}

fn comet(uv: vec2<f32>, aspect: f32, start: vec2<f32>, finish: vec2<f32>, prog: f32) -> f32 {
	if (prog <= 0.0 || prog >= 1.0) { return 0.0; }
	let head = mix(start, finish, prog);
	let dir = normalize(finish - start);
	let tail_len = 0.14;
	let delta = uv - head;
	let along = dot(delta, -dir);
	let perp_vec = delta + dir * clamp(along, 0.0, tail_len);
	let perp = length(vec2<f32>(perp_vec.x * aspect, perp_vec.y));
	let fade = sin(prog * 3.14159265);
	let head_glow = exp(-length(vec2<f32>(delta.x * aspect, delta.y)) * 120.0) * 1.35;
	let trail = exp(-perp * 260.0) * smoothstep(tail_len, 0.0, along) * step(0.0, along) * 0.72;
	return (head_glow + trail) * fade;
}

fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / input.size;
	let aspect = input.size.x / max(input.size.y, 1.0);
	let still = input.params[0].x;
	let seed = input.params[0].y;
	let t = select(input.time, 0.85, still > 0.5);

	// 1. Deep midnight indigo zenith -> dusk horizon -> subtle warm violet-peach clouds
	let top_col = vec3<f32>(0.059, 0.075, 0.196);
	let mid_col = vec3<f32>(0.118, 0.145, 0.310);
	let low_col = vec3<f32>(0.212, 0.192, 0.345);
	var col = mix(top_col, mid_col, smoothstep(0.0, 0.58, uv.y));
	col = mix(col, low_col, smoothstep(0.54, 1.0, uv.y));

	// Soft radial aurora luminescence behind the left frosted C squircle
	let emb = vec2<f32>(0.228, 0.505);
	let d_emb = length(vec2<f32>((uv.x - emb.x) * aspect, uv.y - emb.y));
	let aura = exp(-d_emb * d_emb * 5.2);
	col += vec3<f32>(0.16, 0.20, 0.38) * aura * 0.65;

	// Painterly rose-violet horizon cloud banks along bottom third
	let cloud_band = smoothstep(0.56, 0.96, uv.y) * (1.0 - smoothstep(0.95, 1.02, uv.y) * 0.25);
	let n1 = fbm(vec2<f32>(uv.x * 4.2 + t * 0.015 + seed * 3.0, uv.y * 6.5));
	let n2 = fbm(vec2<f32>(uv.x * 8.5 - t * 0.01, uv.y * 11.0 + 2.3));
	let clouds = smoothstep(0.32, 0.82, n1 * 0.72 + n2 * 0.28) * cloud_band;
	let rose_cloud = mix(vec3<f32>(0.42, 0.29, 0.43), vec3<f32>(0.64, 0.46, 0.52), n2);
	col = mix(col, rose_cloud, clouds * 0.58);

	// 2. Concentric orbital hairlines centered on the frosted C emblem
	let px_scale = 1.0 / max(input.size.y, 1.0);
	for (var r_i = 0; r_i < 3; r_i = r_i + 1) {
		let rad = 0.215 + f32(r_i) * 0.068;
		let ring = exp(-abs(d_emb - rad) / (px_scale * 1.15));
		let mask = smoothstep(0.08, 0.16, uv.y) * (1.0 - smoothstep(0.84, 0.92, uv.y));
		col += vec3<f32>(0.78, 0.84, 1.0) * ring * 0.11 * mask;
	}

	// 3. Translucent iridescent glass ribbon sweeping across the right half
	let rc = vec2<f32>(1.04, 0.56);
	let dr = length(vec2<f32>((uv.x - rc.x) * aspect, uv.y - rc.y));
	let arc_outer = smoothstep(0.76, 0.68, dr) * smoothstep(0.30, 0.52, dr);
	let arc_inner = smoothstep(0.60, 0.52, dr) * smoothstep(0.24, 0.40, dr);
	let ribbon_edge1 = exp(-abs(dr - 0.72) / 0.012);
	let ribbon_edge2 = exp(-abs(dr - 0.54) / 0.010);
	let ribbon_edge3 = exp(-abs(dr - 0.38) / 0.014);
	let ribbon_tint = mix(vec3<f32>(0.44, 0.52, 0.88), vec3<f32>(0.76, 0.56, 0.74), uv.y);
	col += ribbon_tint * (arc_outer * 0.11 + arc_inner * 0.08);
	col += vec3<f32>(0.84, 0.88, 1.0) * (ribbon_edge1 * 0.16 + ribbon_edge2 * 0.13 + ribbon_edge3 * 0.09);

	// 4. Twinkling stars
	let star_coords = array<vec2<f32>, 10>(
		vec2<f32>(0.145, 0.245),
		vec2<f32>(0.445, 0.210),
		vec2<f32>(0.855, 0.285),
		vec2<f32>(0.892, 0.635),
		vec2<f32>(0.365, 0.765),
		vec2<f32>(0.618, 0.260),
		vec2<f32>(0.088, 0.640),
		vec2<f32>(0.742, 0.470),
		vec2<f32>(0.528, 0.795),
		vec2<f32>(0.312, 0.190)
	);
	for (var s_i = 0; s_i < 10; s_i = s_i + 1) {
		let sp = star_coords[s_i];
		let ds = length(vec2<f32>((uv.x - sp.x) * aspect, uv.y - sp.y));
		let twinkle = 0.55 + 0.45 * sin(t * (1.7 + f32(s_i) * 0.37) + f32(s_i) * 2.1 + seed * 6.28);
		let core = exp(-ds * 260.0) + exp(-ds * 75.0) * 0.25;
		col += vec3<f32>(0.92, 0.96, 1.0) * core * twinkle * 0.85;
	}

	// 5. Looping shooting-star comets (2.4s rhythm matching cielon-card.gif)
	let c1_p = fract(t / 2.4 + seed);
	let c2_p = fract(t / 2.4 + 0.52 + seed);
	let streak1 = comet(uv, aspect, vec2<f32>(0.68, 0.20), vec2<f32>(0.46, 0.25), clamp(c1_p * 1.45, 0.0, 1.0));
	let streak2 = comet(uv, aspect, vec2<f32>(0.94, 0.48), vec2<f32>(0.73, 0.72), clamp((c2_p - 0.15) * 1.5, 0.0, 1.0));
	col += vec3<f32>(0.92, 0.96, 1.0) * (streak1 + streak2 * 0.85);

	// Subtle cool vignette around border for depth
	let edge = max(abs(uv.x - 0.5) * 2.0, abs(uv.y - 0.5) * 2.0);
	col *= 1.0 - smoothstep(0.84, 1.04, edge) * 0.16;

	return vec4<f32>(col, 1.0);
}
]])

-- Interactive diagonal glass Fresnel sheen on hover / deal sweep
local pass_sheen = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / input.size;
	let at = input.params[0].xy;
	let k = input.params[0].z;
	if (k <= 0.001) { return vec4<f32>(0.0); }
	let d = length((uv - at) * vec2<f32>(1.4, 1.0));
	let spot = exp(-d * d * 5.0) * 0.22;
	let band = exp(-pow((uv.x - at.x) * 1.25 + (uv.y - at.y) * 0.85, 2.0) * 22.0) * 0.24;
	let tint = mix(vec3<f32>(0.80, 0.88, 1.0), vec3<f32>(1.0, 0.86, 0.92), uv.y);
	return vec4<f32>(tint, (spot + band) * k);
}
]])

local function pass_number(n: number): string
	return string.format("MEMBER #%04d", math.max(0, math.floor(n)))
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

local function raw_color(hex: string): any
	return ui.raw(hex, "Cielon Workspace Pass fixed midnight-indigo celestial surface")
end

local PASS_FONT_SERIF = ui.raw("Georgia", "Cielon Workspace Pass editorial italic serif matching cielon-card.gif")
local PASS_INK_BRIGHT = raw_color("#f6f8ff")
local PASS_INK_LIGHT = raw_color("#f4f6ff")
local PASS_INK_VALUE = raw_color("#f2f5ff")
local PASS_INK_HANDLE = raw_color("#e6ecff")
local PASS_INK_PILL = raw_color("#dce4ff")
local PASS_INK_TAGLINE = raw_color("#cbd5f2")
local PASS_INK_MUTED = raw_color("#a7b4db")
local PASS_INK_SUB = raw_color("#9aa7cf")
local PASS_INK_EYEBROW = raw_color("#8c99c2")
local PASS_GLASS_FILL = raw_color("#ffffff14")
local PASS_GLASS_BORDER = raw_color("#ffffff28")
local PASS_CARD_BORDER = raw_color("#ffffff2e")
local PASS_EMBLEM_BORDER = raw_color("#ffffff42")
local PASS_RULE = raw_color("#ffffff1e")

local function pill(label: string): Node
	return ui.row {
		h = 20,
		px = ui.raw(10, "Workspace Pass tag pill horizontal padding"),
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		bg = PASS_GLASS_FILL,
		border = 1,
		border_color = PASS_GLASS_BORDER,
		ui.text {
			label,
			literal = true,
			font = "$font.sans",
			text_size = ui.raw(9.5, "Workspace Pass tag pill font size"),
			line_height = 12,
			weight = "$font.weight.medium",
			color = PASS_INK_PILL,
		},
	}
end

local function meta_col(eyebrow: string, value: Node): Node
	return ui.column {
		gap = ui.raw(2, "Workspace Pass metadata column tight stack"),
		ui.text {
			eyebrow,
			literal = true,
			font = "$font.mono",
			text_size = ui.raw(8, "Workspace Pass metadata eyebrow"),
			line_height = 10,
			letter_spacing = 0.9,
			color = PASS_INK_EYEBROW,
		},
		value,
	}
end

return ui.component(function(props: Props): Node
	local card_el = ui.ref()
	local sheen_el = ui.ref()
	local px = ui.use_state(0.5)
	local py = ui.use_state(0.5)
	local lit = ui.use_state(false)
	local strength = ui.use_state(0)
	local inside_now = false

	local still = props.still == true or motion.reduced()
	local flat = motion.reduced()
	local seed_phase = ((props.number or 1) * 0.137) % 1.0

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

	local name_fn = resolve_str(props.name, "Builder")
	local handle_fn = resolve_str(props.username, function()
		local raw = string.lower(name_fn())
		local clean = string.gsub(raw, "[^%w%-_]", "")
		return if clean ~= "" then clean else "builder"
	end)
	local workspace_fn = resolve_str(props.workspace, "Cielon")
	local agents_fn = resolve_str(props.agents, "Claude · Codex")

	local role_label = props.role
	if not role_label and props.badges and #props.badges > 0 then
		role_label = props.badges[1].label
	end
	role_label = role_label or "Builder"

	local tag_pills: { Node } = {
		pill("Local + Sync"),
		pill("Open Source"),
	}

	local card = ui.overlay {
		id = "cielon-workspace-pass",
		w = W,
		h = H,
		rounded = ui.raw(20, "Cielon Workspace Pass outer corner radius"),
		overflow = "hidden",
		border = 1,
		border_color = PASS_CARD_BORDER,
		ref = card_el,
		perspective = if flat then nil else 950,
		rotate_x = if flat then nil else ui.spring(py, { from = TILT, to = -TILT, stiffness = 220, damping = 28 }),
		rotate_y = if flat then nil else ui.spring(px, { from = -TILT, to = TILT, stiffness = 220, damping = 28 }),
		-- Live celestial WGSL sky, orbital rings, glass ribbon & comets
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
			bg_shader = pass_sky,
			shader_params = {
				{ if still then 1 else 0, seed_phase, 0, 0 },
				{ 0, 0, 0, 0 },
				{ 0, 0, 0, 0 },
				{ 0, 0, 0, 0 },
			},
		},
		-- Pass content structure matching cielon-card.gif
		ui.column {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			-- Top header row
			ui.row {
				w_full = true,
				px = ui.raw(24, "Workspace Pass horizontal inset"),
				pt = ui.raw(14, "Workspace Pass header top padding"),
				pb = ui.raw(10, "Workspace Pass header bottom padding"),
				items = "center",
				justify = "between",
				ui.row {
					gap = ui.raw(8, "header mark and wordmark gap"),
					items = "center",
					ui.svg { src = "assets/icons/zeron-mark.svg", w = 15, h = 15, tint = PASS_INK_LIGHT },
					ui.text {
						"Cielon",
						literal = true,
						font = "$font.sans",
						weight = "$font.weight.semibold",
						text_size = ui.raw(14, "Workspace Pass brand wordmark"),
						line_height = 18,
						color = PASS_INK_LIGHT,
					},
					ui.text {
						"·  cielon.dev",
						literal = true,
						font = "$font.mono",
						text_size = ui.raw(11, "Workspace Pass domain label"),
						line_height = 16,
						color = PASS_INK_SUB,
					},
				},
				ui.row {
					h = 22,
					px = ui.raw(11, "MEMBER pill horizontal padding"),
					items = "center",
					justify = "center",
					rounded = "$radius.full",
					bg = PASS_GLASS_FILL,
					border = 1,
					border_color = PASS_GLASS_BORDER,
					ui.text {
						pass_number(props.number),
						literal = true,
						font = "$font.mono",
						text_size = ui.raw(10, "MEMBER number mono size"),
						line_height = 12,
						weight = "$font.weight.medium",
						letter_spacing = 0.8,
						color = PASS_INK_PILL,
					},
				},
			},
			ui.div { h = 1, mx = ui.raw(24, "top hairline inset"), bg = PASS_RULE, shrink = 0 },
			-- Main split: frosted glass C squircle left | identity & metadata right
			ui.row {
				w_full = true,
				grow = 1,
				min_h = 0,
				px = ui.raw(24, "body horizontal inset"),
				gap = ui.raw(28, "emblem to identity gap"),
				items = "center",
				ui.column {
					w = ui.raw(136, "left emblem stage width"),
					shrink = 0,
					items = "center",
					justify = "center",
					ui.div {
						w = 114,
						h = 114,
						rounded = ui.raw(26, "Cielon glass squircle corner radius"),
						overflow = "hidden",
						border = 1,
						border_color = PASS_EMBLEM_BORDER,
						shadow = "$shadow.lg",
						ui.image {
							src = "assets/art/cielon-app.webp",
							w_full = true,
							h_full = true,
							fit = "cover",
						},
					},
				},
				ui.column {
					grow = 1,
					min_w = 0,
					justify = "center",
					ui.text {
						"WORKSPACE PASS",
						literal = true,
						font = "$font.mono",
						text_size = ui.raw(9.5, "WORKSPACE PASS eyebrow"),
						line_height = 12,
						weight = "$font.weight.medium",
						letter_spacing = 1.4,
						color = PASS_INK_MUTED,
					},
					ui.text {
						name_fn,
						literal = true,
						font = PASS_FONT_SERIF,
						italic = true,
						text_size = ui.raw(32, "Workspace Pass editorial display name"),
						line_height = 38,
						weight = "$font.weight.medium",
						letter_spacing = -0.3,
						color = PASS_INK_BRIGHT,
						truncate = true,
					},
					ui.row {
						mt = ui.raw(2, "name to handle spacing"),
						gap = ui.raw(6, "handle and role gap"),
						items = "center",
						ui.text {
							function(): string
								return `@{handle_fn()}`
							end,
							literal = true,
							font = "$font.sans",
							text_size = ui.raw(12.5, "Workspace Pass handle size"),
							line_height = 16,
							weight = "$font.weight.medium",
							color = PASS_INK_HANDLE,
						},
						ui.text {
							`·  {role_label}`,
							literal = true,
							font = "$font.sans",
							text_size = ui.raw(12.5, "Workspace Pass role size"),
							line_height = 16,
							color = PASS_INK_MUTED,
						},
					},
					ui.div {
						w_full = true,
						h = 1,
						my = ui.raw(11, "mid divider vertical margin"),
						bg = PASS_RULE,
						shrink = 0,
					},
					ui.row {
						w_full = true,
						gap = ui.raw(20, "metadata column gap"),
						items = "start",
						meta_col(
							"WORKSPACE",
							ui.text {
								workspace_fn,
								literal = true,
								font = "$font.sans",
								text_size = ui.raw(11.5, "metadata value size"),
								line_height = 15,
								weight = "$font.weight.medium",
								color = PASS_INK_VALUE,
							}
						),
						meta_col(
							"AGENTS",
							ui.text {
								agents_fn,
								literal = true,
								font = "$font.sans",
								text_size = ui.raw(11.5, "metadata value size"),
								line_height = 15,
								weight = "$font.weight.medium",
								color = PASS_INK_VALUE,
							}
						),
						meta_col(
							"STATUS",
							ui.row {
								gap = ui.raw(5, "status dot and text gap"),
								items = "center",
								ui.div {
									w = 7,
									h = 7,
									rounded = "$radius.full",
									bg = PASS_INK_PILL,
								},
								ui.text {
									"Active",
									literal = true,
									font = "$font.sans",
									text_size = ui.raw(11.5, "metadata value size"),
									line_height = 15,
									weight = "$font.weight.medium",
									color = PASS_INK_VALUE,
								},
							}
						),
					},
					ui.row {
						mt = ui.raw(11, "metadata to tag pills spacing"),
						gap = ui.raw(7, "tag pills horizontal gap"),
						items = "center",
						table.unpack(tag_pills),
					},
				},
			},
			ui.div { h = 1, mx = ui.raw(24, "bottom hairline inset"), bg = PASS_RULE, shrink = 0 },
			-- Footer row
			ui.row {
				w_full = true,
				px = ui.raw(24, "footer horizontal inset"),
				py = ui.raw(10, "footer vertical padding"),
				items = "center",
				justify = "between",
				ui.text {
					function(): string
						return `cielon.dev/@{handle_fn()}`
					end,
					literal = true,
					font = "$font.mono",
					text_size = ui.raw(10.5, "footer URL size"),
					line_height = 14,
					color = PASS_INK_MUTED,
				},
				ui.text {
					"Build together. With any agent.",
					literal = true,
					font = PASS_FONT_SERIF,
					italic = true,
					text_size = ui.raw(11, "footer tagline italic size"),
					line_height = 14,
					color = PASS_INK_TAGLINE,
				},
			},
		},
		-- Interactive glass sheen layer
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
				shader_params = { { 0.5, 0.5, 1, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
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
			rounded = ui.raw(20, "Cielon Workspace Pass shadow wrapper radius"),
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
