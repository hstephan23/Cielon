-- Mission Control belongs to the Horizon layout. It only reads the session
-- feed. Approvals and new prompts always use the owning chat's native controls.
local ds = require("@ds")
local control = require("@ds/control")
local ContextMenu = require("@ds/context_menu")
local Menu = require("@ds/menu")
local motion = require("@ds/motion")
local route = require("@app/screens/shell/route")
local view = require("@app/screens/shell/view")
local boundary = require("@app/screens/shell/boundary")
local keys = require("@app/screens/shell/keys")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local NavIdentity = require("@app/screens/chat/navigator_identity")
local Data = require("@app/screens/shell/mission_data")
local Cards = require("@app/screens/shell/mission_cards")
local Travel = require("@app/screens/shell/mission_travel")
local Deck = require("@app/screens/chat/horizon_deck")
local constellation = require("@app/screens/shell/constellation")

local M = {}
local project = ui.state("mission_project", "")
local agents = ui.state("mission_agents", false)
local conversations = ui.state("mission_conversations", false)
local gallery = ui.state("mission_gallery", false)
local editing = ui.state("mission_edit_navigator", false)
local edit_id = ""
local design = ui.state("mission_design", false)
local choosing = ui.state("mission_choosing", false)
local show_all = ui.state("mission_all_decisions", false)
M.notifications_open = ui.state("horizon_notifications_open", false)
M.show_dock = ui.persist("mission_dock_in_chats", true)
M.wave = ui.persist("mission_dock_wave", true)
M.glow = ui.persist("mission_sky", 80)
M.shortcuts = ui.persist("mission_dock_shortcuts", { navigators = true, chats = true, settings = true })

-- Design Mode previews edits until Apply. Settings edits the same preferences directly.
local draft_wave = ui.state("mission_preview_wave", M.wave:peek())
local draft_motion = ui.state("mission_preview_motion", motion.style:peek())
local draft_glow = ui.state("mission_preview_sky", M.glow:peek())
local draft_shortcuts = ui.state("mission_preview_items", M.shortcuts:peek())
local draft_dock = ui.state("mission_preview_dock", M.show_dock:peek())

local function shortcut_enabled(items: { [string]: boolean }, id: string): boolean
	-- Older dock preferences predate Navigators. Only an explicit opt-out hides it.
	return if id == "navigators" then items[id] ~= false else items[id] == true
end

function M.shortcut_enabled(key: string): boolean
	return shortcut_enabled(M.shortcuts:get(), key)
end

function M.set_shortcut(key: string, on: boolean)
	M.shortcuts:set_key(key, on)
end

M.motion_options = {
	{ value = "minimal", label = ui.t("settings.appearance.horizon.motion_style.minimal") },
	{ value = "balanced", label = ui.t("settings.appearance.horizon.motion_style.balanced") },
	{ value = "expressive", label = ui.t("settings.appearance.horizon.motion_style.expressive") },
}

function M.motion_description(style: string): string
	if motion.accessibility_reduced() then
		return ui.t("settings.appearance.horizon.motion_style.reduced"):get()
	end
	if style == "minimal" then return ui.t("settings.appearance.horizon.motion_style.minimal_description"):get() end
	if style == "expressive" then return ui.t("settings.appearance.horizon.motion_style.expressive_description"):get() end
	return ui.t("settings.appearance.horizon.motion_style.balanced_description"):get()
end

local function snapshot(): any
	local id = project:get()
	if id == "" then return Data.all:get() end
	local data = Data.snapshot(id)
	for _, p in data.projects do
		if p.id == id then data.filter = p.name return data end
	end
	-- A project may have been removed or hidden while the view was away.
	return Data.all:get()
end
local live = ui.computed(snapshot)

function M.visible(): boolean
	return route.chat:get().name == "home" and route.home_view:get() == "overview"
end

function M.home()
	Travel.depart(Deck.active_nav_id:peek())
	constellation.close_drawer()
	route.overview()
end

function M.toggle_notifications()
	M.notifications_open:set(not M.notifications_open:peek())
end

function M.new_chat(nav: boolean)
	if require("@app/screens/chat/shared").has_new_draft() then
		route.resume_draft()
		require("@ds/toast").show { title = "Resumed your unsent draft." }
		return
	end
	local id = project:peek()
	navigator.new_kind:set(if nav then "navigator" else "standard")
	route.new_chat(if id == "" or not live:get().filter then nil elseif id == "::no_project" then "none" else id)
end

local function open_nav(id: string)
	Travel.depart(id)
	gallery:set(false)
	Deck.open_observatory(id, true)
end

function M.open_latest_navigator()
	local cards = Data.all:peek().cards
	local active = Deck.active_nav_id:peek()
	if active then
		for _, card in cards do
			if card.id == active then
				if not Deck.is_observatory_open() then Deck.open_observatory(active) end
				return
			end
		end
	end
	local latest = cards[1]
	if latest then open_nav(latest.id) else M.new_chat(true) end
end

function M.open_chat(item: any)
	if item.owner then
		Deck.open_chat(item.id, item.owner)
	else
		route.open_session(item.id)
	end
end

