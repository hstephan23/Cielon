-- Settings → Account (native cryptographic identity, E2EE device pairing, recovery key, and encrypted team bookmarks sync).

local ds = require("@ds")
local api = require("@account/api")
local auth = require("@account/auth")
local toast = require("@ds/toast")
local store = require("@app/screens/settings/store")

local M = {}

local snapshot = ui.state("native_id_snapshot", nil :: any)
local devices = ui.state("native_id_devices", {} :: { any })
local current_device_id = ui.state("native_id_current_device", nil :: string?)
local devices_loading = ui.state("native_id_devices_loading", false)
local sync_busy = ui.state("native_id_sync_busy", false)

-- Recovery key export & restore dialogs
local export_open = ui.state("native_id_export_open", false)
local exported_key = ui.state("native_id_exported_key", "")
local export_busy = ui.state("native_id_export_busy", false)

local restore_open = ui.state("native_id_restore_open", false)
local restore_input = ui.state("native_id_restore_input", "")
local restore_error = ui.state("native_id_restore_error", nil :: string?)
local restore_busy = ui.state("native_id_restore_busy", false)

-- Initiator pairing dialog ("Pair a new device")
local pair_start_open = ui.state("native_pair_start_open", false)
local pair_start_busy = ui.state("native_pair_start_busy", false)
local pair_session = ui.state("native_pair_session", nil :: any)
local pair_status = ui.state("native_pair_status", nil :: any)
local pair_grant_full = ui.state("native_pair_grant_full", false)
local pair_start_error = ui.state("native_pair_start_error", nil :: string?)
local pair_start_gen = 0

