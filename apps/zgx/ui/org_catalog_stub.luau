--!strict

local auth = require("@account/auth")
local mcp = require("@account/mcp")
local org_catalog = require("@account/org_catalog")

local M = {}

local calls = ui.state("org_catalog_stub_calls", {} :: { string })
local probe = ui.state("org_catalog_stub_badges", {} :: { [string]: any })

local keys_by_org: { [string]: { org_catalog.OrgSigningKey } } = {
	org_1 = {
		{
			key = "ed25519:ada",
			fingerprint = "aa11 bb22 cc33 dd44",
			label = "Ada Mac",
			added_by = "user_ada",
			created_at = 1700000010,
			revoked_at = nil,
			revoked_by = nil,
		},
		{
			key = "ed25519:old",
			fingerprint = "ee55 ff66 7788 9900",
			label = "Legacy CI Key",
			added_by = "user_ada",
			created_at = 1700000001,
			revoked_at = nil,
			revoked_by = nil,
		},
	},
	org_2 = {
		{
			key = "ed25519:org2",
			fingerprint = "1122 3344 5566 7788",
			label = "Babbage Signing Key",
			added_by = "user_ada",
			created_at = 1700000020,
			revoked_at = nil,
			revoked_by = nil,
		},
	},
}

local items_by_org: { [string]: { org_catalog.OrgCatalogItem } } = {
	org_1 = {
		{
			kind = "plugin",
			id = "focus",
			version = "1.0.0",
			name = "Focus",
			description = "Stay on one task cleanly.",
			sha256 = "sha256:focus",
			r2_key = "org_1/plugin/focus/1.0.0.json",
			signing_key = "ed25519:ada",
			signer_fingerprint = "aa11 bb22 cc33 dd44",
			signer_label = "Ada Mac",
			signer_revoked = false,
			org_verified = true,
			signature = "sig_focus",
			recommended = true,
			auto_load_cloud = true,
			published_by = "user_ada",
			published_at = 1700000100,
		},
		{
			kind = "plugin",
			id = "ping",
			version = "1.0.0",
			name = "Ping",
			description = "Legacy plugin signed by older key.",
			sha256 = "sha256:ping",
			r2_key = "org_1/plugin/ping/1.0.0.json",
			signing_key = "ed25519:old",
			signer_fingerprint = "ee55 ff66 7788 9900",
			signer_label = "Legacy CI Key",
			signer_revoked = false,
			org_verified = true,
			signature = "sig_ping",
			recommended = true,
			auto_load_cloud = false,
			published_by = "user_ada",
			published_at = 1700000090,
		},
		{
			kind = "template",
			id = "airy",
			version = "1.0.0",
			name = "Airy",
			description = "More room between things.",
			sha256 = "sha256:airy",
			r2_key = "org_1/template/airy/1.0.0.json",
			signing_key = "ed25519:ada",
			signer_fingerprint = "aa11 bb22 cc33 dd44",
			signer_label = "Ada Mac",
			signer_revoked = false,
			org_verified = true,
			signature = "sig_airy",
			recommended = true,
			auto_load_cloud = false,
			published_by = "user_ada",
			published_at = 1700000110,
		},
		{
			kind = "theme",
			id = "dracula",
			version = "1.0.0",
			name = "Dracula",
			description = "Warm dark theme for focus.",
			sha256 = "sha256:dracula",
			r2_key = "org_1/theme/dracula/1.0.0.json",
			signing_key = "ed25519:ada",
			signer_fingerprint = "aa11 bb22 cc33 dd44",
			signer_label = "Ada Mac",
			signer_revoked = false,
			org_verified = true,
			signature = "sig_dracula",
			recommended = true,
			auto_load_cloud = false,
			published_by = "user_ada",
			published_at = 1700000120,
		},
		{
			kind = "mcp",
			id = "linear",
			version = "1.0.0",
			name = "Linear",
			description = "Issues and projects MCP preset.",
			sha256 = "sha256:linear",
			r2_key = "org_1/mcp/linear/1.0.0.json",
			signing_key = "ed25519:ada",
			signer_fingerprint = "aa11 bb22 cc33 dd44",
			signer_label = "Ada Mac",
			signer_revoked = false,
			org_verified = true,
			signature = "sig_linear",
			recommended = true,
			auto_load_cloud = true,
			published_by = "user_ada",
			published_at = 1700000130,
		},
	},
	org_2 = {
		{
			kind = "plugin",
			id = "org2-lint",
			version = "2.0.0",
			name = "Babbage Lint",
			description = "Babbage Labs catalog plugin.",
			sha256 = "sha256:org2lint",
			r2_key = "org_2/plugin/org2-lint/2.0.0.json",
			signing_key = "ed25519:org2",
			signer_fingerprint = "1122 3344 5566 7788",
			signer_label = "Babbage Signing Key",
			signer_revoked = false,
			org_verified = true,
			signature = "sig_org2",
			recommended = true,
			auto_load_cloud = false,
			published_by = "user_ada",
			published_at = 1700000200,
		},
	},
}

