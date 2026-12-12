local auth = require("@account/auth")
local locale = require("@ds/locale")

local M = {}

export type Connection = {
	provider: string,
	status: string,
	authorized_devices: { string }?,
	account: string?,
	updated_at: number?,
	accounts: number?,
	has_active: boolean?,
}
export type Device = {
	device_id: string,
	kind: string,
	enrolled_at: number?,
	revoked_at: number?,
	parent_id: string?,
}
export type VaultStatus = {
	available: boolean,
	scope: string?,
	allow_local_vault_leases: boolean?,
	is_admin: boolean?,
	github_install_url: string?,
	connections: { Connection },
	devices: { Device },
}
export type GithubFlow = {
	flow_id: string,
	user_code: string,
	verification_uri: string,
	interval_secs: number,
	expires_at: number?,
}
export type Now = {
	phase: "unknown" | "loading" | "ready" | "failed",
	org_id: string?,
	status: VaultStatus?,
	failure: string?,
	github_phase: "idle" | "starting" | "waiting" | "failed" | "connected",
	github_flow: GithubFlow?,
	github_error: string?,
	put_busy: boolean,
	put_error: string?,
	enroll_busy: boolean,
	enroll_error: string?,
}

local function initial_now(): Now
	return {
		phase = "unknown",
		org_id = nil,
		github_phase = "idle",
		put_busy = false,
		enroll_busy = false,
	}
end

M.now = ui.state("account_org_vault", initial_now())

do
	local was = M.now:peek()
	if was.phase == "loading" or was.put_busy or was.enroll_busy or was.github_phase == "starting" or was.github_phase == "waiting" then
		local next_now = table.clone(was) :: any
		next_now.phase = if was.status then "ready" else "unknown"
		next_now.put_busy = false
		next_now.enroll_busy = false
		if was.github_phase == "starting" or was.github_phase == "waiting" then
			next_now.github_phase = "idle"
			next_now.github_flow = nil
		end
		M.now:set(next_now)
	end
end

