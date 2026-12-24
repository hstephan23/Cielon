-- Streamer Mode: clean-room privacy mode for live demos and screen sharing.
-- Hides non-visible chats/projects everywhere, masks personal identity/paths/devices,
-- suppresses notifications/toasts/chimes/costs/multiplayer from hidden contexts,
-- and gates sensitive Settings screens.

local ds = require("@ds")
local Menu = require("@ds/menu")
local PrivateText = require("@ds/private_text")
local redact = require("@ds/redact")
local toast = require("@ds/toast")
local locale = require("@ds/locale")
local sessions = require("@account/sessions")
local boundary = require("@app/screens/shell/boundary")
local host = require("@app/screens/settings/host")

local M = {}

-- Persisted state: survives app restarts so restarting mid-stream never flashes private chats.
M.active = ui.persist("streamer_mode_active", false)
M.hide_indicator = ui.persist("streamer_mode_hide_indicator", false)
M.allowed_chats = ui.persist("streamer_mode_allowed_chats", {} :: { [string]: boolean })
M.allowed_projects = ui.persist("streamer_mode_allowed_projects", {} :: { [string]: boolean })
-- Chats/projects visible for the current Streamer Mode session (open at activation + created while active).
-- Persisted while active so restarts preserve the exact stage; cleared when Streamer Mode is turned off.
M.session_chats = ui.persist("streamer_mode_session_chats", {} :: { [string]: boolean })
M.session_projects = ui.persist("streamer_mode_session_projects", {} :: { [string]: boolean })

M.confirm_off_open = ui.state("streamer_confirm_off_open", false)

-- Sensitive Settings pages hidden from nav, search, and content while Streamer Mode is active.
M.HIDDEN_SETTINGS_PAGES = {
	profile = true,
	account = true,
	billing = true,
	members = true,
	devices = true,
	organization = true,
	org_catalog = true,
	mcp = true,
	cloud = true,
	usage = true,
	archived = true,
	notifications = true,
	providers = true,
	projects = true,
	browser_history = true,
	appshots = true,
} :: { [string]: boolean }

-- Keep low-level @ds flags and engine ui-settings.json synchronized with M.active.
local last_synced_engine: boolean? = nil
ui.effect(function()
	local on = M.active:get()
	if PrivateText.forced:peek() ~= on then
		PrivateText.forced:set(on)
	end
	if redact.active:peek() ~= on then
		redact.active:set(on)
	end
	if on then
		toast.clear_unsafe()
	end
	if last_synced_engine ~= on then
		last_synced_engine = on
		pcall(function()
			host.call("streamer.set", on):after(function() end, function() end)
		end)
	end
end)

-- Track known chat IDs so brand-new chats created while Streamer Mode is ON are auto-included,
-- without accidentally exposing existing chats on a cold restart while Streamer Mode is already ON.
local known_initialized = false
local known_chat_ids: { [string]: boolean } = {}

local function parent_map(now: sessions.Now): { [string]: string }
	local out: { [string]: string } = {}
	for parent_id, kids in now.children or {} do
		for _, child in kids do
			out[child.id] = parent_id
		end
	end
	return out
end

local function repo_siblings(project_id: string, projects: { sessions.Project }): { string }
	local repo: string? = nil
	for _, p in projects do
		if p.id == project_id and type(p.repository) == "string" and p.repository ~= "" then
			repo = p.repository
			break
		end
	end
	if not repo then
		return { project_id }
	end
	local ids: { string } = {}
	for _, p in projects do
		if p.id == project_id or p.repository == repo then
			table.insert(ids, p.id)
		end
	end
	return ids
end

local function add_session_chat(id: string?, project_id: string?)
	if type(id) ~= "string" or id == "" then
		return
	end
	if M.session_chats:peek()[id] ~= true then
		M.session_chats:set_key(id, true)
	end
	if type(project_id) == "string" and project_id ~= "" and project_id ~= "none" then
		local now = sessions.now:peek()
		for _, pid in repo_siblings(project_id, now.projects) do
			if M.session_projects:peek()[pid] ~= true then
				M.session_projects:set_key(pid, true)
			end
		end
	end
end

local function chat_project_of(id: string, now: sessions.Now): string?
	for _, c in now.chats do
		if c.id == id then
			return c.project
		end
	end
	for _, c in now.archived or {} do
		if c.id == id then
			return c.project
		end
	end
	return nil
