local card_origin = ui.shared("cielon.card_origin", ""):get()

local M = {}

export type Check = { available: boolean, reason: string? }
export type Badge = { id: string, name: string, icon: string? }
export type Card = {
	username: string,
	first_name: string,
	number: number,
	joined_on: string,
	badges: { Badge },
	scene: number,
	holo: string,
	sky: number,
}

function M.username(): any
	return ui.call("account.username")
end

function M.check(name: string): any
	return ui.call("account.check_username", name)
end

function M.claim(name: string): any
	return ui.call("account.claim_username", name)
end

function M.card(name: string): any
	return ui.call("account.card", name)
end

export type Org = { id: string, organization_id: string, name: string, role: string?, edge_url: string? }
export type TeamInviteLink = {
	id: string,
	orgId: string,
	codeHint: string,
	role: string,
	createdBy: string,
	createdAt: number,
	expiresAt: number?,
	maxUses: number?,
	useCount: number,
	requireApproval: boolean,
	revokedAt: number?,
	state: string,
}
export type CreatedInviteLink = {
	invite: TeamInviteLink,
	code: string,
	inviteUrl: string,
}
export type TeamInvitePreview = {
	edgeUrl: string,
	isCustomEdge: boolean,
	code: string,
	orgId: string,
	orgName: string,
	memberCount: number,
	role: string,
	requireApproval: boolean,
	expiresAt: number?,
}
export type TeamJoinRequest = {
	id: string,
	orgId: string,
	inviteId: string,
	userId: string,
	displayName: string?,
	role: string,
	status: string,
	createdAt: number,
}
export type PendingInvitation = {
	id: string,
	organization_id: string,
	organization_name: string?,
	email: string,
	role: string?,
	state: string?,
	expires_at: string?,
	created_at: string?,
}
export type OrgFeatures = {
	multiplayer: boolean,
	driving: boolean,
	orgCloud: boolean,
	orgCatalog: boolean,
}
export type OrgPolicies = {
	allowWholeOrgShare: boolean,
	allowLocalHostDrivers: boolean,
	allowLocalVaultLeases: boolean,
	defaultLocalApprovalOwnerOnly: boolean,
	orgCloudEnabled: boolean,
	orgCloudMemberMonthlyCreditCap: number?,
	features: OrgFeatures?,
}

function M.orgs(): any
	return ui.call("account.orgs")
end

function M.create_org(name: string, opts: { edge_url: string?, server_secret: string? }?): any
	if opts and (opts.edge_url or opts.server_secret) then
		return ui.call("account.create_org", {
			name = name,
			edge_url = opts.edge_url,
			server_secret = opts.server_secret,
		})
	end
	return ui.call("account.create_org", name)
end

function M.switch_local(): any
	return ui.call("account.switch_local")
end

function M.native_identity(): any
	return ui.call("account.native_identity")
end

function M.update_local_profile(display_name: string?, title: string?): any
	return ui.call("account.update_local_profile", {
		display_name = display_name,
		title = title,
	})
end

function M.preview_team_invite(input: string, edge_url: string?): any
	return ui.call("account.preview_team_invite", { input = input, edge_url = edge_url })
end

function M.redeem_team_invite(input: string, edge_url: string?, display_name: string?): any
	return ui.call("account.redeem_team_invite", {
		input = input,
		edge_url = edge_url,
		display_name = display_name,
	})
end

function M.create_invite_link(
	organization_id: string,
	opts: { role: string?, max_uses: number?, expires_in_hours: number?, never_expires: boolean?, require_approval: boolean? }?
): any
	local payload: { [string]: any } = { organization_id = organization_id }
	if opts then
		payload.role = opts.role
		payload.max_uses = opts.max_uses
		payload.expires_in_hours = opts.expires_in_hours
		payload.never_expires = opts.never_expires
		payload.require_approval = opts.require_approval
	end
	return ui.call("account.create_invite_link", payload)
end

function M.list_invite_links(organization_id: string): any
	return ui.call("account.list_invite_links", { organization_id = organization_id })
end

function M.revoke_invite_link(organization_id: string, id: string): any
	return ui.call("account.revoke_invite_link", { organization_id = organization_id, id = id })
end

function M.list_join_requests(organization_id: string): any
	return ui.call("account.list_join_requests", { organization_id = organization_id })
end

function M.resolve_join_request(organization_id: string, id: string, approve: boolean): any
	return ui.call("account.resolve_join_request", {
		organization_id = organization_id,
		id = id,
		approve = approve,
	})
end

function M.list_native_devices(edge_url: string?): any
	return ui.call("account.list_native_devices", { edge_url = edge_url })
end

function M.revoke_native_device(device_id: string, edge_url: string?): any
	return ui.call("account.revoke_native_device", { device_id = device_id, edge_url = edge_url })
end

function M.export_recovery_key(): any
	return ui.call("account.export_recovery_key")
end

function M.restore_recovery_key(recovery_key: string): any
	return ui.call("account.restore_recovery_key", { recovery_key = recovery_key })
end

function M.promote_local_chat(chat_id: string, organization_id: string, fork: boolean?): any
	return ui.call("account.promote_local_chat", {
		chat_id = chat_id,
		organization_id = organization_id,
		fork = fork == true,
	})
