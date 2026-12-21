-- Onboarding sign-in screen (Ando focused modal + Details Vault Liquid Arrow Button vault:button-06)
-- Preserves Cielon's real browser OAuth + local-first contract and M.MEMBERS/M.WALL/M.wall/M.card exports.

local ds = require("@ds")
local motion = require("@ds/motion")
local state = require("./state")
local Ando = require("./ando")
local Onboarding = ds.Onboarding

local M = {}

local function scene(slug: string, back: string, ...: string): { ds.CardLayer }
	local layers: { ds.CardLayer } = { { src = `assets/cards/{slug}/{back}.webp`, depth = 0 } }
	for i, name in { ... } do
		table.insert(layers, { src = `assets/cards/{slug}/{name}.webp`, depth = i })
	end
	return layers
end

local CLOUD_TESTER: ds.CardBadge = { label = "Cloud Tester", style = "outline" }
M.MEMBERS = {
	noor = { number = 8, name = "Noor", since = "Sep 14, 2023", layers = scene("kelp", "back", "mid", "near", "detail"), holo = "starlight" },
	graham = { number = 51, name = "Graham", since = "Oct 4, 2023", layers = scene("violet-dusk", "sky", "far", "near"), holo = "aurora" },
	lin = { number = 117, name = "Lin", since = "Jan 12, 2024", layers = scene("dunes", "sky", "detail", "far", "near"), holo = "starlight" },
	ada = { number = 182, name = "Ada", since = "Mar 3, 2024", layers = scene("aurora", "sky", "far", "near"), holo = "secret", badges = { CLOUD_TESTER } },
	mateo = { number = 233, name = "Mateo", since = "Apr 21, 2024", layers = scene("forest", "back", "mid", "near", "detail"), holo = "reverse" },
	theo = { number = 306, name = "Theo", since = "Jun 18, 2024", layers = scene("blossom", "sky", "far", "near", "detail"), holo = "reverse" },
	priya = { number = 418, name = "Priya", since = "Aug 2, 2024", layers = scene("lighthouse", "sky", "far", "near"), holo = "glyph", badges = { CLOUD_TESTER } },
	yuki = { number = 589, name = "Yuki", since = "Oct 7, 2024", layers = scene("bamboo", "back", "mid", "near", "detail"), holo = "aurora" },
	elif = { number = 744, name = "Elif", since = "Dec 1, 2024", layers = scene("ravine", "back", "mid", "near", "detail"), holo = "glyph" },
	kofi = { number = 965, name = "Kofi", since = "Mar 9, 2025", layers = scene("violet-dusk", "sky", "far", "near"), holo = "secret" },
	jonas = { number = 1290, name = "Jonas", since = "Sep 9, 2025", layers = scene("canyon", "back", "mid", "near", "detail"), holo = "aurora" },
	sasha = { number = 1361, name = "Sasha", since = "Jan 20, 2026", layers = scene("aurora", "sky", "far", "near"), holo = "reverse" },
} :: { [string]: ds.CardMember }
local MEMBERS = M.MEMBERS

local community = ui.shared("cielon.community", false):get()
local local_only = community or ui.shared("cielon.local_only", false):get()

M.WALL = {
	z = 0.78,
	over = 36,
	column = {
		members = { MEMBERS.graham, MEMBERS.ada, MEMBERS.priya, MEMBERS.jonas },
		cycle = 104000,
		start = Onboarding.TITLEBAR,
	},
}

-- Centered decode.shader reveal origin for intro.luau handoff (ox = 0, oy = 0 on 680x500 window)
function M.card(w: number): { x: number, y: number, w: number, h: number }
	return { x = 0, y = 200, w = w, h = 100 }
end

local arrived = ui.shared("onboarding.arrived", true)
local epoch = ui.shared("onboarding.epoch", 0)
local born = ui.state("wall_born", 0)

export type Wall = {
	build: () -> Node,
	intrudes: number,
}

export type Props = {
	status: State<string>?,
	walls: { [string]: () -> Wall }?,
	direction: State<string>?,
	on_create: (() -> ())?,
	on_existing: (() -> ())?,
	on_cancel: (() -> ())?,
	on_skip: (() -> ())?,
	says: (() -> string?)?,
}

