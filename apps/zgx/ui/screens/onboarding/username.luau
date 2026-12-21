-- Onboarding username claim screen (Ando pill input-ring + spring-in circular submit + FormProgress)
local ds = require("@ds")
local Onboarding = ds.Onboarding
local api = require("@account/api")
local Icon = require("@ds/icon")
local state = require("./state")
local Ando = require("./ando")

export type Props = {
	step: number?,
	count: number?,
	on_back: () -> (),
	on_not_now: () -> (),
	on_claimed: (card: api.Card) -> (),
	on_signed_out: () -> (),
	on_has_one: () -> (),
}

local REST = 400

return function(props: Props): Node
	local typed = ui.state("onboarding_username_typed", "")
	local check = ui.state("onboarding_username_check", "empty")
	local saving = ui.state("onboarding_username_saving", false)
	local failed = ui.state("onboarding_username_failed", nil :: string?)
	state.once_a_visit("init:username", function()
		typed:set("")
		check:set("empty")
		saving:set(false)
		failed:set(nil)
	end)

	local glimm = Ando.create_glimm("username_glimm")
	local title_ref = ui.ref()
	local row_ref = ui.ref()
	local meta_ref = ui.ref()

	local known = {
		get = function(_): boolean
			return state.answered("username")
		end,
	}
	local here = true
	ui.on_cleanup(function()
		here = false
	end)
	state.ask_until_answered("username", function()
		api.username():after(function(name: string?)
			if not here then
				return
			end
			state.answer("username")
			if name then
				props.on_has_one()
			end
		end, function(err: any)
			if not here then
				return
			end
			if err.message == "signed_out" then
				props.on_signed_out()
			else
				state.answer("username")
			end
		end)
	end)

	local function handle(): string
		return api.normalise(typed:get())
	end

	local asked = 0
	ui.effect(function()
		local u = api.normalise(typed:get())
		asked += 1
		local mine = asked
		failed:set(nil)
		local why = api.problem(u)
		if why then
			check:set(why)
			return
		end
		check:set("checking")
		ui.after(REST, function()
			if mine ~= asked or not here then
				return
			end
			api.check(u):after(function(answer: api.Check)
				if mine == asked and here then
					check:set(if answer.available then "available" else answer.reason or "taken")
				end
			end, function(err: any)
				if mine == asked and here then
					if err.message == "signed_out" then
						props.on_signed_out()
					else
						check:set("unknown")
					end
				end
			end)
		end)
	end)

	local function free(): boolean
		return check:get() == "available"
	end

	local function claim()
		if saving:peek() or check:peek() ~= "available" then
			if check:peek() ~= "available" and check:peek() ~= "checking" then
				Ando.trigger_shake(row_ref:peek())
			end
			return
		end
		local u = handle()
		saving:set(true)
		failed:set(nil)
		api.claim(u):after(function(card: api.Card)
			saving:set(false)
			glimm.trigger(0.9)
			props.on_claimed(card)
		end, function(err: any)
			saving:set(false)
			local word = err.message
			if word == "taken" or word == "reserved" or word == "invalid" then
				check:set(if word == "invalid" then "invalid" else word)
				Ando.trigger_shake(row_ref:peek())
			elseif word == "already_claimed" then
				props.on_has_one()
			elseif word == "signed_out" then
				props.on_signed_out()
			else
				failed:set(word)
				Ando.trigger_shake(row_ref:peek())
			end
		end)
	end

	local function ring_state(): Ando.RingState
		if failed:get() ~= nil then
			return "danger"
		end
		local c = check:get()
		if c == "available" then
			return "valid"
		elseif c == "taken" or c == "reserved" or c == "invalid" or c == "start" then
			return "danger"
		end
		return "focus"
	end

	local function status_pill(kind: string, glyph: (() -> Node)?, label: Label, ink: string): Node
		return ui.show(function()
			return check:get() == kind
		end, function()
			return ui.row {
				gap = "$space.1",
				items = "center",
				shrink = 0,
				color = ink,
				if glyph then glyph() else nil,
				ui.text { label, text_size = "$font.size.sm", line_height = "$font.line.sm" },
			}
		end)
	end

	local function mark_fn(name: Icon.Name): () -> Node
		return function()
			return ui.div { y = -0.5, ds.Icon { name = name, size = 12 } }
		end
	end

	local address = ui.row {
		w_full = true,
		px = "$space.3",
		items = "center",
		justify = "between",
		gap = "$space.3",
		ui.row {
			items = "center",
			min_w = 0,
			ui.text { if api.can_share() then "cielon.dev/@" else "@", text_size = "$font.size.sm", line_height = "$font.line.sm", color = "$text.tertiary" },
			ds.FadeText {
				handle,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = function()
					local c = check:get()
					return if c == "taken" or c == "reserved" or c == "invalid" or c == "start"
						then "$zeron.tone.danger.ink"
						elseif c == "available" then "$zeron.tone.success.ink"
						else "$text.secondary"
				end,
			},
		},
		ui.row {
			items = "center",
			status_pill("checking", function()
				return ds.ProgressRing { size = 12, tone = "neutral", label = ui.t("onboarding.username.checking_label") }
			end, ui.t("onboarding.username.checking"), "$text.tertiary"),
			status_pill("available", mark_fn("check-circle"), ui.t("onboarding.username.available"), "$zeron.tone.success.ink"),
			status_pill("taken", mark_fn("close-circle"), ui.t("onboarding.username.taken"), "$zeron.tone.danger.ink"),
			status_pill("reserved", mark_fn("close-circle"), ui.t("onboarding.username.reserved"), "$zeron.tone.danger.ink"),
			status_pill("invalid", mark_fn("info-circle"), ui.t("onboarding.username.invalid"), "$zeron.tone.danger.ink"),
			status_pill("start", mark_fn("info-circle"), ui.t("onboarding.username.start"), "$zeron.tone.danger.ink"),
			status_pill("short", nil, ui.t("onboarding.username.short", { n = api.MIN }), "$text.tertiary"),
			status_pill("long", nil, ui.t("onboarding.username.long", { n = api.MAX }), "$text.tertiary"),
			status_pill("unknown", mark_fn("info-circle"), ui.t("onboarding.username.unknown"), "$text.tertiary"),
		},
	}

	local setup_progress = ui.computed(function(): number
		local n, count = state.position("username")
		if n and count > 0 then
			return math.clamp(n / count, 0.2, 0.92)
		end
		return 0.35
	end)

	ui.effect(function()
		if not known:get() then
			return
		end
		state.once_a_visit("enter:username", function()
			ui.after(0, function()
				Ando.stagger_enter({
					{ ref = title_ref, delay = 0, dist = 16, blur = 8 },
					{ ref = row_ref, delay = Ando.STAGGER_BLOCK, dist = 16, blur = 8 },
					{ ref = meta_ref, delay = Ando.STAGGER_BLOCK * 2, dist = 10, blur = 6 },
				})
			end)
		end)
	end)

	return ui.overlay {
		id = "username-ando",
		w_full = true,
		h_full = true,
		ui.column {
			w_full = true,
			h_full = true,
			ui.div { h = Onboarding.TITLEBAR, w_full = true, shrink = 0 },
			Ando.Header {
				back_disabled = function()
					return state.welcome or saving:get()
				end,
				forward_disabled = function()
					return saving:get() or not known:get() or not free()
				end,
				on_back = if state.welcome then nil else props.on_back,
				on_forward = claim,
				context_shown = function()
					return handle() ~= ""
				end,
				context_eyebrow = function()
					return ui.t("onboarding.username.field"):get()
				end,
				context_value = function()
					return `@{handle()}`
				end,
				right_node = if state.welcome
					then Onboarding.Quiet { label = ui.t("onboarding.not_now") :: any, on_click = props.on_not_now }
					else nil,
			},
			ui.column {
				w_full = true,
				grow = 1,
				min_h = 0,
				px = "$space.6",
				items = "center",
				justify = "center",
				ui.show(function()
					return known:get()
				end, function()
					return ui.column {
						w_full = true,
						max_w = 468,
						items = "center",
						ui.column {
							ref = title_ref,
							w_full = true,
							items = "center",
							gap = "$space.2",
							mb = "$space.5",
							ui.text {
								ui.t("onboarding.username.title"),
								text_size = ui.raw(24, "Ando centered modal prompt heading"),
								line_height = 30,
								weight = "$font.weight.medium",
								letter_spacing = -0.45,
								color = "$text.primary",
								align = "center",
							},
							ui.text {
								function(): string
									local word = failed:get()
									return if word
										then ui.t("onboarding.username.failed", { name = handle(), says = api.says(word) }):get()
										else ui.t("onboarding.username.body"):get()
								end,
								text_size = "$font.size.md",
								line_height = "$font.line.md",
								color = function(): string
									return if failed:get() then "$zeron.tone.danger.ink" else "$text.secondary"
								end,
								align = "center",
								wrap = true,
							},
						},
						Ando.PillSubmitRow {
							id = "username-pill-row",
							ref = row_ref,
							w = 420,
							input = Ando.PillInput {
								id = "username-input",
								value = typed,
								label = ui.t("onboarding.username.field"),
								placeholder = ui.t("onboarding.username.placeholder"),
								prefix = "@",
								ring = ring_state,
								disabled = function()
									return saving:get()
								end,
								autofocus = true,
								on_key = function(e)
									if e.key == "Enter" then
										claim()
										return true
									end
									return false
								end,
							},
							submit = {
								id = "username-submit",
								visible = function()
									return known:get() and free()
								end,
								loading = function()
									return saving:get()
								end,
								label = function()
									return if saving:get()
										then ui.t("onboarding.username.saving"):get()
										else ui.t("common.continue"):get()
								end,
								on_click = claim,
							},
						},
						ui.div {
							ref = meta_ref,
							w = 420,
							mt = "$space.3",
							address,
						},
					}
				end),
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
