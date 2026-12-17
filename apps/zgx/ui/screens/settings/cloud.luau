-- Settings → Cloud: chats that run on machines of their own, in your GitHub repositories, the shipping app's Settings → Cloud (crates/ui settings/cloud.rs) in thi

local ds = require("@ds")
local cloud = require("@account/cloud")
local org_cloud = require("@account/org_cloud")
local org_vault = require("@account/org_vault")
local github = require("@account/github")
local store = require("@app/screens/settings/store")
local search = require("@app/screens/settings/search")
local machine_logic = require("@app/screens/chat/cloud_machine")

local M = {}

M.ID = "cloud"
M.TITLE = "Cloud"

M.ROWS = {
	{ key = "machine", title = ui.t("settings.cloud.machine.title"), terms = ui.t("settings.cloud.machine.terms") },
	{ key = "reach", title = ui.t("settings.cloud.reach.title"), terms = ui.t("settings.cloud.reach.terms") },
	{ key = "github", title = "GitHub", terms = ui.t("settings.cloud.github.terms") },
	{ key = "repos", title = ui.t("settings.cloud.repos.title"), terms = ui.t("settings.cloud.repos.terms") },
}
M.TERMS = ui.t("settings.cloud.terms")

function M.group(n: number): string
	local digits = tostring(math.floor(math.abs(n) + 0.5))
	local out = string.reverse((string.gsub(string.reverse(digits), "(%d%d%d)", "%1,")))
	if string.sub(out, 1, 1) == "," then
		out = string.sub(out, 2)
	end
	return if n < 0 and out ~= "0" then `-{out}` else out
end

function M.credits(n: number): string
	local v = math.abs(n)
	local number = if v > 0 and v < 10 and v % 1 >= 0.05 then string.format("%.1f", v) else M.group(v)
	local args = { number = `{if n < 0 then "-" else ""}{number}` }
	return if number == "1" then ui.t("settings.cloud.credit", args):get() else ui.t("settings.cloud.credits", args):get()
end

local function row(key: string, node: Node): Node
	return search.anchor(key, node)
end

type ScopeCfg = {
	key: string,
	load_repos: () -> (),
	set_machine: (string) -> (),
	set_reach: (string) -> (),
	machines: () -> { cloud.Machine },
	machine: () -> string?,
	reach: () -> string?,
	status: () -> any,
	machine_failure: () -> string?,
	reach_failure: () -> string?,
	repos: () -> { cloud.Repo }?,
	can_edit: () -> boolean,
}

local function personal_cfg(): ScopeCfg
	return {
		key = "personal",
		load_repos = cloud.load_repos,
		set_machine = cloud.set_machine,
		set_reach = cloud.set_reach,
		machines = cloud.machines,
		machine = cloud.machine,
		reach = cloud.reach,
		status = function()
			return cloud.now:get().status
		end,
		machine_failure = function()
			return cloud.now:get().machine_failure
		end,
		reach_failure = function()
			return cloud.now:get().reach_failure
		end,
		repos = function()
			return cloud.now:get().repos
		end,
		can_edit = function()
			return true
		end,
	}
end

local function org_cfg(): ScopeCfg
	return {
		key = "org",
		load_repos = org_cloud.load_repos,
		set_machine = org_cloud.set_machine,
		set_reach = org_cloud.set_reach,
		machines = org_cloud.machines,
		machine = org_cloud.machine,
		reach = org_cloud.reach,
		status = function()
			return org_cloud.now:get().status
		end,
		machine_failure = function()
			return org_cloud.now:get().machine_failure
		end,
		reach_failure = function()
			return org_cloud.now:get().reach_failure
		end,
		repos = function()
			return org_cloud.now:get().repos
		end,
		can_edit = org_cloud.is_admin,
	}
end

local Grid = require("@ds/grid")

