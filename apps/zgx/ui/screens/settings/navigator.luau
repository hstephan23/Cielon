-- Settings → Navigator: Crew Presets, inline Crew Editor, default Navigator Icon,
-- default Worker Access, cross-harness Review Gate, landing commit style, and guardrails.

local ds = require("@ds")
local toast = require("@ds/toast")
local search = require("@app/screens/settings/search")
local visits = require("@app/screens/settings/visits")
local navigator = require("@account/navigator")
local chat = require("@app/screens/chat/store")
local AvatarPicker = require("@app/screens/chat/navigator_avatar_picker")
local CrewEditor = require("@app/screens/settings/crew_editor")

local M = {}

M.ID = "navigator"
M.TITLE = "Navigator"
M.tab = navigator.settings_tab

do
	local rows: { search.Row } = {
		{ key = "default_crew", title = "Default Crew Preset", section = "Crew", tab = "crew", terms = "navigator crew preset orchestrator captain" },
		{ key = "default_avatar", title = "Default Navigator Icon", section = "Crew", tab = "crew", terms = "navigator avatar icon random agent" },
		{ key = "worker_access", title = "Default Worker Access", section = "Crew", tab = "crew", terms = "worker access ceiling permissions supervised auto" },
		{ key = "reviewer_gate", title = "Independent Reviewer Gate", section = "Crew", tab = "crew", terms = "reviewer cross harness verification gate" },
		{ key = "max_concurrent", title = "Max Concurrent Workers", section = "Guardrails", tab = "guardrails", terms = "concurrency limit workers parallel" },
		{ key = "max_retries", title = "Max Fix Waves per Task", section = "Guardrails", tab = "guardrails", terms = "retries loop limit fix waves" },
		{ key = "max_depth", title = "Max Delegation Depth", section = "Guardrails", tab = "guardrails", terms = "depth nested sub navigator delegation" },
		{ key = "stall_timeout", title = "Stall Watchdog Timeout", section = "Guardrails", tab = "guardrails", terms = "watchdog stall anomaly timeout" },
		{ key = "soft_budget", title = "Soft Mission Budget (USD)", section = "Guardrails", tab = "guardrails", terms = "budget cost cap usd" },
		{ key = "write_policy", title = "Navigator Write Access", section = "Guardrails", tab = "guardrails", terms = "navigator write access read only quiescent direct edit" },
		{ key = "land_mode", title = "Git Landing Style", section = "Guardrails", tab = "guardrails", terms = "land merge squash commit worktree" },
	}
	search.index(M.ID, "Navigator", "navigator orchestrator crew mission board depth worktree review", rows)
	search.on_open(M.ID, function(hit: search.Hit)
		if hit.tab then
			M.tab:set(hit.tab)
		end
	end)
end

