-- Settings → Usage: Estimated API costs (past & projected) and, when Cloud is
-- enabled, Cloud credits, daily consumption, active machines, and org member usage.

local ds = require("@ds")
local cloud = require("@account/cloud")
local org_cloud = require("@account/org_cloud")
local api_costs = require("@app/screens/settings/api_costs")
local cloud_page = require("@app/screens/settings/cloud")
local store = require("@app/screens/settings/store")
local search = require("@app/screens/settings/search")
local machine_logic = require("@app/screens/chat/cloud_machine")

local M = {}

M.ID = "usage"
M.TITLE = "Usage"

M.CLOUD_ROWS = {
	{ key = "credits", title = ui.t("settings.usage.credits.title"), terms = ui.t("settings.usage.credits.terms") },
	{ key = "usage", title = ui.t("settings.usage.daily.title"), terms = ui.t("settings.usage.daily.terms") },
	{ key = "machines", title = ui.t("settings.usage.machines.title"), terms = ui.t("settings.usage.machines.terms") },
	{ key = "member_usage", title = ui.t("settings.cloud.org.member_usage_title"), terms = ui.t("settings.usage.org.member_usage_terms") },
}
M.ROWS = M.CLOUD_ROWS
M.TERMS = ui.t("settings.usage.terms")
M.API_TERMS = ui.t("settings.usage.api_terms")

function M.rows_for(with_cloud: boolean): { search.Row }
	local out: { search.Row } = {}
	for _, r in api_costs.ROWS do
		table.insert(out, r)
	end
	if with_cloud then
		for _, r in M.CLOUD_ROWS do
			table.insert(out, r)
		end
	end
	return out
end

M.range = ui.state("settings_cloud_range", "30d")

local DAY = 86400
local CHART_H = 88

local group = cloud_page.group
local credits_of = cloud_page.credits

local function ymd(t: number): string
	return os.date("!%Y-%m-%d", math.floor(t)) :: any
end

function M.RANGES(): { { value: string, label: string } }
	return {
		{ value = "7d", label = ui.t("settings.cloud.range.7d"):get() },
		{ value = "30d", label = ui.t("settings.cloud.range.30d"):get() },
		{ value = "month", label = ui.t("settings.cloud.range.month"):get() },
		{ value = "last_month", label = ui.t("settings.cloud.range.last_month"):get() },
		{ value = "90d", label = ui.t("settings.cloud.range.90d"):get() },
	}
end

function M.range_label(value: string): string
	for _, option in M.RANGES() do
		if option.value == value then
			return option.label
		end
	end
	return value
end

function M.days(range: string, now: number): (string, string)
	local today = math.floor(now / DAY) * DAY
	local function back(n: number): string
		return ymd(today - (n - 1) * DAY)
	end
	local t = os.date("!*t", today) :: any
	local month_start = today - (t.day - 1) * DAY
	if range == "7d" then
		return back(7), ymd(today)
	elseif range == "90d" then
		return back(90), ymd(today)
	elseif range == "month" then
		return ymd(month_start), ymd(today)
	elseif range == "last_month" then
		local last_end = month_start - DAY
		local l = os.date("!*t", last_end) :: any
		return ymd(last_end - (l.day - 1) * DAY), ymd(last_end)
	end
	return back(30), ymd(today)
end

function M.short_day(day: string): string
	local _, m, d = string.match(day, "^(%d+)-(%d+)-(%d+)$")
	if not m then
		return day
	end
	return ui.t("time.month_day", { m = tostring(tonumber(m)), day = tostring(tonumber(d)) }):get()
end

function M.hours(credits: number): string
	return ui.t("settings.usage.hours", { n = group(math.floor(credits / 60 + 0.5)) }):get()
end

local function format_count(n: number): string
	local v = math.abs(n)
	local number = if v > 0 and v < 10 and v % 1 >= 0.05 then string.format("%.1f", v) else group(v)
	return `{if n < 0 then "-" else ""}{number}`
end

local function row(key: string, node: Node): Node
	return search.anchor(key, node)
end

local function quiet(text: string | Message | () -> string, props: { [string]: any }?): Node
	local t: { [any]: any } = {
		text,
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		color = "$text.tertiary",
	}
	for k, v in props or {} do
		t[k] = v
	end
	return ui.text(t)
