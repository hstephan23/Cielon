-- Settings → General: how the composer and conversations behave, where pull requests open, which model names threads, and this Mac's git settings: the shipping ap

local host = require("@app/screens/settings/host")
local ds = require("@ds")
local toast = require("@ds/toast")
local prefs = require("@app/screens/settings/prefs")
local search = require("@app/screens/settings/search")
local visits = require("@app/screens/settings/visits")
local chat = require("@app/screens/chat/store")
local language = require("@app/screens/language")
local streamer = require("@app/screens/shell/streamer")
local keys = require("@app/screens/shell/keys")

local storage = require("@app/screens/settings/worktree_storage")
local activity_page = require("@app/screens/settings/activity")
local sidebar_hidden = ui.shared("shell.sidebar_hidden", false)
local files_page = require("@app/screens/settings/files")

local M = {}

M.ID = "general"
M.TITLE = "General"
M.tab = ui.state("settings_general_tab", "behavior")

do
	local rows: { search.Row } = {
		{ key = "language", title = ui.t("settings.general.language.label"), section = ui.t("settings.general.tabs.behavior"), tab = "behavior", terms = ui.t("settings.general.language.terms") },
		{ key = "send_with", title = ui.t("settings.general.send_with.label"), section = ui.t("settings.general.tabs.behavior"), tab = "behavior", terms = ui.t("settings.general.send_with.terms") },
		{ key = "send_while_running", title = ui.t("settings.general.send_while_running.label"), section = ui.t("settings.general.tabs.behavior"), tab = "behavior", terms = ui.t("settings.general.send_while_running.terms") },
		{ key = "compact_mode", title = ui.t("settings.general.compact_mode.label"), section = ui.t("settings.general.tabs.behavior"), tab = "behavior", terms = ui.t("settings.general.compact_mode.terms") },
		{ key = "escape_stops", title = ui.t("settings.general.escape_stops.label"), section = ui.t("settings.general.tabs.behavior"), tab = "behavior", terms = ui.t("settings.general.escape_stops.terms") },
		{ key = "close_panel", title = ui.t("settings.general.close_panel.label"), section = ui.t("settings.general.tabs.behavior"), tab = "behavior", terms = ui.t("settings.general.close_panel.terms") },
		{ key = "keep_running", title = ui.t("settings.general.keep_running.label"), section = ui.t("settings.general.tabs.behavior"), tab = "behavior", terms = ui.t("settings.general.keep_running.terms") },
		{ key = "thread_naming", title = ui.t("settings.general.thread_naming.label"), section = ui.t("settings.general.tabs.behavior"), tab = "behavior", terms = ui.t("settings.general.thread_naming.terms") },
		{ key = "privacy", title = ui.t("settings.general.privacy"), tab = "privacy", terms = ui.t("settings.general.streamer_mode.terms") },
		{ key = "streamer_mode", title = ui.t("settings.general.streamer_mode.label"), section = ui.t("settings.general.privacy"), tab = "privacy", terms = ui.t("settings.general.streamer_mode.terms") },
		{ key = "streamer_hide_indicator", title = ui.t("settings.general.streamer_hide_indicator.label"), section = ui.t("settings.general.privacy"), tab = "privacy", terms = ui.t("settings.general.streamer_mode.terms") },
		{ key = "hide_emails", title = ui.t("settings.general.hide_emails.label"), section = ui.t("settings.general.privacy"), tab = "privacy", terms = ui.t("settings.general.hide_emails.terms") },
		{ key = "keep_chats_local", title = ui.t("settings.general.keep_chats_local.label"), section = ui.t("settings.general.privacy"), tab = "privacy", terms = ui.t("settings.general.keep_chats_local.terms") },
		{ key = "error_reporting", title = ui.t("settings.general.error_reporting.label"), section = ui.t("settings.general.privacy"), tab = "privacy", terms = ui.t("settings.general.error_reporting.terms") },
		{ key = "new_chat_worktree", title = ui.t("settings.general.new_chat_worktree.label"), section = ui.t("settings.general.git"), tab = "files_git", terms = ui.t("settings.general.new_chat_worktree.terms") },
		{ key = "worktree_storage", title = ui.t("settings.storage.enable"), section = ui.t("settings.storage.title"), tab = "files_git", terms = ui.t("settings.storage.terms") },
		{ key = "worktrees", title = ui.t("settings.general.worktrees.label"), section = ui.t("settings.general.git"), tab = "files_git", terms = ui.t("settings.general.worktrees.terms") },
	}
	ui.effect(function()
		local visible = table.clone(rows)
		if not sidebar_hidden:get() then
			for _, r in activity_page.SEARCH_ROWS do
				table.insert(visible, r)
			end
		end
		for _, r in files_page.SEARCH_ROWS do
			table.insert(visible, r)
		end
		search.index(M.ID, ui.t("settings.general.title"), ui.t("settings.general.terms"), visible)
	end)
	search.on_open(M.ID, function(hit: search.Hit)
		if hit.tab then
			M.tab:set(hit.tab)
		end
	end)