-- Requester pairing dialog ("Link this device" + cielon://pair?... deep links)
local pair_join_open = ui.state("native_pair_join_open", false)
local pair_join_input = ui.state("native_pair_join_input", "")
local pair_join_name = ui.state("native_pair_join_name", "")
local pair_join_busy = ui.state("native_pair_join_busy", false)
local pair_join_pending = ui.state("native_pair_join_pending", nil :: any)
local pair_join_error = ui.state("native_pair_join_error", nil :: string?)
local pair_join_gen = 0

local function err_text(err: any): string
	if type(err) == "string" and err ~= "" then
		return err
	elseif (type(err) == "table" or type(err) == "userdata") and type(err.message) == "string" and err.message ~= "" then
		return err.message
	end
	return store.says("failed")
end

local function has_root_key(): boolean
	local s = snapshot:get()
	return s ~= nil and s.hasRootKey == true
end

function M.load_devices()
	if devices_loading:peek() then
		return
	end
	devices_loading:set(true)
	local ok, call = pcall(api.list_native_devices, nil)
	if not ok or not call then
		devices_loading:set(false)
		return
	end
	call:after(function(res: any)
		devices_loading:set(false)
		if type(res) == "table" then
			devices:set(res.devices or {})
			current_device_id:set(res.currentDeviceId)
		end
	end, function()
		devices_loading:set(false)
	end)
end

function M.load()
	local ok, call = pcall(api.native_identity)
	if ok and call then
		call:after(function(snap: any)
			if type(snap) == "table" then
				snapshot:set(snap)
			end
		end, function() end)
	end
	if store.org:peek() ~= nil then
		M.load_devices()
	end
end

local function poll_initiator(gen: number, session_id: string)
	if gen ~= pair_start_gen or not pair_start_open:peek() then
		return
	end
	api.poll_device_pairing(session_id):after(function(st: any)
		if gen ~= pair_start_gen or not pair_start_open:peek() then
			return
		end
		pair_status:set(st)
		local status = if type(st) == "table" then st.status else nil
		if status == "waiting" then
			ui.after(2000, function()
				poll_initiator(gen, session_id)
			end)
		elseif status == "expired" then
			pair_start_error:set(ui.t("settings.profile.native.pair_expired"):get())
		end
	end, function()
		if gen == pair_start_gen and pair_start_open:peek() then
			ui.after(2500, function()
				poll_initiator(gen, session_id)
			end)
		end
	end)
end

function M.open_pair_start()
	pair_start_gen += 1
	local gen = pair_start_gen
	pair_session:set(nil)
	pair_status:set(nil)
	pair_grant_full:set(false)
	pair_start_error:set(nil)
	pair_start_busy:set(true)
	pair_start_open:set(true)
	api.start_device_pairing(nil):after(function(started: any)
		if gen ~= pair_start_gen then
			return
		end
		pair_start_busy:set(false)
		pair_session:set(started)
		if type(started) == "table" and type(started.sessionId) == "string" then
			poll_initiator(gen, started.sessionId)
		end
	end, function(err: any)
		if gen ~= pair_start_gen then
			return
		end
		pair_start_busy:set(false)
		pair_start_error:set(err_text(err))
	end)
end

local function approve_initiator()
	local sess = pair_session:peek()
	if not sess or type(sess.sessionId) ~= "string" or pair_start_busy:peek() then
		return
	end
	pair_start_busy:set(true)
	pair_start_error:set(nil)
	api.approve_device_pairing(sess.sessionId, pair_grant_full:peek()):after(function()
		pair_start_busy:set(false)
		pair_start_gen += 1
		pair_start_open:set(false)
		toast.show { title = ui.t("settings.profile.native.pair_approved_toast"):get(), tone = "success" }
		M.load_devices()
	end, function(err: any)
		pair_start_busy:set(false)
		pair_start_error:set(err_text(err))
	end)
end

local function deny_initiator()
	local sess = pair_session:peek()
	pair_start_gen += 1
	pair_start_open:set(false)
	if sess and type(sess.sessionId) == "string" then
		pcall(function()
			api.deny_device_pairing(sess.sessionId)
		end)
	end
end

local function poll_requester(gen: number, session_id: string)
	if gen ~= pair_join_gen or not pair_join_open:peek() then
		return
	end
	api.complete_device_pairing(session_id):after(function(res: any)
		if gen ~= pair_join_gen or not pair_join_open:peek() then
			return
		end
		local st = if type(res) == "table" then res.status else nil
		if st == "pending" then
			ui.after(2000, function()
				poll_requester(gen, session_id)
			end)
		elseif st == "completed" then
			pair_join_gen += 1
			pair_join_open:set(false)
			pair_join_pending:set(nil)
			pair_join_input:set("")
			local imported = if type(res.teamsImported) == "number" then res.teamsImported else 0
			toast.show {
				title = ui.t("settings.profile.native.pair_joined_toast", { count = tostring(imported) }):get(),
				tone = "success",
			}
			M.load()
			store.load_orgs()
		elseif st == "denied" then
			pair_join_pending:set(nil)
			pair_join_error:set(ui.t("settings.profile.native.pair_denied"):get())
		else
			pair_join_pending:set(nil)
			pair_join_error:set(ui.t("settings.profile.native.pair_expired"):get())
		end
	end, function(err: any)
		if gen == pair_join_gen and pair_join_open:peek() then
			pair_join_error:set(err_text(err))
		end
	end)
end

local function submit_pair_join()
	if pair_join_busy:peek() then
		return
	end
	local raw = string.match(pair_join_input:peek(), "^%s*(.-)%s*$") or ""
	if raw == "" then
		pair_join_error:set(ui.t("settings.profile.native.pair_code_empty"):get())
		return
	end
	local dev_name = string.match(pair_join_name:peek(), "^%s*(.-)%s*$") or ""
	pair_join_gen += 1
	local gen = pair_join_gen
	pair_join_busy:set(true)
	pair_join_error:set(nil)
	api.request_device_pairing(raw, nil, if dev_name ~= "" then dev_name else nil):after(function(pending: any)
		if gen ~= pair_join_gen then
			return
		end
		pair_join_busy:set(false)
		pair_join_pending:set(pending)
		if type(pending) == "table" and type(pending.sessionId) == "string" then
			poll_requester(gen, pending.sessionId)
		end
	end, function(err: any)
		if gen ~= pair_join_gen then
			return
		end
		pair_join_busy:set(false)
		pair_join_error:set(err_text(err))
	end)
end

function M.open_pair_join(prefill: string?)
	pair_join_gen += 1
	pair_join_input:set(prefill or "")
	pair_join_name:set("")
	pair_join_pending:set(nil)
	pair_join_error:set(nil)
	pair_join_busy:set(false)
	pair_join_open:set(true)
	if prefill and prefill ~= "" then
		ui.after(0, submit_pair_join)
	end
end

local function open_export_recovery()
	if export_busy:peek() then
		return
	end
	export_busy:set(true)
	api.export_recovery_key():after(function(key: any)
		export_busy:set(false)
		if type(key) == "string" and key ~= "" then
			exported_key:set(key)
			export_open:set(true)
		end
	end, function(err: any)
		export_busy:set(false)
		toast.show { title = err_text(err), tone = "danger" }
	end)
end

local function submit_restore_recovery()
	if restore_busy:peek() then
		return
	end
	local key = string.match(restore_input:peek(), "^%s*(.-)%s*$") or ""
	if key == "" then
		restore_error:set(ui.t("settings.profile.native.restore_empty"):get())
		return
	end
	restore_busy:set(true)
	restore_error:set(nil)
	api.restore_recovery_key(key):after(function(snap: any)
		restore_busy:set(false)
		restore_open:set(false)
		restore_input:set("")
		if type(snap) == "table" then
			snapshot:set(snap)
		end
		toast.show { title = ui.t("settings.profile.native.restore_success"):get(), tone = "success" }
		M.load()
		store.load_orgs()
	end, function(err: any)
		restore_busy:set(false)
		restore_error:set(err_text(err))
	end)
end

local function sync_bookmarks()
	if sync_busy:peek() then
		return
	end
	sync_busy:set(true)
	api.sync_team_bookmarks(nil):after(function(res: any)
		sync_busy:set(false)
		local total = if type(res) == "table" and type(res.teamsCount) == "number" then res.teamsCount else 0
		local imported = if type(res) == "table" and type(res.importedFromRemote) == "number" then res.importedFromRemote else 0
		toast.show {
			title = ui.t("settings.profile.native.sync_success", { total = tostring(total), imported = tostring(imported) }):get(),
			tone = "success",
		}
		store.load_orgs()
	end, function(err: any)
		sync_busy:set(false)
		toast.show { title = err_text(err), tone = "danger" }
	end)
end

local function revoke_device(dev_id: string)
	api.revoke_native_device(dev_id, nil):after(function()
		toast.show { title = ui.t("settings.profile.native.device_revoked"):get(), tone = "success" }
		M.load_devices()
	end, function(err: any)
		toast.show { title = err_text(err), tone = "danger" }
	end)
end

function M.pair_join_dialog(): Node
	return ds.Dialog {
		open = pair_join_open,
		title = ui.t("settings.profile.native.link_device_title"),
		body = ui.t("settings.profile.native.link_device_body"),
		size = "md",
		confirm = {
			label = function(): string
				return if pair_join_pending:get()
					then ui.t("settings.profile.native.pair_waiting_button"):get()
					else ui.t("settings.profile.native.link_device_confirm"):get()
			end :: any,
			keep_open = true,
			busy = function(): boolean
				return pair_join_busy:get() or pair_join_pending:get() ~= nil
			end,
			on_click = function()
				if pair_join_pending:peek() == nil then
					submit_pair_join()
				end
			end,
		},
		ui.column {
			w_full = true,
			gap = "$space.3",
			ui.show(function()
				return pair_join_pending:get() == nil
			end, ui.column {
				w_full = true,
				gap = "$space.2",
				ds.TextField {
					value = pair_join_input,
					label = ui.t("settings.profile.native.pair_input_label"),
					placeholder = ui.t("settings.profile.native.pair_input_placeholder"),
					w_full = true,
					autofocus = true,
					on_commit = submit_pair_join,
				},
				ds.TextField {
					value = pair_join_name,
					label = ui.t("settings.profile.native.pair_device_name_label"),
					placeholder = ui.t("settings.profile.native.pair_device_name_placeholder"),
					w_full = true,
				},
			}),
			ui.show(function()
				return pair_join_pending:get() ~= nil
			end, ds.Callout {
				tone = "accent",
				title = function(): string
					local p = pair_join_pending:get()
					return ui.t("settings.profile.native.sas_title", { sas = if p then p.sas or "" else "" }):get()
				end :: any,
				body = ui.t("settings.profile.native.sas_requester_body") :: any,
			}),
			ui.show(function()
				return pair_join_error:get() ~= nil
			end, ui.text {
				function()
					return pair_join_error:get() or ""
				end,
				text_size = "$font.size.sm",
				color = "$zeron.tone.danger.ink",
				wrap = true,
			}),
		},
	}
end

local function pair_start_dialog(): Node
	return ds.Dialog {
		open = pair_start_open,
		title = ui.t("settings.profile.native.pair_device_title"),
		body = ui.t("settings.profile.native.pair_device_body"),
		size = "md",
		confirm = {
			label = function(): string
				local st = pair_status:get()
				return if st and st.status == "requested"
					then ui.t("settings.profile.native.pair_approve"):get()
					else ui.t("settings.profile.native.copy_pair_code"):get()
			end :: any,
			keep_open = true,
			busy = function(): boolean
				return pair_start_busy:get()
			end,
			on_click = function()
				local st = pair_status:peek()
				if st and st.status == "requested" then
					approve_initiator()
					return
				end
				local sess = pair_session:peek()
				if sess and type(sess.shortCode) == "string" then
					ui.clipboard.set(sess.shortCode)
					toast.show { title = ui.t("settings.profile.native.pair_code_copied"):get(), tone = "success" }
				end
			end,
		},
		ui.column {
			w_full = true,
			gap = "$space.3",
			ui.show(function(): boolean
				local sess = pair_session:get()
				local st = pair_status:get()
				return sess ~= nil and (st == nil or st.status == "waiting")
			end, ui.column {
				w_full = true,
				gap = "$space.2",
				ds.Callout {
					tone = "neutral",
					title = function(): string
						local sess = pair_session:get()
						return if sess then sess.shortCode or "" else ""
					end :: any,
					body = ui.t("settings.profile.native.pair_waiting_body") :: any,
				},
				ui.row {
					w_full = true,
					gap = "$space.2",
					ds.Button {
						ui.t("settings.profile.native.copy_pair_link"),
						tone = "secondary",
						size = "sm",
						on_click = function()
							local sess = pair_session:peek()
							if sess and type(sess.pairUrl) == "string" then
								ui.clipboard.set(sess.pairUrl)
								toast.show { title = ui.t("settings.profile.native.pair_link_copied"):get(), tone = "success" }
							end
						end,
					},
				},
			}),
			ui.show(function(): boolean
				local st = pair_status:get()
				return st ~= nil and st.status == "requested"
			end, ui.column {
				w_full = true,
				gap = "$space.2",
				ds.Callout {
					tone = "accent",
					title = function(): string
						local st = pair_status:get()
						return ui.t("settings.profile.native.sas_title", { sas = if st then st.sas or "" else "" }):get()
					end :: any,
					body = function(): string
						local st = pair_status:get()
						local name = if st and st.requesterName and st.requesterName ~= "" then st.requesterName else "New device"
						local plat = if st and st.requesterPlatform and st.requesterPlatform ~= "" then st.requesterPlatform else "unknown"
						return ui.t("settings.profile.native.sas_initiator_body", { device = name, platform = plat }):get()
					end :: any,
				},
				ds.Settings.Row {
					label = ui.t("settings.profile.native.grant_full_label") :: any,
					description = ui.t("settings.profile.native.grant_full_description") :: any,
					control = ds.Switch {
						value = pair_grant_full,
						label = ui.t("settings.profile.native.grant_full_label"),
					},
				},
				ui.row {
					w_full = true,
					justify = "end",
					ds.Button {
						ui.t("settings.profile.native.pair_deny"),
						tone = "ghost",
						size = "sm",
						on_click = deny_initiator,
					},
				},
			}),
			ui.show(function()
				return pair_start_error:get() ~= nil
			end, ui.text {
				function()
					return pair_start_error:get() or ""
				end,
				text_size = "$font.size.sm",
				color = "$zeron.tone.danger.ink",
				wrap = true,
			}),
		},
	}
end

local function device_row(_d: any, _i: number, dev: State<any>): Node
	local id = dev:peek().deviceId or ""
	return ds.Settings.Row {
		label = function(): string
			local cur = dev:get()
			return if cur.deviceName and cur.deviceName ~= "" then cur.deviceName else cur.deviceId or ""
		end,
		description = function(): string
			local cur = dev:get()
			local plat = cur.platform or "unknown"
			local state = if cur.revokedAt ~= nil
				then ui.t("settings.profile.native.device_status_revoked"):get()
				else ui.t("settings.profile.native.device_status_active"):get()
			return `{plat} · {state}`
		end,
		badge = ui.row {
			gap = "$space.1",
			items = "center",
			ds.Badge {
				function(): string
					local cur = dev:get()
					return if cur.tier == "full"
						then ui.t("settings.profile.native.tier_primary"):get()
						else ui.t("settings.profile.native.tier_delegate"):get()
				end,
				size = "sm",
				tone = "neutral",
			},
			ui.show(function(): boolean
				return current_device_id:get() == id
			end, ds.Badge { ui.t("settings.profile.devices.this"), size = "sm" }),
		},
		control = ui.show(function(): boolean
			local cur = dev:get()
			return has_root_key() and current_device_id:get() ~= id and cur.revokedAt == nil
		end, ds.Button {
			ui.t("settings.profile.native.revoke_device"),
			tone = "ghost",
			size = "sm",
			on_click = function()
				revoke_device(id)
			end,
		}),
	}
end

function M.sections(): Node
	return ui.show(auth.is_native, ui.column {
		w_full = true,
		gap = "$space.4",
		ds.Settings.Section {
			title = ui.t("settings.profile.native.title") :: any,
			description = ui.t("settings.profile.native.description") :: any,
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("settings.profile.native.id_label") :: any,
					description = function(): string
						local s = snapshot:get()
						local u = auth.user:get()
						return (s and s.userId) or (u and u.id) or "…"
					end,
					badge = ds.Badge {
						function(): string
							return if has_root_key()
								then ui.t("settings.profile.native.tier_primary"):get()
								else ui.t("settings.profile.native.tier_delegate"):get()
						end,
						size = "sm",
						tone = "neutral",
					},
					control = ds.Button {
						ui.t("settings.profile.native.copy_id"),
						tone = "secondary",
						size = "sm",
						on_click = function()
							local s = snapshot:peek()
							local u = auth.user:peek()
							local cid = (s and s.userId) or (u and u.id)
							if type(cid) == "string" and cid ~= "" then
								ui.clipboard.set(cid)
								toast.show { title = ui.t("settings.profile.native.id_copied"):get(), tone = "success" }
							end
						end,
					},
				},
				ds.Settings.Row {
					label = ui.t("settings.profile.native.recovery_label") :: any,
					description = ui.t("settings.profile.native.recovery_description") :: any,
					control = ui.row {
						gap = "$space.2",
						items = "center",
						ui.show(has_root_key, ds.Button {
							ui.t("settings.profile.native.export_recovery"),
							tone = "secondary",
							size = "sm",
							busy = export_busy,
							on_click = open_export_recovery,
						}),
						ds.Button {
							ui.t("settings.profile.native.restore_recovery"),
							tone = "ghost",
							size = "sm",
							on_click = function()
								restore_input:set("")
								restore_error:set(nil)
								restore_open:set(true)
							end,
						},
					},
				},
				ui.show(has_root_key, ds.Settings.Row {
					label = ui.t("settings.profile.native.sync_label") :: any,
					description = ui.t("settings.profile.native.sync_description") :: any,
					control = ds.Button {
						ui.t("settings.profile.native.sync_button"),
						tone = "secondary",
						size = "sm",
						busy = sync_busy,
						on_click = sync_bookmarks,
					},
				}),
			},
		},
		ds.Settings.Section {
			title = ui.t("settings.profile.native.pairing_title") :: any,
			description = ui.t("settings.profile.native.pairing_description") :: any,
			trail = ui.row {
				gap = "$space.2",
				items = "center",
				ui.show(has_root_key, ds.Button {
					ui.t("settings.profile.native.pair_new_device"),
					tone = "secondary",
					size = "sm",
					on_click = M.open_pair_start,
				}),
				ds.Button {
					ui.t("settings.profile.native.link_this_device"),
					tone = "ghost",
					size = "sm",
					on_click = function()
						M.open_pair_join(nil)
					end,
				},
				ds.IconButton {
					icon = "refresh",
					label = ui.t("settings.profile.native.refresh_devices"),
					size = "sm",
					on_click = M.load_devices,
				},
			},
			ui.show(function(): boolean
				return #devices:get() > 0
			end, ds.Settings.Each(devices, device_row, {
				key = function(d: any): string
					return d.deviceId or ""
				end,
			})),
		},
		pair_start_dialog(),
		ds.Dialog {
			open = export_open,
			title = ui.t("settings.profile.native.export_title"),
			body = ui.t("settings.profile.native.export_body"),
			size = "md",
			confirm = {
				label = ui.t("settings.profile.native.copy_recovery_key"),
				on_click = function()
					ui.clipboard.set(exported_key:peek())
					toast.show { title = ui.t("settings.profile.native.recovery_copied"):get(), tone = "success" }
				end,
			},
			ds.Callout {
				tone = "warning",
				title = ui.t("settings.profile.native.recovery_warning_title") :: any,
				body = function(): string
					return exported_key:get()
				end :: any,
			},
		},
		ds.Dialog {
			open = restore_open,
			title = ui.t("settings.profile.native.restore_title"),
			body = ui.t("settings.profile.native.restore_body"),
			size = "md",
			confirm = {
				label = ui.t("settings.profile.native.restore_confirm"),
				keep_open = true,
				busy = function(): boolean
					return restore_busy:get()
				end,
				on_click = submit_restore_recovery,
			},
			ui.column {
				w_full = true,
				gap = "$space.2",
				ds.TextField {
					value = restore_input,
					label = ui.t("settings.profile.native.recovery_label"),
					placeholder = "CLN-REC-XXXX-...",
					w_full = true,
					autofocus = true,
					on_commit = submit_restore_recovery,
				},
				ui.show(function()
					return restore_error:get() ~= nil
				end, ui.text {
					function()
						return restore_error:get() or ""
					end,
					text_size = "$font.size.sm",
					color = "$zeron.tone.danger.ink",
					wrap = true,
				}),
			},
		},
	})
end

return M
