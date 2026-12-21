-- The account's side of Settings: your profile and card, the organization you work in, its members and its open invitations.

local host = require("@app/screens/settings/host")
local api = require("@account/api")
local auth = require("@account/auth")
local org_cloud = require("@account/org_cloud")
local org_vault = require("@account/org_vault")
local org_catalog = require("@account/org_catalog")
local toast = require("@ds/toast")
local PrivateText = require("@ds/private_text")

local M = {}

export type Me = {
	first_name: string?,
	last_name: string?,
	name: string?,
	email: string?,
	title: string?,
	avatar: string?,
}
export type Member = {
	id: string,
	user_id: string?,
	name: string?,
	email: string?,
	role: string?,
	you: boolean?,
	avatar: string?,
	title: string?,
	username: string?,
	joined_at: string?,
}
export type Invitation = { id: string, email: string, state: string?, expires_at: string?, created_at: string? }
export type Org = { organization_id: string, name: string, role: string?, edge_url: string? }
export type TeamInviteLink = api.TeamInviteLink
export type TeamJoinRequest = api.TeamJoinRequest
export type PendingInvitation = api.PendingInvitation
export type OrgPolicies = api.OrgPolicies
export type OrgFeatures = api.OrgFeatures

local function default_features(): OrgFeatures
	return {
		multiplayer = true,
		driving = true,
		orgCloud = true,
		orgCatalog = true,
	}
end

local function normalize_features(raw: any): OrgFeatures
	if type(raw) ~= "table" then
		return default_features()
	end
	return {
		multiplayer = if raw.multiplayer ~= nil then raw.multiplayer == true else true,
		driving = if raw.driving ~= nil then raw.driving == true else true,
		orgCloud = if raw.orgCloud ~= nil then raw.orgCloud == true else true,
		orgCatalog = if raw.orgCatalog ~= nil then raw.orgCatalog == true else true,
	}
end

M.me = ui.state("settings_me", nil :: Me?)
M.card = ui.state("settings_card", nil :: api.Card?)
M.username = ui.state("settings_username", nil :: string?)
M.org = ui.state("settings_org", nil :: Org?)
M.orgs = ui.state("settings_orgs", {} :: { Org })
M.members = ui.state("settings_members", {} :: { Member })
M.invitations = ui.state("settings_invitations", {} :: { Invitation })
M.invite_links = ui.state("settings_invite_links", {} :: { TeamInviteLink })
M.join_requests = ui.state("settings_join_requests", {} :: { TeamJoinRequest })
M.pending_invitations = ui.state("settings_pending_invitations", {} :: { PendingInvitation })
M.policies = ui.state("settings_org_policies", nil :: OrgPolicies?)
M.features = ui.state("settings_org_features", default_features() :: OrgFeatures)
M.status = ui.state("settings_status", {} :: { [string]: string })

ui.effect(function()
	local p: any = M.policies:get()
	if type(p) == "table" and type(p.features) == "table" then
		local next_f = normalize_features(p.features)
		local cur = M.features:peek()
		if
			cur.multiplayer ~= next_f.multiplayer
			or cur.driving ~= next_f.driving
			or cur.orgCloud ~= next_f.orgCloud
			or cur.orgCatalog ~= next_f.orgCatalog
		then
			M.features:set(next_f)
		end
	end
end)
local photo_cache = ui.persist("account_photo", { user = "", avatar = "" })

local function set_status(what: string, s: string)
	M.status:set_key(what, s)
end

function M.state(what: string): string
	return M.status:get()[what] or "loading"
end

local function peek_state(what: string): string
	return M.status:peek()[what] or "loading"
end

local function org_id(): string?
	local a = auth.account:peek() :: any
	return a.organization_id
end
local function current_org_from_list(orgs: { api.Org }, id: string?): ({ Org }, Org?)
	local list: { Org } = {}
	local found: Org? = nil
	local native = auth.is_native:peek()
	for _, o in orgs do
		local entry: Org = {
			organization_id = o.organization_id,
			name = o.name,
			role = o.role,
			edge_url = o.edge_url,
		}
		table.insert(list, entry)
		if entry.organization_id == id or (id == nil and not native and found == nil) then
			found = entry
		end
	end
	return list, found
