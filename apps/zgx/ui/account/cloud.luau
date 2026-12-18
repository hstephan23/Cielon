local auth = require("@account/auth")
local locale = require("@ds/locale")
local toast = require("@ds/toast")

local M = {}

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
}
export type Machine = { id: string, name: string?, vcpu: number, memory_gb: number, disk_gb: number, rate: number }
export type Disk = { used: number, capacity: number, level: string }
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
	disk: Disk?,
	wake_blocked: { reason: string?, needed: number? }?,
	expires: number?,
	restored: number?,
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
export type Now = {
	phase: string,
	status: Status?,
	repos: { Repo }?,
	repos_loading: boolean,
	repos_failure: string?,
	failure: string?,
	machine_failure: string?,
	reach_failure: string?,
}

M.now = ui.state("account_cloud", { phase = "unknown", repos_loading = false } :: Now)
do
	local was = M.now:peek()
	if was.phase == "loading" or was.repos_loading then
		local next = table.clone(was) :: any
		next.phase = if was.status then "ready" else "unknown"
		next.repos_loading = false
		M.now:set(next)
	end
end

local function patch(fields: { [string]: any })
	local next = table.clone(M.now:peek()) :: any
	for k, v in fields do
		next[k] = v
	end
	M.now:set(next)
end

M.sessions = ui.state("account_cloud_sessions", {} :: { Session })
M.sessions_fetched_at = ui.state("account_cloud_sessions_fetched_at", 0)
local org_sessions = ui.state("account_org_cloud_sessions", {} :: { Session })
local org_sessions_fetched_at = ui.state("account_org_cloud_sessions_fetched_at", 0)
M.wakes = ui.state("account_cloud_wakes", {} :: { [string]: { busy: boolean?, failure: string? } })
do
	local was = M.wakes:peek()
	if next(was) ~= nil then
		local next_wakes = {}
		for chat, w in was do
			if w.failure then
				next_wakes[chat] = { failure = w.failure }
			end
		end
		M.wakes:set(next_wakes)
	end
end

function M.is_on(s: Status?): boolean
	return s ~= nil and s.available and s.device ~= nil and s.state ~= "off" and s.state ~= "deleting"
end

function M.offered(): boolean
	local s = M.now:get().status
	return auth.state:get() == "signed_in" and s ~= nil and s.available
end

function M.on(): boolean
	return M.offered() and M.is_on(M.now:get().status)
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

function M.take(s: Status)
	local was_on = M.is_on(M.now:peek().status)
	patch { phase = "ready", status = s, failure = nil :: any }
	if M.is_on(s) then
		if not was_on or M.now:peek().repos == nil then
			M.load_repos()
		end
	elseif M.now:peek().repos ~= nil then
		patch { repos = nil :: any }
	end
end

local load_seq = 0
local repos_seq = 0

function M.load()
	load_seq += 1
	local seq = load_seq
	if M.now:peek().phase == "unknown" or M.now:peek().phase == "failed" then
		patch { phase = "loading" }
	end
	ui.call("cloud.status", nil):after(function(s: any)
		if seq ~= load_seq then
			return
		end
		M.take(s)
	end, function(e: any)
		if seq ~= load_seq then
			return
		end
		if M.now:peek().status then
			patch { failure = e.message }
		else
			patch { phase = "failed", failure = e.message }
		end
	end)
end

