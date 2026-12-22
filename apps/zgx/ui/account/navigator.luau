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

export type AvatarSpec = {
	id: string,
	label: string,
	src: string,
}

M.AVATARS = {
	{ id = "navigator_agent_01_glacier_blue", label = "Glacier Blue", src = "assets/navigator_agents/navigator_agent_01_glacier_blue.png" },
	{ id = "navigator_agent_02_golden_amber", label = "Golden Amber", src = "assets/navigator_agents/navigator_agent_02_golden_amber.png" },
	{ id = "navigator_agent_03_lime_mint", label = "Lime Mint", src = "assets/navigator_agents/navigator_agent_03_lime_mint.png" },
	{ id = "navigator_agent_04_cyberpunk_violet", label = "Cyberpunk Violet", src = "assets/navigator_agents/navigator_agent_04_cyberpunk_violet.png" },
	{ id = "navigator_agent_05_sakura_pink", label = "Sakura Pink", src = "assets/navigator_agents/navigator_agent_05_sakura_pink.png" },
	{ id = "navigator_agent_06_coral_sunset", label = "Coral Sunset", src = "assets/navigator_agents/navigator_agent_06_coral_sunset.png" },
	{ id = "navigator_agent_07_volcanic_ruby", label = "Volcanic Ruby", src = "assets/navigator_agents/navigator_agent_07_volcanic_ruby.png" },
	{ id = "navigator_agent_08_ocean_teal", label = "Ocean Teal", src = "assets/navigator_agents/navigator_agent_08_ocean_teal.png" },
	{ id = "navigator_agent_09_cyber_charcoal", label = "Cyber Charcoal", src = "assets/navigator_agents/navigator_agent_09_cyber_charcoal.png" },
	{ id = "navigator_agent_10_steampunk_bronze", label = "Steampunk Bronze", src = "assets/navigator_agents/navigator_agent_10_steampunk_bronze.png" },
	{ id = "navigator_agent_11_lavender_sky", label = "Lavender Sky", src = "assets/navigator_agents/navigator_agent_11_lavender_sky.png" },
	{ id = "navigator_agent_12_forest_moss", label = "Forest Moss", src = "assets/navigator_agents/navigator_agent_12_forest_moss.png" },
	{ id = "navigator_agent_13_snow_white", label = "Snow White", src = "assets/navigator_agents/navigator_agent_13_snow_white.png" },
	{ id = "navigator_agent_14_cosmic_navy", label = "Cosmic Navy", src = "assets/navigator_agents/navigator_agent_14_cosmic_navy.png" },
	{ id = "navigator_agent_15_autumn_amber", label = "Autumn Amber", src = "assets/navigator_agents/navigator_agent_15_autumn_amber.png" },
	{ id = "navigator_agent_16_matrix_green", label = "Matrix Green", src = "assets/navigator_agents/navigator_agent_16_matrix_green.png" },
} :: { AvatarSpec }

local AVATAR_BY_ID: { [string]: AvatarSpec } = {}
for _, a in M.AVATARS do
	AVATAR_BY_ID[a.id] = a
end