end

local function amount(text: () -> string): Node
	return ui.text {
		text,
		text_size = "$font.size.md",
		line_height = "$font.line.md",
		color = "$text.primary",
		tabular = true,
	}
end

local function bar(now: State<any>, peak: () -> number, width: () -> number): Node
	local function credits(): number
		return now:get().credits or 0
	end
	return ui.column {
		w = width,
		shrink = 0,
		h_full = true,
		justify = "end",
		role = "img",
		label = function(): string
			return ui.t("settings.cloud.bar.label", { day = M.short_day(now:get().day), credits = credits_of(credits()) }):get()
		end,
		tooltip = ds.Tooltip { function(): string
			return ui.t("settings.cloud.bar.tooltip", { day = M.short_day(now:get().day), credits = credits_of(credits()) }):get()
		end },
		ui.div {
			w_full = true,
			h = function(): number
				local c, p = credits(), peak()
				if c <= 0 or p <= 0 then
					return 2
				end
				return math.max(CHART_H * 0.04, CHART_H * c / p)
			end,
			rounded = "$radius.sm",
			bg = function(): string
				return if credits() > 0 then "$accent" else "$zeron.secondary.bg"
			end,
		},
	}
end

local function machine_spec_for(machines: { cloud.Machine }, id: string?): cloud.Machine?
	if not id then
		return nil
	end
	for _, m in machines do
		if m.id == id then
			return m
		end
	end
	return nil
end

local STATE_BADGES: { [string]: { key: string, tone: "neutral" | "info" | "success" | "warning" | "danger" } } = {
	ready = { key = "settings.usage.machines.state.ready", tone = "success" },
	starting = { key = "settings.usage.machines.state.starting", tone = "info" },
	provisioning = { key = "settings.usage.machines.state.provisioning", tone = "info" },
	sleeping = { key = "settings.usage.machines.state.sleeping", tone = "neutral" },
	stopping = { key = "settings.usage.machines.state.stopping", tone = "neutral" },
	error = { key = "settings.usage.machines.state.error", tone = "danger" },
	data_expired = { key = "settings.usage.machines.state.data_expired", tone = "warning" },
}

local function session_badge(state_fn: () -> string): Node
	return ui.presence(function(): string
		local s = state_fn()
		return if STATE_BADGES[s] then s else "sleeping"
	end, function(kind: string): Node
		local spec = STATE_BADGES[kind] or STATE_BADGES.sleeping
		return ds.Badge { ui.t(spec.key), tone = spec.tone, size = "sm" }
	end)
end

type UsageScope = {
	key: string,
	is_org: boolean,
	usage: (string, string) -> any,
	status: () -> any,
	machines: () -> { cloud.Machine },
	machine: () -> string?,
	sessions: () -> { any },
	load_sessions: () -> (),
}

