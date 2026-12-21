-- Settings → Usage: Estimated API costs over past and projected future periods,
-- plus breakdowns by model and chat.

local ds = require("@ds")
local api_usage = require("@ds/api_usage")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local search = require("@app/screens/settings/search")

local M = {}

M.window = ui.state("settings_api_costs_window", "monthly_9m" :: string)
M.mode = ui.state("settings_api_costs_mode", "bars" :: "bars" | "cumulative")

M.ROWS = {
	{ key = "api_costs", title = ui.t("settings.usage.api.title"), terms = ui.t("settings.usage.api.terms") },
	{ key = "api_forecast", title = ui.t("settings.usage.api.graph_title"), terms = ui.t("settings.usage.api.graph_terms") },
	{ key = "api_models", title = ui.t("settings.usage.api.models_title"), terms = ui.t("settings.usage.api.models_terms") },
	{ key = "api_chats", title = ui.t("settings.usage.api.chats_title"), terms = ui.t("settings.usage.api.chats_terms") },
}

local CHART_HEIGHT = 216

local function row(key: string, node: Node): Node
	return search.anchor(key, node)
end

local function group_int(n: number): string
	local s = string.format("%.0f", math.floor(math.abs(n) + 0.5))
	local rev = string.reverse(s)
	local out = string.reverse((string.gsub(rev, "(%d%d%d)", "%1,")))
	if string.sub(out, 1, 1) == "," then
		out = string.sub(out, 2)
	end
	return if n < 0 then `-{out}` else out
end

function M.format_usd(n: number?, unpriced: number?, tokens: number?): string
	if n == nil then
		return "—"
	end
	if tokens ~= nil and tokens == 0 and n == 0 then
		return "—"
	end
	if tokens ~= nil and unpriced ~= nil and tokens > 0 and unpriced >= tokens and n == 0 then
		return ui.t("ds.api_usage.unpriced"):get()
	end
	local formatted: string
	if n > 0 and n < 0.01 then
		formatted = "<$0.01"
	else
		local rounded = math.floor(n * 100 + 0.5) / 100
		local whole = math.floor(rounded)
		local cents = math.floor((rounded - whole) * 100 + 0.5)
		formatted = `${group_int(whole)}.{string.format("%02d", cents)}`
	end
	return if unpriced ~= nil and unpriced > 0 then formatted .. "*" else formatted
end

local function format_axis_usd(v: number, step: number): string
	if v <= 0 then
		return "$0"
	end
	if step < 0.01 then
		return string.format("$%.3f", v)
	end
	if step < 1 or (v % 1) >= 0.005 then
		local whole = math.floor(v)
		local cents = math.floor((v - whole) * 100 + 0.5)
		return `${group_int(whole)}.{string.format("%02d", cents)}`
	end
	if v >= 1000 and (v % 100) == 0 then
		local k = v / 1000
		return if (k % 1) < 0.05 then string.format("$%.0fk", k) else string.format("$%.1fk", k)
	end
	return `${group_int(v)}`
end

local function nice_axis(max_val: number): { lo: number, hi: number, ticks: { number }, labels: { string } }
	if max_val <= 0 then
		return { lo = 0, hi = 1, ticks = { 0, 0.5, 1 }, labels = { "$0", "$0.50", "$1" } }
	end
	local raw = max_val / 4
	local exp = math.floor(math.log10(raw))
	local base = 10 ^ exp
	local frac = raw / base
	local mult = if frac <= 1 then 1 elseif frac <= 2 then 2 elseif frac <= 2.5 then 2.5 elseif frac <= 5 then 5 else 10
	local step = mult * base
	local hi = math.max(step, math.ceil(max_val / step) * step)
	local ticks: { number } = {}
	local labels: { string } = {}
	local count = math.max(1, math.floor(hi / step + 0.5))
	for i = 0, count do
		local t = i * step
		table.insert(ticks, t)
		table.insert(labels, format_axis_usd(t, step))
	end
	return { lo = 0, hi = hi, ticks = ticks, labels = labels }
end

local function month_short(year: number, month: number, include_year: boolean): string
	local m = ui.t("time.month_short", { m = tostring(math.floor(month)) }):get()
	if include_year then
		return `{m} '{string.format("%02d", math.floor(year) % 100)}`
	end
	return m
end

local function month_full(year: number, month: number): string
	local m = ui.t("time.month_short", { m = tostring(math.floor(month)) }):get()
	return `{m} {math.floor(year)}`
end

