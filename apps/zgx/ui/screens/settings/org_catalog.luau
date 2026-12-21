--!strict
-- Settings → Org Catalog: organization-trusted signing keys and verified shared plugins, templates, themes, and MCP servers.

local ds = require("@ds")
local locale = require("@ds/locale")
local toast = require("@ds/toast")
local auth = require("@account/auth")
local org_catalog = require("@account/org_catalog")
local boundary = require("@app/screens/shell/boundary")
local store = require("@app/screens/settings/store")
local search = require("@app/screens/settings/search")
local visits = require("@app/screens/settings/visits")
local route = require("@app/screens/shell/route")

local M = {}

M.ID = "org_catalog"
M.TITLE = "Org Catalog"

M.SEARCH_ROWS = {
	{
		key = "catalog",
		title = ui.t("settings.org_catalog.title"),
		tab = "catalog",
		terms = ui.t("settings.org_catalog.terms"),
	},
	{
		key = "keys",
		title = ui.t("settings.org_catalog.keys.title"),
		section = ui.t("settings.organization.tabs.catalog"),
		tab = "catalog",
		terms = ui.t("settings.org_catalog.keys.terms"),
	},
	{
		key = "catalog",
		title = ui.t("settings.org_catalog.catalog.title"),
		section = ui.t("settings.organization.tabs.catalog"),
		tab = "catalog",
		terms = ui.t("settings.org_catalog.catalog.terms"),
	},
	{
		key = "publish",
		title = ui.t("settings.org_catalog.publish.title"),
		section = ui.t("settings.organization.tabs.catalog"),
		tab = "catalog",
		terms = ui.t("settings.org_catalog.publish.terms"),
	},
}

local filter_kind = ui.state("settings_org_catalog_kind", "all")
local key_label = ui.state("settings_org_catalog_key_label", "")
local add_key_busy = ui.state("settings_org_catalog_add_key_busy", false)

local revoking_key = ui.state("settings_org_catalog_revoking_key", "")
local revoke_confirm = ui.state("settings_org_catalog_revoke_confirm", false)
local revoke_busy = ui.state("settings_org_catalog_revoke_busy", false)

local deleting_item = ui.state("settings_org_catalog_deleting_item", nil :: { kind: string, id: string, version: string, name: string }?)
local delete_confirm = ui.state("settings_org_catalog_delete_confirm", false)
local delete_busy = ui.state("settings_org_catalog_delete_busy", false)

local pending_mcp = ui.state("settings_org_catalog_pending_mcp", nil :: { id: string, name: string, request_id: string }?)

local pub_kind = ui.state("settings_org_catalog_pub_kind", "plugin")
local pub_id = ui.state("settings_org_catalog_pub_id", "")
local pub_version = ui.state("settings_org_catalog_pub_version", "")
local pub_name = ui.state("settings_org_catalog_pub_name", "")
local pub_description = ui.state("settings_org_catalog_pub_description", "")
local pub_path = ui.state("settings_org_catalog_pub_path", "")
local pub_recommended = ui.state("settings_org_catalog_pub_recommended", false)
local pub_auto_load = ui.state("settings_org_catalog_pub_auto_load", false)
local pub_busy = ui.state("settings_org_catalog_pub_busy", false)

local function as_seconds(ts: number?): number
	local n = ts or 0
	if n > 1e11 then
		return math.floor(n / 1000)
	end
	return n
end

local function trim(s: string): string
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

local function short_fp(fingerprint: string?): string
	local groups = {}
	for g in string.gmatch(fingerprint or "", "%S+") do
		table.insert(groups, g)
		if #groups == 4 then
			break
		end
	end
	if #groups > 0 then
		return table.concat(groups, " ")
	end
	local raw = fingerprint or ""
	return if #raw > 16 then `{string.sub(raw, 1, 16)}…` else raw
end

local function basename(path: string): string
	return string.match(path, "([^/\\]+)$") or path
end

local function kind_label(kind: string): string
	if kind == "plugin" then
		return ui.t("settings.org_catalog.kinds.plugin"):get()
	elseif kind == "template" then
		return ui.t("settings.org_catalog.kinds.template"):get()
	elseif kind == "theme" then
		return ui.t("settings.org_catalog.kinds.theme"):get()
	elseif kind == "mcp" then
		return ui.t("settings.org_catalog.kinds.mcp"):get()
	end
	return kind
