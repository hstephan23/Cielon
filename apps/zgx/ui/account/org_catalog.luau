local auth = require("@account/auth")
local locale = require("@ds/locale")
local mcp = require("@account/mcp")

local M = {}

export type OrgSigningKey = {
	key: string,
	fingerprint: string,
	label: string,
	added_by: string,
	created_at: number,
	revoked_at: number?,
	revoked_by: string?,
}

export type OrgCatalogKind = "plugin" | "template" | "theme" | "mcp"

export type OrgCatalogItem = {
	kind: OrgCatalogKind,
	id: string,
	version: string,
	name: string,
	description: string,
	sha256: string,
	r2_key: string,
	signing_key: string,
	signer_fingerprint: string,
	signer_label: string,
	signer_revoked: boolean,
	org_verified: boolean,
	signature: string,
	recommended: boolean,
	auto_load_cloud: boolean,
	published_by: string,
	published_at: number,
}

export type BadgeInfo = {
	org_verified: boolean,
	recommended: boolean,
	signer_revoked: boolean,
	item: OrgCatalogItem?,
}

export type Now = {
	keys_phase: "unknown" | "loading" | "ready" | "failed",
	items_phase: "unknown" | "loading" | "ready" | "failed",
	org_id: string?,
	keys: { OrgSigningKey },
	items: { OrgCatalogItem },
	error: string?,
	mutating: boolean,
	installing_key: string?,
}

local function initial_now(): Now
	return {
		keys_phase = "unknown",
		items_phase = "unknown",
		org_id = nil,
		keys = {},
		items = {},
		error = nil,
		mutating = false,
		installing_key = nil,
	}
end

M.now = ui.state("account_org_catalog", initial_now())

