-- macOS provides the desktop blur. In glass-only mode the window itself
-- is transparent, with tint confined to the individual glass surfaces.
local material = require("@self/material")
local prefers = require("@self/prefers")
local glass_tint = require("@self/glass_tint")

ui.theme.tokens({ zeron = { liquid = { veil = "{zeron.window}" } } })

local M = {}
M.glass_only = ui.persist("liquid_glass_only", true)

-- Blend changes only the artwork. The desktop stays live behind the window.
M.desktop = ui.persist("liquid_desktop_blend", 80)
M.dim = ui.persist("liquid_background_dimming", 30)

local function sky_opacity(): number
	return 1 - math.clamp(M.desktop:get(), 0, 100) / 100
end

local function dim_opacity(): number
	return math.clamp(M.dim:get(), 0, 100) / 100
end

function M.enabled(): boolean
	local kind = ui.theme.kind()
	return material.see_through() and not prefers.more_contrast:get()
		and (kind == "dark" or kind == "light")
end

function M.clear(): boolean
	return M.enabled() and M.glass_only:get()
end

function M.with_sky(): boolean
	return M.enabled() and not M.glass_only:get()
end

function M.track(): boolean
	return M.enabled() and not prefers.reduced_motion:get()
end

-- The desktop is already blurred by the window server. A second blur of
-- the empty canvas makes every caret or hover repaint the whole pane.
function M.blur(): number
	return if M.with_sky() then 24 else 0
end

function M.window_background(): string
	if not M.enabled() then return "$zeron.window" end
	return if M.glass_only:get() then "#00000000" else "$glass.tint"
end

function M.theme(base: { [string]: any }?): { [string]: any }?
	if not M.enabled() then return base end
	local light = ui.theme.kind() == "light"
	local t = base or {}
	local tint = if light then "#eaf0ff4d" else "#04081733"
	local clarity = glass_tint.clarity(material.blur:get())
	local palette = {
		-- Let the native desktop blur through without changing $background on controls.
		["glass.tint"] = glass_tint.thicker(tint, clarity) or tint,
		["zeron.liquid.veil"] = if light then "#abbbce" else "#030614",
		["zeron.inset.radius"] = 19,
		["zeron.inset.inner_radius"] = 18,
		["zeron.inset.bg"] = if light then "#f3f6ff9c" else "#050a1b86",
		["zeron.inset.active"] = if light then "#f3f6ffa6" else "#060b1d8a",
		["zeron.inset.inactive"] = if light then "#eff4ff99" else "#080d2199",
		["zeron.inset.edge"] = if light then "#ffffffab" else "#eff2ff45",
		["zeron.inset.focus_edge"] = if light then "#ffffff" else "#e3edff99",
		["zeron.sidebar.tint"] = if light then "#f3f6ff88" else "#0a11286b",
		["zeron.island.radius"] = 16,
		["zeron.island.blur"] = 10,
		["zeron.island.tint"] = if light then "#ffffff75" else "#daeaff26",
		["zeron.island.shadow"] = "0 3 9 0 #00072233",
		["zeron.selected.flat.bg"] = if light then "#ffffff8a" else "#edf3ff34",
		["zeron.selected.highlight"] = "0 1 2 0 #ffffff59",
		["zeron.highlight"] = "0 1 2 0 #ffffff42",
		["zeron.menu.tint"] = if light then "#f8faffc9" else "#131a37c9",
		["zeron.menu.blur"] = 25,
		["zeron.menu.selected"] = if light then "#ffffffa1" else "#dceaff33",
		["zeron.settings.tint"] = if light then "#ffffff5c" else "#d6e5ff14",
		["zeron.composer.tint"] = if light then "#f5f9ffa3" else "#0a142c82",
		["zeron.composer.edge"] = if light then "#ffffffc9" else "#f5fbff55",
		["zeron.composer.rest"] = "0 7 25 0 #03072066",
		["zeron.prose.bubble.bg"] = if light then "#ffffff88" else "#c7dbff26",
		["zeron.prose.bubble.radius"] = 20,
		["zeron.bar.ink"] = if light then "#161a3a" else "#f3f6ff",
		["zeron.title"] = if light then "#161d34" else "#f5f7ff",
		["text.primary"] = if light then "#111832" else "#fafbff",
		["text.secondary"] = if light then "#25304c" else "#edf1ffed",
		["text.tertiary"] = if light then "#374160" else "#e1e9ffcf",
		["text.disabled"] = if light then "#25305292" else "#e8f1ff85",
		["border"] = if light then "#161c4228" else "#e7efff33",
		["border.subtle"] = if light then "#1c254d1f" else "#f5f7ff26",
		["surface.raised"] = if light then "#ffffff80" else "#e8ebff1d",
		["hover"] = if light then "#ffffff70" else "#ebf3ff1d",
		["pressed"] = if light then "#ffffffa3" else "#eff6ff32",
		["selection.item"] = if light then "#ffffffa1" else "#c9e2ff37",
	}
	if M.glass_only:get() then
		-- Use neutral glass on arbitrary desktops. Keep ink contrast local to
		-- each pane and leave the empty canvas and gaps entirely clear.
		palette["zeron.island.blur"] = 0
		palette["zeron.inset.bg"] = if light then "#f8f9faba" else "#0a0c119e"
		palette["zeron.inset.active"] = palette["zeron.inset.bg"]
		palette["zeron.inset.inactive"] = if light then "#f2f4f8bd" else "#101216a6"
		palette["zeron.sidebar.tint"] = if light then "#f7f8fbb0" else "#10121798"
		palette["zeron.island.tint"] = if light then "#fafbfcb0" else "#12151ba0"
		palette["zeron.composer.tint"] = if light then "#fbfcfdb0" else "#1013189e"
		palette["zeron.prose.bubble.bg"] = if light then "#ffffff88" else "#e3e9f323"
	end
	for k, v in palette do t[k] = v end
	return t
