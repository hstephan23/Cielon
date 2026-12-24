-- Horizon starts with the dock alone. The sidebar drawer can also reveal
-- a slim Constellation Rail or pin the full sidebar beside the workspace.

local finish = require("@ds/decoration").glass
local ds = require("@ds")
local Menu = require("@ds/menu")
local ContextMenu = require("@ds/context_menu")
local Icon = require("@ds/icon")
local control = require("@ds/control")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local NavIdentity = require("@app/screens/chat/navigator_identity")
local boundary = require("@app/screens/shell/boundary")
local route = require("@app/screens/shell/route")
local view = require("@app/screens/shell/view")
local sharing = require("@app/screens/shell/sidebar_sharing")
local streamer = require("@app/screens/shell/streamer")
local sidebar_status = require("@app/screens/shell/sidebar_status")
-- The active Navigator must outlive the rail's overflow computation. When a
-- cached feed fills the rail at startup, load the deck before that first read.
local Deck = require("@app/screens/chat/horizon_deck")

local M = {}

M.RAIL_W = 54
M.DRAWER_W = 280

export type SidebarMode = "hidden" | "rail" | "pinned"
M.mode = ui.persist("horizon_sidebar_mode", "hidden" :: SidebarMode)
local sidebar_hidden = ui.shared("shell.sidebar_hidden", false)
sidebar_hidden:set(M.mode:peek() == "hidden")
ui.effect(function()
	sidebar_hidden:set(M.mode:get() == "hidden")
end)
M.pinned = ui.computed(function(): boolean return M.mode:get() == "pinned" end)
M.drawer_open = ui.state("horizon_drawer_open", false)

function M.set_mode(next_mode: SidebarMode)
	if next_mode == "pinned" then view.collapsed:set(false) end
	M.mode:set(next_mode)
	M.drawer_open:set(false)
end

function M.open_drawer()
	if not M.pinned:peek() then
		M.drawer_open:set(true)
	end
end

function M.toggle_drawer()
	if M.pinned:peek() then
		M.set_mode("hidden")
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
	M.set_mode(if M.pinned:peek() then "hidden" else "pinned")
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
	captain_name: string,
	palette: navigator.NavigatorPalette,
	avatar_src: string,
	status: string?,
	active_crew: number,
	project_name: string?,
	project_hue: string?,
	updated: number,
}