function M.wall(): Wall
	local inset = ui.theme.get("space.6") :: number
	return {
		build = function()
			local handed = (epoch:peek() :: number) > 0
			local again = state.wall_again:peek()
			local first = arrived:peek() and (again or (not handed and born:peek() == 0))
			if first then
				born:set(ui.now())
				state.wall_again:set(false)
			end
			return ds.CardWall.Wall {
				z = M.WALL.z,
				over = M.WALL.over,
				columns = { M.WALL.column },
				epoch = if first
					then nil
					elseif arrived:peek() and (not handed or born:peek() > 0) then function(): number?
						return born:get()
					end
					else function(): number?
						local at = epoch:get() :: number
						return if at > 0 then at else nil
					end,
				glint = function()
					return arrived:get() :: boolean
				end,
			}
		end,
		intrudes = ds.CardWall.width(M.WALL.z, 1) - M.WALL.over - inset,
	}
end

type AuthChoice = "create" | "existing" | "local"

type OptionSpec = {
	id: AuthChoice,
	label: () -> string,
	hint: () -> string,
}

local function single_line(s: string): string
	return (string.gsub(s, "\n", " "))
end

function M.screen(props: Props?): Node
	local p: Props = props or {}
	local status = p.status or ui.state("signin_status", "ready")

	local choice = ui.state("signin_choice", (if local_only then "local" else "create") :: AuthChoice)
	local menu_open = ui.state("signin_menu_open", false)
	local pill_focused = ui.state("signin_pill_focused", true)
	local pill_touched = ui.state("signin_pill_touched", false)

	state.once_a_visit("init:signin", function()
		menu_open:set(false)
		pill_focused:set(true)
		pill_touched:set(false)
	end)

	local glimm = Ando.create_glimm("signin_glimm")
	local pill_wrap_ref = ui.ref()
	local title_ref = ui.ref()
	local control_ref = ui.ref()
	local cta_ref = ui.ref()
	local footer_links_ref = ui.ref()
	local header_ctx_ref = ui.ref()

	local OPTIONS: { OptionSpec } = if local_only
		then {
			{
				id = "local",
				label = function()
					return ui.t("onboarding.signin.option_local"):get()
				end,
				hint = function()
					return ui.t("onboarding.signin.option_local_hint"):get()
				end,
			},
		}
		else {
			{
				id = "create",
				label = function()
					return ui.t("onboarding.signin.create"):get()
				end,
				hint = function()
					return ui.t("onboarding.signin.option_create_hint"):get()
				end,
			},
			{
				id = "existing",
				label = function()
					return ui.t("onboarding.signin.have_account"):get()
				end,
				hint = function()
					return ui.t("onboarding.signin.option_existing_hint"):get()
				end,
			},
			{
				id = "local",
				label = function()
					return ui.t("onboarding.signin.option_local"):get()
				end,
				hint = function()
					return ui.t("onboarding.signin.option_local_hint"):get()
				end,
			},
		}

	local function option_label(id: AuthChoice): string
		for _, opt in OPTIONS do
			if opt.id == id then
				return opt.label()
			end
		end
		return OPTIONS[1].label()
	end

	local function said(): string
		local s = status:get()
		if s == "waiting" then
			return ui.t("onboarding.signin.waiting"):get()
		elseif s == "failed" then
			return (if p.says then p.says() else nil) or ui.t("onboarding.signin.failed"):get()
		end
		return ""
	end

	local function submit_choice(target_choice: AuthChoice?)
		if status:peek() == "waiting" then
			return
		end
		local selected = target_choice or (choice:peek() :: AuthChoice)
		choice:set(selected)
		pill_touched:set(true)
		menu_open:set(false)

		if selected == "local" then
			glimm.trigger(0.85)
			if p.on_skip then
				p.on_skip()
			end
		elseif selected == "existing" then
			glimm.trigger(0.55)
			if p.on_existing then
				p.on_existing()
			end
		else
			glimm.trigger(0.55)
			if p.on_create then
				p.on_create()
			end
		end
	end

	local function select_option(id: AuthChoice)
		choice:set(id)
		pill_touched:set(true)
		menu_open:set(false)
		pill_focused:set(true)
	end

	local prev_status = status:peek()
	ui.effect(function()
		local s = status:get()
		if s == prev_status then
			return
		end
		local was = prev_status
		prev_status = s
		if s == "failed" then
			Ando.trigger_shake(pill_wrap_ref:peek())
		elseif s == "done" then
			glimm.trigger(0.95)
		elseif s == "waiting" and was ~= "waiting" then
			local hdr = header_ctx_ref:peek()
			if hdr and not motion.reduced_now() then
				anime.animate(hdr, {
					opacity = { 0, 1 },
					blur = { 4, 0 },
					duration = 530,
					ease = Ando.EASE_OUT_QUART,
				})
			end
		end
	end)

	local function run_entrance()
		state.once_a_visit("enter:signin", function()
			Ando.stagger_enter({
				{ ref = title_ref, delay = 0, dist = 16, blur = 8 },
				{ ref = control_ref, delay = Ando.STAGGER_BLOCK, dist = 16, blur = 8 },
				{ ref = cta_ref, delay = Ando.STAGGER_BLOCK + 70, dist = 14, blur = 6 },
				{ ref = footer_links_ref, delay = Ando.STAGGER_BLOCK * 2 + 40, dist = 12, blur = 6 },
			})
		end)
	end

	-- Exact Ando input-ring color state (#51a6f5 focus blue -> #75db84 valid green -> #fb2c36 danger red)
	local ring_stroke = ui.computed(function(): string
		local s = status:get()
		if s == "failed" then
			return Ando.RING_DANGER
		end
		local open = menu_open:get() :: boolean
		local touched = pill_touched:get() :: boolean
		if s == "waiting" or s == "done" or (touched and not open) then
			return Ando.RING_GREEN
		end
		if pill_focused:get() or open then
			return Ando.RING_BLUE
		end
		return "$border.strong"
	end)

	local ring_glow = ui.computed(function(): string
		local s = status:get()
		if s == "failed" then
			return Ando.RING_DANGER_GLOW
		end
		local open = menu_open:get() :: boolean
		local touched = pill_touched:get() :: boolean
		if s == "waiting" or s == "done" or (touched and not open) then
			return Ando.RING_GREEN_GLOW
		end
		if pill_focused:get() or open then
			return Ando.RING_BLUE_GLOW
		end
		return "#00000000"
	end)

	local ring_progress = ui.computed(function(): number
		local s = status:get()
		if s == "done" then
			return 1
		elseif s == "waiting" then
			return 0.78
		elseif pill_touched:get() then
			return 0.52
		end
		return 0.34
	end)

	local function handle_back()
		if menu_open:peek() then
			menu_open:set(false)
			return
		end
		if status:peek() == "waiting" then
			if p.on_cancel then
				p.on_cancel()
			end
		elseif status:peek() == "failed" then
			status:set("ready")
		end
	end

	local function build_dropdown_menu(): Node
		local rows: { Node } = {}
		for _, opt in OPTIONS do
			local opt_id = opt.id
			local row_hovered = ui.use_state(false)
			table.insert(
				rows,
				ui.row {
					id = `signin-opt-{opt_id}`,
					w_full = true,
					px = "$space.3",
					py = "$space.2",
					gap = "$space.3",
					rounded = "$radius.lg",
					items = "center",
					justify = "between",
					cursor = "pointer",
					role = "option",
					bg = function(): string
						if row_hovered:get() or (choice:get() :: AuthChoice) == opt_id then
							return "$hover"
						end
						return "#00000000"
					end,
					on_hover = function(inside: boolean)
						row_hovered:set(inside)
					end,
					on_click = function()
						select_option(opt_id)
					end,
					ui.column {
						grow = 1,
						min_w = 0,
						gap = ui.raw(2, "compact dropdown option title/hint pairing"),
						ui.text {
							opt.label,
							text_size = "$font.size.md",
							line_height = "$font.line.md",
							weight = "$font.weight.medium",
							color = "$text.primary",
						},
						ui.text {
							opt.hint,
							text_size = "$font.size.sm",
							line_height = "$font.line.sm",
							color = "$text.tertiary",
						},
					},
					ui.div {
						w = 16,
						h = 16,
						shrink = 0,
						items = "center",
						justify = "center",
						opacity = function(): number
							return if (choice:get() :: AuthChoice) == opt_id then 1 else 0
						end,
						ui.svg {
							src = "assets/icons/ui/check.svg",
							w = 14,
							h = 14,
							tint = ui.raw(Ando.RING_GREEN, "Ando valid checkmark accent"),
						},
					},
				}
			)
		end
		return ui.column {
			id = "signin-dropdown",
			w = 356,
			p = "$space.2",
			gap = ui.raw(2, "dropdown option vertical separation"),
			rounded = "$radius.xl",
			bg = "$zeron.menu.solid",
			border = 1,
			border_color = "$border",
			shadow = "$shadow.lg",
			table.unpack(rows),
		}
	end

	local function quiet_link(id: string, label: () -> string, on_click: () -> ()): Node
		local hov = ui.use_state(false)
		return ui.div {
			id = id,
			px = "$space.2",
			py = "$space.1",
			rounded = "$radius.full",
			role = "button",
			cursor = "pointer",
			on_hover = function(inside: boolean)
				hov:set(inside)
			end,
			on_click = on_click,
			ui.text {
				label,
				text_size = "$font.size.md",
				line_height = "$font.line.md",
				color = function(): string
					return if hov:get() then "$text.primary" else "$text.tertiary"
				end,
			},
		}
	end

	local pill_selector = ui.div {
		id = "signin-pill-wrap",
		ref = pill_wrap_ref,
		w = 356,
		ui.overlay {
			id = "signin-pill-halo",
			w_full = true,
			p = ui.raw(2, "Ando 2px outer input-ring halo width"),
			rounded = "$radius.full",
			bg = ring_glow,
			ui.row {
				id = "signin-pill",
				w_full = true,
				h = 48,
				px = ui.raw(20, "Ando pill horizontal inset"),
				gap = "$space.2",
				rounded = "$radius.full",
				items = "center",
				justify = "between",
				bg = "$zeron.menu.solid",
				border = 2,
				border_color = ring_stroke,
				role = "button",
				focusable = true,
				cursor = function(): string?
					return if status:get() == "waiting" then nil else "pointer"
				end,
				on_focus = function()
					pill_focused:set(true)
				end,
				on_blur = function()
					pill_focused:set(false)
				end,
				on_click = function()
					if status:peek() == "waiting" or local_only then
						return
					end
					menu_open:set(not (menu_open:peek() :: boolean))
				end,
				on_key = function(e)
					if status:peek() == "waiting" then
						return false
					end
					if e.key == "Enter" then
						if menu_open:peek() then
							menu_open:set(false)
						else
							submit_choice(nil)
						end
						return true
					elseif e.key == " " and not local_only then
						menu_open:set(not (menu_open:peek() :: boolean))
						return true
					elseif e.key == "ArrowDown" and not local_only then
						local cur = choice:peek() :: AuthChoice
						local next_id: AuthChoice = if cur == "create" then "existing" elseif cur == "existing" then "local" else "create"
						select_option(next_id)
						return true
					elseif e.key == "ArrowUp" and not local_only then
						local cur = choice:peek() :: AuthChoice
						local prev_id: AuthChoice = if cur == "create" then "local" elseif cur == "existing" then "create" else "existing"
						select_option(prev_id)
						return true
					end
					return false
				end,
				ui.text {
					function(): string
						return option_label(choice:get() :: AuthChoice)
					end,
					text_size = "$font.size.lg",
					line_height = "$font.line.lg",
					weight = "$font.weight.regular",
					color = "$text.primary",
				},
				if not local_only
					then ui.column {
						gap = 0,
						items = "center",
						justify = "center",
						opacity = function(): number
							return if status:get() == "waiting" then 0.25 else 0.55
						end,
						ui.svg { src = "assets/icons/ui/alt-arrow-up.svg", w = 10, h = 10, tint = "$text.secondary" },
						ui.svg { src = "assets/icons/ui/alt-arrow-down.svg", w = 10, h = 10, tint = "$text.secondary" },
					}
					else nil,
			},
		},
	}

	-- Vault Liquid Arrow Button (vault:button-06) as primary Sign-in CTA
	local liquid_cta = ui.div {
		id = "signin-cta-wrap",
		ref = cta_ref,
		mt = "$space.4",
		Ando.LiquidArrowButton {
			id = "signin-submit",
			state_prefix = "signin_liquid",
			label = function(): string
				local s = status:get()
				if s == "waiting" then
					return ui.t("onboarding.signin.waiting_browser"):get()
				elseif s == "failed" then
					return ui.t("onboarding.try_again"):get()
				end
				return ui.t("common.continue"):get()
			end,
			loading = function(): boolean
				return status:get() == "waiting"
			end,
			on_click = function()
				submit_choice(nil)
			end,
		},
	}

	local below_cta = ui.column {
		id = "signin-subtext",
		ref = footer_links_ref,
		w_full = true,
		mt = "$space.4",
		items = "center",
		gap = "$space.3",
		ui.show(function()
			return status:get() == "waiting"
		end, function()
			return ui.column {
				items = "center",
				gap = "$space.2",
				ui.text {
					said,
					text_size = "$font.size.md",
					line_height = "$font.line.md",
					color = "$text.secondary",
					align = "center",
				},
				Onboarding.Quiet {
					label = ui.t("common.cancel") :: any,
					on_click = p.on_cancel,
				},
			}
		end, function()
			return ui.column {
				items = "center",
				gap = "$space.3",
				ui.show(function()
					return status:get() == "failed"
				end, function()
					return ui.text {
						said,
						text_size = "$font.size.md",
						line_height = "$font.line.md",
						color = "$zeron.tone.danger.ink",
						align = "center",
					}
				end),
				if not local_only
					then ui.row {
						gap = "$space.2",
						items = "center",
						quiet_link("signin-quick-alt", function()
							return if (choice:get() :: AuthChoice) == "existing"
								then ui.t("onboarding.signin.create"):get()
								else ui.t("onboarding.signin.have_account"):get()
						end, function()
							local alt: AuthChoice = if (choice:peek() :: AuthChoice) == "existing" then "create" else "existing"
							submit_choice(alt)
						end),
						ui.text { "·", text_size = "$font.size.md", color = "$text.tertiary", opacity = 0.5 },
						quiet_link("signin-quick-skip", function()
							return ui.t("onboarding.skip_for_now"):get()
						end, function()
							if p.on_skip then
								p.on_skip()
							end
						end),
					}
					else nil,
				ui.column {
					items = "center",
					gap = ui.raw(2, "tight centered footnote lines"),
					max_w = 380,
					opacity = 0.85,
					ui.text {
						if local_only
							then if community then "Start locally on this Mac — or create or join a team anytime." else "Keep projects and chats on this device without a Cielon account."
							else ui.t("onboarding.signin.lines.phone"),
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						color = "$text.tertiary",
						align = "center",
					},
					ui.text {
						if local_only
							then "Connect your own coding agents next."
							else ui.t("onboarding.signin.lines.machines"),
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						color = "$text.tertiary",
						align = "center",
					},
					if not local_only
						then ui.text {
							ui.t("onboarding.signin.lines.cloud"),
							text_size = "$font.size.sm",
							line_height = "$font.line.sm",
							color = "$text.tertiary",
							align = "center",
						}
						else nil,
				},
			}
		end),
	}

	local function build_confirmation_stage(): Node
		return ui.column {
			id = "signin-confirm-stage",
			items = "center",
			gap = "$space.3",
			max_w = 380,
			ui.row {
				w = 44,
				h = 44,
				rounded = "$radius.full",
				bg = Ando.SUCCESS_BADGE,
				items = "center",
				justify = "center",
				ui.svg { src = "assets/icons/ui/check.svg", w = 22, h = 22, tint = "$accent.text" },
			},
			ui.text {
				ui.t("onboarding.signin.confirm_title"),
				mt = "$space.1",
				text_size = ui.raw(24, "Ando centered modal prompt heading"),
				line_height = 30,
				weight = "$font.weight.medium",
				letter_spacing = -0.45,
				color = "$text.primary",
				align = "center",
			},
			ui.text {
				ui.t("onboarding.signin.confirm_body"),
				text_size = "$font.size.md",
				line_height = "$font.line.md",
				color = "$text.tertiary",
				align = "center",
				wrap = true,
			},
		}
	end

	ui.after(0, run_entrance)

	return ui.overlay {
		id = "signin-ando",
		w_full = true,
		h_full = true,
		on_key = function(e)
			if e.key == "Escape" then
				if menu_open:peek() then
					menu_open:set(false)
					return true
				elseif status:peek() == "waiting" and p.on_cancel then
					p.on_cancel()
					return true
				end
			end
			return false
		end,
		ui.column {
			w_full = true,
			h_full = true,
			ui.div { h = Onboarding.TITLEBAR, w_full = true, shrink = 0 },
			Ando.Header {
				back_disabled = function()
					local s = status:get()
					return not (s == "waiting" or s == "failed" or (menu_open:get() :: boolean))
				end,
				forward_disabled = function()
					return status:get() ~= "ready"
				end,
				on_back = handle_back,
				on_forward = function()
					if status:peek() == "ready" then
						submit_choice(nil)
					end
				end,
				context_ref = header_ctx_ref,
				context_shown = function()
					local s = status:get()
					return s == "waiting" or s == "done" or (pill_touched:get() :: boolean)
				end,
				context_eyebrow = function()
					return if status:get() == "waiting"
						then ui.t("onboarding.signin.header_browser"):get()
						else ui.t("onboarding.signin.header_continuing"):get()
				end,
				context_value = function()
					return option_label(choice:get() :: AuthChoice)
				end,
				right_node = Ando.CircleIconButton {
					id = "signin-skip-x",
					icon = "close",
					label = ui.t("onboarding.skip_for_now"),
					disabled = function()
						return status:get() == "waiting"
					end,
					on_click = function()
						if p.on_skip then
							p.on_skip()
						end
					end,
				},
			},
			ui.column {
				w_full = true,
				grow = 1,
				min_h = 0,
				px = "$space.6",
				items = "center",
				justify = "center",
				ui.show(function()
					return status:get() == "done"
				end, build_confirmation_stage, function()
					return ui.column {
						w_full = true,
						max_w = 468,
						items = "center",
						ui.div {
							ref = title_ref,
							mb = "$space.5",
							ui.text {
								function(): string
									if community then
										return "Cielon Community"
									elseif local_only then
										return "Cielon"
									elseif status:get() == "waiting" then
										return ui.t("onboarding.signin.waiting_browser"):get()
									end
									return single_line(ui.t("onboarding.signin.title"):get())
								end,
								text_size = ui.raw(24, "Ando centered modal prompt heading"),
								line_height = 30,
								weight = "$font.weight.medium",
								letter_spacing = -0.45,
								color = "$text.primary",
								align = "center",
							},
						},
						ui.div {
							ref = control_ref,
							pill_selector,
						},
						liquid_cta,
						below_cta,
					}
				end),
			},
			Ando.FormProgress({
				{
					id = "account",
					label = function()
						return if status:get() == "done"
							then ui.t("onboarding.signin.phase_signed_in"):get()
							else ui.t("onboarding.signin.phase_account"):get()
					end,
					status = function()
						return if status:get() == "done" then "complete" else "active"
					end,
					progress = function()
						return ring_progress:get()
					end,
				},
				{
					id = "setup",
					label = function()
						return ui.t("onboarding.signin.phase_setup"):get()
					end,
					status = function()
						return "upcoming"
					end,
				},
			}),
		},
		-- Backdrop click-away + floating dropdown popover layer when pill selector is open
		ui.show(function()
			return menu_open:get() :: boolean
		end, function()
			return ui.overlay {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				on_click = function()
					menu_open:set(false)
				end,
				ui.div {
					absolute = true,
					left = 162,
					top = 236,
					on_click = function() end,
					build_dropdown_menu(),
				},
			}
		end),
		glimm.overlay(),
	}
end

return M
