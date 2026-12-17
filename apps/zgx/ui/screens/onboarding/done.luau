-- Onboarding completion screen (Ando Frame 7 confirmation + WGSL Glimm sweep + Vault Liquid Arrow Button)
local ds = require("@ds")
local people_ds = require("@ds/people")
local motion = require("@ds/motion")
local Onboarding = ds.Onboarding
local state = require("./state")
local actions = require("./actions")
local Ando = require("./ando")

export type Props = { on_back: () -> () }

local function tick(): Node
	return ui.row {
		w = 32,
		h = 32,
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		bg = "$zeron.tone.success.wash",
		color = "$zeron.tone.success.ink",
		ds.Icon { name = "check-circle", size = 16 },
	}
end

local function who(list: { string }): string
	if #list == 1 then
		return list[1]
	elseif #list == 2 then
		return ui.t("onboarding.done.who.two", { a = list[1], b = list[2] }):get()
	end
	return ui.t("onboarding.done.who.more", { a = list[1], b = list[2], n = #list - 2 }):get()
end

return function(props: Props): Node
	local signed_in = state.path:peek() == "signed_in"
	local org = state.org_name:peek()
	local owner = state.org_admin:peek()
	local invited = state.invited:peek()

	local glimm = Ando.create_glimm("done_glimm")
	local badge_ref = ui.ref()
	local head_ref = ui.ref()
	local summary_ref = ui.ref()
	local cta_ref = ui.ref()

	local rows: { Node } = {}
	if signed_in and org ~= "" then
		table.insert(rows, ds.Settings.Row {
			label = org,
			truncate = true,
			lead = ds.Tile { label = org, hue = "violet", size = 32 },
			badge = ds.Badge { if owner then ui.t("onboarding.done.owner") else ui.t("onboarding.done.member") },
		})
	end
	if signed_in and #invited > 0 then
		local people: { people_ds.Who } = {}
		for _, e in invited do
			table.insert(people, { id = e, name = e })
		end
		table.insert(rows, ds.Settings.Row {
			label = ui.t("onboarding.done.invites_sent", { n = #invited }),
			description = function()
				return ui.t("onboarding.done.invites_join", { n = #invited, who = who(invited) }):get()
			end,
			lead = ds.AvatarStack { people = people, size = 24 },
		})
	end
	if signed_in then
		table.insert(rows, ds.Settings.Row {
			label = ui.t("onboarding.done.synced.label"),
			description = ui.t("onboarding.done.synced.description"),
			lead = tick(),
		})
	else
		table.insert(rows, ds.Settings.Row {
			label = ui.t("onboarding.done.local.label"),
			description = ui.t("onboarding.done.local.description"),
			lead = tick(),
		})
	end

	local named = signed_in and org ~= ""

	local entered = false
	ui.after(0, function()
		if entered then
			return
		end
		entered = true
		glimm.trigger(0.85)
		local badge = badge_ref:peek()
		if badge and not motion.reduced_now() then
			anime.animate(badge, {
				scale = { 0.5, 1 },
				opacity = { 0, 1 },
				duration = 360,
				ease = Ando.EASE_BOUNCE,
			})
		end
		Ando.stagger_enter({
			{ ref = head_ref, delay = Ando.STAGGER_BLOCK, dist = 16, blur = 10 },
			{ ref = summary_ref, delay = Ando.STAGGER_BLOCK * 2, dist = 14, blur = 8 },
			{ ref = cta_ref, delay = Ando.STAGGER_BLOCK * 3, dist = 12, blur = 6 },
		})
	end)

	return ui.overlay {
		id = "done-ando",
		w_full = true,
		h_full = true,
		ui.column {
			w_full = true,
			h_full = true,
			ui.div { h = Onboarding.TITLEBAR, w_full = true, shrink = 0 },
			Ando.Header {
				on_back = props.on_back,
				forward_disabled = function()
					return true
				end,
				context_shown = function()
					return named
				end,
				context_eyebrow = function()
					return ui.t("onboarding.org.field"):get()
				end,
				context_value = function()
					return org
				end,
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
					max_w = 468,
					items = "center",
					-- Bouncy green checkmark circle (Ando Frame 7)
					ui.row {
						id = "done-check-badge",
						ref = badge_ref,
						w = 44,
						h = 44,
						mb = "$space.4",
						rounded = "$radius.full",
						bg = Ando.SUCCESS_BADGE,
						items = "center",
						justify = "center",
						ui.svg { src = "assets/icons/ui/check.svg", w = 22, h = 22, tint = "$accent.text" },
					},
					ui.column {
						ref = head_ref,
						w_full = true,
						items = "center",
						gap = "$space.1",
						mb = "$space.4",
						ui.text {
							(if named then ui.t("onboarding.done.title_org", { org = org }) else ui.t("onboarding.done.title")) :: any,
							text_size = ui.raw(24, "Ando confirmation prompt heading"),
							line_height = 30,
							weight = "$font.weight.medium",
							letter_spacing = -0.45,
							color = "$text.primary",
							align = "center",
						},
						ui.text {
							(if not named
								then ui.t("onboarding.done.body")
								elseif owner then ui.t("onboarding.done.body_owner")
								else ui.t("onboarding.done.body_member")) :: any,
							text_size = "$font.size.md",
							line_height = "$font.line.md",
							color = "$text.tertiary",
							align = "center",
							wrap = true,
						},
					},
					ui.div {
						ref = summary_ref,
						w_full = true,
						max_w = 432,
						mb = "$space.5",
						ds.Settings.Group(rows :: any),
					},
					ui.div {
						ref = cta_ref,
						Ando.LiquidArrowButton {
							id = "done-open-cta",
							state_prefix = "done_liquid",
							label = (if named then ui.t("onboarding.done.open_org", { org = org }) else ui.t("onboarding.done.open_zeron")) :: any,
							on_click = actions.finish,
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
						return "complete"
					end,
				},
			}),
		},
		glimm.overlay(),
	}
end