local function current(): navigator.NavigatorSettings
	return navigator.settings:get() or {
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

local function patch_settings(patch: { [string]: any })
	local next_cfg: any = table.clone(current() :: any)
	for k, v in patch do
		next_cfg[k] = if v == "__nil__" then nil else v
	end
	navigator.save_settings(next_cfg):after(function() end, function(err: any)
		toast.show { title = "Could not save Navigator settings", body = err and err.message or "Engine error", tone = "danger" }
	end)
end

local function unique_preset_id(base_slug: string): string
	local clean = string.gsub(string.lower(base_slug), "[^%w%-]+", "-")
	clean = string.gsub(clean, "%-+", "-")
	clean = string.gsub(clean, "^%-+", "")
	clean = string.gsub(clean, "%-+$", "")
	if clean == "" then
		clean = "custom-crew"
	end
	local used: { [string]: boolean } = {}
	for _, id in navigator.BUILTIN_IDS do
		used[id] = true
	end
	for _, p in navigator.presets:peek() do
		used[p.id] = true
	end
	if not used[clean] then
		return clean
	end
	local n = 2
	while used[`{clean}-{n}`] do
		n += 1
	end
	return `{clean}-{n}`
end

local function starter_roles(): { navigator.CrewRoleSpec }
	return {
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
	}
end

local function preset_summary_signature(): string
	local presets = navigator.presets:get()
	local editing = navigator.editing_preset_id:get() or ""
	local parts: { string } = { editing }
	for _, p in presets do
		local role_count = if type(p.roles) == "table" then #p.roles else 0
		local allow_count = if type(p.allowHarnesses) == "table" then #p.allowHarnesses else 0
		local is_cust = if navigator.is_customized_builtin(p.id) then "1" else "0"
		local threads = tostring(p.maxConcurrentWorkers or 0)
		local rev = if p.requireReviewer then "1" else "0"
		local target = if p.defaultTarget then p.defaultTarget.kind else "sameHost"
		table.insert(parts, `{p.id}:{p.name}:{role_count}:{allow_count}:{is_cust}:{threads}:{rev}:{target}`)
	end
	return table.concat(parts, "|")
end

local CrewTab = ui.component(function(): Node
	local new_name = ui.use_state("")
	local new_desc = ui.use_state("")
	local preset_state = ui.use_state(current().defaultCrewPresetId)
	local access_state = ui.use_state(current().defaultWorkerAccess)
	local review_state = ui.use_state(current().defaultRequireReviewer == true)

	ui.effect(function()
		local c = current()
		preset_state:set(c.defaultCrewPresetId)
		access_state:set(c.defaultWorkerAccess)
		review_state:set(c.defaultRequireReviewer == true)
	end)

	local function duplicate_preset(p: navigator.CrewPreset)
		local new_id = unique_preset_id(`{p.id}-copy`)
		local roles: { navigator.CrewRoleSpec } = {}
		if type(p.roles) == "table" then
			for _, r in p.roles do
				local pref: { navigator.AgentTarget } = {}
				if type(r.preferred) == "table" then
					for _, t in r.preferred do
						table.insert(pref, {
							harness = t.harness,
							model = t.model,
							reasoning = t.reasoning,
							target = if type(t.target) == "table" then table.clone(t.target :: any) else { kind = "sameHost" },
						})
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
		local copy: navigator.CrewPreset = {
			id = new_id,
			name = `{p.name} Copy`,
			scope = "profileLocal",
			description = p.description,
			roles = roles,
			requireReviewer = p.requireReviewer == true,
			crossHarnessReview = p.crossHarnessReview ~= false,
			allowHarnesses = allow,
			denyHarnesses = deny,
			defaultTarget = if type(p.defaultTarget) == "table" then table.clone(p.defaultTarget :: any) else { kind = "sameHost" },
			maxConcurrentWorkers = p.maxConcurrentWorkers,
			maxDepth = p.maxDepth,
			workerAccess = p.workerAccess,
		}
		navigator.upsert_preset(copy):after(function()
			toast.show { title = "Crew duplicated", body = copy.name, tone = "success" }
		end, function(err: any)
			toast.show { title = "Could not duplicate crew", body = err and err.message or "Engine error", tone = "danger" }
		end)
		navigator.editing_preset_id:set(copy.id)
	end

	return ui.column {
		w_full = true,
		gap = "$space.5",
		-- Inline Crew Editor opens at the top so Configure from Home / Mission Board is immediately visible
		ui.presence(function(): string
			return navigator.editing_preset_id:get() or ""
		end, function(edit_id: string): Node
			if edit_id == "" then
				return ui.div {}
			end
			return CrewEditor {
				preset_id = edit_id,
				on_close = function()
					navigator.editing_preset_id:set(nil)
				end,
			}
		end, { w_full = true }),
		ds.Settings.Section {
			title = "Defaults for new Navigators",
			ds.Settings.Group {
				ds.Settings.Row {
					label = "Default Crew Preset",
					description = "Role routing, cross-harness review, and local vs. Cloud defaults.",
					control = ds.Dropdown {
						value = preset_state :: any,
						label = "Choose default crew",
						search = false,
						items = function(): { any }
							local out = {}
							for _, p in navigator.presets:get() do
								table.insert(out, { value = p.id, label = p.name, description = p.scope or "custom" })
							end
							return out
						end,
						on_choose = function(v: string)
							navigator.select_new_crew(v)
							patch_settings { defaultCrewPresetId = v }
						end,
					},
				},
				ds.Settings.Row {
					label = "Default Worker Access",
					description = "Worker threads match the Navigator chat's live Access pill by default (while keeping the Navigator itself read-only and scouts/reviewers read-only).",
					control = ds.Dropdown {
						value = access_state :: any,
						items = {
							{ value = "inherit", label = "Match Navigator (default)" },
							{ value = "supervised", label = "Supervised" },
							{ value = "auto-accept-edits", label = "Auto-accept edits" },
							{ value = "auto", label = "Auto" },
							{ value = "full-access", label = "Full access" },
						},
						on_choose = function(v: string)
							patch_settings { defaultWorkerAccess = v }
						end,
					},
				},
				ds.Settings.Row {
					label = "Require independent Reviewer gate",
					description = "Audit each worker's HEAD commit with a read-only cross-harness Reviewer before auto-landing.",
					control = ds.Switch {
						value = review_state,
						on_change = function(on: boolean)
							patch_settings { defaultRequireReviewer = on }
						end,
					},
				},
			},
		},
		ds.Settings.Section {
			title = "Default Navigator Icon",
			ds.Settings.Group {
				ds.Settings.Row {
					label = "Navigator avatar",
					description = "Randomly assigns one of the 16 Navigator icons by default, or pin a favorite.",
					stacked = true,
					control = AvatarPicker.Picker {
						value = function(): string?
							return current().defaultAvatar
						end,
						include_random = true,
						compact = false,
						on_select = function(id: string?)
							navigator.new_avatar:set(id or "random")
							patch_settings { defaultAvatar = id or "__nil__" }
						end,
					},
				},
			},
		},
		ds.Settings.Section {
			title = "Crew Presets",
			description = "Configure Auto Crew, built-in crews, or custom subagent teams with per-role threads and failover chains.",
			ui.presence(preset_summary_signature, function(): Node
				local nodes: { Node } = {}
				local editing_id = navigator.editing_preset_id:peek()
				for _, p in navigator.presets:peek() do
					local is_builtin = navigator.is_builtin_id(p.id)
					local is_customized = navigator.is_customized_builtin(p.id)
					local is_editing = editing_id == p.id
					local roles = if type(p.roles) == "table" then p.roles else {}
					local enabled_roles = 0
					for _, r in roles do
						if r.enabled ~= false then
							enabled_roles += 1
						end
					end
					local role_badge_txt = if enabled_roles == #roles
						then `{#roles} {if #roles == 1 then "role" else "roles"}`
						else `{enabled_roles}/{#roles} roles`
					local threads_txt = if type(p.maxConcurrentWorkers) == "number" and p.maxConcurrentWorkers > 0
						then `Max {p.maxConcurrentWorkers} threads`
						else "Global threads"
					local allow_count = if type(p.allowHarnesses) == "table" then #p.allowHarnesses else 0

					local reset_or_remove: Node? = nil
					if is_customized then
						reset_or_remove = ds.Button {
							tone = "ghost",
							size = "xs",
							on_click = function()
								navigator.remove_or_reset_preset(p.id):after(function()
									toast.show { title = "Crew reset to default", body = p.name, tone = "success" }
								end, function(err: any)
									toast.show { title = "Could not reset crew", body = err and err.message or "Engine error", tone = "danger" }
								end)
								if navigator.editing_preset_id:peek() == p.id then
									navigator.editing_preset_id:set(nil)
								end
							end,
							"Reset",
						}
					elseif not is_builtin then
						reset_or_remove = ds.Button {
							tone = "ghost",
							size = "xs",
							on_click = function()
								navigator.remove_or_reset_preset(p.id):after(function()
									toast.show { title = "Crew removed", body = p.name, tone = "success" }
								end, function(err: any)
									toast.show { title = "Could not remove crew", body = err and err.message or "Engine error", tone = "danger" }
								end)
								if navigator.editing_preset_id:peek() == p.id then
									navigator.editing_preset_id:set(nil)
								end
							end,
							"Remove",
						}
					end

					table.insert(nodes, ui.column {
						w_full = true,
						px = "$space.4",
						py = "$space.3",
						gap = "$space.2",
						ui.row {
							w_full = true,
							items = "center",
							justify = "between",
							gap = "$space.2",
							flex_wrap = true,
							ui.row {
								items = "center",
								gap = "$space.2",
								min_w = 0,
								ui.text {
									p.name,
									literal = true,
									text_size = "$font.size.md",
									line_height = "$font.line.md",
									weight = "$font.weight.medium",
									color = "$text.primary",
								},
								ds.Badge {
									if is_customized then "Customized" elseif is_builtin then "Built-in" else "Custom",
									tone = if is_customized then "accent" elseif is_builtin then "info" else "neutral",
									size = "sm",
								},
							},
							ui.row {
								items = "center",
								gap = "$space.1",
								flex_wrap = true,
								ds.Button {
									tone = if is_editing then "primary" else "secondary",
									size = "xs",
									on_click = function()
										navigator.editing_preset_id:set(p.id)
									end,
									"Configure",
								},
								ds.Button {
									tone = "ghost",
									size = "xs",
									on_click = function()
										duplicate_preset(p)
									end,
									"Duplicate",
								},
								reset_or_remove,
							},
						},
						ui.text {
							p.description or "Custom crew preset",
							literal = true,
							text_size = "$font.size.sm",
							line_height = "$font.line.sm",
							color = "$text.tertiary",
							wrap = true,
						},
						ui.row {
							w_full = true,
							items = "center",
							gap = "$space.1",
							flex_wrap = true,
							ds.Badge { role_badge_txt, tone = "neutral", size = "sm" },
							ds.Badge { threads_txt, tone = "neutral", size = "sm" },
							if type(p.workerAccess) == "string" and p.workerAccess ~= ""
								then ds.Badge { `Access: {navigator.access_label(p.workerAccess)}`, tone = "neutral", size = "sm" }
								else nil,
							if allow_count > 0
								then ds.Badge { `{allow_count} {if allow_count == 1 then "harness" else "harnesses"}`, tone = "info", size = "sm" }
								else ds.Badge { "All connected", tone = "neutral", size = "sm" },
							if p.defaultTarget and p.defaultTarget.kind == "cloud"
								then ds.Badge { "Cloud", tone = "info", size = "sm" }
								else nil,
							ds.Badge {
								if p.requireReviewer then "Reviewer gate" else "Flexible",
								tone = if p.requireReviewer then "success" else "neutral",
								size = "sm",
							},
						},
					})
				end
				return ds.Settings.Group(nodes :: any)
			end, { w_full = true }),
		},
		ds.Settings.Section {
			title = "+ New Custom Crew",
			description = "Create a custom crew pre-populated with starter implementer, scout, and reviewer roles.",
			ds.Settings.Group {
				ds.Settings.Row {
					label = "Crew name",
					stacked = true,
					control = ds.TextField {
						value = new_name,
						placeholder = "e.g. Fast Rust Crew",
						w_full = true,
					},
				},
				ds.Settings.Row {
					label = "Description",
					description = "Optional notes on routing, thread caps, and review expectations.",
					stacked = true,
					control = ds.TextField {
						value = new_desc,
						placeholder = "Notes on routing and review expectations",
						w_full = true,
					},
				},
				ds.Settings.Row {
					label = "Initialize & open editor",
					description = "Starts with implementer, scout, and reviewer roles and opens the Crew Editor immediately.",
					control = ds.Button {
						tone = "primary",
						size = "sm",
						on_click = function()
							local name = string.match(new_name:peek(), "^%s*(.-)%s*$") or ""
							if name == "" then
								return
							end
							local slug = unique_preset_id(name)
							local desc = string.match(new_desc:peek(), "^%s*(.-)%s*$") or ""
							local created: navigator.CrewPreset = {
								id = slug,
								name = name,
								scope = "profileLocal",
								description = if desc ~= "" then desc else "Custom Navigator crew.",
								roles = starter_roles(),
								requireReviewer = current().defaultRequireReviewer,
								crossHarnessReview = true,
								allowHarnesses = {},
								denyHarnesses = {},
								defaultTarget = { kind = "sameHost" },
							}
							new_name:set("")
							new_desc:set("")
							navigator.upsert_preset(created):after(function()
								toast.show { title = "Custom crew created", body = created.name, tone = "success" }
							end, function(err: any)
								toast.show { title = "Could not create crew", body = err and err.message or "Engine error", tone = "danger" }
							end)
							navigator.editing_preset_id:set(created.id)
						end,
						"Create & Configure",
					},
				},
			},
		},
	}
end)

local GuardrailsTab = ui.component(function(): Node
	local conc_state = ui.use_state(tostring(current().maxConcurrentWorkers))
	local retries_state = ui.use_state(tostring(current().maxRetriesPerTask))
	local depth_state = ui.use_state(tostring(current().maxDepth))
	local stall_state = ui.use_state(tostring(math.floor(current().stallTimeoutSecs / 60)))
	local budget_state = ui.use_state(if current().softBudgetUsd then tostring(current().softBudgetUsd) else "")
	local write_policy_state = ui.use_state(current().defaultWritePolicy or "whenQuiescent")
	local land_state = ui.use_state(current().landMode)

	ui.effect(function()
		local c = current()
		conc_state:set(tostring(c.maxConcurrentWorkers))
		retries_state:set(tostring(c.maxRetriesPerTask))
		depth_state:set(tostring(c.maxDepth))
		stall_state:set(tostring(math.floor(c.stallTimeoutSecs / 60)))
		budget_state:set(if c.softBudgetUsd then tostring(c.softBudgetUsd) else "")
		write_policy_state:set(c.defaultWritePolicy or "whenQuiescent")
		land_state:set(c.landMode)
	end)

	return ui.column {
		w_full = true,
		gap = "$space.5",
		ds.Settings.Section {
			title = "Engine-enforced soft-pause guardrails",
			ds.Settings.Group {
				ds.Settings.Row {
					label = "Max concurrent workers",
					description = "Maximum simultaneous active workers per Navigator tree (1–12).",
					control = ds.Dropdown {
						value = conc_state :: any,
						items = {
							{ value = "2", label = "2 workers" },
							{ value = "4", label = "4 workers (default)" },
							{ value = "6", label = "6 workers" },
							{ value = "8", label = "8 workers" },
							{ value = "12", label = "12 workers" },
						},
						on_choose = function(v: string)
							local n = tonumber(v)
							if n then
								patch_settings { maxConcurrentWorkers = n }
							end
						end,
					},
				},
				ds.Settings.Row {
					label = "Max fix waves per task",
					description = "Pauses and asks you to Continue or Stop when a task exceeds this many attempts.",
					control = ds.Dropdown {
						value = retries_state :: any,
						items = {
							{ value = "2", label = "2 waves" },
							{ value = "3", label = "3 waves (default)" },
							{ value = "5", label = "5 waves" },
							{ value = "8", label = "8 waves" },
						},
						on_choose = function(v: string)
							local n = tonumber(v)
							if n then
								patch_settings { maxRetriesPerTask = n }
							end
						end,
					},
				},
				ds.Settings.Row {
					label = "Max delegation depth",
					description = "Depth 1 keeps a flat star crew. Depth 2–3 permits nested sub-Navigators sharing the root budget and Stop cascade.",
					control = ds.Dropdown {
						value = depth_state :: any,
						items = {
							{ value = "1", label = "1 — Flat star crew (default)" },
							{ value = "2", label = "2 — Nested sub-Navigators" },
							{ value = "3", label = "3 — Deep nested crews" },
						},
						on_choose = function(v: string)
							local n = tonumber(v)
							if n then
								patch_settings { maxDepth = n }
							end
						end,
					},
				},
				ds.Settings.Row {
					label = "Stall watchdog timeout",
					description = "Wake Navigator automatically when a running worker shows no progress (excludes active test/build commands).",
					control = ds.Dropdown {
						value = stall_state :: any,
						items = {
							{ value = "2", label = "2 minutes" },
							{ value = "5", label = "5 minutes (default)" },
							{ value = "10", label = "10 minutes" },
							{ value = "15", label = "15 minutes" },
						},
						on_choose = function(v: string)
							local n = tonumber(v)
							if n then
								patch_settings { stallTimeoutSecs = n * 60 }
							end
						end,
					},
				},
				ds.Settings.Row {
					label = "Optional soft mission budget (USD)",
					description = "Leave blank for flat subscriptions. When set, pauses new dispatches once estimated crew usage hits this cap.",
					control = ds.TextField {
						value = budget_state,
						placeholder = "Off (e.g. 5.00)",
						w = ui.raw(140, "compact numeric budget input"),
						on_commit = function(txt: string)
							local trimmed = string.match(txt, "^%s*(.-)%s*$") or ""
							if trimmed == "" then
								patch_settings { softBudgetUsd = "__nil__" }
							else
								local n = tonumber(trimmed)
								if n and n > 0 then
									patch_settings { softBudgetUsd = n }
								end
							end
						end,
					},
				},
			},
		},
		ds.Settings.Section {
			title = "Landing & worktree cleanup",
			ds.Settings.Group {
				ds.Settings.Row {
					label = "Navigator write access",
					description = "Stays read-only while workers or unlanded tasks are active; unlocks direct edits, tests, and git push once all changes are landed on the target branch.",
					control = ds.Dropdown {
						value = write_policy_state :: any,
						items = {
							{ value = "whenQuiescent", label = "Writable when quiescent (default)" },
							{ value = "readOnly", label = "Always read-only" },
						},
						on_choose = function(v: string)
							patch_settings { defaultWritePolicy = v }
						end,
					},
				},
				ds.Settings.Row {
					label = "Git landing commit style",
					description = "How mission_land integrates verified worker branches into your target checkout.",
					control = ds.Dropdown {
						value = land_state :: any,
						items = {
							{ value = "merge", label = "Merge commit (preserve worker history)" },
							{ value = "squash", label = "Squash per task (single clean commit)" },
						},
						on_choose = function(v: string)
							patch_settings { landMode = v }
						end,
					},
				},
			},
		},
	}
end)

function M.view(): Node
	visits.once("navigator", function()
		navigator.load_settings()
		navigator.load_crew(nil)
		if chat.catalog:peek().state ~= "ready" then
			chat.load_catalog()
		end
	end)
	return ds.Settings.Page {
		title = "Navigator",
		ui.div {
			id = "settings-navigator-tabs",
			w_full = true,
			ds.Tabs {
				value = M.tab,
				options = {
					{ value = "crew", label = "Crew & Presets" },
					{ value = "guardrails", label = "Guardrails & Landing" },
				},
			},
		},
		ui.presence(function(): string
			return M.tab:get()
		end, function(active: string): Node
			if active == "guardrails" then
				return GuardrailsTab {}
			end
			return CrewTab {}
		end, { w_full = true }),
	}
end

return M