local org_gen = 0
local seqs = {
	status = 0,
	mutate = 0,
	github = 0,
	enroll = 0,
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

function M.is_admin(): boolean
	local org = M.active_org()
	if not org then
		return false
	end
	local cur = M.now:get()
	if cur.org_id and cur.org_id ~= org then
		return false
	end
	return cur.status ~= nil and cur.status.is_admin == true
end

function M.allow_local_leases(): boolean
	local org = M.active_org()
	if not org then
		return false
	end
	local cur = M.now:get()
	if cur.org_id and cur.org_id ~= org then
		return false
	end
	return cur.status ~= nil and cur.status.allow_local_vault_leases == true
end

function M.connection(provider: string): Connection?
	local org = M.active_org()
	if not org then
		return nil
	end
	local cur = M.now:get()
	if cur.org_id and cur.org_id ~= org then
		return nil
	end
	local s = cur.status
	if not s or not s.connections then
		return nil
	end
	for _, conn in s.connections do
		if conn.provider == provider then
			return conn
		end
	end
	return nil
end

function M.github_connection(): Connection?
	return M.connection("github")
end

function M.github_phase(): "idle" | "starting" | "waiting" | "failed" | "connected"
	if not M.active_org() then
		return "idle"
	end
	local cur = M.now:get()
	local gh = M.github_connection()
	if gh and gh.status == "connected" then
		return "connected"
	end
	if cur.github_phase == "starting" or cur.github_phase == "waiting" or cur.github_phase == "failed" then
		return cur.github_phase
	end
	return "idle"
end

function M.github_account(): string?
	if not M.active_org() then
		return nil
	end
	local gh = M.github_connection()
	return if gh then gh.account else nil
end

local function apply_status(s: VaultStatus, req_org: string)
	local gh_connected = false
	for _, conn in s.connections or {} do
		if conn.provider == "github" and conn.status == "connected" then
			gh_connected = true
			break
		end
	end
	patch {
		phase = "ready",
		org_id = req_org,
		status = s,
		failure = nil :: any,
		put_busy = false,
		enroll_busy = false,
		github_phase = if gh_connected then "connected" elseif M.now:peek().github_phase == "connected" then "idle" else M.now:peek().github_phase,
	}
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
			failure = nil :: any,
			github_phase = "idle",
			github_flow = nil :: any,
			github_error = nil :: any,
		}
	elseif cur.phase == "unknown" or cur.phase == "failed" then
		patch { phase = "loading", org_id = req_org, failure = nil :: any }
	end
	ui.call("vault.org_status", nil):after(function(s: any)
		if not same_scope("status", req_org, req_gen, req_seq) then
			return
		end
		apply_status(s, req_org)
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

function M.put_api_key(
	provider: string,
	key: string,
	base_url: string?,
	name: string?,
	done: ((ok: boolean, word: string?) -> ())?
)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale")
		end
		return
	end
	patch { put_busy = true, put_error = nil :: any }
	ui.call("vault.org_put_api_key", {
		provider = provider,
		key = key,
		base_url = base_url,
		name = name,
	}):after(function(s: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		apply_status(s, req_org)
		if done then
			done(true, nil)
		end
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { put_busy = false, put_error = word }
		if done then
			done(false, word)
		end
	end)
end

function M.disconnect(provider: string, done: ((ok: boolean, word: string?) -> ())?)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale")
		end
		return
	end
	patch { put_busy = true, put_error = nil :: any }
	ui.call("vault.org_disconnect", { provider = provider }):after(function(s: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		apply_status(s, req_org)
		if provider == "github" then
			seqs.github += 1
			patch { github_phase = "idle", github_flow = nil :: any, github_error = nil :: any }
		end
		if done then
			done(true, nil)
		end
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { put_busy = false, put_error = word }
		if done then
			done(false, word)
		end
	end)
end

local function schedule_github_poll(flow_id: string, interval_secs: number, req_org: string, req_gen: number, req_seq: number)
	ui.after(math.max(1, interval_secs) * 1000, function()
		if not same_scope("github", req_org, req_gen, req_seq) then
			return
		end
		ui.call("vault.org_github_poll", { flow_id = flow_id }):after(function(progress: any)
			if not same_scope("github", req_org, req_gen, req_seq) then
				return
			end
			local state = if type(progress) == "table" then progress.state else "pending"
			if state == "connected" then
				patch { github_phase = "connected", github_flow = nil :: any, github_error = nil :: any }
				M.load()
			elseif state == "failed" then
				patch {
					github_phase = "failed",
					github_flow = nil :: any,
					github_error = if type(progress) == "table" then progress.error else "failed",
				}
			else
				schedule_github_poll(flow_id, interval_secs, req_org, req_gen, req_seq)
			end
		end, function(e: any)
			if not same_scope("github", req_org, req_gen, req_seq) then
				return
			end
			patch { github_phase = "failed", github_flow = nil :: any, github_error = err_word(e) }
		end)
	end)
end

function M.github_connect()
	local req_org, req_gen, req_seq = capture("github")
	if not req_org then
		return
	end
	patch { github_phase = "starting", github_flow = nil :: any, github_error = nil :: any }
	ui.call("vault.org_github_start", nil):after(function(flow: any)
		if not same_scope("github", req_org, req_gen, req_seq) then
			return
		end
		patch { github_phase = "waiting", github_flow = flow, github_error = nil :: any }
		if type(flow) == "table" and type(flow.flow_id) == "string" and flow.flow_id ~= "" then
			schedule_github_poll(flow.flow_id, flow.interval_secs or 5, req_org, req_gen, req_seq)
		end
	end, function(e: any)
		if not same_scope("github", req_org, req_gen, req_seq) then
			return
		end
		patch { github_phase = "failed", github_flow = nil :: any, github_error = err_word(e) }
	end)
end

function M.github_cancel()
	seqs.github += 1
	patch { github_phase = "idle", github_flow = nil :: any, github_error = nil :: any }
end

function M.github_open()
	local flow = M.now:peek().github_flow
	if flow and type(flow.verification_uri) == "string" and flow.verification_uri ~= "" then
		ui.invoke("vault.org_github_open", { url = flow.verification_uri })
	end
end

function M.github_disconnect()
	M.disconnect("github")
end

function M.enroll_device(done: ((ok: boolean, word: string?) -> ())?)
	local req_org, req_gen, req_seq = capture("enroll")
	if not req_org then
		if done then
			done(false, "stale")
		end
		return
	end
	patch { enroll_busy = true, enroll_error = nil :: any }
	ui.call("vault.org_enroll_device", nil):after(function(s: any)
		if not same_scope("enroll", req_org, req_gen, req_seq) then
			return
		end
		apply_status(s, req_org)
		if done then
			done(true, nil)
		end
	end, function(e: any)
		if not same_scope("enroll", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { enroll_busy = false, enroll_error = word }
		if done then
			done(false, word)
		end
	end)
end

function M.clear()
	org_gen += 1
	for k in seqs do
		seqs[k] += 1
	end
	M.now:set(initial_now())
end

return M
