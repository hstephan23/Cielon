local motion = require("@self/motion")
local Icon = require("@self/icon")
local look = require("@self/look")
local locale = require("@self/locale")

local M = {}

export type Kind = "working" | "connecting" | "waiting" | "input" | "approval" | "plan" | "done" | "failed" | "limited" | "woke"

type KindInfo = { glyph: Icon.Name?, label: string, long: string, pulse: boolean? }
local NAMES: { [Kind]: { string } } = {
	working = { "ds.status.working", "ds.status.working" },
	connecting = { "ds.status.connecting", "ds.status.connecting" },
	waiting = { "ds.status.waiting", "ds.status.waiting" },
	input = { "ds.status.input", "ds.status.input_long" },
	approval = { "ds.status.approval", "ds.status.approval_long" },
	plan = { "ds.status.plan", "ds.status.plan_long" },
	done = { "ds.status.done", "ds.status.done_long" },
	failed = { "ds.status.failed", "ds.status.failed" },
	limited = { "ds.status.limited", "ds.status.limited" },
	woke = { "ds.status.woke", "ds.status.woke_long" },
}
local function kind(name: Kind, glyph: Icon.Name?, pulse: boolean?): KindInfo
	local names = NAMES[name]
	return setmetatable({ glyph = glyph, pulse = pulse }, {
		__index = function(_, field: string): string?
			if field == "label" then
				return locale.s(names[1])
			elseif field == "long" then
				return locale.s(names[2])
			end
			return nil
		end,
	}) :: any
end
local KINDS: { [Kind]: KindInfo } = {
	working = kind("working", "status-working", true),
	connecting = kind("connecting", "status-working", true),
	waiting = kind("waiting", "status-working", true),
	input = kind("input", "status-input"),
	approval = kind("approval", "status-approval"),
	plan = kind("plan"),
	done = kind("done", "status-done"),
	failed = kind("failed", "status-failed"),
	limited = kind("limited", "status-failed"),
	woke = kind("woke", "status-woke"),
}
M.KINDS = KINDS

local function hue(kind: Kind): string
	return if kind == "waiting" then "working" else kind
end

local elapsed = locale.elapsed
M.elapsed = elapsed
local ago = locale.ago_short
M.ago = ago

local clock = ui.state("ds_status_clock", os.time())
local due = ui.state("ds_status_clock_due", math.huge)
local tick = ui.state("ds_status_clock_tick", 0)
local rearm = ui.state("ds_status_clock_rearm", 0)
local ok_wake, wake = pcall(ui.shared, "system.wake", 0)
local collecting = false
local collected = math.huge

local function tick_now(now: number)
	collecting = true
	collected = math.huge
	local ok, err = pcall(ui.batch, function()
		due:set(math.huge)
		clock:set(now)
		tick:set(tick:peek() + 1)
	end)
	collecting = false
	if not ok then
		error(err)
	end
	if collected < due:peek() then
		due:set(collected)
	end
end

function M.refresh()
	local now = os.time()
	local at = due:peek()
	if now >= at or (at == math.huge and now > clock:peek()) then
		tick_now(now)
	elseif at ~= math.huge then
		rearm:set(rearm:peek() + 1)
	end
end

ui.effect(function()
	rearm:get()
	local at = due:get()
	if at == math.huge then
		return
	end
	ui.after(math.max(1, at - os.time()) * 1000, function()
		tick_now(os.time())
	end)
end)

if ok_wake and wake then
	local last_wake = wake:peek()
	ui.effect(function()
		local seq = wake:get()
		if seq ~= last_wake then
			last_wake = seq
			ui.after(0, M.refresh)
		end
	end)
end

local function next_step(age: number): number
	local span = if age < 3600 then 60 elseif age < 86400 then 3600 elseif age < 7 * 86400 then 86400 else 7 * 86400
	return span - age % span
end
local GRID = 30
function M.since(t: number): number
	tick:get()
	local now = math.max(clock:get(), os.time())
	local age = math.max(0, math.floor(now - t))
	local at = math.ceil((now + next_step(age)) / GRID) * GRID
	if collecting then
		if at < collected then
			collected = at
		end
	elseif at < due:peek() then
		ui.after(0, function()
			if at < due:peek() then
				due:set(at)
			end
		end)
	end
	return age
end

local POLARIS = look.ink(look.find("amber"))
local COMPASS = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let ink = input.params[0];
	let gold = input.params[1];
	let shine = input.params[2];
	let unit = min(input.size.x, input.size.y) / 24.;
	let scale = unit * input.scale;
	let p = (input.p - input.size * .5) / unit;
	let d = p + vec2(.6, 0.);

	// One clockwise pass, slowing at Polaris. Reduced motion holds the light at the upper left.
	let tau = 6.2831853;
	let t = fract(input.time + .625);
	let phase = t - .02 * sin(tau * t);
	// Wrap in turns, leaving room ahead of the highlight for its leading edge.
	let lag = fract(phase - atan2(d.y, d.x) / tau + .125) - .125;
	let wake = smoothstep(-.09, 0., lag) * (1. - smoothstep(0., .45, lag));
	let glint = 1. - smoothstep(0., .10, abs(lag));

	// Leave room for Polaris on the right and soften the cut ends of the C.
	let band = abs(length(d) - 9.2) - (1.25 + .58 * wake);
	let opening = radians(44.);
	let cut = sin(opening) * d.x - cos(opening) * abs(d.y);
	let edge = vec2(band, cut) + .55;
	let arc = length(max(edge, vec2(0.))) + min(max(edge.x, edge.y), 0.) - .55;
	let cover = clamp(.5 - arc * scale, 0., 1.) * (.57 + .43 * wake);
	let rim = mix(ink, shine, .58 * glint);

	// Four long points keep the star legible in a 14 pt row.
	let flash = 1. - smoothstep(0., .20, min(t, 1. - t));
	let q = abs(p - vec2(6.5, 0.));
	let r = 4.05 + .85 * flash;
	let star = dot(vec2(max(q.x, q.y) - r, min(q.x, q.y)), normalize(vec2(.46, 1.)));
	let sparkle = clamp(.5 - star * scale, 0., 1.);
	let polaris = mix(gold, shine, .38 * flash);
	return select(vec4(rim.rgb, rim.a * cover), vec4(polaris.rgb, polaris.a * sparkle), sparkle > cover);
}
]])