end

local function item_title(item: org_catalog.OrgCatalogItem): string
	return if item.name ~= "" then item.name else item.id
end

local function member_name_map(): { [string]: string }
	local map: { [string]: string } = {}
	for _, m in store.members:get() do
		local label = m.name or m.email or m.id
		map[m.id] = label
		local uid = (m :: any).user_id or (m :: any).userId
		if type(uid) == "string" and uid ~= "" then
			map[uid] = label
		end
	end
	return map
end

local function add_key()
	if add_key_busy:peek() then
		return
	end
	local label = trim(key_label:peek())
	add_key_busy:set(true)
	org_catalog.add_key(label, function(ok: boolean, word: string?)
		add_key_busy:set(false)
		if ok then
			key_label:set("")
			toast.show { title = ui.t("settings.org_catalog.keys.added_toast"):get(), tone = "success" }
			return
		end
		if word == "cancelled" then
			return
		end
		toast.show {
			title = ui.t("settings.org_catalog.keys.add_failed"):get(),
			body = org_catalog.error_text(word),
			tone = "danger",
		}
	end)
end

local function revoke_key()
	local key = revoking_key:peek()
	if key == "" or revoke_busy:peek() then
		return
	end
	revoke_busy:set(true)
	org_catalog.revoke_key(key, function(ok: boolean, word: string?)
		revoke_busy:set(false)
		revoke_confirm:set(false)
		revoking_key:set("")
		if ok then
			toast.show { title = ui.t("settings.org_catalog.keys.revoked_toast"):get(), tone = "neutral" }
			return
		end
		toast.show {
			title = ui.t("settings.org_catalog.keys.revoke_failed"):get(),
			body = org_catalog.error_text(word),
			tone = "danger",
		}
	end)
end

local function delete_item()
	local target = deleting_item:peek()
	if not target or delete_busy:peek() then
		return
	end
	delete_busy:set(true)
	org_catalog.delete_item({ kind = target.kind, id = target.id, version = target.version }, function(ok: boolean, word: string?)
		delete_busy:set(false)
		delete_confirm:set(false)
		deleting_item:set(nil)
		if ok then
			toast.show {
				title = ui.t("settings.org_catalog.toast.deleted", { name = target.name }):get(),
				tone = "neutral",
			}
			return
		end
		toast.show {
			title = ui.t("settings.org_catalog.toast.delete_failed", { name = target.name }):get(),
			body = org_catalog.error_text(word),
			tone = "danger",
		}
	end)
end

local function install_item(item: org_catalog.OrgCatalogItem)
	local display_name = item_title(item)
	org_catalog.install({ kind = item.kind, id = item.id, version = item.version }, function(ok: boolean, word: string?, result: any?)
		if not ok then
			toast.show {
				title = ui.t("settings.org_catalog.toast.install_failed", { name = display_name }):get(),
				body = org_catalog.error_text(word),
				tone = "danger",
			}
			return
		end
		if type(result) == "table" and result.kind == "mcp" and result.requires_consent == true then
			local req_id = if type(result.request_id) == "string" then result.request_id else ""
			pending_mcp:set({ id = item.id, name = display_name, request_id = req_id })
			toast.show {
				title = ui.t("settings.org_catalog.toast.mcp_pending", { name = display_name }):get(),
				body = ui.t("settings.org_catalog.toast.mcp_pending_body"):get(),
				tone = "info",
			}
		elseif type(result) == "table" and result.kind == "plugin" and result.requires_consent == true then
			toast.show {
				title = ui.t("settings.org_catalog.toast.consent_plugin", { name = display_name }):get(),
				tone = "info",
			}
		elseif type(result) == "table" and result.kind == "template" and result.requires_consent == true then
			toast.show {
				title = ui.t("settings.org_catalog.toast.consent_template", { name = display_name }):get(),
				tone = "info",
			}
		elseif type(result) == "table" and result.kind == "theme" then
			toast.show {
				title = ui.t("settings.org_catalog.toast.installed_theme", { name = display_name }):get(),
				tone = "success",
			}
		else
			toast.show {
				title = ui.t("settings.org_catalog.toast.installed", { name = display_name }):get(),
				tone = "success",
			}
		end
	end)
end

