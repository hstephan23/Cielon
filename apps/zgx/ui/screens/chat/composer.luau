-- The window's one composer, wired: it travels between a new chat (lifted to a little over the page's middle, opened out, its menus below) and a session (docked a

local finish = require("@ds/decoration").glass
local ds = require("@ds")
local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings_store = require("@app/screens/settings/store")
local MentionAccess = require("@app/screens/chat/mention_access")
local SendDestination = require("@app/screens/chat/send_destination")
local GuestOrigin = require("@app/screens/chat/guest_origin")
local Comments = require("@app/screens/chat/thread_comments")
local ControlGrants = require("@app/screens/chat/control_grants")
local Typing = require("@app/screens/chat/typing")
local TeamNotes = require("@app/screens/panel/team_notes")
local Draft = require("@ds/draft_text")
local Dictation = require("@app/screens/chat/dictation")
local motion = require("@ds/motion")
local Placement = require("@app/screens/chat/composer_place")
local Compass = require("@app/screens/chat/home_compass")
local T = require("@ds/transcript")
local prefs = require("@app/screens/settings/prefs")
local store = require("@app/screens/chat/store")
local lanes = require("@app/screens/chat/lanes")
local route = require("@app/screens/shell/route")
local streamer = require("@app/screens/shell/streamer")
local redact = require("@ds/redact")
local art = require("@app/screens/shell/art")
local shared = require("@app/screens/chat/shared")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local cloud = require("@account/cloud")
local org_cloud = require("@account/org_cloud")
local locale = require("@ds/locale")
local LinkNotice = require("@app/screens/chat/link_notice")
local CloudTray = require("@app/screens/chat/cloud_tray")
local Held = require("@app/screens/chat/held")
local CloudMachine = require("@app/screens/chat/cloud_machine")
local Where = require("@app/screens/chat/where")
local Warm = require("@app/screens/chat/warm")
local DropOverlay = require("@ds/drop_overlay")
local Asks = require("@app/screens/chat/asks")
local Invocations = require("@app/screens/chat/invocations")
local ZeronCommands = require("@app/screens/chat/zeron_commands")
local Appshots = require("@app/screens/chat/appshots")
local Carried = require("@app/screens/chat/carried")
local ComposerAtoms = require("@ds/composer_atoms")
local Completions = require("@app/screens/chat/completions")

local DOCK: SpringOptions = { stiffness = 730, damping = 54 }
local Dock = require("@app/screens/chat/dock")
local FOOT = Dock.GAP

local defaults = ui.persist("chat_new_defaults", {
	model = nil :: string?,
	effort = nil :: string?,
	fast = false,
	options = nil :: { [string]: string }?,
	access = "full" :: string?,
	plan = false,
	checkout = "local" :: string?,
	device = nil :: string?,
	project = nil :: string?,
	branch = nil :: string?,
})
local NONE: { [string]: any } = { fast = false, options = {}, plan = false }

local plugin_default_seen = ui.persist("chat_new_defaults_plugin", 0)

local FIELDS = { "model", "effort", "fast", "options", "access", "plan" }
local WHERE = { "checkout", "device", "project", "branch" }
local DRAFTED: { [string]: boolean } = { model = true, effort = true, fast = true, options = true }
local function default_of(models: { any }, harness: string?): any
	local first = nil
	for _, m in models do
		local h = harness or m.harness
		harness = h
		if m.harness == h then
			if m.default then
				return m
			end
			first = first or m
		end
	end
	return first
end
local function equal(a: any, b: any): boolean
	if type(a) == "table" or type(b) == "table" then
		local x: { [string]: any } = if type(a) == "table" then a else {}
		local y: { [string]: any } = if type(b) == "table" then b else {}
		for k, v in x do
			if y[k] ~= v then
				return false
			end
		end
		for k, v in y do
			if x[k] ~= v then
				return false
			end
		end
		return true
	end
	return a == b
end
local function same_pick(a: { [string]: any }?, b: { [string]: any }?): boolean
	if a == nil or b == nil then
		return a == b
	end
	for k in DRAFTED do
		if not equal(a[k], b[k]) then
			return false
		end
	end
	return true
end
local TRAY = ui.state("chat_tray", nil :: ("todos" | "tasks" | "queue")?)

local function Composer(): Node
	local splits_mod: any = require("@app/screens/shell/boundary").load("@app/screens/shell/split")
	local function lens_hides_composer(): boolean
		return splits_mod ~= nil and splits_mod.focused_lens ~= nil and splits_mod.focused_lens:get() ~= "chat"
	end
	local session_id = ui.computed(function(): string?
		local now = route.current:get()
		return if now.name == "session" then now.session else nil
	end)
	local function viewer(): boolean
		return Comments.viewer(session_id:get(), store.session:get())
	end
	local function new_chat(): boolean
		return session_id:get() == nil
	end
	local slide_to: string? = nil
	local launch = ui.state("chat_home_launch", nil :: Compass.Launch?)
	launch:set(nil)
	local form_new = ui.state("chat_composer_form_new", session_id:peek() == nil)
	form_new:set(session_id:peek() == nil)
	local snap = ui.state("chat_composer_snap", 0)
	local place_snap = ui.state("chat_composer_place_snap", true)
	local model_open = ui.state("chat_model_open", false)
	local function shown_new(): boolean
		return form_new:get()
	end
	local decoration = if finish then finish.composer(shown_new, function(): boolean
		return route.needs_project:get()
	end) else nil
	type ComposerSession = store.Session & { waiting: { any }?, steers: boolean? }
	local function open(): ComposerSession?
		local s = store.session:get()
		local id = session_id:get()
		if s and id and s.id == id and s.state == "ready" then
			return s :: ComposerSession
		end
		return nil
	end

	local model = shared.model
	local effort = ui.state("chat_effort", nil :: string?)
	local fast = ui.state("chat_fast", false)
	local options = ui.state("chat_options", {} :: { [string]: string })
	local access = ui.state("chat_access", "full" :: string?)
	local plan = ui.state("chat_plan", false)
	local device = ui.state("chat_device", nil :: string?)
	local checkout = ui.state("chat_checkout", "local" :: string?)
	local branch = ui.state("chat_branch", nil :: string?)
	local project = ui.state("chat_project", nil :: string?)
	local reach = ui.state("chat_reach", nil :: string?)
	local locals: { [string]: State<any> } =
		{ model = model, effort = effort, fast = fast, options = options, access = access, plan = plan }

	local applied: { [string]: any } = {}
	local was = ui.state("chat_composer_was", "?" :: string?)
	ui.effect(function()
		local id = session_id:get()
		local s = open()
		ui.batch(function()
			if id == nil then
				if was:peek() ~= nil then
					local d = defaults:peek()
					for _, k in FIELDS do
						local v = (d :: any)[k]
						if v == nil then
							v = NONE[k]
						end
						if not equal(locals[k]:peek(), v) then
							locals[k]:set(v)
						end
					end
					checkout:set(d.checkout)
					branch:set(d.branch)
					device:set(route.take_device() or d.device)
					local asked = route.take_project()
					project:set(if asked then asked.project elseif d.project ~= nil then d.project else route.current:peek().project)
				end
			elseif s then
				local all_picks = shared.picks:peek()
				local raw_pick = all_picks[id]
				if raw_pick then
					local any_kept = false
					for k in DRAFTED do
						local pv = raw_pick[k]
						if pv ~= nil then
							local own = (s :: any)[k]
							if not equal(own, pv) and not (pv == false and own == nil) then
								any_kept = true
								break
							end
						end
					end
					if not any_kept then
						local next = table.clone(all_picks)
						next[id] = nil
						shared.picks:set(next)
						raw_pick = nil
					end
				end
				local pick = raw_pick or {}
				for _, k in FIELDS do
					local v = (s :: any)[k]
					if DRAFTED[k] and pick[k] ~= nil then
						v = pick[k]
					end
					if v ~= nil and not equal(locals[k]:peek(), v) then
						locals[k]:set(v)
					elseif v == nil and (k == "model" or k == "effort") and locals[k]:peek() ~= nil then
						locals[k]:set(nil)
					end
					applied[k] = if v ~= nil then v else locals[k]:peek()
				end
				if s.device and device:peek() ~= s.device then
					device:set(s.device)
				end
				if s.project and project:peek() ~= s.project then
					project:set(s.project)
				end
			end
		end)
		if was:peek() ~= id then
			was:set(id)
		end
	end)
	local plugin_default = ui.shared("plugins.new_chat_model", nil :: any)
	ui.effect(function()
		local asked = plugin_default:get()
		if type(asked) ~= "table" or type(asked.model) ~= "string" then
			return
		end
		local seq = tonumber(asked.seq) or 0
		if seq <= plugin_default_seen:peek() then
			return
		end
		plugin_default_seen:set(seq)
		local d = table.clone(defaults:peek()) :: any
		d.model = asked.model
		d.effort = asked.effort
		defaults:set(d)
		if session_id:peek() == nil then
			ui.batch(function()
				locals.model:set(asked.model)
				if asked.effort ~= nil then
					locals.effort:set(asked.effort)
				end
			end)
		end
	end)
	ui.effect(function()
		local pick = route.project_pick:get()
		if pick == nil or session_id:peek() ~= nil or was:peek() ~= nil then
			return
		end
		local asked = route.take_project()
		if asked and project:peek() ~= asked.project then
			project:set(asked.project)
		end
	end)
	ui.effect(function()
		local pick = route.device_pick:get()
		if pick == nil or session_id:peek() ~= nil or was:peek() ~= nil then
			return
		end
		local d = route.take_device()
		ui.batch(function()
			local p = route.current:peek().project
			if project:peek() ~= p then
				project:set(p)
			end
			if d and device:peek() ~= d then
				device:set(d)
			end
		end)
	end)
	ui.effect(function()
		local picked: { [string]: any } = {}
		for _, k in FIELDS do
			picked[k] = locals[k]:get()
		end
		local where: { [string]: any } = {
			checkout = checkout:get(),
			device = device:get(),
			project = project:get(),
			branch = branch:get(),
		}
		local id = session_id:peek()
		if id == nil then
			if was:peek() ~= nil then
				return
			end
			local d = table.clone(defaults:peek()) :: any
			local changed = false
			for _, k in FIELDS do
				local v = picked[k]
				if not equal(d[k], v) then
					d[k] = v
					changed = true
				end
			end
			for _, k in WHERE do
				if d[k] ~= where[k] then
					d[k] = where[k]
					changed = true
				end
			end
			if changed then
				defaults:set(d)
			end
			return
		end
		local s = store.session:peek()
		if not s or s.id ~= id or s.state ~= "ready" then
			return
		end
		local pick: { [string]: any } = {}
		local picking = false
		for k in DRAFTED do
			local v = picked[k]
			local own = (s :: any)[k]
			if v ~= nil and not equal(own, v) and not (v == false and own == nil) then
				pick[k] = v
				picking = true
			end
		end
		local all = shared.picks:peek()
		local was_pick = all[id]
		local same = (was_pick == nil) == not picking
		if same and was_pick then
			for k in DRAFTED do
				if not equal(was_pick[k], pick[k]) then
					same = false
				end
			end
		end
		if not same then
			local next = table.clone(all)
			next[id] = if picking then pick else nil
			shared.picks:set(next)
		end
		local patch: { [string]: any } = {}
		local any_change = false
		for k, v in picked do
			if not DRAFTED[k] and v ~= nil and applied[k] ~= v and (s :: any)[k] ~= v then
				patch[k] = v
				applied[k] = v
				any_change = true
			end
		end
		if any_change then
			if patch.model then
				for _, m in store.catalog:peek().models do
					if m.value == patch.model then
						patch.harness = m.harness
						break
					end
				end
			end
			store.configure(id, patch)
		end
	end)

	local catalog_device = ui.state("chat_catalog_device", nil :: string?)
	local function run_device(): string?
		local d = device:get()
		if d == nil and session_id:get() == nil then
			local p = route.project:get()
			d = if p then p.device else nil
		end
		return d
	end
	local function catalog_device_of(d: string?): string?
		return if d == Where.ORG_CLOUD then Where.CLOUD else d
	end
	local function shows_catalog_of(d: string?): boolean
		local cat_d = catalog_device_of(d)
		local shown = (store.catalog:get() :: any).device
		return shown == cat_d or (shown == nil and (cat_d == nil or cat_d == sessions.now:get().here))
	end
	ui.effect(function()
		local d = catalog_device_of(run_device())
		if d ~= catalog_device:peek() then
			catalog_device:set(d)
			store.catalog_on(d)
		end
	end)
	ui.effect(function()
		local cat = store.catalog:get()
		if session_id:get() ~= nil then
			return
		end
		local d = catalog_device_of(run_device())
		if (cat :: any).complete ~= true or not shows_catalog_of(d) then
			return
		end
		local picked = model:peek()
		for _, m in cat.models do
			if m.value == picked then
				return
			end
		end
		local first = default_of(cat.models)
		if first then
			model:set(first.value)
			if first.effort then
				effort:set(first.effort)
			end
		end
	end)
	local where = Where.bind {
		device = device,
		project = project,
		checkout = checkout,
		branch = branch,
		active = new_chat,
	}
	local warm = Warm.bind {
		session = function(): string?
			return session_id:get()
		end,
		text = shared.text,
		owner = shared.owner,
		request = function(): any?
			if not new_chat() then
				return nil
			end
			local req = {
				model = model:get(),
				effort = effort:get(),
				fast = fast:get(),
				options = options:get(),
				access = access:get(),
				plan = plan:get(),
			}
			device:get()
			project:get()
			checkout:get()
			branch:get()
			if where.blocked:peek() then
				return nil
			end
			local p = where.plan()
			if p.cloud or p.worktree then
				return nil
			end
			local here = (sessions.now:peek() :: any).here
			if p.device ~= nil and p.device ~= here then
				return nil
			end
			for _, m in store.catalog:get().models do
				if m.value == req.model then
					(req :: any).harness = m.harness
					break
				end
			end
			if (req :: any).harness == nil then
				return nil
			end
			(req :: any).cwd = p.cwd;
			(req :: any).device = p.device
			return req
		end,
	}
	ui.effect(function()
		if new_chat() then
			local id = project:get()
			if route.new_chat_project:peek() ~= id then
				route.new_chat_project:set(id)
			end
		end
	end)

	local running = ui.computed(function(): boolean
		local s = open()
		return s ~= nil and s.running == true
	end)
	local own_notice = shared.own_notice
	local function foot_lane(id: string?): string?
		local lane = string.match(shared.at_foot:peek(), "^lane%.(.+)$")
		return if lane and id and lane == `split-{id}` then lane else nil
	end
	local asks = Asks.bind {
		id = function(): string?
			return session_id:peek()
		end,
		name = function(): string?
			local lane = foot_lane(session_id:peek())
			return if lane then `lane.{lane}` else nil
		end,
		session = open,
		chosen = shared.chosen,
		asked = ui.state("chat_asked_by", nil :: any),
		say = function(tone: string, key: string)
			own_notice:set { tone = tone, key = key, dismissable = true }
		end,
	}
	local queue = asks.queue
	local tasks = ui.computed(function(): { any }
		local out: { any } = {}
		local shown = store.session:get()
		local id = session_id:get()
		if shown and id and shown.id == id then
			out = lanes.tasks(id)
		end
		local first_ended = #out + 1
		for i, t in out do
			if t.ended then
				first_ended = i
				break
			end
		end
		for _, t in asks.tasks:get() do
			table.insert(out, first_ended, t)
			first_ended += 1
		end
		return out
	end)
	local notice_for = ui.state("chat_notice_for", "?")
	ui.effect(function()
		local id = session_id:get() or ""
		if notice_for:peek() ~= id then
			notice_for:set(id)
			own_notice:set(nil)
		end
	end)
	local machine = CloudTray.bind {
		chat = function(): string?
			return session_id:get()
		end,
		device = function(): string?
			local s = open()
			return s and s.device
		end,
		running = function(): boolean
			return running:get()
		end,
		queue = function(): { any }
			return queue:get()
		end,
		waiting = function(): { any }?
			local s = open()
			return s and s.waiting
		end,
		retry = function(message: string?)
			local id = session_id:peek()
			if id and message then
				store.retry(id, message)
			end
		end,
		sending = function(): boolean
			return CloudMachine.sending_last(store.messages)
		end,
	}
	local outbox = ui.computed(function(): { any }?
		local s = open()
		return s and s.waiting
	end)
	local removes_held = ui.state("chat_removes_held", nil :: { chat: string, can: boolean }?)
	ui.effect(function()
		local chat = session_id:get()
		if not chat or not CloudMachine.has_outbox(outbox:get()) then
			return
		end
		local known = removes_held:peek()
		if known and known.chat == chat then
			return
		end
		removes_held:set({ chat = chat, can = false })
		store.remove_held(chat, "zgx-asks-whether-it-can"):after(function()
			if session_id:peek() == chat then
				removes_held:set({ chat = chat, can = true })
			end
		end, function(err: any)
			local m = if type(err) == "table" and err.message then tostring(err.message) else tostring(err)
			if m ~= "unsupported" and session_id:peek() == chat then
				removes_held:set(nil)
			end
		end)
	end)
	local function can_remove_held(): boolean
		local known = removes_held:get()
		return known ~= nil and known.chat == session_id:get() and known.can
	end
	local shown_queue = ui.computed(function(): { any }
		local out: { any } = {}
		local now = machine.now()
		for _, q in queue:get() do
			local needs_copy = (q.at and now - q.at > CloudMachine.LONG_WAIT) or q.review_required == true
			if needs_copy then
				local row = table.clone(q)
				if q.at and now - q.at > CloudMachine.LONG_WAIT then
					row.age = CloudMachine.age_words(now - q.at)
				end
				if q.review_required == true and q.proposal_id then
					row.waiting = locale.s("multiplayer.proposals.queue_needs_review")
				end
				table.insert(out, row)
			else
				table.insert(out, q)
			end
		end
		local reason = machine.hold_reason()
		for _, h in Held.of(session_id:get()) do
			local blocked_prop = h.refused == true and h.staged_review ~= nil and h.staged_review.proposal_id ~= nil
			table.insert(out, {
				id = Held.PREFIX .. h.id,
				text = h.text,
				review_required = if blocked_prop then true else nil,
				proposal_id = if blocked_prop and h.staged_review then h.staged_review.proposal_id else nil,
				waiting = if blocked_prop then locale.s("multiplayer.proposals.queue_needs_review") elseif h.refused and not reason then nil else CloudMachine.held_label(reason),
			})
		end
		for _, row in CloudMachine.outbox_rows(outbox:get(), can_remove_held()) do
			table.insert(out, row)
		end
		return out
	end)
	local function send_error_notice(e: any): { [string]: any }
		local word = if type(e) == "table" then e.message elseif type(e) == "string" then e else nil
		if word == "too_large" then
			return { tone = "danger", key = "chat.composer.file_too_large", dismissable = true }
		end
		if type(word) == "string" then
			local lower = string.lower(word)
			if
				ControlGrants.is_provider_tos_error(word)
				or string.find(lower, "turn_already_used", 1, true)
				or string.find(lower, "grant_expired", 1, true)
				or string.find(lower, "grant_revoked", 1, true)
				or string.find(lower, "incompatible_host", 1, true)
				or string.find(lower, "command_already_dispatched", 1, true)
				or string.find(lower, "policy_denied", 1, true)
				or string.find(lower, "frozen", 1, true)
				or string.find(lower, "forbidden", 1, true)
			then
				local sid = session_id:peek()
				local odr = if sid then multiplayer.peek_resolved_owner_driven_reason(sid, nil, store.session:peek()) else nil
				return { tone = "danger", text = ControlGrants.error_message(word, odr), dismissable = true }
			end
		end
		return { tone = "danger", key = "chat.composer.didnt_send", dismissable = true }
	end
	local function release(chat: string, id: string)
		local e = Held.peek_entry(chat, id)
		if not e or not Held.belongs_to_current_identity(e, false) then
			return
		end
		local is_human = type(e.req) == "table" and (e.req :: any).human_only == true
		local current_session = store.session:peek()
		local removed_non_owner = multiplayer.peek_is_former_non_owner_share(chat)
			or (multiplayer.peek_share_for(chat) == nil and current_session ~= nil and current_session.id == chat and current_session.role == "viewer")
		if (not is_human and multiplayer.peek_is_composer_blocked(chat, current_session)) or removed_non_owner then
			local sh = multiplayer.peek_share_for(chat)
			local odr: string? = if not removed_non_owner and sh and sh.role == "viewer" and not sh.frozen
				then multiplayer.peek_resolved_owner_driven_reason(chat, sh, current_session)
				else nil
			local msg = if odr ~= nil
				then ControlGrants.provider_tos_message(odr)
				else ControlGrants.error_message(if removed_non_owner then "forbidden" else "grant_expired")
			Held.mark_refused(chat, id, msg)
			own_notice:set { tone = "danger", text = msg, dismissable = true }
			return
		end
		if e.staged_review and e.staged_review.proposal_id and not is_human then
			local guard = Comments.check_staged_proposal_send(chat, store.messages, e.staged_review, false)
			if not guard.ok then
				Held.mark_refused(chat, id, guard.message)
				own_notice:set { tone = "danger", text = guard.message or locale.s("multiplayer.proposals.error_stale_proposal"), dismissable = true }
				return
			end
		end
		local taken = Held.remove(chat, id)
		if not taken then
			return
		end
		local send_identity = shared.current_identity()
		local req_out = if type(taken.req) == "table" then table.clone(taken.req) else taken.req
		if type(req_out) == "table" and taken.staged_review and taken.staged_review.proposal_id and not (req_out :: any).human_only then
			(req_out :: any).proposal_apply = Comments.proposal_apply_binding(taken.staged_review)
		end
		store.send(req_out :: any):after(function(res: any)
			if shared.current_identity().key ~= send_identity.key then
				return
			end
			MentionAccess.sent(chat, taken.mention_access)
			local review: Comments.StagedReview? = taken.staged_review
			if review then
				local fallback = if type(req_out) == "table" then (req_out :: any).message_id else nil
				local sent_id, is_queued = Comments.extract_send_id(res, fallback)
				if sent_id and sent_id ~= "" then
					Comments.on_review_sent(chat, review.comment_id, sent_id, {
						queued = is_queued,
						base_request_message_id = review.base_request_message_id,
						proposal_id = review.proposal_id,
						acknowledge_stale = true,
						expected_rev_seq = review.expected_rev_seq,
						reviewed_room_head_seq = review.reviewed_room_head_seq,
						reviewed_conflict_files = review.reviewed_conflict_files,
						reviewed_conflict_proposal_ids = review.reviewed_conflict_proposal_ids,
					})
				end
			end
		end, function(err: any)
			local back = table.clone(taken)
			back.refused = true
			Held.add(chat, back)
			if shared.current_identity().key == send_identity.key then
				own_notice:set(send_error_notice(err))
			end
		end)
	end
	ui.effect(function()
		local chat = session_id:get()
		if not chat or machine.hold_reason() ~= nil or machine.session() == nil then
			return
		end
		for _, e in Held.of(chat) do
			if not e.refused then
				release(chat, e.id)
			end
		end
	end)
	local mention_atoms = ui.computed(function(): { any }
		local list = shared.atoms:get()
		local out: { any } = {}
		for _, atom in list do
			local d = if type(atom) == "table" then atom.data else nil
			if type(d) == "table" and (d.kind == "person" or d.kind == "agent" or d.kind == "navigator" or d.kind == "role") then
				table.insert(out, { data = d })
			end
		end
		return out
	end)
	local access_plan = ui.computed(function(): MentionAccess.Plan?
		if not auth.signed_in:get() or not settings_store.features:get().multiplayer then
			return nil
		end
		return MentionAccess.plan(session_id:get(), MentionAccess.picked(mention_atoms:get()), store.session:get())
	end)
	local notice = ui.computed(function(): any
		local mine = own_notice:get()
		if mine then
			if mine.key then
				local said = table.clone(mine)
				said.text = ui.t(mine.key):get()
				return said
			end
			return mine
		end
		local why = where.blocked:get()
		if why then
			return { tone = "warning", text = why }
		end
		local s = open()
		if s and s.notice then
			return s.notice
		end
		local host_unreachable, host = false, nil
		if s and s.device and s.device ~= sessions.here:get() then
			for _, d in sessions.devices:get() or {} do
				if d.id == s.device then
					host_unreachable = d.online == false
					host = redact.device(d.name, d.here or d.id == sessions.here:get(), d.cloud)
					break
				end
			end
		end
		local intent = Draft.has_text(shared.text) or #shared.cargo:get() > 0 or #queue:get() > 0
		return LinkNotice.of {
			connection = sessions.connection:get(),
			cloud = machine.cloud_link(intent),
			host_unreachable = host_unreachable,
			host = host,
			intent = intent,
		}
	end)

	local looked_up = ui.state("chat_catalog_asked", false)
	ui.on_mount(function()
		if store.catalog:peek().state ~= "ready" and not looked_up:peek() then
			looked_up:set(true)
			store.load_catalog()
		end
	end)
	ui.effect(function()
		local c = store.catalog:get()
		local d = catalog_device_of(run_device())
		if
			session_id:get() == nil
			and c.state == "ready"
			and (c :: any).complete ~= false
			and shows_catalog_of(d)
			and model:get() == nil
			and #c.models > 0
		then
			local first = default_of(c.models)
			model:set(first.value)
			effort:set(first.effort)
		end
	end)

	local function agent(): string?
		return Completions.agent_of(model:get(), if session_id:get() then open() else nil)
	end
	local function invocation_target(): Invocations.Target?
		local id = session_id:get()
		if id then
			local s = store.session:get()
			return { chat = id, device = if s and s.id == id then s.device else nil }
		end
		local p = route.project:get()
		if not p then
			return nil
		end
		local target: Invocations.Target = { space = p.id :: string, device = p.device :: string? }
		return target
	end
	local completions = Completions.bind {
		key = "chat",
		text = shared.text,
		agent = agent,
		target = invocation_target,
		files = function(): any
			local id = session_id:peek()
			if id then
				local s = store.session:peek()
				return { chat = id, device = if s and s.id == id then s.device else nil }
			end
			local p = route.project:peek()
			return if p then { space = p.id, device = p.device } else nil
		end,
		in_chat = function(): boolean
			return session_id:get() ~= nil
		end,
		run = function(name: string)
			ZeronCommands.run(name, session_id:peek())
		end,
		cargo = function(): { any }
			return shared.cargo:get()
		end,
		chat = function(): string?
			return session_id:get()
		end,
		session = function(): any
			local id = session_id:get()
			if not id then
				return nil
			end
			local s = store.session:get()
			return if s and s.id == id then s else nil
		end,
	}

	local editing = ui.state("chat_editing", nil :: { item: string, aside: string, aside_cargo: { any }?, aside_atoms: { any }? }?)
	local edits = Asks.queue_edits {
		id = function(): string?
			return session_id:peek()
		end,
		text = shared.text,
		atoms = shared.atoms,
		editing = editing,
		focus = function()
			shared.focus:add(1)
		end,
		say = function(tone: string, key: string)
			own_notice:set { tone = tone, key = key, dismissable = true }
		end,
		cargo = function(): { any }
			return shared.cargo:peek()
		end,
		set_cargo = function(list: { any })
			shared.cargo:set(list)
		end,
	}
	local end_edit = edits.finish
	ui.effect(function()
		local key = session_id:get() or ""
		if shared.showing() == key then
			return
		end
		if editing:peek() then
			end_edit("cancel")
		end
		shared.show(key)
	end)

	local arrived = ui.state("chat_composer_arrived", "?")
	ui.effect(function()
		local now = route.current:get()
		local pane = route.chat:get().session
		local chat = now.name == "session" or now.name == "home"
		local project = if now.name == "home" then now.project or "" else ""
		local at = `{now.name}|{now.session or ""}|{project}|{pane or ""}`
		if arrived:peek() == at then
			return
		end
		if route.take_keys_kept() or not chat then
			arrived:set(at)
			return
		end
		ui.after(0, function()
			if arrived:peek() == at then
				return
			end
			arrived:set(at)
			shared.focus:add(1)
		end)
	end)

	local function send(text: string, opts: { running_mode: string? }?): ...boolean
		local sid = session_id:peek()
		if sid then
			local s = store.session:peek()
			if multiplayer.peek_is_composer_blocked(sid, s) then
				local sh = multiplayer.peek_share_for(sid)
				if sh and sh.role == "viewer" and not sh.frozen then
					local odr = multiplayer.peek_resolved_owner_driven_reason(sid, sh, s)
					own_notice:set {
						tone = "danger",
						text = if odr ~= nil then ControlGrants.provider_tos_message(odr) else ControlGrants.error_message("grant_expired"),
						dismissable = true,
					}
				elseif not sh and (multiplayer.peek_is_former_non_owner_share(sid) or (s and s.id == sid and s.role == "viewer")) then
					own_notice:set { tone = "danger", text = ControlGrants.error_message("forbidden"), dismissable = true }
				end
				return false
			end
		end
		if editing:peek() then
			end_edit("commit")
			return
		end
		local zeron = completions.command_of(shared.text:peek())
		if zeron then
			ui.batch(function()
				shared.text:set("")
				shared.atoms:set({})
			end)
			ZeronCommands.run(zeron, session_id:peek())
			return
		end
		local running_mode = (opts and opts.running_mode) or prefs.send_while_running:peek()
		local kept_quotes = shared.quotes:peek()
		local cur_session = if sid then store.session:peek() else nil
		if cur_session and sid and cur_session.id ~= sid then
			cur_session = nil
		end
		local preview_draft = if shared.text:peek() ~= "" then shared.text:peek() else text
		local preview_info = SendDestination.classify_mentions(preview_draft, ComposerAtoms.live(shared.atoms), kept_quotes, cur_session, sid)
		local preview_fleet_mode = SendDestination.fleet_route_mode(preview_info, cur_session, sid, sid == nil, false)
		local bypasses_current_turn = preview_info.human_only or preview_fleet_mode == "route_navigator" or preview_fleet_mode == "dispatch_role"
		if sid and running:peek() and running_mode == "wait" then
			if not bypasses_current_turn then
				return false
			end
		end
		if sid and not bypasses_current_turn then
			local guard = Comments.check_staged_proposal_send(sid, store.messages, nil, false)
			if not guard.ok then
				own_notice:set { tone = "danger", text = guard.message or locale.s("multiplayer.proposals.error_stale_proposal"), dismissable = true }
				return false
			end
		end
		local intent = access_plan:peek()
		local shot = if not sid then Compass.capture(navigator.new_kind:peek() == "navigator") else nil
		local typed, carried, raw_draft, raw_atoms = shared.take()
		local invitation = MentionAccess.confirm(intent, raw_atoms)
		local pack = Carried.pack(carried, typed, text)
		local attachments = pack.attachments
		local words = Carried.settle(Invocations.encode(if pack.typed ~= "" then pack.typed else text), carried)
		local text_out = Carried.text(words, pack)
		local id = session_id:peek()
		local active_session = if id then store.session:peek() else nil
		if active_session and id and active_session.id ~= id then
			active_session = nil
		end
		local mention_info = SendDestination.classify_mentions(raw_draft, raw_atoms, kept_quotes, active_session, id)
		local fleet_mode, parent_nav_id, parent_nav_title = SendDestination.fleet_route_mode(mention_info, active_session, id, id == nil, false)
		if fleet_mode ~= nil then
			text_out = SendDestination.canonicalize_fleet_text(text_out, mention_info, active_session, id)
			words = SendDestination.canonicalize_fleet_text(words, mention_info, active_session, id)
		end
		local author_uid, author_name = Completions.current_author()
		own_notice:set(nil)
		if id then
			Typing.stop(id)
			local send_identity = shared.current_identity()
			local appshots = Appshots.of_cargo(carried)
			if fleet_mode == "route_navigator" or fleet_mode == "dispatch_role" then
				SendDestination.send_fleet {
					mode = fleet_mode,
					chat_id = id,
					text = text_out,
					attachments = attachments,
					appshots = appshots,
					mention_info = mention_info,
					parent_nav_id = parent_nav_id,
					parent_nav_title = parent_nav_title,
					open_child = function(child_id: string, child_title: string)
						lanes.open(id, { kind = "side_chat", id = child_id, title = child_title })
					end,
					on_success = function()
						if shared.current_identity().key ~= send_identity.key then
							return
						end
						MentionAccess.sent(id, invitation)
					end,
					on_error = function(e: any)
						if shared.current_identity().key ~= send_identity.key then
							return
						end
						own_notice:set(send_error_notice(e))
						if shared.text:peek() == "" then
							ComposerAtoms.apply(shared.text, shared.atoms, if #raw_atoms > 0 then raw_draft else text_out, raw_atoms)
						end
						shared.restore_cargo_of(id, carried)
					end,
				}
				return
			end
			local pick = shared.picks:peek()[id]
			local req: { [string]: any } = { session = id, text = text_out, attachments = attachments, appshots = appshots }
			if mention_info.human_only then
				req.human_only = true
				req.mentions = mention_info.mentions
			end
			if pick then
				for k, v in pick do
					req[k] = v
				end
				if pick.model then
					for _, m in store.catalog:peek().models do
						if m.value == pick.model then
							req.harness = m.harness
							break
						end
					end
					if not req.harness then
						req.harness = string.match(pick.model, "^([^/]+)/")
					end
				end
			end
			local staged_review: Comments.StagedReview? = nil
			local function deliver(message_id: string?)
				local queued = message_id == nil
				req.message_id = message_id
				if queued and staged_review and staged_review.proposal_id and not mention_info.human_only then
					req.proposal_apply = Comments.proposal_apply_binding(staged_review)
				end
				store.send(req :: any):after(function(res: any)
					if shared.current_identity().key ~= send_identity.key then
						return
					end
					MentionAccess.sent(id, invitation)
					if staged_review and not mention_info.human_only then
						local sent_id, is_queued = Comments.extract_send_id(res, message_id)
						if sent_id and sent_id ~= "" then
							Comments.on_review_sent(id, staged_review.comment_id, sent_id, {
								queued = queued or is_queued,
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
					if not queued and not mention_info.human_only and (req.model or req.effort or req.fast ~= nil or req.options) then
						local all = table.clone(shared.picks:peek())
						if same_pick(all[id], pick) then
							all[id] = nil
							shared.picks:set(all)
						end
					end
				end, function(e: any)
					if shared.current_identity().key ~= send_identity.key then
						return
					end
					own_notice:set(send_error_notice(e))
					if shared.text:peek() == "" then
						ComposerAtoms.apply(shared.text, shared.atoms, if #raw_atoms > 0 then raw_draft else text_out, raw_atoms)
					end
					shared.restore_cargo_of(id, carried)
					if staged_review then
						Comments.restore_staged_review(id, staged_review)
					end
				end)
			end
			if machine.hold_reason() then
				staged_review = if not mention_info.human_only then Comments.take_staged_review(id) else nil
				Held.add(id, {
					id = store.new_id(),
					at = os.time(),
					text = words,
					req = req,
					mention_access = invitation,
					staged_review = staged_review,
					cargo = carried,
					atoms = raw_atoms,
					org_id = send_identity.org_id,
					user_id = send_identity.user_id,
				})
				return
			end
			if not mention_info.human_only and running:peek() then
				if running_mode == "wait" then
					return
				end
				staged_review = Comments.take_staged_review(id)
				req.running_mode = running_mode
				if running_mode ~= "steer" then
					deliver(nil)
					return
				end
				local s = open()
				local can_direct_steer = s ~= nil
					and s.steers == true
					and #attachments == 0
					and #(req.appshots or {}) == 0
					and req.harness == nil
					and req.model == nil
					and req.effort == nil
					and req.fast == nil
					and req.options == nil
				if not can_direct_steer then
					deliver(nil)
					return
				end
			else
				staged_review = if not mention_info.human_only then Comments.take_staged_review(id) else nil
			end
			local mid = store.new_id()
			local catalog = store.catalog:peek()
			local from_h = T.session_harness(catalog, store.session:peek())
			local sw = if mention_info.human_only then nil else T.switch_row(catalog, from_h, req.harness, mid)
			local lane = foot_lane(id)
			local lists = { store.messages }
			if lane then
				table.insert(lists, lanes.view(lane).messages)
			end
			T.send(function()
				for _, list in lists do
					if list:index_of("id", mid) == nil then
						if sw and list:len() > 0 then
							local tail = list:at(list:len())
							local switch = sw :: T.Message
							if (not tail or tail.role ~= "switch") and list:index_of("id", switch.id) == nil then
								list:push(switch)
							end
						end
						list:push {
							id = mid,
							role = "user",
							text = words,
							attachments = Carried.shown(pack),
							waiting = if mention_info.human_only then nil else "sending",
							human_only = if mention_info.human_only then true else nil,
							author_user_id = if mention_info.human_only then author_uid else nil,
							author_name = if mention_info.human_only then author_name else nil,
						}
					end
				end
				deliver(mid)
			end, mid, if lane then `lane.{lane}` else nil)
			return
		end
		local req: store.Request = {
			text = text_out,
			attachments = attachments,
			appshots = Appshots.of_cargo(carried),
			project = project:peek(),
			device = device:peek(),
			checkout = checkout:peek(),
			branch = branch:peek(),
			model = model:peek(),
			effort = effort:peek(),
			fast = fast:peek(),
			options = options:peek(),
			access = access:peek(),
			plan = plan:peek(),
			human_only = if mention_info.human_only then true else nil,
			mentions = if mention_info.human_only then mention_info.mentions else nil,
		}
		for _, m in store.catalog:peek().models do
			if m.value == req.model then
				req.harness = m.harness
				break
			end
		end
		if where.blocked:peek() then
			return
		end
		local plan = where.plan()
		local failed = function(why: string?)
			own_notice:set { tone = "danger", text = why, key = if why then nil else "chat.composer.didnt_start", dismissable = true }
			if shared.text:peek() == "" then
				ComposerAtoms.apply(shared.text, shared.atoms, if #raw_atoms > 0 then raw_draft else text_out, raw_atoms)
			end
			shared.restore_cargo_of("", carried)
		end
		local function first_send_failed(chat_id: string, e: any)
			if session_id:peek() == chat_id then
				own_notice:set(send_error_notice(e))
				if shared.text:peek() == "" then
					ComposerAtoms.apply(shared.text, shared.atoms, if #raw_atoms > 0 then raw_draft else text_out, raw_atoms)
				end
			end
			shared.restore_cargo_of(chat_id, carried)
		end
		local function open_first(chat_id: string)
			store.open(chat_id)
			slide_to = chat_id
			route.open_session(chat_id)
			if shot and not req.human_only then
				shot.session = chat_id
				launch:set(shot)
			end
		end
		local is_nav = navigator.new_kind:peek() == "navigator"
		local nav_cfg = if is_nav then navigator.new_config() else nil
		if shot and nav_cfg and type(nav_cfg.avatar) == "string" and nav_cfg.avatar ~= "" then
			shot.avatar = nav_cfg.avatar
		end
		local dispatch_roles_after_create = not is_nav and fleet_mode == "dispatch_role"
		local function deliver_first_after_create(chat_id: string)
			-- Both local and cloud creation have succeeded by this point.
			-- Keep the identity intact when creation fails and Home is retried.
			if is_nav then
				navigator.clear_new_identity()
			end
			if dispatch_roles_after_create then
				SendDestination.send_fleet {
					mode = "dispatch_role",
					chat_id = chat_id,
					text = text_out,
					attachments = attachments,
					appshots = req.appshots,
					mention_info = mention_info,
					open_child = function(child_id: string, child_title: string)
						lanes.open(chat_id, { kind = "side_chat", id = child_id, title = child_title })
					end,
					on_success = function()
						MentionAccess.sent(chat_id, invitation)
					end,
					on_error = function(e: any)
						first_send_failed(chat_id, e)
					end,
				}
				return
			end
			store.send(req):after(function() MentionAccess.sent(chat_id, invitation) end, function(e: any)
				first_send_failed(chat_id, e)
			end)
		end
		if plan.cloud then
			warm.stop()
			local chat_id = store.new_id()
			req.project = plan.project
			req.device = plan.device
			req.branch = plan.branch
			req.session = chat_id
			req.fresh = true
			req.message_id = store.new_id()
			req.worktree = plan.worktree
			if not dispatch_roles_after_create then
				T.sent_here(req.message_id :: string)
				store.creating(req)
			end
			own_notice:set(nil)
			streamer.mark_created(chat_id, plan.project)
			open_first(chat_id)
			sessions
				.create({
					id = chat_id,
					project = plan.project,
					branch = plan.branch,
					cloud = true,
					cloud_scope = plan.cloud_scope,
					reach = reach:peek(),
					kind = if is_nav then "navigator" else nil,
					navigator = nav_cfg,
				})
				:after(function(made: any)
					local cwd = if type(made) == "table" then made.cwd else nil
					req.cwd = if type(cwd) == "string" and cwd ~= "" then cwd else nil
					reach:set(nil)
					if not dispatch_roles_after_create then
						store.created(chat_id)
					end
					deliver_first_after_create(chat_id)
				end, function(e: any)
					local msg = if type(e) == "table" and type(e.message) == "string" then e.message else nil
					local mapped = if msg then org_cloud.error_text(msg) else nil
					local why = if mapped and mapped ~= msg
						then mapped
						elseif msg and string.find(msg, " ", 1, true) then msg
						else nil
					if not dispatch_roles_after_create then
						store.create_failed(chat_id)
					end
					if route.current:peek().name == "session" and route.current:peek().session == chat_id then
						route.new_chat(plan.project)
						ui.after(0, function()
							failed(why)
						end)
					end
				end)
			return
		end
		own_notice:set { key = "chat.composer.starting", spinner = true }
		req.project = plan.project
		req.device = plan.device
		req.branch = plan.branch
		local warmed = if is_nav or dispatch_roles_after_create then nil else warm.take()
		sessions
			.create({
				id = warmed,
				project = plan.project,
				device = if plan.project then nil else plan.device,
				branch = plan.branch,
				cwd = if plan.worktree then nil else plan.cwd,
				cloud = plan.cloud,
				kind = if is_nav then "navigator" else nil,
				navigator = nav_cfg,
			})
			:after(function(made: any)
				local id = if plan.cloud and type(made) == "table" then made.id else made
				if type(id) ~= "string" then
					if nav_cfg then
						navigator.release_random_avatar(nav_cfg.avatar)
					end
					if warmed then
						store.unwarm(warmed)
					end
					failed()
					return
				end
				if plan.cloud then
					plan.cwd = if type(made.cwd) == "string" and made.cwd ~= "" then made.cwd else nil
				end
				req.session = id
				req.fresh = true
				req.message_id = store.new_id()
				if not dispatch_roles_after_create then
					T.sent_here(req.message_id :: string)
				end
				req.cwd = plan.cwd
				req.worktree = plan.worktree
				own_notice:set(nil)
				streamer.mark_created(id, plan.project)
				open_first(id)
				deliver_first_after_create(id)
			end, function(e: any)
				if nav_cfg then
					navigator.release_random_avatar(nav_cfg.avatar)
				end
				if warmed then
					store.unwarm(warmed)
				end
				local why = if plan.cloud and type(e) == "table" and type(e.message) == "string" and string.find(e.message, " ", 1, true)
					then e.message
					else nil
				failed(why)
			end)
	end

	local live_branch = ui.state("chat_live_branch", { key = "", name = nil :: string? })
	ui.effect(function()
		local s = open()
		if not s or not s.cwd then
			return
		end
		local key = `{s.id}|{s.cwd}|{if s.running then "run" else "idle"}`
		if live_branch:peek().key == key then
			return
		end
		local cwd, id = s.cwd, s.id
		local known = if live_branch:peek().key:sub(1, #id + 1) == `{id}|` then live_branch:peek().name else nil
		live_branch:set { key = key, name = known or (s :: any).branch }
		local here = sessions.now:peek().here
		local ok, answer = pcall(store.refs, cwd, if s.device ~= here then s.device else nil)
		if not ok or answer == nil then
			return
		end
		answer:after(function(list: any)
			if live_branch:peek().key ~= key then
				return
			end
			for _, ref in list or {} do
				if ref.current then
					live_branch:set { key = key, name = ref.name }
					break
				end
			end
		end, function() end)
	end)
	local accounts = shared.model_accounts(run_device)
	local branch_fixed_state = ui.computed(function(): ds.ComposerFixed?
		local s = open()
		if not s then
			return nil
		end
		local path: string?, project: string? = nil, nil
		if s.project then
			for _, p in sessions.projects:get() do
				if p.id == s.project then
					path, project = p.path, p.name
					break
				end
			end
		end
		local lb = live_branch:get()
		local name = if lb.key:sub(1, #s.id + 1) == `{s.id}|` then lb.name else (s :: any).branch
		local dev = (s :: any).device
		local on: string? = nil
		if dev then
			local here_id = sessions.here:get()
			for _, d in sessions.devices:get() do
				if d.id == dev then
					on = redact.device(d.name, d.here or d.id == here_id, d.cloud)
					break
				end
			end
			if on == nil and cloud.is_org_device(dev) then
				local org_name = if streamer.active:get() then nil else org_cloud.org_name()
				on = if org_name
					then locale.s("chat.where.org_cloud_named", { org = org_name })
					else locale.s("chat.where.org_cloud")
			end
		end
		local is_cloud = cloud.on_device(dev)
		local machine = if is_cloud then cloud.session_for(s.id, dev) else nil
		local look = if project and s.project then route.look(s.project) else nil
		return {
			device = on,
			name = name,
			cloud = is_cloud,
			reach = if machine then machine.reach else nil,
			worktree = path ~= nil and s.cwd ~= nil and s.cwd ~= path,
			project = project,
			hue = if project and s.project then (if look then look.hue else route.hue(s.project)) else nil,
			src = if look then look.src else nil,
			emoji = if look then look.emoji else nil,
		}
	end)
	local function branch_fixed(): ds.ComposerFixed?
		return branch_fixed_state:get()
	end

	local dictation = Dictation.bind(shared.text, function(): string
		local edit = editing:get()
		return `{session_id:get() or ""}|{if edit then edit.item else ""}|{route.current:get().name}`
	end, function(): boolean
		return asks.question:get() ~= nil or asks.approval:get() ~= nil or route.current:get().name == "settings" or route.current:get().name == "plugin"
	end, "main")

	local function is_disabled(): boolean
		local s = store.session:get()
		local id = session_id:get()
		if not id then
			return false
		end
		return multiplayer.is_composer_blocked(id, s)
	end

	local prev_typing_chat: string? = nil
	ui.effect(function()
		local id = session_id:get()
		if prev_typing_chat and prev_typing_chat ~= id then
			Typing.stop(prev_typing_chat)
		end
		prev_typing_chat = id
		if not id or id == "" then
			return
		end
		if streamer.active:get() or not Typing.can_toggle_share_draft(id) then
			Typing.stop(id)
			return
		end
		local disabled = is_disabled()
		local is_viewer = viewer()
		local is_editing = editing:get() ~= nil
		local is_hidden = lens_hides_composer()
		local can_type = not disabled and not is_viewer and not is_editing and not is_hidden
		if not can_type then
			Typing.stop(id)
			return
		end
		local sharing = Typing.is_sharing_draft(id)
		local _len = Draft.size(shared.text)
		if not Draft.has_text(shared.text) then
			Typing.stop(id)
			return
		end
		if not sharing then
			Typing.on_draft_change(id, ".", true)
			return
		end
		local sample = Draft.sub(shared.text, 1, 1024)
		if string.find(sample, "%S") == nil then
			sample = shared.text:get()
		end
		Typing.on_draft_change(id, sample, true)
	end)
	ui.on_cleanup(function()
		if prev_typing_chat then
			Typing.stop(prev_typing_chat)
			prev_typing_chat = nil
		end
	end)
	local draft_route_kind = ui.computed(function(): string
		if string.match(Draft.sub(shared.text, 1, 32), "^%s*/") ~= nil then
			return "slash"
		end
		if Draft.holds(shared.text, "@") then
			return "at"
		end
		return ""
	end)
	local destination = ui.computed(function(): ds.ComposerDestination?
		local id = session_id:get()
		local s = open()
		local rk = draft_route_kind:get()
		local is_slash = rk == "slash"
		local has_at = rk == "at"
		local raw = if is_slash or has_at then shared.text:get() else ""
		local quotes = shared.quotes:get()
		local pick = if id then shared.picks:get()[id] else nil
		local reconfigures = SendDestination.reconfigures(
			s,
			{ model = model:get(), effort = effort:get(), fast = fast:get(), options = options:get() },
			pick
		)
		return SendDestination.resolve {
			chat_id = id,
			session = if id then (s or store.session:get()) else nil,
			text = raw,
			atoms = mention_atoms:get(),
			quotes = quotes,
			running = running:get(),
			running_mode = prefs.send_while_running:get(),
			can_steer = not (s ~= nil and s.steers == false),
			reconfigures = reconfigures,
			disabled = is_disabled(),
			asking = asks.question:get() ~= nil or asks.approval:get() ~= nil,
			editing = editing:get() ~= nil,
			local_command = is_slash and completions.command_of(raw) ~= nil,
			access_plan = access_plan:get(),
			is_unsent = id == nil,
		} :: ds.ComposerDestination?
	end)

	local guest_origin = ui.computed(function(): ds.ComposerOrigin?
		return GuestOrigin.resolve(session_id:get(), store.session:get())
	end)
	ui.effect(function()
		local origin = guest_origin:get()
		if origin ~= nil then
			GuestOrigin.ensure_members(origin.owner_id)
		end
	end)
	local function origin_now(): ds.ComposerOrigin?
		if streamer.active:get() then
			return nil
		end
		return guest_origin:get()
	end
	local function usage_now(): ds.ComposerUsage?
		if streamer.active:get() then
			return nil
		end
		local s = open()
		if not s or (s.context_tokens == nil and s.context_window == nil and s.api_usage == nil) then
			return nil
		end
		return { tokens = s.context_tokens, window = s.context_window, api = s.api_usage, month = sessions.now:get().monthly_usage }
	end

	local composer_sizes = ui.state("chat_composer_sizes", nil :: ds.ComposerSizes?)
	local function composer(): Node
		return ds.Composer {
			dictation = dictation,
			on_sizes = function(sizes: ds.ComposerSizes)
				composer_sizes:set(sizes)
				if sizes.context == snap:peek() and sizes.ready and not sizes.settling then
					place_snap:set(false)
				end
				if math.abs(shared.dock_h:peek() - sizes.presented) > 0.01 then
					shared.dock_h:set(sizes.presented)
				end
				if math.abs(shared.dock_target:peek() - sizes.target) > 0.01 then
					shared.dock_target:set(sizes.target)
				end
				if math.abs(shared.dock_rest:peek() - sizes.rest) > 0.01 then
					shared.dock_rest:set(sizes.rest)
				end
			end,
			keep = "chat",
			toolbar_id = "composer-toolbar",
			open_model = shared.open_model,
			model_open = model_open,
			tray = TRAY,
			aside = function(): number?
				return shared.pill_width_of("jump", shared.at_foot:get()):get()
			end,
			on_pill_width = shared.pill_teller("waiting", "window"),
			value = shared.text,
			atoms = shared.atoms,
			placeholder = ui.computed(function(): string
				if new_chat() then
					if navigator.new_kind:get() == "navigator" then
						return locale.s("chat.home.navigator_placeholder")
					elseif project:get() then
						return locale.s("chat.home.project_placeholder")
					end
				end
				return locale.s("chat.composer.placeholder")
			end),
			expanded = shown_new,
			snap = snap,
			menus_below = shown_new,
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
			harnesses = function(): { ds.Harness }
				return store.catalog:get().harnesses
			end,
			models_loading = function(): boolean
				local catalog = store.catalog:get() :: store.Catalog & { complete: boolean? }
				return catalog.complete ~= true
			end,
			model_label = function(): string?
				local s = open()
				if s and s.model == model:get() then
					return s.model_label
				end
				return nil
			end,
			default_model = function(): string?
				local s = open()
				if not s or s.model ~= nil or s.harness == nil then
					return nil
				end
				local m = default_of(store.catalog:get().models, s.harness)
				return m and m.value
			end,
			models = function(): { ds.Model }
				return store.catalog:get().models
			end,
			accounts = accounts.accounts,
			account_group = accounts.account_group,
			on_account = accounts.on_account,
			on_accounts_open = accounts.on_accounts_open,
			usage = usage_now,
			on_usage_open = function()
				route.settings("usage")
			end,
			over_art = function(): boolean
				return shown_new() and ((finish ~= nil and finish.enabled()) or art.showing:get())
			end,
			project = project,
			projects = where.projects,
			on_new_project = function()
				local add: any = require("@app/screens/shell/boundary").load("@app/screens/shell/add_project")
				if add then
					add.open()
				end
			end,
			device = device,
			devices = where.devices,
			checkout = checkout,
			branch = branch,
			branches = where.branches,
			branches_empty = where.branches_empty,
			branch_fixed = branch_fixed,
			origin = origin_now,
			on_reach = function(r: string)
				local s = open()
				local machine = if s then cloud.session_for(s.id, (s :: any).device) else nil
				if machine then
					cloud.set_session_reach(machine.chat, r)
				end
			end,
			reach = reach,
			reach_default = function(): string?
				if device:get() == Where.ORG_CLOUD then
					return org_cloud.reach()
				end
				return cloud.reach()
			end,
			cargo = shared.cargo,
			on_remove_cargo = shared.remove_cargo,
			cargo_chip = Carried.chip_spec,
			on_attach = function()
				ui.open_files({ title = ui.t("chat.composer.attach_files"):get(), multiple = true }):after(function(files: any)
					if files and #files > 0 then
						shared.attach_files(files)
					end
				end, function() end)
			end,
			on_files = function(files: { any })
				shared.dropping:set({})
				shared.drop_files(files)
			end,
			on_paste_image = function(): boolean
				store.paste_image():after(function(path: string?)
					if type(path) == "string" and path ~= "" then
						shared.attach_pasted_image(path)
					end
				end, function() end)
				return true
			end,
			drop_overlay = false,
			-- The composer also accepts false to leave a blocked draft in place.
			on_send = send :: (string, { running_mode: string? }?) -> (),
			on_stop = function()
				local id = session_id:peek()
				if id then
					store.interrupt(id)
				end
			end,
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
				local atoms = mention_atoms:get()
				local rk = draft_route_kind:get()
				local is_slash = rk == "slash"
				local has_at = rk == "at"
				if not is_slash and not has_at and #atoms == 0 then
					return false
				end
				local raw = if is_slash or has_at then shared.text:get() else ""
				if is_slash and completions.command_of(raw) ~= nil then
					return true
				end
				local id = session_id:get()
				local s = if id then (open() or store.session:get()) else nil
				return SendDestination.bypasses_running_wait(raw, atoms, shared.quotes:get(), s, id)
			end,
			on_escape = function(): boolean
				local splits: any = require("@app/screens/shell/boundary").load("@app/screens/shell/split")
				if splits and splits.unzoom and (splits.unzoom :: any)() == true then
					return true
				end
				return store.escape()
			end,
			queue = shown_queue,
			can_steer = function(): boolean
				local s = open()
				return running:get() and s ~= nil and s.steers == true
			end,
			turn_running = function(): boolean
				return running:get()
			end,
			on_queue_send = function(row: string)
				local held, chat = Held.id_of(row), session_id:peek()
				if CloudMachine.outbox_id(row) then
					return
				elseif not held then
					asks.on_queue_send(row)
				elseif chat and not machine.hold_reason() then
					release(chat, held)
				end
			end,
			on_queue_review = function(_row: string, proposal_id: string)
				local chat = session_id:peek()
				local proposals_mod: { open_proposals_tab: (string?, string?) -> () }? =
					require("@app/screens/shell/boundary").load("@app/screens/chat/proposals")
				if proposals_mod and proposals_mod.open_proposals_tab then
					proposals_mod.open_proposals_tab(chat, proposal_id)
				end
			end,
			on_queue_edit = function(row: string)
				local held, chat = Held.id_of(row), session_id:peek()
				if CloudMachine.outbox_id(row) then
					return
				elseif not held then
					edits.on_queue_edit(row)
					return
				end
				local peeked = if chat then Held.peek_entry(chat, held) else nil
				if not peeked or not Held.belongs_to_current_identity(peeked, false) then
					return
				end
				local e = if chat then Held.remove(chat, held) else nil
				if e then
					local words, draft = e.req.text or e.text, shared.text:peek()
					if draft == "" and type(e.atoms) == "table" and #e.atoms > 0 then
						ComposerAtoms.apply(shared.text, shared.atoms, words, e.atoms)
					else
						shared.text:set(if draft == "" then words else `{draft}\n\n{words}`)
					end
					if chat and e.cargo and #e.cargo > 0 then
						shared.restore_cargo_of(chat, e.cargo)
					end
					if chat and e.staged_review then
						Comments.restore_staged_review(chat, e.staged_review)
					end
				end
			end,
			on_queue_save = edits.on_queue_save,
			on_queue_cancel = edits.on_queue_cancel,
			on_queue_remove = function(row: string)
				local held, chat = Held.id_of(row), session_id:peek()
				if held then
					if chat and Held.belongs_to_current_identity(Held.peek_entry(chat, held), false) then
						Held.remove(chat, held)
					end
					return
				end
				local sent = CloudMachine.outbox_id(row)
				if sent then
					if chat and can_remove_held() then
						local message = nil
						for _, w in outbox:peek() or {} do
							if w.id == sent then
								message = w.message
								break
							end
						end
						store.remove_held(chat, sent, message):after(function()
							if message then
								Comments.on_queue_cancelled(chat, message)
							end
						end, function()
							own_notice:set { tone = "danger", key = "chat.composer.didnt_remove", dismissable = true }
						end)
					end
					return
				end
				Comments.on_queue_cancelled(chat, row)
				asks.on_queue_remove(row)
			end,
			on_queue_reorder = function(from: number, to: number)
				local own = #queue:peek()
				if from <= own and to <= own then
					asks.on_queue_reorder(from, to)
				end
			end,
			todos = asks.todos,
			tasks = tasks,
			on_open_task = function(ref: string)
				local id = session_id:peek()
				if id then
					lanes.open_task(id, ref)
				end
			end,
			on_answer_task = function(ref: string, answer: string)
				local id = session_id:peek()
				if id then
					lanes.answer_task(id, ref, answer, function()
						own_notice:set { tone = "danger", key = "chat.delegates.failed", dismissable = true }
					end)
				end
			end,
			on_stop_task = function(task: string)
				local id = session_id:peek()
				if not id then
					return
				end
				local child = lanes.child_of(task)
				if child then
					sessions.stop(child):after(function() end, function()
						own_notice:set { tone = "danger", key = "chat.delegates.stop_failed", dismissable = true }
					end)
					return
				end
				store.stop_task(id, task):after(function() end, function()
					own_notice:set { tone = "danger", key = "chat.composer.couldnt_stop_task", dismissable = true }
				end)
			end,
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
			notice = notice,
			destination = destination,
			review_link = function(): ds.ComposerReviewLink?
				return Comments.staged_review_link(session_id:get(), store.messages)
			end,
			on_dismiss_notice = function()
				own_notice:set(nil)
			end,
			on_notice_action = machine.wake,
			alerts = machine.alerts,
			on_alert_action = machine.on_alert,
			on_dismiss_alert = machine.dismiss,
			disabled = is_disabled,
			focus = shared.focus,
			mentions = completions.lists,
			on_mention = completions.on_mention,
			mention_enabled = completions.enabled,
			mention_empty = completions.empty,
			mention_sections = completions.sections,
			draft_key = function(): any
				return session_id:get() or ""
			end,
		}
	end

	local page = ui.ref()
	local prompt_box = ui.ref()
	local function travel(): number
		local t = shared.prompt_lift:get()
		return if t > 0 and new_chat() and not motion.reduced() then t else 0
	end
	local function from_dock(axis: "x" | "y"): number
		local t = travel()
		if t == 0 then return 0 end
		local box = prompt_box:peek()
		if not box then return 0 end
		if axis == "x" then return (shared.prompt_origin.x - (box.x or 0) - (box.width or 0) / 2) * t end
		return (shared.prompt_origin.y - (box.y or 0) - (box.height or 0) / 2) * t
	end
	local page_h = ui.state("chat_page_h", 0)
	local composer_zone = shared.drop_zone("composer")
	local counted = false
	ui.on_mount(function()
		if not counted then
			counted = true
			shared.composer_mounted()
		end
	end)
	ui.on_cleanup(function()
		if counted then
			counted = false
			shared.composer_gone()
		end
	end)
	local rest_tall = ui.computed(function(): number?
		local sizes = composer_sizes:get()
		return if sizes then sizes.rest else nil
	end)
	local function presented_height(): number
		local sizes = composer_sizes:get()
		return if sizes then sizes.presented else shared.dock_h:get()
	end
	local function target_y(): number
		if not new_chat() then
			return 0
		end
		local h = page.height or 0
		if h <= 0 then
			h = page_h:get()
		end
		local tall = presented_height()
		if tall <= 0 then
			tall = shared.dock_h:get()
		end
		local rest = rest_tall:get() or tall
		return Placement.dock_offset(h, rest, tall, FOOT, Dock.hero_offset())
	end
	local GLIDE = { duration = 260, ease = "out(3)" }
	local place = ui.state("chat_composer_place", 0)
	local was_new: boolean? = nil
	local hold = ui.state("chat_composer_hold", 0)
	local held_tall: number? = nil
	local gliding, holding: any = nil, nil
	local glide_goal: number? = nil
	local function cancel_glide()
		if gliding then gliding:cancel(); gliding = nil end
		glide_goal = nil
	end
	local function cancel_hold()
		if holding then holding:cancel(); holding = nil end
	end
	local function glide_to(y: number)
		local immediate = motion.reduced() or place_snap:get()
		if not immediate and gliding and glide_goal == y then return end
		cancel_glide()
		if immediate or math.abs(place:peek() - y) < 0.5 then
			place:set(y)
			return
		end
		glide_goal = y
		gliding = anime.animate(place, { value = y, duration = GLIDE.duration, ease = GLIDE.ease })
	end
	ui.on_cleanup(function()
		cancel_glide()
		cancel_hold()
	end)
	ui.effect(function()
		local y = target_y()
		local nc = new_chat()
		local switched = was_new ~= nil and nc ~= was_new
		was_new = nc
		local sent = switched and not nc and slide_to ~= nil
		if switched and nc then
			slide_to = nil
		end
		if switched and not sent then
			ui.batch(function()
				place_snap:set(true)
				form_new:set(nc)
				snap:set(snap:peek() + 1)
			end)
		elseif sent then
			ui.batch(function()
				place_snap:set(false)
				form_new:set(nc)
			end)
		else
			form_new:set(nc)
		end
		if nc then
			cancel_glide()
			place:set(y)
			local tall = presented_height()
			if model_open:get() then
				cancel_hold()
				local height = held_tall or tall
				held_tall = height
				hold:set(height - tall)
			elseif held_tall then
				held_tall = nil
				cancel_hold()
				if motion.reduced() then hold:set(0)
				else holding = anime.animate(hold, { value = 0, duration = GLIDE.duration, ease = GLIDE.ease }) end
			end
			return
		end
		cancel_hold()
		held_tall = nil
		hold:set(0)
		glide_to(y)
	end)
	local chat_was: string? = route.chat:peek().session
	ui.effect(function()
		local now = route.chat:get().session
		if now ~= chat_was then
			chat_was = now
			if slide_to ~= nil and now == slide_to then
				place_snap:set(false)
				return
			end
			slide_to = nil
			ui.batch(function()
				place_snap:set(true)
				snap:set(snap:peek() + 1)
			end)
		end
	end)
	return ui.overlay {
		ref = page,
		opacity = function(): number
			return if route.current:get().name == "plugin" or lens_hides_composer() then 0 else 1
		end,
		on_resize = function(size: { w: number, h: number })
			if size.h >= 1 and math.abs(page_h:peek() - size.h) >= 1 then
				page_h:set(size.h)
			end
		end,
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		pointer_events = "none",
		ui.row {
			absolute = true,
			pointer_events = "none",
			left = 0,
			right = 0,
			top = function(): any
				return if new_chat() then "50%" else nil
			end,
			bottom = function(): any
				return if new_chat() then nil else FOOT
			end,
			px = function(): any
				return Dock.sides(viewer(), true)
			end,
			justify = "center",
			id = "chat-composer-dock",
			y = function(): number
				if not new_chat() then
					return place:get()
				end
				local tall = presented_height()
				if tall <= 0 then
					tall = shared.dock_h:get()
				end
				local rest = rest_tall:get() or tall
				local at = Placement.new_offset(page.height or 0, rest, tall, FOOT, Dock.hero_offset())
				return at + hold:get()
			end,
			ui.column {
				ref = prompt_box,
				w_full = true,
				pointer_events = "none",
				max_w = ui.spring(
					ui.computed(function(): number
						return Dock.measure(viewer())
					end),
					DOCK
				),
				ui.show(function(): boolean
					return not streamer.active:get() and not route.needs_project:get() and route.current:get().name ~= "plugin" and not lens_hides_composer()
				end, Typing.Bar(function(): string?
					return session_id:get()
				end, function(): string
					return shared.text:peek()
				end, function(): boolean
					return not is_disabled() and not viewer() and not new_chat()
				end, function(): boolean
					return Draft.has_text(shared.text)
				end)),
				ui.div {
					id = "chat-composer",
					x = if motion.horizon then function() return from_dock("x") end else nil,
					y = if motion.horizon then function() return from_dock("y") end else nil,
					scale = if motion.horizon then function() return 1 - 0.86 * travel() end else nil,
					opacity = if motion.horizon then function() return 1 - travel() ^ 2 end else nil,
					hook = "chat.composer",
					on_pointer_move = if decoration then decoration.move else nil,
					if decoration then decoration.frame else nil,
					provide = { session = session_id },
					w_full = true,
					pointer_events = function(): any
						return if lens_hides_composer() then "none" else "auto"
					end,

					on_file_hover = composer_zone.on_file_hover,
					on_file_drop = composer_zone.on_file_drop,
					drop_when = composer_zone.drop_when,
					on_drag_over = composer_zone.on_drag_over,
					on_drag_leave = composer_zone.on_drag_leave,
					on_hover = if decoration then function(inside: boolean)
						decoration.hover(inside)
						composer_zone.on_hover(inside)
					end else composer_zone.on_hover,
					on_drop = composer_zone.on_drop,
					ui.show(function(): boolean
						return not route.needs_project:get() and route.current:get().name ~= "plugin" and not lens_hides_composer()
					end, TeamNotes.with_viewer_input(function(): string?
						return session_id:get()
					end, viewer, store.messages, composer(), function(size)
						if size.h > 0 then
							shared.dock_h:set(size.h)
							shared.dock_target:set(size.h)
						end
					end, {
						origin = origin_now,
						usage = usage_now,
						toolbar_id = "inline-comment-toolbar",
					})),
				},
			},
		},
		Compass.departure(launch, session_id),
		DropOverlay { shown = shared.carrying, id = "chat-drop" },
		DropOverlay { shown = shared.carrying_session, id = "chat-drop-mention", label = ui.t("chat.composer.drop_to_mention") :: any },
	}
end

return Composer
