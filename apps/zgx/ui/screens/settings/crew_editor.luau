-- Authoritative presets stay in the store. Each editor instance owns a private working copy.
local ds = require("@ds")
local control = require("@ds/control")
local toast = require("@ds/toast")
local navigator = require("@account/navigator")
local sessions = require("@account/sessions")
local chat = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")

local M = {}

export type Props = {
	mode: navigator.EditorMode,
	preset_id: string?,
	status: () -> Node,
	on_close: () -> (),
}

type DraftTarget = navigator.AgentTarget & { _uid: number }
type DraftRole = {
	_uid: number,
	role: string,
	description: string,
	enabled: boolean,
	maxThreads: number?,
	defaultIsolation: "auto" | "shared" | "worktree" | "cloud" | "remote",
	workerAccess: string?,
	preferred: { DraftTarget },
}

type Pool = {
	allow: State<{ string }>,
	deny: State<{ string }>,
}

type HarnessEntry = {
	id: string,
	label: string,
	connected: boolean?,
	headroom: string?,
	headroomNote: string?,
}

type ModelEntry = {
	id: string,
	label: string,
	default: boolean?,
	efforts: { { value: string, label: string } },
}

local FALLBACK_HARNESSES: { HarnessEntry } = {
	{ id = "claude-code", label = "Claude Code" },
	{ id = "codex", label = "Codex" },
	{ id = "antigravity", label = "Antigravity" },
	{ id = "cursor", label = "Cursor" },
	{ id = "opencode", label = "OpenCode" },
	{ id = "pi", label = "Pi" },
}

local HARNESS_LABELS: { [string]: string } = {
	["claude-code"] = "Claude Code",
	["codex"] = "Codex",
	["antigravity"] = "Antigravity",
	["cursor"] = "Cursor",
	["devin"] = "Devin",
	["grok"] = "Grok",
	["hermes"] = "Hermes",
	["opencode"] = "OpenCode",
	["pi"] = "Pi",
	["fx"] = "Fx",
	["muse"] = "Muse",
	["omp"] = "OMP",
}

local STANDARD_ROLES: { { role: string, description: string, defaultIsolation: "auto" | "shared" | "worktree" | "cloud" | "remote" } } = {
	{
		role = "implementer",
		description = "Writes code and tests in isolated worktrees when parallelized.",
		defaultIsolation = "auto",
	},
	{
		role = "scout",
		description = "Read-only exploration and research on the shared checkout.",
		defaultIsolation = "shared",
	},
	{
		role = "reviewer",
		description = "Read-only diff auditor verifying correctness and tests.",
		defaultIsolation = "shared",
	},
	{
		role = "tester",
		description = "Verification worker running targeted tests, builds, and checks.",
		defaultIsolation = "auto",
	},
	{
		role = "integrator",
		description = "Short-lived specialist resolving git merge conflicts.",
		defaultIsolation = "shared",
	},
}

local REASONING_LABELS: { [string]: string } = {
	minimal = "Minimal",
	low = "Low",
	medium = "Medium",
	high = "High",
	xhigh = "Extra high",
	max = "Max",
	ultra = "Ultra",
	persistent = "Persistent",
	ultracode = "Ultracode",
	ultrathink = "Ultrathink",
}

local next_uid = 1
local function alloc_uid(): number
	local id = next_uid
	next_uid += 1
	return id
end

