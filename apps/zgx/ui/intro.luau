-- Cielon first-launch opening splash
-- Weightless desktop emblem + Glimm iridescent sweep that decodes directly into
-- the 680x500 onboarding Sign-In window with zero coordinate mismatch or flash.

require("@ds").setup()
local ds = require("@ds")
local decode = ds.decode
local motion = require("@ds/motion")
local onboarding = require("@screens/onboarding")
local onboarding_state = require("@screens/onboarding/state")
local signin = require("@screens/onboarding/signin")
require("@screens/onboarding/actions").appearance(onboarding_state.appearance:peek())

-- =====================================================================
-- TIMING & GEOMETRY CONSTANTS
-- =====================================================================

local AURA_SIZE = 480
local EMBLEM_SIZE = 116
local EMBLEM_RADIUS = 28
local SHADOW_PAD = 84

local EASE_OUT_EXPO = "cubicBezier(.16,1,.3,1)"
local EASE_SWEEP = "cubicBezier(.37,0,.22,1)"

local AUTO_HANDOFF_MS = 1020
local REDUCED_HANDOFF_MS = 400
local DECODE_MS = 640
local SKIP_DECODE_MS = 380

-- =====================================================================
-- GPU WGSL SHADERS
-- =====================================================================

-- Weightless radial twilight aura + chromatic expanding light ring over the desktop.
-- Strictly fades to 0 alpha well before the 480x480 perimeter (no hard edges).
-- params[0] = { bloom (0..1), ring_progress (0..1), 0, 0 }
local AURA_SHADER = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
  let bloom = clamp(input.params[0].x, 0.0, 1.0);
  let ring_p = clamp(input.params[0].y, 0.0, 1.0);
  let ring_a = select(
    0.0,
    smoothstep(0.0, 0.16, ring_p) * pow(1.0 - smoothstep(0.16, 1.0, ring_p), 1.65) * 0.40,
    ring_p > 0.001 && ring_p < 0.999
  );
  if (bloom <= 0.002 && ring_a <= 0.002) {
    return vec4<f32>(0.0);
  }

  let uv = input.p / max(input.size, vec2<f32>(1.0));
  let r_box = length(uv - vec2<f32>(0.5, 0.5));
  let edge_fade = smoothstep(0.49, 0.28, r_box);
  if (edge_fade <= 0.001) {
    return vec4<f32>(0.0);
  }

  var out_pre = vec3<f32>(0.0);
  var out_a = 0.0;

  if (bloom > 0.002) {
    // Whisper-soft twilight cushion tightly hugging emblem + wordmark for legibility on light desktops
    let d_cush = vec2<f32>((uv.x - 0.5) * 1.24, (uv.y - 0.505) * 1.20);
    let cush_a = exp(-dot(d_cush, d_cush) * 29.0) * 0.34 * bloom * edge_fade;
    let cush_rgb = vec3<f32>(0.055, 0.068, 0.165);
    out_pre += cush_rgb * cush_a;
    out_a = cush_a;

    // Airy celestial sky-blue, Ando Glimm mint, and warm dawn-rose aura around the glass C
    let d_sky = uv - vec2<f32>(0.47, 0.42);
    let d_mint = uv - vec2<f32>(0.55, 0.465);
    let d_dawn = uv - vec2<f32>(0.50, 0.525);
    let g_sky = exp(-dot(d_sky, d_sky) * 32.0) * 0.34 * bloom * edge_fade;
    let g_mint = exp(-dot(d_mint, d_mint) * 42.0) * 0.18 * bloom * edge_fade;
    let g_dawn = exp(-dot(d_dawn, d_dawn) * 38.0) * 0.17 * bloom * edge_fade;

    let glow_rgb =
      vec3<f32>(0.34, 0.67, 0.98) * g_sky
      + vec3<f32>(0.46, 0.86, 0.56) * g_mint
      + vec3<f32>(0.95, 0.70, 0.80) * g_dawn;
    let glow_a = clamp(g_sky * 0.66 + g_mint * 0.56 + g_dawn * 0.54, 0.0, 0.52);
    out_pre += glow_rgb;
    out_a = clamp(out_a + glow_a * (1.0 - out_a * 0.5), 0.0, 0.82);
  }

  if (ring_a > 0.002) {
    // Delicate optical-glass prismatic ripple expanding outward from the emblem
    let emb = vec2<f32>(0.5, 0.452);
    let r_emb = length(uv - emb);
    let ring_r = mix(0.125, 0.43, ring_p);
    let dr_c = r_emb - (ring_r + 0.003);
    let dr_w = r_emb - ring_r;
    let dr_r = r_emb - (ring_r - 0.003);

    let w_c = exp(-dr_c * dr_c * 72000.0);
    let w_w = exp(-dr_w * dr_w * 110000.0);
    let w_r = exp(-dr_r * dr_r * 72000.0);
    let halo = exp(-dr_w * dr_w * 4800.0) * 0.16;
    let env = ring_a * edge_fade;

    let ring_rgb = (
      vec3<f32>(0.42, 0.76, 1.0) * w_c
      + vec3<f32>(0.97, 0.99, 1.0) * w_w * 0.92
      + vec3<f32>(0.90, 0.70, 0.96) * w_r * 0.68
      + vec3<f32>(0.52, 0.80, 0.96) * halo
    ) * env;
    let r_alpha = clamp((max(max(w_c, w_w), w_r) * 0.82 + halo) * env, 0.0, 0.62);
    out_pre += ring_rgb;
    out_a = clamp(out_a + r_alpha * (1.0 - out_a * 0.35), 0.0, 0.86);
  }

  if (out_a <= 0.002) {
    return vec4<f32>(0.0);
  }
  return vec4<f32>(clamp(out_pre / max(out_a, 0.001), vec3<f32>(0.0), vec3<f32>(1.0)), out_a);
}
]])

