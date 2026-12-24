-- Navigator cards in Mission Control. One continuous position (in cards) drives
-- the whole row. Only the cards intersecting the viewport need a live subtree.
local ds = require("@ds")
local control = require("@ds/control")
local ContextMenu = require("@ds/context_menu")
local motion = require("@ds/motion")
local Travel = require("@app/screens/shell/mission_travel")
local navigator = require("@account/navigator")
local NavIdentity = require("@app/screens/chat/navigator_identity")

local M = {}

export type Item = {
	id: string, name: string, title: string, avatar: string?, project: string, count: number,
	custom_name: string?, accent_hue: number?, palette: navigator.NavigatorPalette?,
	nav_config: { [string]: any }?, project_id: string?,
	status: string, needs: boolean, working: boolean, marks: { string },
}
export type Props = {
	items: () -> { Item },
	width: () -> number,
	open: (string) -> (),
	edit: ((Item) -> ())?,
}

-- Original light, highlight, midtone and shadow for items without a palette.
local COLORS = {
	{ "#a1dcff", "#487ce3", "#473690", "#151933" },
	{ "#fff2ab", "#ffb038", "#a76319", "#42250f" },
	{ "#eaffab", "#a9de4e", "#438244", "#132f24" },
	{ "#ffc6ea", "#b877ed", "#6d44ba", "#2c193e" },
	{ "#ffc6ed", "#fa8eb3", "#ac4865", "#451730" },
	{ "#ffda91", "#fc8059", "#a43d3b", "#371e25" },
	{ "#ffae80", "#f44133", "#9b1f37", "#310f1b" },
	{ "#aaf7d2", "#41c89f", "#11616e", "#0d262b" },
	{ "#7cd9ff", "#3274a0", "#183548", "#0e1a25" },
	{ "#edc695", "#b87643", "#684429", "#301f17" },
	{ "#ebdeff", "#b4a1ff", "#7558b6", "#302147" },
	{ "#c9e78c", "#79ad55", "#33663f", "#162a21" },
	{ "#f5faff", "#acbdde", "#5e7698", "#202936" },
	{ "#b9caff", "#6476d7", "#393589", "#13183a" },
	{ "#ffd489", "#e97b25", "#9a4512", "#412016" },
	{ "#9effbf", "#28c274", "#105139", "#102820" },
}

-- Paint the gradients, four fine orbit lines and stars in one static pass.
local SKY = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / max(input.size, vec2(1.));
	let base = vec3(0.09, 0.094, 0.12);
	var rgb = mix(base, input.params[3].rgb, clamp(0.52 + 0.48 * uv.x - uv.y, 0., 1.));
	rgb = mix(rgb, input.params[2].rgb, max(0., 1. - length((uv - vec2(.91, .16)) / vec2(.88, .75))));
	rgb = mix(rgb, input.params[1].rgb, max(0., 1. - length((uv - vec2(.88, .19)) / vec2(.58, .77))));
	rgb = mix(rgb, input.params[0].rgb, .75 * max(0., 1. - length((uv - vec2(.95, .12)) / vec2(.52, .64))));
	let p = uv * vec2(360., 244.) - vec2(262., 55.);
	let q = vec2(.927 * p.x - .375 * p.y, .375 * p.x + .927 * p.y);
	for (var i = 0; i < 4; i++) {
		let axes = vec2(123., 60.) + f32(i) * vec2(22., 19.);
		let d = abs(length(q / axes) - 1.) * axes.y;
		let line = 1. - smoothstep(.08, .76, d);
		rgb = mix(rgb, vec3(1.), line * (.19 - f32(i) * .035));
	}
	let grid = input.p / 13.;
	let hash = fract(sin(dot(floor(grid), vec2(41.13, 72.03))) * 16731.);
	let spark = 1. - smoothstep(.12, .87, length(fract(grid) - vec2(hash, fract(7.3 * hash))) * 13.);
	rgb += vec3(spark * step(.77, hash) * .49 * smoothstep(.23, .68, uv.x));
	rgb = mix(rgb, base, smoothstep(.49, 1., uv.y) * .96);
	return vec4(rgb, 1.);
}
]])

local CARD_H, HEIGHT = 222, 244
local RADIUS = ui.raw(22, "Navigator portrait card corners")

function M.columns(width: number): number
	return if width >= 748 then 3 elseif width >= 544 then 2 else 1
end

local function art_color(c: string): string
	return ui.raw(c, "ink over the dark Navigator illustration in either theme")
end

