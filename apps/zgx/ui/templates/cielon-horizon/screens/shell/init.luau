-- The main window, after setup: Zeron's shell.

local finish = require("@ds/decoration").glass
local ds = require("@ds")
local material = require("@ds/material")
local auth = require("@account/auth")
local activity = require("@app/screens/shell/activity")
local sessions = require("@account/sessions")
local multiplayer = require("@account/multiplayer")
local route = require("@app/screens/shell/route")
local boundary = require("@app/screens/shell/boundary")
local view = require("@app/screens/shell/view")
local Links = require("@ds/links")
local plugin_links = require("@app/screens/shell/plugin_links")
local MenuAt = require("@ds/menu_at")
local prefs = require("@app/screens/settings/prefs")
local fit = require("@app/screens/shell/fit")
local keys = require("@app/screens/shell/keys")
local streamer = require("@app/screens/shell/streamer")
local host = require("@app/screens/settings/host")
local appearance = require("@app/screens/shell/appearance")
local motion = require("@ds/motion")
motion.horizon = true
local CommandPalette = require("@ds/command_palette")
local constellation = require("@app/screens/shell/constellation")
local splits = require("@app/screens/shell/split")
local Control = require("@app/screens/shell/mission_control")
local HorizonDeck = require("@app/screens/chat/horizon_deck")

local TITLE_H = 38

for _, module in {
	"@app/screens/shell/sidebar",
	"@app/screens/shell/page",
	"@app/screens/shell/title_bar",
	"@app/screens/shell/palette",
	"@app/screens/shell/add_project",
	"@app/screens/shell/settings",
	"@app/screens/settings",
	"@app/screens/chat",
	"@app/screens/chat/horizon_deck",
	"@app/screens/panel",
	"@app/screens/files",
} do
	boundary.load(module)
end

local seen_told: string? = nil
local compare_used = ui.shared("chat.compare_used", false)
local fork_modal_used = ui.shared("chat.fork_modal_used", false)
local propose_modal_used = ui.shared("chat.propose_modal_used", false)
local inbox_modal_used = ui.shared("shell.inbox_modal_used", false)
local catch_up_modal_used = ui.shared("chat.catch_up_modal_used", false)
local control_modal_used = ui.shared("chat.control_modal_used", false)

local MODE_H, MODE_INSET = 30, 8
local function sidebar_modes(): Node
	local function segment(mode: constellation.SidebarMode, label: string): Node
		local function selected(): boolean return constellation.mode:get() == mode end
		return ui.button {
			id = "horizon-sidebar-mode-" .. mode, role = "radio", label = label, checked = selected,
			grow = 1, basis = 0, min_w = 0, h_full = true, items = "center", justify = "center",
			rounded = "$radius.sm", cursor = "pointer",
			bg = function() return if selected() then "$zeron.segmented.thumb" else "#00000000" end,
			color = function() return if selected() then "$text.primary" else "$text.secondary" end,
			hover = { color = "$text.primary" }, active = { bg = "$pressed" },
			focus = { outline = 1, outline_offset = -1, outline_color = "$focus.ring" },
			on_click = function() constellation.set_mode(mode) end,
			ui.text { label, literal = true, text_size = "$font.size.sm", weight = "$font.weight.medium" },
		}
	end
	return ui.row {
		role = "radiogroup", label = "Sidebar mode", absolute = true,
		left = MODE_INSET, right = MODE_INSET, bottom = MODE_INSET, h = MODE_H,
		rounded = "$radius.md", bg = "$zeron.secondary.bg", p = "$zeron.space.hair",
		segment("hidden", "Hidden"), segment("rail", "Rail"), segment("pinned", "Pinned"),
	}
end