local SizeRow = ui.component(function(props: {
	row: State<machine_logic.DefaultRow>,
	width: State<number>,
	can_edit: () -> boolean,
	on_pick: (string) -> (),
}): Node
	local row, width = props.row, props.width
	local grid = machine_logic.GRID :: Grid.Grid
	local function chosen(): boolean
		return row:get().current
	end
	local parts: { [any]: any } = {
		role = "radio",
		label = function(): string
			return row:get().name
		end,
		checked = chosen,
		focusable = true,
		w_full = true,
		min_h = 36,
		px = "$space.2",
		gap = "$space.2",
		items = "center",
		rounded = "$radius.md",
		cursor = function(): string
			return if props.can_edit() then "pointer" else "default"
		end,
		hover = { bg = "$hover" },
		focus = require("@ds/control").ring,
		on_click = function()
			if props.can_edit() and not chosen() then
				props.on_pick(row:peek().id)
			end
		end,
		Grid.name(grid, function(): string
			return row:get().name
		end),
	}
	for _, cell in Grid.cells(grid, width, function(): { string }?
		return row:get().cells
	end) do
		table.insert(parts, cell)
	end
	table.insert(parts, Grid.gap())
	table.insert(parts, Grid.trail(function(): string?
		return row:get().trail
	end, chosen))
	return ui.row(parts)
end)

local MachineChoice = ui.component(function(props: { cfg: ScopeCfg }): Node
	local cfg = props.cfg
	local width = ui.use_state(0)
	local rows = ui.computed(function(): { machine_logic.DefaultRow }
		return machine_logic.default_rows(cfg.machines(), cfg.machine())
	end)
	return ui.column {
		role = "radiogroup",
		label = ui.t("settings.cloud.machine.title"),
		focus_group = "vertical",
		w_full = true,
		on_resize = Grid.measure(width),
		ui.each(rows, function(_r: machine_logic.DefaultRow, _i: number, row: State<machine_logic.DefaultRow>): Node
			return SizeRow { row = row, width = width, can_edit = cfg.can_edit, on_pick = cfg.set_machine }
		end, {
			key = function(r: machine_logic.DefaultRow): string
				return r.id
			end,
			w_full = true,
		}),
	}
end)

local function default_machine_for(cfg: ScopeCfg): Node
	local function ids(): string
		local out = {}
		for _, m in cfg.machines() do
			table.insert(out, m.id)
		end
		return table.concat(out, ",")
	end
	return ui.show(function(): boolean
		return ids() ~= ""
	end, ds.Settings.Section {
		title = ui.t("settings.cloud.machine.title"),
		description = ui.t("settings.cloud.machine.description"),
		row(
			`{cfg.key}_machine`,
			ds.Settings.Group {
				ui.column {
					w_full = true,
					px = "$space.2",
					py = "$space.2",
					gap = "$space.2",
					MachineChoice { cfg = cfg },
					ui.show(function(): boolean
						return cfg.machine_failure() ~= nil
					end, ui.text {
						ui.t("settings.cloud.machine.failed"),
						wrap = true,
						text_size = "$font.size.sm",
						line_height = "$font.line.sm",
						color = "$zeron.tone.danger.ink",
					}),
				},
			}
		),
	})
end

local function default_reach_for(cfg: ScopeCfg): Node
	local chosen = ui.state(`settings_{cfg.key}_cloud_reach`, "devices" :: string?)
	ui.effect(function()
		local now = cfg.reach()
		if chosen:peek() ~= now then
			chosen:set(now)
		end
	end)
	return ui.show(function(): boolean
		local st = cfg.status()
		return st ~= nil and st.reach ~= nil
	end, ds.Settings.Section {
		title = ui.t("settings.cloud.reach.title"),
		description = ui.t("settings.cloud.reach.description"),
		row(
			`{cfg.key}_reach`,
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("settings.cloud.reach.title"),
					description = function(): string
						return if cfg.reach_failure() ~= nil
							then ui.t("settings.cloud.reach.failed"):get()
							elseif chosen:get() == "isolated" then ui.t("ds.composer.reach.isolated_hint"):get()
							else ui.t("ds.composer.reach.devices_hint"):get()
					end,
					control = ds.Select {
						value = chosen,
						name = ui.t("settings.cloud.reach.title"),
						w = 160,
						disabled = function(): boolean
							return not cfg.can_edit()
						end,
						options = function(): { { value: string, label: string } }
							return {
								{ value = "devices", label = ui.t("ds.composer.reach.devices"):get() },
								{ value = "isolated", label = ui.t("ds.composer.reach.isolated"):get() },
							}
						end,
						on_change = function(reach: any)
							cfg.set_reach(reach)
						end,
					},
				},
			}
		),
	})
