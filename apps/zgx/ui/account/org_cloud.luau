local auth = require("@account/auth")
local locale = require("@ds/locale")
local toast = require("@ds/toast")

local M = {}

export type Machine = { id: string, name: string?, vcpu: number, memory_gb: number, disk_gb: number, rate: number }
export type Status = {
	state: string,
	available: boolean,
	device: string?,
	credits: number?,
	error: string?,
	failed_action: string?,
	awake: number?,
	max_awake: number?,
	machines: { Machine }?,
	machine: string?,
	reach: string?,
	scope: string?,
	org_cloud_enabled: boolean?,
	is_admin: boolean?,
	member_monthly_credits: number?,
	member_monthly_cap: number?,
}
export type Session = {
	chat: string,
	device: string,
	state: string,
	space: string?,
	repo: string?,
	error: string?,
	failed_action: string?,
	machine: string?,
	reach: string?,
	stage: string?,
	expires: number?,
	restored: number?,
	created_by_user_id: string?,
	scope: string?,
}
export type Repo = {
	name: string,
	private: boolean,
	branch: string?,
	clone_url: string?,
	pushed: number,
	account: string?,
	accounts: { string }?,
	installation: number?,
}
export type MemberUsageRow = {
	user_id: string,
	credits: number,
	seconds: number,
	dollars: number,
	sessions: number,
	cap: number?,
	remaining_cap: number?,
	cap_exceeded: boolean,
}
export type MemberUsageSummary = {
	month: string?,
	org_cap: number?,
	total_credits: number,
	members: { MemberUsageRow },
}
export type BillingPlan = {
	id: string,
	name: string,
	price_cents: number,
	monthly_credits: number,
	status: string?,
	period_end: number?,
	cancel_at_period_end: boolean?,
}
export type BillingStatus = {
	available: boolean,
	plan: BillingPlan?,
	credits: { monthly: number, monthly_total: number, monthly_ends: number?, extra: number, total: number },
	plans: { BillingPlan },
	pack: { price_cents: number, credits: number },
	has_customer: boolean,
	scope: string?,
	is_admin: boolean?,
}
export type Now = {
	phase: "unknown" | "loading" | "ready" | "failed",
	org_id: string?,
	status: Status?,
	repos: { Repo }?,
	repos_loading: boolean,
	repos_failure: string?,
	failure: string?,
	machine_failure: string?,
	reach_failure: string?,
	enable_busy: boolean,
	member_usage_phase: "unknown" | "loading" | "ready" | "failed",
	member_usage: MemberUsageSummary?,
	member_usage_failure: string?,
	billing_phase: "unknown" | "loading" | "ready" | "failed",
	billing: BillingStatus?,
	billing_failure: string?,
}

local function initial_now(): Now
	return {
		phase = "unknown",
		org_id = nil,
		repos_loading = false,
		enable_busy = false,
		member_usage_phase = "unknown",
		billing_phase = "unknown",
	}
end

M.now = ui.state("account_org_cloud", initial_now())
M.sessions = ui.state("account_org_cloud_sessions", {} :: { Session })
M.sessions_fetched_at = ui.state("account_org_cloud_sessions_fetched_at", 0)

do
	local was = M.now:peek()
	if
		was.phase == "loading"
		or was.repos_loading
		or was.enable_busy
		or was.member_usage_phase == "loading"
		or was.billing_phase == "loading"
	then
		local next_now = table.clone(was) :: any
		next_now.phase = if was.status then "ready" else "unknown"
		next_now.repos_loading = false
		next_now.enable_busy = false
		next_now.member_usage_phase = if was.member_usage then "ready" else "unknown"
		next_now.billing_phase = if was.billing then "ready" else "unknown"
		M.now:set(next_now)
	end
end

local org_gen = 0
local seqs = {
	status = 0,
	repos = 0,
	sessions = 0,
	member_usage = 0,
	billing = 0,
	mutate = 0,
}

local function active_org_peek(): string?
	local a = auth.account:peek() :: any
	if type(a) ~= "table" or a.state ~= "signed_in" then
		return nil
	end
	if type(a.organization_id) == "string" and a.organization_id ~= "" then
		return a.organization_id
	end
	return nil
end

function M.active_org(): string?
	return auth.org_id()
end

function M.org_name(): string?
	if not M.active_org() then
		return nil
	end
	return auth.org_name()
end

