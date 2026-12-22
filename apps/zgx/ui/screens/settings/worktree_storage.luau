-- Storage is local to the host. Disk scans run only on explicit preview here.
local ds = require("@ds")
local host = require("@app/screens/settings/host")
local search = require("@app/screens/settings/search")
local toast = require("@ds/toast")

local M = {}
local busy = ui.state("storage_busy", false)
local sweeping = ui.state("storage_sweeping", false)
local trimming = ui.state("storage_trimming", false)
local available = ui.state("storage_available", false)
local supported = ui.state("storage_supported", false)
local compiler_available = ui.state("storage_compiler_available", false)
local enabled: State<boolean> = ui.state("storage_enabled", true)
local compiler = ui.state("storage_compiler", true)
local hibernate = ui.state("storage_hibernate", true)
local budget = ui.state("storage_budget", "30")
local idle = ui.state("storage_idle", "24")
local archive = ui.state("storage_archive", "7")
local pool_supported = ui.state("storage_pool_supported", false)
local pool_enabled: State<boolean> = ui.state("storage_pool_enabled", true)
local pool_size = ui.state("storage_pool_size", "4")
local pool_slots = ui.state("storage_pool_slots", {} :: { any })
local rows = ui.state("storage_rows", {} :: { any })
local report = ui.state("storage_report", nil :: any)
local saved = ui.state("storage_saved", nil :: any)
local failed = ui.state("storage_failed", "")

local function settings(s: any)
	saved:set(s)
	enabled:set(s.enabled == true)
	compiler:set(s.compilerCache == true)
	hibernate:set(s.hibernate == true)
	budget:set(tostring(s.budgetGb))
	idle:set(tostring(s.idleHours))
	archive:set(tostring(s.archiveDays))
	local has_pool = s.poolEnabled ~= nil
	pool_supported:set(has_pool)
	if has_pool then
		pool_enabled:set(s.poolEnabled == true)
		if s.poolSize ~= nil then
			pool_size:set(tostring(s.poolSize))
		end
	end
end

local function updating(): boolean
	return busy:get() or not available:get() or not supported:get()
end

local function size(bytes: number?): string
	if not bytes then
		return "—"
	elseif bytes >= 1000000000 then
		return string.format("%.1f GB", bytes / 1000000000)
	elseif bytes >= 1000000 then
		return string.format("%.1f MB", bytes / 1000000)
	elseif bytes > 0 then
		return string.format("%.0f KB", math.max(bytes / 1000, 1))
	end
	return "0 B"
end

local function basename(path: string?): string?
	if type(path) ~= "string" or path == "" then
		return nil
	end
	local trimmed = string.gsub(path, "[/\\]+$", "")
	return string.match(trimmed, "[^/\\]+$") or trimmed
end

local function time_ago(ms: number?): string?
	if type(ms) ~= "number" then
		return nil
	end
	local hours = math.max(0, math.floor((os.time() - ms / 1000) / 3600))
	local ago = if hours < 1 then ui.t("settings.about.ago.just_now")
		elseif hours < 24 then ui.t("settings.about.ago.hours", { n = hours })
		else ui.t("settings.about.ago.days", { n = math.floor(hours / 24) })
	return ago:get()
end

local function slot_phase_label(phase: string?): string
	if phase == "Available" then
		return ui.t("settings.storage.slot_phase.available"):get()
	elseif phase == "Leased" then
		return ui.t("settings.storage.slot_phase.leased"):get()
	elseif phase == "PendingRelease" then
		return ui.t("settings.storage.slot_phase.pending_release"):get()
	elseif phase == "Releasing" then
		return ui.t("settings.storage.slot_phase.releasing"):get()
	elseif phase == "Quarantined" then
		return ui.t("settings.storage.slot_phase.quarantined"):get()
	end
	return tostring(phase or "")
end