type ProjChatEntry = {
	id: string,
	title: string,
	branch: string?,
	status: string?,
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
	recent_chats: { ProjChatEntry },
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

local function avatar_src(c: sessions.Chat): string
	local avatar = if type(c.navigator) == "table" then c.navigator.avatar else nil
	return navigator.avatar_src(if type(avatar) == "string" and avatar ~= "" then avatar else c.navigator_avatar, c.id)
end

local nav_items = ui.computed(function(): { NavEntry }
	local now = sessions.now:get()
	local all_p = now.projects or {}
	local proj_names: { [string]: string } = {}
	local proj_hues: { [string]: string } = {}
	for _, p in all_p do
		local first = oldest_checkout(p, all_p)
		if streamer.project_visible(first.id) then proj_names[p.id] = p.name end
		local l = route.look(first.id)
		proj_hues[p.id] = (l and l.hue) or route.hue(first.id)
	end
	local out: { NavEntry } = {}
	for _, c in now.chats or {} do
		if c.kind == "navigator" and streamer.chat_visible(c.id) and sharing.in_projects(c.id) then
			local st = sidebar_status(c)
			local crew = (c.running_subagents or 0) + (c.working_side_chats or 0)
			table.insert(out, {
				id = c.id,
				title = if type(c.title) == "string" and c.title ~= "" then c.title else "Navigator",
				captain_name = navigator.chat_name(c, c.navigator),
				palette = navigator.chat_palette(c, c.navigator),
				avatar_src = avatar_src(c),
				status = st :: any,
				active_crew = crew,
				project_name = if c.project then proj_names[c.project] else nil,
				project_hue = if c.project then proj_hues[c.project] else nil,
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

local rail_nav_view = ui.computed(function(): { items: { NavEntry }, overflow_items: { NavEntry }, overflow: number }
	local all = nav_items:get()
	if #all <= MAX_RAIL_NAVIGATORS then
		return { items = all, overflow_items = {}, overflow = 0 }
	end
	local s = route.chat:get()
	local active_sid = if s.name == "session" then s.session else nil
	local open_nav = Deck.active_nav_id:get()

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
	local extra: { NavEntry } = {}
	for _, entry in all do
		if not pinned_ids[entry.id] then
			table.insert(extra, entry)
		end
	end
	return { items = pinned, overflow_items = extra, overflow = #extra }
end)

local visible_nav_items = ui.computed(function(): { NavEntry }
	return rail_nav_view:get().items
end)

local overflow_nav_items = ui.computed(function(): { NavEntry }
	return rail_nav_view:get().overflow_items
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
				recent_chats = {},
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
		recent_chats = {},
	}

	for _, c in now.chats or {} do
		if c.kind == "navigator" or not streamer.chat_visible(c.id) or not sharing.in_projects(c.id) then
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
		table.insert(entry.recent_chats, {
			id = c.id,
			title = if type(c.title) == "string" and c.title ~= "" then c.title else "Session",
			branch = if type(c.branch) == "string" and c.branch ~= "" then c.branch else nil,
			status = st :: any,
			updated = u,
		})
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
			table.sort(e.recent_chats, function(a, b)
				return a.updated > b.updated
			end)
			if #e.recent_chats > 12 then
				local trimmed: { ProjChatEntry } = {}
				for i = 1, 12 do
					trimmed[i] = e.recent_chats[i]
				end
				e.recent_chats = trimmed
			end
			table.insert(visible, e)
		end
	end
	table.sort(visible, function(a, b)
		return a.updated > b.updated
	end)
	if loose.count > 0 then
		table.sort(loose.recent_chats, function(a, b)
			return a.updated > b.updated
		end)
		if #loose.recent_chats > 12 then
			local trimmed: { ProjChatEntry } = {}
			for i = 1, 12 do
				trimmed[i] = loose.recent_chats[i]
			end
			loose.recent_chats = trimmed
		end
		table.insert(visible, loose)
	end
	return visible
end)

type RecentEntry = {
	id: string,
	title: string,
	project_name: string?,
	branch: string?,
	status: string?,
	is_navigator: boolean,
	captain_name: string?,
	palette: navigator.NavigatorPalette?,
	avatar_src: string?,
	updated: number,
}

local child_asks = ui.shared("chat.asks", {} :: { [string]: string })

local recent_chats_list = ui.computed(function(): { RecentEntry }
	local now = sessions.now:get()
	local proj_names: { [string]: string } = {}
	for _, p in now.projects or {} do
		if type(p) == "table" and type(p.id) == "string" and streamer.project_visible(p.id) then
			proj_names[p.id] = p.name or "Project"
		end
	end
	local asks = child_asks:get() or {}
	local out: { RecentEntry } = {}
	for _, c in now.chats or {} do
		if type(c) ~= "table" or type(c.id) ~= "string" then
			continue
		end
		if not streamer.chat_visible(c.id) or not sharing.in_projects(c.id) then
			continue
		end
		local is_nav = c.kind == "navigator"
		local st = c.status
		if asks[c.id] == "approval" or asks[c.id] == "input" then
			st = asks[c.id]
		end
		table.insert(out, {
			id = c.id,
			title = if type(c.title) == "string" and c.title ~= "" then c.title else (if is_nav then "Navigator" else "Untitled chat"),
			project_name = if c.project then proj_names[c.project] else nil,
			branch = if type(c.branch) == "string" and c.branch ~= "" then c.branch else nil,
			status = st,
			is_navigator = is_nav,
			captain_name = if is_nav then navigator.chat_name(c, c.navigator) else nil,
			palette = if is_nav then navigator.chat_palette(c, c.navigator) else nil,
			avatar_src = if is_nav then avatar_src(c) else nil,
			updated = if type(c.updated) == "number" then c.updated else 0,
		})
	end
	table.sort(out, function(a, b)
		local function prio(x: RecentEntry): number
			if x.status == "approval" or x.status == "input" then
				return 1
			elseif x.status == "working" or x.status == "connecting" or x.status == "waiting" then
				return 2
			end
			return 3
		end
		local pa, pb = prio(a), prio(b)
		if pa ~= pb then
			return pa < pb
		end
		if a.updated ~= b.updated then
			return a.updated > b.updated
		end
		return a.id < b.id
	end)
	if #out > 14 then
		local trimmed: { RecentEntry } = {}
		for i = 1, 14 do
			trimmed[i] = out[i]
		end
		return trimmed
	end
	return out
end)

local has_recent_alert = ui.computed(function(): string?
	for _, r in recent_chats_list:get() do
		if r.status == "approval" or r.status == "input" then
			return "$zeron.status.approval"
		end
	end
	for _, r in recent_chats_list:get() do
		if r.status == "working" or r.status == "connecting" or r.status == "waiting" then
			return "$zeron.status.working"
		end
	end
	return nil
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

M.recent = recent_chats_list

function M.entry_title(e: NavEntry | RecentEntry): string
	local name = e.captain_name
	return if name and e.title ~= name then `{name} · {e.title}` else e.title
end

-- The rail, overflow and both recent-chat menus share the same live portrait.
function M.portrait(cur: () -> (NavEntry | RecentEntry), size: number): Node
	return ui.image {
		src = function(): string return cur().avatar_src or "" end,
		w = size, h = size, fit = "cover", rounded = "$radius.full", shrink = 0,
		layer_shader = NavIdentity.PORTRAIT_TINT,
		layer_on = function(): boolean
			local palette = cur().palette
			return palette ~= nil and palette.is_custom
		end,
		layer_params = function(): { { number } }
			local palette = cur().palette
			return if palette then NavIdentity.tint_params(palette) else {}
		end,
	}
end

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
		return Deck.active_nav_id:get() == id
	end
	local function tip(): string
		local e = cur()
		local parts = { M.entry_title(e) }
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
	local orb = ui.button {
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
			return M.entry_title(cur())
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
			elseif is_selected() or e.palette.is_custom then
				return ui.raw(e.palette.color, "Navigator portrait accent")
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
			if Deck.active_nav_id:peek() == id and route.chat:peek().name == "session" then
				Deck.toggle_observatory()
			else
				Deck.open_observatory(id, false)
			end
		end,
		M.portrait(cur, 30),
		ui.show(function(): boolean
			return cur().project_hue ~= nil
		end, function(): Node
			return ui.div {
				absolute = true,
				left = ui.raw(1, "project color dot on navigator orb"),
				top = ui.raw(1, "project color dot on navigator orb"),
				w = ui.raw(9, "project dot cutout ring"),
				h = ui.raw(9, "project dot cutout ring"),
				rounded = "$radius.sm",
				bg = rail_surface_bg,
				items = "center",
				justify = "center",
				pointer_events = "none",
				ui.div {
					w = ui.raw(6, "project color badge"),
					h = ui.raw(6, "project color badge"),
					rounded = ui.raw(2, "project badge corner"),
					bg = function(): any
						local h = cur().project_hue
						return if h then ui.raw(h, "project identity hue") else "$accent"
					end,
				},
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
				ui.presence(function(): string
					local e = cur()
					if e.status == "approval" or e.status == "input" then
						return "pulse"
					end
					return "static"
				end, function(kind: string): Node
					if kind == "pulse" then
						return ds.Dot { color = "$zeron.status.approval", size = 6, pulse = true }
					end
					return ui.div {
						w = ui.raw(6, "status jewel dot"),
						h = ui.raw(6, "status jewel dot"),
						rounded = "$radius.full",
						bg = function(): string
							local e = cur()
							return status_color(e.status, e.active_crew) or "$accent"
						end,
					}
				end),
			}
		end),
	}
	return ContextMenu {
		shrink = 0,
		items = function(): { ContextMenu.Entry }
			return {
				{ label = "Open Observatory", icon = "star", on_select = function()
					M.close_drawer()
					Deck.open_observatory(id, false)
				end },
				{ label = "Open Navigator chat", icon = "chat-round-line", on_select = function()
					M.close_drawer()
					Deck.open_chat(id, id)
				end },
				{ label = "Rename & color…", icon = "pen", on_select = function()
					local Control: any = boundary.load("@app/screens/shell/mission_control")
					if Control then Control.edit_navigator(id) end
				end },
			}
		end,
		orb,
	}
end

local ProjectOrb = ui.component(function(props: { first: ProjEntry, row: State<ProjEntry> }): Node
	local first = props.first
	local row = props.row
	local id = first.id
	local proj_open = ui.use_state(false)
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
	local recent_list = ui.computed(function(): { ProjChatEntry }
		return cur().recent_chats
	end)
	local anchor = ui.button {
		id = `constellation-proj-{id}`,
		w = ui.raw(38, "constellation project hit target"),
		h = ui.raw(36, "constellation project hit target"),
		shrink = 0,
		relative = true,
		items = "center",
		justify = "center",
		rounded = "$radius.lg",
		cursor = "pointer",
		expanded = proj_open,
		label = function(): string
			return cur().name
		end,
		tooltip = ds.Tooltip { tip },
		tooltip_placement = { side = "right", align = "center", offset = 6 },
		bg = function(): string
			if proj_open:get() then
				return "$zeron.tone.accent.wash"
			end
			return if is_active() then "$zeron.selected.flat.bg" else "#00000000"
		end,
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		on_click = function()
			proj_open:set(not proj_open:peek())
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
	local function project_popover_body(): Node
		return ui.column {
			w_full = true,
			gap = "$space.1",
			p = "$space.1",
			ui.text {
				function(): string
					local e = cur()
					return `{e.name} · {e.count} {if e.count == 1 then "chat" else "chats"}`
				end,
				literal = true,
				px = "$space.2",
				pt = "$space.1",
				text_size = ui.raw(10, "project switcher popover heading"),
				weight = "$font.weight.semibold",
				color = "$text.tertiary",
				truncate = true,
			},
			ui.scroll {
				w_full = true,
				max_h = ui.raw(240, "bounded recent project chats"),
				overscroll = "contain",
				ui.each(recent_list, function(ch: ProjChatEntry, _i: number, ch_row: State<ProjChatEntry>): Node
					local function c(): ProjChatEntry
						return ch_row:get() or ch
					end
					return ui.button {
						id = `constellation-proj-chat-{ch.id}`,
						w_full = true,
						px = "$space.2",
						py = "$space.1",
						gap = "$space.2",
						items = "center",
						rounded = "$radius.md",
						cursor = "pointer",
						bg = function(): string
							local rc = route.chat:get()
							return if rc.name == "session" and rc.session == ch.id then "$zeron.selected.flat.bg" else "#00000000"
						end,
						hover = { bg = "$hover" },
						active = { bg = "$pressed" },
						focus = control.ring,
						on_click = function()
							proj_open:set(false)
							M.close_drawer()
							route.open_session(ch.id)
						end,
						ui.div {
							w = ui.raw(6, "project chat status dot"),
							h = ui.raw(6, "project chat status dot"),
							shrink = 0,
							rounded = "$radius.full",
							bg = function(): string
								return status_color(c().status, 0) or "$border"
							end,
						},
						ui.column {
							grow = 1,
							min_w = 0,
							ds.FadeText {
								function(): string
									return c().title
								end,
								w_full = true,
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$text.primary",
							},
							ui.show(function(): boolean
								return c().branch ~= nil
							end, function(): Node
								return ui.text {
									function(): string
										return c().branch or ""
									end,
									literal = true,
									text_size = ui.raw(10, "project chat branch"),
									color = "$text.tertiary",
									truncate = true,
								}
							end),
						},
					}
				end, {
					key = function(ch: ProjChatEntry): string
						return ch.id
					end,
					w_full = true,
					gap = "$zeron.list.gap",
				}),
			},
			Menu.Rule {},
			Menu.Row {
				id = `constellation-proj-new-{id}`,
				icon = "pen-new-square",
				label = if id == NO_PROJECT then "New chat" else "New chat in project",
				on_click = function()
					proj_open:set(false)
					navigator.new_kind:set("standard")
					route.new_chat(if id == NO_PROJECT then nil else id)
				end,
			},
			Menu.Row {
				id = `constellation-proj-sidebar-{id}`,
				icon = "list",
				label = "Open full sidebar",
				on_click = function()
					proj_open:set(false)
					M.open_drawer()
				end,
			},
		}
	end
	return ui.popover(Menu.panel {
		id = `constellation-proj-popover-{id}`,
		open = proj_open,
		anchor = anchor,
		placement = { side = "right", align = "center", offset = 8 },
		w = ui.raw(244, "project quick switcher popover width"),
		p = "$space.1",
		build = project_popover_body,
	})
end)

M.Rail = ui.component(function(props: { top: (() -> number)?, hidden: (() -> boolean)? }): Node
	local function top_h(): number
		return if props.top then props.top() else ds.TitleBar.bar_height()
	end
	local on_home = ui.computed(function(): boolean
		return route.current:get().name == "home"
	end)
	local overflow_open = ui.use_state(false)
	local recent_open = ui.use_state(false)
	local recent_anchor = ui.button {
		id = "constellation-recent-chats",
		w = ui.raw(34, "constellation recent chats trigger"),
		h = ui.raw(34, "constellation recent chats trigger"),
		shrink = 0,
		relative = true,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		cursor = "pointer",
		expanded = recent_open,
		label = "Recent chats",
		tooltip = "Recent & active chats",
		tooltip_placement = { side = "right", align = "center", offset = 6 },
		bg = function(): string
			return if recent_open:get() then "$zeron.tone.accent.wash" else "#00000000"
		end,
		color = function(): string
			return if recent_open:get() then "$accent" else "$text.secondary"
		end,
		hover = { bg = "$hover", color = "$text.primary" },
		active = { bg = "$pressed" },
		focus = control.ring,
		on_click = function()
			recent_open:set(not recent_open:peek())
		end,
		ds.Icon { name = "chat-round-line", size = 16, glyph_stroke = true },
		ui.show(function(): boolean
			return has_recent_alert:get() ~= nil
		end, function(): Node
			return ui.div {
				absolute = true,
				right = ui.raw(4, "recent chats status dot"),
				top = ui.raw(4, "recent chats status dot"),
				w = ui.raw(6, "recent chats status dot size"),
				h = ui.raw(6, "recent chats status dot size"),
				rounded = "$radius.full",
				bg = function(): string
					return has_recent_alert:get() or "$accent"
				end,
				pointer_events = "none",
			}
		end),
	}
	local function recent_popover_body(): Node
		return ui.column {
			w_full = true,
			gap = "$space.1",
			p = "$space.1",
			ui.text {
				"Recent & active chats",
				literal = true,
				px = "$space.2",
				pt = "$space.1",
				text_size = ui.raw(10, "recent chats popover heading"),
				weight = "$font.weight.semibold",
				color = "$text.tertiary",
			},
			ui.scroll {
				w_full = true,
				max_h = ui.raw(320, "bounded recent chats list"),
				overscroll = "contain",
				ui.each(recent_chats_list, function(item: RecentEntry, _i: number, row: State<RecentEntry>): Node
					local function cur(): RecentEntry
						return row:get() or item
					end
					return ui.button {
						id = `constellation-recent-{item.id}`,
						w_full = true,
						px = "$space.2",
						py = "$space.1",
						gap = "$space.2",
						items = "center",
						rounded = "$radius.md",
						cursor = "pointer",
						bg = function(): string
							local rc = route.chat:get()
							return if rc.name == "session" and rc.session == item.id then "$zeron.selected.flat.bg" else "#00000000"
						end,
						hover = { bg = "$hover" },
						active = { bg = "$pressed" },
						focus = control.ring,
						on_click = function()
							local e = row:peek() or item
							recent_open:set(false)
							M.close_drawer()
							if e.is_navigator then
								Deck.open_observatory(e.id, false)
								return
							end
							route.open_session(e.id)
						end,
						ui.presence(function(): string
							local e = cur()
							return if e.is_navigator and e.avatar_src then e.avatar_src else ""
						end, function(src: string): Node
							if src ~= "" then
								return M.portrait(cur, 18)
							end
							return ui.div {
								w = ui.raw(6, "recent chat status dot"),
								h = ui.raw(6, "recent chat status dot"),
								shrink = 0,
								rounded = "$radius.full",
								bg = function(): string
									return status_color(cur().status, 0) or "$border"
								end,
							}
						end),
						ui.column {
							grow = 1,
							min_w = 0,
							ds.FadeText {
								function(): string
									return M.entry_title(cur())
								end,
								w_full = true,
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$text.primary",
							},
							ui.show(function(): boolean
								local e = cur()
								return (e.project_name ~= nil and e.project_name ~= "") or e.branch ~= nil
							end, function(): Node
								return ui.text {
									function(): string
										local e = cur()
										if e.project_name and e.branch then
											return `{e.project_name} · {e.branch}`
										end
										return e.project_name or e.branch or ""
									end,
									literal = true,
									text_size = ui.raw(10, "recent chat project/branch metadata"),
									color = "$text.tertiary",
									truncate = true,
								}
							end),
						},
					}
				end, {
					key = function(item: RecentEntry): string
						return item.id
					end,
					w_full = true,
					gap = "$zeron.list.gap",
				}),
			},
			Menu.Rule {},
			Menu.Row {
				id = "constellation-recent-sidebar",
				icon = "list",
				label = "Open full sidebar",
				on_click = function()
					recent_open:set(false)
					M.open_drawer()
				end,
			},
		}
	end
	local overflow_anchor = ui.button {
		id = "constellation-nav-overflow",
		w = ui.raw(34, "constellation navigator overflow pill"),
		h = ui.raw(22, "constellation navigator overflow pill"),
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		cursor = "pointer",
		bg = function(): string
			return if overflow_open:get() then "$zeron.tone.accent.wash" else "$zeron.selected.flat.bg"
		end,
		border = 1,
		border_color = function(): string
			return if overflow_open:get() then "$accent" else "$border.subtle"
		end,
		color = function(): string
			return if overflow_open:get() then "$text.primary" else "$text.secondary"
		end,
		hover = { bg = "$hover", color = "$text.primary" },
		active = { bg = "$pressed" },
		focus = control.ring,
		expanded = overflow_open,
		label = function(): string
			return `{nav_overflow_count:get()} more Navigators`
		end,
		tooltip = ds.Tooltip {
			function(): string
				local n = nav_overflow_count:get()
				return `{n} more {if n == 1 then "Navigator" else "Navigators"}`
			end,
		},
		tooltip_placement = { side = "right", align = "center", offset = 6 },
		on_click = function()
			overflow_open:set(not overflow_open:peek())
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
	}
	local function overflow_popover_body(): Node
		return ui.column {
			w_full = true,
			gap = "$space.1",
			p = "$space.1",
			ui.text {
				"MORE NAVIGATORS",
				literal = true,
				px = "$space.2",
				pt = "$space.1",
				text_size = ui.raw(10, "overflow navigator popover heading"),
				weight = "$font.weight.semibold",
				color = "$text.tertiary",
			},
			ui.scroll {
				w_full = true,
				max_h = ui.raw(260, "bounded overflow navigators list"),
				overscroll = "contain",
				ui.each(overflow_nav_items, function(item: NavEntry, _i: number, row: State<NavEntry>): Node
					local function cur(): NavEntry
						return row:get() or item
					end
					return ui.button {
						id = `constellation-overflow-nav-{item.id}`,
						w_full = true,
						px = "$space.2",
						py = "$space.1",
						gap = "$space.2",
						items = "center",
						rounded = "$radius.md",
						cursor = "pointer",
						bg = "#00000000",
						hover = { bg = "$hover" },
						active = { bg = "$pressed" },
						focus = control.ring,
						on_click = function()
							overflow_open:set(false)
							M.close_drawer()
							route.open_session(item.id)
						end,
						M.portrait(cur, 22),
						ui.column {
							grow = 1,
							min_w = 0,
							ds.FadeText {
								function(): string
									return M.entry_title(cur())
								end,
								w_full = true,
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$text.primary",
							},
							ui.text {
								function(): string
									local e = cur()
									local parts: { string } = {}
									if e.project_name and e.project_name ~= "" then
										table.insert(parts, e.project_name)
									end
									if e.active_crew > 0 then
										table.insert(parts, `{e.active_crew} active`)
									elseif e.status == "done" then
										table.insert(parts, "Landed")
									end
									return table.concat(parts, " · ")
								end,
								literal = true,
								text_size = ui.raw(10, "overflow navigator metadata"),
								color = "$text.tertiary",
								truncate = true,
							},
						},
					}
				end, {
					key = function(item: NavEntry): string
						return item.id
					end,
					w_full = true,
					gap = "$zeron.list.gap",
				}),
			},
			Menu.Rule {},
			Menu.Row {
				id = "constellation-overflow-sidebar",
				icon = "list",
				label = "Open full sidebar",
				on_click = function()
					overflow_open:set(false)
					M.open_drawer()
				end,
			},
		}
	end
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
		pb = ui.raw(5, "align with the workspace bottom inset"),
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
						id = "constellation-mission-control",
						icon = "widget",
						label = "Mission Control",
						lit = function(): boolean
							return on_home:get() and route.home_view:get() == "overview"
						end,
						on_click = function()
							M.close_drawer()
							route.overview()
						end,
					},
					rail_button {
						id = "constellation-new-chat",
						icon = "pen-new-square",
						label = "New chat",
						lit = function(): boolean
							return on_home:get() and route.home_view:get() ~= "overview" and navigator.new_kind:get() ~= "navigator"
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
							return on_home:get() and route.home_view:get() ~= "overview" and navigator.new_kind:get() == "navigator"
						end,
						tone_accent = function(): boolean
							return on_home:get() and route.home_view:get() ~= "overview" and navigator.new_kind:get() == "navigator"
						end,
						on_click = function()
							navigator.new_kind:set("navigator")
							route.new_chat(nil)
						end,
					},
					ui.popover(Menu.panel {
						id = "constellation-recent-popover",
						open = recent_open,
						anchor = recent_anchor,
						placement = { side = "right", align = "start", offset = 8 },
						w = ui.raw(276, "constellation recent chats popover width"),
						p = "$space.1",
						build = recent_popover_body,
					}),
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
							end, ui.popover(Menu.panel {
								id = "constellation-nav-popover",
								open = overflow_open,
								anchor = overflow_anchor,
								placement = { side = "right", align = "center", offset = 8 },
								w = ui.raw(248, "navigator quick switcher popover width"),
								p = "$space.1",
								build = overflow_popover_body,
							})),
						}),
						ui.show(function(): boolean
							return #nav_items:get() > 0 and #project_items:get() > 0
						end, ui.div { w = ui.raw(18, "divider between navigators and projects"), h = 1, shrink = 0, bg = "$border.subtle" }),
						ui.show(function(): boolean
							return #project_items:get() > 0
						end, ui.each(project_items, function(item: ProjEntry, _i: number, row: State<ProjEntry>): Node
							return ProjectOrb { first = item, row = row }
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