-- Iridescent Ando Glimm diagonal light sweep + beveled specular rim over the glass C emblem.
-- Matches onboarding's #51a6f5 -> #75db84 iridescent cosine palette.
-- Envelope is driven directly by progress (0..1) so it starts/ends strictly invisible.
-- params[0] = { progress (0..1), 0, 0, radius_px }
local EMBLEM_GLIMM_SHADER = ui.shader([[
fn glimm_pal(t: f32) -> vec3<f32> {
  let a = vec3<f32>(0.388, 0.755, 0.739);
  let b = vec3<f32>(-0.071, -0.104, 0.222);
  return a + b * cos(6.2831853 * t);
}

fn sd_rbox(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
  let q = abs(p) - b + vec2<f32>(r);
  return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn fill(input: FillInput) -> vec4<f32> {
  let u_progress = clamp(input.params[0].x, 0.0, 1.0);
  let radius = max(input.params[0].w, 1.0);
  if (u_progress <= 0.001 || u_progress >= 0.999) {
    return vec4<f32>(0.0);
  }

  let env = smoothstep(0.0, 0.20, u_progress) * (1.0 - smoothstep(0.62, 1.0, u_progress));
  let u_alpha = env * 0.94;
  let rim_a = smoothstep(0.0, 0.18, u_progress) * (1.0 - smoothstep(0.75, 1.0, u_progress) * 0.75);

  let uv = input.p / max(input.size, vec2<f32>(1.0));
  let diag = uv.x * 0.78 + uv.y * 0.62 - 0.12;
  let cross_v = uv.y * 0.78 - uv.x * 0.62;
  let pos = -0.28 + u_progress * 1.56;
  let tw = input.time;

  let wave =
    sin(cross_v * 6.5 + tw * 1.6) * 0.018
    + sin(cross_v * 14.0 - tw * 1.1 + 1.2) * 0.010;
  let d = (diag - pos) - wave;

  let band = exp(-d * d * 24.0);
  let dh = -2.0 * d * 24.0 * band;
  let n = normalize(vec3<f32>(-dh * 0.16, -dh * 0.08, 1.0));

  let trail = pow(clamp(0.42 - d * 1.35, 0.0, 1.0), 2.6) * 0.26;
  let intensity = max(band * 0.92, trail);
  let t_col = n.x * 0.45 + diag * 1.35 + cross_v * 0.35 + 0.14 + tw * 0.05;
  let col = glimm_pal(t_col);

  let view_v = vec3<f32>(0.0, 0.0, 1.0);
  let light_v = normalize(vec3<f32>(0.38, 0.52, 0.9));
  let half_v = normalize(light_v + view_v);
  let spec = pow(clamp(dot(n, half_v), 0.0, 1.0), 72.0);
  let fresnel = pow(1.0 - clamp(dot(n, view_v), 0.0, 1.0), 3.0);

  let body_a = intensity * u_alpha * 0.46;
  let hi_mask = band * u_alpha * 0.58;
  let hi_emit = (col * fresnel * 0.5 + vec3<f32>(spec) * 0.95) * hi_mask;
  let hi_a = (fresnel * 0.32 + spec * 0.72) * hi_mask;

  // Beveled inner glass edge catch that brightens as the diagonal sweep passes each edge
  let half_sz = input.size * 0.5 - vec2<f32>(1.0);
  let sd = sd_rbox(input.p - input.size * 0.5, half_sz, max(radius - 1.0, 1.0));
  let edge = clamp(0.6 - (abs(sd) - 0.65) * input.scale, 0.0, 1.0);
  let edge_catch = 0.26 + band * 0.74;
  let edge_a = edge * rim_a * edge_catch * 0.72;
  let edge_rgb = mix(vec3<f32>(0.88, 0.94, 1.0), col, 0.35) * edge_a;

  let out_a = clamp(body_a + hi_a + edge_a, 0.0, 0.92);
  if (out_a <= 0.002) {
    return vec4<f32>(0.0);
  }
  let rgb = (col * body_a + hi_emit + edge_rgb) / max(out_a, 0.001);
  return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), out_a);
}
]], { fps = 60 })

