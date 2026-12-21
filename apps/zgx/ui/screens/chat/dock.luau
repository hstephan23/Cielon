--!strict

local prefs = require("@app/screens/settings/prefs")

local M = {}

M.GAP = 8
M.FOOTER = 32
M.REST = 81
M.TITLE_H = 38
M.LIFT = 48
function M.hero_offset(): number
	return M.TITLE_H / 2 - M.LIFT
end
M.SIDES = ui.raw(32, "the composer's room from the page's edges")
M.THREAD_SIDE = 20
local COMMENT_SIDES = ui.raw(M.THREAD_SIDE, "align the comment composer with the thread")

function M.sides(viewer: boolean, wide: boolean): any
	if not viewer then return M.SIDES end
	return if wide then COMMENT_SIDES else "$space.5"
end

function M.measure(wide: boolean): number
	return prefs.conversation_width:get() + (if wide then 24 else 0)
end

function M.head(): number
	return (ui.theme.get("zeron.files.head") :: number?) or 40
end

function M.page_pad(): any
	return ui.raw(M.FOOTER + M.GAP, "the docked composer's footer line and its gap to the foot")
end

function M.room(height: () -> number, target: (() -> number)?): { foot: () -> number, foot_target: (() -> number)? }
	return {
		foot = function(): number
			return height() - M.FOOTER
		end,
		foot_target = if target
			then function(): number
				return target() - M.FOOTER
			end
			else nil,
	}
end

export type DockProps = {
	height: State<number>,
	composer: Node,
	above: Node?,
	id: string?,
	viewer: (() -> boolean)?,
	split: boolean?,
}

function M.Dock(props: DockProps): Node
	local viewer = props.viewer
	local split = props.split == true
	return ui.overlay {
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		pointer_events = "none",
		ui.row {
			absolute = true,
			pointer_events = "none",
			left = 0,
			right = 0,
			bottom = M.GAP,
			px = function(): any
				return M.sides(viewer ~= nil and viewer(), split)
			end,
			justify = "center",
			ui.column {
				w_full = true,
				pointer_events = "none",
				max_w = function(): number
					return M.measure(split and viewer ~= nil and viewer())
				end,
				props.above,
				ui.div {
					id = props.id,
					w_full = true,
					pointer_events = "auto",
					on_resize = function(size: { w: number, h: number })
						if math.abs(props.height:peek() - size.h) >= 0.5 then
							props.height:set(size.h)
						end
					end,
					props.composer,
				},
			},
		},
	}
end

return M
