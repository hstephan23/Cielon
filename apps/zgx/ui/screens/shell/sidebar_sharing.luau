--!strict
-- Sharing changes the view, never the engine's pin/section assignments.
local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local sessions = require("@account/sessions")

local M = {}

M.filter = ui.state("sidebar_sharing_filter", "all")

M.by_id = ui.computed(function(): { [string]: multiplayer.ShareSummary }
	local indexed: { [string]: multiplayer.ShareSummary } = {}
	if auth.signed_in:get() then
		for _, share in multiplayer.sidebar_shares:get() do
			if share.chat_id ~= "" and not (share.archived == true and share.role ~= "owner") then
				indexed[share.chat_id] = share
			end
		end
	end
	return indexed
end)

-- The filter is local to this window and organization. Always leave a way
-- back to private work when the last share disappears or the account changes.
local previous_org: string? = nil
ui.effect(function()
	local org = multiplayer.org_id:get()
	if (next(M.by_id:get()) == nil or org ~= previous_org) and M.filter:peek() ~= "all" then
		M.filter:set("all")
	end
	previous_org = org
end)

local function matches(share: multiplayer.ShareSummary?): boolean
	local mode = M.filter:get()
	if mode == "all" then return true end
	if not share then return false end
	if mode == "mine" then return share.role == "owner" end
	if mode == "org" then return share.org_role == "viewer" or share.org_role == "driver" end
	return share.role ~= "owner"
end

function M.in_projects(id: string): boolean
	local raw = multiplayer.share_for(id)
	if raw and raw.role ~= "owner" then
		return false
	end
	local share = M.by_id:get()[id]
	return (not share or share.role == "owner") and matches(share)
end

-- Guests keep their read-only sidebar actions even if a host session is
-- cached. An owned thread can also arrive before its project session.
M.separate = ui.computed(function(): { multiplayer.ShareSummary }
	local out: { multiplayer.ShareSummary } = {}
	if next(M.by_id:get()) == nil then return out end
	local now = sessions.now:get()
	local local_ids: { [string]: boolean } = {}
	for _, chat in now.chats do local_ids[chat.id] = true end
	for _, chat in now.archived or {} do local_ids[chat.id] = true end
	for _, share in multiplayer.sidebar_shares:get() do
		if share.archived ~= true and (share.role ~= "owner" or not local_ids[share.chat_id]) and matches(share) then
			table.insert(out, share)
		end
	end
	return out
end)

return M
