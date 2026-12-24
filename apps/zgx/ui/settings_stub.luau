local host = require("@app/screens/settings/host")
local api = require("@account/api")
local auth = require("@account/auth")

local M = {}

local calls = ui.state("settings_stub_calls", {} :: { string })
local voice = ui.state("settings_stub_voice", { cohere = "absent", supported = true } :: any)
local refuse = ui.state("settings_stub_refuse", false)
local role = ui.state("settings_stub_role", "admin")
local about_next = ui.state("settings_stub_about_next", "ok")
local delete_word = ui.state("settings_stub_delete_word", "ok")
local step_up_word = ui.state("settings_stub_step_up_word", "ok")
local keys_mode = ui.state("settings_stub_keys", "some")
local signing_keys = {
	{ key = "k_dev", fingerprint = "9f3a 21c0 77be 04d1 aa10 bb20 cc30 dd40", device_name = "dev", device_id = "d_dev", this_device = false, created_at = 1793600000 },
	{ key = "k_old", fingerprint = "0b0b 1c1c 2d2d 3e3e 4f4f 5a5a 6b6b 7c7c", device_name = "old-laptop", device_id = "d_old", this_device = false, created_at = 1780000000, revoked_at = 1785000000 },
	{ key = "k_mac", fingerprint = "a1b2 c3d4 e5f6 0718 2930 4a5b 6c7d 8e9f", device_name = "Ada's MacBook Pro", device_id = "d_mac", this_device = true, created_at = 1790000000 },
}
local signing_in: { ok: any, bad: any }? = nil
local hold_mutations = false
local held_replies: { { ok: ((any) -> ())?, bad: ((any) -> ())?, value: any, word: string? } } = {}
local function waiting(): any
	local p = {}
	function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
		signing_in = { ok = ok, bad = bad }
	end
	return p
end
local function signed_in_again(word: string?)
	local w = signing_in
	signing_in = nil
	if not w then
		return
	end
	if word then
		if w.bad then
			w.bad({ message = word })
		end
	elseif w.ok then
		w.ok(true)
	end
end
local photo_word = ui.state("settings_stub_photo_word", "ok")
local last_crop = ui.state("settings_stub_last_crop", {} :: any)
local photo_n = 0

local function log(entry: string)
	calls:push(entry)
end

