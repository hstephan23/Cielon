-- Shared by the new Navigator form, the Mission Board and Navigator cards.
local ds = require("@ds")
local field = require("@ds/field")
local motion = require("@ds/motion")
local navigator = require("@account/navigator")
local sessions = require("@account/sessions")

local M = {}

-- Rotate about the neutral axis. Keep the original pixel (including its
-- alpha) when tint is off, or the source has no chroma to rotate.
M.WGSL_HUE_ROTATE = [[
fn navigator_tint(input: LayerInput) -> vec4<f32> {
	let rgb = input.color.rgb;
	if (input.params[0].y <= 0.5 || (rgb.r == rgb.g && rgb.g == rgb.b)) {
		return input.color;
	}
	let angle = input.params[0].x;
	let axis = vec3<f32>(0.57735026919);
	let neutral = axis * dot(axis, rgb);
	let rotated = rgb * cos(angle) + cross(axis, rgb) * sin(angle) + neutral * (1.0 - cos(angle));
	let lifted = neutral + (rotated - neutral) * 1.12;
	return vec4<f32>(clamp(lifted, vec3<f32>(0.0), vec3<f32>(1.0)), input.color.a);
}
]]

M.PORTRAIT_TINT = ui.layer_shader(M.WGSL_HUE_ROTATE .. [[
fn layer(input: LayerInput) -> vec4<f32> {
	return navigator_tint(input);
}
]])

function M.tint_params(palette: navigator.NavigatorPalette): { { number } }
	return { { palette.hue_shift_deg * math.pi / 180, if palette.is_custom then 1 else 0, 0, 0 } }
end

-- Horizon's 16 Observatory portraits share a helmet, visor and neck rig.
-- These anchors belong to that artwork only, never the picker or Home rig.
local HUB_PORTRAIT = ui.layer_shader(M.WGSL_HUE_ROTATE .. [[
fn layer(input: LayerInput) -> vec4<f32> {
	let gesture = input.params[1];
	if (all(gesture.xyz == vec3<f32>(0.0))) { return navigator_tint(input); }
	let uv = input.p / max(input.size, vec2<f32>(1.0));
	let joint = vec2<f32>(0.476, 0.718);
	let neck = 1.0 - smoothstep(0.63, 0.76, uv.y);
	let tilt = (gesture.y + 0.056 * gesture.z) * neck;
	let cs = cos(tilt);
	let sn = sin(tilt);
	let v = uv - joint + vec2<f32>(0.0, 0.016 * gesture.z * neck);
	let pos = joint + vec2<f32>(cs * v.x + sn * v.y, cs * v.y - sn * v.x);
	var paint = input;
	paint.color = zgx_sample(pos * input.size);
	// Mechanical eyelids slide over the inner glass. The outer metal rim
	// and the specular highlights on the rest of the face stay in place.
	let left = pos.x < 0.456;
	let center = select(vec2<f32>(0.590, 0.467), vec2<f32>(0.334, 0.500), left);
	let radius = select(vec2<f32>(0.065, 0.066), vec2<f32>(0.057, 0.060), left);
	let lens = (pos - center) / radius;
	let inside = 1.0 - smoothstep(0.86, 1.05, length(lens));
	let seam = lens.y + 0.12 * lens.x + 0.16 * (1.0 - lens.x * lens.x);
	let close = smoothstep(0.98, 1.16, abs(seam) + 1.16 * gesture.x);
	let trim = zgx_sample((center + radius * vec2<f32>(0.60, 0.08)) * input.size);
	let lid = vec3<f32>(0.04, 0.055, 0.08) + trim.rgb * (0.16 + 0.11 * lens.y);
	let line = 1.0 - smoothstep(0.025, 0.19, abs(seam));
	let light = lid + (trim.rgb * 0.8 + vec3<f32>(0.11)) * line;
	paint.color = vec4<f32>(mix(paint.color.rgb, light, inside * close * smoothstep(0.0, 0.2, gesture.x)), paint.color.a);
	return navigator_tint(paint);
}
]])

