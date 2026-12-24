-- Mission Control belongs to the Horizon layout. It only reads the session
-- feed. Approvals and new prompts always use the owning chat's native controls.
local ds = require("@ds")
local control = require("@ds/control")
local Menu = require("@ds/menu")
local route = require("@app/screens/shell/route")
local view = require("@app/screens/shell/view")
local boundary = require("@app/screens/shell/boundary")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local Data = require("@app/screens/shell/mission_data")
local Cards = require("@app/screens/shell/mission_cards")
local Deck = require("@app/screens/chat/horizon_deck")
local constellation = require("@app/screens/shell/constellation")

local M = {}
local project = ui.state("mission_project", "")
local agents = ui.state("mission_agents", false)
local conversations = ui.state("mission_conversations", false)
local gallery = ui.state("mission_gallery", false)
local design = ui.state("mission_design", false)
local choosing = ui.state("mission_choosing", false)
local show_all = ui.state("mission_all_decisions", false)
M.show_dock = ui.persist("mission_dock_in_chats", true)
local tint = ui.persist("mission_accent", "#c9c8ff")
local glow = ui.persist("mission_sky", 80)
local shortcuts = ui.persist("mission_dock_shortcuts", { projects = true, chats = true, settings = true })
local draft_tint = ui.state("mission_preview_accent", tint:peek())
local draft_glow = ui.state("mission_preview_sky", glow:peek())
local draft_shortcuts = ui.state("mission_preview_items", table.clone(shortcuts:peek()))
local draft_dock = ui.state("mission_preview_dock", M.show_dock:peek())

local function accent(): string
	return ui.raw(if design:get() then draft_tint:get() else tint:get(), "Mission Control accent")
end
local function snapshot(): any
	local id = project:get()
	local data = Data.snapshot(id)
	if id ~= "" then
		for _, p in data.projects do
			if p.id == id then data.filter = p.name return data end
		end
		-- A project may have been removed or hidden while the view was away.
		data = Data.snapshot(nil)
	end
	return data
end
local live = ui.computed(snapshot)

function M.visible(): boolean
	return route.chat:get().name == "home" and route.home_view:get() == "overview"
end

local function home()
	constellation.close_drawer()
	route.overview()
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
	gallery:set(false)
	Deck.open_observatory(id, true)
end

local function open_chat(item: any)
	if item.owner then
		Deck.open_chat(item.id, item.owner)
	else
		route.open_session(item.id)
	end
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
	home()
	draft_tint:set(tint:peek())
	draft_glow:set(glow:peek())
	draft_shortcuts:set(table.clone(shortcuts:peek()))
	draft_dock:set(M.show_dock:peek())
	design:set(true)
end

function M.register()
	-- Only decide once. A later feed update must never cover an active draft.
	ui.effect(function()
		if route.home_view:get() ~= "" or sessions.state:get() ~= "ready" then return end
		local overview = #live:get().cards > 0 and not require("@app/screens/chat/shared").has_new_draft()
		route.home_view:set(if overview then "overview" else "draft")
	end)
	ui.command { id = "horizon.mission_control", title = "Mission Control", menu = "View", run = home }
	ui.command { id = "horizon.all_navigators", title = "All Navigators", menu = "View", run = function()
		home()
		gallery:set(true)
	end }
	ui.command { id = "horizon.active_agents", title = "Active agents", menu = "View", run = function()
		home()
		agents:set(true)
	end }
	ui.command { id = "horizon.promote", title = "Promote chat to Navigator", menu = "File", run = promote }
	ui.command { id = "horizon.design", title = "Design Mode", menu = "View", run = customize }
	ui.command { id = "horizon.navigator", title = "New Navigator", menu = "File", run = function() M.new_chat(true) end }
end

function M.key(e: any): boolean
	if e.editing or e.cmd or e.meta or e.ctrl or e.alt or view.palette:peek() or view.add_project:peek()
		or choosing:peek() or gallery:peek() or conversations:peek() or design:peek() or constellation.drawer_open:peek()
		or route.current:peek().name == "settings" then return false end
	if M.visible() then
		if not agents:peek() and Cards.key(e) then return true end
		if e.key == "i" then M.new_chat(false) return true end
	elseif Deck.is_observatory_open() then
		if Deck.orbit_key and Deck.orbit_key(e) then return true end
		if e.key == "Escape" then home() return true end
	end
	return false
end

local function action(id: string, icon: any, title: string, run: () -> (), direction: number?): Node
	return ui.button {
		id = id, label = title, tooltip = title, cursor = "pointer",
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
		if new_nav then ds.Button { id = "mission-create", label = "New Navigator", on_click = function() M.new_chat(true) end } else nil,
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
		on_click = function() open_chat(item()) end,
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
		ui.presence(accent, function(ink)
			return ui.div {
				w_full = true, h_full = true, pointer_events = "none", aria_hidden = true, bg_shader = SKY,
				shader_params = { ink },
				opacity = function(): number return (if design:get() then draft_glow:get() else glow:get()) / 100 end,
			}
		end, { absolute = true, left = 0, right = 0, top = 0, h = 340, pointer_events = "none" }),
		ui.scroll {
			w_full = true, grow = 1, min_h = 0, overscroll = "contain",
			ui.column {
				w = function() return ui.raw(w(), "centered Mission Control content") end,
				self = "center", shrink = 0, pb = "$space.5",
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
							action("mission-gallery", "widget", "All Navigators", function() gallery:set(true) end),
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
						return Cards.View { items = function() return live:get().cards end, width = w, open = open_nav }
					end, { w_full = true, shrink = 0 })
				end),
			},
		},
	}
end)