local function request(args: any)
	if busy:peek() then
		return
	end
	busy:set(true)
	sweeping:set(args.action == "sweepEphemeral")
	trimming:set(args.action == "trimPool")
	host.call("settings.engine", { method = "WorktreeStorage", params = args }):after(function(value: any)
		busy:set(false)
		sweeping:set(false)
		trimming:set(false)
		if not value or not value.settings then
			available:set(false)
			failed:set("outdated")
			return
		end
		failed:set("")
		available:set(true)
		supported:set(value.supported == true)
		compiler_available:set(value.compilerAvailable == true)
		settings(value.settings)
		if value.recovered then
			toast.show { title = ui.t("settings.storage.recovered", { branch = value.recovered[2] }):get(), body = value.recovered[1] }
		end
		if args.action == "sweepEphemeral" then
			local swept = if type(value.swept) == "number" then value.swept else 0
			local skipped = if type(value.skipped) == "number" then value.skipped else 0
			local reclaimed = if type(value.reclaimedBytes) == "number" then value.reclaimedBytes else 0
			local errs = if type(value.errors) == "table" and #value.errors > 0 then value.errors else nil
			local body: string? = nil
			if skipped > 0 then
				body = ui.t("settings.storage.swept_skipped", { n = skipped }):get()
			elseif errs then
				body = tostring(errs[1])
			end
			if swept > 0 then
				local tone: toast.Tone = if errs then "warning" else "success"
				toast.show {
					title = ui.t("settings.storage.swept_toast", { n = swept, size = size(reclaimed) }):get(),
					body = body,
					tone = tone,
				}
			else
				local tone: toast.Tone = if errs then "warning" else "neutral"
				toast.show {
					title = ui.t("settings.storage.swept_none"):get(),
					body = body,
					tone = tone,
				}
			end
		elseif args.action == "trimPool" then
			local trimmed = if type(value.trimmed) == "number" then value.trimmed else 0
			local reclaimed = if type(value.reclaimedBytes) == "number" then value.reclaimedBytes else 0
			if trimmed > 0 then
				toast.show {
					title = ui.t("settings.storage.trimmed_toast", { n = trimmed, size = size(reclaimed) }):get(),
					tone = "success",
				}
			else
				toast.show {
					title = ui.t("settings.storage.trimmed_none"):get(),
					tone = "neutral",
				}
			end
		elseif args.action == "resetSlot" then
			toast.show {
				title = ui.t("settings.storage.slot_reset_toast"):get(),
				tone = "success",
			}
		end
		if args.action == "preview" then
			report:set(value)
			rows:set(value.rows or {})
			local pool = value.pool
			if type(pool) == "table" and type(pool.slots) == "table" then
				pool_slots:set(pool.slots)
			else
				pool_slots:set({})
			end
		elseif args.action == "settings" then
			report:set(nil)
			rows:set({})
			pool_slots:set({})
		elseif report:peek() then
			request({ action = "preview" })
		end
	end, function(err: any)
		busy:set(false)
		sweeping:set(false)
		trimming:set(false)
		if args.action == "settings" then
			available:set(false)
			failed:set(err.message or "outdated")
			return
		end
		if saved:peek() then
			settings(saved:peek())
		end
		local err_body = if args.action == "resetSlot" and type(err) == "table" and type(err.message) == "string" and err.message ~= ""
			then err.message
			else ui.t("settings.storage.retry"):get()
		toast.show {
			title = ui.t("settings.storage.failed"):get(),
			body = err_body,
			tone = "danger",
		}
		if
			args.action == "apply"
			or args.action == "restore"
			or args.action == "recover"
			or args.action == "sweepEphemeral"
			or args.action == "trimPool"
			or args.action == "resetSlot"
		then
			request({ action = "preview" })
		end
	end)
end

function M.load()
	request({ action = "settings" })
end

local function configure()
	local payload: { [string]: any } = {
		enabled = enabled:peek(),
		budgetGb = tonumber(budget:peek()),
		idleHours = tonumber(idle:peek()),
		archiveDays = tonumber(archive:peek()),
		hibernate = hibernate:peek(),
		compilerCache = compiler:peek(),
	}
	if pool_supported:peek() then
		payload.poolEnabled = pool_enabled:peek()
		payload.poolSize = tonumber(pool_size:peek()) or 4
	end
	request({
		action = "configure",
		settings = payload,
	})
end

local function limit(name: Message, value: State<string>, choices: { number }, unit: string | Message | (number) -> string): Node
	local function options(): { any }
		local out: { any } = {}
		for _, n in choices do
			local label = if type(unit) == "function"
				then unit(n)
				elseif type(unit) == "string" then `{n} {unit}`
				else `{n} {unit:get()}`
			table.insert(out, { value = tostring(n), label = label })
		end
		return out
	end
	return ds.Select {
		name = name,
		value = value,
		options = options,
		w = 128,
		disabled = updating,
		on_change = function()
			configure()
		end,
	}