end

local function sky_layer(): Node
	return ui.div {
		id = "liquid-sky",
		absolute = true, left = 0, right = 0, top = 0, bottom = 0,
		pointer_events = "none", aria_hidden = true,
		ui.image {
			id = "liquid-art", opacity = sky_opacity,
			src = "assets/art/glass-sky.webp", fit = "cover", object_position = { 0.50, 0.50 },
			w_full = true, h_full = true, aria_hidden = true,
		},
		ui.div {
			absolute = true, left = 0, right = 0, top = 0, bottom = 0,
			id = "liquid-dim", bg = "$zeron.liquid.veil", opacity = dim_opacity,
		},
	}
end

function M.sky(): Node
	return ui.presence(function(): string?
		return if M.with_sky() then "sky" else nil
	end, sky_layer)
end

-- Distance to the glass boundary and its outward normal, in local points.
local geometry = [[
fn profile(pos:vec2<f32>, size:vec2<f32>, radius:f32) -> vec3<f32> {
	let h = size * 0.5;
	let p = pos - h;
	let r = min(radius, min(h.x,h.y));
	let q = abs(p) - h + vec2(r);
	let v = max(q,vec2(0.));
	let d = r - length(v) - min(max(q.x,q.y),0.);
	let axis = select(vec2(0.,1.),vec2(1.,0.), q.x > q.y);
	let normal = select(axis,v/max(length(v),0.001),length(v) > 0.001);
	return vec3(d,normal*sign(p));
}
]]

local surface = ui.shader(geometry .. [[
fn fill(input:FillInput) -> vec4<f32> {
	let p = profile(input.p, input.size, 18.);
	let uv = input.p / input.size;
	let light = dot(p.yz,vec2(-0.57,-0.82));
	let glow = max(light,-0.6*light) * (0.55 + 0.45*cos(uv.x*6. + uv.y*2.));
	let edge = 0.55*exp(-abs(p.x-0.5)*1.75) + 0.09*exp(-abs(p.x)*0.18);
	return vec4(vec3(0.95,0.98,1.), glow*edge + 0.075*pow(1.-uv.y,4.));
}
]])