end

local function github_now(): github.Now
	return github.now:get() :: github.Now
end

local function github_phase(): any
	local p = github_now().phase
	if p == "checking" then
		return "starting"
	elseif p == "unavailable" then
		return "failed"
	end
	return p
end

local forgetting = ui.state("settings_cloud_github_forgetting", nil :: github.Account?)
local forget_open = ui.state("settings_cloud_github_forget_open", false)

local function account_row(first: github.Account, _i: number, now: State<github.Account>): Node
	local function needs_reconnect(): boolean
		return now:get().status == "needs_reconnect"
	end
	return ds.Settings.Row {
		lead = ds.Avatar {
			seed = first.login,
			size = 32,
			label = first.login,
			src = function(): string?
				return now:get().avatar
			end,
		},
		label = function(): string
			return now:get().login
		end,
		description = function(): string
			return if needs_reconnect()
				then ui.t("settings.cloud.github.needs_reconnect_description"):get()
				else ui.t("settings.cloud.github.connected"):get()
		end,
		truncate = true,
		badge = ui.show(needs_reconnect, ds.Badge { ui.t("settings.cloud.github.needs_reconnect"), tone = "warning", size = "sm" }),
		control = ui.show(function(): boolean
			return not github.connecting(github_now())
		end, ui.row {
			gap = "$space.2",
			items = "center",
			ui.show(needs_reconnect, ds.Button {
				ui.t("settings.cloud.github.reconnect"),
				tone = "secondary",
				size = "sm",
				on_click = github.connect,
			}),
			ds.Button {
				ui.t("settings.cloud.github.disconnect"),
				tone = "ghost",
				size = "sm",
				on_click = function()
					forgetting:set(now:peek())
					forget_open:set(true)
				end,
			},
		}),
	}
end

local function github_accounts(): Node
	local accounts = ui.computed(function(): { github.Account }
		return github.accounts(github_now())
	end)
	local function some(): boolean
		return #accounts:get() > 0
	end
	return ui.column {
		w_full = true,
		gap = "$space.2",
		ds.Settings.Each(accounts, account_row, {
			key = function(a: github.Account): string
				return a.slot or a.login
			end,
		}),
		ui.show(function(): boolean
			return github_now().already ~= nil
		end, ds.Callout {
			tone = "info",
			title = function(): string
				return ui.t("settings.cloud.github.already_title", { login = github_now().already or "" }):get()
			end,
			body = ui.t("settings.cloud.github.already_body"),
		}),
		ui.show(function(): boolean
			return some() and not github.connecting(github_now()) and github_now().phase ~= "failed"
		end, ds.Settings.Group {
			ds.Settings.Row {
				icon = "plus",
				label = ui.t("settings.cloud.github.another"),
				description = ui.t("settings.cloud.github.another_description"),
				control = ds.Button {
					ui.t("settings.cloud.github.another_action"),
					tone = "secondary",
					size = "sm",
					on_click = github.connect,
				},
			},
			ds.Settings.Row {
				icon = "git-branch",
				label = ui.t("settings.cloud.github.install"),
				description = ui.t("settings.cloud.github.install_description"),
				control = ds.Button {
					ui.t("settings.cloud.repos.choose"),
					tone = "ghost",
					size = "sm",
					on_click = github.choose,
					ds.Icon { name = "arrow-up-right", size = 14 },
				},
			},
		}),
		ds.Dialog {
			open = forget_open,
			tone = "danger",
			title = function(): string
				local a = forgetting:get()
				return ui.t("settings.cloud.github.forget_title", { login = if a then a.login else "" }):get()
			end,
			body = ui.t("settings.cloud.github.forget_body"),
			confirm = {
				label = ui.t("settings.cloud.github.disconnect"),
				on_click = function()
					local a = forgetting:peek()
					if a then
						github.forget(a)
					end
				end,
			},
		},
	}