local function pick_package_file()
	ui.task(function()
		local files = ui.open_files({
			title = ui.t("settings.org_catalog.publish.choose_file_title"):get(),
			filters = {
				{ ui.t("settings.org_catalog.publish.package_filter"):get(), { "zeron-plugin", "zeron-template", "json" } },
			},
		}):await()
		local file = files and files[1]
		if not file then
			return
		end
		pub_path:set(file.path)
		org_catalog.inspect_file(file.path):after(function(info: any)
			if type(info) ~= "table" then
				return
			end
			ui.batch(function()
				if type(info.kind) == "string" and info.kind ~= "" then
					pub_kind:set(info.kind)
				end
				if type(info.id) == "string" and info.id ~= "" then
					pub_id:set(info.id)
				end
				if type(info.version) == "string" and info.version ~= "" then
					pub_version:set(info.version)
				end
				if type(info.name) == "string" and info.name ~= "" then
					pub_name:set(info.name)
				end
				if type(info.description) == "string" and info.description ~= "" then
					pub_description:set(info.description)
				end
			end)
		end, function() end)
	end)
end

local function submit_publish()
	if pub_busy:peek() then
		return
	end
	local kind = pub_kind:peek()
	local id = trim(pub_id:peek())
	local version = trim(pub_version:peek())
	local path = trim(pub_path:peek())
	if id == "" or version == "" then
		if path == "" then
			return
		end
	end
	pub_busy:set(true)
	org_catalog.publish({
		kind = kind,
		id = if id ~= "" then id else nil,
		version = if version ~= "" then version else nil,
		name = if trim(pub_name:peek()) ~= "" then trim(pub_name:peek()) else nil,
		description = if trim(pub_description:peek()) ~= "" then trim(pub_description:peek()) else nil,
		path = if path ~= "" then path else nil,
		recommended = pub_recommended:peek(),
		auto_load_cloud = pub_auto_load:peek(),
	}, function(ok: boolean, word: string?, item: org_catalog.OrgCatalogItem?)
		pub_busy:set(false)
		if ok then
			local display_name = if item then item_title(item) else (if trim(pub_name:peek()) ~= "" then trim(pub_name:peek()) else id)
			ui.batch(function()
				pub_id:set("")
				pub_version:set("")
				pub_name:set("")
				pub_description:set("")
				pub_path:set("")
				pub_recommended:set(false)
				pub_auto_load:set(false)
			end)
			toast.show {
				title = ui.t("settings.org_catalog.publish.published_toast", { name = display_name }):get(),
				tone = "success",
			}
			return
		end
		toast.show {
			title = ui.t("settings.org_catalog.publish.failed_toast"):get(),
			body = org_catalog.error_text(word),
			tone = "danger",
		}
	end)
end

local KeyRow = ui.component(function(props: { now: State<org_catalog.OrgSigningKey> }): Node
	local now = props.now
	local function revoked(): boolean
		return now:get().revoked_at ~= nil
	end
	local safe_key = string.gsub(`org-catalog-key-{now:peek().key}`, "[^%w_%-]", "-")
	return ui.div {
		id = safe_key,
		w_full = true,
		opacity = function(): number
			return if revoked() then 0.55 else 1
		end,
		ds.Settings.Row {
			icon = "shield-check",
			label = function(): string
				local k = now:get()
				return if k.label ~= "" then k.label else short_fp(k.fingerprint)
			end,
			badge = ui.show(
				revoked,
				ds.Badge { ui.t("settings.org_catalog.keys.revoked_badge"), tone = "danger" },
				ds.Badge { ui.t("settings.org_catalog.keys.active_badge"), tone = "success", icon = "shield-check" }
			),
			description = function(): string
				local k = now:get()
				local names = member_name_map()
				local who = names[k.added_by] or k.added_by
				local date = locale.date(as_seconds(k.revoked_at or k.created_at))
				if k.revoked_at then
					return ui.t("settings.org_catalog.keys.revoked_detail", {
						fp = short_fp(k.fingerprint),
						who = who,
						date = date,
					}):get()
				end
				return ui.t("settings.org_catalog.keys.added_detail", {
					fp = short_fp(k.fingerprint),
					who = who,
					date = date,
				}):get()
			end,
			truncate = true,
			control = ui.row {
				gap = "$space.2",
				items = "center",
				ui.show(function(): boolean
					return store.admin:get() and not revoked()
				end, ds.Button {
					ui.t("settings.org_catalog.keys.revoke"),
					tone = "ghost",
					size = "sm",
					on_click = function()
						revoking_key:set(now:peek().key)
						revoke_confirm:set(true)
					end,
				}),
			},
		},
	}
end)

