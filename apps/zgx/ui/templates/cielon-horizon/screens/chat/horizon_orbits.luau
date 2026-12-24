-- The Observatory's instrument and its chart share an origin at the center
-- of the fleet's projected orbit. The portrait is a normal image under a transparent lens.
local HorizonArc = require("@app/screens/chat/horizon_arc")
local motion = require("@ds/motion")

local M = {}

local COMMON = [[
const TAU = 6.28318530718;

fn light_theme(ink: vec3<f32>) -> f32 {
	return step(dot(ink, vec3(0.2126, 0.7152, 0.0722)), 0.5);
}

// Accumulate premultiplied light. The fill API expects straight alpha.
fn paint(base: vec4<f32>, rgb: vec3<f32>, amount: f32) -> vec4<f32> {
	return mix(base, vec4(rgb, 1.), clamp(amount, 0., 1.));
}

fn straight(c: vec4<f32>) -> vec4<f32> {
	return vec4(clamp(c.rgb / max(0.0001, c.a), vec3(0.), vec3(1.)), c.a);
}
]]

-- The chart has no idle clock. A one-shot shaderTime tween uses its whole
-- part for the current directed edge (1..64) or fleet arrival (65), and
-- its fractional part for progress. Integer values always render at rest.
M.chart = ui.shader(COMMON .. [[
fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p - input.size * 0.5;
	let light = light_theme(input.params[1].rgb);
	let signal = input.params[0].rgb;
	let send = input.params[0].w;
	let event = i32(input.time);
	let progress = fract(input.time);
	let success = mix(vec3(0.50, 0.96, 0.80), vec3(0.04, 0.57, 0.45), light);
	let ink = mix(vec3(0.53, 0.74, 1.), vec3(0.13, 0.29, 0.52), light);
	let radii = max(input.params[2].xy, vec2(1.));
	let unit = max(radii.x, radii.y);
	let q = p / radii;
	let radius = length(q);
	let falloff = 1. - smoothstep(0.54, 1.42, radius);
	let edge = smoothstep(0., 0.16, 1. - max(abs(p.x) * 2. / input.size.x, abs(p.y) * 2. / input.size.y));
	let haze = exp(-dot(q,q) * 4.) * mix(0.19, 0.115, light);
	var c = paint(vec4(0.), signal, haze);

	// Fine engraved parallels, with longer divisions every thirty degrees.
	let local_scale = max(1., length(p) / max(0.01, radius));
	let d = abs(radius - 1.) * local_scale;
	let angle = atan2(q.y, q.x) / TAU;
	let a = angle * 120.;
	let major = step(abs(a * 0.1 - round(a * 0.1)), 0.05);
	let tick = abs(a - round(a)) * TAU * unit / 120.;
	let mark = (1. - smoothstep(0.25, 1., tick)) * (1. - smoothstep(3. + major * 5., 4. + major * 5., d));
	let dial = (1. - smoothstep(0.1, 1.1, d)) * 0.38 + mark * 0.36;
	let inner = (1. - smoothstep(0.1, 1.1, abs(radius - 0.64)*local_scale)) * 0.13;
	c = paint(c, mix(ink, signal, 0.36), dial + inner);
	// A line per visible chat. Bearing is measured from the front of the ellipse.
	let count = input.params[2].z;
	if count > 0. && radius < 1. {
		let heading = atan2(q.x, q.y);
		let sector = (heading - input.params[2].w) * count / TAU;
		let ray = abs(sector - round(sector)) * TAU * length(p) / count;
		let dots = 1. - smoothstep(0.08, 0.19, abs(fract(length(p) / 7.) - 0.5));
		let weight = (1. - smoothstep(0.2, 1.1, ray)) * smoothstep(0.21, 0.5, radius);
		c = paint(c, ink, weight * dots * 0.36);
		if event == 65 && progress > 0. {
			let along = (radius - mix(1., 0.16, smoothstep(0., 0.66, progress))) * local_scale;
			let bead = exp(-0.033 * (ray*ray + along*along));
			let tail = exp(-max(0., along) / 22.) * step(0., along) * exp(-ray*ray);
			let power = smoothstep(0., 0.16, progress) * (1. - smoothstep(0.41, 0.65, progress));
			c = paint(c, success, (bead + 0.62 * tail) * power);
		}
	}
	if event == 65 && progress > 0. {
		let flash = smoothstep(0.3, 0.6, progress) * (1. - smoothstep(0.6, 1., progress));
		c = paint(c, mix(signal, success, 0.68), exp(-dot(q,q) * 6.) * flash * 0.48);
	}

	// Two source masks per component, one destination bit per seat. Only
	// draw real dependency edges. The arc bends inward on longer handoffs.
	if radius > 0.53 && radius < 1.04 && count > 1. && any(input.params[3] > vec4(0.)) {
		let sector = (atan2(q.x, q.y) - input.params[2].w) / TAU;
		var link = 0.;
		var pulse = 0.;
		for (var i = 0; i < i32(count); i++) {
			let bits = (u32(input.params[3][i/2]) >> u32((i%2)*8)) & 255u;
			if bits == 0u { continue; }
			for (var j = 0; j < i32(count); j++) {
				if (bits & (1u << u32(j))) == 0u { continue; }
				let raw = f32(j-i) / count;
				let arc = raw - round(raw);
				let offset = sector - f32(i) / count;
				let f = (offset - round(offset)) / arc;
				if f < 0. || f > 1. { continue; }
				let inset = smoothstep(0., 0.5, abs(arc)) * 0.35;
				let across = (radius - 1. + 4. * inset * f * (1. - f)) * local_scale;
				let along = (f - 0.5) * abs(arc) * TAU * local_scale;
				let arrow = max(abs(abs(across) + along * 0.63), abs(along + 3.) - 3.);
				let distance_to_edge = min(abs(across), arrow);
				link = max(link, 1. - smoothstep(0.14, 1.24, distance_to_edge));
				if progress > 0. && event == 1 + 8*i + j {
					let lag = (progress - f) * abs(arc) * TAU * local_scale;
					let rr = lag*lag + across*across;
					let head = 1. - smoothstep(5., 14., rr);
					let tail = exp(-max(0., lag) / 21.) * step(0., lag) * exp(-across*across);
					pulse = (head + 0.62 * exp(-rr / 62.) + tail)
						* smoothstep(0., 0.1, progress) * (1. - smoothstep(0.9, 1., progress));
				}
			}
		}
		c = paint(c, mix(ink, signal, 0.25), 0.74 * link);
		c = paint(c, success, pulse);
	}

	// A single star per cell, anchored to the instrument as the pane resizes.
	let cell = floor(p / 49.);
	let seed = fract(vec3(cell.xyx) * vec3(0.1031, 0.1030, 0.0973));
	let h = seed + dot(seed, seed.yzx + 33.33);
	let rnd = fract((h.xxy + h.yzz) * h.zyx);
	let delta = p - (cell + 0.12 + 0.76 * rnd.xy) * 49.;
	let star = 1. - smoothstep(0.1, 0.8 + rnd.z * rnd.z, length(delta));
	c = paint(c, ink, star * (0.13 + 0.31 * rnd.z) * falloff);

	if send > 0. && send < 1. {
		let wave = length(p) - mix(52., unit * 1.2, 1. - (1. - send) * (1. - send));
		let front = exp(-abs(wave) * 0.74) + 0.23 * exp(-abs(wave) * 0.055);
		c = paint(c, mix(signal, ink, 0.24), front * (1. - send) * smoothstep(0., 0.08, send));
	}
	return straight(c * edge);
}
]])

