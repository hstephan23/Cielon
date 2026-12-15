--!strict

local sessions = require("@account/sessions")
local status = require("@ds/status")

local asks = ui.shared("chat.asks", {} :: { [string]: string })
local ASKED: { [string]: string } = { approval = "approval", question = "input" }
local function asked_under(c: sessions.Chat, asked: { [string]: string }): string?
	if next(asked) == nil then
		return nil
	end
	local found: string? = nil
	for _, child in sessions.children(c.id) do
		local ask = asked[child.id]
		if child.child_kind == "subagent" and ask then
			if ask == "approval" then
				return "approval"
			elseif c.status == nil or c.status == "done" or c.status == "waiting" then
				found = "input"
			end
		end
	end
	return found
end

-- Both Projects and Shared use the same precedence for pending requests.
return function(c: sessions.Chat): status.Kind?
	local asked = asks:get()
	local kind = ASKED[asked[c.id] or ""] or asked_under(c, asked) or c.status
	return if kind and status.KINDS[kind :: status.Kind] then kind :: status.Kind else nil
end
