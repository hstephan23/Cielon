local auth = require("@account/auth")
local cloud = require("@account/cloud")
local org_cloud = require("@account/org_cloud")
local org_vault = require("@account/org_vault")
local billing = require("@account/billing")
local github = require("@account/github")

local calls = ui.state("cloud_stub_calls", {} :: { string })
local Held = require("@app/screens/chat/held")
Held.all:set({})
local function log(entry: string)
	calls:push(entry)
end

local offered = ui.state("cloud_stub_offered", false)
local connected = ui.state("cloud_stub_github", true)
local logins = ui.state("cloud_stub_logins", {
	{ slot = "a1", login = "octo-example", status = "connected" },
} :: { github.Account })
local old_host = ui.state("cloud_stub_old_host", false)
local approves_as = ui.state("cloud_stub_approves_as", "home-example")
local fail = ui.state("cloud_stub_fail", false)

local function settled(value: any, word: string?): any
	local p = { done = true }
	function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
		if word then
			if bad then
				bad({ message = word })
			end
		elseif ok then
			ok(value)
		end
	end
	return p
end
local function answer(value: any): any
	if fail:peek() then
		fail:set(false)
		return settled(nil, "failed")
	end
	return settled(value)
end

local MACHINES: { cloud.Machine } = {
	{ id = "small", name = "Small", vcpu = 1, memory_gb = 2, disk_gb = 20, rate = 0.5 },
	{ id = "default", name = "Standard", vcpu = 2, memory_gb = 4, disk_gb = 50, rate = 1 },
	{ id = "large", name = "Large", vcpu = 4, memory_gb = 16, disk_gb = 111, rate = 2 },
	{ id = "xlarge", name = "Extra large", vcpu = 8, memory_gb = 32, disk_gb = 400, rate = 5.56 },
}
local old_edge = ui.state("cloud_stub_old_edge", false)
local chosen_machine = ui.state("cloud_stub_machine", "default")
local refuse_wake = ui.state("cloud_stub_refuse_wake", false)
local refuse_machine = ui.state("cloud_stub_refuse_machine", false)
local chosen_reach = ui.state("cloud_stub_reach", "devices")
local refuse_reach = ui.state("cloud_stub_refuse_reach", false)
local session_now = ui.state("cloud_stub_session", nil :: any)

local DEVICE = "cloud-account-1"
local state = "ready"
local function status(): cloud.Status
	if not offered:peek() then
		return { state = "off", available = false }
	end
	return {
		state = state,
		available = true,
		device = if state == "off" then nil else DEVICE,
		credits = 44095,
		awake = 0,
		max_awake = 5,
		machines = if old_edge:peek() then nil else MACHINES,
		machine = if old_edge:peek() then nil else chosen_machine:peek(),
		reach = if old_edge:peek() then nil else chosen_reach:peek(),
	}
end

local REPOS: { cloud.Repo } = {
	{ name = "acme/atlas", private = true, branch = "main", clone_url = "https://github.com/acme/atlas.git", pushed = 3000 },
	{ name = "acme/site", private = false, branch = "main", clone_url = "https://github.com/acme/site.git", pushed = 2000 },
	{ name = "octo/tools", private = false, branch = "trunk", clone_url = "https://github.com/octo/tools.git", pushed = 2500 },
}
local HOME_REPO: cloud.Repo = { name = "home/blog", private = true, branch = "main", clone_url = "https://github.com/home/blog.git", pushed = 3500, account = "home-example", accounts = { "home-example" }, installation = 200 }
local function with_logins(list: { cloud.Repo }): { cloud.Repo }
	local has_home = false
	local out = {}
	for _, a in logins:peek() do
		has_home = has_home or (a.login == "home-example" and a.status == "connected")
	end
	for _, r in list do
		local repo = table.clone(r)
		repo.installation = 100
		repo.account = "octo-example"
		repo.accounts = { "octo-example" }
		if has_home and r.name == "acme/site" then
			repo.account = "home-example"
			repo.accounts = { "home-example", "octo-example" }
		end
		table.insert(out, repo)
	end
	if has_home then
		table.insert(out, HOME_REPO)
	end
	return out
end
local repos_next = ui.state("cloud_stub_repos_next", "ok")

