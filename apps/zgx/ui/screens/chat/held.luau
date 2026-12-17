-- Messages kept back from a chat whose Cloud machine can't take them yet (its size too small, its files gone): each the send it was, its words, and when.

local auth = require("@account/auth")

local M = {}

export type Entry = {
	id: string,
	at: number,
	text: string,
	req: { [string]: any },
	refused: boolean?,
	blocked_reason: string?,
	mention_access: any?,
	staged_review: any?,
	cargo: { any }?,
	atoms: { any }?,
	org_id: string?,
	user_id: string?,
}

M.all = ui.persist("cloud_held_sends", {} :: { [string]: { Entry } })

M.PREFIX = "held:"

local function current_identity(reactive: boolean): (string?, string?, boolean)
	local a: any = if reactive then auth.account:get() else auth.account:peek()
	if type(a) ~= "table" then
		return nil, nil, false
	end
	local org = if type(a.organization_id) == "string" and a.organization_id ~= "" then a.organization_id else nil
	local u = a.user
	local uid = if type(u) == "table" and type(u.id) == "string" and u.id ~= "" then u.id else nil
	return org, uid, a.state == "signed_in"
end

function M.belongs_to_current_identity(entry: Entry?, reactive: boolean?): boolean
	if not entry then
		return false
	end
	local org, uid, signed_in = current_identity(reactive == true)
	local entry_org = entry.org_id or (if entry.staged_review then entry.staged_review.org_id else nil)
	local entry_user = entry.user_id or (if entry.staged_review then entry.staged_review.user_id else nil)
	if entry_org ~= nil or entry_user ~= nil then
		if not signed_in then
			return false
		end
		if entry_org ~= nil and entry_org ~= org then
			return false
		end
		if entry_user ~= nil and entry_user ~= uid then
			return false
		end
	end
	return true
end

function M.of(chat: string?): { Entry }
	local _org, _uid, _signed_in = current_identity(true)
	if not chat then
		return {}
	end
	local raw = M.all:get()[chat] or {}
	local out: { Entry } = {}
	for _, e in raw do
		if M.belongs_to_current_identity(e, false) then
			table.insert(out, e)
		end
	end
	return out
end

function M.peek_entry(chat: string?, id: string): Entry?
	if not chat then
		return nil
	end
	local list = M.all:peek()[chat]
	if not list then
		return nil
	end
	for _, e in list do
		if e.id == id then
			return e
		end
	end
	return nil
end

function M.mark_refused(chat: string, id: string, reason: string?): boolean
	local list = M.all:peek()[chat]
	if not list then
		return false
	end
	local changed = false
	local updated: { Entry } = {}
	for _, e in list do
		if e.id == id then
			local copy = table.clone(e)
			copy.refused = true
			if reason ~= nil then
				copy.blocked_reason = reason
			end
			table.insert(updated, copy)
			changed = true
		else
			table.insert(updated, e)
		end
	end
	if not changed then
		return false
	end
	local next_all = table.clone(M.all:peek())
	next_all[chat] = updated
	M.all:set(next_all)
	return true
end

function M.add(chat: string, entry: Entry)
	local next_all = table.clone(M.all:peek())
	local list = table.clone(next_all[chat] or {})
	local at = #list + 1
	for i, e in list do
		if e.at > entry.at then
			at = i
			break
		end
	end
	table.insert(list, at, entry)
	next_all[chat] = list
	M.all:set(next_all)
end

function M.remove(chat: string, id: string): Entry?
	local list = M.all:peek()[chat]
	if not list then
		return nil
	end
	local kept, taken = {}, nil
	for _, e in list do
		if e.id == id then
			taken = e
		else
			table.insert(kept, e)
		end
	end
	local next_all = table.clone(M.all:peek())
	next_all[chat] = if #kept > 0 then kept else nil
	M.all:set(next_all)
	return taken
end

function M.id_of(row: string): string?
	if string.sub(row, 1, #M.PREFIX) == M.PREFIX then
		return string.sub(row, #M.PREFIX + 1)
	end
	return nil
end

return M