end

type Worktrees = {
	settings: { useCustomDirectory: boolean?, customDirectory: string? },
	defaultDirectory: string?,
	effectiveDirectory: string?,
	environmentOverride: string?,
}
type Titles = { harness: string?, model: string? }
local worktrees = ui.state("settings_worktrees", nil :: Worktrees?)
local titles = ui.state("settings_titles", nil :: Titles?)
type Background = { keepRunningAfterQuit: boolean }
local background = ui.state("settings_background", nil :: Background?)
local failed = ui.state("settings_engine_failed", {} :: { [string]: string })

local function engine(method: string, params: { [string]: any }?): any
	return host.call("settings.engine", { method = method, params = params or {} })
end

local function says(word: string?): Message
	if word == "outdated" then
		return ui.t("settings.engine.outdated")
	elseif word == "offline" then
		return ui.t("settings.engine.offline")
	end
	return ui.t("common.something_went_wrong")
end

local function load(name: string, method: string, into: State<any>)
	engine(method):after(function(v: any)
		into:set(v)
		failed:set_key(name, nil)
	end, function(err: any)
		failed:set_key(name, err.message)
	end)
end

local keep_local = ui.state("settings_keep_chats_local", nil :: boolean?)
type ErrorReporting = { enabled: boolean, envDisabled: boolean? }
local error_reporting = ui.state("settings_error_reporting", nil :: ErrorReporting?)

local function set_keep_local(on: boolean)
	local before = keep_local:peek()
	keep_local:set(on)
	host.call("account.keep_chats_local", on):after(function() end, function(err: any)
		keep_local:set(before)
		toast.show { title = ui.t("settings.engine.couldnt_save"):get(), body = says(err.message):get(), tone = "danger" }
	end)
end

local function set_error_reporting(on: boolean)
	local before = error_reporting:peek()
	error_reporting:set({ enabled = on, envDisabled = if before then before.envDisabled else false })
	host.call("errors.set", on):after(function(v: any)
		if type(v) == "table" then
			error_reporting:set({ enabled = v.enabled == true, envDisabled = v.envDisabled == true })
		end
	end, function(err: any)
		error_reporting:set(before)
		toast.show { title = ui.t("settings.engine.couldnt_save"):get(), body = says(err.message):get(), tone = "danger" }
	end)
end

local function load_all()
	host.call("account.keeps_chats_local"):after(function(on: any)
		keep_local:set(on == true)
	end, function() end)
	host.call("errors.get"):after(function(v: any)
		if type(v) == "table" then
			error_reporting:set({ enabled = v.enabled == true, envDisabled = v.envDisabled == true })
		end
	end, function() end)
	storage.load()
	load("worktrees", "GetWorktreeSettings", worktrees)
	load("titles", "GetTitleSettings", titles)
	load("background", "GetBackgroundSettings", background)
end

local function change(name: string, into: State<any>, next: any, method: string, params: { [string]: any })
	local before = into:peek()
	into:set(next)
	engine(method, params):after(function(v: any)
		if v ~= nil then
			into:set(v)
		end
	end, function(err: any)
		into:set(before)
		toast.show { title = ui.t("settings.engine.couldnt_save"):get(), body = says(err.message):get(), tone = "danger" }
	end)
end

local function engine_switch(label: Message, read: () -> boolean?, write: (on: boolean) -> (), disabled: (() -> boolean)?): Node
	return ui.component(function(): Node
		local on = ui.use_state(read() or false)
		ui.effect(function()
			local v = read()
			if v ~= nil and v ~= on:peek() then
				on:set(v)
			end
		end)
		return ui.div {
			opacity = function()
				return if disabled and disabled() then "$zeron.disabled" else 1
			end,
			disabled = function()
				return disabled ~= nil and disabled()
			end,
			ds.Switch {
				value = on,
				label = label,
				on_change = function(v: boolean)
					if disabled and disabled() then
						on:set(not v)
						return
					end
					write(v)
				end,
			},
		}
	end)({})
