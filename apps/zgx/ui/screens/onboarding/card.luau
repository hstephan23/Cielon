-- Onboarding member card step (Ando modal shell + ambient sky glow + CardActions + Liquid Arrow Button + FormProgress)
local ds = require("@ds")
local Onboarding = ds.Onboarding
local CardActions = require("@ds/card_actions")
local card_scenes = require("@ds/card_scenes")
local api = require("@account/api")
local state = require("./state")
local Ando = require("./ando")

export type Props = {
	step: number?,
	count: number?,
	on_back: () -> (),
	on_continue: () -> (),
}

local WIN_W, WIN_H = 680, 500
local Z = 0.86
local GLOW_BLUR = 42

local function glow(sky: string): Node
	local box = { left = 40, right = 40, top = -40, bottom = 40 }
	local w = WIN_W - box.left - box.right
	local h = WIN_H - box.top - box.bottom
	return ui.div {
		absolute = true,
		left = box.left,
		right = box.right,
		top = box.top,
		bottom = box.bottom,
		overflow = "hidden",
		fade_sides = { h / 2, w / 2, h / 2, w / 2 },
		pointer_events = "none",
		ui.div {
			w_full = true,
			h_full = true,
			blur = GLOW_BLUR,
			opacity = "$zeron.card.glow",
			ui.image { src = sky, w_full = true, h_full = true, fit = "cover" },
		},
	}
end

local function quiet(text: string | () -> string, tone: string?): Node
	return ui.text {
		text,
		align = "center",
		wrap = true,
		text_size = "$font.size.sm",
		line_height = "$font.line.sm",
		color = tone or "$text.tertiary",
	}
end

local function escape(s: string): string
	return (string.gsub(s, "[^%w%-%._~]", function(ch: string): string
		return string.format("%%%02X", string.byte(ch))
	end))
end

local function draft(card: api.Card): string
	local line = ui.t("onboarding.card.draft"):get()
	return `https://x.com/intent/post?text={escape(line)}&url={escape(api.link(card.username))}`
end

local function card_stage(card: api.Card): Node
	local face = api.member(card)
	face.arrive = not state.card_dealt:peek()
	local org = state.org_name:peek()
	if org and org ~= "" then
		face.workspace = org
	end
	state.card_dealt:set(true)
	return ui.column {
		w_full = true,
		items = "center",
		gap = "$space.2",
		mb = "$space.3",
		ui.div {
			id = "onboarding-member-card",
			zoom = Z,
			shrink = 0,
			ds.MemberCard(face :: any),
		},
		quiet(api.address(card.username)),
	}
end

