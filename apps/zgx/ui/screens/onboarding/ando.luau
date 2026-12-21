-- Shared Ando-inspired onboarding primitives + Details Vault Liquid Arrow Button (vault:button-06)
-- All spacing/type/color choices use zgx theme tokens or documented ui.raw(...) exceptions for zero design-lint warnings.

local ds = require("@ds")
local field = require("@ds/field")
local motion = require("@ds/motion")
local state = require("./state")

local M = {}

-- Exact Ando palette & motion tokens
M.RING_BLUE = "#51a6f5"
M.RING_BLUE_GLOW = "#51a6f52e"
M.RING_GREEN = "#75db84"
M.RING_GREEN_GLOW = "#75db842e"
M.RING_DANGER = "#fb2c36"
M.RING_DANGER_GLOW = "#fb2c362e"
M.SUCCESS_BADGE = ui.raw("#22c55e", "Ando confirmation checkmark badge")

M.EASE_OUT_QUART = "cubicBezier(.165,.84,.44,1)"
M.EASE_BOUNCE = "cubicBezier(.34,1.56,.64,1)"
M.STAGGER_BLOCK = 100

-- =====================================================================
-- 1. ANDO GLIMM IRIDESCENT SWEEP SHADER (WGSL port of #51A6F5 -> #75DB84)
--    params[0] = { progress (0..1), alpha (0..1), hue_shift, 0 }
-- =====================================================================

M.GLIMM_SWEEP_SHADER = ui.shader([[
fn glimm_pal(t: f32) -> vec3<f32> {
  let a = vec3(0.388, 0.755, 0.739);
  let b = vec3(-0.071, -0.104, 0.222);
  return a + b * cos(6.2831853 * t);
}

fn fill(input: FillInput) -> vec4<f32> {
  let u_progress = input.params[0].x;
  let u_alpha = input.params[0].y;
  if (u_alpha <= 0.002) {
    return vec4(0.0);
  }
  let uv = input.p / max(input.size, vec2(1.0));
  let axis = uv.x;
  let cross_v = uv.y;
  let pos = -0.2 + u_progress * 1.4;
  let tw = input.time;

  let wave_x =
    sin(cross_v * 6.0 + tw * 1.3) * 0.020
    + sin(cross_v * 13.0 - tw * 0.9 + 1.4) * 0.012
    + sin(cross_v * 21.0 + tw * 1.7 + 2.6) * 0.006;

  let d = (axis - pos) - wave_x;
  let band_tight = 14.0;
  let band = exp(-d * d * band_tight);
  let dh = -2.0 * d * band_tight * band;
  let n = normalize(vec3(-dh * 0.18, 0.0, 1.0));

  let trail = pow(clamp(0.5 - d * 1.3, 0.0, 1.0), 2.5) * 0.30;
  let intensity = max(band * 0.95, trail);
  let vfade = smoothstep(0.0, 0.015, cross_v) * smoothstep(1.0, 0.985, cross_v);

  let t = n.x * 0.45 + n.y * 0.30 + axis * 1.4 + cross_v * 0.35 + input.params[0].z + input.time * 0.04;
  let col = glimm_pal(t);

  let view_v = vec3(0.0, 0.0, 1.0);
  let light_v = normalize(vec3(0.35, 0.55, 0.9));
  let half_v = normalize(light_v + view_v);
  let ndoth = clamp(dot(n, half_v), 0.0, 1.0);
  let ndotv = clamp(dot(n, view_v), 0.0, 1.0);
  let fresnel = pow(1.0 - ndotv, 3.0);
  let spec = pow(ndoth, 80.0);

  let entry_fade = mix(0.2, 1.0, 4.0 * u_progress * (1.0 - u_progress));
  let body_a = intensity * vfade * u_alpha * entry_fade * 0.42;
  let high_mask = band * vfade * u_alpha * entry_fade * 0.55;
  let high_emit = (col * fresnel * 0.55 + vec3(spec) * 0.95) * high_mask;
  let high_a = (fresnel * 0.35 + spec * 0.75) * high_mask;

  let out_a = clamp(body_a + high_a, 0.0, 0.85);
  if (out_a <= 0.002) {
    return vec4(0.0);
  }
  let rgb = (col * body_a + high_emit) / max(out_a, 0.001);
  return vec4(clamp(rgb, vec3(0.0), vec3(1.0)), out_a);
}
]], { fps = 60 })

export type GlimmHandle = {
	trigger: (peak: number?) -> (),
	overlay: () -> Node,
}

function M.create_glimm(state_key: string): GlimmHandle
	local active = ui.state(state_key, false)
	active:set(false)
	local ref = ui.ref()
	local anims: { Animation } = {}

	local function trigger(peak: number?)
		if motion.reduced_now() then
			return
		end
		for _, a in anims do
			a:cancel()
		end
		table.clear(anims)
		active:set(true)
		local peak_alpha = peak or 0.9
		ui.after(16, function()
			local el = ref:peek()
			if not el then
				return
			end
			table.insert(anims, anime.animate(el, {
				shaderParam0 = { 0, 1 },
				duration = 1100,
				ease = M.EASE_OUT_QUART,
			}))
			table.insert(anims, anime.animate(el, {
				shaderParam1 = { peak_alpha, peak_alpha },
				duration = 1100,
				ease = "linear",
			}))
			table.insert(anims, anime.animate(el, {
				shaderParam1 = { peak_alpha, 0 },
				delay = 1100,
				duration = 700,
				ease = "inOutCubic",
			}))
			ui.after(1850, function()
				active:set(false)
			end)
		end)
	end

	local function overlay(): Node
		return ui.show(function()
			return active:get() :: boolean
		end, function()
			return ui.div {
				id = `{state_key}-overlay`,
				ref = ref,
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = "none",
				bg_shader = M.GLIMM_SWEEP_SHADER,
				shader_params = { { 0, 0, 0.15, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
			}
		end)
	end

	return {
		trigger = trigger,
		overlay = overlay,
	}
end

-- =====================================================================
-- 2. DETAILS VAULT: LIQUID ARROW BUTTON (vault:button-06)
--    Exact cubic polynomial smooth-min SDF field in Metal WGSL:
--    --size: 40px, --overlap: 4px, --travel: 11.8px, 880ms cubicBezier(0.14,0.9,0.16,1), 45deg arrow rotation.
--    params[0] = fill color RGBA (theme-resolved "$text.primary")
--    params[1] = { value (0..1), overlap (4.0), travel (11.8), 0 }
-- =====================================================================

local LIQUID_SIZE = 40
local LIQUID_OVERLAP = 4.0
local LIQUID_TRAVEL = 11.8
local LIQUID_DURATION = 880
local LIQUID_EASE = "cubicBezier(.14,.9,.16,1)"
local LIQUID_ROTATION = 45

local INVERSE_SPINNER_SHADER = ui.shader([[
fn sp_arc(d: vec2<f32>, R: f32, c: f32, ha: f32, hw: f32) -> f32 {
  var th = degrees(atan2(d.x, -d.y));
  var da = th - c;
  da = da - 360.0 * round(da / 360.0);
  if (abs(da) <= ha) {
    return abs(length(d) - R) - hw;
  }
  let e = radians(c + sign(da) * ha);
  return length(d - vec2(sin(e), -cos(e)) * R) - hw;
}

fn fill(input: FillInput) -> vec4<f32> {
  let ink = input.params[0];
  let hw = 0.85;
  let d = input.p - input.size * 0.5;
  let R = min(input.size.x, input.size.y) * 0.5 - hw - 0.5;
  let groove = clamp(0.5 - (abs(length(d) - R) - hw) * input.scale, 0.0, 1.0) * 0.24;
  let t = input.time;
  let len = 45.0 + 220.0 * (0.5 - 0.5 * cos(t * 2.4));
  let c = t * 320.0 + len * 0.5;
  let ha = len * 0.5;
  let arc = clamp(0.5 - sp_arc(d, R, c, ha, hw) * input.scale, 0.0, 1.0);
  return vec4(ink.rgb, ink.a * max(arc, groove));
}
]], { fps = 60 })

local LIQUID_BUTTON_SHADER = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
  let col = input.params[0];
  let v = clamp(input.params[1].x, 0.0, 1.0);
  let overlap = input.params[1].y;
  let travel = input.params[1].z;

  let h = max(input.size.y, 1.0);
  let r = h * 0.5;
  let root_w = max(input.size.x - travel, h);
  let pill_w = root_w - h + overlap;
  let pill_left = r;
  let pill_right = max(pill_w - r, r);
  let circle_rest = root_w - r;
  let offset = travel * v;
  let circle_cx = circle_rest + offset;

  let p = input.p;
  let px_clamped = clamp(p.x, pill_left, pill_right);
  let a = length(p - vec2(px_clamped, r)) - r;
  let b = length(p - vec2(circle_cx, r)) - r;

  let rem = clamp((1.0 - v) / 0.1, 0.0, 1.0);
  let k = r * 1.05 * rem * rem * (3.0 - 2.0 * rem);

  var d = min(a, b);
  if (k > 0.0001) {
    let blend = max(k - abs(a - b), 0.0) / k;
    d = d - (blend * blend * blend * k / 6.0);
  }

  let cov = clamp(0.5 - d * input.scale, 0.0, 1.0);
  if (cov <= 0.002) {
    return vec4(0.0);
  }
  return vec4(col.rgb, col.a * cov);
}
]])

