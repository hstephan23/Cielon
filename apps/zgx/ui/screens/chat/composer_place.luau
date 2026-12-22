-- Placement only: dimensions come from the composer's size contract.

local M = {}

function M.new_offset(page: number, rest: number, presented: number, foot: number, hero_offset: number): number
	-- Balance the whole stack, including the sky above it. Keep the same
	-- anchor across modes, drafting and the first frame of the dock slide.
	local sky = math.clamp((page - 420) * 0.24, 0, 76)
	local centered = hero_offset - rest / 2 + sky
	-- On short Home panes leave room for the mode switch, one heading and
	-- a 60pt Captain. Both modes use the same anchor, even while drafting.
	if page >= 380 then
		centered = math.max(centered, 170 - page / 2)
	end
	return if page > 0 then math.min(centered, page / 2 - foot - presented) else centered
end

function M.dock_offset(page: number, rest: number, presented: number, foot: number, hero_offset: number): number
	return page / 2 + M.new_offset(page, rest, presented, foot, hero_offset) + presented - (page - foot)
end

return M
