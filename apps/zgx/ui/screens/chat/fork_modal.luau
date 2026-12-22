--!strict

local auth = require("@account/auth")
local cloud = require("@account/cloud")
local multiplayer = require("@account/multiplayer")
local org_cloud = require("@account/org_cloud")
local sessions = require("@account/sessions")
local chat_store = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")
local settings_store = require("@app/screens/settings/store")
local ds = require("@ds")
local ds_select = require("@ds/select")
local locale = require("@ds/locale")

local M = {}

export type TargetKind = "local_space" | "cloud"
export type CloudScope = "personal" | "org"

local modal_used = ui.shared("chat.fork_modal_used", false)
local open = ui.state("chat_fork_modal_open", false)
local source_chat_id = ui.state("chat_fork_source_chat_id", "")
local at_message_id = ui.state("chat_fork_at_message_id", nil :: string?)
local target_kind = ui.state("chat_fork_target_kind", "local_space" :: TargetKind)
local cloud_scope = ui.state("chat_fork_cloud_scope", "personal" :: CloudScope)
local space_id = ui.state("chat_fork_space_id", nil :: string?)
local local_branch = ui.state("chat_fork_local_branch", "")
local create_worktree = ui.state("chat_fork_create_worktree", false)
local cloud_repo = ui.state("chat_fork_cloud_repo", "")
local cloud_branch = ui.state("chat_fork_cloud_branch", "")
local title_draft = ui.state("chat_fork_title", "")
local busy = ui.state("chat_fork_busy", false)
local error_msg = ui.state("chat_fork_error", nil :: string?)
local request_seq = 0
local open_org: string? = nil
local open_signed_in = false

local function current_org(): string?
	local a = auth.account:peek() :: any
	return if type(a) == "table" then a.organization_id else nil
end

local function trim(s: string?): string
	if type(s) ~= "string" then
		return ""
	end
	return string.match(s, "^%s*(.-)%s*$") or ""
end

local function error_message(err: any): string
	local s = if type(err) == "table" and type(err.message) == "string"
		then err.message
		elseif type(err) == "string" then err
		else tostring(err or "")
	if s == "policy_denied" then
		return locale.s("multiplayer.error.policy_denied")
	elseif s == "forbidden" then
		return locale.s("multiplayer.error.forbidden")
	elseif s == "frozen" then
		return locale.s("multiplayer.error.frozen")
	elseif s == "not_found" then
		return locale.s("multiplayer.fork.error_not_found")
	elseif s == "invalid" then
		return locale.s("multiplayer.fork.error_invalid")
	elseif s == "offline" then
		return locale.s("multiplayer.error.offline")
	elseif s == "stale" then
		return locale.s("multiplayer.error.stale")
	elseif s == "outdated" then
		return locale.s("multiplayer.fork.error_outdated")
	elseif s == "member_spend_cap_exceeded" then
		return locale.s("account.org_cloud.errors.cap_exceeded")
	elseif s == "org_cloud_disabled" then
		return locale.s("account.org_cloud.errors.disabled")
	elseif s == "local_vault_leases_disabled" then
		return locale.s("account.org_cloud.errors.leases_disabled")
	elseif s == "membership_revoked" then
		return locale.s("account.org_cloud.errors.membership_revoked")
	elseif string.find(s, " ", 1, true) then
		return s
	end
	return locale.s("multiplayer.fork.error_generic")
end

local function find_project(projects: { sessions.Project }, id: string?): string?
	if not id or id == "" then
		return nil
	end
	for _, p in projects do
		if p.id == id then
			return p.id
		end
	end
	return nil
end

