-- Settings → Navigator. The editor takes the place of the overview for one visit.
local ds = require("@ds")
local toast = require("@ds/toast")
local status = require("@ds/status")
local search = require("@app/screens/settings/search")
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
		{ key = "default_crew", title = "Default Fleet Preset", section = "Fleet", tab = "crew", terms = "navigator fleet crew preset orchestrator captain" },
		{ key = "default_avatar", title = "Default Navigator Icon", section = "Fleet", tab = "crew", terms = "navigator avatar icon random agent" },
		{ key = "worker_access", title = "Default Worker Access", section = "Fleet", tab = "crew", terms = "worker access ceiling permissions supervised auto" },
		{ key = "reviewer_gate", title = "Independent Reviewer Gate", section = "Fleet", tab = "crew", terms = "reviewer cross harness verification gate" },
		{ key = "max_concurrent", title = "Max Concurrent Workers", section = "Guardrails", tab = "guardrails", terms = "concurrency limit workers parallel" },
		{ key = "max_retries", title = "Max Fix Waves per Task", section = "Guardrails", tab = "guardrails", terms = "retries loop limit fix waves" },
		{ key = "max_depth", title = "Max Delegation Depth", section = "Guardrails", tab = "guardrails", terms = "depth nested sub navigator delegation" },
		{ key = "stall_timeout", title = "Stall Watchdog Timeout", section = "Guardrails", tab = "guardrails", terms = "watchdog stall anomaly timeout" },
		{ key = "soft_budget", title = "Soft Mission Budget (USD)", section = "Guardrails", tab = "guardrails", terms = "budget cost cap usd" },
		{ key = "write_policy", title = "Navigator Write Access", section = "Guardrails", tab = "guardrails", terms = "navigator write access read only quiescent direct edit" },
		{ key = "land_mode", title = "Git Landing Style", section = "Guardrails", tab = "guardrails", terms = "land merge squash commit worktree" },
	}
	search.index(M.ID, "Navigator", "navigator orchestrator fleet crew mission board depth worktree review", rows)
	search.on_open(M.ID, function(hit: search.Hit)
		if navigator.editor_mode:peek() then
			CrewEditor.request_exit(function()
				search.open(hit)
			end)
			return
		end
		if hit.tab then
			M.tab:set(hit.tab)
		end
	end)
end

local function report_error(err: any)
	toast.show {
		title = "Could not save Navigator settings",
		body = err and err.message or "Please try again.",
		tone = "danger",
	}
end

local function patch_setting(key: string, value: any)
	local current = navigator.settings:peek()
	if not current or (current :: any)[key] == value then
		return
	end
	local next_cfg: any = table.clone(current)
	next_cfg[key] = value
	navigator.save_settings(next_cfg):after(nil, report_error)
end

-- Inputs write their own value before on_change. Stay in sync with the engine's
-- normalized response and with the store rolling back a failed optimistic write.
local function setting(key: string): State<any>
	local function read(): any
		local value = (navigator.settings:get() :: any)[key]
		return if key == "defaultWritePolicy" and value == nil then "whenQuiescent" else value
	end
	local state = ui.use_state(read())
	ui.effect(function()
		state:set(read())
	end)
	return state
end

local function selection(key: string, name: string, options: any): Node
	return ds.Select {
		value = setting(key),
		name = name,
		size = "sm",
		w = 220,
		options = options,
		disabled = navigator.save_disabled,
		on_change = function(value: any)
			patch_setting(key, value)
		end,
	}
end

