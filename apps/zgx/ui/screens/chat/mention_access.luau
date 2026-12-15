--!strict
-- The picker supplies the identity. Free text, including a pasted @handle, can
-- notify existing participants but must never be authority to share a thread.
local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local settings = require("@app/screens/settings/store")
local locale = require("@ds/locale")
local toast = require("@ds/toast")
local controls = require("@app/screens/chat/share_controls")

local M = {}
export type Plan = {
	org: string, actor: string, targets: { string }, names: string,
	owner: string?, version: number?, request: boolean,
}

local function has_access(share: multiplayer.ShareSummary?, uid: string): boolean
	if not share then return false end
	if share.owner_user_id == uid or share.org_role == "viewer" or share.org_role == "driver" then return true end
	for _, member in share.members or {} do
		if member.user_id == uid then return true end
	end
	return false
end

function M.plan(id: string?, selected: { string }, session: any): Plan?
	if #selected == 0 or not auth.signed_in:get() or not settings.features:get().multiplayer then return nil end
	local account: any = auth.account:get()
	local me: any = auth.user:get()
	if not account or not account.organization_id or not me or not me.id then return nil end
	if multiplayer.org_id:get() and multiplayer.org_id:get() ~= account.organization_id then return nil end
	local share = multiplayer.share_for(id)
	if share and share.frozen then return nil end
	if not share and session and session.id == id and (session.shared or session.frozen or (session.role and session.role ~= "owner")) then
		return nil
	end
	local ids, names = {}, {}
	for _, member in settings.members:get() do
		local uid = multiplayer.member_user_id(member, me.id)
		if uid and uid ~= me.id and table.find(selected, uid) and not table.find(ids, uid) and not has_access(share, uid) then
			table.insert(ids, uid)
			table.insert(names, multiplayer.resolve_member(uid, { member }, me).name)
		end
	end
	if #ids == 0 then return nil end
	return {
		org = account.organization_id, actor = me.id, targets = ids, names = table.concat(names, ", "),
		owner = if share then share.owner_user_id else nil,
		version = if share then share.acl_version else nil,
		request = share ~= nil and share.role ~= "owner",
	}
end

function M.picked(atoms: { any }): { string }
	local selected = {}
	for _, atom in atoms do
		local d = atom.data
		if d and d.kind == "person" and d.user_id then table.insert(selected, d.user_id) end
	end
	return selected
end

-- Only use the grant shown before Send, and only for chips still in the editor.
function M.confirm(plan: Plan?, live: { any }): Plan?
	if not plan then return nil end
	local picked = M.picked(live)
	for _, uid in plan.targets do
		if not table.find(picked, uid) then return nil end
	end
	return plan
end

function M.hint(plan: Plan): string
	return locale.s(if plan.request then "multiplayer.notes.request_hint" else "multiplayer.notes.invite_hint", { names = plan.names })
end

function M.alerts(plan: any, existing: any): any
	return ui.computed(function(): { any }
		local intent = plan:get()
		local alerts = existing:get()
		if not intent then return alerts end
		local out = table.clone(alerts)
		table.insert(out, { id = "mention-access", tone = "info", title = M.hint(intent) })
		return out
	end)
end

-- Run only after send succeeds. Read fresh access before mutating it, including
-- after a queued send. Never replace an existing membership list or role.
function M.sent(id: string, plan: Plan?)
	if not plan then return end
	local intent = plan
	local function current(): boolean
		local account: any = auth.account:peek()
		local me: any = auth.user:peek()
		return auth.signed_in:peek() and account and account.organization_id == intent.org and me and me.id == intent.actor
	end
	local function failed()
		if current() then
			toast.show { title = locale.s("multiplayer.notes.invite_failed"), tone = "warning", min_bottom = 120 }
		end
	end
	local function confirmed(share: multiplayer.ShareSummary?)
		if not current() then return end
		if not share or share.chat_id ~= id or share.org_id ~= intent.org or share.frozen
			or share.owner_user_id ~= intent.actor then failed() return end
		for _, uid in intent.targets do
			if not has_access(share, uid) then failed() return end
		end
		toast.show { title = locale.s("multiplayer.notes.invited", { names = intent.names }), tone = "success", min_bottom = 120 }
	end
	if not current() then return end
	multiplayer.get_share(id):after(function(result: any)
		if not current() then return end
		if not settings.features:peek().multiplayer then failed() return end
		local share = result.share
		if (share and (share.org_id ~= intent.org or share.frozen or share.owner_user_id ~= intent.owner or share.acl_version ~= intent.version))
			or (not share and intent.owner) then
			failed()
			return
		end
		if intent.request then
			if not share or share.role == "owner" then return end
			local request = locale.s("multiplayer.notes.request", { names = intent.names })
			multiplayer.post_comment(id, request, { mentions = { share.owner_user_id } }):after(function() end, failed)
			return
		end
		if not share then
			local params = controls.current_chat_meta(id)
			if not params then failed() return end
			params.org_role = "none"
			params.members = {}
			for _, uid in intent.targets do
				table.insert(params.members, { user_id = uid, role = "viewer" })
			end
			multiplayer.update_share(params):after(function(answer: any) confirmed(answer.share) end, failed)
			return
		end
		local function add(at: number, latest: multiplayer.ShareSummary)
			local uid = intent.targets[at]
			if not current() then return end
			if not uid then confirmed(latest) return end
			if latest.role ~= "owner" or latest.owner_user_id ~= intent.actor or latest.frozen then failed() return end
			if has_access(latest, uid) then add(at + 1, latest) return end
			multiplayer.add_member(id, uid, "viewer"):after(function(answer: any)
				if answer.share then add(at + 1, answer.share) else failed() end
			end, failed)
		end
		add(1, share)
	end, failed)
end

return M