end

local function github_section(): Node
	local copied = ui.use_state(false)
	local function copy()
		local code = github_now().code
		if code then
			ui.clipboard.write(code)
		end
	end
	local was = github_now().phase
	ui.effect(function()
		local p = github_now().phase
		if p == "connected" and was ~= "connected" and was ~= "checking" then
			cloud.load_repos()
		end
		was = p
	end)
	local function logins(): string
		local out = {}
		for _, a in github.accounts(github_now()) do
			table.insert(out, `{a.login}:{a.status}`)
		end
		return table.concat(out, ",")
	end
	local logins_were = logins()
	ui.effect(function()
		local now = logins()
		if now ~= logins_were then
			logins_were = now
			if github_now().phase == "connected" then
				cloud.load_repos()
			end
		end
	end)
	local function block_shows(): boolean
		local n = github_now()
		return #github.accounts(n) == 0 or github.connecting(n) or n.phase == "failed"
	end
	return ds.Settings.Section {
		title = "GitHub",
		description = ui.t("settings.cloud.github.description"),
		row(
			"github",
			ui.column {
				w_full = true,
				gap = "$space.2",
				github_accounts(),
				ui.show(function(): boolean
					return #github.accounts(github_now()) > 0 and github.connecting(github_now())
				end, ui.text {
					ui.t("settings.cloud.github.another_hint"),
					wrap = true,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					color = "$text.tertiary",
				}),
				ui.show(block_shows, ds.GitHubBlock {
					hug = true,
					state = github_phase,
					copied = copied,
					code = function()
						return github_now().code
					end,
					account = function()
						return github_now().account
					end,
					repos = function()
						return github_now().repos
					end,
					failed = function()
						return github_now().failure
					end,
					on_connect = function()
						if github_now().phase == "unavailable" then
							github.load()
						else
							github.connect()
						end
					end,
					on_cancel = github.cancel,
					on_disconnect = function()
						github.disconnect()
					end,
					on_copy = copy,
					on_open = function()
						copy()
						github.open()
					end,
					on_choose = github.choose,
				}),
			}
		),
	}
end

local SHOWN = 6