local function org_member_usage_section(): Node
	local rows = ui.computed(function(): { org_cloud.MemberUsageRow }
		local mu = org_cloud.now:get().member_usage
		return if mu then mu.members else {}
	end)
	local names = ui.computed(function(): { [string]: string }
		local map: { [string]: string } = {}
		for _, m in store.members:get() do
			local label = m.name or m.email or m.id
			map[m.id] = label
			local uid = (m :: any).user_id or (m :: any).userId
			if type(uid) == "string" and uid ~= "" then
				map[uid] = label
			end
		end
		return map
	end)
	return ui.column {
		id = "org-cloud-member-usage-section",
		w_full = true,
		ds.Settings.Section {
			title = ui.t("settings.cloud.org.member_usage_title") :: any,
			description = ui.t("settings.cloud.org.member_usage_description") :: any,
			trail = ds.IconButton {
				icon = "refresh",
				label = ui.t("settings.members.org_cloud.refresh"),
				size = "sm",
				on_click = function()
					org_cloud.load_member_usage()
				end,
			},
			row(
				"member_usage",
				ds.Settings.Group {
					ui.column {
						w_full = true,
						ds.Settings.Row {
							label = function(): string
								local mu = org_cloud.now:get().member_usage
								return if mu
									then ui.t("settings.members.org_cloud.total_credits", { credits = group(math.floor(mu.total_credits)) }):get()
									else ui.t("settings.members.org_cloud.loading"):get()
							end,
							description = function(): string
								local mu = org_cloud.now:get().member_usage
								if mu and mu.org_cap ~= nil then
									return ui.t("settings.members.org_cloud.default_cap", { cap = group(math.floor(mu.org_cap)) }):get()
								end
								return ui.t("settings.members.org_cloud.no_default_cap"):get()
							end,
						},
						ui.each(rows, function(_r: org_cloud.MemberUsageRow, _i: number, row_state: State<org_cloud.MemberUsageRow>): Node
							return ui.column {
								w_full = true,
								ds.Settings.Rule(),
								ds.Settings.Row {
									label = function(): string
										local u = row_state:get()
										return names:get()[u.user_id] or u.user_id
									end,
									description = function(): string
										local u = row_state:get()
										if u.cap ~= nil then
											return ui.t("settings.members.org_cloud.member_with_cap", {
												used = group(math.floor(u.credits)),
												cap = group(math.floor(u.cap)),
												sessions = tostring(math.floor(u.sessions)),
											}):get()
										end
										return ui.t("settings.members.org_cloud.member_no_cap", {
											used = group(math.floor(u.credits)),
											sessions = tostring(math.floor(u.sessions)),
										}):get()
									end,
									badge = ui.show(function(): boolean
										return row_state:get().cap_exceeded
									end, function(): Node
										return ds.Badge { ui.t("settings.members.org_cloud.cap_exceeded"), tone = "warning", size = "sm" }
									end),
									control = amount(function(): string
										return format_count(row_state:get().credits)
									end),
								},
							}
						end, {
							key = function(r: org_cloud.MemberUsageRow): string
								return r.user_id
							end,
							w_full = true,
						}),
					},
				}
			),
		},
	}
end

