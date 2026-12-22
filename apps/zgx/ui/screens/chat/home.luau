-- New Chat and Navigator share a floating composer and hero anchor. Chat frames
-- the headline with the Celestial Horizon Arc of connected agents. Navigator
-- places the selected Captain above the title.

local shared = require("@app/screens/chat/shared")
local Dock = require("@app/screens/chat/dock")
local Placement = require("@app/screens/chat/composer_place")
local EmptyState = require("@ds/empty_state")
local ds = require("@ds")
local Icon = require("@ds/icon")
local material = require("@ds/material")
local navigator = require("@account/navigator")
local AvatarPicker = require("@app/screens/chat/navigator_avatar_picker")
local NavigatorRobot = require("@app/screens/chat/navigator_robot")
local HorizonArc = require("@app/screens/chat/horizon_arc")
local motion = require("@ds/motion")
local route = require("@app/screens/shell/route")
local boundary = require("@app/screens/shell/boundary")
local finish = require("@ds/decoration").glass

local function first_project(): Node
	return EmptyState {
		icon = "folder-with-files",
		title = ui.t("chat.home.title") :: any,
		body = ui.t("chat.home.body") :: any,
		action = {
			label = ui.t("chat.home.action") :: any,
			icon = "plus",
			on_click = function()
				local add: any = boundary.load("@app/screens/shell/add_project")
				if add then
					add.open()
				end
			end,
		},
	}
end

local function is_light_theme(): boolean
	local kind = ui.theme.kind()
	return kind == "light" or kind == "high-contrast-light"
end

local SWITCH_H = 32
local SWITCH_BORDER = 1
local SWITCH_PAD = 2
local SWITCH_THUMB_H = SWITCH_H - (SWITCH_BORDER + SWITCH_PAD) * 2
local SWITCH_SEG_W = 104

type KindOption = {
	value: "standard" | "navigator",
	label: string,
	icon: Icon.Name,
	accent_when_active: boolean?,
}

local KIND_OPTIONS: { KindOption } = {
	{ value = "standard", label = "Chat", icon = "chat-round-line" },
	{ value = "navigator", label = "Navigator", icon = "star", accent_when_active = true },
}

