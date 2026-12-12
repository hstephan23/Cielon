-- What a chat's composer offers as `@`, `/` and `$` are typed, for whichever composer shows that chat (the chat page's, a side chat's): the files of where it work

local auth = require("@account/auth")
local files = require("@app/screens/files/api")
local multiplayer = require("@account/multiplayer")
local sessions = require("@account/sessions")
local settings_store = require("@app/screens/settings/store")
local Carried = require("@app/screens/chat/carried")
local ChatLinks = require("@app/screens/chat/chat_links")
local locale = require("@ds/locale")
local route = require("@app/screens/shell/route")
local mentions = require("@ds/composer_mentions")
local Draft = require("@ds/draft_text")
local prefs = require("@app/screens/settings/prefs")
local Invocations = require("@app/screens/chat/invocations")
local store = require("@app/screens/chat/store")
local ZeronCommands = require("@app/screens/chat/zeron_commands")

local M = {}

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
				value = "zeron",
				label = "Zeron",
				detail = locale.s("chat.composer.mention_zeron_detail"),
				is_agent = true,
				icon = "magic-stick",
				link = "@zeron",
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
		if not auth.signed_in:get() or not at_typed:get() then
			return
		end
		if #settings_store.members:peek() > 0 then
			return
		end
		local st = settings_store.status:peek()
		if settings_store.org:peek() == nil then
			if st.orgs ~= "loading" then
				settings_store.load_orgs(function(ok: boolean)
					if ok and #settings_store.members:peek() == 0 and settings_store.status:peek().members ~= "loading" then
						settings_store.load_members()
					end
				end)
			end
		elseif st.members ~= "loading" then
			settings_store.load_members()
		end
	end)
	local base_sections = {}
	for _, s in SECTIONS do
		table.insert(base_sections, { id = s.id, label = ui.t(s.key) })
	end
	local people_section = { id = "people", label = ui.t("chat.composer.mention_sections.people") }
	local function at_sections(): { { id: string, label: any } }
		if not auth.signed_in:get() or #settings_store.members:get() == 0 then
			return base_sections
		end
		local out = table.clone(base_sections)
		table.insert(out, people_section)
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

function M.analyze_mentions(
	text: string,
	atoms: { any }?
): { human_only: boolean, mentions: { string }, mentions_zeron: boolean }
	local mentions_zeron = false
	local mentions: { string } = {}
	local seen: { [string]: boolean } = {}
	local function add_user(uid: string?)
		if type(uid) == "string" and uid ~= "" and not seen[uid] then
			seen[uid] = true
			table.insert(mentions, uid)
		end
	end
	for _, atom in atoms or {} do
		local d = if type(atom) == "table" then atom.data else nil
		if type(d) == "table" then
			if d.kind == "agent" or (d.kind == "person" and type(d.value) == "string" and string.lower(d.value) == "zeron") then
				mentions_zeron = true
			elseif d.kind == "person" then
				add_user(d.user_id)
			end
		end
	end
	local by_handle: { [string]: string } = {}
	if auth.signed_in:peek() then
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
	local pos = 1
	while pos <= #text do
		local at_s = string.find(text, "@", pos, true)
		if not at_s then
			break
		end
		local prev = if at_s > 1 then string.sub(text, at_s - 1, at_s - 1) else ""
		local email_mid = prev ~= "" and string.match(prev, "[%w._%%+%-]") ~= nil
		if email_mid then
			pos = at_s + 1
		else
			local raw_handle = string.match(text, "^([%w._%-]+)", at_s + 1)
			if raw_handle then
				pos = at_s + 1 + #raw_handle
				local handle = string.lower(string.gsub(raw_handle, "[.,;:!?]+$", ""))
				if handle == "zeron" then
					mentions_zeron = true
				elseif handle ~= "" and by_handle[handle] then
					add_user(by_handle[handle])
				end
			else
				pos = at_s + 1
			end
		end
	end
	local is_slash = string.match(text, "^%s*/") ~= nil
	return {
		human_only = not is_slash and #mentions > 0 and not mentions_zeron,
		mentions = mentions,
		mentions_zeron = mentions_zeron,
	}
end

return M