local function usage_scope_body(cfg: UsageScope): Node
	local range = M.range
	local data = ui.state(`settings_{cfg.key}_usage_data`, nil :: any)
	local failed = ui.state(`settings_{cfg.key}_usage_failed`, nil :: string?)

	local function load()
		local r = range:peek()
		local from, to = M.days(r, os.time())
		failed:set(nil)
		cfg.usage(from, to):after(function(u: any)
			if range:peek() == r then
				failed:set(nil)
				data:set(if u and u.available then u else nil)
			end
		end, function(e: any)
			if range:peek() == r then
				failed:set(if type(e) == "table" and type(e.message) == "string" then e.message else "failed")
			end
		end)
	end

	local function ready(): boolean
		return data:get() ~= nil
	end

	ui.effect(function()
		range:get()
		if cfg.is_org then
			if not org_cloud.active_org() then
				data:set(nil)
				return
			end
			org_cloud.on()
		end
		load()
	end)

	ui.effect(function()
		if not ready() then
			return
		end
		if cfg.is_org then
			if org_cloud.on() then
				cfg.load_sessions()
			end
		elseif cloud.on() then
			cfg.load_sessions()
		end
	end)

	local days = ui.computed(function(): { any }
		local u = data:get()
		return if u then u.days or {} else {}
	end)

	local function balance(): number
		local u = data:get()
		if u and u.balance ~= nil then
			return math.max(0, u.balance)
		end
		local st = cfg.status()
		return if st and st.credits ~= nil then math.max(0, st.credits) else 0
	end

	local function used(): number
		local u = data:get()
		return if u and u.credits ~= nil then math.max(0, u.credits) else 0
	end

	local function active_days(): number
		local count = 0
		for _, d in days:get() do
			if (d.credits or 0) > 0 then
				count += 1
			end
		end
		return count
	end

	local function out(): boolean
		local u = data:get()
		return u ~= nil and u.balance <= 0
	end

	local function has_awake(): boolean
		local st = cfg.status()
		return st ~= nil and st.max_awake ~= nil and st.max_awake > 0 and (not cfg.is_org or org_cloud.on())
	end

	local function has_member_cap(): boolean
		if not cfg.is_org or not org_cloud.on() then
			return false
		end
		local st = cfg.status()
		return st ~= nil and st.member_monthly_cap ~= nil
	end

	local function credits_section(): Node
		local function figure_line(): string
			local total = balance()
			if total <= 0 then
				return ui.t("settings.usage.credits.none"):get()
			elseif total >= 30 then
				return M.hours(total)
			end
			return ""
		end
		local summary = ui.column {
			w_full = true,
			px = "$space.4",
			py = "$space.4",
			gap = "$space.2",
			ui.row {
				w_full = true,
				gap = "$space.3",
				items = "baseline",
				flex_wrap = true,
				ui.row {
					gap = "$space.2",
					items = "baseline",
					grow = 1,
					ui.text {
						function(): string
							return group(math.floor(balance()))
						end,
						text_size = "$font.size.xxl",
						line_height = "$font.line.xxl",
						weight = "$font.weight.semibold",
						color = "$text.primary",
						tabular = true,
					},
					ui.text {
						function(): string
							return ui.t("settings.usage.credits.unit", { n = math.floor(balance()) }):get()
						end,
						text_size = "$font.size.md",
						line_height = "$font.line.md",
						color = "$text.secondary",
					},
				},
				quiet(figure_line),
			},
		}
		local used_row = ds.Settings.Row {
			label = function(): string
				return ui.t("settings.usage.credits.used_label", { range = M.range_label(range:get()) }):get()
			end,
			description = function(): string
				local total = used()
				if total <= 0 then
					return ui.t("settings.usage.credits.used_none"):get()
				end
				local n = math.max(1, active_days())
				if total >= 30 then
					return ui.t("settings.usage.credits.used_active", { hours = M.hours(total), days = n }):get()
				end
				return ui.t("settings.usage.credits.used_active_short", { days = n }):get()
			end,
			control = amount(function(): string
				return format_count(used())
			end),
		}
		local awake_row = ds.Settings.Row {
			label = ui.t("settings.usage.credits.awake_label"),
			description = function(): string
				local spec = machine_spec_for(cfg.machines(), cfg.machine())
				if spec then
					return ui.t("settings.usage.credits.awake_description", {
						machine = machine_logic.machine_name(spec),
						rate = machine_logic.rate(spec.rate),
					}):get()
				end
				return ui.t("settings.usage.credits.awake_description_plain"):get()
			end,
			control = amount(function(): string
				local st = cfg.status()
				local awake = if st and st.awake ~= nil then math.floor(st.awake) else 0
				local max_awake = if st and st.max_awake ~= nil then math.floor(st.max_awake) else 0
				return ui.t("settings.usage.credits.awake_value", {
					awake = tostring(awake),
					max = tostring(max_awake),
				}):get()
			end),
		}
		local cap_row = ds.Settings.Row {
			label = ui.t("settings.usage.credits.member_cap_label"),
			description = ui.t("settings.usage.credits.member_cap_description"),
			badge = ui.show(org_cloud.cap_exceeded, ds.Badge {
				ui.t("settings.members.org_cloud.cap_exceeded"),
				tone = "warning",
				size = "sm",
			}),
			control = amount(function(): string
				local st = cfg.status()
				local member_used = if st and st.member_monthly_credits ~= nil then math.floor(st.member_monthly_credits) else 0
				local member_cap = if st and st.member_monthly_cap ~= nil then math.floor(st.member_monthly_cap) else 0
				return ui.t("settings.usage.credits.member_cap_value", {
					used = group(member_used),
					cap = group(member_cap),
				}):get()
			end),
		}
		return ds.Settings.Section {
			title = ui.t("settings.usage.credits.title"),
			description = ui.t("settings.usage.credits.description"),
			row(
				"credits",
				ds.Settings.Group {
					ui.column {
						w_full = true,
						summary,
						ds.Settings.Rule(),
						used_row,
						ds.Settings.Later(has_awake, awake_row),
						ds.Settings.Later(has_member_cap, cap_row),
					},
				}
			),
		}
	end

	local function daily_section(): Node
		local function peak(): number
			local p = 0
			for _, d in days:get() do
				p = math.max(p, d.credits or 0)
			end
			return p
		end
		local chart_w = ui.use_state(0)
		local GAP = (ui.theme.get("zeron.space.hair") :: number?) or 2
		local function width(): number
			local n = #days:get()
			if n == 0 then
				return 0
			end
			return math.max(1, (chart_w:get() - GAP * (n - 1)) / n)
		end
		return ds.Settings.Section {
			title = ui.t("settings.usage.daily.title"),
			description = ui.t("settings.usage.daily.description"),
			row(
				"usage",
				ds.Settings.Group {
					ui.column {
						w_full = true,
						ds.Settings.Row {
							label = function(): string
								local u = data:get()
								return if u
									then ui.t("settings.cloud.usage.used", { credits = credits_of(u.credits) }):get()
									else ui.t("settings.cloud.usage.reading"):get()
							end,
							description = function(): string
								local u = data:get()
								if not u then
									return " "
								elseif out() then
									return ui.t("settings.cloud.usage.out"):get()
								end
								return ui.t("settings.cloud.usage.left", { credits = credits_of(u.balance) }):get()
							end,
							control = ds.Select {
								value = range,
								options = M.RANGES,
								name = ui.t("settings.cloud.usage.range_name"),
								size = "sm",
								w = 140,
							},
						},
						ui.column {
							w_full = true,
							px = "$space.4",
							pb = "$space.4",
							gap = "$space.2",
							ui.row {
								w_full = true,
								h = CHART_H,
								items = "end",
								on_resize = function(size: any)
									if math.abs(chart_w:peek() - size.w) >= 0.5 then
										chart_w:set(size.w)
									end
								end,
								ui.each(days, function(_d: any, _i: number, now: State<any>): Node
									return bar(now, peak, width)
								end, {
									key = function(d: any): string
										return d.day
									end,
									w_full = true,
									h_full = true,
									grow = 1,
									direction = "row",
									items = "end",
									gap = "$zeron.space.hair",
								}),
							},
							ui.row {
								w_full = true,
								justify = "between",
								ui.text {
									function(): string
										local list = days:get()
										return if list[1] then M.short_day(list[1].day) else ""
									end,
									text_size = "$font.size.xs",
									line_height = "$font.line.xs",
									color = "$text.tertiary",
								},
								ui.text {
									function(): string
										local list = days:get()
										return if #list > 0 then M.short_day(list[#list].day) else ""
									end,
									text_size = "$font.size.xs",
									line_height = "$font.line.xs",
									color = "$text.tertiary",
								},
							},
						},
					},
				}
			),
		}
	end

	local function machines_section(): Node
		local visible = ui.computed(function(): { any }
			local out_list = {}
			for _, s in cfg.sessions() do
				if s.state ~= "deleting" then
					table.insert(out_list, s)
				end
			end
			return out_list
		end)
		return ui.show(function(): boolean
			return #visible:get() > 0
		end, ds.Settings.Section {
			title = ui.t("settings.usage.machines.title"),
			description = ui.t("settings.usage.machines.description"),
			row(
				"machines",
				ds.Settings.Each(visible, function(_s: any, _i: number, now: State<any>): Node
					return ds.Settings.Row {
						icon = "cloud",
						truncate = true,
						label = function(): string
							local s = now:get()
							return s.repo or s.space or ui.t("settings.usage.machines.unnamed"):get()
						end,
						description = function(): string
							local s = now:get()
							local spec = machine_spec_for(cfg.machines(), s.machine)
							local name = if spec then machine_logic.machine_name(spec) else (s.machine or "default")
							local rate = machine_logic.rate(if spec then spec.rate else 1)
							if s.disk and s.disk.capacity and s.disk.capacity > 0 then
								return ui.t("settings.usage.machines.detail_disk", {
									machine = name,
									rate = rate,
									used = tostring(math.floor(s.disk.used + 0.5)),
									capacity = tostring(math.floor(s.disk.capacity + 0.5)),
								}):get()
							end
							return ui.t("settings.usage.machines.detail", {
								machine = name,
								rate = rate,
							}):get()
						end,
						control = session_badge(function(): string
							return now:get().state or "sleeping"
						end),
					}
				end, {
					key = function(s: any): string
						return s.chat or s.device
					end,
				})
			),
		})
	end

	return ui.column {
		id = `settings-usage-{cfg.key}-body`,
		w_full = true,
		gap = "$space.6",
		ui.show(function(): boolean
			return failed:get() ~= nil
		end, ds.Callout {
			tone = "warning",
			title = ui.t("settings.usage.load_failed"),
			body = function(): string
				return if failed:get() == "offline" then ui.t("settings.engine.offline"):get() else ui.t("settings.cloud.unreachable.failed"):get()
			end,
			action = { label = ui.t("common.retry") :: any, on_click = load },
		}),
		if not cfg.is_org then api_costs.view() else nil,
		ui.show(function(): boolean
			return cfg.is_org and org_cloud.now:get().phase == "ready" and not org_cloud.on()
		end, ds.Callout {
			tone = "info",
			title = ui.t("settings.usage.org.disabled_title"),
			body = ui.t("settings.usage.org.disabled_body"),
		}),
		ui.show(function(): boolean
			return not ready() and failed:get() == nil
		end, ds.Settings.Group {
			ds.SkeletonRow {},
			ds.SkeletonRow {},
			ds.SkeletonRow {},
		}),
		ui.show(ready, ui.column {
			w_full = true,
			gap = "$space.6",
			credits_section(),
			daily_section(),
			machines_section(),
			if cfg.is_org
				then ui.show(org_cloud.on, org_member_usage_section())
				else nil,
		}),
	}
