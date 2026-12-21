-- Visual 16-avatar picker grid for Cielon Navigator (Random default + 16 custom agent icons).

local ds = require("@ds")
local navigator = require("@account/navigator")

local M = {}

export type Props = {
	value: () -> string?,
	include_random: boolean?,
	compact: boolean?,
	on_select: (avatar_id: string?) -> (),
}

M.Picker = ui.component(function(props: Props): Node
	local include_random = props.include_random ~= false
	local thumb = if props.compact then 36 else 48

	local random_row: Node? = nil
	if include_random then
		local function is_rand(): boolean
			local v = props.value()
			return v == nil or v == "" or v == "random"
		end
		random_row = ui.row {
			w_full = true,
			items = "center",
			justify = "between",
			cursor = "pointer",
			px = "$space.2",
			py = "$space.1",
			rounded = "$radius.md",
			bg = function(): string
				return if is_rand() then "$surface.raised" else "$surface.base"
			end,
			border = 1,
			border_color = function(): string
				return if is_rand() then "$accent" else "$border.subtle"
			end,
			on_click = function()
				props.on_select(nil)
			end,
			ui.row {
				items = "center",
				gap = "$space.2",
				ds.Icon { name = "star", size = 14, color = "$accent" },
				ui.text {
					"Random (default)",
					literal = true,
					text_size = "$font.size.xs",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
			},
			ui.text {
				"Fresh icon per Navigator",
				literal = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		}
	end

	local cells: { Node } = {}
	for _, av in navigator.AVATARS do
		local function is_sel(): boolean
			return props.value() == av.id
		end
		table.insert(cells, ui.column {
			key = av.id,
			items = "center",
			gap = "$space.1",
			p = "$space.1",
			cursor = "pointer",
			rounded = "$radius.md",
			bg = function(): string
				return if is_sel() then "$surface.raised" else "$surface.base"
			end,
			border = 1,
			border_color = function(): string
				return if is_sel() then "$accent" else "$border.subtle"
			end,
			tooltip = av.label,
			on_click = function()
				props.on_select(av.id)
			end,
			ui.image {
				src = av.src,
				w = thumb,
				h = thumb,
				fit = "cover",
				rounded = "$radius.full",
			},
		})
	end

	return ui.column {
		w_full = true,
		gap = "$space.2",
		random_row,
		ui.row {
			w_full = true,
			flex_wrap = true,
			gap = "$space.2",
			table.unpack(cells),
		},
	}
end)

return M