local function portrait(id: string, avatar: string, item: () -> Item, lift: State<number>, width: () -> number): Node
	local index = tonumber(string.match(avatar, "^navigator_agent_(%d+)_")) or 1
	local function palette(): navigator.NavigatorPalette
		return item().palette or navigator.palette_for(avatar, nil, id)
	end
	local function side(): number
		return math.min(166, width() * 0.48)
	end
	return ui.div {
		absolute = true, left = 0, right = 0, top = 0, bottom = 0,
		rounded = RADIUS, pointer_events = "none", aria_hidden = true,
		-- Only rebuild the static fill when its palette changes. Keep the
		-- portrait and its hover animation mounted during a recolor.
		ui.presence(function(): number
			local p = item().palette
			return if p and p.is_custom then p.hue else -1
		end, function(): Node
			local p = item().palette
			return ui.div {
				id = "mission-card-sky-" .. id, w_full = true, h_full = true, rounded = RADIUS,
				bg = art_color("#17181f"), bg_shader = SKY,
				shader_params = if p then { p.light, p.hi, p.mid, p.lo } else COLORS[index] or COLORS[1],
			}
		end, { absolute = true, left = 0, top = 0, right = 0, bottom = 0, pointer_events = "none" }),
		ui.div {
			absolute = true,
			right = function(): number return ui.raw(width() * .012, "captain inset") end,
			top = function(): number return ui.raw(82 - side() / 2, "center the captain above the footer") end,
			w = function(): number return ui.raw(side(), "captain square") end,
			h = function(): number return ui.raw(side(), "captain square") end,
			Travel.portrait(id, "mission-card-portrait-" .. id, ui.image {
				w_full = true, h_full = true,
				src = navigator.avatar_src(avatar), fit = "contain",
				layer_shader = NavIdentity.PORTRAIT_TINT,
				layer_on = function(): boolean return palette().is_custom end,
				layer_params = function(): { { number } } return NavIdentity.tint_params(palette()) end,
				y = function(): number return -9 * lift:get() end,
				scale = function(): number return 1 + .075 * lift:get() end,
				rotate = function(): number return -3 * lift:get() end,
			}),
		},
	}
end

