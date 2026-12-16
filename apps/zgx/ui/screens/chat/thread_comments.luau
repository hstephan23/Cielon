--!strict
-- Comments are rendered alongside turns, never appended to the agent's message store.
local ds = require("@ds")
local locale = require("@ds/locale")
local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings = require("@app/screens/settings/store")
local shared = require("@app/screens/chat/shared")

local M = {}

function M.viewer(id: string?, session: any): boolean
	if not id then return false end
	local share = multiplayer.share_for(id)
	local current = if session and session.id == id then session else nil
	if share ~= nil then
		return not (share.frozen or (current and current.frozen)) and share.role == "viewer"
	end
	if multiplayer.state:get() == "ready" and multiplayer.org_id:get() ~= nil then
		return false
	end
	return current ~= nil and not current.frozen and current.role == "viewer"
end

function M.can_review(share: multiplayer.ShareSummary?): boolean
	return share ~= nil and not share.frozen and (share.role == "owner" or share.role == "driver")
end

function M.review(comment: multiplayer.ChatComment, name: string)
	local id = comment.chat_id
	if not M.can_review(multiplayer.peek_share_for(id)) then return end
	for _, live in multiplayer.comments_for(id) do
		if live.id == comment.id and live.body == comment.body then
			local draft = shared.peek_text_of(id)
			local sep = if draft == "" then "" else "\n\n"
			local title = locale.s("multiplayer.notes.suggestion", { name = name })
			shared.set_draft_of(id, "text", draft .. sep .. "@zeron " .. title .. "\n" .. comment.body)
			if shared.showing() == id then shared.focus:add(1) end
			return
		end
	end
end

function M.anchor(messages: any): string?
	local n = messages:len()
	local last = if n > 0 then messages:at(n) else nil
	return if last and type(last.id) == "string" and #last.id > 0 and #last.id <= 128 then last.id else nil
end

function M.rows(which: () -> string?, messages: any): (string) -> Node
	local groups = ui.computed(function(): { [string]: { multiplayer.ChatComment } }
		local id = which()
		local out: { [string]: { multiplayer.ChatComment } } = {}
		if not multiplayer.share_for(id) then return out end
		for _, c in multiplayer.comments_for(id) do
			if c.chat_id ~= id then continue end
			local anchor = c.reply_to_message_id
			local key = if anchor and messages:index_of("id", anchor) then anchor else M.anchor(messages) or ""
			out[key] = out[key] or {}
			table.insert(out[key], c)
		end
		return out
	end)
	return function(key: string): Node
		local entries = ui.computed(function(): { multiplayer.ChatComment }
			return groups:get()[key] or {}
		end)
		return ui.each(entries, function(c: multiplayer.ChatComment): Node
			return ui.presence(function(): string
				local author = multiplayer.resolve_member(c.author_user_id, settings.members:get(), auth.user:get())
				return `{author.name}:{tostring(M.can_review(multiplayer.share_for(c.chat_id)))}`
			end, function(): Node
				local author = multiplayer.resolve_member(c.author_user_id, settings.members:peek(), auth.user:peek())
				local review = M.can_review(multiplayer.peek_share_for(c.chat_id))
				return ui.column {
					id = `thread-comment-{c.id}`,
					w_full = true,
					pt = "$space.3",
					ds.CommentCard {
						author = { id = author.user_id, name = author.name, src = author.avatar },
						at = multiplayer.parse_timestamp(c.created_at),
						body = c.body,
						mine = author.you == true,
						edited = c.edited_at ~= nil and c.edited_at ~= false and c.edited_at ~= "",
						badge = ui.text { locale.t("multiplayer.notes.comment"), text_size = "$font.size.xs", color = "$text.tertiary" },
						actions = if review then { {
							id = `thread-review-{c.id}`,
							icon = "pen",
							label = locale.t("multiplayer.notes.review"),
							on_click = function() M.review(c, author.name) end,
						} } else {},
					},
				}
			end)
		end, {
			key = function(c: multiplayer.ChatComment): string
				return `{c.chat_id}:{c.id}:{tostring(c.edited_at)}:{c.body}`
			end,
		})
	end
end

return M
