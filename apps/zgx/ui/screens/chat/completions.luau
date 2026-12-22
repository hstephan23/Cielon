-- What a chat's composer offers as `@`, `/` and `$` are typed, for whichever composer shows that chat (the chat page's, a side chat's): the files of where it work

local auth = require("@account/auth")
local files = require("@app/screens/files/api")
local multiplayer = require("@account/multiplayer")
local navigator = require("@account/navigator")
local sessions = require("@account/sessions")
local settings_store = require("@app/screens/settings/store")
local Carried = require("@app/screens/chat/carried")
local ChatLinks = require("@app/screens/chat/chat_links")
local FleetLinks = require("@app/screens/chat/fleet_links")
local locale = require("@ds/locale")
local route = require("@app/screens/shell/route")
local tokens = require("@ds/mention_tokens")
local Draft = require("@ds/draft_text")
local prefs = require("@app/screens/settings/prefs")
local Invocations = require("@app/screens/chat/invocations")
local store = require("@app/screens/chat/store")
local ZeronCommands = require("@app/screens/chat/zeron_commands")

local M = {}

export type MentionAnalysis = {
	human_only: boolean,
	mentions: { string },
	mentions_zeron: boolean,
	mentions_navigator: boolean,
	navigator_chat_id: string?,
	role_mentions: { string },
}

-- Resolve the nearest ancestor Navigator for a chat: prefer fields supplied directly
-- on `session` (from Rust `session_value`), falling back to walking `sessions.now`
-- children/chats up to 8 hops (cycle-guarded).
function M.parent_navigator(chat_id: string?, session: any?, reactive: boolean?): (string?, string?, string?)
	if type(session) == "table" and type(session.parent_navigator_id) == "string" and session.parent_navigator_id ~= "" then
		local title = if type(session.parent_navigator_title) == "string" and session.parent_navigator_title ~= ""
			then session.parent_navigator_title
			else nil
		local preset = if type(session.parent_navigator_crew_preset_id) == "string" and session.parent_navigator_crew_preset_id ~= ""
			then session.parent_navigator_crew_preset_id
			else nil
		return session.parent_navigator_id, title, preset
	end
	local cid = if type(chat_id) == "string" and chat_id ~= ""
		then chat_id
		elseif type(session) == "table" and type(session.id) == "string" and session.id ~= "" then session.id
		else nil
	local start_parent = if type(session) == "table" and type(session.parent_chat_id) == "string" and session.parent_chat_id ~= ""
		then session.parent_chat_id
		else nil
	if not cid and not start_parent then
		return nil, nil, nil
	end
	local now: any = if reactive then sessions.now:get() else sessions.now:peek()
	if type(now) ~= "table" then
		return nil, nil, nil
	end
	local by_id: { [string]: any } = {}
	local parent_of: { [string]: string } = {}
	for _, c in now.chats or {} do
		if type(c) == "table" and type(c.id) == "string" and c.id ~= "" then
			by_id[c.id] = c
			if type(c.parent) == "string" and c.parent ~= "" then
				parent_of[c.id] = c.parent
			end
		end
	end
	for _, c in now.archived or {} do
		if type(c) == "table" and type(c.id) == "string" and c.id ~= "" and not by_id[c.id] then
			by_id[c.id] = c
		end
	end
	for pid, list in now.children or {} do
		if type(list) == "table" then
			for _, child in list do
				if type(child) == "table" and type(child.id) == "string" and child.id ~= "" then
					if not by_id[child.id] then
						by_id[child.id] = child
					end
					local p = if type(child.parent) == "string" and child.parent ~= "" then child.parent else pid
					if type(p) == "string" and p ~= "" then
						parent_of[child.id] = p
					end
				end
			end
		end
	end
	local visited: { [string]: boolean } = {}
	if cid then
		visited[cid] = true
	end
	local cur: string? = start_parent or (if cid then parent_of[cid] else nil)
	for _ = 1, 8 do
		if not cur or cur == "" or visited[cur] then
			break
		end
		visited[cur] = true
		local anc = by_id[cur]
		if type(anc) == "table" and anc.kind == "navigator" then
			local title = if type(anc.title) == "string" and anc.title ~= "" then anc.title else nil
			local preset = if type(anc.navigator) == "table" and type(anc.navigator.crewPresetId) == "string" and anc.navigator.crewPresetId ~= ""
				then anc.navigator.crewPresetId
				else nil
			return cur, title, preset
		end
		cur = parent_of[cur]
	end
	return nil, nil, nil
end

