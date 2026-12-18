-- Settings' pages: General, Appearance, Notifications and Profile (yours, your account included); Providers (this Mac's agents), Devices and Projects (the folders

local ds = require("@ds")
local settings = require("@app/screens/shell/settings")
local route = require("@app/screens/shell/route")
local auth = require("@account/auth")
local search = require("@app/screens/settings/search")
local store = require("@app/screens/settings/store")
require("@app/screens/settings/chimes")

local general = require("@app/screens/settings/general")
local appearance = require("@app/screens/settings/appearance")
local activity_page = require("@app/screens/settings/activity")
local notifications = require("@app/screens/settings/notifications")
local profile = require("@app/screens/settings/profile")
local providers = require("@app/screens/settings/providers")
local mcp_page = require("@app/screens/settings/mcp")
local devices = require("@app/screens/settings/devices")
local projects_page = require("@app/screens/settings/projects")
local files = require("@app/screens/settings/files")
local browser = require("@app/screens/settings/browser")
local browser_history = require("@app/screens/settings/browser_history")
local shortcuts = require("@app/screens/settings/shortcuts")
local voice = require("@app/screens/settings/voice")
local appshots = require("@app/screens/settings/appshots")
local members = require("@app/screens/settings/members")
local organization = require("@app/screens/settings/organization")
local org_catalog_page = require("@app/screens/settings/org_catalog")
local about = require("@app/screens/settings/about")
local cloud_page = require("@app/screens/settings/cloud")
local usage_page = require("@app/screens/settings/usage")
local cloud = require("@account/cloud")
local org_cloud = require("@account/org_cloud")
local org_vault = require("@account/org_vault")
local org_catalog = require("@account/org_catalog")

type Module = { ID: string, TITLE: string, view: () -> Node }

local function ahead(): string
	for _, id in settings.pages:peek() do
		if id == "plugins" or id == "archived" then
			return id
		end
	end
	return "archived"
end

local function add(m: Module, icon: string, group: string, private: boolean?)
	settings.add {
		id = m.ID,
		title = m.TITLE,
		icon = icon,
		group = group,
		view = m.view,
		before = ahead(),
		private = private,
	}
end

add(general, "settings-minimalistic", "Personal")
add(appearance, "tuning", "Personal")
add(activity_page, "inbox", "Personal")
add(notifications, "bell", "Personal")
add(voice, "microphone", "Personal")
add(files, "folder", "Personal")
add(shortcuts, "keyboard", "Personal")
if ds.Locale.platform() ~= "windows" then
	add(appshots, "gallery", "Personal")
end
add(profile, "user-rounded", "Personal")
add(browser, "global", "Browser")
add(browser_history, "clock-circle", "Browser")
add(providers, "widget", "Devices")
add(mcp_page, "remote-server", "Devices", true)
add(devices, "laptop", "Devices")
add(projects_page, "folder-with-files", "Devices")
add(organization, "shield-check", "Organization")
add(members, "users-group-rounded", "Organization")
add(org_catalog_page, "folder-with-files", "Organization")
settings.add {
	id = about.ID,
	title = about.TITLE,
	icon = "info-square",
	group = "Cielon",
	view = about.view,
}

settings.extra("cloud", function(): { any }
	if not cloud.offered() and not org_cloud.offered() then
		return {}
	end
	return {
		{ id = cloud_page.ID, title = cloud_page.TITLE, icon = "cloud", group = "Cloud", view = cloud_page.view, private = true },
		{ id = usage_page.ID, title = usage_page.TITLE, icon = "chart", group = "Cloud", view = usage_page.view, private = true },
	}
end)
ui.effect(function()
	if cloud.offered() or org_cloud.offered() then
		search.index(cloud_page.ID, ui.t("settings.cloud.title"), cloud_page.TERMS, cloud_page.ROWS)
		search.index(usage_page.ID, ui.t("settings.usage.title"), usage_page.TERMS, usage_page.ROWS)
	else
		search.unindex(cloud_page.ID)
		search.unindex(usage_page.ID)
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
	if r.name == "settings" and r.page == "account" then
		search.open({ page = "profile", key = "email", title = "", where = "", score = 0 })
	elseif r.name == "settings" and r.page == "billing" then
		route.settings(usage_page.ID)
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