local AvatarControl = ui.component(function(): Node
	local open = ui.use_state(false)
	local function selected(): string?
		local settings = navigator.settings:get()
		return if settings then settings.defaultAvatar else nil
	end
	local change = ds.Button {
		size = "sm",
		tone = "secondary",
		label = "Change Navigator icon",
		expanded = open,
		disabled = navigator.save_disabled,
		on_click = function()
			open:toggle()
		end,
		"Change",
	}
	return ui.row {
		items = "center",
		gap = "$space.2",
		ui.presence(function(): string
			return selected() or ""
		end, function(id: string): Node
			if id == "" then
				return ui.row {
					w = 34, h = 34, items = "center", justify = "center",
					rounded = "$radius.full", bg = "$zeron.secondary.bg",
					ds.Icon { name = "star", size = 18, color = "$accent" },
				}
			end
			return ui.image { src = navigator.avatar_src(id, nil), w = 34, h = 34, fit = "cover", rounded = "$radius.full" }
		end),
		ui.text {
			function(): string
				return if selected() then navigator.avatar_label(selected()) else "Random (default)"
			end,
			literal = true, text_size = "$font.size.sm", color = "$text.secondary",
		},
		ui.popover(ds.Menu.panel {
			id = "settings-navigator-avatar-picker",
			open = open,
			anchor = change,
			label = "Navigator icon",
			placement = { side = "bottom", align = "end", offset = 6 },
			w = 284,
			p = "$space.3",
			AvatarPicker.Picker {
				value = selected,
				on_select = function(id: string?)
					open:set(false)
					patch_setting("defaultAvatar", id)
				end,
			},
		}),
	}
end)

local function metadata(p: navigator.CrewPreset): string
	local roles = p.roles or {}
	local active = 0
	for _, role in roles do
		if role.enabled ~= false then
			active += 1
		end
	end
	local count = if active == #roles then tostring(active) else `{active}/{#roles}`
	local allow, deny = #(p.allowHarnesses or {}), #(p.denyHarnesses or {})
	local parts = {
		`{count} {if #roles == 1 then "role" else "roles"}`,
		if p.maxConcurrentWorkers then `Max {p.maxConcurrentWorkers} workers` else "Global limit",
		if allow > 0 then `{allow} allowed` elseif deny > 0 then "Connected" else "All connected",
	}
	if deny > 0 then
		table.insert(parts, `{deny} excluded`)
	end
	if p.defaultTarget and p.defaultTarget.kind ~= "sameHost" then
		table.insert(parts, if p.defaultTarget.kind == "cloud" then "Cloud" else "Device")
	end
	if p.workerAccess then
		table.insert(parts, navigator.access_label(p.workerAccess))
	end
	if p.requireReviewer then
		table.insert(parts, "Reviewer gate")
	end
	return table.concat(parts, "  ·  ")
end

local function preset_summary_signature(): string
	local settings = navigator.settings:get()
	local rows: { any } = { if settings then settings.defaultCrewPresetId else "" }
	for _, p in navigator.presets:get() do
		table.insert(rows, { p.id, p.name, p.description or "", metadata(p), navigator.is_customized_builtin(p.id) })
	end
	return ui.json.encode(rows)
end