local function patch(fields: { [string]: any })
	local next_now = table.clone(M.now:peek()) :: any
	for k, v in fields do
		next_now[k] = v
	end
	M.now:set(next_now)
end

local function err_word(e: any): string
	if type(e) == "table" and type(e.message) == "string" and e.message ~= "" then
		return e.message
	elseif type(e) == "string" and e ~= "" then
		return e
	end
	return "failed"
end

local function capture(kind: string): (string?, number, number)
	seqs[kind] = (seqs[kind] or 0) + 1
	return active_org_peek(), org_gen, seqs[kind]
end

local function same_scope(kind: string, req_org: string?, req_gen: number, req_seq: number): boolean
	return req_org ~= nil
		and active_org_peek() == req_org
		and org_gen == req_gen
		and seqs[kind] == req_seq
end

local ERROR_KEYS: { [string]: string } = {
	member_spend_cap_exceeded = "account.org_cloud.errors.cap_exceeded",
	org_cloud_disabled = "account.org_cloud.errors.disabled",
	local_vault_leases_disabled = "account.org_cloud.errors.leases_disabled",
	membership_revoked = "account.org_cloud.errors.membership_revoked",
	forbidden = "account.org_cloud.errors.forbidden",
	offline = "account.org_cloud.errors.offline",
	stale = "account.org_cloud.errors.stale",
	outdated = "account.org_cloud.errors.outdated",
}

function M.error_text(code: string?): string?
	if not M.active_org() or not code or code == "" then
		return nil
	end
	local key = ERROR_KEYS[code]
	if key then
		return locale.s(key)
	end
	return code
end

function M.is_on(s: Status?): boolean
	if not s or not s.available then
		return false
	end
	if s.org_cloud_enabled ~= nil then
		return s.org_cloud_enabled == true and s.state ~= "deleting"
	end
	return s.device ~= nil and s.state ~= "off" and s.state ~= "deleting"
end

function M.offered(): boolean
	local org = M.active_org()
	if not org then
		return false
	end
	local cur = M.now:get()
	if cur.org_id and cur.org_id ~= org then
		return false
	end
	local s = cur.status
	return s ~= nil and s.available == true
end

function M.on(): boolean
	local cur = M.now:get()
	return M.offered() and M.is_on(cur.status)
end

function M.is_admin(): boolean
	local cur = M.now:get()
	return M.offered() and cur.status ~= nil and cur.status.is_admin == true
end

function M.cap_exceeded(): boolean
	if not M.on() then
		return false
	end
	local s = M.now:get().status
	if not s then
		return false
	end
	if s.member_monthly_cap ~= nil and s.member_monthly_credits ~= nil then
		return s.member_monthly_credits >= s.member_monthly_cap
	end
	return false
end

function M.cap_hint(): string?
	if not M.active_org() then
		return nil
	end
	if M.cap_exceeded() then
		return locale.s("account.org_cloud.errors.cap_exceeded")
	end
	return nil
end

function M.device(): string?
	if not M.on() then
		return nil
	end
	local s = M.now:get().status
	return if s then s.device else nil
end

function M.machine(): string?
	if not M.on() then
		return nil
	end
	local s = M.now:get().status
	return if s then s.machine else nil
end

function M.reach(): string?
	if not M.on() then
		return nil
	end
	local s = M.now:get().status
	return if s then s.reach else nil
end

function M.machines(): { Machine }
	if not M.offered() then
		return {}
	end
	local s = M.now:get().status
	return if s and s.machines then s.machines else {}
end

function M.reaches(name: string?): Repo?
	if not name or not M.on() then
		return nil
	end
	local wanted = string.lower(name)
	for _, r in M.now:get().repos or {} do
		if string.lower(r.name) == wanted then
			return r
		end
	end
	return nil
end

function M.take(s: Status, for_org: string?)
	local cur = M.now:peek()
	local org = for_org or active_org_peek()
	local was_on = M.is_on(cur.status)
	patch {
		phase = "ready",
		org_id = org,
		status = s,
		failure = nil :: any,
		enable_busy = false,
	}
	if M.is_on(s) then
		if not was_on or cur.repos == nil then
			M.load_repos()
		end
	elseif cur.repos ~= nil then
		patch { repos = nil :: any }
	end
end