local next_key_num = 1
local hold_next = false
local held: { { ok: ((any) -> ())?, bad: ((any) -> ())?, finish: () -> any, word: string? } } = {}
local fail_next: { [string]: string? } = {}

local function log(entry: string)
	calls:push(entry)
end

local function clone_list<T>(xs: { T }): { T }
	local out: { T } = {}
	for _, x in xs do
		table.insert(out, if type(x) == "table" then table.clone(x :: any) else x)
	end
	return out
end

local function current_org(arg: any?): string?
	if type(arg) == "table" and type(arg.org_id) == "string" and arg.org_id ~= "" then
		return arg.org_id
	end
	local acc: any = auth.account:peek()
	if type(acc) == "table" and acc.state == "signed_in" and type(acc.organization_id) == "string" and acc.organization_id ~= "" then
		return acc.organization_id
	end
	return nil
end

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

local function maybe_hold(finish: () -> any, word: string?): any
	if hold_next then
		local p = { done = false }
		function p.after(_self: any, ok: ((any) -> ())?, bad: ((any) -> ())?)
			table.insert(held, { ok = ok, bad = bad, finish = finish, word = word })
		end
		return p
	end
	if word then
		return settled(nil, word)
	end
	return settled(finish())
end

local function apply_revoke(org: string, key: string)
	local keys = keys_by_org[org] or {}
	for i, k in keys do
		if k.key == key then
			local copy = table.clone(k)
			copy.revoked_at = 1700001000
			copy.revoked_by = "user_ada"
			keys[i] = copy
		end
	end
	local items = items_by_org[org] or {}
	for i, it in items do
		if it.signing_key == key then
			local copy = table.clone(it)
			copy.signer_revoked = true
			copy.org_verified = false
			items[i] = copy
		end
	end
end

