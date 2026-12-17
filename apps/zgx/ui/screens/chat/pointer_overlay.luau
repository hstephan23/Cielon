--!strict

local Follow = require("@app/screens/chat/follow")
local ds = require("@ds")

local M = {}

export type Props = {
	chat_id: () -> string?,
	kind: "preview" | "diff",
	target_id: () -> string?,
	revision: (() -> string?)?,
	subtarget: (() -> string?)?,
	overlay_id: string?,
}

-- Renders ephemeral, artifact-normalized [0..1] teammate live pointers and highlight boxes.
-- Coordinates scale reactively to this viewer's measured artifact bounds, never fixed screen pixels.
function M.View(props: Props): Node
	local bounds = ui.use_state({ w = 0, h = 0 })

	local pointers = ui.computed(function(): { Follow.ResolvedPointer }
		local cid = props.chat_id()
		local tid = props.target_id()
		if not cid or cid == "" or not tid or tid == "" then
			return {}
		end
		local rev = if props.revision then props.revision() else nil
		local sub = if props.subtarget then props.subtarget() else nil
		return Follow.active_pointers(cid, props.kind, tid, rev, sub)
	end)

	local function dims(): (number, number)
		local b = bounds:get()
		local w = if b.w > 0 then b.w else 400
		local h = if b.h > 0 then b.h else 240
		return w, h
	end

	return ui.div {
		id = props.overlay_id or `live-pointer-overlay-{props.kind}`,
		absolute = true,
		left = 0,
		right = 0,
		top = 0,
		bottom = 0,
		pointer_events = "none",
		selectable = false,
		on_resize = function(size: { w: number, h: number })
			local cur = bounds:peek()
			if math.abs(cur.w - size.w) >= 1 or math.abs(cur.h - size.h) >= 1 then
				bounds:set({ w = size.w, h = size.h })
			end
		end,
		ui.each(pointers, function(p: Follow.ResolvedPointer, _idx: number, p_state: State<Follow.ResolvedPointer>): Node
			local safe_key = string.gsub(p.key, "[^A-Za-z0-9_%-]", "_")
			return ui.div {
				absolute = true,
				left = 0,
				right = 0,
				top = 0,
				bottom = 0,
				pointer_events = "none",
				selectable = false,
				ui.show(function(): boolean
					return p_state:get().rect ~= nil
				end, function(): Node
					return ui.div {
						id = `live-pointer-rect-{props.kind}-{safe_key}`,
						absolute = true,
						left = function(): number
							local r = p_state:get().rect
							if not r then
								return 0
							end
							local w, _ = dims()
							return math.floor(r.x * w + 0.5)
						end,
						top = function(): number
							local r = p_state:get().rect
							if not r then
								return 0
							end
							local _, h = dims()
							return math.floor(r.y * h + 0.5)
						end,
						w = function(): number
							local r = p_state:get().rect
							if not r then
								return 8
							end
							local w, _ = dims()
							return math.max(8, math.floor(r.w * w + 0.5))
						end,
						h = function(): number
							local r = p_state:get().rect
							if not r then
								return 8
							end
							local _, h = dims()
							return math.max(8, math.floor(r.h * h + 0.5))
						end,
						rounded = "$radius.sm",
						bg = "$zeron.tone.accent.wash",
						border = 2,
						border_color = "$accent",
						selectable = false,
					}
				end),
				ui.row {
					id = `live-pointer-{props.kind}-{safe_key}`,
					absolute = true,
					left = function(): number
						local cur = p_state:get()
						local w, _ = dims()
						return math.clamp(math.floor(cur.x * w + 0.5), 4, math.max(4, w - 110))
					end,
					top = function(): number
						local cur = p_state:get()
						local _, h = dims()
						return math.clamp(math.floor(cur.y * h + 0.5), 4, math.max(4, h - 24))
					end,
					px = "$space.2",
					py = "$zeron.space.hair",
					gap = "$space.1",
					items = "center",
					rounded = "$radius.full",
					bg = "$accent",
					shadow = "$shadow.sm",
					selectable = false,
					ds.Dot { tone = "neutral", size = 5 },
					ui.text {
						function(): string
							local cur = p_state:get()
							return if cur.label and cur.label ~= "" then `{cur.name} · {cur.label}` else cur.name
						end,
						literal = true,
						text_size = "$font.size.xs",
						weight = "$font.weight.semibold",
						color = "$accent.text",
					},
				},
			}
		end, {
			key = function(p: Follow.ResolvedPointer): string
				return p.key
			end,
			w_full = true,
			h_full = true,
			relative = true,
			pointer_events = "none",
		}),
	}
end

return M
