-- macOS provides the desktop blur. In glass-only mode the window itself
-- is transparent, with tint confined to the individual glass surfaces.
local material = require("@ds/material")
local prefers = require("@ds/prefers")
local motion = require("@ds/motion")
local colors = require("@ds/palettes")
local glass_tint = require("@ds/glass_tint")

ui.theme.tokens({ zeron = { liquid = {
	desktop = "{zeron.window}", veil = "{zeron.window}", bevel = "{surface.raised}",
} } })

local M = {}
-- Horizon defaults to crisp, opaque surfaces so underlying content never seeps through.
-- Users who want translucent glass can still choose Smoked, Frosted, or Crystal in Appearance.
M.glass_only = ui.persist("horizon_glass_only", false)

-- Blend changes only the artwork. The desktop stays live behind the window.
M.desktop = ui.persist("horizon_desktop_blend", 80)
M.dim = ui.persist("horizon_background_dimming", 30)

-- Presets set the requested opacities. Contrast adjustments never write them back.
local presets: { [string]: { number } } = {
	crystal = { 40, 45, 50 },
	frosted = { 75, 78, 78 },
	smoked = { 85, 85, 90 },
	solid = { 100, 100, 100 },
}
M.sidebar = ui.persist("horizon_sidebar_opacity", presets.solid[1])
M.chat = ui.persist("horizon_chat_opacity", presets.solid[2])
M.input = ui.persist("horizon_input_opacity", presets.solid[3])
M.adaptive = ui.persist("horizon_adaptive", true)

function M.preset(): string
	for name, values in presets do
		if M.sidebar:get() == values[1] and M.chat:get() == values[2] and M.input:get() == values[3] then
			return name
		end
	end
	return "custom"
end

function M.apply(name: string)
	local values = presets[name]
	if not values then return end
	M.sidebar:set(values[1])
	M.chat:set(values[2])
	M.input:set(values[3])
end

function M.reset()
	M.apply("solid")
	M.adaptive:set(true)
	M.glass_only:set(false)
	M.desktop:set(80)
	M.dim:set(30)
end

local function sky_opacity(): number
	return 1 - math.clamp(M.desktop:get(), 0, 100) / 100
end

local function dim_opacity(): number
	return math.clamp(M.dim:get(), 0, 100) / 100
end

function M.available(): boolean
	local kind = ui.theme.kind()
	return material.see_through() and not prefers.more_contrast:get()
		and (kind == "dark" or kind == "light")
end

function M.enabled(): boolean
	return M.available() and M.preset() ~= "solid"
end

function M.clear(): boolean
	return M.enabled() and M.glass_only:get()
end

function M.with_sky(): boolean
	return M.enabled() and not M.glass_only:get()
end

function M.track(): boolean
	return M.enabled() and not motion.reduced()
end

-- The desktop is already blurred by the window server. A second blur of
-- the empty canvas makes every caret or hover repaint the whole pane.
function M.blur(): number
	return if M.with_sky() then 24 else 0
end

function M.window_background(): string
	if not M.enabled() then return "$zeron.window" end
	if M.glass_only:get() then
		return "$zeron.liquid.desktop"
	end
	return "$glass.tint"
end

-- The desktop sits outside the backing texture. Bound contrast against its
-- brightest (dark mode) or darkest (light mode) possible color. The sky veil
-- narrows that range. No screen capture or extra backdrop filter is required.
local function readable(tint: string, ink: string, backdrop: string, requested: number, tertiary: string?): (string, number)
	local opacity = math.clamp(requested, 0, 100)
	if M.adaptive:get() then
		local lo, hi = opacity, 100
		while lo < hi do
			local mid = math.floor((lo + hi) / 2)
			-- Test the same eight-bit alpha that the theme will actually render.
			local alpha = math.round(mid * 255 / 100) / 255
			local surface = colors.mix(backdrop, tint, alpha)
			local ok = colors.contrast(ink, surface) >= 4.5
				and (tertiary == nil or colors.contrast(tertiary, surface) >= 4.5)
			if ok then
				hi = mid
			else
				lo = mid + 1
			end
		end
		local clarity = glass_tint.clarity(material.blur:get())
		opacity = 100 - (100 - lo) * clarity
	end
	local alpha = math.round(opacity * 255 / 100) / 255
	return colors.alpha(tint, alpha), math.round(alpha * 100)
end

-- Interpolate each surface independently, including custom slider values.
-- At the contrast floor Crystal still has a clear tint and a brighter edge.
local function finish(normal: string, clear: string, smoked: string, value: number, index: number): string
	local middle = presets.frosted[index]
	local lighter = value < middle
	local target = if lighter then presets.crystal[index] else presets.smoked[index]
	return colors.mix(normal, if lighter then clear else smoked, (value - middle) / (target - middle))