local function trim(s: string?): string
	if type(s) ~= "string" then
		return ""
	end
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local function strip_harness_prefix(harness: string, model_val: string): string
	local prefix = harness .. "/"
	if string.sub(model_val, 1, #prefix) == prefix then
		return string.sub(model_val, #prefix + 1)
	end
	return model_val
end

local function format_reasoning_label(level: string): string
	local low = string.lower(level)
	return REASONING_LABELS[low] or (string.upper(string.sub(low, 1, 1)) .. string.sub(low, 2))
end

local function available_harnesses(pool: Pool?): { HarnessEntry }
	local out: { HarnessEntry } = {}
	local by_id: { [string]: HarnessEntry } = {}

	local crew = navigator.crew:get()
	if type(crew) == "table" and type(crew.harnesses) == "table" then
		for _, h in crew.harnesses do
			if type(h) == "table" and type(h.harness) == "string" and h.harness ~= "" then
				local entry: HarnessEntry = {
					id = h.harness,
					label = if type(h.displayName) == "string" and h.displayName ~= ""
						then h.displayName
						else (HARNESS_LABELS[h.harness] or h.harness),
					connected = h.connected == true,
					headroom = h.headroom,
					headroomNote = if type(h.headroomNote) == "string" then h.headroomNote else nil,
				}
				by_id[entry.id] = entry
				table.insert(out, entry)
			end
		end
	end

	local cat = chat.catalog:get()
	if type(cat) == "table" and type(cat.harnesses) == "table" then
		for _, h in cat.harnesses do
			if type(h) == "table" and type(h.id) == "string" and h.id ~= "" then
				local existing = by_id[h.id]
				if existing then
					if existing.label == existing.id and type(h.label) == "string" and h.label ~= "" then
						existing.label = h.label
					end
				else
					local entry: HarnessEntry = {
						id = h.id,
						label = if type(h.label) == "string" and h.label ~= ""
							then h.label
							else (HARNESS_LABELS[h.id] or h.id),
						connected = true,
					}
					by_id[entry.id] = entry
					table.insert(out, entry)
				end
			end
		end
	end

	if #out == 0 then
		for _, f in FALLBACK_HARNESSES do
			by_id[f.id] = f
			table.insert(out, f)
		end
	end

	if pool then
		for _, list in { pool.allow:get(), pool.deny:get() } do
			for _, id in list do
				if not by_id[id] then
					local entry = { id = id, label = HARNESS_LABELS[id] or id }
					by_id[id] = entry
					table.insert(out, entry)
				end
			end
		end
	end
	return out
end

local function models_for_harness(id: string): { ModelEntry }
	local models: { ModelEntry } = {}
	local by_id: { [string]: ModelEntry } = {}
	local efforts_known: { [string]: boolean } = {}
	local function add(raw: string, label: string?, levels: any, default: boolean?)
		local key = strip_harness_prefix(id, raw)
		if key == "" then
			return
		end
		local model = by_id[key]
		if not model then
			model = {
				id = key,
				label = if label and label ~= "" then label else key,
				efforts = {},
			}
			by_id[key] = model
			table.insert(models, model)
		end
		if default then
			model.default = true
		end
		if efforts_known[key] or type(levels) ~= "table" then
			return
		end
		efforts_known[key] = true
		for _, level in levels do
			local value = if type(level) == "table" then level.value else level
			if type(value) == "string" and value ~= "" then
				local name = string.lower(value)
				local title = if type(level) == "table" then level.label else nil
				table.insert(model.efforts, {
					value = name,
					label = if title and title ~= "" then title else format_reasoning_label(name),
				})
			end
		end
	end
	-- An explicit empty efforts array in the chat catalog is authoritative.
	local cat = chat.catalog:get()
	for _, model in cat.models or {} do
		if model.harness == id and type(model.value) == "string" then
			add(model.value, model.label, model.efforts, model.default)
		end
	end
	local crew = navigator.crew:get()
	for _, h in (if crew then crew.harnesses else {}) do
		if h.harness == id then
			for _, model in h.modelDetails or {} do
				add(model.id, model.label, model.reasoningLevels, model.default)
			end
			for _, raw in h.models or {} do
				add(raw, nil, nil, nil)
			end
		end
	end
	return models
end

local function to_draft_roles(preset: navigator.CrewPreset): { DraftRole }
	local roles: { DraftRole } = {}
	for _, r in preset.roles or {} do
		local preferred: { DraftTarget } = {}
		for _, t in r.preferred or {} do
			table.insert(preferred, {
				_uid = alloc_uid(),
				harness = t.harness,
				model = if t.model then strip_harness_prefix(t.harness, t.model) else nil,
				reasoning = t.reasoning,
				target = t.target or { kind = "sameHost" },
			})
		end
		table.insert(roles, {
			_uid = alloc_uid(),
			role = r.role,
			description = r.description or "",
			enabled = r.enabled ~= false,
			maxThreads = r.maxThreads,
			defaultIsolation = r.defaultIsolation or "auto",
			workerAccess = r.workerAccess,
			preferred = preferred,
		})
	end
	return roles
end

local function destination(target: navigator.ExecutionTarget?): string
	if target and target.kind == "device" and target.deviceId then
		return `device:{target.deviceId}`
	end
	return if target and target.kind == "cloud" then "cloud" else "sameHost"
end

local function execution_target(value: string): navigator.ExecutionTarget
	local id = string.match(value, "^device:(.+)$")
	if id then
		return { kind = "device", deviceId = id }
	end
	return { kind = if value == "cloud" then "cloud" else "sameHost" }
end

-- Keep offline remote pins identifiable, but only suggest connected computers for new pins.
local remote_devices = ui.computed(function()
	local by_id: { [string]: sessions.Device } = {}
	local first_online: string? = nil
	for _, device in sessions.computers(sessions.devices:get(), true) do
		if not device.here and trim(device.id) ~= "" then
			by_id[device.id] = device
			if device.online and not first_online then
				first_online = device.id
			end
		end
	end
	return { by_id = by_id, first_online = first_online }
end)

local function destinations(selected: string): { any }
	local options: { any } = {
		{ value = "sameHost", label = "Local host" },
		{ value = "cloud", label = "Cloud" },
	}
	local found = false
	for _, device in sessions.computers(sessions.devices:get(), true) do
		local value = `device:{device.id}`
		if device.here or device.online or selected == value then
			local label = if device.name ~= "" then device.name else device.id
			local offline = not device.here and not device.online
			table.insert(options, { value = value, label = if offline then `{label} (offline)` else label })
			found = found or selected == value
		end
	end
	if not found and string.sub(selected, 1, 7) == "device:" then
		table.insert(options, { value = selected, label = `Device {string.sub(selected, 8)} (offline)` })
	end
	return options
end

local function thread_options(inherit: string): { any }
	local choices: { any } = { { value = 0, label = inherit } }
	for n = 1, 12 do
		table.insert(choices, { value = n, label = `{n} {if n == 1 then "thread" else "threads"}` })
	end
	return choices
end

local function access_options(role: boolean): { any }
	return {
		{ value = "", label = if role then "Access: Follow Fleet" else "Inherit global default" },
		{ value = "inherit", label = if role then "Match Navigator" else "Match Navigator (live Access pill)" },
		{ value = "supervised", label = "Supervised" },
		{ value = "auto-accept-edits", label = "Auto-accept edits" },
		{ value = "auto", label = "Auto" },
		{ value = "full-access", label = "Full access" },
	}
end

local function allowed(pool: Pool, id: string): boolean
	local allow, deny = pool.allow:get(), pool.deny:get()
	return not table.find(deny, id) and (#allow == 0 or table.find(allow, id) ~= nil)
end

local function toggle_harness(pool: Pool, id: string)
	local allow, deny = table.clone(pool.allow:peek()), table.clone(pool.deny:peek())
	local excluded = table.find(deny, id)
	local included = table.find(allow, id)
	if excluded then
		table.remove(deny, excluded)
		if #allow > 0 and not included then
			table.insert(allow, id)
		end
	elseif included then
		table.remove(allow, included)
	elseif #allow == 0 and #deny > 0 then
		-- Imported exclusion-only pools continue to include new harnesses by default.
		table.insert(deny, id)
	else
		table.insert(allow, id)
	end
	ui.batch(function()
		pool.allow:set(allow)
		pool.deny:set(deny)
	end)
end

local function health(h: HarnessEntry?): (string, any)
	if not h then
		return "Clear all harness restrictions", "neutral"
	elseif not h.connected then
		return "Not connected", "neutral"
	elseif h.headroom == "exhausted" then
		return "Exhausted", "danger"
	elseif h.headroom == "low" then
		return "Low", "warning"
	elseif h.headroom == "healthy" then
		return "Healthy", "success"
	end
	return "Connected", "info"
end

local function pool_chip(pool: Pool, h: HarnessEntry?): Node
	local function auto(): boolean
		return pool.allow:len() == 0 and pool.deny:len() == 0
	end
	local function selected(): boolean
		return if h then not auto() and allowed(pool, h.id) else auto()
	end
	local label = if h then h.label else "All connected (Auto)"
	local status, tone = health(h)
	local mark = if h then navigator.harness_mark(h.id) else nil
	return ui.button {
		role = "checkbox",
		label = label,
		checked = selected,
		focus = control.ring,
		tooltip = if h and h.headroomNote and h.headroomNote ~= "" then h.headroomNote else status,
		items = "center",
		cursor = "pointer",
		px = "$space.3",
		py = "$zeron.space.tight",
		gap = "$zeron.space.tight",
		rounded = "$radius.full",
		border = 1,
		border_color = function(): string
			return if selected() then "$accent" else "$border"
		end,
		bg = function(): string
			return if selected() then "$zeron.selected.flat.bg" else "$surface.base"
		end,
		color = "$text.primary",
		hover = { bg = "$hover", border_color = "$accent" },
		on_click = function()
			if h then
				toggle_harness(pool, h.id)
			else
				ui.batch(function()
					pool.allow:set({})
					pool.deny:set({})
				end)
			end
		end,
		ui.show(selected, ds.Icon { name = "check", size = 12, color = "$accent" }),
		if mark then ds.Mark { name = mark, size = 15, bare = true } else nil,
		ui.text { label, literal = true, text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.primary" },
		if h then ui.row {
			items = "center",
			gap = "$space.1",
			ds.Dot { tone = tone, size = 6 },
			ui.text { status, literal = true, text_size = "$font.size.xs", color = "$text.secondary" },
			ui.show(function(): boolean
				return not allowed(pool, h.id)
			end, ui.text { "Excluded", literal = true, text_size = "$font.size.xs", color = "$zeron.tone.warning.ink" }),
		} else nil,
	}
end

local function harness_pool(pool: Pool): Node
	return ds.Settings.Section {
		title = "Allowed Harnesses",
		description = "Choose which harnesses can run tasks. Auto balances work across connected harnesses.",
		ui.presence(function(): string
			return ui.json.encode(available_harnesses(pool))
		end, function(): Node
			local chips = { pool_chip(pool, nil) }
			for _, h in available_harnesses(pool) do
				table.insert(chips, pool_chip(pool, h))
			end
			return ui.row {
				w_full = true, items = "center", flex_wrap = true,
				px = ds.Settings.inset(), py = "$space.1", gap = "$space.2",
				table.unpack(chips),
			}
		end, { w_full = true }),
	}
end

local EFFORT_COLORS: { [string]: string } = {
	[""] = "none", none = "none", minimal = "minimal", low = "low", medium = "medium",
	high = "high", xhigh = "xhigh", extended = "xhigh", max = "max",
}

local function effort_dot(value: () -> string): Node
	return ui.div {
		w = 7, h = 7, shrink = 0, rounded = "$radius.full",
		bg = function(): string
			return `$zeron.effort.{EFFORT_COLORS[value()] or "max"}`
		end,
	}
end

-- Match the small Select height and keep long model and device names inside their column.
local function field(label: string, node: Node, weight: number?): Node
	return ui.column {
		grow = weight or 1, basis = 0, min_w = 0, gap = "$space.1",
		ui.text { label, literal = true, text_size = "$font.size.sm", weight = "$font.weight.medium", color = "$text.secondary" },
		node,
	}
end

local function dropdown_button(menu: any, label: string, text: () -> string, dot: Node?, disabled: (() -> boolean)?): Node
	return ui.button {
		label = label,
		expanded = menu.open,
		disabled = disabled,
		focus = control.ring,
		w_full = true,
		min_w = 0,
		h = control.H.sm,
		items = "center",
		px = "$space.2", gap = "$zeron.space.tight",
		rounded = control.RADIUS.sm,
		border = 1,
		border_color = "$zeron.field.edge",
		bg = "$zeron.field.bg",
		hover = { bg = "$zeron.field.hover", border_color = "$zeron.field.edge_hover" },
		on_click = menu.toggle,
		on_key = function(e): boolean
			if not menu.open:peek() and (e.key == "ArrowDown" or e.key == "ArrowUp") then
				menu.toggle()
				return true
			end
			return false
		end,
		dot,
		ds.FadeText { text, grow = 1, min_w = 0, text_size = "$font.size.sm", color = "$text.primary" },
		ds.Icon { name = "alt-arrow-down", size = 14, color = "$text.secondary" },
	}
end

local function move_buttons(
	name: string,
	first: () -> boolean,
	last: () -> boolean,
	move: (number) -> (),
	remove: () -> ()
): Node
	return ui.row {
		items = "center",
		ds.IconButton {
			icon = "arrow-up", size = "sm", label = `Move {name} up`, tooltip = "Move up",
			disabled = first, on_click = function() move(-1) end,
		},
		ds.IconButton {
			icon = "arrow-down", size = "sm", label = `Move {name} down`, tooltip = "Move down",
			disabled = last, on_click = function() move(1) end,
		},
		ds.IconButton {
			icon = "trash-bin-minimalistic", size = "sm", tone = "danger",
			label = `Remove {name}`, on_click = remove,
		},
	}
end

type TargetRowProps = {
	index: number,
	total: number,
	target: DraftTarget,
	pool: Pool,
	on_update: (DraftTarget) -> (),
	on_move: (number) -> (),
	on_remove: () -> (),
}

local TargetRow = ui.component(function(props: TargetRowProps): Node
	local t = props.target
	local current_harness = t.harness
	local harness_state = ui.use_state(current_harness)
	local model_state = ui.use_state(t.model or "")
	local reasoning_state = ui.use_state(t.reasoning or "")
	local exec_state = ui.use_state(destination(t.target))
	local models = ui.computed(function(): { ModelEntry }
		return models_for_harness(harness_state:get())
	end)

	local function model_for(id: string): ModelEntry?
		for _, m in models:get() do
			if m.id == id or (id == "" and m.default) then
				return m
			end
		end
		return nil
	end
	local function effort_label(value: string): string?
		if value == "" then
			return "Auto"
		end
		local model = model_for(model_state:get())
		for _, effort in (if model then model.efforts else {}) do
			if effort.value == value then
				return effort.label
			end
		end
		return nil
	end
	local function emit()
		local model, reason = model_state:peek(), reasoning_state:peek()
		props.on_update({
			_uid = t._uid,
			harness = harness_state:peek(),
			model = if model ~= "" then model else nil,
			reasoning = if reason ~= "" then reason else nil,
			target = execution_target(exec_state:peek()),
		})
	end
	local function harness_options(): { any }
		local items: { any } = {}
		local current = harness_state:get()
		local found = false
		for _, h in available_harnesses(props.pool) do
			table.insert(items, { value = h.id, label = h.label, mark = navigator.harness_mark(h.id) })
			found = found or h.id == current
		end
		if not found then
			table.insert(items, { value = current, label = HARNESS_LABELS[current] or current, mark = navigator.harness_mark(current) })
		end
		return items
	end

	return ui.column {
		w_full = true,
		gap = "$space.2",
		p = "$space.2",
		rounded = "$radius.lg",
		bg = "$surface.raised",
		border = 1,
		border_color = "$border.subtle",
		ui.row {
			w_full = true, items = "center", gap = "$space.2",
			ds.Badge {
				if props.index == 1 then "#1 Primary" else `#{props.index} Fallback`,
				tone = if props.index == 1 then "accent" else "neutral",
				size = "sm",
			},
			ui.show(function(): boolean
				return not allowed(props.pool, harness_state:get())
			end, ds.Badge { "Excluded by fleet pool", tone = "warning", icon = "danger-triangle" }),
			ui.div { grow = 1 },
			move_buttons("target", function(): boolean
				return props.index == 1
			end, function(): boolean
				return props.index == props.total
			end, props.on_move, props.on_remove),
		},
		ui.row {
			w_full = true, gap = "$space.2", items = "end",
			field("Harness", ds.Select {
				name = "Harness", size = "sm", w_full = true,
				value = harness_state, options = harness_options,
				on_change = function(harness: string)
					if harness == current_harness then
						return
					end
					current_harness = harness
					model_state:set("")
					reasoning_state:set("")
					emit()
				end,
			}, 1.1),
			field("Model", ds.Dropdown {
				value = model_state :: any,
				search = "Search models",
				label = "Model",
				trigger = function(menu: any): Node
					return dropdown_button(menu, "Model", function(): string
						local id = model_state:get()
						if id == "" then
							return "Harness default"
						end
						local model = model_for(id)
						return if model then model.label else id
					end, nil, nil)
				end,
				items = function(): { any }
					local options: { any } = { { value = "", label = "Harness default" } }
					for _, m in models:get() do
						table.insert(options, { value = m.id, label = m.label })
					end
					local current = model_state:get()
					if current ~= "" and not model_for(current) then
						table.insert(options, { value = current, label = current })
					end
					return options
				end,
				on_choose = function()
					if not effort_label(reasoning_state:peek()) then
						reasoning_state:set("")
					end
					emit()
				end,
			}, 1.3),
			field("Reasoning", ds.Dropdown {
				value = reasoning_state :: any,
				label = "Reasoning", search = false, width = 184,
				trigger = function(menu: any): Node
					return dropdown_button(menu, "Reasoning", function(): string
						return effort_label(reasoning_state:get()) or "Auto"
					end, effort_dot(function(): string
						local current = reasoning_state:get()
						return if effort_label(current) then current else ""
					end), function(): boolean
						local model = model_for(model_state:get())
						return not model or #model.efforts == 0
					end)
				end,
				items = function(): { any }
					local model = model_for(model_state:get())
					local options: { any } = { { value = "", label = "Auto" } }
					for _, effort in (if model then model.efforts else {}) do
						table.insert(options, effort)
					end
					return options
				end,
				trailing_item = function(item: any): Node
					return effort_dot(function(): string return item.value end)
				end,
				on_choose = emit,
			}),
			field("Destination", ds.Select {
				name = "Destination", size = "sm", w_full = true,
				value = exec_state,
				options = function(): { any }
					return destinations(exec_state:get())
				end,
				on_change = emit,
			}),
		},
	}
end)

local function isolation_warning(role: DraftRole?, default_target: State<string>): string?
	if not role or not role.enabled then
		return nil
	end
	local mode = role.defaultIsolation
	if mode ~= "cloud" and mode ~= "remote" then
		return nil
	end
	local label = if mode == "cloud" then "Cloud sandbox" else "Remote"
	local required = if mode == "cloud" then "Cloud" else "another computer"
	local function conflicts_with(target: navigator.ExecutionTarget): boolean
		return if mode == "cloud" then target.kind ~= "cloud"
			else target.kind ~= "device" or remote_devices:get().by_id[trim(target.deviceId)] == nil
	end
	if #role.preferred == 0 then
		if conflicts_with(execution_target(default_target:get())) then
			return `{label} isolation requires {required}. Change the fleet default or pin a target.`
		end
		return nil
	end
	local conflicts = {}
	for i, t in role.preferred do
		if conflicts_with(t.target) then
			table.insert(conflicts, `#{i}`)
		end
	end
	return if #conflicts > 0 then `Set {table.concat(conflicts, ", ")} to {required} for {label} isolation.` else nil
end

type RoleCardProps = {
	role_state: State<DraftRole>,
	roles: State<{ DraftRole }>,
	open: boolean,
	invalid_role: State<number?>,
	pool: Pool,
	default_target: State<string>,
}

local RoleCard = ui.component(function(props: RoleCardProps): Node
	local initial = props.role_state:peek()
	local uid = initial._uid
	local roles = props.roles
	local expanded = ui.use_state(props.open)
	local enabled = ui.use_state(initial.enabled)
	local threads = ui.use_state(initial.maxThreads or 0)
	local isolation = ui.use_state(initial.defaultIsolation :: string)
	local access = ui.use_state(initial.workerAccess or "")
	local description = ui.use_state(initial.description)
	local card = ui.ref()
	ui.effect(function()
		if props.invalid_role:get() == uid then
			expanded:set(true)
			local el = card:peek()
			if el then
				el:scroll_into_view({ animate = false })
			end
		end
	end)

	local function index(): number?
		return roles:index_of("_uid", uid)
	end
	local function update(key: string, value: any)
		local i = index()
		if i then
			roles:set_key({ i, key }, value)
		end
	end

	-- Only replace this field, even when a fleet has many roles and fallback chains.
	ui.effect(function()
		local text = description:get()
		local current = props.role_state:peek()
		if current and text ~= current.description then
			update("description", text)
		end
	end)

	local function move(delta: number)
		local i = index()
		if i and i + delta >= 1 and i + delta <= roles:len() then
			local next_roles = table.clone(roles:peek())
			next_roles[i], next_roles[i + delta] = next_roles[i + delta], next_roles[i]
			roles:set(next_roles)
		end
	end

	local function add_target()
		local chain = table.clone(props.role_state:peek().preferred)
		local used: { [string]: boolean } = {}
		for _, t in chain do
			used[t.harness] = true
		end
		local chosen: string? = nil
		local best = -1
		for _, h in available_harnesses(props.pool) do
			if allowed(props.pool, h.id) then
				local score = (if used[h.id] then 0 else 4) + (if h.connected then 2 else 0) + (if h.headroom == "healthy" then 1 else 0)
				if score > best then
					best, chosen = score, h.id
				end
			end
		end
		if not chosen then
			toast.show { title = "Allow a harness before pinning a target", tone = "warning" }
			return
		end
		local mode = isolation:peek()
		local target = execution_target(if mode == "cloud" then "cloud" else props.default_target:peek())
		if mode == "remote" then
			local remotes = remote_devices:peek()
			local preferred = remotes.by_id[target.deviceId or ""]
			if remotes.first_online and not (preferred and preferred.online) then
				target = { kind = "device", deviceId = remotes.first_online }
			end
		end
		table.insert(chain, {
			_uid = alloc_uid(),
			harness = chosen,
			target = target,
		})
		update("preferred", chain)
	end

	local function render_chain(): Node
		local chain = props.role_state:peek().preferred
		if #chain == 0 then
			return ui.row {
				w_full = true, items = "center", gap = "$space.2",
				ui.text {
					"Auto picks an allowed harness with available capacity.",
					literal = true, text_size = "$font.size.sm", color = "$text.secondary",
					grow = 1, min_w = 0, wrap = true,
				},
				ds.Button { tone = "secondary", size = "sm", on_click = add_target, "+ Pin harness & model" },
			}
		end
		local rows: { Node } = {}
		for i, t in chain do
			-- Read the latest field values when reordering, never the original captures.
			local function edit(fn: ({ DraftTarget }, number) -> ())
				local items = table.clone(props.role_state:peek().preferred)
				for j, current in items do
					if current._uid == t._uid then
						fn(items, j)
						update("preferred", items)
						return
					end
				end
			end
			table.insert(rows, TargetRow {
				index = i,
				total = #chain,
				target = t,
				pool = props.pool,
				on_update = function(next_target: DraftTarget)
					edit(function(items, j)
						items[j] = next_target
					end)
				end,
				on_move = function(delta: number)
					edit(function(items, j)
						local dest = j + delta
						if dest >= 1 and dest <= #items then
							items[j], items[dest] = items[dest], items[j]
						end
					end)
				end,
				on_remove = function()
					edit(function(items, j)
						table.remove(items, j)
					end)
				end,
			})
		end
		-- Luau expands only the last expression in a table constructor.
		table.insert(rows, ui.row {
			ds.Button { tone = "secondary", size = "sm", on_click = add_target, "+ Add fallback" },
		})
		return ui.column { w_full = true, gap = "$space.2", table.unpack(rows) }
	end

	local function body(): Node
		return ui.column {
			w_full = true, gap = "$space.3",
			ds.Settings.Rule(),
			ds.TextField {
				label = "Description",
				value = description, size = "sm", w_full = true,
				placeholder = "Describe this role’s responsibilities",
			},
			ui.row {
				w_full = true, gap = "$space.2", items = "end",
				field("Max threads", ds.Select {
					name = "Max threads", size = "sm", w_full = true,
					value = threads, options = thread_options("Shared cap"),
					on_change = function(n: number)
						update("maxThreads", if n > 0 then n else nil)
					end,
				}),
				field("Isolation", ds.Select {
					name = "Isolation", size = "sm", w_full = true,
					value = isolation,
					options = {
						{ value = "auto", label = "Auto" },
						{ value = "shared", label = "Shared checkout" },
						{ value = "worktree", label = "Isolated worktree" },
						{ value = "cloud", label = "Cloud sandbox" },
						{ value = "remote", label = "Remote" },
					},
					on_change = function(value: string)
						update("defaultIsolation", value)
					end,
				}, 1.2),
				field("Worker access", ds.Select {
					name = "Worker access", size = "sm", w_full = true,
					value = access, options = access_options(true),
					on_change = function(v: string)
						update("workerAccess", if v == "" then nil else v)
					end,
				}, 1.4),
			},
			ui.text {
				"Routing & failover chain", literal = true, text_size = "$font.size.sm",
				weight = "$font.weight.medium", color = "$text.secondary",
			},
			ui.presence(function(): string
				local r = props.role_state:get()
				local order = {}
				for _, t in (if r then r.preferred else {}) do
					table.insert(order, tostring(t._uid))
				end
				return table.concat(order, ",")
			end, render_chain, { w_full = true }),
		}
	end

	local function chain(): { DraftTarget }
		local role = props.role_state:get()
		return if role then role.preferred else {}
	end
	local function summary(): string
		local primary = chain()[1]
		if not primary then
			return "Auto"
		end
		local harness = HARNESS_LABELS[primary.harness] or primary.harness
		return if primary.model then `{harness} · {primary.model}` else harness
	end
	local slug = navigator.slug(initial.role)
	local actions_open = ui.use_state(false)
	local more = ds.IconButton {
		icon = "more-horizontal",
		label = `Actions for {initial.role}`,
		lit = actions_open,
		on_click = function()
			actions_open:toggle()
		end,
	}
	return ui.column {
		id = `crew-role-{if slug == "" then tostring(uid) else slug}`,
		ref = card,
		w_full = true, gap = "$space.3", p = "$space.3",
		rounded = "$radius.xl", bg = "$zeron.settings.card", border = 1, border_color = "$zeron.settings.edge",
		ui.row {
			w_full = true, items = "center", gap = "$space.2",
			ui.row {
				grow = 1, basis = 0, min_w = 0, min_h = 24, items = "center", gap = "$space.3",
				cursor = "pointer",
				opacity = function(): number
					return if enabled:get() then 1 else 0.52
				end,
				on_click = function()
					expanded:toggle()
				end,
				ds.Badge { initial.role, tone = "accent", size = "md", max_w = 136, tooltip = initial.role },
				ui.row {
					grow = 1, basis = 0, min_w = 0, items = "center", gap = "$zeron.space.tight",
					color = "$text.secondary",
					ui.presence(function(): string?
						local primary = chain()[1]
						return if primary then navigator.harness_mark(primary.harness) else nil
					end, function(mark: string): Node
						return ds.Mark { name = mark, size = 15, bare = true }
					end),
					ds.FadeText { summary, text_size = "$font.size.sm", color = "$text.secondary", min_w = 0, shrink = 1 },
					ui.show(function(): boolean
						return #chain() > 1
					end, ds.Badge { function(): string
						local n = #chain() - 1
						return `{n} {if n == 1 then "fallback" else "fallbacks"}`
					end }),
					ui.show(function(): boolean
						for _, t in chain() do
							if not allowed(props.pool, t.harness) then
								return true
							end
						end
						return false
					end, ui.div {
						tooltip = "A pinned harness is excluded by this fleet",
						ds.Icon { name = "danger-triangle", size = 14, color = "$zeron.tone.warning.ink" },
					}),
				},
			},
			ui.row {
				items = "center", gap = "$space.1", shrink = 0,
				ui.div {
					shrink = 0, mr = "$space.1",
					tooltip = ds.Tooltip { function(): string
						return if enabled:get() then `Disable {initial.role}` else `Enable {initial.role}`
					end },
					ds.Switch {
						value = enabled, label = `Enable {initial.role}`,
						on_change = function(on: boolean)
							update("enabled", on)
						end,
					},
				},
				ui.menu(ds.Menu.panel {
					open = actions_open,
					anchor = more,
					label = `Actions for {initial.role}`,
					placement = { side = "bottom", align = "end", offset = 4 },
					w = 196,
					build = function(): Node
						local i = index()
						local total = roles:len()
						local is_first = not i or i <= 1
						local is_last = not i or i >= total
						return ui.column {
							w_full = true,
							ds.Menu.Group {
								ds.Menu.Row {
									icon = "arrow-up",
									label = "Move up",
									role = "menuitem",
									disabled = is_first,
									on_click = if is_first then nil else function()
										actions_open:set(false)
										move(-1)
									end,
								},
								ds.Menu.Row {
									icon = "arrow-down",
									label = "Move down",
									role = "menuitem",
									disabled = is_last,
									on_click = if is_last then nil else function()
										actions_open:set(false)
										move(1)
									end,
								},
							},
							ds.Menu.Rule(),
							ds.Menu.Group {
								ds.Menu.Row {
									icon = "trash-bin-minimalistic",
									label = "Remove role",
									role = "menuitem",
									danger = true,
									on_click = function()
										actions_open:set(false)
										local cur = index()
										if cur then
											roles:remove(cur)
										end
									end,
								},
							},
						}
					end,
				}),
				ds.IconButton {
					icon = function(): any
						return if expanded:get() then "alt-arrow-up" else "alt-arrow-down"
					end,
					label = function(): string
						return if expanded:get() then `Collapse {initial.role}` else `Expand {initial.role}`
					end,
					expanded = expanded,
					on_click = function()
						expanded:toggle()
					end,
				},
			},
		},
		ui.presence(function(): string?
			return isolation_warning(props.role_state:get(), props.default_target)
		end, function(message: string): Node
			return ui.row {
				w_full = true, items = "center", gap = "$space.2",
				ds.Icon { name = "danger-triangle", size = 14, color = "$zeron.tone.warning.ink" },
				ui.text {
					message, literal = true, text_size = "$font.size.sm", color = "$zeron.tone.warning.ink",
					grow = 1, min_w = 0, wrap = true,
				},
			}
		end, { w_full = true }),
		ui.show(expanded, body),
	}
end)

local AddRole = ui.component(function(props: { roles: State<{ DraftRole }>, default_target: State<string> }): Node
	local roles = props.roles
	local input = ui.use_state("")
	local problem = ui.use_state(nil :: string?)
	local function add(name: string, description: string?, isolation: string?)
		local slug = navigator.slug(name)
		if slug == "" then
			problem:set("Use letters or numbers in the role name.")
			return
		end
		for _, r in roles:peek() do
			if navigator.slug(r.role) == slug then
				problem:set(`The {slug} role already exists.`)
				return
			end
		end
		problem:set(nil)
		if not description then
			input:set("")
		end
		roles:push({
			_uid = alloc_uid(),
			role = slug,
			description = description or "",
			enabled = true,
			defaultIsolation = (isolation or (if props.default_target:peek() == "cloud" then "cloud" else "auto")) :: any,
			preferred = {},
		})
	end
	local chips: { Node } = {}
	for _, role in STANDARD_ROLES do
		table.insert(chips, ui.show(function(): boolean
			return not roles:index_of("role", role.role)
		end, ds.Button {
			tone = "secondary", size = "xs",
			on_click = function()
				add(role.role, role.description, role.defaultIsolation)
			end,
			`+ {role.role}`,
		}))
	end
	return ui.column {
		w_full = true, gap = "$space.2", px = "$space.3", pt = "$space.1",
		ui.row {
			items = "center", w_full = true, gap = "$space.2", flex_wrap = true,
			table.unpack(chips),
		},
		ui.row {
			items = "start", w_full = true, gap = "$space.2",
			ds.TextField {
				value = input, size = "sm", name = "Custom role", placeholder = "Custom role name",
				error = problem, grow = 1, on_commit = function(text: string)
					add(text, nil, nil)
				end,
			},
			ds.Button {
				tone = "secondary", size = "sm", on_click = function()
					add(input:peek(), nil, nil)
				end,
				"Add role",
			},
		},
	}
end)

local function saving(): boolean
	return navigator.saving:get()
end

-- Search can request a return to the overview just like Back and Cancel.
local exit_guard: ((after: (() -> ())?) -> ())? = nil

function M.request_exit(after: (() -> ())?)
	if exit_guard then
		exit_guard(after)
	else
		navigator.close_crew_editor()
		if after then
			after()
		end
	end
end

local function back(): Node
	return ui.row {
		id = "settings-navigator-tabs",
		items = "center",
		ds.Button {
			tone = "ghost", size = "sm", label = "Back to Navigator", disabled = saving,
			on_click = function() M.request_exit(nil) end,
			ds.Icon { name = "alt-arrow-left", size = 14 },
			ui.text { "Back to Navigator", text_size = "$font.size.sm", literal = true },
		},
	}
end

-- The settings sidebar can unmount this page without going through the editor's Back
-- button. Keep the working copy across that transition until the user decides.
type PendingSave = { finish: (error: string?) -> (), restoring: boolean }
type Interrupted = {
	pending: PendingSave?,
	draft: navigator.CrewPreset,
	baseline: string,
	destination: route.Current,
}
local interrupted: Interrupted? = nil

local function departed(): route.Current?
	local to = route.current:peek()
	return if to.name ~= "settings" or to.page ~= "navigator" then to else nil
end

local Form = ui.component(function(props: { mode: navigator.EditorMode, initial: navigator.CrewPreset, on_close: () -> () }): Node
	local resume = interrupted
	interrupted = nil
	local initial = if resume then resume.draft else props.initial
	local editing = props.mode == "edit"
	local builtin = editing and navigator.is_builtin_id(initial.id)
	local name = ui.use_state(initial.name)
	local description = ui.use_state(initial.description or "")
	local target = ui.use_state(destination(initial.defaultTarget))
	local threads = ui.use_state(initial.maxConcurrentWorkers or 0)
	local depth = ui.use_state(initial.maxDepth or 0)
	local access = ui.use_state(initial.workerAccess or "")
	local reviewer = ui.use_state(initial.requireReviewer == true)
	local cross = ui.use_state(initial.crossHarnessReview ~= false)
	local pool: Pool = {
		allow = ui.use_state(initial.allowHarnesses or {}),
		deny = ui.use_state(initial.denyHarnesses or {}),
	}
	local roles = ui.use_state(to_draft_roles(initial))
	local problem = ui.use_state(nil :: string?)
	local invalid_role = ui.use_state(nil :: number?)
	-- Follow the rejected role through edits so fixing, disabling or removing it clears the banner.
	local save_error = ui.computed(function(): string?
		local uid = invalid_role:get()
		if not uid then
			return problem:get()
		end
		local i = roles:index_of("_uid", uid)
		local role = if i then roles:at(i) else nil
		local warning = isolation_warning(role, target)
		return if role and warning then `Check the {role.role} role. {warning}` else nil
	end)
	local pending: PendingSave? = if resume then resume.pending else nil
	local reset_failed = ui.use_state(false)
	local discard = ui.use_state(resume ~= nil and not pending)
	local reset = ui.use_state(false)
	local after_discard: (() -> ())? = nil
	if resume then
		local to = resume.destination
		after_discard = function()
			if to.name == "settings" then
				route.settings(to.page)
			else
				route.leave_settings()
			end
		end
	end

	-- Normalize once for the baseline and again on Save/Back. Typing never serializes
	-- the entire form, and editing a value then restoring it leaves the preset clean.
	local function snapshot(): navigator.CrewPreset
		local out = table.clone(initial)
		out.name = if builtin then initial.name else trim(name:peek())
		out.description = trim(description:peek())
		out.defaultTarget = execution_target(target:peek())
		out.maxConcurrentWorkers = if threads:peek() > 0 then threads:peek() else nil
		out.maxDepth = if depth:peek() > 0 then depth:peek() else nil
		out.workerAccess = if access:peek() ~= "" then access:peek() else nil
		out.requireReviewer = reviewer:peek()
		out.crossHarnessReview = cross:peek()
		out.allowHarnesses = pool.allow:peek()
		out.denyHarnesses = pool.deny:peek()
		local result: { navigator.CrewRoleSpec } = {}
		for _, r in roles:peek() do
			local preferred: { navigator.AgentTarget } = {}
			for _, t in r.preferred do
				table.insert(preferred, {
					harness = t.harness,
					model = t.model,
					reasoning = t.reasoning,
					target = t.target,
				})
			end
			table.insert(result, {
				role = r.role,
				description = r.description,
				enabled = r.enabled,
				maxThreads = r.maxThreads,
				defaultIsolation = r.defaultIsolation,
				workerAccess = r.workerAccess,
				preferred = preferred,
			})
		end
		out.roles = result
		return out
	end

	local baseline = if resume then resume.baseline else ui.json.encode(snapshot())
	local source = ui.json.encode(initial)
	local function dirty(): boolean
		return ui.json.encode(snapshot()) ~= baseline
	end
	ui.effect(function()
		if not editing or not navigator.loaded:get() or navigator.saving:get() or pending then
			return
		end
		local preset = navigator.preset_by_id(initial.id)
		if not preset or ui.json.encode(preset) == source or dirty() then
			return
		end
		initial = preset
		source = ui.json.encode(preset)
		ui.batch(function()
			name:set(preset.name)
			description:set(preset.description or "")
			target:set(destination(preset.defaultTarget))
			threads:set(preset.maxConcurrentWorkers or 0)
			depth:set(preset.maxDepth or 0)
			access:set(preset.workerAccess or "")
			reviewer:set(preset.requireReviewer == true)
			cross:set(preset.crossHarnessReview ~= false)
			pool.allow:set(preset.allowHarnesses or {})
			pool.deny:set(preset.denyHarnesses or {})
			roles:set(to_draft_roles(preset))
		end)
		baseline = ui.json.encode(snapshot())
	end)

	local function leave(after: (() -> ())?)
		if pending or navigator.saving:peek() then
			return
		end
		if dirty() then
			after_discard = after
			discard:set(true)
		else
			props.on_close()
			if after then
				after()
			end
		end
	end
	exit_guard = leave
	ui.on_cleanup(function()
		if exit_guard ~= leave then
			return
		end
		exit_guard = nil
		local to = departed()
		if to and navigator.editor_mode:peek() then
			if pending or dirty() then
				interrupted = { draft = snapshot(), baseline = baseline, destination = to, pending = pending }
				route.settings("navigator")
			else
				navigator.close_crew_editor()
			end
		end
	end)

	local function finish(err: string?)
		local restoring = pending ~= nil and pending.restoring
		pending = nil
		if exit_guard ~= leave then
			return
		end
		if err then
			reset_failed:set(restoring)
			problem:set(err)
		else
			props.on_close()
			if resume and resume.pending and after_discard then
				after_discard()
			end
		end
	end
	if pending then
		-- A sidebar navigation during a write transferred the draft to this mount.
		pending.finish = finish
	end

	local function commit(restoring: boolean)
		if pending or navigator.save_disabled() or not navigator.loaded:peek() then
			return
		end
		local preset = snapshot()
		-- A repeated save should reveal the same role again if it was collapsed.
		invalid_role:set(nil)
		problem:set(nil)
		if not restoring then
			reset_failed:set(false)
			for _, role in roles:peek() do
				if isolation_warning(role, target) then
					invalid_role:set(role._uid)
					return
				end
			end
			if editing and navigator.preset_by_id(initial.id) and ui.json.encode(preset) == baseline then
				props.on_close()
				return
			end
			if preset.name == "" then
				problem:set("Enter a fleet name before saving.")
				return
			end
			if not editing then
				preset.id = navigator.unique_preset_id(if props.mode == "new" then preset.name else initial.id)
			end
		end
		local write = { finish = finish, restoring = restoring }
		pending = write
		local save = if restoring then navigator.remove_or_reset_preset(initial.id) else navigator.upsert_preset(preset)
		save:after(function(reply: any)
			-- The engine caps stored presets and may have truncated a newly appended one.
			local stored = false
			for _, p in reply.settings.presets do
				if p.id == preset.id then
					stored = true
					break
				end
			end
			if restoring == stored then
				write.finish(if restoring then "The engine kept the customizations. Please retry."
					else "The engine did not retain this fleet. Check the saved preset limit and try again.")
				return
			end
			write.finish(nil)
			toast.show {
				title = if restoring then "Fleet reset to default" else "Fleet saved",
				body = preset.name, tone = "success",
			}
		end, function(err: any)
			write.finish(err and err.message or "Could not save the fleet. Please try again.")
		end)
	end

	local function error_banner(at_top: boolean): Node
		return ui.show(function(): boolean
			return save_error:get() ~= nil and reset_failed:get() == at_top
		end, ds.Callout {
			title = if at_top then "Fleet not reset" else "Fleet not saved",
			body = function(): string return save_error:get() or "" end,
			tone = "danger",
		})
	end

	local function defaults(): Node
		return ds.Settings.Section {
			title = "Identity & Fleet Defaults",
			ds.Settings.Group {
				if builtin then ds.Settings.Row {
					label = "Built-in fleet",
					description = "Duplicate this preset to rename it.",
					control = ds.Badge { initial.id, mono = true, size = "md" },
				} else ds.Settings.Row {
					label = "Fleet name",
					control = ds.TextField {
						value = name, name = "Fleet name", size = "sm", w = 220,
						placeholder = "Name your fleet", disabled = saving,
					},
				},
				ds.Settings.Row {
					label = "Description",
					stacked = true,
					control = ds.TextField {
						value = description, name = "Fleet description", size = "sm", w_full = true,
						placeholder = "When to use this fleet", disabled = saving,
					},
				},
				ds.Settings.Row {
					label = "Default Execution Target",
					control = ds.Select {
						value = target, name = "Default Execution Target", size = "sm", w = 220,
						options = function(): { any } return destinations(target:get()) end,
					},
				},
				ds.Settings.Row {
					label = "Fleet Max Threads",
					control = ds.Select {
						value = threads, name = "Fleet Max Threads", size = "sm", w = 220,
						options = thread_options("Inherit global"),
					},
				},
				ds.Settings.Row {
					label = "Max Delegation Depth",
					control = ds.Select {
						value = depth, name = "Max Delegation Depth", size = "sm", w = 220,
						options = {
							{ value = 0, label = "Inherit global" },
							{ value = 1, label = "1 · Single fleet" },
							{ value = 2, label = "2 · Nested fleets" },
							{ value = 3, label = "3 · Deep nesting" },
						},
					},
				},
				ds.Settings.Row {
					label = "Worker Access",
					description = "Scouts and reviewers stay read-only.",
					control = ds.Select {
						value = access, name = "Fleet Worker Access", size = "sm", w = 220,
						options = access_options(false),
					},
				},
				ds.Settings.Row {
					label = "Require Reviewer gate",
					description = "Require approval from an independent reviewer before landing.",
					control = ds.Switch { value = reviewer, label = "Require Reviewer gate" },
				},
				ds.Settings.Row {
					label = "Cross-harness review",
					description = "When multiple allowed providers are connected, the Reviewer must use a different harness than the Implementer before landing.",
					control = ds.Switch { value = cross, label = "Cross-harness review" },
				},
			},
		}
	end

	return ui.column {
		w_full = true,
		gap = "$space.3",
		on_key = function(e): boolean
			if e.key == "Escape" and not discard:peek() and not reset:peek() then
				leave(nil)
				return true
			end
			return false
		end,
		back(),
		error_banner(true),
		ui.show(function(): boolean
			return editing and not saving() and not navigator.preset_by_id(initial.id)
		end, ds.Callout {
			title = "Fleet removed in another window",
			body = "Save to recreate this fleet with your changes, or go back to discard them.",
			tone = "warning",
		}),
		ds.Settings.Page {
			title = function(): string
				if editing then
					return if trim(name:get()) ~= "" then name:get() else "Edit fleet"
				end
				return if props.mode == "new" then "New fleet" else "Duplicate fleet"
			end,
			trail = ui.show(function(): boolean
				return builtin and navigator.is_customized_builtin(initial.id)
			end, ds.Button {
				tone = "secondary", size = "sm", disabled = navigator.save_disabled,
				on_click = function() reset:set(true) end,
				"Reset to default",
			}),
			ui.column {
				w_full = true, gap = "$space.6",
				disabled = saving,
				defaults(),
				harness_pool(pool),
				ui.column {
					id = "crew-editor-roles",
					w_full = true,
					ds.Settings.Section {
						title = "Subagent Roles & Threads",
						description = "Expand a role to set permissions, isolation and ordered fallback targets.",
						ui.each(roles, function(r: DraftRole, i: number, row: State<DraftRole>): Node
							return RoleCard {
								role_state = row, roles = roles, pool = pool,
								open = i == 1 or #r.preferred > 0,
								invalid_role = invalid_role,
								default_target = target,
							}
						end, {
							key = function(r: DraftRole): number return r._uid end,
							w_full = true, gap = "$space.2",
						}),
						AddRole { roles = roles, default_target = target },
					},
				},
			},
			ui.column {
				w_full = true, gap = "$space.3",
				error_banner(false),
				ui.row {
					w_full = true, items = "center", justify = "end", gap = "$space.2",
					ds.Button {
						tone = "ghost", disabled = saving,
						on_click = function() leave(nil) end, "Cancel",
					},
					ds.Button {
						tone = "primary", disabled = navigator.save_disabled, busy = saving,
						on_click = function() commit(false) end, "Save Fleet",
					},
				},
			},
		},
		ds.Dialog {
			open = discard,
			title = "Discard unsaved changes?",
			body = "Your changes to this fleet will be lost.",
			tone = "danger",
			cancel = "Keep editing",
			confirm = {
				label = "Discard changes",
				on_click = function()
					props.on_close()
					if after_discard then
						after_discard()
					end
				end,
			},
		},
		ds.Dialog {
			open = reset,
			title = `Reset {initial.name} to default?`,
			body = "This removes saved customizations and discards unsaved changes to this fleet.",
			tone = "danger",
			confirm = {
				label = "Reset to default", disabled = navigator.save_disabled,
				on_click = function() commit(true) end,
			},
		},
	}
end)

M.View = ui.component(function(props: Props): Node
	ui.on_cleanup(function()
		if departed() and not interrupted and not exit_guard and navigator.editor_mode:peek() then
			navigator.close_crew_editor()
		end
	end)
	local function preset(): navigator.CrewPreset?
		if props.mode ~= "edit" then
			return navigator.editor_draft:get()
		end
		return navigator.preset_by_id(props.preset_id or navigator.new_crew:peek())
	end

	-- Once mounted, Form owns the draft and decides whether a refresh can
	-- replace it. A removed preset must not unmount a dirty or resumed form.
	local opened = false
	return ui.column {
		id = "navigator-crew-editor",
		w_full = true,
		ui.presence(function(): string
			if not navigator.loaded:get() then
				return "loading"
			end
			return if opened or interrupted or preset() then "ready" else "missing"
		end, function(state: string): Node
			if state == "loading" then
				return ui.column { w_full = true, gap = "$space.3", back(), props.status() }
			end
			local initial = if interrupted then interrupted.draft else preset()
			if not initial then
				return ui.column {
					w_full = true, gap = "$space.3", back(),
					ds.Callout {
						title = "Fleet unavailable", tone = "warning",
						body = "This preset no longer exists. Return to Navigator to choose another fleet.",
					},
				}
			end
			opened = true
			return Form { initial = initial, mode = props.mode, on_close = props.on_close }
		end, { w_full = true }),
	}
end)

return M