local function badges(marks: { string }): Node
	local n = math.min(#marks, 3)
	local nodes: { any } = {
		w = ui.raw(if n == 0 then 0 else 23 + 17 * (n - 1), "overlapping agent marks"),
		h = ui.raw(23, "agent mark diameter"), relative = true, shrink = 0,
	}
	for i = 1, n do
		table.insert(nodes, ui.div {
			absolute = true, left = ui.raw((i - 1) * 17, "agent mark overlap"), top = 0,
			rounded = "$radius.full", bg = art_color("#1c1d25"), border = 1, border_color = art_color("#393942"),
			w = ui.raw(23, "agent mark circle"), h = ui.raw(23, "agent mark circle"),
			items = "center", justify = "center", color = art_color("#f2f3fa"),
			ds.Mark { name = marks[i], size = 13, bare = true },
		})
	end
	return ui.div(nodes :: any)
end

type Slot = { item: Item, at: number }

function M.menu_items(open: () -> (), edit: (() -> ())?): { ContextMenu.Entry }
	local entries: { ContextMenu.Entry } = {
		{ label = "Open Navigator", icon = "star", on_select = open },
	}
	if edit then
		table.insert(entries, { label = "Rename & color…", icon = "pen", on_select = edit })
	end
	return entries
end

local function card(id: string, slot: State<Slot>, width: () -> number, x: () -> number,
	edge: () -> number, moving: State<boolean>, open: () -> (), edit: (() -> ())?): Node
	local function item(): Item return slot:get().item end
	local function padding(): number return if width() < 292 then 15 else 21 end
	local function inset(): number return ui.raw(padding(), "card content inset") end
	local hovered = ui.use_state(false)
	local focused = ui.use_state(false)
	local function focus() focused:set(true) end
	local function blur() focused:set(false) end
	local lift = ui.use_state(0)
	ui.effect(function()
		local to = if hovered:get() and not moving:get() and not motion.reduced() then 1 else 0
		anime.utils.remove(lift)
		if motion.reduced_now() then
			lift:set(0)
		elseif lift:peek() ~= to then
			anime.animate(lift, { value = to, duration = if to == 1 then 280 else 145, ease = "out(3)" })
		end
	end)
	ui.on_cleanup(function() anime.utils.remove(lift) end)
	local face = ui.div {
		id = "mission-card-" .. id, class = "mission-card",
		w_full = true, h_full = true, relative = true,
		rounded = RADIUS, role = "button", focusable = true, focus = control.ring,
		label = function(): string
			local n = item()
			return n.name .. " · " .. n.title .. " · " .. n.status
		end,
		cursor = function(): Cursor return if moving:get() then "grabbing" else "pointer" end,
		on_focus = focus, on_blur = blur,
		on_click = open,
		on_key = function(e: KeyEvent): boolean
			if e.key ~= "Enter" and e.key ~= " " then return false end
			if not e["repeat"] then open() end
			return true
		end,
		ui.presence(function(): string
			return navigator.avatar_for(item().avatar, id).id
		end, function(avatar: string): Node
			return portrait(id, avatar, item, lift, width)
		end),
		ui.row {
			absolute = true, left = inset, top = ui.raw(20, "card status inset"),
			items = "center", gap = "$space.2", pointer_events = "none",
			ui.div {
				w = ui.raw(7, "Navigator status dot"), h = ui.raw(7, "Navigator status dot"),
				rounded = "$radius.full",
				bg = function(): string
					local n = item()
					return art_color(if n.needs then "#ffd296" elseif n.working then "#74e9c5" else "#c2c3d1")
				end,
			},
			ui.text {
				function(): string return item().status end,
				literal = true, text_size = ui.raw(12, "card status"), color = art_color("#f5f4f9"),
			},
		},
		ui.column {
			absolute = true, left = inset, bottom = ui.raw(72, "title above the agent row"),
			w = function(): number return ui.raw(math.max(42, width() * .52 - padding()), "clear the captain") end,
			gap = "$space.1", pointer_events = "none",
			ds.FadeText {
				function(): string return item().name end, w_full = true,
				text_size = function(): number return ui.raw(if width() < 292 then 23 else 27, "Navigator name") end,
				weight = "$font.weight.medium", color = art_color("#f6f6f9"),
			},
			ds.FadeText {
				function(): string return item().title end, w_full = true,
				text_size = ui.raw(14, "Navigator mission"), color = art_color("#dcdce5"),
			},
		},
		ui.div {
			absolute = true, left = inset, right = inset, bottom = ui.raw(55, "separate agent row"),
			h = 1, bg = art_color("#ffffff1a"), pointer_events = "none",
		},
		ui.row {
			absolute = true, left = inset, right = inset, bottom = ui.raw(16, "agent row inset"),
			gap = "$space.2", items = "center", pointer_events = "none", color = art_color("#c8c9d6"),
			ui.presence(function(): string
				return table.concat(item().marks, "\n")
			end, function(): Node
				return badges(slot:peek().item.marks)
			end),
			ui.text {
				function(): string
					local count = item().count
					return tostring(count) .. (if count == 1 then " agent" else " agents")
				end,
				literal = true, shrink = 0, text_size = ui.raw(12, "agent count"),
			},
			ui.div { grow = 1 },
			ui.text {
				function(): string return item().project end,
				min_w = 0, shrink = 1, truncate = true, literal = true, text_size = ui.raw(12, "project label"),
			},
			ds.Icon { name = "arrow-up-right", size = 14, glyph_stroke = true },
		},
		ui.div {
			absolute = true, left = 0, top = 0, right = 0, bottom = 0, rounded = RADIUS,
			border = 1, border_color = function(): string
				return art_color(if hovered:get() and not moving:get() then "#ffffff55" else "#ffffff25")
			end,
			pointer_events = "none",
		},
	}
	-- Sibling targets keep editing (including keyboard activation) separate
	-- from opening the card. Both travel with the carousel.
	return ui.div {
		absolute = true, left = 0, top = ui.raw(17, "room for the rising portrait"),
		w = function(): number return ui.raw(width(), "responsive Navigator card") end,
		h = ui.raw(CARD_H, "Navigator card height"),
		x = x, y = function(): number return -3 * lift:get() end,
		scale = function(): number return 1 - .075 * edge() end,
		opacity = function(): number return 1 - .62 * edge() ^ 2 end,
		on_hover = function(inside: boolean) hovered:set(inside) end,
		ContextMenu {
			w_full = true, h_full = true,
			items = function() return M.menu_items(open, edit) end,
			face,
			if edit then ui.div {
				absolute = true, top = "$space.3", right = "$space.3",
				ui.button {
					id = "mission-card-edit-" .. id, label = "Rename or change color", tooltip = "Rename or change color",
					w = 28, h = 28, p = 0, items = "center", justify = "center", rounded = "$radius.full", cursor = "pointer",
					bg = art_color("#17181f99"), hover = { bg = art_color("#17181fd9") }, focus = control.ring,
					opacity = function(): number return if (hovered:get() or focused:get()) and not moving:get() then 1 else 0 end,
					on_focus = focus, on_blur = blur, on_click = edit,
					ds.Icon { name = "pen", size = 14, color = art_color("#ffffff") },
				},
			} else nil,
		},
	}
end

-- Keep the selected *identity* when leaving for a conversation. The engine
-- can insert or reorder more recent sessions before the user returns.
local front_id: string? = nil
function M.remember(id: string)
	front_id = id
end
type Controls = {
	step: (number) -> (),
	press: (number) -> (),
	release: () -> (),
	can_move: () -> boolean,
}
local active: Controls? = nil
local last_key = -math.huge

function M.step(dir: number)
	local c = active
	if c then c.step(dir) end
end

function M.press(dir: number)
	local c = active
	if c then c.press(dir) end
end

function M.release()
	local c = active
	if c then c.release() end
end

function M.key(e: KeyEvent): boolean
	if e.key ~= "ArrowLeft" and e.key ~= "ArrowRight" then return false end
	if e.editing or e.cmd or e.meta or e.ctrl or e.alt then return false end
	local c = active
	if not c or not c.can_move() then return false end
	local now = ui.now()
	if not e["repeat"] or now - last_key >= 112 then
		last_key = now
		c.step(if e.key == "ArrowRight" then 1 else -1)
	end
	return true
end

type Drag = {
	x: number, start: number, last: number, time: number, velocity: number, moved: boolean,
}

M.View = ui.component(function(props: Props): Node
	local list = ui.computed(props.items)
	local cols = ui.computed(function(): number return M.columns(props.width()) end)
	local function gap(): number return if props.width() < 960 then 13 else 18 end
	local function stride(): number return math.max(1, (props.width() + gap()) / cols:get()) end
	local function width(): number return math.max(1, stride() - gap()) end
	local function can_move(): boolean return #list:peek() > cols:peek() end

	local position = ui.use_state(0)
	local moving = ui.use_state(false)
	local goal = 0
	local spin: Animation? = nil
	local drag: Drag? = nil
	local suppress_click = false
	local cancel_wheel: (() -> ())? = nil
	local cancel_hold: (() -> ())? = nil
	local wheel_origin = 0
	local held = false
	local pointer_step = false

	local function stop()
		if spin then spin:cancel() end
		if cancel_wheel then cancel_wheel() end
		if cancel_hold then cancel_hold() end
		spin, cancel_wheel, cancel_hold = nil, nil, nil
		held = false
	end

	local function remember(at: number)
		local items = list:peek()
		if #items > 0 then front_id = items[math.round(at) % #items + 1].id end
	end

	local function settle(to: number, duration: number?)
		stop()
		goal = math.round(to)
		remember(goal)
		if math.abs(position:peek() - goal) < .001 or motion.reduced_now() then
			position:set(goal)
			moving:set(false)
			return
		end
		moving:set(true)
		spin = anime.animate(position, {
			value = goal, duration = duration or 216, ease = "out(3)",
			onComplete = function() moving:set(false) end,
		})
	end

	local function step(dir: number)
		if not can_move() or drag then return end
		-- Retarget from the current interpolated position, while counting every
		-- press against the previous destination. No click queue or cooldown.
		settle(math.round(goal) + dir)
	end

	local controls: Controls = {
		can_move = can_move,
		step = function(dir: number)
			if not pointer_step then step(dir) end
		end,
		press = function(dir: number)
			if not can_move() or drag then return end
			pointer_step = true
			step(dir)
			cancel_hold = ui.after(260, function()
				cancel_hold = nil
				held = true
				moving:set(true)
				if motion.reduced_now() then
					cancel_hold = ui.every(143, function()
						goal += dir
						position:set(goal)
						remember(goal)
					end)
				else
					-- The endpoints of this loop show the same cards.
					local n = #list:peek()
					spin = anime.animate(position, {
						value = { goal, goal + dir * n }, duration = n * 143, ease = "linear", loop = true,
					})
				end
			end)
		end,
		release = function()
			if cancel_hold then cancel_hold(); cancel_hold = nil end
			if held then settle(position:peek(), 160) end
			-- The normal on_click follows on_release in the same dispatch.
			ui.after(0, function() pointer_step = false end)
		end,
	}
	active = controls
	ui.on_cleanup(function()
		stop()
		if active == controls then active = nil end
	end)

	local order: string? = nil
	ui.effect(function()
		local ids = {}
		for _, n in list:get() do table.insert(ids, n.id) end
		local signature = tostring(cols:get()) .. ":" .. table.concat(ids, "\n")
		if order == signature then return end
		order = signature
		stop()
		drag = nil
		pointer_step = false
		local at = if front_id then table.find(ids, front_id) else nil
		goal = if at and #ids > cols:peek() then at - 1 else 0
		position:set(goal)
		moving:set(false)
		remember(goal)
	end)

	ui.effect(function()
		if not ui.window.active:get() then
			drag = nil
			pointer_step = false
			settle(position:peek(), 150)
		end
	end)

	local function on_press(e: PointerEvent)
		suppress_click = false
		if not can_move() then return end
		stop()
		local at = position:peek()
		drag = { x = e.local_x, start = at, last = at, time = ui.now(), velocity = 0, moved = false }
	end

	local function on_move(e: PointerEvent)
		local p = drag
		if not p then return end
		local delta = p.x - e.local_x
		if not p.moved then
			if math.abs(delta) < 5 then return end
			p.moved = true
			moving:set(true)
		end
		local now = ui.now()
		local at = p.start + delta / stride()
		local speed = (at - p.last) / math.max(now - p.time, 8)
		p.velocity = .5 * p.velocity + .5 * speed
		p.last, p.time = at, now
		position:set(if motion.reduced_now() then math.round(at) else at)
	end

	local function on_release()
		local p = drag
		if not p then return end
		drag = nil
		if not p.moved then
			settle(position:peek(), 150)
			return
		end
		suppress_click = true
		ui.after(0, function() suppress_click = false end)
		local speed = if ui.now() - p.time < 85 and not motion.reduced_now() then math.clamp(p.velocity, -.018, .018) else 0
		local to = math.round(p.last + speed * 129)
		local moved = p.last - p.start
		if math.abs(moved) > .19 and to == math.round(p.start) then to += math.sign(moved) end
		settle(to, if math.abs(speed) > .005 then 320 else 190)
	end

	local function on_wheel(e: WheelEvent): boolean?
		if not can_move() or drag or e.cmd or e.ctrl then return nil end
		if not e.shift and math.abs(e.dx) < math.abs(e.dy) then return nil end
		local delta = if e.shift and math.abs(e.dy) > math.abs(e.dx) then e.dy else e.dx
		if delta == 0 then return nil end
		if not cancel_wheel then
			goal = position:peek()
			wheel_origin = math.round(goal)
		end
		stop()
		goal += delta * 1.45 / stride()
		moving:set(true)
		position:set(if motion.reduced_now() then math.round(goal) else goal)
		cancel_wheel = ui.after(82, function()
			cancel_wheel = nil
			local dx = goal - wheel_origin
			if math.abs(dx) > .14 and math.abs(dx) < .5 then goal = wheel_origin + math.sign(dx) end
			settle(goal, 155)
		end)
		return true
	end

	-- Quantize *membership* only. Native positions remain fully fractional
	-- throughout the gesture. A chat's live status can change without replacing it.
	local start = ui.computed(function(): number return math.floor(position:get()) end)
	local extra = ui.computed(function(): number return if position:get() % 1 == 0 then 0 else 1 end)
	local visible = ui.computed(function(): { Slot }
		local items, first = list:get(), start:get()
		local slots: { Slot } = {}
		for k = 0, math.min(#items, cols:get() + extra:get()) - 1 do
			local at = first + k
			table.insert(slots, { item = items[at % #items + 1], at = at })
		end
		return slots
	end)

	local function render(initial: Slot, _index: number, slot: State<Slot>): Node
		local id = initial.item.id
		local function dx(): number return slot:get().at - position:get() end
		local function x(): number return dx() * stride() end
		local function edge(): number
			local d = dx()
			return math.clamp(math.max(-d, d - cols:get() + 1), 0, 1)
		end
		return card(id, slot, width, x, edge, moving, function()
			if not suppress_click then props.open(id) end
		end, if props.edit then function()
			if props.edit and not suppress_click then props.edit(slot:peek().item) end
		end else nil)
	end

	return ui.div {
		id = "mission-card-row", relative = true,
		w_full = true, h = ui.raw(HEIGHT, "Navigator cards and portrait clearance"),
		overflow = "hidden", shrink = 0, focus_on_press = false,
		on_press = on_press, on_release = on_release, on_pointer_move = on_move, on_wheel = on_wheel,
		ui.each(visible, render, {
			key = function(s: Slot): string return s.item.id end,
			absolute = true, left = 0, right = 0, top = 0, bottom = 0, pointer_events = "none",
		}),
	}
end)

return M
