-- Where the main window is: a new chat (`home`), a session (`session/:id`) or a page of settings (`settings/:page`), in one `ui.router` with the history behind an

local sessions = require("@account/sessions")
local multiplayer = require("@account/multiplayer")
local auth = require("@account/auth")
local look = require("@app/screens/shell/project_look")
local streamer = require("@app/screens/shell/streamer")

local M = {}

export type Current = { name: string, project: string?, session: string?, page: string?, plugin: string?, orbit: boolean? }
export type Project = { id: string, device: string?, path: string?, name: string? }
export type Session = { id: string, device: string?, cwd: string?, title: string?, project: string? }
export type Choice = { value: string, label: string, hue: string?, src: string?, emoji: string?, project: string? }

local ROUTES = {
	home = "/",
	session = "/session/:id",
	orbit = "/orbit/:id",
	settings = "/settings/:page",
	plugin = "/plugin/:plugin/:page",
}
type Route = { name: string, params: { [string]: string }, path: string }
local router: any = nil
local made = ui.state("shell_route_made", 0)

local function parse(path: string): Route
	local id = string.match(path, "^/session/([^/]+)$")
	if id then
		return { name = "session", params = { id = id }, path = path }
	end
	local orbit_id = string.match(path, "^/orbit/([^/]+)$")
	if orbit_id then
		return { name = "orbit", params = { id = orbit_id }, path = path }
	end
	local page = string.match(path, "^/settings/([^/]+)$")
	if page then
		return { name = "settings", params = { page = page }, path = path }
	end
	local plugin, ppage = string.match(path, "^/plugin/([^/]+)/([^/]+)$")
	if plugin then
		return { name = "plugin", params = { plugin = plugin, page = ppage }, path = path }
	end
	return { name = "home", params = {}, path = "/" }
end
local last = ui.persist("shell_last_route", nil :: string?)
local function saved(): string?
	local p = last:peek()
	if type(p) ~= "string" then
		return nil
	end
	local r = parse(p)
	return if r.name == "settings" then nil else r.path
end
local start = ui.state("shell_launch_start", saved() or "")
local kept = ui.state("shell_route_path", if start:peek() ~= "" then start:peek() else "/")
local function here(): Route
	made:get()
	return if router then router.route:get() else parse(kept:get())
end
local function at(): Route
	return if router then router.route:peek() else parse(kept:peek())
end
type History = { entries: { string }, at: number }
local history = ui.state("shell_route_history", { entries = { kept:peek() }, at = 1 } :: History)
local HISTORY_MAX = 100
local replaying = false
local last_from_history = false

local function build_path(name: string, params: { [string]: string }?): string
	local path = (ROUTES :: any)[name] :: string
	for k, v in params or {} do
		path = string.gsub(path, `:{k}`, v)
	end
	return path
end

local function record_history(path: string, replace: boolean?)
	local h = history:peek()
	local entries, idx = table.clone(h.entries), h.at
	if replace then
		if #entries == 0 then
			entries, idx = { path }, 1
		else
			entries[idx] = path
		end
	else
		for i = #entries, idx + 1, -1 do
			table.remove(entries, i)
		end
		table.insert(entries, path)
		idx = #entries
		while #entries > HISTORY_MAX do
			table.remove(entries, 1)
			idx -= 1
		end
	end
	history:set({ entries = entries, at = idx })
end

function M.from_history(): boolean
	return last_from_history
end

local function go(name: string, params: { [string]: string }?, replace: boolean?)
	local path = build_path(name, params)
	last_from_history = false
	if router then
		record_history(path, replace)
		if replace then
			router.replace(name, params)
		else
			router.navigate(name, params)
		end
		return
	end
	kept:set(path)
end

function M.make()
	local h = history:peek()
	local entries = h.entries
	if #entries == 0 or entries[h.at] ~= kept:peek() then
		entries, h = { kept:peek() }, { entries = { kept:peek() }, at = 1 }
		history:set(h)
	end
	router = ui.router {
		routes = ROUTES,
		initial = entries[1],
		scheme = "cielon",
		history = math.huge,
	}
	replaying = true
	ui.batch(function()
		for i = 2, #entries do
			router.open(entries[i])
		end
		for _ = h.at + 1, #entries do
			router.back()
		end
	end)
	replaying = false
	last_from_history = false
	made:set(made:peek() + 1)