end

-- The settings readout and rendered tokens share one contrast calculation.
local resolved = ui.computed(function()
	local light = ui.theme.kind() == "light"
	local tint = if light then "#eaf0ff4d" else "#04081733"
	local clarity = glass_tint.clarity(material.blur:get())
	local palette: { [string]: any } = {
		-- Let the native desktop blur through without changing $background on controls.
		["glass.tint"] = glass_tint.thicker(tint, clarity) or tint,
		["zeron.liquid.desktop"] = if light then "#f4f6fb29" else "#213656b8",
		["zeron.liquid.veil"] = if light then "#abbbce" else "#030614",
		["zeron.liquid.bevel"] = "#00000000",
		["zeron.inset.radius"] = 19,
		["zeron.inset.inner_radius"] = 18,
		["zeron.inset.bg"] = if light then "#f3f6ff9c" else "#050a1b86",
		["zeron.inset.active"] = if light then "#f3f6ffa6" else "#060b1d8a",
		["zeron.inset.inactive"] = if light then "#eff4ff99" else "#080d2199",
		["zeron.inset.edge"] = if light then "#ffffffb8" else "#eef3ff2b",
		["zeron.inset.focus_edge"] = if light then "#ffffff" else "#e3edff66",
		["zeron.sidebar.tint"] = if light then "#f3f6ff88" else "#0a11286b",
		["zeron.island.radius"] = 16,
		["zeron.island.blur"] = 10,
		["zeron.island.tint"] = if light then "#ffffff7a" else "#daeaff1f",
		["zeron.island.shadow"] = if light then "0 2 8 0 #0b102418" else "0 3 10 0 #00051442",
		["zeron.selected.flat.bg"] = if light then "#ffffff8f" else "#edf3ff26",
		["zeron.selected.highlight"] = if light then "0 1 2 0 #ffffffa6" else "0 1 1 0 #ffffff2b",
		["zeron.highlight"] = if light then "0 1 2 0 #ffffff80" else "0 1 1 0 #ffffff1c",
		["zeron.menu.tint"] = if light then "#f8faffd4" else "#131a37d6",
		["zeron.menu.blur"] = 25,
		["zeron.menu.selected"] = if light then "#ffffffa6" else "#dceaff26",
		["zeron.settings.tint"] = if light then "#ffffff6b" else "#d6e5ff0f",
		["zeron.composer.tint"] = if light then "#f5f9ffa3" else "#0a142c82",
		["zeron.composer.edge"] = if light then "#ffffffb8" else "#eef3ff2b",
		["zeron.composer.rest"] = "0 0 0 0 #00000000",
		["zeron.prose.bubble.bg"] = if light then "#ffffff88" else "#c7dbff21",
		["zeron.prose.bubble.radius"] = 20,
		["zeron.bar.ink"] = if light then "#161a3a" else "#eef2ff",
		["zeron.title"] = if light then "#161d34" else "#f5f7ff",
		["text.primary"] = if light then "#0b1024" else "#ffffff",
		["text.secondary"] = if light then "#202641" else "#eff3ff",
		["text.tertiary"] = if light then "#2b3552db" else "#e1e9ffcc",
		["text.disabled"] = if light then "#2530527d" else "#d4def48f",
		["border"] = if light then "#161c421c" else "#e7efff1c",
		["border.subtle"] = if light then "#1c254d12" else "#f5f7ff12",
		["surface.raised"] = if light then "#ffffff85" else "#e8ebff14",
		["hover"] = if light then "#ffffff6e" else "#ebf3ff14",
		["pressed"] = if light then "#ffffff9e" else "#eff6ff24",
		["selection.item"] = if light then "#ffffffa3" else "#c9e2ff29",
	}
	if not M.with_sky() then
		-- A cool base keeps the separate panes legible over warm desktops.
		-- Their alpha still comes from the individual glass controls.
		palette["zeron.island.blur"] = 0
		palette["zeron.liquid.bevel"] = "#00000000"
		palette["zeron.inset.bg"] = if light then "#f8f9faba" else "#0a0c119e"
		palette["zeron.inset.active"] = palette["zeron.inset.bg"]
		palette["zeron.inset.inactive"] = if light then "#f2f4f8bd" else "#101216a6"
		palette["zeron.sidebar.tint"] = if light then "#f7f8fbb0" else "#10121798"
		palette["zeron.island.tint"] = if light then "#fafbfcb0" else "#12151ba0"
		palette["zeron.composer.tint"] = if light then "#fbfcfdb0" else "#1013189e"
		palette["zeron.prose.bubble.bg"] = if light then "#ffffff88" else "#ffffff17"
		palette["zeron.settings.tint"] = if light then "#ffffff78" else "#ffffff0a"
		palette["zeron.selected.flat.bg"] = if light then "#ffffff9e" else "#ffffff1b"
		palette["zeron.menu.tint"] = if light then "#f8f9fae0" else "#161920e0"
		palette["zeron.menu.selected"] = if light then "#ffffffad" else "#ffffff1f"
		palette["surface.raised"] = if light then "#ffffff88" else "#ffffff10"
		palette["hover"] = if light then "#ffffff70" else "#ffffff0d"
		palette["pressed"] = if light then "#ffffffa6" else "#ffffff1a"
		palette["selection.item"] = if light then "#ffffffa8" else "#ffffff1d"
		if light and M.clear() then
			-- A slightly denser label keeps even Crystal legible without
			-- forcing its adaptive sidebar opacity up to Frosted.
			palette["text.tertiary"] = "#2b3552e8"
		elseif M.clear() then
			palette["zeron.inset.bg"] = "#080f1e"
			palette["zeron.inset.active"] = palette["zeron.inset.bg"]
			palette["zeron.inset.inactive"] = "#101828"
			palette["zeron.inset.edge"] = "#bcd7ff42"
			palette["zeron.sidebar.tint"] = "#121b2c"
			palette["zeron.island.tint"] = "#0c1629ca"
			palette["zeron.composer.tint"] = "#13223a"
			palette["zeron.composer.edge"] = "#b4d5ff66"
			palette["zeron.menu.tint"] = "#101a2eeb"
			palette["zeron.selected.flat.bg"] = "#bad7ff22"
			palette["text.primary"] = "#eff5ff"
		end
	end
	local behind = if light then "#000000" else "#ffffff"
	if M.with_sky() then
		behind = colors.mix(behind, palette["zeron.liquid.veil"], dim_opacity())
	end
	local clear = if light then "#ffffff" else "#00030c"
	local smoked = if light then "#d8e0eb" else "#202735"
	local function pane(key: string, index: number, requested: number, backdrop: string): number
		local tint = finish(colors.alpha(palette[key], 1), clear, smoked, requested, index)
		local color, applied = readable(tint, palette["text.secondary"], backdrop, requested, palette["text.tertiary"])
		palette[key] = color
		return applied
	end
	local applied: { [string]: number } = {}
	applied.sidebar = pane("zeron.sidebar.tint", 1, M.sidebar:get(), behind)
	applied.chat = pane("zeron.inset.bg", 2, M.chat:get(), behind)
	pane("zeron.inset.active", 2, M.chat:get(), behind)
	pane("zeron.inset.inactive", 2, M.chat:get(), behind)
	-- A custom new-chat image can cover the sky.
	applied.input = pane("zeron.composer.tint", 3, M.input:get(), if light then "#000000" else "#ffffff")
	local bright, soft = if light then "#ffffff" else "#deeeff68", if light then "#243e5b24" else "#d2def51a"
	palette["zeron.inset.edge"] = finish(palette["zeron.inset.edge"], bright, soft, M.chat:get(), 2)
	palette["zeron.composer.edge"] = finish(palette["zeron.composer.edge"], bright, soft, M.input:get(), 3)
	if M.preset() == "solid" then
		palette["zeron.island.tint"] = palette["zeron.sidebar.tint"]
		palette["zeron.menu.tint"] = palette["zeron.inset.bg"]
		palette["zeron.menu.blur"] = 0
	end
	return { palette = palette, applied = applied }
end)