local c = cloud :: any
c.load = function()
	log("cloud.status")
	local r = answer(status())
	r:after(function(s: any)
		cloud.take(s)
	end, function(e: any)
		cloud.now:set { phase = "failed", repos_loading = false, failure = e.message }
	end)
end
c.load_repos = function(done: (() -> ())?)
	log("cloud.repos")
	local now = table.clone(cloud.now:peek()) :: any
	now.repos_loading = false
	now.repos_failure = nil
	if not connected:peek() then
		now.repos, now.repos_failure = {}, "github_not_connected"
	elseif repos_next:peek() == "none" then
		now.repos = {}
	elseif repos_next:peek() == "fail" then
		now.repos, now.repos_failure = nil, "failed"
	else
		now.repos = if old_host:peek() then table.clone(REPOS) else with_logins(REPOS)
	end
	cloud.now:set(now)
	if done then
		done()
	end
end
c.usage = function(from: string, to: string): any
	log(`cloud.usage:{from}:{to}`)
	local days = {}
	for i = 1, 30 do
		local credits = if i == 17 then 604 elseif i == 19 then 786 elseif i == 20 then 115 else 0
		table.insert(days, { day = string.format("2026-10-%02d", i), credits = credits })
	end
	return answer { days = days, credits = 1505, balance = 44095, available = true }
end
c.ask_sessions = function(): any
	log("cloud.sessions")
	return answer(if session_now:peek() then { session_now:peek() } else {})
end
c.ask_wake = function(args: any): any
	log(`cloud.wake:{args.chat}:{args.machine or "-"}`)
	if refuse_wake:peek() then
		refuse_wake:set(false)
		return settled(nil, "disk_too_small")
	end
	if fail:peek() then
		return answer(nil)
	end
	local s = table.clone(session_now:peek() or {})
	if s.state == "data_expired" then
		return settled(nil, "This machine's files were deleted after it slept for too long.")
	elseif s.state == "ready" and args.machine and args.machine ~= s.machine then
		return settled(nil, "A machine changes size while it sleeps. Put it to sleep first.")
	end
	s.state, s.wake_blocked, s.machine = "starting", nil, args.machine or s.machine
	session_now:set(s)
	return answer(s)
end
c.ask_sleep = function(args: any): any
	log(`cloud.sleep:{args.chat}`)
	if fail:peek() then
		return answer(nil)
	end
	local s = table.clone(session_now:peek() or {})
	s.state = "stopping"
	session_now:set(s)
	return answer(s)
end
c.ask_retry = function(args: any): any
	log(`cloud.retry:{args.chat}:{args.machine or "-"}`)
	if fail:peek() then
		return answer(nil)
	end
	local s = table.clone(session_now:peek() or {})
	s.state, s.machine = "provisioning", args.machine or s.machine
	session_now:set(s)
	return answer(s)
end
c.ask_set_machine = function(machine: string): any
	log(`cloud.set_machine:{machine}`)
	if refuse_machine:peek() then
		return settled(nil, "failed")
	end
	chosen_machine:set(machine)
	return answer(status())
end
c.ask_set_reach = function(reach: string): any
	log(`cloud.set_reach:{reach}`)
	if refuse_reach:peek() then
		return settled(nil, "failed")
	end
	chosen_reach:set(reach)
	return answer(status())
end
c.ask_set_session_reach = function(chat: string, reach: string): any
	log(`cloud.set_session_reach:{chat}:{reach}`)
	if refuse_reach:peek() then
		return settled(nil, "failed")
	end
	local s = table.clone(session_now:peek() or {})
	s.reach = reach
	session_now:set(s)
	return answer(s)
end
c.branches = function(repo: string, default: string?): any
	log(`cloud.branches:{repo}`)
	return answer {
		{ name = default or "main", current = true },
		{ name = "release/3.0", current = false },
	}
end

