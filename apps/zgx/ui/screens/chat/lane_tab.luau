--!strict

local ds = require("@ds")
local multiplayer = require("@account/multiplayer")
local MentionAccess = require("@app/screens/chat/mention_access")
local SendDestination = require("@app/screens/chat/send_destination")
local GuestOrigin = require("@app/screens/chat/guest_origin")
local TeamNotes = require("@app/screens/panel/team_notes")
local Comments = require("@app/screens/chat/thread_comments")
local ControlGrants = require("@app/screens/chat/control_grants")
local Typing = require("@app/screens/chat/typing")
local Follow = require("@app/screens/chat/follow")
local PointerOverlay = require("@app/screens/chat/pointer_overlay")
local Reactions = require("@app/screens/chat/message_reactions")
local Dictation = require("@app/screens/chat/dictation")
local T = require("@ds/transcript")
local lanes = require("@app/screens/chat/lanes")
local TurnGlue = require("@app/screens/chat/turn_glue")
local store = require("@app/screens/chat/store")
local prefs = require("@app/screens/settings/prefs")
local settings_store = require("@app/screens/settings/store")
local locale = require("@ds/locale")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local streamer = require("@app/screens/shell/streamer")
local Where = require("@app/screens/chat/where")
local Dock = require("@app/screens/chat/dock")
local CloudTray = require("@app/screens/chat/cloud_tray")
local LinkNotice = require("@app/screens/chat/link_notice")
local ReplyImages = require("@app/screens/chat/reply_images")
local FileLinks = require("@app/screens/chat/file_links")
local LinkChips = require("@app/screens/chat/link_chips")
local LinkMenu = require("@app/screens/chat/link_menu")
local boundary = require("@app/screens/shell/boundary")
local Quote = require("@ds/quote")
local Draft = require("@ds/draft_text")
local ComposerAtoms = require("@ds/composer_atoms")
local Shared = require("@app/screens/chat/shared")
local Asks = require("@app/screens/chat/asks")
local Carried = require("@app/screens/chat/carried")
local Completions = require("@app/screens/chat/completions")
local Find = require("@app/screens/chat/find")
local Invocations = require("@app/screens/chat/invocations")
local ZeronCommands = require("@app/screens/chat/zeron_commands")
local look = require("@app/screens/shell/project_look")
local Appshots = require("@app/screens/chat/appshots")
local DropOverlay = require("@ds/drop_overlay")

local function same(a: any, b: any): boolean
	if a == b then
		return true
	end
	if type(a) ~= "table" or type(b) ~= "table" then
		return false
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

local M = {}

local function row_of(chat: string?): any
	if not chat then
		return nil
	end
	for _, list in sessions.now:get().children or {} do
		for _, c in list do
			if c.id == chat then
				return c
			end
		end
	end
	return nil
end

function M.title(tab: any): string
	local row = if tab.kind == "side_chat" then row_of(tab.chat) else nil
	if row and row.title and row.title ~= "" then
		return row.title
	end
	if tab.title and tab.title ~= "" then
		return tab.title
	end
	return locale.s(if tab.kind == "subagent" then "chat.lane_tab.subagent" else "chat.lane_tab.side_chat")
end

function M.icon(_tab: any): string
	return "side-chat"
end

local function project_of(tab: any, picked: State<string?>): any
	local chat = tab.chat
	local parent = lanes.unsent:get()[chat]
	local id: string? = nil
	if parent then
		id = picked:get()
	else
		local s = lanes.view(tab.id).session:get()
		if s and s.id == chat and s.harness then
			id = s.project
			parent = nil
		else
			local row = row_of(chat)
			parent = if row then row.parent else nil
		end
	end
	local now = sessions.now:get()
	if not id and parent then
		for _, c in now.chats do
			if c.id == parent then
				id = c.project
			end
		end
	end
	for _, p in now.projects do
		if p.id == id then
			return p
		end
	end
	return nil
end

function M.tile(tab: any): Node
	local picked = ui.state(`chat_lane_project_{tab.chat}`, nil :: string?)
	return ui.presence(function(): string
		local p = project_of(tab, picked)
		return if p then p.id else ""
	end, function(which: string): Node
		if which == "" then
			return ds.Tile { size = 20, inside = ds.Icon { name = "side-chat", size = 14 } }
		end
		return ds.Tile {
			size = 20,
			label = function(): string?
				local p = project_of(tab, picked)
				return if p then p.name else nil
			end,
			hue = function(): string?
				local p = project_of(tab, picked)
				return if p then look.of(p).hue else nil
			end,
			src = function(): string?
				local p = project_of(tab, picked)
				return if p then look.of(p).src else nil
			end,
			emoji = function(): string?
				local p = project_of(tab, picked)
				return if p then look.of(p).emoji else nil
			end,
			project = function(): string?
				local p = project_of(tab, picked)
				return if p then p.id else nil
			end,
		}
	end, { w = 20, h = 20, shrink = 0 })
end

local TAB_STATES: { [string]: boolean } = { approval = true, input = true, working = true, connecting = true }
function M.state(tab: any): string?
	local row = row_of(tab.chat)
	local kind = if row then row.status else nil
	return if kind and TAB_STATES[kind] then kind else nil
end

local finders: { [string]: any } = {}
local pickers: { [string]: State<number> } = {}
local focusers: { [string]: State<number> } = {}
local composing: { [State<number>]: {} } = {}

function M.open_find(tab: any): boolean
	local find = finders[tab.id]
	return find ~= nil and find.open()
end

function M.open_model(tab: any): boolean
	local picker = pickers[tab.id]
	if not picker then
		return false
	end
	picker:add(1)
	return true
end

function M.focus_composer(tab: any): boolean
	local focus = focusers[tab.id]
	if not focus or not composing[focus] then
		return false
	end
	focus:add(1)
	return true
end