end
M.admin = ui.computed(function(): boolean
	local o = M.org:get()
	return o ~= nil and o.role == "admin"
end)

local latest: { [string]: number } = {}
local org_gen = 0
local MEMBERS_TTL_SECS = 60
local members_loaded_at = ui.state("settings_members_loaded_at", 0)
local members_in_flight = false

local function bump_latest(what: string)
	latest[what] = (latest[what] or 0) + 1
end

local function ask(what: string): () -> boolean
	bump_latest(what)
	local mine = latest[what]
	return function()
		return latest[what] == mine
	end
end

local function in_org_scope(target_org: string): () -> boolean
	local my_gen = org_gen
	return function(): boolean
		return my_gen == org_gen and org_id() == target_org
	end
end

local function said(err: any): string
	return if type(err) == "table" or type(err) == "userdata" then err.message else tostring(err)
end

local SAYS: { [string]: string } = {
	refused = "settings.store.says.refused",
	server_secret_required = "settings.store.says.server_secret_required",
	self = "settings.store.says.self",
	not_found = "settings.store.says.not_found",
	invalid = "settings.store.says.invalid",
	too_large = "settings.store.says.too_large",
	last_admin = "settings.store.says.last_admin",
	sole_member = "settings.store.says.sole_member",
	org_limit = "settings.store.says.org_limit",
	expired = "settings.store.says.expired",
	busy = "settings.store.says.busy",
	try_again = "settings.store.says.try_again",
	timed_out = "settings.store.says.timed_out",
	switch_timed_out = "settings.store.says.switch_timed_out",
	outdated = "settings.engine.outdated",
}
function M.says(word: string?): string
	local key = SAYS[word or ""]
	return if key then ui.t(key):get() else api.says(word)
end

local function failed(title: Message, err: any)
	toast.show { title = title:get(), body = M.says(said(err)), tone = "danger" }
end

local function heard_me(me: Me)
	M.me:set(me)
	local u = auth.user:peek()
	if u then
		photo_cache:set({ user = u.id, avatar = me.avatar or "" })
	end
end

function M.photo(): string
	local u = auth.user:get()
	local cached = photo_cache:get()
	return if u and cached.user == u.id then cached.avatar else ""
end

local photo_files = ui.persist("account_photo_files", {} :: { [string]: string })
local fetching = ui.state("account_photo_fetching", {} :: { [string]: boolean })

function M.photo_file(url: string?): string
	if not url or url == "" then
		return ""
	end
	return photo_files:get()[url] or ""
end

local function want(url: string?)
	if not url or url == "" or photo_files:peek()[url] or fetching:peek()[url] then
		return
	end
	fetching:set_key(url, true)
	host.call("account.photo_file", { url = url }):after(function(path: string?)
		if path and path ~= "" then
			photo_files:set_key(url, path)
		end
	end, function() end)
end

ui.effect(function()
	want(M.photo())
	local me = M.me:get()
	want(me and me.avatar)
	for _, m in M.members:get() do
		want(m.avatar)
	end
end)

function M.load_me()
	local current = ask("me")
	if M.me:peek() == nil then
		set_status("me", "loading")
	end
	host.call("account.me"):after(function(me: any)
		if current() then
			heard_me(me)
			set_status("me", "ready")
		end
	end, function()
		if current() then
			set_status("me", "failed")
		end
	end)
end

function M.load_card()
	local current = ask("card")
	if M.card:peek() == nil then
		set_status("card", "loading")
	end
	api.username():after(function(name: string?)
		if not current() then
			return
		end
		M.username:set(name)
		if not name then
			M.card:set(nil)
			set_status("card", "ready")
			return
		end
		api.card(name):after(function(card: api.Card?)
			if current() then
				M.card:set(card)
				set_status("card", "ready")
			end
		end, function()
			if current() then
				set_status("card", "failed")
			end
		end)
	end, function()
		if current() then
			set_status("card", "failed")
		end
	end)