export type LiquidButtonProps = {
	id: string?,
	label: string | Message | () -> string,
	disabled: (() -> boolean)?,
	loading: (() -> boolean)?,
	on_click: (() -> ())?,
	state_prefix: string?,
}

function M.LiquidArrowButton(props: LiquidButtonProps): Node
	local prefix = props.state_prefix or (props.id or "liquid_btn")
	local hovered = ui.state(`{prefix}_hovered`, false)
	local focused = ui.state(`{prefix}_focused`, false)
	local pressed = ui.state(`{prefix}_pressed`, false)
	local val = ui.state(`{prefix}_value`, 0)
	hovered:set(false)
	focused:set(false)
	pressed:set(false)
	val:set(0)

	local surface_ref = ui.ref()
	local run_anim: Animation? = nil

	local function is_loading(): boolean
		return if props.loading then props.loading() else false
	end
	local function is_disabled(): boolean
		return (if props.disabled then props.disabled() else false) or is_loading()
	end

	local active = ui.computed(function(): boolean
		local h = hovered:get() :: boolean
		local f = focused:get() :: boolean
		local pr = pressed:get() :: boolean
		local dis = is_disabled()
		return (not dis) and (h or f or pr)
	end)

	local prev_target = 0
	ui.effect(function()
		local want = if active:get() then 1 else 0
		if want == prev_target then
			return
		end
		prev_target = want
		if run_anim then
			run_anim:cancel()
			run_anim = nil
		end
		local cur = val:peek() :: number
		local dist = math.abs(want - cur)
		local dur = if motion.reduced_now() then 0 else math.floor(LIQUID_DURATION * dist)
		if dur < 1 then
			val:set(want)
			local surf = surface_ref:peek()
			if surf then
				anime.utils.set(surf, { shaderParam4 = want })
			end
			return
		end
		run_anim = anime.animate(val, {
			value = want,
			duration = dur,
			ease = LIQUID_EASE,
		})
	end)

	-- Synchronize WGSL liquid field uniform to exact live float value (zero drift with arrow icon)
	ui.effect(function()
		local v = val:get() :: number
		local surf = surface_ref:peek()
		if surf then
			anime.utils.set(surf, { shaderParam4 = v })
		end
	end)

	local function fire()
		if is_disabled() then
			return
		end
		if props.on_click then
			props.on_click()
		end
	end

	return ui.overlay {
		id = props.id or "liquid-arrow-btn",
		relative = true,
		h = LIQUID_SIZE,
		pr = ui.raw(LIQUID_SIZE - LIQUID_OVERLAP, "vault:button-06 circle overlap geometry (size - overlap)"),
		rounded = "$radius.full",
		overflow = "visible",
		role = "button",
		focusable = function(): boolean
			return not is_disabled()
		end,
		disabled = is_disabled,
		cursor = function(): string?
			return if is_disabled() then nil else "pointer"
		end,
		opacity = function(): number
			return if is_disabled() and not is_loading() then 0.45 else 1
		end,
		on_hover = function(inside: boolean)
			hovered:set(inside)
			if not inside then
				pressed:set(false)
			end
		end,
		on_focus = function()
			focused:set(true)
		end,
		on_blur = function()
			focused:set(false)
		end,
		on_press = function()
			if is_disabled() then
				return
			end
			pressed:set(true)
			ui.after(220, function()
				pressed:set(false)
			end)
		end,
		on_click = fire,
		on_key = function(e)
			if not is_disabled() and (e.key == "Enter" or e.key == " ") then
				fire()
				return true
			end
			return false
		end,
		-- Single unified WGSL liquid surface extending right by --travel (11.8px)
		ui.div {
			id = `{prefix}-surface`,
			ref = surface_ref,
			absolute = true,
			left = 0,
			top = 0,
			bottom = 0,
			right = -LIQUID_TRAVEL,
			pointer_events = "none",
			bg_shader = LIQUID_BUTTON_SHADER,
			shader_params = {
				"$text.primary",
				{ 0, LIQUID_OVERLAP, LIQUID_TRAVEL, 0 },
				{ 0, 0, 0, 0 },
				{ 0, 0, 0, 0 },
			},
		},
		-- Stationary label pill
		ui.row {
			h = LIQUID_SIZE,
			px = ui.raw(24, "vault:button-06 24px label side padding"),
			items = "center",
			justify = "center",
			pointer_events = "none",
			ui.text {
				props.label,
				text_size = ui.raw(16, "vault:button-06 explicit 16px label"),
				line_height = 20,
				weight = "$font.weight.medium",
				color = "$zeron.window",
			},
		},
		-- Moving circular arrow lobe (rotates 45deg from diagonal up-right to horizontal right)
		ui.row {
			id = `{prefix}-arrow`,
			absolute = true,
			top = 0,
			right = 0,
			w = LIQUID_SIZE,
			h = LIQUID_SIZE,
			items = "center",
			justify = "center",
			pointer_events = "none",
			x = function(): number
				return (val:get() :: number) * LIQUID_TRAVEL
			end,
			ui.show(is_loading, function()
				return ui.div {
					w = 15,
					h = 15,
					role = "status",
					label = ui.t("onboarding.signin.waiting_browser"),
					bg_shader = INVERSE_SPINNER_SHADER,
					shader_params = { "$zeron.window", { 0, 0, 0, 0 }, { 0, 0, 0, 0 }, { 0, 0, 0, 0 } },
				}
			end, function()
				return ui.div {
					w = 13,
					h = 13,
					items = "center",
					justify = "center",
					rotate = function(): number
						return (val:get() :: number) * LIQUID_ROTATION
					end,
					ui.svg {
						src = "assets/icons/ui/arrow-up-right.svg",
						w = 13,
						h = 13,
						tint = "$zeron.window",
					},
				}
			end),
		},
	}