-- The hub uses a 256-point design space. Inverse-project each circular
-- orbit onto its own plane, so the edge stays smooth at any pixel density.
M.instrument = ui.shader(COMMON .. HorizonArc.POLARIS .. [[
struct Orbit {
	color: vec4<f32>,
	z: f32,
}

fn metal(n: vec3<f32>, tint: vec3<f32>) -> vec3<f32> {
	let key = normalize(vec3(-0.48, -0.68, 0.57));
	let ray = reflect(vec3(0., 0., -1.), n);
	let light = dot(ray, key);
	let strip = exp(-18. * (light - 0.32) * (light - 0.32));
	let spec = pow(max(0., light), 6.) + 0.53 * pow(max(0., -light), 9.);
	return tint * (0.27 + 0.68 * smoothstep(-0.62, 0.8, light) + 0.22 * strip)
		+ vec3(0.92, 0.96, 1.) * (spec + 0.26 * strip);
}

fn orbit(p: vec2<f32>, r: f32, tilt: f32, roll: f32, phase: f32,
	width: f32, tint: vec3<f32>, power: f32, aa: f32, direction: f32) -> Orbit {
	let x = vec2(cos(roll), sin(roll));
	let y = vec2(-x.y, x.x);
	let local = vec2(dot(p, x), dot(p, y) / tilt);
	let radial = local / max(length(local), 0.001);
	let grad = x * radial.x + y * (radial.y / tilt);
	let d = (length(local) - r) / max(length(grad), 0.001);
	let z = radial.y * sqrt(1. - tilt * tilt);
	let near = z * 0.5 + 0.5;
	let half_w = width * (0.74 + 0.5 * near);
	let bead = vec2(cos(phase), direction * sin(phase));
	let dp = p - r * (x * bead.x + y * (bead.y * tilt));
	let bead_d = length(dp);
	let bead_r = width * 2.75 * (1. + 0.24 * bead.y);
	let dist = length(p);
	var c = vec4(0.);
	if abs(d) < half_w + 7. {
		// Interpolate the normal across the band like a polished round wire.
		let f = clamp(d / (half_w + 0.35 * aa), -0.84, 0.84);
		let n = vec3(grad * f / max(length(grad), 0.001), sqrt(max(0., 1. - f*f)));
		let edge = 1. - smoothstep(half_w - aa, half_w + aa, abs(d));
		let reflection = metal(n, tint);
		let along = dot(radial, bead);
		let trail = pow(max(along, 0.), 6.) * step(0., direction * (radial.x * bead.y - radial.y * bead.x));
		let gleam = trail * power;
		let rail = mix(reflection, tint + vec3(0.25), gleam);
		c = paint(c, tint, exp(-abs(d) * 0.55) * gleam * 0.56);
		c = paint(c, rail, edge * (0.59 + near * 0.41));
	}
	if bead_d < bead_r * 3. {
		let uv = dp / bead_r;
		let n = vec3(uv, sqrt(max(0., 1. - dot(uv, uv))));
		let shine = pow(max(0., dot(n, vec3(-0.37, -0.53, 0.76))), 24.);
		let shade = tint * (0.32 + 0.82 * n.z - n.y * 0.19) + 0.18 * pow(1. - n.z, 3.);
		c = paint(c, tint, exp(-dot(uv,uv) * 0.45) * (0.36 + power * 0.42));
		c = paint(c, shade + vec3(shine), 1. - smoothstep(bead_r - aa, bead_r + aa, bead_d));
	}
	// Far arcs disappear behind the lens, near arcs pass over the bezel.
	let depth = z * r;
	if depth < 0. {
		c *= smoothstep(50. - aa, 51. + aa, dist);
	}
	return Orbit(c, depth);
}

fn above(a: Orbit, b: Orbit) -> Orbit {
	if a.z > b.z { return a; }
	return b;
}

fn below(a: Orbit, b: Orbit) -> Orbit {
	if a.z > b.z { return b; }
	return a;
}

fn fill(input: FillInput) -> vec4<f32> {
	let scale = input.size.x / 256.;
	let p = (input.p - input.size * 0.5) / scale;
	let aa = 0.76 / (input.scale * scale);
	let dist = length(p);
	let light = light_theme(input.params[1].rgb);
	let working = input.params[0].w;
	let hover = input.params[2].x;
	let alert = input.params[2].y;
	let opening = input.params[2].z;
	let send = input.params[2].w;
	let t = input.time * TAU / 36.;
	let breath = 0.5 + 0.5 * sin(t * 8.);
	let flash = sin(send * 3.14159265);
	let power = min(1., 0.28 + 0.42 * working + 0.32 * hover + flash);
	let tint = mix(input.params[0].rgb, vec3(1., 0.59, 0.12), alert);
	// When there are workers, the portrait stays still. The large animated
	// instrument is reserved for a Navigator waiting for its first assignment.
	if input.params[3].x > 0.5 {
		let ring = (1. - smoothstep(0.15, 1.7, abs(dist - 106.))) * 0.27;
		let segment = atan2(p.y, p.x) * 84. / TAU;
		let dotted = (1. - smoothstep(0.3, 0.5, abs(fract(segment) - 0.5)));
		let rim = (1. - smoothstep(0.1, 1.4, abs(dist - 117.))) * dotted * 0.19;
		let glow = exp(-dot(p,p) / 5200.) * (0.065 + 0.045 * hover + flash * 0.16);
		return vec4(tint, (ring + rim) * opening + glow);
	}
	let steel = vec3(0.66, 0.79, 0.94);
	let gold = vec3(1., 0.73, 0.32);
	let ink = mix(steel, vec3(0.18, 0.32, 0.55), light);
	let edge = 1. - smoothstep(111., 128., dist);
	let halo = exp(-abs(dist - 51.) / 27.) * (0.2 + 0.14 * power + 0.07 * breath);
	var c = paint(vec4(0.), tint, halo * edge);

	// A recessed glass porthole casts a short, soft shadow below the rim.
	let shadow = length(p - vec2(0., 3.8)) - 50.;
	c = paint(c, vec3(0.01, 0.05, 0.12), 0.35 * exp(-max(0., shadow) * 0.22));
	if dist < 52. + aa {
		let v = p / max(dist, 0.001);
		let bowl = vec3(p / 45., sqrt(max(0., 1. - dot(p,p) / 2025.)));
		let glare = pow(max(0., dot(bowl, vec3(-0.42, -0.61, 0.67))), 14.);
		let gasket = paint(vec4(0.), vec3(0.021, 0.05, 0.105), 0.79 * smoothstep(35., 45., dist));
		c = mix(paint(gasket, vec3(1.), 0.32 * glare), c, smoothstep(47., 50., dist));
		let f = clamp((dist - 47.5) / 3.7, -0.85, 0.85);
		let n = vec3(v * f, sqrt(max(0., 1. - f * f)));
		let rim = metal(n, mix(steel, tint, 0.25));
		c = paint(c, rim, 1. - smoothstep(3.5 - aa, 3.5 + aa, abs(dist - 47.5)));
		let beam = pow(max(dot(v, vec2(cos(t*4.), sin(t*4.))), 0.), 6.);
		c = paint(c, vec3(0.04, 0.10, 0.16), 1. - smoothstep(0.9, 0.9 + aa, abs(dist - 48.)));
		let rim_light = tint + vec3(0.5 * beam);
		c = paint(c, rim_light, (1. - smoothstep(0.36, 0.36 + aa, abs(dist - 48.))) * (0.56 + power + beam));
	}

	// The three planes fan out in sequence, then gently precess. Angles
	// are functions of one phase so switching activity never skips a frame.
	let a = smoothstep(0., 0.72, opening);
	let b = smoothstep(0.11, 0.85, opening);
	let h = smoothstep(0.24, 1., opening);
	let lift = 2.8 * hover + 4. * flash;
	let outer = orbit(p, mix(54., 109. + lift, a), mix(1., 0.48 + 0.092 * sin(t*3.), a),
		-0.36 + 0.27 * sin(t*2.) - (1. - a), 6. * t + 0.42 + a, 2.7, tint, power, aa, 1.);
	let middle = orbit(p, mix(54., 92. + lift, b), mix(1., 0.68 + 0.103 * cos(t*3.), b),
		0.86 + 0.46 * cos(t*2.) + (1. - b), 5. * t - 3.2 + b, 2.25, gold, power, aa, -1.);
	let inner = orbit(p, mix(54., 75. + lift, h), mix(1., 0.79 + 0.087 * sin(t*4.), h),
		-t + 0.15, 8. * t + 4.9 + h, 1.6, steel, power, aa, 1.);

	// Sort by actual height at this pixel, including the crossings.
	let lo = below(outer, middle);
	let hi = above(outer, middle);
	let back = below(lo, inner).color;
	let mid = below(hi, above(lo, inner)).color;
	let front = above(hi, inner).color;
	c = back + c * (1. - back.a);
	c = mid + c * (1. - mid.a);
	c = front + c * (1. - front.a);

	let bearing = atan2(p.x, -p.y) / TAU;
	let sector = bearing * 72.;
	let major = step(abs(sector / 6. - round(sector / 6.)), 0.025);
	let tick = abs(sector - round(sector)) * TAU * 116. / 72.;
	let d = max(tick - 0.52, abs(dist - 116.) - 1.75 - 2.7 * major);
	let marks = (1. - smoothstep(-aa, aa, d)) * smoothstep(0.015, 0.06, abs(bearing));
	c = paint(c, ink, marks * (0.28 + 0.32 * major) * a);
	let star = polaris(p + vec2(0., 114.), 8.5 + breath + flash * 3., light, breath) * edge * a;
	return straight(star + c * (1. - star.a));
}
]], { fps = 60 })