local function settled(value: any, word: string?): any
	local p = { done = true, value = if word then nil else value, error = if word then { message = word } else nil }
	function p.after(self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
		if word then
			if bad then
				bad({ message = word })
			end
		elseif ok then
			ok(value)
		end
	end
	return p
end

local function maybe_held(value: any, word: string?, hold: boolean?): any
	local defer = if hold == nil then hold_mutations else hold
	if defer then
		local p = { done = false, value = if word then nil else value, error = if word then { message = word } else nil }
		function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
			table.insert(held_replies, { ok = ok, bad = bad, value = value, word = word })
		end
		return p
	end
	return settled(value, word)
end

local function change(value: any): any
	if refuse:peek() then
		refuse:set(false)
		return maybe_held(nil, "refused")
	end
	return maybe_held(value)
end

local me = { first_name = "Ada", last_name = "Lovelace", name = "Ada Lovelace", email = "ada@example.net" }
local card: api.Card = {
	username = "ada",
	first_name = "Ada",
	number = 1815,
	joined_on = "2026-10-31",
	badges = {},
	scene = 0,
	holo = "glyph",
	sky = 0,
}
local members = {
	{ id = "om_ada", user_id = "user_ada", name = "Ada Lovelace", email = "ada@example.net", role = "admin", you = true, username = "ada" },
	{ id = "om_grace", user_id = "user_grace", name = "Grace Hopper", email = "grace@example.net", role = "member", username = "grace" },
	{ id = "om_alan", user_id = "user_alan", name = "Alan Turing", email = "alan@example.net", role = "member", username = "alan" },
}
local invitations = {
	{ id = "inv_1", email = "edsger@example.net", state = "pending", created_at = "2026-10-30T10:00:00Z" },
	{ id = "inv_2", email = "barbara@example.net", state = "expired", created_at = "2026-10-01T10:00:00Z" },
}
local orgs = {
	{ id = "om_ada", organization_id = "org_1", name = "Analytical Engines", role = "admin" },
}
local policies = {
	allowWholeOrgShare = true,
	allowLocalHostDrivers = true,
	allowLocalVaultLeases = false,
	defaultLocalApprovalOwnerOnly = true,
	orgCloudEnabled = false,
	orgCloudMemberMonthlyCreditCap = nil,
}
local features = {
	multiplayer = true,
	driving = true,
	orgCloud = true,
	orgCatalog = true,
}
local pending_invitations: { any } = {}
local engine: { [string]: any } = {
	WorktreeStorage = {
		settings = { enabled = false, hibernate = false, idleHours = 48, archiveDays = 7, budgetGb = 40, compilerCache = false },
		supported = true,
		compilerAvailable = false,
	},
	GetWorktreeSettings = {
		settings = { useCustomDirectory = false },
		defaultDirectory = "~/.zeron/worktrees",
		effectiveDirectory = "~/.zeron/worktrees",
	},
	GetTitleSettings = {},
	GetNativeSubagents = { switchable = { "claude-code" }, off = {} },
	GetCodeMode = { supported = { "codex", "muse" }, enabled = {} },
	GetZeronMcpOnly = { supported = { "claude-code", "codex", "pi" }, on = {} },
	GetBackgroundSettings = { keepRunningAfterQuit = true },
}
local function deep_clone(v: any): any
	if type(v) ~= "table" then
		return v
	end
	local out = {}
	for k, val in v do
		out[k] = deep_clone(val)
	end
	return out
end
local navigator_builtins: { any } = {
	{
		id = "auto-crew",
		name = "Auto Fleet",
		scope = "builtin",
		description = "Builds a fleet from connected harnesses with available capacity and isolates worktrees as needed.",
		requireReviewer = false,
		crossHarnessReview = true,
		allowHarnesses = {},
		denyHarnesses = {},
		defaultTarget = { kind = "sameHost" },
		roles = {
			{
				role = "implementer",
				description = "Writes code and tests in isolated worktrees when parallelized.",
				preferred = {},
				defaultIsolation = "auto",
				enabled = true,
			},
			{
				role = "scout",
				description = "Read-only exploration and research on the shared checkout.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = true,
			},
			{
				role = "reviewer",
				description = "Read-only diff auditor verifying correctness and tests.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = true,
			},
			{
				role = "integrator",
				description = "Short-lived specialist resolving git merge conflicts.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = true,
			},
		},
	},
	{
		id = "cross-review",
		name = "Cross-Review Fleet",
		scope = "builtin",
		description = "Requires a read-only reviewer on a different harness from the implementer before landing changes.",
		requireReviewer = true,
		crossHarnessReview = true,
		allowHarnesses = {},
		denyHarnesses = {},
		defaultTarget = { kind = "sameHost" },
		roles = {
			{
				role = "implementer",
				description = "Primary implementation worker (prefers Codex, then Claude Code).",
				preferred = {
					{ harness = "codex", target = { kind = "sameHost" } },
					{ harness = "claude-code", target = { kind = "sameHost" } },
				},
				defaultIsolation = "auto",
				enabled = true,
			},
			{
				role = "reviewer",
				description = "Independent read-only reviewer (prefers Claude Code, then Antigravity/Codex).",
				preferred = {
					{ harness = "claude-code", target = { kind = "sameHost" } },
					{ harness = "antigravity", target = { kind = "sameHost" } },
					{ harness = "codex", target = { kind = "sameHost" } },
				},
				defaultIsolation = "shared",
				enabled = true,
			},
			{
				role = "scout",
				description = "Fast read-only codebase scout.",
				preferred = {
					{ harness = "antigravity", target = { kind = "sameHost" } },
					{ harness = "claude-code", target = { kind = "sameHost" } },
				},
				defaultIsolation = "shared",
				enabled = true,
			},
		},
	},
	{
		id = "cloud-parallel",
		name = "Cloud Parallel Fleet",
		scope = "builtin",
		description = "Runs implementation and tests in parallel Cloud sandboxes and verifies the patches before landing.",
		requireReviewer = false,
		crossHarnessReview = true,
		allowHarnesses = {},
		denyHarnesses = {},
		defaultTarget = { kind = "cloud" },
		roles = {
			{
				role = "implementer",
				description = "Parallel worker running on an isolated Cloud sandbox.",
				preferred = {},
				defaultIsolation = "cloud",
				enabled = true,
			},
			{
				role = "tester",
				description = "Verification worker running suites on Cloud.",
				preferred = {},
				defaultIsolation = "cloud",
				enabled = true,
			},
			{
				role = "reviewer",
				description = "Local read-only reviewer checking incoming patches.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = true,
			},
		},
	},
}
-- Keep the simulated engine independent from the UI cache. Tests can update
-- the profile or connections as another window would, without a local save.
local navigator_profile = ui.state("settings_stub_navigator", {
	defaultCrewPresetId = "auto-crew",
	defaultAvatar = nil,
	defaultWorkerAccess = "inherit",
	defaultRequireReviewer = false,
	maxConcurrentWorkers = 4,
	maxRetriesPerTask = 3,
	maxDepth = 1,
	stallTimeoutSecs = 300,
	errorLoopThreshold = 4,
	softBudgetUsd = nil,
	landMode = "merge",
	defaultWritePolicy = "whenQuiescent",
	presets = {},
} :: { [string]: any })
local navigator_harnesses = ui.state("settings_stub_navigator_harnesses", nil :: { any }?)
local hold_navigator_reads = ui.state("settings_stub_hold_navigator_reads", false)

ui.command {
	id = "settings_stub.navigator_config",
	title = "Record the Navigator configuration for a new chat",
	run = function()
		local navigator = require("@account/navigator")
		log(`navigator.new_config:{ui.json.encode(navigator.new_config())}`)
	end,
}

ui.command {
	id = "settings_stub.navigator_avatar_distribution",
	title = "Sample fallback avatar hashing across distinct chat IDs",
	run = function()
		local navigator = require("@account/navigator")
		local counts: { [string]: number } = {}
		for i = 1, 256 do
			local id = navigator.avatar_for(nil, string.format("chat-%04d-4abc-8def-%012d", i, i * 2654435761 % 1000000000)).id
			counts[id] = (counts[id] or 0) + 1
		end
		log(`navigator.avatar_distribution:{ui.json.encode(counts)}`)
	end,
}

local function navigator_all_presets(cfg: { [string]: any }): { any }
	local out = deep_clone(navigator_builtins)
	local by_id: { [string]: number } = {}
	for i, preset in out do
		by_id[preset.id] = i
	end
	for _, preset in (cfg.presets or {}) do
		local copy = deep_clone(preset)
		local idx = by_id[copy.id]
		if idx then
			copy.scope = "builtin"
			out[idx] = copy
		else
			table.insert(out, copy)
			by_id[copy.id] = #out
		end
	end
	return out
end
local function navigator_settings_reply(): { [string]: any }
	local s = deep_clone(navigator_profile:peek())
	return {
		settings = s,
		allPresets = navigator_all_presets(s),
	}
end
local function navigator_crew_reply(): { [string]: any }
	local navigator_settings = navigator_profile:peek()
	local all_presets = navigator_all_presets(navigator_settings)
	local active_preset = all_presets[1]
	for _, p in all_presets do
		if p.id == navigator_settings.defaultCrewPresetId then
			active_preset = p
			break
		end
	end
	return {
		preset = deep_clone(active_preset),
		availablePresets = all_presets,
		harnesses = navigator_harnesses:peek() or {
			{
				harness = "claude-code",
				displayName = "Claude Code",
				installed = true,
				connected = true,
				headroom = "healthy",
				headroomNote = "Plenty of headroom",
				models = { "claude-sonnet-4-6", "claude-opus-4-6" },
				modelDetails = {
					{ id = "claude-sonnet-4-6", label = "Claude Sonnet 4.6", reasoningLevels = { "low", "medium", "high" }, default = true },
					{ id = "claude-opus-4-6", label = "Claude Opus 4.6", reasoningLevels = { "medium", "high", "max" }, default = false },
				},
				allowedByPreset = true,
			},
			{
				harness = "codex",
				displayName = "Codex",
				installed = true,
				connected = true,
				headroom = "healthy",
				headroomNote = "Healthy capacity",
				models = { "gpt-5.3-codex", "gpt-5.4" },
				modelDetails = {
					{ id = "gpt-5.3-codex", label = "GPT-5.3 Codex", reasoningLevels = { "low", "medium", "high", "xhigh" }, default = true },
					{ id = "gpt-5.4", label = "GPT-5.4", reasoningLevels = { "low", "medium", "high", "xhigh" }, default = false },
				},
				allowedByPreset = true,
			},
			{
				harness = "antigravity",
				displayName = "Antigravity",
				installed = true,
				connected = true,
				headroom = "low",
				headroomNote = "Low session headroom",
				models = { "gemini-3.1-pro", "gemini-3-flash" },
				modelDetails = {
					{ id = "gemini-3.1-pro", label = "Gemini 3.1 Pro", reasoningLevels = { "low", "medium", "high" }, default = true },
					{ id = "gemini-3-flash", label = "Gemini 3 Flash", reasoningLevels = { "minimal", "low", "medium", "high" }, default = false },
				},
				allowedByPreset = true,
			},
		},
		workerAccess = navigator_settings.defaultWorkerAccess,
		requireReviewer = navigator_settings.defaultRequireReviewer,
		maxConcurrentWorkers = navigator_settings.maxConcurrentWorkers,
		maxRetriesPerTask = navigator_settings.maxRetriesPerTask,
		maxDepth = navigator_settings.maxDepth,
		softBudgetUsd = navigator_settings.softBudgetUsd,
		landMode = navigator_settings.landMode,
		writePolicy = navigator_settings.defaultWritePolicy,
		cloudAvailable = true,
	}
end
local banners = { desktop = true, background_only = true, agent_updates = true }
local error_reporting = { enabled = true, envDisabled = false }

local function find(list: { any }, id: string): number?
	for i, item in list do
		if item.id == id then
			return i
		end
	end
	return nil
end

local PARAKEET_LANGUAGES = { "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it", "lt", "lv", "mt", "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "uk" }
local COHERE_LANGUAGES = { "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh" }
local answers: { [string]: (arg: any) -> any } = {
	["account.me"] = function()
		return settled(table.clone(me))
	end,
	["dictation.call"] = function(arg: any)
		local v = voice:peek()
		return settled(if arg.op == "status"
			then {
				supported = v.supported,
				models = {
					{ id = "parakeet-ultra-q8", name = "Parakeet Ultra", size = 740363168, memory = 1150000000, installed = true, present = true, marks = { "nvidia", "moondream" }, languages = PARAKEET_LANGUAGES },
					{ id = "cohere-transcribe-2-nano-q6", name = "Cohere Transcribe 2 Nano", size = 447513632, memory = 700000000, installed = false, present = false, clean = true, marks = { "cohere" }, languages = COHERE_LANGUAGES },
					{ id = "cohere-transcribe-2-q6", name = "Cohere Transcribe 2", size = 1864739200, memory = 2200000000, installed = v.cohere == "installed", present = v.cohere ~= "absent", slow = true, clean = true, marks = { "cohere" }, languages = COHERE_LANGUAGES },
				},
			}
			elseif arg.op == "inputs" then {}
			else nil)
	end,
	["account.rename"] = function(name: string)
		local r = change(nil)
		if r.error then
			return r
		end
		local first, rest = string.match(name, "^(%S+)%s*(.*)$")
		me.name, me.first_name, me.last_name = name, first or name, rest or ""
		return settled(table.clone(me))
	end,
	["account.set_title"] = function(title: string)
		local r = change(nil)
		if r.error then
			return r
		end
		me.title = if title ~= "" then title else nil
		return settled(table.clone(me))
	end,
	["account.photo_size"] = function()
		return settled({ w = 1200, h = 800 })
	end,
	["account.set_photo"] = function(arg: any)
		local r = change(nil)
		if r.error then
			return r
		end
		if photo_word:peek() ~= "ok" then
			local word = photo_word:peek()
			photo_word:set("ok")
			return settled(nil, word)
		end
		photo_n += 1
		me.avatar = string.format("https://staging.zeron.sh/auth/avatars/%032x", photo_n)
		last_crop:set({ x = arg.x, y = arg.y, side = arg.side })
		return settled(table.clone(me))
	end,
	["account.photo_file"] = function()
		return settled("assets/favicons/zeron.png")
	end,
	["account.remove_photo"] = function()
		me.avatar = nil
		return settled(table.clone(me))
	end,
	["account.delete"] = function(arg: any)
		local word = delete_word:peek()
		if arg.confirm ~= me.email then
			return settled(nil, "invalid")
		elseif word ~= "ok" then
			return settled(nil, word)
		end
		return settled(true)
	end,
	["account.delete_signed_in"] = function(arg: any)
		local word = step_up_word:peek()
		if arg.confirm ~= me.email then
			return settled(nil, "invalid")
		elseif word == "wait" then
			return waiting()
		elseif word ~= "ok" then
			return settled(nil, word)
		end
		return settled(true)
	end,
	["account.signing_keys"] = function()
		if keys_mode:peek() == "none" then
			return settled({ keys = {}, new_keys = {} })
		end
		local out = {}
		for _, k in signing_keys do
			table.insert(out, table.clone(k))
		end
		return settled({ keys = out, new_keys = { "k_dev" } })
	end,
	["account.revoke_key"] = function(key: string)
		for _, k in signing_keys do
			if k.key == key then
				k.revoked_at = 1793700000
			end
		end
		return settled(true)
	end,
	["account.members"] = function()
		local out = {}
		for _, m in members do
			table.insert(out, table.clone(m))
		end
		return settled(out)
	end,
	["account.invitations"] = function()
		if role:peek() ~= "admin" then
			return settled(nil, "refused")
		end
		local out = {}
		for _, i in invitations do
			table.insert(out, table.clone(i))
		end
		return settled(out)
	end,
	["account.remove_member"] = function(arg: any)
		local r = change(nil)
		if not r.error then
			local at = find(members, arg.id)
			if at then
				table.remove(members, at)
			end
		end
		return r
	end,
	["account.set_role"] = function(arg: any)
		local r = change(nil)
		if not r.error then
			local at = find(members, arg.id)
			if at then
				members[at].role = arg.role
			end
		end
		return r
	end,
	["account.revoke_invite"] = function(arg: any)
		local r = change(nil)
		if not r.error then
			local at = find(invitations, arg.id)
			if at then
				table.remove(invitations, at)
			end
		end
		return r
	end,
	["account.resend_invite"] = function()
		return change(nil)
	end,
	["account.rename_org"] = function()
		return change(nil)
	end,
	["settings.engine"] = function(arg: any)
		local m = arg.method
		if m == "GetNavigatorSettings" then
			return maybe_held(navigator_settings_reply(), nil, hold_navigator_reads:peek())
		elseif m == "SetNavigatorSettings" then
			local r = change(nil)
			if r.error then
				return r
			end
			local incoming = deep_clone(arg.params or {})
			if type(incoming.presets) ~= "table" then
				incoming.presets = {}
			end
			incoming.maxConcurrentWorkers = math.clamp(tonumber(incoming.maxConcurrentWorkers) or 4, 1, 12)
			incoming.maxRetriesPerTask = math.clamp(tonumber(incoming.maxRetriesPerTask) or 3, 1, 10)
			incoming.maxDepth = math.clamp(tonumber(incoming.maxDepth) or 1, 1, 3)
			incoming.stallTimeoutSecs = math.clamp(tonumber(incoming.stallTimeoutSecs) or 300, 60, 3600)
			incoming.errorLoopThreshold = math.clamp(tonumber(incoming.errorLoopThreshold) or 4, 2, 12)
			if type(incoming.defaultWorkerAccess) ~= "string" or incoming.defaultWorkerAccess == "" then
				incoming.defaultWorkerAccess = "inherit"
			end
			if type(incoming.landMode) ~= "string" or incoming.landMode == "" then
				incoming.landMode = "merge"
			end
			if incoming.defaultWritePolicy ~= "readOnly" and incoming.defaultWritePolicy ~= "whenQuiescent" then
				incoming.defaultWritePolicy = "whenQuiescent"
			end
			local all = navigator_all_presets(incoming)
			local has_default = false
			for _, p in all do
				if p.id == incoming.defaultCrewPresetId then
					has_default = true
					break
				end
			end
			if not has_default then
				incoming.defaultCrewPresetId = "auto-crew"
			end
			navigator_profile:set(incoming)
			return maybe_held(navigator_settings_reply())
		elseif m == "ListCrew" then
			return maybe_held(navigator_crew_reply(), nil, hold_navigator_reads:peek())
		elseif m == "ContinueNavigator" then
			log(`settings.engine:ContinueNavigator:{ui.json.encode(arg.params or {})}`)
			return settled({ ok = true, status = "active" })
		elseif m == "LandMissionTask" then
			log(`settings.engine:LandMissionTask:{ui.json.encode(arg.params or {})}`)
			return settled({ status = "landed" })
		elseif m == "DiscardMissionTask" then
			log(`settings.engine:DiscardMissionTask:{ui.json.encode(arg.params or {})}`)
			return settled({ ok = true })
		elseif m == "RestoreMissionWorktree" then
			log(`settings.engine:RestoreMissionWorktree:{ui.json.encode(arg.params or {})}`)
			return settled({ ok = true })
		end
		if m == "WorktreeStorage" then
			local p = arg.params
			local value = table.clone(engine[m])
			log(`settings.engine:WorktreeStorage:{p.action}`)
			if p.action == "configure" then
				local result = change(nil)
				if result.error then
					return result
				end
				value.settings = p.settings
				engine[m] = value
			elseif p.action == "preview" then
				value.bytes = 2000000000
				value.shared = 0
				value.projectedBytes = 0
				value.rows = {
					{ id = "t1", path = "/work/repo/task", branch = "cielon/app", phase = "Ready", reason = "Idle cache expired", chats = { "abc" }, checkoutBytes = 40000000, bytes = 2000000000, pinned = false, action = "Clear", token = "plan" },
					{ path = "/work/repo/older", phase = "Unmanaged", reason = "Existing checkout · report only", checkoutBytes = 30000000 },
				}
			end
			return settled(value)
		end
		if string.sub(m, 1, 3) == "Set" then
			local r = change(nil)
			if r.error then
				return r
			end
			local get = "Get" .. string.sub(m, 4)
			if m == "SetZeronMcpOnly" or m == "SetCodeMode" or m == "SetNativeSubagents" then
				log(`settings.engine:{m}:{arg.params.harness}:{arg.params.targetDeviceId or ""}`)
			end
			if m == "SetWorktreeSettings" then
				local w = table.clone(engine[get])
				w.settings = arg.params
				engine[get] = w
			elseif m == "SetTitleSettings" or m == "SetBackgroundSettings" then
				engine[get] = arg.params
			elseif m == "SetZeronMcpOnly" then
				local cur = engine[get]
				local on = table.clone(cur.on)
				local idx = table.find(on, arg.params.harness)
				if arg.params.enabled and not idx then
					table.insert(on, arg.params.harness)
				elseif not arg.params.enabled and idx then
					table.remove(on, idx)
				end
				engine[get] = { supported = cur.supported, on = on }
			elseif m == "SetCodeMode" then
				local cur = engine[get]
				local enabled = table.clone(cur.enabled)
				local idx = table.find(enabled, arg.params.harness)
				if arg.params.enabled and not idx then
					table.insert(enabled, arg.params.harness)
				elseif not arg.params.enabled and idx then
					table.remove(enabled, idx)
				end
				engine[get] = { supported = cur.supported, enabled = enabled }
			end
			return settled(engine[get])
		end
		return settled(engine[m])
	end,
	["notifications.get"] = function()
		if refuse:peek() then
			refuse:set(false)
			return settled(nil, "failed")
		end
		return settled(table.clone(banners))
	end,
	["notifications.set"] = function(arg: any)
		local r = change(nil)
		if not r.error then
			for k, v in arg do
				banners[k] = v
			end
		end
		return r
	end,
	["errors.get"] = function()
		return settled({
			enabled = error_reporting.enabled and not error_reporting.envDisabled,
			envDisabled = error_reporting.envDisabled,
		})
	end,
	["errors.set"] = function(on: any)
		local r = change(nil)
		if r.error then
			return r
		end
		error_reporting.enabled = on == true
		return settled({
			enabled = error_reporting.enabled and not error_reporting.envDisabled,
			envDisabled = error_reporting.envDisabled,
		})
	end,
	["agents.update"] = function()
		return settled(nil)
	end,
	["agents.set_update_policy"] = function()
		return settled(nil)
	end,
	["about.check"] = function()
		local next = about_next:peek()
		if next == "pending" then
			return { done = false, after = function() end }
		elseif next ~= "ok" then
			return settled(nil, next)
		end
		return settled({ latest = "0.2.140", available = true })
	end,
	["about.apply"] = function()
		local next = about_next:peek()
		if next == "pending" then
			return { done = false, after = function() end }
		elseif next ~= "ok" then
			return settled(nil, next)
		end
		return settled({ version = "0.2.140" })
	end,
	["fonts.list"] = function()
		return settled({
			{ family = "Fira Code", mono = true },
			{ family = "Inter", mono = false },
			{ family = "JetBrains Mono", mono = true },
			{ family = "Noto Serif", mono = false },
		})
	end,
	["wallpaper.keep"] = function(arg: any)
		local name = string.match(arg.path, "[^/]+$") or arg.path
		return settled({ path = arg.path, name = name, w = 512, h = 512 })
	end,
	["sessions.set_navigator"] = function(arg: any)
		log(`sessions.set_navigator:{ui.json.encode(arg or {})}`)
		return settled({ ok = true })
	end,
}

local function detail(arg: any): string
	if type(arg) == "string" then
		return arg
	elseif type(arg) == "table" then
		return arg.id or arg.method or arg.name or arg.path or ""
	elseif type(arg) == "boolean" then
		return tostring(arg)
	end
	return ""
end

local stub = host :: any
stub.call = function(name: string, arg: any?): any
	log(if detail(arg) ~= "" then `{name}:{detail(arg)}` else name)
	local answer = answers[name]
	return if answer then answer(arg) else settled(nil)
end
stub.invoke = function(name: string, arg: any?)
	log(if detail(arg) ~= "" then `{name}:{detail(arg)}` else name)
	if name == "account.cancel_step_up" then
		signed_in_again("cancelled")
	end
end
stub.open_files = function(_opts: any): any
	log("open_files")
	return settled({ { path = "assets/favicons/zeron.png", name = "zeron.png", size = 1, type = "image/png" } })
end

local apis = api :: any
apis.username = function(): any
	log("account.username")
	return settled(nil)
end
apis.check = function(name: string): any
	log(`account.check_username:{name}`)
	return settled({ available = true })
end
apis.card = function(name: string): any
	log(`account.card:{name}`)
	return settled(table.clone(card))
end
apis.orgs = function(): any
	log("account.orgs")
	local out = {}
	for _, o in orgs do
		local entry = table.clone(o)
		if entry.organization_id == "org_1" then
			entry.role = role:peek()
		end
		table.insert(out, entry)
	end
	return settled(out)
end
apis.create_org = function(name: string, opts: { edge_url: string?, server_secret: string? }?): any
	local suffix = ""
	if type(opts) == "table" then
		if type(opts.server_secret) == "string" and opts.server_secret ~= "" then
			suffix ..= `:secret={opts.server_secret}`
		end
		if type(opts.edge_url) == "string" and opts.edge_url ~= "" then
			suffix ..= `:edge={opts.edge_url}`
		end
	end
	log(`account.create_org:{name}{suffix}`)
	local r = change(nil)
	if r.error then
		return r
	end
	local id = `org_{#orgs + 1}`
	table.insert(orgs, { id = `om_{#orgs + 1}`, organization_id = id, name = name, role = "admin" })
	return settled({ organization_id = id })
end
apis.switch_org = function(id: string): any
	log(`account.switch_org:{id}`)
	if refuse:peek() then
		refuse:set(false)
		return settled(nil, "refused")
	end
	local cur = table.clone(auth.account:peek() :: any)
	cur.organization_id = id
	auth.account:set(cur)
	return settled({ organization_id = id })
end
apis.leave_org = function(id: string): any
	log(`account.leave_org:{id}`)
	local r = change(true)
	if r.error then
		return r
	end
	for i, o in orgs do
		if o.organization_id == id then
			table.remove(orgs, i)
			break
		end
	end
	return r
end
apis.delete_org = function(id: string, confirm: string): any
	log(`account.delete_org:{id}`)
	local word = delete_word:peek()
	if confirm ~= "Analytical Engines" then
		return settled(nil, "invalid")
	elseif word ~= "ok" then
		return settled(nil, word)
	end
	return settled(true)
end
apis.delete_org_signed_in = function(id: string, confirm: string): any
	log(`account.delete_org_signed_in:{id}`)
	local word = step_up_word:peek()
	if confirm ~= "Analytical Engines" then
		return settled(nil, "invalid")
	elseif word == "wait" then
		return waiting()
	elseif word ~= "ok" then
		return settled(nil, word)
	end
	return settled(true)
end
apis.pending_invitations = function(): any
	log("account.pending_invitations")
	local out = {}
	for _, i in pending_invitations do
		table.insert(out, table.clone(i))
	end
	return settled(out)
end
apis.accept_invitation = function(id: string): any
	log(`account.accept_invitation:{id}`)
	local r = change(nil)
	if r.error then
		return r
	end
	for idx, inv in pending_invitations do
		if inv.id == id then
			table.insert(orgs, { id = `om_{#orgs + 1}`, organization_id = inv.organization_id, name = inv.organization_name or inv.organization_id, role = inv.role or "member" })
			table.remove(pending_invitations, idx)
			return settled({ ok = true, organization_id = inv.organization_id, role = inv.role or "member" })
		end
	end
	return settled({ ok = true, organization_id = "org_2", role = "member" })
end
apis.decline_invitation = function(id: string): any
	log(`account.decline_invitation:{id}`)
	local r = change(true)
	if r.error then
		return r
	end
	for idx, inv in pending_invitations do
		if inv.id == id then
			table.remove(pending_invitations, idx)
			break
		end
	end
	return r
end
apis.org_policies = function(id: string): any
	log(`account.org_policies:{id}`)
	local out = table.clone(policies) :: any
	out.features = table.clone(features)
	return settled(out)
end
apis.update_org_policies = function(id: string, patch: { [string]: any }, clear: { string }?): any
	log(`account.update_org_policies:{id}`)
	if refuse:peek() then
		refuse:set(false)
		return maybe_held(nil, "refused")
	end
	for k, v in patch do
		(policies :: any)[k] = v
	end
	if clear then
		for _, k in clear do
			(policies :: any)[k] = nil
		end
	end
	if patch.orgCloudEnabled ~= nil then
		ui.shared("cloud_stub_org_enabled", false):set(patch.orgCloudEnabled == true)
	end
	if patch.allowLocalVaultLeases ~= nil then
		ui.shared("cloud_stub_org_leases", false):set(patch.allowLocalVaultLeases == true)
	end
	return maybe_held(table.clone(policies))
end
apis.invite = function(_org: string, emails: { string }): any
	log(`account.invite:{#emails}`)
	if refuse:peek() then
		refuse:set(false)
		return maybe_held(nil, "refused")
	end
	local sent, failed = {}, {}
	for _, e in emails do
		if string.find(e, "taken", 1, true) then
			table.insert(failed, { email = e, error = "exists" })
		else
			table.insert(sent, e)
			table.insert(invitations, 1, { id = `inv_{e}`, email = e, state = "pending", created_at = "2026-10-31T10:00:00Z" })
		end
	end
	return maybe_held({ sent = sent, failed = failed })
end
local agents = require("@account/agents")
local function agents_of(target: string?): any
	if target == "cloud" then
		local function one(id: string, name: string, mark: string, group: any, accounts: { any }): any
			group.accounts = accounts
			return {
				id = id,
				name = name,
				mark = mark,
				installed = true,
				can_install = false,
				can_add = true,
				enabled = #accounts > 0,
				version = nil,
				installing = false,
				login = "idle",
				accounts = accounts,
				groups = { group },
			}
		end
		local codex = { { id = "c1", email = "ada@example.com", plan = "Pro", session = 0.1, week = 0.2, active = true } }
		return {
			state = "ready",
			target = target,
			list = {
				one("claude-code", "Claude Code", "claude", { id = "anthropic", name = "Anthropic", login = "Claude Code", key = "Anthropic" }, {}),
				one("codex", "Codex", "openai", { id = "openai", name = "OpenAI", login = "Codex", key = "OpenAI" }, codex),
				one("muse", "Muse Code", "muse", { id = "meta", name = "Meta", login = "Muse Code", key = "Meta" }, {}),
			},
		}
	end
	local name = if target then "Codex" else "Claude Code"
	local id = if target then "codex" else "claude-code"
	return {
		state = "ready",
		target = target,
		list = {
			{
				id = id,
				name = name,
				mark = if target then "openai" else "claude",
				installed = true,
				can_install = true,
				enabled = true,
				version = "1.0.0",
				installing = false,
				login = "idle",
				accounts = {},
			},
		},
	}
end
local agent_stub = agents :: any
agent_stub.load = function()
	log("agents.load")
	agents.now:set(agents_of(agents.now:peek().target))
end
agent_stub.target = function(device: string?)
	log(`agents.target:{device or ""}`)
	agents.now:set(agents_of(device))
end
local function set_login(id: string, login: string, account: any?)
	local now = table.clone(agents.now:peek())
	local list = {}
	for _, a in now.list do
		local one = table.clone(a)
		if one.id == id then
			one.login = login
			if account then
				one.accounts = { account }
			end
		end
		table.insert(list, one)
	end
	now.list = list
	agents.now:set(now)
end
agent_stub.add_key = function(id: string, provider: string, _key: string, name: string?): any
	log(if name then `agents.add_key:{id}:{provider}:{name}` else `agents.add_key:{id}:{provider}`)
	local p = {}
	function p.after(_self: any, ok: ((any) -> ())?, _bad: ((any) -> ())?)
		if ok then
			ok(nil)
		end
	end
	return p
end
agent_stub.sign_in_to = function(id: string, provider: string)
	log(`agents.sign_in_to:{id}:{provider}`)
end
agent_stub.sign_in = function(id: string)
	log(`agents.sign_in:{id}`)
	set_login(id, "code")
end
agent_stub.cancel = function(id: string)
	log(`agents.cancel:{id}`)
	set_login(id, "idle")
end
agent_stub.complete = function(id: string, code: string)
	log(`agents.complete:{id}:{code}`)
	set_login(id, "idle", { id = "acc_1", email = "ada@example.net", plan = "Max", session = 0.2, week = 0.4, active = true })
end

local sessions_stub = require("@account/sessions") :: any
sessions_stub.rename_device = function(id: string, name: string): any
	log(`sessions.rename_device:{id}:{name}`)
	return change(nil)
end

local auths = auth :: any
auths.sign_out = function(done: (() -> ())?)
	log("account.sign_out")
	auth.account:set({ state = "signed_out", env = "staging" } :: any)
	if done then
		done()
	end
end

ui.command {
	id = "settings_stub.restoring",
	title = "The engine hasn't answered yet",
	run = function()
		auth.account:set({ state = "restoring", env = "staging" } :: any)
	end,
}
ui.command {
	id = "settings_stub.signed_out",
	title = "The engine says signed out",
	run = function()
		auth.account:set({ state = "signed_out", env = "staging" } :: any)
	end,
}

ui.command {
	id = "settings_stub.member_joins",
	title = "A member joins",
	run = function()
		table.insert(members, { id = "om_edsger", name = "Edsger Dijkstra", email = "edsger@example.net", role = "member" })
		local at = find(invitations, "inv_1")
		if at then
			table.remove(invitations, at)
		end
		local store = require("@app/screens/settings/store")
		store.load_members()
		store.load_invitations()
	end,
}
ui.command {
	id = "settings_stub.signed_in_again",
	title = "Signed in again in the browser",
	run = function()
		signed_in_again(nil)
	end,
}
ui.command {
	id = "settings_stub.sign_in",
	title = "Signed in",
	run = function()
		auth.account:set({
			state = "signed_in",
			env = "staging",
			user = { id = "user_ada", email = "ada@example.net", first_name = "Ada" },
			organization_id = "org_1",
		} :: any)
	end,
}
ui.command {
	id = "settings_stub.sign_in_native_local",
	title = "Signed in as Community native local identity",
	run = function()
		orgs = {}
		auth.account:set({
			state = "signed_in",
			env = "community",
			is_native = true,
			active_edge = "https://edge.cielon.dev",
			user = { id = "cid_yznc2xrnd5xw6dbkqevoim6ryu", email = "", first_name = nil },
			organization_id = nil,
		} :: any)
	end,
}
ui.command {
	id = "settings_stub.open_account",
	title = "Open Settings' old Account page",
	run = function()
		require("@app/screens/shell/route").settings("account")
	end,
}
local window_theme = ui.state("settings_stub_window_theme", {} :: { [string]: any })
ui.command {
	id = "settings_stub.read_theme",
	title = "Read the window's theme",
	run = function()
		local t = require("@ds/look").window_theme() or {}
		window_theme:set({
			accent = t.accent,
			keyword = t["zeron.syntax.keyword"],
			body = t["font.size.md"],
			window = t["zeron.window"],
			sans = t["font.sans"],
			mono = t["font.mono"],
			secondary = t["text.secondary"],
			tertiary = t["text.tertiary"],
			page_bg = t["zeron.inset.bg"],
			page_edge = t["zeron.inset.edge"],
			working_dot = t["zeron.status.dot.working"],
			working = t["zeron.status.working"],
			find = t["zeron.editor.match"],
			file_token = t["zeron.composer.token.file"],
			marker = t["zeron.prose.marker"],
			link = require("@ds/look").accented_ink(nil)(),
			accented_ink = ui.theme.get("zeron.accented.ink"),
			accent_ink = ui.theme.get("accent"),
			theme_sans = ui.theme.get("font.sans"),
			theme_mono = ui.theme.get("font.mono"),
			code_family = require("@ds/look").code_family(),
		})
	end,
}
ui.command {
	id = "settings_stub.refuse_next",
	title = "Refuse the next change",
	run = function()
		refuse:set(true)
	end,
}
ui.command {
	id = "settings_stub.error_reporting_env_disabled",
	title = "Error reporting disabled by env",
	run = function()
		error_reporting.envDisabled = true
	end,
}
ui.command {
	id = "settings_stub.add_pending_invite",
	title = "Add a pending org invitation",
	run = function()
		table.insert(pending_invitations, {
			id = "pinv_2",
			organization_id = "org_invited",
			organization_name = "Babbage Foundry",
			email = "ada@example.net",
			role = "member",
			state = "pending",
		})
	end,
}
ui.command {
	id = "settings_stub.not_admin",
	title = "Not an admin",
	run = function()
		role:set("member")
	end,
}
ui.command {
	id = "settings_stub.disable_all_features",
	title = "Disable org rollout features in stub",
	run = function()
		features.multiplayer = false
		features.driving = false
		features.orgCloud = false
		features.orgCatalog = false
		require("@app/screens/settings/store").load_policies()
	end,
}
ui.command {
	id = "settings_stub.enable_all_features",
	title = "Enable org rollout features in stub",
	run = function()
		features.multiplayer = true
		features.driving = true
		features.orgCloud = true
		features.orgCatalog = true
		require("@app/screens/settings/store").load_policies()
	end,
}

ui.command {
	id = "settings_stub.seed_second_org",
	title = "Seed a second organization org_2",
	run = function()
		local exists = false
		for _, o in orgs do
			if o.organization_id == "org_2" then
				exists = true
				break
			end
		end
		if not exists then
			table.insert(orgs, { id = "om_ada_2", organization_id = "org_2", name = "Babbage Labs", role = "admin" })
		end
		require("@app/screens/settings/store").load_orgs()
	end,
}

ui.command {
	id = "settings_stub.switch_to_org_2",
	title = "Switch active organization to org_2",
	run = function()
		require("@app/screens/settings/store").switch_org("org_2")
	end,
}

ui.command {
	id = "settings_stub.hold_mutations",
	title = "Hold org mutation responses pending",
	run = function()
		hold_mutations = true
	end,
}

ui.command {
	id = "settings_stub.release_mutations_fail",
	title = "Release held replies with refused error",
	run = function()
		hold_mutations = false
		local items = held_replies
		held_replies = {}
		for _, item in items do
			if item.bad then
				item.bad({ message = item.word or "refused" })
			end
		end
	end,
}

ui.command {
	id = "settings_stub.release_mutations_ok",
	title = "Release held replies with success",
	run = function()
		hold_mutations = false
		local items = held_replies
		held_replies = {}
		for _, item in items do
			if item.word then
				if item.bad then
					item.bad({ message = item.word })
				end
			elseif item.ok then
				item.ok(item.value)
			end
		end
	end,
}

require("./cloud_stub")
require("./registry_stub")
require("./multiplayer_stub")
require("./org_catalog_stub")

return M