end

function M.load_orgs(done: ((ok: boolean) -> ())?)
	local current = ask("orgs")
	if #M.orgs:peek() == 0 then
		set_status("orgs", "loading")
	end
	api.orgs():after(function(orgs: { api.Org })
		if not current() then
			return
		end
		local list, found = current_org_from_list(orgs, org_id())
		ui.batch(function()
			M.orgs:set(list)
			M.org:set(found)
			set_status("org", "ready")
			set_status("orgs", "ready")
		end)
		if done then
			done(true)
		end
	end, function()
		if current() then
			set_status("orgs", "failed")
			if done then
				done(false)
			end
		end
	end)
end

function M.load_pending_invitations()
	local current = ask("pending_invitations")
	set_status("pending_invitations", "loading")
	api.pending_invitations():after(function(list: any)
		if current() then
			M.pending_invitations:set(if type(list) == "table" then list else {})
			set_status("pending_invitations", "ready")
		end
	end, function()
		if current() then
			set_status("pending_invitations", "failed")
		end
	end)
end

function M.load_policies(target_org_id: string?)
	local id = target_org_id
	if not id then
		local o = M.org:peek()
		id = if o then o.organization_id else org_id()
	end
	if not id then
		M.policies:set(nil)
		M.features:set(default_features())
		set_status("policies", "ready")
		return
	end
	local current = ask("policies")
	if M.policies:peek() == nil then
		set_status("policies", "loading")
	end
	api.org_policies(id):after(function(p: any)
		if current() then
			M.policies:set(p)
			M.features:set(normalize_features(if type(p) == "table" then p.features else nil))
			set_status("policies", "ready")
		end
	end, function()
		if current() then
			set_status("policies", "failed")
		end
	end)
end

function M.load_org(force: boolean?)
	local existing = M.org:peek()
	if not force and peek_state("org") == "ready" and existing and existing.organization_id == org_id() then
		if peek_state("members") ~= "ready" then
			M.load_members()
		end
		if peek_state("invitations") ~= "ready" then
			if existing.role == "admin" then
				M.load_invitations()
				M.load_invite_links()
				M.load_join_requests()
			else
				M.invitations:set({})
				M.invite_links:set({})
				M.join_requests:set({})
				set_status("invitations", "ready")
			end
		end
		return
	end
	local current = ask("org")
	if M.org:peek() == nil then
		set_status("org", "loading")
	end
	api.orgs():after(function(orgs: { api.Org })
		if not current() then
			return
		end
		local list, found = current_org_from_list(orgs, org_id())
		ui.batch(function()
			M.orgs:set(list)
			M.org:set(found)
			set_status("org", "ready")
			set_status("orgs", "ready")
		end)
		if found then
			M.load_members()
			if found.role == "admin" then
				M.load_invitations()
				M.load_invite_links()
				M.load_join_requests()
			else
				M.invitations:set({})
				M.invite_links:set({})
				M.join_requests:set({})
				set_status("invitations", "ready")
			end
		end
	end, function()
		if current() then
			set_status("org", "failed")
		end
	end)
end

function M.load_members()
	local o = M.org:peek()
	local id = if o then o.organization_id else org_id()
	if not id then
		return
	end
	local current = ask("members")
	members_in_flight = true
	if #M.members:peek() == 0 then
		set_status("members", "loading")
	end
	host.call("account.members", id):after(function(list: any)
		if current() then
			members_in_flight = false
			members_loaded_at:set(os.time())
			M.members:set(if type(list) == "table" then list else {})
			set_status("members", "ready")
		end
	end, function()
		if current() then
			members_in_flight = false
			set_status("members", "failed")
		end
	end)
end