-- The moving end of each live status signal follows the worker card.
-- Signed X is relative to that channel's home hemisphere. Crossing the
-- center changes the sign but leaves the identity of the channel alone.
local LINKS = ui.shader(COMMON .. [[
fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p - input.size * 0.5;
	let light = light_theme(input.params[3].rgb);
	var c = vec4(0.);
	for (var i = 0; i < 4; i++) {
		let mode = input.params[2][i];
		if mode == 0. { continue; }
		let side = select(-1., 1., i >= 2);
		let end = vec2(input.params[0][i] * side, input.params[1][i]);
		let span = max(length(end), 1.);
		let u = end / span;
		let x = dot(p, u);
		let d = abs(dot(p, vec2(-u.y, u.x)));
		if d > 14. || x < 0. || x > span { continue; }
		var tint = mix(vec3(0.35, 0.79, 1.), vec3(0.09, 0.42, 0.82), light);
		if mode == 2. { tint = mix(vec3(0.22, 0.88, 0.68), vec3(0.02, 0.57, 0.43), light); }
		if mode == 3. { tint = mix(vec3(1., 0.7, 0.2), vec3(0.89, 0.46, 0.02), light); }
		if mode == 4. { tint = input.params[3].rgb; }
		if mode == 5. { tint = vec3(0.9, 0.3, 0.32); }
		let path = 1. - smoothstep(0.18, 1.2, d);
		let fade = smoothstep(0.26, 0.52, x / span);
		let dash = 1. - smoothstep(1.4, 2.2, abs(fract((x - span)/8. + 0.5) - 0.5) * 8.);
		c = paint(c, tint, path * 0.19 * dash * fade);
		if mode > 3. { continue; }
		let phase = fract(input.time / 2.4 + 0.23 * f32(i));
		let pos = mix(span * 0.36, span, phase);
		let along = select(pos - x, x - (span * 1.36 - pos), mode > 1.);
		let power = smoothstep(0., 0.12, phase) * (1. - smoothstep(0.93, 1., phase));
		let tail = path * exp(-max(0., along) * 0.044) * step(0., along);
		let rr = d * d + along * along;
		c = paint(c, tint, (tail + 0.55 * exp(-rr / 42.)) * fade * power);
		c = paint(c, mix(tint, vec3(1.), 0.2), (1. - smoothstep(3., 12., rr)) * fade * power);
	}
	return straight(c);
}
]], { fps = 30 })