local HomeKindSwitcher = ui.component(function(props: { value: State<any> }): Node
	local value = props.value
	local index = ui.computed(function(): number
		return if value:get() == "navigator" then 1 else 0
	end)
	local pos = ui.use_state(index:peek())
	local anim: any = nil
	local last_index = index:peek()
	ui.effect(function()
		local cur = index:get()
		if cur == last_index then
			return
		end
		last_index = cur
		if anim then
			anim:cancel()
			anim = nil
		end
		if motion.reduced_now() then
			pos:set(cur)
		else
			anim = anime.animate(pos, { value = cur, duration = motion.ms(180), ease = "out(3)" })
		end
	end)
	ui.on_cleanup(function()
		if anim then
			anim:cancel()
			anim = nil
		end
	end)

	local segments: { Node } = {}
	for _, opt in KIND_OPTIONS do
		local hovered = ui.use_state(false)
		local function chosen(): boolean
			return value:get() == opt.value
		end
		local function pick_label_color(): string
			if chosen() or hovered:get() then
				return "$text.primary"
			end
			return if is_light_theme() then "$text.secondary" else "$text.tertiary"
		end
		table.insert(
			segments,
			ui.row {
				role = "radio",
				checked = chosen,
				focusable = true,
				cursor = "pointer",
				w = ui.raw(SWITCH_SEG_W, "balanced equal-width Home mode pill segment"),
				h_full = true,
				shrink = 0,
				gap = "$zeron.space.tight",
				items = "center",
				justify = "center",
				rounded = "$radius.full",
				color = pick_label_color,
				focus = { outline = 1, outline_offset = -1, outline_color = "$focus.ring" },
				on_hover = function(inside: boolean)
					hovered:set(inside)
				end,
				on_click = function()
					value:set(opt.value)
				end,
				on_key = function(e)
					if e.key == " " or e.key == "Enter" then
						value:set(opt.value)
						return true
					elseif e.key == "ArrowLeft" then
						value:set("standard")
						return true
					elseif e.key == "ArrowRight" then
						value:set("navigator")
						return true
					end
					return false
				end,
				ds.Icon {
					name = opt.icon,
					size = 13,
					glyph_stroke = true,
					color = if opt.accent_when_active
						then function(): string
							if chosen() then
								return "$accent"
							end
							return pick_label_color()
						end
						else nil,
				},
				ui.text {
					opt.label,
					literal = true,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
				},
			}
		)
	end

	return ui.row {
		id = "home-kind-segmented",
		role = "radiogroup",
		label = "Session mode",
		relative = true,
		h = "$control.height",
		w = ui.raw(SWITCH_SEG_W * #KIND_OPTIONS + (SWITCH_BORDER + SWITCH_PAD) * 2, "symmetric capsule width matching two segments plus border and inset"),
		p = "$zeron.space.hair",
		shrink = 0,
		items = "center",
		rounded = "$radius.full",
		border = SWITCH_BORDER,
		border_color = "$zeron.composer.edge",
		bg = function(): string
			if is_light_theme() then
				return "$zeron.secondary.bg"
			end
			return if material.see_through() then "$zeron.composer.tint" else "$zeron.composer.solid"
		end,
		backdrop_blur = function(): number
			if finish and finish.clear() then
				return 0
			end
			return if material.see_through() then 16 else 0
		end,
		shadow = function(): string
			if is_light_theme() then
				return "$zeron.highlight"
			end
			return if material.see_through() then "$zeron.island.shadow" else "$shadow.sm"
		end,
		inset_shadow = if finish then "$zeron.highlight" else nil,
		ui.div {
			id = "home-kind-segmented-thumb",
			absolute = true,
			left = "$zeron.space.hair",
			top = "$zeron.space.hair",
			w = ui.raw(SWITCH_SEG_W, "matches one equal-width Home mode pill segment"),
			h = ui.raw(SWITCH_THUMB_H, "concentric pill thumb height inside 32px bordered capsule"),
			rounded = "$radius.full",
			pointer_events = "none",
			bg = "$zeron.selected.bg",
			border = 1,
			border_color = function(): string
				return if is_light_theme() then "$border.subtle" else "$border"
			end,
			shadow = "$shadow.sm",
			inset_shadow = if finish then "$zeron.selected.highlight" else nil,
			x = function(): number
				return pos:get() * SWITCH_SEG_W
			end,
		},
		table.unpack(segments),
	}
end)

-- Each trigger anchors the same picker to itself so that it can flip
-- on a short screen and return keyboard focus to the button that opened it.
local function avatar_picker(trigger: Node, picking_avatar: State<boolean>): Node
	return ui.popover(ds.Menu.panel {
		label = "Navigator icon",
		open = picking_avatar,
		anchor = trigger,
		placement = { side = "bottom", align = "center" },
		w = ui.raw(416, "eight avatar choices per row with room to cover the headline"),
		p = "$space.3",
		build = function(): Node
			return ui.div {
				id = "home-avatar-picker",
				w_full = true,
				AvatarPicker.Picker {
					value = function(): string?
						local av = navigator.new_avatar:get()
						return if av == "random" then nil else av
					end,
					include_random = true,
					compact = true,
					on_select = function(id: string?)
						navigator.select_new_avatar(id)
						picking_avatar:set(false)
					end,
				},
			}
		end,
	})
end

local function avatar_control(): Node
	local picking_avatar = ui.use_state(false)
	local trigger = ds.Button {
		size = "xs",
		tone = function()
			return if picking_avatar:get() then "secondary" else "ghost"
		end :: any,
		on_click = function()
			picking_avatar:toggle()
		end,
		ui.row {
			items = "center",
			gap = "$space.1",
			ui.presence(function(): string
				local av = navigator.new_avatar:get()
				return if av and av ~= "" and av ~= "random" then navigator.avatar_src(av, nil) else ""
			end, function(src: string): Node
				if src == "" then
					return ds.Icon { name = "star", size = 12, color = "$accent" }
				end
				local side = ui.raw(18, "icon chip preview")
				return ui.image { src = src, w = side, h = side, fit = "cover", rounded = "$radius.full" }
			end),
			ui.text {
				function(): string
					return `Icon: {navigator.avatar_label(navigator.new_avatar:get())}`
				end,
				literal = true,
				text_size = "$font.size.xs",
			},
		},
	}
	return avatar_picker(trigger, picking_avatar)
end

local home_pane_w = ui.state("chat_home_pane_w", 960)
local home_pane_h = ui.state("chat_home_pane_h", 680)
local home_headline_entered = ui.state("chat_home_headline_entered", false)

local Home = ui.component(function(): Node
	local zone = shared.drop_zone("home")
	local pane_w = home_pane_w
	local pane_h = home_pane_h
	local headline_entered = home_headline_entered
	local picking_avatar = ui.use_state(false)
	local wave_trigger = ui.use_state(0)
	local threads_state = ui.use_state(tostring(navigator.new_max_concurrent:peek() or 0))
	local worker_access_state = ui.use_state(navigator.new_worker_access:peek() or "")

	ui.effect(function()
		local n = navigator.new_max_concurrent:get() or 0
		local s = tostring(n)
		if threads_state:peek() ~= s then
			threads_state:set(s)
		end
	end)

	ui.effect(function()
		local wa = navigator.new_worker_access:get() or ""
		if worker_access_state:peek() ~= wa then
			worker_access_state:set(wa)
		end
	end)

	local on_home = ui.computed(function(): boolean
		return route.current:get().name == "home"
	end)

	local was_nav_home = on_home:peek() and navigator.new_kind:peek() == "navigator"
	ui.effect(function()
		local active = on_home:get() and navigator.new_kind:get() == "navigator"
		if active then
			navigator.ensure_loaded()
			if not was_nav_home then
				local av = navigator.new_avatar:peek()
				if av == "" or av == "random" then
					navigator.roll_random_avatar(nil)
				end
			end
		else
			picking_avatar:set(false)
		end
		was_nav_home = active
	end)

	local drafting = ui.computed(function(): boolean
		if not on_home:get() then
			return false
		end
		local txt = shared.text:get() or ""
		local cargo = shared.cargo:get()
		return #txt > 0 or (cargo ~= nil and #cargo > 0)
	end)

	local show_headline = ui.computed(function(): boolean
		return on_home:get() and (not route.needs_project:get()) and pane_h:get() >= 380
	end)

	local show_chat_hero = ui.computed(function(): boolean
		return show_headline:get() and navigator.new_kind:get() ~= "navigator"
	end)

	local show_navigator = ui.computed(function(): boolean
		return show_headline:get() and navigator.new_kind:get() == "navigator"
	end)

	-- Exact pixel anchor of the floating Composer (mirrors screens/chat/composer.luau)
	local function composer_top(): number
		local h = pane_h:get()
		local tall = shared.dock_h:get()
		if tall <= 0 then
			tall = 148
		end
		local rest = shared.dock_rest:get()
		if rest <= 0 then
			rest = math.min(tall, 160)
		end
		local offset = Placement.new_offset(h, rest, tall, Dock.GAP, Dock.hero_offset())
		return h / 2 + offset
	end

	local function composer_bottom(): number
		local tall = shared.dock_h:get()
		if tall <= 0 then
			tall = 148
		end
		return composer_top() + math.max(tall, 96)
	end

	local headline_top = ui.computed(function(): number
		return math.max(36, math.floor(composer_top() - 90))
	end)

	local switcher_top = ui.computed(function(): number
		local min_top = if drafting:get() then 48 else 82
		return math.max(min_top, math.floor(composer_top() - 48))
	end)

	-- Reserve 12 points above the hero and 8 before the headline.
	-- Both Chat's Horizon Arc and Navigator's Captain share this exact slot.
	local hero_size = ui.computed(function(): number
		local h = pane_h:get()
		local preferred = if h >= 560 then 156 elseif h >= 460 then 112 else 72
		return math.min(preferred, headline_top:get() - 20)
	end)

	local function hero_top(): number
		return headline_top:get() - 8 - hero_size:get()
	end

	local function hero_side(): number
		return ui.raw(hero_size:get(), "Navigator button matches the illustration square")
	end

	local function activate_hero()
		wave_trigger:add(1)
		picking_avatar:toggle()
	end

	local nav_controls_top = ui.computed(function(): number
		return math.floor(composer_bottom() + 14)
	end)

	local headline_opacity = motion.tween(drafting, { from = 1, to = 0, duration = 260, ease = "outQuad" })
	local headline_y = motion.spring(ui.computed(function(): number
		if not drafting:get() then
			return 0
		end
		return -math.min(16, hero_top() - 9)
	end), { stiffness = 240, damping = 28 })

	return ui.overlay {
		id = "chat-home",
		hook = "chat.home",
		relative = true,
		w_full = true,
		h_full = true,
		min_h = 0,
		bg = function(): string
			return if finish and finish.clear() then "$zeron.inset.bg" else "#00000000"
		end,
		on_resize = function(size: { w: number, h: number })
			if size.w >= 1 and math.abs(pane_w:peek() - size.w) >= 2 then
				pane_w:set(size.w)
			end
			if size.h >= 1 and math.abs(pane_h:peek() - size.h) >= 2 then
				pane_h:set(size.h)
			end
		end,
		on_file_hover = zone.on_file_hover,
		on_file_drop = zone.on_file_drop,
		drop_when = zone.drop_when,
		on_drag_over = zone.on_drag_over,
		on_drag_leave = zone.on_drag_leave,
		on_hover = zone.on_hover,
		on_drop = zone.on_drop,
		-- Celestial Horizon Arc of connected agents above the Chat headline
		ui.show(show_chat_hero, function(): Node
			return ui.row {
				id = "home-chat-hero",
				absolute = true,
				left = ui.raw(0, "span the home pane to center the Horizon Arc"),
				right = ui.raw(0, "span the home pane to center the Horizon Arc"),
				top = function(): number
					return ui.raw(hero_top(), "anchor the Horizon Arc above the headline")
				end,
				justify = "center",
				y = headline_y,
				opacity = headline_opacity,
				pointer_events = "none",
				HorizonArc.HorizonArc {
					height = hero_size,
					pane_w = pane_w,
					drafting = drafting,
				},
			}
		end),
		ui.show(show_navigator, function(): Node
			return ui.row {
				id = "home-navigator-hero",
				absolute = true,
				left = ui.raw(0, "span the home pane to center the Captain"),
				right = ui.raw(0, "span the home pane to center the Captain"),
				top = function(): number
					return ui.raw(hero_top(), "anchor the Captain above the headline")
				end,
				justify = "center",
				y = headline_y,
				opacity = headline_opacity,
				pointer_events = "none",
				avatar_picker(ui.div {
					id = "home-navigator-logo",
					w = hero_side,
					h = hero_side,
					shrink = 0,
					cursor = "pointer",
					pointer_events = "auto",
					tooltip = "Change Navigator icon",
					role = "button",
					label = "Change Navigator icon",
					expanded = picking_avatar,
					focusable = true,
					disabled = drafting,
					rounded = "$radius.full",
					focus = { outline = "$zeron.focus.width", outline_color = "$zeron.focus.ring", outline_offset = "$zeron.focus.offset" },
					on_hover = function(inside: boolean)
						if inside then
							wave_trigger:add(1)
						end
					end,
					on_key = function(e): boolean
						if e.key == " " or e.key == "Enter" then
							activate_hero()
							return true
						end
						return false
					end,
					on_click = activate_hero,
					ui.presence(navigator.home_avatar_id, function(id: string): Node
						return NavigatorRobot.WavingRobot {
							rig = navigator.waving_rig_for(id, nil),
							size = hero_size,
							drafting = drafting,
							wave_trigger = wave_trigger,
						}
					end),
				}, picking_avatar),
			}
		end),
		-- Both headings share the same text-only row. The Chat entrance
		-- belongs to that text alone, even if the mode changes mid-animation.
		ui.show(show_headline, function()
			return ui.row {
				id = "home-headline-row",
				absolute = true,
				left = 0,
				right = 0,
				top = function()
					return headline_top:get()
				end,
				px = "$space.6",
				justify = "center",
				items = "center",
				pointer_events = "none",
				y = headline_y,
				opacity = headline_opacity,
				ui.presence(navigator.new_kind, function(kind: string): Node
					return ui.text {
						if kind == "navigator" then ui.t("chat.home.navigator_headline") else ui.t("chat.home.headline"),
						text_size = ui.raw(28, "centered New Chat display heading"),
						line_height = ui.raw(34, "single line above the mode switch"),
						weight = "$font.weight.medium",
						letter_spacing = ui.raw(-0.6, "display heading tracking"),
						color = "$text.primary",
						align = "center",
						on_mount = function(el: Element)
							if kind == "navigator" or headline_entered:peek() then
								return
							end
							headline_entered:set(true)
							if not motion.reduced_now() then
								anime.animate(el, {
									opacity = { 0, 1 },
									y = { 18, 0 },
									blur = { 8, 0 },
									delay = 80,
									duration = 960,
									ease = "cubicBezier(0.22, 1, 0.36, 1)",
								})
							end
						end,
					}
				end),
			}
		end),
		-- Clear, non-overlapping Chat | Navigator pill switcher directly above the Composer
		ui.show(show_headline, function()
			return ui.row {
				id = "home-kind-switch",
				absolute = true,
				left = 0,
				right = 0,
				top = function()
					return switcher_top:get()
				end,
				px = "$space.6",
				justify = "center",
				pointer_events = "none",
				ui.div {
					pointer_events = "auto",
					HomeKindSwitcher { value = navigator.new_kind :: any },
				},
			}
		end),
		-- Navigator fleet, reviewer, and avatar icon controls cleanly below the Composer
		ui.show(show_navigator, function()
			return ui.row {
				id = "home-navigator-controls",
				absolute = true,
				left = 0,
				right = 0,
				top = function()
					return nav_controls_top:get()
				end,
				px = "$space.6",
				justify = "center",
				pointer_events = "none",
				ui.column {
					items = "center",
					gap = "$space.2",
					pointer_events = "auto",
					ui.row {
						items = "center",
						justify = "center",
						flex_wrap = true,
						gap = "$space.2",
						ds.Dropdown {
							value = navigator.new_crew :: any,
							label = "Fleet preset",
							tone = "chip",
							search = false,
							items = function(): { any }
								local items = {}
								for _, p in navigator.presets:get() do
									table.insert(items, { value = p.id, label = p.name })
								end
								return items
							end,
							on_choose = function(v: string)
								navigator.select_new_crew(v)
							end,
						},
						ds.Dropdown {
							value = threads_state :: any,
							tone = "chip",
							search = false,
							items = {
								{ value = "0", label = "Threads: Auto" },
								{ value = "2", label = "2 threads" },
								{ value = "4", label = "4 threads" },
								{ value = "6", label = "6 threads" },
								{ value = "8", label = "8 threads" },
								{ value = "12", label = "12 threads" },
							},
							on_choose = function(v: string)
								navigator.new_max_concurrent:set(tonumber(v) or 0)
							end,
						},
						ds.Dropdown {
							value = worker_access_state :: any,
							tone = "chip",
							search = false,
							say = function(): string
								local explicit = worker_access_state:get() or ""
								if explicit ~= "" then
									return `Workers: {navigator.access_label(explicit)}`
								end
								local preset = navigator.preset_by_id(navigator.new_crew:get())
								local eff = navigator.effective_worker_access_policy(nil, preset)
								return `Workers: {navigator.access_label(eff)}`
							end,
							items = {
								{ value = "", label = "Fleet default", description = "Follows selected Fleet & Navigator setting" },
								{ value = "inherit", label = "Match Navigator", description = "Follows the chat's live Access pill" },
								{ value = "supervised", label = "Supervised" },
								{ value = "auto-accept-edits", label = "Auto-accept edits" },
								{ value = "auto", label = "Auto" },
								{ value = "full-access", label = "Full access" },
							},
							on_choose = function(v: string)
								navigator.new_worker_access:set(v)
							end,
						},
						ds.Button {
							size = "xs",
							tone = function()
								return if navigator.effective_new_reviewer() then "primary" else "secondary"
							end :: any,
							on_click = function()
								local eff = navigator.effective_new_reviewer()
								navigator.new_reviewer:set(if eff then "off" else "on")
							end,
							function(): string
								return if navigator.effective_new_reviewer() then "Reviewer: On" else "Reviewer: Off"
							end,
						},
						avatar_control(),
						ds.Button {
							id = "home-navigator-configure",
							size = "xs",
							tone = "ghost",
							on_click = function()
								picking_avatar:set(false)
								navigator.open_crew_settings(nil)
							end,
							ui.row {
								items = "center",
								gap = "$space.1",
								ds.Icon { name = "tuning", size = 12 },
								ui.text { "Configure", literal = true, text_size = "$font.size.xs" },
							},
						},
					},
				},
			}
		end),
		-- Preserved plugin slot & zero-project EmptyState
		ui.column {
			w_full = true,
			h_full = true,
			min_h = 0,
			items = "center",
			justify = "center",
			pointer_events = "none",
			ui.show(function(): boolean
				return not route.needs_project:get()
			end, function()
				return ui.slot("chat.home", { w_full = true, items = "center", gap = "$space.3", mb = "$space.8" })
			end),
			ui.show(function(): boolean
				return route.needs_project:get()
			end, function()
				return ui.div {
					pointer_events = "auto",
					mt = ui.raw(-38, "half the title strip up: centred on the window, as the eye reads it"),
					first_project(),
				}
			end),
		},
	}
end)

return Home
