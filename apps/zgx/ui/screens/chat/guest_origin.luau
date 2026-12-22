--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings_store = require("@app/screens/settings/store")
local ds = require("@ds")
local Icon = require("@ds/icon")
local locale = require("@ds/locale")

local M = {}

local function host_info(host_kind: string?, cloud_fallback: boolean?): (string, Icon.Name)
	if host_kind == "org_cloud" then
		return locale.s("multiplayer.host.org_cloud"), "cloud"
	elseif host_kind == "personal_cloud" then
		return locale.s("multiplayer.host.personal_cloud"), "cloud"
	elseif host_kind == "local" then
		return locale.s("multiplayer.host.local"), "laptop"
	elseif cloud_fallback == true then
		return locale.s("multiplayer.host.personal_cloud"), "cloud"
	end
	return locale.s("multiplayer.host.local"), "laptop"
end

function M.ensure_members(owner_id: string?)
	if not auth.signed_in:peek() then
		return
	end
	if owner_id and owner_id ~= "" then
		settings_store.ensure_member_known(owner_id)
	else
		settings_store.ensure_members(30)
	end
end

function M.resolve(chat_id: string?, session: any): ds.ComposerOrigin?
	if not chat_id or chat_id == "" then
		return nil
	end
	local share = multiplayer.share_for(chat_id)
	local current = if type(session) == "table" and session.id == chat_id then session else nil
	if current ~= nil and (current.state == "deleted" or current.state == "revoked" or current.state == "missing") then
		return nil
	end
	if share == nil and (multiplayer.is_former_non_owner_share(chat_id) or multiplayer.removed_reason_for(chat_id) ~= nil) then
		return nil
	end
	local owner_user_id: string? = nil
	local host_kind: string? = nil
	local is_guest = false

	if share ~= nil then
		if share.role == "owner" then
			return nil
		end
		is_guest = true
		owner_user_id = share.owner_user_id
		host_kind = share.host_kind
	elseif current ~= nil and current.shared == true and current.role ~= nil and current.role ~= "owner" then
		is_guest = true
		owner_user_id = current.owner_user_id
		host_kind = current.host_kind
	end

	if not is_guest then
		return nil
	end

	local owner_name: string? = nil
	local avatar: string? = nil
	local owner_id: string? = if type(owner_user_id) == "string" and owner_user_id ~= "" then owner_user_id else nil
	if owner_id then
		local members = settings_store.members:get()
		local who = multiplayer.resolve_member(owner_id, members)
		owner_name = who.name
		local raw_avatar = who.avatar or (if who.you then settings_store.photo() else nil)
		local resolved_file = settings_store.photo_file(raw_avatar)
		if resolved_file ~= "" then
			avatar = resolved_file
		end
	end

	local host, icon = host_info(host_kind, if current then current.cloud == true else nil)
	return {
		owner = owner_name,
		owner_id = owner_id,
		avatar = avatar,
		host = host,
		host_icon = icon,
	}
end

return M