local function keys_section(): Node
	local keys = ui.computed(function(): { org_catalog.OrgSigningKey }
		return org_catalog.now:get().keys
	end)
	local function keys_kind(): string
		local st = org_catalog.now:get()
		if #st.keys > 0 then
			return "ready"
		elseif st.keys_phase == "failed" then
			return "failed"
		elseif st.keys_phase == "loading" then
			return "loading"
		end
		return "none"
	end
	return search.anchor(
		"keys",
		ui.column {
			id = "org-catalog-keys-section",
			w_full = true,
			ds.Settings.Section {
				title = ui.t("settings.org_catalog.keys.title") :: any,
				description = ui.t("settings.org_catalog.keys.description") :: any,
				ui.show(function(): boolean
					return store.admin:get() and store.features:get().orgCatalog
				end, ds.Settings.Group {
					ds.Settings.Row {
						label = ui.t("settings.org_catalog.keys.add_label"),
						description = ui.t("settings.org_catalog.keys.add_description"),
						stacked = true,
						control = ui.column {
							w_full = true,
							gap = "$space.2",
							ui.row {
								w_full = true,
								gap = "$space.2",
								items = "center",
								ds.TextField {
									value = key_label,
									name = ui.t("settings.org_catalog.keys.label_input"),
									placeholder = ui.t("settings.org_catalog.keys.label_placeholder"),
									grow = 1,
									disabled = function(): boolean
										return add_key_busy:get()
									end,
									on_commit = add_key,
								},
								ds.Button {
									ui.t("settings.org_catalog.keys.add_button"),
									tone = "primary",
									size = "sm",
									busy = function(): boolean
										return add_key_busy:get()
									end,
									disabled = function(): boolean
										return add_key_busy:get()
									end,
									on_click = add_key,
								},
							},
							ui.show(function(): boolean
								return add_key_busy:get()
							end, ui.row {
								w_full = true,
								gap = "$space.2",
								items = "center",
								ui.text {
									ui.t("settings.org_catalog.keys.step_up_waiting"),
									text_size = "$font.size.sm",
									color = "$text.secondary",
									grow = 1,
								},
								ds.Button {
									ui.t("common.cancel"),
									tone = "ghost",
									size = "sm",
									on_click = function()
										org_catalog.cancel_step_up()
									end,
								},
							}),
						},
					},
				}),
				ui.presence(keys_kind, function(kind: string): Node
					if kind == "ready" then
						return ds.Settings.Each(keys, function(_k: org_catalog.OrgSigningKey, _i: number, row: State<org_catalog.OrgSigningKey>): Node
							return KeyRow { now = row }
						end, {
							key = function(k: org_catalog.OrgSigningKey): string
								return k.key
							end,
						})
					elseif kind == "loading" then
						return ds.Settings.Group {
							ds.SkeletonRow { trail = 68 },
						}
					elseif kind == "failed" then
						return ds.Callout {
							tone = "danger",
							title = ui.t("settings.org_catalog.keys.load_failed") :: any,
							body = function(): string
								return org_catalog.error_text(org_catalog.now:get().error) or ui.t("common.retry"):get()
							end,
							action = {
								label = ui.t("common.retry") :: any,
								on_click = function()
									org_catalog.load_keys()
								end,
							},
						}
					end
					return ds.Settings.Group {
						ds.Settings.Row {
							icon = "shield-check",
							label = ui.t("settings.org_catalog.keys.empty_title"),
							description = ui.t("settings.org_catalog.keys.empty_body"),
						},
					}
				end),
			},
		}
	)
end