function M.avatar_for(avatar_id: string?, seed: string?): AvatarSpec
	if type(avatar_id) == "string" and AVATAR_BY_ID[avatar_id] then
		return AVATAR_BY_ID[avatar_id]
	end
	local s = seed or ""
	local h = 2166136261
	for i = 1, #s do
		h = bit32.bxor(h, string.byte(s, i))
		h = (h * 16777619) % 4294967296
	end
	local idx = (h % #M.AVATARS) + 1
	return M.AVATARS[idx]
end

function M.avatar_src(avatar_id: string?, seed: string?): string
	return M.avatar_for(avatar_id, seed).src
end

function M.avatar_label(avatar_id: string?): string
	if not avatar_id or avatar_id == "" or avatar_id == "random" then
		return "Random"
	end
	local spec = AVATAR_BY_ID[avatar_id]
	return if spec then spec.label else "Random"
end

M.BUILTIN_IDS = { "auto-crew", "cross-review", "cloud-parallel" } :: { string }

local BUILTIN_SET: { [string]: boolean } = {}
for _, id in M.BUILTIN_IDS do
	BUILTIN_SET[id] = true
end

local DEFAULT_PRESETS: { CrewPreset } = {
	{
		id = "auto-crew",
		name = "Auto Crew",
		scope = "builtin",
		description = "Dynamically picks from connected harnesses with healthy rate-limit headroom; adaptive worktree isolation.",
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
		name = "Cross-Review Crew",
		scope = "builtin",
		description = "Requires an independent read-only Reviewer on a different harness than the Implementer before landing.",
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
		name = "Cloud Parallel Crew",
		scope = "builtin",
		description = "Dispatches heavy parallel implementation and testing onto Cloud sandboxes with verified patch-bundle landing.",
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

local function deep_clone_target(t: ExecutionTarget?): ExecutionTarget
	if type(t) ~= "table" then
		return { kind = "sameHost" }
	end
	if t.kind == "device" then
		return { kind = "device", deviceId = t.deviceId }
	elseif t.kind == "cloud" then
		return { kind = "cloud" }
	end
	return { kind = "sameHost" }
end

local function deep_clone_agent(a: AgentTarget): AgentTarget
	return {
		harness = a.harness,
		model = a.model,
		reasoning = a.reasoning,
		target = deep_clone_target(a.target),
	}
end

local function deep_clone_preset(p: CrewPreset): CrewPreset
	local roles: { CrewRoleSpec } = {}
	if type(p.roles) == "table" then
		for _, r in p.roles do
			local pref: { AgentTarget } = {}
			if type(r.preferred) == "table" then
				for _, t in r.preferred do
					table.insert(pref, deep_clone_agent(t))
				end
			end
			table.insert(roles, {
				role = r.role,
				description = r.description or "",
				preferred = pref,
				defaultIsolation = (r.defaultIsolation or "auto") :: any,
				maxThreads = r.maxThreads,
				enabled = if r.enabled == nil then true else r.enabled,
				workerAccess = r.workerAccess,
			})
		end
	end
	local allow: { string } = {}
	if type(p.allowHarnesses) == "table" then
		for _, h in p.allowHarnesses do
			table.insert(allow, h)
		end
	end
	local deny: { string } = {}
	if type(p.denyHarnesses) == "table" then
		for _, h in p.denyHarnesses do
			table.insert(deny, h)
		end
	end
	return {
		id = p.id,
		name = p.name,
		scope = p.scope,
		description = p.description,
		defaultNavigator = if p.defaultNavigator then deep_clone_agent(p.defaultNavigator) else nil,
		roles = roles,
		requireReviewer = p.requireReviewer == true,
		crossHarnessReview = p.crossHarnessReview ~= false,
		allowHarnesses = allow,
		denyHarnesses = deny,
		defaultTarget = deep_clone_target(p.defaultTarget),
		maxConcurrentWorkers = p.maxConcurrentWorkers,
		maxDepth = p.maxDepth,
		workerAccess = p.workerAccess,
	}
end

local function default_settings(): NavigatorSettings
	return {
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
	}
end

local function merge_all_presets(custom: { CrewPreset }?): { CrewPreset }
	local out: { CrewPreset } = {}
	for _, b in DEFAULT_PRESETS do
		table.insert(out, deep_clone_preset(b))
	end
	if type(custom) == "table" then
		for _, p in custom do
			local replaced = false
			for i, existing in out do
				if existing.id == p.id then
					out[i] = deep_clone_preset(p)
					replaced = true
					break
				end
			end
			if not replaced then
				table.insert(out, deep_clone_preset(p))
			end
		end
	end
	return out
end

M.settings = ui.state("navigator_settings", nil :: NavigatorSettings?)
M.presets = ui.state("navigator_presets", DEFAULT_PRESETS)
M.crew = ui.state("navigator_crew", nil :: any)
M.loaded = ui.state("navigator_loaded", false)

-- Settings navigation & Crew Editor coordination (shared state avoids circular require)
M.editing_preset_id = ui.state("navigator_editing_preset_id", nil :: string?)
M.settings_tab = ui.state("settings_navigator_tab", "crew")

-- New Chat creation choices (shared between Ribbon Horizon home.luau and composer.luau)
M.new_kind = ui.persist("navigator_new_kind", "standard" :: "standard" | "navigator")
M.new_crew = ui.persist("navigator_new_crew", "auto-crew")
M.new_avatar = ui.persist("navigator_new_avatar", "random")
M.new_worker_access = ui.persist("navigator_new_worker_access", "")
M.new_reviewer = ui.persist("navigator_new_reviewer", "" :: any)
M.new_max_concurrent = ui.persist("navigator_new_max_concurrent", 0)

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
	return type(id) == "string" and BUILTIN_SET[id] == true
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
	for _, p in DEFAULT_PRESETS do
		if p.id == target then
			return p
		end
	end
	return nil
end

function M.open_crew_settings(preset_id: string?)
	local target = if type(preset_id) == "string" and preset_id ~= ""
		then preset_id
		else (M.new_crew:peek() or "auto-crew")
	M.editing_preset_id:set(target)
	M.settings_tab:set("crew")
	route.settings("navigator")
end

local function engine(method: string, params: { [string]: any }?): any
	return host.call("settings.engine", { method = method, params = params or {} })
end

local function tap(p: any, on_ok: (any) -> ()): any
	local ok_cbs: { (any) -> () } = { on_ok }
	local err_cbs: { (any) -> () } = {}
	local settled: string? = nil
	local value: any = nil
	if p and p.after then
		p:after(function(reply: any)
			settled = "ok"
			value = reply
			for _, cb in ok_cbs do
				cb(reply)
			end
		end, function(err: any)
			settled = "err"
			value = err
			for _, cb in err_cbs do
				cb(err)
			end
		end)
	end
	return {
		after = function(_self: any, cb_ok: ((any) -> ())?, cb_err: ((any) -> ())?)
			if settled == "ok" then
				if cb_ok then
					cb_ok(value)
				end
			elseif settled == "err" then
				if cb_err then
					cb_err(value)
				end
			else
				if cb_ok then
					table.insert(ok_cbs, cb_ok)
				end
				if cb_err then
					table.insert(err_cbs, cb_err)
				end
			end
		end,
	}
end

function M.load_settings(): any
	return tap(engine("GetNavigatorSettings", {}), function(reply: any)
		if type(reply) == "table" then
			if type(reply.settings) == "table" then
				M.settings:set(reply.settings)
			end
			if type(reply.allPresets) == "table" and #reply.allPresets > 0 then
				M.presets:set(reply.allPresets)
			end
			M.loaded:set(true)
		end
	end)
end

function M.save_settings(next_cfg: NavigatorSettings): any
	return tap(engine("SetNavigatorSettings", next_cfg :: any), function(reply: any)
		if type(reply) == "table" then
			if type(reply.settings) == "table" then
				M.settings:set(reply.settings)
			end
			if type(reply.allPresets) == "table" and #reply.allPresets > 0 then
				M.presets:set(reply.allPresets)
			end
		end
	end)
end

function M.upsert_preset(preset: CrewPreset): any
	local base = M.settings:peek() or default_settings()
	local next_cfg: NavigatorSettings = table.clone(base :: any)
	local list: { CrewPreset } = {}
	local replaced = false
	for _, existing in (base.presets or {}) do
		if existing.id == preset.id then
			table.insert(list, deep_clone_preset(preset))
			replaced = true
		else
			table.insert(list, deep_clone_preset(existing))
		end
	end
	if not replaced then
		table.insert(list, deep_clone_preset(preset))
	end
	next_cfg.presets = list
	M.settings:set(next_cfg)
	M.presets:set(merge_all_presets(list))
	return M.save_settings(next_cfg)
end

function M.remove_or_reset_preset(id: string): any
	local base = M.settings:peek() or default_settings()
	local next_cfg: NavigatorSettings = table.clone(base :: any)
	local kept: { CrewPreset } = {}
	for _, existing in (base.presets or {}) do
		if existing.id ~= id then
			table.insert(kept, deep_clone_preset(existing))
		end
	end
	next_cfg.presets = kept
	if not M.is_builtin_id(id) then
		if next_cfg.defaultCrewPresetId == id then
			next_cfg.defaultCrewPresetId = "auto-crew"
		end
		if M.new_crew:peek() == id then
			M.new_crew:set("auto-crew")
		end
	end
	M.settings:set(next_cfg)
	M.presets:set(merge_all_presets(kept))
	return M.save_settings(next_cfg)
end

function M.load_crew(chat_id: string?): any
	return tap(engine("ListCrew", { chatId = chat_id }), function(reply: any)
		M.crew:set(reply)
		if type(reply) == "table" and type(reply.availablePresets) == "table" and #reply.availablePresets > 0 then
			M.presets:set(reply.availablePresets)
		end
	end)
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
	opts: { extraRetries: number?, extraBudgetUsd: number?, extraConcurrency: number?, note: string? }?
): any
	local payload: { [string]: any } = { chatId = chat_id }
	if opts then
		payload.extraRetries = opts.extraRetries
		payload.extraBudgetUsd = opts.extraBudgetUsd
		payload.extraConcurrency = opts.extraConcurrency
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
	local av = M.new_avatar:peek()
	local wa = M.new_worker_access:peek()
	local rev_ov = normalize_reviewer_override(M.new_reviewer:peek())
	local max_c = M.new_max_concurrent:peek()
	local cfg: { [string]: any } = {
		crewPresetId = M.new_crew:peek(),
		avatar = if type(av) == "string" and av ~= "" and av ~= "random" then av else nil,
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
