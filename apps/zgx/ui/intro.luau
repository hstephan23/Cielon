-- Cielon first-launch welcome (Bottom Dock + 5-machine Sync Everywhere)
-- Hands off cleanly into the 680x500 onboarding window through decode.collapse + decode.shader.

require("@ds").setup()
local ds = require("@ds")
local decode = ds.decode
local motion = require("@ds/motion")
local onboarding = require("@screens/onboarding")
local onboarding_state = require("@screens/onboarding/state")
local signin = require("@screens/onboarding/signin")
require("@screens/onboarding/actions").appearance(onboarding_state.appearance:peek())

local STAGE_W, STAGE_H = 988, 560
local PROGRESS_W = 940
local STAGE_MS = { 8000, 20000, 20000 }
local EASE_TO = "cubicBezier(.6,.6,0,1)"
local EASE_BTN = "cubicBezier(.2,1,.25,1)"
local BTN_TIME, BTN_LAG, BTN_PRESS = 620, 80, 210
local BTN_EDGE, BTN_ARROW_W, BTN_ARROW_GAP, BTN_BLEED = 20, 16, 12, 4
local BTN_COPY_TRAVEL = BTN_ARROW_W + BTN_ARROW_GAP

-- =====================================================================
-- GPU WGSL SHADERS
-- =====================================================================

-- Deep midnight-violet to electric cobalt atmosphere + subtle perimeter circuit traces
local BACKDROP_SHADER = ui.shader([[
fn sd_seg(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
  let pa = p - a;
  let ba = b - a;
  let h = clamp(dot(pa, ba) / max(dot(ba, ba), 0.0001), 0.0, 1.0);
  return length(pa - ba * h);
}

fn fill(input: FillInput) -> vec4<f32> {
  let uv = input.p / max(input.size, vec2(1.0));
  let aspect = input.size.x / max(input.size.y, 1.0);
  let dp = vec2((uv.x - 0.5) * 0.92, (uv.y - 1.12) * 1.18);
  let r = length(dp);

  let c_cobalt = vec3(0.059, 0.220, 0.910);
  let c_royal  = vec3(0.035, 0.106, 0.525);
  let c_indigo = vec3(0.027, 0.031, 0.165);
  let c_void   = vec3(0.020, 0.008, 0.078);

  var col = mix(c_cobalt, c_royal, smoothstep(0.0, 0.40, r));
  col = mix(col, c_indigo, smoothstep(0.36, 0.76, r));
  col = mix(col, c_void, smoothstep(0.70, 1.08, r));

  // Subtle architectural perimeter blueprint traces
  let cx = input.size.x * 0.5;
  let cy = input.size.y * 0.5;
  let hw = min(input.size.x * 0.44, 560.0);
  let hh = min(input.size.y * 0.44, 360.0);
  let top_y = cy - hh + 36.0;
  let bot_y = cy + hh;

  var d = 1e6;
  d = min(d, sd_seg(input.p, vec2(0.0, top_y - 54.0), vec2(cx - hw - 54.0, top_y - 54.0)));
  d = min(d, sd_seg(input.p, vec2(cx - hw - 54.0, top_y - 54.0), vec2(cx - hw, top_y)));
  d = min(d, sd_seg(input.p, vec2(cx - hw, top_y), vec2(cx - hw, bot_y)));
  d = min(d, sd_seg(input.p, vec2(cx - hw, bot_y), vec2(cx + hw, bot_y)));
  d = min(d, sd_seg(input.p, vec2(cx + hw, bot_y), vec2(cx + hw, top_y)));
  d = min(d, sd_seg(input.p, vec2(cx + hw, top_y), vec2(cx + hw + 54.0, top_y - 54.0)));
  d = min(d, sd_seg(input.p, vec2(cx + hw + 54.0, top_y - 54.0), vec2(input.size.x, top_y - 54.0)));
  d = min(d, sd_seg(input.p, vec2(cx - hw * 0.52, bot_y), vec2(cx - hw * 0.52, input.size.y)));
  d = min(d, sd_seg(input.p, vec2(cx + hw * 0.52, bot_y), vec2(cx + hw * 0.52, input.size.y)));

  let line_a = clamp(0.65 - d * input.scale * 0.75, 0.0, 1.0) * 0.075;
  col = mix(col, vec3(0.71, 0.79, 1.0), line_a);
  let _unused = aspect;
  return vec4(col, 1.0);
}
]])

-- Scene 1 & Sync Hub: exact 9px twinkling dot-matrix grid
local DOT_MATRIX_SHADER = ui.shader([[
fn dm_hash(p: vec2<f32>) -> f32 {
  return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453123);
}

fn fill(input: FillInput) -> vec4<f32> {
  let spacing = 9.0;
  let cell = floor(input.p / spacing);
  let h1 = dm_hash(cell);
  if (h1 > 0.30) {
    return vec4(0.0);
  }
  let local_p = input.p - (cell + 0.5) * spacing;
  let dist = length(local_p) - 0.72;
  let cov = clamp(0.5 - dist * input.scale, 0.0, 1.0);
  if (cov <= 0.0) {
    return vec4(0.0);
  }
  let speed = 1.1 + dm_hash(cell + vec2(17.3, 41.9)) * 2.2;
  let phase = dm_hash(cell + vec2(93.1, 11.7)) * 6.2831853;
  let twinkle = max(0.0, 0.5 + 0.5 * sin(input.time * speed + phase));
  return vec4(1.0, 1.0, 1.0, cov * twinkle * 0.36);
}
]], { fps = 24 })

