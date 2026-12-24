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
local NavIdentity = require("@app/screens/chat/navigator_identity")
local NavigatorRobot = require("@app/screens/chat/navigator_robot")
local HorizonArc = require("@app/screens/chat/horizon_arc")
local Compass = require("@app/screens/chat/home_compass")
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
}

local KIND_OPTIONS: { KindOption } = {
	{ value = "standard", label = "Chat", icon = "chat-round-line" },
	{ value = "navigator", label = "Navigator", icon = "star" },
}

local HomeKindSwitcher = ui.component(function(props: { value: State<any>, progress: Readable<number> }): Node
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
				-- The 13pt glyph already has 3.5pt on either side in its 20pt
				-- badge slot. Balance that space without moving the badge target.
				gap = "$zeron.space.hair",
				pr = "$space.1",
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
				Compass.slot(opt.value == "navigator", chosen, props.progress, ds.Icon {
					name = opt.icon,
					size = 13,
					glyph_stroke = true,
				}),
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
			-- Numeric insets start inside the track's border.
			left = SWITCH_PAD,
			top = SWITCH_PAD,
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

local function identity_editor(on_customize: (() -> ())?): Node
	local original = ui.use_state(navigator.new_accent_mode:peek() == "original")
	local name = navigator.new_name:peek()
	return NavIdentity.Editor {
		avatar_id = navigator.home_avatar_id,
		project_id = function(): string? return route.current:get().project end,
		name = navigator.new_name,
		hue = navigator.new_accent_hue,
		is_original = original,
		on_customize = on_customize,
		on_change = function()
			-- Editing a name alone leaves an automatic color automatic.
			if name ~= navigator.new_name:peek() then
				name = navigator.new_name:peek()
				return
			end
			navigator.new_accent_explicit:set(true)
			navigator.new_accent_mode:set(if original:peek() then "original" else "custom")
		end,
	}
end

local function identity_control(open: State<boolean>, palette: State<navigator.NavigatorPalette>): Node
	local trigger = ds.Button {
		id = "home-navigator-identity",
		size = "xs",
		tone = "ghost",
		shape = "pill",
		label = "Navigator name and color",
		tooltip = "Edit Navigator name and color",
		tooltip_placement = { side = "bottom", align = "center", offset = 6 },
		expanded = open,
		min_w = 0,
		gap = "$zeron.space.tight",
		border = 1,
		border_color = "$border.subtle",
		on_click = function() open:toggle() end,
		ui.div {
			w = 8, h = 8, shrink = 0,
			rounded = "$radius.full",
			bg = function(): string return ui.raw(palette:get().color, "the Navigator's selected accent") end,
			border = 1, border_color = "$border.subtle",
		},
		ds.FadeText {
			function(): string
				return navigator.display_name(navigator.new_name:get(), navigator.home_avatar_id(), nil)
			end,
			shrink = 1,
			max_w = ui.raw(116, "leave room for fleet and mission options beside long names"),
			text_size = "$font.size.sm",
		},
		ds.Icon { name = "pen", size = 12, color = "$text.tertiary" },
	}
	return ui.popover(ds.Menu.panel {
		id = "home-navigator-identity-popover",
		open = open,
		anchor = trigger,
		label = "Navigator name and color",
		placement = { side = "top", align = "center" },
		w = ui.raw(304, "Navigator identity preview and six color choices"),
		p = "$space.3",
		build = function(): Node return identity_editor(nil) end,
	})
end

-- Anchor to the Captain so the picker can flip on short screens and return focus.
local function avatar_picker(trigger: Node, picking_avatar: State<boolean>): Node
	return ui.popover(ds.Menu.panel {
		label = "Navigator icon",
		open = picking_avatar,
		anchor = trigger,
		placement = { side = "bottom", align = "center" },
		w = ui.raw(416, "eight avatar choices per row with room to cover the headline"),
		p = "$space.3",
		build = function(): Node
			local customize = ui.use_state(false)
			return ui.column {
				id = "home-avatar-picker",
				w_full = true,
				ui.show(customize, function(): Node
					return ui.column {
						w_full = true, gap = "$space.2",
						ds.Button {
							size = "xs", tone = "ghost", self = "start",
							on_click = function() customize:set(false) end,
							ds.Icon { name = "alt-arrow-left", size = 12 },
							ui.text { "Navigator icon", literal = true },
						},
						identity_editor(nil),
					}
				end, function(): Node
					return ui.column {
						w_full = true, gap = "$space.2",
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
						ds.Menu.Rule(),
						identity_editor(function() customize:set(true) end),
					}
				end),
			}
		end,
	})
end

local function mission_summary(): string
	local access = navigator.new_worker_access:get()
	if access == "" then
		local preset = navigator.preset_by_id(navigator.new_crew:get())
		access = navigator.effective_worker_access_policy(nil, preset)
	end
	local summary = navigator.access_label(access)
	if navigator.effective_new_reviewer() then
		summary ..= " · Reviewer"
	end
	local threads = navigator.new_max_concurrent:get()
	if threads > 0 then
		summary ..= ` · {threads} threads`
	end
	return summary
end

local function option_row(label: string, control: Node): Node
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.2",
		ui.text {
			label,
			literal = true,
			grow = 1,
			min_w = 0,
			text_size = "$font.size.sm",
			color = "$text.primary",
		},
		control,
	}
