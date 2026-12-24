local ds = require("@ds")
local Menu = require("@ds/menu")
local Surface = require("@ds/surface")
local SessionRow = require("@ds/session_row")
local FadeText = require("@ds/fade_text")
local Icon = require("@ds/icon")
local toast = require("@ds/toast")
local locale = require("@ds/locale")
local auth = require("@account/auth")
local store = require("@app/screens/settings/store")
local native_identity = require("@app/screens/settings/native_identity")
local streamer = require("@app/screens/shell/streamer")
local sharing = require("@app/screens/shell/sidebar_sharing")

local M = {}

local open = ui.state("shell_org_switcher_open", false)
local switching = ui.state("shell_org_switching", nil :: string?)
local creating = ui.state("shell_org_create_open", false)
local create_name = ui.state("shell_org_create_name", "")
local create_edge = ui.state("shell_org_create_edge", "")
local create_secret = ui.state("shell_org_create_secret", "")
local create_error = ui.state("shell_org_create_error", nil :: string?)
local create_error_field = ui.state("shell_org_create_error_field", nil :: ("name" | "secret" | "form")?)
local creating_busy = ui.state("shell_org_create_busy", false)

local joining = ui.state("shell_org_join_open", false)
local join_input = ui.state("shell_org_join_input", "")
local join_name = ui.state("shell_org_join_name", "")
local join_preview = ui.state("shell_org_join_preview", nil :: any)
local join_preview_raw = ui.state("shell_org_join_preview_raw", "")
local join_error = ui.state("shell_org_join_error", nil :: string?)
local join_busy = ui.state("shell_org_join_busy", false)
local app_link = ui.shared("app.link", { seq = 0 })
local last_join_seq = 0
local last_pair_seq = 0

local loaded_user = ""
local loaded_org: string? = nil
local load_gen = 0

local function host_of(url: string?): string?
	if type(url) ~= "string" or url == "" then
		return nil
	end
	local h = string.match(url, "^https?://([^/%?]+)")
	if h and h ~= "edge.cielon.dev" and h ~= "edge.zeron.sh" then
		return h
	end
	return nil
end

local function role_label(role: string?): string
	return if role == "admin" then ui.t("settings.members.admin"):get() else ui.t("settings.members.member"):get()
end

local function org_key(o: store.Org): string
	return o.organization_id
end

local function inv_key(inv: store.PendingInvitation): string
	return inv.id
end

ui.effect(function()
	local acc = auth.account:get() :: auth.Account
	if acc.state ~= "signed_in" or not acc.user then
		load_gen += 1
		loaded_user = ""
		loaded_org = nil
		open:set(false)
		return
	end
	if loaded_user ~= acc.user.id or loaded_org ~= acc.organization_id then
		loaded_user = acc.user.id
		loaded_org = acc.organization_id
		load_gen += 1
		local mine = load_gen
		ui.after(0, function()
			if load_gen ~= mine then
				return
			end
			store.load_orgs()
			store.load_pending_invitations()
		end)
	end
end)

ui.effect(function()
	local typed = create_name:get()
	local typed_secret = create_secret:get()
	local typed_edge = create_edge:get()
	if (typed ~= "" or typed_secret ~= "" or typed_edge ~= "") and create_error:peek() ~= nil then
		create_error:set(nil)
		create_error_field:set(nil)
	end
end)

ui.effect(function()
	local raw = string.match(join_input:get(), "^%s*(.-)%s*$") or ""
	if raw ~= join_preview_raw:peek() then
		if join_preview:peek() ~= nil then
			join_preview:set(nil)
		end
		if join_preview_raw:peek() ~= "" then
			join_preview_raw:set("")
		end
		if join_error:peek() ~= nil then
			join_error:set(nil)
		end
	end
end)

