-- The main window's shortcuts, one list: what the shell's commands are made from (screens/shell/init, each its `ui.command`, its menu item and its key) and what S

export type Key = {
	id: string,
	title: string,
	key: string,
	group: string,
	menu: string,
	reserved: boolean?,
	rule: boolean?,
	elsewhere: boolean?,
	fixed: boolean?,
}

local mac = if ui ~= nil then string.find(ui.shortcut_text("cmd"), "⌘", 1, true) ~= nil else true

local M = {}

M.LIST = {
	{ id = "shell.new_chat", title = "New chat", key = "cmd+n", group = "Sessions", menu = "File", reserved = true },
	{ id = "shell.new_project", title = "New project", key = "cmd+shift+n", group = "Sessions", menu = "File", reserved = true },
	{ id = "shell.archive", title = "Archive session", key = "cmd+shift+a", group = "Sessions", menu = "File", reserved = true },
	{ id = "shell.pin", title = "Pin or unpin this session", key = "cmd+shift+p", group = "Sessions", menu = "File", reserved = true },
	{ id = "shell.model_picker", title = "Choose model", key = "cmd+/", group = "Sessions", menu = "View", reserved = true },
	{ id = "shell.focus_composer", title = "Focus composer", key = "cmd+l", group = "Sessions", menu = "View" },
	{ id = "shell.toggle_sidebar", title = "Toggle sidebar", key = "cmd+b", group = "Panels", menu = "View", reserved = true },
	{ id = "shell.toggle_files", title = "Toggle panel", key = "cmd+r", group = "Panels", menu = "View", reserved = true },
	{ id = "shell.toggle_files_tab", title = "Toggle files", key = "cmd+e", group = "Panels", menu = "View", reserved = true },
	{ id = "shell.toggle_terminal", title = "Toggle terminal", key = "cmd+j", group = "Panels", menu = "View", reserved = true },
	{ id = "shell.split_zoom", title = "Zoom split pane", key = "", group = "Panels", menu = "View" },
	{ id = "shell.split_studio", title = "Split: 1 + 2 Studio layout", key = "", group = "Panels", menu = "View" },
	{ id = "shell.split_grid", title = "Split: 2 × 2 Grid layout", key = "", group = "Panels", menu = "View" },
	{ id = "shell.split_columns", title = "Split: Side-by-side columns", key = "", group = "Panels", menu = "View" },
	{ id = "shell.split_lens_chat", title = "Split pane: Chat", key = "", group = "Panels", menu = "View" },
	{ id = "shell.split_lens_files", title = "Split pane: Files", key = "", group = "Panels", menu = "View" },
	{ id = "shell.split_lens_preview", title = "Split pane: Preview", key = "", group = "Panels", menu = "View" },
	{ id = "panel.annotate", title = "Annotate Element", key = "cmd+shift+i", group = "Panels", menu = "View", elsewhere = true },
	{ id = "panel.new_browser_tab", title = "New Browser Tab", key = "cmd+t", group = "Panels", menu = "File", elsewhere = true },
	{ id = "panel.focus_address", title = "Open Location", key = "", group = "Panels", menu = "View", elsewhere = true },
	{ id = "panel.reload_page", title = "Reload Page", key = "cmd+shift+r", group = "Panels", menu = "View", elsewhere = true },
	{ id = "router.back", title = "Back", key = if mac then "cmd+[" else "alt+arrowleft", group = "Go", menu = "File", elsewhere = true, fixed = true },
	{ id = "router.forward", title = "Forward", key = if mac then "cmd+]" else "alt+arrowright", group = "Go", menu = "File", elsewhere = true, fixed = true },
	{ id = "shell.next_session", title = "Next session", key = "ctrl+tab", group = "Go", menu = "Go", reserved = true },
	{ id = "shell.previous_session", title = "Previous session", key = "ctrl+shift+tab", group = "Go", menu = "Go", reserved = true },
} :: { Key }
for i = 1, 9 do
	table.insert(M.LIST, { id = `shell.session_{i}`, title = `Session {i}`, key = `cmd+{i}`, group = "Go", menu = "Go", reserved = true })