function M.call(action: string, arg: any?): any
	local body: any = arg or {}
	local org = current_org(body)
	local word = fail_next[action]
	fail_next[action] = nil

	if action == "org_catalog.list_keys" then
		log(`org_catalog.list_keys:{org or "none"}`)
		if not org and not word then
			word = "not_in_org"
		end
		return maybe_hold(function()
			return { keys = clone_list(keys_by_org[org :: string] or {}) }
		end, word)
	elseif action == "org_catalog.list" then
		log(`org_catalog.list:{org or "none"}`)
		if not org and not word then
			word = "not_in_org"
		end
		return maybe_hold(function()
			local all = items_by_org[org :: string] or {}
			local want = if type(body.kind) == "string" and body.kind ~= "" then body.kind else nil
			local out: { org_catalog.OrgCatalogItem } = {}
			for _, it in all do
				if not want or it.kind == want then
					table.insert(out, table.clone(it))
				end
			end
			return { items = out }
		end, word)
	elseif action == "org_catalog.add_key" then
		local label = if type(body.label) == "string" and body.label ~= "" then body.label else "Ada's Work Mac"
		log(`org_catalog.add_key:{label}`)
		if not org and not word then
			word = "not_in_org"
		end
		return maybe_hold(function()
			next_key_num += 1
			local new_key: org_catalog.OrgSigningKey = {
				key = `ed25519:dev_{next_key_num}`,
				fingerprint = `99aa bbcc ddee 00{next_key_num}`,
				label = label,
				added_by = "user_ada",
				created_at = 1700002000 + next_key_num,
				revoked_at = nil,
				revoked_by = nil,
			}
			keys_by_org[org :: string] = keys_by_org[org :: string] or {}
			table.insert(keys_by_org[org :: string], 1, new_key)
			return { key = table.clone(new_key) }
		end, word)
	elseif action == "org_catalog.revoke_key" then
		local key = tostring(body.key or "")
		log(`org_catalog.revoke_key:{key}`)
		if not org and not word then
			word = "not_in_org"
		end
		return maybe_hold(function()
			apply_revoke(org :: string, key)
			return { ok = true }
		end, word)
	elseif action == "org_catalog.inspect_file" then
		local path = tostring(body.path or "")
		log(`org_catalog.inspect_file:{path}`)
		return maybe_hold(function()
			return {
				kind = "plugin",
				id = "bundle-helper",
				version = "1.2.0",
				name = "Bundle Helper",
				description = "Loaded from signed file.",
				artifact_base64 = "e30=",
			}
		end, word)
	elseif action == "org_catalog.publish" then
		local kind = tostring(body.kind or "plugin")
		local id = tostring(body.id or "")
		local version = tostring(body.version or "1.0.0")
		log(`org_catalog.publish:{kind}:{id}:{version}`)
		if not org and not word then
			word = "not_in_org"
		end
		return maybe_hold(function()
			items_by_org[org :: string] = items_by_org[org :: string] or {}
			local keys = keys_by_org[org :: string] or {}
			local active_key = keys[1]
			local new_item: org_catalog.OrgCatalogItem = {
				kind = kind :: any,
				id = id,
				version = version,
				name = tostring(body.name or id),
				description = tostring(body.description or ""),
				sha256 = `sha256:{id}:{version}`,
				r2_key = `{org}/{kind}/{id}/{version}.json`,
				signing_key = if active_key then active_key.key else "ed25519:ada",
				signer_fingerprint = if active_key then active_key.fingerprint else "aa11 bb22 cc33 dd44",
				signer_label = if active_key then active_key.label else "Ada Mac",
				signer_revoked = false,
				org_verified = true,
				signature = `sig_{id}`,
				recommended = body.recommended == true,
				auto_load_cloud = body.auto_load_cloud == true,
				published_by = "user_ada",
				published_at = 1700003000,
			}
			local list = items_by_org[org :: string]
			local replaced = false
			for i, existing in list do
				if existing.kind == kind and existing.id == id and existing.version == version then
					list[i] = new_item
					replaced = true
					break
				end
			end
			if not replaced then
				table.insert(list, 1, new_item)
			end
			return { item = table.clone(new_item) }
		end, word)
	elseif action == "org_catalog.update" then
		local kind = tostring(body.kind or "plugin")
		local id = tostring(body.id or "")
		local version = tostring(body.version or "")
		log(`org_catalog.update:{kind}:{id}:{version}`)
		if not org and not word then
			word = "not_in_org"
		end
		return maybe_hold(function()
			local list = items_by_org[org :: string] or {}
			for i, existing in list do
				if existing.kind == kind and existing.id == id and existing.version == version then
					local copy = table.clone(existing)
					if body.recommended ~= nil then
						copy.recommended = body.recommended == true
					end
					if body.auto_load_cloud ~= nil then
						copy.auto_load_cloud = body.auto_load_cloud == true
					end
					if type(body.name) == "string" then
						copy.name = body.name
					end
					if type(body.description) == "string" then
						copy.description = body.description
					end
					list[i] = copy
					return { item = table.clone(copy) }
				end
			end
			return {}
		end, word)
	elseif action == "org_catalog.delete" then
		local kind = tostring(body.kind or "plugin")
		local id = tostring(body.id or "")
		local version = tostring(body.version or "")
		log(`org_catalog.delete:{kind}:{id}:{version}`)
		if not org and not word then
			word = "not_in_org"
		end
		return maybe_hold(function()
			local list = items_by_org[org :: string] or {}
			local kept: { org_catalog.OrgCatalogItem } = {}
			for _, existing in list do
				if not (existing.kind == kind and existing.id == id and existing.version == version) then
					table.insert(kept, existing)
				end
			end
			items_by_org[org :: string] = kept
			return { ok = true }
		end, word)
	elseif action == "org_catalog.install" then
		local kind = tostring(body.kind or "plugin")
		local id = tostring(body.id or "")
		local version = tostring(body.version or "")
		log(`org_catalog.install:{kind}:{id}:{version}`)
		if not org and not word then
			word = "not_in_org"
		end
		local list = if org then (items_by_org[org] or {}) else {}
		local target: org_catalog.OrgCatalogItem? = nil
		for _, it in list do
			if it.kind == kind and it.id == id and it.version == version then
				target = it
				break
			end
		end
		if not word and not target then
			word = "not_found"
		elseif not word and target and target.signer_revoked then
			word = "revoked_signing_key"
		end
		return maybe_hold(function()
			local it = target :: org_catalog.OrgCatalogItem
			if it.kind == "theme" then
				return {
					kind = "theme",
					id = it.id,
					version = it.version,
					requires_consent = false,
					status = "installed",
					org_verified = it.org_verified,
					request_id = nil,
					theme_id = it.id,
				}
			elseif it.kind == "mcp" then
				local cur_mcp_raw: any = mcp.now:peek()
		local cur_mcp = if type(cur_mcp_raw) == "table" then table.clone(cur_mcp_raw) else { loaded = true, servers = {}, requests = {} }
				local reqs = clone_list(cur_mcp.requests or {})
				table.insert(reqs, {
					id = "mcp_req_org_1",
					title = `Install {it.name}`,
					status = "pending",
					createdAt = 1700004000,
					action = "add",
					preset = it.id,
				})
				cur_mcp.loaded = true
				cur_mcp.requests = reqs
				mcp.now:set(cur_mcp)
				return {
					kind = "mcp",
					id = it.id,
					version = it.version,
					requires_consent = true,
					status = "pending",
					org_verified = it.org_verified,
					request_id = "mcp_req_org_1",
					theme_id = nil,
				}
			else
				return {
					kind = it.kind,
					id = it.id,
					version = it.version,
					requires_consent = true,
					status = "pending",
					org_verified = it.org_verified,
					request_id = nil,
					theme_id = nil,
				}
			end
		end, word)
	end

	return settled(nil, "unknown")
