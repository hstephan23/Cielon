-- Settings → Navigator → Crew Editor:
-- Full inline editor for Auto Crew, built-in presets, and custom Navigator Crews.
-- Configures identity, execution/thread/depth/access defaults, allowed harness pool,
-- and per-role subagents with ordered harness/model/reasoning/target failover chains.

local ds = require("@ds")
local toast = require("@ds/toast")
local navigator = require("@account/navigator")
local chat = require("@app/screens/chat/store")

export type Props = {
	preset_id: string,
	on_close: () -> (),
}

type HarnessEntry = {
	id: string,
	label: string,
	installed: boolean?,
	connected: boolean?,
	headroom: any?,
	headroomNote: string?,
}

type ModelEntry = {
	id: string,
	label: string,
	efforts: { { value: string, label: string } },
}

type DraftTarget = {
	_uid: number,
	harness: string,
	model: string?,
	reasoning: string?,
	targetKind: "sameHost" | "cloud" | "device",
	deviceId: string?,
}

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
	xhigh = "XHigh",
	max = "Max",
	ultra = "Ultra",
	persistent = "Persistent",
	ultracode = "Ultracode",
	ultrathink = "Ultrathink",
}

local FALLBACK_REASONING: { { value: string, label: string } } = {
	{ value = "minimal", label = "Minimal" },
	{ value = "low", label = "Low" },
	{ value = "medium", label = "Medium" },
	{ value = "high", label = "High" },
	{ value = "xhigh", label = "XHigh" },
	{ value = "max", label = "Max" },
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

local function available_harnesses(): { HarnessEntry }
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
					installed = h.installed == true,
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
					if existing.connected == nil then
						existing.connected = true
					end
				else
					local entry: HarnessEntry = {
						id = h.id,
						label = if type(h.label) == "string" and h.label ~= ""
							then h.label
							else (HARNESS_LABELS[h.id] or h.id),
						installed = true,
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
			table.insert(out, { id = f.id, label = f.label })
		end
	end

	return out
end

local function models_for_harness(harness_id: string): { ModelEntry }
	local out: { ModelEntry } = {}
	local by_id: { [string]: ModelEntry } = {}

	local cat = chat.catalog:get()
	if type(cat) == "table" and type(cat.models) == "table" then
		for _, m in cat.models do
			if type(m) == "table" and m.harness == harness_id and type(m.value) == "string" then
				local raw_id = strip_harness_prefix(harness_id, m.value)
				if raw_id ~= "" and not by_id[raw_id] then
					local efforts: { { value: string, label: string } } = {}
					if type(m.efforts) == "table" then
						for _, ef in m.efforts do
							if type(ef) == "table" and type(ef.value) == "string" and ef.value ~= "" then
								local low = string.lower(ef.value)
								table.insert(efforts, {
									value = low,
									label = if type(ef.label) == "string" and ef.label ~= "" then ef.label else format_reasoning_label(low),
								})
							end
						end
					end
					local entry: ModelEntry = {
						id = raw_id,
						label = if type(m.label) == "string" and m.label ~= "" then m.label else raw_id,
						efforts = efforts,
					}
					by_id[raw_id] = entry
					table.insert(out, entry)
				end
			end
		end
	end

	local crew = navigator.crew:get()
	if type(crew) == "table" and type(crew.harnesses) == "table" then
		for _, h in crew.harnesses do
			if type(h) == "table" and h.harness == harness_id then
				if type(h.modelDetails) == "table" then
					for _, d in h.modelDetails do
						if type(d) == "table" and type(d.id) == "string" and d.id ~= "" then
							local raw_id = strip_harness_prefix(harness_id, d.id)
							local existing = by_id[raw_id]
							local efforts: { { value: string, label: string } } = {}
							if type(d.reasoningLevels) == "table" then
								for _, lvl in d.reasoningLevels do
									if type(lvl) == "string" and lvl ~= "" then
										local low = string.lower(lvl)
										table.insert(efforts, { value = low, label = format_reasoning_label(low) })
									end
								end
							end
							if existing then
								if #existing.efforts == 0 and #efforts > 0 then
									existing.efforts = efforts
								end
							else
								local entry: ModelEntry = {
									id = raw_id,
									label = if type(d.label) == "string" and d.label ~= "" then d.label else raw_id,
									efforts = efforts,
								}
								by_id[raw_id] = entry
								table.insert(out, entry)
							end
						end
					end
				elseif type(h.models) == "table" then
					for _, m_id in h.models do
						if type(m_id) == "string" and m_id ~= "" then
							local raw_id = strip_harness_prefix(harness_id, m_id)
							if not by_id[raw_id] then
								local entry: ModelEntry = { id = raw_id, label = raw_id, efforts = {} }
								by_id[raw_id] = entry
								table.insert(out, entry)
							end
						end
					end
				end
				break
			end
		end
	end

	return out
end

local function to_draft_roles(preset: navigator.CrewPreset?): { DraftRole }
	local out: { DraftRole } = {}
	if not preset or type(preset.roles) ~= "table" then
		return out
	end
	for _, r in preset.roles do
		local pref: { DraftTarget } = {}
		if type(r.preferred) == "table" then
			for _, t in r.preferred do
				local h = if type(t.harness) == "string" and t.harness ~= "" then t.harness else "claude-code"
				local raw_model = if type(t.model) == "string" and t.model ~= "" then strip_harness_prefix(h, t.model) else nil
				local reason = if type(t.reasoning) == "string" and t.reasoning ~= "" then string.lower(t.reasoning) else nil
				local tk: "sameHost" | "cloud" | "device" = "sameHost"
				local dev_id: string? = nil
				if type(t.target) == "table" then
					if t.target.kind == "cloud" then
						tk = "cloud"
					elseif t.target.kind == "device" then
						tk = "device"
						dev_id = t.target.deviceId
					end
				end
				table.insert(pref, {
					_uid = alloc_uid(),
					harness = h,
					model = raw_model,
					reasoning = reason,
					targetKind = tk,
					deviceId = dev_id,
				})
			end
		end
		table.insert(out, {
			_uid = alloc_uid(),
			role = r.role or "worker",
			description = r.description or "",
			enabled = if r.enabled == nil then true else r.enabled,
			maxThreads = r.maxThreads,
			defaultIsolation = (r.defaultIsolation or "auto") :: any,
			workerAccess = if type(r.workerAccess) == "string" and r.workerAccess ~= "" then r.workerAccess else nil,
			preferred = pref,
		})
	end
	return out
end

local function clone_strings(src: { string }?): { string }
	local out: { string } = {}
	if type(src) == "table" then
		for _, v in src do
			if type(v) == "string" and v ~= "" then
				table.insert(out, v)
			end
		end
	end
	return out
end

local function has_string(list: { string }, item: string): boolean
	for _, v in list do
		if v == item then
			return true
		end
	end
	return false
end

local function clone_target(t: DraftTarget): DraftTarget
	return {
		_uid = t._uid,
		harness = t.harness,
		model = t.model,
		reasoning = t.reasoning,
		targetKind = t.targetKind,
		deviceId = t.deviceId,
	}
end

local function clone_role(r: DraftRole): DraftRole
	local pref: { DraftTarget } = {}
	for _, t in r.preferred do
		table.insert(pref, clone_target(t))
	end
	return {
		_uid = r._uid,
		role = r.role,
		description = r.description,
		enabled = r.enabled,
		maxThreads = r.maxThreads,
		defaultIsolation = r.defaultIsolation,
		workerAccess = r.workerAccess,
		preferred = pref,
	}
end

type TargetRowProps = {
	index: number,
	total: number,
	target: DraftTarget,
	on_update: (next_t: DraftTarget) -> (),
	on_move: (delta: number) -> (),
	on_remove: () -> (),
}

local TargetRow = ui.component(function(props: TargetRowProps): Node
	local t0 = props.target
	local harness_state = ui.use_state(t0.harness)
	local model_state = ui.use_state(t0.model or "")
	local reasoning_state = ui.use_state(t0.reasoning or "")
	local target_val = if t0.targetKind == "device" and t0.deviceId
		then `device:{t0.deviceId}`
		else t0.targetKind
	local exec_state = ui.use_state(target_val)

	local function emit(harness: string, model_s: string, reason_s: string, exec_s: string)
		local tk: "sameHost" | "cloud" | "device" = "sameHost"
		local dev_id: string? = nil
		if exec_s == "cloud" then
			tk = "cloud"
		elseif string.sub(exec_s, 1, 7) == "device:" then
			tk = "device"
			dev_id = string.sub(exec_s, 8)
		end
		local clean_model: string? = if model_s ~= "" then strip_harness_prefix(harness, model_s) else nil
		local clean_reason: string? = if reason_s ~= "" then string.lower(reason_s) else nil
		props.on_update({
			_uid = t0._uid,
			harness = harness,
			model = clean_model,
			reasoning = clean_reason,
			targetKind = tk,
			deviceId = dev_id,
		})
	end

	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		flex_wrap = true,
		p = "$space.2",
		rounded = "$radius.md",
		bg = "$surface.raised",
		border = 1,
		border_color = "$border.subtle",
		ds.Badge {
			if props.index == 1 then "#1 Primary" else `#{props.index} Fallback`,
			tone = if props.index == 1 then "accent" else "neutral",
			size = "sm",
		},
		ds.Dropdown {
			value = harness_state :: any,
			items = function(): { any }
				local list = available_harnesses()
				local items: { any } = {}
				local cur = harness_state:get()
				local seen_cur = false
				for _, h in list do
					if h.id == cur then
						seen_cur = true
					end
					table.insert(items, {
						value = h.id,
						label = h.label,
						description = if h.headroomNote and h.headroomNote ~= ""
							then h.headroomNote
							elseif h.connected == true then "Connected"
							else nil,
					})
				end
				if type(cur) == "string" and cur ~= "" and not seen_cur then
					table.insert(items, { value = cur, label = HARNESS_LABELS[cur] or cur })
				end
				return items
			end,
			on_choose = function(next_h: string)
				model_state:set("")
				reasoning_state:set("")
				emit(next_h, "", "", exec_state:peek())
			end,
		},
		ds.Dropdown {
			value = model_state :: any,
			items = function(): { any }
				local h = harness_state:get()
				local models = models_for_harness(h)
				local items: { any } = {
					{ value = "", label = "Harness default" },
				}
				local cur = model_state:get() or ""
				local seen_cur = cur == ""
				for _, m in models do
					if m.id == cur then
						seen_cur = true
					end
					table.insert(items, { value = m.id, label = m.label })
				end
				if cur ~= "" and not seen_cur then
					table.insert(items, { value = cur, label = cur })
				end
				return items
			end,
			on_choose = function(next_m: string)
				emit(harness_state:peek(), next_m, reasoning_state:peek(), exec_state:peek())
			end,
		},
		ds.Dropdown {
			value = reasoning_state :: any,
			items = function(): { any }
				local h = harness_state:get()
				local m_id = model_state:get() or ""
				local items: { any } = {
					{ value = "", label = "Reasoning: Auto" },
				}
				local found_efforts: { { value: string, label: string } }? = nil
				if m_id ~= "" then
					for _, m in models_for_harness(h) do
						if m.id == m_id and #m.efforts > 0 then
							found_efforts = m.efforts
							break
						end
					end
				end
				local source = found_efforts or FALLBACK_REASONING
				local cur = reasoning_state:get() or ""
				local seen_cur = cur == ""
				for _, ef in source do
					if ef.value == cur then
						seen_cur = true
					end
					table.insert(items, { value = ef.value, label = ef.label })
				end
				if cur ~= "" and not seen_cur then
					table.insert(items, { value = cur, label = format_reasoning_label(cur) })
				end
				return items
			end,
			on_choose = function(next_r: string)
				emit(harness_state:peek(), model_state:peek(), next_r, exec_state:peek())
			end,
		},
		ds.Dropdown {
			value = exec_state :: any,
			items = function(): { any }
				local items: { any } = {
					{ value = "sameHost", label = "Local" },
					{ value = "cloud", label = "Cloud" },
				}
				local cur = exec_state:get() or "sameHost"
				if string.sub(cur, 1, 7) == "device:" then
					table.insert(items, { value = cur, label = `Device: {string.sub(cur, 8)}` })
				end
				return items
			end,
			on_choose = function(next_e: string)
				emit(harness_state:peek(), model_state:peek(), reasoning_state:peek(), next_e)
			end,
		},
		ui.row {
			items = "center",
			gap = "$space.1",
			ml = "auto" :: any,
			ds.Button {
				tone = "ghost",
				size = "xs",
				icon = true,
				disabled = props.index <= 1,
				tooltip = "Move up",
				on_click = function()
					props.on_move(-1)
				end,
				ds.Icon { name = "alt-arrow-up", size = 12 },
			},
			ds.Button {
				tone = "ghost",
				size = "xs",
				icon = true,
				disabled = props.index >= props.total,
				tooltip = "Move down",
				on_click = function()
					props.on_move(1)
				end,
				ds.Icon { name = "alt-arrow-down", size = 12 },
			},
			ds.Button {
				tone = "ghost",
				size = "xs",
				icon = true,
				tooltip = "Remove target",
				on_click = props.on_remove,
				ds.Icon { name = "close", size = 12 },
			},
		},
	}
end)

type RoleCardProps = {
	role_state: State<DraftRole>,
	default_target_kind: () -> ("sameHost" | "cloud" | "device"),
	on_mutate: (uid: number, fn: (DraftRole) -> ()) -> (),
	on_remove: (uid: number) -> (),
}

local RoleCard = ui.component(function(props: RoleCardProps): Node
	local initial = props.role_state:peek()
	local uid = initial._uid
	local enabled_state = ui.use_state(initial.enabled)
	local threads_state = ui.use_state(if type(initial.maxThreads) == "number" and initial.maxThreads > 0 then tostring(initial.maxThreads) else "0")
	local iso_state = ui.use_state(initial.defaultIsolation :: string)
	local access_state = ui.use_state(initial.workerAccess or "")
	local desc_state = ui.use_state(initial.description)

	ui.effect(function()
		local r = props.role_state:get()
		if not r then
			return
		end
		if enabled_state:peek() ~= r.enabled then
			enabled_state:set(r.enabled)
		end
		local ts = if type(r.maxThreads) == "number" and r.maxThreads > 0 then tostring(r.maxThreads) else "0"
		if threads_state:peek() ~= ts then
			threads_state:set(ts)
		end
		if iso_state:peek() ~= r.defaultIsolation then
			iso_state:set(r.defaultIsolation)
		end
		local wa = r.workerAccess or ""
		if access_state:peek() ~= wa then
			access_state:set(wa)
		end
		if desc_state:peek() ~= r.description then
			desc_state:set(r.description)
		end
	end)

	ui.effect(function()
		local txt = desc_state:get()
		local cur = props.role_state:peek()
		if cur and cur.description ~= txt then
			props.on_mutate(uid, function(r: DraftRole)
				r.description = txt
			end)
		end
	end)

	local function add_target()
		props.on_mutate(uid, function(r: DraftRole)
			local pool = available_harnesses()
			local chosen = if #pool > 0 then pool[1].id else "claude-code"
			for _, h in pool do
				local used = false
				for _, existing in r.preferred do
					if existing.harness == h.id then
						used = true
						break
					end
				end
				if not used then
					chosen = h.id
					break
				end
			end
			table.insert(r.preferred, {
				_uid = alloc_uid(),
				harness = chosen,
				model = nil,
				reasoning = nil,
				targetKind = props.default_target_kind(),
				deviceId = nil,
			})
		end)
	end

	return ui.column {
		id = `crew-role-{initial.role}`,
		w_full = true,
		gap = "$space.3",
		p = "$space.3",
		rounded = "$radius.lg",
		bg = "$surface.base",
		border = 1,
		border_color = "$border.subtle",
		-- Header row: role badge, enabled switch, max threads, isolation, remove
		ui.row {
			w_full = true,
			items = "center",
			justify = "between",
			gap = "$space.2",
			flex_wrap = true,
			ui.row {
				items = "center",
				gap = "$space.2",
				ds.Badge {
					function(): string
						local r = props.role_state:get()
						return if r then r.role else ""
					end,
					tone = "accent",
					size = "md",
				},
				ui.row {
					items = "center",
					gap = "$space.1",
					ui.text {
						"Enabled",
						literal = true,
						text_size = "$font.size.xs",
						color = "$text.secondary",
					},
					ds.Switch {
						value = enabled_state,
						on_change = function(on: boolean)
							props.on_mutate(uid, function(r: DraftRole)
								r.enabled = on
							end)
						end,
					},
				},
			},
			ui.row {
				items = "center",
				gap = "$space.2",
				flex_wrap = true,
				ds.Dropdown {
					value = threads_state :: any,
					items = {
						{ value = "0", label = "Shared cap" },
						{ value = "1", label = "1 thread" },
						{ value = "2", label = "2 threads" },
						{ value = "3", label = "3 threads" },
						{ value = "4", label = "4 threads" },
						{ value = "6", label = "6 threads" },
						{ value = "8", label = "8 threads" },
					},
					on_choose = function(v: string)
						local n = tonumber(v)
						props.on_mutate(uid, function(r: DraftRole)
							r.maxThreads = if n and n > 0 then n else nil
						end)
					end,
				},
				ds.Dropdown {
					value = iso_state :: any,
					items = {
						{ value = "auto", label = "Auto" },
						{ value = "shared", label = "Shared checkout" },
						{ value = "worktree", label = "Isolated worktree" },
						{ value = "cloud", label = "Cloud sandbox" },
					},
					on_choose = function(v: string)
						props.on_mutate(uid, function(r: DraftRole)
							r.defaultIsolation = v :: any
						end)
					end,
				},
				ds.Dropdown {
					value = access_state :: any,
					items = {
						{ value = "", label = "Access: Follow Crew" },
						{ value = "inherit", label = "Access: Match Navigator" },
						{ value = "supervised", label = "Access: Supervised" },
						{ value = "auto-accept-edits", label = "Access: Auto-accept edits" },
						{ value = "auto", label = "Access: Auto" },
						{ value = "full-access", label = "Access: Full access" },
					},
					on_choose = function(v: string)
						props.on_mutate(uid, function(r: DraftRole)
							r.workerAccess = if v ~= "" then v else nil
						end)
					end,
				},
				ds.Button {
					tone = "ghost",
					size = "xs",
					on_click = function()
						props.on_remove(uid)
					end,
					"Remove",
				},
			},
		},
		-- Role description
		ds.TextField {
			value = desc_state,
			size = "sm",
			placeholder = "Describe this subagent role and its responsibilities",
			w_full = true,
		},
		-- Routing & Failover Chain
		ui.column {
			w_full = true,
			gap = "$space.2",
			ui.row {
				w_full = true,
				items = "center",
				justify = "between",
				gap = "$space.2",
				ui.text {
					"Routing & failover chain",
					literal = true,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
			},
			ui.presence(function(): string
				local r = props.role_state:get()
				if not r or #r.preferred == 0 then
					return "empty"
				end
				local keys: { string } = {}
				for i, t in r.preferred do
					table.insert(keys, `{i}:{t._uid}`)
				end
				return table.concat(keys, ",")
			end, function(sig: string): Node
				local r = props.role_state:peek()
				if sig == "empty" or not r or #r.preferred == 0 then
					return ui.row {
						w_full = true,
						items = "center",
						justify = "between",
						gap = "$space.2",
						flex_wrap = true,
						px = "$space.2",
						py = "$space.2",
						rounded = "$radius.md",
						bg = "$surface.raised",
						ui.text {
							"Auto — dynamically picks from allowed connected harnesses with healthy headroom",
							literal = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
							wrap = true,
							grow = 1,
							min_w = 180,
						},
						ds.Button {
							tone = "secondary",
							size = "xs",
							on_click = add_target,
							"+ Pin harness & model",
						},
					}
				end
				local rows: { Node } = {}
				local total = #r.preferred
				for idx, target in r.preferred do
					local target_uid = target._uid
					table.insert(rows, TargetRow {
						index = idx,
						total = total,
						target = target,
						on_update = function(next_t: DraftTarget)
							props.on_mutate(uid, function(dr: DraftRole)
								for j, item in dr.preferred do
									if item._uid == target_uid then
										dr.preferred[j] = next_t
										break
									end
								end
							end)
						end,
						on_move = function(delta: number)
							props.on_mutate(uid, function(dr: DraftRole)
								for j, item in dr.preferred do
									if item._uid == target_uid then
										local dest = j + delta
										if dest >= 1 and dest <= #dr.preferred then
											dr.preferred[j], dr.preferred[dest] = dr.preferred[dest], dr.preferred[j]
										end
										break
									end
								end
							end)
						end,
						on_remove = function()
							props.on_mutate(uid, function(dr: DraftRole)
								for j, item in dr.preferred do
									if item._uid == target_uid then
										table.remove(dr.preferred, j)
										break
									end
								end
							end)
						end,
					})
				end
				return ui.column {
					w_full = true,
					gap = "$space.2",
					table.unpack(rows),
					ui.row {
						w_full = true,
						items = "center",
						justify = "start",
						ds.Button {
							tone = "ghost",
							size = "xs",
							on_click = add_target,
							"+ Add fallback",
						},
					},
				}
			end, { w_full = true }),
		},
	}
end)

local CrewEditor = ui.component(function(props: Props): Node
	local preset_id = props.preset_id
	local is_builtin = navigator.is_builtin_id(preset_id)
	local initial = navigator.preset_by_id(preset_id) or {
		id = preset_id,
		name = preset_id,
		scope = if is_builtin then "builtin" else "profileLocal",
		description = "",
		requireReviewer = false,
		crossHarnessReview = true,
		allowHarnesses = {},
		denyHarnesses = {},
		defaultTarget = { kind = "sameHost" },
		roles = {},
	}

	local name_state = ui.use_state(initial.name or preset_id)
	local desc_state = ui.use_state(initial.description or "")
	local initial_device_id = ui.use_state(
		if type(initial.defaultTarget) == "table" and initial.defaultTarget.kind == "device"
			then initial.defaultTarget.deviceId
			else nil :: string?
	)
	local target_kind = ui.use_state(
		if type(initial.defaultTarget) == "table" and initial.defaultTarget.kind == "cloud" then "cloud"
		elseif type(initial.defaultTarget) == "table" and initial.defaultTarget.kind == "device" then "device"
		else "sameHost"
	)
	local max_threads = ui.use_state(
		if type(initial.maxConcurrentWorkers) == "number" and initial.maxConcurrentWorkers > 0
			then tostring(initial.maxConcurrentWorkers)
			else "0"
	)
	local max_depth = ui.use_state(
		if type(initial.maxDepth) == "number" and initial.maxDepth > 0
			then tostring(initial.maxDepth)
			else "0"
	)
	local worker_access = ui.use_state(
		if type(initial.workerAccess) == "string" and initial.workerAccess ~= "" then initial.workerAccess else ""
	)
	local require_reviewer = ui.use_state(initial.requireReviewer == true)
	local cross_harness_review = ui.use_state(initial.crossHarnessReview ~= false)
	local allow_harnesses = ui.use_state(clone_strings(initial.allowHarnesses))
	local deny_harnesses = ui.use_state(clone_strings(initial.denyHarnesses))
	local roles_state = ui.use_state(to_draft_roles(initial))
	local custom_role_input = ui.use_state("")

	local function reload_from_preset(p: navigator.CrewPreset?)
		if not p then
			return
		end
		name_state:set(p.name or preset_id)
		desc_state:set(p.description or "")
		local dev_id = if type(p.defaultTarget) == "table" and p.defaultTarget.kind == "device"
			then p.defaultTarget.deviceId
			else nil
		initial_device_id:set(dev_id)
		target_kind:set(
			if type(p.defaultTarget) == "table" and p.defaultTarget.kind == "cloud" then "cloud"
			elseif type(p.defaultTarget) == "table" and p.defaultTarget.kind == "device" then "device"
			else "sameHost"
		)
		max_threads:set(
			if type(p.maxConcurrentWorkers) == "number" and p.maxConcurrentWorkers > 0
				then tostring(p.maxConcurrentWorkers)
				else "0"
		)
		max_depth:set(if type(p.maxDepth) == "number" and p.maxDepth > 0 then tostring(p.maxDepth) else "0")
		worker_access:set(if type(p.workerAccess) == "string" and p.workerAccess ~= "" then p.workerAccess else "")
		require_reviewer:set(p.requireReviewer == true)
		cross_harness_review:set(p.crossHarnessReview ~= false)
		allow_harnesses:set(clone_strings(p.allowHarnesses))
		deny_harnesses:set(clone_strings(p.denyHarnesses))
		roles_state:set(to_draft_roles(p))
	end

	local function mutate_role(uid: number, fn: (DraftRole) -> ())
		local next_roles: { DraftRole } = {}
		for _, r in roles_state:peek() do
			local copy = clone_role(r)
			if copy._uid == uid then
				fn(copy)
			end
			table.insert(next_roles, copy)
		end
		roles_state:set(next_roles)
	end

	local function remove_role(uid: number)
		local next_roles: { DraftRole } = {}
		for _, r in roles_state:peek() do
			if r._uid ~= uid then
				table.insert(next_roles, clone_role(r))
			end
		end
		roles_state:set(next_roles)
	end

	local function add_role(role_name: string, description: string?, isolation: ("auto" | "shared" | "worktree" | "cloud" | "remote")?)
		local clean = string.lower(string.gsub(trim(role_name), "%s+", "-"))
		if clean == "" then
			return
		end
		local next_roles: { DraftRole } = {}
		for _, r in roles_state:peek() do
			if string.lower(r.role) == clean then
				toast.show { title = "Role already exists", body = clean, tone = "warning" }
				return
			end
			table.insert(next_roles, clone_role(r))
		end
		local iso = isolation or (if target_kind:peek() == "cloud" then "cloud" else "auto")
		table.insert(next_roles, {
			_uid = alloc_uid(),
			role = clean,
			description = description or "",
			enabled = true,
			maxThreads = nil,
			defaultIsolation = iso :: any,
			workerAccess = nil,
			preferred = {},
		})
		roles_state:set(next_roles)
	end

	local function toggle_harness(harness_id: string)
		local cur = clone_strings(allow_harnesses:peek())
		local found_idx: number? = nil
		for i, id in cur do
			if id == harness_id then
				found_idx = i
				break
			end
		end
		if found_idx then
			table.remove(cur, found_idx)
		else
			table.insert(cur, harness_id)
		end
		allow_harnesses:set(cur)
		-- Ensure an explicitly allowed harness is never simultaneously denied.
		local deny = clone_strings(deny_harnesses:peek())
		local kept_deny: { string } = {}
		for _, d in deny do
			if not has_string(cur, d) then
				table.insert(kept_deny, d)
			end
		end
		deny_harnesses:set(kept_deny)
	end

	local function save_crew()
		local final_name = if is_builtin then (initial.name or preset_id) else trim(name_state:peek())
		if final_name == "" then
			final_name = initial.name or preset_id
		end

		local out_roles: { navigator.CrewRoleSpec } = {}
		for _, r in roles_state:peek() do
			local out_pref: { navigator.AgentTarget } = {}
			for _, t in r.preferred do
				local clean_model = if type(t.model) == "string" and t.model ~= ""
					then strip_harness_prefix(t.harness, t.model)
					else nil
				local clean_reason = if type(t.reasoning) == "string" and t.reasoning ~= ""
					then string.lower(t.reasoning)
					else nil
				local exec: navigator.ExecutionTarget = if t.targetKind == "cloud"
					then { kind = "cloud" }
					elseif t.targetKind == "device" and t.deviceId
					then { kind = "device", deviceId = t.deviceId }
					else { kind = "sameHost" }
				table.insert(out_pref, {
					harness = t.harness,
					model = clean_model,
					reasoning = clean_reason,
					target = exec,
				})
			end
			table.insert(out_roles, {
				role = r.role,
				description = trim(r.description),
				preferred = out_pref,
				defaultIsolation = r.defaultIsolation,
				maxThreads = r.maxThreads,
				enabled = r.enabled,
				workerAccess = if type(r.workerAccess) == "string" and r.workerAccess ~= "" then r.workerAccess else nil,
			})
		end

		local threads_n = tonumber(max_threads:peek())
		local depth_n = tonumber(max_depth:peek())
		local access_v = trim(worker_access:peek())
		local tk = target_kind:peek()
		local dev_id = initial_device_id:peek()
		local exec_target: navigator.ExecutionTarget = if tk == "cloud"
			then { kind = "cloud" }
			elseif tk == "device" and type(dev_id) == "string" and dev_id ~= ""
			then { kind = "device", deviceId = dev_id }
			else { kind = "sameHost" }

		local payload: navigator.CrewPreset = {
			id = preset_id,
			name = final_name,
			scope = if is_builtin then "builtin" else (initial.scope or "profileLocal"),
			description = trim(desc_state:peek()),
			defaultNavigator = initial.defaultNavigator,
			roles = out_roles,
			requireReviewer = require_reviewer:peek(),
			crossHarnessReview = cross_harness_review:peek(),
			allowHarnesses = clone_strings(allow_harnesses:peek()),
			denyHarnesses = clone_strings(deny_harnesses:peek()),
			defaultTarget = exec_target,
			maxConcurrentWorkers = if threads_n and threads_n > 0 then threads_n else nil,
			maxDepth = if depth_n and depth_n > 0 then depth_n else nil,
			workerAccess = if access_v ~= "" then access_v else nil,
		}

		navigator.upsert_preset(payload):after(function()
			toast.show { title = "Crew saved", body = payload.name, tone = "success" }
		end, function(err: any)
			toast.show {
				title = "Could not save crew",
				body = err and err.message or "Engine error",
				tone = "danger",
			}
		end)
		props.on_close()
	end

	return ui.column {
		id = "navigator-crew-editor",
		w_full = true,
		gap = "$space.5",
		p = "$space.4",
		rounded = "$radius.xl",
		bg = "$surface.raised",
		border = 1,
		border_color = "$border",
		-- a) Header bar
		ui.row {
			w_full = true,
			items = "center",
			justify = "between",
			gap = "$space.2",
			flex_wrap = true,
			ui.row {
				items = "center",
				gap = "$space.2",
				ds.Icon { name = "tuning", size = 16, color = "$accent" },
				ui.text {
					function(): string
						local n = trim(name_state:get())
						return if n ~= "" then n else preset_id
					end,
					literal = true,
					text_size = "$font.size.lg",
					weight = "$font.weight.semibold",
					color = "$text.primary",
				},
				ui.presence(function(): string
					if is_builtin then
						return if navigator.is_customized_builtin(preset_id) then "customized" else "builtin"
					end
					return "custom"
				end, function(kind: string): Node
					if kind == "customized" then
						return ds.Badge { "Built-in · Customized", tone = "accent", size = "sm" }
					elseif kind == "builtin" then
						return ds.Badge { "Built-in", tone = "info", size = "sm" }
					end
					return ds.Badge { "Custom", tone = "neutral", size = "sm" }
				end),
			},
			ui.row {
				items = "center",
				gap = "$space.2",
				ui.show(function(): boolean
					return navigator.is_customized_builtin(preset_id)
				end, function(): Node
					return ds.Button {
						tone = "secondary",
						size = "xs",
						on_click = function()
							navigator.remove_or_reset_preset(preset_id):after(function()
								toast.show { title = "Crew reset to default", body = initial.name or preset_id, tone = "success" }
							end, function() end)
							reload_from_preset(navigator.preset_by_id(preset_id))
						end,
						"Reset to default",
					}
				end),
				ds.Button {
					tone = "ghost",
					size = "xs",
					on_click = props.on_close,
					"Close",
				},
			},
		},

		-- b) Identity & Crew Defaults
		ds.Settings.Section {
			title = "Identity & Crew Defaults",
			ds.Settings.Group {
				if is_builtin
					then ds.Settings.Row {
						label = "Built-in ID",
						description = "Built-in crew names are fixed. Duplicate this crew to create a renamed variant.",
						control = ds.Badge {
							preset_id,
							tone = "neutral",
							size = "md",
							mono = true,
						},
					}
					else ds.Settings.Row {
						label = "Crew name",
						stacked = true,
						control = ds.TextField {
							value = name_state,
							placeholder = "Crew name",
							w_full = true,
						},
					},
				ds.Settings.Row {
					label = "Description",
					stacked = true,
					control = ds.TextField {
						value = desc_state,
						placeholder = "How this crew routes work, balances harnesses, and reviews changes",
						w_full = true,
					},
				},
				ds.Settings.Row {
					label = "Default Execution Target",
					description = "Where subagents run by default unless overridden per role.",
					control = ds.Dropdown {
						value = target_kind :: any,
						items = function(): { any }
							local out: { any } = {
								{ value = "sameHost", label = "Local host" },
								{ value = "cloud", label = "Cloud" },
							}
							local dev = initial_device_id:get()
							if type(dev) == "string" and dev ~= "" then
								local short_id = if #dev > 12 then string.sub(dev, 1, 12) else dev
								table.insert(out, { value = "device", label = `Pinned device ({short_id})` })
							end
							return out
						end,
					},
				},
				ds.Settings.Row {
					label = "Crew Max Threads",
					description = "Maximum simultaneous active workers for this crew.",
					control = ds.Dropdown {
						value = max_threads :: any,
						items = {
							{ value = "0", label = "Inherit global" },
							{ value = "1", label = "1 thread" },
							{ value = "2", label = "2 threads" },
							{ value = "4", label = "4 threads" },
							{ value = "6", label = "6 threads" },
							{ value = "8", label = "8 threads" },
							{ value = "12", label = "12 threads" },
						},
					},
				},
				ds.Settings.Row {
					label = "Max Delegation Depth",
					description = "Controls whether workers stay flat or can spawn sub-Navigators.",
					control = ds.Dropdown {
						value = max_depth :: any,
						items = {
							{ value = "0", label = "Inherit global" },
							{ value = "1", label = "1 — Flat star" },
							{ value = "2", label = "2 — Sub-Navigators" },
							{ value = "3", label = "3 — Deep nested" },
						},
					},
				},
				ds.Settings.Row {
					label = "Worker Access",
					description = "Permission policy for worker chats spawned by this crew (scouts and reviewers always stay read-only).",
					control = ds.Dropdown {
						value = worker_access :: any,
						items = {
							{ value = "", label = "Inherit global default" },
							{ value = "inherit", label = "Match Navigator (live Access pill)" },
							{ value = "supervised", label = "Supervised" },
							{ value = "auto-accept-edits", label = "Auto-accept edits" },
							{ value = "auto", label = "Auto" },
							{ value = "full-access", label = "Full access" },
						},
					},
				},
				ds.Settings.Row {
					label = "Require Reviewer gate",
					description = "Require an independent read-only Reviewer verdict before auto-landing changes.",
					control = ds.Switch {
						value = require_reviewer,
					},
				},
				ds.Settings.Row {
					label = "Cross-harness review",
					description = "Prefer a different harness for the Reviewer than the Implementer.",
					control = ds.Switch {
						value = cross_harness_review,
					},
				},
			},
		},

		-- c) Allowed Harnesses (Crew Pool)
		ds.Settings.Section {
			title = "Allowed Harnesses",
			description = "Choose which harnesses participate in this crew's automatic routing pool.",
			ds.Settings.Group {
				ds.Settings.Row {
					label = "Crew harness pool",
					description = "Leave on All connected (Auto) for dynamic headroom balancing, or toggle specific harnesses.",
					stacked = true,
					control = ui.presence(function(): string
						local list = available_harnesses()
						local parts: { string } = {}
						for _, h in list do
							table.insert(parts, `{h.id}:{if h.connected then "1" else "0"}:{h.headroomNote or ""}`)
						end
						return table.concat(parts, "|")
					end, function(): Node
						local list = available_harnesses()
						local buttons: { Node } = {
							ds.Button {
								size = "xs",
								tone = function(): any
									return if #allow_harnesses:get() == 0 then "primary" else "secondary"
								end :: any,
								on_click = function()
									allow_harnesses:set({})
									deny_harnesses:set({})
								end,
								"All connected (Auto)",
							},
						}
						for _, h in list do
							local hid = h.id
							local status_note = if h.headroomNote and h.headroomNote ~= ""
								then h.headroomNote
								elseif h.connected == true then "Connected"
								elseif h.installed == true then "Installed"
								else nil
							table.insert(buttons, ds.Button {
								size = "xs",
								tone = function(): any
									return if has_string(allow_harnesses:get(), hid) then "primary" else "secondary"
								end :: any,
								tooltip = status_note,
								on_click = function()
									toggle_harness(hid)
								end,
								ui.row {
									items = "center",
									gap = "$space.1",
									if h.connected == true
										then ds.Dot { tone = "success", size = 6 }
										else nil,
									ui.text {
										h.label,
										literal = true,
										text_size = "$font.size.xs",
									},
									if h.headroomNote and h.headroomNote ~= ""
										then ui.text {
											`· {h.headroomNote}`,
											literal = true,
											text_size = "$font.size.xs",
											color = "$text.tertiary",
										}
										else nil,
								},
							})
						end
						return ui.row {
							w_full = true,
							gap = "$space.2",
							flex_wrap = true,
							items = "center",
							table.unpack(buttons),
						}
					end, { w_full = true }),
				},
			},
		},

		-- d) Subagent Roles & Threads
		ui.column {
			id = "crew-editor-roles",
			w_full = true,
			gap = "$space.3",
			ds.Settings.Section {
				title = "Subagent Roles & Threads",
				description = "Configure per-role concurrency caps, workspace isolation, and ordered harness/model failover chains.",
				ui.column {
					w_full = true,
					gap = "$space.3",
					ui.each(roles_state, function(_r: DraftRole, _i: number, role_now: State<DraftRole>): Node
						return RoleCard {
							role_state = role_now,
							default_target_kind = function(): "sameHost" | "cloud" | "device"
								return if target_kind:peek() == "cloud" then "cloud" else "sameHost"
							end,
							on_mutate = mutate_role,
							on_remove = remove_role,
						}
					end, {
						key = function(r: DraftRole): number
							return r._uid
						end,
						w_full = true,
						gap = "$space.3",
					}),
					-- Add Role bar: quick-add chips for missing standard roles + custom role input
					ui.column {
						w_full = true,
						gap = "$space.2",
						p = "$space.3",
						rounded = "$radius.lg",
						bg = "$surface.base",
						border = 1,
						border_color = "$border.subtle",
						ui.presence(function(): string
							local present: { [string]: boolean } = {}
							for _, r in roles_state:get() do
								present[string.lower(r.role)] = true
							end
							local missing: { string } = {}
							for _, sr in STANDARD_ROLES do
								if not present[sr.role] then
									table.insert(missing, sr.role)
								end
							end
							return table.concat(missing, ",")
						end, function(sig: string): Node
							if sig == "" then
								return ui.div {}
							end
							local present: { [string]: boolean } = {}
							for _, r in roles_state:peek() do
								present[string.lower(r.role)] = true
							end
							local chips: { Node } = {}
							for _, sr in STANDARD_ROLES do
								if not present[sr.role] then
									table.insert(chips, ds.Button {
										tone = "secondary",
										size = "xs",
										on_click = function()
											add_role(sr.role, sr.description, sr.defaultIsolation)
										end,
										`+ {sr.role}`,
									})
								end
							end
							return ui.row {
								w_full = true,
								items = "center",
								gap = "$space.2",
								flex_wrap = true,
								ui.text {
									"Quick add:",
									literal = true,
									text_size = "$font.size.xs",
									color = "$text.tertiary",
								},
								table.unpack(chips),
							}
						end, { w_full = true }),
						ui.row {
							w_full = true,
							items = "center",
							gap = "$space.2",
							ds.TextField {
								value = custom_role_input,
								size = "sm",
								placeholder = "Custom role name (e.g. docs, security, benchmark)",
								grow = 1,
								on_commit = function(txt: string)
									if trim(txt) ~= "" then
										add_role(txt)
										custom_role_input:set("")
									end
								end,
							},
							ds.Button {
								tone = "secondary",
								size = "sm",
								on_click = function()
									local txt = trim(custom_role_input:peek())
									if txt ~= "" then
										add_role(txt)
										custom_role_input:set("")
									end
								end,
								"Add role",
							},
						},
					},
				},
			},
		},

		-- e) Save / Cancel footer
		ui.row {
			w_full = true,
			items = "center",
			justify = "end",
			gap = "$space.2",
			pt = "$space.2",
			ds.Button {
				tone = "ghost",
				size = "sm",
				on_click = props.on_close,
				"Cancel",
			},
			ds.Button {
				tone = "primary",
				size = "sm",
				on_click = save_crew,
				"Save Crew",
			},
		},
	}
end)

return CrewEditor