-- A compositor loop can pause in place without jumping to a new angle.
-- No per-frame Luau work. The 36s interval is a whole number of turns
-- for each band and exactly fifteen worker pulses.
function M.clock(ref: Ref, fps: number, running: (() -> boolean)?): (boolean) -> ()
	local visible = ui.use_state(false)
	local loop: Animation? = nil
	ui.effect(function()
		local el = ref:get()
		if not el then
			if loop then loop:cancel() end
			loop = nil
		elseif not visible:get() or motion.reduced() or (running and not running()) then
			if loop then loop:pause() end
		elseif loop then
			loop:resume()
		else
			loop = anime.animate(el, {
				shaderTime = { 0, 36 }, duration = 36000, ease = "linear", loop = true, frameRate = fps,
			})
		end
	end)
	ui.on_cleanup(function()
		if loop then loop:cancel() end
	end)
	return function(shown: boolean)
		visible:set(shown)
	end
end

M.Links = ui.component(function(props: {
	endpoint: (number) -> (number, number),
	modes: () -> { number },
}): Node
	local band = ui.ref()
	local running = ui.computed(function(): boolean
		for _, mode in props.modes() do
			if mode > 0 and mode <= 3 then return true end
		end
		return false
	end)
	local visibility = M.clock(band, 30, function(): boolean return running:get() end)
	ui.effect(function()
		local el = band:get()
		if not el then return end
		local params: { [string]: number } = {}
		local modes = props.modes()
		for i = 1, 4 do
			local x, y = props.endpoint(i)
			params[`shaderParam{i - 1}`] = x * (if i <= 2 then -1 else 1)
			params[`shaderParam{i + 3}`] = y
			params[`shaderParam{i + 7}`] = modes[i]
		end
		anime.utils.set(el, params)
	end)
	return ui.div {
		absolute = true, left = 0, right = 0, top = 0, bottom = 0,
		pointer_events = "none", aria_hidden = true, justify = "center",
		ui.div {
			id = "horizon-links", ref = band, w_full = true, h_full = true,
			bg_shader = LINKS, on_visible = visibility,
			shader_params = { {}, {}, {}, "$text.primary" },
		},
	}
end)