end

-- =====================================================================
-- 3. ANDO HEADER CONTROLS & MODAL HEADER BAR
-- =====================================================================

M.CircleIconButton = ui.component(function(props: {
	id: string,
	icon: string,
	label: any,
	disabled: (() -> boolean)?,
	on_click: () -> (),
}): Node
	local hovered = ui.use_state(false)
	local function is_disabled(): boolean
		return if props.disabled then props.disabled() else false
	end
	return ui.row {
		w = 30,
		h = 30,
		shrink = 0,
		rounded = "$radius.full",
		items = "center",
		justify = "center",
		role = "button",
		label = props.label,
		focusable = function(): boolean
			return not is_disabled()
		end,
		disabled = is_disabled,
		cursor = function(): string?
			return if is_disabled() then nil else "pointer"
		end,
		bg = function(): string
			if is_disabled() then
				return "$surface.base"
			end
			return if hovered:get() then "$hover" else "$surface.raised"
		end,
		opacity = function(): number
			return if is_disabled() then 0.38 else 1
		end,
		on_hover = function(inside: boolean)
			hovered:set(inside)
		end,
		on_click = function()
			if not is_disabled() then
				props.on_click()
			end
		end,
		on_key = function(e)
			if not is_disabled() and (e.key == "Enter" or e.key == " ") then
				props.on_click()
				return true
			end
			return false
		end,
		ui.svg {
			src = `assets/icons/ui/{props.icon}.svg`,
			w = 13,
			h = 13,
			tint = "$text.secondary",
		},
	}
end)

