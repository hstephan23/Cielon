-- Cielon Horizon: Full-Page Live 3D Fleet Observatory ↔ Full-Height Chat.
-- Each Navigator owns a dedicated full-canvas 3D Fleet Observatory with a
-- counter-rotating 3D Polaris Captain gyroscope and live Bezier telemetry
-- filaments to orbiting worker cards. Clicking Captain or any worker enters a
-- distraction-free full-height chat with a two-part breadcrumb to hop between
-- sibling workers or return to the Observatory in one click.

local ds = require("@ds")
local Menu = require("@ds/menu")
local ContextMenu = require("@ds/context_menu")
local toast = require("@ds/toast")
local control = require("@ds/control")
local field = require("@ds/field")
local motion = require("@ds/motion")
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

M.observatory_open = ui.state("horizon_observatory_open", true)
M.folded = ui.state("horizon_deck_folded", false)
ui.state("horizon_chrome_active", false):set(true)
ui.state("horizon_deck_docked", false):set(false)

local startup_nonce = ui.state("horizon_startup_nonce", 0)
local dispatch_nonce = ui.state("horizon_dispatch_nonce", 0)

local child_asks = ui.shared("chat.asks", {} :: { [string]: string })
local child_ask_details = ui.shared("chat.ask_details", {} :: { [string]: any })

-- Cache full Navigator session snapshots so the breadcrumb & Observatory stay
-- live even while inspecting a worker chat.
local nav_cache: { [string]: { navigator: any?, mission: any?, title: string?, api_usage: any?, access: string? } } = {}
local last_chat_by_nav: { [string]: string } = {}
local worker_to_nav: { [string]: string } = {}
local seen_navs: { [string]: boolean } = {}

-- =============================================================================
-- GPU WGSL Shaders: Full-Page 3D Observatory Canvas + 3D Captain Gyroscope
-- =============================================================================

