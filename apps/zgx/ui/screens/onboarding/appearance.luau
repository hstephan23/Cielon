-- Onboarding appearance step (Ando modal shell + Liquid Arrow Button + FormProgress)
local ds = require("@ds")
local Onboarding = ds.Onboarding
local auth = require("@account/auth")
local state = require("./state")
local actions = require("./actions")
local Ando = require("./ando")

export type Props = { step: number?, count: number?, on_back: () -> (), on_continue: () -> () }

return function(props: Props): Node
	local signed_in = state.path:peek() == "signed_in"
	local title_ref = ui.ref()
	local picker_ref = ui.ref()
	local cta_ref = ui.ref()

	local setup_progress = ui.computed(function(): number
		local n, count = state.position("appearance")
		if n and count > 0 then
			return math.clamp(n / count, 0.2, 0.9)
		end
		return 0.25
	end)

	local entered = false
	ui.after(0, function()
		if entered then
			return
		end
		entered = true
		Ando.stagger_enter({
			{ ref = title_ref, delay = 0, dist = 16, blur = 8 },
			{ ref = picker_ref, delay = Ando.STAGGER_BLOCK, dist = 14, blur = 8 },
			{ ref = cta_ref, delay = Ando.STAGGER_BLOCK * 2, dist = 12, blur = 6 },
		})
	end)

	return ui.overlay {
		id = "appearance-ando",
		w_full = true,
		h_full = true,
		ui.column {
			w_full = true,
			h_full = true,
			ui.div { h = Onboarding.TITLEBAR, w_full = true, shrink = 0 },
			Ando.Header {
				back_disabled = function()
					return signed_in
				end,
				forward_disabled = function()
					return false
				end,
				on_back = if signed_in then nil else props.on_back,
				on_forward = props.on_continue,
				right_node = if signed_in
					then Onboarding.Quiet {
						label = ui.t("onboarding.appearance.sign_out") :: any,
						on_click = function()
							auth.sign_out(actions.signed_out)
						end,
					}
					else nil,
			},
			ui.column {
				w_full = true,
				grow = 1,
				min_h = 0,
				px = "$space.6",
				items = "center",
				justify = "center",
				ui.column {
					w_full = true,
					max_w = 480,
					items = "center",
					ui.column {
						ref = title_ref,
						w_full = true,
						items = "center",
						gap = "$space.1",
						mb = "$space.3",
						ui.text {
							ui.t("onboarding.appearance.title"),
							text_size = ui.raw(24, "Ando centered modal prompt heading"),
							line_height = 30,
							weight = "$font.weight.medium",
							letter_spacing = -0.45,
							color = "$text.primary",
							align = "center",
						},
						ui.text {
							ui.t("onboarding.appearance.body"),
							text_size = "$font.size.md",
							line_height = "$font.line.md",
							color = "$text.secondary",
							align = "center",
							wrap = true,
						},
					},
					ui.div {
						ref = picker_ref,
						w_full = true,
						mb = "$space.4",
						ds.AppearancePicker {
							scheme = state.appearance :: any,
							frosted = ds.material.frosted,
							accent = ds.look.accent,
						},
					},
					ui.div {
						ref = cta_ref,
						Ando.LiquidArrowButton {
							id = "appearance-continue",
							state_prefix = "appearance_liquid",
							label = ui.t("common.continue") :: any,
							on_click = props.on_continue,
						},
					},
				},
			},
			Ando.FormProgress({
				{
					id = "account",
					label = function()
						return if signed_in
							then ui.t("onboarding.signin.phase_signed_in"):get()
							else ui.t("onboarding.signin.phase_account"):get()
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
	}
end