function M.open_for(chat_id: string, msg_id: string?)
	if chat_id == "" or not settings_store.features:peek().driving then
		return
	end
	if auth.signed_in:peek() and not settings_store.policies:peek() then
		settings_store.load_policies()
	end
	local share = multiplayer.peek_share_for(chat_id)
	local sess = chat_store.session:peek()
	local projects = sessions.projects:peek()
	local default_space = find_project(projects, if share then share.space_id else nil)
		or find_project(projects, if sess and sess.id == chat_id then sess.project else nil)
		or (if #projects > 0 then projects[1].id else nil)
	local default_branch = if share and share.branch and share.branch ~= ""
		then share.branch
		elseif sess and sess.id == chat_id and sess.branch and sess.branch ~= "" then sess.branch
		else ""
	local default_repo = if share and share.github_repo and share.github_repo ~= "" then share.github_repo else ""

	local acc: any = auth.account:peek()
	request_seq += 1
	open_org = if type(acc) == "table" then acc.organization_id else nil
	open_signed_in = type(acc) == "table" and acc.state == "signed_in"
	local org_cloud_allowed = settings_store.features:peek().orgCloud
	local default_scope: CloudScope = if (
			(share and share.host_kind == "org_cloud")
			or (sess and sess.id == chat_id and cloud.is_org_device((sess :: any).device))
			or (org_cloud.on() and not cloud.on())
		)
		and org_cloud.on()
		and org_cloud_allowed
		then "org"
		else "personal"

	ui.batch(function()
		source_chat_id:set(chat_id)
		at_message_id:set(if msg_id and msg_id ~= "" then msg_id else nil)
		target_kind:set(if #projects > 0 then "local_space" else "cloud")
		cloud_scope:set(default_scope)
		space_id:set(default_space)
		local_branch:set("")
		create_worktree:set(false)
		cloud_repo:set(default_repo)
		cloud_branch:set(default_branch)
		title_draft:set("")
		busy:set(false)
		error_msg:set(nil)
		modal_used:set(true)
		open:set(true)
	end)
end

function M.Modal(): Node
	ui.effect(function()
		local acc = auth.account:get() :: auth.Account
		if not open:peek() then
			return
		end
		local cur_org = acc.organization_id
		if cur_org ~= open_org or (open_signed_in and acc.state ~= "signed_in") then
			request_seq += 1
			open_org = nil
			open_signed_in = false
			ui.batch(function()
				busy:set(false)
				error_msg:set(nil)
				open:set(false)
			end)
		end
	end)

	ui.effect(function()
		local f = settings_store.features:get()
		if open:peek() and not f.driving then
			request_seq += 1
			open_org = nil
			open_signed_in = false
			ui.batch(function()
				busy:set(false)
				error_msg:set(nil)
				open:set(false)
			end)
			return
		end
		if not f.orgCloud and cloud_scope:peek() == "org" then
			cloud_scope:set("personal")
		end
	end)

	ui.effect(function()
		if not open:get() then
			request_seq += 1
			open_org = nil
			open_signed_in = false
			if busy:peek() then
				busy:set(false)
			end
			return
		end
		local src = source_chat_id:get()
		if src == "" then
			return
		end
		local function close_deleted()
			request_seq += 1
			open_org = nil
			open_signed_in = false
			ui.batch(function()
				busy:set(false)
				error_msg:set(nil)
				open:set(false)
			end)
		end
		if multiplayer.removed_reason_for(src) == "chat_deleted" or multiplayer.is_former_non_owner_share(src) then
			close_deleted()
			return
		end
		local sess = chat_store.session:get()
		if sess and sess.id == src and (sess.state == "deleted" or sess.state == "revoked" or sess.state == "missing") then
			close_deleted()
			return
		end
		if multiplayer.state:get() == "ready" and sessions.state:get() == "ready" then
			if multiplayer.share_for(src) == nil then
				local owned = false
				for _, c in sessions.now:get().chats do
					if c.id == src then
						owned = true
						break
					end
				end
				if not owned then
					for _, c in sessions.now:get().archived or {} do
						if c.id == src then
							owned = true
							break
						end
					end
				end
				if not owned then
					close_deleted()
				end
			end
		end
	end)
	local space_options = ui.computed(function(): { ds_select.Option }
		local devs: { [string]: string } = {}
		for _, d in sessions.devices:get() do
			devs[d.id] = d.name
		end
		local out: { ds_select.Option } = {}
		for _, p in sessions.projects:get() do
			table.insert(out, {
				value = p.id,
				label = p.name,
				icon = "folder",
				description = devs[p.device],
			})
		end
		return out
	end)

	local function is_busy(): boolean
		return busy:get()
	end

	local function can_submit(): boolean
		if busy:get() then
			return false
		end
		if not settings_store.features:get().driving then
			return false
		end
		if target_kind:get() == "local_space" then
			local sp = space_id:get()
			return sp ~= nil and sp ~= ""
		end
		if settings_store.features:get().orgCloud and (org_cloud.on() or org_cloud.offered()) and cloud_scope:get() == "org" then
			return org_cloud.on() and not org_cloud.cap_exceeded()
		end
		return true
	end

	local function submit()
		if not open:peek() or busy:peek() or not settings_store.features:peek().driving then
			return
		end
		local src = source_chat_id:peek()
		if src == "" then
			return
		end
		local kind = target_kind:peek()
		local target: multiplayer.ForkTarget
		if kind == "local_space" then
			local sp = space_id:peek()
			if not sp or sp == "" then
				error_msg:set(locale.s("multiplayer.fork.space_required"))
				return
			end
			local br = trim(local_branch:peek())
			target = {
				kind = "local_space",
				space_id = sp,
				branch = if br ~= "" then br else nil,
				create_worktree = create_worktree:peek(),
			}
		else
			local repo = trim(cloud_repo:peek())
			local br = trim(cloud_branch:peek())
			local org_cloud_enabled = settings_store.features:peek().orgCloud and (org_cloud.on() or org_cloud.offered())
			local chosen_scope: CloudScope? = if org_cloud_enabled
				then cloud_scope:peek()
				elseif cloud.on() then "personal"
				else nil
			target = {
				kind = "cloud",
				repo_url = if repo ~= "" then repo else nil,
				branch = if br ~= "" then br else nil,
				scope = chosen_scope,
			}
		end
		local title = trim(title_draft:peek())
		local params: multiplayer.ForkChatParams = {
			source_chat_id = src,
			at_message_id = at_message_id:peek(),
			target = target,
			title = if title ~= "" then title else nil,
		}
		request_seq += 1
		local seq = request_seq
		local req_org = open_org
		local req_src = src
		local function is_current(): boolean
			return seq == request_seq
				and open:peek()
				and current_org() == req_org
				and source_chat_id:peek() == req_src
		end
		busy:set(true)
		error_msg:set(nil)
		multiplayer
			.fork_chat(params)
			:after(function(res: any)
				if not is_current() then
					return
				end
				busy:set(false)
				open:set(false)
				if type(res) == "table" and type(res.chat_id) == "string" and res.chat_id ~= "" then
					route.open_session(res.chat_id)
				end
			end, function(err: any)
				if not is_current() then
					return
				end
				busy:set(false)
				error_msg:set(error_message(err))
			end)
	end

	return ds.Dialog {
		open = open,
		title = locale.t("multiplayer.fork.modal_title"),
		body = locale.t("multiplayer.fork.modal_body"),
		icon = "git-branch",
		size = "md",
		hold = is_busy,
		confirm = {
			label = function(): string
				return if busy:get() then locale.s("multiplayer.fork.busy") else locale.s("multiplayer.fork.submit")
			end,
			keep_open = true,
			busy = is_busy,
			disabled = function(): boolean
				return not can_submit()
			end,
			on_click = submit,
		},
		ui.column {
			id = "fork-modal-body",
			w_full = true,
			gap = "$space.3",
			ds.Segmented {
				id = "fork-target-segmented",
				value = target_kind,
				fill = true,
				label = locale.t("multiplayer.fork.target_label"),
				options = {
					{ value = "local_space", label = locale.t("multiplayer.fork.target_local") },
					{ value = "cloud", label = locale.t("multiplayer.fork.target_cloud") },
				},
			},
			ui.presence(function(): string
				return target_kind:get()
			end, function(kind: string): Node
				if kind == "local_space" then
					return ui.column {
						id = "fork-local-fields",
						w_full = true,
						gap = "$space.3",
						ui.show(function(): boolean
							return #space_options:get() > 0
						end, ui.column {
							id = "fork-space-field",
							w_full = true,
							ds.Select {
								value = space_id,
								options = function(): { ds_select.Option }
									return space_options:get()
								end,
								label = locale.t("multiplayer.fork.space_label"),
								placeholder = locale.t("multiplayer.fork.space_placeholder"),
								disabled = is_busy,
								w_full = true,
							},
						}, ui.div {
							id = "fork-no-spaces",
							w_full = true,
							ds.Callout {
								tone = "neutral",
								title = locale.t("multiplayer.fork.no_spaces_title"),
								body = locale.t("multiplayer.fork.no_spaces_body"),
							},
						}),
						ui.column {
							id = "fork-local-branch-field",
							w_full = true,
							ds.TextField {
								value = local_branch,
								label = locale.t("multiplayer.fork.branch_label"),
								placeholder = locale.t("multiplayer.fork.branch_placeholder"),
								disabled = is_busy,
								w_full = true,
							},
						},
						ui.row {
							id = "fork-worktree-toggle",
							w_full = true,
							items = "center",
							gap = "$space.2",
							ui.column {
								grow = 1,
								min_w = 0,
								gap = "$zeron.space.hair",
								ui.text {
									locale.t("multiplayer.fork.create_worktree"),
									text_size = "$font.size.sm",
									weight = "$font.weight.medium",
									color = "$text.primary",
								},
								ui.text {
									locale.t("multiplayer.fork.create_worktree_desc"),
									text_size = "$font.size.xs",
									color = "$text.tertiary",
									wrap = true,
								},
							},
							ds.Switch {
								value = create_worktree,
								label = locale.t("multiplayer.fork.create_worktree"),
								disabled = is_busy,
							},
						},
					}
				end
				return ui.column {
					id = "fork-cloud-fields",
					w_full = true,
					gap = "$space.3",
					ui.show(function(): boolean
						return settings_store.features:get().orgCloud and (org_cloud.on() or org_cloud.offered())
					end, ui.column {
						id = "fork-cloud-scope-field",
						w_full = true,
						gap = "$space.2",
						ds.Segmented {
							id = "fork-cloud-scope-segmented",
							value = cloud_scope,
							fill = true,
							label = locale.t("multiplayer.fork.cloud_scope_label"),
							options = {
								{ value = "personal", label = locale.t("multiplayer.fork.scope_personal") },
								{
									value = "org",
									label = function(): string
										local name = org_cloud.org_name()
										if name then
											return locale.s("chat.where.org_cloud_named", { org = name })
										end
										return locale.s("chat.where.org_cloud")
									end,
								},
							},
						},
						ui.show(function(): boolean
							return cloud_scope:get() == "org" and (org_cloud.cap_exceeded() or not org_cloud.on())
						end, ui.div {
							id = "fork-org-cloud-notice",
							w_full = true,
							ds.Callout {
								tone = "warning",
								title = function(): string
									if org_cloud.cap_exceeded() then
										return locale.s("account.org_cloud.errors.cap_exceeded")
									end
									return locale.s("account.org_cloud.errors.disabled")
								end,
							},
						}),
					}),
					ui.column {
						id = "fork-cloud-repo-field",
						w_full = true,
						ds.TextField {
							value = cloud_repo,
							label = locale.t("multiplayer.fork.repo_url_label"),
							placeholder = locale.t("multiplayer.fork.repo_url_placeholder"),
							inputmode = "url",
							disabled = is_busy,
							w_full = true,
						},
					},
					ui.column {
						id = "fork-cloud-branch-field",
						w_full = true,
						ds.TextField {
							value = cloud_branch,
							label = locale.t("multiplayer.fork.branch_label"),
							placeholder = locale.t("multiplayer.fork.branch_placeholder"),
							disabled = is_busy,
							w_full = true,
						},
					},
				}
			end, { w_full = true }),
			ui.column {
				id = "fork-title-field",
				w_full = true,
				ds.TextField {
					value = title_draft,
					label = locale.t("multiplayer.fork.title_label"),
					placeholder = locale.t("multiplayer.fork.title_placeholder"),
					disabled = is_busy,
					w_full = true,
				},
			},
			ui.show(function(): boolean
				return at_message_id:get() ~= nil
			end, ui.text {
				function(): string
					return locale.s("multiplayer.fork.at_message_note", { id = at_message_id:get() or "" })
				end,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			}),
			ui.show(is_busy, ui.row {
				id = "fork-modal-busy",
				w_full = true,
				items = "center",
				gap = "$space.2",
				ds.ProgressRing { size = 14 },
				ui.text {
					locale.t("multiplayer.fork.busy_detail"),
					text_size = "$font.size.sm",
					color = "$text.secondary",
				},
			}),
			ui.show(function(): boolean
				return error_msg:get() ~= nil
			end, ui.div {
				id = "fork-modal-error",
				w_full = true,
				ds.Callout {
					tone = "danger",
					title = locale.t("multiplayer.fork.error_title"),
					body = function(): string
						return tostring(error_msg:get() or "")
					end,
				},
			}),
		},
	}
end

return M