M.HubPortrait = ui.component(function(props: { src: string, size: () -> number, snapshot: State<any> }): Node
	local visible = ui.use_state(false)
	local blink, tilt, look = ui.use_state(0), ui.use_state(0), ui.use_state(0)
	local idle: (() -> ())? = nil
	local function stop()
		if idle then idle(); idle = nil end
		anime.utils.remove(blink)
		anime.utils.remove(tilt)
		anime.utils.remove(look)
	end
	ui.on_cleanup(stop)

	-- Do not restart a gesture for unrelated changes to the same feed.
	local owner = ui.computed(function(): string
		local st = props.snapshot:get()
		return if st then st.nav_id else ""
	end)
	local needs_input = ui.computed(function(): boolean
		local st = props.snapshot:get()
		return st ~= nil and st.has_alert
	end)
	local last, pending = "", false
	ui.effect(function()
		local id, alert = owner:get(), needs_input:get()
		local fresh = alert and (not pending or id ~= last)
		last, pending = id, alert
		local level = motion.level()
		stop()
		blink:set(0); tilt:set(0); look:set(0)
		if not visible:get() or level == 0 or id == "" then return end
		if alert then
			if fresh then
				anime.animate(look, {
					value = { 0, if level == 2 then 1.3 else 1, 0.85, 0.85, 0 },
					duration = 1100, ease = "inOutSine",
				})
			end
			return
		end
		-- Different tempos for Navigators that share the same portrait.
		-- A single sparse timer sleeps between gestures, with no frame loop.
		local seed = 0
		for i = 1, #id do seed = (seed * 31 + string.byte(id, i)) % 997 end
		local count = 0
		idle = ui.every((if level == 2 then 3700 else 6100) + seed * 2, function()
			anime.animate(blink, { value = { 0, 1, 0 }, duration = 186, ease = "inOutSine" })
			if count % 2 == 0 then
				local side = if (seed + count / 2) % 2 == 0 then 1 else -1
				anime.animate(tilt, {
					value = { 0, side * (if level == 2 then 0.070 else 0.038), 0 },
					duration = 780 + seed % 200, ease = "inOutSine",
				})
			end
			count += 1
		end)
	end)
	return ui.image {
		id = "horizon-captain-portrait", src = props.src, w = props.size, h = props.size, fit = "contain", shrink = 0,
		on_visible = function(shown: boolean) visible:set(shown) end,
		layer_shader = HUB_PORTRAIT,
		layer_on = function(): boolean
			local st = props.snapshot:get()
			return st ~= nil and (st.palette.is_custom or blink:get() > 0 or tilt:get() ~= 0 or look:get() > 0)
		end,
		layer_params = function(): { { number } }
			local st = props.snapshot:get()
			if not st then return {} end
			local params = M.tint_params(st.palette)
			params[2] = { blink:get(), tilt:get(), look:get(), 0 }
			return params
		end,
	}
end)

type Neighbor = { id: string, name: string, hue: number, same_project: boolean }

function M.workspace_hues(exclude_chat_id: string?, current_project_id: string?): { Neighbor }
	local used: { Neighbor } = {}
	for _, c in sessions.now:get().chats do
		if c.kind == "navigator" and c.id ~= exclude_chat_id then
			table.insert(used, {
				id = c.id,
				name = navigator.chat_name(c, c.navigator),
				hue = navigator.chat_palette(c, c.navigator).hue,
				same_project = current_project_id ~= nil and c.project == current_project_id,
			})
		end
	end
	return used
end

function M.suggest_for_workspace(exclude_chat_id: string?, project_id: string?, seed: number?, avoid: { number }?): number
	local used = M.workspace_hues(exclude_chat_id, project_id) :: { navigator.UsedHueEntry }
	local index = seed or #used
	local hue = navigator.suggest_hue(used, index, avoid)
	-- In a crowded workspace the best contrast can outweigh the soft
	-- preference for variety. Reserve earlier picks too if one repeats.
	if avoid and table.find(avoid, hue) then
		for _, h in avoid do table.insert(used, { hue = h }) end
		hue = navigator.suggest_hue(used, index, avoid)
	end
	return hue
end

export type Props = {
	avatar_id: () -> string,
	seed: string?,
	exclude_chat_id: string?,
	project_id: (() -> string?)?,
	name: State<string>,
	hue: State<number?>,
	is_original: State<boolean>,
	show_name: boolean?,
	show_save: boolean?,
	save_label: string?,
	on_change: (() -> ())?,
	on_save: (() -> ())?,
	-- Beside the avatar grid, show the short form with a link to the full editor.
	on_customize: (() -> ())?,
}

-- A separate sky layer lets all four gradient colors follow the slider
-- without rebuilding the portrait or the text on each drag.
local SKY = ui.layer_shader([[
fn layer(input: LayerInput) -> vec4<f32> {
	let uv = input.p / max(input.size, vec2<f32>(1.0));
	let p = (uv - vec2<f32>(0.91, 0.17)) * vec2<f32>(2.7, 0.83);
	let r = length(p);
	var sky = mix(input.params[3].rgb, input.params[2].rgb, 1.0 - smoothstep(0.38, 1.78, r));
	sky = mix(sky, input.params[1].rgb, 1.0 - smoothstep(0.1, 0.89, r));
	sky = mix(sky, input.params[0].rgb, 0.85 * (1.0 - smoothstep(0.0, 0.58, r)));
	let orbit = abs(length(p * vec2<f32>(1.0, 0.72)) - 0.75);
	sky += vec3<f32>(0.17 * (1.0 - smoothstep(0.0, 0.012, orbit)));
	return vec4<f32>(sky, input.color.a);
}
]])

