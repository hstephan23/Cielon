-- The main window's page, beside the sidebar: where the route is (a new chat over its wallpaper, a session, settings), the window's one composer over it, travelli

local finish = require("@ds/decoration").glass
local ds = require("@ds")
local Menu = require("@ds/menu")
local motion = require("@ds/motion")
local seam = require("@ds/seam")
local locale = require("@ds/locale")
local route = require("@app/screens/shell/route")
local streamer = require("@app/screens/shell/streamer")
local shell_view = require("@app/screens/shell/view")
local fit = require("@app/screens/shell/fit")
local sessions = require("@account/sessions")
local multiplayer = require("@account/multiplayer")
local appearance = require("@app/screens/shell/appearance")
local art = require("@app/screens/shell/art")
local boundary = require("@app/screens/shell/boundary")
local splits = require("@app/screens/shell/split")
local session_tabs = require("@app/screens/shell/session_tabs")
local lanes = require("@app/screens/chat/lanes")
local LaneTab = require("@app/screens/chat/lane_tab")
local chat_shared = require("@app/screens/chat/shared")
local DropOverlay = require("@ds/drop_overlay")
local Dock = require("@app/screens/chat/dock")
local control = require("@ds/control")
local Glass = require("@ds/glass")
local constellation = require("@app/screens/shell/constellation")
local HorizonDeck = require("@app/screens/chat/horizon_deck")
local Control = require("@app/screens/shell/mission_control")
local Travel = require("@app/screens/shell/mission_travel")

export type Props = {
	files: State<boolean>,
	width: () -> number,
	away: (() -> boolean)?,
	settings: (() -> Node)?,
}

local TITLE_H = 38
local function top_bar(): number
	return ds.TitleBar.bar_height()
end
local WINDOW_EDGE = 5
local MISSION_DOCK_H = 68
local SIDEBAR_GAP = 5
local TITLE_RIGHT = 64
local TITLE_ROW_PAD = 10
local FILES_MIN, FILES_W = fit.RIGHT_PANE_MIN, 660
local INSET = (ui.theme.get("zeron.inset.gap") :: number?) or 4
local CLOSE = 22
local COMPOSER_ROOM = 130
fit.page_holds(function(): number
	return fit.floor_of(splits.across:get(), splits.GAP)
end)

