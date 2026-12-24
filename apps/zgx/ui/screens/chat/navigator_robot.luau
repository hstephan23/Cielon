-- The cuff is painted into the body. Only the hand rotates, behind it.
local motion = require("@ds/motion")
local navigator = require("@account/navigator")
local NavIdentity = require("@app/screens/chat/navigator_identity")

local M = {}

local HALO = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / max(input.size, vec2<f32>(1.0));
	let radius = length(uv - vec2<f32>(0.5));
	let glow = 1.0 - smoothstep(0.16, 0.46, radius);
	let ink = dot(input.params[1].rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
	let strength = mix(0.14, 0.28, smoothstep(0.2, 0.8, ink));
	return vec4<f32>(input.params[0].rgb, strength * glow);
}
]])

export type Props = {
	rig: navigator.WavingRig,
	palette: (() -> navigator.NavigatorPalette)?,
	size: State<number>,
	drafting: State<boolean>,
	wave_trigger: State<number>,
}

-- The hand's texture is a separate cutout. Project both pieces into the
-- body square so one diagonal sweep paints the selected accent onto them.
local REVEAL = NavIdentity.WGSL_HUE_ROTATE .. [[
fn reveal(input: LayerInput, uv: vec2<f32>) -> vec4<f32> {
	let color = navigator_tint(input);
	let progress = input.params[0].z;
	if (progress >= 1.0 || input.params[0].y < 0.5) { return color; }
	let front = 1.28 * progress - 0.14 - dot(uv, vec2<f32>(0.39, 0.61));
	let sheen = 1.0 - smoothstep(0.0, 0.054, abs(front));
	let rgb = mix(input.color.rgb, color.rgb, smoothstep(-0.095, 0.095, front));
	return vec4<f32>(mix(rgb, input.params[2].rgb, sheen * input.params[0].w), color.a);
}
]]
local HAND_TINT = ui.layer_shader(REVEAL .. [[
fn layer(input: LayerInput) -> vec4<f32> {
	let uv = (input.p / max(input.size, vec2<f32>(1.0)) - vec2<f32>(0.5)) * input.params[1].z + input.params[1].xy;
	return reveal(input, uv);
}
]])
-- Crop the hoodie along the same curve as the horizon below the Captain.
local HORIZON_TINT = ui.layer_shader(REVEAL .. [[
fn layer(input: LayerInput) -> vec4<f32> {
	let color = reveal(input, input.p / max(input.size, vec2<f32>(1.0)));
	let x = input.p.x - input.size.x * 0.5;
	let edge = 0.90 * input.size.y + clamp(input.size.y / 200., 0.33, 1.) * 0.00072 * x * x;
	return vec4(color.rgb, color.a * (1.0 - smoothstep(edge - 0.5, edge + 0.5, input.p.y)));
}
]])

local REST = 4
local INWARD, OUTWARD = -14, 16

M.WavingRobot = ui.component(function(props: Props): Node
	local rig = props.rig
	local palette = props.palette
	local halo = ui.ref()
	local reveal = ui.use_state(1)
	local function tint(): { { number } }
		if not palette then return { { 0, 0, 1, 0 } } end
		local p = palette()
		local params = NavIdentity.tint_params(p)
		params[1][3] = reveal:get()
		params[1][4] = if motion.level() == 2 then 0.52 else 0.32
		params[2] = { rig.pivot_x, rig.pivot_y, rig.hand_ratio, 0 }
		params[3] = { p.glow[1], p.glow[2], p.glow[3], 1 }
		return params
	end
	-- Update just the glow uniforms. Changing color must never remount the
	-- hand or start a new greeting.
	local function sync_glow(node: Element)
		local glow = if palette then palette().glow else rig.glow
		anime.utils.set(node, { shaderParam0 = glow[1], shaderParam1 = glow[2], shaderParam2 = glow[3] })
	end
	ui.effect(function()
		local node = halo:get()
		if node then sync_glow(node) end
	end)
	local visible = ui.use_state(false)
	local angle = ui.use_state(REST)
	-- Reveal a generated accent once on creation. Hover, typing and slider
	-- edits never replay the sweep. Reset always restores original pixels.
	if motion.horizon then
		local entered = false
		ui.effect(function()
			if not visible:get() or props.drafting:get() then
				anime.utils.remove(reveal)
				reveal:set(1)
				return
			end
			local level = motion.level()
			local first = not entered
			entered = true
			if level == 0 or not palette or not palette().is_custom then
				anime.utils.remove(reveal)
				reveal:set(1)
			elseif first then
				reveal:set(0)
				anime.animate(reveal, {
					value = 1, duration = if level == 2 then 880 else 580, ease = "inOutSine",
				})
			end
		end)
	end
	-- Greet on entry and when the last word or attachment disappears. A
	-- second greeting starts at the current turn, without snapping the hand.
	local last_wave = props.wave_trigger:peek()
	ui.effect(function()
		local trigger = props.wave_trigger:get()
		local replay = trigger ~= last_wave
		last_wave = trigger
		anime.utils.remove(angle)
		if not visible:get() or motion.reduced() or props.drafting:get() then
			angle:set(REST)
			return
		end
		anime.animate(angle, {
			value = { angle:peek(), INWARD, OUTWARD, INWARD, OUTWARD, INWARD, REST },
			duration = if replay then 960 else 1284,
			ease = "inOutSine",
			frameRate = 60,
		})
	end)
	ui.on_cleanup(function()
		anime.utils.remove(angle)
		anime.utils.remove(reveal)
	end)

	local function side(): number
		return ui.raw(props.size:get(), "Navigator illustration square")
	end
	local function hand_side(): number
		return ui.raw(props.size:get() * rig.hand_ratio, "hand cutout scale relative to the body")
	end
	return ui.overlay {
		ref = halo,
		w = side,
		h = side,
		overflow = "hidden",
		aria_hidden = true,
		pointer_events = "none",
		on_visible = function(shown: boolean)
			visible:set(shown)
		end,
		bg_shader = HALO,
		shader_params = { { rig.glow[1], rig.glow[2], rig.glow[3], 1 }, "$text.primary" },
		on_mount = sync_glow,
		ui.overlay {
			relative = true,
			-- Center the face, allowing for the raised hand on its right.
			x = function(): number return props.size:get() * 0.045 end,
			w_full = true,
			h_full = true,
			ui.image {
				class = "navigator-waving-hand",
				src = rig.hand_src,
				layer_shader = HAND_TINT,
				layer_on = function(): boolean return palette ~= nil and palette().is_custom end,
				layer_params = tint,
				decode = "sync",
				absolute = true,
				w = hand_side,
				h = hand_side,
				left = function(): number
					return ui.raw(props.size:get() * (rig.pivot_x - rig.hand_ratio / 2), "center the hand on the wrist horizontally")
				end,
				top = function(): number
					return ui.raw(props.size:get() * (rig.pivot_y - rig.hand_ratio / 2), "center the hand on the wrist vertically")
				end,
				rotate = function(): number
					return ui.raw(angle:get(), "wave in degrees around the cutout center")
				end,
			},
			-- The 384px body exceeds the default synchronous decode limit.
			-- Show both layers in the first frame, including on an icon change.
			ui.image {
				src = rig.body_src, decode = "sync", w = side, h = side,
				layer_shader = HORIZON_TINT,
				layer_params = tint,
			},
		},
	}
end)

return M
