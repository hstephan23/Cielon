local Button = require("@self/button")
local FadeText = require("@self/fade_text")
local Glass = require("@self/glass")
local Icon = require("@self/icon")
local context = require("@self/context_usage")
local locale = require("@self/locale")

export type Summary = { tokens: number, usd: number, unpriced: number }
export type Model = Summary & { model: string }
export type Subagents = Summary & { chats: number }
export type Chat = Summary & {
	models: { Model },
	input: number,
	read: number,
	write: number,
	output: number,
	main: Summary?,
	subagents: Subagents?,
}
export type Month = Summary & { chats: number, projected_usd: number? }

local M = {}

local function priced(u: Summary): boolean
	return u.tokens > u.unpriced
end

function M.amount(u: Summary?): string
	if not u or u.tokens == 0 then
		return "—"
	end
	if not priced(u) then
		return locale.s("ds.api_usage.unpriced")
	end
	local cost = if u.usd > 0 and u.usd < 0.01 then "<$0.01" else string.format("$%.2f", u.usd)
	return if u.unpriced > 0 then cost .. "*" else cost
end

local function tokens(n: number): string
	return locale.s("ds.api_usage.tokens", { n = context.grouped(n) })
end

local function rule(): Node
	return ui.div { h = 1, w_full = true, bg = "$border.subtle", aria_hidden = true }
end

local function line(label: string, id: string, value: () -> string): Node
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		ui.text { locale.t(label), grow = 1, color = "$text.secondary", text_size = "$font.size.sm" },
		ui.text { value, id = id, tabular = true, color = "$text.primary", text_size = "$font.size.sm", weight = "$font.weight.medium" },
	}
end

