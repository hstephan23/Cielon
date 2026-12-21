-- Onboarding invite teammates step (Ando modal shell + Liquid Arrow Button + WGSL Glimm + FormProgress)
local ds = require("@ds")
local PrivateText = require("@ds/private_text")
local Onboarding = ds.Onboarding
local api = require("@account/api")
local state = require("./state")
local actions = require("./actions")
local Ando = require("./ando")

export type Props = { step: number?, count: number?, on_back: () -> (), on_continue: () -> () }

local function valid(s: string): boolean
	return string.match(s, "^[^@%s]+@[^@%s]+%.[^@%s]+$") ~= nil
end

local function bad(list: { string }): number
	local n = 0
	for _, e in list do
		n += if valid(e) then 0 else 1
	end
	return n
end

local MAX = 20

local WHY: { [string]: boolean } = { invalid = true, exists = true }

type Problem = { why: string?, email: string?, more: number?, word: string? }

return function(props: Props): Node
	local emails = ui.state("onboarding_invite_emails", {} :: { string })
	local sent = state.invited
	local sending = ui.state("onboarding_invite_sending", false)
	local problem = ui.use_state(nil :: Problem?)
	state.once_a_visit("init:invite", function()
		emails:set({})
		sending:set(false)
	end)

	local glimm = Ando.create_glimm("invite_glimm")
	local title_ref = ui.ref()
	local field_ref = ui.ref()
	local cta_ref = ui.ref()

	local function any_sent(): boolean
		return #sent:get() > 0
	end

	local function field_problem(): string?
		local list = emails:get()
		local n = bad(list)
		if n > 0 then
			return ui.t("onboarding.invite.bad_addresses", { n = n }):get()
		elseif #list > MAX then
			return ui.t("onboarding.invite.too_many", { max = MAX }):get()
		end
		return nil
	end

	local function send()
		local list = emails:peek()
		if sending:peek() or #list == 0 or bad(list) > 0 or #list > MAX then
			if #list > 0 and (bad(list) > 0 or #list > MAX) then
				Ando.trigger_shake(field_ref:peek())
			end
			return
		end
		sending:set(true)
		problem:set(nil)
		api.invite(state.last_org:peek(), list):after(function(answer: api.Invited)
			sending:set(false)
			local all = table.clone(sent:peek())
			for _, e in answer.sent do
				table.insert(all, e)
			end
			sent:set(all)
			if #answer.sent > 0 then
				glimm.trigger(0.75)
			end
			local left: { string } = {}
			for _, f in answer.failed do
				table.insert(left, f.email)
			end
			emails:set(left)
			local first = answer.failed[1]
			if first then
				local why = if WHY[first.error] then first.error else "other"
				local email = if PrivateText.is_hidden_peek() then nil else first.email
				problem:set({ why = why, email = email, more = #answer.failed - 1 })
				Ando.trigger_shake(field_ref:peek())
			end
		end, function(err: any)
			sending:set(false)
			if err.message == "signed_out" then
				actions.signed_out()
			else
				problem:set({ word = err.message })
				Ando.trigger_shake(field_ref:peek())
			end
		end)
	end

	local function sending_now(): boolean
		return #emails:get() > 0
	end

	local function cta_disabled(): boolean
		if sending:get() then
			return true
		end
		local list = emails:get()
		if #list == 0 then
			return not any_sent()
		end
		return bad(list) > 0 or #list > MAX
	end

	local function primary_action()
		if sending_now() then
			send()
		else
			props.on_continue()
		end
	end

	local function invited(email: string): Node
		return ds.Settings.Row {
			label = email,
			private_label = true,
			truncate = true,
			lead = ds.Avatar { seed = email, size = 32, label = ui.t("onboarding.invite.invited_teammate") :: any },
			control = ds.Badge { ui.t("onboarding.invite.invited"), tone = "info" },
		}
	end

	local setup_progress = ui.computed(function(): number
		local n, count = state.position("invite")
		if n and count > 0 then
			return math.clamp(n / count, 0.5, 0.92)
		end
		return 0.72
	end)

	ui.after(0, function()
		state.once_a_visit("enter:invite", function()
			Ando.stagger_enter({
				{ ref = title_ref, delay = 0, dist = 16, blur = 8 },
				{ ref = field_ref, delay = Ando.STAGGER_BLOCK, dist = 14, blur = 8 },
				{ ref = cta_ref, delay = Ando.STAGGER_BLOCK * 2, dist = 12, blur = 6 },
			})
		end)
	end)

	return ui.overlay {
		id = "invite-ando",
		w_full = true,
		h_full = true,
		ui.column {
			w_full = true,
			h_full = true,
			ui.div { h = Onboarding.TITLEBAR, w_full = true, shrink = 0 },
			Ando.Header {
				back_disabled = function()
					return sending:get()
				end,
				forward_disabled = cta_disabled,
				on_back = props.on_back,
				on_forward = primary_action,
				context_shown = function()
					return state.org_name:get() ~= ""
				end,
				context_eyebrow = function()
					return ui.t("onboarding.org.field"):get()
				end,
				context_value = function()
					return state.org_name:get()
				end,
				right_node = ui.show(function()
					return not any_sent()
				end, function()
					return Onboarding.Quiet {
						label = ui.t("onboarding.skip_for_now") :: any,
						disabled = function()
							return sending:get()
						end,
						on_click = props.on_continue,
					}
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
						max_w = 468,
						items = "center",
						ui.column {
							ref = title_ref,
							w_full = true,
							items = "center",
							gap = "$space.1",
							mb = "$space.5",
							ui.text {
								ui.t("onboarding.invite.title"),
								text_size = ui.raw(24, "Ando centered modal prompt heading"),
								line_height = 30,
								weight = "$font.weight.medium",
								letter_spacing = -0.45,
								color = "$text.primary",
								align = "center",
							},
							ui.text {
								function(): string
									local p = problem:get()
									if p then
										if p.word then
											return ui.t("onboarding.invite.nothing_sent", { says = api.says(p.word) }):get()
										end
										local who = p.email or ui.t("onboarding.invite.one_address"):get()
										local args = { why = p.why or "other", who = who, n = p.more or 0 }
										return if (p.more or 0) == 0
											then ui.t("onboarding.invite.failed_one", args):get()
											else ui.t("onboarding.invite.failed_many", args):get()
									end
									local n = #sent:get()
									if n > 0 then
										return ui.t("onboarding.invite.sent", { n = n }):get()
									end
									return ui.t("onboarding.invite.body"):get()
								end,
								text_size = "$font.size.md",
								line_height = "$font.line.md",
								color = function(): string
									return if problem:get() then "$zeron.tone.danger.ink" else "$text.secondary"
								end,
								align = "center",
								wrap = true,
							},
						},
						ui.div {
							ref = field_ref,
							w_full = true,
							max_w = 432,
							ds.TokenField {
								value = emails,
								name = ui.t("onboarding.invite.field") :: any,
								placeholder = "name@company.com",
								valid = valid,
								error = field_problem,
								hint = ui.t("onboarding.invite.hint") :: any,
								size = "lg",
								w_full = true,
								autofocus = true,
							},
						},
						ui.div {
							ref = cta_ref,
							mt = "$space.4",
							Ando.LiquidArrowButton {
								id = "invite-cta",
								state_prefix = "invite_liquid",
								label = function(): string
									if sending:get() then
										return ui.t("onboarding.invite.sending"):get()
									end
									local n = #emails:get()
									if n == 0 then
										return if any_sent()
											then ui.t("common.continue"):get()
											else ui.t("onboarding.invite.send_invites"):get()
									end
									return ui.t("onboarding.invite.send_n", { n = n }):get()
								end,
								disabled = cta_disabled,
								loading = function()
									return sending:get()
								end,
								on_click = primary_action,
							},
						},
						ui.show(any_sent, function()
							return ui.div {
								w_full = true,
								max_w = 432,
								mt = "$space.4",
								ds.Settings.Each(sent, invited, {
									key = function(email: string): string
										return email
									end,
								}),
							}
						end),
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