local plans: { billing.Plan } = {
	{ id = "base", name = "Base", price_cents = 2000, monthly_credits = 45000 },
	{ id = "pro", name = "Pro", price_cents = 5000, monthly_credits = 112500 },
	{ id = "max", name = "Max", price_cents = 20000, monthly_credits = 450000 },
}
local extra = 0
local function billing_status(): billing.Status
	return {
		available = true,
		plan = {
			id = "base",
			name = "Base",
			price_cents = 2000,
			monthly_credits = 45000,
			status = "active",
			period_end = 1795608000,
			cancel_at_period_end = false,
		},
		credits = { monthly = 44099, monthly_total = 45000, monthly_ends = 1795608000, extra = extra, total = 44099 + extra },
		plans = plans,
		pack = { price_cents = 1000, credits = 12000 },
		has_customer = true,
	}
end

local b = billing :: any
b.status = function(): any
	log("billing.status")
	return answer(billing_status())
end
b.subscribe = function(plan: string): any
	log(`billing.subscribe:{plan}`)
	return answer(true)
end
b.buy = function(packs: number): any
	log(`billing.buy:{packs}`)
	return answer(true)
end
b.manage = function(): any
	log("billing.portal")
	return answer(true)
end

local function publish_github()
	if connected:peek() then
		github.now:set({
			phase = "connected",
			account = "octo-example",
			accounts = if old_host:peek() then {} else logins:peek(),
			repos = { "acme/atlas", "acme/site", "octo/tools" },
		} :: any)
	else
		github.now:set({ phase = "idle", repos = {}, accounts = {} } :: any)
	end
end
local g = github :: any
g.load = function()
	log("github.load")
	publish_github()
end
g.connect = function()
	log("github.connect")
	github.now:set({ phase = "waiting", code = "WDJB-MJHT", repos = {}, accounts = if old_host:peek() then {} else logins:peek() } :: any)
end
g.cancel = function()
	log("github.cancel")
	publish_github()
end
g.open = function()
	log("github.open")
end
g.choose = function()
	log("github.choose")
end
g.disconnect = function()
	log("github.disconnect")
	connected:set(false)
	publish_github()
end
g.forget = function(account: github.Account)
	log(`github.forget:{account.slot or "all"}`)
	if not account.slot then
		g.disconnect()
		return
	end
	local left = {}
	for _, a in logins:peek() do
		if a.slot ~= account.slot then
			table.insert(left, a)
		end
	end
	logins:set(left)
	publish_github()
end

ui.command {
	id = "cloud_stub.offer",
	title = "The account has Cloud",
	run = function()
		offered:set(true)
		state = "ready"
		if auth.state:peek() ~= "signed_in" then
			auth.account:set({ state = "signed_in", env = "staging", user = { id = "user_ada", email = "ada@example.net", first_name = "Ada" } } :: any)
		end
		cloud.load()
		publish_github()
	end,
}
ui.command {
	id = "cloud_stub.no_repos",
	title = "GitHub connected, no repositories chosen for Cloud",
	run = function()
		repos_next:set("none")
	end,
}
ui.command {
	id = "cloud_stub.repos_fail",
	title = "The next repositories read fails",
	run = function()
		repos_next:set("fail")
	end,
}
ui.command {
	id = "cloud_stub.reload",
	title = "Cloud's status read again (as turning off is followed)",
	run = function()
		cloud.load()
	end,
}
ui.command {
	id = "cloud_stub.last_7_days",
	title = "Usage over the last 7 days",
	run = function()
		require("@app/screens/settings/cloud").range:set("7d")
	end,
}
ui.command {
	id = "cloud_stub.no_github",
	title = "GitHub isn't connected for Cloud",
	run = function()
		connected:set(false)
		publish_github()
		cloud.load_repos()
	end,
}
ui.command {
	id = "cloud_stub.two_logins",
	title = "A second GitHub login",
	run = function()
		local list = table.clone(logins:peek())
		table.insert(list, { slot = "a2", login = "home-example", status = "connected" })
		logins:set(list)
		publish_github()
		cloud.load_repos()
	end,
}
ui.command {
	id = "cloud_stub.login_dead",
	title = "The second GitHub login needs reconnecting",
	run = function()
		local list = {}
		for _, a in logins:peek() do
			local copy = table.clone(a)
			if copy.slot == "a2" then
				copy.status = "needs_reconnect"
			end
			table.insert(list, copy)
		end
		logins:set(list)
		publish_github()
	end,
}
ui.command {
	id = "cloud_stub.already_connected",
	title = "The next approval is a login already connected",
	run = function()
		approves_as:set("octo-example")
	end,
}
ui.command {
	id = "cloud_stub.approve",
	title = "The code's approved on GitHub",
	run = function()
		local who = approves_as:peek()
		local already = false
		local list = table.clone(logins:peek())
		for _, a in list do
			already = already or a.login == who
		end
		if not already then
			table.insert(list, { slot = "a2", login = who, status = "connected" })
			logins:set(list)
		end
		publish_github()
		if already then
			local now = table.clone(github.now:peek()) :: any
			now.already = who
			github.now:set(now)
		end
		cloud.load_repos()
	end,
}
ui.command {
	id = "cloud_stub.old_host",
	title = "An engine from before several logins",
	run = function()
		old_host:set(true)
		publish_github()
		cloud.load_repos()
	end,
}
ui.command {
	id = "cloud_stub.purchase_lands",
	title = "A purchase on Stripe's page lands",
	run = function()
		extra += 12000
	end,
}
ui.command {
	id = "cloud_stub.old_edge",
	title = "An edge from before machines",
	run = function()
		old_edge:set(true)
		cloud.load()
	end,
}
ui.command {
	id = "cloud_stub.refuse_machine",
	title = "The default size can't be changed",
	run = function()
		refuse_machine:set(true)
	end,
}
ui.command {
	id = "cloud_stub.clear_held",
	title = "Nothing's held back",
	run = function()
		Held.all:set({})
	end,
}
local function age_held(days: number)
	local all = {}
	for chat, list in Held.all:peek() do
		local aged = {}
		for _, e in list do
			local x = table.clone(e)
			x.at -= days * 86400
			table.insert(aged, x)
		end
		all[chat] = aged
	end
	Held.all:set(all)
