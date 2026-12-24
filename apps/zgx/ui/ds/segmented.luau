export type Option = { value: any, label: string | Message | () -> string }
export type Props = {
	value: State<any>,
	options: { Option },
	on_change: ((value: any) -> ())?,
	segment: number?,
	size: ("sm" | "md")?,
	fill: boolean?,
	id: string?,
	label: Label?,
}

local motion = require("@self/motion")
local control = require("@self/control")

local recipe = ui.variants {
	base = {
		cursor = "pointer",
		rounded = "$radius.sm",
		focus = { outline = 1, outline_offset = -1, outline_color = "$focus.ring" },
	},
	variants = {
		chosen = {
			[true] = { color = "$text.primary" },
			[false] = { color = "$text.secondary", hover = { color = "$text.primary" } },
		},
	},
	defaults = { chosen = false },
}

return ui.component(function(props: Props): Node
	local height = if props.size == "md" then 32 else 26
	local radius = if props.size == "md" then "$radius.xl" else "$radius.md"
	local value = props.value
	local fixed = props.segment
	local PAD = ui.theme.get("zeron.space.hair") :: number
	local index = ui.computed(function(): number
		local v = value:get()
		for i, option in props.options do
			if option.value == v then
				return i - 1
			end
		end
		return 0
	end)
	local segments: { Node } = {}
	local refs: { any } = {}
	for _, option in props.options do
		local function chosen(): boolean
			return value:get() == option.value
		end
		local function choose()
			value:set(option.value)
			if props.on_change then
				props.on_change(option.value)
			end
		end
		local ref = ui.ref()
		table.insert(refs, ref)
		table.insert(
			segments,
			ui.div {
				ref = ref,
				role = "radio",
				checked = chosen,
				focusable = true,
				variants = recipe { chosen = chosen },
				w = if props.fill then nil else fixed,
				grow = if props.fill then 1 else nil,
				basis = if props.fill then 0 else nil,
				min_w = if props.fill then 0 else nil,
				px = if fixed or props.fill then nil else "$space.3",
				shrink = if props.fill then 1 else 0,
				h_full = true,
				items = "center",
				justify = "center",
				on_click = choose,
				on_key = function(e)
					if e.key == " " or e.key == "Enter" then
						choose()
						return true
					end
					return false
				end,
				ui.text {
					option.label,
					literal = true,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
				},
			}
		)
	end
	local function width(i: number): number
		return refs[i].width or 0
	end
	local function measured(): boolean
		for i in refs do
			if width(i) <= 0 then
				return false
			end
		end
		return true
	end
	local pos = ui.use_state(index:peek())
	local anim: any = nil
	local last_index = index:peek()
	ui.effect(function()
		local cur = index:get()
		if cur == last_index then
			return
		end
		last_index = cur
		if anim then
			anim:cancel()
			anim = nil
		end
		if motion.reduced_now() then
			pos:set(cur)
		else
			anim = anime.animate(pos, { value = cur, duration = motion.ms(180), ease = "out(3)" })
		end
	end)
	ui.on_cleanup(function()
		if anim then
			anim:cancel()
			anim = nil
		end
	end)
	local function x_at(k: number): number
		local x = 0
		for i = 1, k do
			x += width(i)
		end
		return x
	end
	local function thumb_w(): number
		local n = #refs
		if n <= 0 then
			return 0
		end
		if n == 1 then
			return width(1)
		end
		local p = pos:get()
		local lo = math.clamp(math.floor(p), 0, n - 2)
		local t = math.clamp(p - lo, 0, 1)
		local a = width(lo + 1)
		local b = width(lo + 2)
		return a + (b - a) * t
	end
	local function thumb_x(): number
		local n = #refs
		if n <= 1 then
			return 0
		end
		local p = pos:get()
		local lo = math.clamp(math.floor(p), 0, n - 2)
		local t = p - lo
		return x_at(lo) + width(lo + 1) * t
	end
	local track: ContainerProps = {
		role = "radiogroup",
		id = props.id,
		label = props.label,
		h = height,
		shrink = 0,
		w_full = props.fill or nil,
		w = if props.fill
			then nil
			elseif fixed then fixed * #props.options + PAD * 2
			else function(): number?
				if not measured() then
					return nil
				end
				local sum = PAD * 2
				for i in refs do
					sum += width(i)
				end
				return sum
			end,
		relative = true,
		bg = "$zeron.secondary.bg",
		ui.presence(function(): string?
			return if measured() then "on" else nil
		end, function(): Node
			return ui.div {
				id = if props.id then `{props.id}-thumb` else nil,
				h = height - PAD * 2,
				rounded = ui.raw(control.nest(radius, PAD), "the track's corner less the thumb's inset: concentric"),
				bg = "$zeron.segmented.thumb",
				pointer_events = "none",
				w = thumb_w,
				x = thumb_x,
			}
		end, { absolute = true, left = PAD, top = PAD, pointer_events = "none" }),
		table.unpack(segments),
	}
	control.contain(track, { radius = radius, inset = "$zeron.space.hair" })
	return ui.row(track)
end)