-- Chat positions, the tick marks and pointer tracking all share this one
-- angle in ellipse space. No timer drives the angle while the orbit is idle.
local TAU = 2 * math.pi
local phases: { [string]: number } = {}
local picks: { [string]: string } = {}
local zooms: { [string]: number } = {}
local shifts: { [string]: { number } } = {}

local function principal(a: number): number
	return math.atan2(math.sin(a), math.cos(a))
end

-- Start the four primary workers in left and right pairs. Extra seats fill
-- the foreground and then the back. This ordering matches the signal ports.
local function bearing(i: number, count: number): number
	if count == 1 then return 0 end
	if count == 2 then return if i == 1 then -math.pi / 2 else math.pi / 2 end
	if count == 3 then return ({ -1, 1, 0 })[i] * TAU / count end
	if count == 4 then return ({ -1.5, -0.5, 1.5, 0.5 })[i] * TAU / count end
	return ({ -2, -1, 2, 1, 0, 3, -3, 4 })[i] * TAU / count
end

-- The preview lives in the stationary pane. Give it a rectangle entirely
-- outside the projected station, so growing text can't cover the pointer.
function M.preview_bounds(p: { x: number, y: number, w: number, h: number }, dx: number, dy: number, w: number, h: number)
	local inset, gap = 10, 12
	local x, y = p.x + dx, p.y + dy
	local above, below = y - gap - inset, h - inset - y - p.h - gap
	local left, right = x - gap - inset, w - inset - x - p.w - gap
	local width = math.min(352, math.max(0, w - 2 * inset))
	local height = math.min(224, math.max(0, h - 2 * inset))
	local function centered(mid: number, size: number, limit: number): number
		return math.clamp(mid - size / 2, inset, math.max(inset, limit - inset - size))
	end
	if math.max(above, below) < height and math.max(left, right) >= 228 then
		width = math.min(width, math.max(left, right))
		return {
			x = if right >= left then x + p.w + gap else x - gap - width,
			y = centered(y + p.h / 2, height, h),
			w = width, h = height, align = "center",
		}
	end
	height = math.min(height, math.max(0, above, below))
	return {
		x = centered(x + p.w / 2, width, w),
		y = if above >= below then y - gap - height else y + p.h + gap,
		w = width, h = height, align = if above >= below then "end" else "start",
	}
