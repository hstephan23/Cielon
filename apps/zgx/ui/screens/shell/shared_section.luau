--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local sidebar_status = require("@app/screens/shell/sidebar_status")
local chat_store = require("@app/screens/chat/store")
local settings_store = require("@app/screens/settings/store")
local boundary = require("@app/screens/shell/boundary")
local ds = require("@ds")
local badge = require("@ds/badge")
local SessionRow = require("@ds/session_row")
local locale = require("@ds/locale")

local M = {}

local function device_name(device_id: string): string?
	for _, device in sessions.devices:get() or {} do
		if device.id == device_id and device.name and device.name ~= "" then
			return device.name
		end
	end
	return nil
end

local function looks_like_device_uuid(id: string): boolean
	local lower = string.lower(id)
	if string.match(lower, "^%x%x%x%x%x%x%x%x%-%x%x%x%x%-%x%x%x%x%-%x%x%x%x%-%x%x%x%x%x%x%x%x%x%x%x%x$") then
		return true
	end
	return string.sub(lower, 1, 4) == "dev_" and #lower > 12
end

local function host_label(share: multiplayer.ShareSummary): any
	if share.host_kind == "org_cloud" then
		return locale.t("multiplayer.host.org_cloud")
	elseif share.host_kind == "personal_cloud" then
		return locale.t("multiplayer.host.personal_cloud")
	elseif share.host_device_id and share.host_device_id ~= "" then
		local known = device_name(share.host_device_id)
		if known then
			return known
		end
		if looks_like_device_uuid(share.host_device_id) then
			return locale.t("multiplayer.host.local")
		end
		return share.host_device_id
	else
		return locale.t("multiplayer.host.local")
	end
end

local function host_icon(kind: string): any
	if kind == "local" then
		return "laptop"
	end
	return "cloud"
end

local function role_label(role: string): any
	if role == "owner" then
		return locale.t("multiplayer.role.owner")
	elseif role == "driver" then
		return locale.t("multiplayer.role.driver")
	end
	return locale.t("multiplayer.role.viewer")
end

local function role_tone(role: string): badge.Tone
	if role == "driver" then
		return "success"
	end
	return "neutral"
end

local chats_by_id = ui.computed(function(): { [string]: sessions.Chat }
	local by_id: { [string]: sessions.Chat } = {}
	for _, chat in sessions.now:get().chats or {} do
		by_id[chat.id] = chat
	end
	return by_id
end)

-- A guest may have an open transcript without a local project session.
-- Reading the visible reply avoids opening or subscribing to other threads.
local function open_status(id: string): ds.StatusKind?
	local current = chat_store.session:get()
	if not current or current.id ~= id then return nil end
	if current.ask then
		return if current.ask.kind == "approval" then "approval" else "input"
	end
	if current.running then return "working" end
	for i = chat_store.messages:len(), 1, -1 do
		local message = chat_store.messages:at(i)
		if message and not message.human_only then
			return if message.streaming then "working" else nil
		end
	end
	return nil
end