local PresetRow = ui.component(function(props: { preset: navigator.CrewPreset, default: boolean }): Node
	local p = props.preset
	local builtin = navigator.is_builtin_id(p.id)
	local customized = navigator.is_customized_builtin(p.id)
	local open = ui.use_state(false)
	local confirm = ui.use_state(false)
	local more = ds.IconButton {
		icon = "more-horizontal",
		label = `More actions for {p.name}`,
		lit = open,
		disabled = navigator.save_disabled,
		on_click = function()
			open:toggle()
		end,
	}
	local actions = {
		ds.Menu.Row {
			icon = "copy",
			label = "Duplicate",
			on_click = function()
				open:set(false)
				-- The summary may be unchanged after editing a role's routing.
				local latest = navigator.preset_by_id(p.id)
				if latest then
					navigator.open_duplicate_crew(latest)
				end
			end,
		},
		ds.Menu.Row {
			icon = "star",
			label = "Set as default",
			disabled = props.default,
			on_click = function()
				open:set(false)
				patch_setting("defaultCrewPresetId", p.id)
			end,
		},
	}
	local destructive = if builtin then "Reset to default" else "Remove"
	if customized or not builtin then
		table.insert(actions, ds.Menu.Rule())
		table.insert(actions, ds.Menu.Row {
			icon = if builtin then "restart" else "trash-bin-minimalistic",
			label = destructive,
			danger = true,
			on_click = function()
				open:set(false)
				confirm:set(true)
			end,
		})
	end
	local badges: { Node } = {}
	if props.default then
		table.insert(badges, ds.Badge { "Default", tone = "accent" })
	end
	table.insert(badges, ds.Badge { if customized then "Customized" elseif builtin then "Built-in" else "Custom",
		tone = if customized then "info" else "neutral" })
	return ui.column {
		w_full = true,
		ds.Settings.Row {
			label = p.name,
			truncate = true,
			byline = if p.description and p.description ~= "" then p.description else "Custom Navigator fleet",
			detail = metadata(p),
			badge = ui.row {
				items = "center",
				gap = "$space.1",
				table.unpack(badges),
			},
			control = ui.row {
				items = "center",
				gap = "$space.1",
				ds.Button {
					tone = "secondary",
					size = "sm",
					disabled = navigator.save_disabled,
					on_click = function()
						navigator.open_crew_settings(p.id)
					end,
					"Configure",
				},
				ui.menu(ds.Menu.panel {
					open = open,
					anchor = more,
					placement = { side = "bottom", align = "end", offset = 4 },
					w = 196,
					ds.Menu.Group(actions :: any),
				}),
			},
		},
		ds.Dialog {
			open = confirm,
			title = if builtin then `Reset {p.name} to default?` else `Remove {p.name}?`,
			body = if builtin then "This removes your customizations and restores the built-in fleet."
				elseif props.default then "This deletes the preset. Auto Fleet will become your default."
				else "This deletes the preset and its role settings.",
			tone = "danger",
			confirm = {
				label = destructive,
				disabled = navigator.save_disabled,
				on_click = function()
					navigator.remove_or_reset_preset(p.id):after(nil, report_error)
				end,
			},
		},
	}
end)

local CrewTab = ui.component(function(): Node
	return ui.column {
		w_full = true,
		gap = "$space.6",
		ds.Settings.Section {
			title = "Defaults for new Navigators",
			ds.Settings.Group {
				search.anchor("default_crew", ds.Settings.Row {
					label = "Default Fleet Preset",
					description = "Start new missions with this fleet and its routing rules.",
					control = selection("defaultCrewPresetId", "Choose default fleet", function(): { any }
						local choices = {}
						for _, p in navigator.presets:get() do
							table.insert(choices, { value = p.id, label = p.name })
						end
						local settings = navigator.settings:get()
						if settings and not navigator.preset_by_id(settings.defaultCrewPresetId) then
							table.insert(choices, { value = settings.defaultCrewPresetId, label = "Auto Fleet (fallback)", disabled = true })
						end
						return choices
					end),
				}),
				search.anchor("worker_access", ds.Settings.Row {
					label = "Default Worker Access",
					description = "Scouts and reviewers always stay read-only.",
					control = selection("defaultWorkerAccess", "Default worker access", {
						{ value = "inherit", label = "Match Navigator (default)" },
						{ value = "supervised", label = "Supervised" },
						{ value = "auto-accept-edits", label = "Auto-accept edits" },
						{ value = "auto", label = "Auto" },
						{ value = "full-access", label = "Full access" },
					}),
				}),
				search.anchor("reviewer_gate", ds.Settings.Row {
					label = "Require independent Reviewer gate",
					description = "Have a read-only reviewer check each change before landing.",
					control = ds.Switch {
						value = setting("defaultRequireReviewer"),
						label = "Require independent Reviewer gate",
						disabled = navigator.save_disabled,
						on_change = function(on: boolean)
							patch_setting("defaultRequireReviewer", on)
						end,
					},
				}),
				search.anchor("default_avatar", ds.Settings.Row {
					label = "Default Navigator Icon",
					description = "Pick a favorite or assign a random icon to each chat.",
					control = AvatarControl {},
				}),
			},
		},
		ds.Settings.Section {
			title = "Fleet Presets",
			trail = ds.Button {
				tone = "secondary", size = "sm",
				disabled = navigator.save_disabled,
				on_click = navigator.open_new_crew,
				"+ New fleet",
			},
			ui.presence(preset_summary_signature, function(): Node
				local rows = {}
				local settings = navigator.settings:peek()
				for _, p in navigator.presets:peek() do
					table.insert(rows, PresetRow {
						preset = p,
						default = settings ~= nil and settings.defaultCrewPresetId == p.id,
					})
				end
				return ds.Settings.Group(rows :: any)
			end, { w_full = true }),
		},
	}
end)