local function preview(props: Props, palette: State<navigator.NavigatorPalette>): Node
	return ui.row {
		id = "navigator-identity-preview",
		relative = true,
		w_full = true,
		items = "center",
		gap = "$space.2",
		pl = "$space.3",
		pr = "$space.1",
		py = "$space.1",
		ui.div {
			absolute = true, left = 0, top = 0, right = 0, bottom = 0,
			rounded = "$radius.lg",
			bg = ui.raw("#17181f", "dark base of the sky in either theme"),
			layer_shader = SKY,
			layer_params = function(): { string }
				local p = palette:get()
				return { p.light, p.hi, p.mid, p.lo }
			end,
		},
		ui.column {
			grow = 1, min_w = 0,
			gap = "$zeron.space.hair",
			ds.FadeText {
				function(): string
					return navigator.display_name(props.name:get(), props.avatar_id(), props.seed)
				end,
				w_full = true,
				text_size = "$font.size.md",
				weight = "$font.weight.semibold",
				color = ui.raw("#ffffff", "name on the dark side of the preview"),
			},
			ui.row {
				w_full = true, min_w = 0, items = "center", gap = "$space.1",
				text_size = "$font.size.xs",
				color = ui.raw("#ffffffde", "secondary text over the dark sky"),
				ds.FadeText {
					function(): string return palette:get().variant end,
					shrink = 1, tabular = true,
				},
				ui.text {
					function(): string return string.upper(palette:get().color) end,
					shrink = 0, literal = true, tabular = true,
				},
			},
		},
		ui.image {
			src = function(): string return navigator.avatar_src(props.avatar_id(), props.seed) end,
			w = 56, h = 56, shrink = 0, fit = "contain",
			aria_hidden = true,
			layer_shader = M.PORTRAIT_TINT,
			layer_on = function(): boolean return palette:get().is_custom end,
			layer_params = function(): { { number } } return M.tint_params(palette:get()) end,
		},
	}
end

-- Use the same field chrome as ds.TextField, with IDs on the native inputs
-- and controlled text for the hex value while a partial color is being typed.
local function input(options: InputProps, width: number?): Node
	local focused = ui.use_state(false)
	local ref = ui.ref()
	options.ref = ref
	options.select_on_focus = true
	options.autocorrect = false
	options.spellcheck = false
	return field.frame {
		size = "sm",
		focused = focused,
		hovered = ui.use_state(false),
		w = if width then ui.raw(width, "room for the hex value and field insets") else nil,
		w_full = width == nil,
		shrink = 0,
		on_click = function()
			local el = ref:peek()
			if el then el:focus() end
		end,
		ui.input(field.input(options, "sm", focused)),
	}
end

local function name_field(props: Props): Node
	local previous = props.name:peek()
	ui.effect(function()
		local raw = props.name:get()
		-- Keep spaces while typing. The account store normalizes them on save.
		if #raw > navigator.NAME_MAX_CHARS then
			local cut = utf8.offset(raw, navigator.NAME_MAX_CHARS + 1)
			if cut then
				raw = string.sub(raw, 1, cut - 1)
				props.name:set(raw)
			end
		end
		if raw ~= previous then
			previous = raw
			if props.on_change then props.on_change() end
		end
	end)
	return ui.column {
		w_full = true,
		gap = "$space.1",
		field.label("Navigator name", "sm"),
		input({
			id = "navigator-name-input",
			label = "Navigator name",
			value = props.name,
			placeholder = function(): string
				return navigator.default_name_for(props.avatar_id(), props.seed)
			end,
		}, nil),
	}
end

local function swatch(index: number, hue: number, palette: State<navigator.NavigatorPalette>, select_hue: (number) -> ()): Node
	local tone = navigator.tone_for_hue(hue)
	local function selected(): boolean
		local p = palette:get()
		return p.is_custom and p.hue == hue
	end
	return ui.button {
		id = `navigator-color-swatch-{index}`,
		label = tone.variant,
		tooltip = `{tone.variant} · {string.upper(tone.color)}`,
		pressed = selected,
		w = 30, h = 30, p = 0,
		cursor = "pointer",
		items = "center", justify = "center",
		rounded = "$radius.full",
		bg = "#00000000",
		border = 1,
		border_color = function(): string return if selected() then "$text.primary" else "#00000000" end,
		hover = { border_color = "$text.secondary" },
		on_click = function() select_hue(hue) end,
		ui.row {
			w = 24, h = 24,
			rounded = "$radius.full",
			bg = ui.raw(tone.color, "the suggested Navigator accent"),
			border = 1, border_color = "$border.subtle",
			items = "center", justify = "center",
			ui.show(selected, ds.Icon { name = "check", size = 14, color = ui.raw(tone.lo, "contrast on the light swatch") }),
		},
	}
