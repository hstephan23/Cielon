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

local REST = 4
local INWARD, OUTWARD = -14, 16

M.WavingRobot = ui.component(function(props: Props): Node
	local rig = props.rig
	local visible = ui.use_state(false)
	local angle = ui.use_state(REST)
	local breath = ui.use_state(0)
	local can_move = ui.computed(function(): boolean
		return visible:get() and not motion.reduced()
	end)

	-- Keep breathing independent of greetings so a click mid-wave never
	-- restarts the body's movement. Both cutouts ride the same transform.
	ui.effect(function()
		anime.utils.remove(breath)
		if not can_move:get() then
			breath:set(0)
		elseif props.drafting:get() then
			anime.animate(breath, { value = 0, duration = 230, ease = "outQuad", frameRate = 60 })
		else
			anime.animate(breath, {
				value = 1, duration = 1800, ease = "inOutSine", frameRate = 60,
				loop = true, alternate = true,
			})
		end
	end)

	local last_wave = props.wave_trigger:peek()
	ui.effect(function()
		local trigger = props.wave_trigger:get()
		local greet = trigger ~= last_wave
		last_wave = trigger
		anime.utils.remove(angle)
		if not can_move:get() then
			angle:set(REST)
		elseif props.drafting:get() then
			anime.animate(angle, { value = REST, duration = 230, ease = "outQuad", frameRate = 60 })
		else
			-- Approach the first turn from the actual pose, also on a second
			-- click during a greeting. The idle loop starts at that same turn.
			local start = angle:peek()
			anime.animate(angle, {
				value = if greet then { start, INWARD, OUTWARD, INWARD, OUTWARD, INWARD } else { start, INWARD },
				duration = if greet then 900 else 380,
				ease = "inOutSine",
				frameRate = 60,
				onComplete = function()
					if visible:peek() and not motion.reduced_now() and not props.drafting:peek() then
						anime.animate(angle, {
							value = { INWARD, OUTWARD }, duration = 720, ease = "inOutSine", frameRate = 60,
							loop = true, alternate = true,
						})
					end
				end,
			})
		end
	end)
	ui.on_cleanup(function()
		anime.utils.remove(angle)
		anime.utils.remove(breath)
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
			w_full = true,
			h_full = true,
			y = function(): number
				-- The art has more transparent padding above the cap than below the hoodie.
				return ui.raw(-math.min(4, props.size:get() * 0.025) * breath:get(), "breathing within the cap padding")
			end,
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
			ui.image { src = rig.body_src, decode = "sync", w = side, h = side },
		},
	}
end)

return M
