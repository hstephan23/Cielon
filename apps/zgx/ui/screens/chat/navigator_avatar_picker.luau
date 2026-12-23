-- Shared by Home, Settings and the Mission Board.
local ds = require("@ds")
local navigator = require("@account/navigator")

local M = {}

export type Props = {
	value: () -> string?,
	include_random: boolean?,
	compact: boolean?,
	columns: number?,
	on_select: (avatar_id: string?) -> (),
}

M.Picker = ui.component(function(props: Props): Node
	local columns = props.columns or (if props.compact then 8 else 4)
	local thumb = if props.compact then 30 else 48
	local first = if props.include_random == false then 1 else 0
	local refs: { [number]: Ref } = {}
	local rows: { Node } = {}

	local function choice(index: number, avatar: navigator.AvatarSpec?): Node
		local id = if avatar then avatar.id else nil
		local label = if avatar then avatar.label else "Random (default)"
		local function checked(): boolean
			local current = props.value()
			return if id then current == id else not current or current == "" or current == "random"
		end
		local function select()
			props.on_select(id)
		end
		refs[index] = ui.ref()
		return ui.button {
			ref = refs[index],
			role = "radio",
			label = label,
			checked = checked,
			tooltip = if avatar then label else "Pick a fresh icon for each new Navigator",
			relative = true,
			shrink = 0,
			w_full = not avatar,
			items = "center",
			justify = "center",
			gap = "$space.2",
			p = if avatar and props.compact then "$zeron.space.hair" else "$space.1",
			rounded = if avatar then "$radius.full" else "$radius.md",
			bg = function(): string
				return if checked() then "$zeron.selected.flat.bg" else "$surface.base"
			end,
			border = 1,
			border_color = function(): string
				return if checked() then "$accent" else "$border.subtle"
			end,
			hover = { bg = "$hover", border_color = "$accent" },
			focus = {
				outline = "$zeron.focus.width",
				outline_offset = "$zeron.focus.offset",
				outline_color = "$zeron.focus.ring",
			},
			cursor = "pointer",
			on_click = select,
			on_key = function(e): boolean
				local to = index
				if e.key == "ArrowRight" then
					to += 1
				elseif e.key == "ArrowLeft" then
					to -= 1
				elseif e.key == "ArrowDown" then
					to = if index == 0 then 1 else index + columns
				elseif e.key == "ArrowUp" then
					to -= columns
				elseif e.key == " " or e.key == "Enter" then
					select()
					return true
				else
					return false
				end
				local el = refs[math.clamp(to, first, #navigator.AVATARS)]:peek()
				if el then
					el:focus()
				end
				return true
			end,
			if avatar then ui.image {
				src = avatar.src,
				w = thumb,
				h = thumb,
				fit = "cover",
				rounded = "$radius.full",
			} else ui.row {
				gap = "$space.2",
				items = "center",
				ds.Icon { name = "star", size = 14, color = "$accent" },
				ui.text { label, text_size = "$font.size.sm", color = "$text.primary", literal = true },
			},
			ui.show(checked, ui.row {
				absolute = true,
				right = if avatar then 0 else ui.raw(8, "inset check badge inside random choice"),
				bottom = if avatar then 0 else ui.raw(4, "inset check badge inside random choice"),
				w = 14,
				h = 14,
				items = "center",
				justify = "center",
				rounded = "$radius.full",
				bg = "$accent",
				ds.Icon { name = "check", size = 10, color = "$accent.text" },
			}),
		}
	end

	if first == 0 then
		table.insert(rows, choice(0, nil))
	end
	for start = 1, #navigator.AVATARS, columns do
		local cells: { Node } = {}
		for i = start, math.min(start + columns - 1, #navigator.AVATARS) do
			table.insert(cells, choice(i, navigator.AVATARS[i]))
		end
		table.insert(rows, ui.row {
			w_full = true,
			justify = "between",
			items = "center",
			table.unpack(cells),
		})
	end
	return ui.column {
		role = "radiogroup",
		label = "Navigator icon",
		w_full = true,
		gap = "$space.2",
		table.unpack(rows),
	}
end)

return M