function M.role_session_of(chat_id: string?, session: any?, reactive: boolean?): any
	if type(session) == "table" then
		if
			(type(session.navigator) == "table" and type(session.navigator.crewPresetId) == "string" and session.navigator.crewPresetId ~= "")
			or (type(session.parent_navigator_crew_preset_id) == "string" and session.parent_navigator_crew_preset_id ~= "")
		then
			return session
		end
	end
	local _, _, nav_preset = M.parent_navigator(chat_id, session, reactive)
	if nav_preset then
		return { parent_navigator_crew_preset_id = nav_preset }
	end
	return session
end

function M.agent_of(chosen: string?, session: any): string?
	if chosen then
		local cat = store.catalog:get()
		for _, m in (if cat then cat.models else nil) or {} do
			if m.value == chosen then
				return m.harness
			end
		end
	end
	if type(session) == "table" and type(session.agent) == "string" and session.agent ~= "" then
		return session.agent
	end
	return nil
end

export type Bind = {
	key: string,
	text: State<string>,
	agent: () -> string?,
	target: () -> Invocations.Target?,
	files: () -> any?,
	in_chat: () -> boolean,
	run: (name: string) -> (),
	cargo: (() -> { any })?,
	chat: (() -> string?)?,
	session: (() -> any?)?,
}

local SECTIONS = {
	{ id = "files", key = "chat.composer.mention_sections.files" },
	{ id = "chats", key = "chat.composer.mention_sections.chats" },
	{ id = "attachments", key = "chat.composer.mention_sections.attachments" },
}

local function word(name: string): string
	local w = string.gsub(string.gsub(name, "[^%w%._:%-]+", "-"), "^%-+", "")
	w = string.gsub(w, "%-+$", "")
	return if w ~= "" then w else "item"
end

