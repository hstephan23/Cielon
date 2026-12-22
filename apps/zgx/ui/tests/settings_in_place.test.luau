local function node(app: any, scope: string, kind: string, label: string): string?
	for line in app:tree(scope):gmatch("[^\n]+") do
		if line:find(` {kind} "{label}"`, 1, true) then
			return line:match("@(%d+)")
		end
	end
	return nil
end

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function open(page: string?, tab: string?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	if page then
		app:click(`{NAV} >> role:tab "{page}"`)
		app:frames(30)
	end
	if tab then
		app:click(`{PAGE} >> role:tab "{tab}"`)
		app:frames(30)
	end
	return app
end

test("the pages list under App, Tools, Workspace, and Account with no duplicate group/item names", function()
	local app = open()
	for _, label in { "App", "Tools", "Workspace", "Account", "General", "Appearance", "Notifications", "Shortcuts", "Browser", "Voice", "Providers", "Projects", "Archived", "Profile", "Usage", "Organization", "About & updates" } do
		expect(app:has(`{NAV} >> "{label}"`)).to_be(true)
	end
	for _, gone in { "Personal", "Browsing", "History", "Devices", "Members", "Org Catalog", "Cielon" } do
		expect(app:has(`{NAV} >> role:tab "{gone}"`)).to_be(false)
	end
	expect(app:state("shell_route_path")).to_be("/settings/general")
	expect(shows(app, PAGE, "Send messages with")).to_be(true)
	expect(shows(app, PAGE, "While agent is working")).to_be(true)
	expect(shows(app, PAGE, "Credit Cielon in commits")).to_be(false)
end)

test("the search finds a page and a setting, and opens the setting's page at it", function()
	local app = open()
	app:type(`{NAV} >> #settings-search`, "task completed")
	app:frames(10)
	expect(app:has(`{NAV} >> "General"`)).to_be(false)
	expect(app:has(`#settings-search-results >> "Task completed"`)).to_be(true)
	expect(shows(app, "#settings-search-results", "Notifications · Sounds")).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/notifications")
	expect(app:state("settings_search_lit")).to_be("sound_done")
	app:fill(`{NAV} >> "Search settings"`, "members")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Members"`)).to_be(true)
	app:fill(`{NAV} >> "Search settings"`, "zzzz")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "No settings match."`)).to_be(true)
	app:fill(`{NAV} >> "Search settings"`, "")
	app:frames(10)
	expect(app:has(`{NAV} >> "General"`)).to_be(true)
end)

test("a member joining and a role changed leave the other rows the same nodes", function()
	local app = open("Organization", "Members")
	expect(asked(app, "account.members:org_1")).to_be(true)
	local grace = node(app, PAGE, "text", "Grace Hopper")
	local alan = node(app, PAGE, "text", "Alan Turing")
	expect(grace).never.to_be_nil()
	expect(alan).never.to_be_nil()
	app:command("settings_stub.member_joins")
	app:frames(20)
	expect(shows(app, PAGE, "Edsger Dijkstra")).to_be(true)
	expect(node(app, PAGE, "text", "Grace Hopper")).to_be(grace)
	expect(node(app, PAGE, "text", "Alan Turing")).to_be(alan)
	app:click(`{PAGE} >> "Grace Hopper's role"`)
	app:frames(10)
	app:click('role:menuitem "Admin"')
	app:frames(20)
	expect(asked(app, "account.set_role:om_grace")).to_be(true)
	expect(node(app, PAGE, "text", "Grace Hopper")).to_be(grace)
	expect(node(app, PAGE, "text", "Alan Turing")).to_be(alan)
end)

test("an invitation revoked goes at once, and comes back if the edge refuses", function()
	local app = open("Organization", "Members")
	expect(shows(app, PAGE, "edsger@example.net")).to_be(true)
	expect(shows(app, PAGE, "barbara@example.net")).to_be(true)
	local barbara = node(app, PAGE, "text", "barbara@example.net")
	app:command("settings_stub.refuse_next")
	app:click(`{PAGE} >> role:button "Revoke"[1]`)
	app:frames(20)
	expect(shows(app, PAGE, "edsger@example.net")).to_be(true)
	expect(app:has('"Couldn\'t revoke the invitation"')).to_be(true)
	app:click(`{PAGE} >> role:button "Revoke"[1]`)
	app:frames(20)
	expect(shows(app, PAGE, "edsger@example.net")).to_be(false)
	expect(node(app, PAGE, "text", "barbara@example.net")).to_be(barbara)
end)

test("inviting sends, keeps those that didn't go, and lists the rest as invited", function()
	local app = open("Organization", "Members")
	app:click(`{PAGE} >> role:button "Invite"`)
	app:frames(20)
	app:type('"Email addresses"', "linus@example.net, taken@example.net,")
	app:frames(5)
	app:click('role:button "Send invites"')
	app:frames(20)
	expect(asked(app, "account.invite:2")).to_be(true)
	expect(app:has('"Already a member or invited."')).to_be(true)
	expect(shows(app, PAGE, "linus@example.net")).to_be(true)
end)

test("a member who isn't an admin sees roles, not the ways to change them", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:command("settings_stub.not_admin")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Organization"`)
	app:frames(30)
	app:click('#settings-organization-tabs >> role:tab "Members"')
	app:frames(30)
	expect(shows(app, PAGE, "Grace Hopper")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Invite"`)).to_be(false)
	expect(app:has(`{PAGE} >> "Grace Hopper's role"`)).to_be(false)
	expect(asked(app, "account.invitations:org_1")).to_be(false)
end)

test("your name saves in place, the field and the page staying the same nodes", function()
	local app = open("Profile")
	expect(app:text(`{PAGE} >> role:textbox "Name"`)).to_be("Ada Lovelace")
	local field = node(app, PAGE, "textbox", "Name")
	app:fill(`{PAGE} >> role:textbox "Name"`, "Ada King")
	app:frames(5)
	app:click(`{PAGE} >> role:button "Save changes"`)
	app:frames(20)
	expect(asked(app, "account.rename:Ada King")).to_be(true)
	expect(node(app, PAGE, "textbox", "Name")).to_be(field)
	expect(app:text(`{PAGE} >> role:textbox "Name"`)).to_be("Ada King")
	app:command("settings_stub.refuse_next")
	app:fill(`{PAGE} >> role:textbox "Name"`, "Countess")
	app:frames(5)
	app:click(`{PAGE} >> role:button "Save changes"`)
	app:frames(20)
	expect(app:has('"Couldn\'t save your name"')).to_be(true)
	expect(node(app, PAGE, "textbox", "Name")).to_be(field)
end)

test("creating worktrees by default is an opt-in desktop preference", function()
	local app = open(nil, "Files & Git")
	local toggle = `{PAGE} >> role:switch "Create a worktree for each new chat"`
	expect(app:tree(toggle)).to_contain("unchecked")
	app:scroll(PAGE, 600)
	app:frames(4)
	app:click(toggle)
	app:frames(10)
	expect(app:state("settings_new_chat_worktree")).to_be(true)
	expect(asked(app, "settings.engine:SetWorktreeSettings")).to_be(false)
	local again = open(nil, "Files & Git")
	expect(again:tree(toggle)).never.to_contain("unchecked")
end)

test("opening a page asks once a visit, not again as it builds again", function()
	local app = open("Organization", "Members")
	local n = 0
	for _, c in calls(app) do
		n += if c == "account.orgs" then 1 else 0
	end
	expect(n).to_be(1)
	app:frames(30)
	local again = 0
	for _, c in calls(app) do
		again += if c == "account.orgs" then 1 else 0
	end
	expect(again).to_be(1)
end)

test("signing out asks first, then ends at setup", function()
	local app = open("Profile")
	app:scroll(PAGE, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Sign out"`)
	app:frames(20)
	app:click('role:dialog "Sign out of Cielon?" >> role:button "Sign out"')
	app:frames(20)
	expect(asked(app, "account.sign_out")).to_be(true)
	expect(asked(app, "app.onboard")).to_be(true)
end)

test("each heading shows once, its pages under it, in App -> Tools -> Workspace -> Account order", function()
	local app = open()
	local tree = app:tree(NAV)
	local function at(label: string): number
		return (tree:find(`"{label}"`, 1, true)) or 0
	end
	for _, heading in { "App", "Tools", "Workspace", "Account" } do
		local _, count = tree:gsub(`"{heading}"`, "")
		expect(count).to_be(1)
	end
	expect(at("App") < at("General")).to_be(true)
	expect(at("General") < at("Tools")).to_be(true)
	expect(at("Tools") < at("Browser")).to_be(true)
	expect(at("Browser") < at("Workspace")).to_be(true)
	expect(at("Workspace") < at("Providers")).to_be(true)
	expect(at("Providers") < at("Archived")).to_be(true)
	expect(at("Archived") < at("Account")).to_be(true)
	expect(at("Account") < at("Profile")).to_be(true)
	expect(at("Profile") < at("Organization")).to_be(true)
	expect(at("Organization") < at("About & updates")).to_be(true)
end)

test("Providers shows another device's agents when it's chosen", function()
	local app = open("Providers")
	expect(asked(app, "agents.load")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(true)
	app:click(`{PAGE} >> role:button "Device"`)
	app:frames(10)
	app:click('role:menuitem "devbox"')
	app:frames(20)
	expect(asked(app, "agents.target:box")).to_be(true)
	expect(shows(app, PAGE, "Codex")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(false)
	app:click(`{PAGE} >> role:button "Device"`)
	app:frames(10)
	app:click('role:menuitem "MacBook Pro"')
	app:frames(20)
	expect(asked(app, "agents.target:")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(true)
end)

local function box(app: any, target: string): (number, number, number, number)
	local tree: string = app:tree(target)
	local line = string.match(tree, "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("Profile, too narrow for two columns, centres the card over groups at the page's measure", function()
	local app = open("Profile")
	app:resize(760, 900)
	app:frames(30)
	local cx, cy, cw = box(app, "#setting-card")
	local gx, gy, gw = box(app, "#setting-photo")
	local tx = box(app, `{PAGE} >> role:heading "Profile"`)
	expect(cw > 0 and gw > 0).to_be(true)
	expect(cy < gy).to_be(true)
	expect(math.abs((cx + cw / 2) - (gx + gw / 2)) <= 1).to_be(true)
	expect(tx - gx).to_be(16)
	expect(gw > 400).to_be(true)
	app:resize(1200, 900)
	app:frames(30)
	local cx2, cy2 = box(app, "#setting-card")
	local gx2, gy2, gw2 = box(app, "#setting-photo")
	expect(cx2 > gx2 + gw2).to_be(true)
	expect(math.abs(cy2 - gy2) <= 1).to_be(true)
end)

test("a way in to the old Account page lands on Profile, at the account's rows", function()
	local app = open("General")
	app:command("settings_stub.open_account")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/profile")
	expect(app:state("settings_search_lit")).to_be("email")
	expect(shows(app, PAGE, "ada@example.net")).to_be(true)
end)

test("an accent chosen in Appearance is the one the window wears, kept as chosen", function()
	local app = open("Appearance")
	expect(app:has(`{PAGE} >> role:radio "Theme default"`)).to_be(true)
	app:click(`{PAGE} >> role:radio "Orange"`)
	app:frames(10)
	expect(app:state("accent")).to_be("orange")
	expect(app:tree(`{PAGE} >> role:radio "Orange"`)).to_contain("checked")
	expect(app:tree(`{PAGE} >> role:radio "Theme default"`)).to_contain("unchecked")
	expect(shows(app, PAGE, "Orange")).to_be(true)
	app:click(`{PAGE} >> role:radio "Theme default"`)
	app:frames(10)
	expect(app:state("accent")).to_be("default")
end)

test("Devices lists your computers on Profile, this one first, and renames one", function()
	local app = open("Profile")
	app:scroll(PAGE, 900)
	app:frames(10)
	expect(shows(app, PAGE, "MacBook Pro")).to_be(true)
	expect(shows(app, PAGE, "devbox")).to_be(true)
	expect(shows(app, PAGE, "This device")).to_be(true)
	local mac = node(app, PAGE, "text", "MacBook Pro")
	app:click(`{PAGE} >> role:button "More for devbox"`)
	app:frames(10)
	app:click('role:menu >> role:button "Rename"')
	app:frames(10)
	app:fill('"Name for devbox"', "build-box")
	app:key("Enter")
	app:frames(10)
	expect(asked(app, "sessions.rename_device:box:build-box")).to_be(true)
	expect(node(app, PAGE, "text", "MacBook Pro")).to_be(mac)
end)

test("Files: the autosave delay shows while Autosave is on, each kept as set", function()
	local app = open(nil, "Files & Git")
	expect(shows(app, PAGE, "Word wrap")).to_be(true)
	expect(shows(app, PAGE, "Show hidden and ignored files")).to_be(true)
	expect(shows(app, PAGE, "Autosave delay")).to_be(false)
	app:click(`{PAGE} >> role:switch "Autosave"`)
	app:frames(10)
	expect(app:state("settings_files_autosave")).to_be(true)
	expect(shows(app, PAGE, "Autosave delay")).to_be(true)
	app:click(`{PAGE} >> role:switch "Word wrap"`)
	app:frames(10)
	expect(app:state("settings_files_word_wrap")).to_be(true)
end)

test("Profile asks whether a username is free only while you're choosing one", function()
	local app = open("Profile")
	app:wait('"never shown, only waited past"', { timeout_ms = 500 })
	app:frames(10)
	for _, c in calls(app) do
		expect(string.find(c, "account.check_username", 1, true)).to_be_nil()
	end
	app:click(`{PAGE} >> role:button "Claim a username"`)
	app:frames(10)
	app:type('role:textbox "Username"', "ada")
	app:wait('"never shown, only waited past"', { timeout_ms = 500 })
	app:frames(10)
	expect(asked(app, "account.check_username:ada")).to_be(true)
end)

test("Profile's fields stay the same nodes as the card moves over and beside them", function()
	local app = open("Profile")
	local field = node(app, PAGE, "textbox", "Name")
	expect(field).never.to_be_nil()
	app:resize(760, 900)
	app:frames(30)
	expect(node(app, PAGE, "textbox", "Name")).to_be(field)
	app:resize(1200, 900)
	app:frames(30)
	expect(node(app, PAGE, "textbox", "Name")).to_be(field)
end)

test("Notifications says when this computer's banner settings can't be read, and holds its switches", function()
	local app = open("General")
	app:command("settings_stub.refuse_next")
	app:click(`{NAV} >> role:tab "Notifications"`)
	app:frames(20)
	expect(shows(app, PAGE, "Couldn't read this computer's notification settings")).to_be(true)
	app:click(`{PAGE} >> role:switch "Desktop notifications"`)
	app:frames(10)
	expect(asked(app, "notifications.set")).to_be(false)
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(20)
	expect(shows(app, PAGE, "Couldn't read this computer's notification settings")).to_be(false)
end)

test("Appearance's code font size is kept as chosen, for the editor to read", function()
	local app = open("Appearance")
	expect(app:state("settings_code_font_size")).to_be(13)
	app:scroll(PAGE, 200)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Code & diff font size"`)
	app:frames(10)
	app:click('role:menuitem "15 pt"')
	app:frames(10)
	expect(app:state("settings_code_font_size")).to_be(15)
end)

test("Shortcuts lists the shell's shortcuts under their groups, each with its keys", function()
	local app = open("Shortcuts")
	if shows(app, PAGE, "No shortcuts yet") then
		return
	end
	for _, title in { "New chat", "Search", "Settings" } do
		expect(shows(app, PAGE, title)).to_be(true)
	end
	expect(shows(app, PAGE, "Sessions")).to_be(true)
end)

test("Appearance's conversation width is a slider kept as set, within production's range", function()
	local app = open("Appearance")
	expect(app:state("settings_conversation_width")).to_be(660)
	local slider = `{PAGE} >> role:slider ~"Conversation width"`
	expect(app:has(slider)).to_be(true)
	app:scroll(PAGE, 600)
	app:frames(4)
	app:click(slider)
	app:key("End")
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(1200)
	app:key("Home")
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(560)
end)

test("the interface text size scales the window's text and lines, at once and back", function()
	local app = open("Appearance")
	local function height(): number
		local _, _, _, h = box(app, `{PAGE} >> "Accent color"`)
		return h
	end
	expect(app:state("text_size")).to_be(13)
	local before = height()
	expect(before).to_be(18)
	app:set_state("text_size", 16)
	app:frames(20)
	expect(height()).to_be(22)
	app:set_state("text_size", 13)
	app:frames(20)
	expect(height()).to_be(before)
end)

test("a new chat's picture: chosen, kept, named, removed; its effect said, and gone with it", function()
	local app = open("Appearance")
	app:resize(1200, 1800)
	app:set_state("shell_wallpaper", "none")
	app:set_state("shell_wallpaper_effect", "halftone")
	app:frames(6)
	expect(shows(app, PAGE, "colored print dots")).to_be(false)
	app:set_state("shell_wallpaper", "image")
	app:frames(6)
	expect(shows(app, PAGE, "No image chosen")).to_be(true)
	app:click(`{PAGE} >> role:button "Choose Image"`)
	app:frames(10)
	expect(asked(app, "wallpaper.keep:assets/favicons/zeron.png")).to_be(true)
	expect(shows(app, PAGE, "zeron.png")).to_be(true)
	expect(shows(app, PAGE, "colored print dots")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Adjust"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Replace"`)).to_be(true)
	local image = app:state("shell_wallpaper_image") :: any
	expect(image and image.zoom).to_be(1)
	app:click(`{PAGE} >> role:button "Remove"`)
	app:frames(10)
	expect(app:state("shell_wallpaper")).to_be("none")
	expect(app:state("shell_wallpaper_image")).to_be_nil()
	expect(asked(app, "wallpaper.forget:assets/favicons/zeron.png")).to_be(true)
	expect(shows(app, PAGE, "colored print dots")).to_be(false)
end)

local ABOUT = "About & updates"
local function about(app: any, fields: { [string]: any })
	local now = { app_version = "0.2.131", app_build = "1793000000", available = false }
	for k, v in fields do
		now[k] = v
	end
	app:set_state("about", now)
	app:frames(6)
end

test("About says which Cielon this is, and that this app isn't what updates", function()
	local app = open(ABOUT)
	about(app, {})
	expect(shows(app, PAGE, "Not connected to the engine")).to_be(true)
	about(app, { engine_version = "0.2.131", engine_build = "abcdef1234.1793000000" })
	expect(shows(app, PAGE, '"0.2.131"')).to_be(true)
	expect(shows(app, PAGE, "abcdef1 · ")).to_be(true)
	expect(shows(app, PAGE, "Not packaged yet")).to_be(true)
	expect(shows(app, PAGE, "Updates go to the engine on this computer")).to_be(true)
	app:click(`{PAGE} >> role:button "Copy"`)
	app:frames(6)
	expect(app:has('"Version info copied"')).to_be(true)
	app:scroll(PAGE, 2000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Release notes"`)
	app:frames(4)
	expect(asked(app, "open_url:https://cielon.dev/#changelog")).to_be(true)
end)

test("an engine up to date says so and when it was checked; a check finds a newer one", function()
	local app = open(ABOUT)
	about(app, { engine_version = "0.2.131", latest = "0.2.131", checked_at = os.time() * 1000 })
	expect(shows(app, PAGE, "Cielon is up to date")).to_be(true)
	expect(shows(app, PAGE, "checked just now")).to_be(true)
	app:set_state("settings_stub_about_next", "pending")
	app:click(`{PAGE} >> role:button "Check for updates"`)
	app:frames(6)
	expect(shows(app, PAGE, "Checking for updates…")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Check for updates"`)).to_be(false)
	app:set_state("about_doing", "")
	app:set_state("settings_stub_about_next", "offline")
	app:click(`{PAGE} >> role:button "Check for updates"`)
	app:frames(6)
	expect(shows(app, PAGE, "This computer seems to be offline")).to_be(true)
	app:set_state("settings_stub_about_next", "ok")
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(6)
	expect(asked(app, "about.check")).to_be(true)
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true, checked_at = os.time() * 1000 })
	expect(shows(app, PAGE, "Cielon 0.2.140 is available")).to_be(true)
	expect(shows(app, PAGE, "You have 0.2.131")).to_be(true)
end)

test("updating the engine says so, then that it runs the new version; the app's own engine sends you to the app", function()
	local app = open(ABOUT)
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true })
	app:set_state("settings_stub_about_next", "pending")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(shows(app, PAGE, "Updating the engine…")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Update engine"`)).to_be(false)
	app:set_state("about_doing", "")
	app:set_state("settings_stub_about_next", "ok")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(asked(app, "about.apply")).to_be(true)
	expect(shows(app, PAGE, "Updated to Cielon 0.2.140")).to_be(true)
	expect(shows(app, PAGE, "The engine is starting again on it")).to_be(true)
	about(app, { engine_version = "0.2.140", latest = "0.2.140", available = false })
	expect(shows(app, PAGE, "The engine is running the new version")).to_be(true)
	app:set_state("about_doing", "")
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true })
	app:set_state("settings_stub_about_next", "unmanaged")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(shows(app, PAGE, "Update from the Cielon app")).to_be(true)
	app:set_state("about_doing", "")
	about(app, { engine_version = "0.2.131", error = "feed unreachable" })
	expect(shows(app, PAGE, "The engine couldn't reach the release feed")).to_be(true)
end)

test("an agent's settings dialog leaves as it was: its rows still its agent's while it fades", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Claude Code settings"`)
	app:frames(30)
	local dialog = 'role:dialog "Agent settings"'
	local said = "Hide Claude Code's own MCP servers"
	expect(shows(app, dialog, said)).to_be(true)
	app:click('role:button "Done"')
	app:frames(2)
	expect((app:tree(dialog):match("^[^\n]*"))).never.to_contain("hidden")
	expect(shows(app, dialog, said)).to_be(true)
	app:wait('"never shown, only waited past"', { timeout_ms = 400 })
	app:frames(4)
	expect((app:tree(dialog):match("^[^\n]*"))).to_contain("hidden")
end)

test("an agent's settings turn its $ skills and / commands on and off, kept for the composer by agent", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Claude Code settings"`)
	app:frames(10)
	expect(app:has('role:switch "Use $ for skills"')).to_be(true)
	expect(app:tree('role:switch "Use $ for skills"')).never.to_contain("unchecked")
	app:click('role:switch "Use $ for skills"')
	app:frames(6)
	expect(app:tree('role:switch "Use $ for skills"')).to_contain("unchecked")
	app:click('role:switch "Separate / commands"')
	app:frames(6)
	local kept = (app:state("settings_skill_completion") :: any)["claude-code"]
	expect(kept.dollar).to_be(false)
	expect(kept.separate).to_be(false)
	app:click('role:switch "Use $ for skills"')
	app:click('role:switch "Separate / commands"')
	app:frames(6)
	expect((app:state("settings_skill_completion") :: any)["claude-code"]).to_be_nil()
end)

test("a sign-in that asks for a code takes it pasted back, and the account arrives; Cancel gives it up", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Connect a Claude Code account"`)
	app:frames(10)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(true)
	expect(app:tree(`{PAGE} >> role:button "Finish"`)).to_contain("disabled")
	app:type('role:textbox "Authorization code"', "  abc123#state  ")
	app:frames(4)
	app:click(`{PAGE} >> role:button "Finish"`)
	app:frames(10)
	expect(asked(app, "agents.complete:claude-code:abc123#state")).to_be(true)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(false)
	expect(shows(app, PAGE, "Max")).to_be(true)
	app:click(`{PAGE} >> role:button "Add account"`)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Cancel"`)
	app:frames(10)
	expect(asked(app, "agents.cancel:claude-code")).to_be(true)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(false)
end)

test("an account whose window is used up says when it starts over, in this computer's time", function()
	local app = open("Providers")
	local now = os.time()
	local at = now + 2 * 3600
	local t = os.date("*t", at) :: any
	local h = t.hour % 12
	local clock = string.format("%d:%02d %s", if h == 0 then 12 else h, t.min, if t.hour < 12 then "AM" else "PM")
	local list = table.clone((app:state("agents") :: any).list)
	local one = table.clone(list[1])
	one.accounts = {
		{ id = "acc_1", email = "ada@example.net", plan = "Max", session = 1, week = 0.5, active = true, session_resets = at, week_resets = now + 3 * 86400 },
	}
	list[1] = one
	app:set_state("agents", { state = "ready", list = list })
	app:frames(10)
	expect(shows(app, PAGE, `Max · Limit reached, resets {clock}`)).to_be(true)
end)

test("Reduce motion in Appearance is the one setting every move asks", function()
	local app = open("Appearance")
	expect(app:state("motion_reduce")).to_be(false)
	app:scroll(PAGE, 500)
	app:frames(4)
	app:click(`{PAGE} >> role:switch "Reduce motion"`)
	app:frames(6)
	expect(app:state("motion_reduce")).to_be(true)
	app:click(`{PAGE} >> role:switch "Reduce motion"`)
	app:frames(6)
	expect(app:state("motion_reduce")).to_be(false)
end)

test("signed out, Account shows no forms: what an account gives, and the way to sign in", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Profile"`)
	app:frames(30)
	expect(app:has(`{PAGE} >> role:heading "Profile"`)).to_be(true)
	expect(shows(app, PAGE, "Sign in to show up as yourself across Cielon.")).to_be(true)
	expect(shows(app, PAGE, "Your member card")).to_be(true)
	expect(shows(app, PAGE, "Yours when you sign in")).to_be(true)
	for _, field in { 'role:textbox "Name"', 'role:textbox "Title"', 'role:button "Save changes"', 'role:button "Change"' } do
		expect(app:has(`{PAGE} >> {field}`)).to_be(false)
	end
	for _, words in { "Username", "Sign out", "Delete account", "Photo" } do
		expect(app:has(`{PAGE} >> "{words}"`)).to_be(false)
	end
	expect(app:has(`{PAGE} >> role:button "Sign in"`)).to_be(true)
	app:click(`{PAGE} >> role:button "Sign in"`)
	app:frames(10)
	expect(asked(app, "app.onboard")).to_be(true)
	app:command("settings_stub.sign_in")
	app:frames(30)
	expect(app:has(`{PAGE} >> role:textbox "Name"`)).to_be(true)
	expect(shows(app, PAGE, "Yours when you sign in")).to_be(false)
	app:scroll(PAGE, 3000)
	app:frames(4)
	expect(app:has(`{PAGE} >> role:button "Sign out"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Sign in"`)).to_be(false)
end)

test("a title is saved with the name's Save, and comes back from the edge", function()
	local app = open("Profile")
	app:type('role:textbox "Title"', "Analyst")
	app:frames(6)
	app:click(`{PAGE} >> role:button "Save changes"`)
	app:frames(10)
	expect(asked(app, "account.set_title:Analyst")).to_be(true)
	for _, c in calls(app) do
		expect(string.find(c, "account.rename", 1, true)).to_be_nil()
	end
	expect(((app:state("settings_me") :: any) or {}).title).to_be("Analyst")
	expect(app:tree(`{PAGE} >> role:button "Save changes"`)).to_contain("disabled")
	app:type('role:textbox "Title"', string.rep("x", 81))
	app:frames(6)
	expect(shows(app, PAGE, "longer than a title needs to be")).to_be(true)
	expect(app:tree(`{PAGE} >> role:button "Save changes"`)).to_contain("disabled")
end)

test("a photo is placed in a circle, cut from the middle at first, and can be removed", function()
	local app = open("Profile")
	expect(app:has(`{PAGE} >> role:button "Remove"`)).to_be(false)
	app:click(`{PAGE} >> role:button "Change"`)
	app:frames(10)
	expect(app:has('role:dialog "Your photo"')).to_be(true)
	expect(app:has('role:dialog "Your photo" >> #photo-crop')).to_be(true)
	app:click('role:dialog "Your photo" >> role:button "Use photo"')
	app:frames(10)
	local crop = app:state("settings_stub_last_crop") :: any
	expect(crop.side).to_be(800)
	expect(crop.x).to_be(200)
	expect(crop.y).to_be(0)
	expect(app:state("settings_photo_cropping")).to_be(false)
	expect(shows(app, PAGE, "Shows beside your name across Cielon")).to_be(true)
	local rx, ry = box(app, `{PAGE} >> role:button "Remove"`)
	local _, py, _, ph = box(app, "#setting-photo")
	local lx = box(app, `#setting-photo >> "Photo"`)
	expect(rx > lx + 140).to_be(true)
	expect(ry < py + ph / 2).to_be(true)
	expect(string.find(tostring(app:state("account_photo").avatar), "/auth/avatars/", 1, true)).never.to_be_nil()
	app:click(`{PAGE} >> role:button "Remove"`)
	app:frames(10)
	expect(asked(app, "account.remove_photo")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Remove"`)).to_be(false)
end)

test("zooming the photo cuts a smaller square, kept inside the picture", function()
	local app = open("Profile")
	app:click(`{PAGE} >> role:button "Change"`)
	app:frames(10)
	app:set_state("settings_photo_zoom", 2)
	app:set_state("settings_photo_centre", { x = 0.95, y = 0.05 })
	app:frames(4)
	app:click('role:dialog "Your photo" >> role:button "Use photo"')
	app:frames(10)
	local crop = app:state("settings_stub_last_crop") :: any
	expect(crop.side).to_be(400)
end)

local DELETE_DIALOG = 'role:dialog "Delete your account?"'
local function try_delete(app: any, typed: string, word: string)
	app:set_state("settings_stub_delete_word", word)
	app:scroll(PAGE, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Delete account"`)
	app:frames(10)
	app:type(`{DELETE_DIALOG} >> role:textbox ~"Type"`, typed)
	app:frames(6)
	app:click(`{DELETE_DIALOG} >> role:button "Delete account"`)
	app:frames(20)
end

local function deletes_asked(app: any): number
	local n = 0
	for _, c in calls(app) do
		n += if c == "account.delete" then 1 else 0
	end
	return n
end

test("deleting the account takes your address typed back, then signs out to setup", function()
	local app = open("Profile")
	app:scroll(PAGE, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Delete account"`)
	app:frames(10)
	expect(app:tree(`{DELETE_DIALOG} >> role:button "Delete account"`)).to_contain("disabled")
	app:type(`{DELETE_DIALOG} >> role:textbox ~"Type"`, "someone@example.net")
	app:frames(6)
	expect(app:tree(`{DELETE_DIALOG} >> role:button "Delete account"`)).to_contain("disabled")
	app:click(`{DELETE_DIALOG} >> role:button "Delete account"`)
	app:frames(10)
	expect(deletes_asked(app)).to_be(0)
	app:key("Escape")
	app:frames(20)
	try_delete(app, "ada@example.net", "last_admin")
	expect(app:has('"Couldn\'t delete your account"')).to_be(true)
	expect(app:has('"You\'re the only admin of your organization. Make someone else an admin first."')).to_be(true)
	expect(asked(app, "account.sign_out")).to_be(false)
	try_delete(app, "ada@example.net", "ok")
	expect(asked(app, "account.sign_out")).to_be(true)
	expect(asked(app, "app.onboard")).to_be(true)
end)

test("typing your address and then cancelling deletes nothing", function()
	local app = open("Profile")
	app:scroll(PAGE, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Delete account"`)
	app:frames(10)
	app:type(`{DELETE_DIALOG} >> role:textbox ~"Type"`, "ada@example.net")
	app:frames(6)
	app:click(`{DELETE_DIALOG} >> role:button "Cancel"`)
	app:frames(20)
	expect(deletes_asked(app)).to_be(0)
	expect(app:state("settings_deleting_account")).to_be(false)
	app:click(`{PAGE} >> role:button "Delete account"`)
	app:frames(10)
	app:type(`{DELETE_DIALOG} >> role:textbox ~"Type"`, "ada@example.net")
	app:frames(6)
	app:click(DELETE_DIALOG)
	app:frames(10)
	expect(deletes_asked(app)).to_be(0)
	app:click(`{DELETE_DIALOG} >> role:textbox ~"Type"`)
	app:key("Enter")
	app:frames(20)
	expect(deletes_asked(app)).to_be(1)
end)

test("a delete that didn't go through says so plainly and can be tried again", function()
	local app = open("Profile")
	try_delete(app, "ada@example.net", "offline")
	expect(app:has('"Cielon can\'t be reached right now."')).to_be(true)
	expect(asked(app, "account.sign_out")).to_be(false)
	try_delete(app, "ada@example.net", "failed")
	expect(app:has('"Something went wrong."')).to_be(true)
	expect(asked(app, "account.sign_out")).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Delete account"`)).to_be(true)
	try_delete(app, "ada@example.net", "ok")
	expect(deletes_asked(app)).to_be(3)
	expect(asked(app, "account.sign_out")).to_be(true)
	expect(asked(app, "app.onboard")).to_be(true)
end)

test("deleting asks you to sign in again first, then deletes once you have", function()
	local app = open("Profile")
	app:set_state("settings_stub_step_up_word", "wait")
	try_delete(app, "ada@example.net", "step_up_required")
	expect(asked(app, "account.delete_signed_in")).to_be(true)
	expect(app:state("settings_deleting_account")).to_be(true)
	expect(app:state("settings_delete_signing_in")).to_be(true)
	expect(app:has(`{DELETE_DIALOG} >> "To delete your account, sign in again"`)).to_be(true)
	expect(app:state("settings_delete_busy")).to_be(true)
	expect(asked(app, "account.sign_out")).to_be(false)
	app:command("settings_stub.signed_in_again")
	app:frames(20)
	expect(app:state("settings_delete_signing_in")).to_be(false)
	expect(asked(app, "account.sign_out")).to_be(true)
	expect(asked(app, "app.onboard")).to_be(true)
end)

test("closing the dialog while you sign in again stops waiting, and deletes nothing", function()
	local app = open("Profile")
	app:set_state("settings_stub_step_up_word", "wait")
	try_delete(app, "ada@example.net", "step_up_required")
	expect(app:state("settings_delete_signing_in")).to_be(true)
	app:click(`{DELETE_DIALOG} >> role:button "Cancel"`)
	app:frames(20)
	expect(asked(app, "account.cancel_step_up")).to_be(true)
	expect(app:state("settings_delete_signing_in")).to_be(false)
	expect(app:state("settings_delete_busy")).to_be(false)
	expect(app:has('"Couldn\'t delete your account"')).to_be(false)
	expect(asked(app, "account.sign_out")).to_be(false)
	app:set_state("settings_stub_step_up_word", "ok")
	try_delete(app, "ada@example.net", "step_up_required")
	expect(asked(app, "app.onboard")).to_be(true)
end)

test("a sign-in again that doesn't land, or a refusal after it, says so plainly", function()
	local app = open("Profile")
	app:set_state("settings_stub_step_up_word", "timed_out")
	try_delete(app, "ada@example.net", "step_up_required")
	expect(app:has('"Signing in again took too long, so nothing was deleted. Try again."')).to_be(true)
	expect(app:state("settings_delete_signing_in")).to_be(false)
	expect(app:state("settings_deleting_account")).to_be(false)
	app:set_state("settings_stub_step_up_word", "last_admin")
	try_delete(app, "ada@example.net", "step_up_required")
	expect(app:has('"You\'re the only admin of your organization. Make someone else an admin first."')).to_be(true)
	try_delete(app, "ada@example.net", "busy")
	expect(app:has('"Someone in your organization is changing roles right now. Try again in a moment."')).to_be(true)
	try_delete(app, "ada@example.net", "try_again")
	expect(app:has('"Your account couldn\'t be deleted just now. Nothing was removed. Try again in a moment."')).to_be(true)
	expect(asked(app, "account.sign_out")).to_be(false)
end)

local function count(app: any, scope: string, text: string): number
	local n = 0
	for line in app:tree(scope):gmatch("[^\n]+") do
		if line:find(text, 1, true) and not line:find(" hidden", 1, true) then
			n += 1
		end
	end
	return n
end

test("signing keys list this computer first, then the others; a revoked one stays quietly", function()
	local app = open("Profile")
	app:scroll(PAGE, 2000)
	app:frames(10)
	expect(app:has(`{PAGE} >> "Signing keys"`)).to_be(true)
	expect(app:has(`{PAGE} >> #setting-signing_keys >> ~"If you don't recognise a key, revoke it."`)).to_be(true)
	local _, mac = box(app, `{PAGE} >> "This computer"`)
	local _, dev = box(app, `{PAGE} >> "dev"`)
	local _, old = box(app, `{PAGE} >> "old-laptop"`)
	expect(mac < dev and dev < old).to_be(true)
	expect(shows(app, PAGE, "a1b2 c3d4 e5f6 0718")).to_be(true)
	expect(shows(app, PAGE, "2930 4a5b")).to_be(false)
	expect(shows(app, PAGE, "Added ")).to_be(true)
	expect(shows(app, PAGE, "Revoked ")).to_be(true)
	expect(count(app, PAGE, 'button "Revoke"')).to_be(2)
end)

test("revoking a signing key asks first, then the engine revokes it and it shows Revoked", function()
	local app = open("Profile")
	app:scroll(PAGE, 2000)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Revoke"[2]`)
	app:frames(10)
	local dialog = 'role:dialog "Revoke this key?"'
	expect(app:has(`{dialog} >> "Plugins and templates it signed will stop counting as yours."`)).to_be(true)
	app:click(`{dialog} >> role:button "Cancel"`)
	app:frames(20)
	expect(asked(app, "account.revoke_key:k_dev")).to_be(false)
	app:click(`{PAGE} >> role:button "Revoke"[2]`)
	app:frames(10)
	app:click(`{dialog} >> role:button "Revoke"`)
	app:frames(20)
	expect(asked(app, "account.revoke_key:k_dev")).to_be(true)
	expect(count(app, PAGE, 'button "Revoke"')).to_be(1)
	expect(count(app, PAGE, "Revoked ")).to_be(2)
end)

test("a signing key added on another device is New for one visit", function()
	local app = open("Profile")
	app:scroll(PAGE, 2000)
	app:frames(10)
	expect(app:has(`{PAGE} >> "New"`)).to_be(true)
	app:click(`{NAV} >> role:tab "General"`)
	app:frames(20)
	app:click(`{NAV} >> role:tab "Profile"`)
	app:frames(30)
	app:scroll(PAGE, 2000)
	app:frames(10)
	expect(app:has(`{PAGE} >> "dev"`)).to_be(true)
	expect(app:has(`{PAGE} >> "New"`)).to_be(false)
end)

test("no signing keys yet: the card says how one is made", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:set_state("settings_stub_keys", "none")
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Profile"`)
	app:frames(30)
	app:scroll(PAGE, 2000)
	app:frames(10)
	expect(shows(app, PAGE, "No signing keys yet.")).to_be(true)
	expect(shows(app, PAGE, "One is made when you sign a plugin.")).to_be(true)
	expect(count(app, PAGE, 'button "Revoke"')).to_be(0)
end)

test("your photo shows at both sidebars' feet once chosen, and goes when removed", function()
	local app = open("Profile")
	local foot = `{NAV} >> role:button "Ada"`
	expect(app:has(foot)).to_be(true)
	local before = app:tree(foot)
	expect(before).never.to_contain("img")
	app:click(`{PAGE} >> role:button "Change"`)
	app:frames(10)
	app:click('role:dialog "Your photo" >> role:button "Use photo"')
	app:frames(20)
	local photo = app:state("account_photo") :: any
	expect(string.find(photo.avatar, "/auth/avatars/", 1, true)).never.to_be_nil()
	expect((app:state("account_photo_files") :: any)[photo.avatar]).to_be("assets/favicons/zeron.png")
	expect(app:tree(foot)).to_contain("img")
	app:click(`{NAV} >> role:button "Back to chats"`)
	app:frames(30)
	expect(app:tree('#shell-sidebar >> role:button "Ada"')).to_contain("img")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Profile"`)
	app:frames(20)
	app:click(`{PAGE} >> role:button "Remove"`)
	app:frames(20)
	expect(app:tree(foot)).never.to_contain("img")
end)

test("a photo the edge won't take says why, and the dialog stays to try another", function()
	local app = open("Profile")
	app:click(`{PAGE} >> role:button "Change"`)
	app:frames(10)
	app:set_state("settings_stub_photo_word", "too_large")
	app:click('role:dialog "Your photo" >> role:button "Use photo"')
	app:frames(20)
	expect(app:has('"Couldn\'t change your photo"')).to_be(true)
	expect(app:has('"That picture is too large. Try a smaller one."')).to_be(true)
	expect(app:state("settings_photo_cropping")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Remove"`)).to_be(false)
end)

test("the pages are one tab list: the open one selected, the arrows between them; the search's hint reads as one", function()
	local app = open("Organization")
	expect(app:has(`{NAV} >> role:tablist "Settings pages"`)).to_be(true)
	expect(app:has(`{NAV} >> role:button "Back to chats"`)).to_be(true)
	app:click(`{NAV} >> role:textbox "Search settings"`)
	app:key("Tab")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tab "Organization"`)).to_contain("focused")
	expect(app:tree(`{NAV} >> role:tab "General"`)).never.to_contain("focused")
	app:key("ArrowDown")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tab "Organization"`)).never.to_contain("focused")
	expect(app:tree(`{NAV} >> role:tablist "Settings pages"`)).to_contain("focused")
	app:key("Tab")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tablist "Settings pages"`)).never.to_contain("focused")
	expect(app:has(`{NAV} >> #settings-search >> "Command F"`) or app:has(`{NAV} >> #settings-search >> "Ctrl F"`)).to_be(true)
end)

test("Shortcuts shows the Appshot hotkey while Appshots are on, as set, and sends you to change it", function()
	local app = open("Shortcuts")
	expect(shows(app, PAGE, "Capture Appshot")).to_be(false)
	app:set_state("appshots_enabled", true)
	app:frames(10)
	expect(shows(app, PAGE, "Capture Appshot")).to_be(true)
	expect(app:has(`{PAGE} >> "Control Option Space"`) or app:has(`{PAGE} >> "Ctrl Alt Space"`)).to_be(true)
	app:set_state("appshots_shortcut", "cmd+shift+2")
	app:frames(10)
	expect(app:has(`{PAGE} >> "Shift Command 2"`) or app:has(`{PAGE} >> "Ctrl Shift 2"`)).to_be(true)
	app:scroll(`{PAGE} >> role:heading "Shortcuts"`, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Change"`)
	app:frames(20)
	expect(app:has(`{NAV} >> role:tab "Appshots"`)).to_be(true)
	expect(shows(app, PAGE, "Capture Appshots")).to_be(true)
end)

test("Providers stands on the page's middle, as General does", function()
	local app = open("General")
	app:resize(1400, 900)
	app:frames(30)
	local gx = box(app, `{PAGE} >> role:heading "General"`)
	app:click(`{NAV} >> role:tab "Providers"`)
	app:frames(40)
	local px = box(app, `{PAGE} >> role:heading "Providers"`)
	expect(gx > 0).to_be(true)
	expect(math.abs(px - gx) < 1).to_be(true)
end)

local function box_of(app: any, scope: string, part: string): { x: number, y: number, w: number, h: number }?
	for l in app:tree(scope):gmatch("[^\n]+") do
		if l:find(part, 1, true) then
			local x, y, w, h = l:match("(%-?[%d%.]+),(%-?[%d%.]+) ([%d%.]+)x([%d%.]+)")
			if x then
				return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
			end
		end
	end
	return nil
end

local NEW_CHAT = "#appearance-new-chat"
local function inline(app: any, label: string, control: string)
	local words, ctl = box_of(app, NEW_CHAT, `text "{label}"`), box_of(app, NEW_CHAT, control)
	expect(words ~= nil and ctl ~= nil).to_be(true)
	local w, c = words :: any, ctl :: any
	expect(c.x > w.x + 300).to_be(true)
	expect(math.abs((c.y + c.h / 2) - (w.y + w.h / 2)) < 24).to_be(true)
end

test("the wallpaper's rows stand inline in one card, a hairline only between them, in each state", function()
	local app = open("Appearance")
	app:resize(1200, 1800)
	app:set_state("shell_wallpaper", "none")
	app:set_state("shell_wallpaper_image", nil)
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(0)
	inline(app, "Wallpaper", `button "Wallpaper"`)
	app:set_state("shell_wallpaper", "image")
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(2)
	inline(app, "Wallpaper", `button "Wallpaper"`)
	inline(app, "No image chosen", `button "Choose Image"`)
	for _, effect in { "none", "dither" } do
		app:set_state("shell_wallpaper_image", { path = "assets/favicons/zeron.png", name = "zeron.png", w = 512, h = 512, x = 0.5, y = 0.5, zoom = 1 })
		app:set_state("shell_wallpaper_effect", effect)
		app:frames(10)
		expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(2)
		inline(app, "Wallpaper", `button "Wallpaper"`)
		inline(app, "zeron.png", `button "Replace"`)
		inline(app, "Effect", `button "Effect"`)
	end
	expect(shows(app, NEW_CHAT, "Rebuilds the artwork with a dithered")).to_be(true)
	app:set_state("shell_wallpaper", "none")
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(0)
	expect(app:state("shell_wallpaper_image")).never.to_be_nil()
end)

test("worktree storage uses an independent opt-in and a read-only preview", function()
	local app = open(nil, "Files & Git")
	local manage = `{PAGE} >> role:switch "Manage new worktrees"`
	expect(app:tree(manage)).to_contain("unchecked")
	expect(asked(app, "settings.engine:WorktreeStorage:preview")).to_be(false)
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(manage)
	app:frames(10)
	expect(app:state("storage_enabled")).to_be(true)
	expect(app:state("storage_budget")).to_be("40")
	expect(app:state("storage_idle")).to_be("48")
	expect(app:state("storage_hibernate")).to_be(false)
	expect(asked(app, "settings.engine:WorktreeStorage:configure")).to_be(true)
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Preview cleanup"`)
	app:frames(10)
	expect(asked(app, "settings.engine:WorktreeStorage:preview")).to_be(true)
	expect(asked(app, "settings.engine:WorktreeStorage:apply")).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Clear build cache"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Pin"`)).to_be(true)
	expect(shows(app, PAGE, "Existing checkout")).to_be(true)
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Clear build cache"`)
	app:frames(10)
	expect(asked(app, "settings.engine:WorktreeStorage:apply")).to_be(true)
end)

test("worktree storage defaults to 30 GB / 24h, shows total checkouts, and sweeps finished worker worktrees", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	-- Before settings load from the engine, initial defaults match Phase 1 engine defaults.
	expect(app:state("storage_enabled")).to_be(true)
	expect(app:state("storage_compiler")).to_be(true)
	expect(app:state("storage_hibernate")).to_be(true)
	expect(app:state("storage_budget")).to_be("30")
	expect(app:state("storage_idle")).to_be("24")

	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{PAGE} >> role:tab "Files & Git"`)
	app:frames(30)
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(`{PAGE} >> role:switch "Manage new worktrees"`)
	app:frames(10)

	-- 30 GB is offered in the Build storage budget picker.
	app:click(`{PAGE} >> role:button "Build storage budget"`)
	app:frames(10)
	expect(app:has('role:menuitem "30 GB"')).to_be(true)
	app:click('role:menuitem "30 GB"')
	app:frames(10)
	expect(app:state("storage_budget")).to_be("30")

	-- Older engines without totalCheckoutBytes or ephemeralSweepCount fall back cleanly.
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Preview cleanup"`)
	app:frames(10)
	expect(app:has(`{PAGE} >> "2.0 GB of 30 GB used for builds, including 0 B of shared compiler results."`)).to_be(true)
	expect(app:has(`{PAGE} >> "Clean up finished worker worktrees"`)).to_be(false)
	expect(app:has("#settings-storage-sweep-ephemeral")).to_be(false)

	-- When totalCheckoutBytes and ephemeralSweepCount > 0 are present, show total checkouts and sweep row.
	local report_with_sweep = table.clone(app:state("storage_report") :: any)
	report_with_sweep.totalCheckoutBytes = 750000000
	report_with_sweep.ephemeralSweepCount = 1
	report_with_sweep.ephemeralSweepBytes = 420000000
	app:set_state("storage_report", report_with_sweep)
	app:frames(10)
	expect(app:has(`{PAGE} >> "2.0 GB of 30 GB used for builds, including 0 B of shared compiler results, plus 750.0 MB in checkouts."`)).to_be(true)
	expect(app:has(`{PAGE} >> "Clean up finished worker worktrees"`)).to_be(true)
	expect(app:has(`{PAGE} >> "1 clean worktree ready to reclaim (420.0 MB). Recovery refs stay intact."`)).to_be(true)
	expect(app:has("#settings-storage-sweep-ephemeral")).to_be(true)

	local plural_report = table.clone(report_with_sweep)
	plural_report.ephemeralSweepCount = 3
	plural_report.ephemeralSweepBytes = 1500000000
	app:set_state("storage_report", plural_report)
	app:frames(10)
	expect(app:has(`{PAGE} >> "3 clean worktrees ready to reclaim (1.5 GB). Recovery refs stay intact."`)).to_be(true)

	-- Simplified Chinese renders the checkout summary and sweep row live.
	app:set_state("settings_language", "zh-Hans")
	app:frames(10)
	expect(app:has(`{PAGE} >> "构建已用 2.0 GB，预算 30 GB，其中共享编译结果占 0 B；工作树检出另占 750.0 MB。"`)).to_be(true)
	expect(app:has(`{PAGE} >> "清理已完成的工作节点工作树"`)).to_be(true)
	expect(app:has(`{PAGE} >> "3 个干净的工作树可回收（约 1.5 GB）。恢复引用将保留。"`)).to_be(true)
	app:set_state("settings_language", "en")
	app:frames(10)

	-- Zero sweepable worktrees hides the sweep row again.
	local zero_report = table.clone(plural_report)
	zero_report.ephemeralSweepCount = 0
	app:set_state("storage_report", zero_report)
	app:frames(10)
	expect(app:has("#settings-storage-sweep-ephemeral")).to_be(false)

	-- Clicking Clean up invokes sweepEphemeral and refreshes the preview.
	app:set_state("storage_report", plural_report)
	app:frames(10)
	local previews_before = 0
	for _, c in calls(app) do
		if c == "settings.engine:WorktreeStorage:preview" then
			previews_before += 1
		end
	end
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click("#settings-storage-sweep-ephemeral")
	app:frames(15)
	expect(asked(app, "settings.engine:WorktreeStorage:sweepEphemeral")).to_be(true)
	expect(app:has('"No worker worktrees were cleaned up"')).to_be(true)
	local previews_after = 0
	for _, c in calls(app) do
		if c == "settings.engine:WorktreeStorage:preview" then
			previews_after += 1
		end
	end
	expect(previews_after).to_be(previews_before + 1)
end)

test("worktree storage pool settings configure poolEnabled and poolSize, and stay hidden on legacy engines", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1200)
	app:frames(30)
	-- Before settings load from the engine, pool defaults match engine defaults.
	expect(app:state("storage_pool_enabled")).to_be(true)
	expect(app:state("storage_pool_size")).to_be("4")
	expect(app:state("storage_pool_supported")).to_be(false)

	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{PAGE} >> role:tab "Files & Git"`)
	app:frames(30)

	-- Legacy engine (settings lacks poolEnabled): pool controls stay hidden and configure omits pool fields.
	expect(app:has(`{PAGE} >> role:switch "Reuse worktree slots"`)).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Pool size per repo"`)).to_be(false)
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(`{PAGE} >> role:switch "Manage new worktrees"`)
	app:frames(10)
	local legacy_saved = app:state("storage_saved") :: any
	expect(legacy_saved.enabled).to_be(true)
	expect(legacy_saved.poolEnabled).to_be_nil()
	expect(legacy_saved.poolSize).to_be_nil()

	-- Modern engine with pool support: controls appear even if Manage new worktrees is turned off.
	app:set_state("storage_pool_supported", true)
	app:frames(10)
	expect(app:has(`{PAGE} >> role:switch "Reuse worktree slots"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Pool size per repo"`)).to_be(true)

	app:click(`{PAGE} >> role:switch "Manage new worktrees"`)
	app:frames(10)
	expect(app:state("storage_enabled")).to_be(false)
	expect(app:has(`{PAGE} >> role:switch "Reuse worktree slots"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Pool size per repo"`)).to_be(true)

	-- Picking Pool size per repo sends configure with poolEnabled and poolSize.
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Pool size per repo"`)
	app:frames(10)
	expect(app:has('role:menuitem "1 slot"')).to_be(true)
	expect(app:has('role:menuitem "4 slots"')).to_be(true)
	expect(app:has('role:menuitem "8 slots"')).to_be(true)
	expect(app:has('role:menuitem "16 slots"')).to_be(true)
	app:click('role:menuitem "8 slots"')
	app:frames(10)
	expect(app:state("storage_pool_size")).to_be("8")
	local modern_saved = app:state("storage_saved") :: any
	expect(modern_saved.poolEnabled).to_be(true)
	expect(modern_saved.poolSize).to_be(8)

	-- Toggling Reuse worktree slots off hides Pool size per repo and persists poolEnabled = false.
	app:click(`{PAGE} >> role:switch "Reuse worktree slots"`)
	app:frames(10)
	expect(app:state("storage_pool_enabled")).to_be(false)
	expect(app:has(`{PAGE} >> role:button "Pool size per repo"`)).to_be(false)
	local disabled_saved = app:state("storage_saved") :: any
	expect(disabled_saved.poolEnabled).to_be(false)
	expect(disabled_saved.poolSize).to_be(8)

	-- Turning Reuse worktree slots back on brings Pool size per repo back.
	app:click(`{PAGE} >> role:switch "Reuse worktree slots"`)
	app:frames(10)
	expect(app:state("storage_pool_enabled")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Pool size per repo"`)).to_be(true)
	expect((app:state("storage_saved") :: any).poolEnabled).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("worktree storage preview lists pool slots, trims idle caches, resets quarantined slots, and renders zh-Hans", function()
	local app = open(nil, "Files & Git")
	app:resize(1200, 1200)
	app:frames(10)
	app:set_state("storage_pool_supported", true)
	app:frames(10)
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(`{PAGE} >> role:switch "Manage new worktrees"`)
	app:frames(10)
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Preview cleanup"`)
	app:frames(10)

	-- Without pool slots, Trim idle slot caches and the slot list stay hidden.
	expect(app:has("#settings-storage-trim-pool")).to_be(false)
	expect(app:has("#settings-storage-pool-slots")).to_be(false)

	local now_ms = os.time() * 1000
	local slots = {
		{
			id = "slot-1-id",
			index = 1,
			path = "/work/worktrees/cielon/.slots/slot-1",
			repo = "/work/cielon",
			phase = "Available",
			lastUse = now_ms,
			bytes = 1200000000,
			checkoutBytes = 420000000,
		},
		{
			id = "slot-2-id",
			index = 2,
			path = "/work/worktrees/cielon/.slots/slot-2",
			repo = "/work/cielon",
			phase = "Leased",
			activeBranch = "cielon/feat-pool",
			lastUse = now_ms,
			bytes = 800000000,
			checkoutBytes = 430000000,
		},
		{
			id = "slot-3-id",
			index = 3,
			path = "/work/worktrees/cielon/.slots/slot-3",
			repo = "/work/cielon",
			phase = "Quarantined",
			activeBranch = "cielon/dirty-env",
			lastUse = now_ms,
			bytes = 0,
			checkoutBytes = 410000000,
			quarantineReason = "Ignored non-cache file present: .env.local",
		},
	}
	app:set_state("storage_pool_slots", slots)
	app:frames(10)

	-- Pool slots list renders Available, Leased, and Quarantined with Reset slot only on Quarantined.
	expect(app:has("#settings-storage-pool-slots")).to_be(true)
	expect(shows(app, "#settings-storage-pool-slots", "Worktree pool slots")).to_be(true)
	expect(shows(app, "#settings-storage-pool-slots", "slot-1  ·  cielon")).to_be(true)
	expect(shows(app, "#settings-storage-pool-slots", "Checkout 420.0 MB  ·  Builds 1.2 GB")).to_be(true)
	expect(shows(app, "#settings-storage-pool-slots", "Available")).to_be(true)
	expect(shows(app, "#settings-storage-pool-slots", "slot-2  ·  cielon  ·  cielon/feat-pool")).to_be(true)
	expect(shows(app, "#settings-storage-pool-slots", "In use")).to_be(true)
	expect(shows(app, "#settings-storage-pool-slots", "slot-3  ·  cielon  ·  cielon/dirty-env")).to_be(true)
	expect(shows(app, "#settings-storage-pool-slots", "Quarantined  ·  Ignored non-cache file present: .env.local")).to_be(true)
	expect(count(app, "#settings-storage-pool-slots", 'button "Reset slot"')).to_be(1)

	-- Trim idle slot caches row shows count and build cache bytes when Available slots exist.
	expect(app:has("#settings-storage-trim-pool")).to_be(true)
	expect(app:has(`{PAGE} >> "Trim idle slot caches"`)).to_be(true)
	expect(app:has(`{PAGE} >> "1 idle slot (1.2 GB in build caches). Clears disposable caches while keeping the warm slot ready for reuse."`)).to_be(true)

	-- Even with zero regular worktree rows, presence of pool slots prevents the empty message.
	app:set_state("storage_rows", {})
	app:frames(10)
	expect(shows(app, PAGE, "No worktrees found on this computer.")).to_be(false)

	-- Simplified Chinese localization renders pool settings, trim row, and slot states cleanly.
	app:set_state("settings_language", "zh-Hans")
	app:frames(10)
	expect(app:has(`{PAGE} >> "复用工作树槽位"`)).to_be(true)
	expect(app:has(`{PAGE} >> "每个仓库的槽位数量"`)).to_be(true)
	expect(app:has(`{PAGE} >> "清理空闲槽位缓存"`)).to_be(true)
	expect(app:has(`{PAGE} >> "1 个空闲槽位（构建缓存占 1.2 GB）。将清除可重建缓存，同时保留槽位以便继续复用。"`)).to_be(true)
	expect(app:has(`#settings-storage-pool-slots >> "工作树槽位池"`)).to_be(true)
	expect(app:has(`#settings-storage-pool-slots >> "可用"`)).to_be(true)
	expect(app:has(`#settings-storage-pool-slots >> "使用中"`)).to_be(true)
	expect(app:has(`#settings-storage-pool-slots >> "已隔离  ·  Ignored non-cache file present: .env.local"`)).to_be(true)
	expect(app:has(`#settings-storage-pool-slots >> role:button "重置槽位"`)).to_be(true)
	app:set_state("settings_language", "en")
	app:frames(10)

	-- An Available slot with 0 Cargo cache bytes still shows the idle trim hint (in-slot caches may exist).
	local zero_cache_slot = table.clone(slots[1])
	zero_cache_slot.bytes = 0
	app:set_state("storage_pool_slots", { zero_cache_slot })
	app:frames(10)
	expect(app:has("#settings-storage-trim-pool")).to_be(true)
	expect(app:has(`{PAGE} >> "1 idle slot ready to trim. Clears disposable caches while keeping the warm slot ready for reuse."`)).to_be(true)

	-- With zero Available slots (only Leased + Quarantined), Trim hides while Reset slot stays visible.
	app:set_state("storage_pool_slots", { slots[2], slots[3] })
	app:frames(10)
	expect(app:has("#settings-storage-trim-pool")).to_be(false)
	expect(count(app, "#settings-storage-pool-slots", 'button "Reset slot"')).to_be(1)

	-- Clicking Trim idle slot caches invokes trimPool, shows toast, and refreshes preview.
	app:set_state("storage_pool_slots", slots)
	app:frames(10)
	local function preview_count(): number
		local n = 0
		for _, c in calls(app) do
			if c == "settings.engine:WorktreeStorage:preview" then
				n += 1
			end
		end
		return n
	end
	local before_trim = preview_count()
	app:scroll(PAGE, 2400)
	app:frames(10)
	app:click("#settings-storage-trim-pool")
	app:frames(15)
	expect(asked(app, "settings.engine:WorktreeStorage:trimPool")).to_be(true)
	expect(app:has('"No idle slot caches were trimmed"')).to_be(true)
	expect(preview_count()).to_be(before_trim + 1)

	-- Clicking Reset slot on a Quarantined slot invokes resetSlot, shows toast, and refreshes preview.
	app:set_state("storage_pool_slots", { slots[3] })
	app:frames(10)
	local before_reset = preview_count()
	app:scroll(PAGE, 3200)
	app:frames(10)
	app:click('#settings-storage-pool-slots >> role:button "Reset slot"')
	app:frames(15)
	expect(asked(app, "settings.engine:WorktreeStorage:resetSlot")).to_be(true)
	expect(app:has('"Worktree slot reset"')).to_be(true)
	expect(preview_count()).to_be(before_reset + 1)
	expect(app:error()).to_be_nil()
end)

test("notifications sound style defaults to Rangefinder, switches styles, and previews each chime", function()
	local app = open("Notifications")
	expect(app:has("#settings-sound-pack")).to_be(true)
	expect(app:has("#sound-preview-done")).to_be(true)
	expect(app:has("#sound-preview-request")).to_be(true)
	expect(app:has("#sound-preview-attention")).to_be(true)

	-- Default style is Rangefinder -> previewing Task completed plays "shutter/done"
	expect(app:state("settings_sound_pack")).to_be("shutter")
	expect(shows(app, PAGE, "Rangefinder")).to_be(true)
	app:click("#sound-preview-done")
	app:frames(10)
	expect(asked(app, "sound.play:shutter/done")).to_be(true)

	-- Switch Sound style to Rounded -> auto-previews legacy "done"
	app:click(`#settings-sound-pack >> "Sound style"`)
	app:frames(10)
	app:click('role:menuitem "Rounded"')
	app:frames(15)
	expect(app:state("settings_sound_pack")).to_be("rounded")
	expect(asked(app, "sound.play:done")).to_be(true)

	-- Switch Sound style to Cielon Liquid -> auto-previews liquid/done
	app:click(`#settings-sound-pack >> "Sound style"`)
	app:frames(10)
	app:click('role:menuitem "Cielon Liquid"')
	app:frames(15)
	expect(app:state("settings_sound_pack")).to_be("liquid")
	expect(asked(app, "sound.play:liquid/done")).to_be(true)

	-- Previewing Request and Attention plays the Liquid glass cues
	app:click("#sound-preview-request")
	app:frames(10)
	app:click("#sound-preview-attention")
	app:frames(10)
	expect(asked(app, "sound.play:liquid/request")).to_be(true)
	expect(asked(app, "sound.play:liquid/attention")).to_be(true)

	-- Switch to Soft Marimba and Felt Piano -> auto-previews each new pack
	app:click(`#settings-sound-pack >> "Sound style"`)
	app:frames(10)
	app:click('role:menuitem "Soft Marimba"')
	app:frames(15)
	expect(app:state("settings_sound_pack")).to_be("marimba")
	expect(asked(app, "sound.play:marimba/done")).to_be(true)

	app:click(`#settings-sound-pack >> "Sound style"`)
	app:frames(10)
	app:scroll("role:menu", 280)
	app:frames(10)
	app:click('role:menuitem "Felt Piano"')
	app:frames(15)
	expect(app:state("settings_sound_pack")).to_be("feltpiano")
	expect(asked(app, "sound.play:feltpiano/done")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("search switches tabs on General, Browser, and Organization, and Cloud joins Workspace without a duplicate heading", function()
	local app = open()
	app:command("cloud_stub.offer")
	app:frames(20)
	local nav = app:tree(NAV)
	local _, cloud_mentions = nav:gsub('"Cloud"', "")
	expect(cloud_mentions).to_be(1)
	local ws_at = nav:find('"Workspace"', 1, true) or 0
	local mcp_at = nav:find('"MCP"', 1, true) or 0
	local cloud_at = nav:find('"Cloud"', 1, true) or 0
	local proj_at = nav:find('"Projects"', 1, true) or 0
	expect(ws_at < mcp_at and mcp_at < cloud_at and cloud_at < proj_at).to_be(true)

	-- Searching "autosave" opens General -> Files & Git tab
	app:type(`{NAV} >> #settings-search`, "autosave")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Autosave"`)).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/general")
	expect(app:state("settings_general_tab")).to_be("files_git")
	expect(shows(app, PAGE, "Word wrap")).to_be(true)

	-- Searching "clear history" opens Browser -> History tab
	app:fill(`{NAV} >> "Search settings"`, "clear history")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Clear history"`)).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/browser")
	expect(app:state("settings_browser_tab")).to_be("history")
	expect(shows(app, PAGE, "Keep history")).to_be(true)

	-- Searching "members" opens Organization -> Members tab
	app:fill(`{NAV} >> "Search settings"`, "members")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Members"`)).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/organization")
	expect(app:state("settings_organization_tab")).to_be("members")
	expect(shows(app, PAGE, "Grace Hopper")).to_be(true)
end)