end

local function option_trigger(
	id: string,
	label: string,
	summary: () -> string,
	open: State<boolean>,
	toggle: () -> (),
	arrow: (() -> string)?
): Node
	return ds.Button {
		id = id,
		size = "xs",
		tone = "ghost",
		label = label,
		tooltip = label,
		tooltip_placement = { side = "bottom", align = "center", offset = 6 },
		expanded = open,
		min_w = 0,
		gap = "$space.1",
		on_click = toggle,
		ds.FadeText { summary, shrink = 1, text_size = "$font.size.sm" },
		ds.Icon {
			name = "alt-arrow-down",
			size = 12,
			color = arrow or "$text.tertiary",
		},
	}
end

local function mission_options(open: State<boolean>): Node
	local trigger = option_trigger("home-navigator-options", "Mission options", mission_summary, open, function()
		open:toggle()
	end, function(): string
		local active = navigator.effective_new_reviewer()
			or navigator.new_reviewer:get() ~= ""
			or navigator.new_worker_access:get() ~= ""
			or navigator.new_max_concurrent:get() > 0
		return if active then "$accent" else "$text.tertiary"
	end)
	return ui.popover(ds.Menu.panel {
		id = "home-navigator-options-popover",
		open = open,
		anchor = trigger,
		label = "Mission options",
		placement = { side = "top", align = "center" },
		w = ui.raw(272, "fit the worker access label and the longest policy choice side by side"),
		p = "$zeron.space.snug",
		build = function(): Node
			local field_w = ui.raw(148, "align both selects with room for Auto-accept edits and the chevron")
			local reviewer = ui.use_state(false)
			ui.effect(function()
				reviewer:set(navigator.effective_new_reviewer())
			end)
			return ui.column {
				w_full = true,
				gap = "$space.2",
				option_row("Threads", ds.Select {
					name = "Threads",
					size = "sm",
					w = field_w,
					value = navigator.new_max_concurrent,
					options = {
						{ value = 0, label = "Auto" },
						{ value = 2, label = "2" },
						{ value = 4, label = "4" },
						{ value = 6, label = "6" },
						{ value = 8, label = "8" },
						{ value = 12, label = "12" },
					},
				}),
				option_row("Worker access", ds.Select {
					name = "Worker access",
					size = "sm",
					w = field_w,
					value = navigator.new_worker_access,
					options = {
						{ value = "", label = "Fleet default" },
						{ value = "inherit", label = "Match Navigator" },
						{ value = "supervised", label = "Supervised" },
						{ value = "auto-accept-edits", label = "Auto-accept edits" },
						{ value = "auto", label = "Auto" },
						{ value = "full-access", label = "Full access" },
					},
				}),
				ds.Menu.Rule(),
				option_row("Reviewer gate", ds.Switch {
					label = "Reviewer gate",
					value = reviewer,
					on_change = function(enabled: boolean)
						navigator.new_reviewer:set(if enabled then "on" else "off")
					end,
				}),
			}
		end,
	})
