-- A trackpad swipe changes Navigator; drag, vertical scroll and the unmodified
-- arrow keys still turn the current orbit. Never queue a route behind an animation.
local motion = require("@ds/motion")
local navigator = require("@account/navigator")
local Identity = require("@app/screens/chat/navigator_identity")

local M = {}
local neighbors: (() -> { any })? = nil
local remember: ((string) -> ())? = nil
function M.bind(cards: () -> { any }, select: (string) -> ())
	neighbors, remember = cards, select
end

-- The card row measures itself again on mount and the chart can be panned.
-- Take the source in window points before routing, then read the stationary
-- destination as it settles. Keep the hit target where it will finish.
type Origin = { id: string, x: number, y: number, side: number, time: number, src: string, palette: navigator.NavigatorPalette }
local portraits: { [string]: Ref } = {}
local origin: Origin? = nil
local inflight: (() -> Origin)? = nil
local flying = ui.state("horizon_portrait_flight", "")

function M.depart(id: string?)
	origin = nil
	if not id or not neighbors or motion.reduced_now() then return end
	-- A quick second click reverses from the visible position.
	if inflight then
		local now = inflight()
		if now.id == id then origin = now; return end
	end
	local ref = portraits[id]
	local el = if ref then ref:peek() else nil
	if not el or not el.x or not el.y or not el.width or el.width <= 0 then return end
	for _, card in neighbors() do
		if card.id == id then
			origin = {
				id = id, x = el.x + el.width / 2, y = el.y + el.width / 2, side = el.width, time = ui.now(),
				src = navigator.avatar_src(card.avatar, id), palette = card.palette,
			}
			return
		end
	end
end

function M.portrait(id: string, tag: string, face: Node): Node
	local box = ui.ref()
	portraits[id] = box
	local from = origin
	if from and from.id == id and ui.now() - from.time < 250 and not motion.reduced_now() then
		flying:set(tag)
	end
	ui.on_cleanup(function()
		if portraits[id] == box then portraits[id] = nil end
		if flying:peek() == tag then flying:set("") end
	end)
	return ui.div {
		id = tag, ref = box, w_full = true, h_full = true, pointer_events = "none",
		opacity = function(): number return if flying:get() == tag and not motion.reduced() then 0 else 1 end,
		face,
	}
end

-- Render above both clipping contexts. Otherwise a passing portrait disappears
-- behind the edge of the instrument or a neighboring Mission Control card.
M.Overlay = ui.component(function(): Node
	local page = ui.ref()
	return ui.div {
		ref = page, absolute = true, left = 0, top = 0, right = 0, bottom = 0, pointer_events = "none", aria_hidden = true,
		ui.presence(function(): string return if motion.reduced() then "" else flying:get() end, function(tag: string): Node
			local from = origin
			if tag == "" or not from then return ui.div {} end
			origin = nil
			local box = portraits[from.id]
			local t = ui.use_state(0)
			local function tween(axis: "x" | "y" | "scale"): number
				local n = t:get()
				local el = if box then box:peek() else nil
				local size = if el and el.width and el.width > 0 then el.width else from.side
				if axis == "scale" then return 1 + (size / from.side - 1) * n end
				local start = if axis == "x" then from.x else from.y
				local pos = if el then (if axis == "x" then el.x else el.y) else nil
				local pe = page:peek()
				local offset = if pe then (if axis == "x" then pe.x else pe.y) else 0
				return start - (offset or 0) - from.side / 2 + (if pos then pos + size / 2 - start else 0) * n
			end
			local function current(): Origin
				local pe = page:peek()
				local ox = if pe then (pe.x or 0) else 0
				local oy = if pe then (pe.y or 0) else 0
				return {
					id = from.id, src = from.src, palette = from.palette, time = ui.now(),
					x = tween("x") + ox + from.side / 2,
					y = tween("y") + oy + from.side / 2,
					side = tween("scale") * from.side,
				}
			end
			inflight = current
			-- Let the card row receive its first on_resize before moving.
			local flight = anime.animate(t, {
				value = 1, delay = 17, duration = if motion.level_now() == 2 then 440 else 305, ease = "out(3)",
				onComplete = function() if flying:peek() == tag then flying:set("") end end,
			})
			ui.on_cleanup(function()
				flight:cancel()
				if inflight == current then inflight = nil end
				if flying:peek() == tag then flying:set("") end
			end)
			return ui.image {
				id = "horizon-flight", src = from.src, fit = "contain", pointer_events = "none",
				w = ui.raw(from.side, "starting portrait size"), h = ui.raw(from.side, "starting portrait size"),
				layer_shader = Identity.PORTRAIT_TINT, layer_on = from.palette.is_custom,
				layer_params = Identity.tint_params(from.palette),
				x = function(): number return tween("x") end,
				y = function(): number return tween("y") end,
				scale = function(): number return tween("scale") end,
			}
		end, { absolute = true, left = 0, top = 0, right = 0, bottom = 0, pointer_events = "none" }),
	}
end)