local function breakdown(chat: () -> Chat?, month: () -> Month?, open: State<boolean>, on_open: (() -> ())?): Node
	local rows = ui.computed(function(): { Model }
		local u = chat()
		return if u then u.models else {}
	end)
	local function count(key: string): () -> string
		return function(): string
			local u = chat()
			return context.grouped(if u then (u :: any)[key] else 0)
		end
	end
	local function partial(): boolean
		local c, m = chat(), month()
		return (c ~= nil and c.unpriced > 0) or (m ~= nil and m.unpriced > 0)
	end
	local function has_projected(): boolean
		local m = month()
		return m ~= nil and type(m.projected_usd) == "number" and m.projected_usd > 0
	end
	local function has_subagents(): boolean
		local u = chat()
		return u ~= nil and u.subagents ~= nil and u.subagents.tokens > 0
	end
	local function main_summary(): Summary?
		local u = chat()
		if not u or not u.subagents or u.subagents.tokens <= 0 then
			return nil
		end
		if u.main then
			return u.main
		end
		return {
			tokens = math.max(0, u.tokens - u.subagents.tokens),
			usd = math.max(0, u.usd - u.subagents.usd),
			unpriced = math.max(0, u.unpriced - u.subagents.unpriced),
		}
	end
	return ui.column {
		id = "api-usage-breakdown",
		w_full = true,
		gap = "$space.2",
		ui.text { locale.t("ds.api_usage.title"), text_size = "$font.size.xs", weight = "$font.weight.medium", color = "$text.tertiary" },
		ui.row {
			w_full = true, items = "center", gap = "$space.2",
			ui.text { function(): string
				return if has_subagents() then locale.s("ds.api_usage.total") else locale.s("ds.api_usage.chat")
			end, text_size = "$font.size.md", weight = "$font.weight.medium", color = "$text.primary" },
			ui.text { function(): string
				local u = chat()
				return tokens(if u then u.tokens else 0)
			end, id = "api-usage-tokens", grow = 1, tabular = true, text_size = "$font.size.xs", color = "$text.tertiary" },
			ui.text { function(): string
				return M.amount(chat())
			end, id = "api-usage-total", tabular = true, text_size = "$font.size.md", weight = "$font.weight.medium", color = "$text.primary" },
		},
		ui.show(
			has_subagents,
			ui.column {
				w_full = true,
				gap = "$space.1",
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.text {
						locale.t("ds.api_usage.main_agent"),
						grow = 1,
						color = "$text.secondary",
						text_size = "$font.size.sm",
					},
					ui.text {
						function(): string
							local m = main_summary()
							return tokens(if m then m.tokens else 0)
						end,
						tabular = true,
						color = "$text.tertiary",
						text_size = "$font.size.xs",
					},
					ui.text {
						function(): string
							return M.amount(main_summary())
						end,
						id = "api-usage-main",
						tabular = true,
						color = "$text.primary",
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
					},
				},
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.text {
						function(): string
							local u = chat()
							local s = if u then u.subagents else nil
							if s and s.chats > 0 then
								return locale.s("ds.api_usage.subagents_count", { count = math.floor(s.chats) })
							end
							return locale.s("ds.api_usage.subagents")
						end,
						grow = 1,
						color = "$text.secondary",
						text_size = "$font.size.sm",
					},
					ui.text {
						function(): string
							local u = chat()
							return tokens(if u and u.subagents then u.subagents.tokens else 0)
						end,
						tabular = true,
						color = "$text.tertiary",
						text_size = "$font.size.xs",
					},
					ui.text {
						function(): string
							local u = chat()
							return M.amount(if u then u.subagents else nil)
						end,
						id = "api-usage-subagents",
						tabular = true,
						color = "$text.primary",
						text_size = "$font.size.sm",
						weight = "$font.weight.medium",
					},
				},
			}
		),
		ui.show(has_subagents, rule()),
		ui.column {
			gap = "$space.1",
			line("ds.api_usage.input", "api-usage-input", count("input")),
			line("ds.api_usage.read", "api-usage-read", count("read")),
			line("ds.api_usage.write", "api-usage-write", count("write")),
			line("ds.api_usage.output", "api-usage-output", count("output")),
		},
		rule(),
		ui.text { locale.t("ds.api_usage.models"), text_size = "$font.size.xs", weight = "$font.weight.medium", color = "$text.tertiary" },
		ui.scroll {
			w_full = true,
			h = function(): number
				return math.min(#rows:get(), 5) * 24
			end,
			overscroll = "contain",
			ui.column {
				w_full = true,
				ui.each(rows, function(_item: Model, _i: number, row: State<Model>): Node
					return ui.row {
						w_full = true, h = 24, gap = "$space.2", items = "center",
						FadeText { function(): string
							local name = row:get().model
							return if name == "other" then locale.s("ds.api_usage.other") else name
						end, grow = 1, color = "$text.primary", text_size = "$font.size.sm" },
						ui.text { function(): string
							return tokens(row:get().tokens)
						end, tabular = true, color = "$text.tertiary", text_size = "$font.size.xs" },
						ui.text { function(): string
							local model: Model = row:get()
							return M.amount(model)
						end, tabular = true, color = "$text.primary", text_size = "$font.size.sm" },
					}
				end, { key = function(m: Model): string
					return m.model
				end }),
			},
		},
		rule(),
		line("ds.api_usage.month", "api-usage-month", function(): string
			return M.amount(month())
		end),
		ui.show(
			has_projected,
			line("ds.api_usage.projected", "api-usage-projected", function(): string
				local m = month()
				if not m or type(m.projected_usd) ~= "number" or m.projected_usd <= 0 then
					return "—"
				end
				return `~{M.amount({ tokens = 1, usd = m.projected_usd, unpriced = 0 })}`
			end)
		),
		ui.text { locale.t("ds.api_usage.detail"), color = "$text.tertiary", text_size = "$font.size.xs", line_height = "$font.line.sm", wrap = true },
		ui.show(partial, ui.text { locale.t("ds.api_usage.partial"), color = "$text.secondary", text_size = "$font.size.xs", line_height = "$font.line.sm", wrap = true }),
		if on_open
			then Button {
				id = "api-usage-open-graphs",
				size = "sm",
				tone = "secondary",
				w_full = true,
				on_click = function()
					open:set(false)
					on_open()
				end,
				Icon { name = "chart", size = 14 },
				ui.text { locale.t("ds.api_usage.open_graphs"), text_size = "$font.size.sm", weight = "$font.weight.medium" },
			}
			else nil,
	}
end

function M.Chip(chat: () -> Chat?, month: () -> Month?, side: () -> string, on_open: (() -> ())?): Node
	return ui.presence(function(): string?
		return if chat() then side() else nil
	end, function(at: string): Node
		local open = ui.use_state(false)
		local button = Button {
			id = "composer-api-usage",
			size = "xs",
			tone = "ghost",
			label = locale.t("ds.api_usage.title"),
			tooltip = locale.s("ds.api_usage.title"),
			on_click = function()
				open:set(not open:peek())
			end,
			ui.text { function(): string
				local u = chat()
				if not u then
					return ""
				end
				return if priced(u) then locale.s("ds.api_usage.estimate", { amount = M.amount(u) }) else tokens(u.tokens)
			end, id = "api-usage-chip-text", tabular = true, text_size = "$font.size.xs" },
		}
		return ui.popover(Glass.style({
			open = open,
			anchor = button,
			placement = { side = at, align = "end", offset = 8 },
			w = 312,
			p = "$space.3",
			build = function(): Node
				return breakdown(chat, month, open, on_open)
			end,
		}, "menu"))
	end)
end

return M
