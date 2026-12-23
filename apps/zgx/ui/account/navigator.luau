-- Cielon Navigator reactive store & engine RPC client.

local host = require("@app/screens/settings/host")
local route = require("@app/screens/shell/route")

local M = {}

export type ExecutionTarget = {
	kind: "sameHost" | "cloud" | "device",
	deviceId: string?,
}

export type AgentTarget = {
	harness: string,
	model: string?,
	reasoning: string?,
	target: ExecutionTarget,
}

export type CrewRoleSpec = {
	role: string,
	description: string,
	preferred: { AgentTarget },
	defaultIsolation: "auto" | "shared" | "worktree" | "cloud" | "remote",
	maxThreads: number?,
	enabled: boolean?,
	workerAccess: string?,
}

export type CrewPreset = {
	id: string,
	name: string,
	scope: ("builtin" | "profileLocal" | "orgShared")?,
	description: string?,
	defaultNavigator: AgentTarget?,
	roles: { CrewRoleSpec }?,
	requireReviewer: boolean?,
	crossHarnessReview: boolean?,
	allowHarnesses: { string }?,
	denyHarnesses: { string }?,
	defaultTarget: ExecutionTarget?,
	maxConcurrentWorkers: number?,
	maxDepth: number?,
	workerAccess: string?,
}

export type NavigatorSettings = {
	defaultCrewPresetId: string,
	defaultAvatar: string?,
	defaultWorkerAccess: string,
	defaultRequireReviewer: boolean,
	maxConcurrentWorkers: number,
	maxRetriesPerTask: number,
	maxDepth: number,
	stallTimeoutSecs: number,
	errorLoopThreshold: number,
	softBudgetUsd: number?,
	landMode: string,
	defaultWritePolicy: ("whenQuiescent" | "readOnly")?,
	presets: { CrewPreset }?,
}

export type WavingRig = {
	id: string,
	body_src: string,
	hand_src: string,
	pivot_x: number,
	pivot_y: number,
	hand_ratio: number,
	glow: { number },
}

export type AvatarSpec = {
	id: string,
	label: string,
	src: string,
	rig: WavingRig,
}

-- Both art sets use the same identity. The hand square is half the body's
-- width and its center meets the cuff at this normalized point in the body.
local function avatar(id: string, label: string, x: number, y: number, glow: { number }): AvatarSpec
	local base = `assets/navigator_agents/waving/{id}`
	return {
		id = id,
		label = label,
		src = `assets/navigator_agents/{id}.png`,
		rig = {
			id = id,
			body_src = `{base}_body.webp`,
			hand_src = `{base}_hand.webp`,
			pivot_x = x,
			pivot_y = y,
			hand_ratio = 0.5,
			glow = glow,
		},
	}
end

M.AVATARS = {
	avatar("navigator_agent_01_glacier_blue", "Glacier Blue", 0.79492, 0.65820, { 0.24, 0.85, 1.00 }),
	avatar("navigator_agent_02_golden_amber", "Golden Amber", 0.80469, 0.60742, { 1.00, 0.72, 0.18 }),
	avatar("navigator_agent_03_lime_mint", "Lime Mint", 0.80176, 0.68555, { 0.42, 0.94, 0.56 }),
	avatar("navigator_agent_04_cyberpunk_violet", "Cyberpunk Violet", 0.78613, 0.67969, { 0.24, 0.88, 1.00 }),
	avatar("navigator_agent_05_sakura_pink", "Sakura Pink", 0.79688, 0.69922, { 1.00, 0.45, 0.74 }),
	avatar("navigator_agent_06_coral_sunset", "Coral Sunset", 0.79785, 0.66992, { 1.00, 0.56, 0.36 }),
	avatar("navigator_agent_07_volcanic_ruby", "Volcanic Ruby", 0.82617, 0.65625, { 1.00, 0.32, 0.24 }),
	avatar("navigator_agent_08_ocean_teal", "Ocean Teal", 0.79785, 0.62109, { 0.26, 0.92, 0.98 }),
	avatar("navigator_agent_09_cyber_charcoal", "Cyber Charcoal", 0.80566, 0.62109, { 0.24, 0.82, 1.00 }),
	avatar("navigator_agent_10_steampunk_bronze", "Steampunk Bronze", 0.78906, 0.68945, { 0.98, 0.68, 0.24 }),
	avatar("navigator_agent_11_lavender_sky", "Lavender Sky", 0.80176, 0.66992, { 0.86, 0.56, 1.00 }),
	avatar("navigator_agent_12_forest_moss", "Forest Moss", 0.81055, 0.61523, { 0.44, 0.92, 0.52 }),
	avatar("navigator_agent_13_snow_white", "Snow White", 0.80273, 0.66211, { 0.45, 0.84, 1.00 }),
	avatar("navigator_agent_14_cosmic_navy", "Cosmic Navy", 0.79395, 0.64844, { 0.28, 0.86, 1.00 }),
	avatar("navigator_agent_15_autumn_amber", "Autumn Amber", 0.79590, 0.69336, { 0.98, 0.62, 0.24 }),
	avatar("navigator_agent_16_matrix_green", "Matrix Green", 0.80469, 0.63770, { 0.24, 1.00, 0.38 }),
} :: { AvatarSpec }