-- The target may be outside the current project filter, or open in a
-- worker split. Looking it up must never switch the active conversation.
local function navigator_for_edit(id: string): (any?, any?)
	if not require("@app/screens/shell/streamer").chat_visible_peek(id) then return nil, nil end
	local session = require("@app/screens/chat/store").session:peek()
	local active = if session and session.id == id and session.kind == "navigator" then session else nil
	for _, chat in sessions.now:peek().chats do
		if chat.id == id and chat.kind == "navigator" then
			local config = (active and active.navigator) or chat.navigator
			-- Older rows may carry the avatar only on the chat. Keep that
			-- portrait when the first edit writes a full Navigator config.
			if chat.navigator_avatar and (not config or not config.avatar or config.avatar == "") then
				config = if config then table.clone(config) else {}
				config.avatar = chat.navigator_avatar
			end
			return chat, config
		end
	end
	return active, active and active.navigator
end

function M.edit_navigator(chat_id: string)
	if not navigator_for_edit(chat_id) then return end
	edit_id = chat_id
	gallery:set(false)
	editing:set(true)
end

local function identity_dialog(): Node
	local name = ui.use_state("")
	local hue = ui.use_state(nil :: number?)
	local original = ui.use_state(true)
	local saving = ui.use_state(false)
	local function save()
		-- Re-read the config at commit time to keep changes to crew, access
		-- or the portrait made while the dialog was open.
		local chat, cur_nav = navigator_for_edit(edit_id)
		if not chat then editing:set(false) return end
		local clean = navigator.normalize_name(name:peek())
		local accent_hue = if original:peek() then nil else hue:peek()
		saving:set(true)
		navigator.update_navigator_identity(edit_id, cur_nav, {
			name = clean, clear_name = clean == nil,
			accent_hue = accent_hue, clear_accent_hue = accent_hue == nil,
		}):after(function()
			saving:set(false)
			editing:set(false)
		end, function(err: any)
			saving:set(false)
			require("@ds/toast").show {
				title = "Couldn’t save Navigator changes", tone = "danger",
				body = if type(err) == "table" then err.message else tostring(err),
			}
		end)
	end
	local function busy(): boolean return saving:get() end
	return ds.Dialog {
		open = editing, title = "Customize Navigator", size = "md", close_button = true, hold = busy,
		build = function(): Node
			local id = edit_id
			local chat, config = navigator_for_edit(id)
			if not chat then return ui.div {} end
			local avatar = navigator.avatar_for((config and config.avatar) or chat.navigator_avatar, id).id
			local accent_hue = navigator.chat_accent_hue(chat, config)
			name:set((config and config.name) or chat.navigator_name or "")
			hue:set(accent_hue)
			original:set(accent_hue == nil)
			return ui.column {
				id = "mission-edit-navigator-dialog", w_full = true,
				NavIdentity.Editor {
					avatar_id = function() return avatar end, seed = id, exclude_chat_id = id,
					project_id = function() return chat.project end,
					name = name, hue = hue, is_original = original,
					show_name = true, show_save = false,
				},
			}
		end,
		confirm = { id = "mission-edit-navigator-save", label = "Save", keep_open = true, busy = busy, on_click = save },
	}
end

-- Link the original conversation through the normal composer attachment path.
-- Sending stays explicit, and a pending unsent draft is never overwritten.
local function promote()
	local shared = require("@app/screens/chat/shared")
	local toast = require("@ds/toast")
	local streamer = require("@app/screens/shell/streamer")
	local sharing = require("@app/screens/shell/sidebar_sharing")
	local current = route.current:peek()
	if current.name ~= "session" or not current.session or Deck.active_nav_id:peek() then
		toast.show { title = "Open a regular chat to start a Navigator from it." }
		return
	end
	if not sharing.in_projects(current.session) or not streamer.chat_visible_peek(current.session) then
		toast.show { title = "Choose one of your own visible chats." }
		return
	end
	if shared.has_new_draft() then
		toast.show { title = "Finish your existing new chat draft before promoting this chat." }
		return
	end
	local source = current.session
	navigator.new_kind:set("navigator")
	shared.mention_chat(source, "")
	route.new_chat(current.project)
	shared.focus:add(1)
end

local function customize()
	M.home()
	draft_glow:set(M.glow:peek())
	draft_shortcuts:set(M.shortcuts:peek())
	draft_dock:set(M.show_dock:peek())
	draft_wave:set(M.wave:peek())
	draft_motion:set(motion.style:peek())
	design:set(true)
end