-- Orbiting conic rim-light shader (params[0] = { radius, stroke, period, dual }, params[1] = { glow_px, 0, 0, 0 })
local RIM_ORBIT_SHADER = ui.shader([[
fn sd_rbox(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
  let q = abs(p) - b + vec2(r);
  return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn rim_arc(ang: f32, head: f32) -> vec3<f32> {
  var diff = head - ang;
  diff = diff - 6.2831853 * floor(diff / 6.2831853);
  let tail = 1.65;
  if (diff > tail) {
    return vec3(0.0);
  }
  let u = 1.0 - diff / tail;
  let u2 = u * u;
  let c0 = vec3(0.0, 0.286, 0.929);
  let c1 = vec3(0.404, 0.608, 1.0);
  let c2 = vec3(0.710, 0.925, 0.996);
  var rgb = mix(c0, c1, smoothstep(0.0, 0.65, u));
  rgb = mix(rgb, c2, smoothstep(0.65, 1.0, u));
  return rgb * (u2 * 1.15);
}

fn fill(input: FillInput) -> vec4<f32> {
  let r = input.params[0].x;
  let stroke = max(input.params[0].y, 1.0);
  let period = max(input.params[0].z, 0.5);
  let dual = input.params[0].w;
  let glow = input.params[1].x;

  let half = input.size * 0.5 - vec2(stroke * 0.5 + glow * 0.35);
  let d_vec = input.p - input.size * 0.5;
  let sd = sd_rbox(d_vec, half, r);

  let ring_a = clamp(0.5 - (abs(sd) - stroke * 0.5) * input.scale, 0.0, 1.0);
  let halo_a = select(0.0, exp(-(sd * sd) / max(glow * glow * 0.45, 1.0)) * 0.42, glow > 0.5);
  let mask = max(ring_a, halo_a);
  if (mask <= 0.002) {
    return vec4(0.0);
  }

  let ang = atan2(d_vec.y, d_vec.x);
  let head = (input.time / period) * 6.2831853;
  var light = rim_arc(ang, head);
  if (dual > 0.5) {
    light = max(light, rim_arc(ang, head + 3.14159265));
  }
  let strength = max(light.r, max(light.g, light.b));
  let base_edge = vec3(0.63, 0.73, 1.0) * (ring_a * 0.14);
  let col = base_edge + light * mask;
  let a = clamp(ring_a * 0.16 + strength * mask, 0.0, 1.0);
  return vec4(col / max(a, 0.001), a);
}
]], { fps = 60 })

-- Scene 2: 5-machine circuit traces + traveling cyan-blue light pulses in 988x560 stage coordinates
local CIRCUITS_SHADER = ui.shader([[
fn seg_dist_s(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
  let pa = p - a;
  let ba = b - a;
  let len2 = max(dot(ba, ba), 0.0001);
  let h = clamp(dot(pa, ba) / len2, 0.0, 1.0);
  return vec2(length(pa - ba * h), h * sqrt(len2));
}

fn pulse_along(dist: f32, s: f32, total: f32, period: f32, phase: f32, t: f32, scale: f32) -> vec4<f32> {
  let rail_a = clamp(0.65 - (dist - 0.55) * scale, 0.0, 1.0) * 0.16;
  let head = fract(t / period + phase) * (total + 150.0) - 40.0;
  let behind = head - s;
  let trail = 96.0;
  var beam = 0.0;
  if (behind >= 0.0 && behind <= trail) {
    let u = 1.0 - behind / trail;
    beam = u * u * u;
  }
  let core = clamp(0.65 - (dist - 1.1) * scale, 0.0, 1.0) * beam;
  let halo = exp(-(dist * dist) / 14.0) * beam * 0.45;
  let c0 = vec3(0.188, 0.463, 0.984);
  let c1 = vec3(0.710, 0.925, 0.996);
  let rgb = mix(c0, c1, clamp(beam * 1.15, 0.0, 1.0));
  let a = clamp(rail_a + core + halo, 0.0, 1.0);
  let col = vec3(0.63, 0.73, 1.0) * rail_a + rgb * (core + halo);
  return vec4(col, a);
}

fn combine(acc: vec4<f32>, next: vec4<f32>) -> vec4<f32> {
  return vec4(acc.rgb + next.rgb, min(acc.a + next.a, 1.0));
}

fn poly3(p: vec2<f32>, p0: vec2<f32>, p1: vec2<f32>, p2: vec2<f32>, p3: vec2<f32>) -> vec3<f32> {
  let s0 = seg_dist_s(p, p0, p1);
  let l0 = length(p1 - p0);
  let s1 = seg_dist_s(p, p1, p2);
  let l1 = length(p2 - p1);
  let s2 = seg_dist_s(p, p2, p3);
  let l2 = length(p3 - p2);

  var best_d = s0.x;
  var best_s = s0.y;
  if (s1.x < best_d) {
    best_d = s1.x;
    best_s = l0 + s1.y;
  }
  if (s2.x < best_d) {
    best_d = s2.x;
    best_s = l0 + l1 + s2.y;
  }
  return vec3(best_d, best_s, l0 + l1 + l2);
}

fn fill(input: FillInput) -> vec4<f32> {
  let p = input.p * (vec2(988.0, 560.0) / max(input.size, vec2(1.0)));
  let t = input.time;
  let sc = input.scale;
  var acc = vec4(0.0);

  // 1. Top emblem -> Hub
  let top = seg_dist_s(p, vec2(494.0, 58.0), vec2(494.0, 102.0));
  acc = combine(acc, pulse_along(top.x, top.y, 44.0, 2.25, 0.0, t, sc));

  // 2. Hub left -> ubuntu-box-02
  let left = seg_dist_s(p, vec2(334.0, 186.0), vec2(238.0, 186.0));
  acc = combine(acc, pulse_along(left.x, left.y, 96.0, 2.6, 0.15, t, sc));

  // 3. Hub right -> iPhone
  let right = seg_dist_s(p, vec2(654.0, 186.0), vec2(804.0, 186.0));
  acc = combine(acc, pulse_along(right.x, right.y, 150.0, 2.8, 0.42, t, sc));

  // 4. Hub bottom-left -> macbook-pro
  let mac = poly3(p, vec2(404.0, 270.0), vec2(404.0, 326.0), vec2(210.0, 326.0), vec2(210.0, 396.0));
  acc = combine(acc, pulse_along(mac.x, mac.y, mac.z, 4.2, 0.25, t, sc));

  // 5. Hub bottom-center -> win-teammate
  let win = seg_dist_s(p, vec2(494.0, 270.0), vec2(494.0, 396.0));
  acc = combine(acc, pulse_along(win.x, win.y, 126.0, 3.2, 0.55, t, sc));

  // 6. Hub bottom-right -> linux-dev
  let lin = poly3(p, vec2(584.0, 270.0), vec2(584.0, 326.0), vec2(778.0, 326.0), vec2(778.0, 396.0));
  acc = combine(acc, pulse_along(lin.x, lin.y, lin.z, 4.5, 0.72, t, sc));

  if (acc.a <= 0.002) {
    return vec4(0.0);
  }
  return vec4(acc.rgb / max(acc.a, 0.001), acc.a);
}
]], { fps = 60 })

-- OS boot loading spinner ring (exact 2s cyan-to-cobalt conic sweep)
local SPINNER_SHADER = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
  let d = input.p - input.size * 0.5;
  let r = min(input.size.x, input.size.y) * 0.5 - 1.5;
  let ring = clamp(0.5 - (abs(length(d) - r) - 0.9) * input.scale, 0.0, 1.0);
  if (ring <= 0.0) {
    return vec4(0.0);
  }
  let ang = atan2(d.y, d.x);
  let head = (input.time / 2.0) * 6.2831853;
  var diff = head - ang;
  diff = diff - 6.2831853 * floor(diff / 6.2831853);
  let tail = 3.14159265;
  let u = clamp(1.0 - diff / tail, 0.0, 1.0);
  let c0 = vec3(0.0, 0.286, 0.929);
  let c1 = vec3(0.710, 0.925, 0.996);
  let rgb = mix(c0, c1, u * u);
  let a = ring * (0.14 + u * u * 0.86);
  return vec4(rgb, a);
}
]], { fps = 60 })

-- =====================================================================
-- HOST HANDOFF STATE (exact intro_handoff.rs contract)
-- =====================================================================

local onboarding_w = ui.shared("onboarding.width", 680)
local onboarding_h = ui.shared("onboarding.height", 500)
local onboarding_radius = ui.shared("onboarding.radius", 0)
local prepares_hidden = ui.shared("onboarding.prepare_hidden", false):peek() == true
local onboarding_epoch = ui.shared("onboarding.epoch", 0)
local win_size = ui.shared("zgx.window.size", { w = 1440, h = 900 })

local vw_state = ui.state("intro_vw", 1440)
local vh_state = ui.state("intro_vh", 900)
local vw, vh = 1440, 900
do
	local init_s = win_size:peek() :: any
	if type(init_s) == "table" and type(init_s.w) == "number" and init_s.w > 0 then
		vw, vh = init_s.w, init_s.h
		vw_state:set(vw)
		vh_state:set(vh)
	end
end

local layout_scale = ui.computed(function(): number
	local sw = (vw_state:get() :: number - 48) / STAGE_W
	local sh = (vh_state:get() :: number - 48) / 748
	return math.clamp(math.min(1, sw, sh), 0.72, 1)
end)

local scenery = ui.ref()
local frozen = ui.state("frozen", "")
frozen:set("")
local replica = ui.state("replica", false)
replica:set(false)
local handing = ui.state("handing", false)
handing:set(false)
local warm = ui.state("warm", false)
warm:set(false)

local started = false
local leaving = false
local prepared = false

type Rect = { x: number, y: number, w: number, h: number }
local function target(): Rect
	local w = onboarding_w:peek() :: number
	local h = onboarding_h:peek() :: number
	return { x = math.floor((vw - w) / 2), y = math.floor((vh - h) * 0.42), w = w, h = h }
end

local function prepare()
	if not prepared then
		prepared = true
		ui.invoke("prepare", target())
	end
end

local STAGES: { (to: Rect) -> () } = {
	function()
		if prepares_hidden then
			prepare()
		end
	end,
	function()
		replica:set(true)
	end,
	function(to)
		anime.animate("#sheet", { left = to.x, top = to.y, opacity = 1, layerParam0 = -0.5, duration = 0 })
	end,
	function()
		warm:set(true)
	end,
}

local staged = 0
local function stage_next(): boolean
	if staged >= #STAGES then
		return false
	end
	staged += 1
	STAGES[staged](target())
	return true
end

