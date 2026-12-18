-- Settings → Members: the organization you work in, everyone in it and what they can do, found by name, and the invitations still open: the gallery's Members (dem

local ds = require("@ds")
local Menu = require("@ds/menu")
local api = require("@account/api")
local auth = require("@account/auth")
local org_cloud = require("@account/org_cloud")
local boundary = require("@app/screens/shell/boundary")
local store = require("@app/screens/settings/store")
local search = require("@app/screens/settings/search")
local locale = require("@ds/locale")
local visits = require("@app/screens/settings/visits")

local M = {}

M.ID = "members"
M.TITLE = "Members"

search.index(M.ID, ui.t("settings.members.title"), ui.t("settings.members.terms"), {
	{
		key = "org_name",
		title = ui.t("settings.members.org_name.label"),
		section = ui.t("settings.members.org_section"),
		terms = ui.t("settings.members.org_name.terms"),
	},
	{ key = "people", title = ui.t("settings.members.people.label"), terms = ui.t("settings.members.people.terms") },
	{ key = "people", title = ui.t("settings.members.invite.label"), terms = ui.t("settings.members.invite.terms") },
	{ key = "invitations", title = ui.t("settings.members.invitations.label"), terms = ui.t("settings.members.invitations.terms") },
})

local query = ui.state("settings_members_query", "")
local removing = ui.state("settings_members_removing", "")
local removing_open = ui.state("settings_members_removing_open", false)
local inviting = ui.state("settings_members_inviting", false)
local invitees = ui.state("settings_members_invitees", {} :: { string })
local invite_error = ui.state("settings_members_invite_error", nil :: string?)
local sending = ui.state("settings_members_sending", false)
local org_name = ui.state("settings_org_name", "")
local org_touched = ui.state("settings_org_touched", false)
local cap_open = ui.state("settings_members_cap_open", false)
local cap_user_id = ui.state("settings_members_cap_user_id", "")
local cap_user_name = ui.state("settings_members_cap_user_name", "")
local cap_draft = ui.state("settings_members_cap_draft", "")
local cap_busy = ui.state("settings_members_cap_busy", false)

local link_dialog_open = ui.state("settings_members_link_dialog_open", false)
local link_role = ui.state("settings_members_link_role", "member")
local link_max_uses = ui.state("settings_members_link_max_uses", "")
local link_require_approval = ui.state("settings_members_link_require_approval", false)
local link_busy = ui.state("settings_members_link_busy", false)
local link_created = ui.state("settings_members_link_created", nil :: api.CreatedInviteLink?)
local link_error = ui.state("settings_members_link_error", nil :: string?)

local function ROLES(): { any }
	return {
		{ value = "admin", label = ui.t("settings.members.admin"):get() },
		{ value = "member", label = ui.t("settings.members.member"):get() },
	}
end
local function role_label(role: string?): string
	return if role == "admin" then ui.t("settings.members.admin"):get() elseif role == "member" or role == nil then ui.t("settings.members.member"):get() else role
end

local found = ui.computed(function(): { store.Member }
	local q = string.lower(query:get())
	local out = {}
	for _, m in store.members:get() do
		local hay = string.lower(`{m.name or ""} {m.email or ""} {m.username or ""}`)
		if q == "" or string.find(hay, q, 1, true) then
			table.insert(out, m)
		end
	end
	return out
end)

local function by_id(item: any): string
	return item.id
end

local function member_name(m: store.Member): string
	return m.name or m.email or ui.t("settings.members.someone"):get()
end

local function member_user_id(m: store.Member): string
	local uid = (m :: any).user_id or (m :: any).userId
	return if type(uid) == "string" and uid ~= "" then uid else m.id
end

local function member_usage_for(user_id: string): org_cloud.MemberUsageRow?
	local summary = org_cloud.now:get().member_usage
	if not summary then
		return nil
	end
	for _, row in summary.members do
		if row.user_id == user_id then
			return row
		end
	end
	return nil
end