end

ui.effect(function()
	local now = sessions.now:get()
	if now.state ~= "ready" then
		return
	end
	local on = M.active:get()
	if not known_initialized then
		known_initialized = true
		for _, c in now.chats do
			known_chat_ids[c.id] = true
		end
		return
	end
	for _, c in now.chats do
		if not known_chat_ids[c.id] then
			known_chat_ids[c.id] = true
			if on then
				add_session_chat(c.id, c.project)
			end
		end
	end
end)

function M.mark_created(chat_id: string?, project_id: string?)
	if type(chat_id) ~= "string" or chat_id == "" then
		return
	end
	known_chat_ids[chat_id] = true
	if M.active:peek() then
		add_session_chat(chat_id, project_id)
	end
end

local function chat_visible_in(
	id: string?,
	allowed: { [string]: boolean },
	session: { [string]: boolean },
	now: sessions.Now
): boolean
	if type(id) ~= "string" or id == "" then
		return false
	end
	if allowed[id] == true or session[id] == true then
		return true
	end
	local parents = parent_map(now)
	local cur = parents[id]
	local hops = 0
	while cur and hops < 8 do
		if allowed[cur] == true or session[cur] == true then
			return true
		end
		cur = parents[cur]
		hops += 1
	end
	return false
end

function M.chat_visible(id: string?): boolean
	if not M.active:get() then
		return true
	end
	return chat_visible_in(id, M.allowed_chats:get(), M.session_chats:get(), sessions.now:get())
end

function M.chat_visible_peek(id: string?): boolean
	if not M.active:peek() then
		return true
	end
	return chat_visible_in(id, M.allowed_chats:peek(), M.session_chats:peek(), sessions.now:peek())
end

local function project_visible_in(
	id: string?,
	allowed: { [string]: boolean },
	session: { [string]: boolean },
	projects: { sessions.Project }
): boolean
	if type(id) ~= "string" or id == "" or id == "none" then
		return false
	end
	if allowed[id] == true or session[id] == true then
		return true
	end
	for _, pid in repo_siblings(id, projects) do
		if allowed[pid] == true or session[pid] == true then
			return true
		end
	end
	return false
end

function M.project_visible(id: string?): boolean
	if not M.active:get() then
		return true
	end
	return project_visible_in(id, M.allowed_projects:get(), M.session_projects:get(), sessions.now:get().projects)
end

function M.project_visible_peek(id: string?): boolean
	if not M.active:peek() then
		return true
	end
	return project_visible_in(id, M.allowed_projects:peek(), M.session_projects:peek(), sessions.now:peek().projects)
end

function M.settings_page_hidden(id: string?): boolean
	if not M.active:get() or type(id) ~= "string" then
		return false
	end
	return M.HIDDEN_SETTINGS_PAGES[id] == true
end

function M.settings_page_hidden_peek(id: string?): boolean
	if not M.active:peek() or type(id) ~= "string" then
		return false
	end
	return M.HIDDEN_SETTINGS_PAGES[id] == true
end

function M.is_chat_allowlisted(id: string?): boolean
	if type(id) ~= "string" or id == "" then
		return false
	end
	return M.allowed_chats:get()[id] == true
end

function M.is_chat_allowlisted_peek(id: string?): boolean
	if type(id) ~= "string" or id == "" then
		return false
	end
	return M.allowed_chats:peek()[id] == true
end

function M.toggle_chat_allowlist(id: string)
	if id == "" then
		return
	end
	local on = M.allowed_chats:peek()[id] == true
	M.allowed_chats:set_key(id, if on then nil :: any else true)
	if not on then
		-- Ensure its parent project header is visible when viewing during Streamer Mode.
		local project = chat_project_of(id, sessions.now:peek())
		if project and M.active:peek() then
			add_session_chat(id, project)
		end
	end
end

function M.is_project_allowlisted(id: string?): boolean
	if type(id) ~= "string" or id == "" then
		return false
	end
	local allowed = M.allowed_projects:get()
	if allowed[id] == true then
		return true
	end
	for _, pid in repo_siblings(id, sessions.now:get().projects) do
		if allowed[pid] == true then
			return true
		end
	end
	return false
end