function M.load_repos(done: (() -> ())?)
	repos_seq += 1
	local seq = repos_seq
	patch { repos_loading = true }
	ui.call("cloud.repos", nil):after(function(list: any)
		if seq ~= repos_seq then
			return
		end
		patch { repos = list or {}, repos_loading = false, repos_failure = nil :: any }
		if done then
			done()
		end
	end, function(e: any)
		if seq ~= repos_seq then
			return
		end
		local word = if type(e) == "table" and type(e.message) == "string" then e.message else "failed"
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

function M.ask_sessions(): any
	return ui.call("cloud.sessions", nil)
end
function M.ask_wake(args: { [string]: any }): any
	return ui.call("cloud.wake", args)
end
function M.ask_speculative_wake(args: { [string]: any }): any
	return ui.call("cloud.speculative_wake", args)
end
function M.ask_sleep(args: { [string]: any }): any
	return ui.call("cloud.sleep", args)
end
function M.ask_retry(args: { [string]: any }): any
	return ui.call("cloud.retry", args)
end
function M.ask_set_machine(machine: string): any
	return ui.call("cloud.set_machine", { machine = machine })
end
function M.ask_set_reach(reach: string): any
	return ui.call("cloud.set_reach", { reach = reach })
end
function M.ask_set_session_reach(chat: string, reach: string, scope: string?): any
	return ui.call("cloud.set_session_reach", { chat = chat, reach = reach, scope = scope })
end

function M.reach(): string?
	local s = M.now:get().status
	return s and s.reach
end

function M.machines(): { Machine }
	local s = M.now:get().status
	return (s and s.machines) or {}
end

function M.machine(): string?
	local s = M.now:get().status
	return s and s.machine
end

function M.is_org_device(device: string?): boolean
	return device ~= nil and string.sub(device, 1, 10) == "org-cloud-"
end

function M.on_device(device: string?): boolean
	return device ~= nil and (string.sub(device, 1, 6) == "cloud-" or M.is_org_device(device))
end

local function find_in_sessions(list: { Session }, chat: string?, device: string?): Session?
	if chat then
		for _, s in list do
			if s.chat == chat then
				return s
			end
		end
	end
	if device then
		for _, s in list do
			if s.device == device then
				return s
			end
		end
	end
	return nil
end

function M.session_for(chat: string?, device: string?): Session?
	return find_in_sessions(M.sessions:get(), chat, device) or find_in_sessions(org_sessions:get(), chat, device)
end

function M.sessions_fetched_at_for(device: string?): number
	return if M.is_org_device(device) then org_sessions_fetched_at:get() else M.sessions_fetched_at:get()
end

local function scope_for_chat(chat: string): string?
	local s = find_in_sessions(org_sessions:peek(), chat, nil)
	if s then
		return "org"
	end
	local p = find_in_sessions(M.sessions:peek(), chat, nil)
	if p and (M.is_org_device(p.device) or (p :: any).scope == "org") then
		return "org"
	end
	return nil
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
local reading = false
local read_at = -READ_GAP_MS

local SETTLING = { provisioning = true, starting = true, stopping = true, deleting = true }
local SETTLING_EVERY, RESTING_EVERY = 3000, 60000
local function holds(s: Session): boolean
	return SETTLING[s.state] == true or s.stage == "updating" or s.stage == "slow"
end

local WATCH = 60
local held_at = -math.huge
local sends_seen: { [string]: boolean } = {}
local WATCH_TICK = ui.state("account_cloud_watch", 0)

local function note_holding(list: { Session })
	for _, s in list do
		if holds(s) then
			held_at = os.time()
			return
		end
	end
end

function M.load_sessions(force: boolean?)
	if reading or (not force and ui.now() - read_at < READ_GAP_MS) then
		return
	end
	reading, read_at = true, ui.now()
	M.ask_sessions():after(function(list: any)
		reading = false
		local next_list = list or {}
		note_holding(next_list)
		M.sessions_fetched_at:set(os.time())
		if not same(M.sessions:peek(), next_list) then
			M.sessions:set(next_list)
		end
	end, function()
		reading = false
	end)
end

local function take_session(s: Session)
	note_holding({ s })
	local is_org = M.is_org_device(s.device) or (s :: any).scope == "org" or find_in_sessions(org_sessions:peek(), s.chat, nil) ~= nil
	local target_state = if is_org then org_sessions else M.sessions
	local fetched_state = if is_org then org_sessions_fetched_at else M.sessions_fetched_at
	fetched_state:set(os.time())
	local list = table.clone(target_state:peek())
	for i, was in list do
		if was.chat == s.chat then
			list[i] = s
			target_state:set(list)
			return
		end
	end
	if not is_org then
		table.insert(list, s)
		target_state:set(list)
	end
end

function M.sending(id: string)
	if sends_seen[id] then
		return
	end
	sends_seen[id] = true
	held_at = math.max(held_at, os.time())
	ui.after(0, function()
		WATCH_TICK:set(WATCH_TICK:peek() + 1)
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
		if not on() then
			return
		end
		if M.now:peek().status == nil then
			M.load()
		end
		M.load_sessions()
		WATCH_TICK:get()
		local close = settling:get()
		local left = held_at + WATCH - os.time()
		if not close and left >= 0 then
			close = true
			ui.after(left * 1000 + 100, function()
				WATCH_TICK:set(WATCH_TICK:peek() + 1)
			end)
		end
		ui.every(if close then SETTLING_EVERY else RESTING_EVERY, function()
			M.load_sessions()
		end)
	end)
end

function M.wake_state(chat: string?): { busy: boolean?, failure: string? }
	return (chat and M.wakes:get()[chat]) or {}
end

local function set_wake(chat: string, w: { busy: boolean?, failure: string? }?)
	M.wakes:set_key(chat, w :: any)
end

function M.clear_failure(chat: string)
	if M.wakes:peek()[chat] then
		set_wake(chat, nil)
	end
end

local function word_of(e: any): string
	return if type(e) == "table" and type(e.message) == "string" then e.message else "failed"
end

local function act(chat: string, ask: () -> any)
	set_wake(chat, { busy = true })
	ask():after(function(s: any)
		set_wake(chat, nil)
		if s then
			take_session(s)
		end
		M.load_sessions(true)
	end, function(e: any)
		set_wake(chat, { failure = word_of(e) })
		M.load_sessions(true)
	end)
end

local function is_busy(chat: string): boolean
	local w = M.wakes:peek()[chat]
	return w ~= nil and w.busy == true
end

function M.wake(chat: string, machine: string?)
	if not is_busy(chat) then
		act(chat, function(): any
			return M.ask_wake({ chat = chat, machine = machine, scope = scope_for_chat(chat) })
		end)
	end
end

local SPECULATIVE_COOLDOWN_MS = 30000
local speculative_at: { [string]: number } = {}

-- Pre-warm a sleeping Cloud session while the user is composing a follow-up prompt
-- so the VM finishes resuming before they press Enter. Strictly guarded by state,
-- wake_blocked, credits, and a per-chat cooldown; failures stay silent.
function M.speculative_wake(chat: string?)
	if not chat or chat == "" or is_busy(chat) then
		return
	end
	local s = find_in_sessions(M.sessions:peek(), chat, nil) or find_in_sessions(org_sessions:peek(), chat, nil)
	if not s or s.state ~= "sleeping" or s.wake_blocked ~= nil then
		return
	end
	local scope = scope_for_chat(chat)
	if scope == nil then
		local status = M.now:peek().status
		if status and status.credits ~= nil and status.credits <= 0 then
			return
		end
	end
	local now = ui.now()
	if now - (speculative_at[chat] or -math.huge) < SPECULATIVE_COOLDOWN_MS then
		return
	end
	speculative_at[chat] = now
	M.ask_speculative_wake({ chat = chat, scope = scope }):after(function(updated: any)
		if updated then
			take_session(updated)
			M.load_sessions(true)
		end
	end, function() end)
end

function M.fresh(chat: string, machine: string?)
	if not is_busy(chat) then
		act(chat, function(): any
			return M.ask_retry({ chat = chat, machine = machine, scope = scope_for_chat(chat) })
		end)
	end
end

function M.resize(chat: string, machine: string)
	if is_busy(chat) then
		return
	end
	set_wake(chat, { busy = true })
	M.ask_sleep({ chat = chat, scope = scope_for_chat(chat) }):after(function()
		set_wake(chat, nil)
		M.wake(chat, machine)
	end, function(e: any)
		set_wake(chat, { failure = word_of(e) })
	end)
end

function M.set_machine(id: string)
	local status = M.now:peek().status
	if not status or status.machine == id then
		return
	end
	local was = status.machine
	local shown = table.clone(status) :: any
	shown.machine = id
	patch { status = shown, machine_failure = nil :: any }
	M.ask_set_machine(id):after(function(s: any)
		if s then
			M.take(s)
		end
	end, function(e: any)
		local back = table.clone(M.now:peek().status or status) :: any
		back.machine = was
		patch { status = back, machine_failure = word_of(e) }
	end)
end

function M.set_reach(reach: string)
	local status = M.now:peek().status
	if not status or status.reach == nil or status.reach == reach then
		return
	end
	local was = status.reach
	local shown = table.clone(status) :: any
	shown.reach = reach
	patch { status = shown, reach_failure = nil :: any }
	M.ask_set_reach(reach):after(function(s: any)
		if s then
			M.take(s)
		end
	end, function(e: any)
		local back = table.clone(M.now:peek().status or status) :: any
		back.reach = was
		patch { status = back, reach_failure = word_of(e) }
	end)
end

function M.set_session_reach(chat: string, reach: string)
	local s = M.session_for(chat, nil)
	if not s or s.reach == reach then
		return
	end
	local was = s.reach
	local scope = scope_for_chat(chat)
	local shown = table.clone(s) :: any
	shown.reach = reach
	take_session(shown)
	M.ask_set_session_reach(chat, reach, scope):after(function(answer: any)
		if answer then
			take_session(answer)
		end
	end, function(e: any)
		local now = M.session_for(chat, nil)
		if now then
			local back = table.clone(now) :: any
			back.reach = was
			take_session(back)
		end
		toast.show {
			title = locale.s("account.cloud.reach_not_changed"),
			body = if word_of(e) ~= "failed" then word_of(e) else nil,
			tone = "danger",
		}
		M.load_sessions(true)
	end)
end

function M.usage(from: string, to: string): any
	return ui.call("cloud.usage", { from = from, to = to })
end

function M.branches(repo: string, default: string?): any
	return ui.call("cloud.branches", { repo = repo, default = default })
end

function M.device(): string?
	local s = M.now:get().status
	return if M.on() and s then s.device else nil
end

function M.forget()
	load_seq += 1
	repos_seq += 1
	M.now:set { phase = "unknown", repos_loading = false }
	M.sessions:set({})
	M.sessions_fetched_at:set(0)
	M.wakes:set({})
end

function M.clear()
	M.forget()
end

return M