local function submit_create()
	if creating_busy:peek() then
		return
	end
	local trimmed = string.match(create_name:peek(), "^%s*(.-)%s*$") or ""
	if trimmed == "" then
		create_error_field:set("name")
		create_error:set(ui.t("shell.org_switcher.name_empty"):get())
		return
	elseif #trimmed > 80 then
		create_error_field:set("name")
		create_error:set(ui.t("shell.org_switcher.name_too_long"):get())
		return
	end
	local edge_trimmed = string.match(create_edge:peek(), "^%s*(.-)%s*$") or ""
	local secret_trimmed = string.match(create_secret:peek(), "^%s*(.-)%s*$") or ""
	local opts: { edge_url: string?, server_secret: string? }? = nil
	if edge_trimmed ~= "" or secret_trimmed ~= "" then
		opts = {
			edge_url = if edge_trimmed ~= "" then edge_trimmed else nil,
			server_secret = if secret_trimmed ~= "" then secret_trimmed else nil,
		}
	end
	creating_busy:set(true)
	create_error:set(nil)
	create_error_field:set(nil)
	store.create_org(trimmed, function(ok: boolean, word: string?)
		creating_busy:set(false)
		if ok then
			creating:set(false)
			create_name:set("")
			create_edge:set("")
			create_secret:set("")
			create_error:set(nil)
			create_error_field:set(nil)
		else
			if word == "server_secret_required" then
				create_error_field:set("secret")
			else
				create_error_field:set("form")
			end
			create_error:set(if word == "timed_out" then store.says("switch_timed_out") else store.says(word))
		end
	end, opts)
end

local function preview_join()
	if join_busy:peek() then
		return
	end
	local raw = string.match(join_input:peek(), "^%s*(.-)%s*$") or ""
	if raw == "" then
		join_error:set(ui.t("shell.org_switcher.join_input_label"):get())
		return
	end
	join_busy:set(true)
	join_error:set(nil)
	join_preview:set(nil)
	join_preview_raw:set("")
	store.preview_team_invite(raw, function(preview: any?, err_msg: string?)
		join_busy:set(false)
		local current_raw = string.match(join_input:peek(), "^%s*(.-)%s*$") or ""
		if current_raw ~= raw then
			return
		end
		if preview then
			join_preview_raw:set(raw)
			join_preview:set(preview)
		else
			join_error:set(err_msg or store.says("failed"))
		end
	end)
end

local function confirm_join()
	if join_busy:peek() then
		return
	end
	local raw = string.match(join_input:peek(), "^%s*(.-)%s*$") or ""
	if raw == "" then
		return
	end
	if join_preview:peek() == nil or join_preview_raw:peek() ~= raw then
		preview_join()
		return
	end
	local name_trimmed = string.match(join_name:peek(), "^%s*(.-)%s*$") or ""
	join_busy:set(true)
	join_error:set(nil)
	store.redeem_team_invite(raw, function(res: any?, err_msg: string?)
		join_busy:set(false)
		if err_msg then
			join_error:set(err_msg)
			return
		end
		joining:set(false)
		join_input:set("")
		join_name:set("")
		join_preview:set(nil)
		join_preview_raw:set("")
		if type(res) == "table" and res.status == "pending_approval" then
			toast.show { title = ui.t("shell.org_switcher.join_pending_approval"):get(), tone = "info" }
		else
			toast.show { title = ui.t("shell.org_switcher.joined"):get(), tone = "success" }
		end
	end, nil, if name_trimmed ~= "" then name_trimmed else nil)
end

ui.effect(function()
	local link: any = app_link:get()
	if type(link) == "table" and type(link.seq) == "number" and link.seq > last_join_seq and type(link.join) == "string" and link.join ~= "" then
		last_join_seq = link.seq
		if streamer.active:peek() then
			return
		end
		join_input:set(link.join)
		join_error:set(nil)
		join_preview:set(nil)
		join_preview_raw:set("")
		joining:set(true)
		ui.after(0, preview_join)
	end
	if type(link) == "table" and type(link.seq) == "number" and link.seq > last_pair_seq and type(link.pair) == "string" and link.pair ~= "" then
		last_pair_seq = link.seq
		if streamer.active:peek() then
			return
		end
		native_identity.open_pair_join(link.pair)
	end
end)

ui.effect(function()
	if streamer.active:get() then
		open:set(false)
		creating:set(false)
		joining:set(false)
	end
end)

local function switch_to_local()
	if store.org:peek() == nil or switching:peek() ~= nil then
		open:set(false)
		return
	end
	switching:set("__local__")
	open:set(false)
	store.switch_local(function()
		switching:set(nil)
	end)