end

org_catalog.call = M.call

do
	local orig_mcp_refresh = mcp.refresh
	;(mcp :: any).refresh = function(): any
		if orig_mcp_refresh then
			local ok_r, res_r = pcall(orig_mcp_refresh)
			if ok_r and type(res_r) == "table" and type(res_r.after) == "function" then
				return res_r
			end
		end
		return settled(mcp.now:peek())
	end
end

ui.command {
	id = "org_catalog_stub.sign_in_org",
	title = "Org catalog stub: sign in to org_1",
	run = function()
		auth.shared_org_name:set("Acme")
		auth.account:set({
			state = "signed_in",
			env = "test",
			user = { id = "user_ada", email = "ada@example.net", first_name = "Ada" },
			organization_id = "org_1",
			organization_name = "Acme",
		} :: any)
		org_catalog.load("org_1")
	end,
}

ui.command {
	id = "org_catalog_stub.sign_out",
	title = "Org catalog stub: sign out",
	run = function()
		auth.account:set({ state = "signed_out", env = "test" } :: any)
		auth.shared_org_name:set(nil)
		org_catalog.clear()
	end,
}

ui.command {
	id = "org_catalog_stub.hold_next",
	title = "Org catalog stub: hold subsequent calls",
	run = function()
		hold_next = true
	end,
}

ui.command {
	id = "org_catalog_stub.stop_holding",
	title = "Org catalog stub: stop holding new calls without resolving existing ones",
	run = function()
		hold_next = false
	end,
}

ui.command {
	id = "org_catalog_stub.release_held",
	title = "Org catalog stub: release held calls",
	run = function()
		hold_next = false
		local queue = held
		held = {}
		for _, entry in queue do
			if entry.word then
				if entry.bad then
					entry.bad({ message = entry.word })
				end
			elseif entry.ok then
				entry.ok(entry.finish())
			end
		end
	end,
}

ui.command {
	id = "org_catalog_stub.fail_next_step_up",
	title = "Org catalog stub: fail next add_key with step_up_required",
	run = function()
		fail_next["org_catalog.add_key"] = "step_up_required"
	end,
}

ui.command {
	id = "org_catalog_stub.fail_next_tampered",
	title = "Org catalog stub: fail next publish with tampered_signature",
	run = function()
		fail_next["org_catalog.publish"] = "tampered_signature"
	end,
}

ui.command {
	id = "org_catalog_stub.revoke_legacy_key",
	title = "Org catalog stub: revoke ed25519:old on server and reload",
	run = function()
		apply_revoke("org_1", "ed25519:old")
		org_catalog.load("org_1")
	end,
}

ui.command {
	id = "org_catalog_stub.probe_badges",
	title = "Org catalog stub: compute badge_for probe values",
	run = function()
		local focus = org_catalog.badge_for("plugin", "focus")
		local ping = org_catalog.badge_for("plugin", "ping")
		local airy = org_catalog.badge_for("template", "airy")
		local dracula = org_catalog.badge_for_theme("custom-dracula", "Dracula")
		local linear = org_catalog.badge_for_mcp("linear", "linear", "Linear")
		probe:set({
			focus_verified = focus.org_verified,
			focus_recommended = focus.recommended,
			focus_revoked = focus.signer_revoked,
			ping_verified = ping.org_verified,
			ping_revoked = ping.signer_revoked,
			airy_verified = airy.org_verified,
			dracula_verified = dracula.org_verified,
			linear_verified = linear.org_verified,
		})
	end,
}

return M