end

local function entry(_item: any, _index: number, row: State<any>): Node
	local function action_label(): string
		local action = row:get().action
		if action == "Stage" then
			return ui.t("settings.storage.stage"):get()
		elseif action == "Remove" then
			return ui.t("settings.storage.remove"):get()
		end
		return ui.t("settings.storage.clear"):get()
	end
	return ds.Settings.Row {
		label = function()
			local item = row:get()
			return item.branch or string.match(item.path, "[^/\\]+$") or item.path
		end,
		private_label = true,
		description = function()
			local item = row:get()
			if item.titles and #item.titles > 0 then
				return item.path .. "\n" .. table.concat(item.titles, "  ·  ")
			end
			return item.path
		end,
		private_description = true,
		byline = function()
			local item = row:get()
			local parts = { ui.t("settings.storage.checkout", { size = size(item.checkoutBytes) }):get() }
			if item.id then
				table.insert(parts, ui.t("settings.storage.cache", { size = size(item.bytes) }):get())
				table.insert(parts, ui.t("settings.storage.chats", { n = #(item.chats or {}) }):get())
				local ago = time_ago(item.lastUse)
				if ago then
					table.insert(parts, ago)
				end
			end
			return table.concat(parts, "  ·  ")
		end,
		detail = function()
			local item = row:get()
			if item.restore then
				return `{item.phase}  ·  {string.sub(item.head, 1, 10)}  ·  {item.reason}`
			end
			return item.reason
		end,
		stacked = true,
		control = ui.show(function()
			return row:get().id ~= nil
		end, ui.row {
			gap = "$space.2",
			flex_wrap = true,
			ds.Button {
				function()
					return if row:get().pinned then ui.t("settings.storage.unpin"):get() else ui.t("settings.storage.pin"):get()
				end,
				tone = "secondary",
				size = "sm",
				disabled = busy,
				on_click = function()
					local item = row:peek()
					request({ action = "pin", id = item.id, pinned = not item.pinned })
				end,
			},
			ui.show(function()
				return row:get().restore == true
			end, ds.Button {
				function()
					return if row:get().canRecover then ui.t("settings.storage.recover"):get() else ui.t("settings.storage.restore"):get()
				end,
				size = "sm",
				disabled = busy,
				on_click = function()
					local item = row:peek()
					request({ action = if item.canRecover then "recover" else "restore", id = item.id })
				end,
			}),
			ui.show(function()
				return row:get().token ~= nil
			end, ds.Button {
				action_label,
				size = "sm",
				tone = "secondary",
				disabled = busy,
				on_click = function()
					request({ action = "apply", token = row:peek().token })
				end,
			}),
		}),
	}
end

local function slot_entry(_item: any, _index: number, slot: State<any>): Node
	return ds.Settings.Row {
		label = function()
			local item = slot:get()
			local name = if item.index ~= nil then `slot-{item.index}` else (basename(item.path) or item.path or "slot")
			local parts = { name }
			local repo = basename(item.repo)
			if repo and repo ~= "" then
				table.insert(parts, repo)
			end
			if type(item.activeBranch) == "string" and item.activeBranch ~= "" then
				table.insert(parts, item.activeBranch)
			end
			return table.concat(parts, "  ·  ")
		end,
		private_label = true,
		description = function()
			return slot:get().path or ""
		end,
		private_description = true,
		byline = function()
			local item = slot:get()
			local parts = {
				ui.t("settings.storage.checkout", { size = size(item.checkoutBytes) }):get(),
				ui.t("settings.storage.cache", { size = size(item.bytes) }):get(),
			}
			local ago = time_ago(item.lastUse)
			if ago then
				table.insert(parts, ago)
			end
			return table.concat(parts, "  ·  ")
		end,
		detail = function()
			local item = slot:get()
			local phase = slot_phase_label(item.phase)
			if item.phase == "Quarantined" and type(item.quarantineReason) == "string" and item.quarantineReason ~= "" then
				return `{phase}  ·  {item.quarantineReason}`
			end
			return phase
		end,
		stacked = true,
		control = ui.show(function()
			local item = slot:get()
			return item.phase == "Quarantined" and item.id ~= nil
		end, ui.row {
			gap = "$space.2",
			flex_wrap = true,
			ds.Button {
				ui.t("settings.storage.reset_slot"),
				tone = "secondary",
				size = "sm",
				disabled = busy,
				on_click = function()
					local item = slot:peek()
					request({ action = "resetSlot", id = item.id })
				end,
			},
		}),
	}
end

function M.view(): Node
	local function active(): boolean
		return enabled:get() and available:get()
	end
	local function pool_visible(): boolean
		return available:get() and pool_supported:get()
	end
	local function pool_size_visible(): boolean
		return pool_visible() and pool_enabled:get()
	end
	local function has_ephemeral_sweep(): boolean
		local r = report:get()
		return r ~= nil and type(r.ephemeralSweepCount) == "number" and r.ephemeralSweepCount > 0
	end
	local function available_slot_stats(): (number, number)
		local count = 0
		local cache_bytes = 0
		for _, item in pool_slots:get() do
			if item.phase == "Available" then
				count += 1
				if type(item.bytes) == "number" then
					cache_bytes += item.bytes
				end
			end
		end
		return count, cache_bytes
	end
	local function has_pool_trim(): boolean
		local count = available_slot_stats()
		return count > 0
	end
	return ds.Settings.Section {
		title = ui.t("settings.storage.title"),
		ds.Settings.Group {
			ui.column {
				w_full = true,
				search.anchor("worktree_storage", ds.Settings.Row {
					label = ui.t("settings.storage.enable"),
					description = function()
						if failed:get() ~= "" then
							return if failed:get() == "outdated" then ui.t("settings.engine.outdated"):get() else ui.t("settings.engine.offline"):get()
						elseif available:get() and not supported:get() then
							return ui.t("settings.storage.unsupported"):get()
						end
						return ui.t("settings.storage.explain"):get()
					end,
					control = ds.Switch { value = enabled, label = ui.t("settings.storage.enable"), disabled = updating, on_change = configure },
				}),
				ds.Settings.Later(active, ds.Settings.Row {
					label = ui.t("settings.storage.budget"),
					description = ui.t("settings.storage.budget_hint"),
					control = limit(ui.t("settings.storage.budget"), budget, { 5, 10, 20, 30, 40, 80, 120, 200 }, "GB"),
				}),
				ds.Settings.Later(active, ds.Settings.Row {
					label = ui.t("settings.storage.idle"),
					description = ui.t("settings.storage.idle_hint"),
					control = limit(ui.t("settings.storage.idle"), idle, { 6, 12, 24, 48, 72, 168 }, ui.t("settings.storage.hours")),
				}),
				ds.Settings.Later(active, ds.Settings.Row {
					label = ui.t("settings.storage.compiler"),
					description = function()
						return if compiler_available:get() then ui.t("settings.storage.compiler_hint"):get() else ui.t("settings.storage.no_compiler"):get()
					end,
					control = ds.Switch {
						value = compiler,
						label = ui.t("settings.storage.compiler"),
						disabled = function()
							return updating() or (not compiler_available:get() and not compiler:get())
						end,
						on_change = configure,
					},
				}),
				ds.Settings.Later(active, ds.Settings.Row {
					label = ui.t("settings.storage.hibernate"),
					description = ui.t("settings.storage.hibernate_hint"),
					control = ds.Switch { value = hibernate, label = ui.t("settings.storage.hibernate"), disabled = updating, on_change = configure },
				}),
				ds.Settings.Later(function()
					return active() and hibernate:get()
				end, ds.Settings.Row {
					label = ui.t("settings.storage.archive"),
					control = limit(ui.t("settings.storage.archive"), archive, { 3, 7, 14, 30, 60, 90 }, ui.t("settings.storage.days")),
				}),
				ds.Settings.Later(pool_visible, ds.Settings.Row {
					label = ui.t("settings.storage.pool_enable"),
					description = ui.t("settings.storage.pool_enable_hint"),
					control = ds.Switch { value = pool_enabled, label = ui.t("settings.storage.pool_enable"), disabled = updating, on_change = configure },
				}),
				ds.Settings.Later(pool_size_visible, ds.Settings.Row {
					label = ui.t("settings.storage.pool_size"),
					description = ui.t("settings.storage.pool_size_hint"),
					control = limit(ui.t("settings.storage.pool_size"), pool_size, { 1, 2, 3, 4, 6, 8, 12, 16 }, function(n: number): string
						return ui.t("settings.storage.pool_slots_count", { n = n }):get()
					end),
				}),
			},
			ui.column {
				w_full = true,
				ds.Settings.Row {
					label = ui.t("settings.storage.usage"),
					description = function()
						local r = report:get()
						if not r then
							return ui.t("settings.storage.preview_hint"):get()
						end
						if r.totalCheckoutBytes ~= nil then
							return ui.t("settings.storage.summary_with_checkouts", {
								size = size(r.bytes),
								shared = size(r.shared),
								budget = budget:get(),
								checkouts = size(r.totalCheckoutBytes),
							}):get()
						end
						return ui.t("settings.storage.summary", { size = size(r.bytes), shared = size(r.shared), budget = budget:get() }):get()
					end,
					detail = function()
						local r = report:get()
						if not r then
							return nil
						elseif #rows:get() == 0 and #pool_slots:get() == 0 then
							return ui.t("settings.storage.empty"):get()
						elseif r.projectedBytes > r.settings.budgetGb * 1000000000 then
							return ui.t("settings.storage.over"):get()
						end
						return ui.t("settings.storage.estimate", { size = size(r.bytes - r.projectedBytes) }):get()
					end,
					control = ds.Button {
						ui.t("settings.storage.preview"),
						tone = "secondary",
						size = "sm",
						disabled = function()
							return busy:get() or not available:get()
						end,
						busy = function()
							return busy:get() and not sweeping:get() and not trimming:get()
						end,
						on_click = function()
							request({ action = "preview" })
						end,
					},
				},
				ds.Settings.Later(has_ephemeral_sweep, ds.Settings.Row {
					label = ui.t("settings.storage.sweep_ephemeral"),
					description = function()
						local r = report:get()
						local count = if r and type(r.ephemeralSweepCount) == "number" then r.ephemeralSweepCount else 0
						local bytes = if r then r.ephemeralSweepBytes else nil
						return ui.t("settings.storage.sweep_ephemeral_hint", { n = count, size = size(bytes) }):get()
					end,
					control = ds.Button {
						ui.t("settings.storage.sweep_ephemeral_action"),
						id = "settings-storage-sweep-ephemeral",
						tone = "secondary",
						size = "sm",
						disabled = function()
							return busy:get() or not available:get()
						end,
						busy = sweeping,
						on_click = function()
							request({ action = "sweepEphemeral" })
						end,
					},
				}),
				ds.Settings.Later(has_pool_trim, ds.Settings.Row {
					label = ui.t("settings.storage.trim_pool"),
					description = function()
						local count, cache_bytes = available_slot_stats()
						if cache_bytes > 0 then
							return ui.t("settings.storage.trim_pool_hint_bytes", { n = count, size = size(cache_bytes) }):get()
						end
						return ui.t("settings.storage.trim_pool_hint", { n = count }):get()
					end,
					control = ds.Button {
						ui.t("settings.storage.trim_pool_action"),
						id = "settings-storage-trim-pool",
						tone = "secondary",
						size = "sm",
						disabled = function()
							return busy:get() or not available:get()
						end,
						busy = trimming,
						on_click = function()
							request({ action = "trimPool" })
						end,
					},
				}),
			},
		},
		ui.show(function(): boolean
			return #pool_slots:get() > 0
		end, ui.column {
			id = "settings-storage-pool-slots",
			w_full = true,
			gap = "$space.2",
			pt = "$space.2",
			ui.row {
				w_full = true,
				px = ds.Settings.inset(),
				items = "center",
				ds.SectionTitle {
					ui.t("settings.storage.pool_slots_title"),
				},
			},
			ds.Settings.Each(pool_slots, slot_entry, {
				key = function(item: any)
					return item.id or item.path
				end,
			}),
		}),
		ds.Settings.Each(rows, entry, { key = function(item: any)
			return item.id or item.path
		end }),
	}
end

return M
