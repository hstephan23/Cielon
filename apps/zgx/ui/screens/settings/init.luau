-- Settings' pages: grouped under App, Tools, Workspace, Customize, and Account, with About & updates at the bottom.

local ds = require("@ds")
local settings = require("@app/screens/shell/settings")
local route = require("@app/screens/shell/route")
local streamer = require("@app/screens/shell/streamer")
local auth = require("@account/auth")
local search = require("@app/screens/settings/search")
local store = require("@app/screens/settings/store")
require("@app/screens/settings/chimes")

local general = require("@app/screens/settings/general")
local appearance = require("@app/screens/settings/appearance")
local notifications = require("@app/screens/settings/notifications")
local profile = require("@app/screens/settings/profile")
local providers = require("@app/screens/settings/providers")
local navigator_page = require("@app/screens/settings/navigator")
local mcp_page = require("@app/screens/settings/mcp")
local projects_page = require("@app/screens/settings/projects")
local browser = require("@app/screens/settings/browser")
local shortcuts = require("@app/screens/settings/shortcuts")
local voice = require("@app/screens/settings/voice")
local appshots = require("@app/screens/settings/appshots")
local organization = require("@app/screens/settings/organization")
local about = require("@app/screens/settings/about")
local cloud_page = require("@app/screens/settings/cloud")
local usage_page = require("@app/screens/settings/usage")
local cloud = require("@account/cloud")
local org_cloud = require("@account/org_cloud")
local org_vault = require("@account/org_vault")
local org_catalog = require("@account/org_catalog")

type Module = { ID: string, TITLE: string, view: () -> Node }

local function before_workspace_tail(): string
	for _, id in settings.pages:peek() do
		if id == "archived" or id == "plugins" then
			return id
		end
	end
	return "archived"
end

local function add(m: Module, icon: string, group: string, private: boolean?, before: string?)
	settings.add {
		id = m.ID,
		title = m.TITLE,
		icon = icon,
		group = group,
		view = m.view,
		before = before,
		private = private,
	}
end

-- App
add(general, "settings-minimalistic", "App", nil, before_workspace_tail())
add(appearance, "tuning", "App", nil, before_workspace_tail())
add(notifications, "bell", "App", nil, before_workspace_tail())
add(shortcuts, "keyboard", "App", nil, before_workspace_tail())

-- Tools
add(browser, "global", "Tools", nil, before_workspace_tail())
add(voice, "microphone", "Tools", nil, before_workspace_tail())
if ds.Locale.platform() ~= "windows" then
	add(appshots, "gallery", "Tools", nil, before_workspace_tail())
end

-- Workspace (Cloud is inserted before Projects via settings.extra; Archived sits at the end)
add(providers, "widget", "Workspace", nil, before_workspace_tail())
add(navigator_page, "star", "Workspace", nil, before_workspace_tail())
add(mcp_page, "remote-server", "Workspace", true, before_workspace_tail())
add(projects_page, "folder-with-files", "Workspace", nil, before_workspace_tail())

-- Customize (Plugins, Themes, Templates register themselves in Customize right after Archived)

-- Account (appended after Customize)
add(profile, "user-rounded", "Account")
add(usage_page, "chart", "Account")
add(organization, "shield-check", "Account")

-- Footer row (separated by a hairline divider instead of a single-item group)
settings.add {
	id = about.ID,
	title = about.TITLE,
	icon = "info-square",
	divider = true,
	view = about.view,
}

settings.extra("cloud", function(): { any }
	if not cloud.offered() and not org_cloud.offered() then
		return {}
	end
	return {
		{
			id = cloud_page.ID,
			title = cloud_page.TITLE,
			icon = "cloud",
			group = "Workspace",
			before = "projects",
			view = cloud_page.view,
			private = true,
		},
	}
end)
ui.effect(function()
	local has_cloud = cloud.offered() or org_cloud.offered()
	search.index(
		usage_page.ID,
		ui.t("settings.usage.title"),
		if has_cloud then usage_page.TERMS else usage_page.API_TERMS,
		usage_page.rows_for(has_cloud)
	)
	if has_cloud then
		search.index(cloud_page.ID, ui.t("settings.cloud.title"), cloud_page.TERMS, cloud_page.ROWS)
	else
		search.unindex(cloud_page.ID)
	end
end)
local cloud_for = ui.state("settings_cloud_for", "")
ui.effect(function()
	local u = auth.user:get()
	if auth.state:get() == "signed_in" and u then
		if cloud_for:peek() ~= u.id or cloud.now:peek().phase == "unknown" then
			cloud_for:set(u.id)
			cloud.load()
		end
	elseif cloud_for:peek() ~= "" then
		cloud_for:set("")
		cloud.forget()
	end
end)
local org_cloud_for = ui.state("settings_org_cloud_for", "")
ui.effect(function()
	local org_id = auth.org_id()
	local org = store.org:get()
	if org_id and org and org.organization_id == org_id then
		local label = if type(org.name) == "string" and org.name ~= ""
			then org.name
			elseif type((org :: any).organization_name) == "string" and (org :: any).organization_name ~= "" then (org :: any).organization_name
			else nil
		auth.shared_org_name:set(label)
	elseif not org_id then
		auth.shared_org_name:set(nil)
	end
	if auth.state:get() == "signed_in" and org_id then
		if org_cloud_for:peek() ~= org_id then
			if org_cloud_for:peek() ~= "" then
				org_cloud.clear()
				org_vault.clear()
				org_catalog.clear()
			end
			org_cloud_for:set(org_id)
			org_cloud.load()
			org_catalog.load()
			if not store.policies:peek() then
				store.load_policies(org_id)
			end
		end
	elseif org_cloud_for:peek() ~= "" then
		org_cloud_for:set("")
		org_cloud.clear()
		org_vault.clear()
		org_catalog.clear()
	end
end)

settings.head(search.Field, {
	replaces = function(): boolean
		return search.query:get() ~= ""
	end,
})

ui.effect(function()
	local r = route.current:get()
	if r.name ~= "settings" or not r.page or streamer.settings_page_hidden(r.page) or settings.page(r.page) ~= nil then
		return
	end
	if r.page == "account" then
		search.open({ page = "profile", key = "email", title = "", where = "", score = 0 })
	elseif r.page == "devices" then
		search.open({ page = "profile", key = "devices", title = "", where = "", score = 0 })
	elseif r.page == "billing" then
		route.settings(usage_page.ID)
	elseif r.page == "activity" then
		search.open({ page = "general", tab = "behavior", key = "activity", title = "", where = "", score = 0 })
	elseif r.page == "files" then
		search.open({ page = "general", tab = "files_git", key = "autosave", title = "", where = "", score = 0 })
	elseif r.page == "browser_history" then
		search.open({ page = "browser", tab = "history", title = "", where = "", score = 0 })
	elseif r.page == "members" then
		search.open({ page = "organization", tab = "members", title = "", where = "", score = 0 })
	elseif r.page == "org_catalog" then
		search.open({ page = "organization", tab = "catalog", title = "", where = "", score = 0 })
	end
end)

local asked_me = ui.state("settings_me_asked_for", "")
ui.effect(function()
	local u = auth.user:get()
	if u and asked_me:peek() ~= u.id then
		asked_me:set(u.id)
		store.load_me()
	end
end)

ui.effect(function()
	if auth.state:get() == "signed_out" then
		store.forget()
	end
end)

return {}