end

local AUTO = "auto"
local function title_value(): string
	local t = titles:get()
	if t and t.harness and t.model then
		return `{t.harness}/{t.model}`
	end
	return AUTO
end
local function naming(): Node
	local function options(): { any }
		local out: { any } = { { value = AUTO, label = ui.t("settings.general.thread_naming.session_agent"):get() } }
		local catalog = chat.catalog:get()
		if catalog.state ~= "ready" then
			return out
		end
		local names: { [string]: string } = {}
		for _, h in catalog.harnesses do
			names[h.id] = h.label
		end
		for _, m in catalog.models do
			table.insert(out, { value = m.value, label = m.label, description = names[m.harness] })
		end
		return out
	end
	return ui.component(function(): Node
		local chosen = ui.use_state(title_value())
		ui.effect(function()
			local v = title_value()
			if v ~= chosen:peek() then
				chosen:set(v)
			end
		end)
		return ds.Select {
			value = chosen,
			name = ui.t("settings.general.thread_naming.label"),
			w = 200,
			options = options,
			on_change = function(v: string)
				if v == AUTO then
					change("titles", titles, {}, "SetTitleSettings", {})
					return
				end
				local harness, model = string.match(v, "^([^/]+)/(.+)$")
				change("titles", titles, { harness = harness, model = model }, "SetTitleSettings", { harness = harness, model = model })
			end,
		}
	end)()
end

local folder = ui.state("settings_worktree_folder", "")
local function custom(): boolean
	local w = worktrees:get()
	return w ~= nil and w.settings.useCustomDirectory == true
end
local function set_worktrees(on: boolean, dir: string?)
	local w = worktrees:peek()
	if not w then
		return
	end
	local settings = { useCustomDirectory = on, customDirectory = dir or w.settings.customDirectory }
	local next = table.clone(w) :: any
	next.settings = settings
	change("worktrees", worktrees, next, "SetWorktreeSettings", settings)
end
ui.effect(function()
	local w = worktrees:get()
	local dir = if w then w.settings.customDirectory else nil
	if dir and folder:peek() == "" then
		folder:set(dir)
	end
end)

local function row(key: string, props: any): Node
	return search.anchor(key, ds.Settings.Row(props))
end

local function behavior_tab(): Node
	return ui.column {
		id = "settings-general-behavior-tab",
		w_full = true,
		gap = "$space.6",
		ds.Settings.Section {
			ds.Settings.Group {
				row("language", {
					label = ui.t("settings.general.language.label"),
					description = function()
						return if language.chosen:get() == "system"
							then ui.t("settings.general.language.system"):get()
							else ui.t("settings.general.language.chosen"):get()
					end,
					control = ui.div {
						id = "settings-language",
						ds.Select { value = language.chosen, name = ui.t("settings.general.language.label"), w = 180, options = language.options },
					},
				}),
				row("send_with", {
					label = ui.t("settings.general.send_with.label"),
					description = function()
						return if prefs.send_with:get() == "enter"
							then ui.t("settings.general.send_with.enter"):get()
							else ui.t("settings.general.send_with.mod_enter"):get()
					end,
					control = ds.Select { value = prefs.send_with, name = ui.t("settings.general.send_with.label"), w = 128, options = prefs.SEND_WITH },
				}),
				row("send_while_running", {
					label = ui.t("settings.general.send_while_running.label"),
					description = function()
						local mode = prefs.send_while_running:get()
						if mode == "steer" then
							return ui.t("settings.general.send_while_running.steer"):get()
						elseif mode == "wait" then
							return ui.t("settings.general.send_while_running.wait"):get()
						end
						return ui.t("settings.general.send_while_running.queue"):get()
					end,
					control = ds.Select { value = prefs.send_while_running, name = ui.t("settings.general.send_while_running.label"), w = 128, options = prefs.SEND_WHILE_RUNNING },
				}),
				row("compact_mode", {
					label = ui.t("settings.general.compact_mode.label"),
					description = ui.t("settings.general.compact_mode.description"),
					control = ds.Switch { value = prefs.compact_transcript, label = ui.t("settings.general.compact_mode.label") },
				}),
				row("escape_stops", {
					label = ui.t("settings.general.escape_stops.label"),
					description = ui.t("settings.general.escape_stops.description"),
					control = ds.Switch { value = prefs.escape_stops, label = ui.t("settings.general.escape_stops.label") },
				}),
				row("close_panel", {
					label = ui.t("settings.general.close_panel.label"),
					description = ui.t("settings.general.close_panel.description"),
					control = ds.Switch { value = prefs.close_panel_with_last_tab, label = ui.t("settings.general.close_panel.label") },
				}),
				row("keep_running", {
					label = ui.t("settings.general.keep_running.label"),
					description = function()
						if failed:get().background then
							return says(failed:get().background):get()
						end
						local b = background:get()
						return if b == nil or b.keepRunningAfterQuit
							then ui.t("settings.general.keep_running.on"):get()
							else ui.t("settings.general.keep_running.off"):get()
					end,
					control = engine_switch(ui.t("settings.general.keep_running.label"), function()
						local b = background:get()
						return if b then b.keepRunningAfterQuit else nil
					end, function(on: boolean)
						change("background", background, { keepRunningAfterQuit = on }, "SetBackgroundSettings", { keepRunningAfterQuit = on })
					end, function()
						return background:get() == nil
					end),
				}),
			},
		},
		ui.show(function(): boolean
			return not sidebar_hidden:get()
		end, activity_page.sections),
		ds.Settings.Section {
			ds.Settings.Group {
				row("thread_naming", {
					label = ui.t("settings.general.thread_naming.label"),
					description = function()
						if failed:get().titles then
							return says(failed:get().titles):get()
						end
						return if title_value() == AUTO
							then ui.t("settings.general.thread_naming.auto"):get()
							else ui.t("settings.general.thread_naming.model"):get()
					end,
					control = naming(),
				}),
			},
		},
	}