end

local function switch_to(id: string)
	local cur = store.org:peek()
	if (cur and cur.organization_id == id) or switching:peek() ~= nil then
		open:set(false)
		return
	end
	switching:set(id)
	open:set(false)
	store.switch_org(id, function()
		switching:set(nil)
	end)
end

local function org_row(_o: store.Org, _i: number, o: State<store.Org>): Node
	local id = o:peek().organization_id
	local function is_current(): boolean
		local cur = store.org:get()
		return cur ~= nil and cur.organization_id == id
	end
	return Menu.Row {
		icon = "users-group-rounded",
		label = function()
			return o:get().name
		end,
		description = function(): string?
			return host_of(o:get().edge_url)
		end,
		-- Active row uses a background wash without a check glyph per UI design rules.
		bg = function(): Color
			return if is_current() then "$zeron.menu.selected" else "#00000000"
		end,
		trail = {
			ds.Badge {
				function(): string
					return role_label(o:get().role)
				end,
				size = "sm",
				tone = "neutral",
			},
		},
		on_click = function()
			switch_to(id)
		end,
	}
end

local function invitation_row(_inv: store.PendingInvitation, _i: number, inv: State<store.PendingInvitation>): Node
	local id = inv:peek().id
	return ui.row {
		w_full = true,
		px = "$space.2",
		py = "$space.1",
		gap = "$space.2",
		items = "center",
		rounded = Menu.row_radius(),
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$zeron.space.hair",
			FadeText {
				function(): string
					local cur = inv:get()
					return cur.organization_name or cur.organization_id
				end,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			FadeText {
				function(): string
					return ui.t("shell.org_switcher.invited_as", { role = role_label(inv:get().role) }):get()
				end,
				text_size = "$font.size.xs",
				line_height = "$font.line.xs",
				color = "$text.tertiary",
			},
		},
		ui.row {
			shrink = 0,
			gap = "$space.1",
			items = "center",
			ds.Button {
				ui.t("shell.org_switcher.accept"),
				size = "sm",
				tone = "secondary",
				on_click = function()
					open:set(false)
					store.accept_invitation(id, function(ok: boolean)
						if ok then
							toast.show { title = ui.t("shell.org_switcher.joined"):get(), tone = "success" }
						end
					end)
				end,
			},
			ds.Button {
				ui.t("shell.org_switcher.decline"),
				size = "sm",
				tone = "ghost",
				on_click = function()
					store.decline_invitation(id)
				end,
			},
		},
	}
end

function M.open_create()
	open:set(false)
	create_name:set("")
	create_edge:set("")
	create_secret:set("")
	create_error:set(nil)
	create_error_field:set(nil)
	creating:set(true)
end

function M.open_join(prefill: string?)
	open:set(false)
	join_input:set(prefill or "")
	join_name:set("")
	join_preview:set(nil)
	join_preview_raw:set("")
	join_error:set(nil)
	joining:set(true)
	if prefill and prefill ~= "" then
		ui.after(0, preview_join)
	end
end

