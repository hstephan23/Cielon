-- The main window's title bar: the design system's (ds.TitleBar: the window's buttons, the sidebar's toggle, back and forward, at Zeron's places), over the window

local finish = require("@ds/decoration").glass
local ds = require("@ds")
local Menu = require("@ds/menu")
local auth = require("@account/auth")
local route = require("@app/screens/shell/route")
local splits = require("@app/screens/shell/split")
local fit = require("@app/screens/shell/fit")
local boundary = require("@app/screens/shell/boundary")
local locale = require("@ds/locale")
local shell_view = require("@app/screens/shell/view")
local updates = require("@app/screens/shell/updates")
local streamer = require("@app/screens/shell/streamer")
local keys = require("@app/screens/shell/keys")
local constellation = require("@app/screens/shell/constellation")
local HorizonDeck = require("@app/screens/chat/horizon_deck")

local function tip_with_key(label_key: string, command_id: string): () -> string
	return function(): string
		local label = locale.s(label_key)
		local combo = keys.combo(command_id)
		if combo == "" then
			return label
		end
		return `{label} ({ui.shortcut_text(combo)})`
	end
end

export type Props = {
	collapsed: State<boolean>,
	files: State<boolean>,
	art: () -> boolean,
	caption_over_art: boolean?,
	panel_on_home: boolean?,
}

local function corner_card(size: number): Node
	local s = size / 24
	local stroke = 1.75
	local function raw(v: number): any
		return ui.raw(v, "the glyph's own geometry, scaled from its 24-unit source")
	end
	return ui.div {
		w = size,
		h = size,
		shrink = 0,
		ui.div {
			absolute = true,
			left = (3 - stroke / 2) * s,
			top = (4 - stroke / 2) * s,
			w = (18 + stroke) * s,
			h = (16 + stroke) * s,
			rounded = raw((4 + stroke / 2) * s),
			border = "$zeron.glyph.stroke",
			border_color = "$zeron.bar.ink",
		},
		ui.div {
			absolute = true,
			right = 6.5 * s,
			top = 7.5 * s,
			w = 5.5 * s,
			h = 4.5 * s,
			rounded = raw(0.875 * s),
			bg = "$zeron.bar.ink",
		},
	}
end

return function(props: Props): Node
	local size = ds.island.metrics().control
	local function lanes(): any
		return boundary.load("@app/screens/chat/lanes")
	end
	local function badge(): number
		local l = lanes()
		return if l and l.badge then (l.badge :: any)() else 0
	end
	local split_open = ui.use_state(false)
	local function is_split(): boolean
		return route.current:get().name == "session" and #splits.members:get() >= 2
	end
	local function split_layout_control(): Node
		local trigger = ds.IconButton {
			id = "titlebar-split-layout",
			label = ui.t("shell.split.layout"),
			tooltip = ui.t("shell.split.layout_tooltip"),
			tooltip_side = "bottom",
			w = size,
			h = size,
			tone = "bar",
			lit = function(): boolean
				return split_open:get() or splits.zoom_active:get() ~= nil
			end,
			on_click = function()
				split_open:set(not split_open:peek())
			end,
			ds.Icon { name = "split-columns", size = 15, glyph_stroke = true },
		}
		return ui.popover(Menu.panel {
			id = "split-layout-popover",
			open = split_open,
			anchor = trigger,
			placement = { side = "bottom", align = "end", offset = 6 },
			w = ui.raw(216, "split layout picker menu width"),
			p = "$space.1",
			Menu.Row {
				id = "split-layout-studio",
				icon = "split-columns",
				label = locale.t("shell.split.studio"),
				checked = function(): boolean
					return splits.zoom_active:get() == nil and splits.layout_kind() == "studio"
				end,
				on_click = function()
					split_open:set(false)
					splits.arrange("studio")
				end,
			},
			Menu.Row {
				id = "split-layout-grid",
				icon = "widget",
				label = locale.t("shell.split.grid"),
				checked = function(): boolean
					return splits.zoom_active:get() == nil and splits.layout_kind() == "grid"
				end,
				on_click = function()
					split_open:set(false)
					splits.arrange("grid")
				end,
			},
			Menu.Row {
				id = "split-layout-columns",
				icon = "split-columns",
				label = locale.t("shell.split.columns"),
				checked = function(): boolean
					return splits.zoom_active:get() == nil and splits.layout_kind() == "columns"
				end,
				on_click = function()
					split_open:set(false)
					splits.arrange("columns")
				end,
			},
			Menu.Rule {},
			Menu.Row {
				id = "split-layout-zoom",
				icon = function(): any
					return if splits.zoom_active:get() ~= nil then "collapse-arrows" else "expand-arrows"
				end,
				label = function(): string
					return locale.s(if splits.zoom_active:get() ~= nil then "shell.split.restore" else "shell.split.zoom")
				end,
				on_click = function()
					split_open:set(false)
					splits.toggle_zoom()
				end,
			},
			Menu.Rule {},
			Menu.Row {
				id = "split-layout-lens-chat",
				icon = "chat-round-line",
				label = locale.t("shell.split.lens_chat"),
				checked = function(): boolean
					return splits.focused_lens:get() == "chat"
				end,
				on_click = function()
					split_open:set(false)
					splits.set_lens(splits.focused:peek(), "chat")
				end,
			},
			Menu.Row {
				id = "split-layout-lens-files",
				icon = "folder",
				label = locale.t("shell.split.lens_files"),
				checked = function(): boolean
					return splits.focused_lens:get() == "files"
				end,
				on_click = function()
					split_open:set(false)
					splits.set_lens(splits.focused:peek(), "files")
				end,
			},
			Menu.Row {
				id = "split-layout-lens-preview",
				icon = "global",
				label = locale.t("shell.split.lens_preview"),
				checked = function(): boolean
					return splits.focused_lens:get() == "preview"
				end,
				on_click = function()
					split_open:set(false)
					splits.set_lens(splits.focused:peek(), "preview")
				end,
			},
		})
	end
	local actions = ui.row {
		id = "titlebar-actions",
		items = "center",
		gap = "$zeron.island.group",
		HorizonDeck.TitleActions(),
		ui.show(function(): boolean
			return route.current:get().name == "home" and route.home_view:get() == "overview"
		end, function(): Node
			return ui.button {
				id = "mission-command", label = "Command palette",
				tooltip = ds.Tooltip {
					function(): string
						local combo = keys.combo("shell.palette")
						return if combo == "" then "Command palette" else `Command palette ({ui.shortcut_text(combo)})`
					end,
				},
				cursor = "pointer",
				rounded = "$radius.md", gap = "$space.1", items = "center", px = "$space.2", h = size,
				border = 1, border_color = "$border.subtle", bg = "#00000000", hover = { bg = "$hover" },
				on_click = function() shell_view.palette:set(true) end,
				ds.Icon { name = "search", size = 14, color = "$text.secondary" },
				ui.text {
					function(): string
						local combo = keys.combo("shell.palette")
						return if combo == "" then "" else ui.shortcut_text(combo)
					end,
					literal = true, text_size = "$font.size.xs", color = "$text.secondary",
				},
			}
		end),
		streamer.Indicator(),
		ui.show(function(): boolean
			return not streamer.active:get() and updates.shown()
		end, function(): Node
			return updates.Button {}
		end),
		ui.show(function(): boolean
			return is_split() and splits.zoom_active:get() ~= nil
		end, function(): Node
			return ds.IconButton {
				id = "titlebar-split-unzoom",
				label = ui.t("shell.split.restore"),
				tooltip = ui.t("shell.split.restore"),
				tooltip_side = "bottom",
				w = size,
				h = size,
				tone = "bar",
				lit = true,
				on_click = function()
					splits.unzoom()
				end,
				ds.Icon { name = "collapse-arrows", size = 14, glyph_stroke = true },
			}
		end),
		ui.show(is_split, split_layout_control),
		ui.show(function(): boolean
			return not streamer.active:get() and auth.signed_in:get() and route.current:get().name == "session"
		end, function(): Node?
			local controls: any = boundary.load("@app/screens/chat/share_controls")
			return if controls then controls.View() else nil
		end),
		ui.show(
			function(): boolean
				local l = lanes()
				return route.current:get().name == "session" and l ~= nil and l.on ~= nil and (l.on :: any)() == true
			end,
			ui.div {
				relative = true,
				ds.IconButton {
					id = "titlebar-session-details",
					label = function(): string
						local l = lanes()
						local open = l and l.shown and (l.shown :: any)()
						return locale.s(if open then "shell.title_bar.hide_details" else "shell.title_bar.show_details")
					end,
					tooltip_side = "bottom",
					w = size,
					h = size,
					tone = "bar",
					lit = function(): boolean
						local l = lanes()
						return l ~= nil and l.shown ~= nil and (l.shown :: any)() == true
					end,
					on_click = function()
						local l = lanes()
						if l and l.toggle then
							(l.toggle :: any)()
						end
					end,
					corner_card(16),
				},
				ui.show(
					function(): boolean
						return badge() > 0
					end,
					ui.row {
						absolute = true,
						right = -2,
						top = -2,
						h = 13,
						min_w = 13,
						px = ui.raw(3, "production's titlebar count badge (running_pill.rs): its digits 3 in from its round ends"),
						items = "center",
						justify = "center",
						rounded = "$radius.full",
						bg = "$zeron.status.working",
						pointer_events = "none",
						ui.text {
							function(): string
								local n = badge()
								return if n > 99 then "99+" else tostring(n)
							end,
							text_size = "$font.size.xs",
							weight = "$font.weight.medium",
							color = "$background",
							tabular = true,
						},
					}
				),
			}
		),
		ui.show(function(): boolean
			return props.files:get() and fit.current:get().right
		end, ui.presence(function(): string
			return if shell_view.expanded:get() then "collapse" else "expand"
		end, function(which: string): Node
			return ds.IconButton {
				id = "panel-expand",
				label = if which == "collapse" then ui.t("panel.strip.collapse") else ui.t("panel.strip.expand"),
				tooltip_side = "bottom",
				w = size,
				h = size,
				tone = "bar",
				on_click = shell_view.toggle_expanded,
				ds.Icon { name = if which == "collapse" then "collapse-arrows" else "expand-arrows", size = 14, glyph_stroke = true },
			}
		end)),
		ui.show(
			function(): boolean
				local name = if props.panel_on_home == true then route.chat:get().name else route.current:get().name
				return name == "session" or name == "plugin" or (props.panel_on_home == true and name == "home")
			end,
			ds.IconButton {
				label = ui.t("shell.title_bar.panel"),
				tooltip = function(): string
					local combo = keys.combo("shell.toggle_files")
					if combo == "" then
						return locale.s("shell.title_bar.panel")
					end
					return locale.s("shell.title_bar.panel_tooltip", { key = ui.shortcut_text(combo) })
				end,
				tooltip_side = "bottom",
				w = size,
				h = size,
				tone = "bar",
				on_click = function()
					fit.toggle_panel()
				end,
				ds.SidebarIcon { open = props.files, side = "right", size = 16, ink = "$zeron.bar.ink" },
			}
		),
	}
	return ui.div {
		id = "titlebar",
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		pointer_events = "none",
		ds.TitleBar {
			collapsed = props.collapsed,
			on_toggle = function()
				if route.current:peek().name == "settings" then
					shell_view.collapsed:set(not shell_view.collapsed:peek())
				else
					constellation.toggle_drawer()
				end
			end,
			toggle_tooltip = tip_with_key("ds.title_bar.toggle_sidebar", "shell.toggle_sidebar"),
			island = function(): boolean
				return finish ~= nil and finish.enabled()
			end,
			can_back = route.can_back,
			can_forward = route.can_forward,
			on_back = route.back,
			on_forward = route.forward,
			back_tooltip = tip_with_key("common.back", "router.back"),
			forward_tooltip = tip_with_key("ds.title_bar.forward", "router.forward"),
			actions = actions,
			actions_island = function(): boolean
				return finish ~= nil and finish.enabled()
			end,
			caption_over_art = props.caption_over_art,
			actions_width = shell_view.titlebar_actions_width,
		},
		HorizonDeck.BridgePill(),
	}
end
