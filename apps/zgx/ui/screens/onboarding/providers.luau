-- Onboarding coding agents / providers step (Ando modal shell + Liquid Arrow Button + FormProgress)
local ds = require("@ds")
local agents = require("@account/agents")
local toast = require("@ds/toast")
local state = require("./state")
local Onboarding = ds.Onboarding
local Ando = require("./ando")

export type Props = { step: number?, count: number?, on_back: () -> (), on_continue: () -> () }

local function now(): agents.Now
	return agents.now:get() :: agents.Now
end

local function shown(): { agents.Agent }
	local out = {}
	for _, a in now().list do
		if a.mark then
			table.insert(out, a)
		end
	end
	return out
end

local function installed(): { agents.Agent }
	local out = {}
	for _, a in shown() do
		if a.installed then
			table.insert(out, a)
		end
	end
	return out
end

local function by_id(a: agents.Agent): string
	return a.id
end

local function kind(): string
	local s = now().state
	if s == "looking" or s == "unavailable" then
		return s
	end
	return if #installed() == 0 then "install" else "found"
end

local function checked(): boolean
	local k = kind()
	return k == "install" or k == "unavailable"
end

local function card(row: State<agents.Agent>): Node
	local first = row:peek()
	local id = first.id
	local on = ui.use_state(first.enabled)
	local engine_said = first.enabled
	ui.effect(function()
		local said, flipped = row:get().enabled, on:get()
		if said ~= engine_said then
			engine_said = said
			if flipped ~= said then
				on:set(said)
			end
		elseif flipped ~= said then
			agents.set_enabled(id, flipped)
		end
	end)
	return ds.ProviderCard.Card {
		provider = { id = id, name = first.name, mark = first.mark :: string },
		version = function()
			return row:get().version
		end,
		accounts = function()
			return row:get().accounts :: any
		end,
		foot = function()
			return row:get().login
		end,
		enabled = on,
		active = function()
			for _, acc in row:get().accounts do
				if acc.active then
					return acc.email
				end
			end
			return nil
		end,
		settings = false,
		on_add = function()
			agents.sign_in(id)
		end,
		groups = if first.groups
			then function()
				return (row:get().groups or {}) :: any
			end
			else nil,
		login_for = function(): string?
			return row:get().login_for
		end,
		on_add_to = function(provider: string)
			agents.sign_in_to(id, provider)
		end,
		on_add_key = function(provider: string, key: string, name: string?, base_url: string?): any
			return agents.add_key(id, provider, key, name, base_url)
		end,
		on_rename = function(acc, name: string): any
			return agents.rename(id, acc.id, name)
		end,
		key_request = function(): string?
			local agent, provider = string.match(agents.key_request:get(), "^([^:]+):(.+)$")
			return if agent == id then provider else nil
		end,
		key_request_seen = function()
			agents.key_request:set("")
		end,
		on_code = function(code: string)
			agents.complete(id, code)
		end,
		settle = function(next: string)
			local login = row:peek().login
			if next == "waiting" then
				agents.retry(row:peek())
			elseif login == "waiting" or login == "code" then
				agents.cancel(id)
			else
				agents.dismiss(id)
			end
		end,
		on_switch = function(acc)
			if acc.id then
				agents.switch(id, acc.id):after(function() end, function(err: any)
					local message = if type(err) == "table" then err.message else nil
					toast.show {
						title = ui.t("settings.providers.couldnt_switch"):get(),
						body = if message == "offline" then nil else message,
						tone = "danger",
					}
				end)
			end
		end,
		on_remove = function(acc)
			if acc.id then
				agents.remove(id, acc.id)
			end
		end,
	}
end

local function cards(): Node
	return ui.column {
		w_full = true,
		gap = "$space.4",
		ui.each(ui.computed(installed), function(_a: agents.Agent, _i: number, row: State<agents.Agent>): Node
			return card(row)
		end, { key = by_id }),
	}
end