do
	local was = M.now:peek()
	if was.keys_phase == "loading" or was.items_phase == "loading" or was.mutating or was.installing_key ~= nil then
		local next_now = table.clone(was) :: any
		next_now.keys_phase = if was.keys_phase == "loading" then (if #was.keys > 0 then "ready" else "unknown") else was.keys_phase
		next_now.items_phase = if was.items_phase == "loading" then (if #was.items > 0 then "ready" else "unknown") else was.items_phase
		next_now.mutating = false
		next_now.installing_key = nil
		M.now:set(next_now)
	end
end

function M.call(action: string, arg: any?): any
	return ui.call(action, arg)
end

local org_gen = 0
local seqs = {
	keys = 0,
	items = 0,
	mutate = 0,
	install = 0,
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

local function capture(kind: string, explicit_org: string?): (string?, number, number)
	seqs[kind] = (seqs[kind] or 0) + 1
	local current_org = active_org_peek()
	if explicit_org and explicit_org ~= "" and current_org ~= explicit_org then
		return nil, org_gen, seqs[kind]
	end
	return current_org, org_gen, seqs[kind]
end

local function same_scope(kind: string, req_org: string?, req_gen: number, req_seq: number): boolean
	return req_org ~= nil
		and active_org_peek() == req_org
		and org_gen == req_gen
		and seqs[kind] == req_seq
end

local ERROR_KEYS: { [string]: string } = {
	step_up_required = "account.org_catalog.errors.step_up_required",
	tampered_signature = "account.org_catalog.errors.tampered_signature",
	revoked_signing_key = "account.org_catalog.errors.revoked_signing_key",
	untrusted_signing_key = "account.org_catalog.errors.untrusted_signing_key",
	sha256_mismatch = "account.org_catalog.errors.sha256_mismatch",
	key_revoked = "account.org_catalog.errors.key_revoked",
	key_exists = "account.org_catalog.errors.key_exists",
	unknown_key = "account.org_catalog.errors.unknown_key",
	membership_revoked = "account.org_cloud.errors.membership_revoked",
	forbidden = "account.org_cloud.errors.forbidden",
	not_found = "account.org_catalog.errors.not_found",
	invalid = "account.org_catalog.errors.invalid",
	too_large = "account.org_catalog.errors.too_large",
	offline = "account.org_cloud.errors.offline",
	stale = "account.org_cloud.errors.stale",
	outdated = "account.org_cloud.errors.outdated",
	timed_out = "account.org_catalog.errors.timed_out",
	cancelled = "account.org_catalog.errors.cancelled",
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

local function key_revoked_in_list(keys: { OrgSigningKey }, signing_key: string): boolean
	for _, k in keys do
		if k.key == signing_key then
			return k.revoked_at ~= nil
		end
	end
	return false
end

local function normalize_items(items: { OrgCatalogItem }, keys: { OrgSigningKey }): { OrgCatalogItem }
	local out: { OrgCatalogItem } = {}
	for _, item in items do
		local revoked = item.signer_revoked == true or key_revoked_in_list(keys, item.signing_key)
		local copy = table.clone(item)
		copy.signer_revoked = revoked
		copy.org_verified = (item.org_verified == true) and not revoked
		table.insert(out, copy)
	end
	return out
end

function M.badge_for(kind: string, id: string): BadgeInfo
	local org = M.active_org()
	if not org or id == "" then
		return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
	end
	local cur = M.now:get()
	if cur.org_id ~= org then
		return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
	end
	local chosen: OrgCatalogItem? = nil
	local chosen_revoked = false
	local chosen_verified = false
	for _, it in cur.items do
		if it.kind == kind and it.id == id then
			local revoked = it.signer_revoked == true or key_revoked_in_list(cur.keys, it.signing_key)
			local verified = (it.org_verified == true) and not revoked
			if chosen == nil then
				chosen = it
				chosen_revoked = revoked
				chosen_verified = verified
			else
				local better = (verified and not chosen_verified)
					or (verified == chosen_verified and (it.published_at or 0) > (chosen.published_at or 0))
				if better then
					chosen = it
					chosen_revoked = revoked
					chosen_verified = verified
				end
			end
		end
	end
	if not chosen then
		return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
	end
	return {
		org_verified = chosen_verified,
		recommended = chosen_verified and chosen.recommended == true,
		signer_revoked = chosen_revoked,
		item = chosen,
	}
end

local function mcp_slug(s: string): string
	local out = string.gsub(string.lower(s), "[^%a%d]+", "-")
	out = string.gsub(out, "^%-+", "")
	out = string.gsub(out, "%-+$", "")
	return out
end

function M.badge_for_mcp(id: string?, preset: string?, name: string?): BadgeInfo
	if type(id) == "string" and id ~= "" then
		local direct = M.badge_for("mcp", id)
		if direct.item then
			return direct
		end
	end
	if type(preset) == "string" and preset ~= "" then
		local by_preset = M.badge_for("mcp", preset)
		if by_preset.item then
			return by_preset
		end
	end
	local org = M.active_org()
	if not org or type(name) ~= "string" or name == "" then
		return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
	end
	local cur = M.now:get()
	if cur.org_id ~= org then
		return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
	end
	local wanted_lower = string.lower(name)
	local wanted_slug = mcp_slug(name)
	for _, it in cur.items do
		if it.kind == "mcp" then
			if string.lower(it.id) == wanted_lower or it.id == wanted_slug or string.lower(it.name) == wanted_lower then
				return M.badge_for("mcp", it.id)
			end
		end
	end
	return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
end

function M.badge_for_theme(id: string?, name: string?): BadgeInfo
	if type(id) == "string" and id ~= "" then
		local direct = M.badge_for("theme", id)
		if direct.item then
			return direct
		end
	end
	local org = M.active_org()
	if not org then
		return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
	end
	local cur = M.now:get()
	if cur.org_id ~= org then
		return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
	end
	local id_lower = if type(id) == "string" and id ~= "" then string.lower(id) else nil
	local name_lower = if type(name) == "string" and name ~= "" then string.lower(name) else nil
	for _, it in cur.items do
		if it.kind == "theme" then
			local custom_from_id = `custom-{mcp_slug(it.id)}`
			local custom_from_name = `custom-{mcp_slug(it.name)}`
			local matches_id = id_lower ~= nil
				and (
					string.lower(it.id) == id_lower
					or id_lower == custom_from_id
					or id_lower == custom_from_name
				)
			local matches_name = name_lower ~= nil and string.lower(it.name) == name_lower
			if matches_id or matches_name then
				return M.badge_for("theme", it.id)
			end
		end
	end
	return { org_verified = false, recommended = false, signer_revoked = false, item = nil }
end

local function reset_if_org_changed(req_org: string)
	local cur = M.now:peek()
	if cur.org_id and cur.org_id ~= req_org then
		patch {
			keys_phase = "loading",
			items_phase = "loading",
			org_id = req_org,
			keys = {},
			items = {},
			error = nil :: any,
			mutating = false,
			installing_key = nil :: any,
		}
	end
end

function M.load_keys(org_id: string?)
	local req_org, req_gen, req_seq = capture("keys", org_id)
	if not req_org then
		M.clear()
		return
	end
	reset_if_org_changed(req_org)
	local cur = M.now:peek()
	if cur.keys_phase == "unknown" or cur.keys_phase == "failed" or cur.org_id ~= req_org then
		patch { keys_phase = "loading", org_id = req_org, error = nil :: any }
	end
	M.call("org_catalog.list_keys", { org_id = req_org }):after(function(reply: any)
		if not same_scope("keys", req_org, req_gen, req_seq) then
			return
		end
		local keys: { OrgSigningKey } = if type(reply) == "table" and type(reply.keys) == "table" then reply.keys else {}
		local current = M.now:peek()
		patch {
			keys_phase = "ready",
			org_id = req_org,
			keys = keys,
			items = normalize_items(current.items, keys),
			error = nil :: any,
		}
	end, function(e: any)
		if not same_scope("keys", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		local has_keys = #M.now:peek().keys > 0
		patch {
			keys_phase = if has_keys then "ready" else "failed",
			org_id = req_org,
			error = word,
		}
	end)
end

function M.load_items(org_id: string?, kind: string?)
	local req_org, req_gen, req_seq = capture("items", org_id)
	if not req_org then
		M.clear()
		return
	end
	reset_if_org_changed(req_org)
	local cur = M.now:peek()
	if cur.items_phase == "unknown" or cur.items_phase == "failed" or cur.org_id ~= req_org then
		patch { items_phase = "loading", org_id = req_org, error = nil :: any }
	end
	M.call("org_catalog.list", { org_id = req_org, kind = kind }):after(function(reply: any)
		if not same_scope("items", req_org, req_gen, req_seq) then
			return
		end
		local raw_items: { OrgCatalogItem } = if type(reply) == "table" and type(reply.items) == "table" then reply.items else {}
		local current = M.now:peek()
		patch {
			items_phase = "ready",
			org_id = req_org,
			items = normalize_items(raw_items, current.keys),
			error = nil :: any,
		}
	end, function(e: any)
		if not same_scope("items", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		local has_items = #M.now:peek().items > 0
		patch {
			items_phase = if has_items then "ready" else "failed",
			org_id = req_org,
			error = word,
		}
	end)
end

function M.load(org_id: string?)
	M.load_keys(org_id)
	M.load_items(org_id)
end

function M.add_key(label: string, done: ((ok: boolean, word: string?, key: OrgSigningKey?) -> ())?)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale", nil)
		end
		return
	end
	patch { mutating = true, error = nil :: any }
	M.call("org_catalog.add_key", { org_id = req_org, label = label }):after(function(reply: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local added: OrgSigningKey? = if type(reply) == "table" then (reply.key or reply) else nil
		local keys = table.clone(M.now:peek().keys)
		if added and type(added.key) == "string" and added.key ~= "" then
			local replaced = false
			for i, existing in keys do
				if existing.key == added.key then
					keys[i] = added
					replaced = true
					break
				end
			end
			if not replaced then
				table.insert(keys, 1, added)
			end
		end
		patch {
			keys_phase = "ready",
			org_id = req_org,
			keys = keys,
			items = normalize_items(M.now:peek().items, keys),
			mutating = false,
			error = nil :: any,
		}
		if done then
			done(true, nil, added)
		end
		M.load_keys(req_org)
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { mutating = false, error = word }
		if done then
			done(false, word, nil)
		end
	end)
end

function M.cancel_step_up()
	ui.invoke("org_catalog.cancel_step_up")
end

function M.revoke_key(key: string, done: ((ok: boolean, word: string?) -> ())?)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale")
		end
		return
	end
	patch { mutating = true, error = nil :: any }
	M.call("org_catalog.revoke_key", { org_id = req_org, key = key }):after(function()
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local now_ts = os.time()
		local keys = table.clone(M.now:peek().keys)
		for i, k in keys do
			if k.key == key then
				local copy = table.clone(k)
				copy.revoked_at = copy.revoked_at or now_ts
				keys[i] = copy
			end
		end
		local items = normalize_items(M.now:peek().items, keys)
		patch {
			org_id = req_org,
			keys = keys,
			items = items,
			mutating = false,
			error = nil :: any,
		}
		if done then
			done(true, nil)
		end
		M.load(req_org)
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { mutating = false, error = word }
		if done then
			done(false, word)
		end
	end)
end

function M.inspect_file(path: string): any
	return M.call("org_catalog.inspect_file", { path = path })
end

function M.publish(
	payload: {
		kind: string?,
		id: string?,
		version: string?,
		name: string?,
		description: string?,
		artifact_base64: string?,
		path: string?,
		recommended: boolean?,
		auto_load_cloud: boolean?,
	},
	done: ((ok: boolean, word: string?, item: OrgCatalogItem?) -> ())?
)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale", nil)
		end
		return
	end
	local body = table.clone(payload) :: any
	body.org_id = req_org
	patch { mutating = true, error = nil :: any }
	M.call("org_catalog.publish", body):after(function(reply: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local item: OrgCatalogItem? = if type(reply) == "table" then (reply.item or reply) else nil
		local cur = M.now:peek()
		local items = table.clone(cur.items)
		if item and type(item.id) == "string" then
			local replaced = false
			for i, existing in items do
				if existing.kind == item.kind and existing.id == item.id and existing.version == item.version then
					items[i] = item
					replaced = true
					break
				end
			end
			if not replaced then
				table.insert(items, 1, item)
			end
		end
		patch {
			items_phase = "ready",
			org_id = req_org,
			items = normalize_items(items, cur.keys),
			mutating = false,
			error = nil :: any,
		}
		if done then
			done(true, nil, item)
		end
		M.load_items(req_org)
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { mutating = false, error = word }
		if done then
			done(false, word, nil)
		end
	end)
end

function M.update_item(
	payload: {
		kind: string,
		id: string,
		version: string,
		recommended: boolean?,
		auto_load_cloud: boolean?,
		name: string?,
		description: string?,
	},
	done: ((ok: boolean, word: string?, item: OrgCatalogItem?) -> ())?
)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale", nil)
		end
		return
	end
	local body = table.clone(payload) :: any
	body.org_id = req_org
	patch { mutating = true, error = nil :: any }
	M.call("org_catalog.update", body):after(function(reply: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local item: OrgCatalogItem? = if type(reply) == "table" then (reply.item or reply) else nil
		local cur = M.now:peek()
		local items = table.clone(cur.items)
		if item and type(item.id) == "string" then
			for i, existing in items do
				if existing.kind == item.kind and existing.id == item.id and existing.version == item.version then
					items[i] = item
					break
				end
			end
		end
		patch {
			org_id = req_org,
			items = normalize_items(items, cur.keys),
			mutating = false,
			error = nil :: any,
		}
		if done then
			done(true, nil, item)
		end
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { mutating = false, error = word }
		if done then
			done(false, word, nil)
		end
	end)
end

function M.delete_item(
	payload: { kind: string, id: string, version: string },
	done: ((ok: boolean, word: string?) -> ())?
)
	local req_org, req_gen, req_seq = capture("mutate")
	if not req_org then
		if done then
			done(false, "stale")
		end
		return
	end
	local body = table.clone(payload) :: any
	body.org_id = req_org
	patch { mutating = true, error = nil :: any }
	M.call("org_catalog.delete", body):after(function()
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local cur = M.now:peek()
		local kept: { OrgCatalogItem } = {}
		for _, existing in cur.items do
			if not (existing.kind == payload.kind and existing.id == payload.id and existing.version == payload.version) then
				table.insert(kept, existing)
			end
		end
		patch {
			org_id = req_org,
			items = kept,
			mutating = false,
			error = nil :: any,
		}
		if done then
			done(true, nil)
		end
	end, function(e: any)
		if not same_scope("mutate", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { mutating = false, error = word }
		if done then
			done(false, word)
		end
	end)
end

function M.install(
	item: { kind: string, id: string, version: string },
	done: ((ok: boolean, word: string?, result: any?) -> ())?
)
	local req_org, req_gen, req_seq = capture("install")
	if not req_org then
		if done then
			done(false, "stale", nil)
		end
		return
	end
	local key = `{item.kind}:{item.id}:{item.version}`
	patch { installing_key = key, error = nil :: any }
	M.call("org_catalog.install", {
		org_id = req_org,
		kind = item.kind,
		id = item.id,
		version = item.version,
	}):after(function(result: any)
		if not same_scope("install", req_org, req_gen, req_seq) then
			return
		end
		patch { installing_key = nil :: any, error = nil :: any }
		if done then
			done(true, nil, result)
		end
		if type(result) == "table" and result.kind == "mcp" and result.requires_consent == true then
			local ok_ref, refreshing = pcall(mcp.refresh)
			local rtype = type(refreshing)
			local ok_after, after_fn = false, nil
			if ok_ref and (rtype == "table" or rtype == "userdata") then
				ok_after, after_fn = pcall(function()
					return refreshing.after
				end)
			end
			if ok_ref and ok_after and type(after_fn) == "function" then
				refreshing:after(function() end, function() end)
			end
		end
	end, function(e: any)
		if not same_scope("install", req_org, req_gen, req_seq) then
			return
		end
		local word = err_word(e)
		patch { installing_key = nil :: any, error = word }
		if done then
			done(false, word, nil)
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