end

type OrbitBounds = {
	cx: number, cy: number, rx: number, ry: number,
	w: number, h: number, diameter: number, count: number,
}

type Drag = {
	x: number, y: number, last: number, angle: number, radius: number,
	linear: boolean, last_x: number, velocity: number, turned: boolean,
	pan: boolean, x0: number, y0: number,
}

local function sectors(seats: { any }): { [string]: number }
	local n = #seats
	local ids: { [string]: number } = {}
	local base = if n == 4 then math.pi / 4 elseif n == 2 then math.pi / 2 else 0
	for i, seat in seats do
		ids[seat.id] = math.round((bearing(i, n) - base) * n / TAU) % n
	end
	return ids
end

-- Four one-byte pairs fit losslessly in the final WGSL parameter vector.
local function routes(seats: { any }, selected: string): { number }
	local masks = { 0, 0, 0, 0 }
	local ids = sectors(seats)
	for _, seat in seats do
		local dest = ids[seat.id]
		for _, dep in seat.depends_on or {} do
			local source = ids[dep]
			if source == nil or source == dest then continue end
			if ids[selected] and selected ~= dep and selected ~= seat.id then continue end
			local k = 1 + math.floor(source / 2)
			masks[k] = bit32.bor(masks[k], bit32.lshift(1, dest + 8 * (source % 2)))
		end
	end
	return masks
end

-- Watch actual board transitions, not seat positions. A landed task can
-- switch places with the worker it unblocks on the very same frame.
local function mission_motion(field: Ref, nav: () -> string, board: () -> any, seats: () -> { any },
	links: State<boolean>, pick: State<string>, convergence: State<number>)
	local previous: any = nil
	local pulse: Animation? = nil
	local function stop(el: Element?)
		if not pulse then return end
		pulse:cancel()
		pulse = nil
		if el then anime.utils.set(el, { shaderTime = 0 }) end
		anime.utils.remove(convergence)
		convergence:set(0)
	end
	ui.on_cleanup(function() stop(nil) end)
	ui.effect(function()
		local el, level, b = field:get(), motion.level(), board()
		if not el or level == 0 or ui.window.active:get() == false or type(b) ~= "table" then
			stop(el)
			previous = nil
			return
		end
		local visible, selected, show = seats(), pick:get(), links:get()
		local order, statuses = {}, {} :: { [string]: string }
		for _, seat in visible do table.insert(order, seat.id) end
		for _, task in b.tasks or {} do
			if type(task) == "table" and task.id then statuses[task.id] = task.status end
		end
		local old = previous
		local now = {
			nav = nav(), mission = b.missionId, state = b.status, tasks = statuses,
			order = table.concat(order, "\n"), selected = selected, show = show,
		}
		previous = now
		if not old or old.nav ~= now.nav or old.mission ~= now.mission then
			stop(el)
			return
		end
		if old.order ~= now.order or selected ~= old.selected or show ~= old.show or old.state ~= now.state then stop(el) end
		if now.state == "completed" and old.state == "active" then
			local duration = if level == 2 then 920 else 660
			pulse = anime.animate(el, { shaderTime = { 65, 66 }, duration = duration, ease = "linear" })
			anime.animate(convergence, {
				value = { 0, if level == 2 then 0.062 else 0.04, 0 }, duration = duration, ease = "inOutSine",
			})
			return
		end
		if not show or now.state ~= "active" then return end
		for _, seat in visible do
			if old.tasks[seat.id] ~= "planned" or statuses[seat.id] ~= "running" or not seat.depends_on then continue end
			local ids = sectors(visible)
			local source: number? = nil
			for _, dep in seat.depends_on do
				if statuses[dep] ~= "landed" then source = nil break end
				if ids[dep] == nil or dep == seat.id then continue end
				if ids[selected] and selected ~= dep and selected ~= seat.id then continue end
				if not source or old.tasks[dep] ~= "landed" then source = ids[dep] end
			end
			if source then
				stop(el)
				local code = 1 + source * 8 + ids[seat.id]
				pulse = anime.animate(el, {
					shaderTime = { code, code + 1 }, duration = if level == 2 then 740 else 530, ease = "linear",
				})
				break -- Treat a wave of simultaneous starts as one cue.
			end
		end
	end)