end
ui.command {
	id = "cloud_stub.age_held",
	title = "What's held was written two days ago",
	run = function()
		age_held(2)
	end,
}
ui.command {
	id = "cloud_stub.age_held_ten_days",
	title = "What's held was written ten days ago",
	run = function()
		age_held(10)
	end,
}
ui.command {
	id = "cloud_stub.refuse_wake",
	title = "The next wake is refused as too small",
	run = function()
		refuse_wake:set(true)
	end,
}
local chat_id, device_id = "s2", "cloud-s2"
local RESTORED_AT = os.time() - 3600
local function session_of(fields: { [string]: any }): any
	local s: { [string]: any } = {
		chat = chat_id,
		device = device_id,
		state = "sleeping",
		space = "atlas",
		repo = "acme/atlas",
		machine = "default",
		reach = "devices",
	}
	for k, v in fields do
		s[k] = v
	end
	return s
end
local CASES: { [string]: () -> any } = {
	sleeping = function() return session_of {} end,
	waking = function() return session_of { state = "starting" } end,
	staged = function() return session_of { state = "starting", stage = "clone" } end,
	provisioning = function() return session_of { state = "provisioning" } end,
	ready = function() return session_of { state = "ready", disk = { used = 10, capacity = 50, level = "ok" } } end,
	updating = function() return session_of { state = "ready", stage = "updating", disk = { used = 10, capacity = 50, level = "ok" } } end,
	slow = function() return session_of { state = "starting", stage = "slow" } end,
	restored = function() return session_of { state = "ready", restored = RESTORED_AT, disk = { used = 10, capacity = 50, level = "ok" } } end,
	failed = function() return session_of { state = "error", error = "The provider ran out of machines in this region.", failed_action = "wake" } end,
	blocked = function() return session_of { wake_blocked = { reason = "disk_too_small", needed = 150 } } end,
	blocked_none = function() return session_of { wake_blocked = { reason = "disk_too_small", needed = 900 } } end,
	disk_ok = function() return session_of { state = "ready", disk = { used = 30, capacity = 50, level = "ok" } } end,
	disk_warn = function() return session_of { state = "ready", disk = { used = 41.5, capacity = 50, level = "warn" } } end,
	disk_critical = function() return session_of { state = "ready", disk = { used = 48, capacity = 50, level = "critical" } } end,
	disk_critical_asleep = function() return session_of { disk = { used = 48, capacity = 50, level = "critical" } } end,
	disk_warn_xlarge = function() return session_of { state = "ready", machine = "xlarge", disk = { used = 340, capacity = 400, level = "warn" } } end,
	expiring = function() return session_of { expires = os.time() + 3 * 86400 } end,
	expires_later = function() return session_of { expires = os.time() + 30 * 86400 } end,
	expires_today = function() return session_of { expires = os.time() + 3600 } end,
	expired = function() return session_of { state = "data_expired" } end,
	gone = function() return nil end,
}
for name, make in CASES do
	ui.command {
		id = `cloud_stub.session.{name}`,
		title = `The chat's Cloud session: {name}`,
		run = function()
			session_now:set(make())
			cloud.load_sessions(true)
		end,
	}