export type HeaderProps = {
	back_disabled: (() -> boolean)?,
	forward_disabled: (() -> boolean)?,
	on_back: (() -> ())?,
	on_forward: (() -> ())?,
	context_shown: (() -> boolean)?,
	context_eyebrow: (() -> string)?,
	context_value: (() -> string)?,
	context_ref: Ref?,
	right_node: Node?,
}

function M.Header(props: HeaderProps): Node
	local function show_ctx(): boolean
		return if props.context_shown then props.context_shown() else false
	end
	return ui.overlay {
		id = "ando-header",
		relative = true,
		w_full = true,
		h = 36,
		px = "$space.5",
		shrink = 0,
		ui.row {
			w_full = true,
			h = 36,
			items = "center",
			justify = "between",
			ui.row {
				gap = "$space.2",
				items = "center",
				M.CircleIconButton {
					id = "ando-back",
					icon = "alt-arrow-left",
					label = ui.t("common.back"),
					disabled = props.back_disabled or function()
						return props.on_back == nil
					end,
					on_click = function()
						if props.on_back then
							props.on_back()
						end
					end,
				},
				M.CircleIconButton {
					id = "ando-forward",
					icon = "alt-arrow-right",
					label = ui.t("common.continue"),
					disabled = props.forward_disabled or function()
						return props.on_forward == nil
					end,
					on_click = function()
						if props.on_forward then
							props.on_forward()
						end
					end,
				},
			},
			ui.row {
				h = 30,
				items = "center",
				justify = "end",
				props.right_node,
			},
		},
		ui.row {
			id = "ando-header-context",
			ref = props.context_ref,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			items = "center",
			justify = "center",
			pointer_events = "none",
			ui.show(show_ctx, function()
				return ui.column {
					items = "center",
					gap = ui.raw(1, "tight stacked Ando header eyebrow"),
					ui.text {
						props.context_eyebrow or function()
							return ""
						end,
						text_size = "$font.size.xs",
						line_height = "$font.line.xs",
						color = "$text.tertiary",
					},
					ui.text {
						props.context_value or function()
							return ""
						end,
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
				}
			end, function()
				return ui.row {
					gap = "$space.2",
					items = "center",
					opacity = 0.72,
					ui.svg { src = "assets/icons/zeron-mark.svg", w = 15, h = 15, tint = "$text.primary" },
					ui.text {
						"Cielon",
						text_size = "$font.size.md",
						line_height = "$font.line.md",
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
				}
			end),
		},
	}
end

-- =====================================================================
-- 4. ANDO PILL TEXT INPUT (.input-ring) + SPRING-IN CIRCULAR SUBMIT
-- =====================================================================

export type RingState = "idle" | "focus" | "valid" | "danger"

export type PillInputProps = {
	id: string?,
	value: State<string>,
	placeholder: any,
	label: any,
	prefix: string?,
	ring: () -> RingState,
	disabled: (() -> boolean)?,
	autofocus: boolean?,
	on_key: ((e: any) -> boolean?)?,
	on_focus_change: ((focused: boolean) -> ())?,
}

M.PillInput = ui.component(function(props: PillInputProps): Node
	local focused = ui.use_state(false)
	local input_ref = ui.ref()

	local ring_stroke = ui.computed(function(): string
		local r = props.ring()
		if r == "danger" then
			return M.RING_DANGER
		elseif r == "valid" then
			return M.RING_GREEN
		elseif r == "focus" or focused:get() then
			return M.RING_BLUE
		end
		return "$border.strong"
	end)

	local ring_glow = ui.computed(function(): string
		local r = props.ring()
		if r == "danger" then
			return M.RING_DANGER_GLOW
		elseif r == "valid" then
			return M.RING_GREEN_GLOW
		elseif r == "focus" or focused:get() then
			return M.RING_BLUE_GLOW
		end
		return "#00000000"
	end)

	return ui.overlay {
		id = if props.id then `{props.id}-halo` else "ando-input-halo",
		grow = 1,
		min_w = 0,
		p = ui.raw(2, "Ando 2px outer input-ring halo width"),
		rounded = "$radius.full",
		bg = ring_glow,
		ui.row {
			id = props.id or "ando-input-pill",
			w_full = true,
			h = 48,
			px = ui.raw(20, "Ando pill horizontal inset"),
			gap = "$space.2",
			rounded = "$radius.full",
			items = "center",
			bg = "$zeron.menu.solid",
			border = 2,
			border_color = ring_stroke,
			cursor = "text",
			on_click = function()
				local el = input_ref:peek()
				if el then
					el:focus()
				end
			end,
			if props.prefix
				then ui.text {
					props.prefix,
					shrink = 0,
					text_size = "$font.size.lg",
					line_height = "$font.line.lg",
					color = "$text.tertiary",
				}
				else nil,
			ui.input(field.input({
				ref = input_ref,
				value = props.value,
				label = props.label,
				placeholder = props.placeholder,
				disabled = props.disabled,
				on_focus = function()
					if props.on_focus_change then
						props.on_focus_change(true)
					end
				end,
				on_blur = function()
					if props.on_focus_change then
						props.on_focus_change(false)
					end
				end,
				on_mount = if props.autofocus
					then function(el)
						el:focus()
					end
					else nil,
				on_key = props.on_key,
			}, "lg", focused)),
		},
	}
end)

export type CircleSubmitProps = {
	id: string?,
	visible: () -> boolean,
	loading: () -> boolean,
	label: any,
	on_click: () -> (),
}

-- Exact Ando pill + spring-in circular submit row (72319da...js:22303-22346):
-- Empty spacer animates w: 0 -> 60 beside PillInput while the 48x48 button mounts absolutely at right = 0 (zero clip warnings).
export type PillSubmitRowProps = {
	id: string?,
	ref: Ref?,
	w: number?,
	input: Node,
	submit: CircleSubmitProps,
}

M.PillSubmitRow = ui.component(function(props: PillSubmitRowProps): Node
	local sub = props.submit
	local hovered = ui.use_state(false)
	local pressed = ui.use_state(false)
	local function is_shown(): boolean
		return sub.visible() or sub.loading()
	end
	local shown_num = ui.computed(function(): number
		return if is_shown() then 1 else 0
	end)

	return ui.overlay {
		id = props.id or "ando-pill-submit-row",
		ref = props.ref,
		relative = true,
		w = props.w or 420,
		h = 52,
		ui.row {
			w_full = true,
			h = 52,
			items = "center",
			props.input,
			ui.div {
				shrink = 0,
				h = 52,
				w = motion.spring(shown_num, { from = 0, to = 60, stiffness = 210, damping = 22 }),
			},
		},
		ui.show(is_shown, function()
			return ui.row {
				id = sub.id or "ando-circle-submit",
				absolute = true,
				right = 0,
				top = 2,
				w = 48,
				h = 48,
				rounded = "$radius.full",
				items = "center",
				justify = "center",
				role = "button",
				label = sub.label,
				focusable = function(): boolean
					return sub.visible() and not sub.loading()
				end,
				disabled = function(): boolean
					return (not sub.visible()) or sub.loading()
				end,
				cursor = function(): string?
					return if sub.visible() and not sub.loading() then "pointer" else nil
				end,
				bg = function(): string
					if sub.loading() then
						return "$surface.base"
					end
					return if hovered:get() then "$hover" else "$surface.raised"
				end,
				border = 1,
				border_color = function(): string
					if sub.loading() then
						return "$border"
					end
					return if hovered:get() then "$text.secondary" else "$border.strong"
				end,
				scale = ui.spring(
					ui.computed(function(): number
						return if pressed:get() then 1 else 0
					end),
					{ from = 1, to = 0.94, stiffness = 460, damping = 28 }
				),
				on_mount = function(el: Element)
					state.once_a_visit(`pill_submit:{props.id or "pill"}`, function()
						if not motion.reduced_now() then
							anime.animate(el, {
								opacity = { 0, 1 },
								x = { 14, 0 },
								scale = { 0.86, 1 },
								delay = 50,
								duration = 320,
								ease = M.EASE_OUT_QUART,
							})
						end
					end)
				end,
				on_hover = function(inside: boolean)
					hovered:set(inside)
				end,
				on_press = function()
					if sub.loading() or not sub.visible() then
						return
					end
					pressed:set(true)
					ui.after(150, function()
						pressed:set(false)
					end)
				end,
				on_click = function()
					if sub.visible() and not sub.loading() then
						sub.on_click()
					end
				end,
				on_key = function(e)
					if sub.visible() and not sub.loading() and (e.key == "Enter" or e.key == " ") then
						sub.on_click()
						return true
					end
					return false
				end,
				ui.show(sub.loading, function()
					return ds.ProgressRing {
						size = 18,
						tone = "neutral",
						label = sub.label,
					}
				end, function()
					return ui.svg {
						src = "assets/icons/ui/arrow-right.svg",
						w = 17,
						h = 17,
						tint = "$text.primary",
					}
				end),
			}
		end),
	}
end)

-- =====================================================================
-- 5. ANDO BOTTOM FORM PROGRESS FOOTER (circular ring + bouncy green check)
-- =====================================================================

export type PhaseSpec = {
	id: string,
	label: () -> string,
	status: () -> ("upcoming" | "active" | "complete"),
	progress: (() -> number)?,
}

local function progress_phase(spec: PhaseSpec): Node
	local function is_complete(): boolean
		return spec.status() == "complete"
	end
	local function is_active(): boolean
		return spec.status() == "active"
	end
	local val = ui.computed(function(): number
		if is_complete() then
			return 1
		elseif is_active() and spec.progress then
			return spec.progress()
		end
		return 0
	end)

	return ui.row {
		gap = "$space.2",
		items = "center",
		opacity = function(): number
			return if spec.status() == "upcoming" then 0.52 else 1
		end,
		ui.overlay {
			relative = true,
			w = 20,
			h = 20,
			items = "center",
			justify = "center",
			ds.ProgressRing {
				value = val,
				size = 18,
				tone = "neutral",
				label = spec.label,
			},
			ui.show(is_complete, function()
				return ui.row {
					id = `ando-phase-check-{spec.id}`,
					absolute = true,
					left = 0,
					top = 0,
					w = 20,
					h = 20,
					rounded = "$radius.full",
					bg = M.SUCCESS_BADGE,
					items = "center",
					justify = "center",
					pointer_events = "none",
					on_mount = function(el: Element)
						state.once_a_visit(`phase_check:{spec.id}`, function()
							if not motion.reduced_now() then
								anime.animate(el, {
									scale = { 0.5, 1 },
									opacity = { 0, 1 },
									delay = 220,
									duration = 200,
									ease = M.EASE_BOUNCE,
								})
							end
						end)
					end,
					ui.svg { src = "assets/icons/ui/check.svg", w = 11, h = 11, tint = "$accent.text" },
				}
			end),
		},
		ui.text {
			spec.label,
			text_size = "$font.size.md",
			line_height = "$font.line.md",
			weight = function(): string
				return if spec.status() == "upcoming" then "$font.weight.regular" else "$font.weight.medium"
			end,
			color = function(): string
				return if spec.status() == "upcoming" then "$text.tertiary" else "$text.primary"
			end,
		},
	}
end

function M.FormProgress(phases: { PhaseSpec }): Node
	local kids: { Node } = {}
	for _, spec in phases do
		table.insert(kids, progress_phase(spec))
	end
	return ui.row {
		id = "ando-form-progress",
		w_full = true,
		h = 56,
		shrink = 0,
		gap = "$space.5",
		items = "center",
		justify = "center",
		table.unpack(kids),
	}
end

-- =====================================================================
-- 6. MOTION HELPERS (STAGGERED BLUR-RISE & HORIZONTAL SHAKE)
-- =====================================================================

function M.trigger_shake(el: Element?)
	if not el or motion.reduced_now() then
		return
	end
	anime.animate(el, { x = -6, duration = 55, ease = "outQuad" })
	ui.after(55, function()
		anime.animate(el, { x = 6, duration = 65, ease = "inOutQuad" })
	end)
	ui.after(120, function()
		anime.animate(el, { x = -4, duration = 65, ease = "inOutQuad" })
	end)
	ui.after(185, function()
		anime.animate(el, { x = 3, duration = 60, ease = "inOutQuad" })
	end)
	ui.after(245, function()
		anime.animate(el, { x = 0, duration = 65, ease = "outQuad" })
	end)
end

function M.stagger_enter(blocks: { { ref: Ref, delay: number, dist: number?, blur: number? } })
	if motion.reduced_now() then
		return
	end
	for _, b in blocks do
		local el = b.ref:peek()
		if el then
			anime.animate(el, {
				opacity = { 0, 1 },
				y = { b.dist or 16, 0 },
				blur = { b.blur or 8, 0 },
				delay = b.delay,
				duration = 620,
				ease = M.EASE_OUT_QUART,
			})
		end
	end
end

return M