return function(props: Props): Node
	local function away(): boolean
		return props.away ~= nil and props.away()
	end
	local box = ui.ref()
	local px = ui.state("shell_wallpaper_px", 0.5)
	local py = ui.state("shell_wallpaper_py", 0.5)
	local function home(): boolean
		return route.chat:get().name == "home"
	end
	local function in_session(): boolean
		return route.chat:get().name == "session"
	end
	local function on_plugin(): boolean
		return route.current:get().name == "plugin"
	end

	local view = ui.presence(function(): string
		if route.chat:get().name == "plugin" or Control.visible() then
			return "none"
		end
		return if in_session() then "session" else "home"
	end, function(kind: string): Node
		if kind == "none" then
			return ui.div {}
		end
		if kind == "session" then
			return boundary.screen(boundary.named("shell.boundary.screen.session_page"), "@app/screens/chat", function(chat): Node
				return chat.Session()
			end)
		end
		return boundary.screen(boundary.named("shell.boundary.screen.new_chat_page"), "@app/screens/chat", function(chat): Node
			return chat.Home()
		end)
	end, { w_full = true, h_full = true })

	local members = ui.computed(function(): { string }
		local list = splits.members:get()
		if #list > 0 then
			return list
		end
		local f = splits.focused:get()
		return if f then { f } else {}
	end)
	local grouped_now = ui.computed(function(): boolean
		return #members:get() >= 2
	end)
	local function grouped(): boolean
		return grouped_now:get()
	end
	local function show_dock(): boolean
		return not grouped() and not on_plugin() and not shell_view.expanded:get() and (Control.visible() or Control.show_dock:get())
	end
	local function box_of(id: string?): any
		local b = if id then splits.shown_frames:get()[id] else nil
		return b or splits.WHOLE
	end
	local function at_top_left(id: string?): boolean
		return splits.top_left(box_of(id))
	end
	local function at_top_right(id: string?): boolean
		return splits.top_right(box_of(id))
	end
	local panel_open: () -> boolean = function(): boolean
		return false
	end
	local panel_beside: () -> number = function(): number
		return 0
	end
	local function show_wallpaper(): boolean
		return home() and not Control.visible() and not on_plugin() and (not finish or not finish.clear())
	end
	local function close_right(id: string?): number
		return 8
	end

	local pane: ContainerProps = ds.wallpaper.follow(box, px, py, function(): boolean
		return home() and (not finish or not finish.clear()) and string.find(appearance.showing:peek(), "^plugin:") ~= nil
	end)
	pane.ref = box
	pane.id = "shell-page"
	pane.hook = "shell.page"
	pane.min_w = 0
	pane.overflow = "hidden"
	splits.place(pane, function(): any
		return if grouped() then box_of(splits.focused:get()) else splits.WHOLE
	end)
	pane.rounded = "$zeron.inset.radius"
	-- Match the focused split's border without insetting a solo wallpaper.
	pane.border = function(): number
		return if grouped() then 1 else 0
	end
	pane.border_color = "#00000000"
	local card_shown = motion.tween(ui.computed(function(): number
		return if grouped() then 0 else 1
	end), motion.sidebar)
	local page_card = ui.div {
		id = "shell-page-card",
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		pointer_events = "none",
		bg = function(): string
			if finish and finish.enabled() and home() and not route.needs_project:get() then
				return "#00000000"
			end
			return "$zeron.inset.bg"
		end,
		backdrop_blur = function(): number
			return if not finish or home() then 0 else finish.blur()
		end,
		border = 0,
		border_color = "#00000000",
		rounded = "$zeron.inset.radius",
		opacity = card_shown,
	}
	pane.pointer_events = function(): any
		return if grouped() then "none" else "auto"
	end
	ui.effect(function()
		local on = show_wallpaper() and appearance.showing:get() ~= "none"
		if art.showing:peek() ~= on then
			art.showing:set(on)
		end
	end)
	table.insert(
		pane,
		ds.Wallpaper {
			effect = appearance.effect_now,
			shown = show_wallpaper,
			width = fit.viewport,
			beside = function(): number
				return panel_beside()
			end,
			picture = function(): any
				if finish and finish.clear() then return nil end
				return if appearance.showing:peek() == "image" then appearance.image:peek() else nil
			end,
			key = function(): string
				local showing = appearance.showing:get()
				if showing == "image" then
					local image = appearance.image:get()
					return if image then `image:{image.x}:{image.y}:{image.zoom}:{image.path}` else ""
				end
				return if showing == "none" then "" else showing
			end,
			content = function(key: string): Node
				local image = appearance.image:peek()
				if string.find(key, "^image:") and image then
					return ds.wallpaper.Picture { src = image.path, w = image.w, h = image.h, x = image.x, y = image.y, zoom = image.zoom }
				end
				return ui.div { id = "new-chat-background", absolute = true, left = 0, right = 0, top = 0, bottom = 0 }
			end,
			provide = {
				pointer = ui.computed(function(): { x: number, y: number }
					return { x = px:get(), y = py:get() }
				end),
			},
		}
	)
	table.insert(pane, ui.column {
		absolute = true,
		left = 0,
		right = 0,
		pointer_events = function(): any
			return if grouped() then "none" else "auto"
		end,
		top = 0,
		bottom = 0,
		opacity = function(): number
			return if on_plugin() then 0 else 1
		end,
		ui.show(function(): boolean
			return not grouped()
		end, view),
	})
	local chat_store = require("@app/screens/chat/store")
	ui.effect(function()
		local key = if grouped() then `lane.split-{splits.focused:get()}` else "page"
		if chat_shared.at_foot:peek() ~= key then
			chat_shared.at_foot:set(key)
		end
	end)
	ui.effect(function()
		if grouped() then
			chat_store.open(splits.focused:get())
		end
	end)
	local chat_screen = boundary.load("@app/screens/chat")
	if chat_screen and chat_screen.Composer then
		table.insert(pane, boundary.screen(boundary.named("shell.boundary.screen.composer"), "@app/screens/chat", function(c): Node
			return c.Composer()
		end, { pass = true }))
	end
	table.insert(pane, ui.div {})
	local open_chat = ui.computed(function(): sessions.Chat?
		local s = route.session:get()
		if not s then
			return nil
		end
		for _, c in sessions.now:get().chats do
			if c.id == s.id then
				return c
			end
		end
		for _, c in sessions.now:get().archived or {} do
			if c.id == s.id then
				return c
			end
		end
		local share = multiplayer.share_for(s.id)
		if share then
			return ({
				id = share.chat_id,
				title = share.title or "",
				device = share.host_device_id or "",
				project = share.space_id,
				cloud = share.host_kind ~= "local",
			} :: any) :: sessions.Chat
		end
		return nil
	end)
	local has_chat = ui.computed(function(): boolean
		return open_chat:get() ~= nil
	end)
	local chat_title = ui.computed(function(): string
		local c = open_chat:get()
		return if c then c.title else ""
	end)
	local inset = (ui.theme.get("space.4") :: number?) or 16
	local function title_left(id: string?, full: boolean?, tracked: boolean?): number
		return inset
	end
	local function full_screen_shift(id: string?, full: boolean?, tracked: boolean?): number
		return title_left(id, full, tracked) - title_left(id, false, tracked)
	end
	local header_ref = ui.ref()
	ds.TitleBar.follow(header_ref, {
		x = function(full: boolean): number
			return full_screen_shift(splits.focused:get(), full)
		end,
	}, motion.sidebar)
	local function head_preview(id: string?, card: any): Node
		local el = if card then card:peek() else nil
		local cw, ch = if el then el.width or 0 else 0, if el then el.height or 0 else 0
		local w = math.clamp(math.floor(cw * 0.22), 140, 320)
		local h = if cw > 0 then math.floor(w * ch / cw) else 90
		if h > 220 then
			w, h = math.floor(w * 220 / h), 220
		end
		local picture: string? = if el then el:snapshot(math.ceil(w * 2)) else nil
		local title = ""
		for _, c in sessions.now:peek().chats do
			if c.id == id then
				title = c.title
			end
		end
		if title == "" then
			local share = multiplayer.peek_share_for(id)
			if share and share.title then
				title = share.title
			end
		end
		local card_props: { [any]: any } = {
			w = w,
			h = h,
			overflow = "hidden",
			items = "center",
			justify = "center",
			px = "$space.3",
			color = "$text.primary",
			if picture
				then ui.image { src = picture, absolute = true, left = 0, top = 0, w = w, h = h, fit = "cover" }
				else ds.FadeText { title, min_w = 0, text_size = "$font.size.sm", weight = "$font.weight.medium" },
		}
		Glass.style(card_props, "menu")
		card_props.rounded = "$radius.md"
		return ui.row(card_props)
	end
	local function pane_grip(chat: () -> string?, near: () -> boolean, card: any): Node
		local held = ui.use_state(false)
		local function show(): boolean
			if splits.dragging:get() then
				return held:get()
			end
			return near() and (#splits.members:get() >= 2 or #splits.tabs:get() > 1)
		end
		local grip: { [any]: any } = {
			class = "pane-grip",
			w = ui.raw(24, "drag handle width inside pane pill"),
			h = ui.raw(20, "drag handle height inside pane pill"),
			items = "center",
			justify = "center",
			color = "$text.secondary",
			rounded = "$radius.sm",
			hover = { bg = "$hover", color = "$text.primary" },
			cursor = function(): string
				return if held:get() then "grabbing" else "grab"
			end,
			on_drag = function(): any
				local id = chat()
				if not id then
					return nil
				end
				held:set(true)
				splits.dragging:set(true)
				return { split_pane = id, session = id }
			end,
			drag_preview = function(): Node
				return head_preview(chat(), card)
			end,
			drag_preview_anchor = { 0.5, 0 },
			drag_preview_offset = { 0, 18 },
			on_drag_end = function()
				held:set(false)
				splits.dragging:set(false)
			end,
			ds.Icon { name = "grip-horizontal", size = (ui.theme.get("zeron.menu.glyph.size") :: number?) or 16 },
		}
		local pill: { [any]: any } = {
			items = "center",
			gap = "$zeron.space.hair",
			px = "$zeron.space.hair",
			py = "$zeron.space.hair",
			rounded = "$radius.md",
			border = 1,
			border_color = "$border.subtle",
			bg = function(): string
				return if ds.material.see_through() then "$zeron.composer.tint" else "$zeron.composer.solid"
			end,
			backdrop_blur = function(): number
				return if ds.material.see_through() then 16 else 0
			end,
			pointer_events = "auto",
			opacity = ui.tween(ui.computed(function(): number
				return if show() then 1 else 0
			end), { duration = 160 }),
			ui.column(grip),
		}
		return ui.row {
			absolute = true,
			top = ui.raw(6, "off the card's top"),
			left = 0,
			right = 0,
			justify = "center",
			pointer_events = "none",
			hidden = function(): boolean
				return not show()
			end,
			ui.row(pill),
		}
	end
	local NEAR_TOP = 32
	local function tracks_near(props: { [any]: any }, near: any)
		local was_move = props.on_pointer_move
		props.on_pointer_move = function(e: any)
			if was_move then
				was_move(e)
			end
			local now = e.local_y < NEAR_TOP
			if near:peek() ~= now then
				near:set(now)
			end
		end
		local was = props.on_hover
		props.on_hover = function(inside: boolean)
			if was then
				was(inside)
			end
			if not inside then
				near:set(false)
			end
		end
	end
	local lone_near = ui.use_state(false)
	tracks_near(pane, lone_near)
	table.insert(pane, ui.show(function(): boolean
		return has_chat:get() and not on_plugin() and not grouped()
	end, pane_grip(function(): string?
		local s = route.session:peek()
		return if s then s.id else nil
	end, function(): boolean
		return lone_near:get()
	end, box)))
	table.insert(
		pane,
		ui.show(
			function(): boolean
				return has_chat:get() and not on_plugin() and not grouped()
			end,
			ui.row {
				id = "session-header",
				provide = {
					session = ui.computed(function(): string?
						local s = route.session:get()
						return if s then s.id else nil
					end),
				},
				absolute = true,
				top = 0,
				h = Dock.head(),
				ref = header_ref,
				left = motion.tween(ui.computed(function(): number
					return title_left(splits.focused:get(), false, true)
				end), motion.sidebar),
				x = full_screen_shift(splits.focused:peek(), ds.TitleBar.full_screen_now(), false),
				right = function(): number
					if grouped() then
						return ui.raw(close_right(splits.focused:get()) + CLOSE + 6, "its pane's × at its right")
					end
					return ui.raw(TITLE_RIGHT - TITLE_ROW_PAD + ds.TitleBar.actions_right(), "the title bar's controls at the right, and their room")
				end,
				gap = "$zeron.space.tight",
				items = "center",
				pointer_events = "none",
				ui.row {
					id = "page-title",
					hidden = true,
					ds.FadeText {
						function(): string
							return chat_title:get()
						end,
						text_size = "$font.size.sm",
					},
				},
			}
		)
	)
	local function plugin_page(key: string): Node
		local plugin, page = string.match(key, "^([^/]*)/(.*)$")
		local listed: any = nil
		for _, p in (ui.shared("plugins.pages", {} :: { any }):peek() or {}) :: { any } do
			if p.plugin == plugin and p.id == page then
				listed = p
			end
		end
		local title = if listed then listed.title else "Plugin"
		return ui.column {
			w_full = true,
			h_full = true,
			provide = { page = { id = page, title = title }, panel = { page = { plugin = plugin, id = page } } },
			ui.column {
				class = `plugin-page plugin-{plugin}`,
				w_full = true,
				h_full = true,
				ds.EmptyState {
					icon = "widget",
					size = "sm",
					fill = true,
					title = if listed then title else function(): string
						return locale.s("shell.page.plugin")
					end,
					body = ui.t("shell.page.plugin_off") :: any,
				},
			},
		}
	end
	table.insert(
		pane,
		ui.show(
			function(): boolean
				return route.current:get().name == "plugin"
			end,
			ui.column {
				id = "plugin-page-area",
				absolute = true,
				left = 0,
				right = 0,
				top = TITLE_H - INSET,
				bottom = 0,
				ui.presence(function(): string
					local c = route.current:get()
					return `{c.plugin or ""}/{c.page or ""}`
				end, plugin_page, { w_full = true, h_full = true }),
			}
		)
	)

	local TREE = fit.TREE
	local files_w = ui.persist("shell_files_width", FILES_W)
	local chosen = ui.persist("shell_panel_width_chosen", false)
	local from_x, from_w, resizing = 0, 0, false
	local drag_held = ui.use_state(nil :: { w: number }?)
	local edge_over = ui.use_state(false)
	local edge_drag = seam.drag()
	local stepping = ui.use_state(false)
	local shown = ui.computed(function(): boolean
		return props.files:get() and (in_session() or on_plugin() or home()) and fit.current:get().right
	end)
	local function sidebar_settled(): number
		local mode = constellation.mode:get()
		if mode ~= "pinned" then
			return if mode == "rail" and not Control.visible() then constellation.RAIL_W else 0
		end
		local f = fit.current:get()
		return if f.sidebar and not shell_view.collapsed:get() then f.sidebar_limit else 0
	end
	local function tree_part(): number
		return if fit.current:get().files then TREE else 0
	end
	local function less_gaps(v: number, sd: number): number
		local before = if sd > 0 then SIDEBAR_GAP + INSET else WINDOW_EDGE
		return v - before - INSET - WINDOW_EDGE
	end
	local row_ref = ui.ref()
	local function expanded(): boolean
		return shown:get() and shell_view.expanded:get()
	end
	ui.effect(function()
		if (not shown:get() or expanded()) and (resizing or drag_held:peek() ~= nil) then
			resizing = false
			drag_held:set(nil)
		end
	end)
	local function reserve(): number
		return if on_plugin() then 0 else TREE
	end
	local right_w = ui.state("shell_panel_right_now", math.max(files_w:peek() - reserve(), 0))
	local function right_pref(): number
		return math.max(files_w:get() - reserve(), 0)
	end
	local alloc = { vw = fit.viewport:peek(), side = sidebar_settled(), tree = tree_part(), pref = right_pref(), floor = fit.page_floor:peek() }
	ui.effect(function()
		local vw, side, tree, pref, floor = fit.viewport:get(), sidebar_settled(), tree_part(), right_pref(), fit.page_floor:get()
		local was = alloc
		alloc = { vw = vw, side = side, tree = tree, pref = pref, floor = floor }
		if vw <= 0 or not shown:get() then
			return
		end
		local allowed = fit.panel_room(vw, side, tree, floor)
		local r = right_w:peek()
		local function share(v: number, sd: number): number
			return fit.content_split(math.max(less_gaps(v, sd) - sd - reserve(), 0), floor)
		end
		local toggled = (side > 0) ~= (was.side > 0) and vw == was.vw and floor == was.floor
		if toggled and floor <= fit.CHAT_PANEL_MIN and not shell_view.expanded:peek() then
			if chosen:peek() then
				chosen:set(false)
			end
			local part = share(vw, side)
			alloc.pref = part
			files_w:set(reserve() + part)
			r = math.min(part, allowed)
		elseif pref ~= was.pref then
			r = math.min(pref, allowed)
		elseif not chosen:peek() and floor <= fit.CHAT_PANEL_MIN and floor == was.floor and vw ~= was.vw then
			local by = share(vw, side) - share(was.vw, was.side)
			r = math.min(r + by, allowed)
			local moved_pref = math.max(pref + by, 0)
			if moved_pref ~= pref then
				alloc.pref = moved_pref
				files_w:set(reserve() + moved_pref)
			end
		elseif r > allowed then
			r = if floor > fit.CHAT_PANEL_MIN and vw < was.vw
				then math.max(math.min(allowed, r - (was.vw - vw)), fit.RIGHT_PANE_MIN - tree)
				else allowed
		elseif floor > fit.CHAT_PANEL_MIN then
			local least = fit.RIGHT_PANE_MIN - tree
			if floor > was.floor then
				r = least
			elseif vw < was.vw then
				r = math.max(r - (was.vw - vw), least)
			end
		elseif vw > was.vw and r < pref then
			local was_allowed = fit.panel_room(was.vw, was.side, was.tree, was.floor)
			if r >= was_allowed - 0.5 then
				r = math.min(pref, allowed)
			end
		elseif (side < was.side or floor < was.floor) and r < pref then
			r = math.min(pref, allowed)
		end
		r = math.max(r, math.min(fit.RIGHT_PANE_MIN - tree, allowed))
		r = math.max(r, 0)
		if r ~= right_w:peek() then
			right_w:set(r)
		end
	end)
	local function resplit()
		local vw = fit.viewport:peek()
		if vw <= 0 then
			return
		end
		local r = math.max(fit.RIGHT_PANE_MIN - tree_part(), 0)
		local floor = fit.page_floor:peek()
		if floor <= fit.CHAT_PANEL_MIN then
			local side, keep = sidebar_settled(), reserve()
			local part = fit.content_split(math.max(less_gaps(vw, side) - side - keep, 0), floor)
			files_w:set(keep + part)
			r = math.min(part, fit.panel_room(vw, side, tree_part(), floor))
		end
		if r ~= right_w:peek() then
			right_w:set(r)
		end
	end
	local function owner(peek: boolean): string
		local c: any = if peek then route.chat:peek() else route.chat:get()
		if c.name == "plugin" then
			return `page:{c.plugin or ""}/{c.page or ""}`
		end
		return if c.name == "session" then `chat:{c.session or ""}` else c.name or ""
	end
	local split = { on = shown:peek(), open = props.files:peek(), owner = owner(true) }
	ui.effect(function()
		local on = shown:get()
		local open, who = props.files:get(), owner(false)
		local changed = on ~= split.on
		local toggled = open ~= split.open and who == split.owner
		split = { on = on, open = open, owner = who }
		if toggled and chosen:peek() then
			chosen:set(false)
		end
		local vw = fit.viewport:peek()
		if changed and on and not shell_view.expanded:peek() and vw > 0 then
			local side = sidebar_settled()
			if fit.page_floor:peek() > fit.CHAT_PANEL_MIN or not chosen:peek() then
				resplit()
			else
				local allowed = fit.panel_room(vw, side, tree_part(), fit.page_floor:peek())
				local r = math.max(math.min(math.max(right_pref(), fit.RIGHT_PANE_MIN - tree_part()), allowed), 0)
				if r ~= right_w:peek() then
					right_w:set(r)
				end
			end
		end
	end)
	local resets = shell_view.seam_reset:peek()
	ui.effect(function()
		local n = shell_view.seam_reset:get()
		if n == resets then
			return
		end
		resets = n
		if not shown:peek() or shell_view.expanded:peek() then
			return
		end
		if chosen:peek() then
			chosen:set(false)
		end
		resplit()
	end)
	local MISSION_PANEL_W = 310
	local function mission_panel_active(): boolean
		local panel: any = boundary.load("@app/screens/panel")
		return panel ~= nil and panel.is_mission_open ~= nil and (panel.is_mission_open :: any)() == true
	end
	local held_rest: number? = nil
	local rest_w = ui.computed(function(): number
		if shown:get() then
			local r = tree_part() + right_w:get()
			if mission_panel_active() and not chosen:get() then
				r = math.min(MISSION_PANEL_W, r)
			end
			held_rest = r
			return r
		end
		return held_rest or files_w:get()
	end)
	local function target(): number
		if expanded() then
			local before = if fit.current:get().sidebar then INSET else WINDOW_EDGE
			local room: number = (row_ref.width or 0) - before - WINDOW_EDGE
			if away() and not shell_view.collapsed:get() then
				local sidebar: any = require("@app/screens/shell/sidebar")
				room -= math.clamp(sidebar.width:get(), fit.SIDEBAR_MIN, fit.SIDEBAR_MAX) + 6
			end
			if room > 0 then
				return room
			end
		end
		return if shown:get() then rest_w:get() else 0
	end
	local open_w = ui.state("shell_files_shown_width", target())
	local goal = ui.use_state(open_w:peek())
	local holding = ui.use_state(false)
	local left_at: number? = nil
	local showing_w = 0
	local content_el: any = nil
	local page_el: any = nil
	local page_hold = ui.use_state(nil :: number?)
	local held_from: { w: number, vw: number, panel: number }? = nil
	local base = open_w:peek()
	local off = ui.use_state(0)
	local easing: any = nil
	local steps = 0
	local function owner(peek: boolean): string
		local c: any = if peek then route.chat:peek() else route.chat:get()
		if c.name == "plugin" then
			return `page:{c.plugin or ""}/{c.page or ""}`
		end
		return if c.name == "session" then `chat:{c.session or ""}` else c.name or ""
	end
	local function now_of(): { [string]: any }
		local f = fit.current:peek()
		return {
			vw = fit.viewport:peek(),
			shown = shown:peek(),
			expanded = expanded(),
			sidebar = f.sidebar and not shell_view.collapsed:peek(),
			side = if f.sidebar and not shell_view.collapsed:peek() then f.sidebar_limit else 0,
			files = f.files,
			owner = owner(true),
		}
	end
	local seen: { [string]: any } = now_of()
	ui.effect(function()
		local f = fit.current:get()
		local now: { [string]: any } = {
			vw = fit.viewport:get(),
			shown = shown:get(),
			expanded = expanded(),
			sidebar = f.sidebar and not shell_view.collapsed:get(),
			side = if f.sidebar and not shell_view.collapsed:get() then f.sidebar_limit else 0,
			files = f.files,
			owner = owner(false),
		}
		local to = target()
		local opened = now.shown ~= seen.shown or now.expanded ~= seen.expanded
		local flipped = opened or now.sidebar ~= seen.sidebar or now.files ~= seen.files
		local resized = now.vw ~= seen.vw
		local moved = now.owner ~= seen.owner
		local was = seen
		seen = now
		if now.shown ~= was.shown and content_el then
			anime.animate(content_el, motion.content(now.shown, moved))
		end
		if now.expanded ~= was.expanded then
			if page_el then
				anime.animate(page_el, motion.content(not now.expanded, moved, not now.expanded and easing == nil))
			end
			local area = splits.area().w
			if moved and not now.expanded then
				page_hold:set(nil)
			elseif now.expanded then
				page_hold:set(area)
				held_from = { w = area, vw = now.vw, panel = base + off:peek() }
			elseif held_from and held_from.vw == now.vw and held_from.panel == to then
				page_hold:set(held_from.w)
			else
				local whole = area + base + off:peek()
				page_hold:set(math.max(whole - to - (if to > 0 then INSET else 0), 0))
			end
		end
		if to == base and not moved then
			return
		end
		if moved then
			if easing then
				easing:cancel()
				easing = nil
			end
			holding:set(false)
			off:set(0)
			base = to
		elseif resizing then
			if easing then
				easing:cancel()
				easing = nil
			end
			holding:set(false)
			off:set(0)
			base = to
		elseif flipped or not (resized or (now.expanded and not opened)) then
			local showing = base + off:peek()
			base = to
			if easing then
				easing:cancel()
				easing = nil
			end
			if now.shown ~= was.shown then
				left_at = if now.shown then nil else showing_w
				holding:set(true)
			elseif opened then
				holding:set(false)
			end
			off:set(showing - to)
			local params = if now.sidebar ~= was.sidebar and not opened
				then motion.column(math.max(now.side, was.side) + SIDEBAR_GAP, 0)
				else motion.panel(0)
			steps += 1
			local this = steps
			params.onComplete = function()
				if steps == this then
					easing = nil
					stepping:set(false)
					holding:set(false)
					if page_el and shown:peek() and shell_view.expanded:peek() then
						anime.animate(page_el, { opacity = 0, duration = 0 } :: any)
					end
					if not (shown:peek() and shell_view.expanded:peek()) and page_hold:peek() ~= nil then
						page_hold:set(nil)
					end
				end
			end
			easing = anime.animate(off, params)
		else
			base = to
		end
		if not easing and not now.expanded and page_hold:peek() ~= nil then
			page_hold:set(nil)
		end
		if goal:peek() ~= base then
			goal:set(base)
		end
		if stepping:peek() ~= (easing ~= nil) then
			stepping:set(easing ~= nil)
		end
		open_w:set(base + off:peek() + edge_drag.nudge:peek())
	end)
	ui.effect(function()
		local o = off:get()
		local w = base + o + edge_drag.nudge:get()
		if open_w:peek() ~= w then
			open_w:set(w)
		end
	end)
	local function inner_w(): number
		local w: number
		if not holding:get() and shown:get() then
			w = open_w:get()
		else
			local g = goal:get()
			w = if g > 0 then g else left_at or rest_w:get()
		end
		showing_w = w
		return w
	end
	local function most_w(): number
		return math.max(FILES_MIN, fit.viewport:peek() - sidebar_settled() - fit.page_floor:peek())
	end
	local function set_width(want: number)
		local tree = if fit.current:peek().files then TREE else 0
		local w = math.clamp(want, FILES_MIN, most_w())
		files_w:set(reserve() + w - tree)
		if not chosen:peek() then
			chosen:set(true)
		end
	end
	local panel_seen = ui.computed(function(): boolean
		return open_w:get() >= 2
	end)
	local gap_before = ui.computed(function(): number
		if expanded() then
			return 0
		end
		return math.min(INSET, if panel_seen:get() then open_w:get() else 0)
	end)
	local beside = ui.column {
		id = "shell-files",
		hook = "shell.files",
		w = open_w,
		shrink = 0,
		h_full = true,
		overflow = "hidden",
		relative = true,
		ml = function(): number
			return ui.raw(gap_before:get(), "the gap before the panel's card, closing with it")
		end,
		opacity = function(): number
			return if panel_seen:get() then 1 else 0
		end,
		ui.column {
			w_full = true,
			h_full = true,
			hidden = function(): boolean
				return not shown:get() and not panel_seen:get()
			end,
			if boundary.load("@app/screens/panel")
				then boundary.screen(boundary.named("shell.boundary.screen.panel"), "@app/screens/panel", function(panel): Node
					return panel.Panel {
						visible = function(): boolean
							return shown:get()
						end,
						project = route.project,
						session = route.session,
						page = route.page,
						no_project = true,
						content = {
							id = "shell-files-content",
							w = inner_w,
							absolute = true,
							right = 0,
							top = 0,
							bottom = 0,
							on_mount = function(el: any)
								content_el = el
								anime.animate(el, motion.content(shown:peek(), true))
							end,
						},
					}
				end)
				else ui.column {
					w = inner_w,
					self = "end",
					h_full = true,
					boundary.screen(boundary.named("shell.boundary.screen.files"), "@app/screens/files", function(files): Node
						return files.Pane { project = route.project, session = route.session }
					end),
				},
		},
	}
	panel_open = function(): boolean
		return shown:get()
	end
	panel_beside = function(): number
		return open_w:get() + gap_before:get()
	end
	local panel_edge = ui.div {
			absolute = true,
			right = function(): number
				return ui.raw(WINDOW_EDGE + open_w:get() + gap_before:get() / 2 - seam.REACH, "the seam's reach past the gap's middle")
			end,
			top = function(): number
				return ui.raw(top_bar(), "as the panel's top")
			end,
			bottom = ui.raw(WINDOW_EDGE, "the window's edge"),
			w = function(): number
				return if expanded() then 0 else ui.raw(2 * seam.REACH, "the seam's reach either side")
			end,
			cursor = "col_resize",
			label = ui.t("shell.page.resize_files"),
			on_hover = function(inside: boolean)
				edge_over:set(inside)
			end,
			role = "slider",
			min = FILES_MIN,
			max = 8192,
			step = 16,
			value = function(): number
				return open_w:get()
			end,
			value_text = function(): string
				return `{math.floor(open_w:get())} points wide`
			end,
			on_change = function(v: number)
				set_width(v)
			end,
			focusable = true,
			hidden = function(): boolean
				return not shown:get() or expanded()
			end,
			focus = { outline = 0, bg = "$border.strong" },
			on_key = function(e): boolean
				if e.key ~= "ArrowLeft" and e.key ~= "ArrowRight" then
					return false
				end
				local by = (if e.shift then 64 else 16) * (if e.key == "ArrowLeft" then 1 else -1)
				set_width(open_w:peek() + by)
				return true
			end,
			on_press = function(e)
				if stepping:peek() then
					return
				end
				if e.clicks == 2 then
					if chosen:peek() then
						chosen:set(false)
					end
					resplit()
					return
				end
				from_x, from_w, resizing = e.x, open_w:peek(), true
				drag_held:set({ w = inner_w() })
			end,
			on_pointer_move = function(e)
				if resizing then
					local want = from_w - (e.x - from_x)
					edge_drag.at(want, FILES_MIN, most_w())
					set_width(want)
				end
			end,
			on_release = function()
				resizing = false
				drag_held:set(nil)
				edge_drag.release()
			end,
			ui.div {
				absolute = true,
				left = function(): number
					return ui.raw(seam.REACH - gap_before:get() / 2, "the gap, in the seam's reach")
				end,
				top = 0,
				bottom = 0,
				w = gap_before,
				rounded = "$radius.full",
				pointer_events = "none",
				bg = "$border.strong",
				opacity = seam.lit(function(): boolean
					return edge_over:get() or drag_held:get() ~= nil
				end, edge_drag),
			},
	}

	local over = ui.use_state(nil :: { id: string, side: string }?)
	ui.effect(function()
		if not splits.dragging:get() and over:peek() ~= nil then
			over:set(nil)
		end
	end)
	local watched: { [string]: boolean } = {}
	local split_previews: { [string]: boolean } = {}
	local last_pane_presence_sig = ""
	ui.effect(function()
		local want: { [string]: boolean } = {}
		if grouped() then
			for _, id in members:get() do
				want[id] = true
			end
		end
		for id in watched do
			if not want[id] then
				lanes.watch(`split-{id}`, nil)
			end
		end
		for id in want do
			if not watched[id] then
				lanes.watch(`split-{id}`, id)
			end
		end
		watched = want
	end)
	ui.effect(function()
		local ids: { string } = {}
		if grouped() then
			for _, id in members:get() do
				if multiplayer.share_for(id) ~= nil then
					table.insert(ids, id)
				end
			end
		end
		local sig = table.concat(ids, ",")
		if sig ~= last_pane_presence_sig then
			last_pane_presence_sig = sig
			multiplayer.watch_pane_presence(ids)
		end
	end)
	ui.effect(function()
		splits.tabs:get()
		splits.members:get()
		local pstate: any = nil
		local browser: any = nil
		for id in split_previews do
			if not splits.in_any_split(id) then
				split_previews[id] = nil
				pstate = pstate or boundary.load("@app/screens/panel/state")
				browser = browser or boundary.load("@app/screens/panel/browser")
				if pstate then
					local pkey = `split:{id}`
					local entry = pstate.sessions:peek()[pkey]
					if entry then
						for _, t in table.clone(entry.tabs) do
							if t.kind == "browser" and browser and browser.close then
								browser.close(t)
							end
							pstate.close(pkey, t.id)
						end
					end
				end
			end
		end
	end)
	local function ensure_preview_tab(id: string): (string?, string?)
		local pstate: any = boundary.load("@app/screens/panel/state")
		if not pstate then
			return nil, nil
		end
		local pkey = `split:{id}`
		local existing = pstate.sessions:peek()[pkey]
		if existing then
			for _, t in existing.tabs do
				if t.kind == "browser" then
					split_previews[id] = true
					return pkey, t.id
				end
			end
		end
		local initial_url: string? = nil
		local chat_panel = pstate.sessions:peek()[`chat:{id}`]
		if chat_panel then
			for _, t in chat_panel.tabs do
				if t.kind == "browser" and type(t.url) == "string" and t.url ~= "" then
					initial_url = t.url
					break
				end
			end
		end
		if not initial_url then
			local previews: any = boundary.load("@app/screens/panel/previews")
			if previews and previews.services then
				for _, sv in previews.services(id) do
					if type(sv) == "table" and sv.closed ~= true then
						local su = if type(sv.url) == "string" and sv.url ~= ""
							then sv.url
							elseif type(sv.proxy_url) == "string" and sv.proxy_url ~= "" then sv.proxy_url
							else nil
						if su then
							initial_url = su
							break
						end
					end
				end
			end
		end
		local tab_id = pstate.open(pkey, "browser", if initial_url then { url = initial_url } else nil)
		split_previews[id] = true
		return pkey, tab_id
	end
	local BAND, LEAST = "25%", 48
	local ZONES: { [string]: { [string]: any } } = {
		top = { left = BAND, right = BAND, top = 0, h = BAND, min_h = LEAST },
		bottom = { left = BAND, right = BAND, top = "75%", mt = ui.raw(-(Dock.GAP + Dock.REST), "over a composer at rest"), min_h = LEAST },
		left = { left = 0, top = 0, w = BAND, min_w = LEAST },
		right = { right = 0, top = 0, w = BAND, min_w = LEAST },
	}
	local function zone(id: string, side: string): Node
		local props: { [any]: any } = table.clone(ZONES[side])
		props.absolute = true
		if side ~= "top" then
			local own = LaneTab.dock_height(`split-{id}`)
			props.bottom = function(): number
				local h = if splits.focused:get() == id then chat_shared.dock_h:get() else own:get()
				return ui.raw(Dock.GAP + h, "the pane's composer, which attaches")
			end
		end
		props.pointer_events = "auto"
		props.drop_when = function(payload: any): boolean
			local d = splits.dragged(payload)
			return d ~= nil and d ~= id and splits.can_take(d)
		end
		props.on_drag_over = function(_payload: any)
			local o = over:peek()
			if not o or o.id ~= id or o.side ~= side then
				over:set({ id = id, side = side })
			end
		end
		props.on_drag_leave = function()
			local o = over:peek()
			if o and o.id == id and o.side == side then
				over:set(nil)
			end
		end
		props.on_drop = function(payload: any)
			local d = splits.dragged(payload)
			over:set(nil)
			splits.dragging:set(false)
			if d then
				splits.drop(d, id, side, payload.split_pane == nil)
			end
		end
		return ui.div(props)
	end
	local HALF: { [string]: { [string]: any } } = {
		left = { left = 0, top = 0, bottom = 0, right = "50%" },
		right = { left = "50%", top = 0, bottom = 0, right = 0 },
		top = { left = 0, right = 0, top = 0, bottom = "50%" },
		bottom = { left = 0, right = 0, top = "50%", bottom = 0 },
	}
	local divider_ids = ui.computed(function(): { string }
		local out: { string } = {}
		if expanded() or splits.dragging:get() then
			return out
		end
		for _, d in splits.dividers:get() do
			table.insert(out, d.id)
		end
		return out
	end)
	local PANE_HEAD_H = 28
	local LIVE_STATUS: { [string]: ds.StatusKind } = {
		working = "working",
		connecting = "connecting",
		waiting = "waiting",
		approval = "approval",
		input = "input",
		failed = "failed",
	}
	local LENSES: { { id: splits.Lens, icon: any, key: string } } = {
		{ id = "chat", icon = "chat-round-line", key = "shell.split.lens_chat" },
		{ id = "files", icon = "folder", key = "shell.split.lens_files" },
		{ id = "preview", icon = "global", key = "shell.split.lens_preview" },
	}
	local function pane_item(id: string): Node
		local lane_slot = `split-{id}`
		local function focused(): boolean
			return splits.focused:get() == id
		end
		local function lens(): splits.Lens
			return splits.lens(id)
		end
		local function zoomed(): boolean
			return splits.zoom_active:get() == id
		end
		local info = splits.chat(id)
		local pane_session = splits.session_for(id)
		local pane_project = splits.project_for(id)
		local hovered = ui.use_state(false)
		local held = ui.use_state(false)
		local follow_menu_open = ui.use_state(false)
		local card_ref = ui.ref()
		local body_ref = ui.ref()
		local files_zone = chat_shared.drop_zone(`split-{id}`)
		local carrying = ui.use_state(nil :: string?)
		local function after_focus(f: () -> ())
			carrying:set(nil)
			splits.focus(id)
			ui.after(0, f)
		end
		local function show_lens_labels(): boolean
			local w = card_ref.width
			return w == nil or w == 0 or w >= 340
		end
		local function show_collab_labels(): boolean
			local w = card_ref.width
			return w == nil or w == 0 or w >= 460
		end
		local function follow_mod(): any
			return boundary.load("@app/screens/chat/follow")
		end
		local pane_teammates = ui.computed(function(): { any }
			if multiplayer.share_for(id) == nil then
				return {}
			end
			local fl = follow_mod()
			if not fl or type(fl.teammates) ~= "function" then
				return {}
			end
			return fl.teammates(id)
		end)
		local pane_presence_people = ui.computed(function(): { any }
			local out: { any } = {}
			local seen: { [string]: boolean } = {}
			for _, tm in pane_teammates:get() do
				if not seen[tm.user_id] then
					seen[tm.user_id] = true
					table.insert(out, {
						id = tm.user_id,
						name = tm.name,
						src = if tm.avatar_url and tm.avatar_url ~= "" then tm.avatar_url else nil,
					})
				end
			end
			return out
		end)
		local function following_here(): boolean
			local fl = follow_mod()
			local f = if fl and fl.following then fl.following:get() else nil
			return f ~= nil and f.chat_id == id
		end
		local function follow_trigger(): Node
			return ui.row {
				id = `split-follow-{id}`,
				role = "button",
				focusable = true,
				cursor = "pointer",
				label = function(): string
					local fl = follow_mod()
					local f = if fl and fl.following then fl.following:get() else nil
					if f and f.chat_id == id then
						return locale.s("multiplayer.follow.stop")
					end
					return locale.s("multiplayer.follow.button")
				end,
				tooltip = locale.s("multiplayer.follow.button"),
				h = ui.raw(22, "compact pane follow pill height"),
				px = "$zeron.space.tight",
				gap = "$space.1",
				items = "center",
				rounded = "$radius.sm",
				bg = function(): string
					return if following_here() then "$zeron.tone.accent.wash" else "#00000000"
				end,
				color = function(): string
					return if following_here() then "$accent" else "$text.secondary"
				end,
				hover = { bg = "$hover", color = "$text.primary" },
				focus = { outline = 1, outline_offset = -1, outline_color = "$focus.ring" },
				on_click = function()
					local fl = follow_mod()
					if not fl then
						return
					end
					local f = if fl.following then fl.following:peek() else nil
					if f and f.chat_id == id then
						fl.stop("pane_header")
						follow_menu_open:set(false)
						return
					end
					local list = pane_teammates:peek()
					if #list == 1 then
						fl.follow(id, list[1])
						follow_menu_open:set(false)
					elseif #list > 1 then
						follow_menu_open:set(not follow_menu_open:peek())
					end
				end,
				on_key = function(e: any): boolean
					if e.key == "Enter" or e.key == " " then
						local fl = follow_mod()
						if not fl then
							return false
						end
						local f = if fl.following then fl.following:peek() else nil
						if f and f.chat_id == id then
							fl.stop("pane_header")
							follow_menu_open:set(false)
							return true
						end
						local list = pane_teammates:peek()
						if #list == 1 then
							fl.follow(id, list[1])
							return true
						elseif #list > 1 then
							follow_menu_open:set(not follow_menu_open:peek())
							return true
						end
					end
					return false
				end,
				ds.Icon { name = "eye", size = 12, glyph_stroke = true },
				ui.show(
					show_collab_labels,
					ui.text {
						function(): string
							local fl = follow_mod()
							local f = if fl and fl.following then fl.following:get() else nil
							if f and f.chat_id == id then
								return locale.s("multiplayer.follow.following", { name = f.name })
							end
							return locale.s("multiplayer.follow.button")
						end,
						literal = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
					}
				),
			}
		end
		local pane_follow_control = ui.show(function(): boolean
			return not streamer.active:get() and (#pane_teammates:get() > 0 or following_here())
		end, function(): Node
			return ui.popover(Menu.panel {
				id = `split-follow-popover-{id}`,
				open = follow_menu_open,
				anchor = follow_trigger(),
				placement = { side = "bottom", align = "end", offset = 6 },
				w = ui.raw(220, "split pane follow picker width"),
				p = "$space.1",
				ui.show(function(): boolean
					return #pane_teammates:get() > 0
				end, function(): Node
					return ui.each(pane_teammates, function(_tm: any, _i: number, tm_state: State<any>): Node
						local initial = tm_state:peek()
						local safe_dev = string.gsub(initial.device_id or "", "[^A-Za-z0-9_%-]", "_")
						local function is_active(): boolean
							local fl = follow_mod()
							local cur = tm_state:get()
							return fl ~= nil and fl.is_following_target(id, cur.user_id, cur.device_id)
						end
						return Menu.Row {
							id = `split-follow-pick-{id}-{initial.user_id}-{safe_dev}`,
							icon = "eye",
							label = function(): string
								local cur = tm_state:get()
								return if cur.multi_device and cur.device_id ~= ""
									then `{cur.name} ({cur.device_id})`
									else cur.name
							end,
							checked = is_active,
							on_click = function()
								follow_menu_open:set(false)
								local fl = follow_mod()
								if not fl then
									return
								end
								local cur = tm_state:peek()
								local f = if fl.following then fl.following:peek() else nil
								local active_now = f ~= nil
									and f.chat_id == id
									and f.user_id == cur.user_id
									and (f.device_id or "") == (cur.device_id or "")
								if active_now then
									fl.stop("pane_header")
								else
									fl.follow(id, cur)
								end
							end,
						}
					end, {
						key = function(tm: any): string
							return `{tm.user_id}:{tm.device_id or ""}`
						end,
						w_full = true,
						gap = "$zeron.space.hair",
					})
				end),
			})
		end)
		local lens_buttons: { Node } = {}
		for _, entry in LENSES do
			local function active(): boolean
				return lens() == entry.id
			end
			table.insert(
				lens_buttons,
				ui.row {
					id = `split-lens-{entry.id}-{id}`,
					role = "tab",
					label = locale.t(entry.key),
					tooltip = locale.s(entry.key),
					selected = active,
					focusable = true,
					cursor = "pointer",
					h = ui.raw(22, "compact pane lens pill height"),
					px = "$zeron.space.tight",
					gap = "$space.1",
					items = "center",
					rounded = "$radius.sm",
					bg = function(): string
						return if active() then "$zeron.segmented.thumb" else "#00000000"
					end,
					color = function(): string
						return if active() then "$text.primary" else "$text.secondary"
					end,
					hover = { color = "$text.primary" },
					focus = { outline = 1, outline_offset = -1, outline_color = "$focus.ring" },
					on_click = function()
						splits.set_lens(id, entry.id)
					end,
					on_key = function(e: any): boolean
						if e.key == "Enter" or e.key == " " then
							splits.set_lens(id, entry.id)
							return true
						end
						return false
					end,
					ds.Icon { name = entry.icon, size = 12, glyph_stroke = true },
					ui.show(
						show_lens_labels,
						ui.text {
							locale.t(entry.key),
							text_size = "$font.size.xs",
							weight = "$font.weight.medium",
						}
					),
				}
			)
		end
		local header = ui.row {
			id = `split-header-{id}`,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			min_w = 0,
			h = ui.raw(PANE_HEAD_H, "split pane header height"),
			px = "$space.2",
			gap = "$zeron.space.tight",
			items = "center",
			bg = function(): string
				if lens() == "chat" then
					return "#00000000"
				end
				return if focused() then "$zeron.inset.active" else "$zeron.inset.inactive"
			end,
			ui.row {
				class = "pane-grip",
				grow = 1,
				min_w = 0,
				h_full = true,
				gap = "$zeron.space.tight",
				items = "center",
				cursor = function(): string
					return if held:get() then "grabbing" else "grab"
				end,
				on_press = function()
					if not focused() then
						splits.focus(id)
					end
				end,
				on_drag = function(): any
					held:set(true)
					splits.dragging:set(true)
					return { split_pane = id, session = id }
				end,
				drag_preview = function(): Node
					return head_preview(id, card_ref)
				end,
				drag_preview_anchor = { 0.5, 0 },
				drag_preview_offset = { 0, 18 },
				on_drag_end = function()
					held:set(false)
					splits.dragging:set(false)
				end,
				ui.presence(function(): string
					local s = info:get().status
					return if s and LIVE_STATUS[s] then s else ""
				end, function(kind: string): Node
					if kind == "" then
						return ds.Icon { name = "grip-horizontal", size = 13, color = "$text.tertiary" }
					end
					return ds.StatusDot { kind = LIVE_STATUS[kind], size = 7 }
				end, { shrink = 0, items = "center", justify = "center" }),
				ds.FadeText {
					function(): string
						local t = info:get().title
						return if t ~= "" then t else id
					end,
					min_w = 0,
					grow = 1,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = function(): string
						return if focused() then "$text.primary" else "$text.secondary"
					end,
				},
			},
			ui.row {
				shrink = 0,
				gap = "$space.1",
				items = "center",
				ui.show(function(): boolean
					return not streamer.active:get() and multiplayer.has_open_door(id)
				end, function(): Node
					return ui.row {
						id = `split-open-door-{id}`,
						h = ui.raw(20, "compact open door indicator height"),
						px = "$zeron.space.tight",
						gap = "$space.1",
						items = "center",
						rounded = "$radius.full",
						bg = "$zeron.tone.success.wash",
						tooltip = locale.s("multiplayer.open_door.tooltip"),
						ds.Dot { tone = "success", pulse = true, size = 5 },
						ui.show(
							show_collab_labels,
							ui.text {
								locale.t("multiplayer.open_door.button"),
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$zeron.tone.success.ink",
							}
						),
					}
				end),
				ui.show(function(): boolean
					if streamer.active:get() then
						return false
					end
					local typing_mod: any = boundary.load("@app/screens/chat/typing")
					return typing_mod ~= nil and #typing_mod.active_typers(id) > 0
				end, function(): Node
					local function first_typer(): any
						local typing_mod: any = boundary.load("@app/screens/chat/typing")
						local typers = if typing_mod then typing_mod.active_typers(id) else {}
						return typers[1]
					end
					return ui.row {
						id = `split-typing-{id}`,
						h = ui.raw(20, "compact live typing indicator height"),
						px = "$zeron.space.tight",
						gap = "$space.1",
						items = "center",
						rounded = "$radius.full",
						bg = "$zeron.secondary.bg",
						tooltip = ds.Tooltip.of(function(): string
							local first = first_typer()
							if not first then
								return ""
							end
							if first.draft and first.draft ~= "" then
								return `{first.name}: “{first.draft}”`
							end
							return locale.s("multiplayer.presence.typing", { name = first.name })
						end),
						ds.Dot { tone = "accent", pulse = true, size = 5 },
						ui.show(
							show_collab_labels,
							ui.text {
								function(): string
									local first = first_typer()
									return if first then locale.s("multiplayer.presence.typing", { name = first.name }) else ""
								end,
								literal = true,
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$text.secondary",
							}
						),
					}
				end),
				ui.show(function(): boolean
					return not streamer.active:get() and #pane_presence_people:get() > 0
				end, function(): Node
					return ui.row {
						id = `split-presence-{id}`,
						shrink = 0,
						items = "center",
						ui.presence(function(): string?
							local keys = {}
							for _, p in pane_presence_people:get() do
								table.insert(keys, `{p.id}:{p.name}:{p.src or ""}`)
							end
							return if #keys > 0 then table.concat(keys, "|") else nil
						end, function(): Node
							return ds.AvatarStack {
								people = pane_presence_people:peek(),
								size = 16,
								max = 3,
								label = locale.s("multiplayer.presence.stack_label"),
							}
						end),
					}
				end),
				pane_follow_control,
				ui.row {
					id = `split-lens-{id}`,
					role = "tablist",
					label = locale.t("shell.split.lens_bar"),
					p = "$zeron.space.hair",
					gap = "$zeron.space.hair",
					items = "center",
					rounded = "$radius.md",
					bg = "$zeron.secondary.bg",
					table.unpack(lens_buttons),
				},
				ui.div {
					w = ui.raw(1, "separator hairline"),
					h = ui.raw(12, "separator height between lenses and pane actions"),
					bg = "$border.subtle",
					shrink = 0,
				},
				ds.IconButton {
					id = `split-zoom-{id}`,
					label = function(): string
						return locale.s(if zoomed() then "shell.split.restore" else "shell.split.zoom")
					end,
					tooltip_side = "bottom",
					size = "sm",
					tone = "quiet",
					w = ui.raw(22, "compact pane control button"),
					h = ui.raw(22, "compact pane control button"),
					rounded = "$radius.sm",
					lit = zoomed,
					on_click = function()
						splits.toggle_zoom(id)
					end,
					ds.Icon {
						name = function(): any
							return if zoomed() then "collapse-arrows" else "expand-arrows"
						end,
						size = 12,
						glyph_stroke = true,
					},
				},
				ds.IconButton {
					id = `split-close-{id}`,
					label = locale.t("shell.split.close_pane"),
					tooltip_side = "bottom",
					size = "sm",
					tone = "quiet",
					w = ui.raw(22, "compact pane control button"),
					h = ui.raw(22, "compact pane control button"),
					rounded = "$radius.sm",
					on_click = function()
						splits.close(id)
					end,
					ds.Icon { name = "close-thin", size = 12, glyph_stroke = true },
				},
			},
		}
		local body = ui.column {
			ref = body_ref,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			min_w = 0,
			min_h = 0,
			on_press = function(e)
				if focused() then
					return
				end
				local on_composer = splits.lens_peek(id) == "chat" and (e.local_y or 0) > (body_ref.height or 0) - COMPOSER_ROOM
				splits.focus(id)
				if on_composer then
					ui.after(0, function()
						chat_shared.focus:add(1)
					end)
				end
			end,
			on_focus = function()
				if not focused() then
					splits.focus(id)
					if splits.lens_peek(id) == "chat" then
						ui.after(0, function()
							chat_shared.focus:add(1)
						end)
					end
				end
			end,
			ui.presence(function(): string
				return lens()
			end, function(which: string): Node
				if which == "files" then
					local Files: any = boundary.load("@app/screens/files")
					if Files and Files.Tab then
						return ui.column {
							id = `split-files-{id}`,
							absolute = true,
							left = 0,
							right = 0,
							top = ui.raw(PANE_HEAD_H + 1, "below split pane header"),
							bottom = 0,
							min_w = 0,
							min_h = 0,
							Files.Tab {
								project = pane_project,
								session = pane_session,
								view = `split-files-{id}`,
							},
						}
					end
					return ds.EmptyState {
						icon = "folder",
						size = "sm",
						fill = true,
						title = ui.t("files.none.title") :: any,
						body = ui.t("files.none.body") :: any,
					}
				end
				if which == "preview" then
					local Browser: any = boundary.load("@app/screens/panel/browser")
					local pkey, ptab = ensure_preview_tab(id)
					if Browser and Browser.Browser and pkey and ptab then
						return ui.column {
							id = `split-preview-{id}`,
							absolute = true,
							left = 0,
							right = 0,
							top = ui.raw(PANE_HEAD_H + 1, "below split pane header"),
							bottom = 0,
							min_w = 0,
							min_h = 0,
							Browser.Browser {
								key = pkey,
								tab = ptab,
								project = pane_project,
								session = pane_session,
								autofocus = splits.focused:peek() == id,
								open_url = function(url: string)
									local panel: any = boundary.load("@app/screens/panel")
									if panel and panel.open_url then
										panel.open_url(pane_session:peek(), url, pane_project:peek())
									end
								end,
							},
						}
					end
					return ds.EmptyState {
						icon = "global",
						size = "sm",
						fill = true,
						title = ui.t("panel.broken.browser.title") :: any,
						body = ui.t("panel.broken.browser.body") :: any,
					}
				end
				return ui.column {
					id = `split-lane-{id}`,
					absolute = true,
					left = 0,
					right = 0,
					top = 0,
					bottom = 0,
					min_w = 0,
					min_h = 0,
					on_mount = function(el: any)
						if splits.just_added(id) then
							anime.animate(el, motion.content(true, false, true))
						end
					end,
					LaneTab.Tab {
						tab = {
							id = lane_slot,
							kind = "side_chat",
							chat = id,
							title = "",
							data = { split = true, focused = focused },
						},
					},
				}
			end, { relative = true, w_full = true, grow = 1, min_w = 0, min_h = 0 }),
		}
		local card = ui.column {
			ref = card_ref,
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			min_w = function(): number
				local size = splits.opening_size(id)
				return if size then ui.raw(size.w, "the size it's opening to") else 0
			end,
			min_h = function(): number
				local size = splits.opening_size(id)
				return if size then ui.raw(size.h, "the size it's opening to") else 0
			end,
			overflow = "hidden",
			bg = function(): string
				return if focused() then "$zeron.inset.active" else "$zeron.inset.inactive"
			end,
			backdrop_blur = if finish then finish.blur else nil,
			rounded = "$zeron.inset.radius",
			border = 1,
			border_color = function(): string
				return if focused() then "$zeron.inset.focus_edge" else "$zeron.inset.edge"
			end,
			on_key = function(e: any): boolean?
				if e.key == "Escape" and not (e.shift or e.cmd or e.alt or e.ctrl) then
					if splits.unzoom() then
						return true
					end
				end
				return nil
			end,
			on_hover = function(inside: boolean)
				hovered:set(inside)
			end,
			on_file_hover = function(inside: boolean)
				if splits.lens_peek(id) ~= "chat" then
					return
				end
				if focused() then
					files_zone.on_file_hover(inside)
				else
					carrying:set(if inside then "files" else nil)
				end
			end,
			on_file_drop = function(files: { any })
				if splits.lens_peek(id) ~= "chat" then
					return
				end
				if focused() then
					files_zone.on_file_drop(files)
				else
					after_focus(function()
						files_zone.on_file_drop(files)
					end)
				end
			end,
			drop_when = function(payload: any): boolean
				return splits.lens_peek(id) == "chat" and files_zone.drop_when(payload)
			end,
			on_drag_over = function(payload: any, e: any)
				if splits.lens_peek(id) ~= "chat" then
					return
				end
				if focused() then
					files_zone.on_drag_over(payload, e)
				else
					carrying:set(if type(payload) == "table" and type(payload.session) == "string" then "session" else "files")
				end
			end,
			on_drag_leave = function(payload: any)
				if focused() then
					files_zone.on_drag_leave(payload)
				else
					carrying:set(nil)
				end
			end,
			on_drop = function(payload: any, e: any)
				if splits.lens_peek(id) ~= "chat" then
					return
				end
				if focused() then
					files_zone.on_drop(payload, e)
				else
					after_focus(function()
						files_zone.on_drop(payload, e)
					end)
				end
			end,
			body,
			header,
			ui.show(
				function(): boolean
					return lens() ~= "chat"
				end,
				ui.div {
					absolute = true,
					left = 0,
					right = 0,
					top = ui.raw(PANE_HEAD_H, "pane header bottom hairline"),
					h = ui.raw(1, "pane header bottom hairline"),
					bg = "$border.subtle",
					pointer_events = "none",
				}
			),
			ui.div {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = "none",
				bg = function(): string
					if focused() then
						return "#00000000"
					end
					return if hovered:get() then "$zeron.inset.dim_hover" else "$zeron.inset.dim"
				end,
			},
			DropOverlay {
				id = `split-drop-{id}`,
				shown = function(): boolean
					return carrying:get() == "files"
				end,
			},
			DropOverlay {
				id = `split-drop-mention-{id}`,
				shown = function(): boolean
					return carrying:get() == "session"
				end,
				label = ui.t("chat.composer.drop_to_mention") :: any,
			},
		}
		local item: { [any]: any } = {
			id = `split-pane-{id}`,
			class = "split-pane",
			provide = { session = id },
			pointer_events = "none",
			rounded = "$zeron.inset.radius",
			overflow = function(): string
				return if splits.opening_size(id) then "hidden" else "visible"
			end,
			ui.show(function(): boolean
				local z = splits.zoom_active:get()
				return grouped() and (z == nil or z == id)
			end, card),
		}
		splits.place(item, function(): any
			return box_of(id)
		end)
		return ui.column(item)
	end
	local function landing(id: string): Node
		local function held(): string
			local o = over:get()
			return if o and o.id == id then o.side else ""
		end
		local preview = ui.show(function(): boolean
			return held() ~= ""
		end, ui.div {
			id = "split-landing",
			absolute = true,
			left = function(): any
				return (HALF[held()] or HALF.left).left
			end,
			right = function(): any
				return (HALF[held()] or HALF.left).right
			end,
			top = function(): any
				return (HALF[held()] or HALF.left).top
			end,
			bottom = function(): any
				return (HALF[held()] or HALF.left).bottom
			end,
			pointer_events = "none",
			bg = "$zeron.inset.drop",
			border = 2,
			border_color = "$zeron.inset.drop_edge",
			rounded = "$zeron.inset.radius",
		})
		local item: { [any]: any } = {
			pointer_events = "none",
			preview,
			zone(id, "top"),
			zone(id, "bottom"),
			zone(id, "left"),
			zone(id, "right"),
		}
		splits.place(item, function(): any
			return box_of(id)
		end)
		return ui.column(item)
	end
	local PANE_LEAST_WIDE, PANE_LEAST_TALL = 288, 160
	local DIVIDER_REACH = seam.REACH - splits.GAP / 2
	local function divider(id: string): Node
		local function find(list: { any }): any
			for _, d in list do
				if d.id == id then
					return d
				end
			end
			return nil
		end
		local function now(): any
			return find(splits.dividers:get()) or { left = splits.WHOLE.left, right = splits.WHOLE.right, top = splits.WHOLE.top, bottom = splits.WHOLE.bottom }
		end
		local first = find(splits.dividers:peek())
		local row = first == nil or first.axis == "row"
		local lit = ui.use_state(false)
		local held = ui.use_state(false)
		local drag = seam.drag()
		local start: any = nil
		local last: any = nil
		local function apply(s: any)
			splits.resize(s.path, s.part, s.shares, s.moved, s.least, drag.nudge:peek() / s.length)
		end
		local was_nudge = 0
		ui.effect(function()
			local n = drag.nudge:get()
			if n == 0 and was_nudge == 0 then
				return
			end
			was_nudge = n
			if last then
				apply(last)
			end
		end)
		local item: { [any]: any } = {
			id = `split-divider-{id}`,
			pointer_events = "auto",
			cursor = if row then "col_resize" else "row_resize",
			on_hover = function(inside: boolean)
				lit:set(inside)
			end,
			on_press = function(e: any)
				local d = find(splits.dividers:peek())
				if not d then
					return
				end
				last = nil
				if e.clicks == 2 then
					splits.even(d.path)
					return
				end
				local area = splits.area()
				local span = if row then area.w else area.h
				start = { at = if row then e.x else e.y, shares = splits.shares_at(d.path), path = d.path, part = d.at, length = d.length.p * span + d.length.q }
				held:set(true)
			end,
			on_pointer_move = function(e: any)
				local s = start
				if s and s.length > 0 then
					local moved = ((if row then e.x else e.y) - s.at) / s.length
					local least = math.min(0.45, (if row then PANE_LEAST_WIDE else PANE_LEAST_TALL) / s.length)
					local lo, hi = splits.bounds(s.shares, s.part, least)
					drag.at((s.shares[s.part] + moved) * s.length, lo * s.length, hi * s.length)
					last = { path = s.path, part = s.part, shares = s.shares, moved = moved, least = least, length = s.length }
					apply(last)
				end
			end,
			on_release = function()
				start = nil
				held:set(false)
				drag.release()
			end,
			ui.div {
				absolute = true,
				left = if row then DIVIDER_REACH else 0,
				right = if row then DIVIDER_REACH else 0,
				top = if row then 0 else DIVIDER_REACH,
				bottom = if row then 0 else DIVIDER_REACH,
				rounded = "$radius.full",
				pointer_events = "none",
				bg = "$border.strong",
				opacity = seam.lit(function(): boolean
					return lit:get() or held:get()
				end, drag),
			},
		}
		local WHY = "a divider's place: a share of the page, plus points"
		local along = if row then DIVIDER_REACH else 0
		local across = if row then 0 else DIVIDER_REACH
		item.absolute = true
		item.snap = true
		item.left = function(): string
			return `{now().left.p * 100}%`
		end
		item.ml = function(): number
			return ui.raw(now().left.q - along, WHY)
		end
		item.right = function(): string
			return `{(1 - now().right.p) * 100}%`
		end
		item.mr = function(): number
			return ui.raw(-now().right.q - along, WHY)
		end
		item.top = function(): string
			return `{now().top.p * 100}%`
		end
		item.mt = function(): number
			return ui.raw(now().top.q - across, WHY)
		end
		item.bottom = function(): string
			return `{(1 - now().bottom.p) * 100}%`
		end
		item.mb = function(): number
			return ui.raw(-now().bottom.q - across, WHY)
		end
		return ui.div(item)
	end
	local landing_ids = ui.computed(function(): { string }
		return if splits.dragging:get() and not expanded() then members:get() else {}
	end)
	local split_area = ui.row {
		w_full = true,
		grow = 1,
		min_w = 0,
		min_h = 0,
		relative = true,
		on_mount = function(el: any)
			splits.set_area(el)
		end,
		pointer_events = function(): any
			return if grouped() then "none" else "auto"
		end,
		overflow = function(): string
			return if page_hold:get() then "hidden" else "visible"
		end,
		rounded = "$zeron.inset.radius",
		ui.div {
			id = "shell-page-room",
			absolute = true,
			left = 0,
			top = 0,
			bottom = 0,
			w = function(): any
				local held = page_hold:get()
				return if held then ui.raw(held, "the page's width held as the panel expands over it") else "100%"
			end,
			pointer_events = function(): any
				return if grouped() then "none" else "auto"
			end,
			on_mount = function(el: any)
				page_el = el
				anime.animate(el, { opacity = if expanded() then 0 else 1, duration = 0 } :: any)
			end,
			ui.div {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = "none",
				ui.each(members, function(id: string): Node
					return pane_item(id)
				end, {
					key = function(id: string): string
						return id
					end,
					w_full = true,
					h_full = true,
					relative = true,
				}),
			},
			ui.column(pane),
			ui.div {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = "none",
				ui.each(divider_ids, divider, {
					key = function(id: string): string
						return id
					end,
					w_full = true,
					h_full = true,
					relative = true,
				}),
			},
			ui.div {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = "none",
				ui.each(landing_ids, landing, {
					key = function(id: string): string
						return id
					end,
					w_full = true,
					h_full = true,
					relative = true,
				}),
			},
		},
	}

	return ui.row {
		ref = row_ref,
		grow = 1,
		min_w = 0,
		h_full = true,
		relative = true,
		pt = function(): number
			return ui.raw(top_bar(), "room for the top bar")
		end,
		pb = ui.raw(WINDOW_EDGE, "the window's edge"),
		pl = function(): number
			local shown = math.min(shell_view.sidebar_shown:get(), WINDOW_EDGE)
			return ui.raw(WINDOW_EDGE - (WINDOW_EDGE - INSET) * shown / WINDOW_EDGE, "the window's edge, or the gap beside the sidebar")
		end,
		pr = ui.raw(WINDOW_EDGE, "the window's edge"),
		pointer_events = "none",
		ui.div { id = "shell-drag", absolute = true, left = 0, right = 0, top = 0, h = TITLE_H, window_drag = true },
		ui.column {
			grow = 1,
			min_w = 0,
			h_full = true,
			min_h = 0,
			relative = true,
			rounded = function(): any
				return if grouped() then 0 else "$zeron.inset.radius"
			end,
			-- Only session content needs clearance. The card and dock are
			-- anchored to the full workspace, including its bottom padding.
			pb = function(): number
				return if in_session() and show_dock() then ui.raw(MISSION_DOCK_H, "clear the floating dock") else 0
			end,
			overflow = "hidden",
			pointer_events = "auto",
			hidden = function(): boolean
				return away()
			end,
			page_card,
			HorizonDeck.Observatory(),
			ui.show(Control.visible, function(): Node
				return Control.View()
			end),
			ui.column {
				w_full = true,
				grow = 1,
				min_w = 0,
				min_h = 0,
				hidden = function(): boolean
					return Control.visible() or HorizonDeck.is_observatory_open()
				end,
				split_area,
			},
			ui.show(show_dock, function(): Node
				return ui.div {
					absolute = true, left = 0, right = 0, bottom = 0,
					pointer_events = "none", overflow = "visible",
					Control.Dock(),
				}
			end),
			Travel.Overlay(),
			Control.Dialogs(),
		},
		if props.settings
			then ui.column {
				grow = 1,
				min_w = 0,
				h_full = true,
				overflow = "hidden",
				pointer_events = "auto",
				hidden = function(): boolean
					return not away()
				end,
				props.settings(),
			}
			else nil,
		beside,
		panel_edge,
		session_tabs.Strip {
			window_x = function(): number
				return props.width() - (row_ref.width or props.width())
			end,
			width = props.width,
			start = function(): number
				local past = ds.TitleBar.last_control_end() + 8
				local sidebar = sidebar_settled()
				if sidebar <= 0 then
					return past
				end
				return math.max(past, sidebar)
			end,
			right = function(): number
				return ds.TitleBar.actions_right() + shell_view.titlebar_actions_width:get() + ds.island.metrics().group
			end,
		},
	}
end