local function stepper(key: string, name: string, maximum: number): Node
	return ds.NumberStepper {
		value = setting(key),
		name = name,
		min = 1, max = maximum,
		size = "sm", w = 140,
		disabled = navigator.save_disabled :: any,
		on_change = function(n: number)
			patch_setting(key, n)
		end,
	}
end

local function timeout_options(): { any }
	local choices = {}
	local current = navigator.settings:get()
	local selected = if current then current.stallTimeoutSecs else nil
	local seconds = { 60, 120, 300, 600, 900, 1800, 3600 }
	if selected and not table.find(seconds, selected) then
		table.insert(seconds, selected)
		table.sort(seconds)
	end
	for _, n in seconds do
		local m, s = math.floor(n / 60), n % 60
		local label = if s > 0 then `{m} min {s} sec` else `{m} {if m == 1 then "minute" else "minutes"}`
		table.insert(choices, { value = n, label = label })
	end
	return choices
end

local Budget = ui.component(function(): Node
	local function current(): number?
		local s = navigator.settings:get()
		return if s then s.softBudgetUsd else nil
	end
	local last = current()
	local amount = ui.use_state(if last then tostring(last) else "")
	local problem = ui.use_state(nil :: string?)
	ui.effect(function()
		local saved = current()
		if last ~= saved then
			last = saved
			amount:set(if saved then tostring(saved) else "")
			problem:set(nil)
		end
	end)
	local function commit(text: string)
		local trimmed = string.match(text, "^%s*(.-)%s*$") or ""
		local n = tonumber(trimmed)
		if trimmed ~= "" and (not n or not (n > 0 and n < math.huge) or not string.match(trimmed, "^%d*%.?%d*$")) then
			problem:set("Enter a positive amount or leave blank.")
			return
		end
		problem:set(nil)
		if n ~= current() then
			patch_setting("softBudgetUsd", n)
		end
	end
	return ds.TextField {
		value = amount,
		name = "Soft mission budget in USD",
		inputmode = "decimal",
		placeholder = "Off",
		error = problem,
		size = "sm", w = 180,
		disabled = navigator.save_disabled,
		on_commit = commit,
		on_focus_change = function(focused: boolean)
			if not focused then
				commit(amount:peek())
			end
		end,
	}
end)