function M.ensure_members(max_age_secs: number?, after_orgs_load: boolean?)
	if not auth.signed_in:peek() then
		return
	end
	local o = M.org:peek()
	local id = if o then o.organization_id else org_id()
	if not id then
		if not after_orgs_load and M.status:peek().orgs ~= "loading" then
			M.load_orgs(function(ok: boolean)
				if ok and (M.org:peek() ~= nil or org_id() ~= nil) then
					M.ensure_members(max_age_secs, true)
				end
			end)
		end
		return
	end
	if members_in_flight then
		return
	end
	local ttl = max_age_secs or MEMBERS_TTL_SECS
	local empty = #M.members:peek() == 0
	local failed_before = M.status:peek().members == "failed"
	local loaded_at = members_loaded_at:peek()
	local stale = loaded_at == 0 or (os.time() - loaded_at) >= ttl
	if empty or failed_before or stale then
		M.load_members()
	end
end

function M.ensure_member_known(user_id: string?)
	if not user_id or user_id == "" or not auth.signed_in:peek() then
		return
	end
	local me: any = auth.user:peek()
	if me and me.id == user_id then
		return
	end
	for _, m in M.members:peek() do
		if m.user_id == user_id or m.id == user_id then
			return
		end
	end
	M.ensure_members(10)
end

function M.load_invitations()
	local o = M.org:peek()
	if not o then
		return
	end
	local current = ask("invitations")
	host.call("account.invitations", o.organization_id):after(function(list: any)
		if current() then
			M.invitations:set(list)
			set_status("invitations", "ready")
		end
	end, function()
		if current() then
			set_status("invitations", "failed")
		end
	end)
end

function M.load_invite_links()
	local o = M.org:peek()
	if not o then
		M.invite_links:set({})
		return
	end
	local current = ask("invite_links")
	local ok, call = pcall(api.list_invite_links, o.organization_id)
	if not ok or not call then
		M.invite_links:set({})
		return
	end
	call:after(function(list: any)
		if current() then
			M.invite_links:set(if type(list) == "table" then list else {})
		end
	end, function()
		if current() then
			M.invite_links:set({})
		end
	end)
end

function M.create_invite_link(
	opts: { role: string?, max_uses: number?, expires_in_hours: number?, never_expires: boolean?, require_approval: boolean? }?,
	done: (created: api.CreatedInviteLink?, word: string?) -> ()
)
	local o = M.org:peek()
	if not o then
		done(nil, "failed")
		return
	end
	local target_org = o.organization_id
	local still_in_scope = in_org_scope(target_org)
	api.create_invite_link(target_org, opts):after(function(created: api.CreatedInviteLink)
		if not still_in_scope() then
			return
		end
		M.load_invite_links()
		done(created, nil)
	end, function(err: any)
		if not still_in_scope() then
			return
		end
		done(nil, said(err))
	end)
end

function M.revoke_invite_link(id: string)
	local o = M.org:peek()
	if not o then
		return
	end
	local target_org = o.organization_id
	local still_in_scope = in_org_scope(target_org)
	local prev = M.invite_links:peek()
	local kept: { TeamInviteLink } = {}
	for _, inv in prev do
		if inv.id ~= id then
			table.insert(kept, inv)
		end
	end
	M.invite_links:set(kept)
	api.revoke_invite_link(target_org, id):after(function()
		if still_in_scope() then
			M.load_invite_links()
		end
	end, function(err: any)
		if still_in_scope() then
			M.invite_links:set(prev)
			failed(ui.t("settings.store.couldnt_revoke"), err)
		end
	end)
end

function M.load_join_requests()
	local o = M.org:peek()
	if not o then
		M.join_requests:set({})
		return
	end
	local current = ask("join_requests")
	local ok, call = pcall(api.list_join_requests, o.organization_id)
	if not ok or not call then
		M.join_requests:set({})
		return
	end
	call:after(function(list: any)
		if current() then
			M.join_requests:set(if type(list) == "table" then list else {})
		end
	end, function()
		if current() then
			M.join_requests:set({})
		end
	end)
end