local function dock_button(id: string, label: string, icon: any, run: () -> ()): Node
	local more = id == "new"
	return ui.button {
		id = "mission-dock-" .. id, label = label, tooltip = label, cursor = "pointer",
		w = 42, h = 42, shrink = 0, rounded = ui.raw(14, "dock button"),
		items = "center", justify = "center", focus = control.ring,
		bg = function(): string
			if more then return accent() end
			return if id == "home" and M.visible() then "$hover" else "#00000000"
		end,
		color = function(): string
			if more then return ui.raw("#12141d", "dark ink over light user swatches") end
			return if id == "home" and M.visible() then "$accent" else "$text.secondary"
		end,
		hover = if more then { opacity = 0.88 } else { bg = "$hover", color = "$text.primary" },
		active = { opacity = 0.75 }, on_click = run,
		ds.Icon { name = icon, size = if more then 22 else 19, glyph_stroke = true },
	}
end

local function optional(id: string, label: string, icon: any, run: () -> ()): Node
	return ui.show(function(): boolean
		return (if design:get() then draft_shortcuts:get() else shortcuts:get())[id] == true
	end, function(): Node return dock_button(id, label, icon, run) end)
end

M.Dock = ui.component(function(): Node
	return ui.row {
		w_full = true, h = 68, shrink = 0, justify = "center", items = "center", pointer_events = "none",
		ui.row {
			id = "mission-dock", role = "toolbar", label = "Mission Control dock",
			pointer_events = "auto", shrink = 0, items = "center", gap = "$space.2", p = "$space.2",
			rounded = ui.raw(22, "floating dock corners"), bg = "$surface.raised", border = 1, border_color = "$border",
			dock_button("home", "Mission Control", "widget", home),
			optional("projects", "Projects", "folder", function()
				home()
				choosing:set(true)
			end),
			dock_button("new", "Quick prompt", "plus", function() M.new_chat(false) end),
			optional("chats", "Conversations", "chat-round-line", function() conversations:set(true) end),
			optional("settings", "Settings", "settings-minimalistic", function() route.settings() end),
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
				table.insert(tiles, ui.button {
					id = "mission-gallery-" .. card.id, grow = 1, basis = 0, min_w = 0, h = 140, bg = "#00000000",
					cursor = "pointer", label = function() return cur().name .. " · " .. cur().title end,
					rounded = "$radius.lg", hover = { bg = "$hover" }, focus = control.ring,
					items = "center", justify = "center", on_click = function() open_nav(cur().id) end,
					ui.column {
						min_w = 0, w_full = true, gap = "$space.1", items = "center",
						ui.presence(function() return cur().avatar end, function(id)
							return ui.image { src = navigator.avatar_src(id), w = 96, h = 96, fit = "contain" }
						end),
						ui.text { function() return cur().name end, literal = true, weight = "$font.weight.medium", color = "$text.primary" },
						ui.text { function() return cur().title end, literal = true, text_size = "$font.size.xs", truncate = true, color = "$text.secondary" },
					},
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
	local colors: any = { items = "center", gap = "$space.3" }
	for i, swatch in { "#c9c8ff", "#a1d0ff", "#8fded5", "#c5ee9f", "#ffcb8a", "#ffafcd" } do
		table.insert(colors, ui.button {
			id = "mission-swatch-" .. i, label = ({ "Lavender", "Ice", "Teal", "Mint", "Amber", "Rose" })[i],
			rounded = "$radius.full", w = 30, h = 30, cursor = "pointer", items = "center", justify = "center",
			bg = ui.raw(swatch, "Mission Control swatch"), focus = control.ring,
			on_click = function() draft_tint:set(swatch) end,
			ui.show(function() return draft_tint:get() == swatch end, ds.Icon {
				name = "check", size = 16, color = ui.raw("#12141d", "dark ink on light swatch"),
			}),
		})
	end
	local function toggle(key: string, label: string): Node
		return Menu.Row {
			id = "mission-show-" .. key, label = label, bare = true,
			checked = function()
				if key == "dock" then return draft_dock:get() end
				return draft_shortcuts:get()[key] == true
			end,
			on_click = function()
				if key == "dock" then draft_dock:set(not draft_dock:peek()) return end
				local t = table.clone(draft_shortcuts:peek())
				t[key] = not t[key]
				draft_shortcuts:set(t)
			end,
		}
	end
	return ui.column {
		id = "mission-design", w_full = true, gap = "$space.2",
		Menu.Heading { "Accent", first = true }, ui.row(colors),
		Menu.Heading { "Ambient glow" },
		ds.Slider { value = draft_glow, label = "Ambient glow", min = 0, max = 100, step = 5, w = 230 },
		Menu.Heading { "Floating dock" },
		toggle("projects", "Projects"), toggle("chats", "Conversations"), toggle("settings", "Settings"),
		toggle("dock", "Show the dock in chats and Navigator workspaces"),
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
			return Menu.Row {
				id = "mission-recent-" .. first.id, icon = if first.is_navigator then "star" else "chat-round-line",
				label = function() return row:get().title end, on_click = function()
					conversations:set(false)
					if first.is_navigator then open_nav(first.id) else route.open_session(first.id) end
				end,
			}
		end, { key = function(item) return item.id end, w_full = true }),
	}
end

M.Dialogs = ui.component(function(): Node
	return ui.div {
		absolute = true, w = 0, h = 0, pointer_events = "none",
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
			open = design, title = "Design Mode", size = "md", close_button = true, cancel = "Discard",
			build = design_content, confirm = { id = "mission-apply", label = "Apply", on_click = function()
				tint:set(draft_tint:peek())
				glow:set(draft_glow:peek())
				shortcuts:set(table.clone(draft_shortcuts:peek()))
				M.show_dock:set(draft_dock:peek())
			end },
		},
	}
end)

return M