end
for _, k in
	{
		{ id = "shell.palette", title = "Search", key = "cmd+k", group = "App", menu = "File", reserved = true },
		{ id = "shell.check_updates", title = "Check for Updates…", key = "", group = "App", menu = "Application", rule = true },
		{ id = "shell.settings", title = "Settings", key = "cmd+,", group = "App", menu = "Application", reserved = true },
		{ id = "shell.shortcuts", title = "Keyboard shortcuts", key = "cmd+shift+/", group = "App", menu = "Help" },
		{ id = "shell.find", title = "Find", key = "cmd+f", group = "App", menu = "Edit" },
		{ id = "shell.dictate", title = "Hold to dictate", key = "cmd+d", group = "App", menu = "Edit", elsewhere = true },
		{ id = "shell.close", title = "Close", key = "cmd+w", group = "App", menu = "File", reserved = true },
		{ id = "shell.streamer_mode", title = "Streamer Mode", key = "cmd+shift+s", group = "App", menu = "View" },
		{ id = "shell.reload", title = "Reload Cielon", key = "", group = "App", menu = "View" },
		{ id = "shell.reload_interface", title = "Reload interface", key = "", group = "App", menu = "View" },
	} :: { Key }
do
	table.insert(M.LIST, k)
end

local extras: { Key } = {}
local by_id: { [string]: Key } = {}
for _, k in M.LIST do
	by_id[k.id] = k
end
M.version = (if ui ~= nil then ui.state("shell_keys_version", 0) else nil) :: State<number>?

function M.register_extra(list: { Key })
	local changed = false
	for _, k in list do
		local prev = by_id[k.id]
		if prev then
			for i, existing in extras do
				if existing.id == k.id then
					extras[i] = k
					break
				end
			end
		else
			table.insert(extras, k)
		end
		if prev ~= k then
			by_id[k.id] = k
			changed = true
		end
	end
	if changed and M.version then
		M.version:set(M.version:peek() + 1)
	end
end

function M.all(): { Key }
	if M.version then
		M.version:get()
	end
	if #extras == 0 then
		return M.LIST
	end
	local out = table.clone(M.LIST)
	for _, k in extras do
		table.insert(out, k)
	end
	return out
end

function M.get(id: string): Key?
	return by_id[id]
end

M.bound = (if ui ~= nil then ui.persist("shell_keymap", {} :: { [string]: string }) else nil) :: State<{ [string]: string }>

function M.combo(id: string): string
	if M.version then
		M.version:get()
	end
	local k = by_id[id]
	if k and k.fixed then
		return k.key
	end
	local own = if M.bound then M.bound:get()[id] else nil
	if own ~= nil then
		return own
	end
	return if k then k.key else ""
end
function M.key(id: string): () -> string
	return function(): string
		return M.combo(id)
	end
end
function M.customized(id: string): boolean
	local k = by_id[id]
	if k and k.fixed then
		return false
	end
	return M.bound:get()[id] ~= nil
end
function M.bind(id: string, combo: string)
	local k = by_id[id]
	if k and k.fixed then
		return
	end
	local map = table.clone(M.bound:peek())
	map[id] = if k and k.key == combo then nil else combo
	M.bound:set(map)
end
function M.reset(id: string)
	if M.bound:peek()[id] ~= nil then
		local k = by_id[id]
		M.bind(id, if k then k.key else "")
	end
end
function M.reset_all()
	if next(M.bound:peek()) ~= nil then
		M.bound:set({})
	end
end
function M.owner(combo: string, id: string?): string?
	if combo == "" then
		return nil
	end
	local owner = ui.shortcut_owner(combo)
	return if owner ~= id then owner else nil
end

function M.title(k: Key): string
	local n = string.match(k.id, "^shell%.session_(%d+)$")
	if n then
		return ui.t("shell.keys.title.session_n", { i = n }):get()
	end
	local key = `shell.keys.title.{(string.gsub(k.id, "%.", "_"))}`
	local said = ui.t(key):get()
	return if said == key then k.title else said
end

local GROUPS: { [string]: string } = {
	Sessions = "shell.keys.group.sessions",
	Panels = "shell.keys.group.panels",
	Go = "shell.keys.group.go",
	App = "shell.keys.group.app",
	Horizon = "shell.keys.group.horizon",
}
function M.group_title(group: string): string
	local key = GROUPS[group]
	return if key then ui.t(key):get() else group
end

return M