local CatalogItemCard = ui.component(function(props: { now: State<org_catalog.OrgCatalogItem> }): Node
	local now = props.now
	local rec = ui.use_state(now:peek().recommended == true)
	local cloud_load = ui.use_state(now:peek().auto_load_cloud == true)
	ui.effect(function()
		local it = now:get()
		if rec:peek() ~= (it.recommended == true) then
			rec:set(it.recommended == true)
		end
		if cloud_load:peek() ~= (it.auto_load_cloud == true) then
			cloud_load:set(it.auto_load_cloud == true)
		end
	end)
	local function item_key(): string
		local it = now:get()
		return `{it.kind}:{it.id}:{it.version}`
	end
	local function revoked(): boolean
		local it = now:get()
		return it.signer_revoked == true or not it.org_verified
	end
	local function installing(): boolean
		return org_catalog.now:get().installing_key == item_key()
	end
	local first = now:peek()
	local safe_id = string.gsub(`org-catalog-item-{first.kind}-{first.id}-{first.version}`, "[^%w_%-]", "-")
	return ui.column {
		id = safe_id,
		w_full = true,
		ds.Settings.Row {
			label = function(): string
				return item_title(now:get())
			end,
			badge = ui.row {
				gap = "$space.1",
				items = "center",
				flex_wrap = true,
				ui.show(
					function(): boolean
						return not revoked()
					end,
					ds.Badge { ui.t("settings.org_catalog.badges.org_verified"), tone = "success", icon = "shield-check" },
					ds.Badge { ui.t("settings.org_catalog.badges.key_revoked"), tone = "danger", icon = "danger-triangle" }
				),
				ui.show(function(): boolean
					return now:get().recommended == true and not revoked()
				end, ds.Badge { ui.t("settings.org_catalog.badges.recommended"), tone = "info" }),
				ui.show(function(): boolean
					return now:get().auto_load_cloud == true
				end, ds.Badge { ui.t("settings.org_catalog.badges.auto_load_cloud"), tone = "neutral" }),
				ds.Badge {
					function(): string
						return now:get().version
					end,
					tone = "neutral",
					tabular = true,
				},
			},
			byline = function(): string
				local it = now:get()
				local signer = if it.signer_label ~= "" then it.signer_label else short_fp(it.signer_fingerprint)
				return ui.t("settings.org_catalog.catalog.byline", {
					kind = kind_label(it.kind),
					id = it.id,
					signer = signer,
				}):get()
			end,
			description = function(): string
				local d = now:get().description
				return if d ~= "" then d else ui.t("settings.org_catalog.catalog.no_description"):get()
			end,
			control = ui.row {
				gap = "$space.2",
				items = "center",
				ds.Button {
					ui.t("settings.org_catalog.catalog.install"),
					tone = "secondary",
					size = "sm",
					busy = installing,
					disabled = function(): boolean
						return revoked() or installing()
					end,
					on_click = function()
						install_item(now:peek())
					end,
				},
				ui.show(function(): boolean
					return store.admin:get()
				end, ds.IconButton {
					icon = "trash-bin-minimalistic",
					label = function(): string
						return ui.t("settings.org_catalog.catalog.delete_named", { name = item_title(now:get()) }):get()
					end,
					size = "sm",
					tone = "quiet",
					on_click = function()
						local it = now:peek()
						deleting_item:set({
							kind = it.kind,
							id = it.id,
							version = it.version,
							name = item_title(it),
						})
						delete_confirm:set(true)
					end,
				}),
			},
		},
		ui.show(function(): boolean
			return store.admin:get()
		end, ui.row {
			w_full = true,
			px = "$space.4",
			pb = "$space.3",
			gap = "$space.4",
			items = "center",
			flex_wrap = true,
			ui.row {
				gap = "$space.2",
				items = "center",
				ds.Switch {
					value = rec,
					label = function(): string
						return `{item_title(now:get())} — {ui.t("settings.org_catalog.badges.recommended"):get()}`
					end,
					on_change = function(value: boolean)
						local it = now:peek()
						org_catalog.update_item({
							kind = it.kind,
							id = it.id,
							version = it.version,
							recommended = value,
						}, function(ok: boolean, word: string?)
							if not ok then
								rec:set(not value)
								toast.show {
									title = ui.t("settings.org_catalog.toast.update_failed", { name = item_title(it) }):get(),
									body = org_catalog.error_text(word),
									tone = "danger",
								}
							end
						end)
					end,
				},
				ui.text {
					ui.t("settings.org_catalog.badges.recommended"),
					text_size = "$font.size.sm",
					color = "$text.secondary",
				},
			},
			ui.row {
				gap = "$space.2",
				items = "center",
				ds.Switch {
					value = cloud_load,
					label = function(): string
						return `{item_title(now:get())} — {ui.t("settings.org_catalog.badges.auto_load_cloud"):get()}`
					end,
					on_change = function(value: boolean)
						local it = now:peek()
						org_catalog.update_item({
							kind = it.kind,
							id = it.id,
							version = it.version,
							auto_load_cloud = value,
						}, function(ok: boolean, word: string?)
							if not ok then
								cloud_load:set(not value)
								toast.show {
									title = ui.t("settings.org_catalog.toast.update_failed", { name = item_title(it) }):get(),
									body = org_catalog.error_text(word),
									tone = "danger",
								}
							end
						end)
					end,
				},
				ui.text {
					ui.t("settings.org_catalog.badges.auto_load_cloud"),
					text_size = "$font.size.sm",
					color = "$text.secondary",
				},
			},
		}),
	}
end)

