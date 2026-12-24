local ds = require("@ds")
local motion = require("@ds/motion")
local search = require("@app/screens/settings/search")
local constellation = require("@app/screens/shell/constellation")
local Control = require("@app/screens/shell/mission_control")

local M = {}
M.show_glass = false

local function label(key: string): Message
	return ui.t(`settings.appearance.horizon.{key}.label`)
end

M.entries = {} :: { search.Row }
local function index(key: string, section: Message)
	table.insert(M.entries, {
		key = `horizon_{key}`,
		title = label(key),
		section = section,
		terms = ui.t(`settings.appearance.horizon.{key}.terms`),
	})
end
for _, key in { "sidebar_mode", "dock_in_chats", "dock_wave", "ambient_glow" } do
	index(key, ui.t("settings.appearance.horizon.title"))
end
for _, key in { "dock_navigators", "dock_chats", "dock_settings" } do
	index(key, ui.t("settings.appearance.horizon.dock_shortcuts"))
end
index("motion_style", ui.t("settings.appearance.motion"))

local function row(key: string, control: Node, description: (Message | () -> string)?): Node
	return search.anchor(`horizon_{key}`, ds.Settings.Row {
		label = label(key),
		description = description,
		control = control,
	})
end

local function switch(key: string, value: State<boolean>, change: ((boolean) -> ())?, description: Message?): Node
	return row(key, ui.div {
		id = `settings-horizon-{string.gsub(key, "_", "-")}`,
		ds.Switch { value = value, label = label(key), on_change = change },
	}, description)
end

local function shortcut(key: string): Node
	-- Switches need writable booleans. Reflect edits made in Design Mode, too.
	local enabled = ui.use_state(Control.shortcut_enabled(key))
	ui.effect(function()
		enabled:set(Control.shortcut_enabled(key))
	end)
	return switch(`dock_{key}`, enabled, function(on: boolean)
		Control.set_shortcut(key, on)
	end)
end

function M.section(): Node
	return ui.div {
		w_full = true, pt = "$space.5",
		ds.Settings.Section {
			title = ui.t("settings.appearance.horizon.title"),
			ds.Settings.Group {
				row("sidebar_mode", ds.Segmented {
					id = "settings-horizon-sidebar-mode", label = label("sidebar_mode"),
					value = constellation.mode, on_change = constellation.set_mode,
					options = {
						{ value = "hidden", label = ui.t("settings.appearance.horizon.sidebar_mode.hidden") },
						{ value = "rail", label = ui.t("settings.appearance.horizon.sidebar_mode.rail") },
						{ value = "pinned", label = ui.t("settings.appearance.horizon.sidebar_mode.pinned") },
					},
				}, ui.t("settings.appearance.horizon.sidebar_mode.description")),
				switch("dock_in_chats", Control.show_dock, nil, ui.t("settings.appearance.horizon.dock_in_chats.description")),
				switch("dock_wave", Control.wave, nil, ui.t("settings.appearance.horizon.dock_wave.description")),
				row("ambient_glow", ui.div {
					id = "settings-horizon-ambient-glow",
					ds.Slider {
						value = Control.glow, label = label("ambient_glow"), min = 0, max = 100, step = 5, w = 176,
						format = function(v: number): string return `{math.round(v)}%` end,
					},
				}, ui.t("settings.appearance.horizon.ambient_glow.description")),
			},
			ds.Settings.Section {
				title = ui.t("settings.appearance.horizon.dock_shortcuts"),
				ds.Settings.Group {
					shortcut("navigators"),
					shortcut("chats"),
					shortcut("settings"),
				},
			},
		},
	}
end

function M.motion_rows(): Node
	return row("motion_style", ds.Segmented {
		id = "settings-horizon-motion-style", label = label("motion_style"),
		value = motion.style, options = Control.motion_options,
	}, function(): string
		return Control.motion_description(motion.style:get())
	end)
end

return M