end
ui.command {
	id = "cloud_stub.fail_next",
	title = "The next Cloud or Billing call fails",
	run = function()
		fail:set(true)
	end,
}

-- Org Cloud & Org Vault stubs (Milestone 4)
local org_available = ui.state("cloud_stub_org_available", false)
local org_enabled = ui.shared("cloud_stub_org_enabled", false)
local org_gen_stub = 0
local ov_gen_stub = 0
local org_is_admin = ui.state("cloud_stub_org_is_admin", true)
local org_machine = ui.state("cloud_stub_org_machine", "default")
local org_reach = ui.state("cloud_stub_org_reach", "devices")
local org_member_credits = ui.state("cloud_stub_org_member_credits", 120)
local org_member_cap = ui.state("cloud_stub_org_member_cap", nil :: number?)
local org_github_connected = ui.state("cloud_stub_org_github", true)
local org_leases_allowed = ui.shared("cloud_stub_org_leases", false)
local org_vault_conns = ui.state("cloud_stub_org_vault_conns", {} :: { [string]: boolean })
local org_vault_devices = ui.state("cloud_stub_org_vault_devices", {} :: { org_vault.Device })
local org_member_caps = ui.state("cloud_stub_org_member_caps", {
	user_ada = 500,
	user_grace = 300,
} :: { [string]: number? })
local org_billing_avail = ui.state("cloud_stub_org_billing_avail", true)
local org_hold_next = ui.state("cloud_stub_org_hold_next", false)
local org_held_callbacks: { { ok: ((any) -> ())?, bad: ((any) -> ())?, value: any, err: string? } } = {}

local function org_answer(value: any, word: string?): any
	if org_hold_next:peek() then
		org_hold_next:set(false)
		local p = { done = false }
		function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
			table.insert(org_held_callbacks, { ok = ok, bad = bad, value = value, err = word })
		end
		return p
	end
	if fail:peek() then
		fail:set(false)
		return settled(nil, "failed")
	end
	return settled(value, word)
end

local function make_org_status(): org_cloud.Status
	local enabled = org_enabled:peek()
	local cap = org_member_cap:peek()
	return {
		state = if enabled then "ready" else "off",
		available = org_available:peek(),
		device = if enabled then "org-cloud-1" else nil,
		credits = 9500,
		awake = if enabled then 1 else 0,
		max_awake = 5,
		machines = MACHINES,
		machine = org_machine:peek(),
		reach = org_reach:peek(),
		scope = "org",
		org_cloud_enabled = enabled,
		is_admin = org_is_admin:peek(),
		member_monthly_credits = org_member_credits:peek(),
		member_monthly_cap = cap,
	}
end

local function make_org_member_usage(): org_cloud.MemberUsageSummary
	local caps = org_member_caps:peek()
	local ada_credits = org_member_credits:peek()
	local ada_cap = org_member_cap:peek() or caps.user_ada
	local grace_cap = caps.user_grace
	return {
		month = "2026-12",
		org_cap = 2000,
		total_credits = ada_credits + 180,
		members = {
			{
				user_id = "user_ada",
				credits = ada_credits,
				seconds = 3600,
				dollars = 3.6,
				sessions = 3,
				cap = ada_cap,
				remaining_cap = if ada_cap then math.max(0, ada_cap - ada_credits) else nil,
				cap_exceeded = ada_cap ~= nil and ada_credits >= ada_cap,
			},
			{
				user_id = "user_grace",
				credits = 180,
				seconds = 1800,
				dollars = 1.8,
				sessions = 2,
				cap = grace_cap,
				remaining_cap = if grace_cap then math.max(0, grace_cap - 180) else nil,
				cap_exceeded = grace_cap ~= nil and 180 >= grace_cap,
			},
		},
	}