local function member_row(_m: store.Member, _i: number, m: State<store.Member>): Node
	local first = m:peek()
	local id = first.id
	local function can_change(): boolean
		return store.admin:get() and not m:get().you
	end
	local role = ui.use_state(first.role or "member")
	ui.effect(function()
		local r = m:get().role or "member"
		if r ~= role:peek() then
			role:set(r)
		end
	end)
	local menu_open = ui.use_state(false)
	local more = ds.IconButton {
		icon = "more-horizontal",
		label = ui.t("settings.members.more_for", { name = member_name(first) }),
		size = "md",
		tone = "quiet",
		on_click = function()
			menu_open:set(not menu_open:peek())
		end,
	}
	return ds.Settings.Row {
		label = function()
			return member_name(m:get())
		end,
		description = function()
			return m:get().email or ""
		end,
		private_description = true,
		detail = function(): string?
			return m:get().title
		end,
		lead = ds.Avatar {
			seed = first.username or id,
			size = 32,
			label = member_name(first),
			src = function(): string
				return store.photo_file(m:get().avatar)
			end,
		},
		badge = ui.row {
			gap = "$space.1",
			items = "center",
			ui.show(function()
				return m:get().you == true
			end, ds.Badge { ui.t("settings.members.you") }),
			ui.show(function(): boolean
				local u = member_usage_for(member_user_id(m:get()))
				return u ~= nil and u.cap_exceeded
			end, ds.Badge { ui.t("settings.members.org_cloud.cap_exceeded"), tone = "warning" }),
		},
		control = ui.row {
			gap = "$space.1",
			items = "center",
			ui.show(can_change, ui.row {
				gap = "$space.1",
				items = "center",
				ds.Select {
					value = role,
					name = ui.t("settings.members.role_of", { name = member_name(first) }),
					size = "sm",
					w = 108,
					options = ROLES,
					on_change = function(v: string)
						store.set_role(id, v)
					end,
				},
				ui.menu(Menu.panel {
					open = menu_open,
					anchor = more,
					placement = { side = "bottom", align = "end", offset = 4 },
					w = 200,
					Menu.Group {
						Menu.Row {
							icon = "trash-bin-minimalistic",
							label = locale.s("settings.members.remove_from_org"),
							danger = true,
							on_click = function()
								menu_open:set(false)
								removing:set(id)
								removing_open:set(true)
							end,
						},
					},
				}),
			}),
			ui.show(function()
				return not can_change()
			end, ds.Badge {
				function()
					return role_label(m:get().role)
				end,
				size = "md",
			}),
		},
	}
end

local function invitation_row(_i: store.Invitation, _n: number, inv: State<store.Invitation>): Node
	local id = inv:peek().id
	return ds.Settings.Row {
		label = function()
			return inv:get().email
		end,
		private_label = true,
		description = function()
			local i = inv:get()
			local day = if i.created_at then api.since(string.sub(i.created_at, 1, 10)) else nil
			if i.state == "expired" then
				return ui.t("settings.members.member"):get()
			end
			return if day then ui.t("settings.members.invited_on", { day = day }):get() else ui.t("settings.members.invited"):get()
		end,
		lead = ds.Avatar { seed = inv:peek().email, size = 32 },
		badge = ui.show(function()
			return inv:get().state == "expired"
		end, ds.Badge { ui.t("settings.members.expired"), tone = "warning" }),
		control = ui.row {
			gap = "$space.1",
			ds.Button {
				ui.t("settings.members.resend"),
				tone = "ghost",
				size = "sm",
				on_click = function()
					store.resend(id)
				end,
			},
			ds.Button {
				ui.t("settings.members.revoke"),
				tone = "ghost",
				size = "sm",
				on_click = function()
					store.revoke(id)
				end,
			},
		},
	}
end