local AVATAR_BY_ID: { [string]: AvatarSpec } = {}
for _, a in M.AVATARS do
	AVATAR_BY_ID[a.id] = a
end

local function fnv1a_32(s: string): number
	local h = 2166136261
	for i = 1, #s do
		h = bit32.bxor(h, string.byte(s, i))
		-- 16777619 = 2^24 + 403; split so neither term exceeds 2^53 float64 precision.
		h = (bit32.lshift(h, 24) + h * 403) % 4294967296
	end
	return h
end

local rng_state = 0

local function next_u32(): number
	local entropy = fnv1a_32(`{os.time()}:{os.clock()}:{tostring({})}:{rng_state}`)
	local x = bit32.bxor(rng_state, entropy)
	if x == 0 then
		x = 0x9e3779b9
	end
	x = bit32.bxor(x, bit32.lshift(x, 13))
	x = bit32.bxor(x, bit32.rshift(x, 17))
	x = bit32.bxor(x, bit32.lshift(x, 5))
	rng_state = x
	return x
end

local function pick_random_avatar(avoid: string?): string
	local count = #M.AVATARS
	if count <= 1 then
		return M.AVATARS[1].id
	end
	if avoid then
		for i, a in M.AVATARS do
			if a.id == avoid then
				local pick = (next_u32() % (count - 1)) + 1
				return M.AVATARS[if pick >= i then pick + 1 else pick].id
			end
		end
	end
	return M.AVATARS[(next_u32() % count) + 1].id
end