local function repositories_for(cfg: ScopeCfg, connected: () -> boolean, on_refresh: () -> (), show_accounts: () -> boolean, on_choose: (() -> ())?): Node
	local shown = ui.computed(function(): { cloud.Repo }
		local out = {}
		for i, r in cfg.repos() or {} do
			if i > SHOWN then
				break
			end
			table.insert(out, r)
		end
		return out
	end)
	local function count(): number
		return #(cfg.repos() or {})
	end
	return ui.show(
		connected,
		ds.Settings.Section {
			title = ui.t("settings.cloud.repos.title"),
			description = ui.t("settings.cloud.repos.description"),
			trail = ds.IconButton {
				icon = "refresh",
				label = ui.t("settings.cloud.repos.refresh"),
				size = "sm",
				on_click = on_refresh,
			},
			row(
				`{cfg.key}_repos`,
				ui.column {
					w_full = true,
					gap = "$space.2",
					ui.show(function(): boolean
						return count() == 0
					end, ds.Settings.Group {
						ds.Settings.Row {
							label = function(): string
								return if cfg.repos() == nil
									then ui.t("settings.cloud.repos.checking"):get()
									else ui.t("settings.cloud.repos.none"):get()
							end,
							description = ui.t("settings.cloud.repos.none_description"),
							icon = "git-branch",
							control = if on_choose
								then ds.Button {
									ui.t("settings.cloud.repos.choose"),
									tone = "secondary",
									size = "sm",
									on_click = on_choose,
									ds.Icon { name = "arrow-up-right", size = 14 },
								}
								else nil,
						},
					}),
					ds.Settings.Each(shown, function(_r: cloud.Repo, _i: number, r: State<cloud.Repo>): Node
						return ds.Settings.Row {
							label = function(): string
								return r:get().name
							end,
							icon = "git-branch",
							truncate = true,
							badge = ui.show(function(): boolean
								return r:get().private
							end, ds.Badge { ui.t("settings.cloud.repos.private"), size = "sm" }),
							control = ui.show(function(): boolean
								return show_accounts() and r:get().account ~= nil
							end, ui.text {
								function(): string
									return r:get().account or ""
								end,
								text_size = "$font.size.sm",
								line_height = "$font.line.sm",
								color = "$text.tertiary",
							}),
						}
					end, {
						key = function(r: cloud.Repo): string
							return r.name
						end,
					}),
					ui.show(function(): boolean
						return count() > SHOWN
					end, ui.row {
						px = ds.Settings.inset(),
						ui.text {
							function(): string
								return ui.t("settings.cloud.repos.more", { n = count() - SHOWN }):get()
							end,
							text_size = "$font.size.sm",
							line_height = "$font.line.sm",
							color = "$text.tertiary",
						},
					}),
				}
			),
		}
	)
end

local function unreachable_for(phase_fn: () -> any, retry: () -> ()): Node
	return ui.show(function(): boolean
		local now = phase_fn()
		return now.phase == "failed" and now.status == nil
	end, ds.Callout {
		tone = "warning",
		title = ui.t("settings.cloud.unreachable.title"),
		body = function(): string
			local why = phase_fn().failure
			return if why == "offline"
				then ui.t("settings.engine.offline"):get()
				elseif why == "outdated" then ui.t("settings.cloud.unreachable.outdated"):get()
				else ui.t("settings.cloud.unreachable.failed"):get()
		end,
		action = { label = ui.t("common.retry") :: any, on_click = retry },
	})
end