end

M.Editor = ui.component(function(props: Props): Node
	local function project(): string?
		return if props.project_id then props.project_id() else nil
	end
	local palette = ui.computed(function(): navigator.NavigatorPalette
		return navigator.palette_for(props.avatar_id(), if props.is_original:get() then nil else props.hue:get(), props.seed)
	end)
	local neighbors = ui.computed(function(): { Neighbor }
		return M.workspace_hues(props.exclude_chat_id, project())
	end)
	local slider = ui.use_state(palette:peek().hue)
	ui.effect(function() slider:set(palette:get().hue) end)

	local function select_hue(h: number?)
		ui.batch(function()
			props.is_original:set(h == nil)
			props.hue:set(h)
			if props.on_change then props.on_change() end
		end)
	end

	-- Keep the choices still while the slider moves. Re-evaluate the workspace
	-- for each new suggestion, with the previous choices as extra neighbors.
	local choices: { number } = {}
	local swatches: { Node } = {}
	for i = 1, 6 do
		local h = M.suggest_for_workspace(props.exclude_chat_id, project(), nil, choices)
		table.insert(choices, h)
		table.insert(swatches, swatch(i, h, palette, select_hue))
	end
	local seen: { number } = { palette:peek().hue }
	local function another()
		local current = palette:peek().hue
		if not table.find(seen, current) then table.insert(seen, current) end
		if #seen >= 360 then seen = { current } end
		local h = M.suggest_for_workspace(props.exclude_chat_id, project(), #neighbors:peek() + #seen, seen)
		table.insert(seen, h)
		select_hue(h)
	end

	local function contrast_hint(): string
		local h = palette:get().hue
		for _, other in neighbors:get() do
			if navigator.hue_distance(h, other.hue) < 8 then
				return `Close to {other.name}’s color. Try another for more contrast.`
			end
		end
		return "Use the slider or paste a hex color to set the hue."
	end

	local function set_hex(raw: string)
		local hue = navigator.hex_to_hue(raw)
		if hue ~= nil then select_hue(hue) end
	end
	local compact = props.on_customize ~= nil
	return ui.column {
		w_full = true,
		min_w = 0,
		gap = "$space.2",
		if not compact then preview(props, palette) else nil,
		if props.show_name ~= false then name_field(props) else nil,
		ui.row {
			w_full = true,
			items = "center",
			justify = "between",
			table.unpack(swatches),
		},
		if not compact then ui.row {
			w_full = true,
			items = "center",
			gap = "$space.3",
			ds.Slider {
				label = "Custom hue",
				value = slider, min = 0, max = 359, step = 1,
				grow = 1,
				on_change = select_hue,
			},
			input({
				id = "navigator-color-hex",
				label = "Custom hex color",
				placeholder = "#RRGGBB",
				value = function(): string return string.upper(palette:get().color) end,
				on_change = function(raw: string)
					-- Only accept shorthand on commit, so the halfway point
					-- of a six-digit entry doesn't pick an unrelated color.
					if string.match(raw, "%x%x%x%x%x%x") then set_hex(raw) end
				end,
				on_commit = set_hex,
			}, 86),
		} else nil,
		if not compact then ui.text {
			contrast_hint,
			literal = true, live = "polite",
			w_full = true, wrap = true,
			text_size = "$font.size.xs",
			line_height = "$font.line.xs",
			color = "$text.secondary",
		} else nil,
		ui.row {
			w_full = true,
			items = "center",
			gap = "$space.1",
			ds.Button {
				id = "navigator-color-try-another",
				tone = "secondary", size = "xs",
				on_click = another,
				ui.text { "Try another", literal = true },
			},
			ds.Button {
				id = "navigator-color-reset",
				tone = "ghost", size = "xs",
				tooltip = "Restore the original portrait colors",
				on_click = function() select_hue(nil) end,
				ui.text { "Reset", literal = true },
			},
			ui.div { grow = 1 },
			if props.on_customize then ds.Button {
				id = "navigator-color-customize",
				tone = "ghost", size = "xs",
				on_click = props.on_customize,
				ui.text { "Customize color", literal = true },
				ds.Icon { name = "alt-arrow-right", size = 12 },
			} else nil,
			if props.show_save then ds.Button {
				id = "navigator-identity-save",
				tone = "primary", size = "sm",
				on_click = props.on_save,
				ui.text { props.save_label or "Save", literal = true },
			} else nil,
		},
	}
end)

return M