local function composer(chat: string, view: any, name: string, focus: State<number>, open_model: State<number>, split: boolean?, focused: (() -> boolean)?, own_draft: State<string>?, own_atoms: State<{ ComposerAtoms.AtomEntry }>?, dock_target: State<number>?): Node
	local draft = if not split and own_draft then own_draft else ui.state(if split then `chat_split_draft_{chat}` else `chat_lane_draft_{chat}`, "")
	local atoms = if not split and own_atoms then own_atoms else ui.state(if split then `chat_split_atoms_{chat}` else `chat_lane_atoms_{chat}`, {} :: { ComposerAtoms.AtomEntry })
	local carried = ui.use_state({} :: { any })
	ui.effect(function()
		carried:set(Shared.cargo_of(chat))
	end)
	local quotes = ui.state(`chat_lane_quotes_{chat}`, {} :: { [string]: string })
	if not split then
		local lane_stash: { [string]: { text: string, atoms: { ComposerAtoms.AtomEntry }, quotes: { [string]: string } } } = {}
		local last_lane_id: Shared.IdentityScope? = nil
		local lane_saw_auth = false
		ui.effect(function()
			local _ = Shared.identity_key:get()
			local next_id = Shared.current_identity()
			local prev = last_lane_id
			last_lane_id = next_id
			if prev == nil or prev.key == next_id.key then
				if next_id.signed_in or next_id.user_id ~= nil or next_id.org_id ~= nil then
					lane_saw_auth = true
				end
				return
			end
			local leaving = prev.signed_in or prev.user_id ~= nil or prev.org_id ~= nil
			if leaving then
				lane_saw_auth = true
			end
			local has_saved = lane_stash[next_id.key] ~= nil
			if not leaving and not has_saved and not lane_saw_auth then
				if next_id.signed_in or next_id.user_id ~= nil or next_id.org_id ~= nil then
					lane_saw_auth = true
				end
				return
			end
			if leaving then
				local cur_t, cur_a, cur_q = draft:peek(), ComposerAtoms.live(atoms), quotes:peek()
				if cur_t ~= "" or next(cur_q) ~= nil then
					lane_stash[prev.key] = { text = cur_t, atoms = cur_a, quotes = cur_q }
				else
					lane_stash[prev.key] = nil
				end
			end
			local back = lane_stash[next_id.key]
			ui.batch(function()
				ComposerAtoms.apply(draft, atoms, if back then back.text else "", if back then back.atoms else {})
				quotes:set(if back then back.quotes else {})
			end)
		end)
	end
	local snap = ui.use_state(0)
	if split and focused then
		local was = focused()
		ui.effect(function()
			local now = focused()
			if now ~= was then
				was = now
				snap:set(snap:peek() + 1)
			end
		end)
	end
	local function remove_carried(cid: string)
		Shared.remove_cargo_of(chat, cid)
		if not split then
			local next_text, next_atoms, changed = ComposerAtoms.remove_by_cargo(draft:peek(), ComposerAtoms.live(atoms), cid)
			if changed then
				ComposerAtoms.apply(draft, atoms, next_text, next_atoms)
			end
		end
	end
	local chosen = if split then ui.use_state(Shared.peek_chosen_of(chat)) else ui.state(`chat_lane_chosen_{chat}`, {} :: { [string]: boolean })
	if split then
		local pulled, pushed, known = nil :: number?, nil :: number?, -1
		ui.effect(function()
			Shared.track_draft_of(chat)
			local echo = pushed
			pushed = nil
			local size = Shared.draft_size_of(chat)
			if echo ~= nil and size == echo then
				return
			end
			local d = Shared.draft_of(chat)
			if size ~= known or draft:peek() ~= d.text or #ComposerAtoms.live(atoms) ~= #d.atoms then
				pulled, known = size, size
				ComposerAtoms.apply(draft, atoms, d.text, d.atoms)
			end
			if not same(chosen:peek(), d.chosen) then
				chosen:set(d.chosen)
			end
		end)
		local first = true
		ui.effect(function()
			local size = Draft.size(draft)
			known = size
			local echo = pulled
			pulled = nil
			if echo ~= nil and size == echo then
				return
			end
			local text = draft:peek()
			if first then
				first = false
				if Shared.peek_text_of(chat) == text then
					return
				end
			end
			pushed = size
			Shared.set_draft_of(chat, "text", text)
		end)
		ui.effect(function()
			local picked = chosen:get()
			if not same(Shared.peek_chosen_of(chat), picked) then
				Shared.set_draft_of(chat, "chosen", picked)
			end
		end)
	end
	local notice = ui.use_state(nil :: any)
	local asks = Asks.bind {
		id = function(): string?
			return chat
		end,
		session = function(): any
			return view.session:get()
		end,
		chosen = chosen,
		asked = ui.state(`chat_split_asked_{chat}`, nil :: any),
		name = name,
		say = function(tone: string, key: string)
			notice:set({ tone = tone, text = locale.s(key), dismissable = true })
		end,
	}
	local made = {}
	composing[focus] = made
	ui.on_cleanup(function()
		if composing[focus] == made then
			composing[focus] = nil
		end
	end)
	local tray = ui.state(`chat_split_tray_{chat}`, nil :: any)
	local session = view.session
	local machine = CloudTray.bind {
		chat = function(): string?
			return chat
		end,
		device = function(): string?
			local s = session:get()
			return s and s.device
		end,
		running = function(): boolean
			local s = session:get()
			return s ~= nil and s.running == true
		end,
	}
	local editing = ui.state(`chat_lane_editing_{chat}`, nil :: { item: string, aside: string, aside_cargo: { any }?, aside_atoms: { any }? }?)
	local edits = Asks.queue_edits {
		id = function(): string?
			return chat
		end,
		text = draft,
		atoms = atoms,
		editing = editing,
		focus = function()
			focus:add(1)
		end,
		say = function(tone: string, key: string)
			notice:set({ tone = tone, text = locale.s(key), dismissable = true })
		end,
		cargo = function(): { any }
			return Shared.peek_cargo(chat)
		end,
		set_cargo = function(list: { any })
			Shared.set_cargo_of(chat, list)
		end,
	}
	if not split then
		ui.effect(function()
			if streamer.active:get() or not Typing.can_toggle_share_draft(chat) then
				Typing.stop(chat)
				return
			end
			local s = session:get()
			local blocked = multiplayer.is_composer_blocked(chat, s)
			local is_editing = editing:get() ~= nil
			if blocked or is_editing then
				Typing.stop(chat)
				return
			end
			local sharing = Typing.is_sharing_draft(chat)
			local _len = Draft.size(draft)
			if not Draft.has_text(draft) then
				Typing.stop(chat)
				return
			end
			if not sharing then
				Typing.on_draft_change(chat, ".", true)
				return
			end
			local sample = Draft.sub(draft, 1, 1024)
			if string.find(sample, "%S") == nil then
				sample = draft:get()
			end
			Typing.on_draft_change(chat, sample, true)
		end)
		ui.on_cleanup(function()
			Typing.stop(chat)
		end)
		ui.effect(function()
			local e = editing:get()
			local s = session:get()
			if not e or not s or s.state == "loading" then
				return
			end
			for _, row in s.queue or {} do
				if row.id == e.item and not row.editing then
					ui.batch(function()
						editing:set(nil)
						ComposerAtoms.apply(draft, atoms, e.aside, e.aside_atoms or {})
						if e.aside_cargo then
							Shared.set_cargo_of(chat, e.aside_cargo)
						end
					end)
				end
			end
		end)
	end
	local running = ui.computed(function(): boolean
		local s = session:get()
		return s ~= nil and s.running == true
	end)
	local model = ui.state(`chat_lane_model_{chat}`, nil :: string?)
	local effort = ui.state(`chat_lane_effort_{chat}`, nil :: string?)
	local access = ui.state(`chat_lane_access_{chat}`, nil :: string?)
	local project = ui.state(`chat_lane_project_{chat}`, nil :: string?)
	local device = ui.state(`chat_lane_device_{chat}`, nil :: string?)
	local checkout = ui.state(`chat_lane_checkout_{chat}`, nil :: string?)
	local fast = ui.state(`chat_lane_fast_{chat}`, false)
	local options = ui.state(`chat_lane_options_{chat}`, nil :: { [string]: any }?)
	local plan = ui.state(`chat_lane_plan_{chat}`, false)
	local branch = ui.state(`chat_lane_branch_{chat}`, nil :: string?)
	local seed = ui.state(`chat_lane_place_{chat}`, nil :: { [string]: any }?)
	local function unsent(): boolean
		return lanes.unsent:get()[chat] ~= nil
	end
	local function parent_of(): (any?, any?)
		local parent = lanes.unsent:get()[chat]
		if not parent then
			return nil, nil
		end
		local row: any = nil
		for _, c in sessions.now:get().chats do
			if c.id == parent then
				row = c
			end
		end
		local open = store.session:get()
		return row, if open and open.id == parent then open else nil
	end
	local function as_made(): (string?, string?, string?, string?)
		local s = session:get()
		if s and s.harness then
			return s.harness, s.model, s.effort, s.access
		end
		local row, open = parent_of()
		if open and open.harness then
			return open.harness, open.model, open.effort, open.access
		end
		if row then
			local m = row.model
			if m and row.harness and not string.find(m, "/", 1, true) then
				m = `{row.harness}/{m}`
			end
			return row.harness, m, nil, nil
		end
		return nil, nil, nil, nil
	end
	local seeded = ui.state(`chat_lane_seeded_{chat}`, {} :: { [string]: any })
	ui.effect(function()
		local harness, want, eff, acc = as_made()
		if not want and harness then
			for _, m in store.catalog:get().models do
				if m.harness == harness then
					want = m.value
					break
				end
			end
		end
		acc = acc or "full"
		local was = seeded:peek()
		local now = table.clone(was)
		local first = next(was) == nil
		if want then
			if (first or model:peek() == was.model) and model:peek() ~= want then
				model:set(want)
			end
			now.model = want
		end
		if (first or effort:peek() == was.effort) and effort:peek() ~= eff then
			effort:set(eff)
		end
		now.effort = eff
		if (first or access:peek() == was.access) and access:peek() ~= acc then
			access:set(acc)
		end
		now.access = acc
		local made = session:get()
		if not made or not made.harness then
			local _, open = parent_of()
			made = open
		end
		for key, st in { fast = fast, options = options, plan = plan } :: { [string]: any } do
			local v = if made then made[key] else nil
			local before = if was[key] ~= nil then was[key] elseif key == "options" then nil else false
			if v ~= nil and (first or same(st:peek(), before)) and not same(st:peek(), v) then
				st:set(v)
			end
			now[key] = v
		end
		if not same(now, was) then
			seeded:set(now)
		end
	end)
	ui.effect(function()
		if not unsent() or seed:peek() ~= nil then
			return
		end
		local row = parent_of()
		if not row then
			return
		end
		local place = {
			project = row.project or Where.NO_PROJECT,
			device = row.device,
			checkout = "local",
			branch = row.branch,
		}
		local at = lanes.starts:peek()[chat]
		local start_project = if at and at.project then at.project elseif at and at.device and at.device ~= place.device then nil else place.project
		local start_device = if at and at.device then at.device else place.device
		local moved = start_project ~= place.project or start_device ~= place.device
		project:set(start_project)
		device:set(start_device)
		checkout:set(place.checkout)
		branch:set(if moved then nil else place.branch)
		seed:set(place)
	end)
	local where = Where.bind {
		device = device,
		project = project,
		checkout = checkout,
		branch = branch,
		active = unsent,
		slot = `lane.{chat}`,
		remember = false,
	}
	local devices = ui.computed(function(): { any }
		local out = {}
		for _, d in where.devices:get() do
			if not d.cloud then
				table.insert(out, d)
			end
		end
		return out
	end)
	local function branch_fixed(): any
		if unsent() then
			return nil
		end
		local s = session:get()
		local function project_row(id: string?): any?
			for _, p in sessions.projects:get() do
				if p.id == id then
					return p
				end
			end
			return nil
		end
		if not s or s.harness == nil then
			local p = project_row(project:get())
			return {
				name = branch:get(),
				worktree = checkout:get() == "worktree",
				project = if p then p.name else nil,
				hue = if p then (route.look(p.id) or { hue = route.hue(p.id) }).hue else nil,
				src = if p then (route.look(p.id) or {}).src else nil,
				emoji = if p then (route.look(p.id) or {}).emoji else nil,
			}
		end
		local p = project_row(s.project)
		local on: string? = nil
		for _, d in sessions.devices:get() do
			if d.id == s.device then
				on = d.name
			end
		end
		return {
			device = on,
			name = s.branch,
			worktree = p ~= nil and s.cwd ~= nil and s.cwd ~= p.path,
			project = if p then p.name else nil,
			hue = if p then (route.look(p.id) or { hue = route.hue(p.id) }).hue else nil,
			src = if p then (route.look(p.id) or {}).src else nil,
			emoji = if p then (route.look(p.id) or {}).emoji else nil,
		}
	end
	local function picks(): { [string]: any }
		local m = model:peek()
		local out: { [string]: any } = { model = m, effort = effort:peek(), access = access:peek(), fast = fast:peek(), options = options:peek(), plan = plan:peek() }
		for _, c in store.catalog:peek().models do
			if c.value == m then
				out.harness = c.harness
			end
		end
		if not out.harness and type(m) == "string" then
			out.harness = string.match(m, "^([^/]+)/")
		end
		return out
	end
	local function place(): { [string]: any }?
		local was = seed:peek()
		if
			was
			and project:peek() == was.project
			and device:peek() == was.device
			and checkout:peek() == was.checkout
			and branch:peek() == was.branch
		then
			return nil
		end
		return where.plan() :: any
	end
	if lanes.take_keys:peek()[chat] then
		ui.on_mount(function()
			local left = table.clone(lanes.take_keys:peek())
			left[chat] = nil
			lanes.take_keys:set(left)
			focus:add(1)
		end)
	end
	local accounts = Shared.model_accounts(function(): string?
		if unsent() then
			return device:get()
		end
		local s = session:get()
		return if s then s.device else nil
	end)
	local function run_command(command: string)
		if command == "model" then
			open_model:add(1)
		else
			ZeronCommands.run(command, if unsent() then nil else chat)
		end
	end
	local access_plan = ui.computed(function(): MentionAccess.Plan?
		return MentionAccess.plan(chat, MentionAccess.picked(atoms:get()), session:get())
	end)
	local completions = if split
		then nil
		else Completions.bind {
			key = `chat_lane_{chat}`,
			text = draft,
			agent = function(): string?
				return Completions.agent_of(model:get(), if unsent() then nil else session:get())
			end,
			target = function(): any
				if unsent() then
					local p = project:get()
					return if p and p ~= Where.NO_PROJECT then { space = p, device = device:get() } else nil
				end
				local s = session:get()
				return { chat = chat, device = if s then s.device else nil }
			end,
			files = function(): any
				if unsent() then
					local p = project:peek()
					return if p and p ~= Where.NO_PROJECT then { space = p, device = device:peek() } else nil
				end
				local s = session:peek()
				return { chat = chat, device = if s then s.device else nil }
			end,
			in_chat = function(): boolean
				return not unsent()
			end,
			run = run_command,
			cargo = function(): { any }
				return carried:get()
			end,
			chat = function(): string?
				return chat
			end,
			session = function(): any
				return if unsent() then nil else session:get()
			end,
		}
	local function is_disabled(): boolean
		local s = session:get()
		return multiplayer.is_composer_blocked(chat, s)
	end
	local destination = ui.computed(function(): ds.ComposerDestination?
		local s = session:get()
		local raw = draft:get()
		local kept_quotes = quotes:get()
		local reconfigures = SendDestination.reconfigures(
			s,
			{ model = model:get(), effort = effort:get(), fast = fast:get(), options = options:get() },
			nil
		)
		return SendDestination.resolve {
			chat_id = chat,
			session = s,
			text = raw,
			atoms = atoms:get(),
			quotes = kept_quotes,
			running = running:get(),
			running_mode = prefs.send_while_running:get(),
			can_steer = not (s ~= nil and s.steers == false),
			reconfigures = reconfigures,
			disabled = is_disabled(),
			asking = asks.question:get() ~= nil or asks.approval:get() ~= nil,
			editing = editing:get() ~= nil,
			local_command = completions ~= nil and completions.command_of(raw) ~= nil,
			access_plan = access_plan:get(),
			is_unsent = unsent(),
		}
	end)
	local guest_origin = ui.computed(function(): ds.ComposerOrigin?
		if unsent() then
			return nil
		end
		return GuestOrigin.resolve(chat, session:get())
	end)
	ui.effect(function()
		if guest_origin:get() ~= nil then
			GuestOrigin.ensure_members()
		end
	end)
	local function origin_now(): ds.ComposerOrigin?
		if streamer.active:get() then
			return nil
		end
		return guest_origin:get()
	end
	local dictation = Dictation.bind(draft, function(): string
		local edit = editing:get()
		return `{chat}|{name}|{if edit then edit.item else ""}`
	end, function(): boolean
		local current = session:get()
		return asks.question:get() ~= nil or asks.approval:get() ~= nil
			or (current ~= nil and (current.state == "missing" or current.state == "offline"))
			or (focused ~= nil and not focused())
	end, name)
	return ds.Composer {
		dictation = dictation,
		on_sizes = if dock_target
			then function(sizes: ds.ComposerSizes)
				if math.abs(dock_target:peek() - sizes.target) > 0.01 then
					dock_target:set(sizes.target)
				end
			end
			else nil,
		value = draft,
		atoms = atoms,
		snap = if split then snap else nil,
		aside = function(): number?
			return Shared.pill_width_of("jump", name):get()
		end,
		on_pill_width = Shared.pill_teller("waiting", name),
		cargo = carried,
		on_remove_cargo = remove_carried,
		cargo_chip = Carried.chip_spec,
		drop_overlay = false,
		on_attach = if split
			then nil
			else function()
				ui.open_files({ title = ui.t("chat.composer.attach_files"):get(), multiple = true }):after(function(files: any)
					if files and #files > 0 then
						Shared.attach_files(files, chat)
						focus:add(1)
					end
				end, function() end)
			end,
		on_paste_image = if split
			then nil
			else function(): boolean
				store.paste_image():after(function(path: string?)
					if type(path) == "string" and path ~= "" then
						Shared.attach_pasted_image(path, chat)
						focus:add(1)
					end
				end, function() end)
				return true
			end,
		focus = if split then nil else focus,
		placeholder = locale.s(if split then "chat.composer.placeholder" else "chat.lane_tab.placeholder"),
		running = running,
		access = access,
		access_auto = function(): boolean
			return store.offers_auto(model:get())
		end,
		plan = plan,
		model = model,
		effort = effort,
		fast = fast,
		options = options,
		open_model = open_model,
		send_with = function(): string
			return prefs.send_with:get()
		end,
		send_while_running = function(): string
			return prefs.send_while_running:get()
		end,
		allow_running_send = function(): boolean
			if editing:get() ~= nil then
				return true
			end
			local raw = draft:get()
			if completions ~= nil and completions.command_of(raw) ~= nil then
				return true
			end
			return SendDestination.bypasses_running_wait(raw, atoms:get(), quotes:get(), if unsent() then nil else session:get(), chat)
		end,
		on_escape = function(): boolean
			local splits: any = boundary.load("@app/screens/shell/split")
			if splits and splits.unzoom and (splits.unzoom :: any)() == true then
				return true
			end
			return store.escape_chat(chat, running:peek())
		end,
		disabled = is_disabled,
		mentions = if completions then completions.lists else nil,
		on_mention = if completions then completions.on_mention else nil,
		mention_empty = if completions then completions.empty else nil,
		mention_sections = if completions then completions.sections else nil,
		notice = ui.computed(function(): any
			local mine = notice:get()
			if mine then
				return mine
			end
			local link = machine.cloud_link(Draft.has_text(draft))
			return if link then LinkNotice.of { cloud = link } else nil
		end),
		destination = destination,
		review_link = function(): ds.ComposerReviewLink?
			return Comments.staged_review_link(chat, view.messages)
		end,
		on_dismiss_notice = function()
			notice:set(nil)
		end,
		on_notice_action = machine.wake,
		alerts = machine.alerts,
		on_alert_action = machine.on_alert,
		on_dismiss_alert = machine.dismiss,
		harnesses = function(): { any }
			return store.catalog:get().harnesses
		end,
		models_loading = function(): boolean
			return store.catalog:get().complete ~= true
		end,
		models = function(): { any }
			return store.catalog:get().models
		end,
		accounts = accounts.accounts,
		account_group = accounts.account_group,
		on_account = accounts.on_account,
		on_accounts_open = accounts.on_accounts_open,
		usage = function(): any
			if streamer.active:get() then
				return nil
			end
			local s = session:get()
			if not s or (s.context_tokens == nil and s.context_window == nil and s.api_usage == nil) then
				return nil
			end
			return { tokens = s.context_tokens, window = s.context_window, api = s.api_usage, month = sessions.now:get().monthly_usage }
		end,
		on_usage_open = function()
			route.settings("usage")
		end,
		project = project,
		projects = where.projects,
		device = device,
		devices = devices,
		checkout = checkout,
		branch = branch,
		branches = where.branches,
		branches_empty = where.branches_empty,
		branch_fixed = branch_fixed,
		origin = origin_now,
		on_new_project = function()
			local add: any = boundary.load("@app/screens/shell/add_project")
			if add then
				add.open()
			end
		end,
		on_send = function(text: string, opts: { running_mode: string? }?)
			if not split then
				Typing.stop(chat)
			end
			local current = session:peek()
			if multiplayer.peek_is_composer_blocked(chat, current) then
				local sh = multiplayer.peek_share_for(chat)
				if sh and sh.role == "viewer" and not sh.frozen then
					local odr = multiplayer.peek_resolved_owner_driven_reason(chat, sh, current)
					notice:set({
						tone = "danger",
						text = if odr ~= nil then ControlGrants.provider_tos_message(odr) else ControlGrants.error_message("grant_expired"),
						dismissable = true,
					})
				elseif not sh and (multiplayer.peek_is_former_non_owner_share(chat) or (current and current.id == chat and current.role == "viewer")) then
					notice:set({ tone = "danger", text = ControlGrants.error_message("forbidden"), dismissable = true })
				end
				return false
			end
			if editing:peek() then
				edits.finish("commit")
				return
			end
			local command = if completions then completions.command_of(draft:peek()) else nil
			if command then
				ui.batch(function()
					draft:set("")
					atoms:set({})
				end)
				run_command(command)
				return
			end
			local said_quotes = quotes:peek()
			local said_atoms = ComposerAtoms.live(atoms)
			local invitation = MentionAccess.confirm(access_plan:peek(), said_atoms)
			local encoded = ComposerAtoms.encode(text, said_atoms)
			local words = string.match(Quote.expand(encoded, Quote.kept(encoded, said_quotes)), "^%s*(.-)%s*$") or ""
			if words == "" and #carried:peek() == 0 then
				return
			end
			local is_unsent = lanes.unsent:peek()[chat] ~= nil
			if is_unsent and where.blocked:peek() then
				notice:set({ tone = "danger", text = where.blocked:peek(), dismissable = true })
				return
			end
			local running_mode = (opts and opts.running_mode) or prefs.send_while_running:peek()
			local current_session = if is_unsent then nil else current
			local mention_info = SendDestination.classify_mentions(text, said_atoms, said_quotes, current_session, chat)
			local fleet_mode, parent_nav_id, parent_nav_title = SendDestination.fleet_route_mode(mention_info, current_session, chat, false, false)
			local bypasses_current_turn = mention_info.human_only or fleet_mode == "route_navigator" or fleet_mode == "dispatch_role"
			if not is_unsent and running:peek() and running_mode == "wait" then
				if not bypasses_current_turn then
					return false
				end
			end
			if not is_unsent and not bypasses_current_turn then
				local guard = Comments.check_staged_proposal_send(chat, view.messages, nil, false)
				if not guard.ok then
					notice:set({ tone = "danger", text = guard.message or locale.s("multiplayer.proposals.error_stale_proposal"), dismissable = true })
					return false
				end
			end
			ui.batch(function()
				draft:set("")
				atoms:set({})
				quotes:set({})
			end)
			notice:set(nil)
			local chips = Shared.take_cargo_of(chat)
			local pack = Carried.pack(chips, words, words)
			local typed = Carried.settle(Invocations.encode(pack.typed), chips)
			local prompt = Carried.text(typed, pack)
			if fleet_mode ~= nil then
				prompt = SendDestination.canonicalize_fleet_text(prompt, mention_info, current_session, chat)
				typed = SendDestination.canonicalize_fleet_text(typed, mention_info, current_session, chat)
			end
			local author_uid, author_name = Completions.current_author()
			local queued = not is_unsent and not mention_info.human_only and running:peek()
			local req: { [string]: any } = picks()
			req.attachments = pack.attachments
			req.appshots = Appshots.of_cargo(chips)
			if mention_info.human_only then
				req.human_only = true
				req.mentions = mention_info.mentions
			elseif queued then
				req.running_mode = running_mode
			end
			local send_identity = Shared.current_identity()
			local staged_review = if not is_unsent and not bypasses_current_turn then Comments.take_staged_review(chat) else nil
			local function failed(err: any)
				if Shared.current_identity().key ~= send_identity.key then
					return
				end
				ui.batch(function()
					ComposerAtoms.apply(draft, atoms, text, said_atoms)
					quotes:set(said_quotes)
				end)
				Shared.restore_cargo_of(chat, chips)
				if staged_review then
					Comments.restore_staged_review(chat, staged_review)
				end
				local why = if type(err) == "table" and err.message then tostring(err.message) elseif type(err) == "string" then err else nil
				local lower_why = if why then string.lower(why) else ""
				local is_control_err = why ~= nil and (
					ControlGrants.is_provider_tos_error(why)
					or string.find(lower_why, "turn_already_used", 1, true) ~= nil
					or string.find(lower_why, "grant_expired", 1, true) ~= nil
					or string.find(lower_why, "grant_revoked", 1, true) ~= nil
					or string.find(lower_why, "incompatible_host", 1, true) ~= nil
					or string.find(lower_why, "command_already_dispatched", 1, true) ~= nil
					or string.find(lower_why, "policy_denied", 1, true) ~= nil
					or string.find(lower_why, "frozen", 1, true) ~= nil
					or string.find(lower_why, "forbidden", 1, true) ~= nil
				)
				local odr = multiplayer.peek_resolved_owner_driven_reason(chat, nil, session:peek())
				notice:set({
					tone = "danger",
					text = if why == "too_large"
						then locale.s("chat.lane_tab.file_too_large")
						elseif is_control_err then ControlGrants.error_message(why, odr)
						elseif is_unsent and why then why
						else locale.s("chat.lane_tab.didnt_send"),
					dismissable = true,
				})
			end
			if not is_unsent and (fleet_mode == "route_navigator" or fleet_mode == "dispatch_role") then
				SendDestination.send_fleet {
					mode = fleet_mode,
					chat_id = chat,
					text = prompt,
					attachments = req.attachments,
					appshots = req.appshots,
					mention_info = mention_info,
					parent_nav_id = parent_nav_id,
					parent_nav_title = parent_nav_title,
					open_child = function(child_id: string, child_title: string)
						if split then
							lanes.open(chat, { kind = "side_chat", id = child_id, title = child_title })
						else
							route.open_session(child_id)
						end
					end,
					on_success = function()
						if Shared.current_identity().key ~= send_identity.key then
							return
						end
						MentionAccess.sent(chat, invitation)
					end,
					on_error = failed,
				}
				return
			end
			if queued then
				req.session, req.text = chat, prompt
				if staged_review and staged_review.proposal_id then
					req.proposal_apply = Comments.proposal_apply_binding(staged_review)
				end
				store.send(req :: any):after(function(res: any)
					if Shared.current_identity().key ~= send_identity.key then
						return
					end
					MentionAccess.sent(chat, invitation)
					if staged_review then
						local sent_id = Comments.extract_send_id(res, nil)
						if sent_id and sent_id ~= "" then
							Comments.on_review_sent(chat, staged_review.comment_id, sent_id, {
								queued = true,
								base_request_message_id = staged_review.base_request_message_id,
								proposal_id = staged_review.proposal_id,
								acknowledge_stale = true,
								expected_rev_seq = staged_review.expected_rev_seq,
								reviewed_room_head_seq = staged_review.reviewed_room_head_seq,
								reviewed_conflict_files = staged_review.reviewed_conflict_files,
								reviewed_conflict_proposal_ids = staged_review.reviewed_conflict_proposal_ids,
							})
						end
					end
				end, failed)
				return
			end
			local mid = store.new_id()
			req.message_id = mid
			local catalog = store.catalog:peek()
			local from_h = T.session_harness(catalog, session:peek())
			local to_h = req.harness or (if type(req.model) == "string" then string.match(req.model, "^([^/]+)/") else nil)
			local sw = if not is_unsent and not mention_info.human_only then T.switch_row(catalog, from_h, to_h, mid) else nil
			local sent: any = nil
			T.send(function()
				local here = view.messages:index_of("id", mid) ~= nil
				if not here then
					if sw and view.messages:len() > 0 then
						local tail = view.messages:at(view.messages:len())
						if (not tail or tail.role ~= "switch") and view.messages:index_of("id", sw.id) == nil then
							view.messages:push(sw)
						end
					end
					view.messages:push {
						id = mid,
						role = "user",
						text = typed,
						attachments = Carried.shown(pack),
						waiting = if mention_info.human_only then nil else "sending",
						human_only = if mention_info.human_only then true else nil,
						author_user_id = if mention_info.human_only then author_uid else nil,
						author_name = if mention_info.human_only then author_name else nil,
					}
				end
			end, mid, name)
			if is_unsent then
				sent = lanes.send_first(chat, prompt, req, place())
			else
				req.session, req.text = chat, prompt
				sent = store.send(req :: any)
			end
			sent:after(function(res: any)
				if Shared.current_identity().key ~= send_identity.key then
					return
				end
				MentionAccess.sent(chat, invitation)
				if staged_review then
					local sent_id, is_queued = Comments.extract_send_id(res, mid)
					if sent_id and sent_id ~= "" then
						Comments.on_review_sent(chat, staged_review.comment_id, sent_id, {
							queued = is_queued,
							base_request_message_id = staged_review.base_request_message_id,
							proposal_id = staged_review.proposal_id,
							acknowledge_stale = true,
							expected_rev_seq = staged_review.expected_rev_seq,
							reviewed_room_head_seq = staged_review.reviewed_room_head_seq,
							reviewed_conflict_files = staged_review.reviewed_conflict_files,
							reviewed_conflict_proposal_ids = staged_review.reviewed_conflict_proposal_ids,
						})
					end
				end
			end, failed)
		end,
		on_stop = function()
			store.interrupt(chat)
		end,
		mention_enabled = if split and focused
			then function(_trigger: string): boolean
				return not focused()
			end
			elseif completions then completions.enabled
			else nil,
		question = asks.question,
		chosen = asks.chosen,
		on_pick = asks.on_pick,
		on_answer = asks.on_answer,
		on_close_question = asks.on_close_question,
		on_back = asks.on_back,
		approval = asks.approval,
		can_always = asks.can_always,
		on_approve = asks.on_approve,
		on_deny = asks.on_deny,
		queue = asks.queue,
		can_steer = function(): boolean
			local s = session:get()
			return running:get() and s ~= nil and s.steers == true
		end,
		turn_running = function(): boolean
			return running:get()
		end,
		on_queue_send = asks.on_queue_send,
		on_queue_review = function(_row: string, proposal_id: string)
			if split then
				route.open_session(chat)
			end
			local proposals_mod: any = boundary.load("@app/screens/chat/proposals")
			if proposals_mod and proposals_mod.open_proposals_tab then
				proposals_mod.open_proposals_tab(chat, proposal_id)
			end
		end,
		on_queue_edit = if split then nil else edits.on_queue_edit,
		on_queue_save = if split then nil else edits.on_queue_save,
		on_queue_cancel = if split then nil else edits.on_queue_cancel,
		on_queue_remove = function(row: string)
			Comments.on_queue_cancelled(chat, row)
			asks.on_queue_remove(row)
		end,
		on_queue_reorder = asks.on_queue_reorder,
		todos = asks.todos,
		tasks = asks.tasks,
		on_stop_task = function(task: string)
			store.stop_task(chat, task):after(function() end, function()
				notice:set({ tone = "danger", text = locale.s("chat.composer.couldnt_stop_task"), dismissable = true })
			end)
		end,
		tray = tray,
	}