local function invite_link_row(_i: store.TeamInviteLink, _n: number, inv: State<store.TeamInviteLink>): Node
	local id = inv:peek().id
	return ds.Settings.Row {
		label = function()
			return inv:get().codeHint
		end,
		description = function()
			local cur = inv:get()
			local uses = if cur.maxUses ~= nil
				then ui.t("settings.members.uses_limited", { used = tostring(cur.useCount or 0), max = tostring(cur.maxUses) }):get()
				else ui.t("settings.members.uses_unlimited", { used = tostring(cur.useCount or 0) }):get()
			return `{role_label(cur.role)} · {uses}`
		end,
		badge = ui.row {
			gap = "$space.1",
			items = "center",
			ui.show(function()
				return inv:get().requireApproval == true
			end, ds.Badge { ui.t("settings.members.approval_badge"), tone = "neutral" }),
			ui.show(function()
				local st = inv:get().state
				return st == "expired" or st == "revoked" or st == "exhausted"
			end, ds.Badge {
				function()
					return inv:get().state
				end,
				tone = "warning",
			}),
		},
		control = ui.show(function()
			return inv:get().state == "active"
		end, ds.Button {
			ui.t("settings.members.revoke"),
			tone = "ghost",
			size = "sm",
			on_click = function()
				store.revoke_invite_link(id)
			end,
		}),
	}
end

local function join_request_row(_r: store.TeamJoinRequest, _n: number, req: State<store.TeamJoinRequest>): Node
	local id = req:peek().id
	return ds.Settings.Row {
		label = function()
			local cur = req:get()
			return if cur.displayName and cur.displayName ~= "" then cur.displayName else cur.userId
		end,
		description = function()
			local cur = req:get()
			return `{cur.userId} · {role_label(cur.role)}`
		end,
		control = ui.row {
			gap = "$space.1",
			ds.Button {
				ui.t("settings.members.approve"),
				tone = "secondary",
				size = "sm",
				on_click = function()
					store.resolve_join_request(id, true)
				end,
			},
			ds.Button {
				ui.t("settings.members.deny"),
				tone = "ghost",
				size = "sm",
				on_click = function()
					store.resolve_join_request(id, false)
				end,
			},
		},
	}
end

local function list_kind(): string
	local s = store.state("members")
	if s == "failed" then
		return "failed"
	elseif s ~= "ready" and #store.members:get() == 0 then
		return "loading"
	end
	return if #found:get() > 0 then "found" else "nobody"
end

local function list_body(key: string): Node
	if key == "loading" then
		return ds.Settings.Group {
			ds.SkeletonRow { trail = 108 },
			ds.SkeletonRow { title = 110, line = 200, trail = 108 },
			ds.SkeletonRow { title = 130, line = 220, trail = 108 },
		}
	elseif key == "failed" then
		return ds.Callout {
			tone = "danger",
			title = ui.t("settings.members.couldnt_load") :: any,
			body = ui.t("settings.members.couldnt_load_body") :: any,
			action = {
				label = ui.t("common.retry") :: any,
				on_click = function()
					visits.again("members", store.load_org)
				end,
			},
		}
	elseif key == "nobody" then
		return ds.EmptyState {
			icon = "search",
			title = ui.t("settings.members.nobody") :: any,
			body = (if store.admin:peek() then ui.t("settings.members.nobody_admin") else ui.t("settings.members.nobody_member")) :: any,
			size = "sm",
			action = if store.admin:peek()
				then {
					label = ui.t("settings.members.invite_someone") :: any,
					on_click = function()
						inviting:set(true)
					end,
				}
				else nil,
		}
	end
	return ds.Settings.Each(found, member_row, { key = by_id })
end

local function valid(s: string): boolean
	return string.match(s, "^[^@%s]+@[^@%s]+%.[^@%s]+$") ~= nil
end

local function send_invites()
	local list = invitees:peek()
	if #list == 0 or sending:peek() then
		return
	end
	for _, e in list do
		if not valid(e) then
			invite_error:set(ui.t("settings.members.bad_address"):get())
			return
		end
	end
	sending:set(true)
	invite_error:set(nil)
	store.invite(list, function(invited: api.Invited?, word: string?)
		sending:set(false)
		if not invited then
			invite_error:set(store.says(word))
			return
		end
		local left: { string } = {}
		for _, f in invited.failed do
			table.insert(left, f.email)
		end
		invitees:set(left)
		local n = #invited.sent
		if #left == 0 then
			inviting:set(false)
			require("@ds/toast").show {
				title = ui.t("settings.members.sent", { n = n }):get(),
				body = ui.t("settings.members.sent_body"):get(),
				tone = "success",
			}
		else
			local exists = 0
			for _, f in invited.failed do
				exists += if f.error == "exists" then 1 else 0
			end
			invite_error:set(
				if exists == #left
					then (if exists == 1 then ui.t("settings.members.exists_one"):get() else ui.t("settings.members.exists_many"):get())
					else ui.t("settings.members.some_failed"):get()
			)
		end
	end)