local function share_standing(share: multiplayer.ShareSummary): Node
	local current = ui.computed(function(): SessionRow.Session
		local chat = chats_by_id:get()[share.chat_id]
		local updated = if chat and type(chat.updated) == "number" and chat.updated > 0 then chat.updated else multiplayer.parse_timestamp(share.updated_at)
		return {
			id = share.chat_id,
			title = share.title or "",
			status = if chat then sidebar_status(chat) else open_status(share.chat_id),
			time = updated,
		}
	end)
	return ui.show(function(): boolean
		local row = current:get()
		return row.status ~= nil or (row.time ~= nil and #multiplayer.presence_for(share.chat_id) == 0)
	end, function(): Node
		return SessionRow.standing(function(): SessionRow.Session
			return current:get()
		end)
	end)
end

function M.View(): Node
	local expanded = ui.use_state(true)

	ui.effect(function()
		if auth.signed_in:get() and #settings_store.members:peek() == 0 then
			settings_store.load_members()
		end
	end)

	local function share_row(share: multiplayer.ShareSummary): Node
		local hovered = ui.use_state(false)
		local owner = multiplayer.resolve_member(share.owner_user_id, settings_store.members:get())
		local active_session = function(): boolean
			local s = route.session:get()
			return s ~= nil and s.id == share.chat_id
		end
		local function owner_avatar_src(): string
			local current = multiplayer.resolve_member(share.owner_user_id, settings_store.members:get())
			local raw = current.avatar or (if current.you then settings_store.photo() else nil)
			return settings_store.photo_file(raw)
		end

		return ui.button {
			id = `shared-row-{share.chat_id}`,
			w_full = true,
			px = "$space.2",
			py = "$space.2",
			rounded = "$radius.md",
			cursor = "pointer",
			label = share.title or locale.t("multiplayer.shared.untitled"),
			bg = function()
				if active_session() then
					return "$zeron.menu.selected"
				end
				return if hovered:get() then "$hover" else "#00000000"
			end,
			border = 0,
			hover = {},
			active = { bg = "$pressed" },
			focus = { outline = 0, border = 0 },
			on_hover = function(over: boolean)
				hovered:set(over)
			end,
			on_click = function()
				route.open_session(share.chat_id)
			end,
			ui.row {
				w_full = true,
				items = "start",
				gap = "$space.2",
				min_w = 0,
				ui.div {
					pt = "$zeron.space.hair",
					shrink = 0,
					ds.Avatar {
						seed = share.owner_user_id,
						size = 18,
						src = owner_avatar_src,
						label = owner.name,
					},
				},
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.2",
						min_w = 0,
						ds.FadeText {
							if share.title and share.title ~= "" then share.title else locale.t("multiplayer.shared.untitled"),
							grow = 1,
							min_w = 0,
							text_size = "$font.size.sm",
							weight = "$font.weight.medium",
							color = "$text.primary",
						},
						ui.show(function(): boolean
							return #multiplayer.presence_for(share.chat_id) > 0
						end, function(): Node
							return ui.row {
								items = "center",
								gap = "$space.1",
								shrink = 0,
								ds.Dot {
									tone = "success",
									pulse = true,
									size = 6,
									label = locale.t("multiplayer.presence.active_label"),
								},
								ui.text {
									function(): string
										return tostring(#multiplayer.presence_for(share.chat_id))
									end,
									literal = true,
									text_size = "$font.size.xs",
									color = "$text.tertiary",
								},
							}
						end),
						share_standing(share),
					},
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.2",
						min_w = 0,
						ui.row {
							grow = 1,
							min_w = 0,
							items = "center",
							gap = "$space.1",
							color = "$text.tertiary",
							ds.Icon { name = host_icon(share.host_kind), size = 11 },
							ds.FadeText {
								function(): string
									local resolved = host_label(share)
									if type(resolved) == "table" and resolved.get then
										return resolved:get()
									end
									return tostring(resolved)
								end,
								literal = true,
								min_w = 0,
								shrink = 1,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							},
							if share.org_role ~= "none" and share.host_kind ~= "org_cloud"
								then ui.text {
									function(): string
										return `· {locale.s("multiplayer.shared.org_tag")}`
									end,
									literal = true,
									shrink = 0,
									text_size = "$font.size.xs",
									color = "$text.tertiary",
								}
								else nil,
						},
						if share.role == "owner"
							then ui.text {
								role_label(share.role),
								shrink = 0,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							}
							else ds.Badge {
								role_label(share.role),
								tone = role_tone(share.role),
								look = "soft",
								size = "sm",
							},
						if share.frozen
							then ds.Badge {
								locale.t("multiplayer.shared.frozen_pill"),
								tone = "warning",
								look = "soft",
								size = "sm",
							}
							else nil,
					},
				},
			},
		}
	end

	local function has_org(): boolean
		if not auth.signed_in:get() then
			return false
		end
		local acc: any = auth.account:get()
		return type(acc) == "table" and type(acc.organization_id) == "string" and acc.organization_id ~= ""
	end

	local function has_shared_section(): boolean
		local st = multiplayer.state:get()
		return #multiplayer.sidebar_shares:get() > 0 or st == "loading" or st == "disconnected" or st == "failed"
	end

	return ui.show(function(): boolean
		return has_org() or has_shared_section()
	end, ui.column {
		w_full = true,
		gap = "$zeron.space.hair",
		ui.show(has_org, function(): Node
			return ui.button {
				id = "shared-inbox-btn",
				w_full = true,
				h = ui.raw(SessionRow.TITLE, "matches sidebar row height"),
				px = "$space.2",
				rounded = "$radius.md",
				cursor = "pointer",
				bg = "#00000000",
				border = 0,
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				focus = { outline = 0, border = 0 },
				label = locale.t("multiplayer.inbox.button"),
				on_click = function()
					local inbox: any = boundary.load("@app/screens/shell/inbox")
					if inbox and inbox.open then
						inbox.open()
					end
				end,
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ds.Icon { name = "inbox", size = 13, color = "$text.secondary" },
					ui.text {
						locale.t("multiplayer.inbox.button"),
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
						color = "$text.secondary",
					},
					ui.div { grow = 1 },
					ui.show(function(): boolean
						return multiplayer.unread_count:get() > 0
					end, ui.div {
						id = "shared-inbox-badge",
						ds.Badge {
							function(): string
								local n = multiplayer.unread_count:get()
								return if n > 999 then "999+" else tostring(n)
							end,
							tone = "accent",
							look = "soft",
							size = "sm",
						},
					}),
				},
			}
		end),
		ui.show(has_shared_section, ui.column {
			id = "shared-section",
			w_full = true,
			gap = "$zeron.space.hair",
		ui.button {
			id = "shared-section-toggle",
			w_full = true,
			h = ui.raw(SessionRow.TITLE, "matches Activity section header"),
			px = "$space.2",
			rounded = "$radius.md",
			cursor = "pointer",
			bg = "#00000000",
			border = 0,
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			focus = { outline = 0, border = 0 },
			label = locale.t("multiplayer.shared.title"),
			on_click = function()
				expanded:toggle()
			end,
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.1",
				ui.text {
					locale.t("multiplayer.shared.title"),
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.tertiary",
				},
				ui.div { grow = 1 },
				ui.show(function(): boolean
					return #multiplayer.sidebar_shares:get() > 0
				end, function(): Node
					return ui.text {
						function(): string
							return tostring(#multiplayer.sidebar_shares:get())
						end,
						literal = true,
						tabular = true,
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					}
				end),
				ds.Icon {
					name = function()
						return if expanded:get() then "alt-arrow-down" else "alt-arrow-right"
					end,
					size = 12,
					color = "$text.tertiary",
				},
			},
		},
		ui.show(expanded, ui.column {
			w_full = true,
			gap = "$zeron.space.hair",
			ui.presence(function(): string?
				local st = multiplayer.state:get()
				return if st == "disconnected" or st == "failed" then st else nil
			end, function(st: string): Node
				local is_failed = st == "failed"
				return ui.row {
					id = "shared-state-notice",
					w_full = true,
					items = "center",
					gap = "$space.2",
					px = "$space.2",
					py = "$space.1",
					rounded = "$radius.md",
					bg = if is_failed then "$zeron.tone.danger.wash" else "$zeron.tone.warning.wash",
					border = 1,
					border_color = if is_failed then "$zeron.tone.danger.edge" else "$zeron.tone.warning.edge",
					ui.div {
						shrink = 0,
						color = if is_failed then "$zeron.tone.danger.ink" else "$zeron.tone.warning.ink",
						ds.Icon { name = if is_failed then "danger-triangle" else "wifi-off", size = 14 },
					},
					ds.FadeText {
						if is_failed
							then locale.t("multiplayer.shared.failed_notice")
							else locale.t("multiplayer.shared.disconnected_notice"),
						grow = 1,
						min_w = 0,
						text_size = "$font.size.xs",
						color = "$text.secondary",
					},
					ds.Button {
						id = "shared-retry-btn",
						size = "xs",
						tone = "secondary",
						on_click = function()
							multiplayer.retry_shares()
						end,
						locale.t("common.retry"),
					},
				}
			end),
			ui.show(function(): boolean
				return multiplayer.state:get() == "loading"
			end, function(): Node
				return ui.row {
					id = "shared-state-loading",
					w_full = true,
					items = "center",
					gap = "$space.2",
					px = "$space.2",
					py = "$space.1",
					ds.ProgressRing { size = 12, tone = "neutral", label = locale.t("multiplayer.shared.loading") },
					ui.text {
						locale.t("multiplayer.shared.loading"),
						text_size = "$font.size.xs",
						color = "$text.tertiary",
					},
				}
			end),
			ui.each(multiplayer.sidebar_shares, share_row, {
				gap = "$zeron.space.hair",
				key = function(share: multiplayer.ShareSummary): string
					return `{share.chat_id}:{share.acl_version}:{tostring(share.frozen)}:{share.role}:{share.org_role}:{share.title or ""}`
				end,
			}),
		}),
		ui.div {
			w_full = true,
			h = 1,
			shrink = 0,
			bg = "$border.subtle",
			mt = "$space.2",
			mb = "$space.1",
			aria_hidden = true,
		},
	}),
	})
end

return M