function M.rim(): Node
	return ui.show(M.enabled, ui.div {
		absolute = true, left = 0, top = 0, right = 0, bottom = 0,
		rounded = "$zeron.inset.inner_radius", bg_shader = surface,
		pointer_events = "none", aria_hidden = true,
	})
end

-- Bend only the backdrop. Children and text keep their exact layout and pixels.
M.lens = ui.layer_shader(geometry .. [[
fn layer(input: LayerInput) -> vec4<f32> {
	let dims = input.params[0];
	let radius = select(31.,dims.w,input.p.y > input.size.y*0.5);
	let p = profile(input.p,input.size,radius);
	let d = max(0.,p.x);
	let curve = pow(clamp(1.-d/dims.x,0.,1.),2.6);
	let bend = -p.yz * curve * dims.y;
	let split = 0.085*curve;
	let r = zgx_backdrop(input.p + bend*(1.-split)).r;
	let center = zgx_backdrop(input.p + bend);
	let b = zgx_backdrop(input.p + bend*(1.+split)).b;
	let behind = vec3(r,center.g,b);
	let lifted = mix(vec3(dot(behind,vec3(0.21,0.72,0.07))),behind,1.18);
	let tint = mix(lifted,input.color.rgb,input.color.a);
	let lit = dot(p.yz,vec2(-0.58,-0.81));
	let cursor = exp(-pow(abs(input.p.x-dims.z)/110.,2.)) * select(0.,1.,dims.z >= 0.);
	let gleam = max(lit,-0.68*lit) * (0.52 + 0.48*cos(6.*input.p.x/input.size.x));
	let line = exp(-abs(d-0.82)*1.8);
	let reflected = (0.17+gleam*0.78+0.72*cursor)*line + (0.14+0.21*cursor)*curve;
	let rgb = mix(tint,vec3(0.95,0.98,1.),clamp(reflected,0.,1.));
	// The desktop sits outside the app's backing texture. Pass its alpha
	// through the bevel instead of filling clear pixels with black.
	let coverage = clamp(0.5+p.x*input.scale,0.,1.);
	let finish = clamp(reflected,0.,1.);
	let sheet = mix(input.color.a,1.,finish);
	let glass = mix(sheet,1.,center.a*curve);
	let color = mix(input.color.rgb,vec3(0.95,0.98,1.),finish/max(sheet,0.001));
	let lens = mix(color,rgb,center.a*curve);
	let clear = input.params[1].x > 0.5;
	return vec4(clamp(select(rgb,lens,clear),vec3(0.),vec3(1.)),coverage*select(1.,glass,clear));
}
]])


function M.frame(new_chat: () -> boolean, light: State<number>): Node
	local inset = ui.raw(-5,"glass bevel around the input, outside its hit area")
	local function foot(): any
		return if new_chat() then ui.raw(21,"footer radius plus bevel") else ui.raw(31,"input radius plus bevel")
	end
	return ui.div {
		id = "liquid-composer", absolute = true, top = inset, left = inset, right = inset,
		bottom = function(): number
			return if new_chat() then inset else ui.raw(27,"clear of the session's 32pt toolbar")
		end,
		pointer_events = "none", aria_hidden = true,
		rounded = ui.raw(31, "input radius plus bevel"), rounded_bl = foot, rounded_br = foot,
		bg = "$surface.raised",
		layer_shader = M.lens,
		layer_params = function()
			return { { 14, 19, light:get(), if new_chat() then 21 else 31 }, { if M.clear() then 1 else 0, 0, 0, 0 } }
		end,
	}
end

return M