return function(props: Props): Node
	local card = state.card
	local failed = ui.use_state(nil :: string?)
	local shared = ui.use_state("ready")
	local glimm = Ando.create_glimm("card_glimm")
	local cta_ref = ui.ref()

	local have = ui.computed(function(): boolean
		return card:get() ~= nil
	end)

	local stage_key = ui.computed(function(): string
		local c = card:get()
		if c then
			return `ready:{c.username}:{c.scene}`
		end
		if failed:get() ~= nil then
			return "failed"
		end
		return "loading"
	end)

	local glow_sky = ui.computed(function(): string
		local c = card:get()
		if not c then
			return ""
		end
		return "assets/art/cielon-sky.webp"
	end)

	local setup_progress = ui.computed(function(): number
		local n, count = state.position("card")
		if n and count > 0 then
			return math.clamp(n / count, 0.2, 0.92)
		end
		return 0.45
	end)

	local glimmered = state.card_dealt:peek()
	ui.effect(function()
		if have:get() and not glimmered then
			glimmered = true
			glimm.trigger()
		end
	end)

	local entered = false
	ui.after(0, function()
		if entered then
			return
		end
		entered = true
		Ando.stagger_enter({
			{ ref = cta_ref, delay = Ando.STAGGER_BLOCK, dist = 12, blur = 6 },
		})
	end)

	local asked = 0
	ui.on_cleanup(function()
		asked += 1
	end)
	local function load()
		asked += 1
		local this = asked
		failed:set(nil)
		local function fail(why: string?)
			if this == asked then
				failed:set(why or "failed")
			end
		end
		api.username():after(function(name: string?)
			if this ~= asked then
				return
			end
			if not name then
				fail("failed")
				return
			end
			api.card(name):after(function(c: api.Card?)
				if this ~= asked then
					return
				end
				if c then
					card:set(c)
				else
					fail("failed")
				end
			end, function(err: any)
				fail(err.message)
			end)
		end, function(err: any)
			fail(err.message)
		end)
	end
	if not card:peek() then
		load()
	end

	return ui.overlay {
		id = "card-ando",
		relative = true,
		w_full = true,
		h_full = true,
		ui.presence(glow_sky, function(src: string): Node
			if src == "" then
				return ui.div { pointer_events = "none" }
			end
			return glow(src)
		end, {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			pointer_events = "none",
			enter = { opacity = { 0, 1 }, duration = 420 },
			exit = { opacity = 0, duration = 200 },
		}),
		ui.column {
			w_full = true,
			h_full = true,
			ui.div { h = Onboarding.TITLEBAR, w_full = true, shrink = 0 },
			Ando.Header {
				back_disabled = function()
					return state.welcome
				end,
				forward_disabled = function()
					return failed:get() ~= nil or not have:get()
				end,
				on_back = if state.welcome then nil else props.on_back,
				on_forward = props.on_continue,
				context_shown = function()
					return have:get()
				end,
				context_eyebrow = function()
					return ui.t("onboarding.username.field"):get()
				end,
				context_value = function()
					local c = card:get()
					return if c then `@{c.username}` else ""
				end,
				right_node = ui.show(function()
					return failed:get() ~= nil
				end, function()
					return Onboarding.Quiet {
						label = ui.t("onboarding.skip_for_now") :: any,
						on_click = props.on_continue,
					}
				end),
			},
			ui.column {
				w_full = true,
				grow = 1,
				min_h = 0,
				px = "$space.6",
				items = "center",
				justify = "center",
				ui.presence(stage_key, function(k: string): Node
					if string.sub(k, 1, 6) == "ready:" then
						local c = card:peek()
						if c then
							return card_stage(c)
						end
					elseif k == "failed" then
						return ui.column {
							w_full = true,
							max_w = 420,
							items = "center",
							gap = "$space.1",
							mb = "$space.5",
							ui.text {
								ui.t("onboarding.card.failed_title"),
								text_size = ui.raw(24, "Ando centered modal prompt heading"),
								line_height = 30,
								weight = "$font.weight.medium",
								letter_spacing = -0.45,
								color = "$text.primary",
								align = "center",
								wrap = true,
							},
							ui.text {
								function()
									return ui.t("onboarding.card.failed_body", { says = api.says(failed:get()) }):get()
								end,
								text_size = "$font.size.md",
								line_height = "$font.line.md",
								color = "$text.secondary",
								align = "center",
								wrap = true,
							},
						}
					end
					return ui.column {
						items = "center",
						gap = "$space.2",
						mb = "$space.3",
						ui.column {
							w = ui.raw(440, "Cielon Workspace Pass 512 * 0.86 placeholder width"),
							h = ui.raw(270, "Cielon Workspace Pass 314 * 0.86 placeholder height"),
							rounded = "$radius.xl",
							bg = "$surface.base",
							border = 1,
							border_color = "$border.subtle",
							items = "center",
							justify = "center",
							ds.ProgressRing {
								size = 22,
								tone = "neutral",
								label = ui.t("onboarding.username.field"),
							},
						},
						ui.div { h = ui.raw(16, "match quiet address line height for zero layout jump") },
					}
				end, {
					w_full = true,
					items = "center",
					justify = "center",
					enter = { opacity = { 0, 1 }, duration = 260 },
					exit = { opacity = 0, duration = 140 },
					mode = "wait",
				}),
				ui.row {
					ref = cta_ref,
					gap = "$space.3",
					items = "center",
					justify = "center",
					shrink = 0,
					ui.show(function()
						return api.can_share() and have:get()
					end, function()
						return CardActions {
							state = shared,
							form = "glyphs",
							w = 144,
							h = 40,
							on_share = function()
								local c = card:peek()
								if c then
									ui.invoke("open_url", draft(c))
								end
							end,
							on_copy = function()
								local c = card:peek()
								if c then
									ui.clipboard.write(api.link(c.username))
								end
							end,
						}
					end),
					Ando.LiquidArrowButton {
						id = "card-continue",
						state_prefix = "card_liquid",
						label = function(): string
							return if failed:get() then ui.t("onboarding.try_again"):get() else ui.t("common.continue"):get()
						end,
						disabled = function(): boolean
							return (not have:get()) and failed:get() == nil
						end,
						on_click = function()
							if failed:peek() then
								load()
							else
								props.on_continue()
							end
						end,
					},
				},
			},
			Ando.FormProgress({
				{
					id = "account",
					label = function()
						return ui.t("onboarding.signin.phase_signed_in"):get()
					end,
					status = function()
						return "complete"
					end,
				},
				{
					id = "setup",
					label = function()
						return ui.t("onboarding.signin.phase_setup"):get()
					end,
					status = function()
						return "active"
					end,
					progress = function()
						return setup_progress:get()
					end,
				},
			}),
		},
		glimm.overlay(),
	}
end