local function install(): Node
	local function top(): string?
		local list = shown()
		return if list[1] then list[1].id else nil
	end
	return ds.Settings.Group {
		ui.column {
			w_full = true,
			ui.each(ui.computed(shown), function(_a: agents.Agent, _i: number, row: State<agents.Agent>): Node
				local a = row:peek()
				return ui.column {
					w_full = true,
					ui.show(function()
						return top() ~= a.id
					end, function()
						return ds.Settings.Rule()
					end),
					ds.ProviderCard.InstallRow({ id = a.id, name = a.name, mark = a.mark, icon = a.icon, manual = not a.can_install, terms_url = a.terms_url }, function()
						return row:get().installing
					end, function()
						agents.install(a.id)
					end),
				}
			end, { key = by_id }),
		},
	}
end

local function body(k: string): Node
	if k == "looking" then
		return ds.ProviderCard.Loading()
	elseif k == "unavailable" then
		return ds.ProviderCard.Unavailable(function()
			return ui.t("onboarding.providers.this_mac"):get()
		end, agents.load)
	elseif k == "install" then
		return install()
	end
	return cards()
end

return function(props: Props): Node
	state.once_a_visit("agents", agents.load)
	local signed_in = state.path:peek() == "signed_in"
	local title_ref = ui.ref()
	local list_ref = ui.ref()
	local cta_ref = ui.ref()

	local function continue_disabled(): boolean
		return kind() == "looking" or checked()
	end

	local setup_progress = ui.computed(function(): number
		local n, count = state.position("providers")
		if n and count > 0 then
			return math.clamp(n / count, 0.72, 0.94)
		end
		return 0.86
	end)

	ui.after(0, function()
		state.once_a_visit("enter:providers", function()
			Ando.stagger_enter({
				{ ref = title_ref, delay = 0, dist = 10, blur = 6 },
				{ ref = list_ref, delay = 40, dist = 0, blur = 4 },
				{ ref = cta_ref, delay = 80, dist = 8, blur = 4 },
			})
		end)
	end)

	return ui.overlay {
		id = "providers-ando",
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
				forward_disabled = continue_disabled,
				on_back = props.on_back,
				on_forward = props.on_continue,
				right_node = ui.show(checked, function()
					return Onboarding.Quiet { label = ui.t("onboarding.skip_for_now") :: any, on_click = props.on_continue }
				end),
			},
			ui.scroll {
				id = "scroll_step",
				w_full = true,
				grow = 1,
				min_h = 0,
				fade = { 16, 16 },
				fade_overflow = true,
				ui.column {
					w_full = true,
					px = "$space.6",
					pt = "$space.6",
					pb = "$space.8",
					items = "center",
					ui.column {
						w_full = true,
						max_w = Onboarding.LIST_MEASURE,
						items = "center",
						ui.column {
							ref = title_ref,
							w_full = true,
							items = "center",
							gap = "$space.1",
							mb = "$space.4",
							ui.text {
								function(): string
									local k = kind()
									return if k == "install"
										then ui.t("onboarding.providers.title_install"):get()
										else ui.t("onboarding.providers.title"):get()
								end,
								text_size = ui.raw(24, "Ando centered modal prompt heading"),
								line_height = 30,
								weight = "$font.weight.medium",
								letter_spacing = -0.45,
								color = "$text.primary",
								align = "center",
							},
							ui.text {
								function(): string
									local k = kind()
									if k == "looking" then
										return ui.t("onboarding.providers.looking"):get()
									elseif k == "unavailable" then
										return ui.t("onboarding.providers.unavailable"):get()
									elseif k == "install" then
										return ui.t("onboarding.providers.none"):get()
									end
									return ui.t("onboarding.providers.found", { n = #installed() }):get()
								end,
								text_size = "$font.size.md",
								line_height = "$font.line.md",
								color = "$text.secondary",
								align = "center",
								wrap = true,
							},
						},
						ui.div {
							ref = list_ref,
							w_full = true,
							ui.presence(kind, body, {
								w_full = true,
								enter = { opacity = { 0, 1 }, duration = 140 },
								exit = { opacity = 0, duration = 80 },
								mode = "wait",
							}),
						},
					},
				},
			},
			ui.row {
				ref = cta_ref,
				w_full = true,
				pt = "$space.2",
				shrink = 0,
				items = "center",
				justify = "center",
				Ando.LiquidArrowButton {
					id = "providers-continue",
					state_prefix = "providers_liquid",
					label = ui.t("common.continue") :: any,
					disabled = continue_disabled,
					loading = function()
						return kind() == "looking"
					end,
					on_click = props.on_continue,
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
