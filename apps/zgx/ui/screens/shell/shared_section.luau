--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local settings_store = require("@app/screens/settings/store")
local ds = require("@ds")
local badge = require("@ds/badge")
local locale = require("@ds/locale")

local M = {}

type FilterKind = "all" | "direct" | "org"

local function matches_filter(share: multiplayer.ShareSummary, filter: FilterKind, my_id: string?): boolean
	if filter == "all" then
		return true
	elseif filter == "org" then
		return share.org_role ~= "none"
	else
		if share.org_role == "none" then
			return true
		end
		if my_id and share.members then
			for _, member in share.members do
				if member.user_id == my_id then
					return true
				end
			end
		end
		return false
	end
end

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
	if role == "owner" then
		return "accent"
	elseif role == "driver" then
		return "success"
	end
	return "neutral"
end

function M.View(): Node
	local expanded = ui.use_state(true)
	local filter = ui.use_state("all" :: FilterKind)

	ui.effect(function()
		if auth.signed_in:get() and #settings_store.members:peek() == 0 then
			settings_store.load_members()
		end
	end)

	local visible = ui.computed(function(): { multiplayer.ShareSummary }
		local shares = multiplayer.shares:get()
		local f = filter:get()
		local user: any = auth.user:get()
		local my_id = if user and type(user.id) == "string" then user.id else nil
		local out: { multiplayer.ShareSummary } = {}
		for _, share in shares do
			if matches_filter(share, f, my_id) then
				table.insert(out, share)
			end
		end
		return out
	end)

	local function filter_pill(id: string, kind: FilterKind, label_msg: any): Node
		local active = function(): boolean
			return filter:get() == kind
		end
		return ui.button {
			id = id,
			px = "$space.2",
			py = "$space.1",
			rounded = "$radius.full",
			cursor = "pointer",
			label = label_msg,
			bg = function()
				return if active() then "$surface.raised" else "#00000000"
			end,
			border = 0,
			hover = { bg = "$hover" },
			active = { bg = "$pressed" },
			focus = { outline = 0, border = 0 },
			on_click = function()
				filter:set(kind)
			end,
			ui.text {
				label_msg,
				text_size = "$font.size.xs",
				weight = "$font.weight.medium",
				color = function()
					return if active() then "$text.primary" else "$text.secondary"
				end,
			},
		}
	end

	local function share_row(share: multiplayer.ShareSummary): Node
		local hovered = ui.use_state(false)
		local owner = multiplayer.resolve_member(share.owner_user_id, settings_store.members:get())
		local active_session = function(): boolean
			local s = route.session:get()
			return s ~= nil and s.id == share.chat_id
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
			ui.column {
				w_full = true,
				gap = "$space.1",
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					min_w = 0,
					ds.Avatar {
						seed = share.owner_user_id,
						size = 18,
						src = owner.avatar,
						label = owner.name,
					},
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
					end, ui.row {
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
					}),
				},
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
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
							grow = 1,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						},
					},
					ds.Badge {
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
		}
	end

	return ui.show(function(): boolean
		local st = multiplayer.state:get()
		return #multiplayer.shares:get() > 0 or st == "loading" or st == "disconnected" or st == "failed"
	end, ui.column {
		id = "shared-section",
		w_full = true,
		gap = "$space.1",
		ui.button {
			id = "shared-section-toggle",
			w_full = true,
			px = "$space.2",
			py = "$space.1",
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
				ds.Icon {
					name = function()
						return if expanded:get() then "alt-arrow-down" else "alt-arrow-right"
					end,
					size = 12,
					color = "$text.tertiary",
				},
				ui.text {
					locale.t("multiplayer.shared.title"),
					text_size = "$font.size.xs",
					weight = "$font.weight.semibold",
					color = "$text.tertiary",
				},
				ui.div { grow = 1 },
				ds.Count {
					n = function(): number
						return #multiplayer.shares:get()
					end,
					tone = "neutral",
				},
			},
		},
		ui.show(expanded, ui.column {
			w_full = true,
			gap = "$space.1",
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
			end, ui.row {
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
			}),
			ui.show(function(): boolean
				return #multiplayer.shares:get() > 0
			end, ui.row {
				id = "shared-filter-pills",
				w_full = true,
				gap = "$space.1",
				wrap = true,
				filter_pill("shared-filter-all", "all", locale.t("multiplayer.filter.all")),
				filter_pill("shared-filter-direct", "direct", locale.t("multiplayer.filter.direct")),
				filter_pill("shared-filter-org", "org", locale.t("multiplayer.filter.org")),
			}),
			ui.each(visible, share_row, {
				key = function(share: multiplayer.ShareSummary): string
					return `{share.chat_id}:{share.acl_version}:{tostring(share.frozen)}:{share.role}:{share.org_role}:{share.title or ""}`
				end,
			}),
			ui.show(function(): boolean
				return #multiplayer.shares:get() > 0 and #visible:get() == 0
			end, ui.div {
				id = "shared-empty-filter",
				px = "$space.2",
				py = "$space.1",
				ui.text {
					locale.t("multiplayer.shared.empty_filter"),
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			}),
		}),
	})
end

return M
