local M = {}

export type State = "restoring" | "signed_out" | "waiting" | "signed_in"
export type Failure = "cancelled" | "denied" | "timed_out" | "offline" | "expired" | "failed"
export type User = { id: string, email: string, first_name: string? }
export type Account = {
	state: State,
	user: User?,
	failure: Failure?,
	env: string,
	is_native: boolean?,
	active_edge: string?,
	organization_id: string?,
	organization_name: string?,
}

M.account = ui.shared("account", { state = "signed_out", env = "none" } :: Account)
M.shared_org_name = ui.shared("account.org_name", nil :: string?)

M.state = ui.computed(function(): State
	return (M.account:get() :: Account).state
end)
M.user = ui.computed(function(): User?
	return (M.account:get() :: Account).user
end)
M.failure = ui.computed(function(): Failure?
	return (M.account:get() :: Account).failure
end)
M.signed_in = ui.computed(function(): boolean
	return M.state:get() == "signed_in"
end)
M.env = ui.computed(function(): string
	return (M.account:get() :: Account).env
end)
M.is_native = ui.computed(function(): boolean
	local a = M.account:get() :: any
	if type(a) ~= "table" then
		return false
	end
	if a.is_native == true then
		return true
	end
	return type(a.user) == "table" and type(a.user.id) == "string" and string.sub(a.user.id, 1, 4) == "cid_"
end)
M.active_edge = ui.computed(function(): string?
	local a = M.account:get() :: any
	return if type(a) == "table" and type(a.active_edge) == "string" then a.active_edge else nil
end)

function M.org_id(): string?
	local a = M.account:get() :: any
	if type(a) ~= "table" or a.state ~= "signed_in" then
		return nil
	end
	if type(a.organization_id) == "string" and a.organization_id ~= "" then
		return a.organization_id
	end
	return nil
end

function M.org_name(): string?
	local org = M.org_id()
	if not org then
		return nil
	end
	local a = M.account:get() :: any
	if type(a) == "table" and type(a.organization_name) == "string" and a.organization_name ~= "" then
		return a.organization_name
	end
	local cached = M.shared_org_name:get()
	if type(cached) == "string" and cached ~= "" then
		return cached
	end
	return nil
end

local attempt = 0

export type Kind = "create" | "existing"
function M.sign_in(kind: Kind, done: ((User?, Failure?) -> ())?)
	attempt += 1
	local mine = attempt
	ui.call("account.sign_in", kind):after(function(answer: unknown)
		local account = answer :: Account
		if mine == attempt and done then
			done(account.user, nil)
		end
	end, function(err: any)
		if mine == attempt and done then
			done(nil, err.message :: Failure)
		end
	end)
end

function M.cancel()
	attempt += 1
	ui.invoke("account.cancel")
end

function M.sign_out(done: (() -> ())?)
	attempt += 1
	ui.call("account.sign_out"):after(function()
		if done then
			done()
		end
	end, function() end)
end

local SAYS: { [string]: string } = {
	cancelled = "account.auth.says.cancelled",
	denied = "account.auth.says.denied",
	timed_out = "account.auth.says.timed_out",
	offline = "account.auth.says.offline",
	expired = "account.auth.says.expired",
	failed = "account.auth.says.failed",
}

function M.says(failure: string?): string?
	return if failure then ui.t(SAYS[failure] or SAYS.failed):get() else nil
end

return M