M.SPINNER_MS = 1800
local FPS = 30

function M.in_phase(anim: any, period: number)
	anim.currentTime = ui.now() % period
end

local function looping(props: ContainerProps, start: (el: Element) -> Animation, period: number): Node
	local playing = false
	props.on_visible = function(visible: boolean, el: Element)
		if visible then
			if not playing and not motion.reduced_now() then
				playing = true
				M.in_phase(start(el), period)
			end
		elseif playing then
			playing = false
			anime.utils.remove(el)
		end
	end
	return ui.div(props)
end

local function compass(ink: string, size: number, monochrome: boolean?): Node
	return looping({
		w = size,
		h = size,
		shrink = 0,
		bg_shader = COMPASS,
		-- Bind all three theme colors through the shader drive. The shared loop supplies time.
		shader_clock = false,
		shader_params = {
			ink,
			if monochrome then ink else POLARIS,
			if monochrome then ink else "$text.primary",
		},
	}, function(el)
		return anime.animate(el, {
			shaderTime = { 0, 1 },
			duration = M.SPINNER_MS,
			loop = true,
			ease = "linear",
			frameRate = FPS,
		})
	end, M.SPINNER_MS)
end

function M.Spinner(props: { size: number?, ink: string? }): Node
	return compass(props.ink or "$zeron.status.working", props.size or 14, props.ink ~= nil)
end

local function glyph(kind: Kind, size: number): Node?
	local k = KINDS[kind]
	if kind == "working" or kind == "connecting" or kind == "waiting" then
		return compass(`$zeron.status.{hue(kind)}`, size)
	end
	return if k.glyph then Icon { name = k.glyph, size = size } else nil
end

function M.StatusIcon(props: { kind: Kind | () -> Kind, size: number? }): Node
	local size = props.size or 16
	local given = props.kind
	if type(given) ~= "function" then
		local kind = given :: Kind
		return ui.div { shrink = 0, color = `$zeron.status.{hue(kind)}`, glyph(kind, size) }
	end
	local kind = given :: () -> Kind
	local function drawn(): string
		local k = hue(kind())
		return if k == "working" or k == "connecting" then k else "glyph"
	end
	return ui.div {
		shrink = 0,
		color = function(): string
			return `$zeron.status.{hue(kind())}`
		end,
		ui.switch(drawn, {
			working = compass("$zeron.status.working", size),
			connecting = compass("$zeron.status.connecting", size),
			glyph = ui.show(function(): boolean
				return KINDS[kind()].glyph ~= nil
			end, Icon {
				name = function(): Icon.Name
					return KINDS[kind()].glyph or "status-done"
				end,
				size = size,
			}),
		}),
	}
end

M.Status = ui.component(function(props: { kind: Kind, label: string?, since: number? }): Node
	local k = KINDS[props.kind]
	local now = ui.use_state(os.time())
	if props.since and props.kind == "working" then
		ui.every(1000, function()
			now:set(os.time())
		end)
	end
	return ui.row {
		gap = "$space.1",
		items = "center",
		color = `$zeron.status.{hue(props.kind)}`,
		text_size = "$font.size.sm",
		weight = "$font.weight.medium",
		glyph(props.kind, 16),
		ui.text { props.label or locale.t(NAMES[props.kind][1]), literal = true },
		if props.since and props.kind == "working"
			then ui.text {
				function(): string
					return elapsed(now:get() - (props.since :: number))
				end,
			}
			else nil,
	}
end)

function M.StatusDot(props: { kind: Kind, size: number? }): Node
	local k = KINDS[props.kind]
	local size = props.size or 9
	local dot: ContainerProps = {
		w = size,
		h = size,
		shrink = 0,
		rounded = "$radius.full",
		bg = `$zeron.status.dot.{hue(props.kind)}`,
		tooltip = k.long,
		label = k.long,
	}
	if not k.pulse then
		return ui.div(dot)
	end
	return looping(dot, function(el)
		return anime.animate(el, {
			opacity = { 1, 0.5 },
			duration = 200,
			ease = "steps(6)",
			loop = true,
			alternate = true,
			loopDelay = 800,
			frameRate = FPS,
		})
	end, 2 * (200 + 800))
end

function M.StatusTag(props: { kind: Kind }): Node
	local k = KINDS[props.kind]
	return ui.row {
		gap = "$space.1",
		items = "center",
		color = `$zeron.status.{hue(props.kind)}`,
		M.StatusDot { kind = props.kind, size = 6 },
		ui.text { locale.t(NAMES[props.kind][2]), text_size = "$font.size.xs" },
	}
end

return M
