-- Onboarding GitHub connection step (Ando modal shell + Liquid Arrow Button + WGSL Glimm + FormProgress)
local ds = require("@ds")
local github = require("@account/github")
local state = require("./state")
local Onboarding = ds.Onboarding
local Ando = require("./ando")

export type Props = { step: number?, count: number?, on_back: () -> (), on_continue: () -> () }

local function now(): github.Now
	return github.now:get() :: github.Now
end

local function phase(): any
	local p = now().phase
	if p == "checking" then
		return "starting"
	elseif p == "unavailable" then
		return "failed"
	end
	return p
end

return function(props: Props): Node
	state.once_a_visit("github", github.load)
	local copied = ui.use_state(false)
	local glimm = Ando.create_glimm("github_glimm")
	local title_ref = ui.ref()
	local block_ref = ui.ref()
	local cta_ref = ui.ref()

	local function connected(): boolean
		return now().phase == "connected"
	end
	local function copy()
		local code = now().code
		if code then
			ui.clipboard.write(code)
		end
	end

	-- Fire Ando Glimm sweep when GitHub connects
	local was_connected = connected()
	ui.effect(function()
		local is_conn = connected()
		if is_conn and not was_connected then
			glimm.trigger(0.85)
		end
		was_connected = is_conn
	end)

	local setup_progress = ui.computed(function(): number
		local n, count = state.position("github")
		if n and count > 0 then
			return math.clamp(n / count, 0.65, 0.94)
		end
		return 0.78
	end)

	local entered = false
	ui.after(0, function()
		if entered then
			return
		end
		entered = true
		Ando.stagger_enter({
			{ ref = title_ref, delay = 0, dist = 16, blur = 8 },
			{ ref = block_ref, delay = Ando.STAGGER_BLOCK, dist = 14, blur = 8 },
			{ ref = cta_ref, delay = Ando.STAGGER_BLOCK * 2, dist = 12, blur = 6 },
		})
	end)

	return ui.overlay {
		id = "github-ando",
		w_full = true,
		h_full = true,
		ui.column {
			w_full = true,
			h_full = true,
			ui.div { h = Onboarding.TITLEBAR, w_full = true, shrink = 0 },
			Ando.Header {
				back_disabled = function()
					return false
				end,
				forward_disabled = function()
					return not connected()
				end,
				on_back = props.on_back,
				on_forward = props.on_continue,
				context_shown = function()
					local acct = now().account
					return connected() and acct ~= nil and acct ~= ""
				end,
				context_eyebrow = function()
					return "GitHub"
				end,
				context_value = function()
					return now().account or ""
				end,
				right_node = ui.show(function()
					return not connected()
				end, function()
					return Onboarding.Quiet { label = ui.t("onboarding.skip_for_now") :: any, on_click = props.on_continue }
				end),
			},
			ui.scroll {
				w_full = true,
				grow = 1,
				min_h = 0,
				fade = { 16, 16 },
				fade_overflow = true,
				ui.column {
					w_full = true,
					min_h = 360,
					px = "$space.6",
					py = "$space.4",
					items = "center",
					justify = "center",
					ui.column {
						w_full = true,
						max_w = 520,
						items = "center",
						ui.column {
							ref = title_ref,
							w_full = true,
							items = "center",
							gap = "$space.1",
							mb = "$space.4",
							ui.text {
								ui.t("onboarding.github.title"),
								text_size = ui.raw(24, "Ando centered modal prompt heading"),
								line_height = 30,
								weight = "$font.weight.medium",
								letter_spacing = -0.45,
								color = "$text.primary",
								align = "center",
							},
							ui.text {
								ui.t("onboarding.github.body"),
								text_size = "$font.size.md",
								line_height = "$font.line.md",
								color = "$text.secondary",
								align = "center",
								wrap = true,
							},
						},
						ui.div {
							ref = block_ref,
							w_full = true,
							mb = "$space.5",
							ds.GitHubBlock {
								hug = true,
								state = phase,
								copied = copied,
								code = function()
									return now().code
								end,
								account = function()
									return now().account
								end,
								repos = function()
									return now().repos
								end,
								failed = function()
									return now().failure
								end,
								on_connect = function()
									if now().phase == "unavailable" then
										github.load()
									else
										github.connect()
									end
								end,
								on_cancel = github.cancel,
								on_disconnect = github.disconnect,
								on_copy = copy,
								on_open = function()
									copy()
									github.open()
								end,
								on_choose = github.choose,
							},
						},
						ui.div {
							ref = cta_ref,
							Ando.LiquidArrowButton {
								id = "github-continue",
								state_prefix = "github_liquid",
								label = ui.t("common.continue") :: any,
								disabled = function()
									return not connected()
								end,
								on_click = props.on_continue,
							},
						},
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