function M.is_project_allowlisted_peek(id: string?): boolean
	if type(id) ~= "string" or id == "" then
		return false
	end
	local allowed = M.allowed_projects:peek()
	if allowed[id] == true then
		return true
	end
	for _, pid in repo_siblings(id, sessions.now:peek().projects) do
		if allowed[pid] == true then
			return true
		end
	end
	return false
end

function M.toggle_project_allowlist(id: string)
	if id == "" then
		return
	end
	local on = M.is_project_allowlisted_peek(id)
	local siblings = repo_siblings(id, sessions.now:peek().projects)
	for _, pid in siblings do
		M.allowed_projects:set_key(pid, if on then nil :: any else true)
	end
end

function M.allowlist_counts(): (number, number)
	local projects, chats = 0, 0
	for _, v in M.allowed_projects:get() do
		if v == true then
			projects += 1
		end
	end
	for _, v in M.allowed_chats:get() do
		if v == true then
			chats += 1
		end
	end
	return projects, chats
end

function M.clear_allowlist()
	M.allowed_chats:set({})
	M.allowed_projects:set({})
end

local function collect_leaves(node: any, out: { string })
	if type(node) ~= "table" then
		return
	end
	if node.kind == "leaf" and type(node.id) == "string" and node.id ~= "" then
		table.insert(out, node.id)
		return
	end
	for _, child in node.children or {} do
		collect_leaves(child, out)
	end
end

function M.enable()
	if M.active:peek() then
		return
	end
	local now = sessions.now:peek()
	known_initialized = true
	for _, c in now.chats do
		known_chat_ids[c.id] = true
	end

	-- Snapshot currently open chat(s), including active split panes, plus their parent project(s).
	local open_ids: { string } = {}
	local route: any = boundary.load("@app/screens/shell/route")
	if route then
		local cur = route.current:peek()
		if cur and cur.name == "session" and type(cur.session) == "string" and cur.session ~= "" then
			table.insert(open_ids, cur.session)
		end
		local chat = route.chat:peek()
		if chat and chat.name == "session" and type(chat.session) == "string" and chat.session ~= "" then
			if not table.find(open_ids, chat.session) then
				table.insert(open_ids, chat.session)
			end
		end
		if chat and chat.name == "home" and type(chat.project) == "string" and chat.project ~= "" and chat.project ~= "none" then
			for _, pid in repo_siblings(chat.project, now.projects) do
				M.session_projects:set_key(pid, true)
			end
		end
	end
	local split: any = boundary.load("@app/screens/shell/split")
	if split and split.shown then
		local shown = split.shown:peek()
		if shown then
			collect_leaves(shown, open_ids)
		end
	end

	ui.batch(function()
		local next_chats: { [string]: boolean } = {}
		local next_projects: { [string]: boolean } = {}
		for _, id in open_ids do
			next_chats[id] = true
			local proj = chat_project_of(id, now)
			if proj and proj ~= "" and proj ~= "none" then
				for _, pid in repo_siblings(proj, now.projects) do
					next_projects[pid] = true
				end
			end
		end
		-- Preserve any home project already captured above
		for pid, on in M.session_projects:peek() do
			if on then
				next_projects[pid] = true
			end
		end
		M.session_chats:set(next_chats)
		M.session_projects:set(next_projects)

		-- Close popovers/modals that might reveal hidden chats or orgs.
		local view: any = boundary.load("@app/screens/shell/view")
		if view and view.palette then
			view.palette:set(false)
		end
		local inbox: any = boundary.load("@app/screens/shell/inbox")
		if inbox and inbox.close then
			inbox.close()
		end
		local follow: any = boundary.load("@app/screens/chat/follow")
		if follow and follow.stop then
			follow.stop("streamer")
		end
		local comparison: any = boundary.load("@app/screens/chat/comparison")
		if comparison and comparison.close then
			comparison.close()
		end
		M.active:set(true)
	end)
end

function M.request_disable()
	if not M.active:peek() then
		return
	end
	M.confirm_off_open:set(true)
end

function M.disable()
	ui.batch(function()
		M.confirm_off_open:set(false)
		M.active:set(false)
		M.session_chats:set({})
		M.session_projects:set({})
	end)
end

function M.toggle()
	if M.active:peek() then
		M.request_disable()
	else
		M.enable()
	end
end

