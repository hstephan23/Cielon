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

function M.ensure_members()
	if not auth.signed_in:peek() or #settings_store.members:peek() > 0 then
		return
	end
	local status = settings_store.status:peek()
	if settings_store.org:peek() == nil then
		if status.orgs ~= "loading" then
			settings_store.load_orgs(function(ok: boolean)
				if ok and #settings_store.members:peek() == 0 and settings_store.status:peek().members ~= "loading" then
					settings_store.load_members()
				end
			end)
		end
	elseif status.members ~= "loading" then
		settings_store.load_members()
	end
end

function M.resolve(chat_id: string?, session: any): ds.ComposerOrigin?
	if not chat_id or chat_id == "" then
		return nil
	end
	local share = multiplayer.share_for(chat_id)
	local current = if type(session) == "table" and session.id == chat_id then session else nil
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
	elseif multiplayer.is_former_non_owner_share(chat_id) then
		is_guest = true
		owner_user_id = if current then current.owner_user_id else nil
		host_kind = if current then current.host_kind else nil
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