local function stage_all(after: () -> ())
	if stage_next() then
		ui.after(20, function()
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
-- SCENE & PROGRESS STATE MACHINES
-- =====================================================================

local active_tab = ui.state("intro_active_tab", 1)
active_tab:set(1)
local progress_px = ui.state("intro_progress_px", 0)
progress_px:set(0)
local hover_tab = ui.state("intro_hover_tab", 0)
hover_tab:set(0)

-- Scene 0 (Terminal) states
local term_cmd = ui.state("term_cmd", "")
local term_cmd_done = ui.state("term_cmd_done", false)
local term_prep = ui.state("term_prep", 0)
local term_agents_shown = ui.state("term_agents_shown", false)
local term_claude = ui.state("term_claude", 0)
local term_codex = ui.state("term_codex", 0)
local term_cursor = ui.state("term_cursor", 0)
local term_live = ui.state("term_live", false)

-- Scene 1 (Review together) stepping badge index (1..4)
local badge_idx = ui.state("review_badge_idx", 1)

-- Scene 2 (5-Machine Sync Everywhere) states: "closed" | "loading" | "finished"
local sync_server = ui.state("sync_server", false)
local sync_phone = ui.state("sync_phone", "loading")
local sync_mac = ui.state("sync_mac", "closed")
local sync_win = ui.state("sync_win", "closed")
local sync_linux = ui.state("sync_linux", "closed")

local scene_timers: { any } = {}
local progress_anim: Animation? = nil
local progress_timer: any = nil
local progress_run = 0
local scene_run = 0

local function cancel_timer(handle: any)
	if type(handle) == "function" then
		handle()
	elseif type(handle) == "table" and type(handle.cancel) == "function" then
		handle:cancel()
	end
end

local function clear_scene_timers()
	for _, h in scene_timers do
		cancel_timer(h)
	end
	table.clear(scene_timers)
end

local function track_after(ms: number, fn: () -> ())
	local run = scene_run
	local h = ui.after(ms, function()
		if not leaving and scene_run == run then
			fn()
		end
	end)
	table.insert(scene_timers, h)
end

local function start_terminal_sequence()
	term_cmd:set("")
	term_cmd_done:set(false)
	term_prep:set(0)
	term_agents_shown:set(false)
	term_claude:set(0)
	term_codex:set(0)
	term_cursor:set(0)
	term_live:set(false)

	local full = "cielon start --team"
	if motion.reduced_now() then
		term_cmd:set(full)
		term_cmd_done:set(true)
		term_prep:set(9)
		term_agents_shown:set(true)
		term_claude:set(12)
		term_codex:set(12)
		term_cursor:set(12)
		term_live:set(true)
		return
	end

	local function run_agents()
		term_agents_shown:set(true)
		local states = { term_claude, term_codex, term_cursor }
		local done = { false, false, false }
		for i, st in states do
			local count = 0
			local function step()
				track_after(50 + math.floor(math.random() * 140), function()
					count += 1
					st:set(count)
					if count < 12 then
						step()
					else
						done[i] = true
						if done[1] and done[2] and done[3] then
							track_after(450, function()
								term_live:set(true)
							end)
						end
					end
				end)
			end
			step()
		end
	end

	local function run_prep()
		local count = 0
		local function step()
			track_after(50 + math.floor(math.random() * 90), function()
				count += 1
				term_prep:set(count)
				if count < 9 then
					step()
				else
					track_after(450, run_agents)
				end
			end)
		end
		step()
	end

	local chars = 0
	local function type_next()
		track_after(95, function()
			chars += 1
			term_cmd:set(string.sub(full, 1, chars))
			if chars < #full then
				type_next()
			else
				track_after(200, function()
					term_cmd_done:set(true)
					run_prep()
				end)
			end
		end)
	end
	type_next()
end

local function start_review_sequence()
	badge_idx:set(1)
	if motion.reduced_now() then
		return
	end
	local function next_badge()
		track_after(2000, function()
			local cur = badge_idx:peek() :: number
			badge_idx:set((cur % 4) + 1)
			next_badge()
		end)
	end
	next_badge()
end

local function start_sync_sequence()
	if motion.reduced_now() then
		sync_server:set(true)
		sync_phone:set("finished")
		sync_mac:set("finished")
		sync_win:set("finished")
		sync_linux:set("finished")
		return
	end
	sync_server:set(false)
	sync_phone:set("loading")
	sync_mac:set("closed")
	sync_win:set("closed")
	sync_linux:set("closed")

	track_after(700, function()
		sync_server:set(true)
	end)
	track_after(1050, function()
		sync_phone:set("finished")
	end)

	local laptops = {
		{ st = sync_mac, load_ms = 420, done_ms = 1150 },
		{ st = sync_win, load_ms = 640, done_ms = 1520 },
		{ st = sync_linux, load_ms = 520, done_ms = 1820 },
	}
	for _, lap in laptops do
		track_after(lap.load_ms, function()
			lap.st:set("loading")
		end)
		track_after(lap.done_ms, function()
			lap.st:set("finished")
		end)
	end
end

local select_tab: (index: number) -> ()

local function start_progress(index: number)
	progress_run += 1
	local run = progress_run
	cancel_timer(progress_timer)
	progress_timer = nil
	if progress_anim then
		progress_anim:pause()
		progress_anim = nil
	end

	local start_w = ((index - 1) / 3) * PROGRESS_W
	local end_w = (index / 3) * PROGRESS_W
	local dur = STAGE_MS[index]

	if motion.reduced_now() then
		progress_px:set(end_w)
		return
	end

	local function begin_fill()
		if leaving or progress_run ~= run then
			return
		end
		progress_anim = anime.animate(progress_px, {
			value = end_w,
			duration = dur,
			ease = "linear",
		})
		progress_timer = ui.after(dur, function()
			if not leaving and progress_run == run then
				select_tab((index % 3) + 1)
			end
		end)
	end

	local function snap_to_start()
		if leaving or progress_run ~= run then
			return
		end
		progress_anim = anime.animate(progress_px, {
			value = start_w,
			duration = 200,
			ease = EASE_TO,
		})
		progress_timer = ui.after(205, begin_fill)
	end

	if index == 1 and (progress_px:peek() :: number) > 2 then
		progress_anim = anime.animate(progress_px, {
			value = 0,
			duration = 100,
			ease = "linear",
		})
		progress_timer = ui.after(105, snap_to_start)
	else
		snap_to_start()
	end
end

select_tab = function(index: number)
	if leaving then
		return
	end
	scene_run += 1
	clear_scene_timers()
	active_tab:set(index)

	if index == 1 then
		start_terminal_sequence()
	elseif index == 2 then
		start_review_sequence()
	else
		start_sync_sequence()
	end

	start_progress(index)
end

-- =====================================================================
-- EXIT / ONBOARDING HANDOFF (exact decode collapse into 680x500 window)
-- =====================================================================

local SCREEN_MS = 1550
local COLLAPSE_AT, COLLAPSE_MS = 80, 1400

local function leave()
	if leaving then
		return
	end
	leaving = true
	clear_scene_timers()
	cancel_timer(progress_timer)
	if progress_anim then
		progress_anim:pause()
	end
	stage_now()
	prepare()
	handing:set(true)

	local to = target()
	local card = signin.card(to.w)
	local ox = (card.x + to.w) / 2 - to.w / 2
	local oy = card.y + card.h / 2 - to.h / 2
	local full = decode.full(ox, oy, to.w, to.h)
	local function radius(): number
		local r = onboarding_radius:peek() :: number
		return if r > 0 then r else 16
	end
	local reach = decode.reach(to, vw, vh)
	local live = scenery:peek()
	local picture = live and live:snapshot(4096)
	local epoch = ui.now()
	onboarding_epoch:set(epoch)
	ui.invoke("reveal", epoch)

	if picture then
		frozen:set(picture)
		ui.after(16, function()
			anime.animate("#frozen", {
				layerParam0 = reach,
				layerParam4 = to.x,
				layerParam5 = to.y,
				layerParam6 = to.w,
				layerParam7 = to.h,
				layerParam8 = radius(),
				duration = 0,
			})
		end)
	end

	ui.after(50, function()
		if picture then
			anime.animate("#frozen", { opacity = 1, duration = 0 })
			anime.animate("#scenery", { opacity = 0, duration = 0 })
			anime.animate("#frozen", { layerParam0 = 0, delay = COLLAPSE_AT, duration = COLLAPSE_MS, ease = "inOutCubic" })
			anime.animate("#frozen", { opacity = 0, delay = COLLAPSE_AT + COLLAPSE_MS, duration = 240, ease = "outQuad" })
		else
			anime.animate("#scenery", { opacity = 0, duration = 600, ease = "inQuad" })
		end
		anime.animate("#sheet", { layerParam4 = ox, layerParam5 = oy, duration = 0 })
		anime.animate("#sheet", { layerParam0 = { 0, full }, duration = SCREEN_MS, ease = "outQuad" })
		anime.animate("#sheet", { opacity = 0, delay = SCREEN_MS + 140, duration = 240, ease = "outQuad" })
		ui.after(SCREEN_MS + 420, function()
			ui.invoke("done")
		end)
	end)
end

-- =====================================================================
-- SCENE BUILDERS
-- =====================================================================

local function traffic_dots(dot_size: number?): Node
	local s = dot_size or 10
	return ui.row {
		gap = if s >= 8 then 8 else 4,
		items = "center",
		ui.div { w = s, h = s, rounded = 999, bg = "#ffffff24" },
		ui.div { w = s, h = s, rounded = 999, bg = "#ffffff24" },
		ui.div { w = s, h = s, rounded = 999, bg = "#ffffff24" },
	}
end

local function progress_blocks(count: number, state: State<number>): Node
	local kids: { Node } = {}
	for i = 1, count do
		table.insert(
			kids,
			ui.div {
				w = 6,
				h = 11,
				rounded = 2,
				bg = function(): string
					return if (state:get() :: number) >= i then "#b5d4ffe0" else "#ffffff1f"
				end,
			}
		)
	end
	return ui.row { gap = 3, items = "center", table.unpack(kids) }
end

-- Scene 0: Run any agent (Cielon sky wallpaper + frosted live terminal)
local function build_terminal_scene(): Node
	local function agent_row(icon: string, name: string, st: State<number>): Node
		return ui.row {
			gap = 12,
			items = "center",
			ui.row {
				w = 126,
				gap = 8,
				items = "center",
				ui.svg { src = `assets/icons/{icon}.svg`, w = 14, h = 14, tint = "#ffffffd4" },
				ui.text { name, font = "$font.mono", text_size = 13, color = "#ffffffd4" },
			},
			progress_blocks(12, st),
			ui.text {
				function(): string
					return if (st:get() :: number) >= 12 then "Ready" else ""
				end,
				font = "$font.mono",
				text_size = 12.5,
				color = "#5eead4",
			},
		}
	end

	return ui.overlay {
		w_full = true,
		h_full = true,
		rounded = 20,
		overflow = "hidden",
		bg = "#0a1030",
		ui.image {
			src = "assets/art/cielon-sky.webp",
			w_full = true,
			h_full = true,
			fit = "cover",
			opacity = 0.94,
		},
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			gradient = { angle = 180, stops = { "#06091e70", "#06091e14", "#06091e42" } },
		},
		ui.column {
			w_full = true,
			h_full = true,
			pt = 36,
			items = "center",
			justify = "center",
			ui.column {
				w = 640,
				h = 398,
				rounded = 12,
				bg = "#0b0d1ed9",
				backdrop_blur = 14,
				border = 1,
				border_color = "#ffffff21",
				shadow = { y = 28, blur = 56, color = "#040418b8" },
				overflow = "hidden",
				-- Title bar
				ui.overlay {
					w_full = true,
					h = 44,
					px = 16,
					ui.row {
						w_full = true,
						h_full = true,
						items = "center",
						traffic_dots(10),
					},
					ui.row {
						w_full = true,
						h_full = true,
						items = "center",
						justify = "center",
						pointer_events = "none",
						ui.div {
							px = 12,
							py = 3,
							rounded = 8,
							bg = "#22293f",
							ui.text {
								"dev@workstation: ~/code/checkout-service",
								font = "$font.mono",
								text_size = 12,
								color = "#ffffffd1",
							},
						},
					},
				},
				ui.div { w_full = true, h = 1, bg = "#ffffff14" },
				-- Body
				ui.column {
					w_full = true,
					grow = 1,
					px = 30,
					py = 24,
					gap = 12,
					ui.row {
						gap = 8,
						items = "center",
						opacity = function(): number
							return if term_cmd_done:get() then 0.52 else 1
						end,
						ui.text { "cielon >", font = "$font.mono", text_size = 13.5, color = "#b5ceffd4" },
						ui.text {
							function(): string
								return term_cmd:get() :: string
							end,
							font = "$font.mono",
							text_size = 13.5,
							color = "#ffffffe6",
						},
						ui.show(function(): boolean
							return not (term_cmd_done:get() :: boolean)
						end, ui.div { w = 7, h = 16, rounded = 1, bg = "#ffffffcc" }),
					},
					ui.show(
						term_cmd_done,
						ui.column {
							w_full = true,
							gap = 10,
							mt = 2,
							ui.text { "Cielon Engine v3.2.0", font = "$font.mono", text_size = 12.5, color = "#ffffff8f" },
							ui.row {
								gap = 12,
								items = "center",
								ui.text { "Preparing:", w = 126, font = "$font.mono", text_size = 13, color = "#ffffffd4" },
								progress_blocks(9, term_prep),
								ui.text {
									function(): string
										return if (term_prep:get() :: number) >= 9 then "Ready" else "Workspace"
									end,
									font = "$font.mono",
									text_size = 12.5,
									color = function(): string
										return if (term_prep:get() :: number) >= 9 then "#5eead4" else "#ffffff9e"
									end,
								},
							},
							ui.show(
								term_agents_shown,
								ui.column {
									w_full = true,
									gap = 9,
									mt = 6,
									ui.text { "Connecting agents...", font = "$font.mono", text_size = 12.5, color = "#ffffff85" },
									agent_row("claude-mark", "Claude Code", term_claude),
									agent_row("openai-mark", "Codex", term_codex),
									agent_row("cursor-mark", "Cursor", term_cursor),
								}
							),
							ui.show(
								term_live,
								ui.column {
									w_full = true,
									gap = 5,
									mt = 10,
									ui.row {
										gap = 8,
										items = "center",
										ui.svg { src = "assets/icons/ui/check.svg", w = 13, h = 13, tint = "#5eead4" },
										ui.text { "Session live · 3 agents ready", font = "$font.mono", text_size = 13, color = "#5eead4" },
									},
									ui.row {
										gap = 6,
										ui.text { "Shared at", font = "$font.mono", text_size = 12.5, color = "#ffffffb5" },
										ui.text { "cielon.dev/s/checkout-retries", font = "$font.mono", text_size = 12.5, color = "#b5ecfe" },
									},
								}
							),
						}
					),
				},
			},
		},
	}