local GuardrailsTab = ui.component(function(): Node
	return ui.column {
		w_full = true,
		gap = "$space.6",
		ds.Settings.Section {
			title = "Mission guardrails",
			ds.Settings.Group {
				search.anchor("max_concurrent", ds.Settings.Row {
					label = "Max concurrent workers",
					description = "Run 1–12 workers at once across the mission.",
					control = stepper("maxConcurrentWorkers", "Concurrent worker limit", 12),
				}),
				search.anchor("max_retries", ds.Settings.Row {
					label = "Max fix waves per task",
					description = "Pause after 1–10 attempts and ask whether to continue.",
					control = stepper("maxRetriesPerTask", "Fix wave limit per task", 10),
				}),
				search.anchor("max_depth", ds.Settings.Row {
					label = "Max delegation depth",
					description = "Nested fleets share the mission budget and stop together.",
					control = selection("maxDepth", "Delegation depth", {
						{ value = 1, label = "1 · Single fleet" },
						{ value = 2, label = "2 · Nested fleets" },
						{ value = 3, label = "3 · Deep nesting" },
					}),
				}),
				search.anchor("stall_timeout", ds.Settings.Row {
					label = "Stall watchdog timeout",
					description = "Wake the Navigator if a worker stops making progress.",
					control = selection("stallTimeoutSecs", "Time without progress", timeout_options),
				}),
				search.anchor("soft_budget", ds.Settings.Row {
					label = "Soft mission budget (USD)",
					description = "Pause new work at this estimated cost. Leave blank for no limit.",
					control = Budget {},
				}),
			},
		},
		ds.Settings.Section {
			title = "Landing",
			ds.Settings.Group {
				search.anchor("write_policy", ds.Settings.Row {
					label = "Navigator write access",
					description = "Allow direct edits once workers stop and all changes have landed.",
					control = selection("defaultWritePolicy", "Write access policy", {
						{ value = "whenQuiescent", label = "Writable when idle" },
						{ value = "readOnly", label = "Always read-only" },
					}),
				}),
				search.anchor("land_mode", ds.Settings.Row {
					label = "Git landing commit style",
					description = "Keep worker history or combine each task into one commit.",
					control = selection("landMode", "Landing style", {
						{ value = "merge", label = "Merge commit" },
						{ value = "squash", label = "Squash per task" },
					}),
				}),
			},
		},
	}
end)

local function overview(): Node
	return ds.Settings.Page {
		title = "Navigator",
		ui.div {
			id = "settings-navigator-tabs",
			w_full = true,
			ds.Tabs {
				value = M.tab,
				options = {
					{ value = "crew", label = "Fleet & Presets" },
					{ value = "guardrails", label = "Guardrails & Landing" },
				},
			},
		},
		ui.presence(function(): string
			return M.tab:get()
		end, function(active: string): Node
			return if active == "guardrails" then GuardrailsTab {} else CrewTab {}
		end, { w_full = true }),
	}
end

local function load_status(): Node
	return ui.presence(function(): string
		return navigator.load_error:get() or ""
	end, function(err: string): Node
		if err ~= "" then
			return ds.Callout {
				tone = "danger",
				title = if navigator.loaded:peek() then "Navigator data is incomplete" else "Could not load Navigator",
				body = err,
				action = { label = "Retry", on_click = navigator.ensure_loaded },
			}
		end
		return ui.row {
			items = "center", gap = "$space.2", p = "$space.4",
			status.Spinner { size = 14 },
			ui.text { "Loading Navigator…", literal = true, text_size = "$font.size.sm", color = "$text.secondary" },
		}
	end, { w_full = true })
end

function M.view(): Node
	navigator.refresh()
	if chat.catalog:peek().state ~= "ready" then
		chat.load_catalog()
	end
	local shell = require("@app/screens/shell/settings")
	ui.effect(function()
		navigator.editor_mode:get()
		if not search.lit:peek() then
			shell.scroll:set(0)
		end
	end)
	return ui.column {
		w_full = true,
		items = "center",
		max_w = ui.theme.get("zeron.settings.measure") :: number?,
		gap = "$space.3",
		ui.show(function(): boolean
			return navigator.loaded:get() and navigator.load_error:get() ~= nil
		end, load_status),
		ui.presence(function(): string
			local mode = navigator.editor_mode:get()
			if mode then
				return `{mode}/{navigator.editing_preset_id:get() or ""}`
			end
			return if navigator.loaded:get() then "overview" else "loading"
		end, function(view: string): Node
			if view == "loading" then
				return load_status()
			elseif view == "overview" then
				return overview()
			end
			return CrewEditor.View {
				mode = navigator.editor_mode:peek() :: navigator.EditorMode,
				preset_id = navigator.editing_preset_id:peek(),
				status = load_status,
				on_close = navigator.close_crew_editor,
			}
		end, { w_full = true, enter = { opacity = { 0, 1 }, duration = 120 } }),
	}
end

return M