return function(): Node
	route.make()
	local files = view.files
	local collapsed = ui.computed(function(): boolean
		return not constellation.pinned:get() or view.collapsed:get() or not fit.current:get().sidebar
	end)
	local settings_collapsed = ui.computed(function(): boolean
		return view.collapsed:get() or not fit.current:get().sidebar
	end)
	local drawer_collapsed = ui.computed(function(): boolean
		return constellation.pinned:get() or not constellation.drawer_open:get()
	end)
	local drawer_shown = ui.computed(function(): boolean
		return not constellation.pinned:get() and constellation.drawer_open:get()
	end)
	local drawer_open_t = ui.state("horizon_drawer_open_t", if drawer_shown:peek() then 1 else 0)
	ui.effect(function()
		local shown, level = drawer_shown:get(), motion.level()
		local to = if shown then 1 else 0
		-- A second ⌘B reverses the still-moving drawer from its current position.
		anime.utils.remove(drawer_open_t)
		local remaining = math.abs(to - drawer_open_t:peek())
		if level == 0 or remaining < 0.01 then
			drawer_open_t:set(to)
		else
			local ms = if shown then (if level == 2 then 250 else 190) else 150
			anime.animate(drawer_open_t, {
				value = to, duration = ms * math.sqrt(remaining),
				ease = if shown then motion.PANEL_EASE else "outCubic",
			})
		end
	end)
	ui.on_cleanup(function() anime.utils.remove(drawer_open_t) end)
	local bar_collapsed = ui.computed(function(): boolean
		if route.current:get().name == "settings" then
			return settings_collapsed:get()
		end
		if constellation.pinned:get() then
			return collapsed:get()
		end
		return not constellation.drawer_open:get()
	end)
	local last_nav_sig = ""
	ui.effect(function()
		local cur = route.current:get()
		local sig = `{cur.name}:{cur.session or ""}:{cur.page or ""}`
		if last_nav_sig ~= "" and sig ~= last_nav_sig then
			if not constellation.pinned:peek() and constellation.drawer_open:peek() then
				constellation.close_drawer()
			end
		end
		last_nav_sig = sig
	end)
	local function sidebar_limit(): number
		return fit.sidebar_room:get()
	end
	local sidebar_seen_vw = fit.viewport:peek()
	local function sidebar_direct(): boolean
		local vw = fit.viewport:get()
		local moved = vw ~= sidebar_seen_vw
		sidebar_seen_vw = vw
		return moved
	end

	local runs: { [string]: () -> ...unknown } = {}
	runs["shell.find"] = function()
		local panel: any = boundary.load("@app/screens/panel")
		if panel and panel.find_in_browser and (panel.find_in_browser :: any)() == true then
			return true
		end
		if panel and panel.find_in_lane and (panel.find_in_lane :: any)() == true then
			return true
		end
		local search: any = boundary.load("@app/screens/settings/search")
		if search ~= nil and search.focus ~= nil and (search.focus :: any)() == true then
			return true
		end
		local find: any = boundary.load("@app/screens/chat/find")
		return find ~= nil and find.open ~= nil and (find.open :: any)() == true
	end
	runs["shell.new_chat"] = function()
		local shared: any = boundary.load("@app/screens/chat/shared")
		if shared and shared.has_new_draft and shared.has_new_draft() then
			route.resume_draft()
			if shared.focus then
				shared.focus:add(1)
			end
			return
		end
		local nav_store: any = boundary.load("@account/navigator")
		if nav_store and nav_store.new_kind then
			nav_store.new_kind:set("standard")
		end
		route.new_chat()
		if shared and shared.focus then
			shared.focus:add(1)
		end
	end
	runs["shell.focus_composer"] = function()
		if Control.visible() and not view.palette:peek() and not view.add_project:peek() then
			Control.new_chat(false)
			return
		end
		if CommandPalette.type_path() or view.palette:peek() or view.add_project:peek() then
			return
		end
		if HorizonDeck.focus_composer() then return end
		local panel: any = boundary.load("@app/screens/panel")
		if panel and panel.address_in_browser and (panel.address_in_browser :: any)() == true then
			return
		end
		if panel and panel.focus_in_lane and (panel.focus_in_lane :: any)() == true then
			return
		end
		local name = route.current:peek().name
		if name == "session" or name == "home" then
			if name == "session" then
				local splits: any = boundary.load("@app/screens/shell/split")
				local focused = if splits then splits.focused:peek() else nil
				if splits and focused and #splits.members:peek() >= 2 and splits.lens_peek(focused) ~= "chat" then
					splits.set_lens(focused, "chat")
					ui.after(0, function()
						local shared: any = boundary.load("@app/screens/chat/shared")
						if shared and shared.focus then
							shared.focus:add(1)
						end
					end)
					return
				end
			end
			local shared: any = boundary.load("@app/screens/chat/shared")
			if shared and shared.focus then
				shared.focus:add(1)
			end
		end
	end
	runs["shell.palette"] = function()
		view.palette:set(not view.palette:peek())
	end
	runs["shell.settings"] = function()
		route.settings()
	end
	runs["shell.shortcuts"] = function()
		route.settings("shortcuts")
	end
	runs["shell.check_updates"] = function()
		route.settings("about")
		local about: any = boundary.load("@app/screens/settings/about")
		if about and about.check then
			about.check()
		end
	end
	runs["shell.toggle_sidebar"] = function()
		if route.current:peek().name == "settings" then
			view.collapsed:set(not view.collapsed:peek())
		else
			constellation.toggle_drawer()
		end
	end
	runs["shell.toggle_files"] = function()
		local name = route.chat:peek().name
		if name == "session" or name == "plugin" or name == "home" then
			fit.toggle_panel()
		end
	end
	runs["shell.close"] = function()
		local panel: any = boundary.load("@app/screens/panel")
		if panel and panel.close_active_tab and (panel.close_active_tab :: any)() then
			return
		end
		if route.current:peek().name == "session" then
			local splits: any = boundary.load("@app/screens/shell/split")
			local focused = if splits then splits.focused:peek() else nil
			if splits and focused and splits.shown:peek() ~= nil then
				splits.close(focused)
				return
			end
			local tabs: any = boundary.load("@app/screens/shell/session_tabs")
			if tabs and tabs.close_showing() then
				return
			end
		end
		ui.invoke("close")
	end
	local function step(by: number)
		local panel: any = boundary.load("@app/screens/panel")
		if panel and panel.step_tab and (panel.step_tab :: any)(by) then
			return
		end
		local sidebar: any = boundary.load("@app/screens/shell/sidebar")
		local ids: { string } = if sidebar then sidebar.order:peek() else {}
		if #ids == 0 then
			return
		end
		local at = table.find(ids, route.current:peek().session or "")
		local i = if at then (at - 1 + by) % #ids + 1 elseif by > 0 then 1 else #ids
		route.open_session(ids[i])
	end
	runs["shell.next_session"] = function()
		step(1)
	end
	runs["shell.previous_session"] = function()
		step(-1)
	end
	Links.panel = function(url: string): boolean
		local panel: any = boundary.load("@app/screens/panel")
		local session = route.session:peek()
		local page = if session then nil else route.page:peek()
		if not panel or not panel.open_url or not (session or page) then
			return false
		end
		return (panel.open_url :: any)(session, url, route.project:peek(), page) == true
	end
	Links.in_app = function(): boolean
		return prefs.open_links:peek() == "zeron"
	end
	Links.panel_ready = function(): boolean
		return route.session:peek() ~= nil or route.page:peek() ~= nil
	end
	Links.opener = function(url: string): boolean
		if plugin_links.take(route.session:peek(), url) then
			return true
		end
		if prefs.open_links:peek() ~= "zeron" then
			return false
		end
		return (Links.panel :: (string) -> boolean)(url)
	end
	local function panel_call(name: string): () -> ()
		return function()
			local panel: any = boundary.load("@app/screens/panel")
			local call = panel and panel[name]
			if call then
				call()
			end
		end
	end
	runs["shell.toggle_files_tab"] = panel_call("toggle_files")
	runs["shell.toggle_terminal"] = panel_call("toggle_terminal")
	runs["shell.split_zoom"] = function()
		local splits: any = boundary.load("@app/screens/shell/split")
		if splits and splits.toggle_zoom then
			splits.toggle_zoom()
		end
	end
	runs["shell.split_studio"] = function()
		local splits: any = boundary.load("@app/screens/shell/split")
		if splits and splits.arrange then
			splits.arrange("studio")
		end
	end
	runs["shell.split_grid"] = function()
		local splits: any = boundary.load("@app/screens/shell/split")
		if splits and splits.arrange then
			splits.arrange("grid")
		end
	end
	runs["shell.split_columns"] = function()
		local splits: any = boundary.load("@app/screens/shell/split")
		if splits and splits.arrange then
			splits.arrange("columns")
		end
	end
	local function set_focused_lens(lens: string)
		local splits: any = boundary.load("@app/screens/shell/split")
		local focused = if splits then splits.focused:peek() else nil
		if splits and focused and #splits.members:peek() >= 2 and splits.set_lens then
			splits.set_lens(focused, lens)
		end
	end
	runs["shell.split_lens_chat"] = function()
		set_focused_lens("chat")
	end
	runs["shell.split_lens_files"] = function()
		set_focused_lens("files")
	end
	runs["shell.split_lens_preview"] = function()
		set_focused_lens("preview")
	end
	runs["shell.model_picker"] = function()
		local panel: any = boundary.load("@app/screens/panel")
		if panel and panel.model_in_lane and (panel.model_in_lane :: any)() == true then
			return
		end
		local chat: any = boundary.load("@app/screens/chat")
		if chat and chat.open_model_picker then
			(chat.open_model_picker :: any)()
		end
	end
	runs["shell.archive"] = function()
		local id = route.current:peek().session
		if not id then
			return
		end
		local share = multiplayer.peek_share_for(id)
		if share ~= nil and share.role ~= "owner" then
			return
		end
		for _, c in sessions.now:peek().chats do
			if c.id == id and c.status ~= "working" and c.status ~= "waiting" then
				local sidebar: any = boundary.load("@app/screens/shell/sidebar")
				if sidebar then
					sidebar.archive(id)
				end
			end
		end
	end
	for i = 1, 9 do
		runs[`shell.session_{i}`] = function()
			local sidebar: any = boundary.load("@app/screens/shell/sidebar")
			local id = sidebar and sidebar.order:peek()[i]
			if id then
				route.open_session(id)
			end
		end
	end
	runs["shell.new_project"] = function()
		if route.current:peek().name == "settings" then
			return
		end
		local add: any = boundary.load("@app/screens/shell/add_project")
		if add then
			if add.shown:peek() then
				add.shown:set(false)
			else
				add.open()
			end
		end
	end
	runs["shell.streamer_mode"] = function()
		streamer.toggle()
	end
	runs["shell.reload"] = function()
		host.invoke("app.relaunch")
	end
	runs["shell.reload_interface"] = function()
		host.invoke("app.reload_interface")
	end
	runs["shell.pin"] = function()
		local s = route.current:peek().session
		local sidebar = boundary.load("@app/screens/shell/sidebar")
		if s and sidebar then
			sidebar.pin(s)
		end
	end
	for _, k in keys.LIST do
		local run = runs[k.id]
		if run then
			local jump = string.match(k.id, "^shell%.session_%d$") ~= nil
			ui.command {
				id = k.id,
				title = keys.title(k),
				menu = k.menu,
				key = keys.key(k.id),
				reserved = k.reserved,
				run = function()
					local sidebar: any = boundary.load("@app/screens/shell/sidebar")
					if sidebar and sidebar.key_pressed then
						sidebar.key_pressed(jump)
					end
					run()
				end,
			}
			if k.rule then
				ui.command { separator = true, menu = k.menu }
			end
		end
	end
	Control.register()
	local mission_key = keys.get("horizon.toggle_mission")
	ui.command {
		id = "horizon.toggle_mission",
		title = if mission_key then keys.title(mission_key) else "Toggle Mission Board",
		menu = if mission_key then mission_key.menu else "View",
		key = keys.key("horizon.toggle_mission"),
		run = function()
			local panel: any = boundary.load("@app/screens/panel")
			if panel and panel.toggle_mission then
				panel.toggle_mission()
			end
		end,
	}
	local deck_key = keys.get("horizon.toggle_deck")
	ui.command {
		id = "horizon.toggle_deck",
		title = if deck_key then keys.title(deck_key) else "Toggle Fleet Observatory",
		menu = if deck_key then deck_key.menu else "View",
		key = keys.key("horizon.toggle_deck"),
		run = function()
			local deck: any = boundary.load("@app/screens/chat/horizon_deck")
			if deck and deck.active_nav_id and deck.active_nav_id:peek() ~= nil and deck.toggle_observatory then
				deck.toggle_observatory()
			end
		end,
	}

	local finished = ui.computed(function(): string?
		local s = route.session:get()
		if not s then
			return nil
		end
		for _, c in sessions.now:get().chats do
			if c.id == s.id and (c.status == "done" or c.status == "failed") then
				return c.id
			end
		end
		return nil
	end)
	ui.effect(function()
		local id = finished:get()
		if id == seen_told then
			return
		end
		seen_told = id
		if id then
			sessions.seen(id)
		end
	end)
	local was_signed_in = auth.signed_in:peek()
	ui.effect(function()
		local state = auth.state:get()
		if state == "signed_in" then
			was_signed_in = true
		elseif state == "signed_out" and was_signed_in then
			was_signed_in = false
			ui.invoke("app.onboard")
		end
	end)

	local root = ui.ref()
	local function window_w(): number
		return root.width or 1240
	end
	local function in_settings(): boolean
		return route.current:get().name == "settings"
	end
	local was_settings = in_settings()
	ui.effect(function()
		local now = in_settings()
		if was_settings and not now then
			ui.after(0, function()
				local el = root:peek()
				if el then
					el:blur()
				end
			end)
		end
		was_settings = now
	end)
	local function settings_view(): Node
		return
		ui.show(
				in_settings,
				ui.column {
					id = "shell-settings",
					w_full = true,
					h_full = true,
					focusable = true,
					focus = { outline = 0 },
					on_mount = function(el)
						el:focus()
					end,
					on_key = function(e): boolean
						if e.key == "Escape" then
							route.leave_settings()
							return true
						end
						return false
					end,
					boundary.screen(boundary.named("shell.boundary.screen.settings"), "@app/screens/shell/settings", function(settings): Node
						return settings.View({ inset = true, collapsed = settings_collapsed :: any })
					end),
				}
			)
	end
	local frosted = ui.computed(function(): number
		return if material.see_through() then 1 else 0
	end)
	return ui.column {
		ref = root,
		on_resize = function(size)
			fit.set_viewport(size.w)
		end,
		id = "shell",
		on_aux_click = route.aux_click,
		theme = function()
			local base = ds.look.window_theme()
			return if finish then finish.theme(base) else base
		end,
		provide = {
			appearance = ui.computed(function(): string
				local kind = ui.theme.kind()
				return if kind == "light" or kind == "high-contrast-light" then "light" else "dark"
			end),
			route = ui.computed(function(): { [string]: string }
				local c = route.current:get()
				return { name = c.name, session = c.session, page = c.page } :: any
			end),
		},
		w_full = true,
		h_full = true,
		relative = true,
		on_key = function(e): boolean
			local sidebar: any = boundary.load("@app/screens/shell/sidebar")
			if sidebar and sidebar.key_pressed then
				sidebar.key_pressed(string.match(e.key, "^[1-9]$") ~= nil and not (e.shift or e.alt or (e.ctrl and e.meta)))
			end
			if e.key == "Escape" and not (e.shift or e.cmd or e.alt or e.ctrl) then
				if not constellation.pinned:peek() and constellation.drawer_open:peek() then
					constellation.close_drawer()
					return true
				end
				if Control.key(e) then return true end
				local follow: any = boundary.load("@app/screens/chat/follow")
				if follow and follow.on_escape and (follow.on_escape :: any)() == true then
					return true
				end
				local splits: any = boundary.load("@app/screens/shell/split")
				if splits and splits.unzoom and (splits.unzoom :: any)() == true then
					return true
				end
				local store: any = boundary.load("@app/screens/chat/store")
				return store ~= nil and store.escape ~= nil and (store.escape :: any)() == true
			end
			if Control.key(e) then return true end
			if e.key == "i" and not (e.editing or e.shift or e.cmd or e.alt or e.ctrl or e.meta or e["repeat"]) then
				local name = route.current:peek().name
				if name == "session" or name == "home" then
					local shared: any = boundary.load("@app/screens/chat/shared")
					if shared and shared.focus then
						shared.focus:add(1)
						return true
					end
				end
			end
			local panel: any = boundary.load("@app/screens/panel")
			if panel and panel.home_key and (panel.home_key :: any)(e) == true then
				return true
			end
			return false
		end,
		on_focus = function()
			local panel: any = boundary.load("@app/screens/panel")
			if panel and panel.focus_moved then
				(panel.focus_moved :: any)()
			end
		end,
		bg = if finish then finish.window_background else ui.tween(frosted, { from = "$zeron.window", to = "$background", duration = 320, ease = "outQuad" }),
		if finish then finish.sky() else nil,
		ui.column {
			id = "shell-chats",
			w_full = true,
			h_full = true,
			relative = true,
			ui.row {
				grow = 1,
				min_h = 0,
				w_full = true,
				constellation.Rail {
					top = ds.TitleBar.bar_height,
					hidden = function(): boolean
						return in_settings() or constellation.mode:get() ~= "rail" or Control.visible()
					end,
				},
				ui.show(function(): boolean
					return constellation.pinned:get()
				end, ui.div {
					h_full = true,
					shrink = 0,
					relative = true,
					hidden = in_settings,
					boundary.screen(boundary.named("shell.boundary.screen.sidebar"), "@app/screens/shell/sidebar", function(Sidebar): Node
						return Sidebar { collapsed = collapsed :: any, limit = sidebar_limit, direct = sidebar_direct, top = ds.TitleBar.bar_height }
					end),
					ui.div {
						absolute = true,
						right = ui.raw(34, "beside sidebar view menu on the titlebar line"),
						top = function(): number
							return ui.raw(ds.TitleBar.middle() - 12, "aligned with titlebar buttons")
						end,
						ds.IconButton {
							id = "horizon-unpin-sidebar",
							icon = "pin",
							label = "Unpin sidebar",
							tooltip = "Unpin and hide sidebar",
							tooltip_side = "bottom",
							size = "md",
							tone = "bar",
							lit = true,
							on_click = function()
								constellation.toggle_pin()
							end,
						},
					},
				}),
				boundary.screen(boundary.named("shell.boundary.screen.page"), "@app/screens/shell/page", function(Page): Node
					return Page { files = files, width = window_w, away = in_settings, settings = settings_view }
				end, { pass = true }),
			},
			-- Floating Sidebar Drawer (solid opaque surface with smooth glide & scrim fade)
			ui.show(function(): boolean
				return not in_settings() and not constellation.pinned:get()
			end, ui.div {
				id = "horizon-sidebar-drawer-host",
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = function(): string
					return if constellation.drawer_open:get() and not splits.dragging:get() then "auto" else "none"
				end,
				-- Quiet click-outside scrim (releases pointer during drag-to-split)
				ui.div {
					absolute = true,
					left = 0,
					right = 0,
					top = 0,
					bottom = 0,
					hidden = function(): boolean
						return drawer_open_t:get() <= 0.01 or splits.dragging:get()
					end,
					pointer_events = function(): string
						return if constellation.drawer_open:get() and not splits.dragging:get() then "auto" else "none"
					end,
					bg = "$backdrop",
					opacity = function(): number
						return drawer_open_t:get() * 0.42
					end,
					on_click = function()
						constellation.close_drawer()
					end,
				},
				ui.div {
					id = "horizon-sidebar-drawer",
					absolute = true,
					left = 0,
					top = 0,
					bottom = 0,
					pb = ui.raw(MODE_H + MODE_INSET * 2, "space below the sidebar for its display modes"),
					x = function(): number
						local travel = if motion.level() == 2 then 48 else 24
						return ui.raw((drawer_open_t:get() - 1) * travel, "glide with the sidebar reveal")
					end,
					opacity = drawer_open_t,
					bg = function(): string
						return if drawer_open_t:get() > 0.01 then "$zeron.window" else "#00000000"
					end,
					rounded_tr = "$zeron.inset.radius",
					rounded_br = "$zeron.inset.radius",
					border = function(): number
						return if drawer_open_t:get() > 0.01 then 1 else 0
					end,
					border_color = "$border",
					overflow = "hidden",
					pointer_events = function(): string
						return if constellation.drawer_open:get() then "auto" else "none"
					end,
					shadow = function(): string
						return if drawer_open_t:get() > 0.05 then "$shadow.lg" else "0 0 0 0 #00000000"
					end,
					boundary.screen(boundary.named("shell.boundary.screen.sidebar"), "@app/screens/shell/sidebar", function(Sidebar): Node
						return Sidebar { collapsed = drawer_collapsed :: any, limit = sidebar_limit, direct = sidebar_direct, top = ds.TitleBar.bar_height }
					end),
					ui.show(constellation.drawer_open, sidebar_modes),
					ui.show(function(): boolean
						return constellation.drawer_open:get()
					end, ui.div {
						absolute = true,
						right = ui.raw(34, "beside sidebar view menu on the titlebar line"),
						top = function(): number
							return ui.raw(ds.TitleBar.middle() - 12, "aligned with titlebar buttons")
						end,
						ds.IconButton {
							id = "horizon-pin-sidebar",
							icon = "pin",
							label = "Pin sidebar",
							tooltip = "Pin full sidebar",
							tooltip_side = "bottom",
							size = "md",
							tone = "bar",
							on_click = function()
								constellation.toggle_pin()
							end,
						},
					}),
				},
			}),
			boundary.screen(boundary.named("shell.boundary.screen.title_bar"), "@app/screens/shell/title_bar", function(TitleBar): Node
				return TitleBar {
					collapsed = bar_collapsed :: any,
					files = files,
					art = function(): boolean
						return finish ~= nil and finish.enabled()
					end,
					panel_on_home = true,
				}
			end, { pass = true }),
		},
		ui.div {
			absolute = true,
			left = 0,
			top = 0,
			w = 0,
			h = 0,
			overflow = "visible",
			pointer_events = "none",
			hidden = in_settings,
			ui.presence(function(): string
				local sidebar: any = boundary.load("@app/screens/shell/sidebar")
				local c = sidebar and sidebar.card:get()
				return if c then c.id else ""
			end, function(id: string): Node
				local sidebar: any = boundary.load("@app/screens/shell/sidebar")
				local at = sidebar and sidebar.card:peek()
				if id == "" or not at then
					return ui.div {}
				end
				local function chat(): any
					local now = sessions.now:get()
					for _, list in { now.chats, now.archived or {} } do
						for _, c in list do
							if c.id == id then
								return c
							end
						end
					end
					return nil
				end
				local function device(): (string?, boolean)
					local c = chat()
					for _, d in sessions.devices:get() do
						if c and d.id == c.device then
							local is_here = d.here or d.id == sessions.here:get()
							return ds.redact.device(d.name, is_here, d.cloud), is_here
						end
					end
					return nil, false
				end
				local function waiting_label(): string?
					local c = chat()
					if not c or c.status ~= "waiting" then
						return nil
					end
					local names: { [string]: string } = {}
					local here_id = sessions.here:get()
					for _, d in sessions.devices:get() do
						names[d.id] = ds.redact.device(d.name, d.here or d.id == here_id, d.cloud) or d.name
					end
					return activity.waiting_on(c, names)
				end
				local card = ui.ref()
				return ui.div {
					pointer_events = "none",
					w = function(): number
						return root.width or 0
					end,
					h = function(): number
						return root.height or 0
					end,
					ui.div {
						ref = card,
						absolute = true,
						left = at.x + at.w + 10,
						top = function(): number
							local h = card.height or 0
							return math.max(8, math.min(at.y, (root.height or 0) - h - 8))
						end,
						ds.SessionCard {
							session = id,
							title = function(): string
								local c = chat()
								return if c then c.title else ""
							end,
							time = function(): number?
								local c = chat()
								return if c then c.updated else nil
							end,
							device = function(): string?
								return (device())
							end,
							here = function(): boolean
								local _, here = device()
								return here
							end,
							waiting = waiting_label,
							fleet = function(): string?
								local c = chat()
								if not c or c.kind ~= "navigator" then
									return nil
								end
								local nav_store: any = boundary.load("@account/navigator")
								if not (nav_store and nav_store.preset_name) then
									return nil
								end
								local preset_id = if type(c.navigator) == "table" and type(c.navigator.crewPresetId) == "string" and c.navigator.crewPresetId ~= ""
									then c.navigator.crewPresetId
									else nil
								if not preset_id and nav_store.settings then
									local s = nav_store.settings:get()
									if type(s) == "table" and type(s.defaultCrewPresetId) == "string" and s.defaultCrewPresetId ~= "" then
										preset_id = s.defaultCrewPresetId
									end
								end
								return if preset_id then nav_store.preset_name(preset_id) else nil
							end,
							project = function(): string?
								local c = chat()
								if not c or not c.project then
									return nil
								end
								for _, p in sessions.projects:get() do
									if p.id == c.project then
										return p.name
									end
								end
								return nil
							end,
							branch = function(): string?
								local c = chat()
								return if c then c.branch else nil
							end,
						},
					},
				}
			end, {
				w_full = true,
				h_full = true,
				enter = motion.transition({ opacity = { 0, 1 }, duration = 140 }),
				exit = motion.transition({ opacity = 0, duration = 100 }),
			}),
		},
		-- Only read the window while the palette is open. Closing it releases
		-- the full-size backdrop immediately, including on a busy transcript.
		ui.show(function(): boolean
			return view.palette:get() and motion.level() > 0 and material.menus_see_through()
		end, function(): Node
			return ui.div {
				id = "horizon-palette-backdrop", absolute = true, left = 0, right = 0, top = 0, bottom = 0,
				pointer_events = "none", aria_hidden = true,
				backdrop_blur = if motion.level_now() == 2 then 7 else 4,
				enter = { opacity = { 0, 1 }, duration = 120, ease = "outQuad" },
			}
		end),
		ds.toast.Host {},
		MenuAt.Host {},
		boundary.screen(boundary.named("shell.boundary.screen.update_watch"), "@app/screens/engine/update", function(update): Node
			return update.Watch()
		end, { pass = true }),
		ui.div {
			absolute = true,
			left = 0,
			top = 0,
			boundary.screen(boundary.named("shell.boundary.screen.search"), "@app/screens/shell/palette", function(Palette): Node
				return Palette()
			end),
			boundary.screen(boundary.named("shell.boundary.screen.new_project"), "@app/screens/shell/add_project", function(AddProject): Node
				return AddProject()
			end),
			streamer.ConfirmDialog(),
			ui.show(auth.signed_in, function(): Node?
				local switcher: any = boundary.load("@app/screens/shell/org_switcher")
				return if switcher and switcher.Dialogs then switcher.Dialogs() else nil
			end),
			ui.presence(function(): string?
				return if compare_used:get() then "comparison" else nil
			end, function(): Node
				return boundary.screen("Blind Comparison", "@app/screens/chat/comparison", function(modal): Node
					return modal.Modal()
				end)
			end),
			ui.presence(function(): string?
				return if fork_modal_used:get() then "fork" else nil
			end, function(): Node
				return boundary.screen(boundary.named("multiplayer.fork.modal_title"), "@app/screens/chat/fork_modal", function(ForkModal): Node
					return ForkModal.Modal()
				end)
			end),
			ui.presence(function(): string?
				return if propose_modal_used:get() then "propose" else nil
			end, function(): Node
				return boundary.screen(boundary.named("multiplayer.propose.modal_title"), "@app/screens/chat/proposals", function(ProposalsModal): Node
					return ProposalsModal.Modal()
				end)
			end),
			ui.presence(function(): string?
				return if inbox_modal_used:get() then "inbox" else nil
			end, function(): Node
				return boundary.screen(boundary.named("multiplayer.inbox.title"), "@app/screens/shell/inbox", function(InboxModal): Node
					return InboxModal.Modal()
				end)
			end),
			ui.presence(function(): string?
				return if catch_up_modal_used:get() then "catch_up" else nil
			end, function(): Node
				return boundary.screen(boundary.named("multiplayer.catch_up.title"), "@app/screens/chat/catch_up", function(CatchUpModal): Node
					return CatchUpModal.Modal()
				end)
			end),
			ui.presence(function(): string?
				return if control_modal_used:get() then "control" else nil
			end, function(): Node
				return boundary.screen(boundary.named("multiplayer.control.modal_title"), "@app/screens/chat/control_grants", function(ControlModal): Node
					return ControlModal.Modal()
				end)
			end),
		},
	}
end