end

local function dialogs(): Node
	return ui.column {
		ds.Dialog {
			open = cap_open,
			title = function(): string
				return ui.t("settings.members.org_cloud.cap_dialog_title", { name = cap_user_name:get() }):get()
			end :: any,
			body = ui.t("settings.members.org_cloud.cap_dialog_body"),
			hold = function(): boolean
				return cap_busy:get()
			end,
			confirm = {
				label = ui.t("common.save"),
				keep_open = true,
				busy = function(): boolean
					return cap_busy:get()
				end,
				on_click = function()
					if cap_busy:peek() then
						return
					end
					local raw = string.match(cap_draft:peek(), "^%s*(.-)%s*$") or ""
					local parsed: number? = if raw == "" then nil else tonumber(raw)
					if raw ~= "" and (parsed == nil or parsed < 0) then
						return
					end
					cap_busy:set(true)
					org_cloud.set_member_cap(cap_user_id:peek(), if parsed then math.floor(parsed) else nil, function(ok: boolean)
						cap_busy:set(false)
						if ok then
							cap_open:set(false)
						end
					end)
				end,
			},
			ui.column {
				w_full = true,
				gap = "$space.2",
				ds.TextField {
					value = cap_draft,
					label = ui.t("settings.members.org_cloud.cap_field_label"),
					placeholder = ui.t("settings.members.org_cloud.cap_field_placeholder"),
					disabled = function(): boolean
						return cap_busy:get()
					end,
					w_full = true,
				},
			},
		},
		ds.Dialog {
			open = removing_open,
			title = (function(): string
				for _, m in store.members:get() do
					if m.id == removing:get() then
						return ui.t("settings.members.remove_name", { name = member_name(m) }):get()
					end
				end
				return ui.t("settings.members.remove_them"):get()
			end) :: any,
			body = ui.t("settings.members.remove_body"),
			tone = "danger",
			confirm = {
				label = ui.t("settings.members.remove") :: any,
				on_click = function()
					local id = removing:peek()
					if id ~= "" then
						store.remove(id)
					end
				end,
			},
		},
		ds.Dialog {
			open = inviting,
			title = (function(): string
				local o = store.org:get()
				return if o then ui.t("settings.members.invite_to", { org = o.name }):get() else ui.t("settings.members.invite_teammates"):get()
			end) :: any,
			body = ui.t("settings.members.invite_body"),
			size = "md",
			confirm = {
				label = ui.t("settings.members.send_invites") :: any,
				keep_open = true,
				on_click = send_invites,
			},
			ds.TokenField {
				value = invitees,
				name = ui.t("settings.members.addresses"),
				placeholder = "name@company.com",
				valid = valid,
				error = function()
					return invite_error:get()
				end,
				hint = ui.t("settings.members.addresses_hint"),
				w_full = true,
				autofocus = true,
			},
		},
		ds.Dialog {
			open = link_dialog_open,
			title = ui.t("settings.members.create_invite_link_title"),
			body = ui.t("settings.members.create_invite_link_body"),
			size = "md",
			confirm = {
				label = function(): string
					return if link_created:get()
						then ui.t("settings.members.copy_link"):get()
						else ui.t("settings.members.create_invite_link_confirm"):get()
				end :: any,
				keep_open = true,
				busy = function(): boolean
					return link_busy:get()
				end,
				on_click = function()
					local existing = link_created:peek()
					if existing then
						ui.clipboard.set(existing.inviteUrl)
						require("@ds/toast").show { title = ui.t("settings.members.link_copied"):get(), tone = "success" }
						link_dialog_open:set(false)
						return
					end
					if link_busy:peek() then
						return
					end
					local raw_max = string.match(link_max_uses:peek(), "^%s*(.-)%s*$") or ""
					local parsed_max = if raw_max ~= "" then tonumber(raw_max) else nil
					link_busy:set(true)
					link_error:set(nil)
					store.create_invite_link({
						role = link_role:peek(),
						max_uses = if parsed_max and parsed_max >= 1 then math.floor(parsed_max) else nil,
						require_approval = link_require_approval:peek(),
					}, function(created: api.CreatedInviteLink?, err_msg: string?)
						link_busy:set(false)
						if created then
							link_created:set(created)
						else
							link_error:set(err_msg or store.says("failed"))
						end
					end)
				end,
			},
			ui.column {
				w_full = true,
				gap = "$space.3",
				ui.show(function()
					return link_created:get() == nil
				end, ui.column {
					w_full = true,
					gap = "$space.2",
					ds.Select {
						value = link_role,
						name = ui.t("settings.members.role_label"),
						options = ROLES,
						w_full = true,
					},
					ds.TextField {
						value = link_max_uses,
						label = ui.t("settings.members.max_uses_label"),
						placeholder = ui.t("settings.members.max_uses_placeholder"),
						w_full = true,
					},
					ds.Settings.Row {
						label = ui.t("settings.members.require_approval_label") :: any,
						control = ds.Switch {
							value = link_require_approval,
							label = ui.t("settings.members.require_approval_label"),
						},
					},
					ui.show(function()
						return link_error:get() ~= nil
					end, ui.text {
						function()
							return link_error:get() or ""
						end,
						text_size = "$font.size.sm",
						color = "$zeron.tone.danger.ink",
					}),
				}),
				ui.show(function()
					return link_created:get() ~= nil
				end, ui.column {
					w_full = true,
					gap = "$space.2",
					ds.Callout {
						tone = "success",
						title = function()
							local c = link_created:get()
							return if c then c.code else ""
						end :: any,
						body = function()
							local c = link_created:get()
							return if c then c.inviteUrl else ""
						end :: any,
					},
					ui.row {
						gap = "$space.2",
						ds.Button {
							ui.t("settings.members.copy_code"),
							tone = "secondary",
							size = "sm",
							on_click = function()
								local c = link_created:peek()
								if c then
									ui.clipboard.set(c.code)
									require("@ds/toast").show { title = ui.t("settings.members.code_copied"):get(), tone = "success" }
								end
							end,
						},
					},
				}),
			},
		},
	}