function M.resolve_join_request(id: string, approve: boolean, done: ((ok: boolean) -> ())?)
	local o = M.org:peek()
	if not o then
		if done then
			done(false)
		end
		return
	end
	local target_org = o.organization_id
	local still_in_scope = in_org_scope(target_org)
	local prev = M.join_requests:peek()
	local kept: { TeamJoinRequest } = {}
	for _, req in prev do
		if req.id ~= id then
			table.insert(kept, req)
		end
	end
	M.join_requests:set(kept)
	api.resolve_join_request(target_org, id, approve):after(function()
		if not still_in_scope() then
			return
		end
		if approve then
			M.load_members()
		end
		if done then
			done(true)
		end
	end, function(err: any)
		if still_in_scope() then
			M.join_requests:set(prev)
			failed(ui.t("settings.store.couldnt_change_role"), err)
			if done then
				done(false)
			end
		end
	end)
end

function M.rename(name: string, done: ((ok: boolean) -> ())?)
	local before = M.me:peek()
	local first, rest = string.match(name, "^%s*(%S+)%s*(.-)%s*$")
	M.me:set({
		first_name = first,
		last_name = if rest and rest ~= "" then rest else nil,
		name = name,
		email = if before then before.email else nil,
	})
	local card = M.card:peek()
	local card_before = card
	if card and first then
		local c = table.clone(card) :: any
		c.first_name = first
		M.card:set(c)
	end
	host.call("account.rename", name):after(function(me: any)
		heard_me(me)
		if done then
			done(true)
		end
	end, function(err: any)
		M.me:set(before)
		M.card:set(card_before)
		failed(ui.t("settings.store.couldnt_save_name"), err)
		if done then
			done(false)
		end
	end)
end

function M.rename_org(name: string, done: ((ok: boolean) -> ())?)
	local before = M.org:peek()
	if not before then
		return
	end
	local target_org = before.organization_id
	local still_in_scope = in_org_scope(target_org)
	local o = table.clone(before) :: any
	o.name = name
	M.org:set(o)
	host.call("account.rename_org", { organization_id = target_org, name = name }):after(function()
		if not still_in_scope() then
			return
		end
		if done then
			done(true)
		end
	end, function(err: any)
		if not still_in_scope() then
			return
		end
		M.org:set(before)
		failed(ui.t("settings.store.couldnt_rename_org"), err)
		if done then
			done(false)
		end
	end)
end

local function index_of(list: { any }, id: string): number?
	for i, item in list do
		if item.id == id then
			return i
		end
	end
	return nil
end