end

local function forking(chat: string): Node
	return ui.presence(function(): string?
		local f = lanes.forks:get()[chat]
		return if f then f.state else nil
	end, function(state: string): Node
		if state == "failed" then
			return ds.EmptyState {
				icon = "git-branch",
				size = "sm",
				fill = true,
				title = ui.t("chat.lane_tab.couldnt_fork") :: any,
				body = function(): string
					local f = lanes.forks:get()[chat]
					return if f and f.error then f.error else ""
				end,
				action = {
					label = ui.t("chat.lane_tab.retry") :: any,
					on_click = function()
						lanes.retry_fork(chat)
					end,
				},
			}
		end
		return ds.EmptyState { icon = "git-branch", size = "sm", fill = true, title = ui.t("chat.lane_tab.forking") :: any }
	end, { grow = 1, w_full = true })
end

function M.dock_height(slot: string): State<number>
	return ui.state(`chat_lane_dock_h_{slot}`, Dock.REST)
end

M.Tab = ui.component(function(props: { tab: any }): Node
	local tab = props.tab
	local slot, chat = tab.id, tab.chat
	local data = tab.data or {}
	local view = lanes.view(slot)
	local kind = ui.computed(function(): string
		local f = lanes.forks:get()[chat]
		if f then
			return "fork"
		end
		return if lanes.unsent:get()[chat] then "unsent" else "chat"
	end)
	local focus = ui.use_state(0)
	local open_model = ui.use_state(0)
	local find = Find.bind(`chat.lane.{slot}.find`, view.messages, function(): boolean
		return true
	end, `lane-find-{slot}`)
	finders[slot], pickers[slot] = find, open_model
	focusers[slot] = if tab.kind == "side_chat" and data.split ~= true then focus else nil
	ui.on_cleanup(function()
		if finders[slot] == find then
			finders[slot], pickers[slot], focusers[slot] = nil, nil, nil
		end
	end)
	local lane_draft = ui.state(`chat_lane_draft_{chat}`, "")
	local lane_atoms = ui.state(`chat_lane_atoms_{chat}`, {} :: { ComposerAtoms.AtomEntry })
	local zone, carrying, carrying_session = nil :: any, nil :: any, nil :: any
	if tab.kind == "side_chat" and data.split ~= true then
		zone, carrying, carrying_session = Shared.own_drop_zone(`lane.{slot}`, chat, function()
			focus:add(1)
		end, { text = lane_draft, atoms = lane_atoms })
	end
	local split = data.split == true
	local function viewer(): boolean
		return Comments.viewer(chat, view.session:get())
	end
	ui.effect(function()
		if kind:get() == "chat" and not split then
			lanes.watch(slot, chat, data.frozen == true, data.parent)
		end
	end)
	local offset = ui.state(if split then `chat_split_offset_{chat}` else `chat_lane_offset_{slot}`, T.PAST_END)
	local anchor = ui.state(if split then `chat_split_anchor_{chat}` else `chat_lane_anchor_{slot}`, nil :: any)
	local function focused_now(): boolean
		local f = data.focused
		return f ~= nil and f() == true
	end
	local loaded = ui.computed(function(): boolean
		local s = view.session:get()
		return s ~= nil and s.id == chat and s.state ~= "loading"
	end)
	local messages: any = view.messages
	local reply: any = view.draft
	local function place_of(): any
		if Shared.shown:peek() == chat then
			return Shared.anchor:peek()
		end
		return Shared.places:peek()[chat]
	end
	local settled = false
	if split then
		ui.effect(function()
			local a = anchor:get()
			if not settled then
				return
			end
			local now = Shared.places:peek()
			if not same(now[chat], a) then
				local c = table.clone(now)
				c[chat] = a
				Shared.places:set(c)
			end
			if Shared.shown:peek() == chat and not same(Shared.anchor:peek(), a) then
				Shared.anchor:set(a)
			end
		end)
	end
	local ever = false
	local showable = ui.computed(function(): boolean
		if ever then
			return true
		end
		ever = messages:len() > 0 or loaded:get()
		return ever
	end)
	local dock_h = M.dock_height(slot)
	local dock_target = ui.state(`chat_lane_dock_target_{slot}`, Dock.REST)
	local room = Dock.room(function(): number
		return if split and focused_now() then Shared.dock_h:get() else dock_h:get()
	end, function(): number
		return if split and focused_now() then Shared.dock_target:get() else dock_target:get()
	end)
	local function unavailable_state(state: string?): boolean
		return state == "missing" or state == "deleted" or state == "revoked"
	end
	local function lane_session(): any
		local s = view.session:get()
		return if s and not unavailable_state(s.state) then s else nil
	end
	local pictures = ReplyImages.for_session(lane_session)
	local sent_pictures = ReplyImages.for_attachments(function(): any
		local s = lane_session()
		if s then
			return { id = s.id, device = s.device, cwd = s.cwd, here = sessions.here:get() }
		end
		local parent = data.parent
		local open = store.session:get()
		if not parent or not open or open.id ~= parent or unavailable_state(open.state) then
			return nil
		end
		return { id = open.id, device = open.device, cwd = open.cwd, here = sessions.here:get() }
	end)
	local function home_session(): string?
		if split then
			return chat
		end
		local s = route.session:peek()
		return if s then s.id else nil
	end
	local function open_link(target: string)
		local other = string.match(target, "^zeron%-chat:([%w%-_]+)$") or string.match(target, "^zeron%-navigator:([%w%-_]+)$")
		if other then
			route.open_session(other)
			return
		end
		local s = view.session:peek()
		local r = FileLinks.resolve(target, if s then s.cwd else nil)
		local panel: any = boundary.load("@app/screens/panel")
		local home = home_session()
		if split and r and not r.outside then
			route.open_session(chat)
		end
		if r and not r.outside and panel and panel.open_file and home then
			(panel.open_file :: any)(home, r.path, route.project:peek(), { line = r.line, column = r.column, end_line = r.end_line })
		end
	end
	local draft = ui.state(`chat_lane_draft_{chat}`, "")
	local quotes = ui.state(`chat_lane_quotes_{chat}`, {} :: { [string]: string })
	local function quote(q: any)
		if split then
			route.open_session(chat)
			ui.after(0, function()
				Shared.mention(q)
			end)
			return
		end
		local line = Quote.line(q)
		local now = table.clone(quotes:peek())
		now[line] = q.text
		ui.batch(function()
			quotes:set(now)
			draft:set(Quote.add(draft:peek(), line))
		end)
		focus:add(1)
	end
	local function attach_quote(q: any)
		if split then
			route.open_session(chat)
			ui.after(0, function()
				Shared.attach_quote(q)
			end)
			return
		end
		Shared.attach_quote(q, chat)
		focus:add(1)
	end
	local function make_transcript(): Node
		if tab.kind ~= "subagent" then
			Comments.bind_review_results(function(): string?
				return chat
			end, messages)
			Follow.bind_leader_viewport(
				function(): string?
					return chat
				end,
				messages,
				anchor,
				function(): any
					return view.session:get()
				end,
				if split then focused_now else nil
			)
		end
		return T.Transcript {
		name = `lane.{slot}`,
		measure = function(): number
			return Dock.measure(split)
		end,
		side = if split then Dock.THREAD_SIDE else nil,
		fade_lead = if split then 12 else nil,
		messages = messages,
		after_message = Comments.rows(function() return chat end, messages),
		draft = reply,
		offset = offset,
		keep = anchor,
		foot = if tab.kind == "subagent" then nil else room.foot,
		foot_target = if tab.kind == "subagent" then nil else room.foot_target,
		beside = if tab.kind == "subagent"
			then nil
			else function(): number?
				return Shared.pill_width_of("waiting", if split and focused_now() then "window" else `lane.{slot}`):get()
			end,
		on_jump_width = Shared.pill_teller("jump", `lane.{slot}`),
		compact = function(): boolean
			return prefs.compact_transcript:get()
		end,
		on_mention = quote,
		on_attach = attach_quote,
		on_comment = if tab.kind == "subagent"
			then nil
			else function(target: T.CommentTarget)
				Comments.select_target(chat, target, view.session:peek())
			end,
		on_comment_diff = if tab.kind == "subagent"
			then nil
			else function(target: T.DiffCommentTarget)
				Comments.select_anchor(chat, {
					kind = "diff",
					file_path = target.file_path,
					start_line = target.start_line,
					end_line = target.end_line,
					side = target.side,
					hunk_header = target.hunk_header,
					excerpt = target.excerpt,
					revision = target.message_id,
				}, nil, view.session:peek())
			end,
		on_point_diff = if tab.kind == "subagent"
			then nil
			else function(target: T.DiffPointTarget)
				local tid = target.tool_id or target.message_id or ""
				if tid == "" then
					return
				end
				Follow.publish_viewport(chat, {
					kind = "diff",
					message_id = target.message_id,
					artifact_id = tid,
					file_path = target.file_path,
					hunk_header = target.hunk_header,
					line = target.line,
					revision = target.message_id,
				})
				Follow.publish_pointer(chat, {
					kind = "diff",
					target_id = tid,
					subtarget = target.file_path,
					revision = target.message_id,
					x = target.x,
					y = target.y,
					rect = target.rect,
					label = target.label,
				})
			end,
		diff_pointer_overlay = if tab.kind == "subagent"
			then nil
			else function(ctx: T.DiffOverlayContext): Node?
				local tid = ctx.tool_id or ctx.message_id
				if not tid or tid == "" then
					return nil
				end
				return PointerOverlay.View {
					chat_id = function(): string?
						return chat
					end,
					kind = "diff",
					target_id = function(): string?
						return tid
					end,
					revision = function(): string?
						return ctx.message_id
					end,
					subtarget = function(): string?
						return ctx.file_path
					end,
					overlay_id = `live-pointer-overlay-diff-{tid}`,
				}
			end,
		diff_follow_target = if tab.kind == "subagent"
			then nil
			else function(): T.DiffFollowTarget?
				local target = Follow.diff_follow_target:get()
				if target and target.chat_id == chat then
					return target
				end
				return nil
			end,
		on_user_scroll = if tab.kind == "subagent"
			then nil
			else function()
				Follow.on_local_scroll(chat)
			end,
		can_comment = if tab.kind == "subagent"
			then nil
			else function(): boolean
				return Comments.can_comment(chat, view.session:get())
			end,
		on_react = if tab.kind == "subagent"
			then nil
			else function(message_id: string)
				Reactions.toggle_picker(chat, message_id, view.session:peek())
			end,
		can_react = if tab.kind == "subagent"
			then nil
			else function(): boolean
				return Reactions.can_react(chat, view.session:get())
			end,
		reactions_bar = if tab.kind == "subagent"
			then nil
			else Reactions.bar(function(): string?
				return chat
			end, function(): any
				return view.session:get()
			end),
		scroll_to = if tab.kind == "subagent"
			then nil
			else Follow.bind_scroll(
				function(): string?
					return chat
				end,
				messages,
				Comments.bind_jump(function(): string?
					return chat
				end, messages, function(): any
					return view.session:get()
				end)
			),
		comment_rect = if tab.kind == "subagent"
			then nil
			else function(comment_id: string): { y: number?, height: number? }?
				return Comments.comment_rect(chat, comment_id)
			end,
		highlighted = if tab.kind == "subagent"
			then nil
			else function(): string?
				return Comments.highlighted_message(chat)
			end,
		find = if split then nil else find.marks(),
		turn_state = if tab.kind == "subagent" then nil else TurnGlue.of(function(): any
			return view.session:get()
		end),
		on_retry = function(message: string)
			store.retry(chat, message)
		end,
		on_jump = if split
			then function()
				ui.after(0, function()
					Shared.focus:add(1)
				end)
			end
			else nil,
		pictures = pictures,
		sent_pictures = sent_pictures,
		on_open_subagent = function(sub: any)
			local home = home_session()
			if home then
				lanes.open_subagent(home, sub)
			end
		end,
		open_link = open_link,
		chat_of = Shared.chat_of,
		open_sender = function(chat: string, title: string)
			local home = home_session()
			if chat == home then
				open_link(`zeron-chat:{chat}`)
			elseif home then
				lanes.open(home, { kind = "side_chat", id = chat, title = title })
			end
		end,
		link_menu = LinkMenu(open_link, function(): any
			return view.session:peek()
		end),
		link_chip = LinkChips(function(): any
			return view.session:peek()
		end),
		was_at_end = if split then anchor:peek() == nil else nil,
	}
	end
	local transcript = if split
		then ui.presence(function(): string
			return if showable:get() then "shown" else "waiting"
		end, function(k: string): Node
			if k == "waiting" then
				return ui.div {}
			end
			ui.batch(function()
				offset:set(T.PAST_END)
				anchor:set(place_of())
			end)
			settled = false
			ui.after(400, function()
				settled = true
			end)
			return make_transcript()
		end, { w_full = true, grow = 1, min_h = 0 })
		else make_transcript()
	if tab.kind == "subagent" then
		return ui.column { id = `lane-{slot}`, class = "lane-tab subagent-tab", provide = { session = chat }, grow = 1, w_full = true, min_h = 0, relative = true, transcript, find.Bar() }
	end
	local pane_state = ui.computed(function(): string
		if kind:get() == "fork" then
			return "fork"
		end
		if kind:get() == "unsent" then
			return "chat"
		end
		local s = view.session:get()
		if s and s.id == chat then
			if s.state == "deleted" or s.state == "revoked" or s.state == "missing" or s.state == "offline" then
				return s.state
			end
		end
		return "chat"
	end)
	local function close_pane_action(): any
		if not split then
			return nil
		end
		return {
			label = ui.t("shell.split.close_pane") :: any,
			on_click = function()
				local splits_mod: any = boundary.load("@app/screens/shell/split")
				if splits_mod and splits_mod.evict_chat then
					splits_mod.evict_chat(chat)
				end
			end,
		}
	end
	return ui.column {
		id = `lane-{slot}`,
		class = "lane-tab side-chat-tab",
		provide = { session = chat },
		grow = 1,
		w_full = true,
		min_h = 0,
		ui.presence(pane_state, function(k: string): Node
			if k == "fork" then
				return forking(chat)
			elseif k == "deleted" then
				return ds.EmptyState {
					icon = "trash-bin-minimalistic",
					size = "sm",
					title = ui.t("chat.session.deleted_title") :: any,
					body = ui.t("chat.session.deleted_body") :: any,
					action = close_pane_action(),
					fill = true,
				}
			elseif k == "revoked" then
				return ds.EmptyState {
					icon = "shield-check",
					size = "sm",
					title = ui.t("chat.session.revoked_title") :: any,
					body = ui.t("chat.session.revoked_body") :: any,
					action = close_pane_action(),
					fill = true,
				}
			elseif k == "missing" then
				return ds.EmptyState {
					icon = "chat-round-line",
					size = "sm",
					title = ui.t("chat.session.missing_title") :: any,
					body = ui.t("chat.session.missing_body") :: any,
					action = close_pane_action(),
					fill = true,
				}
			elseif k == "offline" then
				return ds.EmptyState {
					icon = "wifi-off",
					size = "sm",
					title = ui.t("chat.session.offline_title") :: any,
					body = ui.t("chat.session.offline_body") :: any,
					action = {
						label = ui.t("common.retry") :: any,
						on_click = function()
							lanes.watch(slot, nil)
							lanes.watch(slot, chat, data.frozen == true, data.parent)
						end,
					},
					fill = true,
				}
			end
			local function lane_owner_driven_key(): string?
				if streamer.active:get() then
					return nil
				end
				local share = multiplayer.share_for(chat)
				if not share or share.role == "owner" then
					return nil
				end
				local s = view.session:get()
				if share.frozen == true or share.archived == true or (s ~= nil and s.id == chat and (s.frozen == true or s.archived == true)) then
					return nil
				end
				local odr = multiplayer.resolved_owner_driven_reason(chat, share, s)
				if not odr then
					return nil
				end
				local can_fork = settings_store.features:get().driving == true
				return `{share.role}|{odr}|{tostring(can_fork)}|{chat}`
			end
			local body: { [any]: any } = {
				grow = 1,
				w_full = true,
				min_h = 0,
				relative = true,
				ui.column {
					w_full = true,
					h_full = true,
					min_h = 0,
					pb = Dock.page_pad(),
					if split
						then ui.show(function(): boolean
							local f = Follow.following:get()
							return (f ~= nil and f.chat_id == chat) or lane_owner_driven_key() ~= nil
						end, ui.div {
							w_full = true,
							h = ui.raw(28, "clear split pane header above follow banner"),
							shrink = 0,
						})
						else nil,
					Follow.Banner(function(): string?
						return chat
					end),
					ControlGrants.Banner(function(): string?
						return chat
					end),
					ui.presence(lane_owner_driven_key, function(mode: string): Node
						local role, odr, fork_str = string.match(mode, "^([^|]*)|([^|]*)|([^|]*)|")
						local is_driver = role == "driver"
						local can_fork = fork_str == "true"
						local actions: { any } = {
							{
								label = locale.t("multiplayer.notes.button"),
								on_click = function()
									if split then
										route.open_session(chat)
									end
									local panel: any = boundary.load("@app/screens/panel")
									if panel and panel.show_notes then
										panel.show_notes()
									end
								end,
							},
						}
						if can_fork then
							table.insert(actions, {
								label = locale.t("multiplayer.fork.button"),
								primary = true,
								on_click = function()
									local modal: any = boundary.load("@app/screens/chat/fork_modal")
									if modal and modal.open_for then
										modal.open_for(chat)
									end
								end,
							})
						end
						return ui.div {
							id = "lane-owner-driven-banner",
							w_full = true,
							px = "$space.4",
							pt = "$space.2",
							ds.Callout {
								tone = if is_driver then "warning" else "info",
								icon = if is_driver then "shield-check" else "eye",
								title = if is_driver
									then ControlGrants.owner_driven_driver_message(odr)
									else ControlGrants.owner_driven_viewer_message(odr),
								actions = actions,
							},
						}
					end),
					ui.column { w_full = true, grow = 1, min_h = 0, relative = true, transcript, if split then nil else find.Bar() },
				},
				ui.div {
					absolute = true,
					left = 0,
					right = 0,
					top = 0,
					bottom = 0,
					pointer_events = "none",
					opacity = function(): number
						return if split and focused_now() then 0 else 1
					end,
					hidden = function(): boolean
						return split and focused_now()
					end,
					Dock.Dock {
						height = dock_h,
						viewer = viewer,
						split = split,
						id = `lane-composer-{slot}`,
						above = Typing.Bar(
							function(): string?
								return chat
							end,
							if not split then function(): string
								return lane_draft:peek()
							end else nil,
							if not split then function(): boolean
								return not viewer() and not multiplayer.is_composer_blocked(chat, view.session:get())
							end else nil,
							if not split then function(): boolean
								return Draft.has_text(lane_draft)
							end else nil
						),
						composer = TeamNotes.with_viewer_input(
							function() return chat end,
							viewer,
							messages,
							composer(chat, view, `lane.{slot}`, focus, open_model, split, if split then focused_now else nil, lane_draft, lane_atoms, dock_target),
							nil,
							{
								origin = function(): ds.ComposerOrigin?
									if streamer.active:get() or lanes.unsent:get()[chat] ~= nil then
										return nil
									end
									return GuestOrigin.resolve(chat, view.session:get())
								end,
								usage = function(): ds.ComposerUsage?
									if streamer.active:get() then
										return nil
									end
									local s = view.session:get()
									if not s or (s.context_tokens == nil and s.context_window == nil and s.api_usage == nil) then
										return nil
									end
									return { tokens = s.context_tokens, window = s.context_window, api = s.api_usage, month = sessions.now:get().monthly_usage }
								end,
							}
						),
					},
				},
			}
			if zone then
				for k, v in zone do
					body[k] = v
				end
				table.insert(body, DropOverlay { shown = carrying, id = `lane-drop-{slot}` })
				table.insert(body, DropOverlay { shown = carrying_session, id = `lane-drop-mention-{slot}`, label = ui.t("chat.composer.drop_to_mention") :: any })
				body.on_key = function(e: any): boolean
					if e.key == "Escape" and not e.shift and not e.cmd and not e.alt then
						if Follow.on_escape() then
							return true
						end
						local splits: any = boundary.load("@app/screens/shell/split")
						if splits and splits.unzoom and (splits.unzoom :: any)() == true then
							return true
						end
						local s = view.session:peek()
						return store.escape_chat(chat, s ~= nil and s.running == true)
					end
					return false
				end
			end
			return ui.column(body :: any)
		end, { grow = 1, w_full = true, min_h = 0 }),
	}
end)

return M