end

function M.start_device_pairing(edge_url: string?): any
	return ui.call("account.start_device_pairing", { edge_url = edge_url })
end

function M.poll_device_pairing(session_id: string): any
	return ui.call("account.poll_device_pairing", { session_id = session_id })
end

function M.approve_device_pairing(session_id: string, grant_full_tier: boolean?): any
	return ui.call("account.approve_device_pairing", {
		session_id = session_id,
		grant_full_tier = grant_full_tier == true,
	})
end

function M.deny_device_pairing(session_id: string): any
	return ui.call("account.deny_device_pairing", { session_id = session_id })
end

function M.request_device_pairing(input: string, edge_url: string?, device_name: string?): any
	return ui.call("account.request_device_pairing", {
		input = input,
		edge_url = edge_url,
		device_name = device_name,
	})
end

function M.complete_device_pairing(session_id: string): any
	return ui.call("account.complete_device_pairing", { session_id = session_id })
end

function M.sync_team_bookmarks(edge_url: string?): any
	return ui.call("account.sync_team_bookmarks", { edge_url = edge_url })
end

function M.choose_org(organization_id: string): any
	return ui.call("account.choose_org", organization_id)
end

function M.switch_org(organization_id: string): any
	return ui.call("account.switch_org", { organization_id = organization_id })
end

function M.leave_org(organization_id: string): any
	return ui.call("account.leave_org", { organization_id = organization_id })
end

function M.delete_org(organization_id: string, confirm: string): any
	return ui.call("account.delete_org", { organization_id = organization_id, confirm = confirm })
end

function M.delete_org_signed_in(organization_id: string, confirm: string): any
	return ui.call("account.delete_org_signed_in", { organization_id = organization_id, confirm = confirm })
end

function M.pending_invitations(): any
	return ui.call("account.pending_invitations")
end

function M.accept_invitation(id: string): any
	return ui.call("account.accept_invitation", { id = id })
end

function M.decline_invitation(id: string): any
	return ui.call("account.decline_invitation", { id = id })
end

function M.org_policies(organization_id: string): any
	return ui.call("account.org_policies", { organization_id = organization_id })
end

function M.update_org_policies(organization_id: string, policies: { [string]: any }, clear: { string }?): any
	return ui.call("account.update_org_policies", { organization_id = organization_id, policies = policies, clear = clear })
end

function M.onboarding(): any
	return ui.call("account.onboarding")
end

function M.onboarded(ids: { string }): any
	return ui.call("account.onboarded", ids)
end

export type Invited = { sent: { string }, failed: { { email: string, error: string } } }

function M.invite(organization_id: string, emails: { string }): any
	return ui.call("account.invite", { organization_id = organization_id, emails = emails })
end

M.MIN, M.MAX = 3, 20

function M.normalise(raw: string): string
	local s = string.lower(raw)
	s = string.gsub(s, "^%s+", "")
	s = string.gsub(s, "%s+$", "")
	s = string.gsub(s, "^@", "")
	return s
end

function M.problem(u: string): string?
	if u == "" then
		return "empty"
	elseif string.find(u, "[^%w_%-]") then
		return "invalid"
	elseif not string.find(u, "^%w") then
		return "start"
	elseif #u < M.MIN then
		return "short"
	elseif #u > M.MAX then
		return "long"
	end
	return nil
end

function M.can_share(): boolean
	return card_origin ~= ""
end

function M.address(name: string): string
	return "@" .. name
end

function M.link(name: string): string
	return if M.can_share() then `{card_origin}/c/{name}` else ""
end

function M.since(joined_on: string): string
	local y, m, d = string.match(joined_on, "^(%d+)-(%d+)-(%d+)$")
	local month = tonumber(m or "")
	if not y or not month or month < 1 or month > 12 then
		return joined_on
	end
	return ui.t("time.date", { m = tostring(month), day = tostring(tonumber(d)), year = y }):get()
end

local BADGE_STYLES: { [string]: string } = { maintainer = "ink" }

function M.member(card: Card): { [string]: any }
	local badges = {}
	for _, b in card.badges do
		table.insert(badges, { label = b.name, style = BADGE_STYLES[b.id] or "outline" })
	end
	return {
		number = card.number,
		name = card.first_name,
		username = card.username,
		since = M.since(card.joined_on),
		scene = card.scene,
		holo = card.holo,
		sky = card.sky,
		badges = if #badges > 0 then badges else nil,
	}
end

local SAYS: { [string]: string } = {
	offline = "account.api.says.offline",
	signed_out = "account.api.says.signed_out",
	taken = "account.api.says.taken",
	reserved = "account.api.says.reserved",
	invalid = "account.api.says.invalid",
	already_claimed = "account.api.says.already_claimed",
	not_ready = "account.api.says.not_ready",
	rate_limited = "account.api.says.rate_limited",
	refused = "account.api.says.refused",
	org_limit = "account.api.says.org_limit",
	sole_member = "account.api.says.sole_member",
	expired = "account.api.says.expired",
	failed = "account.api.says.failed",
}

function M.says(word: string?): string
	return ui.t(SAYS[word or "failed"] or SAYS.failed):get()
end

return M