local function day_short(month: number, day: number): string
	return ui.t("time.month_day", { m = tostring(math.floor(month)), day = tostring(math.floor(day)) }):get()
end

function M.WINDOWS(): { { value: string, label: string } }
	return {
		{ value = "monthly_9m", label = ui.t("settings.usage.api.window.monthly_9m"):get() },
		{ value = "monthly_18m", label = ui.t("settings.usage.api.window.monthly_18m"):get() },
		{ value = "daily_month", label = ui.t("settings.usage.api.window.daily_month"):get() },
		{ value = "daily_28d", label = ui.t("settings.usage.api.window.daily_28d"):get() },
		{ value = "daily_60d", label = ui.t("settings.usage.api.window.daily_60d"):get() },
	}
end

local function fallback_costs(): sessions.ApiCosts
	local m = sessions.now:get().monthly_usage
	local now_t = os.date("!*t") :: any
	local year = now_t.year or 2026
	local month = now_t.month or 12
	local day = now_t.day or 1
	local cur_key = string.format("%04d-%02d", year, month)
	local today_key = string.format("%04d-%02d-%02d", year, month, day)
	local actual_usd = if m then m.usd else 0
	local tokens = if m then m.tokens else 0
	local unpriced = if m then m.unpriced else 0
	local chats = if m then m.chats else 0
	local proj_month = if m and m.projected_usd then m.projected_usd else actual_usd
	local remaining_usd = math.max(0, proj_month - actual_usd)
	local month_actual = { tokens = tokens, usd = actual_usd, unpriced = unpriced, chats = chats }
	return {
		today = today_key,
		current_month = cur_key,
		year = year,
		month = month,
		day_of_month = day,
		days_in_month = 30,
		remaining_days = math.max(0, 30 - day),
		has_usage = tokens > 0,
		has_daily = false,
		unattributed_month_usd = actual_usd,
		month_actual = month_actual,
		all_time = { tokens = tokens, usd = actual_usd, unpriced = unpriced, chats = chats, months = if tokens > 0 then 1 else 0 },
		daily_rate_usd = if day > 0 then actual_usd / day else 0,
		projected_remaining_usd = remaining_usd,
		projected_month_usd = proj_month,
		projected_next_3m_usd = proj_month * 3,
		projected_annual_usd = proj_month * 12,
		rate_basis = if actual_usd > 0 then "month_pace" else "none",
		rate_window_days = if actual_usd > 0 then day else 0,
		months = {
			{
				key = cur_key,
				year = year,
				month = month,
				days_in_month = 30,
				kind = "current",
				actual_usd = actual_usd,
				projected_usd = remaining_usd,
				total_usd = proj_month,
				tokens = tokens,
				unpriced = unpriced,
				chats = chats,
			},
		},
		days = {},
		models = {},
		chats = {},
	}
end

local function current_costs(): sessions.ApiCosts
	local c = sessions.now:get().api_costs
	return if c ~= nil then c else fallback_costs()
end

type SeriesSlice = {
	is_daily: boolean,
	labels: { string },
	range_text: string,
	actual: { number | boolean },
	projected: { number | boolean },
	past_total: number,
	future_total: number,
	marker: { index: number, edge: string, label: string }?,
	max_bar: number,
	max_cum: number,
	cum_actual: { number | boolean },
	cum_projected: { number | boolean },
}