function M.View(): Node
	local function active_name(): string
		if streamer.active:get() then
			return locale.s("streamer.workspace_placeholder")
		end
		local o = store.org:get()
		if o and o.name ~= "" then
			return o.name
		end
		if auth.is_native:get() then
			return ui.t("shell.org_switcher.personal_local"):get()
		end
		return ui.t("shell.org_switcher.no_org"):get()
	end
	local function toggle()
		if streamer.active:peek() then
			return
		end
		local next_open = not open:peek()
		open:set(next_open)
		if next_open then
			store.load_pending_invitations()
		end
	end
	local trigger = Surface {
		id = "sidebar-org-switcher",
		depth = "flat",
		interactive = true,
		selected = function(): boolean
			return open:get()
		end,
		role = "button",
		focusable = true,
		expanded = function(): boolean
			return open:get()
		end,
		label = ui.t("shell.org_switcher.label"),
		w_full = true,
		h = ui.raw(SessionRow.SLOT, "matches sidebar row height"),
		pl = 0,
		pr = "$space.2",
		gap = 0,
		items = "center",
		border = 0,
		direction = "row",
		on_click = toggle,
		on_key = function(e)
			if e.key == " " or e.key == "Enter" then
				toggle()
				return true
			end
			return false
		end,
		ui.div {
			w = ui.raw(SessionRow.SLOT, "matches sidebar lead slot"),
			h = ui.raw(SessionRow.SLOT, "matches sidebar lead slot"),
			shrink = 0,
			items = "center",
			justify = "center",
			color = "$text.secondary",
			Icon { name = "users-group-rounded", size = 15 },
		},
		ui.row {
			grow = 1,
			min_w = 0,
			gap = "$space.2",
			items = "center",
			FadeText {
				active_name,
				grow = 1,
				min_w = 0,
				text_size = "$font.size.md",
				weight = "$font.weight.medium",
				color = "$text.primary",
			},
			ui.show(function(): boolean
				return not streamer.active:get() and store.org:get() == nil and auth.is_native:get()
			end, function(): Node
				return ds.Badge {
					ui.t("shell.org_switcher.local_badge"),
					size = "sm",
					tone = "neutral",
				}
			end),
			ui.show(function(): boolean
				return not streamer.active:get() and #store.pending_invitations:get() > 0
			end, function(): Node
				return ds.Badge {
					function(): string
						return tostring(#store.pending_invitations:get())
					end,
					size = "sm",
					tone = "accent",
					dot = true,
					shape = "pill",
				}
			end),
			ui.show(function(): boolean
				return not streamer.active:get()
			end, function(): Node
				return ui.div {
					shrink = 0,
					color = "$text.tertiary",
					Icon { name = "alt-arrow-down", size = 12 },
				}
			end),
		},
	}

	local function scope(value: string, icon: Icon.Name): Node
		return Menu.Row {
			label = locale.t(`multiplayer.filter.{value}`),
			icon = icon,
			checked = function(): boolean
				return sharing.filter:get() == value
			end,
			on_click = function()
				sharing.filter:set(value)
				open:set(false)
			end,
		}
	end
	local menu = ui.menu(Menu.panel {
		open = open,
		anchor = trigger,
		placement = { side = "bottom", align = "start", offset = 4 },
		w = 272,
		Menu.Group {
			heading = locale.s("shell.org_switcher.organizations"),
			ui.show(auth.is_native, Menu.Row {
				icon = "laptop",
				label = locale.s("shell.org_switcher.personal_local"),
				bg = function(): Color
					return if store.org:get() == nil then "$zeron.menu.selected" else "#00000000"
				end,
				trail = {
					ds.Badge {
						ui.t("shell.org_switcher.local_badge"),
						size = "sm",
						tone = "neutral",
					},
				},
				on_click = switch_to_local,
			}),
			ui.each(store.orgs, org_row, { key = org_key }),
		},
		ui.show(function(): boolean
			return not streamer.active:get() and next(sharing.by_id:get()) ~= nil
		end, ui.column {
			id = "sharing-filter",
			w_full = true,
			Menu.Rule(),
			Menu.Group {
				heading = locale.s("multiplayer.filter.label"),
				scope("all", "chat-round-line"),
				scope("direct", "inbox"),
				scope("mine", "users-group-rounded"),
				scope("org", "global"),
			},
		}),
		ui.show(function(): boolean
			return #store.pending_invitations:get() > 0
		end, ui.column {
			w_full = true,
			Menu.Rule(),
			Menu.Group {
				heading = locale.s("shell.org_switcher.pending_invitations"),
				ui.each(store.pending_invitations, invitation_row, { key = inv_key }),
			},
		}),
		Menu.Rule(),
		Menu.Group {
			Menu.Row {
				icon = "plus",
				label = locale.s("shell.org_switcher.create_org"),
				on_click = M.open_create,
			},
			ui.show(auth.is_native, Menu.Row {
				icon = "plug-circle",
				label = locale.s("shell.org_switcher.join_team"),
				on_click = function()
					M.open_join(nil)
				end,
			}),
		},
	})

	return ui.show(
		auth.signed_in,
		ui.column {
			w_full = true,
			shrink = 0,
			menu,
		}
	)
end

function M.Dialogs(): Node
	local dialog = ds.Dialog {
		open = creating,
		title = ui.t("shell.org_switcher.create_title"),
		body = ui.t("shell.org_switcher.create_body"),
		size = "md",
		confirm = {
			label = ui.t("shell.org_switcher.create_confirm"),
			keep_open = true,
			busy = function(): boolean
				return creating_busy:get()
			end,
			on_click = submit_create,
		},
		ui.column {
			w_full = true,
			gap = "$space.3",
			ds.TextField {
				value = create_name,
				label = ui.t("shell.org_switcher.create_name_label"),
				placeholder = ui.t("shell.org_switcher.create_placeholder"),
				w_full = true,
				autofocus = true,
				error = function(): string?
					return if create_error_field:get() == "name" then create_error:get() else nil
				end,
			},
			ui.show(auth.is_native, ui.column {
				w_full = true,
				gap = "$space.3",
				ds.TextField {
					value = create_secret,
					label = ui.t("shell.org_switcher.server_secret_label"),
					placeholder = ui.t("shell.org_switcher.server_secret_placeholder"),
					hint = ui.t("shell.org_switcher.server_secret_hint"),
					password = true,
					w_full = true,
					error = function(): string?
						return if create_error_field:get() == "secret" then create_error:get() else nil
					end,
				},
				ds.TextField {
					value = create_edge,
					label = ui.t("shell.org_switcher.custom_edge_label"),
					placeholder = ui.t("shell.org_switcher.custom_edge_placeholder"),
					hint = ui.t("shell.org_switcher.custom_edge_hint"),
					w_full = true,
				},
			}),
			ui.show(function(): boolean
				return create_error_field:get() == "form" and create_error:get() ~= nil
			end, ds.Callout {
				tone = "danger",
				body = function(): string
					return create_error:get() or ""
				end :: any,
			}),
		},
	}

	local join_dialog = ds.Dialog {
		open = joining,
		title = ui.t("shell.org_switcher.join_title"),
		body = ui.t("shell.org_switcher.join_body"),
		size = "md",
		confirm = {
			label = function(): string
				local raw = string.match(join_input:get(), "^%s*(.-)%s*$") or ""
				return if join_preview:get() ~= nil and join_preview_raw:get() == raw
					then ui.t("shell.org_switcher.join_confirm"):get()
					else ui.t("shell.org_switcher.join_preview"):get()
			end :: any,
			keep_open = true,
			busy = function(): boolean
				return join_busy:get()
			end,
			on_click = confirm_join,
		},
		ui.column {
			w_full = true,
			gap = "$space.3",
			ds.TextField {
				value = join_input,
				label = ui.t("shell.org_switcher.join_input_label"),
				placeholder = ui.t("shell.org_switcher.join_input_placeholder"),
				w_full = true,
				autofocus = true,
				error = function(): string?
					return join_error:get()
				end,
			},
			ui.show(function(): boolean
				local raw = string.match(join_input:get(), "^%s*(.-)%s*$") or ""
				return join_preview:get() ~= nil and join_preview_raw:get() == raw
			end, ui.column {
				w_full = true,
				gap = "$space.2",
				ds.Callout {
					tone = function(): string
						local p = join_preview:get()
						return if p and p.isCustomEdge then "warning" else "info"
					end :: any,
					title = function(): string
						local p = join_preview:get()
						if not p then
							return ""
						end
						return ui.t("shell.org_switcher.join_preview_summary", {
							org = p.orgName or p.orgId or "",
							members = tostring(p.memberCount or 1),
							role = role_label(p.role),
						}):get()
					end :: any,
					body = function(): string
						local p = join_preview:get()
						if p and p.isCustomEdge then
							return ui.t("shell.org_switcher.join_custom_edge_warning", { edge = p.edgeUrl or "" }):get()
						end
						return ""
					end :: any,
				},
				ds.TextField {
					value = join_name,
					label = ui.t("shell.org_switcher.join_name_label"),
					placeholder = ui.t("shell.org_switcher.join_name_placeholder"),
					w_full = true,
				},
			}),
		},
	}

	return ui.show(
		auth.signed_in,
		ui.column {
			dialog,
			join_dialog,
			native_identity.pair_join_dialog(),
		}
	)
end

return M
