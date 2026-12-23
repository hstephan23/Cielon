-- Cielon Horizon: slim Constellation Rail + floating Sidebar Drawer state.
-- Keeps active Navigators (as circular Captain portraits with live status rings)
-- and Projects docked quietly along the left edge, while the full Sidebar glides
-- open as a translucent glass drawer on demand (or pins side-by-side).

local finish = require("@ds/decoration").glass
local ds = require("@ds")
local Icon = require("@ds/icon")
local control = require("@ds/control")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local route = require("@app/screens/shell/route")
local view = require("@app/screens/shell/view")
local streamer = require("@app/screens/shell/streamer")
local sidebar_status = require("@app/screens/shell/sidebar_status")
local boundary = require("@app/screens/shell/boundary")

local M = {}

M.RAIL_W = 54
M.DRAWER_W = 280

M.drawer_open = ui.state("horizon_drawer_open", false)
M.pinned = ui.state("horizon_sidebar_pinned", false)

function M.open_drawer()
	if not M.pinned:peek() then
		M.drawer_open:set(true)
	end
end

function M.toggle_drawer()
	if M.pinned:peek() then
		M.pinned:set(false)
		M.drawer_open:set(false)
	else
		M.drawer_open:set(not M.drawer_open:peek())
	end
end

function M.close_drawer()
	if M.drawer_open:peek() then
		M.drawer_open:set(false)
	end
end

function M.toggle_pin()
	local next_pin = not M.pinned:peek()
	M.pinned:set(next_pin)
	M.drawer_open:set(false)
end

local NO_PROJECT = "::no_project"

local URGENCY: { [string]: number } = {
	approval = 1,
	input = 2,
	failed = 3,
	working = 4,
	waiting = 5,
	connecting = 6,
	woke = 7,
	done = 8,
}

type NavEntry = {
	id: string,
	title: string,
	avatar_src: string,
	status: string?,
	active_crew: number,
	project_name: string?,
	updated: number,
}

type ProjEntry = {
	id: string,
	name: string,
	hue: string?,
	src: string?,
	emoji: string?,
	icon: Icon.Name?,
	latest_chat: string?,
	status: string?,
	count: number,
	updated: number,
}

local function oldest_checkout(p: any, all: { any }): any
	local best = p
	for _, q in all do
		if q.id == p.id or (p.repository and q.repository == p.repository) then
			local a, b = q.created or math.huge, best.created or math.huge
			if a < b or (a == b and q.id < best.id) then
				best = q
			end
		end
	end
	return best
end

local nav_items = ui.computed(function(): { NavEntry }
	local now = sessions.now:get()
	local proj_names: { [string]: string } = {}
	for _, p in now.projects or {} do
		proj_names[p.id] = p.name
	end
	local out: { NavEntry } = {}
	for _, c in now.chats or {} do
		if c.kind == "navigator" and streamer.chat_visible(c.id) then
			local st = sidebar_status(c)
			local crew = (c.running_subagents or 0) + (c.working_side_chats or 0)
			table.insert(out, {
				id = c.id,
				title = if type(c.title) == "string" and c.title ~= "" then c.title else "Navigator",
				avatar_src = navigator.avatar_src(c.navigator_avatar, c.id),
				status = st :: any,
				active_crew = crew,
				project_name = if c.project then proj_names[c.project] else nil,
				updated = c.updated or 0,
			})
		end
	end
	table.sort(out, function(a, b)
		local ua = if a.status then (URGENCY[a.status] or 99) else 99
		local ub = if b.status then (URGENCY[b.status] or 99) else 99
		if ua <= 6 or ub <= 6 then
			if ua ~= ub then
				return ua < ub
			end
		end
		return a.updated > b.updated
	end)
	return out
end)

local MAX_RAIL_NAVIGATORS = 4

local function is_live_nav(entry: NavEntry): boolean
	if entry.active_crew > 0 then
		return true
	end
	local u = if entry.status then (URGENCY[entry.status] or 99) else 99
	return u <= 6
end

