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

local function row(key: string, control: Node): Node
	return search.anchor(`liquid_{key}`, ds.Settings.Row {
		label = label(key),
		description = description(key),
		control = control,
	})
end

local function slider(key: string, value: State<number>, min: number): Node
	return row(key, ds.Slider {
		value = value, label = label(key), min = min, max = 100, step = 5, w = 176,
		format = function(v: number): string
			return `{math.round(v)}%`
		end,
	})
end

-- Use the actual panel tokens over a sample image so even a hidden chat
-- and its composer can be previewed from Settings.
local function preview(): Node
	local function sample(key: string, token: string, width: number?): Node
		return ui.row {
			id = `liquid-sample-{key}`, bg = token,
			rounded = "$radius.md", items = "center", justify = "center",
			grow = if width then 0 else 1, w = width, min_w = 0, px = "$space.2",
			border = 1, border_color = "$zeron.inset.edge",
			ds.Text { label(key), style = "caption" },
		}
	end
	return ui.div {
		id = "liquid-preview", w_full = true, h = 94, rounded = "$radius.xl",
		overflow = "hidden", aria_hidden = true, pointer_events = "none",
		ui.image {
			src = "assets/art/glass-sky.webp", w_full = true, h_full = true, fit = "cover",
		},
		ui.row {
			absolute = true, top = 0, bottom = 0, left = 0, right = 0,
			p = "$space.2", gap = "$space.2",
			sample("sidebar", "$zeron.sidebar.tint", 106),
			ui.column {
				grow = 1, min_w = 0, gap = "$space.1",
				sample("chat", "$zeron.inset.bg", nil),
				sample("input", "$zeron.composer.tint", nil),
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