function M.remove(id: string)
	local o = M.org:peek()
	local at = index_of(M.members:peek(), id)
	if not o or not at then
		return
	end
	local target_org = o.organization_id
	local still_in_scope = in_org_scope(target_org)
	local member = M.members:peek()[at]
	M.members:remove(at)
	host.call("account.remove_member", { organization_id = target_org, id = id }):after(function()
		if not still_in_scope() then
			return
		end
	end, function(err: any)
		if not still_in_scope() then
			return
		end
		local now = M.members:peek()
		M.members:insert(math.min(at, #now + 1), member)
		local who = member.name or member.email
		failed(if who then ui.t("settings.store.couldnt_remove", { name = who }) else ui.t("settings.store.couldnt_remove_them"), err)
	end)
end

function M.set_role(id: string, role: string)
	local o = M.org:peek()
	local at = index_of(M.members:peek(), id)
	if not o or not at then
		return
	end
	local before = M.members:peek()[at].role
	if before == role then
		return
	end
	local target_org = o.organization_id
	local still_in_scope = in_org_scope(target_org)
	M.members:set_key({ at, "role" }, role)
	host.call("account.set_role", { organization_id = target_org, id = id, role = role }):after(function()
		if not still_in_scope() then
			return
		end
	end, function(err: any)
		if not still_in_scope() then
			return
		end
		local i = index_of(M.members:peek(), id)
		if i then
			M.members:set_key({ i, "role" }, before)
		end
		failed(ui.t("settings.store.couldnt_change_role"), err)
	end)
end

function M.revoke(id: string)
	local o = M.org:peek()
	local at = index_of(M.invitations:peek(), id)
	if not o or not at then
		return
	end
	local target_org = o.organization_id
	local still_in_scope = in_org_scope(target_org)
	local invitation = M.invitations:peek()[at]
	M.invitations:remove(at)
	host.call("account.revoke_invite", { organization_id = target_org, id = id }):after(function()
		if not still_in_scope() then
			return
		end
	end, function(err: any)
		if not still_in_scope() then
			return
		end
		local now = M.invitations:peek()
		M.invitations:insert(math.min(at, #now + 1), invitation)
		failed(ui.t("settings.store.couldnt_revoke"), err)
	end)
end

function M.resend(id: string)
	local o = M.org:peek()
	local at = index_of(M.invitations:peek(), id)
	if not o or not at then
		return
	end
	local target_org = o.organization_id
	local still_in_scope = in_org_scope(target_org)
	local email = M.invitations:peek()[at].email
	host.call("account.resend_invite", { organization_id = target_org, id = id }):after(function()
		if not still_in_scope() then
			return
		end
		toast.show { title = ui.t("settings.store.invitation_resent"):get(), body = if PrivateText.is_hidden_peek() then nil else email, tone = "success" }
		M.load_invitations()
	end, function(err: any)
		if not still_in_scope() then
			return
		end
		failed(ui.t("settings.store.couldnt_resend"), err)
	end)
end

function M.invite(emails: { string }, done: (invited: api.Invited?, word: string?) -> ())
	local o = M.org:peek()
	if not o then
		done(nil, "failed")
		return
	end
	local target_org = o.organization_id
	local still_in_scope = in_org_scope(target_org)
	api.invite(target_org, emails):after(function(invited: api.Invited)
		if not still_in_scope() then
			return
		end
		M.load_invitations()
		done(invited, nil)
	end, function(err: any)
		if not still_in_scope() then
			return
		end
		done(nil, said(err))
	end)
end

function M.set_title(title: string?, done: ((ok: boolean) -> ())?)
	local before = M.me:peek()
	local t = if title and string.match(title, "%S") then string.match(title, "^%s*(.-)%s*$") else nil
	if before then
		local next = table.clone(before) :: any
		next.title = t
		M.me:set(next)
	end
	host.call("account.set_title", t or ""):after(function(me: any)
		heard_me(me)
		if done then
			done(true)
		end
	end, function(err: any)
		M.me:set(before)
		failed(ui.t("settings.store.couldnt_save_title"), err)
		if done then
			done(false)
		end
	end)
end

function M.set_photo(path: string?, crop: { x: number, y: number, side: number }?, done: ((ok: boolean) -> ())?)
	local call = if path and crop
		then host.call("account.set_photo", { path = path, x = crop.x, y = crop.y, side = crop.side })
		else host.call("account.remove_photo")
	call:after(function(me: any)
		heard_me(me)
		if done then
			done(true)
		end
	end, function(err: any)
		failed(if path then ui.t("settings.store.couldnt_change_photo") else ui.t("settings.store.couldnt_remove_photo"), err)
		if done then
			done(false)
		end
	end)
end

function M.delete_account(confirm: string, done: (word: string?) -> (), signing_in: (() -> ())?)
	host.call("account.delete", { confirm = confirm }):after(function()
		done(nil)
	end, function(err: any)
		local word = said(err)
		if word ~= "step_up_required" then
			done(word)
			return
		end
		if signing_in then
			signing_in()
		end
		host.call("account.delete_signed_in", { confirm = confirm }):after(function()
			done(nil)
		end, function(again: any)
			done(said(again))
		end)
	end)
end

local function clear_org_scope()
	org_gen += 1
	members_loaded_at:set(0)
	members_in_flight = false
	bump_latest("org")
	bump_latest("members")
	bump_latest("invitations")
	bump_latest("invite_links")
	bump_latest("join_requests")
	bump_latest("policies")
	org_cloud.clear()
	org_vault.clear()
	org_catalog.clear()
	auth.shared_org_name:set(nil)
	ui.batch(function()
		M.members:set({})
		M.invitations:set({})
		M.invite_links:set({})
		M.join_requests:set({})
		M.policies:set(nil)
		M.features:set(default_features())
		set_status("members", "loading")
		set_status("invitations", "loading")
		set_status("policies", "loading")
	end)
end

function M.switch_org(id: string, done: ((ok: boolean, word: string?) -> ())?)
	local current = ask("switch_org")
	api.switch_org(id):after(function()
		if not current() then
			return
		end
		clear_org_scope()
		local list, found = current_org_from_list(M.orgs:peek(), id)
		if found then
			ui.batch(function()
				M.orgs:set(list)
				M.org:set(found)
			end)
		end
		M.load_org(true)
		M.load_policies(id)
		if done then
			done(true, nil)
		end
	end, function(err: any)
		if not current() then
			return
		end
		local word = said(err)
		local display = if word == "timed_out" then "switch_timed_out" else word
		failed(ui.t("settings.store.couldnt_switch_org"), display)
		if done then
			done(false, word)
		end
	end)
end

function M.switch_local(done: ((ok: boolean, word: string?) -> ())?)
	local current = ask("switch_org")
	api.switch_local():after(function()
		if not current() then
			return
		end
		clear_org_scope()
		M.org:set(nil)
		if done then
			done(true, nil)
		end
	end, function(err: any)
		if not current() then
			return
		end
		local word = said(err)
		local display = if word == "timed_out" then "switch_timed_out" else word
		failed(ui.t("settings.store.couldnt_switch_org"), display)
		if done then
			done(false, word)
		end
	end)
end

function M.create_org(
	name: string,
	done: ((ok: boolean, word: string?) -> ())?,
	opts: { edge_url: string?, server_secret: string? }?
)
	api.create_org(name, opts):after(function(created: any)
		local new_id = if type(created) == "table" then created.organization_id else nil
		if type(new_id) == "string" and new_id ~= "" then
			M.switch_org(new_id, function(ok: boolean, word: string?)
				if done then
					done(ok, word)
				end
			end)
		else
			M.load_orgs(function(ok: boolean)
				if done then
					done(ok, if ok then nil else "failed")
				end
			end)
		end
	end, function(err: any)
		local word = said(err)
		if done then
			done(false, word)
		else
			failed(ui.t("settings.store.couldnt_create_org"), err)
		end
	end)
end

function M.preview_team_invite(
	input: string,
	done: (preview: api.TeamInvitePreview?, err_msg: string?) -> (),
	edge_url: string?
)
	api.preview_team_invite(input, edge_url):after(function(preview: api.TeamInvitePreview)
		done(preview, nil)
	end, function(err: any)
		done(nil, said(err))
	end)
end

function M.redeem_team_invite(
	input: string,
	done: (result: any?, err_msg: string?) -> (),
	edge_url: string?,
	display_name: string?
)
	api.redeem_team_invite(input, edge_url, display_name):after(function(res: any)
		if type(res) == "table" and (res.status == "joined" or res.status == "already_member") then
			local org_id_joined = res.organizationId or res.organization_id
			M.load_orgs(function()
				if type(org_id_joined) == "string" and org_id_joined ~= "" then
					M.switch_org(org_id_joined, function(ok: boolean, word: string?)
						done(res, if ok then nil else word)
					end)
				else
					done(res, nil)
				end
			end)
		else
			done(res, nil)
		end
	end, function(err: any)
		done(nil, said(err))
	end)
end

function M.update_policy(patch: { [string]: any }, done: ((ok: boolean) -> ())?, clear: { string }?)
	local o = M.org:peek()
	local id = if o then o.organization_id else org_id()
	if not id then
		if done then
			done(false)
		end
		return
	end
	local still_in_scope = in_org_scope(id)
	local before = M.policies:peek()
	if before then
		local next = table.clone(before) :: any
		for k, v in patch do
			next[k] = v
		end
		if clear then
			for _, k in clear do
				next[k] = nil
			end
		end
		M.policies:set(next)
	end
	api.update_org_policies(id, patch, clear):after(function(updated: any)
		if not still_in_scope() then
			return
		end
		M.policies:set(updated)
		if type(updated) == "table" and type(updated.features) == "table" then
			M.features:set(normalize_features(updated.features))
		end
		if done then
			done(true)
		end
	end, function(err: any)
		if not still_in_scope() then
			return
		end
		M.policies:set(before)
		failed(ui.t("settings.store.couldnt_save_policies"), err)
		if done then
			done(false)
		end
	end)
end

local function after_org_removed(id: string, done: () -> ())
	local remaining: { Org } = {}
	for _, o in M.orgs:peek() do
		if o.organization_id ~= id then
			table.insert(remaining, o)
		end
	end
	M.orgs:set(remaining)
	if remaining[1] then
		M.switch_org(remaining[1].organization_id, function()
			done()
		end)
	else
		clear_org_scope()
		M.org:set(nil)
		done()
	end
end

function M.leave_org(id: string, done: ((ok: boolean, word: string?) -> ())?)
	api.leave_org(id):after(function()
		after_org_removed(id, function()
			if done then
				done(true, nil)
			end
		end)
	end, function(err: any)
		local word = said(err)
		if done then
			done(false, word)
		else
			failed(ui.t("settings.store.couldnt_leave_org"), err)
		end
	end)
end

function M.delete_org(id: string, confirm: string, done: (word: string?) -> (), signing_in: (() -> ())?)
	local function finished()
		after_org_removed(id, function()
			done(nil)
		end)
	end
	api.delete_org(id, confirm):after(finished, function(err: any)
		local word = said(err)
		if word ~= "step_up_required" then
			done(word)
			return
		end
		if signing_in then
			signing_in()
		end
		api.delete_org_signed_in(id, confirm):after(finished, function(again: any)
			done(said(again))
		end)
	end)
end

function M.accept_invitation(id: string, done: ((ok: boolean, word: string?) -> ())?)
	local prev = M.pending_invitations:peek()
	local kept: { PendingInvitation } = {}
	for _, inv in prev do
		if inv.id ~= id then
			table.insert(kept, inv)
		end
	end
	M.pending_invitations:set(kept)
	api.accept_invitation(id):after(function(res: any)
		local next_org = if type(res) == "table" then res.organization_id else nil
		M.load_orgs(function()
			if type(next_org) == "string" and next_org ~= "" then
				M.switch_org(next_org, done)
			elseif done then
				done(true, nil)
			end
		end)
	end, function(err: any)
		M.pending_invitations:set(prev)
		local word = said(err)
		failed(ui.t("settings.store.couldnt_accept_invitation"), err)
		if done then
			done(false, word)
		end
	end)
end

function M.decline_invitation(id: string, done: ((ok: boolean, word: string?) -> ())?)
	local prev = M.pending_invitations:peek()
	local kept: { PendingInvitation } = {}
	for _, inv in prev do
		if inv.id ~= id then
			table.insert(kept, inv)
		end
	end
	M.pending_invitations:set(kept)
	api.decline_invitation(id):after(function()
		if done then
			done(true, nil)
		end
	end, function(err: any)
		M.pending_invitations:set(prev)
		local word = said(err)
		failed(ui.t("settings.store.couldnt_decline_invitation"), err)
		if done then
			done(false, word)
		end
	end)
end

function M.cancel_delete()
	host.invoke("account.cancel_step_up")
end

function M.forget()
	org_gen += 1
	members_loaded_at:set(0)
	members_in_flight = false
	for _, key in { "me", "card", "orgs", "org", "members", "invitations", "invite_links", "join_requests", "pending_invitations", "policies", "switch_org" } do
		bump_latest(key)
	end
	org_cloud.clear()
	org_vault.clear()
	org_catalog.clear()
	auth.shared_org_name:set(nil)
	ui.batch(function()
		M.me:set(nil)
		M.card:set(nil)
		M.username:set(nil)
		M.org:set(nil)
		M.orgs:set({})
		M.members:set({})
		M.invitations:set({})
		M.invite_links:set({})
		M.join_requests:set({})
		M.pending_invitations:set({})
		M.policies:set(nil)
		M.features:set(default_features())
		M.status:set({})
		photo_cache:set({ user = "", avatar = "" })
	end)
end

return M