-- Check whether a route path (e.g. "/session/abc", "/orbit/abc", or "/settings/profile") is safe to visit in Streamer Mode.
function M.route_path_allowed(path: string): boolean
	if not M.active:peek() then
		return true
	end
	local sid = string.match(path, "^/session/([^/]+)$") or string.match(path, "^/orbit/([^/]+)$")
	if sid then
		return M.chat_visible_peek(sid)
	end
	local page = string.match(path, "^/settings/([^/]+)$")
	if page then
		return not M.settings_page_hidden_peek(page)
	end
	return true
end

function M.ConfirmDialog(): Node
	return ds.Dialog {
		open = M.confirm_off_open,
		title = ui.t("streamer.confirm_off.title") :: any,
		body = ui.t("streamer.confirm_off.body") :: any,
		icon = "eye",
		tone = "danger",
		size = "sm",
		confirm = {
			id = "streamer-confirm-off",
			label = ui.t("streamer.confirm_off.confirm") :: any,
			on_click = function()
				M.disable()
			end,
		},
		cancel = ui.t("common.cancel") :: any,
	}
end

local IndicatorInner = ui.component(function(): Node
	local menu_open = ui.use_state(false)
	local function current_session(): string?
		local route: any = boundary.load("@app/screens/shell/route")
		if not route then
			return nil
		end
		local cur = route.current:get()
		return if cur and cur.name == "session" then cur.session else nil
	end
	local trigger = ui.button {
		id = "titlebar-streamer-pill",
		label = ui.t("streamer.indicator.label"),
		h = 24,
		px = "$space.2",
		gap = "$space.1",
		items = "center",
		rounded = "$radius.full",
		bg = "$zeron.tone.accent.wash",
		hover = { bg = "$zeron.tone.accent.edge" },
		border = 1,
		border_color = "$zeron.tone.accent.edge",
		color = "$zeron.tone.accent.ink",
		cursor = "pointer",
		pointer_events = "auto",
		on_click = function()
			menu_open:set(not menu_open:peek())
		end,
		ds.Icon { name = "eye-closed", size = 12 },
		ui.text {
			ui.t("streamer.indicator.short"),
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
			color = "$zeron.tone.accent.ink",
		},
	}
	local menu = ui.menu(Menu.panel {
		open = menu_open,
		anchor = trigger,
		placement = { side = "bottom", align = "end", offset = 4 },
		w = 244,
		ui.show(function(): boolean
			return current_session() ~= nil
		end, function(): Node
			return Menu.Row {
				id = "streamer-menu-toggle-chat",
				icon = function(): any
					local sid = current_session()
					return if sid and M.is_chat_allowlisted(sid) then "eye-closed" else "eye"
				end,
				label = function(): string
					local sid = current_session()
					return if sid and M.is_chat_allowlisted(sid)
						then locale.s("streamer.menu.remove_chat")
						else locale.s("streamer.menu.keep_chat")
				end,
				on_click = function()
					local sid = current_session()
					menu_open:set(false)
					if sid then
						M.toggle_chat_allowlist(sid)
					end
				end,
			}
		end),
		Menu.Row {
			id = "streamer-menu-hide-indicator",
			icon = "eye-closed",
			label = function(): string
				return locale.s("streamer.menu.hide_indicator")
			end,
			on_click = function()
				menu_open:set(false)
				M.hide_indicator:set(true)
			end,
		},
		Menu.Row {
			id = "streamer-menu-settings",
			icon = "settings-minimalistic",
			label = function(): string
				return locale.s("streamer.menu.settings")
			end,
			on_click = function()
				menu_open:set(false)
				local general: any = boundary.load("@app/screens/settings/general")
				if general and general.tab then
					general.tab:set("privacy")
				end
				local route: any = boundary.load("@app/screens/shell/route")
				if route then
					route.settings("general")
				end
			end,
		},
		Menu.Rule(),
		Menu.Row {
			id = "streamer-menu-turn-off",
			icon = "eye",
			danger = true,
			label = function(): string
				return locale.s("streamer.menu.turn_off")
			end,
			on_click = function()
				menu_open:set(false)
				M.request_disable()
			end,
		},
	})
	return menu
end)

function M.Indicator(): Node
	return ui.show(function(): boolean
		return M.active:get() and not M.hide_indicator:get()
	end, function(): Node
		return IndicatorInner()
	end)
end

return M