local OBSERVATORY_WGSL = HorizonArc.POLARIS .. [[
fn rot3(v: vec3<f32>, ax: f32, ay: f32, az: f32) -> vec3<f32> {
	let cx = cos(ax); let sx = sin(ax);
	let y1 = v.y * cx - v.z * sx;
	let z1 = v.y * sx + v.z * cx;
	let cy = cos(ay); let sy = sin(ay);
	let x2 = v.x * cy + z1 * sy;
	let z2 = -v.x * sy + z1 * cy;
	let cz = cos(az); let sz = sin(az);
	let x3 = x2 * cz - y1 * sz;
	let y3 = x2 * sz + y1 * cz;
	return vec3<f32>(x3, y3, z2);
}

fn slot_color(mode: f32, glow: vec3<f32>, is_light: f32) -> vec3<f32> {
	let m = mode - select(0.0, 3.0, mode > 3.5);
	let col_work = mix(glow, vec3<f32>(0.145, 0.388, 0.922), is_light * 0.7);
	let col_done = mix(vec3<f32>(0.204, 0.827, 0.600), vec3<f32>(0.020, 0.588, 0.412), is_light);
	let col_warn = mix(vec3<f32>(0.961, 0.725, 0.259), vec3<f32>(0.851, 0.467, 0.024), is_light);
	if m > 2.5 {
		return col_warn;
	}
	if m > 1.5 {
		return col_done;
	}
	return col_work;
}

fn eval_filament(
	p: vec2<f32>,
	a: vec2<f32>,
	ctrl: vec2<f32>,
	b: vec2<f32>,
	t: f32,
	phase: f32,
	col: vec3<f32>,
	is_light: f32
) -> vec4<f32> {
	var min_d = 1e6;
	var prev = a;
	for (var i = 1; i <= 14; i = i + 1) {
		let u = f32(i) / 14.0;
		let iu = 1.0 - u;
		let cur = iu * iu * a + 2.0 * iu * u * ctrl + u * u * b;
		let pa = p - prev;
		let ba = cur - prev;
		let h = clamp(dot(pa, ba) / max(dot(ba, ba), 0.0001), 0.0, 1.0);
		let d = length(pa - ba * h);
		min_d = min(min_d, d);
		prev = cur;
	}

	let line_col = mix(vec3<f32>(0.88, 0.92, 1.0), vec3<f32>(0.12, 0.17, 0.30), is_light);
	let line_a = (1.0 - smoothstep(0.55, 1.55, min_d)) * mix(0.14, 0.19, is_light);
	var pm = mix(line_col, col, 0.28) * line_a;
	var alpha = line_a;

	// Two luminous telemetry pulse packets streaming from Captain to worker
	for (var k = 0; k < 2; k = k + 1) {
		let u = fract(t * 0.28 + phase + f32(k) * 0.5);
		let iu = 1.0 - u;
		let pt = iu * iu * a + 2.0 * iu * u * ctrl + u * u * b;
		let pd = length(p - pt);
		let core_r = select(2.3, 3.4, k == 0);
		let core = 1.0 - smoothstep(core_r * 0.45, core_r, pd);
		let halo = exp(-pd * pd / (core_r * core_r * 4.5)) * mix(0.45, 0.36, is_light);
		let edge_fade = smoothstep(0.0, 0.10, u) * smoothstep(0.0, 0.08, 1.0 - u);
		let pa = clamp((core * 0.92 + halo) * edge_fade, 0.0, 1.0);
		let p_col = mix(col, vec3<f32>(1.0, 1.0, 1.0), core * select(0.22, 0.08, is_light > 0.5));
		pm = p_col * pa + pm * (1.0 - pa);
		alpha = pa + alpha * (1.0 - pa);
	}
	return vec4<f32>(pm, alpha);
}

fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p;
	let sz = input.size;
	let glow = input.params[0].rgb;
	let is_live = input.params[0].w;
	let ink = input.params[1].rgb;
	let alert = input.params[1].w;
	let slots = input.params[2];
	let startup_t = input.params[3].x;
	let dispatch_t = input.params[3].y;
	let still = input.params[3].z;

	let ink_luma = dot(ink, vec3<f32>(0.2126, 0.7152, 0.0722));
	let is_light = step(ink_luma, 0.5);
	let t = select(input.time, 0.6, still > 0.5);

	let center = vec2<f32>(sz.x * 0.5, sz.y * 0.48);
	let dp = p - center;

	var pm = vec3<f32>(0.0);
	var alpha = 0.0;

	// 1. Subtle perspective orbital ellipses + radial drafting grid
	let grid_col = mix(vec3<f32>(0.44, 0.66, 1.0), vec3<f32>(0.145, 0.388, 0.922), is_light);
	let ell_r = length(vec2<f32>(dp.x / max(sz.x * 0.14, 70.0), dp.y / max(sz.y * 0.13, 44.0)));
	let ring_idx = round(clamp(ell_r, 1.0, 4.0));
	let d_ell = abs(ell_r - ring_idx) * max(sz.y * 0.13, 44.0);
	let ell_mask = (1.0 - smoothstep(0.45, 1.45, d_ell)) * (1.0 - smoothstep(3.6, 4.5, ell_r));
	let ell_a = ell_mask * mix(0.055, 0.068, is_light);
	pm = grid_col * ell_a;
	alpha = ell_a;

	// Subtle perspective vertical meridians fanning from top toward bottom
	let fan_x = dp.x / max(0.55 + (p.y / max(sz.y, 1.0)) * 0.75, 0.3);
	let col_step = max(sz.x / 12.0, 56.0);
	let d_mer = abs(fan_x - round(fan_x / col_step) * col_step);
	let mer_mask = (1.0 - smoothstep(0.4, 1.25, d_mer)) * (1.0 - smoothstep(0.0, sz.x * 0.48, abs(dp.x)));
	let mer_a = mer_mask * mix(0.036, 0.045, is_light);
	pm = grid_col * mer_a + pm * (1.0 - mer_a);
	alpha = mer_a + alpha * (1.0 - mer_a);

	// 2. Soft zenith ambient glow behind Captain
	let aura_r = select(min(sz.x, sz.y) * 0.34, min(sz.x, sz.y) * 0.42, startup_t > 0.001);
	let ad = length(dp) / max(aura_r, 60.0);
	let aura_col = mix(glow, vec3<f32>(0.96, 0.70, 0.24), alert * 0.65);
	let aura_a = exp(-ad * ad * 2.2) * mix(0.16, 0.10, is_light);
	pm = aura_col * aura_a + pm * (1.0 - aura_a);
	alpha = aura_a + alpha * (1.0 - aura_a);

	// 3. Expanding 3D sonar pulse wave when dispatching a command from Observatory
	if dispatch_t > 0.001 && dispatch_t < 0.999 {
		let max_r = min(sz.x, sz.y) * 0.56;
		let wave_r = 38.0 + dispatch_t * max_r;
		let d_wave = abs(length(dp) - wave_r);
		let w_line = 1.0 - smoothstep(0.8, 3.2, d_wave);
		let w_glow = exp(-d_wave * d_wave / 180.0) * 0.35;
		let fade = (1.0 - dispatch_t) * (1.0 - dispatch_t);
		let wa = clamp((w_line * 0.72 + w_glow) * fade * mix(0.85, 0.70, is_light), 0.0, 1.0);
		pm = glow * wa + pm * (1.0 - wa);
		alpha = wa + alpha * (1.0 - wa);
	}

	// 4. Brand-new Navigator 3D Polaris Startup animation (rotating Fibonacci sphere + 3 gimbal rings)
	if startup_t > 0.001 {
		let sp = t * 2.1 + startup_t * 3.0;
		let R = min(sz.x, sz.y) * (0.14 + 0.07 * startup_t);
		let fade_s = smoothstep(0.0, 0.12, startup_t) * (1.0 - smoothstep(0.84, 1.0, startup_t));

		// 3D dotted Polaris Fibonacci sphere core (36 depth-shaded points)
		for (var i = 0; i < 36; i = i + 1) {
			let fi = f32(i);
			let y = 1.0 - (fi / 35.0) * 2.0;
			let r_lat = sqrt(max(0.0, 1.0 - y * y));
			let th = fi * 2.39996323;
			let pt3 = rot3(vec3<f32>(cos(th) * r_lat, y, sin(th) * r_lat), sp * 0.55, sp * 0.95, 0.25);
			let persp = 3.2 / (3.2 - pt3.z);
			let proj = center + pt3.xy * (R * 0.55 * persp);
			let d_pt = length(p - proj);
			let dot_r = (1.35 + max(0.0, pt3.z + 0.5) * 1.15) * persp;
			let dot_m = 1.0 - smoothstep(dot_r * 0.4, dot_r, d_pt);
			let depth_a = (0.20 + max(0.0, (pt3.z + 1.0) * 0.42)) * fade_s;
			let da = dot_m * depth_a;
			let d_col = mix(glow, vec3<f32>(1.0, 0.98, 0.94), select(0.45, 0.0, is_light > 0.5));
			pm = d_col * da + pm * (1.0 - da);
			alpha = da + alpha * (1.0 - da);
		}

		// 3 counter-rotating 3D startup gimbal rings
		for (var ring = 0; ring < 3; ring = ring + 1) {
			let rad = R * select(select(1.22, 0.96, ring == 1), 0.72, ring == 2);
			let ax = select(select(1.05 + sp * 0.42, 0.42 - sp * 0.52, ring == 1), 1.38 + sp * 0.65, ring == 2);
			let ay = select(select(sp * 0.62, 0.8 + sp * 0.48, ring == 1), -sp * 0.38, ring == 2);
			let az = select(select(0.2, 0.45, ring == 1), 0.1, ring == 2);
			var best_d = 1e6;
			var best_z = 0.0;
			for (var s = 0; s < 28; s = s + 1) {
				let a0 = (f32(s) / 28.0) * 6.2831853;
				let a1 = (f32(s + 1) / 28.0) * 6.2831853;
				let q0 = rot3(vec3<f32>(cos(a0), sin(a0), 0.0), ax, ay, az);
				let q1 = rot3(vec3<f32>(cos(a1), sin(a1), 0.0), ax, ay, az);
				let p0 = center + q0.xy * (rad * (3.6 / (3.6 - q0.z)));
				let p1 = center + q1.xy * (rad * (3.6 / (3.6 - q1.z)));
				let pa = p - p0;
				let ba = p1 - p0;
				let h = clamp(dot(pa, ba) / max(dot(ba, ba), 0.0001), 0.0, 1.0);
				let d = length(pa - ba * h);
				if d < best_d {
					best_d = d;
					best_z = mix(q0.z, q1.z, h);
				}
			}
			let rm = 1.0 - smoothstep(0.6, 1.8, best_d);
			let ra = rm * (0.25 + 0.50 * clamp((best_z + 1.0) * 0.5, 0.0, 1.0)) * fade_s;
			let rcol = select(select(ink, glow, ring == 1), vec3<f32>(0.20, 0.83, 0.60), ring == 2);
			pm = rcol * ra + pm * (1.0 - ra);
			alpha = ra + alpha * (1.0 - ra);
		}
	} else {
		// 5. Live curved Bezier filaments + dual traveling telemetry pulses to occupied worker slots
		let left_x = sz.x * 0.27;
		let right_x = sz.x * 0.73;

		if slots.x > 0.5 {
			let y_pos = select(sz.y * 0.34, sz.y * 0.48, slots.x > 3.5);
			let dst_pt = vec2<f32>(left_x, y_pos);
			let ctrl = vec2<f32>((center.x + dst_pt.x) * 0.5, (center.y + dst_pt.y) * 0.5 - select(36.0, 22.0, slots.x > 3.5));
			let f0 = eval_filament(p, center, ctrl, dst_pt, t, 0.0, slot_color(slots.x, glow, is_light), is_light);
			pm = f0.rgb + pm * (1.0 - f0.a);
			alpha = f0.a + alpha * (1.0 - f0.a);
		}
		if slots.y > 0.5 {
			let dst_pt = vec2<f32>(left_x, sz.y * 0.64);
			let ctrl = vec2<f32>((center.x + dst_pt.x) * 0.5, (center.y + dst_pt.y) * 0.5 + 34.0);
			let f1 = eval_filament(p, center, ctrl, dst_pt, t, 0.25, slot_color(slots.y, glow, is_light), is_light);
			pm = f1.rgb + pm * (1.0 - f1.a);
			alpha = f1.a + alpha * (1.0 - f1.a);
		}
		if slots.z > 0.5 {
			let y_pos = select(sz.y * 0.34, sz.y * 0.48, slots.z > 3.5);
			let dst_pt = vec2<f32>(right_x, y_pos);
			let ctrl = vec2<f32>((center.x + dst_pt.x) * 0.5, (center.y + dst_pt.y) * 0.5 - select(36.0, 22.0, slots.z > 3.5));
			let f2 = eval_filament(p, center, ctrl, dst_pt, t, 0.50, slot_color(slots.z, glow, is_light), is_light);
			pm = f2.rgb + pm * (1.0 - f2.a);
			alpha = f2.a + alpha * (1.0 - f2.a);
		}
		if slots.w > 0.5 {
			let dst_pt = vec2<f32>(right_x, sz.y * 0.64);
			let ctrl = vec2<f32>((center.x + dst_pt.x) * 0.5, (center.y + dst_pt.y) * 0.5 + 34.0);
			let f3 = eval_filament(p, center, ctrl, dst_pt, t, 0.75, slot_color(slots.w, glow, is_light), is_light);
			pm = f3.rgb + pm * (1.0 - f3.a);
			alpha = f3.a + alpha * (1.0 - f3.a);
		}
	}

	let out_a = clamp(alpha, 0.0, 1.0);
	let out_rgb = select(vec3<f32>(0.0), clamp(pm / max(out_a, 0.0001), vec3<f32>(0.0), vec3<f32>(1.0)), out_a > 0.0001);
	return vec4<f32>(out_rgb, out_a);
}
]]