local HORIZON_KEYS: { keys.Key } = {
	{ id = "horizon.mission_control", title = "Mission Control", key = "cmd+shift+h", group = "Horizon", menu = "View" },
	{ id = "horizon.notifications", title = "Notifications", key = "cmd+shift+u", group = "Horizon", menu = "View" },
	{ id = "horizon.navigator", title = "New Navigator", key = "cmd+alt+n", group = "Horizon", menu = "File" },
	{ id = "horizon.toggle_deck", title = "Toggle Fleet Observatory", key = "cmd+shift+d", group = "Horizon", menu = "View" },
	{ id = "horizon.toggle_mission", title = "Toggle Mission Board", key = "cmd+shift+m", group = "Horizon", menu = "View" },
	{ id = "horizon.conversations", title = "Recent conversations", key = "cmd+shift+o", group = "Horizon", menu = "Go" },
	{ id = "horizon.projects", title = "Filter projects", key = "cmd+alt+p", group = "Horizon", menu = "Go" },
	{ id = "horizon.all_navigators", title = "All Navigators", key = "cmd+shift+g", group = "Horizon", menu = "View" },
	{ id = "horizon.active_agents", title = "Active agents", key = "cmd+alt+a", group = "Horizon", menu = "View" },
	{ id = "horizon.design", title = "Design Mode", key = "cmd+shift+,", group = "Horizon", menu = "View" },
	{ id = "horizon.toggle_dock", title = "Toggle floating dock", key = "cmd+alt+d", group = "Horizon", menu = "View" },
	{ id = "horizon.cycle_sidebar", title = "Cycle sidebar mode", key = "cmd+alt+b", group = "Horizon", menu = "View" },
	{ id = "horizon.toggle_home_mode", title = "Switch Chat / Navigator mode", key = "cmd+alt+m", group = "Horizon", menu = "File" },
	{ id = "horizon.promote", title = "Promote chat to Navigator", key = "cmd+alt+shift+n", group = "Horizon", menu = "File" },
}
keys.register_extra(HORIZON_KEYS)

local function tip_with_key(label: string, command_id: string?): Node | string
	if not command_id then
		return label
	end
	return ds.Tooltip {
		function(): string
			local combo = keys.combo(command_id)
			if combo == "" then
				return label
			end
			return `{label} ({ui.shortcut_text(combo)})`
		end,
	}
end

function M.register()
	keys.register_extra(HORIZON_KEYS)
	Travel.bind(function() return live:peek().cards end, Cards.remember)
	-- Only decide once. A later feed update must never cover an active draft.
	ui.effect(function()
		if route.home_view:get() ~= "" or sessions.state:get() ~= "ready" then return end
		local overview = #live:get().cards > 0 and not require("@app/screens/chat/shared").has_new_draft()
		route.home_view:set(if overview then "overview" else "draft")
	end)
	local function cmd(id: string, run: () -> ())
		local k = keys.get(id)
		assert(k ~= nil, `missing Horizon shortcut metadata for {id}`)
		ui.command {
			id = id,
			title = keys.title(k),
			menu = k.menu,
			key = keys.key(id),
			run = run,
		}
	end
	cmd("horizon.mission_control", M.home)
	cmd("horizon.notifications", M.toggle_notifications)
	cmd("horizon.navigator", function()
		M.new_chat(true)
		local shared: any = boundary.load("@app/screens/chat/shared")
		if shared and shared.focus then
			shared.focus:add(1)
		end
	end)
	cmd("horizon.conversations", function()
		if route.current:peek().name == "settings" then
			route.leave_settings()
		end
		conversations:set(true)
	end)
	cmd("horizon.projects", function()
		M.home()
		choosing:set(true)
	end)
	cmd("horizon.all_navigators", function()
		M.home()
		gallery:set(true)
	end)
	cmd("horizon.active_agents", function()
		M.home()
		agents:set(true)
	end)
	cmd("horizon.design", customize)
	cmd("horizon.toggle_dock", function()
		local next_on = not M.show_dock:peek()
		M.show_dock:set(next_on)
		if design:peek() then
			draft_dock:set(next_on)
		end
	end)
	cmd("horizon.cycle_sidebar", function()
		local cur = constellation.mode:peek()
		local next_mode: constellation.SidebarMode = if cur == "hidden" then "rail" elseif cur == "rail" then "pinned" else "hidden"
		constellation.set_mode(next_mode)
	end)
	cmd("horizon.toggle_home_mode", function()
		local next_kind: "standard" | "navigator" = if navigator.new_kind:peek() == "navigator" then "standard" else "navigator"
		navigator.new_kind:set(next_kind)
		local cur = route.current:peek()
		local on_home_draft = cur.name == "home" and route.home_view:peek() == "draft"
		if not on_home_draft then
			local shared: any = boundary.load("@app/screens/chat/shared")
			if shared and shared.has_new_draft and shared.has_new_draft() then
				route.resume_draft()
			else
				local id = project:peek()
				route.new_chat(if id == "" or not live:peek().filter then nil elseif id == "::no_project" then "none" else id)
			end
			if shared and shared.focus then
				shared.focus:add(1)
			end
		end
	end)
	cmd("horizon.promote", promote)
end

function M.key(e: any): boolean
	if e.editing or e.cmd or e.meta or e.ctrl or view.palette:peek() or view.add_project:peek()
		or choosing:peek() or gallery:peek() or editing:peek() or conversations:peek() or design:peek() or constellation.drawer_open:peek()
		or M.notifications_open:peek() or route.current:peek().name == "settings" then return false end
	if e.alt then return Deck.orbit_key(e) end
	if M.visible() then
		if not agents:peek() and Cards.key(e) then return true end
		if e.key == "i" then M.new_chat(false) return true end
	elseif Deck.is_observatory_open() then
		if e.key == "i" and not (e.shift or e["repeat"]) then return Deck.focus_composer() end
		if Deck.orbit_key(e) then return true end
		if e.key == "Escape" then M.home() return true end
	end
	return false
end