end
ui.effect(function()
	local path = here().path
	if not router or replaying then
		return
	end
	local h = history:peek()
	local entries, idx = table.clone(h.entries), h.at
	if entries[idx] == path then
		return
	end
	local can_step_back = idx > 1 and entries[idx - 1] == path and router.can_forward:peek()
	local can_step_forward = idx < #entries
		and entries[idx + 1] == path
		and router.can_back:peek()
		and (idx + 1 == #entries or router.can_forward:peek())
	if can_step_back and (not can_step_forward or not router.can_back:peek()) then
		idx -= 1
		last_from_history = true
	elseif can_step_forward then
		idx += 1
		last_from_history = true
	elseif can_step_back then
		idx -= 1
		last_from_history = true
	else
		last_from_history = router.can_forward:peek()
		for i = #entries, idx + 1, -1 do
			table.remove(entries, i)
		end
		table.insert(entries, path)
		idx = #entries
		while #entries > HISTORY_MAX do
			table.remove(entries, 1)
			idx -= 1
		end
	end
	history:set({ entries = entries, at = idx })
end)
ui.effect(function()
	local path = here().path
	if kept:peek() ~= path then
		kept:set(path)
	end
end)
local function back_steps(h: History): number?
	if not streamer.active:get() then
		return if h.at > 1 then 1 else nil
	end
	for i = h.at - 1, 1, -1 do
		if streamer.route_path_allowed(h.entries[i]) then
			return h.at - i
		end
	end
	return nil
end
local function forward_steps(h: History): number?
	if not streamer.active:get() then
		return if h.at < #h.entries then 1 else nil
	end
	for i = h.at + 1, #h.entries do
		if streamer.route_path_allowed(h.entries[i]) then
			return i - h.at
		end
	end
	return nil
end

function M.can_back(): boolean
	made:get()
	if router == nil or not router.can_back:get() then
		return false
	end
	if not streamer.active:get() then
		return true
	end
	return back_steps(history:get()) ~= nil
end
function M.can_forward(): boolean
	made:get()
	if router == nil or not router.can_forward:get() then
		return false
	end
	if not streamer.active:get() then
		return true
	end
	return forward_steps(history:get()) ~= nil
end

local chosen = ui.persist("shell_project", nil :: string?)

local function same(a: any, b: any): boolean
	if type(a) ~= "table" or type(b) ~= "table" then
		return a == b
	end
	for k, v in a do
		if not same(v, b[k]) then
			return false
		end
	end
	for k in b do
		if a[k] == nil then
			return false
		end
	end
	return true
end
local function steady<T>(f: () -> T): any
	local last: any = nil
	return ui.computed(function(): T
		local next = f()
		if last ~= nil and same(last, next) then
			return last
		end
		last = next
		return next
	end)
end

local function chat_of(id: string?): sessions.Chat?
	if not id then
		return nil
	end
	local now = sessions.now:get()
	for _, c in now.chats do
		if c.id == id then
			return c
		end
	end
	for _, c in now.archived or {} do
		if c.id == id then
			return c
		end
	end
	return nil
end
local function project_of(id: string?): sessions.Project?
	if not id or id == "none" then
		return nil
	end
	for _, p in sessions.projects:get() do
		if p.id == id then
			return p
		end
	end
	return nil
end

local where = steady(function(): Current
	local r = here()
	if r.name == "session" or r.name == "orbit" then
		local c = chat_of(r.params.id)
		return { name = "session", session = r.params.id, project = if c then c.project else nil, orbit = r.name == "orbit" }
	elseif r.name == "settings" then
		return { name = "settings", page = r.params.page }
	elseif r.name == "plugin" then
		return { name = "plugin", plugin = r.params.plugin, page = r.params.page }
	end
	local p = chosen:get()
	if p and p ~= "none" and sessions.state:get() == "ready" and not project_of(p) then
		p = nil
	end
	return { name = "home", project = p }
end)
M.current = where

local held = ui.state("shell_chat_route", { name = "home" } :: Current)
ui.effect(function()
	local now = where:get()
	if now.name ~= "settings" and not same(now, held:peek()) then
		held:set(now)
	end
end)
M.chat = steady(function(): Current
	local now = where:get()
	if now.name ~= "settings" then
		return now
	end
	return held:get()
end)

M.page = steady(function(): { plugin: string, id: string }?
	local c = M.chat:get()
	if c.name ~= "plugin" or not c.plugin or not c.page then
		return nil
	end
	return { plugin = c.plugin, id = c.page }
end)

M.new_chat_project = ui.state("shell_new_chat_project", nil :: string?)
M.project = steady(function(): Project?
	local c = M.chat:get()
	local p = project_of(if c.name == "home" then (M.new_chat_project:get() or c.project) else c.project)
	if not p then
		return nil
	end
	return { id = p.id, device = p.device, path = p.path, name = p.name }
end)

M.session = steady(function(): Session?
	local id = M.chat:get().session
	local c = chat_of(id)
	if c then
		return { id = c.id, device = c.device, cwd = c.cwd, title = c.title, project = c.project }
	end
	local share = multiplayer.share_for(id)
	if not share then
		return nil
	end
	return {
		id = share.chat_id,
		device = share.host_device_id or "",
		cwd = "",
		title = share.title or "",
		project = share.space_id,
	}
end)

M.device = steady(function(): string?
	local s = M.session:get()
	if s and s.device then
		return s.device
	end
	local p = M.project:get()
	if p and p.device then
		return p.device
	end
	return sessions.here:get()
end)

M.needs_project = ui.computed(function(): boolean
	return sessions.state:get() == "ready" and #sessions.projects:get() == 0 and M.chat:get().name == "home" and chosen:get() ~= "none"
end)

M.hue = look.hue
M.look = look.by_id

M.projects = steady(function(): { Choice }
	local out: { Choice } = {}
	for _, p in sessions.projects:get() do
		if not streamer.project_visible(p.id) then
			continue
		end
		local l = look.of(p)
		table.insert(out, { value = p.id, label = p.name, hue = l.hue, src = l.src, emoji = l.emoji, project = p.id })
	end
	return out
end)

M.opening = nil :: ((id: string) -> ())?

function M.open_orbit(id: string, replace: boolean?)
	if streamer.active:peek() and not streamer.chat_visible_peek(id) then
		return
	end
	local r = at()
	if r.name == "orbit" and r.params.id == id then
		return
	end
	local opening = M.opening
	if not opening then
		go("orbit", { id = id }, replace)
		return
	end
	ui.batch(function()
		opening(id)
		go("orbit", { id = id }, replace)
	end)
end

function M.open_session(id: string)
	if streamer.active:peek() and not streamer.chat_visible_peek(id) then
		return
	end
	local r = at()
	if r.name == "session" and r.params.id == id then
		return
	end
	local opening = M.opening
	if not opening then
		go("session", { id = id })
		return
	end
	ui.batch(function()
		opening(id)
		go("session", { id = id })
	end)
end

function M.open_session_after_orbit(orbit_id: string, session_id: string)
	if streamer.active:peek() and not streamer.chat_visible_peek(session_id) then
		return
	end
	local r = at()
	if r.name == "session" and r.params.id == session_id then
		return
	end
	local seed_orbit = orbit_id ~= ""
		and not (r.name == "orbit" and r.params.id == orbit_id)
		and (not streamer.active:peek() or streamer.chat_visible_peek(orbit_id))
	local opening = M.opening
	ui.batch(function()
		if seed_orbit then
			go("orbit", { id = orbit_id })
		end
		if opening then
			opening(session_id)
		end
		go("session", { id = session_id })
	end)
end

M.launched = ui.state("shell_launch_opened", false)
local GRACE_MS = 2000
local awaiting = ui.state("shell_launch_awaiting", false)
local given_up = ui.state("shell_launch_given_up", false)
ui.effect(function()
	if awaiting:get() and not given_up:peek() then
		ui.after(GRACE_MS, function()
			given_up:set(true)
		end)
	end
end)
ui.effect(function()
	local now = sessions.now:get()
	local late = given_up:get()
	if M.launched:peek() then
		return
	end
	if now.state ~= "ready" then
		return
	end
	local from = start:peek()
	if at().path ~= (if from ~= "" then from else "/") then
		M.launched:set(true)
		return
	end
	local r = parse(from)
	local is_chat_route = r.name == "session" or r.name == "orbit"
	if from ~= "" and not is_chat_route then
		M.launched:set(true)
		return
	end
	if is_chat_route then
		local id = r.params.id
		if streamer.active:peek() and not streamer.chat_visible_peek(id) then
			M.launched:set(true)
			go("home", nil, true)
			return
		end
		if multiplayer.share_for(id) ~= nil then
			M.launched:set(true)
			return
		end
		for _, c in now.chats do
			if c.id == id then
				M.launched:set(true)
				return
			end
		end
		local archived = false
		for _, c in now.archived or {} do
			if c.id == id then
				archived = true
			end
		end
		if not archived and not late then
			if not awaiting:peek() then
				awaiting:set(true)
			end
			return
		end
	end
	M.launched:set(true)
	local latest: sessions.Chat? = nil
	for _, c in now.chats do
		if streamer.active:peek() and not streamer.chat_visible_peek(c.id) then
			continue
		end
		if latest == nil or c.updated > (latest :: sessions.Chat).updated then
			latest = c
		end
	end
	if latest then
		go("session", { id = latest.id }, true)
	elseif is_chat_route then
		go("home", nil, true)
	end
end)
ui.effect(function()
	local r = here()
	if not M.launched:get() or r.name == "settings" then
		return
	end
	if last:peek() ~= r.path then
		last:set(r.path)
	end
end)

local settings_page = ui.persist("shell_settings_page", nil :: string?)
ui.effect(function()
	local r = here()
	local page: string = r.params.page
	if r.name ~= "settings" or page == "profile" then
		return
	end
	if settings_page:peek() ~= page then
		settings_page:set(page)
	end
end)

M.device_pick = ui.state("shell_device_pick", nil :: { device: string }?)
M.project_pick = ui.state("shell_project_pick", nil :: { project: string? }?)
function M.take_project(): { project: string? }?
	local pick = M.project_pick:peek()
	if pick then
		M.project_pick:set(nil)
	end
	return pick
end
local keys_kept = false
function M.keep_keys()
	keys_kept = true
	ui.after(0, function()
		keys_kept = false
	end)
end
function M.take_keys_kept(): boolean
	local kept = keys_kept
	keys_kept = false
	return kept
end
function M.take_device(): string?
	local pick = M.device_pick:peek()
	if pick then
		M.device_pick:set(nil)
		return pick.device
	end
	return nil
end

local function placed(project: string?, device: string): (string?, string)
	local now = sessions.now:peek()
	for _, d in now.devices do
		if d.id == device and d.cloud then
			return project, "cloud"
		end
	end
	local p = project_of(project)
	if p == nil or p.device == device then
		return project, device
	end
	local named: sessions.Project? = nil
	for _, q in now.projects do
		if q.device == device then
			if p.repository and q.repository == p.repository then
				return q.id, device
			elseif p.github and q.github == p.github then
				return q.id, device
			elseif q.name == p.name or q.path == p.path then
				named = named or q
			end
		end
	end
	return if named then named.id else nil, device
end

local narrowed_to: () -> string? = function(): string?
	return nil
end
function M.narrowed_project(get: () -> string?)
	narrowed_to = get
end

local last_chat = ui.state("shell_last_chat", nil :: string?)
ui.effect(function()
	local c = M.chat:get()
	if c.name == "session" and c.session and c.session ~= last_chat:peek() then
		last_chat:set(c.session)
	end
end)

-- A template may provide an overview at /. Explicit new-chat actions always
-- select the draft, including when the router is already at the same path.
M.home_view = ui.state("shell_home_view", "")
function M.overview()
	ui.batch(function()
		M.home_view:set("overview")
		if at().name ~= "home" then go("home") end
	end)
end

-- Return to the existing composer without changing its project or device.
function M.resume_draft()
	ui.batch(function()
		M.home_view:set("draft")
		if at().name ~= "home" then go("home") end
	end)
end

function M.new_chat(project: string?, device: string?)
	if project == nil and device == nil then
		project = narrowed_to()
		if project == nil then
			local c = chat_of(last_chat:peek())
			if c and c.device then
				project, device = c.project or "none", c.device
			end
		end
	end
	if streamer.active:peek() and project and project ~= "none" and not streamer.project_visible_peek(project) then
		project = nil
	end
	last_chat:set(nil)
	local on: string? = nil
	local unchosen = false
	if device then
		local asked = project
		project, on = placed(project, device)
		unchosen = asked ~= nil and project == nil
	end
	ui.batch(function()
		M.home_view:set("draft")
		if project then
			chosen:set(project)
		elseif unchosen then
			chosen:set(nil)
		end
		if project or unchosen then
			M.project_pick:set({ project = project })
		end
		if on then
			M.device_pick:set({ device = on })
		end
		if at().name ~= "home" then
			go("home")
		end
	end)
end

function M.choose_project(id: string?)
	chosen:set(id)
end

local function reopened(): string
	local list: any = (require :: any)("@app/screens/shell/settings")
	local shown = settings_page:peek()
	if shown and streamer.settings_page_hidden_peek(shown) then
		return "general"
	end
	return if shown and list.page(shown) then shown else "general"
end

function M.settings(page: string?)
	local r = at()
	local to = page or (if r.name == "settings" then r.params.page else nil) or reopened()
	if r.name == "settings" then
		if r.params.page ~= to then
			go("settings", { page = to }, true)
		end
		return
	end
	go("settings", { page = to })
end

local link = ui.shared("app.link", { seq = 0 } :: {
	seq: number,
	chat: string?,
	comment: string?,
	message: string?,
	org: string?,
	settings: string?,
})
export type LinkTarget = {
	seq: number,
	cleared: number?,
	chat_id: string?,
	comment_id: string?,
	proposal_id: string?,
	message_id: string?,
	org_id: string?,
	at: number?,
}
M.link_target = ui.state("shell_link_target", { seq = 0, cleared = 0 } :: LinkTarget)
local link_target_gen = 0

function M.request_link_target(opts: {
	chat_id: string,
	comment_id: string?,
	proposal_id: string?,
	message_id: string?,
	org_id: string?,
})
	if opts.chat_id == "" then
		return
	end
	link_target_gen += 1
	M.link_target:set({
		seq = link_target_gen,
		cleared = M.link_target:peek().cleared or 0,
		chat_id = opts.chat_id,
		comment_id = opts.comment_id,
		proposal_id = opts.proposal_id,
		message_id = opts.message_id,
		org_id = opts.org_id,
		at = ui.now(),
	})
end

function M.clear_link_target()
	link_target_gen += 1
	M.link_target:set({ seq = 0, cleared = link_target_gen })
end

local followed = ui.state("shell_link_followed", 0)
ui.effect(function()
	local l = link:get()
	if l.seq == 0 or l.seq == followed:peek() then
		return
	end
	if type(l.org) == "string" and l.org ~= "" then
		local acc = auth.account:get() :: auth.Account
		if acc.state == "restoring" then
			return
		end
		if acc.state ~= "signed_in" or acc.organization_id ~= l.org then
			followed:set(l.seq)
			return
		end
	end
	followed:set(l.seq)
	if l.chat then
		if streamer.active:peek() and not streamer.chat_visible_peek(l.chat) then
			return
		end
		local comment_id = if type(l.comment) == "string" and l.comment ~= "" then l.comment else nil
		local message_id = if type(l.message) == "string" and l.message ~= "" then l.message else nil
		local org_id = if type(l.org) == "string" and l.org ~= "" then l.org else nil
		if comment_id or message_id then
			M.request_link_target({
				chat_id = l.chat,
				comment_id = comment_id,
				message_id = message_id,
				org_id = org_id,
			})
		else
			M.clear_link_target()
		end
		M.open_session(l.chat)
	elseif l.settings then
		M.clear_link_target()
		M.settings(l.settings)
	end
end)

function M.plugin_page(plugin: string, page: string)
	local r = at()
	if r.name == "plugin" then
		if r.params.plugin ~= plugin or r.params.page ~= page then
			go("plugin", { plugin = plugin, page = page }, true)
		end
		return
	end
	go("plugin", { plugin = plugin, page = page })
end

function M.forget_chat(id: string)
	if not id or id == "" then
		return
	end
	local session_path = `/session/{id}`
	local orbit_path = `/orbit/{id}`
	local function is_target_path(p: string?): boolean
		return p == session_path or p == orbit_path
	end
	local cur = at()
	local cur_is_target = (cur.name == "session" or cur.name == "orbit") and cur.params.id == id
	local held_now = held:peek()
	local held_is_target = held_now.name == "session" and held_now.session == id
	local h = history:peek()
	local new_entries: { string } = {}
	local new_at = 0
	local had_target = false
	for i, entry in h.entries do
		if is_target_path(entry) then
			had_target = true
		else
			if new_entries[#new_entries] ~= entry then
				table.insert(new_entries, entry)
			end
			if i <= h.at then
				new_at = #new_entries
			end
		end
	end
	if cur_is_target then
		while #new_entries > new_at do
			table.remove(new_entries)
		end
		if new_entries[#new_entries] ~= "/" then
			table.insert(new_entries, "/")
		end
		new_at = #new_entries
	elseif #new_entries == 0 then
		new_entries = { "/" }
		new_at = 1
	elseif new_at < 1 then
		new_at = 1
	end
	ui.batch(function()
		if is_target_path(last:peek()) then
			last:set("/")
		end
		if last_chat:peek() == id then
			last_chat:set(nil)
		end
		if held_is_target then
			held:set({ name = "home", project = chosen:peek() })
		end
		if had_target or cur_is_target then
			local dest = if cur_is_target then "/" else cur.path
			if new_entries[new_at] ~= dest then
				table.insert(new_entries, dest)
				new_at = #new_entries
			end
			history:set({ entries = new_entries, at = new_at })
			kept:set(dest)
			if router ~= nil then
				M.make()
			end
		end
	end)
end

function M.leave_settings()
	if at().name ~= "settings" then
		return
	end
	if router and router.can_back:peek() then
		router.back()
		return
	end
	local c = M.chat:peek()
	if c.name == "session" and c.session then
		go(if c.orbit then "orbit" else "session", { id = c.session })
	else
		go("home")
	end
end

function M.back()
	if not router then
		return
	end
	if not streamer.active:peek() then
		router.back()
		return
	end
	local h = history:peek()
	local steps: number? = nil
	for i = h.at - 1, 1, -1 do
		if streamer.route_path_allowed(h.entries[i]) then
			steps = h.at - i
			break
		end
	end
	if steps then
		last_from_history = true
		ui.batch(function()
			for _ = 1, steps :: number do
				router.back()
			end
			history:set({ entries = h.entries, at = h.at - (steps :: number) })
		end)
	end
end

function M.forward()
	if not router then
		return
	end
	if not streamer.active:peek() then
		router.forward()
		return
	end
	local h = history:peek()
	local steps: number? = nil
	for i = h.at + 1, #h.entries do
		if streamer.route_path_allowed(h.entries[i]) then
			steps = i - h.at
			break
		end
	end
	if steps then
		last_from_history = true
		ui.batch(function()
			for _ = 1, steps :: number do
				router.forward()
			end
			history:set({ entries = h.entries, at = h.at + (steps :: number) })
		end)
	end
end

function M.aux_click(e: { button: any }): boolean
	if e.button == 4 then
		M.back()
		return true
	elseif e.button == 5 then
		M.forward()
		return true
	end
	return false
end

return M