function M.bind(b: Bind): { [string]: any }
	local sources = ui.state(`{b.key}_mentions`, { ["/"] = {}, ["$"] = {} } :: any)
	local function invocation_key(): string?
		return Invocations.key(b.agent(), b.target())
	end
	local function chats(): { any }
		local here = if b.chat then b.chat() else nil
		local now = sessions.now:get()
		if type(now) ~= "table" then
			return {}
		end
		local names: { [string]: string } = {}
		for _, p in now.projects or {} do
			if type(p) == "table" and type(p.id) == "string" and type(p.name) == "string" then
				names[p.id] = p.name
			end
		end
		local out = {}
		for _, c in now.chats or {} do
			if type(c) == "table" and c.id ~= here and ChatLinks.valid(c.id) then
				local title = ChatLinks.title(c.title)
				table.insert(out, {
					section = "chats",
					value = word(title),
					label = title,
					side = if type(c.updated) == "number" then locale.ago_short(os.time() - c.updated) else nil,
					detail = if c.project then names[c.project] else nil,
					tile = if c.project and names[c.project]
						then (function(): any
							local l: any = route.look(c.project) or { hue = route.hue(c.project) }
							return { label = names[c.project], hue = l.hue, src = l.src, emoji = l.emoji, project = c.project }
						end)()
						else nil,
					icon = "side-chat",
					link = ChatLinks.link(title, c.id),
				})
			end
		end
		return out
	end
	local function attachments(): { any }
		local out = {}
		local carried: { any } = (if b.cargo then b.cargo() else nil) or {}
		for _, item in carried do
			local name = Carried.label(item)
			local link = Carried.mention(item)
			if name and link then
				local what, icon = Carried.kind(item)
				local chip_name = Carried.mention_name(item) or name
				table.insert(out, {
					section = "attachments",
					value = word(name),
					label = name,
					chip_label = chip_name,
					detail = ui.t(`chat.composer.attachment_kind.{what}`):get(),
					icon = icon,
					file_icon = if what == "file" then name else nil,
					link = link,
					cargo_id = item.id,
					mention = item.mention,
					attachment_kind = what,
				})
			end
		end
		return out
	end
	local function people(): { any }
		if not auth.signed_in:get() then
			return {}
		end
		local members = settings_store.members:get()
		if type(members) ~= "table" or #members == 0 then
			return {}
		end
		local me: any = auth.user:get()
		local my_id = if me and type(me.id) == "string" then me.id else nil
		local seen: { [string]: boolean } = {}
		local out: { any } = {
			{
				section = "people",
				value = "cielon",
				label = "Cielon",
				detail = locale.s("chat.composer.mention_agent_detail"),
				is_agent = true,
				icon = "magic-stick",
				link = "@cielon",
			},
		}
		for _, m in members do
			local uid = multiplayer.member_user_id(m, my_id)
			if uid and not seen[uid] then
				seen[uid] = true
				local who = multiplayer.resolve_member(uid, members, me)
				local handle = multiplayer.mention_handle(m, my_id)
				local parts: { string } = {}
				if handle ~= "" and string.lower(handle) ~= string.lower(who.name) then
					table.insert(parts, `@{handle}`)
				elseif type(who.email) == "string" and who.email ~= "" and who.email ~= who.name then
					table.insert(parts, who.email)
				end
				if type(who.role) == "string" and who.role ~= "" then
					table.insert(parts, who.role)
				end
				local detail = if #parts > 0 then table.concat(parts, " · ") else nil
				table.insert(out, {
					section = "people",
					value = handle,
					label = who.name,
					detail = detail,
					user_id = uid,
					icon = "user-rounded",
					link = `@{handle}`,
					avatar = {
						seed = uid,
						src = settings_store.photo_file(who.avatar),
					},
				})
			end
		end
		return out
	end
	local function current_session(): any
		if b.session then
			local s = b.session()
			if s ~= nil then
				return s
			end
		end
		local here = if b.chat then b.chat() else nil
		local open_s = store.session:get()
		if open_s and here and open_s.id == here then
			return open_s
		end
		return nil
	end
	local function fleet(): { any }
		local here = if b.chat then b.chat() else nil
		local sess = current_session()
		local nav_id, nav_title, nav_preset = M.parent_navigator(here, sess, true)
		local out: { any } = {}
		if nav_id and FleetLinks.valid_chat_id(nav_id) then
			table.insert(out, {
				section = "fleet",
				value = "navigator",
				label = "Navigator",
				detail = nav_title or locale.s("chat.fleet.parent_navigator"),
				icon = FleetLinks.NAVIGATOR_ICON,
				link = FleetLinks.navigator_link(nav_id),
				fleet_kind = "navigator",
				navigator_id = nav_id,
			})
		end
		local role_sess = if nav_preset and (type(sess) ~= "table" or sess.parent_navigator_crew_preset_id == nil)
			then { parent_navigator_crew_preset_id = nav_preset }
			else sess
		for _, role in navigator.roles_for_chat(role_sess) do
			if FleetLinks.valid_role(role.role) then
				table.insert(out, {
					section = "fleet",
					value = role.role,
					label = FleetLinks.role_display_name(role.role),
					detail = navigator.role_summary(role),
					icon = FleetLinks.role_icon(role.role),
					link = FleetLinks.role_link(role.role),
					fleet_kind = "role",
					role_slug = role.role,
				})
			end
		end
		return out
	end
	local at_typed = ui.computed(function(): boolean
		return Draft.holds(b.text, "@")
	end)
	local lists = ui.computed(function(): any
		local base = sources:get()
		local given = if type(base) == "table" then table.clone(base) else { ["/"] = {}, ["$"] = {} }
		local at = {}
		for _, f in given["@"] or {} do
			local item = table.clone(f)
			item.section = "files"
			table.insert(at, item)
		end
		if at_typed:get() then
			for _, fl in fleet() do
				table.insert(at, fl)
			end
			for _, p in people() do
				table.insert(at, p)
			end
			for _, c in chats() do
				table.insert(at, c)
			end
		end
		for _, a in attachments() do
			table.insert(at, a)
		end
		given["@"] = at
		local catalog = Invocations.catalog(invocation_key())
		given["/"] = Invocations.items(catalog, "command")
		given["$"] = Invocations.items(catalog, "skill")
		if b.agent() == nil then
			given["/"] = {}
		elseif given["/"] == nil then
			return given
		end
		local slash = table.clone(given["/"] or {})
		local taken: { [string]: boolean } = {}
		for _, c in slash do
			taken[c.value] = true
		end
		if not prefs.completion(b.agent()).separate then
			for _, skill in given["$"] or {} do
				table.insert(slash, skill)
			end
		end
		for _, row in ZeronCommands.rows(taken, b.in_chat()) do
			table.insert(slash, row)
		end
		given["/"] = slash
		return given
	end)
	local invocations_open = ui.state(`{b.key}_invocations_open`, nil :: string?)
	ui.effect(function()
		local t = Draft.end_token(b.text)
		local wanted = t ~= nil and (t.trigger == "/" or (t.trigger == "$" and prefs.completion(b.agent()).dollar))
		local key = if wanted then invocation_key() else nil
		if key == invocations_open:peek() then
			return
		end
		invocations_open:set(key)
		local harness, target = b.agent(), b.target()
		if key and harness and target then
			Invocations.load(harness, target)
		end
	end)
	local searched = ui.state(`{b.key}_mention_searched`, nil :: string?)
	local search_gen = 0
	local pending_key: string? = nil
	ui.effect(function()
		local t = Draft.end_token(b.text)
		if not t or t.trigger ~= "@" then
			search_gen += 1
			pending_key = nil
			return
		end
		local target: any = b.files()
		if type(target) ~= "table" then
			search_gen += 1
			pending_key = nil
			return
		end
		local key = `{target.device or ""}:{target.chat or target.space or ""}:{t.query}`
		if key == searched:peek() then
			search_gen += 1
			pending_key = nil
			return
		end
		if key == pending_key then
			return
		end
		search_gen += 1
		local gen = search_gen
		pending_key = key
		ui.after(120, function()
			if gen ~= search_gen then
				return
			end
			local req = files.search(target, t.query)
			if not req then
				pending_key = nil
				return
			end
			req:after(function(found: any)
				if gen ~= search_gen then
					return
				end
				pending_key = nil
				searched:set(key)
				local items = {}
				for _, f in if type(found) == "table" then found else {} do
					if type(f) == "table" and type(f.path) == "string" and f.path ~= "" then
						local name = string.match(f.path, "([^/]+)/?$") or f.path
						local folder = string.match(f.path, "^(.*)/[^/]+/?$")
						table.insert(items, {
							value = f.path,
							label = name,
							detail = folder,
							file = not f.dir,
							dir = f.dir,
							link = require("@app/screens/chat/shared").file_link(f.path, f.dir),
						})
					end
				end
				sources:set { ["@"] = items, ["/"] = {}, ["$"] = {} }
			end, function()
				if gen ~= search_gen then
					return
				end
				pending_key = nil
				searched:set(nil)
				sources:set { ["@"] = {}, ["/"] = {}, ["$"] = {} }
			end)
		end)
	end)
	ui.effect(function()
		if at_typed:get() then
			navigator.ensure_settings_loaded()
		end
	end)
	ui.effect(function()
		if not auth.signed_in:get() then
			return
		end
		local _account = auth.account:get()
		if at_typed:get() then
			settings_store.ensure_members(30)
		else
			settings_store.ensure_members()
		end
	end)
	local base_sections = {}
	for _, s in SECTIONS do
		table.insert(base_sections, { id = s.id, label = ui.t(s.key) })
	end
	local fleet_section = { id = "fleet", label = ui.t("chat.composer.mention_sections.fleet") }
	local people_section = { id = "people", label = ui.t("chat.composer.mention_sections.people") }
	local function at_sections(): { { id: string, label: any } }
		local fleet_items = fleet()
		local has_fleet = #fleet_items > 0
		local has_people = auth.signed_in:get() and #settings_store.members:get() > 0
		if not has_fleet and not has_people then
			return base_sections
		end
		local here = if b.chat then b.chat() else nil
		local sess = current_session()
		local nav_id = M.parent_navigator(here, sess, true)
		local fleet_first = nav_id ~= nil
			or (type(sess) == "table" and sess.kind == "navigator")
			or (here == nil and navigator.new_kind:get() == "navigator")
		local out = {}
		if has_fleet and fleet_first then
			table.insert(out, fleet_section)
		end
		for _, sec in base_sections do
			table.insert(out, sec)
		end
		if has_people then
			table.insert(out, people_section)
		end
		if has_fleet and not fleet_first then
			table.insert(out, fleet_section)
		end
		return out
	end
	return {
		lists = lists,
		sections = { ["@"] = at_sections },
		on_mention = function(item: any, trigger: string, token: string)
			if item.zeron then
				b.run(item.zeron)
			elseif trigger == "@" then
				Invocations.remember(item, trigger, token)
			else
				Invocations.remember(item, trigger)
			end
		end,
		enabled = function(trigger: string): boolean
			if trigger == "$" then
				return prefs.completion(b.agent()).dollar
			end
			return true
		end,
		empty = setmetatable({}, {
			__index = function(_, trigger: string): string?
				if trigger == "/" and not prefs.completion(b.agent()).separate then
					return ui.t("chat.composer.commands_or_skills"):get()
				end
				return nil
			end,
		}) :: any,
		command_of = function(draft: string): string?
			return ZeronCommands.of_text(draft, (lists:peek() or {})["/"] or {})
		end,
	}