local function org_cloud_overview(): Node
	local disable_open = ui.state("settings_org_cloud_disable_open", false)
	return ui.column {
		id = "org-cloud-status-section",
		w_full = true,
		gap = "$space.4",
		ds.Settings.Section {
			title = ui.t("settings.cloud.org.overview_title") :: any,
			description = ui.t("settings.cloud.org.overview_description") :: any,
			ds.Settings.Group {
				ds.Settings.Row {
					label = function(): string
						local name = org_cloud.org_name()
						if name then
							return ui.t("settings.cloud.org.named", { org = name }):get()
						end
						return ui.t("settings.cloud.tabs.org"):get()
					end,
					description = function(): string
						local s = org_cloud.now:get().status
						if not org_cloud.on() then
							return ui.t("settings.cloud.org.disabled_hint"):get()
						end
						if s and s.member_monthly_cap ~= nil then
							return ui.t("settings.cloud.org.member_spend_summary", {
								used = M.group(math.floor(s.member_monthly_credits or 0)),
								cap = M.group(math.floor(s.member_monthly_cap)),
							}):get()
						end
						if s and s.credits ~= nil then
							return ui.t("settings.cloud.org.credits_summary", { credits = M.credits(s.credits) }):get()
						end
						return ui.t("settings.cloud.org.enabled_hint"):get()
					end,
					badge = ui.row {
						gap = "$space.1",
						items = "center",
						ui.show(
							org_cloud.on,
							ds.Badge { ui.t("settings.cloud.org.enabled"), tone = "success", size = "sm" },
							ds.Badge { ui.t("settings.cloud.org.disabled"), tone = "neutral", size = "sm" }
						),
						ui.show(org_cloud.cap_exceeded, ds.Badge {
							ui.t("settings.members.org_cloud.cap_exceeded"),
							tone = "warning",
							size = "sm",
						}),
					},
					control = ui.show(org_cloud.is_admin, ui.show(
						org_cloud.on,
						ds.Button {
							ui.t("settings.cloud.org.disable"),
							tone = "danger",
							size = "sm",
							busy = function(): boolean
								return org_cloud.now:get().enable_busy
							end,
							disabled = function(): boolean
								return org_cloud.now:get().enable_busy
							end,
							on_click = function()
								disable_open:set(true)
							end,
						},
						ui.show(function(): boolean
							return store.features:get().orgCloud
						end, ds.Button {
							ui.t("settings.cloud.org.enable"),
							tone = "primary",
							size = "sm",
							busy = function(): boolean
								return org_cloud.now:get().enable_busy
							end,
							disabled = function(): boolean
								return org_cloud.now:get().enable_busy
							end,
							on_click = function()
								org_cloud.enable(function(ok: boolean)
									if ok then
										store.load_policies()
										org_vault.load()
									end
								end)
							end,
						})
					)),
				},
			},
			ui.show(function(): boolean
				return not org_cloud.on() and not org_cloud.is_admin()
			end, ds.Callout {
				tone = "info",
				body = ui.t("settings.cloud.org.disabled_member_hint") :: any,
			}),
			ui.show(function(): boolean
				return org_cloud.on() and not org_cloud.is_admin()
			end, ds.Callout {
				tone = "info",
				body = ui.t("settings.cloud.org.member_readonly") :: any,
			}),
			ui.show(function(): boolean
				return org_cloud.cap_exceeded()
			end, ds.Callout {
				tone = "warning",
				body = ui.t("account.org_cloud.errors.cap_exceeded") :: any,
			}),
		},
		ds.Dialog {
			open = disable_open,
			tone = "danger",
			title = ui.t("settings.cloud.org.disable_confirm_title"),
			body = ui.t("settings.cloud.org.disable_confirm_body"),
			confirm = {
				label = ui.t("settings.cloud.org.disable"),
				on_click = function()
					org_cloud.disable(function(ok: boolean)
						if ok then
							store.load_policies()
						end
					end)
				end,
			},
		},
	}
end

local function org_github_section(): Node
	local copied = ui.use_state(false)
	return ui.column {
		id = "org-cloud-github-section",
		w_full = true,
		ds.Settings.Section {
			title = "GitHub",
			description = ui.t("settings.cloud.org.github_description"),
			ui.show(org_cloud.is_admin, ds.GitHubBlock {
				hug = true,
				state = function(): any
					return org_vault.github_phase()
				end,
				copied = copied,
				code = function(): string?
					local f = org_vault.now:get().github_flow
					return if f then f.user_code else nil
				end,
				account = function(): string?
					return org_vault.github_account()
				end,
				failed = function(): string?
					return org_vault.error_text(org_vault.now:get().github_error)
				end,
				on_connect = org_vault.github_connect,
				on_cancel = org_vault.github_cancel,
				on_disconnect = org_vault.github_disconnect,
				on_copy = function()
					local f = org_vault.now:peek().github_flow
					if f and f.user_code then
						ui.clipboard.write(f.user_code)
					end
				end,
				on_open = function()
					local f = org_vault.now:peek().github_flow
					if f and f.user_code then
						ui.clipboard.write(f.user_code)
					end
					org_vault.github_open()
				end,
			}, ds.Settings.Group {
				ds.Settings.Row {
					label = "GitHub",
					description = function(): string
						local acc = org_vault.github_account()
						if acc then
							return ui.t("settings.providers.org_vault.github_connected", { account = acc }):get()
						end
						return ui.t("settings.cloud.org.github_member_readonly"):get()
					end,
					badge = ui.show(function(): boolean
						return org_vault.github_phase() == "connected"
					end, ds.Badge { ui.t("settings.providers.org_vault.connected"), tone = "success", size = "sm" }),
				},
			}),
		},
	}
