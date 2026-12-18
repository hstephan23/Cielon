local ds = require("@ds")
local control = require("@ds/control")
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

-- Soft blurred desktop tones stand in for the wallpaper behind glass so
-- light and dark translucency stay clear without loud color bands.
local sample_desktop = ui.shader([[
fn fill(input: FillInput) -> vec4<f32> {
	let uv = input.p / max(input.size, vec2(1.));
	var c = mix(vec3(0.085, 0.11, 0.175), vec3(0.145, 0.185, 0.275), smoothstep(0., 1., 1. - uv.y));
	let d1 = (uv - vec2(0.20, 0.28)) * vec2(1.55, 1.35);
	c = mix(c, vec3(0.46, 0.57, 0.71), exp(-dot(d1, d1) * 2.7) * 0.74);
	let d2 = (uv - vec2(0.66, 0.54)) * vec2(1.35, 1.45);
	c = mix(c, vec3(0.67, 0.73, 0.81), exp(-dot(d2, d2) * 2.4) * 0.68);
	let d3 = (uv - vec2(0.89, 0.16)) * vec2(1.8, 1.5);
	c = mix(c, vec3(0.21, 0.20, 0.33), exp(-dot(d3, d3) * 3.0) * 0.68);
	let d4 = (uv - vec2(0.50, 0.90)) * vec2(1.2, 2.2);
	c = mix(c, vec3(0.56, 0.60, 0.68), exp(-dot(d4, d4) * 2.6) * 0.36);
	return vec4(c, 1.);
}
]])

-- A fixed light/dark sample stands in for the desktop. The sky, dimming,
-- pane colors and edges follow the same settings as the real window.
local function preview(): Node
	local pane_r = 10
	local rim_r = pane_r - 1
	local row_r = ui.raw(control.nest(pane_r, 1, "$space.1"), "concentric inside the miniature sidebar pane")
	local function side_row(icon: any, width: string, selected: boolean): Node
		return ui.row {
			w_full = true, h = 24, shrink = 0, px = "$space.2", gap = "$zeron.space.tight",
			items = "center", rounded = row_r,
			bg = if selected then "$zeron.menu.selected" else nil,
			ds.Icon { name = icon, size = 12, color = if selected then "$text.primary" else "$text.tertiary" },
			ui.div {
				w = width, h = 4, rounded = "$radius.full",
				bg = if selected then "$text.primary" else "$text.secondary",
				opacity = if selected then 0.65 else 0.32,
			},
		}
	end
	return ui.div {
		id = "liquid-preview", w_full = true, h = 160, relative = true,
		rounded = "$radius.xl", border = 1, border_color = "$zeron.settings.edge",
		overflow = "hidden", aria_hidden = true, pointer_events = "none",
		bg_shader = sample_desktop,
		Liquid.sky("liquid-preview"),
		ui.row {
			absolute = true, top = 0, bottom = 0, left = 0, right = 0,
			p = "$space.3", gap = "$space.2",
			ui.column {
				id = "liquid-sample-sidebar", bg = "$zeron.sidebar.tint",
				rounded = ui.raw(pane_r, "miniature Liquid inset pane corner"),
				border = 1, border_color = "$zeron.inset.edge", overflow = "hidden",
				w = 152, shrink = 0, min_w = 0, px = "$space.1", py = "$zeron.space.snug", gap = "$space.2",
				Liquid.rim(rim_r),
				ui.row {
					w_full = true, px = "$space.2",
					ds.FadeText { label("sidebar"), text_size = "$font.size.xs", weight = "$font.weight.medium", color = "$text.secondary" },
				},
				ui.column {
					w_full = true, gap = "$space.1",
					side_row("chat-round-line", "68%", true),
					side_row("chat-round-line", "52%", false),
					side_row("folder", "42%", false),
				},
			},
			ui.column {
				grow = 1, min_w = 0, gap = "$space.2",
				ui.column {
					id = "liquid-sample-chat", bg = "$zeron.inset.bg",
					rounded = ui.raw(pane_r, "miniature Liquid inset pane corner"),
					border = 1, border_color = "$zeron.inset.edge", overflow = "hidden",
					grow = 1, min_w = 0, px = "$space.3", py = "$zeron.space.snug", gap = "$space.1",
					Liquid.rim(rim_r),
					ds.FadeText { label("chat"), text_size = "$font.size.xs", weight = "$font.weight.medium", color = "$text.secondary" },
					ui.column {
						w_full = true, grow = 1, justify = "center", gap = "$zeron.space.tight", min_w = 0,
						ui.row {
							w_full = true, justify = "end",
							ui.row {
								px = "$space.2", py = "$zeron.space.tight", rounded = "$radius.full",
								bg = "$zeron.prose.bubble.bg",
								ui.div { w = 84, h = 4, rounded = "$radius.full", bg = "$text.secondary", opacity = 0.45 },
							},
						},
						ui.row {
							items = "center", gap = "$space.2", min_w = 0,
							ds.Avatar { seed = "liquid-preview", size = 18 },
							ui.column {
								grow = 1, min_w = 0, gap = "$space.1",
								ds.FadeText { ui.t("settings.appearance.liquid.sample"), text_size = "$font.size.sm", color = "$text.primary", min_w = 0 },
								ui.div { w = 128, h = 4, rounded = "$radius.full", bg = "$text.secondary", opacity = 0.28 },
							},
						},
					},
				},
				ui.row {
					id = "liquid-sample-input", bg = "$zeron.composer.tint",
					border = 1, border_color = "$zeron.composer.edge", rounded = "$radius.full",
					overflow = "hidden", h = 36, shrink = 0, items = "center",
					pl = "$space.3", pr = "$zeron.space.tight", gap = "$space.2", min_w = 0,
					Liquid.rim(17),
					ds.FadeText { label("input"), text_size = "$font.size.sm", grow = 1, min_w = 0, color = "$text.secondary" },
					ui.row {
						w = 22, h = 22, shrink = 0, items = "center", justify = "center",
						rounded = "$radius.full", bg = "$text.primary",
						ds.Icon { name = "arrow-up", size = 12, color = "$zeron.window" },
					},
				},
			},
		},
	}
end

function M.section(): Node
	return ui.show(Liquid.available, ui.div {
		w_full = true, pt = "$space.5",
		ds.Settings.Section {
			title = ui.t("settings.appearance.liquid.title"),
			trail = ds.Button {
				ui.t("settings.appearance.liquid.reset"), size = "sm", tone = "secondary", on_click = Liquid.reset,
			},
			ui.column {
				w_full = true, gap = "$space.3",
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
			},
		},
	})
end

return M