function M.effective(key: string): number?
	return resolved:get().applied[key]
end

local SOLID_DARK: { [string]: any } = {
	["zeron.inset.radius"] = 16,
	["zeron.inset.inner_radius"] = 15,
	["zeron.inset.bg"] = "#131312",
	["zeron.inset.active"] = "#131312",
	["zeron.inset.inactive"] = "#0f0f0e",
	["zeron.inset.edge"] = "#ffffff14",
	["zeron.inset.focus_edge"] = "#ffffff2b",
	["zeron.sidebar.tint"] = "#10100f",
	["zeron.island.tint"] = "#161614",
	["zeron.island.blur"] = 0,
	["zeron.composer.tint"] = "#181816",
	["zeron.composer.edge"] = "#ffffff1c",
	["zeron.menu.tint"] = "#161614",
	["zeron.menu.blur"] = 0,
	["zeron.menu.selected"] = "#ffffff14",
	["zeron.selected.flat.bg"] = "#ffffff12",
	["zeron.prose.bubble.bg"] = "#1d1d1a",
	["zeron.bar.ink"] = "#e9e9e2",
	["zeron.title"] = "#f5f5f0",
	["surface.raised"] = "#1c1c19",
	["hover"] = "#ffffff0d",
	["pressed"] = "#ffffff17",
	["border"] = "#ffffff1c",
	["border.subtle"] = "#ffffff12",
	["text.primary"] = "#f5f5f0",
	["text.secondary"] = "#d4d4cc",
	["text.tertiary"] = "#8f8f86",
	["text.disabled"] = "#5c5c55",
}