local rail_nav_view = ui.computed(function(): { items: { NavEntry }, overflow: number }
	local all = nav_items:get()
	if #all <= MAX_RAIL_NAVIGATORS then
		return { items = all, overflow = 0 }
	end
	local s = route.chat:get()
	local active_sid = if s.name == "session" then s.session else nil
	local deck: any = boundary.load("@app/screens/chat/horizon_deck")
	local open_nav = if deck and deck.active_nav_id then deck.active_nav_id:get() else nil

	local pinned: { NavEntry } = {}
	local pinned_ids: { [string]: boolean } = {}
	for _, entry in all do
		if is_live_nav(entry) or entry.id == active_sid or entry.id == open_nav then
			table.insert(pinned, entry)
			pinned_ids[entry.id] = true
		end
	end
	for _, entry in all do
		if #pinned >= MAX_RAIL_NAVIGATORS then
			break
		end
		if not pinned_ids[entry.id] then
			table.insert(pinned, entry)
			pinned_ids[entry.id] = true
		end
	end
	return { items = pinned, overflow = math.max(0, #all - #pinned) }
end)

local visible_nav_items = ui.computed(function(): { NavEntry }
	return rail_nav_view:get().items
end)

local nav_overflow_count = ui.computed(function(): number
	return rail_nav_view:get().overflow
end)

local project_items = ui.computed(function(): { ProjEntry }
	local now = sessions.now:get()
	local all_p = now.projects or {}
	local group_of: { [string]: string } = {}
	local by_group: { [string]: ProjEntry } = {}
	local order: { ProjEntry } = {}

	for _, p in all_p do
		local first = oldest_checkout(p, all_p)
		group_of[p.id] = first.id
		if not by_group[first.id] and streamer.project_visible(first.id) then
			local l = route.look(first.id) or { hue = route.hue(first.id) }
			local entry: ProjEntry = {
				id = first.id,
				name = first.name,
				hue = l.hue,
				src = l.src,
				emoji = l.emoji,
				latest_chat = nil,
				status = nil,
				count = 0,
				updated = 0,
			}
			by_group[first.id] = entry
			table.insert(order, entry)
		end
	end

	local loose: ProjEntry = {
		id = NO_PROJECT,
		name = "Chats",
		icon = "side-chat",
		latest_chat = nil,
		status = nil,
		count = 0,
		updated = 0,
	}

	for _, c in now.chats or {} do
		if c.kind == "navigator" or not streamer.chat_visible(c.id) then
			continue
		end
		local gid = if c.project then group_of[c.project] else nil
		local entry = (if gid then by_group[gid] else nil) or loose
		entry.count += 1
		local u = c.updated or 0
		if u >= entry.updated then
			entry.updated = u
			entry.latest_chat = c.id
		end
		local st = sidebar_status(c)
		if st then
			local rank = URGENCY[st :: string] or 99
			local cur_rank = if entry.status then (URGENCY[entry.status] or 99) else 99
			if rank < cur_rank then
				entry.status = st :: any
			end
		end
	end

	local visible: { ProjEntry } = {}
	for _, e in order do
		if e.count > 0 then
			table.insert(visible, e)
		end
	end
	table.sort(visible, function(a, b)
		return a.updated > b.updated
	end)
	if loose.count > 0 then
		table.insert(visible, loose)
	end
	return visible
end)

local active_project_group = ui.computed(function(): string?
	local s = route.session:get()
	if not s then
		return nil
	end
	local now = sessions.now:get()
	local chat_row: any = nil
	for _, c in now.chats or {} do
		if c.id == s.id then
			chat_row = c
			break
		end
	end
	if not chat_row or chat_row.kind == "navigator" then
		return nil
	end
	local pid = chat_row.project
	if not pid then
		return NO_PROJECT
	end
	local all_p = now.projects or {}
	for _, p in all_p do
		if p.id == pid then
			return oldest_checkout(p, all_p).id
		end
	end
	return pid
end)

local function status_color(st: string?, active_crew: number?): string?
	if st == "approval" or st == "input" then
		return "$zeron.status.approval"
	elseif st == "failed" then
		return "$zeron.status.failed"
	elseif st == "working" or st == "connecting" or st == "waiting" or (active_crew ~= nil and active_crew > 0) then
		return "$zeron.status.working"
	elseif st == "done" or st == "woke" then
		return "$zeron.status.done"
	end
	return nil
end

local function rail_surface_bg(): string
	return if finish and finish.enabled() then "$zeron.sidebar.tint" else "$zeron.inset.bg"
end

local function rail_button(props: {
	id: string?,
	icon: Icon.Name,
	label: string,
	lit: (() -> boolean)?,
	tone_accent: (() -> boolean)?,
	on_click: () -> (),
}): Node
	return ui.button {
		id = props.id,
		w = ui.raw(34, "constellation rail action button"),
		h = ui.raw(34, "constellation rail action button"),
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		cursor = "pointer",
		label = props.label,
		tooltip = props.label,
		tooltip_placement = { side = "right", align = "center", offset = 6 },
		bg = function(): string
			if props.lit and props.lit() then
				return "$zeron.selected.flat.bg"
			end
			return "#00000000"
		end,
		color = function(): string
			if props.tone_accent and props.tone_accent() then
				return "$accent"
			end
			if props.lit and props.lit() then
				return "$text.primary"
			end
			return "$text.secondary"
		end,
		hover = { bg = "$hover", color = "$text.primary" },
		active = { bg = "$pressed" },
		focus = control.ring,
		on_click = props.on_click,
		ds.Icon { name = props.icon, size = 16, glyph_stroke = true },
	}
end

local function navigator_orb(first: NavEntry, row: State<NavEntry>): Node
	local id = first.id
	local function cur(): NavEntry
		return row:get() or first
	end
	local function is_selected(): boolean
		local s = route.chat:get()
		if s.name ~= "session" then
			return false
		end
		if s.session == id then
			return true
		end
		local deck: any = boundary.load("@app/screens/chat/horizon_deck")
		return deck ~= nil and deck.active_nav_id ~= nil and deck.active_nav_id:get() == id
	end
	local function tip(): string
		local e = cur()
		local parts = { e.title }
		if e.project_name then
			table.insert(parts, e.project_name)
		end
		if e.status == "approval" or e.status == "input" then
			table.insert(parts, "Needs you")
		elseif e.active_crew > 0 then
			table.insert(parts, `{e.active_crew} active`)
		elseif e.status == "working" then
			table.insert(parts, "Working")
		end
		return table.concat(parts, " · ")
	end
	return ui.button {
		id = `constellation-nav-{id}`,
		w = ui.raw(38, "constellation captain hit target"),
		h = ui.raw(38, "constellation captain hit target"),
		shrink = 0,
		relative = true,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		cursor = "pointer",
		label = function(): string
			return cur().title
		end,
		tooltip = ds.Tooltip { tip },
		tooltip_placement = { side = "right", align = "center", offset = 6 },
		bg = function(): string
			return if is_selected() then "$zeron.tone.accent.wash" else "#00000000"
		end,
		border = function(): number
			local e = cur()
			if is_selected() or e.status == "approval" or e.status == "input" then
				return 1.5
			end
			return 1
		end,
		border_color = function(): string
			local e = cur()
			if e.status == "approval" or e.status == "input" then
				return "$zeron.status.approval"
			elseif is_selected() then
				return "$accent"
			elseif e.status == "working" or e.active_crew > 0 then
				return "$zeron.status.working"
			end
			return "$border.subtle"
		end,
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		on_click = function()
			M.close_drawer()
			route.open_session(id)
		end,
		ui.presence(function(): string
			return cur().avatar_src
		end, function(src: string): Node
			return ui.image {
				src = src,
				w = ui.raw(30, "constellation captain portrait"),
				h = ui.raw(30, "constellation captain portrait"),
				fit = "cover",
				rounded = "$radius.full",
			}
		end),
		ui.show(function(): boolean
			local e = cur()
			return status_color(e.status, e.active_crew) ~= nil
		end, function(): Node
			return ui.div {
				absolute = true,
				right = ui.raw(1, "status jewel on captain ring"),
				bottom = ui.raw(1, "status jewel on captain ring"),
				w = ui.raw(10, "status jewel outer ring"),
				h = ui.raw(10, "status jewel outer ring"),
				rounded = "$radius.full",
				bg = rail_surface_bg,
				items = "center",
				justify = "center",
				pointer_events = "none",
				ui.div {
					w = ui.raw(6, "status jewel dot"),
					h = ui.raw(6, "status jewel dot"),
					rounded = "$radius.full",
					bg = function(): string
						local e = cur()
						return status_color(e.status, e.active_crew) or "$accent"
					end,
				},
			}
		end),
	}
end

local function project_orb(first: ProjEntry, row: State<ProjEntry>): Node
	local id = first.id
	local function cur(): ProjEntry
		return row:get() or first
	end
	local function is_active(): boolean
		return active_project_group:get() == id and route.chat:get().name == "session"
	end
	local function tip(): string
		local e = cur()
		return `{e.name} · {e.count} {if e.count == 1 then "chat" else "chats"}`
	end
	return ui.button {
		id = `constellation-proj-{id}`,
		w = ui.raw(38, "constellation project hit target"),
		h = ui.raw(36, "constellation project hit target"),
		shrink = 0,
		relative = true,
		items = "center",
		justify = "center",
		rounded = "$radius.lg",
		cursor = "pointer",
		label = function(): string
			return cur().name
		end,
		tooltip = ds.Tooltip { tip },
		tooltip_placement = { side = "right", align = "center", offset = 6 },
		bg = function(): string
			return if is_active() then "$zeron.selected.flat.bg" else "#00000000"
		end,
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		on_click = function()
			local e = row:peek() or first
			if is_active() or not e.latest_chat then
				M.open_drawer()
			else
				M.close_drawer()
				route.open_session(e.latest_chat)
			end
		end,
		ui.show(is_active, ui.div {
			absolute = true,
			left = ui.raw(-2, "active project edge indicator"),
			top = ui.raw(10, "centered indicator"),
			bottom = ui.raw(10, "centered indicator"),
			w = ui.raw(2.5, "active project pill width"),
			rounded = "$radius.full",
			bg = "$accent",
			pointer_events = "none",
		}),
		if first.icon
			then ds.Tile {
				size = 26,
				inside = ds.Icon { name = first.icon, size = 14, color = "$text.secondary" },
			}
			else ds.Tile {
				size = 26,
				label = function(): string
					return cur().name
				end,
				hue = function(): string?
					return cur().hue
				end,
				src = function(): string?
					return cur().src
				end,
				emoji = function(): string?
					return cur().emoji
				end,
			},
		ui.show(function(): boolean
			local st = cur().status
			return st == "approval" or st == "input" or st == "working" or st == "waiting" or st == "connecting"
		end, function(): Node
			return ui.div {
				absolute = true,
				right = ui.raw(3, "project status dot"),
				bottom = ui.raw(3, "project status dot"),
				w = ui.raw(8, "project status dot cutout"),
				h = ui.raw(8, "project status dot cutout"),
				rounded = "$radius.full",
				bg = rail_surface_bg,
				items = "center",
				justify = "center",
				pointer_events = "none",
				ui.div {
					w = ui.raw(5, "project status dot core"),
					h = ui.raw(5, "project status dot core"),
					rounded = "$radius.full",
					bg = function(): string
						return status_color(cur().status, 0) or "$accent"
					end,
				},
			}
		end),
	}
end

M.Rail = ui.component(function(props: { top: (() -> number)?, hidden: (() -> boolean)? }): Node
	local function top_h(): number
		return if props.top then props.top() else ds.TitleBar.bar_height()
	end
	local on_home = ui.computed(function(): boolean
		return route.current:get().name == "home"
	end)
	return ui.column {
		id = "horizon-constellation-rail",
		role = "toolbar",
		label = "Constellation rail",
		w = ui.raw(M.RAIL_W, "slim constellation rail width"),
		h_full = true,
		shrink = 0,
		hidden = props.hidden,
		pt = function(): number
			return ui.raw(top_h(), "clear of traffic lights and top bar")
		end,
		pb = ui.raw(6, "bottom window inset"),
		pl = ui.raw(6, "left window inset"),
		pr = ui.raw(0, "gap handled by page row"),
		ui.column {
			w_full = true,
			grow = 1,
			min_h = 0,
			relative = true,
			overflow = "hidden",
			rounded = "$zeron.inset.radius",
			bg = rail_surface_bg,
			backdrop_blur = if finish then finish.blur else nil,
			border = 1,
			border_color = "$zeron.inset.edge",
			if finish then finish.rim() else nil,
			ui.column {
				w_full = true,
				grow = 1,
				min_h = 0,
				py = "$space.2",
				gap = "$space.2",
				items = "center",
				-- Top quick actions
				ui.column {
					w_full = true,
					shrink = 0,
					gap = "$space.1",
					items = "center",
					rail_button {
						id = "constellation-new-chat",
						icon = "pen-new-square",
						label = "New chat",
						lit = function(): boolean
							return on_home:get() and navigator.new_kind:get() ~= "navigator"
						end,
						on_click = function()
							navigator.new_kind:set("standard")
							route.new_chat(nil)
						end,
					},
					rail_button {
						id = "constellation-new-navigator",
						icon = "star",
						label = "New Navigator",
						lit = function(): boolean
							return on_home:get() and navigator.new_kind:get() == "navigator"
						end,
						tone_accent = function(): boolean
							return on_home:get() and navigator.new_kind:get() == "navigator"
						end,
						on_click = function()
							navigator.new_kind:set("navigator")
							route.new_chat(nil)
						end,
					},
					rail_button {
						id = "constellation-search",
						icon = "search",
						label = "Search",
						on_click = function()
							view.palette:set(true)
						end,
					},
				},
				ui.div { w = ui.raw(22, "rail divider"), h = 1, shrink = 0, bg = "$border.subtle" },
				-- Scrollable Navigators + Projects constellation
				ui.scroll {
					w_full = true,
					grow = 1,
					min_h = 0,
					overscroll = "contain",
					fade = { 10, 10 },
					fade_overflow = true,
					ui.column {
						w_full = true,
						items = "center",
						gap = "$space.2",
						py = "$zeron.space.hair",
						ui.show(function(): boolean
							return #visible_nav_items:get() > 0
						end, ui.column {
							w_full = true,
							items = "center",
							gap = "$space.1",
							ui.each(visible_nav_items, function(item: NavEntry, _i: number, row: State<NavEntry>): Node
								return navigator_orb(item, row)
							end, {
								key = function(item: NavEntry): string
									return item.id
								end,
								w_full = true,
								items = "center",
								gap = "$space.1",
							}),
							ui.show(function(): boolean
								return nav_overflow_count:get() > 0
							end, ui.button {
								id = "constellation-nav-overflow",
								w = ui.raw(34, "constellation navigator overflow pill"),
								h = ui.raw(22, "constellation navigator overflow pill"),
								shrink = 0,
								items = "center",
								justify = "center",
								rounded = "$radius.full",
								cursor = "pointer",
								bg = "$zeron.selected.flat.bg",
								border = 1,
								border_color = "$border.subtle",
								color = "$text.secondary",
								hover = { bg = "$hover", color = "$text.primary" },
								active = { bg = "$pressed" },
								focus = control.ring,
								label = function(): string
									return `{nav_overflow_count:get()} more Navigators`
								end,
								tooltip = ds.Tooltip {
									function(): string
										local n = nav_overflow_count:get()
										return `{n} more {if n == 1 then "Navigator" else "Navigators"} · Open sidebar`
									end,
								},
								tooltip_placement = { side = "right", align = "center", offset = 6 },
								on_click = function()
									M.open_drawer()
								end,
								ui.text {
									function(): string
										return `+{nav_overflow_count:get()}`
									end,
									literal = true,
									text_size = ui.raw(10, "navigator overflow badge count"),
									weight = "$font.weight.semibold",
									tabular = true,
								},
							}),
						}),
						ui.show(function(): boolean
							return #nav_items:get() > 0 and #project_items:get() > 0
						end, ui.div { w = ui.raw(18, "divider between navigators and projects"), h = 1, shrink = 0, bg = "$border.subtle" }),
						ui.show(function(): boolean
							return #project_items:get() > 0
						end, ui.each(project_items, function(item: ProjEntry, _i: number, row: State<ProjEntry>): Node
							return project_orb(item, row)
						end, {
							key = function(item: ProjEntry): string
								return item.id
							end,
							w_full = true,
							items = "center",
							gap = "$space.1",
						})),
					},
				},
				-- Bottom controls
				ui.div { w = ui.raw(22, "rail footer divider"), h = 1, shrink = 0, bg = "$border.subtle" },
				ui.column {
					w_full = true,
					shrink = 0,
					gap = "$space.1",
					items = "center",
					rail_button {
						id = "constellation-open-sidebar",
						icon = "list",
						label = "All chats & projects",
						lit = function(): boolean
							return M.drawer_open:get()
						end,
						on_click = function()
							M.toggle_drawer()
						end,
					},
					rail_button {
						id = "constellation-settings",
						icon = "settings",
						label = "Settings",
						on_click = function()
							route.settings()
						end,
					},
				},
			},
		},
	}
end)

return M