end

function M.view(): Node
	cloud.load()
	github.load()
	if org_cloud.active_org() ~= nil then
		org_cloud.load()
	end
	local tab = ui.state("settings_cloud_scope_tab", "personal" :: "personal" | "org")
	local loaded_tab = ""
	local loaded_org: string? = nil
	ui.effect(function()
		local org = org_cloud.active_org()
		if org == nil then
			loaded_tab = ""
			loaded_org = nil
			if tab:peek() ~= "personal" then
				tab:set("personal")
			end
			return
		end
		local cur_tab = tab:get()
		if cur_tab == "org" and (loaded_tab ~= "org" or loaded_org ~= org) then
			loaded_tab = "org"
			loaded_org = org
			org_cloud.load()
			org_vault.load()
			store.load_org()
			if not store.policies:peek() then
				store.load_policies(org)
			end
		elseif cur_tab ~= "org" then
			loaded_tab = cur_tab
			loaded_org = org
		end
	end)
	local p_cfg = personal_cfg()
	local o_cfg = org_cfg()
	return ds.Settings.Page {
		title = ui.t("settings.cloud.title"),
		description = ui.t("settings.cloud.description"),
		ui.show(function(): boolean
			return org_cloud.active_org() ~= nil
		end, ui.div {
			id = "settings-cloud-tabs",
			w_full = true,
			ds.Tabs {
				value = tab,
				options = {
					{ value = "personal", label = ui.t("settings.cloud.tabs.personal") },
					{ value = "org", label = ui.t("settings.cloud.tabs.org") },
				},
			},
		}),
		ui.presence(function(): string
			return if org_cloud.active_org() ~= nil then tab:get() else "personal"
		end, function(scope: string): Node
			if scope == "org" then
				return ui.column {
					id = "settings-org-cloud-tab",
					w_full = true,
					gap = "$space.6",
					unreachable_for(function()
						return org_cloud.now:get()
					end, org_cloud.load),
					org_cloud_overview(),
					ui.show(org_cloud.on, ui.column {
						w_full = true,
						gap = "$space.6",
						default_machine_for(o_cfg),
						default_reach_for(o_cfg),
						org_github_section(),
						repositories_for(o_cfg, function(): boolean
							return org_vault.github_phase() == "connected" or #(o_cfg.repos() or {}) > 0
						end, function()
							org_cloud.load_repos()
							org_vault.load()
						end, function(): boolean
							return false
						end, nil),
					}),
				}
			end
			return ui.column {
				id = "settings-personal-cloud-tab",
				w_full = true,
				gap = "$space.6",
				unreachable_for(function()
					return cloud.now:get()
				end, cloud.load),
				ui.show(function(): boolean
					local st = cloud.now:get().status
					return st ~= nil and st.state == "error"
				end, ds.Callout {
					tone = "warning",
					title = ui.t("settings.cloud.attention.title"),
					body = function(): string
						local st = cloud.now:get().status
						return (st and st.error) or ui.t("settings.cloud.attention.failed"):get()
					end,
					action = { label = ui.t("common.retry") :: any, on_click = cloud.load },
				}),
				ui.show(function(): boolean
					return cloud.on()
				end, ui.column {
					w_full = true,
					gap = "$space.6",
					default_machine_for(p_cfg),
					default_reach_for(p_cfg),
					github_section(),
					repositories_for(p_cfg, function(): boolean
						return github_now().phase == "connected"
					end, function()
						cloud.load_repos()
						github.load()
					end, function(): boolean
						return github.many(github_now())
					end, github.choose),
				}),
			}
		end, { w_full = true }),
	}
end

return M