end

function M.current_author(): (string?, string?)
	if not auth.signed_in:peek() then
		return nil, nil
	end
	local me: any = auth.user:peek()
	local my_id = if me and type(me.id) == "string" and me.id ~= "" then me.id else nil
	if not my_id then
		return nil, nil
	end
	local members = settings_store.members:peek()
	local who = multiplayer.resolve_member(my_id, if type(members) == "table" then members else nil, me)
	return my_id, if who.name ~= "" then who.name else nil
end

-- New drafts use @cielon. Existing drafts and older clients may still send @zeron.
local function agent_handle(handle: string): boolean
	return handle == "cielon" or handle == "zeron"
end

function M.analyze_mentions(
	text: string,
	atoms: { any }?,
	opts: { session: any?, chat_id: string?, reactive: boolean? }?
): MentionAnalysis
	local agent = false
	local mentions: { string } = {}
	local seen: { [string]: boolean } = {}
	local mentions_navigator = false
	local navigator_chat_id: string? = nil
	local role_mentions: { string } = {}
	local seen_roles: { [string]: boolean } = {}

	local session = if type(opts) == "table" then opts.session else nil
	local chat_id = if type(opts) == "table" then opts.chat_id else nil
	local reactive = type(opts) == "table" and opts.reactive == true
	local parent_nav_id = M.parent_navigator(chat_id, session, reactive)
	local role_sess = M.role_session_of(chat_id, session, reactive)
	local known_roles: { [string]: string } = {}
	for _, spec in navigator.roles_for_chat(role_sess) do
		if FleetLinks.valid_role(spec.role) then
			known_roles[string.lower(spec.role)] = spec.role
		end
	end

	local function add_user(uid: string?)
		if type(uid) == "string" and uid ~= "" and not seen[uid] then
			seen[uid] = true
			table.insert(mentions, uid)
		end
	end
	local function add_role(slug: string?)
		if type(slug) == "string" and FleetLinks.valid_role(slug) and not seen_roles[slug] then
			seen_roles[slug] = true
			table.insert(role_mentions, slug)
		end
	end

	for _, atom in atoms or {} do
		local d = if type(atom) == "table" then atom.data else nil
		if type(d) == "table" then
			if d.kind == "agent" or (d.kind == "person" and type(d.value) == "string" and agent_handle(string.lower(d.value))) then
				agent = true
			elseif d.kind == "person" then
				add_user(d.user_id)
			elseif d.kind == "navigator" then
				mentions_navigator = true
				if FleetLinks.valid_chat_id(d.navigator_id) then
					navigator_chat_id = navigator_chat_id or d.navigator_id
				elseif parent_nav_id then
					navigator_chat_id = navigator_chat_id or parent_nav_id
				end
			elseif d.kind == "role" then
				local slug = if type(d.role_slug) == "string" and d.role_slug ~= "" then d.role_slug else d.value
				add_role(slug)
			end
		end
	end

	local link_nav_id, link_roles = FleetLinks.extract_links(text)
	if link_nav_id then
		mentions_navigator = true
		navigator_chat_id = navigator_chat_id or link_nav_id
	end
	for _, slug in link_roles do
		add_role(slug)
	end

	local handles = tokens.handles(text)
	local by_handle: { [string]: string } = {}
	if #handles > 0 and auth.signed_in:peek() then
		local members = settings_store.members:peek()
		if type(members) == "table" and #members > 0 then
			local me: any = auth.user:peek()
			local my_id = if me and type(me.id) == "string" then me.id else nil
			for _, m in members do
				local uid = multiplayer.member_user_id(m, my_id)
				if uid then
					local handle = multiplayer.mention_handle(m, my_id)
					if handle ~= "" then
						by_handle[string.lower(handle)] = uid
					end
				end
			end
		end
	end
	for _, handle in handles do
		if agent_handle(handle) then
			agent = true
		elseif handle == "navigator" and parent_nav_id ~= nil then
			mentions_navigator = true
			navigator_chat_id = navigator_chat_id or parent_nav_id
		elseif known_roles[handle] then
			add_role(known_roles[handle])
		else
			add_user(by_handle[handle])
		end
	end
	local has_fleet = mentions_navigator or #role_mentions > 0
	local is_slash = string.match(text, "^%s*/") ~= nil
	return {
		human_only = not is_slash and #mentions > 0 and not agent and not has_fleet,
		mentions = mentions,
		mentions_zeron = agent,
		mentions_navigator = mentions_navigator,
		navigator_chat_id = navigator_chat_id,
		role_mentions = role_mentions,
	}
end

return M