local OBSERVATORY_SHADER_LIVE = ui.shader(OBSERVATORY_WGSL, { fps = 60 })
local OBSERVATORY_SHADER_STILL = ui.shader(OBSERVATORY_WGSL)

-- 3D Polaris Gyroscope & orbiting telemetry satellites framing Captain's center beacon
local CAPTAIN_3D_WGSL = HorizonArc.POLARIS .. [[
fn rot3c(v: vec3<f32>, ax: f32, ay: f32, az: f32) -> vec3<f32> {
	let cx = cos(ax); let sx = sin(ax);
	let y1 = v.y * cx - v.z * sx;
	let z1 = v.y * sx + v.z * cx;
	let cy = cos(ay); let sy = sin(ay);
	let x2 = v.x * cy + z1 * sy;
	let z2 = -v.x * sy + z1 * cy;
	let cz = cos(az); let sz = sin(az);
	let x3 = x2 * cz - y1 * sz;
	let y3 = x2 * sz + y1 * cz;
	return vec3<f32>(x3, y3, z2);
}

fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p;
	let sz = input.size;
	let glow = input.params[0].rgb;
	let energy = max(input.params[0].w, 0.35);
	let ink = input.params[1].rgb;
	let alert = input.params[1].w;
	let hov = input.params[2].x;
	let still = input.params[2].y;

	let ink_luma = dot(ink, vec3<f32>(0.2126, 0.7152, 0.0722));
	let is_light = step(ink_luma, 0.5);
	let t = select(input.time, 0.85, still > 0.5) * energy;

	let center = sz * 0.5;
	let r_base = min(sz.x, sz.y) * 0.42;
	let accent = mix(glow, vec3<f32>(0.96, 0.70, 0.24), alert * 0.78);
	let ring_ink = mix(vec3<f32>(0.90, 0.94, 1.0), vec3<f32>(0.12, 0.17, 0.30), is_light);

	var pm = vec3<f32>(0.0);
	var alpha = 0.0;

	// Soft volumetric halo pulsing around Captain's core
	let breath = 0.5 + 0.5 * sin(t * 1.9);
	let d_core = length(p - center) / max(r_base * (1.08 + hov * 0.10), 20.0);
	let core_a = exp(-d_core * d_core * 2.5) * mix(0.24 + breath * 0.06, 0.15 + breath * 0.04, is_light) * (1.0 + hov * 0.35);
	pm = accent * core_a;
	alpha = core_a;

	// Three tilted, counter-rotating 3D orbital gyroscope rings with perspective depth shading
	for (var ring = 0; ring < 3; ring = ring + 1) {
		let rad = r_base * select(select(1.02, 0.84, ring == 1), 0.68, ring == 2) * (1.0 + hov * 0.05);
		let ax = select(select(1.16 + sin(t * 0.38) * 0.14, 0.74 + cos(t * 0.45) * 0.18, ring == 1), 1.32 - sin(t * 0.52) * 0.16, ring == 2);
		let ay = select(select(t * 0.46, -t * 0.62, ring == 1), t * 0.82, ring == 2);
		let az = select(select(0.18, -0.34, ring == 1), 0.52, ring == 2);

		var best_d = 1e6;
		var best_z = 0.0;
		for (var s = 0; s < 28; s = s + 1) {
			let a0 = (f32(s) / 28.0) * 6.2831853;
			let a1 = (f32(s + 1) / 28.0) * 6.2831853;
			let q0 = rot3c(vec3<f32>(cos(a0), sin(a0), 0.0), ax, ay, az);
			let q1 = rot3c(vec3<f32>(cos(a1), sin(a1), 0.0), ax, ay, az);
			let p0 = center + q0.xy * (rad * (3.6 / (3.6 - q0.z)));
			let p1 = center + q1.xy * (rad * (3.6 / (3.6 - q1.z)));
			let pa = p - p0;
			let ba = p1 - p0;
			let h = clamp(dot(pa, ba) / max(dot(ba, ba), 0.0001), 0.0, 1.0);
			let d = length(pa - ba * h);
			if d < best_d {
				best_d = d;
				best_z = mix(q0.z, q1.z, h);
			}
		}

		let depth = clamp((best_z + 1.0) * 0.5, 0.0, 1.0);
		let line_m = 1.0 - smoothstep(0.55, 1.65, best_d);
		let r_col = select(ring_ink, accent, ring == 0 || alert > 0.5);
		let base_op = select(select(0.58, 0.38, ring == 1), 0.28, ring == 2);
		let ra = line_m * (0.28 + 0.72 * depth) * base_op * (1.0 + hov * 0.30);
		pm = r_col * ra + pm * (1.0 - ra);
		alpha = ra + alpha * (1.0 - ra);

		// Orbiting 3D telemetry satellite riding each inclined ring
		let sat_ang = t * select(select(1.15, -1.45, ring == 1), 1.85, ring == 2) + f32(ring) * 2.1;
		let sq = rot3c(vec3<f32>(cos(sat_ang), sin(sat_ang), 0.0), ax, ay, az);
		let sp = center + sq.xy * (rad * (3.6 / (3.6 - sq.z)));
		let sd = length(p - sp);
		let s_depth = clamp((sq.z + 1.0) * 0.5, 0.0, 1.0);
		let s_rad = 1.8 + s_depth * 1.9;
		let s_core = 1.0 - smoothstep(s_rad * 0.4, s_rad, sd);
		let s_halo = exp(-sd * sd / (s_rad * s_rad * 5.0)) * 0.42;
		let sa = clamp((s_core * 0.92 + s_halo) * (0.35 + 0.65 * s_depth), 0.0, 1.0);
		let s_col = mix(accent, vec3<f32>(1.0, 1.0, 1.0), s_core * select(0.45, 0.12, is_light > 0.5));
		pm = s_col * sa + pm * (1.0 - sa);
		alpha = sa + alpha * (1.0 - sa);
	}

	// Polaris eight-point star glint perched at Captain's northern zenith
	let star = polaris(p - vec2<f32>(center.x, center.y - r_base * 0.96), 6.2 + hov * 1.4, is_light, breath);
	pm = star.rgb + pm * (1.0 - star.a);
	alpha = star.a + alpha * (1.0 - star.a);

	let out_a = clamp(alpha, 0.0, 1.0);
	let out_rgb = select(vec3<f32>(0.0), clamp(pm / max(out_a, 0.0001), vec3<f32>(0.0), vec3<f32>(1.0)), out_a > 0.0001);
	return vec4<f32>(out_rgb, out_a);
}
]]