end

-- Scene 1: Review together (GPU dot-matrix + 6s & 5s orbiting rim lights + stepping status pills)
local function build_review_scene(): Node
	local BADGE_KEYS = {
		"intro.badges.synced",
		"intro.badges.approvals",
		"intro.badges.switched",
		"intro.badges.draft",
	}

	local function corner_marker(left: number?, right: number?, top: number?, bottom: number?): Node
		return ui.overlay {
			absolute = true,
			left = left,
			right = right,
			top = top,
			bottom = bottom,
			w = 12,
			h = 12,
			rounded = 4,
			bg = "#ac9cff14",
			border = 1,
			border_color = "#ffffff14",
			ui.div {
				absolute = true,
				left = 4,
				top = 4,
				w = 4,
				h = 4,
				rounded = 999,
				bg = "#ac9cff59",
			},
		}
	end

	local badge_nodes: { Node } = {}
	for i, key in BADGE_KEYS do
		local is_on = ui.computed(function(): number
			return if (badge_idx:get() :: number) == i then 1 else 0
		end)
		table.insert(
			badge_nodes,
			ui.row {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				h = 38,
				justify = "center",
				items = "center",
				opacity = motion.tween(is_on, { from = 0, to = 1, duration = 520, ease = EASE_TO }),
				y = motion.tween(is_on, { from = 14, to = 0, duration = 520, ease = EASE_TO }),
				ui.row {
					h = 36,
					px = 16,
					gap = 10,
					rounded = 999,
					items = "center",
					bg = "#0e164ad9",
					border = 1,
					border_color = "#a1bbff3d",
					shadow = { y = 10, blur = 24, color = "#0306208f" },
					ui.overlay {
						w = 18,
						h = 18,
						rounded = 999,
						bg = "#5eead429",
						border = 1,
						border_color = "#5eead480",
						ui.row {
							w_full = true,
							h_full = true,
							items = "center",
							justify = "center",
							ui.svg { src = "assets/icons/ui/check.svg", w = 10, h = 10, tint = "#5eead4" },
						},
					},
					ui.text { ui.t(key), text_size = 13, color = "#ffffffeb" },
				},
			}
		)
	end

	return ui.overlay {
		w_full = true,
		h_full = true,
		rounded = 20,
		overflow = "hidden",
		gradient = { angle = 180, stops = { "#070822d9", "#0c125c85", "#1c48ff54" } },
		-- GPU 9px dot matrix
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 40,
			bottom = 0,
			bg_shader = DOT_MATRIX_SHADER,
			shader_clock = true,
		},
		-- Blueprint inner frame + 4 corner nodes
		ui.overlay {
			absolute = true,
			left = 112,
			right = 112,
			top = 86,
			bottom = 44,
			rounded = 24,
			border = 1,
			border_color = "#ffffff10",
			pointer_events = "none",
			corner_marker(-6, nil, -6, nil),
			corner_marker(nil, -6, -6, nil),
			corner_marker(-6, nil, nil, -6),
			corner_marker(nil, -6, nil, -6),
		},
		-- Centered column: Cielon glass emblem -> stepping badge -> framed checkout-retries window
		ui.column {
			w_full = true,
			h_full = true,
			pt = 42,
			pb = 18,
			items = "center",
			justify = "center",
			gap = 18,
			-- Cielon glass mark with 6s orbiting conic rim light
			ui.overlay {
				w = 66,
				h = 66,
				rounded = 17,
				bg = "#142078a8",
				shadow = { y = 14, blur = 32, color = "#040a44b8" },
				ui.row {
					w_full = true,
					h_full = true,
					items = "center",
					justify = "center",
					ui.image {
						src = "assets/art/cielon-app.webp",
						w = 54,
						h = 54,
						rounded = 12,
						fit = "cover",
					},
				},
				ui.div {
					absolute = true,
					left = -2,
					right = -2,
					top = -2,
					bottom = -2,
					bg_shader = RIM_ORBIT_SHADER,
					shader_clock = true,
					shader_params = { { 17, 2.0, 6.0, 0.0 }, { 5.0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
				},
			},
			-- Clean gap viewport for stepping badges (zero overlap over logo or window)
			ui.overlay {
				w = 380,
				h = 38,
				pointer_events = "none",
				table.unpack(badge_nodes),
			},
			-- Framed Cielon workspace window with dual-offset 5s orbiting rim lights
			ui.overlay {
				w = 560,
				h = 268,
				rounded = 16,
				gradient = { angle = 180, stops = { "#101438e6", "#0a0c22f0" } },
				shadow = { y = 26, blur = 56, color = "#02041ccc" },
				ui.column {
					w_full = true,
					h_full = true,
					-- Header
					ui.row {
						w_full = true,
						h = 44,
						px = 16,
						items = "center",
						justify = "between",
						ui.row {
							gap = 10,
							items = "center",
							traffic_dots(9),
							ui.text { "checkout-retries", text_size = 12.5, weight = 500, color = "#ffffffcc" },
						},
						ui.row {
							px = 10,
							py = 4,
							gap = 6,
							rounded = 999,
							items = "center",
							bg = "#ffffff10",
							border = 1,
							border_color = "#ffffff16",
							ui.svg { src = "assets/icons/claude-mark.svg", w = 12, h = 12, tint = "#dce8ffd6" },
							ui.text { "Claude Code", text_size = 11, color = "#dce8ffd6" },
						},
					},
					ui.div { w_full = true, h = 1, bg = "#ffffff12" },
					-- Body
					ui.column {
						w_full = true,
						grow = 1,
						px = 18,
						py = 14,
						justify = "between",
						gap = 10,
						ui.column {
							w_full = true,
							px = 12,
							py = 10,
							gap = 3,
							rounded = 10,
							bg = "#ffffff0a",
							border = 1,
							border_color = "#ffffff12",
							ui.text { "src/checkout.ts", font = "$font.mono", text_size = 11, color = "#b5ceff9e" },
							ui.text { "- await pay(order)", font = "$font.mono", text_size = 12, color = "#f87171d9" },
							ui.text { "+ await retry(() => pay(order, idempotencyKey))", font = "$font.mono", text_size = 12, color = "#5eead4eb" },
						},
						ui.row {
							w_full = true,
							px = 12,
							py = 9,
							rounded = 10,
							items = "center",
							justify = "between",
							bg = "#679bff17",
							border = 1,
							border_color = "#679bff38",
							ui.text {
								'Maya: "Could a retry charge twice if only the response dropped?"',
								text_size = 11.5,
								color = "#e8f0ffe0",
							},
							ui.text { "Review in composer", text_size = 11, weight = 500, color = "#b5ecfe" },
						},
						ui.row {
							w_full = true,
							px = 12,
							py = 9,
							rounded = 10,
							items = "center",
							justify = "between",
							bg = "#ffffff0a",
							border = 1,
							border_color = "#ffffff14",
							ui.text { "Simulate a lost response and verify a single charge...", text_size = 12, color = "#ffffff6b" },
							ui.row {
								gap = 8,
								items = "center",
								ui.svg { src = "assets/icons/claude-mark.svg", w = 13, h = 13, tint = "#ffffff9e" },
								ui.svg { src = "assets/icons/openai-mark.svg", w = 13, h = 13, tint = "#ffffff9e" },
								ui.svg { src = "assets/icons/cursor-mark.svg", w = 13, h = 13, tint = "#ffffff9e" },
							},
						},
					},
				},
				-- Dual-offset 5s orbiting rim light
				ui.div {
					absolute = true,
					left = -1,
					right = -1,
					top = -1,
					bottom = -1,
					bg_shader = RIM_ORBIT_SHADER,
					shader_clock = true,
					shader_params = { { 16, 1.6, 5.0, 1.0 }, { 4.0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
					pointer_events = "none",
				},
			},
		},
	}
end

-- Scene 2: Sync everywhere — 5 live connected machines around the Cielon Sync Hub
local function build_sync_scene(): Node
	local function port_pin(left: number?, right: number?, top: number?): Node
		return ui.overlay {
			absolute = true,
			left = left,
			right = right,
			top = top,
			w = 14,
			h = 14,
			rounded = 4,
			bg = "#162099",
			border = 1,
			border_color = "#a99dff38",
			ui.div {
				absolute = true,
				left = 4,
				top = 4,
				w = 6,
				h = 6,
				rounded = 999,
				bg = "#9ec5ff",
				shadow = { y = 0, blur = 8, color = "#9ec5ffe6" },
			},
		}
	end

	local function server_blade(label: string): Node
		local on = ui.computed(function(): number
			return if sync_server:get() then 1 else 0
		end)
		return ui.row {
			w_full = true,
			px = 9,
			py = 6,
			rounded = 7,
			items = "center",
			justify = "between",
			bg = "#ffffff0a",
			border = 1,
			border_color = function(): string
				return if sync_server:get() then "#a1bbff26" else "#ffffff0f"
			end,
			opacity = motion.tween(on, { from = 0.36, to = 1, duration = 450, ease = EASE_TO }),
			ui.text { label, font = "$font.mono", text_size = 10, color = "#dce6ffc9" },
			ui.div {
				w = 6,
				h = 6,
				rounded = 999,
				bg = function(): string
					return if sync_server:get() then "#5eead4" else "#ffffff2e"
				end,
				shadow = { y = 0, blur = 8, color = "#5eead4cc" },
			},
		}
	end

	local function laptop_card(
		host_name: string,
		role_label: string,
		wallpaper: string,
		icon_src: string,
		st: State<string>
	): Node
		local open_v = ui.computed(function(): number
			return if st:get() == "closed" then 0 else 1
		end)
		local fin_v = ui.computed(function(): number
			return if st:get() == "finished" then 1 else 0
		end)
		local load_v = ui.computed(function(): number
			return if st:get() == "finished" then 0 else 1
		end)

		return ui.overlay {
			w = 224,
			h = 148,
			-- Outer soft frame halo + connector pin
			ui.div {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				h = 122,
				rounded = 16,
				border = 1,
				border_color = "#ffffff1f",
				pointer_events = "none",
			},
			port_pin(105, nil, -7),
			-- Laptop screen + base
			ui.column {
				w_full = true,
				h_full = true,
				pt = 8,
				items = "center",
				justify = "end",
				-- Screen lid (opens smoothly upward from the hinge)
				ui.overlay {
					w = 204,
					h = motion.tween(open_v, { from = 18, to = 126, duration = 850, ease = EASE_TO }),
					rounded_tl = 9,
					rounded_tr = 9,
					bg = "#2a38ac",
					p = 3,
					pb = 0,
					overflow = "hidden",
					opacity = motion.tween(open_v, { from = 0.55, to = 1, duration = 500, ease = EASE_TO }),
					ui.overlay {
						w_full = true,
						h_full = true,
						rounded_tl = 6,
						rounded_tr = 6,
						bg = "#0b0c2b",
						overflow = "hidden",
						-- Wallpaper
						ui.image {
							src = `assets/art/{wallpaper}`,
							w_full = true,
							h_full = true,
							fit = "cover",
							opacity = motion.tween(fin_v, { from = 0, to = 1, duration = 600, ease = EASE_TO }),
						},
						-- Mini Cielon window sliding up on finished
						ui.column {
							absolute = true,
							left = 18,
							right = 18,
							top = 18,
							h = 88,
							rounded = 6,
							bg = "#080a1ce0",
							border = 1,
							border_color = "#ffffff29",
							p = 7,
							justify = "between",
							opacity = motion.tween(fin_v, { from = 0, to = 1, duration = 520, ease = EASE_TO }),
							y = motion.tween(fin_v, { from = 24, to = 0, duration = 520, ease = EASE_TO }),
							ui.row {
								w_full = true,
								items = "center",
								justify = "between",
								ui.row {
									gap = 5,
									items = "center",
									traffic_dots(4),
									ui.text { host_name, text_size = 8.5, weight = 600, color = "#ffffffcc" },
								},
								ui.text { role_label, font = "$font.mono", text_size = 7.5, color = "#5eead4" },
							},
							ui.column {
								w_full = true,
								gap = 5,
								ui.div { w_full = true, h = 4, rounded = 2, bg = "#b5ceff3d" },
								ui.div { w = 114, h = 4, rounded = 2, bg = "#5eead459" },
								ui.div { w = 82, h = 4, rounded = 2, bg = "#b5ceff30" },
							},
							ui.div {
								w_full = true,
								h = 13,
								rounded = 3,
								bg = "#ffffff10",
								border = 1,
								border_color = "#ffffff1a",
							},
						},
						-- Loading boot badge
						ui.overlay {
							absolute = true,
							left = 0,
							right = 0,
							top = 0,
							bottom = 0,
							bg = "#151738",
							opacity = motion.tween(load_v, { from = 0, to = 1, duration = 500, ease = EASE_TO }),
							pointer_events = "none",
							ui.row {
								w_full = true,
								h_full = true,
								items = "center",
								justify = "center",
								ui.overlay {
									w = 44,
									h = 44,
									rounded = 999,
									bg = "#0101234d",
									ui.div {
										absolute = true,
										left = 0,
										right = 0,
										top = 0,
										bottom = 0,
										bg_shader = SPINNER_SHADER,
										shader_clock = true,
									},
									ui.row {
										w_full = true,
										h_full = true,
										items = "center",
										justify = "center",
										ui.svg { src = `assets/icons/{icon_src}`, w = 18, h = 18, tint = "#ffffffd9" },
									},
								},
							},
						},
					},
				},
				-- Keyboard base
				ui.overlay {
					w_full = true,
					h = 10,
					rounded_tl = 2,
					rounded_tr = 2,
					rounded_bl = 10,
					rounded_br = 10,
					gradient = { angle = 180, stops = { "#6078e8", "#2a3cb0", "#192478" } },
					shadow = { y = 8, blur = 20, color = "#000430a6" },
					ui.div {
						absolute = true,
						top = 0,
						left = 95,
						w = 34,
						h = 3,
						rounded_bl = 4,
						rounded_br = 4,
						bg = "#0c103e73",
					},
				},
			},
		}
	end

	local phone_fin = ui.computed(function(): number
		return if sync_phone:get() == "finished" then 1 else 0
	end)
	local phone_load = ui.computed(function(): number
		return if sync_phone:get() == "finished" then 0 else 1
	end)
	local server_on = ui.computed(function(): number
		return if sync_server:get() then 1 else 0
	end)

	return ui.overlay {
		w_full = true,
		h_full = true,
		-- GPU circuit traces + traveling cyan-blue light pulses
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			bg_shader = CIRCUITS_SHADER,
			shader_clock = true,
			pointer_events = "none",
		},
		-- Top pulsing Cielon emblem (dead-center at x=494)
		ui.overlay {
			id = "sync-emblem",
			absolute = true,
			left = 468,
			top = 6,
			w = 52,
			h = 52,
			rounded = 15,
			gradient = { angle = 180, stops = { "#845cff73", "#2c3ec6b3" } },
			border = 1,
			border_color = "#ffffff3d",
			shadow = { y = 10, blur = 26, color = "#0a0c4499" },
			ui.row {
				w_full = true,
				h_full = true,
				items = "center",
				justify = "center",
				ui.image { src = "assets/art/cielon-app.webp", w = 38, h = 38, rounded = 10, fit = "cover" },
			},
		},
		-- Left Satellite Machine: ubuntu-box-02 headless Linux server
		ui.overlay {
			absolute = true,
			left = 34,
			top = 116,
			w = 204,
			h = 140,
			rounded = 16,
			gradient = { angle = 180, stops = { "#101642db", "#090c24f0" } },
			border = 1,
			border_color = function(): string
				return if sync_server:get() then "#679bff57" else "#a1bbff29"
			end,
			shadow = { y = 20, blur = 40, color = "#02041cc2" },
			port_pin(nil, -7, 63),
			ui.column {
				w_full = true,
				h_full = true,
				p = 12,
				justify = "between",
				ui.column {
					w_full = true,
					gap = 7,
					ui.row {
						w_full = true,
						items = "center",
						justify = "between",
						ui.text { "ubuntu-box-02", font = "$font.mono", text_size = 10.5, color = "#d6e2ffd1" },
						ui.div {
							px = 6,
							py = 1,
							rounded = 999,
							bg = "#5eead41f",
							border = 1,
							border_color = "#5eead447",
							opacity = motion.tween(server_on, { from = 0, to = 1, duration = 420, ease = EASE_TO }),
							ui.text { "online", font = "$font.mono", text_size = 9.5, color = "#5eead4" },
						},
					},
					ui.div { w_full = true, h = 1, bg = "#ffffff14" },
				},
				ui.column {
					w_full = true,
					gap = 6,
					server_blade("cielon-engine"),
					server_blade("claude-code"),
					server_blade("codex-worker"),
				},
			},
		},
		-- Central Cielon Sync Hub (320x168 at x=334, y=102)
		ui.overlay {
			absolute = true,
			left = 334,
			top = 102,
			w = 320,
			h = 168,
			rounded = 28,
			border = 1,
			border_color = "#ffffff1f",
			backdrop_blur = 8,
			ui.overlay {
				absolute = true,
				left = 7,
				right = 7,
				top = 7,
				bottom = 7,
				rounded = 21,
				bg = "#9abcff14",
				border = 1,
				border_color = "#a1bbff14",
				shadow = { y = 24, blur = 32, color = "#00002c42" },
				-- Orbiting 6s conic rim light + outer halo
				ui.div {
					absolute = true,
					left = 3,
					right = 3,
					top = 3,
					bottom = 3,
					bg_shader = RIM_ORBIT_SHADER,
					shader_clock = true,
					shader_params = { { 15, 3.0, 6.0, 0.0 }, { 7.0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
				},
				-- Inner core chamber
				ui.overlay {
					absolute = true,
					left = 10,
					right = 10,
					top = 10,
					bottom = 10,
					rounded = 12,
					bg = "#9abcff0a",
					border = 1,
					border_color = "#a1bbff1a",
					overflow = "hidden",
					ui.div {
						absolute = true,
						left = 0,
						right = 0,
						top = 0,
						bottom = 0,
						bg_shader = DOT_MATRIX_SHADER,
						shader_clock = true,
					},
					ui.div { id = "hub-core-1", absolute = true, top = 18, right = 34, w = 12, h = 12, rounded = 999, bg = "#9abcff26", border = 1, border_color = "#a1bbff40", shadow = { y = 0, blur = 10, color = "#679bff66" } },
					ui.div { id = "hub-core-2", absolute = true, top = 72, left = 28, w = 12, h = 12, rounded = 999, bg = "#9abcff26", border = 1, border_color = "#a1bbff40", shadow = { y = 0, blur = 10, color = "#679bff66" } },
					ui.div { id = "hub-core-3", absolute = true, bottom = 18, right = 64, w = 12, h = 12, rounded = 999, bg = "#9abcff26", border = 1, border_color = "#a1bbff40", shadow = { y = 0, blur = 10, color = "#679bff66" } },
					ui.row {
						w_full = true,
						h_full = true,
						items = "center",
						justify = "center",
						ui.svg { src = "assets/icons/zeron-mark.svg", w = 62, h = 62, tint = "#e6eeffc4" },
					},
				},
			},
		},
		-- Right Satellite Machine: iPhone Live Companion (x=804, y=102)
		ui.overlay {
			absolute = true,
			left = 804,
			top = 102,
			w = 106,
			h = 168,
			rounded = 21,
			gradient = { angle = 180, stops = { "#3246c6", "#1a247a" } },
			p = 4,
			shadow = { y = 20, blur = 40, color = "#02041ed1" },
			port_pin(-7, nil, 77),
			ui.overlay {
				w_full = true,
				h_full = true,
				rounded = 17,
				bg = "#0b0c2b",
				overflow = "hidden",
				ui.image {
					src = "assets/art/cielon-sky.webp",
					w_full = true,
					h_full = true,
					fit = "cover",
					opacity = motion.tween(phone_fin, { from = 0, to = 1, duration = 600, ease = EASE_TO }),
				},
				ui.div {
					absolute = true,
					top = 5,
					left = 34,
					w = 30,
					h = 6,
					rounded = 999,
					bg = "#050615",
				},
				ui.column {
					absolute = true,
					left = 7,
					right = 7,
					top = 20,
					bottom = 9,
					rounded = 10,
					bg = "#080b1edb",
					border = 1,
					border_color = "#ffffff29",
					p = 7,
					justify = "between",
					opacity = motion.tween(phone_fin, { from = 0, to = 1, duration = 500, ease = EASE_TO }),
					y = motion.tween(phone_fin, { from = 16, to = 0, duration = 500, ease = EASE_TO }),
					ui.column {
						gap = 2,
						ui.text { "iPhone · Live", text_size = 8.5, weight = 600, color = "#ffffffdb" },
						ui.text { "Synced", text_size = 7.5, color = "#5eead4" },
					},
					ui.column {
						w_full = true,
						gap = 5,
						ui.div { w_full = true, h = 4, rounded = 2, bg = "#b5ceff3d" },
						ui.div { w = 52, h = 4, rounded = 2, bg = "#5eead461" },
						ui.div { w = 64, h = 4, rounded = 2, bg = "#b5ceff30" },
					},
					ui.div {
						w_full = true,
						h = 13,
						rounded = 999,
						bg = "#ffffff14",
						border = 1,
						border_color = "#ffffff1f",
					},
				},
				-- Loading cover
				ui.overlay {
					absolute = true,
					left = 0,
					right = 0,
					top = 0,
					bottom = 0,
					bg = "#151738",
					opacity = motion.tween(phone_load, { from = 0, to = 1, duration = 500, ease = EASE_TO }),
					pointer_events = "none",
					ui.row {
						w_full = true,
						h_full = true,
						items = "center",
						justify = "center",
						ui.overlay {
							w = 40,
							h = 40,
							rounded = 999,
							bg = "#0101234d",
							ui.div {
								absolute = true,
								left = 0,
								right = 0,
								top = 0,
								bottom = 0,
								bg_shader = SPINNER_SHADER,
								shader_clock = true,
							},
							ui.row {
								w_full = true,
								h_full = true,
								items = "center",
								justify = "center",
								ui.svg { src = "assets/icons/zeron-mark.svg", w = 16, h = 16, tint = "#ffffffd9" },
							},
						},
					},
				},
			},
		},
		-- Bottom 3 Laptops Row (centers at x=210, x=494, x=778 -> left=98, gap=60)
		ui.row {
			absolute = true,
			left = 0,
			right = 0,
			bottom = 16,
			justify = "center",
			gap = 60,
			laptop_card("macbook-pro", "Driver", "plate-3-sunrise.jpg", "ui/laptop.svg", sync_mac),
			laptop_card("win-teammate", "Viewer", "plate-1-night.jpg", "ui/monitor.svg", sync_win),
			laptop_card("linux-dev", "Synced", "plate-2-bluehour.jpg", "ui/remote-server.svg", sync_linux),
		},
	}
end

-- =====================================================================
-- ARROW SHIFT BUTTON (Details Vault: vault:button-05)
-- Preserves separate .glass vertical compression (0.955 hover / 0.93 press),
-- hsla(240,6%,32%,0.383) -> hsla(240,25%,5%,0.36) fill, 6px backdrop blur,
-- no border/shadow, 620ms cubic-bezier(0.2,1,0.25,1), and 80ms arrow lag.
-- =====================================================================

local function build_arrow_shift_cta(label: any, on_click: () -> ()): Node
	local cta_hovered = ui.state("cta_hovered", false)
	local cta_focused = ui.state("cta_focused", false)
	local cta_pressed = ui.state("cta_pressed", false)
	cta_hovered:set(false)
	cta_focused:set(false)
	cta_pressed:set(false)

	local glass_ref = ui.ref()
	local content_ref = ui.ref()
	local copy_ref = ui.ref()
	local lead_ref = ui.ref()
	local trail_ref = ui.ref()

	local lead_rest_x = -(BTN_ARROW_W + BTN_EDGE + BTN_BLEED)
	local trail_exit_x = BTN_ARROW_W + BTN_EDGE

	local cta_active = ui.computed(function(): boolean
		local h = cta_hovered:get() :: boolean
		local f = cta_focused:get() :: boolean
		return h or f
	end)

	local glass_anim: Animation? = nil
	local copy_anim: Animation? = nil
	local lead_anim: Animation? = nil
	local trail_anim: Animation? = nil
	local press_content_anim: Animation? = nil

	local function cancel_anim(a: Animation?): nil
		if a then
			a:cancel()
		end
		return nil
	end

	local prev_active = false
	ui.effect(function()
		local active = cta_active:get() :: boolean
		if active == prev_active then
			return
		end
		prev_active = active
		local dur = motion.ms(BTN_TIME)
		local lag = motion.ms(BTN_LAG)
		local g = glass_ref:peek()
		local c = copy_ref:peek()
		local la = lead_ref:peek()
		local ta = trail_ref:peek()
		glass_anim = cancel_anim(glass_anim)
		copy_anim = cancel_anim(copy_anim)
		lead_anim = cancel_anim(lead_anim)
		trail_anim = cancel_anim(trail_anim)
		if g then
			glass_anim = anime.animate(g, {
				scaleY = if active then 0.955 else 1,
				duration = dur,
				ease = EASE_BTN,
			})
		end
		if c then
			copy_anim = anime.animate(c, {
				x = if active then BTN_COPY_TRAVEL else 0,
				duration = dur,
				ease = EASE_BTN,
			})
		end
		if la then
			lead_anim = anime.animate(la, {
				x = if active then 0 else lead_rest_x,
				delay = if active then lag else 0,
				duration = dur,
				ease = EASE_BTN,
			})
		end
		if ta then
			trail_anim = anime.animate(ta, {
				x = if active then trail_exit_x else 0,
				delay = if active then 0 else lag,
				duration = dur,
				ease = EASE_BTN,
			})
		end
	end)

	local function apply_press()
		cta_pressed:set(true)
		local dur = motion.ms(BTN_PRESS)
		local g = glass_ref:peek()
		local ct = content_ref:peek()
		glass_anim = cancel_anim(glass_anim)
		press_content_anim = cancel_anim(press_content_anim)
		if g then
			glass_anim = anime.animate(g, { scaleY = 0.93, duration = dur, ease = EASE_BTN })
		end
		if ct then
			press_content_anim = anime.animate(ct, { x = 2, duration = dur, ease = EASE_BTN })
		end
		ui.after(BTN_PRESS, function()
			cta_pressed:set(false)
			local g2 = glass_ref:peek()
			local ct2 = content_ref:peek()
			glass_anim = cancel_anim(glass_anim)
			press_content_anim = cancel_anim(press_content_anim)
			if g2 then
				glass_anim = anime.animate(g2, {
					scaleY = if cta_active:peek() then 0.955 else 1,
					duration = dur,
					ease = EASE_BTN,
				})
			end
			if ct2 then
				press_content_anim = anime.animate(ct2, { x = 0, duration = dur, ease = EASE_BTN })
			end
		end)
	end

	local glass_active_num = ui.computed(function(): number
		return if cta_active:get() then 1 else 0
	end)

	return ui.overlay {
		id = "cta",
		role = "button",
		focusable = true,
		rounded = 999,
		cursor = "pointer",
		on_hover = function(inside: boolean)
			cta_hovered:set(inside)
		end,
		on_focus = function()
			cta_focused:set(true)
		end,
		on_blur = function()
			cta_focused:set(false)
		end,
		on_key = function(e)
			if e.key == "Enter" or e.key == " " then
				apply_press()
				on_click()
				return true
			end
			return false
		end,
		on_press = apply_press,
		on_click = on_click,
		-- Independent .glass surface (no border, no box shadow, 6px blur, scales vertically alone)
		ui.div {
			id = "cta-glass",
			ref = glass_ref,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			rounded = 999,
			bg = motion.tween(glass_active_num, {
				from = "#4d4d5762",
				to = "#0a0a105c",
				duration = BTN_TIME,
				ease = EASE_BTN,
			}),
			backdrop_blur = 6,
			pointer_events = "none",
		},
		-- Clipped .content wrapper holding shifting label + leading/trailing arrows
		ui.overlay {
			id = "cta-content",
			ref = content_ref,
			rounded = 999,
			overflow = "hidden",
			pointer_events = "none",
			pt = 9,
			pb = 9,
			pl = BTN_EDGE,
			pr = BTN_EDGE + BTN_ARROW_W + BTN_ARROW_GAP,
			-- Leading arrow (starts beyond left clipped edge, enters after 80ms lag on hover)
			ui.row {
				id = "cta-arrow-lead",
				ref = lead_ref,
				absolute = true,
				left = BTN_EDGE,
				top = 0,
				bottom = 0,
				w = BTN_ARROW_W,
				x = lead_rest_x,
				items = "center",
				justify = "center",
				pointer_events = "none",
				ui.svg { src = "assets/icons/ui/arrow-right.svg", w = 15, h = 15, tint = "#ffffff" },
			},
			-- Shifting label (.copy)
			ui.div {
				id = "cta-copy",
				ref = copy_ref,
				ui.text {
					label,
					text_size = 15,
					weight = 500,
					line_height = 22,
					color = "#ffffff",
				},
			},
			-- Trailing arrow (exits right immediately on hover, returns after 80ms lag on leave)
			ui.row {
				id = "cta-arrow-trail",
				ref = trail_ref,
				absolute = true,
				right = BTN_EDGE,
				top = 0,
				bottom = 0,
				w = BTN_ARROW_W,
				x = 0,
				items = "center",
				justify = "center",
				pointer_events = "none",
				ui.svg { src = "assets/icons/ui/arrow-right.svg", w = 15, h = 15, tint = "#ffffff" },
			},
		},
	}
end

-- =====================================================================
-- BOTTOM DOCK TABS + STAGE SHELL
-- =====================================================================

type TabSpec = {
	id: string,
	icon: string,
	title: string,
	body: string,
}

local TABS: { TabSpec } = {
	{ id = "tab-agents", icon = "ui/terminal.svg", title = "intro.tabs.agents_title", body = "intro.tabs.agents_body" },
	{ id = "tab-review", icon = "ui/shield-check.svg", title = "intro.tabs.review_title", body = "intro.tabs.review_body" },
	{ id = "tab-sync", icon = "ui/sun.svg", title = "intro.tabs.sync_title", body = "intro.tabs.sync_body" },
}

local function dock_tab(i: number, tab: TabSpec): Node
	local is_active = ui.computed(function(): boolean
		return (active_tab:get() :: number) == i
	end)
	local tab_lit = ui.computed(function(): number
		if is_active:get() then
			return 1
		elseif (hover_tab:get() :: number) == i then
			return 0.72
		end
		return 0
	end)

	return ui.row {
		id = tab.id,
		w = 328,
		shrink = 0,
		px = 20,
		py = 16,
		gap = 14,
		items = "start",
		cursor = "pointer",
		on_click = function()
			select_tab(i)
		end,
		on_hover = function(inside: boolean)
			if inside then
				hover_tab:set(i)
			elseif hover_tab:peek() == i then
				hover_tab:set(0)
			end
		end,
		-- Luminous glass icon pill
		ui.overlay {
			px = 14,
			py = 8,
			shrink = 0,
			rounded = 999,
			border = 1,
			border_color = function(): string
				return if is_active:get() then "#ffffff2b" else "#ffffff14"
			end,
			bg = function(): string
				return if is_active:get() then "#ffffff1c" else "#ffffff05"
			end,
			inset_shadow = { y = 1, color = "#ffffff21" },
			ui.svg {
				src = `assets/icons/{tab.icon}`,
				w = 18,
				h = 18,
				tint = "#ffffff",
				opacity = motion.tween(tab_lit, { from = 0.48, to = 1, duration = 280, ease = EASE_TO }),
			},
		},
		-- Copy
		ui.column {
			grow = 1,
			min_w = 0,
			gap = 3,
			opacity = motion.tween(tab_lit, { from = 0.48, to = 1, duration = 280, ease = EASE_TO }),
			ui.text {
				ui.t(tab.title),
				text_size = 14,
				weight = 600,
				line_height = 20,
				color = "#ffffff",
			},
			ui.text {
				ui.t(tab.body),
				text_size = 13,
				line_height = 19,
				color = "#cad6f8b8",
				wrap = true,
			},
		},
	}
end

local dock_children: { Node } = {}
for i, tab in TABS do
	if i > 1 then
		table.insert(
			dock_children,
			ui.div {
				w = 1,
				my = 16,
				shrink = 0,
				bg = "#ffffff14",
			}
		)
	end
	table.insert(dock_children, dock_tab(i, tab))
end

local function scene_layer(index: number, content: Node): Node
	local shown = ui.computed(function(): number
		return if (active_tab:get() :: number) == index then 1 else 0
	end)
	return ui.overlay {
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		opacity = motion.tween(shown, { from = 0, to = 1, duration = 600, ease = EASE_TO }),
		pointer_events = function(): string
			return if (active_tab:get() :: number) == index then "auto" else "none"
		end,
		content,
	}
end

local chrome_visible = ui.computed(function(): number
	return if (active_tab:get() :: number) == 3 then 0 else 1
end)

local menus_visible = ui.computed(function(): number
	return if (active_tab:get() :: number) == 2 then 1 else 0
end)

local stage_node = ui.overlay {
	id = "stage",
	w = STAGE_W,
	h = STAGE_H,
	rounded = 20,
	border = 1,
	border_color = function(): string
		return if (active_tab:get() :: number) == 3 then "#00000000" else "#ffffff1a"
	end,
	scene_layer(1, build_terminal_scene()),
	scene_layer(2, build_review_scene()),
	scene_layer(3, build_sync_scene()),
	-- Stage desktop chrome bar (visible for Scenes 1 & 2, fades out on Scene 3)
	ui.row {
		absolute = true,
		left = 20,
		right = 20,
		top = 11,
		items = "center",
		justify = "between",
		pointer_events = "none",
		opacity = motion.tween(chrome_visible, { from = 0, to = 1, duration = 450, ease = EASE_TO }),
		ui.row {
			gap = 14,
			items = "center",
			ui.row {
				gap = 7,
				items = "center",
				ui.svg { src = "assets/icons/zeron-mark.svg", w = 14, h = 14, tint = "#ffffffdb" },
				ui.text { "Cielon", text_size = 12, weight = 600, color = "#ffffffd6" },
			},
			ui.row {
				gap = 13,
				items = "center",
				opacity = motion.tween(menus_visible, { from = 0, to = 1, duration = 420, ease = EASE_TO }),
				ui.text { "File", text_size = 12, color = "#ffffffad" },
				ui.text { "Edit", text_size = 12, color = "#ffffffad" },
				ui.text { "View", text_size = 12, color = "#ffffffad" },
				ui.text { "Session", text_size = 12, color = "#ffffffad" },
				ui.text { "Window", text_size = 12, color = "#ffffffad" },
			},
		},
		ui.text { "Thu 17 Dec 09:41", text_size = 12, color = "#ffffff85" },
	},
}

-- =====================================================================
-- ONBOARDING HANDOFF REPLICA SHEET + START LIFECYCLE
-- =====================================================================

local sheet = ui.column {
	id = "sheet",
	absolute = true,
	left = -100000,
	top = 0,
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
	layer_params = decode.params,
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

local function boot_intro()
	if started then
		return
	end
	started = true
	stage_all(function()
		if leaving then
			return
		end
		anime.animate("#scenery", { opacity = { 0, 1 }, duration = motion.ms(320), ease = "outQuad" })
		if not motion.reduced_now() then
			-- Subtle 2.25s breathing emblem + 1.5s staggered Sync Hub core pulses
			anime.animate("#sync-emblem", {
				scale = { 1, 1.03 },
				duration = 1125,
				alternate = true,
				loop = true,
				ease = "inOutSine",
			})
			anime.animate("#hub-core-1", {
				scale = { 1, 1.16 },
				duration = 750,
				delay = 0,
				alternate = true,
				loop = true,
				ease = "inOutSine",
			})
			anime.animate("#hub-core-2", {
				scale = { 1, 1.16 },
				duration = 750,
				delay = 450,
				alternate = true,
				loop = true,
				ease = "inOutSine",
			})
			anime.animate("#hub-core-3", {
				scale = { 1, 1.16 },
				duration = 750,
				delay = 900,
				alternate = true,
				loop = true,
				ease = "inOutSine",
			})
		end
		select_tab(1)
		ui.after(motion.ms(220), function()
			if not leaving then
				ui.invoke("interactive")
			end
		end)
		if not prepares_hidden then
			ui.after(1200, prepare)
		end
	end)
end

-- Fallback boot for headless TestApp runs where on_resize is not emitted after initial sizing
ui.after(0, boot_intro)

return ui.overlay {
	id = "intro",
	w_full = true,
	h_full = true,
	on_key = function(e)
		if e.key == "Escape" then
			leave()
			return true
		elseif e.key == "1" then
			select_tab(1)
			return true
		elseif e.key == "2" then
			select_tab(2)
			return true
		elseif e.key == "3" then
			select_tab(3)
			return true
		elseif e.key == "ArrowRight" then
			select_tab(((active_tab:peek() :: number) % 3) + 1)
			return true
		elseif e.key == "ArrowLeft" then
			select_tab((((active_tab:peek() :: number) + 1) % 3) + 1)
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
	ui.overlay {
		id = "portal",
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		-- Live scenery snapshotted for decode.collapse handoff
		ui.overlay {
			id = "scenery",
			ref = scenery,
			opacity = 0,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			ui.div {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				bg_shader = BACKDROP_SHADER,
			},
			ui.column {
				w_full = true,
				h_full = true,
				items = "center",
				justify = "center",
				px = 24,
				ui.column {
					w = STAGE_W,
					items = "center",
					scale = layout_scale,
					-- Quiet first-launch top brand strip + Vault Arrow Shift CTA
					ui.row {
						w = STAGE_W,
						h = 44,
						mb = 18,
						items = "center",
						justify = "between",
						ui.row {
							gap = 12,
							items = "center",
							ui.svg { src = "assets/icons/zeron-mark.svg", w = 24, h = 24, tint = "#f4f1ea" },
							ui.text { "Cielon", text_size = 17, weight = 600, letter_spacing = -0.3, color = "#ffffff" },
							ui.div { w = 1, h = 16, bg = "#ffffff24" },
							ui.text { ui.t("intro.tagline"), text_size = 13.5, color = "#cad6f899" },
						},
						build_arrow_shift_cta(ui.t("intro.get_started") :: any, leave),
					},
					-- 1. Live animated stage (top)
					stage_node,
					-- 2. Glowing cumulative progress seam
					ui.overlay {
						w = PROGRESS_W,
						h = 2,
						mt = 22,
						mb = 16,
						bg = "#ffffff1a",
						ui.div {
							id = "progress-bar",
							absolute = true,
							left = 0,
							top = 0,
							bottom = 0,
							w = function(): number
								return progress_px:get() :: number
							end,
							bg = "#ffffffeb",
							shadow = { y = 0, blur = 14, color = "#ffffffb8" },
						},
					},
					-- 3. Frosted Bottom Dock selector bar with sliding luminous active highlight
					ui.overlay {
						id = "bottom-dock",
						w = STAGE_W,
						rounded = 18,
						bg = "#080c2e6b",
						backdrop_blur = 14,
						border = 1,
						border_color = "#ffffff14",
						overflow = "hidden",
						-- Sliding active segment wash + subtle top edge sheen
						ui.overlay {
							id = "dock-active-glow",
							absolute = true,
							top = 4,
							bottom = 4,
							left = 4,
							w = 320,
							x = motion.tween(
								ui.computed(function(): number
									return ((active_tab:get() :: number) - 1) / 2
								end),
								{
									from = 0,
									to = 658,
									duration = 450,
									ease = EASE_TO,
								}
							),
							rounded = 14,
							gradient = { angle = 180, stops = { "#9abcff17", "#679bff08" } },
							border = 1,
							border_color = "#a1bbff1f",
							pointer_events = "none",
							ui.div {
								absolute = true,
								top = 0,
								left = 24,
								right = 24,
								h = 1,
								bg = "#b5ecfe59",
							},
						},
						ui.row {
							w_full = true,
							table.unpack(dock_children),
						},
					},
				},
			},
		},
		-- Frozen snapshot for decode.collapse into onboarding rect
		ui.show(
			function()
				return frozen:get() ~= ""
			end,
			ui.overlay {
				id = "frozen",
				opacity = 0.01,
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				layer_shader = decode.collapse,
				layer_params = decode.collapse_params,
				ui.image { src = frozen, w_full = true, h_full = true, fit = "fill", decode = "sync" },
			}
		),
		sheet,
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
			ui.overlay {
				w = 2,
				h = 2,
				layer_shader = decode.collapse,
				layer_params = decode.collapse_params,
				ui.div { w = 2, h = 2, bg = "#00000001" },
			},
			ui.div { absolute = true, w = 2, h = 2, bg = "#00000001", backdrop_blur = "$zeron.scene.pill.blur" },
			ui.div { absolute = true, w = 2, h = 2, blur = 2, opacity = 0.01, ui.div { w = 2, h = 2, bg = "#000000" } },
			ui.div { absolute = true, w = 2, h = 2, bg = "#00000001", shadow = { y = 2, blur = 4, color = "#00000002" } },
		}
	),
}
