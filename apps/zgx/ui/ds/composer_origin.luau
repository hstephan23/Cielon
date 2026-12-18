--!strict

local Avatar = require("@self/avatar")
local FadeText = require("@self/fade_text")
local Icon = require("@self/icon")
local context_usage = require("@self/context_usage")
local locale = require("@self/locale")

export type Origin = {
	owner: string?,
	owner_id: string?,
	avatar: string?,
	host: string,
	host_icon: Icon.Name?,
}

export type BarProps = {
	origin: () -> Origin?,
	usage: (() -> context_usage.Usage?)?,
	toolbar_id: string?,
	origin_id: string?,
	context_id: string?,
	side: (() -> string)?,
}

local CHIP_H, CHIP_RADIUS = 24, "$radius.lg"
local LIFT = "$zeron.space.hair"
local OWNER_MAX = 180
local HOST_MAX = 140

local M = {}

local function host_icon_of(origin: () -> Origin?): string
	local o = origin()
	return if o and o.host_icon then o.host_icon else "laptop"
end

function M.Inline(origin: () -> Origin?, id: string?): Node
	local root_id = id or "composer-origin"
	local function owner_name(): string
		local o = origin()
		return if o and o.owner then o.owner else ""
	end
	local function has_owner(): boolean
		return owner_name() ~= ""
	end
	local function host_label(): string
		local o = origin()
		return if o then o.host else ""
	end
	local function aria_label(): string
		local owner = owner_name()
		local host = host_label()
		if owner ~= "" and host ~= "" then
			return locale.s("multiplayer.origin.aria", { owner = owner, host = host })
		elseif host ~= "" then
			return locale.s("multiplayer.origin.aria_host", { host = host })
		end
		return owner
	end
	return ui.row {
		id = root_id,
		pointer_events = "none",
		h = CHIP_H,
		px = "$zeron.space.tight",
		gap = "$zeron.space.tight",
		items = "center",
		min_w = 0,
		shrink = 1,
		label = aria_label,
		ui.text {
			locale.t("multiplayer.origin.from"),
			shrink = 0,
			mb = LIFT,
			text_size = "$font.size.sm",
			color = "$text.tertiary",
		},
		ui.show(has_owner, ui.row {
			items = "center",
			gap = "$space.1",
			min_w = 0,
			shrink = 1,
			ui.presence(function(): string?
				local o = origin()
				if not o or not o.owner_id or o.owner_id == "" then
					return nil
				end
				return o.owner_id
			end, function(seed: string): Node
				return ui.div {
					shrink = 0,
					Avatar {
						seed = seed,
						size = 14,
						src = function(): string?
							local o = origin()
							return if o then o.avatar else nil
						end,
						label = owner_name,
					},
				}
			end),
			FadeText {
				owner_name,
				id = `{root_id}-owner`,
				mb = LIFT,
				max_w = OWNER_MAX,
				shrink = 1,
				fade = 16,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.secondary",
			},
			ui.text {
				"·",
				literal = true,
				shrink = 0,
				mb = LIFT,
				text_size = "$font.size.sm",
				color = "$text.disabled",
				aria_hidden = true,
			},
		}),
		ui.row {
			items = "center",
			gap = "$space.1",
			min_w = 0,
			shrink = 1,
			ui.presence(function(): string
				return host_icon_of(origin)
			end, function(kind: string): Node
				return ui.div {
					class = `origin-host-{kind}`,
					color = "$text.tertiary",
					Icon { name = kind :: Icon.Name, size = 12 },
				}
			end, { shrink = 0, w = 12, h = 12, items = "center", justify = "center", id = `{root_id}-host-icon` }),
			FadeText {
				host_label,
				id = `{root_id}-host`,
				mb = LIFT,
				max_w = HOST_MAX,
				shrink = 1,
				fade = 16,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.tertiary",
			},
		},
	}
end

function M.ContextRing(usage: () -> context_usage.Usage?, side: (() -> string)?, id: string?): Node
	local ring_id = id or "composer-context"
	local get_side = side or function(): string
		return "top"
	end
	local function fraction(): number
		return context_usage.fraction(usage()) or 0
	end
	return ui.show(function(): boolean
		local u = usage()
		return u ~= nil and u.window ~= nil and u.window > 0
	end, ui.presence(get_side, function(at: string): Node
		return ui.row {
			id = ring_id,
			h = CHIP_H,
			px = "$zeron.space.tight",
			items = "center",
			rounded = CHIP_RADIUS,
			hover = { bg = "$hover" },
			focusable = true,
			label = locale.t("ds.composer.context_used"),
			tooltip = context_usage.Card { usage = usage },
			tooltip_placement = { side = at, align = "end", offset = 8 },
			tooltip_delay = 150,
			context_usage.Ring { fraction = fraction },
		}
	end))
end

function M.Bar(props: BarProps): Node
	local origin = props.origin
	return ui.show(function(): boolean
		return origin() ~= nil
	end, ui.row {
		id = props.toolbar_id,
		w_full = true,
		h = CHIP_H,
		mt = "$space.2",
		px = "$zeron.space.snug",
		items = "center",
		gap = "$space.1",
		ui.row {
			gap = "$space.1",
			items = "center",
			min_w = 0,
			grow = 1,
			overflow = "hidden",
			M.Inline(origin, props.origin_id),
		},
		if props.usage
			then ui.row {
				items = "center",
				shrink = 0,
				M.ContextRing(props.usage, props.side, props.context_id),
			}
			else nil,
	})
end

return M