local function catalog_section(): Node
	local function count_for(kind: string): () -> number
		return function(): number
			local n = 0
			for _, it in org_catalog.now:get().items do
				if kind == "all" or it.kind == kind then
					n += 1
				end
			end
			return n
		end
	end
	local filtered = ui.computed(function(): { org_catalog.OrgCatalogItem }
		local k = filter_kind:get()
		local out: { org_catalog.OrgCatalogItem } = {}
		for _, it in org_catalog.now:get().items do
			if k == "all" or it.kind == k then
				table.insert(out, it)
			end
		end
		return out
	end)
	local function catalog_kind(): string
		local st = org_catalog.now:get()
		if #filtered:get() > 0 then
			return "ready"
		elseif st.items_phase == "failed" and #st.items == 0 then
			return "failed"
		elseif st.items_phase == "loading" and #st.items == 0 then
			return "loading"
		end
		return "none"
	end
	return search.anchor(
		"catalog",
		ui.column {
			id = "org-catalog-items-section",
			w_full = true,
			ds.Settings.Section {
				title = ui.t("settings.org_catalog.catalog.title") :: any,
				description = ui.t("settings.org_catalog.catalog.description") :: any,
				trail = ds.IconButton {
					icon = "refresh",
					label = ui.t("settings.org_catalog.catalog.refresh"),
					size = "sm",
					on_click = function()
						org_catalog.load()
					end,
				},
				ui.show(function(): boolean
					return pending_mcp:get() ~= nil
				end, ui.column {
					id = "org-catalog-mcp-pending-callout",
					w_full = true,
					ds.Callout {
						tone = "info",
						title = function(): string
							local p = pending_mcp:get()
							return ui.t("settings.org_catalog.mcp_callout.title", { name = if p then p.name else "" }):get()
						end,
						body = function(): string
							local p = pending_mcp:get()
							return ui.t("settings.org_catalog.mcp_callout.body", {
								request_id = if p and p.request_id ~= "" then p.request_id else "-",
							}):get()
						end,
						action = {
							label = ui.t("settings.org_catalog.mcp_callout.open_mcp") :: any,
							primary = true,
							on_click = function()
								pending_mcp:set(nil)
								route.settings("mcp")
								search.lit:set("requests")
							end,
						},
						on_dismiss = function()
							pending_mcp:set(nil)
						end,
					},
				}),
				ui.div {
					id = "org-catalog-kind-tabs",
					w_full = true,
					ds.Tabs {
						value = filter_kind,
						look = "pill",
						size = "sm",
						label = ui.t("settings.org_catalog.catalog.filter_label"),
						options = {
							{ value = "all", label = ui.t("settings.org_catalog.tabs.all"), count = count_for("all") },
							{ value = "plugin", label = ui.t("settings.org_catalog.tabs.plugin"), count = count_for("plugin") },
							{ value = "template", label = ui.t("settings.org_catalog.tabs.template"), count = count_for("template") },
							{ value = "theme", label = ui.t("settings.org_catalog.tabs.theme"), count = count_for("theme") },
							{ value = "mcp", label = ui.t("settings.org_catalog.tabs.mcp"), count = count_for("mcp") },
						},
					},
				},
				ui.presence(catalog_kind, function(kind: string): Node
					if kind == "ready" then
						return ds.Settings.Each(filtered, function(_it: org_catalog.OrgCatalogItem, _i: number, row: State<org_catalog.OrgCatalogItem>): Node
							return CatalogItemCard { now = row }
						end, {
							key = function(it: org_catalog.OrgCatalogItem): string
								return `{it.kind}:{it.id}:{it.version}`
							end,
						})
					elseif kind == "loading" then
						return ds.Settings.Group {
							ds.SkeletonRow { trail = 80 },
							ds.SkeletonRow { trail = 80 },
						}
					elseif kind == "failed" then
						return ds.Callout {
							tone = "danger",
							title = ui.t("settings.org_catalog.catalog.load_failed") :: any,
							body = function(): string
								return org_catalog.error_text(org_catalog.now:get().error) or ui.t("common.retry"):get()
							end,
							action = {
								label = ui.t("common.retry") :: any,
								on_click = function()
									org_catalog.load_items()
								end,
							},
						}
					end
					return ds.EmptyState {
						icon = "widget",
						title = ui.t("settings.org_catalog.catalog.empty_title") :: any,
						body = ui.t("settings.org_catalog.catalog.empty_body") :: any,
						size = "sm",
					}
				end),
			},
		}
	)