local function action(id: string, icon: any, title: string, run: () -> (), direction: number?, command_id: string?): Node
	return ui.button {
		id = id, label = title, tooltip = tip_with_key(title, command_id), cursor = "pointer",
		w = 32, h = 32, shrink = 0, rounded = "$radius.full", items = "center", justify = "center",
		border = 1, border_color = "$border.subtle", color = "$text.secondary",
		hover = { bg = "$hover", color = "$text.primary" }, active = { bg = "$pressed" }, focus = control.ring,
		on_press = if direction then function() Cards.press(direction) end else nil,
		on_release = if direction then Cards.release else nil, on_click = run,
		ds.Icon { name = icon, size = 16, glyph_stroke = true },
	}
end

local function count(n: () -> number): Node
	return ui.row {
		shrink = 0, rounded = "$radius.md", px = "$space.2", h = 22, items = "center",
		bg = "$hover", border = 1, border_color = "$border.subtle",
		ui.text { function(): string return tostring(n()) end, literal = true, text_size = "$font.size.xs", color = "$text.secondary" },
	}
end

local function project_button(): Node
	local anchor = ui.button {
		id = "mission-projects", label = "Filter projects", cursor = "pointer", expanded = choosing,
		h = 36, px = "$space.3", gap = "$space.2", items = "center", rounded = "$radius.lg",
		border = 1, border_color = "$border.subtle", bg = "$surface.base", hover = { bg = "$hover" }, focus = control.ring,
		on_click = function() choosing:set(not choosing:peek()) end,
		ds.Icon { name = "folder", size = 16, color = "$text.secondary" },
		ds.FadeText { function(): string return live:get().filter or "All projects" end, max_w = 135, text_size = "$font.size.sm", color = "$text.primary" },
		ds.Icon { name = "alt-arrow-down", size = 13, color = "$text.secondary" },
	}
	local function entry(id: string, title: any): Node
		return Menu.Row {
			id = "mission-project-" .. id, icon = "folder", label = title,
			checked = function(): boolean return (id == "" and not live:get().filter) or project:get() == id end,
			on_click = function()
				project:set(id)
				show_all:set(false)
				choosing:set(false)
			end,
		}
	end
	return ui.popover(Menu.panel {
		open = choosing, anchor = anchor, placement = { side = "bottom", align = "end", offset = 6 },
		w = 252, p = "$space.1", build = function(): Node
			return ui.scroll {
				w_full = true, max_h = 360, overscroll = "contain",
				entry("", "All projects"),
				ui.each(ui.computed(function() return live:get().projects end), function(first, _, row)
					return entry(first.id, function() return row:get().name end)
				end, { key = function(p) return p.id end, w_full = true }),
				Menu.Rule(),
				Menu.Row { id = "mission-add-project", icon = "plus", label = "Add project", on_click = function()
					choosing:set(false)
					local add: any = boundary.load("@app/screens/shell/add_project")
					if add then add.open() end
				end },
			}
		end,
	})
end

local function quiet(text: string, new_nav: boolean?): Node
	return ui.row {
		id = if new_nav then "mission-empty" else nil,
		w_full = true, h = 80, px = "$space.5", gap = "$space.3", items = "center", shrink = 0,
		ds.Icon { name = if new_nav then "star" else "check-circle", size = 20, color = "$text.secondary" },
		ds.FadeText { text, grow = 1, color = "$text.secondary", text_size = "$font.size.md" },
		if new_nav then ds.Button { id = "mission-create", "New Navigator", on_click = function() M.new_chat(true) end } else nil,
	}
end

local function chat_row(first: any, row: any, decision: boolean): Node
	local function item(): any return row:get() or first end
	local function title(): string return item().title end
	return ui.button {
		id = (if decision then "mission-review-" else "mission-agent-") .. first.id,
		label = title, cursor = "pointer", items = "center", w_full = true, bg = "#00000000",
		px = "$space.4", h = if decision then 74 else 60, gap = "$space.3", shrink = 0,
		rounded = "$radius.lg", hover = { bg = "$hover" }, focus = control.ring,
		on_click = function() M.open_chat(item()) end,
		ui.row {
			w = 38, h = 38, shrink = 0, items = "center", justify = "center", rounded = "$radius.lg", bg = "$hover",
			ds.Icon { name = if decision then "shield-check" else "chat-round-line", size = 19, color = if decision then "$warning" else "$accent" },
		},
		ui.column {
			grow = 1, min_w = 0, gap = "$space.1",
			ds.FadeText { title, w_full = true, text_size = ui.raw(15, "decision title"), weight = "$font.weight.medium", color = "$text.primary" },
			ds.FadeText { function(): string
				local v = item()
				return v.name .. "   /   " .. v.detail
			end, color = "$text.secondary", text_size = "$font.size.sm", w_full = true },
		},
		ui.text { function() return item().status end, literal = true, text_size = "$font.size.xs", color = "$text.secondary" },
		ui.row {
			items = "center", shrink = 0, gap = "$space.1", h = 32, px = "$space.2", rounded = "$radius.md",
			border = 1, border_color = "$border.subtle", bg = "$hover",
			ui.text { function() return if not decision then "Open" elseif item().status == "Needs input" then "Reply" else "Review" end, literal = true, text_size = "$font.size.sm", color = "$text.primary" },
			ds.Icon { name = "alt-arrow-right", size = 14, color = "$text.secondary" },
		},
	}
end