end

local home_pane_w = ui.state("chat_home_pane_w", 960)
local home_pane_h = ui.state("chat_home_pane_h", 680)
local home_headline_entered = ui.state("chat_home_headline_entered", false)
-- The sessions feed can lag behind a successful create. Keep recent picks
-- across mounts so two quick consecutive drafts still get distinct hues.
local recent_hues: { number } = {}

local Home = ui.component(function(): Node
	local zone = shared.drop_zone("home")
	local pane_w = home_pane_w
	local pane_h = home_pane_h
	local headline_entered = home_headline_entered
	local picking_avatar = ui.use_state(false)
	local editing_identity = ui.use_state(false)
	local wave_trigger = ui.use_state(0)
	local options_open = ui.use_state(false)

	local on_home = ui.computed(function(): boolean
		return route.current:get().name == "home"
	end)
	local palette = ui.computed(function(): navigator.NavigatorPalette
		local mode = navigator.new_accent_mode:get()
		return navigator.palette_for(navigator.home_avatar_id(), if mode ~= "original" then navigator.new_accent_hue:get() else nil, nil)
	end)

	local home_token = {}
	ui.effect(function()
		local active = on_home:get() and navigator.new_kind:get() == "navigator"
		if active then
			navigator.enter_home(home_token)
			if navigator.new_accent_mode:peek() == "auto" and navigator.new_accent_hue:peek() == nil then
				local hue = NavIdentity.suggest_for_workspace(nil, route.current:peek().project, nil, recent_hues)
				table.insert(recent_hues, hue)
				if #recent_hues > 6 then table.remove(recent_hues, 1) end
				navigator.new_accent_hue:set(hue)
			end
		else
			navigator.leave_home(home_token, false)
			picking_avatar:set(false)
			editing_identity:set(false)
			options_open:set(false)
		end
	end)
	ui.on_cleanup(function()
		navigator.leave_home(home_token, true)
	end)

	local drafting = ui.computed(function(): boolean
		if not on_home:get() then
			return false
		end
		-- A local session may still be opening after the draft was consumed.
		local notice = shared.own_notice:get()
		if notice and notice.key == "chat.composer.starting" then return true end
		local txt = shared.text:get() or ""
		local cargo = shared.cargo:get()
		return #txt > 0 or (cargo ~= nil and #cargo > 0)
	end)

	ui.effect(function()
		if drafting:get() then picking_avatar:set(false) end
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
		return math.max(36, math.floor(composer_top() - (if pane_h:get() >= 560 then 106 else 90)))
	end)

	local switcher_top = ui.computed(function(): number
		local min_top = if drafting:get() then 48 else 82
		return math.max(min_top, math.floor(composer_top() - 48))
	end)

	-- Reserve 12 points above the hero and 8 before the headline.
	local hero_size = ui.computed(function(): number
		local h = pane_h:get()
		local preferred = if h >= 560 then 156 elseif h >= 460 then 112 else 72
		return math.min(preferred, headline_top:get() - 20)
	end)

	local function hero_top(): number
		return headline_top:get() - 8 - hero_size:get()
	end

	-- Reserve the star above the cap when there is room. On a very
	-- short pane the star returns with the folded arc instead.
	local function captain_gap(): number
		return if pane_h:get() >= 560 then 18 else 6
	end

	local navigator_hero_size = ui.computed(function(): number
		local h = pane_h:get()
		local preferred = if h >= 640 then 204 elseif h >= 520 then 164 elseif h >= 440 then 120 else 76
		return math.max(1, math.min(preferred, headline_top:get() - captain_gap() - (if h >= 520 then 20 else 4)))
	end)

	local function navigator_hero_top(): number
		return headline_top:get() - captain_gap() - navigator_hero_size:get()
	end

	local function navigator_hero_side(): number
		return ui.raw(navigator_hero_size:get(), "Navigator button matches the illustration square")
	end

	local function activate_hero()
		wave_trigger:add(1)
		picking_avatar:toggle()
	end

	local nav_controls_top = ui.computed(function(): number
		return math.floor(composer_bottom() + 14)
	end)

	local function switch_center(): number
		return switcher_top:get() + SWITCH_H / 2
	end

	local progress = ui.use_state(if drafting:peek() then 1 else 0)
	ui.effect(function()
		local target = if drafting:get() then 1 else 0
		anime.utils.remove(progress)
		if motion.reduced() then
			progress:set(target)
		elseif target ~= progress:peek() then
			anime.animate(progress, { value = target, duration = 325, ease = "outCubic" })
		end
	end)
	ui.on_cleanup(function() anime.utils.remove(progress) end)
	local function headline_opacity(): number
		return math.max(0, 1 - progress:get() * 2.4)
	end
	local function headline_y(): number
		return -math.min(13, math.max(0, hero_top() - 9)) * progress:get()
	end

	return ui.overlay {
		id = "chat-home",
		ref = Compass.pane,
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
		ui.show(show_headline, function(): Node
			return Compass.Sky {
				center = switch_center,
				captain_top = navigator_hero_top,
				captain_size = navigator_hero_size,
				navigator = show_navigator,
				progress = progress,
			}
		end),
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
					origin = Compass.origin,
					height = hero_size,
					pane_w = pane_w,
					drafting = drafting,
				},
			}
		end),
		ui.show(show_navigator, function(): Node
			return ui.row {
				id = "home-navigator-hero",
				ref = Compass.origin,
				absolute = true,
				left = ui.raw(0, "span the home pane to center the Captain"),
				right = ui.raw(0, "span the home pane to center the Captain"),
				top = function(): number
					return ui.raw(navigator_hero_top(), "anchor the Captain above the headline")
				end,
				justify = "center",
				opacity = function(): number
					return 1 - Compass.portrait_opacity(progress:get())
				end,
				pointer_events = "none",
				avatar_picker(ui.div {
					id = "home-navigator-logo",
					w = navigator_hero_side,
					h = navigator_hero_side,
					x = function(): number return progress:get() * 20 end,
					y = function(): number
						local travel = switch_center() - navigator_hero_top() - navigator_hero_size:get() / 2
						return progress:get() * travel
					end,
					scale = function(): number
						return 1 - progress:get() * (1 - 32 / navigator_hero_size:get())
					end,
					shrink = 0,
					cursor = "pointer",
					pointer_events = function(): PointerEvents return if drafting:get() then "none" else "auto" end,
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
							palette = function(): navigator.NavigatorPalette return palette:get() end,
							size = navigator_hero_size,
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
					HomeKindSwitcher { value = navigator.new_kind :: any, progress = progress },
				},
			}
		end),
		-- Keep the fleet and the current mission policy visible below the composer.
		ui.show(show_navigator, function()
			return ui.row {
				id = "home-navigator-controls",
				absolute = true,
				left = 0,
				right = 0,
				top = function()
					return nav_controls_top:get()
				end,
				px = "$space.4",
				justify = "center",
				pointer_events = "none",
				ui.row {
					items = "center",
					min_w = 0,
					max_w = "100%",
					gap = "$space.1",
					pointer_events = "auto",
					identity_control(editing_identity, palette),
					ds.Dropdown {
						value = navigator.new_crew :: any,
						label = "Fleet preset",
						trigger = function(menu): Node
							return option_trigger("home-navigator-fleet", "Fleet preset", function(): string
								local preset = navigator.preset_for_chat(nil)
								return if preset then preset.name else "Auto Fleet"
							end, menu.open, menu.toggle, nil)
						end,
						search = false,
						items = function(): { any }
							local items = {}
							for _, p in navigator.presets:get() do
								table.insert(items, { value = p.id, label = p.name })
							end
							return items
						end,
						on_choose = navigator.select_new_crew,
					},
					mission_options(options_open),
					ds.Button {
						id = "home-navigator-configure",
						size = "xs",
						tone = "ghost",
						icon = true,
						shrink = 0,
						tooltip = "Configure fleet",
						label = "Configure fleet",
						on_click = function()
							picking_avatar:set(false)
							editing_identity:set(false)
							options_open:set(false)
							navigator.open_crew_settings(nil)
						end,
						ds.Icon { name = "tuning", size = 13 },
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