end

local function make_org_vault_status(): org_vault.VaultStatus
	local conns: { org_vault.Connection } = {}
	if org_github_connected:peek() then
		table.insert(conns, {
			provider = "github",
			status = "connected",
			account = "acme-org-app",
			updated_at = 1760000000,
		})
	end
	for pid, on in org_vault_conns:peek() do
		if on then
			table.insert(conns, {
				provider = pid,
				status = "connected",
				updated_at = 1760000000,
			})
		end
	end
	return {
		available = org_available:peek(),
		scope = "org",
		allow_local_vault_leases = org_leases_allowed:peek(),
		is_admin = org_is_admin:peek(),
		connections = conns,
		devices = org_vault_devices:peek(),
	}
end

local oc = org_cloud :: any
local oc_patch = function(fields: { [string]: any })
	local next_now = table.clone(org_cloud.now:peek()) :: any
	for k, v in fields do
		next_now[k] = v
	end
	org_cloud.now:set(next_now)
end

local real_oc_clear = org_cloud.clear
oc.clear = function()
	org_gen_stub += 1
	real_oc_clear()
end

oc.load = function()
	local org = org_cloud.active_org()
	if not org then
		oc.clear()
		return
	end
	org_gen_stub += 1
	local gen = org_gen_stub
	log(`cloud.org_status:{org}`)
	oc_patch { phase = "loading", org_id = org, failure = nil }
	org_answer(make_org_status()):after(function(s: any)
		if org_cloud.active_org() ~= org or org_gen_stub ~= gen then
			return
		end
		org_cloud.take(s, org)
	end, function(e: any)
		if org_cloud.active_org() ~= org or org_gen_stub ~= gen then
			return
		end
		oc_patch { phase = "failed", org_id = org, failure = e.message }
	end)
end

oc.enable = function(done: ((boolean, string?) -> ())?)
	local org = org_cloud.active_org()
	log("cloud.org_enable")
	if not org or not org_is_admin:peek() then
		if done then
			done(false, "forbidden")
		end
		return
	end
	org_enabled:set(true)
	local s = make_org_status()
	org_cloud.take(s, org)
	if done then
		done(true, nil)
	end
end

oc.disable = function(done: ((boolean, string?) -> ())?)
	local org = org_cloud.active_org()
	log("cloud.org_delete")
	if not org or not org_is_admin:peek() then
		if done then
			done(false, "forbidden")
		end
		return
	end
	org_enabled:set(false)
	local s = make_org_status()
	org_cloud.take(s, org)
	if done then
		done(true, nil)
	end
end

oc.load_repos = function(done: (() -> ())?)
	log("cloud.org_repos")
	oc_patch { repos_loading = false, repos_failure = nil, repos = if org_github_connected:peek() then with_logins(REPOS) else {} }
	if done then
		done()
	end
end

oc.load_sessions = function()
	log("cloud.org_sessions")
	org_cloud.sessions:set(if org_enabled:peek() then {
		{
			chat = "oc_1",
			device = "org-cloud-1",
			state = "ready",
			space = "atlas",
			repo = "acme/atlas",
			machine = org_machine:peek(),
			reach = org_reach:peek(),
			scope = "org",
			created_by_user_id = "user_ada",
		},
	} else {})
end

oc.set_machine = function(id: string)
	log(`cloud.org_set_machine:{id}`)
	if not org_is_admin:peek() then
		oc_patch { machine_failure = "forbidden" }
		return
	end
	org_machine:set(id)
	org_cloud.take(make_org_status(), org_cloud.active_org())
end

oc.set_reach = function(reach: string)
	log(`cloud.org_set_reach:{reach}`)
	if not org_is_admin:peek() then
		oc_patch { reach_failure = "forbidden" }
		return
	end
	org_reach:set(reach)
	org_cloud.take(make_org_status(), org_cloud.active_org())
end

oc.usage = function(from: string, to: string): any
	log(`cloud.org_usage:{from}:{to}`)
	return org_answer {
		days = { { day = "2026-12-01", credits = 120 }, { day = "2026-12-02", credits = 240 } },
		credits = 360,
		balance = 9500,
		available = true,
	}
end