local function slice_months(costs: sessions.ApiCosts, past_keep: number, future_keep: number): { sessions.ApiCostMonthPoint }
	local all = costs.months or {}
	local cur_idx = 0
	for i, item in all do
		if item.kind == "current" then
			cur_idx = i
			break
		end
	end
	if cur_idx == 0 then
		return all
	end
	local from = math.max(1, cur_idx - past_keep)
	local to = math.min(#all, cur_idx + future_keep)
	local out: { sessions.ApiCostMonthPoint } = {}
	for i = from, to do
		table.insert(out, all[i])
	end
	return out
end

local function slice_days(costs: sessions.ApiCosts, win: string): { sessions.ApiCostDayPoint }
	local all = costs.days or {}
	if #all == 0 then
		return {}
	end
	if win == "daily_month" then
		local out: { sessions.ApiCostDayPoint } = {}
		for _, d in all do
			if d.year == costs.year and d.month == costs.month then
				table.insert(out, d)
			end
		end
		return out
	end
	local today_idx = 0
	for i, d in all do
		if d.kind == "today" then
			today_idx = i
			break
		end
	end
	if today_idx == 0 then
		return all
	end
	local back, ahead = 13, 14
	if win == "daily_60d" then
		back, ahead = 29, 30
	end
	local from = math.max(1, today_idx - back)
	local to = math.min(#all, today_idx + ahead)
	local out: { sessions.ApiCostDayPoint } = {}
	for i = from, to do
		table.insert(out, all[i])
	end
	return out
end

local function compute_slice(costs: sessions.ApiCosts, win: string): SeriesSlice
	local is_daily = string.sub(win, 1, 6) == "daily_"
	local labels: { string } = {}
	local actual: { number | boolean } = {}
	local projected: { number | boolean } = {}
	local cum_actual: { number | boolean } = {}
	local cum_projected: { number | boolean } = {}
	local past_total, future_total = 0, 0
	local max_bar, max_cum = 0, 0
	local marker: { index: number, edge: string, label: string }? = nil
	local range_text = ""

	if not is_daily then
		local past_keep = if win == "monthly_18m" then 11 else 5
		local future_keep = if win == "monthly_18m" then 6 else 3
		local list = slice_months(costs, past_keep, future_keep)
		local running_actual, running_proj = 0, 0
		local prev_year: number? = nil
		for i, p in list do
			local show_yr = (prev_year ~= nil and prev_year ~= p.year) or (i == 1 and #list > 12)
			prev_year = p.year
			table.insert(labels, month_short(p.year, p.month, show_yr))
			past_total += p.actual_usd
			future_total += p.projected_usd
			if p.kind == "past" then
				actual[i] = p.actual_usd
				projected[i] = false
				max_bar = math.max(max_bar, p.actual_usd)
				running_actual += p.actual_usd
				cum_actual[i] = running_actual
				cum_projected[i] = false
				max_cum = math.max(max_cum, running_actual)
			elseif p.kind == "current" then
				actual[i] = p.actual_usd
				projected[i] = if p.projected_usd > 0 then p.projected_usd else false
				max_bar = math.max(max_bar, p.actual_usd + p.projected_usd)
				local prev_cum = running_actual
				running_actual += p.actual_usd
				cum_actual[i] = running_actual
				if i > 1 and (p.projected_usd > 0 or i < #list) then
					cum_projected[i - 1] = prev_cum
				end
				running_proj = running_actual + p.projected_usd
				cum_projected[i] = if p.projected_usd > 0 or i < #list then running_proj else false
				max_cum = math.max(max_cum, running_actual, running_proj)
				marker = { index = i, edge = "center", label = ui.t("settings.usage.api.marker_now"):get() }
			else
				actual[i] = false
				projected[i] = p.projected_usd
				max_bar = math.max(max_bar, p.projected_usd)
				cum_actual[i] = false
				running_proj += p.projected_usd
				cum_projected[i] = running_proj
				max_cum = math.max(max_cum, running_proj)
			end
		end
		if #list > 0 then
			range_text = `{month_full(list[1].year, list[1].month)} – {month_full(list[#list].year, list[#list].month)} (UTC)`
		end
	else
		local list = slice_days(costs, win)
		local running_actual, running_proj = 0, 0
		local today_i = 0
		for i, p in list do
			table.insert(labels, day_short(p.month, p.day))
			past_total += p.actual_usd
			future_total += p.projected_usd
			if p.kind == "past" or p.kind == "today" then
				actual[i] = p.actual_usd
				projected[i] = false
				max_bar = math.max(max_bar, p.actual_usd)
				running_actual += p.actual_usd
				cum_actual[i] = running_actual
				cum_projected[i] = false
				max_cum = math.max(max_cum, running_actual)
				if p.kind == "today" then
					today_i = i
					running_proj = running_actual
					if i < #list then
						cum_projected[i] = running_actual
					end
					marker = { index = i, edge = "end", label = ui.t("settings.usage.api.marker_forecast"):get() }
				end
			else
				actual[i] = false
				projected[i] = p.projected_usd
				max_bar = math.max(max_bar, p.projected_usd)
				cum_actual[i] = false
				if today_i == 0 and i == 1 then
					running_proj = 0
				end
				running_proj += p.projected_usd
				cum_projected[i] = running_proj
				max_cum = math.max(max_cum, running_proj)
			end
		end
		if #list > 0 then
			range_text = `{day_short(list[1].month, list[1].day)} – {day_short(list[#list].month, list[#list].day)} (UTC)`
		end
	end

	return {
		is_daily = is_daily,
		labels = labels,
		range_text = range_text,
		actual = actual,
		projected = projected,
		past_total = past_total,
		future_total = future_total,
		marker = marker,
		max_bar = max_bar,
		max_cum = max_cum,
		cum_actual = cum_actual,
		cum_projected = cum_projected,
	}
end

local function pace_description(c: sessions.ApiCosts): string
	if c.rate_basis == "days_30" or c.rate_basis == "days_14" or c.rate_basis == "days_7" then
		return ui.t("settings.usage.api.basis_days", { days = math.floor(c.rate_window_days) }):get()
	elseif c.rate_basis == "month_pace" then
		return ui.t("settings.usage.api.basis_month", { days = math.floor(c.rate_window_days) }):get()
	elseif c.rate_basis == "last_month" then
		return ui.t("settings.usage.api.basis_last_month"):get()
	end
	return ui.t("settings.usage.api.basis_none"):get()
end

local function amount_text(text: () -> string, id: string?): Node
	return ui.text {
		text,
		id = id,
		text_size = "$font.size.md",
		line_height = "$font.line.md",
		weight = "$font.weight.medium",
		color = "$text.primary",
		tabular = true,
	}
end

function M.view(): Node
	local win = M.window
	local mode = M.mode

	local slice = ui.computed(function(): SeriesSlice
		return compute_slice(current_costs(), win:get())
	end)

	local chart_data = ui.computed(function(): any
		local s = slice:get()
		local m = mode:get()
		local actual_label = ui.t("settings.usage.api.series_actual"):get()
		local proj_label = ui.t("settings.usage.api.series_projected"):get()
		if m == "cumulative" then
			return {
				type = "area",
				x = s.labels,
				series = {
					{ name = actual_label, color = "accent", values = s.cum_actual },
					{ name = proj_label, color = { token = "accent", alpha = 0.65 }, dashed = true, values = s.cum_projected },
				},
				yaxis = nice_axis(s.max_cum),
				marker = if s.marker then { index = s.marker.index, edge = "center", label = s.marker.label } else nil,
				fmt = { prefix = "$", decimals = 2 },
			}
		end
		return {
			type = "bar",
			stacked = true,
			x = s.labels,
			series = {
				{ name = actual_label, color = "accent", values = s.actual },
				{ name = proj_label, color = { token = "accent", alpha = 0.26 }, stroke = "accent", dashed = true, values = s.projected },
			},
			yaxis = nice_axis(s.max_bar),
			marker = s.marker,
			fmt = { prefix = "$", decimals = 2 },
		}
	end)

	local models = ui.computed(function(): { sessions.ApiCostModel }
		return current_costs().models or {}
	end)

	local chats = ui.computed(function(): { sessions.ApiCostChat }
		return current_costs().chats or {}
	end)

	local function has_partial(): boolean
		local c = current_costs()
		return (c.all_time and c.all_time.unpriced > 0) or (c.month_actual and c.month_actual.unpriced > 0)
	end

	local hero = ui.column {
		w_full = true,
		px = "$space.4",
		py = "$space.4",
		gap = "$space.3",
		ui.row {
			w_full = true,
			gap = "$space.4",
			items = "end",
			flex_wrap = true,
			ui.column {
				grow = 1,
				basis = 0,
				min_w = ui.raw(180, "two-column KPI wrap threshold"),
				gap = "$zeron.space.hair",
				ui.text {
					ui.t("settings.usage.api.this_month"),
					text_size = "$font.size.xs",
					line_height = "$font.line.xs",
					weight = "$font.weight.medium",
					color = "$text.tertiary",
				},
				ui.text {
					function(): string
						local m = current_costs().month_actual
						return M.format_usd(m.usd, m.unpriced, m.tokens)
					end,
					id = "api-costs-month-actual",
					text_size = "$font.size.xxl",
					line_height = "$font.line.xxl",
					weight = "$font.weight.semibold",
					color = "$text.primary",
					tabular = true,
				},
				ui.text {
					function(): string
						local m = current_costs().month_actual
						if m.tokens == 0 then
							return ui.t("settings.providers.api_usage.empty"):get()
						end
						return ui.t("settings.usage.api.month_tokens_chats", {
							tokens = ds.context_usage.grouped(m.tokens),
							chats = math.floor(m.chats),
						}):get()
					end,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					color = "$text.tertiary",
					tabular = true,
				},
			},
			ui.column {
				grow = 1,
				basis = 0,
				min_w = ui.raw(180, "two-column KPI wrap threshold"),
				gap = "$zeron.space.hair",
				ui.text {
					ui.t("settings.usage.api.projected_month"),
					text_size = "$font.size.xs",
					line_height = "$font.line.xs",
					weight = "$font.weight.medium",
					color = "$text.tertiary",
				},
				ui.text {
					function(): string
						local c = current_costs()
						if c.projected_month_usd <= 0 then
							return "—"
						end
						return `~{M.format_usd(c.projected_month_usd)}`
					end,
					id = "api-costs-month-projected",
					text_size = "$font.size.xxl",
					line_height = "$font.line.xxl",
					weight = "$font.weight.semibold",
					color = "$accent",
					tabular = true,
				},
				ui.text {
					function(): string
						local c = current_costs()
						if c.daily_rate_usd <= 0 then
							return ui.t("settings.usage.api.no_forecast_yet"):get()
						end
						return ui.t("settings.usage.api.pace_and_left", {
							rate = M.format_usd(c.daily_rate_usd),
							days = math.floor(c.remaining_days),
						}):get()
					end,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					color = "$text.tertiary",
					tabular = true,
				},
			},
		},
	}

	local summary_section = ds.Settings.Section {
		title = ui.t("settings.usage.api.title"),
		description = ui.t("settings.usage.api.description"),
		row(
			"api_costs",
			ds.Settings.Group {
				ui.column {
					w_full = true,
					hero,
					ds.Settings.Rule(),
					ds.Settings.Row {
						label = ui.t("settings.usage.api.daily_rate_label"),
						description = function(): string
							return pace_description(current_costs())
						end,
						control = amount_text(function(): string
							local r = current_costs().daily_rate_usd
							if r <= 0 then
								return "—"
							end
							return ui.t("settings.usage.api.per_day", { amount = M.format_usd(r) }):get()
						end, "api-costs-daily-rate"),
					},
					ds.Settings.Rule(),
					ds.Settings.Row {
						label = ui.t("settings.usage.api.next_3m_label"),
						description = function(): string
							local c = current_costs()
							if c.projected_annual_usd <= 0 then
								return ui.t("settings.usage.api.next_3m_empty"):get()
							end
							return ui.t("settings.usage.api.annual_run_rate", {
								amount = M.format_usd(c.projected_annual_usd),
							}):get()
						end,
						control = amount_text(function(): string
							local v = current_costs().projected_next_3m_usd
							return if v > 0 then `~{M.format_usd(v)}` else "—"
						end, "api-costs-next-3m"),
					},
					ds.Settings.Rule(),
					ds.Settings.Row {
						label = ui.t("settings.usage.api.all_time_label"),
						description = function(): string
							local a = current_costs().all_time
							if a.tokens == 0 then
								return ui.t("settings.usage.api.all_time_empty"):get()
							end
							return ui.t("settings.usage.api.all_time_detail", {
								tokens = ds.context_usage.grouped(a.tokens),
								chats = math.floor(a.chats),
								months = math.floor(a.months),
							}):get()
						end,
						control = amount_text(function(): string
							local a = current_costs().all_time
							return M.format_usd(a.usd, a.unpriced, a.tokens)
						end, "api-costs-all-time"),
					},
				},
			}
		),
	}

	local graph_section = ds.Settings.Section {
		title = ui.t("settings.usage.api.graph_title"),
		description = ui.t("settings.usage.api.graph_description"),
		row(
			"api_forecast",
			ds.Settings.Group {
				ui.column {
					w_full = true,
					ds.Settings.Row {
						label = function(): string
							local s = slice:get()
							if s.future_total > 0 then
								return ui.t("settings.usage.api.window_summary", {
									past = M.format_usd(s.past_total),
									future = M.format_usd(s.future_total),
								}):get()
							end
							return ui.t("settings.usage.api.window_past_only", {
								past = M.format_usd(s.past_total),
							}):get()
						end,
						description = function(): string
							local s = slice:get()
							local c = current_costs()
							if s.is_daily and (not c.has_daily or c.unattributed_month_usd > 0.005) then
								return ui.t("settings.usage.api.daily_note"):get()
							end
							return s.range_text
						end,
						control = ui.row {
							gap = "$space.2",
							items = "center",
							flex_wrap = true,
							ds.Segmented {
								id = "api-costs-mode",
								value = mode,
								label = ui.t("settings.usage.api.mode_label"),
								options = {
									{ value = "bars", label = ui.t("settings.usage.api.mode_bars") },
									{ value = "cumulative", label = ui.t("settings.usage.api.mode_cumulative") },
								},
							},
							ds.Select {
								value = win,
								options = M.WINDOWS,
								name = ui.t("settings.usage.api.window_label"),
								size = "sm",
								w = 184,
							},
						},
					},
					ui.column {
						id = "api-costs-chart-wrap",
						w_full = true,
						px = "$space.4",
						pb = "$space.4",
						gap = "$space.2",
						ds.Chart {
							data = function(): any
								return chart_data:get()
							end,
							height = CHART_HEIGHT,
							label = ui.t("settings.usage.api.chart_label"),
						},
						ui.text {
							ui.t("ds.api_usage.detail"),
							text_size = "$font.size.xs",
							line_height = "$font.line.sm",
							color = "$text.tertiary",
							wrap = true,
						},
						ui.show(
							has_partial,
							ui.text {
								ui.t("ds.api_usage.partial"),
								text_size = "$font.size.xs",
								line_height = "$font.line.sm",
								color = "$text.secondary",
								wrap = true,
							}
						),
					},
				},
			}
		),
	}

	local models_section = ui.show(
		function(): boolean
			return #models:get() > 0
		end,
		ds.Settings.Section {
			title = ui.t("settings.usage.api.models_title"),
			description = ui.t("settings.usage.api.models_description"),
			row(
				"api_models",
				ds.Settings.Each(models, function(_item: sessions.ApiCostModel, _i: number, now: State<sessions.ApiCostModel>): Node
					return ds.Settings.Row {
						truncate = true,
						label = function(): string
							local name = now:get().model
							return if name == "other" then ui.t("ds.api_usage.other"):get() else name
						end,
						description = function(): string
							local m = now:get()
							local pct = math.floor(m.share * 100 + 0.5)
							return ui.t("settings.usage.api.model_detail", {
								tokens = ds.context_usage.grouped(m.tokens),
								chats = math.floor(m.chats),
								pct = tostring(pct),
							}):get()
						end,
						control = ui.row {
							gap = "$space.3",
							items = "center",
							ds.ProgressBar {
								value = function(): number?
									return now:get().share
								end,
								size = "thin",
								w = 72,
								label = function(): string
									return now:get().model
								end,
							},
							amount_text(function(): string
								local m = now:get()
								return api_usage.amount(m)
							end),
						},
					}
				end, {
					key = function(m: sessions.ApiCostModel): string
						return m.model
					end,
				})
			),
		}
	)

	local chats_section = ui.show(
		function(): boolean
			return #chats:get() > 0
		end,
		ds.Settings.Section {
			title = ui.t("settings.usage.api.chats_title"),
			description = ui.t("settings.usage.api.chats_description"),
			row(
				"api_chats",
				ds.Settings.Each(chats, function(_item: sessions.ApiCostChat, _i: number, now: State<sessions.ApiCostChat>): Node
					return ds.Settings.Row {
						truncate = true,
						label = function(): string
							return now:get().title or ui.t("settings.usage.api.untitled_chat"):get()
						end,
						description = function(): string
							local c = now:get()
							local tok = ds.context_usage.grouped(c.tokens)
							local base = if c.month_usd > 0
								then ui.t("settings.usage.api.chat_detail_month", {
									tokens = tok,
									month = M.format_usd(c.month_usd),
								}):get()
								else ui.t("ds.api_usage.tokens", { n = tok }):get()
							if type(c.subagents_tokens) == "number" and c.subagents_tokens > 0 then
								local sub = M.format_usd(c.subagents_usd or 0, c.subagents_unpriced, c.subagents_tokens)
								return ui.t("settings.usage.api.chat_detail_subagents", {
									base = base,
									subagents = sub,
								}):get()
							end
							return base
						end,
						badge = ui.show(
							function(): boolean
								return now:get().archived == true
							end,
							ds.Badge { ui.t("settings.usage.api.archived"), tone = "neutral", size = "sm" }
						),
						on_click = function()
							local c = now:peek()
							if not c.archived then
								route.open_session(c.id)
							end
						end,
						control = amount_text(function(): string
							local c = now:get()
							return api_usage.amount(c)
						end),
					}
				end, {
					key = function(c: sessions.ApiCostChat): string
						return c.id
					end,
				})
			),
		}
	)

	return ui.column {
		id = "settings-usage-api-costs",
		w_full = true,
		gap = "$space.6",
		summary_section,
		graph_section,
		models_section,
		chats_section,
	}
end

return M