end

function M.view(): Node
	local tab = ui.state("settings_usage_scope_tab", "personal" :: "personal" | "org")
	local loaded_org_members: string? = nil
	local loaded_usage_org: string? = nil
	ui.effect(function()
		local org = org_cloud.active_org()
		if org == nil then
			loaded_org_members = nil
			loaded_usage_org = nil
			if tab:peek() ~= "personal" then
				tab:set("personal")
			end
			return
		end
		if tab:get() == "org" and loaded_org_members ~= org then
			loaded_org_members = org
			if org_cloud.now:peek().phase == "unknown" then
				org_cloud.load()
			end
			store.load_members()
		end
	end)
	ui.effect(function()
		local org = org_cloud.active_org()
		local on = org_cloud.on()
		if org and on and tab:get() == "org" and loaded_usage_org ~= org then
			loaded_usage_org = org
			org_cloud.load_member_usage()
		elseif not on then
			loaded_usage_org = nil
		end
	end)
	local personal_cfg: UsageScope = {
		key = "personal",
		is_org = false,
		usage = cloud.usage,
		status = function()
			return cloud.now:get().status
		end,
		machines = cloud.machines,
		machine = cloud.machine,
		sessions = function()
			return cloud.sessions:get()
		end,
		load_sessions = function()
			cloud.load_sessions()
		end,
	}
	local org_cfg: UsageScope = {
		key = "org",
		is_org = true,
		usage = org_cloud.usage,
		status = function()
			return org_cloud.now:get().status
		end,
		machines = org_cloud.machines,
		machine = org_cloud.machine,
		sessions = function()
			return org_cloud.sessions:get()
		end,
		load_sessions = function()
			org_cloud.load_sessions()
		end,
	}
	local function has_cloud(): boolean
		return cloud.offered() or org_cloud.offered()
	end
	return ds.Settings.Page {
		title = ui.t("settings.usage.title"),
		description = function(): string
			return if has_cloud()
				then ui.t("settings.usage.description_all"):get()
				else ui.t("settings.usage.description_api"):get()
		end,
		ui.show(function(): boolean
			return has_cloud() and org_cloud.active_org() ~= nil
		end, ui.div {
			id = "settings-usage-tabs",
			w_full = true,
			ds.Tabs {
				value = tab,
				options = {
					{ value = "personal", label = ui.t("settings.cloud.tabs.personal") },
					{ value = "org", label = ui.t("settings.cloud.tabs.org") },
				},
			},
		}),
		ui.presence(function(): string
			if not has_cloud() then
				return "none"
			end
			return if org_cloud.active_org() ~= nil then tab:get() else "personal"
		end, function(scope: string): Node
			if scope == "none" then
				return api_costs.view()
			end
			if scope == "org" then
				return usage_scope_body(org_cfg)
			end
			return usage_scope_body(personal_cfg)
		end, { w_full = true }),
	}
end

return M