end

local function publish_section(): Node
	return ui.show(function(): boolean
		return store.admin:get() and store.features:get().orgCatalog
	end, search.anchor(
		"publish",
		ui.column {
			id = "org-catalog-publish-section",
			w_full = true,
			ds.Settings.Section {
				title = ui.t("settings.org_catalog.publish.title") :: any,
				description = ui.t("settings.org_catalog.publish.description") :: any,
				ds.Settings.Group {
					ui.column {
						w_full = true,
						p = "$space.4",
						gap = "$space.3",
						ds.Segmented {
							id = "org-catalog-publish-kind",
							value = pub_kind,
							fill = true,
							label = ui.t("settings.org_catalog.publish.kind_label"),
							options = {
								{ value = "plugin", label = ui.t("settings.org_catalog.kinds.plugin") },
								{ value = "template", label = ui.t("settings.org_catalog.kinds.template") },
								{ value = "theme", label = ui.t("settings.org_catalog.kinds.theme") },
								{ value = "mcp", label = ui.t("settings.org_catalog.kinds.mcp") },
							},
						},
						ui.row {
							w_full = true,
							gap = "$space.2",
							items = "center",
							ds.Button {
								ui.t("settings.org_catalog.publish.choose_file"),
								tone = "secondary",
								size = "sm",
								on_click = pick_package_file,
							},
							ui.show(function(): boolean
								return pub_path:get() ~= ""
							end, ui.row {
								grow = 1,
								min_w = 0,
								gap = "$space.2",
								items = "center",
								ui.text {
									function(): string
										return basename(pub_path:get())
									end,
									font = "$font.mono",
									text_size = "$font.size.sm",
									color = "$text.secondary",
									grow = 1,
								},
								ds.Button {
									ui.t("common.clear"),
									tone = "ghost",
									size = "sm",
									on_click = function()
										pub_path:set("")
									end,
								},
							}),
						},
						ui.row {
							w_full = true,
							gap = "$space.2",
							ds.TextField {
								value = pub_id,
								label = ui.t("settings.org_catalog.publish.id_label"),
								placeholder = ui.t("settings.org_catalog.publish.id_placeholder"),
								grow = 2,
							},
							ds.TextField {
								value = pub_version,
								label = ui.t("settings.org_catalog.publish.version_label"),
								placeholder = "1.0.0",
								grow = 1,
							},
						},
						ds.TextField {
							value = pub_name,
							label = ui.t("settings.org_catalog.publish.name_label"),
							placeholder = ui.t("settings.org_catalog.publish.name_placeholder"),
							w_full = true,
						},
						ds.TextField {
							value = pub_description,
							label = ui.t("settings.org_catalog.publish.description_label"),
							placeholder = ui.t("settings.org_catalog.publish.description_placeholder"),
							w_full = true,
						},
						ui.row {
							w_full = true,
							gap = "$space.4",
							items = "center",
							flex_wrap = true,
							ui.row {
								gap = "$space.2",
								items = "center",
								ds.Switch {
									value = pub_recommended,
									label = ui.t("settings.org_catalog.publish.recommended_label"),
								},
								ui.text {
									ui.t("settings.org_catalog.publish.recommended_label"),
									text_size = "$font.size.sm",
									color = "$text.secondary",
								},
							},
							ui.row {
								gap = "$space.2",
								items = "center",
								ds.Switch {
									value = pub_auto_load,
									label = ui.t("settings.org_catalog.publish.auto_load_label"),
								},
								ui.text {
									ui.t("settings.org_catalog.publish.auto_load_label"),
									text_size = "$font.size.sm",
									color = "$text.secondary",
								},
							},
						},
						ui.row {
							w_full = true,
							justify = "end",
							ds.Button {
								ui.t("settings.org_catalog.publish.submit"),
								tone = "primary",
								size = "md",
								busy = function(): boolean
									return pub_busy:get()
								end,
								disabled = function(): boolean
									if pub_busy:get() then
										return true
									end
									local has_meta = trim(pub_id:get()) ~= "" and trim(pub_version:get()) ~= ""
									return not has_meta and trim(pub_path:get()) == ""
								end,
								on_click = submit_publish,
							},
						},
					},
				},
			},
		}
	))