local SOLID_LIGHT: { [string]: any } = {
	["zeron.inset.radius"] = 16,
	["zeron.inset.inner_radius"] = 15,
	["zeron.inset.bg"] = "#ffffff",
	["zeron.inset.active"] = "#ffffff",
	["zeron.inset.inactive"] = "#f8f9fc",
	["zeron.inset.edge"] = "#0c264d16",
	["zeron.inset.focus_edge"] = "#0c264d36",
	["zeron.sidebar.tint"] = "#fafbfd",
	["zeron.island.tint"] = "#ffffff",
	["zeron.island.blur"] = 0,
	["zeron.composer.tint"] = "#ffffff",
	["zeron.composer.edge"] = "#0c264d1f",
	["zeron.menu.tint"] = "#ffffff",
	["zeron.menu.blur"] = 0,
	["zeron.menu.selected"] = "#0c264d0f",
	["zeron.selected.flat.bg"] = "#0c264d0d",
	["zeron.prose.bubble.bg"] = "#f2f4f8",
	["zeron.bar.ink"] = "#1b2540",
	["zeron.title"] = "#1b2540",
	["surface.raised"] = "#f5f7fb",
	["hover"] = "#0c264d0a",
	["pressed"] = "#0c264d14",
	["border"] = "#0c264d1c",
	["border.subtle"] = "#0c264d12",
	["text.primary"] = "#1b2540",
	["text.secondary"] = "#334060",
	["text.tertiary"] = "#64708f",
	["text.disabled"] = "#9aa3ba",
}

function M.theme(base: { [string]: any }?): { [string]: any }?
	if not M.enabled() then
		local kind = ui.theme.kind()
		if kind ~= "dark" and kind ~= "light" then
			return base
		end
		local t = if base then table.clone(base) else {}
		local chosen_map = colors.library():get().chosen
		local chosen_id = if type(chosen_map) == "table" then chosen_map[kind] else nil
		local is_default = chosen_id == nil or chosen_id == "" or chosen_id == "zeron-dark" or chosen_id == "zeron-light"
		if is_default then
			local palette = if kind == "light" then SOLID_LIGHT else SOLID_DARK
			for k, v in palette do t[k] = v end
			t["zeron.composer.solid"] = palette["zeron.composer.tint"]
			t["zeron.menu.solid"] = palette["zeron.menu.tint"]
			-- The title bar and margin continue the same paper as the solo chat.
			t["zeron.window"] = palette["zeron.inset.bg"]
			return t
		end
		-- Respect the user's chosen Cielon color theme (Nord, Catppuccin, Rose Pine, Tokyo Night, etc.)
		-- while keeping Horizon's crisp opaque surfaces and rounded pane geometry.
		local p = colors.find(chosen_id)
		t["zeron.inset.radius"] = 16
		t["zeron.inset.inner_radius"] = 15
		t["zeron.island.blur"] = 0
		t["zeron.menu.blur"] = 0
		if p then
			local sheet = p.card or p.background
			local shell = p.shell or p.background
			local raised = p.raised or sheet
			local light = kind == "light"
			local composer_bg = if light then sheet else colors.mix(sheet, raised, 0.18)
			local island_bg = colors.mix(sheet, raised, if light then 0.20 else 0.24)
			local menu_bg = colors.mix(sheet, raised, if light then 0.08 else 0.32)
			t["zeron.window"] = if chosen_id == "cielon-dark" then sheet else shell
			t["zeron.inset.bg"] = sheet
			t["zeron.inset.active"] = sheet
			t["zeron.inset.inactive"] = colors.mix(sheet, shell, 0.35)
			t["zeron.sidebar.tint"] = shell
			t["zeron.composer.tint"] = composer_bg
			t["zeron.composer.solid"] = composer_bg
			t["zeron.island.tint"] = island_bg
			t["zeron.menu.tint"] = menu_bg
			t["zeron.menu.solid"] = menu_bg
		end
		return t
	end
	local t = base or {}
	for k, v in resolved:get().palette do t[k] = v end
	return t