end

local function privacy_tab(): Node
	return ui.column {
		id = "settings-general-privacy-tab",
		w_full = true,
		gap = "$space.6",
		search.anchor(
			"privacy",
			ds.Settings.Section {
				ds.Settings.Group {
					row("streamer_mode", {
						label = ui.t("settings.general.streamer_mode.label"),
						description = function(): string
							local combo = keys.combo("shell.streamer_mode")
							if combo ~= "" then
								return ui.t("settings.general.streamer_mode.description_key", { key = ui.shortcut_text(combo) }):get()
							end
							return ui.t("settings.general.streamer_mode.description"):get()
						end,
						control = (function(): Node
							local shown = ui.use_state(streamer.active:peek())
							ui.effect(function()
								local on = streamer.active:get()
								if shown:peek() ~= on then
									shown:set(on)
								end
							end)
							return ds.Switch {
								value = shown,
								label = ui.t("settings.general.streamer_mode.label"),
								on_change = function(on: boolean)
									if on then
										streamer.enable()
									else
										shown:set(true)
										streamer.request_disable()
									end
								end,
							}
						end)(),
					}),
					row("streamer_hide_indicator", {
						label = ui.t("settings.general.streamer_hide_indicator.label"),
						description = ui.t("settings.general.streamer_hide_indicator.description"),
						control = ds.Switch {
							value = streamer.hide_indicator,
							label = ui.t("settings.general.streamer_hide_indicator.label"),
						},
					}),
					ui.show(function(): boolean
						local p, c = streamer.allowlist_counts()
						return p > 0 or c > 0
					end, function(): Node
						return row("streamer_allowlist", {
							label = ui.t("settings.general.streamer_allowlist.label"),
							description = function(): string
								local p, c = streamer.allowlist_counts()
								return ui.t("settings.general.streamer_allowlist.summary", { projects = p, chats = c }):get()
							end,
							control = ds.Button {
								ui.t("settings.general.streamer_allowlist.clear"),
								id = "settings-streamer-clear-allowlist",
								size = "sm",
								tone = "secondary",
								on_click = function()
									streamer.clear_allowlist()
								end,
							},
						})
					end),
					row("hide_emails", {
						label = ui.t("settings.general.hide_emails.label"),
						description = function(): string
							if streamer.active:get() then
								return ui.t("settings.general.hide_emails.streamer_enforced"):get()
							end
							return ui.t("settings.general.hide_emails.description"):get()
						end,
						control = (function(): Node
							local shown = ui.use_state(streamer.active:peek() or prefs.hide_emails:peek())
							ui.effect(function()
								local on = streamer.active:get() or prefs.hide_emails:get()
								if shown:peek() ~= on then
									shown:set(on)
								end
							end)
							return ds.Switch {
								value = shown,
								disabled = function(): boolean
									return streamer.active:get()
								end,
								label = ui.t("settings.general.hide_emails.label"),
								on_change = function(on: boolean)
									if not streamer.active:peek() then
										prefs.hide_emails:set(on)
									end
								end,
							}
						end)(),
					}),
					row("keep_chats_local", {
						label = ui.t("settings.general.keep_chats_local.label"),
						description = ui.t("settings.general.keep_chats_local.description"),
						control = engine_switch(ui.t("settings.general.keep_chats_local.label"), function(): boolean?
							return keep_local:get()
						end, set_keep_local),
					}),
					row("error_reporting", {
						label = ui.t("settings.general.error_reporting.label"),
						description = function()
							local e = error_reporting:get()
							if e and e.envDisabled then
								return ui.t("settings.general.error_reporting.env"):get()
							end
							return ui.t("settings.general.error_reporting.description"):get()
						end,
						control = engine_switch(ui.t("settings.general.error_reporting.label"), function(): boolean?
							local e = error_reporting:get()
							return if e then (e.enabled and not e.envDisabled) else nil
						end, set_error_reporting, function()
							local e = error_reporting:get()
							return e == nil or e.envDisabled == true
						end),
					}),
				},
			}
		),
	}