function M.avatar_for(avatar_id: string?, seed: string?): AvatarSpec
	if type(avatar_id) == "string" and AVATAR_BY_ID[avatar_id] then
		return AVATAR_BY_ID[avatar_id]
	end
	local idx = (fnv1a_32(seed or "") % #M.AVATARS) + 1
	return M.AVATARS[idx]
end

function M.avatar_src(avatar_id: string?, seed: string?): string
	return M.avatar_for(avatar_id, seed).src
end

function M.waving_rig_for(avatar_id: string?, seed: string?): WavingRig
	return M.avatar_for(avatar_id, seed).rig
end

function M.avatar_label(avatar_id: string?): string
	if not avatar_id or avatar_id == "" or avatar_id == "random" then
		return "Random"
	end
	local spec = AVATAR_BY_ID[avatar_id]
	return if spec then spec.label else "Random"
end

local DEFAULT_PRESETS: { CrewPreset } = {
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

M.BUILTIN_IDS = {} :: { string }
local BUILTIN_BY_ID: { [string]: CrewPreset } = {}
for _, preset in DEFAULT_PRESETS do
	table.insert(M.BUILTIN_IDS, preset.id)
	BUILTIN_BY_ID[preset.id] = preset
end

local HARNESS_MARKS: { [string]: string } = {
	["claude-code"] = "claude",
	codex = "openai",
	antigravity = "antigravity",
	cursor = "cursor",
	grok = "grok",
	devin = "devin",
	opencode = "opencode",
	pi = "pi",
	omp = "omp",
	hermes = "hermes",
	muse = "muse",
}

function M.harness_mark(harness_id: string): string?
	return HARNESS_MARKS[harness_id]
end

-- State snapshots are immutable. Copy the list, retaining unchanged presets and
-- their routing tables when applying an optimistic edit.
local function merge_all_presets(custom: { CrewPreset }?): { CrewPreset }
	local out = table.clone(DEFAULT_PRESETS)
	local indices: { [string]: number } = {}
	for i, preset in out do
		indices[preset.id] = i
	end
	for _, preset in custom or {} do
		local i = indices[preset.id] or (#out + 1)
		indices[preset.id] = i
		out[i] = preset
	end
	return out
end

M.settings = ui.state("navigator_settings", nil :: NavigatorSettings?)
M.presets = ui.state("navigator_presets", DEFAULT_PRESETS)
M.crew = ui.state("navigator_crew", nil :: any)
M.loaded = ui.state("navigator_loaded", false)
M.loading = ui.state("navigator_loading", false)
M.load_error = ui.state("navigator_load_error", nil :: string?)
M.saving = ui.state("navigator_saving", false)

-- Settings navigation & Fleet Editor coordination (shared state avoids circular require)
export type EditorMode = "edit" | "new" | "duplicate"
M.editor_mode = ui.state("navigator_editor_mode", nil :: EditorMode?)
M.editor_draft = ui.state("navigator_editor_draft", nil :: CrewPreset?)
M.editing_preset_id = ui.state("navigator_editing_preset_id", nil :: string?)
M.settings_tab = ui.state("settings_navigator_tab", "crew")

-- New Chat creation choices (shared between Ribbon Horizon home.luau and composer.luau)
M.new_kind = ui.persist("navigator_new_kind", "standard" :: "standard" | "navigator")
-- Empty means no selection has been made yet. Explicit Auto Fleet and Random are real choices.
M.new_crew = ui.persist("navigator_new_crew", "")
-- Session override only; persistent default lives in Settings (defaultAvatar, Random when unset).
M.new_avatar = ui.state("navigator_new_avatar", "")
M.random_avatar = ui.state("navigator_random_avatar", pick_random_avatar(nil))
M.new_worker_access = ui.persist("navigator_new_worker_access", "")
M.new_reviewer = ui.persist("navigator_new_reviewer", "" :: any)
M.new_max_concurrent = ui.persist("navigator_new_max_concurrent", 0)

local random_avatar_consumed = false
local random_avatar_needs_roll = false
local active_home_token: any = nil

local function has_profile_default_avatar(settings: NavigatorSettings?): boolean
	return settings ~= nil
		and type(settings.defaultAvatar) == "string"
		and AVATAR_BY_ID[settings.defaultAvatar] ~= nil
end

local function is_random_mode(): boolean
	local av = M.new_avatar:peek()
	if av == "random" then
		return true
	end
	if type(av) == "string" and AVATAR_BY_ID[av] then
		return false
	end
	return not has_profile_default_avatar(M.settings:peek())
end

function M.roll_random_avatar(avoid: string?): string
	local skip = if avoid and AVATAR_BY_ID[avoid] then avoid else M.random_avatar:peek()
	local next_id = pick_random_avatar(skip)
	random_avatar_consumed = false
	random_avatar_needs_roll = false
	M.random_avatar:set(next_id)
	return next_id
end

function M.enter_home(token: any?)
	M.ensure_loaded()
	local owner = token or true
	if active_home_token == owner then
		return
	end
	local was_other_owner = active_home_token ~= nil and active_home_token ~= owner
	active_home_token = owner
	if (random_avatar_needs_roll or random_avatar_consumed or was_other_owner) and is_random_mode() then
		M.roll_random_avatar(M.random_avatar:peek())
	end
	random_avatar_needs_roll = false
end

function M.leave_home(token: any?, unmounted: boolean?)
	local owner = token or true
	if active_home_token == owner then
		active_home_token = nil
		random_avatar_needs_roll = true
	elseif unmounted and active_home_token == nil then
		random_avatar_needs_roll = true
	end
end

function M.release_random_avatar(avatar_id: string?)
	if type(avatar_id) == "string" and avatar_id ~= "" and M.random_avatar:peek() == avatar_id then
		random_avatar_consumed = false
	end
end

function M.home_avatar_id(): string
	local av = M.new_avatar:get()
	if type(av) == "string" and AVATAR_BY_ID[av] then
		return av
	end
	if av ~= "random" then
		local settings = M.settings:get()
		if has_profile_default_avatar(settings) then
			return (settings :: NavigatorSettings).defaultAvatar :: string
		end
	end
	return M.random_avatar:get()
end

function M.select_new_avatar(id: string?)
	if type(id) == "string" and AVATAR_BY_ID[id] then
		M.new_avatar:set(id)
	else
		local current = M.new_avatar:peek()
		local shown = if type(current) == "string" and AVATAR_BY_ID[current] then current else M.random_avatar:peek()
		ui.batch(function()
			M.new_avatar:set("random")
			M.roll_random_avatar(shown)
		end)
	end
end

local function normalize_reviewer_override(v: any): "" | "on" | "off"
	if v == "on" or v == true then
		return "on"
	elseif v == "off" or v == false then
		return "off"
	end
	return ""
end

function M.select_new_crew(preset_id: string)
	M.new_crew:set(preset_id)
	M.new_reviewer:set("")
end

function M.effective_require_reviewer(nav_cfg: any?, preset: CrewPreset?): boolean
	if type(nav_cfg) == "table" and type(nav_cfg.requireReviewer) == "boolean" then
		return nav_cfg.requireReviewer
	end
	if type(preset) == "table" and preset.requireReviewer == true then
		return true
	end
	local s = M.settings:get()
	return type(s) == "table" and s.defaultRequireReviewer == true
end

function M.effective_new_reviewer(): boolean
	local ov = normalize_reviewer_override(M.new_reviewer:get())
	if ov == "on" then
		return true
	elseif ov == "off" then
		return false
	end
	return M.effective_require_reviewer(nil, M.preset_by_id(M.new_crew:get()))
end

local ACCESS_LABELS: { [string]: string } = {
	inherit = "Match Navigator",
	supervised = "Supervised",
	["auto-accept-edits"] = "Auto-accept edits",
	auto = "Auto",
	["full-access"] = "Full access",
}

function M.access_label(mode: string?): string
	if type(mode) ~= "string" or mode == "" then
		return "Match Navigator"
	end
	return ACCESS_LABELS[mode] or mode
end

function M.resolve_worker_access_label(policy: string?, nav_access: string?): string
	if type(policy) ~= "string" or policy == "" or policy == "inherit" then
		if type(nav_access) == "string" and nav_access ~= "" and nav_access ~= "inherit" then
			return `Match Navigator ({M.access_label(nav_access)})`
		end
		return "Match Navigator"
	end
	return M.access_label(policy)
end

function M.effective_worker_access_policy(nav_cfg: any?, preset: CrewPreset?): string
	if type(nav_cfg) == "table" and type(nav_cfg.workerAccess) == "string" and nav_cfg.workerAccess ~= "" then
		return nav_cfg.workerAccess
	end
	if type(preset) == "table" and type(preset.workerAccess) == "string" and preset.workerAccess ~= "" then
		return preset.workerAccess
	end
	local s = M.settings:get()
	if type(s) == "table" and type(s.defaultWorkerAccess) == "string" and s.defaultWorkerAccess ~= "" then
		return s.defaultWorkerAccess
	end
	return "inherit"
end

function M.effective_write_policy(nav_cfg: any?): "whenQuiescent" | "readOnly"
	if type(nav_cfg) == "table" and (nav_cfg.writePolicy == "readOnly" or nav_cfg.writePolicy == "whenQuiescent") then
		return nav_cfg.writePolicy
	end
	local s = M.settings:get()
	if type(s) == "table" and s.defaultWritePolicy == "readOnly" then
		return "readOnly"
	end
	return "whenQuiescent"
end

function M.is_quiescent_writable(nav_cfg: any?, board: any?, active_workers: number): boolean
	if M.effective_write_policy(nav_cfg) == "readOnly" or active_workers > 0 then
		return false
	end
	if type(board) ~= "table" or board.status == "pausedGuardrail" then
		return false
	end
	local tasks = if type(board.tasks) == "table" then board.tasks else {}
	if #tasks == 0 then
		return board.status == "completed"
	end
	local any_landed = false
	for _, tk in tasks do
		if type(tk) == "table" then
			local st = tk.status
			if st ~= "landed" and st ~= "failed" and st ~= "cancelled" then
				return false
			end
			if st == "landed" then
				any_landed = true
			end
		end
	end
	return board.status == "completed" or any_landed
end

function M.is_builtin_id(id: string?): boolean
	return type(id) == "string" and BUILTIN_BY_ID[id] ~= nil
end

function M.is_customized_builtin(id: string?): boolean
	if not M.is_builtin_id(id) then
		return false
	end
	local s = M.settings:get()
	if not s or type(s.presets) ~= "table" then
		return false
	end
	for _, p in s.presets do
		if p.id == id then
			return true
		end
	end
	return false
end

function M.preset_by_id(id: string?): CrewPreset?
	local target = if type(id) == "string" and id ~= "" then id else "auto-crew"
	for _, p in M.presets:get() do
		if p.id == target then
			return p
		end
	end
	return BUILTIN_BY_ID[target]
end

function M.slug(name: string): string
	local slug = string.gsub(string.lower(name), "[^a-z0-9]+", "-")
	return (string.gsub(string.gsub(slug, "^%-", ""), "%-$", ""))
end

function M.unique_preset_id(name: string): string
	local base = M.slug(name)
	if base == "" then
		base = "custom-crew"
	end
	local id = base
	local n = 2
	while M.preset_by_id(id) do
		id = `{base}-{n}`
		n += 1
	end
	return id
end

local function open_editor(mode: EditorMode, id: string?, draft: CrewPreset?)
	ui.batch(function()
		M.settings_tab:set("crew")
		M.editing_preset_id:set(id)
		M.editor_draft:set(draft)
		M.editor_mode:set(mode)
		route.settings("navigator")
	end)
end

function M.close_crew_editor()
	ui.batch(function()
		M.editor_mode:set(nil)
		M.editing_preset_id:set(nil)
		M.editor_draft:set(nil)
	end)
end

function M.open_crew_settings(preset_id: string?)
	-- Defer resolving an implicit selection until the settings request has completed.
	local selected = if M.loaded:peek() then M.new_crew:peek() else nil
	open_editor("edit", if preset_id and preset_id ~= "" then preset_id else selected, nil)
end

function M.open_new_crew()
	local draft = table.clone(DEFAULT_PRESETS[1])
	draft.id = ""
	draft.name = ""
	draft.description = ""
	draft.scope = "profileLocal"
	local settings = M.settings:peek()
	draft.requireReviewer = settings ~= nil and settings.defaultRequireReviewer == true
	-- New fleets start with the implementer, scout and reviewer.
	local starter = {}
	for _, role in draft.roles or {} do
		if role.role ~= "integrator" then
			table.insert(starter, role)
		end
	end
	draft.roles = starter
	open_editor("new", nil, draft)
end

function M.open_duplicate_crew(preset: CrewPreset)
	local copy = table.clone(preset)
	copy.id = M.unique_preset_id(`{preset.id}-copy`)
	copy.name = `{preset.name} Copy`
	copy.scope = "profileLocal"
	open_editor("duplicate", copy.id, copy)
end

local function engine(method: string, params: { [string]: any }?): any
	return host.call("settings.engine", { method = method, params = params or {} })
end

local function rejected(message: string): any
	return {
		after = function(_self: any, _ok: any, fail: ((any) -> ())?)
			if fail then
				fail({ message = message })
			end
		end,
	}
end

-- Host promises have one listener and fixtures may resolve synchronously. Apply the store
-- transition before notifying callers, including callers attached after settlement.
local function request(
	method: string,
	params: any,
	on_ok: (any) -> (),
	on_error: (any) -> ()
): any
	local callbacks: { (boolean, any) -> () } = {}
	local success: boolean? = nil
	local result: any = nil
	local function settle(ok: boolean, value: any)
		success, result = ok, value
		if ok then
			on_ok(value)
		else
			on_error(value)
		end
		for _, callback in callbacks do
			callback(ok, value)
		end
	end
	local ok_call, promise = pcall(engine, method, params)
	local ptype = type(promise)
	local ok_after, after_fn = false, nil
	if ok_call and (ptype == "table" or ptype == "userdata") then
		ok_after, after_fn = pcall(function()
			return promise.after
		end)
	end
	if not ok_call or not ok_after or type(after_fn) ~= "function" then
		settle(false, { message = if not ok_call then tostring(promise) else "Navigator engine is unavailable." })
	else
		promise:after(function(reply: any)
			local valid = type(reply) == "table" and (if method == "ListCrew"
				then type(reply.harnesses) == "table"
				else type(reply.settings) == "table" and type(reply.settings.presets) == "table")
			if valid then
				settle(true, reply)
			else
				settle(false, { message = "The engine returned incomplete Navigator data. Please retry." })
			end
		end, function(err: any)
			local msg = if type(err) == "string" and err ~= ""
				then err
				elseif (type(err) == "table" or type(err) == "userdata") and type(err.message) == "string" and err.message ~= ""
					then err.message
				else nil
			settle(false, if msg then { message = msg } else err)
		end)
	end
	return {
		after = function(_self: any, done: ((any) -> ())?, fail: ((any) -> ())?)
			local function notify(ok: boolean, value: any)
				if ok and done then
					done(value)
				elseif not ok and fail then
					fail(value)
				end
			end
			if success ~= nil then
				notify(success, result)
			else
				table.insert(callbacks, notify)
			end
		end,
	}
end

local generation = 0
local settings_request: number? = nil
local crew_request: number? = nil
local settings_error: string? = nil
local crew_error: string? = nil
local settings_stale = ui.state("navigator_settings_stale", false)

local function next_request(): number
	generation += 1
	return generation
end

local function loading_changed()
	M.loading:set(settings_request ~= nil or crew_request ~= nil)
	-- Saves replace all Navigator settings. Wait for the profile read,
	-- independently of the slower ListCrew request.
	settings_stale:set(settings_request ~= nil or settings_error ~= nil)
	M.load_error:set(settings_error or crew_error)
end

local function has_preset(presets: { CrewPreset }, id: string?): boolean
	for _, preset in presets do
		if preset.id == id then
			return true
		end
	end
	return false
end

local function apply_settings(settings: NavigatorSettings, all: { CrewPreset }?, previous: NavigatorSettings?)
	M.settings:set(settings)
	local presets = if all and #all > 0 then table.clone(all) else merge_all_presets(settings.presets)
	-- The engine still supplies legacy built-in labels. Keep the wire snapshot
	-- intact and only replace stock copy, including on saved role overrides.
	for i, preset in presets do
		local builtin = BUILTIN_BY_ID[preset.id]
		if builtin and preset.name == string.gsub(builtin.name, "Fleet$", "Crew") then
			local display = table.clone(preset)
			display.name = builtin.name
			if not M.is_customized_builtin(preset.id) then
				display.description = builtin.description
			end
			presets[i] = display
		end
	end
	M.presets:set(presets)
	local selected = M.new_crew:peek()
	local changed_default = previous and previous.defaultCrewPresetId ~= settings.defaultCrewPresetId
		and has_preset(presets, previous.defaultCrewPresetId)
	if not has_preset(presets, selected) or changed_default then
		local default = settings.defaultCrewPresetId
		M.select_new_crew(if has_preset(presets, default) then default else "auto-crew")
	end
	local avatar = M.new_avatar:peek()
	if (avatar ~= "random" and not AVATAR_BY_ID[avatar]) or (previous and previous.defaultAvatar ~= settings.defaultAvatar) then
		local default = settings.defaultAvatar
		if default and AVATAR_BY_ID[default] then
			M.new_avatar:set(default)
		else
			M.new_avatar:set("")
			if previous and previous.defaultAvatar then
				M.roll_random_avatar(previous.defaultAvatar)
			end
		end
	end
end

function M.load_settings(): any
	if M.saving:peek() then
		return rejected("Navigator settings are being saved.")
	end
	local id = next_request()
	settings_request = id
	settings_error = nil
	loading_changed()
	return request("GetNavigatorSettings", {}, function(reply: any)
		if settings_request ~= id then
			return
		end
		ui.batch(function()
			settings_request = nil
			apply_settings(reply.settings, reply.allPresets, nil)
			M.loaded:set(true)
			loading_changed()
		end)
	end, function(err: any)
		if settings_request == id then
			settings_request = nil
			settings_error = err and err.message or "Could not load Navigator settings."
			loading_changed()
		end
	end)
end

function M.load_crew(chat_id: string?): any
	local id = next_request()
	crew_request = id
	crew_error = nil
	loading_changed()
	return request("ListCrew", { chatId = chat_id }, function(reply: any)
		if crew_request == id then
			crew_request = nil
			-- ListCrew can be much slower than a settings read or write. Only the
			-- settings RPCs own the preset list, even if this snapshot includes it.
			M.crew:set(reply)
			loading_changed()
		end
	end, function(err: any)
		if crew_request == id then
			crew_request = nil
			crew_error = err and err.message or "Could not load connected harnesses."
			loading_changed()
		end
	end)
end

function M.ensure_settings_loaded()
	if not settings_request and not M.saving:peek() and (not M.loaded:peek() or settings_error) then
		M.load_settings()
	end
end

function M.ensure_loaded()
	M.ensure_settings_loaded()
	if not crew_request and (not M.crew:peek() or crew_error) then
		M.load_crew(nil)
	end
end

local HARNESS_LABELS: { [string]: string } = {
	["claude-code"] = "Claude Code",
	codex = "Codex",
	antigravity = "Antigravity",
	cursor = "Cursor",
	grok = "Grok",
	devin = "Devin",
	opencode = "OpenCode",
	pi = "Pi",
	omp = "OMP",
	hermes = "Hermes",
	muse = "Muse",
}

function M.harness_label(harness_id: string?): string
	if type(harness_id) ~= "string" or harness_id == "" then
		return ""
	end
	return HARNESS_LABELS[harness_id] or harness_id
end

function M.preset_for_chat(session: any?): CrewPreset?
	local preset_id: string? = nil
	if type(session) == "table" then
		if type(session.navigator) == "table" and type(session.navigator.crewPresetId) == "string" and session.navigator.crewPresetId ~= "" then
			preset_id = session.navigator.crewPresetId
		elseif type(session.parent_navigator_crew_preset_id) == "string" and session.parent_navigator_crew_preset_id ~= "" then
			preset_id = session.parent_navigator_crew_preset_id
		end
	else
		local picked = M.new_crew:get()
		if type(picked) == "string" and picked ~= "" then
			preset_id = picked
		end
	end
	if not preset_id then
		local s = M.settings:get()
		if type(s) == "table" and type(s.defaultCrewPresetId) == "string" and s.defaultCrewPresetId ~= "" then
			preset_id = s.defaultCrewPresetId
		end
	end
	local preset = M.preset_by_id(preset_id)
	if preset then
		return preset
	end
	local all = M.presets:get()
	return if type(all) == "table" then all[1] else nil
end

function M.roles_for_chat(session: any?): { CrewRoleSpec }
	local preset = M.preset_for_chat(session)
	local out: { CrewRoleSpec } = {}
	if not preset or type(preset.roles) ~= "table" then
		return out
	end
	for _, spec in preset.roles do
		if type(spec) == "table" and spec.enabled ~= false and type(spec.role) == "string" and spec.role ~= "" then
			table.insert(out, spec)
		end
	end
	return out
end

function M.role_by_slug(slug: string?, session: any?): CrewRoleSpec?
	if type(slug) ~= "string" or slug == "" then
		return nil
	end
	local want = string.lower(slug)
	for _, spec in M.roles_for_chat(session) do
		if string.lower(spec.role) == want then
			return spec
		end
	end
	return nil
end

function M.role_target_label(spec: CrewRoleSpec?): string?
	if type(spec) ~= "table" or type(spec.preferred) ~= "table" or #spec.preferred == 0 then
		return nil
	end
	local first = spec.preferred[1]
	if type(first) ~= "table" or type(first.harness) ~= "string" or first.harness == "" then
		return nil
	end
	local h = M.harness_label(first.harness)
	if type(first.model) == "string" and first.model ~= "" then
		return `{h} · {first.model}`
	end
	return h
end

function M.role_summary(spec: CrewRoleSpec): string
	local parts: { string } = {}
	local target = M.role_target_label(spec)
	if target then
		table.insert(parts, target)
	end
	if type(spec.description) == "string" and spec.description ~= "" then
		table.insert(parts, spec.description)
	end
	return table.concat(parts, " · ")
end

-- Each loader advances its request generation, superseding older replies.
function M.refresh()
	if M.saving:peek() then
		return
	end
	M.load_settings()
	M.load_crew(nil)
end

function M.save_disabled(): boolean
	return M.saving:get() or settings_stale:get()
end

local NOT_LOADED = "Wait for Navigator settings to load before saving."

function M.save_settings(next_cfg: NavigatorSettings): any
	local previous = M.settings:peek()
	if not previous or settings_stale:peek() then
		return rejected(NOT_LOADED)
	end
	if M.saving:peek() then
		return rejected("A Navigator save is already in progress.")
	end
	local presets = M.presets:peek()
	local crew, avatar, reviewer = M.new_crew:peek(), M.new_avatar:peek(), M.new_reviewer:peek()
	ui.batch(function()
		M.saving:set(true)
		apply_settings(next_cfg, if next_cfg.presets == previous.presets then presets else nil, previous)
	end)
	local optimistic_crew, optimistic_avatar = M.new_crew:peek(), M.new_avatar:peek()
	local optimistic_reviewer = M.new_reviewer:peek()
	return request("SetNavigatorSettings", next_cfg, function(reply: any)
		ui.batch(function()
			apply_settings(reply.settings, reply.allPresets, nil)
			M.saving:set(false)
		end)
	end, function()
		ui.batch(function()
			M.settings:set(previous)
			M.presets:set(presets)
			-- Preserve a new Home selection made while the write was pending.
			if M.new_crew:peek() == optimistic_crew then
				M.new_crew:set(crew)
				if M.new_reviewer:peek() == optimistic_reviewer then
					M.new_reviewer:set(reviewer)
				end
			end
			if avatar ~= optimistic_avatar and M.new_avatar:peek() == optimistic_avatar then
				M.new_avatar:set(avatar)
			end
			M.saving:set(false)
		end)
	end)
end

function M.upsert_preset(preset: CrewPreset): any
	local base = M.settings:peek()
	if not base then
		return rejected(NOT_LOADED)
	end
	local next_cfg = table.clone(base)
	local list = table.clone(base.presets or {})
	local position = #list + 1
	for i, existing in list do
		if existing.id == preset.id then
			position = i
			break
		end
	end
	list[position] = preset
	next_cfg.presets = list
	return M.save_settings(next_cfg)
end

function M.remove_or_reset_preset(id: string): any
	local base = M.settings:peek()
	if not base then
		return rejected(NOT_LOADED)
	end
	local next_cfg = table.clone(base)
	local kept: { CrewPreset } = {}
	for _, existing in base.presets or {} do
		if existing.id ~= id then
			table.insert(kept, existing)
		end
	end
	next_cfg.presets = kept
	if not M.is_builtin_id(id) and next_cfg.defaultCrewPresetId == id then
		next_cfg.defaultCrewPresetId = "auto-crew"
	end
	return M.save_settings(next_cfg)
end

function M.land_task(chat_id: string, task_id: string, commit_message: string?): any
	return engine("LandMissionTask", {
		chatId = chat_id,
		taskId = task_id,
		commitMessage = commit_message,
	})
end

function M.discard_task(chat_id: string, task_id: string, reason: string?): any
	return engine("DiscardMissionTask", {
		chatId = chat_id,
		taskId = task_id,
		reason = reason,
	})
end

function M.continue_mission(
	chat_id: string,
	opts: { extraRetries: number?, extraBudgetUsd: number?, extraConcurrency: number?, extraDepth: number?, note: string? }?
): any
	local payload: { [string]: any } = { chatId = chat_id }
	if opts then
		payload.extraRetries = opts.extraRetries
		payload.extraBudgetUsd = opts.extraBudgetUsd
		payload.extraConcurrency = opts.extraConcurrency
		payload.extraDepth = opts.extraDepth
		payload.note = opts.note
	end
	return engine("ContinueNavigator", payload)
end

function M.restore_worktree(chat_id: string, task_id: string): any
	return engine("RestoreMissionWorktree", {
		chatId = chat_id,
		taskId = task_id,
	})
end

function M.set_chat_navigator(chat_id: string, kind: string, cfg: { [string]: any }?): any
	return host.call("sessions.set_navigator", {
		id = chat_id,
		kind = kind,
		navigator = cfg,
	})
end

function M.preset_name(id: string?): string
	local target = id or "auto-crew"
	for _, p in M.presets:get() do
		if p.id == target then
			return p.name
		end
	end
	return target
end

function M.new_config(): { [string]: any }
	local crew = M.new_crew:peek()
	local settings = M.settings:peek()
	local av = M.new_avatar:peek()
	local has_profile_default = has_profile_default_avatar(settings)
	if av == "random" or (av == "" and settings ~= nil and not has_profile_default) then
		if random_avatar_consumed then
			av = M.roll_random_avatar(M.random_avatar:peek())
		else
			av = M.random_avatar:peek()
		end
		random_avatar_consumed = true
	end
	local wa = M.new_worker_access:peek()
	local rev_ov = normalize_reviewer_override(M.new_reviewer:peek())
	local max_c = M.new_max_concurrent:peek()
	local cfg: { [string]: any } = {
		crewPresetId = if crew ~= "" then crew elseif settings then settings.defaultCrewPresetId else nil,
		avatar = if type(av) == "string" and av ~= "" then av else nil,
		readOnlyNavigator = true,
	}
	if rev_ov == "on" then
		cfg.requireReviewer = true
	elseif rev_ov == "off" then
		cfg.requireReviewer = false
	end
	if type(wa) == "string" and wa ~= "" then
		cfg.workerAccess = wa
	end
	if type(max_c) == "number" and max_c > 0 then
		cfg.maxConcurrentWorkers = math.clamp(math.floor(max_c), 1, 12)
	end
	return cfg
end

return M
