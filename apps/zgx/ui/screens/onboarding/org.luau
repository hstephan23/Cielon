-- Onboarding organization name screen (Ando pill input-ring + spring-in circular submit + FormProgress)
local ds = require("@ds")
local Onboarding = ds.Onboarding
local api = require("@account/api")
local state = require("./state")
local actions = require("./actions")
local Ando = require("./ando")

export type Props = { step: number?, count: number?, on_back: () -> () }

local function slug(s: string): string
	local out = string.gsub(string.lower(s), "[^%w]+", "-")
	return (string.gsub(out, "^%-*(.-)%-*$", "%1"))
end

local MAX = 80

return function(props: Props): Node
	local name = ui.state("onboarding_org_name", "")
	local saving = ui.state("onboarding_org_saving", false)
	local failed = ui.state("onboarding_org_failed", nil :: string?)
	state.once_a_visit("init:org", function()
		name:set("")
		saving:set(false)
		failed:set(nil)
	end)

	local glimm = Ando.create_glimm("org_glimm")
	local title_ref = ui.ref()
	local row_ref = ui.ref()
	local meta_ref = ui.ref()

	local known = {
		get = function(_): boolean
			return state.answered("orgs")
		end,
	}
	local here = true
	ui.on_cleanup(function()
		here = false
	end)
	state.ask_until_answered("orgs", function()
		api.orgs():after(function(orgs: { api.Org })
			if not here then
				return
			end
			local org = actions.existing_org(orgs)
			if org and not saving:peek() and state.step:peek() == "org" then
				actions.work_in(org)
				actions.next()
			else
				state.answer("orgs")
			end
		end, function(err: any)
			if not here then
				return
			end
			if err.message == "signed_out" then
				actions.signed_out()
			else
				state.answer("orgs")
			end
		end)
	end)

	local function trimmed(): string
		return (string.gsub(name:get(), "^%s*(.-)%s*$", "%1"))
	end

	local function is_valid(): boolean
		local n = trimmed()
		return n ~= "" and #n <= MAX
	end

	local function create()
		local n = trimmed()
		if saving:peek() then
			return
		end
		if n == "" or #n > MAX then
			Ando.trigger_shake(row_ref:peek())
			return
		end
		saving:set(true)
		failed:set(nil)
		api.create_org(n):after(function(made: { organization_id: string, existing: boolean? })
			if made.existing then
				saving:set(false)
				glimm.trigger(0.85)
				actions.work_in({ id = made.organization_id, organization_id = made.organization_id, name = n, role = "admin" })
				actions.next()
				return
			end
			api.choose_org(made.organization_id):after(function()
				saving:set(false)
				glimm.trigger(0.85)
				actions.org_made(made.organization_id, n)
			end, function()
				saving:set(false)
				glimm.trigger(0.85)
				actions.org_made(made.organization_id, n)
			end)
		end, function(err: any)
			saving:set(false)
			if err.message == "signed_out" then
				actions.signed_out()
			else
				failed:set(err.message)
				Ando.trigger_shake(row_ref:peek())
			end
		end)
	end

	local function ring_state(): Ando.RingState
		local n = trimmed()
		if failed:get() ~= nil or #n > MAX then
			return "danger"
		end
		if n ~= "" then
			return "valid"
		end
		return "focus"
	end

	local setup_progress = ui.computed(function(): number
		local n, count = state.position("org")
		if n and count > 0 then
			return math.clamp(n / count, 0.45, 0.92)
		end
		return 0.62
	end)

	ui.effect(function()
		if not known:get() then
			return
		end
		state.once_a_visit("enter:org", function()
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
		id = "org-ando",
		w_full = true,
		h_full = true,
		ui.column {
			w_full = true,
			h_full = true,
			ui.div { h = Onboarding.TITLEBAR, w_full = true, shrink = 0 },
			Ando.Header {
				back_disabled = function()
					return saving:get()
				end,
				forward_disabled = function()
					return saving:get() or not known:get() or not is_valid()
				end,
				on_back = props.on_back,
				on_forward = create,
				context_shown = function()
					return trimmed() ~= ""
				end,
				context_eyebrow = function()
					return ui.t("onboarding.org.field"):get()
				end,
				context_value = trimmed,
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
								ui.t("onboarding.org.title"),
								text_size = ui.raw(24, "Ando centered modal prompt heading"),
								line_height = 30,
								weight = "$font.weight.medium",
								letter_spacing = -0.45,
								color = "$text.primary",
								align = "center",
							},
							ui.text {
								function(): string
									return if failed:get()
										then ui.t("onboarding.org.failed", { name = trimmed() }):get()
										else ui.t("onboarding.org.body"):get()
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
							id = "org-pill-row",
							ref = row_ref,
							w = 420,
							input = Ando.PillInput {
								id = "org-input",
								value = name,
								label = ui.t("onboarding.org.field"),
								placeholder = ui.t("onboarding.org.placeholder"),
								ring = ring_state,
								disabled = function()
									return saving:get()
								end,
								autofocus = true,
								on_key = function(e)
									if e.key == "Enter" then
										create()
										return true
									end
									return false
								end,
							},
							submit = {
								id = "org-submit",
								visible = function()
									return known:get() and is_valid()
								end,
								loading = function()
									return saving:get()
								end,
								label = function()
									return if saving:get()
										then ui.t("onboarding.org.creating"):get()
										else ui.t("common.continue"):get()
								end,
								on_click = create,
							},
						},
						ui.div {
							ref = meta_ref,
							w = 420,
							px = "$space.3",
							mt = "$space.3",
							ds.AddressLine {
								prefix = if api.can_share() then "cielon.dev/" else "",
								value = function()
									return slug(name:get())
								end,
								status = function()
									return ""
								end,
							},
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