end

local function files_git_tab(): Node
	return ui.column {
		id = "settings-general-files-git-tab",
		w_full = true,
		gap = "$space.6",
		files_page.sections(),
		ds.Settings.Section {
			title = ui.t("settings.general.git"),
			description = ui.t("settings.general.git_description"),
			ds.Settings.Group {
				row("new_chat_worktree", {
					label = ui.t("settings.general.new_chat_worktree.label"),
					description = ui.t("settings.general.new_chat_worktree.description"),
					control = ds.Switch { value = prefs.new_chat_worktree, label = ui.t("settings.general.new_chat_worktree.label") },
				}),
				ui.column { w_full = true, row("worktrees", {
					label = ui.t("settings.general.worktrees.label"),
					truncate = true,
					description = function()
						if failed:get().worktrees then
							return says(failed:get().worktrees):get()
						end
						local w = worktrees:get()
						if not w then
							return ui.t("common.loading"):get()
						elseif w.environmentOverride then
							return ui.t("settings.general.worktrees.env", { path = w.environmentOverride }):get()
						end
						local dir = w.effectiveDirectory or w.defaultDirectory
						return if dir
							then ui.t("settings.general.worktrees.in", { path = dir }):get()
							else ui.t("settings.general.worktrees.in_zeron"):get()
					end,
					control = engine_switch(ui.t("settings.general.worktrees.label"), function()
						local w = worktrees:get()
						return if w then w.settings.useCustomDirectory == true else nil
					end, function(on: boolean)
						set_worktrees(on, if folder:peek() ~= "" then folder:peek() else nil)
					end, function()
						local w = worktrees:get()
						return w == nil or w.environmentOverride ~= nil
					end),
				}), ui.show(custom, ui.column {
					w_full = true,
					ds.Settings.Rule(),
					ds.Settings.Row {
						label = ui.t("settings.general.worktrees.folder"),
						description = ui.t("settings.general.worktrees.folder_hint"),
						stacked = true,
						control = ds.TextField {
							value = folder,
							name = ui.t("settings.general.worktrees.folder_name"),
							placeholder = "~/worktrees",
							w_full = true,
							on_commit = function(text: string)
								local dir = string.match(text, "^%s*(.-)%s*$") or ""
								if dir ~= "" then
									set_worktrees(true, dir)
								end
							end,
						},
					},
				}) },
			},
		},
		storage.view(),
	}
end

function M.view(): Node
	visits.once("general", function()
		load_all()
		if chat.catalog:peek().state ~= "ready" then
			chat.load_catalog()
		end
	end)
	return ds.Settings.Page {
		title = ui.t("settings.general.title"),
		ui.div {
			id = "settings-general-tabs",
			w_full = true,
			ds.Tabs {
				value = M.tab,
				options = {
					{ value = "behavior", label = ui.t("settings.general.tabs.behavior") },
					{ value = "privacy", label = ui.t("settings.general.tabs.privacy") },
					{ value = "files_git", label = ui.t("settings.general.tabs.files_git") },
				},
			},
		},
		ui.presence(function(): string
			return M.tab:get()
		end, function(active: string): Node
			if active == "privacy" then
				return privacy_tab()
			elseif active == "files_git" then
				return files_git_tab()
			end
			return behavior_tab()
		end, { w_full = true }),
	}
end

return M