end

ui.effect(function()
	local o = store.org:get()
	local n = if o then o.name else ""
	if not org_touched:peek() and org_name:peek() ~= n then
		org_name:set(n)
	end
end)
ui.effect(function()
	local typed = org_name:get()
	local o = store.org:peek()
	if o and typed ~= o.name and not org_touched:peek() then
		org_touched:set(true)
	end
end)

local function rename_org()
	local n = string.match(org_name:peek(), "^%s*(.-)%s*$") or ""
	if n == "" or #n > 80 then
		return
	end
	store.rename_org(n, function(ok: boolean)
		if ok then
			org_touched:set(false)
		end
	end)
end

local function page_kind(): string
	local s = store.state("org")
	if s == "failed" then
		return "failed"
	elseif store.org:get() == nil then
		return if s == "ready" then "none" else "loading"
	end
	return "org"
end

local function page_body(key: string): Node
	if key == "loading" then
		return ds.Settings.Group { ds.SkeletonRow { trail = 108 }, ds.SkeletonRow { title = 130, line = 220, trail = 108 } }
	elseif key == "failed" then
		return ds.Callout {
			tone = "danger",
			title = ui.t("settings.members.couldnt_load_org") :: any,
			body = ui.t("settings.members.couldnt_load_org_body") :: any,
			action = {
				label = ui.t("common.retry") :: any,
				on_click = function()
					visits.again("members", store.load_org)
				end,
			},
		}
	elseif key == "none" then
		local function open_create()
			local switcher: any = boundary.load("@app/screens/shell/org_switcher")
			if switcher and switcher.open_create then
				switcher.open_create()
			end
		end
		local function open_join()
			local switcher: any = boundary.load("@app/screens/shell/org_switcher")
			if switcher and switcher.open_join then
				switcher.open_join(nil)
			end
		end
		local create_action = {
			icon = "plus" :: any,
			label = ui.t("shell.org_switcher.create_org_button") :: any,
			on_click = open_create,
		}
		local join_action = {
			label = ui.t("shell.org_switcher.join_team_button") :: any,
			on_click = open_join,
		}
		return ui.show(
			auth.signed_in,
			ui.show(
				auth.is_native,
				ds.EmptyState {
					icon = "users-group-rounded",
					title = ui.t("settings.members.no_org") :: any,
					body = ui.t("settings.members.no_org_body") :: any,
					action = create_action,
					secondary = join_action,
					size = "sm",
				},
				ds.EmptyState {
					icon = "users-group-rounded",
					title = ui.t("settings.members.no_org") :: any,
					body = ui.t("settings.members.no_org_body") :: any,
					action = create_action,
					size = "sm",
				}
			),
			ds.EmptyState {
				icon = "users-group-rounded",
				title = ui.t("settings.members.no_org") :: any,
				body = ui.t("settings.members.no_org_body") :: any,
				size = "sm",
			}
		)
	end
	return ui.column {
		w_full = true,
		gap = "$space.6",
		search.anchor(
			"people",
			ds.Settings.Section {
				ui.presence(list_kind, list_body, { w_full = true, enter = { opacity = { 0, 1 }, duration = 120 }, exit = { opacity = 0, duration = 60 }, mode = "wait" }),
			}
		),
		ui.show(
			function()
				return store.admin:get() and #store.join_requests:get() > 0
			end,
			ds.Settings.Section {
				title = ui.t("settings.members.join_requests_title") :: any,
				description = ui.t("settings.members.join_requests_desc") :: any,
				ds.Settings.Each(store.join_requests, join_request_row, { key = by_id }),
			}
		),
		ui.show(
			function()
				return store.admin:get()
			end,
			ds.Settings.Section {
				title = ui.t("settings.members.invite_links_title") :: any,
				description = ui.t("settings.members.invite_links_desc") :: any,
				trail = ds.Button {
					ui.t("settings.members.create_invite_link"),
					tone = "secondary",
					size = "sm",
					on_click = function()
						link_created:set(nil)
						link_error:set(nil)
						link_max_uses:set("")
						link_require_approval:set(false)
						link_role:set("member")
						link_dialog_open:set(true)
					end,
				},
				ui.show(function()
					return #store.invite_links:get() > 0
				end, ds.Settings.Each(store.invite_links, invite_link_row, { key = by_id })),
			}
		),
		ui.show(
			function()
				return store.admin:get() and #store.invitations:get() > 0
			end,
			search.anchor(
				"invitations",
				ds.Settings.Section {
					title = ui.t("settings.members.invitations.label") :: any,
					description = ui.t("settings.members.invitations.description") :: any,
					ds.Settings.Each(store.invitations, invitation_row, { key = by_id }),
				}
			)
		),
		ui.show(function(): boolean
			return org_cloud.on()
		end, search.anchor(
			"org_cloud_usage",
			ui.column {
				id = "members-org-cloud-usage-section",
				w_full = true,
				ds.Settings.Section {
					title = ui.t("settings.members.org_cloud.title") :: any,
					description = ui.t("settings.members.org_cloud.description") :: any,
					trail = ds.IconButton {
						icon = "refresh",
						label = ui.t("settings.members.org_cloud.refresh"),
						size = "sm",
						on_click = function()
							org_cloud.load_member_usage()
						end,
					},
					ds.Settings.Group {
						ds.Settings.Row {
							label = function(): string
								local s = org_cloud.now:get().member_usage
								return if s
									then ui.t("settings.members.org_cloud.total_credits", { credits = tostring(math.floor(s.total_credits)) }):get()
									else ui.t("settings.members.org_cloud.loading"):get()
							end,
							description = function(): string
								local p = store.policies:get()
								local default_cap = if p then (p :: any).orgCloudMemberMonthlyCreditCap else nil
								if type(default_cap) == "number" then
									return ui.t("settings.members.org_cloud.default_cap", { cap = tostring(math.floor(default_cap)) }):get()
								end
								return ui.t("settings.members.org_cloud.no_default_cap"):get()
							end,
						},
						ds.Settings.Each(found, function(_m: store.Member, _i: number, row_m: State<store.Member>): Node
							return ds.Settings.Row {
								label = function(): string
									return member_name(row_m:get())
								end,
								description = function(): string
									local u = member_usage_for(member_user_id(row_m:get()))
									if not u then
										return ui.t("settings.members.org_cloud.member_zero"):get()
									end
									if u.cap ~= nil then
										return ui.t("settings.members.org_cloud.member_with_cap", {
											used = tostring(math.floor(u.credits)),
											cap = tostring(math.floor(u.cap)),
											sessions = tostring(math.floor(u.sessions)),
										}):get()
									end
									return ui.t("settings.members.org_cloud.member_no_cap", {
										used = tostring(math.floor(u.credits)),
										sessions = tostring(math.floor(u.sessions)),
									}):get()
								end,
								badge = ui.show(function(): boolean
									local u = member_usage_for(member_user_id(row_m:get()))
									return u ~= nil and u.cap_exceeded
								end, ds.Badge { ui.t("settings.members.org_cloud.cap_exceeded"), tone = "warning" }),
								control = ui.show(function(): boolean
									return store.admin:get()
								end, ds.Button {
									ui.t("settings.members.org_cloud.set_cap"),
									tone = "secondary",
									size = "sm",
									on_click = function()
										local cur = row_m:peek()
										local uid = member_user_id(cur)
										local u = member_usage_for(uid)
										cap_user_id:set(uid)
										cap_user_name:set(member_name(cur))
										cap_draft:set(if u and u.cap ~= nil then tostring(math.floor(u.cap)) else "")
										cap_open:set(true)
									end,
								}),
							}
						end, { key = by_id }),
					},
				},
			}
		)),
		search.anchor(
			"org_name",
			ds.Settings.Section {
				title = ui.t("settings.members.org_section") :: any,
				ds.Settings.Group {
					ds.Settings.Row {
						label = ui.t("settings.members.name") :: any,
						description = function()
							return if store.admin:get() then ui.t("settings.members.name_admin"):get() else ui.t("settings.members.name_member"):get()
						end,
						stacked = true,
						control = ui.row {
							w_full = true,
							gap = "$space.2",
							items = "center",
							ds.TextField {
								value = org_name,
								name = ui.t("settings.members.org_name.label"),
								grow = 1,
								disabled = function(): boolean
									return not store.admin:get()
								end,
								on_commit = function()
									rename_org()
								end,
							},
							ui.show(function()
								return store.admin:get()
							end, ds.Button {
								ui.t("common.save"),
								tone = "secondary",
								disabled = function()
									local o = store.org:get()
									local n = string.match(org_name:get(), "^%s*(.-)%s*$") or ""
									return o == nil or n == "" or n == o.name
								end,
								on_click = rename_org,
							}),
						},
					},
				},
			}
		),
	}
end

function M.view(): Node
	visits.once("members", function()
		store.load_org()
		store.load_policies()
		if org_cloud.active_org() then
			org_cloud.load_member_usage()
		end
	end)
	return ui.column {
		w_full = true,
		items = "center",
		ds.Settings.Page {
			title = ui.t("settings.members.title"),
			description = function()
				local o = store.org:get()
				return if o then ui.t("settings.members.everyone_in", { org = o.name }):get() else ui.t("settings.members.everyone"):get()
			end :: any,
			trail = ui.row {
				gap = "$space.2",
				items = "center",
				ds.SearchField { value = query, placeholder = ui.t("settings.members.find") :: any, size = "sm", w = 180, name = ui.t("settings.members.find") :: any },
				ui.show(function()
					return store.admin:get()
				end, ds.Button {
					ui.t("settings.members.invite.label"),
					size = "sm",
					on_click = function()
						invite_error:set(nil)
						inviting:set(true)
					end,
				}),
			},
			ui.presence(page_kind, page_body, { w_full = true, enter = { opacity = { 0, 1 }, duration = 120 }, exit = { opacity = 0, duration = 60 }, mode = "wait" }),
		},
		dialogs(),
	}
end

return M
