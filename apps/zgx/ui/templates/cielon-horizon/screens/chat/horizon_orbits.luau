-- The Observatory's instrument and its chart share an origin at the center
-- of the fleet row. The portrait is a normal image under a transparent lens.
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

-- The full canvas is still except for the single wave sent out on dispatch.
M.chart = ui.shader(COMMON .. [[
fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p - input.size * 0.5;
	let light = light_theme(input.params[1].rgb);
	let signal = input.params[0].rgb;
	let send = input.params[0].w;
	let ink = mix(vec3(0.53, 0.74, 1.), vec3(0.13, 0.29, 0.52), light);
	let unit = clamp(min(input.size.x * 0.38, input.size.y * 0.62), 160., 490.);
	let q = p / vec2(unit, unit * 0.74);
	let radius = length(q);
	let falloff = 1. - smoothstep(0.54, 1.42, radius);
	let edge = smoothstep(0., 0.16, 1. - max(abs(p.x) * 2. / input.size.x, abs(p.y) * 2. / input.size.y));
	let haze = exp(-dot(q,q) * 4.) * mix(0.19, 0.115, light);
	var c = paint(vec4(0.), signal, haze);

	// Fine engraved parallels, with longer divisions every thirty degrees.
	let n = round(radius * 3.);
	let d = abs(radius - n / 3.) * unit;
	let angle = atan2(q.y, q.x) / TAU;
	let a = angle * 120.;
	let major = step(abs(a * 0.1 - round(a * 0.1)), 0.05);
	let tick = abs(a - round(a)) * TAU * unit / 120.;
	let mark = (1. - smoothstep(0.25, 1., tick)) * (1. - smoothstep(3. + major * 5., 4. + major * 5., d));
	let dial = (1. - smoothstep(0.1, 1.1, d)) * 0.12 + mark * 0.27 * select(0., 1., n == 3.);
	c = paint(c, ink, dial * falloff * smoothstep(0.28, 0.52, radius));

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

-- Each path ends at the facing edge of a visible worker. X is monotone,
-- so a fragment needs just one evaluation of the curve and its slope.
local LINKS = ui.shader(COMMON .. [[
fn fill(input: FillInput) -> vec4<f32> {
	let p = input.p - input.size * 0.5;
	let light = light_theme(input.params[3].rgb);
	let x = abs(p.x);
	let first = select(0, 2, p.x > 0.);
	var c = vec4(0.);
	for (var i = first; i < first + 2; i++) {
		let mode = input.params[2][i];
		let span = input.params[0][i];
		if mode == 0. || x > span + 4. { continue; }
		let dy = input.params[1][i];
		let u = clamp(x / max(1., span), 0., 1.);
		let curve = dy * u * (2. - u);
		let slope = 2. * dy * (1. - u) / max(1., span);
		let d = abs(p.y - curve) * inverseSqrt(1. + slope * slope);
		if d > 14. { continue; }

		var tint = mix(vec3(0.35, 0.79, 1.), vec3(0.09, 0.42, 0.82), light);
		if mode == 2. { tint = mix(vec3(0.22, 0.88, 0.68), vec3(0.02, 0.57, 0.43), light); }
		if mode == 3. { tint = mix(vec3(1., 0.7, 0.2), vec3(0.89, 0.46, 0.02), light); }
		if mode == 4. { tint = input.params[3].rgb; }
		if mode == 5. { tint = vec3(0.9, 0.3, 0.32); }
		let path = 1. - smoothstep(0.18, 1.2, d);
		let dash = 1. - smoothstep(1.4, 2.2, abs(fract((x - span)/8. + 0.5) - 0.5) * 8.);
		let end = distance(vec2(x, p.y), vec2(span, dy));
		c = paint(c, tint, path * select(0.36, 0.22 * dash, mode == 4.) * step(x, span));
		c = paint(c, tint, (1. - smoothstep(2.1, 3.4, end)) * select(0.85, 0.35, mode == 4.));
		if mode > 3. { continue; }

		// Running sends outward. Review and approval travel back to the hub.
		let phase = fract(input.time / 2.4 + 0.23 * f32(i));
		let pos = mix(46., span, phase);
		let along = select(pos - x, x - (span + 46. - pos), mode > 1.);
		let fade = smoothstep(0., 0.12, phase) * (1. - smoothstep(0.93, 1., phase));
		let tail = path * exp(-max(0., along) * 0.044) * step(0., along);
		let rr = d * d + along * along;
		c = paint(c, tint, (tail + 0.55 * exp(-rr / 42.)) * fade);
		c = paint(c, mix(tint, vec3(1.), 0.2), (1. - smoothstep(3., 12., rr)) * fade);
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

M.Links = ui.component(function(props: { pins: { Ref }, modes: () -> { number } }): Node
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
		local w, h = band.width or 0, band.height or 0
		local cx, cy = (el.x or 0) + w / 2, (el.y or 0) + h / 2
		local params: { [string]: number } = {}
		local modes = props.modes()
		for i, pin in props.pins do
			local card = pin:get()
			local width, height = pin.width or 0, pin.height or 0
			local x = if card and card.x then card.x + (if i <= 2 then width else 0) else cx
			local y = if card and card.y then card.y + height / 2 else cy
			params[`shaderParam{i - 1}`] = math.abs(x - cx)
			params[`shaderParam{i + 3}`] = y - cy
			params[`shaderParam{i + 7}`] = if width > 0 then modes[i] else 0
		end
		anime.utils.set(el, params)
	end)
	return ui.div {
		absolute = true, left = 0, right = 0, top = 0, bottom = 0,
		pointer_events = "none", aria_hidden = true, justify = "center",
		ui.div {
			id = "horizon-links", ref = band, w_full = true, h = ui.raw(264, "worker connection band"),
			bg_shader = LINKS, on_visible = visibility,
			shader_params = { {}, {}, {}, "$text.primary" },
		},
	}
end)

return M
