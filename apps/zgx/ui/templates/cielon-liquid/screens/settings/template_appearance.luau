local ds = require("@ds")
local Liquid = require("../../ds/liquid")
local search = require("@app/screens/settings/search")

local M = {}
local function label(key: string): Message
	return ui.t(`settings.appearance.liquid.{key}.label`)
end
local function description(key: string): Message
	return ui.t(`settings.appearance.liquid.{key}.description`)
end

M.entries = {} :: { search.Row }
for _, key in { "preset", "sidebar", "chat", "input", "adaptive", "glass_only", "desktop", "dim" } do
	table.insert(M.entries, {
		key = `liquid_{key}`,
		title = label(key),
		section = ui.t("settings.appearance.liquid.title"),
		terms = ui.t(`settings.appearance.liquid.{key}.terms`),
	})
end

function M.wallpaper_hint(): string?
	return if Liquid.clear() then ui.t("settings.appearance.liquid.wallpaper_hint"):get() else nil
end

-- A custom mix is derived from the three values, including after a restart.
local selected = ui.state("liquid_selection", "frosted")
ui.effect(function()
	local name = Liquid.preset()
	if name ~= selected:peek() then selected:set(name) end
end)

local function row(key: string, control: Node, detail: (() -> string?)?): Node
	return search.anchor(`liquid_{key}`, ds.Settings.Row {
		label = label(key),
		description = description(key),
		detail = detail,
		control = control,
	})
end

local function slider(key: string, value: State<number>, min: number): Node
	return row(key, ds.Slider {
		value = value, label = label(key), min = min, max = 100, step = 5, w = 176,
		format = function(v: number): string
			return `{math.round(v)}%`
		end,
	}, function(): string?
		if not Liquid.adaptive:get() then return nil end
		local applied = Liquid.effective(key)
		if not applied or applied <= value:get() then return nil end
		return ui.t("settings.appearance.liquid.applied", { requested = value:get(), applied = applied }):get()
	end)
end

-- A fixed light/dark sample stands in for the desktop. The sky, dimming,
-- pane colors and edges follow the same settings as the real window.
local function preview(): Node
	return ui.div {
		id = "liquid-preview", w_full = true, h = 120, rounded = "$radius.xl",
		overflow = "hidden", aria_hidden = true, pointer_events = "none",
		gradient = {
			angle = 125,
			stops = { { 0, "#253567" }, { 0.36, "#89b9d7" }, { 0.6, "#ffdfbc" }, { 1, "#49396b" } },
		},
		Liquid.sky("liquid-preview"),
		ui.row {
			absolute = true, top = 0, bottom = 0, left = 0, right = 0,
			p = "$space.2", gap = "$space.2",
			ui.column {
				id = "liquid-sample-sidebar", bg = "$zeron.sidebar.tint",
				rounded = "$radius.lg", border = 1, border_color = "$zeron.inset.edge",
				w = 112, min_w = 0, p = "$space.2", gap = "$space.2",
				ds.FadeText { label("sidebar"), text_size = "$font.size.sm", weight = "$font.weight.medium" },
				ui.row {
					items = "center", gap = "$space.1", p = "$space.1",
					rounded = "$radius.sm", bg = "$zeron.menu.selected",
					ds.Icon { name = "folder", size = 13 },
					ui.div { grow = 1, h = 4, rounded = "$radius.full", bg = "$text.secondary", opacity = 0.45 },
				},
				ui.row {
					items = "center", px = "$space.1", gap = "$space.1",
					ds.Icon { name = "chat-round-line", size = 13 },
					ui.div { w = 42, h = 4, rounded = "$radius.full", bg = "$text.secondary", opacity = 0.3 },
				},
			},
			ui.column {
				grow = 1, min_w = 0, gap = "$space.1",
				ui.column {
					id = "liquid-sample-chat", bg = "$zeron.inset.bg",
					rounded = "$radius.lg", border = 1, border_color = "$zeron.inset.edge",
					grow = 1, min_w = 0, px = "$space.3", justify = "center", gap = "$space.1",
					Liquid.rim(),
					ds.FadeText { label("chat"), text_size = "$font.size.sm", weight = "$font.weight.medium" },
					ui.row {
						items = "center", gap = "$space.2", min_w = 0,
						ds.Avatar { seed = "liquid-preview", size = 16 },
						ds.FadeText { ui.t("settings.appearance.liquid.sample"), text_size = "$font.size.sm", color = "$text.secondary", min_w = 0 },
					},
				},
				ui.row {
					id = "liquid-sample-input", bg = "$zeron.composer.tint",
					border = 1, border_color = "$zeron.composer.edge", rounded = "$radius.full",
					h = 34, items = "center", pl = "$space.3", pr = "$space.2", gap = "$space.2", min_w = 0,
					ds.FadeText { label("input"), text_size = "$font.size.sm", grow = 1, min_w = 0, color = "$text.secondary" },
					ui.div {
						rounded = "$radius.full", bg = "$text.primary", p = "$space.1",
						ds.Icon { name = "arrow-up", size = 12, color = "$zeron.window" },
					},
				},
			},
		},
	}
end

function M.section(): Node
	return ui.show(Liquid.available, ds.Settings.Section {
		title = ui.t("settings.appearance.liquid.title"),
		trail = ds.Button {
			ui.t("settings.appearance.liquid.reset"), size = "sm", tone = "secondary", on_click = Liquid.reset,
		},
		preview(),
		ds.Settings.Group {
			row("preset", ds.Select {
				value = selected :: any, name = label("preset"), w = 176,
				placeholder = ui.t("settings.appearance.liquid.custom"),
				options = {
					{ value = "crystal", label = ui.t("settings.appearance.liquid.crystal") },
					{ value = "frosted", label = ui.t("settings.appearance.liquid.frosted") },
					{ value = "smoked", label = ui.t("settings.appearance.liquid.smoked") },
					{ value = "solid", label = ui.t("settings.appearance.liquid.solid") },
				},
				on_change = Liquid.apply,
			}),
			slider("sidebar", Liquid.sidebar, 20),
			slider("chat", Liquid.chat, 20),
			slider("input", Liquid.input, 20),
			ui.column {
				w_full = true,
				row("adaptive", ds.Switch { value = Liquid.adaptive, label = label("adaptive") }),
				ds.Settings.Later(Liquid.enabled, row("glass_only", ds.Switch { value = Liquid.glass_only, label = label("glass_only") })),
				ds.Settings.Later(Liquid.with_sky, slider("desktop", Liquid.desktop, 0)),
				ds.Settings.Later(Liquid.with_sky, slider("dim", Liquid.dim, 0)),
			},
		},
	})
end

return M