oc.branches = function(repo: string, default: string?): any
	log(`cloud.org_branches:{repo}`)
	return org_answer {
		{ name = default or "main", current = true },
		{ name = "org/feature", current = false },
	}
end

oc.load_member_usage = function(_month: string?)
	local org = org_cloud.active_org()
	if not org then
		return
	end
	log("cloud.org_member_usage")
	oc_patch { member_usage_phase = "loading" }
	org_answer(make_org_member_usage()):after(function(summary: any)
		if org_cloud.active_org() ~= org then
			return
		end
		oc_patch { member_usage_phase = "ready", member_usage = summary, member_usage_failure = nil }
	end, function(e: any)
		oc_patch { member_usage_phase = "failed", member_usage_failure = e.message }
	end)
end

oc.set_member_cap = function(user_id: string, cap: number?, done: ((boolean, string?) -> ())?)
	log(`cloud.org_set_member_cap:{user_id}:{if cap then tostring(cap) else "clear"}`)
	if not org_is_admin:peek() then
		if done then
			done(false, "forbidden")
		end
		return
	end
	local caps = table.clone(org_member_caps:peek())
	caps[user_id] = cap
	org_member_caps:set(caps)
	if user_id == "user_ada" then
		org_member_cap:set(cap)
	end
	local summary = make_org_member_usage()
	oc_patch { member_usage_phase = "ready", member_usage = summary }
	if org_enabled:peek() then
		org_cloud.take(make_org_status(), org_cloud.active_org())
	end
	if done then
		done(true, nil)
	end
end

oc.ask_billing_status = function(): any
	log("cloud.org_billing_status")
	local bs = billing_status() :: any
	bs.available = org_billing_avail:peek()
	bs.scope = "org"
	bs.is_admin = org_is_admin:peek()
	return org_answer(bs)
end

oc.billing_subscribe = function(plan: string): any
	log(`cloud.org_billing_checkout:sub:{plan}`)
	return org_answer(true)
end

oc.billing_buy = function(packs: number): any
	log(`cloud.org_billing_checkout:credits:{packs}`)
	return org_answer(true)
end

oc.billing_manage = function(): any
	log("cloud.org_billing_portal")
	return org_answer(true)
end

local ov = org_vault :: any
local ov_patch = function(fields: { [string]: any })
	local next_now = table.clone(org_vault.now:peek()) :: any
	for k, v in fields do
		next_now[k] = v
	end
	org_vault.now:set(next_now)
end

local real_ov_clear = org_vault.clear
ov.clear = function()
	ov_gen_stub += 1
	real_ov_clear()
end

ov.load = function()
	local org = org_vault.active_org()
	if not org then
		ov.clear()
		return
	end
	ov_gen_stub += 1
	local gen = ov_gen_stub
	log(`vault.org_status:{org}`)
	ov_patch { phase = "loading", org_id = org, failure = nil }
	org_answer(make_org_vault_status()):after(function(s: any)
		if org_vault.active_org() ~= org or ov_gen_stub ~= gen then
			return
		end
		ov_patch {
			phase = "ready",
			org_id = org,
			status = s,
			failure = nil,
			github_phase = if org_github_connected:peek() then "connected" else "idle",
		}
	end, function(e: any)
		if org_vault.active_org() ~= org or ov_gen_stub ~= gen then
			return
		end
		ov_patch { phase = "failed", org_id = org, failure = e.message }
	end)
end

ov.put_api_key = function(provider: string, _key: string, _base: string?, _name: string?, done: ((boolean, string?) -> ())?)
	log(`vault.org_put_api_key:{provider}`)
	if not org_is_admin:peek() then
		ov_patch { put_busy = false, put_error = "forbidden" }
		if done then
			done(false, "forbidden")
		end
		return
	end
	local conns = table.clone(org_vault_conns:peek())
	conns[provider] = true
	org_vault_conns:set(conns)
	ov_patch { phase = "ready", org_id = org_vault.active_org(), status = make_org_vault_status(), put_busy = false, put_error = nil }
	if done then
		done(true, nil)
	end
end