end

local function sky_layer(prefix: string): Node
	return ui.div {
		id = `{prefix}-sky`,
		absolute = true, left = 0, right = 0, top = 0, bottom = 0,
		pointer_events = "none", aria_hidden = true,
		ui.image {
			id = `{prefix}-art`, opacity = sky_opacity,
			src = "assets/art/glass-sky.webp", fit = "cover", object_position = { 0.50, 0.50 },
			w_full = true, h_full = true, aria_hidden = true,
		},
		ui.div {
			absolute = true, left = 0, right = 0, top = 0, bottom = 0,
			id = `{prefix}-dim`, bg = "$zeron.liquid.veil", opacity = dim_opacity,
		},
	}
end

function M.sky(prefix: string?): Node
	return ui.show(M.with_sky, function(): Node
		return sky_layer(prefix or "liquid")
	end)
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
	let r = select(18., input.params[0].x, input.params[0].x > 0.);
	let p = profile(input.p, input.size, r);
	let uv = input.p / input.size;
	let light = dot(p.yz,vec2(-0.57,-0.82));
	let glow = max(light,-0.52*light) * (0.58 + 0.42*cos(uv.x*5.5 + uv.y*2.));
	let edge = 0.42*exp(-abs(p.x-0.5)*2.3) + 0.045*exp(-abs(p.x)*0.22);
	return vec4(vec3(0.95,0.98,1.), glow*edge + 0.032*pow(1.-uv.y,5.));
}
]])

function M.rim(radius: number?): Node
	return ui.show(M.enabled, ui.div {
		absolute = true, left = 0, top = 0, right = 0, bottom = 0,
		rounded = if radius then ui.raw(radius, "concentric rim inside a scaled glass surface") else "$zeron.inset.inner_radius",
		bg_shader = surface,
		shader_params = { { radius or 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
		pointer_events = "none", aria_hidden = true,
	})
end

-- Bend only the backdrop. Children and text keep their exact layout and pixels.
M.lens = ui.layer_shader(geometry .. [[
fn layer(input: LayerInput) -> vec4<f32> {
	let dims = input.params[0];
	let radius = select(27.,dims.w,input.p.y > input.size.y*0.5);
	let p = profile(input.p,input.size,radius);
	let d = max(0.,p.x);
	let curve = pow(clamp(1.-d/dims.x,0.,1.),2.6);
	let bend = -p.yz * curve * dims.y;
	let split = 0.03*curve;
	let r = zgx_backdrop(input.p + bend*(1.-split)).r;
	let center = zgx_backdrop(input.p + bend);
	let b = zgx_backdrop(input.p + bend*(1.+split)).b;
	let behind = vec3(r,center.g,b);
	let lifted = mix(vec3(dot(behind,vec3(0.21,0.72,0.07))),behind,1.15);
	let tint = mix(lifted,input.color.rgb,input.color.a);
	let lit = dot(p.yz,vec2(-0.58,-0.81));
	let cursor = exp(-pow(abs(input.p.x-dims.z)/110.,2.)) * select(0.,1.,dims.z >= 0.);
	let gleam = max(lit,-0.58*lit) * (0.55 + 0.45*cos(6.*input.p.x/input.size.x));
	let line = exp(-abs(d-0.65)*2.35);
	let reflected = (0.09+gleam*0.42+0.48*cursor)*line + (0.03+0.08*cursor)*curve;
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


local function frame(new_chat: () -> boolean, _light: State<number>): Node
	-- Keep the #liquid-composer anchor without drawing an outer bevel/halo ring.
	local function foot(): any
		return if new_chat() then ui.raw(16, "footer radius") else ui.raw(26, "input radius")
	end
	return ui.div {
		id = "liquid-composer", absolute = true, top = 0, left = 0, right = 0,
		bottom = function(): number
			return if new_chat() then 0 else ui.raw(32, "clear of the session's 32pt toolbar")
		end,
		pointer_events = "none", aria_hidden = true,
		rounded = ui.raw(26, "input radius"), rounded_bl = foot, rounded_br = foot,
		bg = "#00000000",
	}
end

function M.composer(new_chat: () -> boolean, hidden: () -> boolean)
	local light = ui.state("liquid_light", -1)
	return {
		frame = ui.show(function(): boolean
			return not hidden()
		end, frame(new_chat, light)),
		move = function(e: any)
			if M.track() then
				local x = math.floor((e.local_x or 0) / 3) * 3
				if x ~= light:peek() then light:set(x) end
			end
		end,
		hover = function(inside: boolean)
			if not inside then light:set(-1) end
		end,
	}
end

return M