function M.load()
	local req_org, req_gen, req_seq = capture("status")
	if not req_org then
		M.clear()
		return
	end
	local cur = M.now:peek()
	if cur.org_id and cur.org_id ~= req_org then
		patch {
			phase = "loading",
			org_id = req_org,
			status = nil :: any,
			repos = nil :: any,
			member_usage = nil :: any,
			billing = nil :: any,
			failure = nil :: any,
		}
	elseif cur.phase == "unknown" or cur.phase == "failed" then
		patch { phase = "loading", org_id = req_org }
	end
	ui.call("cloud.org_status", nil):after(function(s: any)
		if not same_scope("status", req_org, req_gen, req_seq) then
			return
		end
		M.take(s, req_org)
	end, function(e: any)
		if not same_scope("status", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		if M.now:peek().status then
			patch { failure = word }
		else
			patch { phase = "failed", org_id = req_org, failure = word }
		end
	end)
end

function M.enable(done: ((ok: boolean, word: string?) -> ())?)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale")
		end
		return
	end
	patch { enable_busy = true, failure = nil :: any }
	ui.call("cloud.org_enable", nil):after(function(s: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		M.take(s, req_org)
		if done then
			done(true, nil)
		end
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { enable_busy = false, failure = word }
		if done then
			done(false, word)
		end
	end)
end

function M.disable(done: ((ok: boolean, word: string?) -> ())?)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale")
		end
		return
	end
	patch { enable_busy = true, failure = nil :: any }
	ui.call("cloud.org_delete", nil):after(function(s: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		M.take(s, req_org)
		if done then
			done(true, nil)
		end
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { enable_busy = false, failure = word }
		if done then
			done(false, word)
		end
	end)
end

function M.load_repos(done: (() -> ())?)
	local req_org, req_gen, req_seq = capture("repos")
	if not req_org then
		return
	end
	patch { repos_loading = true }
	ui.call("cloud.org_repos", nil):after(function(list: any)
		if not same_scope("repos", req_org, req_gen, req_seq) then
			return
		end
		patch { repos = list or {}, repos_loading = false, repos_failure = nil :: any }
		if done then
			done()
		end
	end, function(e: any)
		if not same_scope("repos", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		if word == "github_not_connected" then
			patch { repos = {}, repos_loading = false, repos_failure = word }
		else
			patch { repos_loading = false, repos_failure = word }
		end
		if done then
			done()
		end
	end)
end

local function same(a: any, b: any): boolean
	if type(a) ~= "table" or type(b) ~= "table" then
		return a == b
	end
	for k, v in a do
		if not same(v, b[k]) then
			return false
		end
	end
	for k in b do
		if a[k] == nil then
			return false
		end
	end
	return true
end

local READ_GAP_MS = 1500
local SETTLING = { provisioning = true, starting = true, stopping = true, deleting = true }
local SETTLING_EVERY, RESTING_EVERY = 3000, 60000
local sessions_reading = false
local sessions_read_at = -READ_GAP_MS

local function holds(s: Session): boolean
	return SETTLING[s.state] == true or s.stage == "updating" or s.stage == "slow"
end

function M.load_sessions(force: boolean?)
	if sessions_reading or (not force and ui.now() - sessions_read_at < READ_GAP_MS) then
		return
	end
	local req_org, req_gen, req_seq = capture("sessions")
	if not req_org then
		return
	end
	sessions_reading, sessions_read_at = true, ui.now()
	ui.call("cloud.org_sessions", nil):after(function(list: any)
		sessions_reading = false
		if not same_scope("sessions", req_org, req_gen, req_seq) then
			return
		end
		local next_list = list or {}
		M.sessions_fetched_at:set(os.time())
		if not same(M.sessions:peek(), next_list) then
			M.sessions:set(next_list)
		end
	end, function()
		sessions_reading = false
	end)
end

function M.follow(on: () -> boolean)
	local settling = ui.computed(function(): boolean
		for _, s in M.sessions:get() do
			if holds(s) then
				return true
			end
		end
		return false
	end)
	ui.effect(function()
		if not on() or not M.active_org() then
			return
		end
		M.load_sessions()
		local close = settling:get()
		ui.every(if close then SETTLING_EVERY else RESTING_EVERY, function()
			M.load_sessions()
		end)
	end)
end

function M.set_machine(id: string)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		return
	end
	local current = M.now:peek().status
	local before = if current then current.machine else nil
	if current then
		local updated = table.clone(current) :: any
		updated.machine = id
		patch { status = updated, machine_failure = nil :: any }
	end
	ui.call("cloud.org_set_machine", { machine = id }):after(function(s: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		M.take(s, req_org)
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local now_status = M.now:peek().status
		if now_status then
			local restored = table.clone(now_status) :: any
			restored.machine = before
			patch { status = restored, machine_failure = err_word(e) }
		else
			patch { machine_failure = err_word(e) }
		end
	end)
end

function M.set_reach(reach: string)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		return
	end
	local current = M.now:peek().status
	local before = if current then current.reach else nil
	if current then
		local updated = table.clone(current) :: any
		updated.reach = reach
		patch { status = updated, reach_failure = nil :: any }
	end
	ui.call("cloud.org_set_reach", { reach = reach }):after(function(s: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		M.take(s, req_org)
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local now_status = M.now:peek().status
		if now_status then
			local restored = table.clone(now_status) :: any
			restored.reach = before
			patch { status = restored, reach_failure = err_word(e) }
		else
			patch { reach_failure = err_word(e) }
		end
	end)
end

function M.usage(from: string, to: string): any
	return ui.call("cloud.org_usage", { from = from, to = to })
end

function M.branches(repo: string, default: string?): any
	return ui.call("cloud.org_branches", { repo = repo, default = default })
end

function M.load_member_usage(month: string?)
	local req_org, req_gen, req_seq = capture("member_usage")
	if not req_org then
		return
	end
	if M.now:peek().member_usage_phase == "unknown" or M.now:peek().member_usage_phase == "failed" then
		patch { member_usage_phase = "loading", member_usage_failure = nil :: any }
	end
	ui.call("cloud.org_member_usage", if month then { month = month } else nil):after(function(summary: any)
		if not same_scope("member_usage", req_org, req_gen, req_seq) then
			return
		end
		patch {
			member_usage_phase = "ready",
			member_usage = summary,
			member_usage_failure = nil :: any,
		}
	end, function(e: any)
		if not same_scope("member_usage", req_org, req_gen, req_seq) then
			return
		end
		patch {
			member_usage_phase = if M.now:peek().member_usage then "ready" else "failed",
			member_usage_failure = err_word(e),
		}
	end)
end

function M.set_member_cap(user_id: string, cap: number?, done: ((ok: boolean, word: string?) -> ())?)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale")
		end
		return
	end
	ui.call("cloud.org_set_member_cap", { user_id = user_id, monthly_credit_cap = cap }):after(function(summary: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		patch {
			member_usage_phase = "ready",
			member_usage = summary,
			member_usage_failure = nil :: any,
		}
		if done then
			done(true, nil)
		end
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		toast.show {
			title = locale.s("account.org_cloud.cap_update_failed"),
			body = M.error_text(word),
			tone = "danger",
		}
		if done then
			done(false, word)
		end
	end)
end

function M.ask_billing_status(): any
	return ui.call("cloud.org_billing_status", nil)
end

function M.load_billing()
	local req_org, req_gen, req_seq = capture("billing")
	if not req_org then
		return
	end
	if M.now:peek().billing_phase == "unknown" or M.now:peek().billing_phase == "failed" then
		patch { billing_phase = "loading", billing_failure = nil :: any }
	end
	M.ask_billing_status():after(function(status: any)
		if not same_scope("billing", req_org, req_gen, req_seq) then
			return
		end
		patch {
			billing_phase = "ready",
			billing = status,
			billing_failure = nil :: any,
		}
	end, function(e: any)
		if not same_scope("billing", req_org, req_gen, req_seq) then
			return
		end
		patch {
			billing_phase = if M.now:peek().billing then "ready" else "failed",
			billing_failure = err_word(e),
		}
	end)
end

function M.billing_subscribe(plan: string): any
	return ui.call("cloud.org_billing_checkout", { kind = "subscription", plan = plan })
end

function M.billing_buy(packs: number): any
	return ui.call("cloud.org_billing_checkout", { kind = "credits", packs = packs })
end

function M.billing_manage(): any
	return ui.call("cloud.org_billing_portal", nil)
end

function M.clear()
	org_gen += 1
	for k in seqs do
		seqs[k] += 1
	end
	sessions_reading = false
	sessions_read_at = -READ_GAP_MS
	M.now:set(initial_now())
	M.sessions:set({})
	M.sessions_fetched_at:set(0)
end

return M