-- Exterior-only macOS-style elevation drop shadow + crisp 1px edge hairline around #sheet.
-- Strictly transparent inside the sheet rect so it never tints the decoding Sign-In screen.
-- params[0] = { radius_px, alpha (0..1), 0, 0 }
local SHEET_SHADOW_SHADER = ui.shader([[
fn sd_rbox(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
  let q = abs(p) - b + vec2<f32>(r);
  return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn fill(input: FillInput) -> vec4<f32> {
  let r = max(input.params[0].x, 1.0);
  let alpha = clamp(input.params[0].y, 0.0, 1.0);
  if (alpha <= 0.002) {
    return vec4<f32>(0.0);
  }
  let pad = 84.0;
  let half = input.size * 0.5 - vec2<f32>(pad);
  let d = input.p - input.size * 0.5;
  let sd = sd_rbox(d, half, r);
  if (sd <= -0.5) {
    return vec4<f32>(0.0);
  }

  let edge_cut = smoothstep(pad, pad * 0.42, sd);
  // Subtle directional macOS NSWindow shadow (light at top, grounded beneath)
  let sd_drop = max(sd_rbox(d - vec2<f32>(0.0, 18.0), half - vec2<f32>(4.0, 2.0), max(r - 2.0, 1.0)), 0.0);
  let sd_out = max(sd, 0.0);
  let drop_a = exp(-(sd_drop * sd_drop) / 1050.0) * 0.22;
  let amb_a = exp(-(sd_out * sd_out) / 85.0) * 0.09;
  let sh_a = clamp(drop_a + amb_a, 0.0, 0.30) * edge_cut * alpha;

  let rim = clamp(1.0 - abs(sd - 0.5) * input.scale * 0.9, 0.0, 1.0) * 0.14 * alpha;
  let out_a = clamp(sh_a + rim * (1.0 - sh_a), 0.0, 0.46);
  if (out_a <= 0.002) {
    return vec4<f32>(0.0);
  }
  let rgb = (vec3<f32>(0.015, 0.02, 0.04) * sh_a + vec3<f32>(0.88, 0.93, 1.0) * rim) / max(out_a, 0.001);
  return vec4<f32>(rgb, out_a);
}
]])

-- =====================================================================
-- HOST HANDOFF & REACTIVE DISPLAY GEOMETRY
-- =====================================================================

local onboarding_w = ui.shared("onboarding.width", 680)
local onboarding_h = ui.shared("onboarding.height", 500)
local onboarding_radius = ui.shared("onboarding.radius", 0)
local prepares_hidden = ui.shared("onboarding.prepare_hidden", false):peek() == true
local onboarding_epoch = ui.shared("onboarding.epoch", 0)
local win_size = ui.shared("zgx.window.size", { w = 0, h = 0 })

local vw_state = ui.state("intro_vw", 0)
local vh_state = ui.state("intro_vh", 0)
local vw, vh = 0, 0
do
	local init_s = win_size:peek() :: any
	if type(init_s) == "table" and type(init_s.w) == "number" and init_s.w > 0 and init_s.h > 0 then
		vw, vh = init_s.w, init_s.h
		vw_state:set(vw)
		vh_state:set(vh)
	else
		vw_state:set(0)
		vh_state:set(0)
	end
end

local replica = ui.state("replica", false)
replica:set(false)
local handing = ui.state("handing", false)
handing:set(false)
local warm = ui.state("warm", false)
warm:set(false)
local glimm_active = ui.state("glimm_active", true)
glimm_active:set(true)

local started = false
local leaving = false
local prepared = false

type Rect = { x: number, y: number, w: number, h: number }

local function target(): Rect
	local w = onboarding_w:peek() :: number
	local h = onboarding_h:peek() :: number
	local cw = if vw > 0 then vw else 1440
	local ch = if vh > 0 then vh else 900
	return { x = math.floor((cw - w) / 2), y = math.floor((ch - h) * 0.42), w = w, h = h }
end

local function radius_now(): number
	local r = onboarding_radius:peek() :: number
	return if r > 0 then r else 16
end

local sheet_left = ui.computed(function(): number
	local cw = vw_state:get() :: number
	local w = onboarding_w:get() :: number
	return if cw > 0 then math.floor((cw - w) / 2) else -100000
end)

local sheet_top = ui.computed(function(): number
	local ch = vh_state:get() :: number
	local h = onboarding_h:get() :: number
	return if ch > 0 then math.floor((ch - h) * 0.42) else 0
end)

local aura_left = ui.computed(function(): number
	local cw = vw_state:get() :: number
	return if cw > 0 then math.floor(cw / 2 - AURA_SIZE / 2) else -100000
end)

local aura_top = ui.computed(function(): number
	local ch = vh_state:get() :: number
	local h = onboarding_h:get() :: number
	if ch <= 0 then
		return 0
	end
	local cy = math.floor((ch - h) * 0.42) + math.floor(h / 2)
	return cy - math.floor(AURA_SIZE / 2)
end)

local function prepare()
	if not prepared then
		prepared = true
		pcall(function()
			ui.invoke("prepare", target())
		end)
	end
end

local STAGES: { () -> () } = {
	function()
		replica:set(true)
	end,
	function()
		-- Warm #sheet's GPU layer shader at layerParam0 = -0.5 (completely transparent)
		anime.animate("#sheet", { opacity = 1, layerParam0 = -0.5, duration = 0 })
	end,
	function()
		warm:set(true)
	end,
	function()
		if prepares_hidden then
			prepare()
		end
	end,
}

local staged = 0
local function stage_next(): boolean
	if staged >= #STAGES then
		return false
	end
	staged += 1
	STAGES[staged]()
	return true
end

local function stage_all(after: () -> ())
	if stage_next() then
		ui.after(16, function()
			stage_all(after)
		end)
	else
		after()
	end
end

local function stage_now()
	while stage_next() do
	end
end

-- =====================================================================
-- ANIMATION & TIMER TRACKING
-- =====================================================================

local playing: { Animation } = {}
local pending_timers: { any } = {}

local function play(targets: ElementTargets, params: ElementParams): Animation
	local a = anime.animate(targets, params)
	table.insert(playing, a)
	return a
end

local function cancel_timer(handle: any)
	if type(handle) == "function" then
		handle()
	elseif type(handle) == "table" and type(handle.cancel) == "function" then
		handle:cancel()
	end
end

local function track_after(ms: number, fn: () -> ())
	local h = ui.after(ms, fn)
	table.insert(pending_timers, h)
end

local function stop_splash_motion()
	for _, h in pending_timers do
		cancel_timer(h)
	end
	table.clear(pending_timers)
	for _, a in playing do
		a:pause()
	end
	table.clear(playing)
end

-- =====================================================================
-- HANDOFF INTO 680x500 SIGN-IN WINDOW
-- =====================================================================

local function leave(fast: boolean?)
	if leaving then
		return
	end
	leaving = true
	stop_splash_motion()
	stage_now()
	prepare()
	handing:set(true)

	local to = target()
	local card = signin.card(to.w)
	local ox = (card.x + to.w) / 2 - to.w / 2
	local oy = card.y + card.h / 2 - to.h / 2
	-- Overshoot slightly past decode.full so corner cells finish 100% opaque before reveal
	local full = decode.full(ox, oy, to.w, to.h) + 0.25
	local epoch = ui.now()
	onboarding_epoch:set(epoch)

	if motion.reduced_now() then
		anime.animate("#splash-group", { opacity = 0, duration = 120, ease = "outQuad" })
		anime.animate("#splash-aura", { opacity = 0, duration = 120, ease = "outQuad" })
		anime.animate("#sheet-shadow", { shaderParam0 = radius_now(), shaderParam1 = 1, duration = 120, ease = "outQuad" })
		anime.animate("#sheet", { layerParam4 = ox, layerParam5 = oy, layerParam0 = full, opacity = { 0, 1 }, duration = 140, ease = "outQuad" })
		ui.after(150, function()
			glimm_active:set(false)
			pcall(function()
				ui.invoke("reveal", epoch)
			end)
		end)
		ui.after(230, function()
			anime.animate("#sheet", { opacity = 0, duration = 120, ease = "outQuad" })
			anime.animate("#sheet-shadow", { shaderParam1 = 0, duration = 120, ease = "outQuad" })
		end)
		ui.after(370, function()
			pcall(function()
				ui.invoke("done")
			end)
		end)
		return
	end

	local decode_ms = if fast then SKIP_DECODE_MS else DECODE_MS
	local splash_out = if fast then 150 else 220
	local decode_delay = if fast then 0 else 24
	local shadow_delay = math.floor(decode_ms * 0.46)
	local shadow_ms = math.floor(decode_ms * 0.52)
	local reveal_at = decode_delay + decode_ms + 20
	local crossfade_at = reveal_at + 100
	local crossfade_ms = 160

	-- 1. Dissolve splash emblem, wordmark, and aura outward
	anime.animate("#splash-group", {
		opacity = 0,
		scale = 1.06,
		blur = 8,
		duration = splash_out,
		ease = "inOutCubic",
	})
	anime.animate("#splash-aura", {
		opacity = 0,
		scale = 1.22,
		duration = splash_out + 100,
		ease = "outQuad",
	})

	-- 2. Materialize 680x500 Sign-In window out of glyphs from the emblem's exact center
	anime.animate("#sheet", { layerParam4 = ox, layerParam5 = oy, opacity = 1, duration = 0 })
	anime.animate("#sheet", {
		layerParam0 = { -0.22, full },
		delay = decode_delay,
		duration = decode_ms,
		ease = "outQuad",
	})
	anime.animate("#sheet-shadow", { shaderParam0 = radius_now(), duration = 0 })
	anime.animate("#sheet-shadow", {
		shaderParam1 = { 0, 1 },
		delay = decode_delay + shadow_delay,
		duration = shadow_ms,
		ease = "outCubic",
	})

	-- 3. Once #sheet is 100% opaque over the exact window rect, reveal the real window underneath
	ui.after(reveal_at, function()
		glimm_active:set(false)
		pcall(function()
			ui.invoke("reveal", epoch)
		end)
	end)

	-- 4. Crossfade cleanly onto the live Sign-In window and close the transparent intro overlay
	ui.after(crossfade_at, function()
		anime.animate("#sheet", { opacity = 0, duration = crossfade_ms, ease = "outQuad" })
		anime.animate("#sheet-shadow", { shaderParam1 = 0, duration = crossfade_ms, ease = "outQuad" })
	end)
	ui.after(crossfade_at + crossfade_ms + 20, function()
		pcall(function()
			ui.invoke("done")
		end)
	end)
end

-- =====================================================================
-- SPLASH CHOREOGRAPHY (~1.15s splash -> ~1.0s decode handoff = ~2.15s)
-- =====================================================================

local function play_splash()
	if leaving then
		return
	end

	-- Accept click / Escape / Space / Enter immediately from frame 1
	pcall(function()
		ui.invoke("interactive")
	end)

	if motion.reduced_now() then
		glimm_active:set(false)
		anime.animate("#splash-aura", { opacity = 1, scale = 1, shaderParam0 = 0.85, duration = 0 })
		anime.animate("#splash-mark", { opacity = 1, scale = 1, y = 0, blur = 0, duration = 0 })
		anime.animate("#splash-wordmark", { opacity = 1, y = 0, blur = 0, duration = 0 })
		track_after(REDUCED_HANDOFF_MS, function()
			leave(false)
		end)
		return
	end

	-- Beat 1 (40ms): Weightless celestial aura + glass C emblem materialize over the desktop
	play("#splash-aura", {
		opacity = { 0, 1 },
		scale = { 0.86, 1 },
		shaderParam0 = { 0, 1 },
		delay = 40,
		duration = 480,
		ease = EASE_OUT_EXPO,
	})
	play("#splash-mark", {
		opacity = { 0, 1 },
		scale = { 0.78, 1 },
		y = { 14, 0 },
		blur = { 10, 0 },
		delay = 40,
		duration = 520,
		ease = EASE_OUT_EXPO,
	})

	-- Crisp Cielon wordmark follows cleanly 110ms behind the glass emblem
	play("#splash-wordmark", {
		opacity = { 0, 1 },
		y = { 10, 0 },
		blur = { 6, 0 },
		delay = 150,
		duration = 420,
		ease = EASE_OUT_EXPO,
	})

	-- Beat 2 (220ms): Ando Glimm iridescent light sweep + beveled specular rim catch
	play("#emblem-glimm", {
		shaderParam0 = { 0, 1 },
		delay = 220,
		duration = 740,
		ease = EASE_SWEEP,
	})

	-- Expanding prismatic ripple ring emanates outward as the Glimm sweep crests
	play("#splash-aura", {
		shaderParam1 = { 0, 1 },
		delay = 380,
		duration = 640,
		ease = "outCubic",
	})

	-- Beat 3 (1020ms): Seamless auto-handoff into Sign-In
	track_after(AUTO_HANDOFF_MS, function()
		leave(false)
	end)
end

local function boot_intro()
	if started or vw <= 0 or vh <= 0 then
		return
	end
	started = true
	stage_all(play_splash)
end

-- Boot immediately if a headless test pre-populated zgx.window.size; otherwise wait for on_resize
if vw > 0 and vh > 0 then
	ui.after(0, boot_intro)
else
	-- Safety fallback for headless TestApp runs that never emit on_resize
	ui.after(150, function()
		if not started and not leaving then
			vw, vh = 1440, 900
			vw_state:set(vw)
			vh_state:set(vh)
			boot_intro()
		end
	end)
end

-- =====================================================================
-- SCENE GRAPH
-- =====================================================================

local sheet_shadow = ui.div {
	id = "sheet-shadow",
	absolute = true,
	left = function(): number
		return (sheet_left:get() :: number) - SHADOW_PAD
	end,
	top = function(): number
		return (sheet_top:get() :: number) - SHADOW_PAD
	end,
	w = function(): number
		return (onboarding_w:get() :: number) + SHADOW_PAD * 2
	end,
	h = function(): number
		return (onboarding_h:get() :: number) + SHADOW_PAD * 2
	end,
	pointer_events = "none",
	bg_shader = SHEET_SHADOW_SHADER,
	shader_params = { { 16, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
}

local sheet = ui.column {
	id = "sheet",
	absolute = true,
	left = sheet_left,
	top = sheet_top,
	pointer_events = "none",
	disabled = function()
		return not handing:get()
	end,
	w = onboarding_w:peek() :: number,
	h = onboarding_h:peek() :: number,
	opacity = 0,
	bg = "$zeron.window",
	rounded = function()
		local r = onboarding_radius:get() :: number
		return if r > 0 then r else 16
	end,
	overflow = "hidden",
	layer_shader = decode.shader,
	layer_params = { { -0.5, 0.45, 0.14, 2 }, { 0, 0, 0, 0 } },
	ui.presence(function()
		return if replica:get() then "screen" else nil
	end, function()
		return onboarding()
	end, { w_full = true, h_full = true }),
	ui.div {
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		pointer_events = function()
			return if handing:get() then "auto" else "none"
		end,
		on_press = function() end,
		on_hover = function(_inside: boolean) end,
	},
}

local wordmark = ui.overlay {
	id = "splash-wordmark",
	opacity = 0,
	pointer_events = "none",
	ui.text {
		"Cielon",
		font = "Geist",
		text_size = 24,
		weight = 500,
		letter_spacing = -0.5,
		color = "#060818",
		blur = 10,
		opacity = 0.78,
		absolute = true,
		left = 0,
		top = 2,
	},
	ui.text {
		"Cielon",
		font = "Geist",
		text_size = 24,
		weight = 500,
		letter_spacing = -0.5,
		color = "#f6f8ff",
	},
}

local emblem = ui.overlay {
	id = "splash-mark",
	w = EMBLEM_SIZE,
	h = EMBLEM_SIZE,
	rounded = EMBLEM_RADIUS,
	opacity = 0,
	bg = "#14182b",
	border = 1,
	border_color = "#ffffff38",
	shadow = { y = 20, blur = 48, color = "#050714a6" },
	overflow = "hidden",
	pointer_events = "none",
	ui.image {
		src = "assets/art/cielon-app.webp",
		w_full = true,
		h_full = true,
		fit = "cover",
		decode = "sync",
	},
	ui.show(glimm_active, function()
		return ui.div {
			id = "emblem-glimm",
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
			bg_shader = EMBLEM_GLIMM_SHADER,
			shader_clock = true,
			shader_params = { { 0, 0, 0, EMBLEM_RADIUS }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
		}
	end),
}

local splash_aura_layer = ui.div {
	id = "splash-aura",
	absolute = true,
	left = aura_left,
	top = aura_top,
	w = AURA_SIZE,
	h = AURA_SIZE,
	opacity = 0,
	pointer_events = "none",
	bg_shader = AURA_SHADER,
	shader_params = { { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
}

local splash_mark_layer = ui.column {
	id = "splash-group",
	absolute = true,
	left = aura_left,
	top = aura_top,
	w = AURA_SIZE,
	h = AURA_SIZE,
	items = "center",
	justify = "center",
	gap = 16,
	pointer_events = "none",
	emblem,
	wordmark,
}

return ui.overlay {
	id = "intro",
	w_full = true,
	h_full = true,
	on_click = function()
		leave(true)
	end,
	on_key = function(e)
		if e.key == "Escape" or e.key == "Enter" or e.key == " " then
			leave(true)
			return true
		end
		return false
	end,
	on_resize = function(s)
		if s.w > 0 and s.h > 0 then
			vw, vh = s.w, s.h
			vw_state:set(vw)
			vh_state:set(vh)
			boot_intro()
		end
	end,
	splash_aura_layer,
	sheet_shadow,
	sheet,
	splash_mark_layer,
	-- Top-most click catcher during splash so clicking anywhere (even over #sheet) skips cleanly
	ui.div {
		id = "skip-catch",
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		pointer_events = function()
			return if handing:get() then "none" else "auto"
		end,
		on_click = function()
			leave(true)
		end,
	},
	-- Warm shaders and blur pipelines on startup
	ui.show(
		warm,
		ui.overlay {
			absolute = true,
			left = 0,
			top = 0,
			w = 2,
			h = 2,
			pointer_events = "none",
			ui.div { absolute = true, w = 2, h = 2, bg = "#00000001", blur = 2, opacity = 0.01 },
			ui.div { absolute = true, w = 2, h = 2, bg = "#00000001", shadow = { y = 2, blur = 4, color = "#00000002" } },
		}
	),
}