end

function M.axis(field: Ref, nav: () -> string, seats: () -> { any }, board: () -> any)
	local id = nav()
	local phase = ui.use_state(phases[id] or 0)
	local pick = ui.use_state(picks[id] or "")
	local links = ui.use_state(true)
	local zoom = ui.use_state(zooms[id] or 1)
	local x_shift = ui.use_state(if shifts[id] then shifts[id][1] else 0)
	local y_shift = ui.use_state(if shifts[id] then shifts[id][2] else 0)
	local held = ui.use_state(false)
	local convergence = ui.use_state(0)
	mission_motion(field, nav, board, seats, links, pick, convergence)
	local drag: Drag? = nil
	local spin: Animation? = nil
	local target: number? = nil
	local dragged = false
	local click_epoch = 0
	local layout = ui.computed(function(): OrbitBounds
		local w = math.max(1, field.width or 920)
		local h = math.max(1, field.height or 500)
		local n = #seats()
		local sector = math.sin(math.pi / math.max(2, n))
		-- In the worst pose two neighboring seats are level. Restrict their
		-- bounding box to the available chord so the labels stay legible.
		local cw = math.min(198, w * 0.235, w * 0.54 * sector)
		local ch = math.min(68, h * 0.53 * sector)
		local rx = math.max(1, math.min(w * 0.358, w / 2 - cw * 0.53 - 8))
		local ry = math.max(1, math.min(h * 0.362, h / 2 - ch * 0.53 - 9))
		local diameter = if n == 0 then math.clamp(math.min(w * 0.285, h - 72), 130, 304)
			else math.clamp(math.min(rx * 0.79, ry * 0.96), 60, 196)
		-- Only move the centers. Keep card widths and the hub stable so the
		-- brief convergence cannot reflow labels or flip compact mode.
		local z = zoom:get()
		local radius = z * (1 - convergence:get())
		return {
			cx = w / 2, cy = h / 2, rx = rx * radius, ry = ry * radius, w = cw * z,
			h = ch * z, diameter = diameter * z, count = n,
		}
	end)

	local function stop()
		if spin then spin:cancel() end
		spin = nil
		target = nil
	end
	local function save()
		if id == "" then return end
		phases[id] = principal(phase:peek())
		picks[id] = pick:peek()
		zooms[id] = zoom:peek()
		shifts[id] = { x_shift:peek(), y_shift:peek() }
	end
	local function reset_gesture()
		click_epoch += 1
		drag = nil
		held:set(false)
		dragged = false
	end
	ui.effect(function()
		local next_id = nav()
		if next_id ~= id then
			save()
			stop()
			reset_gesture()
			id = next_id
			phase:set(phases[id] or 0)
			pick:set(picks[id] or "")
			zoom:set(zooms[id] or 1)
			x_shift:set(if shifts[id] then shifts[id][1] else 0)
			y_shift:set(if shifts[id] then shifts[id][2] else 0)
		end
		if not field:get() or ui.window.active:get() == false then
			stop()
			reset_gesture()
		end
		if motion.reduced() and target then
			phase:set(target)
			stop()
		end
	end)
	ui.on_cleanup(function()
		save()
		stop()
		click_epoch += 1
	end)
	ui.effect(function()
		local el = field:get()
		if not el then return end
		local flags = if links:get() then routes(seats(), pick:get()) else { 0, 0, 0, 0 }
		anime.utils.set(el, {
			shaderParam12 = flags[1], shaderParam13 = flags[2],
			shaderParam14 = flags[3], shaderParam15 = flags[4],
		})
	end)
	ui.effect(function()
		local el = field:get()
		if not el then return end
		local l = layout:get()
		anime.utils.set(el, {
			shaderParam8 = l.rx, shaderParam9 = l.ry, shaderParam10 = l.count,
			shaderParam11 = phase:get() + (if l.count == 4 then math.pi / 4 elseif l.count == 2 then math.pi / 2 else 0),
		})
	end)

	local function pose(index: number)
		return ui.computed(function()
			local l = layout:get()
			local angle = phase:get() + (if index <= l.count then bearing(index, l.count) else 0)
			local depth = math.cos(angle)
			local scale = 0.955 + 0.07 * depth
			local w, h = l.w * scale, l.h * scale
			return {
				x = l.cx + math.sin(angle) * l.rx - w / 2,
				y = l.cy + depth * l.ry - h / 2,
				w = w, h = h,
			}
		end)
	end

	local function turn(a: number, ms: number)
		stop()
		if motion.reduced_now() or math.abs(a - phase:peek()) < 0.001 then
			phase:set(a)
			return
		end
		target = a
		spin = anime.animate(phase, { value = a, duration = ms, ease = "out(3)" })
	end
	local function step(dir: number)
		local n = layout:peek().count
		if drag or n == 0 then return end
		turn((target or phase:peek()) + dir * TAU / math.max(2, n), 345)
	end
	local function polar(e: PointerEvent): (number, number)
		local l = layout:peek()
		local u, v = (e.local_x - l.cx) / l.rx, (e.local_y - l.cy) / l.ry
		return math.atan2(u, v), math.sqrt(u*u + v*v)
	end
	local function press(e: PointerEvent)
		if layout:peek().count == 0 then return end
		stop()
		dragged = false
		local a, r = polar(e)
		drag = {
			x = e.x, y = e.y, last = ui.now(), angle = a, radius = r,
			pan = e.shift, x0 = x_shift:peek(), y0 = y_shift:peek(),
			linear = r < 0.43, last_x = e.x, velocity = 0, turned = false,
		}
	end
	local function move(e: PointerEvent)
		local d = drag
		if not d then return end
		local dx, dy = e.x - d.x, e.y - d.y
		if not d.turned then
			if dx * dx + dy * dy < 16 then return end
			d.turned = true
			dragged = true
			held:set(true)
			click_epoch += 1
		end
		if d.pan then
			local l = layout:peek()
			x_shift:set(math.clamp(d.x0 + dx, -l.cx * 0.65, l.cx * 0.65))
			y_shift:set(math.clamp(d.y0 + dy, -l.cy * 0.65, l.cy * 0.65))
			return
		end
		local a, r = polar(e)
		local da = if d.linear then (e.x - d.last_x) * 1.45 / layout:peek().rx
			elseif math.min(r, d.radius) < 0.17 then 0 else principal(a - d.angle)
		local now = ui.now()
		d.velocity = d.velocity * 0.65 + 0.35 * math.clamp(da / math.max(now - d.last, 8), -0.004, 0.004)
		d.angle, d.radius, d.last_x, d.last = a, r, e.x, now
		phase:set(phase:peek() + da)
	end
	local function release()
		local d = drag
		drag = nil
		if not d or not d.turned then return end
		held:set(false)
		ui.after(0, function() dragged = false end)
		if d.pan or motion.reduced_now() then return end
		local to = phase:peek() + (if ui.now() - d.last < 85 then d.velocity * 96 else 0)
		local stride = TAU / math.max(2, layout:peek().count)
		local near = math.round(to / stride) * stride
		turn(if math.abs(near - to) < 0.092 then near else to, 300)
	end
	local function wheel(e: WheelEvent): boolean?
		local l = layout:peek()
		if drag or e.ctrl or e.cmd or l.count == 0 then return nil end
		local dx = if math.abs(e.dx) >= math.abs(e.dy) then e.dx else e.dy
		if dx == 0 then return nil end
		stop()
		phase:set(phase:peek() - dx / math.max(140, l.rx))
		return true
	end
	local function select(tid: string)
		click_epoch += 1
		pick:set(tid)
	end
	local function inspect(tid: string)
		if dragged then return end
		click_epoch += 1
		local epoch = click_epoch
		-- Keep the second click on the original card before resizing the map.
		ui.after(255, function()
			if click_epoch == epoch and field:peek() then select(tid) end
		end)
	end
	local function enter(): boolean
		click_epoch += 1
		return not dragged
	end
	local function resize(delta: number)
		if delta == 0 then
			zoom:set(1)
			x_shift:set(0)
			y_shift:set(0)
		else
			zoom:set(math.clamp(zoom:peek() + delta, 0.8, 1.5))
		end
	end
	local function reset()
		resize(0)
		select("")
		links:set(true)
		turn(phase:peek() - principal(phase:peek()), 290)
	end
	local function key(e: KeyEvent): boolean
		if e.editing or e.cmd or e.ctrl or e.alt or e.meta or e.shift then return false end
		if e.key == "Escape" and pick:peek() ~= "" then
			select("")
			return true
		end
		if (e.key == "ArrowLeft" or e.key == "ArrowRight") and layout:peek().count > 0 then
			step(if e.key == "ArrowLeft" then -1 else 1)
			return true
		end
		return false
	end
	return {
		pose = pose, layout = layout, held = held, phase = phase, links = links,
		resize = resize, reset = reset, zoom = zoom, x = x_shift, y = y_shift,
		step = step, key = key, pick = pick, select = select, inspect = inspect, enter = enter,
		press = press, move = move, release = release, wheel = wheel,
	}
end

return M