end

local function dialogs(): { Node }
	return {
		ds.Dialog {
			open = revoke_confirm,
			tone = "danger",
			title = ui.t("settings.org_catalog.keys.revoke_title"),
			body = ui.t("settings.org_catalog.keys.revoke_body"),
			confirm = {
				label = ui.t("settings.org_catalog.keys.revoke"),
				keep_open = true,
				busy = function(): boolean
					return revoke_busy:get()
				end,
				on_click = revoke_key,
			},
		},
		ds.Dialog {
			open = delete_confirm,
			tone = "danger",
			title = function(): string
				local target = deleting_item:get()
				return ui.t("settings.org_catalog.catalog.delete_title", { name = if target then target.name else "" }):get()
			end,
			body = ui.t("settings.org_catalog.catalog.delete_body"),
			confirm = {
				label = ui.t("common.delete"),
				keep_open = true,
				busy = function(): boolean
					return delete_busy:get()
				end,
				on_click = delete_item,
			},
		},
	}
end

local function page_kind(): string
	if auth.state:get() ~= "signed_in" or not org_catalog.active_org() then
		return "none"
	end
	if store.org:get() == nil and store.state("org") == "ready" then
		return "none"
	end
	return "ready"
end

function M.load()
	visits.once("org_catalog", function()
		if org_catalog.active_org() then
			store.load_org()
			store.load_members()
			if not store.policies:peek() then
				store.load_policies()
			end
			org_catalog.load()
		end
	end)
end

function M.body(): Node
	M.load()
	return ui.column {
		id = "settings-organization-catalog-tab",
		w_full = true,
		gap = "$space.6",
		ui.presence(page_kind, function(kind: string): Node
			if kind == "none" then
				local function open_create()
					local switcher: any = boundary.load("@app/screens/shell/org_switcher")
					if switcher and switcher.open_create then
						switcher.open_create()
					end
				end
				local function open_join()
					local switcher: any = boundary.load("@app/screens/shell/org_switcher")
					if switcher and switcher.open_join then
						switcher.open_join(nil)
					end
				end
				local create_action = {
					icon = "plus" :: any,
					label = ui.t("shell.org_switcher.create_org_button") :: any,
					on_click = open_create,
				}
				local join_action = {
					label = ui.t("shell.org_switcher.join_team_button") :: any,
					on_click = open_join,
				}
				return ui.show(
					auth.signed_in,
					ui.show(
						auth.is_native,
						ds.EmptyState {
							icon = "shield-check",
							title = ui.t("settings.org_catalog.no_org") :: any,
							body = ui.t("settings.org_catalog.no_org_body") :: any,
							action = create_action,
							secondary = join_action,
							size = "sm",
						},
						ds.EmptyState {
							icon = "shield-check",
							title = ui.t("settings.org_catalog.no_org") :: any,
							body = ui.t("settings.org_catalog.no_org_body") :: any,
							action = create_action,
							size = "sm",
						}
					),
					ds.EmptyState {
						icon = "shield-check",
						title = ui.t("settings.org_catalog.no_org") :: any,
						body = ui.t("settings.org_catalog.no_org_body") :: any,
						size = "sm",
					}
				)
			end
			return ui.column {
				w_full = true,
				gap = "$space.6",
				keys_section(),
				catalog_section(),
				publish_section(),
			}
		end, { w_full = true }),
	}
end

function M.dialogs(): Node
	return ui.column { table.unpack(dialogs()) }
end

function M.view(): Node
	return ds.Settings.Page {
		title = ui.t("settings.org_catalog.title"),
		description = function(): string
			local name = org_catalog.org_name()
			if name then
				return ui.t("settings.org_catalog.description_named", { org = name }):get()
			end
			return ui.t("settings.org_catalog.description"):get()
		end,
		M.body(),
		table.unpack(dialogs()),
	}
end

return M