local CAPTAIN_3D_LIVE = ui.shader(CAPTAIN_3D_WGSL, { fps = 60 })
local CAPTAIN_3D_STILL = ui.shader(CAPTAIN_3D_WGSL)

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
	snippet: string,
	mark: string?,
	state: "approval" | "working" | "failed" | "planned" | "done" | "cancelled",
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
	if pid then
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
		local det = (if wid then details[wid] else nil) or (if rid then details[rid] else nil)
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

		if type(tk.diffAdded) == "number" or type(tk.diffRemoved) == "number" then
			local add = if type(tk.diffAdded) == "number" then tk.diffAdded else 0
			local rem = if type(tk.diffRemoved) == "number" then tk.diffRemoved else 0
			if add > 0 or rem > 0 then
				sub = if tk.status == "reviewing" then `+{add} −{rem} · Ready` else `+{add} −{rem}`
			end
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

		local branch = if type(tk.branch) == "string" and tk.branch ~= "" then tk.branch else nil
		local snippet = if type(det) == "table" and type(det.command) == "string" and det.command ~= ""
			then `Awaiting approval: {det.command}`
			elseif type(tk.summary) == "string" and tk.summary ~= ""
			then tk.summary
			elseif type(tk.description) == "string" and tk.description ~= ""
			then tk.description
			elseif can_land
			then "Verified locally and staged to merge into main."
			elseif st == "working"
			then "Running in isolated worktree…"
			elseif st == "failed"
			then "Worker exited with an error — open chat to inspect."
			else "Queued for next dispatch wave."

		table.insert(stations, {
			id = tid,
			title = tk_title,
			role = if type(tk.roleName) == "string" and tk.roleName ~= "" then tk.roleName elseif type(tk.role) == "string" and tk.role ~= "" then tk.role else "Worker",
			branch = branch,
			snippet = snippet,
			mark = harness_to_mark(harness),
			state = st,
			sublabel = sub,
			chat_id = cid,
			priority = prio,
			can_land = can_land,
			can_cancel = not is_terminal,
		})
	end

	for _, ch in children_list do
		if type(ch) == "table" and type(ch.id) == "string" and not seen_chat[ch.id] then
			add_crew(ch.id)
			consider_approval(ch.id, ch.title)
			local ask = asks[ch.id]
			local det = details[ch.id]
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
			local snippet = if type(det) == "table" and type(det.command) == "string" and det.command ~= ""
				then `Awaiting approval: {det.command}`
				elseif st == "working"
				then "Active worker session — click to inspect stream."
				else "Completed worker session."
			table.insert(stations, {
				id = `child-{ch.id}`,
				title = if type(ch.title) == "string" and ch.title ~= "" then ch.title else "Worker",
				role = if ch.child_kind == "subagent" then "Subagent" else "Worker",
				branch = if type(ch.branch) == "string" and ch.branch ~= "" then ch.branch else nil,
				snippet = snippet,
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
		avatar_src = avatar_spec.src,
		glow = avatar_spec.rig.glow,
		cost = format_usd(api_usage),
		stations = ordered,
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

local function open_worker_beside(nav_id: string, worker_id: string)
	M.observatory_open:set(false)
	last_chat_by_nav[nav_id] = worker_id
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

local function close_all_splits_for(nav_id: string, target_id: string)
	for _, mid in table.clone(splits.members:peek()) do
		if mid ~= target_id then
			splits.close(mid)
		end
	end
	route.open_session(target_id)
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
	if target then
		if route.current:peek().session ~= target or #splits.members:peek() >= 2 then
			close_all_splits_for(target, target)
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
	local nid = owner_nav_id or M.active_nav_id:peek()
	if nid then
		last_chat_by_nav[nid] = session_id
		if session_id ~= nid then
			worker_to_nav[session_id] = nid
		end
		seen_navs[nid] = true
	end
	M.observatory_open:set(false)
	if #splits.members:peek() >= 2 then
		close_all_splits_for(nid or session_id, session_id)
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

local function station_slot_mode(vm: StationVM?, centered: boolean): number
	if not vm then
		return 0
	end
	local base = 1
	if vm.state == "approval" then
		base = 3
	elseif vm.can_land or vm.state == "done" then
		base = 2
	else
		base = 1
	end
	return if centered then base + 3 else base
end

-- =============================================================================
-- Titlebar Right-Side Controls (Smart Mission Pairing + Split/Solo)
-- =============================================================================

M.TitleActions = ui.component(function(): Node
	local size = ds.island.metrics().control
	return ui.show(function(): boolean
		-- On the Observatory page itself, the canvas IS Mission Control — hide redundant controls.
		return M.active_nav_id:get() ~= nil
			and route.current:get().name == "session"
			and not M.observatory_open:get()
	end, function(): Node
		return ui.row {
			id = "horizon-title-actions",
			shrink = 0,
			items = "center",
			gap = "$zeron.space.hair",
			-- When viewing a worker chat solo, offer 1-click Split with Captain
			ui.show(function(): boolean
				local nav_id = M.active_nav_id:get()
				local sid = route.chat:get().session
				return nav_id ~= nil and sid ~= nil and sid ~= nav_id and #splits.members:get() < 2
			end, function(): Node
				return ui.button {
					id = "horizon-split-captain",
					h = ui.raw(size, "split with captain toggle"),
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
			-- When in Split view, offer 1-click Solo Captain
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
				tooltip = `Toggle Mission Board ({ui.shortcut_text("cmd+shift+m")})`,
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

local WorkerCard = ui.component(function(props: {
	vm: () -> StationVM?,
	nav_id: () -> string,
	on_open_approval: () -> (),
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
			return ui.div {}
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
				toast.show(`Landed {vm.title}`, "success")
			end, function(err: any)
				busy:set(false)
				toast.show(`Could not land: {err_message(err)}`, "error")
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
				toast.show(`Discarded {vm.title}`, "info")
			end, function(err: any)
				busy:set(false)
				toast.show(`Could not discard: {err_message(err)}`, "error")
			end)
		end

		local card_body = ui.column {
			id = `horizon-station-{tid}`,
			w_full = true,
			max_w = ui.raw(264, "observatory worker card max width"),
			p = "$space.3",
			gap = "$space.2",
			rounded = "$radius.xl",
			bg = "$surface.overlay",
			border = 1,
			border_color = function(): string
				local vm = cur()
				if vm and vm.state == "approval" then
					return "$zeron.tone.warning.edge"
				elseif vm and vm.can_land then
					return "$zeron.status.done"
				end
				return "$border"
			end,
			cursor = function(): string
				local vm = cur()
				return if vm and vm.chat_id then "pointer" else "default"
			end,
			hover = { bg = "$hover", border_color = "$accent" },
			active = { bg = "$pressed" },
			focus = control.ring,
			on_click = function()
				local vm = cur()
				local nid = props.nav_id()
				if vm and vm.chat_id then
					M.open_chat(vm.chat_id, nid)
				end
			end,
			-- Header: harness mark + live status dot + title + branch/role
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.div {
					w = ui.raw(26, "worker harness badge"),
					h = ui.raw(26, "worker harness badge"),
					shrink = 0,
					relative = true,
					rounded = "$radius.md",
					bg = "$surface.raised",
					border = 1,
					border_color = "$border.subtle",
					items = "center",
					justify = "center",
					ui.presence(function(): string
						local vm = cur()
						return if vm and vm.mark then vm.mark else ""
					end, function(mark_name: string): Node
						if mark_name == "" then
							return ds.Icon { name = "bolt", size = 13, color = "$text.secondary" }
						end
						return ds.Mark { name = mark_name :: any, size = 14, bare = true }
					end),
					ui.div {
						absolute = true,
						right = -2,
						bottom = -2,
						w = ui.raw(8, "worker status dot"),
						h = ui.raw(8, "worker status dot"),
						rounded = "$radius.full",
						border = 1.5,
						border_color = "$surface.overlay",
						bg = function(): string
							local vm = cur()
							return if vm then station_text_color(vm.state) else "$text.tertiary"
						end,
					},
				},
				ui.column {
					grow = 1,
					min_w = 0,
					ds.FadeText {
						function(): string
							local vm = cur()
							return if vm then vm.title else ""
						end,
						w_full = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.semibold",
						color = "$text.primary",
					},
					ui.text {
						function(): string
							local vm = cur()
							if not vm then
								return ""
							end
							return if vm.branch then `{vm.branch} · {vm.role}` else vm.role
						end,
						literal = true,
						w_full = true,
						truncate = true,
						font = "$font.mono",
						text_size = ui.raw(10, "worker card sub-meta font size"),
						color = "$text.tertiary",
					},
				},
			},
			-- Snippet (clamped cleanly to 2 lines)
			ui.div {
				w_full = true,
				max_h = ui.raw(34, "two-line snippet clamp"),
				overflow = "hidden",
				ui.text {
					function(): string
						local vm = cur()
						return if vm then vm.snippet else ""
					end,
					literal = true,
					w_full = true,
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			},
			-- Footer: status + 1-click Approve / Land actions
			ui.row {
				w_full = true,
				items = "center",
				justify = "between",
				gap = "$space.2",
				ui.text {
					function(): string
						local vm = cur()
						return if vm then vm.sublabel else ""
					end,
					literal = true,
					truncate = true,
					text_size = ui.raw(11, "worker status text"),
					weight = "$font.weight.medium",
					color = function(): string
						local vm = cur()
						return if vm then station_text_color(vm.state) else "$text.tertiary"
					end,
				},
				ui.row {
					shrink = 0,
					items = "center",
					gap = "$space.1",
					ui.show(function(): boolean
						local vm = cur()
						return vm ~= nil and vm.state == "approval"
					end, function(): Node
						return ui.button {
							id = `horizon-station-approve-{tid}`,
							h = ui.raw(22, "inline approve chip"),
							px = "$space.2",
							rounded = "$radius.full",
							cursor = "pointer",
							bg = "$zeron.status.approval",
							color = "$background",
							hover = { opacity = 0.9 },
							on_click = function()
								props.on_open_approval()
							end,
							ui.text {
								"Approve",
								literal = true,
								text_size = ui.raw(10.5, "approve chip text"),
								weight = "$font.weight.semibold",
							},
						}
					end),
					ui.show(function(): boolean
						local vm = cur()
						return vm ~= nil and vm.can_land
					end, function(): Node
						return ui.button {
							id = `horizon-station-land-{tid}`,
							h = ui.raw(22, "inline land chip"),
							px = "$space.2",
							rounded = "$radius.full",
							cursor = "pointer",
							bg = "$zeron.status.done",
							color = "$background",
							disabled = busy,
							hover = { opacity = 0.9 },
							on_click = do_land,
							ui.text {
								"Land",
								literal = true,
								text_size = ui.raw(10.5, "land chip text"),
								weight = "$font.weight.semibold",
							},
						}
					end),
				},
			},
		}

		return ContextMenu {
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
	end)
end)

M.Observatory = ui.component(function(): Node
	local canvas_ref = ui.ref()
	local cap_shader_ref = ui.ref()
	local composer_input_ref = ui.ref()

	local alert_pop_open = ui.use_state(false)
	local landed_pop_open = ui.use_state(false)
	local overflow_pop_open = ui.use_state(false)
	local cap_hovered = ui.use_state(false)
	local draft = ui.use_state("")
	local busy = ui.use_state(false)

	local startup_t = ui.use_state(0)
	local dispatch_t = ui.use_state(0)
	local last_nav_seen: string? = nil

	-- Track Navigator switches: open Observatory instantly for existing Navigators,
	-- and play the ~1.4s 3D Polaris Startup animation for brand-new Navigators.
	ui.effect(function()
		local nav_id = M.active_nav_id:get()
		local sid = route.chat:get().session
		if not nav_id then
			last_nav_seen = nil
			return
		end
		if nav_id ~= last_nav_seen then
			last_nav_seen = nav_id
			if sid == nav_id then
				close_redundant_mission_panel()
				M.observatory_open:set(true)
				local msgs = chat_store.messages:peek()
				local st = nav_snapshot:peek()
				local is_brand_new = not seen_navs[nav_id]
					and (not msgs or #msgs == 0)
					and (not st or st.total_tasks == 0)
				seen_navs[nav_id] = true
				if is_brand_new and not motion.reduced() then
					startup_nonce:set(startup_nonce:peek() + 1)
				end
			else
				seen_navs[nav_id] = true
				last_chat_by_nav[nav_id] = sid or nav_id
				M.observatory_open:set(false)
			end
		end
	end)

	-- Animate 3D Polaris Startup whenever startup_nonce bumps
	local seen_startup = startup_nonce:peek()
	ui.effect(function()
		local n = startup_nonce:get()
		if n == seen_startup then
			return
		end
		seen_startup = n
		if motion.reduced() then
			startup_t:set(0)
			return
		end
		startup_t:set(0.01)
		anime.utils.remove(startup_t)
		anime.animate(startup_t, {
			value = 1,
			duration = 1400,
			ease = "outCubic",
			onComplete = function()
				startup_t:set(0)
			end,
		} :: any)
	end)

	-- Animate expanding Captain sonar wave whenever user dispatches from Observatory
	local seen_dispatch = dispatch_nonce:peek()
	ui.effect(function()
		local n = dispatch_nonce:get()
		if n == seen_dispatch then
			return
		end
		seen_dispatch = n
		if motion.reduced() then
			return
		end
		dispatch_t:set(0.01)
		anime.utils.remove(dispatch_t)
		anime.animate(dispatch_t, {
			value = 1,
			duration = 820,
			ease = "outCubic",
			onComplete = function()
				dispatch_t:set(0)
			end,
		} :: any)
	end)

	ui.on_cleanup(function()
		anime.utils.remove(startup_t)
		anime.utils.remove(dispatch_t)
	end)

	-- Close approval popover automatically when alerts clear
	ui.effect(function()
		local st = nav_snapshot:get()
		if (not st or not st.has_alert) and alert_pop_open:peek() then
			alert_pop_open:set(false)
		end
	end)

	-- Partition stations into live (up to 4 pinned on radial filaments + overflow) & landed
	local layout_vm = ui.computed(function(): {
		live: { StationVM },
		overflow: { StationVM },
		landed: { StationVM },
		left_top: StationVM?,
		left_bot: StationVM?,
		right_top: StationVM?,
		right_bot: StationVM?,
		left_centered: boolean,
		right_centered: boolean,
	}
		local st = nav_snapshot:get()
		local live: { StationVM } = {}
		local landed: { StationVM } = {}
		if st then
			for _, vm in st.stations do
				if vm.state == "done" or vm.state == "cancelled" then
					table.insert(landed, vm)
				else
					table.insert(live, vm)
				end
			end
		end
		local overflow: { StationVM } = {}
		for i = 5, #live do
			table.insert(overflow, live[i])
		end
		local n = math.min(#live, 4)
		local lt: StationVM? = nil
		local lb: StationVM? = nil
		local rt: StationVM? = nil
		local rb: StationVM? = nil
		local lc = false
		local rc = false
		if n == 1 then
			rt, rc = live[1], true
		elseif n == 2 then
			lt, lc = live[1], true
			rt, rc = live[2], true
		elseif n == 3 then
			lt, lc = live[1], true
			rt, rb = live[2], live[3]
		elseif n >= 4 then
			lt, lb = live[1], live[2]
			rt, rb = live[3], live[4]
		end
		return {
			live = live,
			overflow = overflow,
			landed = landed,
			left_top = lt,
			left_bot = lb,
			right_top = rt,
			right_bot = rb,
			left_centered = lc,
			right_centered = rc,
		}
	end)

	-- Keep GPU Observatory backdrop uniforms synced
	ui.effect(function()
		local st = nav_snapshot:get()
		local vm = layout_vm:get()
		local st_t = startup_t:get()
		local dp_t = dispatch_t:get()
		local node = canvas_ref:peek()
		if not node or not st then
			return
		end
		local g = st.glow or { 0.43, 0.66, 1.0 }
		anime.utils.set(node, {
			shaderParam0 = g[1],
			shaderParam1 = g[2],
			shaderParam2 = g[3],
			shaderParam3 = if st.active_count > 0 then 1 else 0,
			shaderParam7 = if st.has_alert then 1 else 0,
			shaderParam8 = station_slot_mode(vm.left_top, vm.left_centered),
			shaderParam9 = station_slot_mode(vm.left_bot, false),
			shaderParam10 = station_slot_mode(vm.right_top, vm.right_centered),
			shaderParam11 = station_slot_mode(vm.right_bot, false),
			shaderParam12 = st_t,
			shaderParam13 = dp_t,
			shaderParam14 = if motion.reduced() then 1 else 0,
		})
	end)

	-- Keep Captain 3D Polaris Gyroscope shader uniforms synced
	ui.effect(function()
		local st = nav_snapshot:get()
		local hov = cap_hovered:get()
		local dp_t = dispatch_t:get()
		local node = cap_shader_ref:peek()
		if not node or not st then
			return
		end
		local g = st.glow or { 0.43, 0.66, 1.0 }
		local energy = if dp_t > 0.01 then 1.8 elseif st.active_count > 0 then 1.05 else 0.45
		anime.utils.set(node, {
			shaderParam0 = g[1],
			shaderParam1 = g[2],
			shaderParam2 = g[3],
			shaderParam3 = energy,
			shaderParam7 = if st.has_alert then 1 else 0,
			shaderParam8 = if hov then 1 else 0,
			shaderParam9 = if motion.reduced() then 1 else 0,
		})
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
				toast.show("Mission resumed", "success")
			end, function(err: any)
				busy:set(false)
				toast.show(`Could not resume: {err_message(err)}`, "error")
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
			toast.show(`Approved {first.title}`, "success")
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
				toast.show("Mission stopped", "info")
			end, function(err: any)
				busy:set(false)
				toast.show(`Could not stop: {err_message(err)}`, "error")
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
			toast.show(`Denied {first.title}`, "info")
		else
			alert_pop_open:set(false)
			M.open_chat(first.child_id, st.nav_id)
		end
	end

	local function submit_observatory_prompt()
		local st = nav_snapshot:peek()
		if not st then
			return
		end
		local text = string.match(draft:peek() or "", "^%s*(.-)%s*$") or ""
		if text == "" then
			M.open_chat(st.nav_id, st.nav_id)
			return
		end
		draft:set("")
		dispatch_nonce:set(dispatch_nonce:peek() + 1)
		chat_store.send({
			session = st.nav_id,
			text = text,
		}):after(function()
			toast.show("Sent to Navigator", "success")
		end, function(err: any)
			toast.show(`Could not send: {err_message(err)}`, "error")
		end)
	end

	local function nav_id_getter(): string
		local st = nav_snapshot:get()
		return if st then st.nav_id else ""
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
				ds.FadeText {
					vm.title,
					w_full = true,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ui.text {
					`{vm.role} · {vm.sublabel}`,
					literal = true,
					text_size = ui.raw(10.5, "popover station sublabel"),
					color = station_text_color(vm.state),
				},
			},
		}
	end

	-- Approval command peek popover anchor
	local approval_anchor = ui.button {
		id = "horizon-alert-bar",
		h = ui.raw(28, "observatory approval badge"),
		px = "$space.2",
		gap = "$space.1",
		items = "center",
		rounded = "$radius.full",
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
		h = ui.raw(28, "observatory landed summary pill"),
		px = "$space.2",
		gap = ui.raw(4, "landed pill gap"),
		items = "center",
		rounded = "$radius.full",
		cursor = "pointer",
		bg = "$surface.overlay",
		border = 1,
		border_color = "$border",
		hover = { bg = "$hover" },
		on_click = function()
			landed_pop_open:set(not landed_pop_open:peek())
		end,
		ui.text {
			function(): string
				local n = #layout_vm:get().landed
				return `{n} landed ›`
			end,
			literal = true,
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
			color = "$zeron.status.done",
			tabular = true,
		},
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
			ref = canvas_ref,
			w_full = true,
			grow = 1,
			min_w = 0,
			min_h = 0,
			relative = true,
			overflow = "hidden",
			rounded = "$zeron.inset.radius",
			bg = "$zeron.inset.bg",
			border = 1,
			border_color = "$border.subtle",
			bg_shader = if motion.reduced() then OBSERVATORY_SHADER_STILL else OBSERVATORY_SHADER_LIVE,
			shader_params = {
				{ 0.43, 0.66, 1.0, 0 },
				"$text.primary",
				{ 0, 0, 0, 0 },
				{ 0, 0, if motion.reduced() then 1 else 0, 0 },
			},
			on_mount = function(el: Element)
				local st = nav_snapshot:peek()
				local vm = layout_vm:peek()
				if st then
					local g = st.glow or { 0.43, 0.66, 1.0 }
					anime.utils.set(el, {
						shaderParam0 = g[1],
						shaderParam1 = g[2],
						shaderParam2 = g[3],
						shaderParam3 = if st.active_count > 0 then 1 else 0,
						shaderParam7 = if st.has_alert then 1 else 0,
						shaderParam8 = station_slot_mode(vm.left_top, vm.left_centered),
						shaderParam9 = station_slot_mode(vm.left_bot, false),
						shaderParam10 = station_slot_mode(vm.right_top, vm.right_centered),
						shaderParam11 = station_slot_mode(vm.right_bot, false),
						shaderParam12 = startup_t:peek(),
						shaderParam13 = dispatch_t:peek(),
						shaderParam14 = if motion.reduced() then 1 else 0,
					})
				end
			end,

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
					opacity = function(): number
						return if startup_t:get() > 0.01 then 0 else 1
					end,
					-- Mission goal chip
					ui.row {
						id = "horizon-obs-mission-pill",
						max_w = ui.raw(560, "mission brief pill max width"),
						h = ui.raw(30, "mission brief pill height"),
						px = "$space.3",
						gap = "$space.2",
						items = "center",
						rounded = "$radius.full",
						bg = "$surface.overlay",
						border = 1,
						border_color = "$border.subtle",
						ui.div {
							w = 6,
							h = 6,
							shrink = 0,
							rounded = "$radius.full",
							bg = function(): string
								local st = nav_snapshot:get()
								if st and st.has_alert then
									return "$zeron.status.approval"
								elseif st and st.active_count > 0 then
									return "$zeron.status.working"
								end
								return "$accent"
							end,
						},
						ui.text {
							function(): string
								local st = nav_snapshot:get()
								if not st then
									return ""
								end
								return if st.wave then `Wave {st.wave}` else st.preset_label
							end,
							literal = true,
							shrink = 0,
							text_size = "$font.size.xs",
							weight = "$font.weight.semibold",
							color = "$text.primary",
						},
						ds.FadeText {
							function(): string
								local st = nav_snapshot:get()
								if not st then
									return ""
								end
								if st.goal ~= "" then
									return st.goal
								end
								return st.access_label
							end,
							grow = 1,
							min_w = 0,
							text_size = "$font.size.xs",
							color = "$text.secondary",
						},
					},
					-- Right status pills (Approvals popover, Landed popover, Cost, Replay 3D)
					ui.row {
						shrink = 0,
						items = "center",
						gap = "$space.2",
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
								w = ui.raw(264, "landed tasks popover width"),
								p = "$space.2",
								build = function(): Node
									local list = layout_vm:peek().landed
									local children: { Node } = {}
									for _, vm in list do
										table.insert(children, compact_station_row(vm))
									end
									return ui.column {
										w_full = true,
										gap = "$space.1",
										ui.text {
											"Completed in this wave",
											literal = true,
											px = "$space.2",
											pb = "$space.1",
											text_size = "$font.size.xs",
											weight = "$font.weight.semibold",
											color = "$text.tertiary",
										},
										ui.column(children),
									}
								end,
							})
						end),
						ui.show(function(): boolean
							local st = nav_snapshot:get()
							return st ~= nil and st.cost ~= nil
						end, function(): Node
							return ui.div {
								h = ui.raw(28, "observatory cost pill"),
								px = "$space.2",
								items = "center",
								justify = "center",
								rounded = "$radius.full",
								bg = "$surface.overlay",
								border = 1,
								border_color = "$border.subtle",
								ui.text {
									function(): string
										local st = nav_snapshot:get()
										return if st and st.cost then st.cost else ""
									end,
									literal = true,
									text_size = "$font.size.xs",
									color = "$text.tertiary",
									tabular = true,
								},
							}
						end),
					},
				},

				-- 2. Center 3D Spatial Fleet Field (Left Workers | 3D Captain Beacon | Right Workers)
				ui.row {
					w_full = true,
					grow = 1,
					min_h = 0,
					px = "$space.6",
					gap = "$space.4",
					items = "center",
					justify = "center",
					opacity = function(): number
						return if startup_t:get() > 0.01 then 0 else 1
					end,

					-- Left Filament Column (up to 2 worker cards, overlap-free!)
					ui.column {
						grow = 1,
						min_w = 0,
						h_full = true,
						items = "center",
						justify = "center",
						gap = "$space.6",
						WorkerCard {
							vm = function(): StationVM?
								return layout_vm:get().left_top
							end,
							nav_id = nav_id_getter,
							on_open_approval = function()
								alert_pop_open:set(true)
							end,
						},
						WorkerCard {
							vm = function(): StationVM?
								return layout_vm:get().left_bot
							end,
							nav_id = nav_id_getter,
							on_open_approval = function()
								alert_pop_open:set(true)
							end,
						},
					},

					-- Center 3D Polaris Captain Beacon (clickable to enter Captain full-height chat)
					ui.column {
						w = ui.raw(220, "center 3D captain gyroscope column"),
						shrink = 0,
						items = "center",
						justify = "center",
						gap = "$space.2",
						ui.button {
							id = "horizon-obs-captain",
							w = ui.raw(188, "3D captain gyroscope diameter"),
							h = ui.raw(188, "3D captain gyroscope diameter"),
							relative = true,
							items = "center",
							justify = "center",
							rounded = "$radius.full",
							cursor = "pointer",
							bg = "#00000000",
							focus = control.ring,
							label = "Open Navigator chat",
							tooltip = "Click to open Navigator's full-height chat",
							tooltip_placement = { side = "bottom", align = "center", offset = 6 },
							on_hover = function(inside: boolean)
								cap_hovered:set(inside)
							end,
							on_click = function()
								local st = nav_snapshot:peek()
								if st then
									M.open_chat(st.nav_id, st.nav_id)
								end
							end,
							-- GPU 60fps 3D Polaris Gyroscope & orbiting satellites around Captain
							ui.div {
								ref = cap_shader_ref,
								absolute = true,
								left = 0,
								right = 0,
								top = 0,
								bottom = 0,
								pointer_events = "none",
								bg_shader = if motion.reduced() then CAPTAIN_3D_STILL else CAPTAIN_3D_LIVE,
								shader_params = {
									{ 0.43, 0.66, 1.0, 0.6 },
									"$text.primary",
									{ 0, if motion.reduced() then 1 else 0, 0, 0 },
								},
								on_mount = function(el: Element)
									local st = nav_snapshot:peek()
									if st then
										local g = st.glow or { 0.43, 0.66, 1.0 }
										anime.utils.set(el, {
											shaderParam0 = g[1],
											shaderParam1 = g[2],
											shaderParam2 = g[3],
											shaderParam3 = if st.active_count > 0 then 1.05 else 0.45,
											shaderParam7 = if st.has_alert then 1 else 0,
											shaderParam8 = 0,
											shaderParam9 = if motion.reduced() then 1 else 0,
										})
									end
								end,
							},
							-- Captain Circular Portrait Ring
							ui.div {
								w = ui.raw(74, "captain central portrait ring"),
								h = ui.raw(74, "captain central portrait ring"),
								p = ui.raw(3, "captain portrait bezel"),
								rounded = "$radius.full",
								bg = "$zeron.inset.bg",
								border = 1.5,
								border_color = function(): string
									local st = nav_snapshot:get()
									return if st and st.has_alert then "$zeron.status.approval" else "$accent"
								end,
								items = "center",
								justify = "center",
								ui.presence(function(): string
									local st = nav_snapshot:get()
									return if st then st.avatar_src else ""
								end, function(src: string): Node
									if src == "" then
										return ds.Icon { name = "star", size = 24, color = "$accent" }
									end
									return ui.image {
										src = src,
										w = ui.raw(64, "captain portrait image"),
										h = ui.raw(64, "captain portrait image"),
										fit = "cover",
										rounded = "$radius.full",
									}
								end),
							},
						},
						-- Captain Caption Pill
						ui.button {
							id = "horizon-obs-captain-label",
							px = "$space.3",
							py = "$space.1",
							rounded = "$radius.lg",
							bg = "$surface.overlay",
							border = 1,
							border_color = "$border.subtle",
							cursor = "pointer",
							hover = { bg = "$hover", border_color = "$accent" },
							on_click = function()
								local st = nav_snapshot:peek()
								if st then
									M.open_chat(st.nav_id, st.nav_id)
								end
							end,
							ui.column {
								items = "center",
								gap = ui.raw(1, "captain title to subtitle gap"),
								ui.text {
									function(): string
										local st = nav_snapshot:get()
										return if st then `Navigator · {st.preset_label}` else "Navigator"
									end,
									literal = true,
									text_size = "$font.size.xs",
									weight = "$font.weight.semibold",
									color = "$text.primary",
								},
								ui.text {
									function(): string
										local st = nav_snapshot:get()
										if st and st.active_count > 0 then
											return `Open chat · {st.active_count} active →`
										end
										return "Open Navigator chat →"
									end,
									literal = true,
									text_size = ui.raw(10.5, "captain open hint"),
									color = "$accent",
								},
							},
						},
						-- Planning state subtle prompt when 0 live workers
						ui.show(function(): boolean
							return #layout_vm:get().live == 0
						end, function(): Node
							return ui.text {
								"No active workers yet · dispatch below to launch a wave",
								literal = true,
								wrap = true,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							}
						end),
						-- Overflow cluster pill when >4 live workers exist
						ui.show(function(): boolean
							return #layout_vm:get().overflow > 0
						end, function(): Node
							return ui.popover(Menu.panel {
								id = "horizon-overflow-popover",
								open = overflow_pop_open,
								anchor = overflow_anchor,
								placement = { side = "bottom", align = "center", offset = 6 },
								w = ui.raw(264, "overflow workers popover width"),
								p = "$space.2",
								build = function(): Node
									local list = layout_vm:peek().overflow
									local children: { Node } = {}
									for _, vm in list do
										table.insert(children, compact_station_row(vm))
									end
									return ui.column {
										w_full = true,
										gap = "$space.1",
										ui.text {
											"More orbiting workers",
											literal = true,
											px = "$space.2",
											pb = "$space.1",
											text_size = "$font.size.xs",
											weight = "$font.weight.semibold",
											color = "$text.tertiary",
										},
										ui.column(children),
									}
								end,
							})
						end),
					},

					-- Right Filament Column (up to 2 worker cards, overlap-free!)
					ui.column {
						grow = 1,
						min_w = 0,
						h_full = true,
						items = "center",
						justify = "center",
						gap = "$space.6",
						WorkerCard {
							vm = function(): StationVM?
								return layout_vm:get().right_top
							end,
							nav_id = nav_id_getter,
							on_open_approval = function()
								alert_pop_open:set(true)
							end,
						},
						WorkerCard {
							vm = function(): StationVM?
								return layout_vm:get().right_bot
							end,
							nav_id = nav_id_getter,
							on_open_approval = function()
								alert_pop_open:set(true)
							end,
						},
					},
				},

				-- 3. Floating Bottom Composer: Steer Captain in-place without leaving Observatory
				ui.row {
					w_full = true,
					px = "$space.6",
					pb = "$space.4",
					justify = "center",
					opacity = function(): number
						return if startup_t:get() > 0.01 then 0 else 1
					end,
					ui.row {
						id = "horizon-obs-composer",
						w_full = true,
						max_w = ui.raw(620, "observatory floating composer max width"),
						h = ui.raw(44, "observatory floating composer height"),
						pl = "$space.3",
						pr = "$space.2",
						gap = "$space.2",
						items = "center",
						rounded = "$radius.xl",
						bg = "$surface.overlay",
						border = 1,
						border_color = "$border",
						ds.Icon { name = "star", size = 13, color = "$accent" },
						ui.input(field.input({
							id = "horizon-obs-input",
							ref = composer_input_ref,
							value = draft,
							grow = 1,
							min_w = 0,
							label = "Steer Navigator from Observatory",
							placeholder = function(): string
								local st = nav_snapshot:get()
								if st and st.active_count > 0 then
									return "Steer Navigator in place or dispatch a new worker…"
								end
								return "Describe the mission to spin up Wave 1…"
							end,
							on_commit = function()
								submit_observatory_prompt()
							end,
						})),
						ui.button {
							id = "horizon-obs-send",
							w = ui.raw(28, "observatory send button"),
							h = ui.raw(28, "observatory send button"),
							shrink = 0,
							items = "center",
							justify = "center",
							rounded = "$radius.full",
							cursor = "pointer",
							bg = "$text.primary",
							color = "$background",
							hover = { opacity = 0.88 },
							label = "Send to Navigator",
							on_click = submit_observatory_prompt,
							ds.Icon { name = "arrow-up", size = 14, color = "$background" },
						},
					},
				},
			},

			-- Brand-new Navigator 3D Polaris Startup caption
			ui.show(function(): boolean
				return startup_t:get() > 0.01
			end, function(): Node
				return ui.column {
					absolute = true,
					left = 0,
					right = 0,
					bottom = ui.raw(42, "startup hud offset"),
					items = "center",
					gap = "$space.2",
					pointer_events = "none",
					ui.text {
						function(): string
							local t = startup_t:get()
							if t < 0.4 then
								return "Initializing Polaris core…"
							elseif t < 0.8 then
								return "Calibrating Navigator fleet…"
							end
							return "Opening Live Fleet Observatory…"
						end,
						literal = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
				}
			end),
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
-- 2) Navigator Chat   -> [← Observatory · live status] / [Captain or Worker ▾]
-- 3) Regular Chat     -> project / Title · branch
-- =============================================================================

M.BridgePill = ui.component(function(): Node
	local switcher_open = ui.use_state(false)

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
			return "Navigator"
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
			max_w = ui.raw(200, "current worker/captain title"),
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
				return ui.button {
					id = "horizon-breadcrumb",
					h = ui.raw(24, "editorial observatory breadcrumb"),
					px = "$space.2",
					gap = ui.raw(5, "breadcrumb segment gap"),
					max_w = "100%",
					items = "center",
					rounded = "$radius.md",
					cursor = "pointer",
					pointer_events = "auto",
					bg = "#00000000",
					hover = { bg = "$hover" },
					active = { bg = "$pressed" },
					focus = control.ring,
					label = "Navigator Observatory breadcrumb",
					tooltip = "Quick switch (⌘K)",
					tooltip_placement = { side = "bottom", align = "start", offset = 6 },
					on_click = function()
						view.palette:set(true)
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
				}
			end
			if which == "nav_chat" then
				-- Two-part breadcrumb: [← Observatory · live status] / [Captain or Worker ▾]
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
						tooltip = `Return to 3D Fleet Observatory ({ui.shortcut_text("cmd+shift+d")})`,
						tooltip_placement = { side = "bottom", align = "start", offset = 6 },
						on_click = function()
							M.open_observatory(nil, false)
						end,
						ds.Icon { name = "arrow-left", size = 11, color = "$text.tertiary" },
						ui.presence(function(): string
							local st = nav_snapshot:get()
							return if st then st.avatar_src else ""
						end, function(src: string): Node
							if src == "" then
								return ds.Icon { name = "star", size = 12, color = "$accent" }
							end
							return ui.image {
								src = src,
								w = 16,
								h = 16,
								fit = "cover",
								rounded = "$radius.full",
								shrink = 0,
							}
						end),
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
									icon = "star",
									label = `Navigator · {st.title}`,
									checked = cur_sid == st.nav_id,
									on_click = function()
										switcher_open:set(false)
										M.open_chat(st.nav_id, st.nav_id)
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
			-- Regular solo chat: matching left-aligned Editorial Breadcrumb
			return ui.button {
				id = "horizon-regular-pill",
				h = ui.raw(24, "quiet editorial regular-chat breadcrumb"),
				px = "$space.2",
				gap = ui.raw(5, "breadcrumb segment gap"),
				max_w = "100%",
				items = "center",
				rounded = "$radius.md",
				cursor = "pointer",
				pointer_events = "auto",
				bg = "#00000000",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = control.ring,
				label = "Jump to chat",
				tooltip = "Quick switch (⌘K)",
				tooltip_placement = { side = "bottom", align = "start", offset = 6 },
				on_click = function()
					view.palette:set(true)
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
			}
		end),
	}
end)

return M