local function rows(decisions: boolean): Node
	local list = ui.computed(function(): { any }
		local data = live:get()
		if not decisions then return data.agents end
		if show_all:get() or #data.decisions <= 2 then return data.decisions end
		return { data.decisions[1], data.decisions[2] }
	end)
	return ui.column {
		w_full = true, shrink = 0, rounded = ui.raw(19, "decision shelf"), border = 1, border_color = "$border.subtle",
		bg = "$surface.base", p = "$space.1",
		ui.show(function() return #list:get() == 0 end, function()
			return quiet(if decisions then "You’re all caught up." else "No active agents in this view.")
		end),
		ui.each(list, function(first, _, row) return chat_row(first, row, decisions) end,
			{ key = function(entry) return entry.id end, w_full = true }),
	}
end

local SKY = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / max(input.size, vec2<f32>(1.));
	let p = vec2((uv.x - 0.8) * 1.45, uv.y - 0.23 + (uv.x - 0.8) * 0.52);
	let glow = exp(-dot(p * vec2(1.9, 6.), p * vec2(1.9, 6.))) * 0.29;
	let band = exp(-dot(p * vec2(2.4, 19.), p * vec2(2.4, 19.))) * 0.2;
	let d = abs(p.y - 1.43 * p.x * p.x - 0.055) * input.size.y;
	let line = (1. - smoothstep(0.45, 1.5, d)) * 0.38;
	let star = fract(sin(dot(floor(input.p / 12.), vec2(127.1, 311.7))) * 43758.5453);
	let grain = (1. - smoothstep(0.2, 1.2, length(fract(input.p / 12.) * 12. - 6.))) * step(.964, star) * .6;
	return vec4(input.params[0].rgb, (glow + line + band + grain) * (1. - smoothstep(.34, 1., uv.y)));
}
]])