ov.disconnect = function(provider: string, done: ((boolean, string?) -> ())?)
	log(`vault.org_disconnect:{provider}`)
	if not org_is_admin:peek() then
		if done then
			done(false, "forbidden")
		end
		return
	end
	if provider == "github" then
		org_github_connected:set(false)
	else
		local conns = table.clone(org_vault_conns:peek())
		conns[provider] = nil
		org_vault_conns:set(conns)
	end
	ov_patch {
		phase = "ready",
		org_id = org_vault.active_org(),
		status = make_org_vault_status(),
		github_phase = if org_github_connected:peek() then "connected" else "idle",
	}
	if done then
		done(true, nil)
	end
end

ov.github_connect = function()
	log("vault.org_github_start")
	ov_patch {
		github_phase = "waiting",
		github_flow = { flow_id = "org_flow_1", user_code = "ORG-GH-99", verification_uri = "https://github.com/login/device", interval_secs = 5 },
	}
end

ov.github_cancel = function()
	log("vault.org_github_cancel")
	ov_patch { github_phase = "idle", github_flow = nil }
end

ov.github_open = function()
	log("vault.org_github_open")
end

ov.github_disconnect = function()
	ov.disconnect("github")
end

ov.enroll_device = function(done: ((boolean, string?) -> ())?)
	log("vault.org_enroll_device")
	if not org_leases_allowed:peek() then
		ov_patch { enroll_busy = false, enroll_error = "local_vault_leases_disabled" }
		if done then
			done(false, "local_vault_leases_disabled")
		end
		return
	end
	local devs = table.clone(org_vault_devices:peek())
	table.insert(devs, { device_id = "mac", kind = "local", enrolled_at = os.time() })
	org_vault_devices:set(devs)
	ov_patch { phase = "ready", org_id = org_vault.active_org(), status = make_org_vault_status(), enroll_busy = false, enroll_error = nil }
	if done then
		done(true, nil)
	end
end

ui.command {
	id = "cloud_stub.probe_m4",
	title = "Record device and signed-out helper checks for M4 tests",
	run = function()
		ui.state("cloud_stub_m4_probe", nil :: any):set({
			on_cloud = cloud.on_device("cloud-123"),
			on_org = cloud.on_device("org-cloud-123"),
			on_mac = cloud.on_device("mac"),
			on_nil = cloud.on_device(nil),
			is_org_true = cloud.is_org_device("org-cloud-123"),
			is_org_personal = cloud.is_org_device("cloud-123"),
			is_org_mac = cloud.is_org_device("mac"),
			is_org_nil = cloud.is_org_device(nil),
			signed_out_active_org = org_cloud.active_org(),
			signed_out_offered = org_cloud.offered(),
			signed_out_on = org_cloud.on(),
			signed_out_device = org_cloud.device(),
			signed_out_machine = org_cloud.machine(),
			signed_out_reach = org_cloud.reach(),
			signed_out_org_name = org_cloud.org_name(),
			signed_out_cap_hint = org_cloud.cap_hint(),
			signed_out_err = org_cloud.error_text("forbidden"),
			signed_out_vault_org = org_vault.active_org(),
			signed_out_vault_admin = org_vault.is_admin(),
			signed_out_vault_leases = org_vault.allow_local_leases(),
			signed_out_vault_gh = org_vault.github_account(),
			signed_out_vault_err = org_vault.error_text("local_vault_leases_disabled"),
		})
	end,
}

ui.command {
	id = "cloud_stub.org_offer",
	title = "Org Cloud is offered for the active organization",
	run = function()
		org_available:set(true)
		org_cloud.load()
	end,
}

ui.command {
	id = "cloud_stub.org_enable",
	title = "Org Cloud is offered and enabled",
	run = function()
		org_available:set(true)
		org_enabled:set(true)
		org_cloud.load()
	end,
}

ui.command {
	id = "cloud_stub.org_hold_next",
	title = "Hold the next Org Cloud / Org Vault response",
	run = function()
		org_hold_next:set(true)
	end,
}

ui.command {
	id = "cloud_stub.org_release_held",
	title = "Release held Org Cloud / Org Vault responses",
	run = function()
		local items = org_held_callbacks
		org_held_callbacks = {}
		for _, item in items do
			if item.err then
				if item.bad then
					item.bad({ message = item.err })
				end
			elseif item.ok then
				item.ok(item.value)
			end
		end
	end,
}

return {}
