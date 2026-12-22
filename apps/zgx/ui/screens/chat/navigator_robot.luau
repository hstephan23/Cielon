-- The cuff is painted into the body. Only the hand rotates, behind it.
local motion = require("@ds/motion")
local navigator = require("@account/navigator")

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
	size: Readable<number>,
	drafting: State<boolean>,
	wave_trigger: State<number>,
}

-- Crop the hoodie along the same curve as the horizon below the Captain.
local HORIZON = ui.layer_shader([[
fn layer(input: LayerInput) -> vec4<f32> {
	let x = input.p.x - input.size.x * 0.5;
	let edge = 0.90 * input.size.y + clamp(input.size.y / 200., 0.33, 1.) * 0.00072 * x * x;
	return vec4(input.color.rgb, input.color.a * (1.0 - smoothstep(edge - 0.5, edge + 0.5, input.p.y)));
}
]])

local REST = 4
local INWARD, OUTWARD = -14, 16

M.WavingRobot = ui.component(function(props: Props): Node
	local rig = props.rig
	local visible = ui.use_state(false)
	local angle = ui.use_state(REST)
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
	end)

	local function side(): number
		return ui.raw(props.size:get(), "Navigator illustration square")
	end
	local function hand_side(): number
		return ui.raw(props.size:get() * rig.hand_ratio, "hand cutout scale relative to the body")
	end
	return ui.overlay {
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
		ui.overlay {
			relative = true,
			-- Center the face, allowing for the raised hand on its right.
			x = function(): number return props.size:get() * 0.045 end,
			w_full = true,
			h_full = true,
			ui.image {
				class = "navigator-waving-hand",
				src = rig.hand_src,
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
			ui.image { src = rig.body_src, decode = "sync", w = side, h = side, layer_shader = HORIZON },
		},
	}
end)

return M