local function tab(is_agents: boolean, small: () -> boolean): Node
	local label = if is_agents then "Active agents" else "Navigators"
	return ui.button {
		bg = "#00000000", id = if is_agents then "mission-agents" else "mission-navigators", label = label, cursor = "pointer",
		items = "center", gap = "$space.2", h = 32, rounded = "$radius.md", focus = control.ring,
		on_click = function() agents:set(is_agents) end,
		ui.text { label, literal = true, weight = "$font.weight.medium",
			text_size = function() return ui.raw(if small() then 14 else 17, "section heading") end,
			color = function() return if agents:get() == is_agents then "$text.primary" else "$text.tertiary" end },
		ui.show(function() return not small() end, function()
			return count(function() return if is_agents then #live:get().agents else #live:get().cards end)
		end),
	}
end

M.View = ui.component(function(): Node
	local width = ui.use_state(970)
	local height = ui.use_state(700)
	local function w(): number return width:get() end
	local function small(): boolean return w() < 558 end
	local function compact(): boolean return height:get() < 635 end
	local function next_card() Cards.step(1) end
	local function prev_card() Cards.step(-1) end
	return ui.column {
		id = "mission-control", w_full = true, grow = 1, min_h = 0, relative = true, overflow = "hidden",
		rounded = "$zeron.inset.radius",
		on_resize = function(size)
			width:set(math.min(1090, math.floor(size.w * (if size.w < 900 then .94 else .88))))
			height:set(size.h)
		end,
		ui.div {
			id = "mission-sky", absolute = true, left = 0, right = 0, top = 0, h = 340, pointer_events = "none", aria_hidden = true,
			bg_shader = SKY, shader_params = { "$accent" },
			opacity = function(): number return (if design:get() then draft_glow:get() else M.glow:get()) / 100 end,
		},
		ui.scroll {
			w_full = true, grow = 1, min_h = 0, overscroll = "contain",
			ui.column {
				w = function() return ui.raw(w(), "centered Mission Control content") end,
				self = "center", shrink = 0, pb = ui.raw(88, "clear the floating dock when scrolled to the bottom"),
				pt = function() return ui.raw(if compact() then 14 else math.clamp(height:get() * .07, 28, 72), "header breathing room") end,
				ui.row {
					w_full = true, gap = "$space.2", items = "center", justify = "between",
					ds.FadeText { "Mission Control", text_size = function() return ui.raw(if small() then 25 elseif compact() then 36 else 46, "page title") end,
						color = "$text.primary", weight = "$font.weight.medium", grow = 1 },
					project_button(),
				},
				ui.row {
					items = "center", w_full = true, gap = "$space.2", mb = "$space.3",
					mt = function() return ui.raw(if compact() then 18 else 38, "space before decisions") end,
					ui.text { "Needs your attention", literal = true, text_size = "$font.size.lg", weight = "$font.weight.medium", color = "$text.primary" },
					count(function() return #live:get().decisions end),
					ui.div { grow = 1 },
					ui.show(function() return #live:get().decisions > 2 end, function()
						return ui.button {
							id = "mission-more", cursor = "pointer", label = "Toggle all decisions", focus = control.ring,
							on_click = function() show_all:set(not show_all:peek()) end,
							ui.text { function() return if show_all:get() then "Show fewer" else "Show all" end,
								literal = true, color = "$accent", text_size = "$font.size.sm" },
						}
					end),
				},
				rows(true),
				ui.row {
					items = "center", gap = "$space.2", w_full = true, mb = "$space.2",
					mt = function() return ui.raw(if compact() then 22 else 40, "space above the Navigator row") end,
					tab(false, small),
					ui.div { w = 1, h = 16, bg = "$border.subtle" },
					tab(true, small),
					ui.div { grow = 1 },
					ui.show(function() return not agents:get() end, function()
						return ui.row {
							shrink = 0, gap = "$space.2", items = "center",
							action("mission-gallery", "widget", "All Navigators", function() gallery:set(true) end, nil, "horizon.all_navigators"),
							ui.show(function() return #live:get().cards > Cards.columns(w()) end, function()
								return ui.row {
									gap = "$space.2",
									action("mission-prev", "alt-arrow-left", "Previous Navigator", prev_card, -1),
									action("mission-next", "alt-arrow-right", "Next Navigator", next_card, 1),
								}
							end),
						}
					end),
				},
				ui.show(agents, function() return rows(false) end),
				ui.show(function() return not agents:get() end, function()
					return ui.presence(function(): boolean return #live:get().cards > 0 end, function(any_cards)
						if not any_cards then return quiet("Start a mission with a Navigator.", true) end
						return Cards.View {
							items = function() return live:get().cards end, width = w, open = open_nav,
							edit = function(it) M.edit_navigator(it.id) end,
						}
					end, { w_full = true, shrink = 0 })
				end),
			},
		},
	}
end)

local DOCK_SPRING = { stiffness = 980, damping = 54 }
local DOCK_SIZE = 42

local function orbit_icon(size: number): Node
	return ui.svg {
		w = size, h = size, shrink = 0, aria_hidden = true, tint = "currentColor",
		src = function(): string
			-- Match ds.Icon's themed stroke in the 24-unit view box.
			local points = (ui.theme.get("zeron.glyph.stroke") :: number?) or 1.1667
			return string.format([[code:<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
				<g fill="none" stroke="currentColor" stroke-width="%f">
					<circle cx="12" cy="12" r="9.5"/>
					<circle cx="12" cy="12" r="3.5"/>
				</g>
				<g fill="currentColor">
					<circle cx="5.28" cy="5.28" r="2.5"/>
					<circle cx="18.72" cy="18.72" r="2.5"/>
				</g>
			</svg>]], points * 24 / size)
		end,
	}
end

local function dock_badge(id: string): Node?
	if id ~= "home" and id ~= "navigators" then return nil end
	local tone = ui.computed(function(): string?
		local all = Data.all:get()
		if id == "home" then return if #all.decisions > 0 then "$warning" else nil end
		local working = false
		for _, card in all.cards do
			if card.needs then return "$warning" end
			working = working or card.working
		end
		return if working then "$accent" else nil
	end)
	local function size(): number return if tone:get() == "$warning" then 7 else 6 end
	return ui.show(function() return tone:get() ~= nil end, function()
		return ui.div {
			id = "mission-dock-badge-" .. id, absolute = true, top = 6, right = 6,
			w = size, h = size, rounded = "$radius.full", bg = tone,
			border = ui.raw(1.5, "separate the activity dot from the glyph"), border_color = "$surface.raised",
			aria_hidden = true, pointer_events = "none",
		}
	end)
end

local function lift_prompt(anchor: Ref)
	local button = anchor:peek()
	local level = motion.level_now()
	if level == 0 or not button or not button.x or not button.y then return end
	local shared = require("@app/screens/chat/shared")
	shared.prompt_origin.x = button.x + DOCK_SIZE / 2
	shared.prompt_origin.y = button.y + DOCK_SIZE / 2
	anime.utils.remove(shared.prompt_lift)
	anime.animate(shared.prompt_lift, { value = { 1, 0 }, duration = if level == 2 then 375 else 255, ease = "out(3)" })
end

local function dock_button(pointer: State<number>, id: string, label: string, icon: any, run: () -> (), command_id: string?): Node
	local anchor = ui.ref()
	local hovered = ui.use_state(false)
	local pressed = ui.use_state(false)
	local more = id == "new"
	local function selected(): boolean
		return (id == "home" and M.visible()) or (id == "navigators" and Deck.is_observatory_open())
	end
	-- Measure the stationary hit box in window points. This also works when
	-- Design Mode hides a shortcut or the workspace changes width.
	local distance = ui.computed(function(): number?
		local x = pointer:get()
		if x < 0 or motion.level() == 0 then return nil end
		local enabled = if design:get() then draft_wave:get() else M.wave:get()
		if not enabled then return nil end
		local el = anchor:peek()
		if not el or not el.x then return nil end
		return el.x + DOCK_SIZE / 2 - x
	end)
	local strength = ui.computed(function(): number
		local dx = distance:get()
		-- About half of the lift reaches the adjacent icon, very little the next.
		return if dx then math.exp(-0.5 * (dx / (if motion.level() == 2 then 49 else 43.5)) ^ 2) else 0
	end)
	return ui.button {
		id = "mission-dock-" .. id, label = label, tooltip = tip_with_key(label, command_id), cursor = "pointer",
		ref = anchor, relative = true, w = DOCK_SIZE, h = DOCK_SIZE, shrink = 0, rounded = ui.raw(14, "dock button"),
		items = "center", justify = "center", focus = control.ring, p = 0, bg = "#00000000",
		tooltip_delay = 420, tooltip_placement = { side = "top", align = "center", offset = 24 },
		on_hover = function(inside: boolean)
			hovered:set(inside)
			if not inside then pressed:set(false) end
		end,
		on_press = function() pressed:set(true) end,
		on_release = function() pressed:set(false) end,
		color = function(): string
			if more then return "$accent.text" end
			if selected() then return "$accent" end
			return if hovered:get() then "$text.primary" else "$text.secondary"
		end,
		hover = { bg = "#00000000" },
		active = { opacity = 0.75 }, on_click = function()
			if more then lift_prompt(anchor) end
			run()
		end,
		ui.div {
			absolute = true, left = 0, bottom = ui.raw(-8, "edge of dock"), w = DOCK_SIZE, h = 1,
			pointer_events = "none", bg = "$accent",
			mask_gradient = { angle = 90, stops = { "#00000000", "#ffffffff", "#00000000" } },
			opacity = ui.spring(ui.computed(function(): number return strength:get() ^ 3 end), DOCK_SPRING),
		},
		ui.div {
			id = "mission-dock-face-" .. id, relative = true, pointer_events = "none",
			w = DOCK_SIZE, h = DOCK_SIZE, shrink = 0, rounded = ui.raw(14, "dock button"), items = "center", justify = "center",
			bg = function(): string
				if more then return "$accent" end
				return if hovered:get() or selected() then "$hover" else "#00000000"
			end,
			x = ui.spring(ui.computed(function(): number
				return (distance:get() or 0) * 0.245 * strength:get()
			end), DOCK_SPRING),
			y = ui.spring(ui.computed(function(): number
				return (if pressed:get() then -9.6 else -12.6) * strength:get()
			end), DOCK_SPRING),
			scale = ui.spring(ui.computed(function(): number
				return 1 + (if pressed:get() then 0.175 else 0.28) * strength:get()
			end), DOCK_SPRING),
			if icon == "orbit" then orbit_icon(19) else ds.Icon { name = icon, size = if more then 22 else 19, glyph_stroke = true },
			dock_badge(id),
		},
	}
end

M.Dock = ui.component(function(): Node
	local pointer = ui.use_state(-1)
	local function optional(id: string, label: string, icon: any, run: () -> (), command_id: string?): Node
		return ui.show(function(): boolean
			return if design:get() then shortcut_enabled(draft_shortcuts:get(), id) else M.shortcut_enabled(id)
		end, function(): Node return dock_button(pointer, id, label, icon, run, command_id) end)
	end
	return ui.row {
		w_full = true, h = 68, shrink = 0, justify = "center", items = "center", pointer_events = "none",
		ui.row {
			id = "mission-dock", role = "toolbar", label = "Mission Control dock",
			on_pointer_move = function(e) pointer:set(e.x) end,
			on_hover = function(inside: boolean) if not inside then pointer:set(-1) end end,
			pointer_events = "auto", shrink = 0, items = "center", gap = "$space.2", p = "$space.2",
			rounded = ui.raw(22, "floating dock corners"), bg = "$surface.raised", border = 1, border_color = "$border",
			shadow = "$shadow.md",
			dock_button(pointer, "home", "Mission Control", "widget", M.home, "horizon.mission_control"),
			optional("navigators", "Navigators", "orbit", M.open_latest_navigator, "horizon.toggle_deck"),
			dock_button(pointer, "new", "Quick prompt", "plus", function() M.new_chat(false) end, "shell.new_chat"),
			optional("chats", "Conversations", "chat-round-line", function() conversations:set(true) end, "horizon.conversations"),
			optional("settings", "Settings", "settings-minimalistic", function() route.settings() end, "shell.settings"),
		},
	}
end)

local function gallery_content(): Node
	local columns = ui.use_state(4)
	local matrix = ui.computed(function()
		local cols = columns:get()
		local rows = {}
		for i, card in live:get().cards do
			if (i - 1) % cols == 0 then table.insert(rows, { columns = cols, cards = {} }) end
			table.insert(rows[#rows].cards, card)
		end
		return rows
	end)
	return ui.column {
		id = "mission-gallery-grid", w_full = true, gap = "$space.3",
		on_resize = function(size) columns:set(if size.w < 400 then 2 elseif size.w < 560 then 3 else 4) end,
		ui.show(function() return #matrix:get() == 0 end, function() return quiet("No Navigators in this view.") end),
		ui.each(matrix, function(first: any, i: number, row: any)
			local tiles: any = { w_full = true, gap = "$space.2" }
			for k, card in first.cards do
				local function cur() return (row:get() or first).cards[k] or card end
				local function open() open_nav(cur().id) end
				local function edit() M.edit_navigator(cur().id) end
				local hovered = ui.use_state(false)
				local tile = ui.button {
					id = "mission-gallery-" .. card.id, w_full = true, min_w = 0, h = 140, bg = "#00000000",
					cursor = "pointer", label = function() return cur().name .. " · " .. cur().title end,
					rounded = "$radius.lg", hover = { bg = "$hover" }, focus = control.ring,
					items = "center", justify = "center", on_click = open,
					on_hover = function(inside: boolean) hovered:set(inside) end,
					border = 1, border_color = function(): string
						return if hovered:get() then ui.raw(cur().palette.color, "Navigator portrait accent") else "#00000000"
					end,
					ui.column {
						min_w = 0, w_full = true, gap = "$space.1", items = "center",
						ui.image {
							src = function() return navigator.avatar_src(cur().avatar) end, w = 96, h = 96, fit = "contain",
							layer_shader = NavIdentity.PORTRAIT_TINT,
							layer_on = function() return cur().palette.is_custom end,
							layer_params = function() return NavIdentity.tint_params(cur().palette) end,
						},
						ui.text { function() return cur().name end, literal = true, truncate = true, max_w = "100%", weight = "$font.weight.medium", color = "$text.primary" },
						ui.text { function() return cur().title end, literal = true, text_size = "$font.size.xs", truncate = true, color = "$text.secondary" },
					},
				}
				table.insert(tiles, ContextMenu {
					grow = 1, basis = 0, min_w = 0, items = function() return Cards.menu_items(open, edit) end,
					tile,
				})
			end
			for _ = #first.cards + 1, first.columns do table.insert(tiles, ui.div { grow = 1, basis = 0 }) end
			return ui.row(tiles)
		end, { w_full = true, key = function(items)
			local key = tostring(items.columns)
			for _, it in items.cards do key ..= "/" .. it.id end
			return key
		end }),
	}
end

local function design_content(): Node
	local function toggle(key: string, label: Message): Node
		return Menu.Row {
			id = "mission-show-" .. key, label = label, bare = true,
			checked = function()
				if key == "dock" then return draft_dock:get() end
				if key == "wave" then return draft_wave:get() end
				return shortcut_enabled(draft_shortcuts:get(), key)
			end,
			on_click = function()
				if key == "dock" then draft_dock:set(not draft_dock:peek()) return end
				if key == "wave" then draft_wave:set(not draft_wave:peek()) return end
				draft_shortcuts:set_key(key, not shortcut_enabled(draft_shortcuts:peek(), key))
			end,
		}
	end
	return ui.column {
		id = "mission-design", w_full = true, gap = "$space.2",
		Menu.Heading { ui.t("settings.appearance.horizon.glow"), first = true },
		ds.Slider { value = draft_glow, label = ui.t("settings.appearance.horizon.glow"), min = 0, max = 100, step = 5, w = 230 },
		Menu.Heading { ui.t("settings.appearance.horizon.motion_style.label") },
		ds.Segmented {
			id = "mission-motion", label = ui.t("settings.appearance.horizon.motion_style.label"),
			value = draft_motion, fill = true, size = "md", options = M.motion_options,
		},
		ui.text {
			function(): string return M.motion_description(draft_motion:get()) end,
			literal = true, text_size = "$font.size.sm", color = "$text.secondary", wrap = true,
		},
		Menu.Heading { ui.t("settings.appearance.horizon.floating_dock") },
		toggle("wave", ui.t("settings.appearance.horizon.dock_wave.label")),
		toggle("navigators", ui.t("settings.appearance.horizon.dock_navigators.label")),
		toggle("chats", ui.t("settings.appearance.horizon.dock_chats.label")),
		toggle("settings", ui.t("settings.appearance.horizon.dock_settings.label")),
		toggle("dock", ui.t("settings.appearance.horizon.dock_in_chats.label")),
	}
end

local function recent_content(): Node
	return ui.column {
		id = "mission-recent", w_full = true, gap = "$space.2",
		Menu.Row { icon = "search", label = "Search all conversations", on_click = function()
			conversations:set(false)
			view.palette:set(true)
		end },
		Menu.Rule {},
		ui.each(constellation.recent, function(first, _, row)
			local function cur() return row:get() or first end
			return Menu.Row {
				id = "mission-recent-" .. first.id, icon = "chat-round-line",
				lead = if first.is_navigator then constellation.portrait(cur, 18) else nil,
				label = function() return constellation.entry_title(cur()) end, on_click = function()
					conversations:set(false)
					if cur().is_navigator then open_nav(first.id) else route.open_session(first.id) end
				end,
			}
		end, { key = function(item) return if item.is_navigator then "nav:" .. item.id else item.id end, w_full = true }),
	}
end

M.Dialogs = ui.component(function(): Node
	return ui.div {
		absolute = true, w = 0, h = 0, pointer_events = "none",
		identity_dialog(),
		ds.Dialog {
			open = conversations, title = "Recent conversations", size = "md", close_button = true, cancel = false,
			build = recent_content,
			confirm = { id = "mission-recent-create", label = "New chat", on_click = function() M.new_chat(false) end },
		},
		ds.Dialog {
			open = gallery, title = "All Navigators", size = "wide", close_button = true, cancel = false,
			build = gallery_content,
			confirm = { id = "mission-gallery-create", label = "New Navigator", on_click = function() M.new_chat(true) end },
		},
		ds.Dialog {
			open = design, title = ui.t("shell.keys.title.horizon_design"), size = "md", close_button = true, cancel = ui.t("common.discard"),
			build = design_content, confirm = { id = "mission-apply", label = ui.t("settings.appearance.horizon.apply"), on_click = function()
				M.glow:set(draft_glow:peek())
				M.shortcuts:set(draft_shortcuts:peek())
				M.show_dock:set(draft_dock:peek())
				M.wave:set(draft_wave:peek())
				motion.style:set(draft_motion:peek())
			end },
		},
	}
end)

return M