function M.navigation(current: () -> string, open: (string) -> (), blocked: () -> boolean)
	local offset = ui.use_state(0)
	local settling: Animation? = nil
	local order: { string } = {}
	local total, last, start, magnitude = 0, -math.huge, 0, 0
	local committed = false
	local cancel: (() -> ())? = nil

	local function stop()
		if cancel then cancel(); cancel = nil end
		if settling then settling:cancel(); settling = nil end
	end
	ui.on_cleanup(stop)
	local function settle(value: number, duration: number)
		stop()
		if motion.reduced_now() then offset:set(0); return end
		offset:set(value)
		settling = anime.animate(offset, { value = 0, duration = duration, ease = "out(3)" })
	end

	-- A visited chat may bump its updated timestamp. Keep the original order
	-- for this trip, dropping anything no longer visible (including Streamer Mode).
	local function neighbor(dir: number): string?
		if not neighbors then return nil end
		local cards = neighbors()
		if #cards < 2 then return nil end
		local available: { [string]: boolean } = {}
		for _, card in cards do available[card.id] = true end
		local kept = {}
		for _, id in order do
			if available[id] then
				table.insert(kept, id)
				available[id] = nil
			end
		end
		for _, card in cards do
			if available[card.id] then table.insert(kept, card.id) end
		end
		order = kept
		local at = table.find(order, current())
		return if at then order[(at - 1 + dir) % #order + 1] else nil
	end
	local function step(dir: number): boolean
		if blocked() then return false end
		local id = neighbor(dir)
		if not id then return false end
		if remember then remember(id) end
		open(id)
		settle(dir, if motion.level_now() == 2 then 330 else 235)
		return true
	end
	local function wheel(e: WheelEvent): boolean?
		local dx = e.dx
		if e.cmd or e.ctrl or e.shift or e.alt or dx == 0 or math.abs(dx) <= math.abs(e.dy) or blocked() then
			return nil
		end
		local now, delta = ui.now(), math.abs(dx)
		local reversal = total * dx < 0 and delta >= 3
		local impulse = committed and now - start >= 115 and magnitude < 7 and delta > math.max(8, magnitude * 2.5)
		if now - last > 110 or reversal or impulse then
			if not neighbor(math.sign(dx)) then return nil end
			total, start, committed = 0, now, false
		end
		last, magnitude = now, delta
		if committed then return true end
		total += dx
		if math.abs(total) >= 42 then
			committed = step(math.sign(total))
			if not committed then settle(offset:peek(), 140); return nil end
		elseif not motion.reduced_now() then
			stop()
			offset:set(-total / 190)
			cancel = ui.after(110, function()
				cancel = nil
				settle(offset:peek(), 140)
			end)
		end
		return true
	end
	local function reset(keep_order: boolean?)
		stop()
		offset:set(0)
		if not keep_order then last, order = -math.huge, {} end
	end
	return { offset = offset, wheel = wheel, step = step, reset = reset }
end

return M
