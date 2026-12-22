-- Storage is local to the host. Disk scans run only on explicit preview here.
local ds = require("@ds")
local host = require("@app/screens/settings/host")
local search = require("@app/screens/settings/search")
local toast = require("@ds/toast")

local M = {}
local busy = ui.state("storage_busy", false)
local sweeping = ui.state("storage_sweeping", false)
local available = ui.state("storage_available", false)
local supported = ui.state("storage_supported", false)
local compiler_available = ui.state("storage_compiler_available", false)
local enabled: State<boolean> = ui.state("storage_enabled", true)
local compiler = ui.state("storage_compiler", true)
local hibernate = ui.state("storage_hibernate", true)
local budget = ui.state("storage_budget", "30")
local idle = ui.state("storage_idle", "24")
local archive = ui.state("storage_archive", "7")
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

local function request(args: any)
	if busy:peek() then
		return
	end
	busy:set(true)
	sweeping:set(args.action == "sweepEphemeral")
	host.call("settings.engine", { method = "WorktreeStorage", params = args }):after(function(value: any)
		busy:set(false)
		sweeping:set(false)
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
		end
		if args.action == "preview" then
			report:set(value)
			rows:set(value.rows or {})
		elseif args.action == "settings" then
			report:set(nil)
			rows:set({})
		elseif report:peek() then
			request({ action = "preview" })
		end
	end, function(err: any)
		busy:set(false)
		sweeping:set(false)
		if args.action == "settings" then
			available:set(false)
			failed:set(err.message or "outdated")
			return
		end
		if saved:peek() then
			settings(saved:peek())
		end
		toast.show {
			title = ui.t("settings.storage.failed"):get(),
			body = ui.t("settings.storage.retry"):get(),
			tone = "danger",
		}
		if args.action == "apply" or args.action == "restore" or args.action == "recover" or args.action == "sweepEphemeral" then
			request({ action = "preview" })
		end
	end)
end

function M.load()
	request({ action = "settings" })
end

local function configure()
	request({
		action = "configure",
		settings = {
			enabled = enabled:peek(),
			budgetGb = tonumber(budget:peek()),
			idleHours = tonumber(idle:peek()),
			archiveDays = tonumber(archive:peek()),
			hibernate = hibernate:peek(),
			compilerCache = compiler:peek(),
		},
	})
end

local function limit(name: Message, value: State<string>, choices: { number }, unit: string | Message): Node
	local function options(): { any }
		local suffix = if type(unit) == "string" then unit else unit:get()
		local out: { any } = {}
		for _, n in choices do
			table.insert(out, { value = tostring(n), label = `{n} {suffix}` })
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
				if item.lastUse then
					local hours = math.max(0, math.floor((os.time() - item.lastUse / 1000) / 3600))
					local ago = if hours < 1 then ui.t("settings.about.ago.just_now")
						elseif hours < 24 then ui.t("settings.about.ago.hours", { n = hours })
						else ui.t("settings.about.ago.days", { n = math.floor(hours / 24) })
					table.insert(parts, ago:get())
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

function M.view(): Node
	local function active(): boolean
		return enabled:get() and available:get()
	end
	local function has_ephemeral_sweep(): boolean
		local r = report:get()
		return r ~= nil and type(r.ephemeralSweepCount) == "number" and r.ephemeralSweepCount > 0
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
						elseif #rows:get() == 0 then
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
							return busy:get() and not sweeping:get()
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
			},
		},
		ds.Settings.Each(rows, entry, { key = function(item: any)
			return item.id or item.path
		end }),
	}
end

return M
