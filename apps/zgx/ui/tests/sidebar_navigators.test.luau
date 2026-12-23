local SIDE = "#shell-sidebar"
local K = "screens/shell/sidebar.luau::"
local ACTIVITY = "screens/shell/activity.luau::shell_sidebar_activity"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function shows(app: any, label: string): boolean
	return app:tree(SIDE):find(` button "{label}`, 1, true) ~= nil
end

local function top(app: any, label: string): number
	for line in app:tree(SIDE):gmatch("[^\n]+") do
		if line:find(` button "{label}`, 1, true) then
			local y = line:match(" %-?%d+,(%-?%d+) ")
			return tonumber(y) :: number
		end
	end
	error(`no "{label}" in the sidebar`)
end

test("sidebar lens: segmented Activity / Projects switcher toggles between both lenses", function()
	local app = open()
	expect(app:has("#sidebar-lens")).to_be(true)
	expect(app:state(ACTIVITY)).to_be(false)
	expect(shows(app, "Atlas")).to_be(true)
	expect(shows(app, "Archived 1")).to_be(true)
	expect(shows(app, "Old experiment")).to_be(false)

	app:click('#sidebar-lens >> role:radio "Activity"')
	app:frames(40)
	expect(app:state(ACTIVITY)).to_be(true)
	expect(shows(app, "Needs you")).to_be(true)
	expect(shows(app, "Recent")).to_be(true)
	expect(shows(app, "Atlas")).to_be(false)
	expect(shows(app, "Running 1")).to_be(true)
	expect(shows(app, "Archived 1")).to_be(true)

	app:click('#sidebar-lens >> role:radio "Projects"')
	app:frames(40)
	expect(app:state(ACTIVITY)).to_be(false)
	expect(shows(app, "Atlas")).to_be(true)
	expect(shows(app, "Running")).to_be(false)
	expect(shows(app, "Archived 1")).to_be(true)
end)

test("sidebar navigators: Navigators auto-hides when empty, floats above Projects without duplicating, and + starts a Navigator", function()
	local app = open()
	expect(shows(app, "Navigators")).to_be(false)

	app:command("navigator_chats")
	app:frames(40)
	expect(shows(app, "Navigators")).to_be(true)
	expect(shows(app, "Refactor auth")).to_be(true)
	expect(shows(app, "Migrate API")).to_be(true)
	expect(app:count(`{SIDE} >> role:button "Refactor auth"`)).to_be(1)
	expect(top(app, "Navigators") < top(app, "Refactor auth")).to_be(true)
	expect(top(app, "Refactor auth") < top(app, "Projects")).to_be(true)
	expect(top(app, "Projects") < top(app, "Atlas")).to_be(true)

	-- Captain portrait stays visible even when Show -> Harness is off
	app:set_state(`{K}shell_sidebar_show_harness`, false)
	app:frames(30)
	expect(app:tree(`{SIDE} >> role:button "Refactor auth"`):find(" img ", 1, true) ~= nil).to_be(true)

	-- Hovering Navigators header reveals + to launch a new Navigator directly
	app:hover(`{SIDE} >> role:button "Navigators"`)
	app:frames(20)
	expect(app:has(`{SIDE} >> role:button "New Navigator"`)).to_be(true)
	app:click(`{SIDE} >> role:button "New Navigator"`)
	app:frames(30)
	expect(app:state("account/navigator.luau::navigator_new_kind")).to_be("navigator")
	expect(app:state("shell_route_path")).to_be("/")

	-- Turning off Separate Navigators places them back inside their projects
	app:set_state(`{K}shell_sidebar_separate_navigators`, false)
	app:frames(40)
	expect(shows(app, "Navigators")).to_be(false)
	expect(top(app, "Atlas") < top(app, "Refactor auth")).to_be(true)
	expect(top(app, "Refactor auth") < top(app, "Borealis")).to_be(true)
end)

test("sidebar navigators: project and live crew count, compact override, and a pending decision", function()
	local app = open()
	app:command("navigator_chats")
	app:frames(40)
	local nav = '#shell-sidebar >> role:button "Refactor auth"'
	local other = '#shell-sidebar >> role:button "Migrate API"'
	local function pitch(): number
		return top(app, "Migrate API") - top(app, "Refactor auth")
	end
	local tall = pitch()
	expect(tall > 40).to_be(true)
	expect(app:tree(nav)).to_contain('text "Atlas"')
	expect(app:tree(nav)).to_contain('text "2 active"')
	expect(app:has(nav .. " >> .navigator-presence")).to_be(true)
	expect(app:has(other .. " >> .navigator-presence")).to_be(false)
	expect(app:tree(other)).never.to_contain("active")
	expect(app:tree(nav)).never.to_contain("feat/auth")
	app:click('#shell-sidebar >> role:button "Sidebar view options"')
	app:frames(20)
	app:click('role:switch "Compact Navigators"')
	app:frames(30)
	expect(app:state(K .. "shell_sidebar_compact_navigators")).to_be(true)
	expect(app:state(K .. "shell_sidebar_compact")).to_be(true)
	expect(pitch()).to_be(tall - 16)
	expect(app:tree(nav)).to_contain('text "2 active"')
	app:key("Escape")
	app:frames(20)
	app:set_state("chat.asks", { nav1 = "approval" })
	app:set_state(ACTIVITY, true)
	app:frames(45)
	expect(app:tree(nav)).to_contain('text "Review"')
	expect(app:tree(nav)).never.to_contain("2 active")
	expect(app:count(nav)).to_be(1)
	expect(top(app, "Refactor auth") < top(app, "Running")).to_be(true)
	app:set_state("chat.asks", {})
	app:frames(45)
	expect(app:tree(nav)).to_contain('text "2 active"')
	expect(top(app, "Running") < top(app, "Refactor auth")).to_be(true)
	expect(app:count(nav)).to_be(1)
	expect(app:error()).to_be_nil()
end)

test("sidebar navigators: non-compact second line and hover card surface the Fleet preset", function()
	local app = open()
	app:command("navigator_chats")
	app:set_state(`{K}shell_sidebar_compact`, false)
	app:frames(40)
	local row = app:tree(`{SIDE} >> role:button "Refactor auth"`)
	expect(row).to_contain("Cross-Review Fleet")
	expect(row).to_contain("Atlas")
	expect(row).to_contain("feat/auth")

	app:hover(`{SIDE} >> role:button "Refactor auth"`)
	expect(app:wait('.session-card >> "Refactor auth"', { timeout_ms = 3000 })).to_be(true)
	expect(app:has('.session-card >> "Cross-Review Fleet"')).to_be(true)
end)

test("sidebar projects: snoozed chats tuck into folded Asleep at the foot in Projects lens too", function()
	local app = open()
	app:command("sleep_a3")
	app:frames(40)
	expect(shows(app, "Asleep 1")).to_be(true)
	expect(shows(app, "Tidy the tests")).to_be(false)
	expect(top(app, "Asleep 1") - top(app, "Answer the review") > 150).to_be(true)
	expect(top(app, "Asleep 1") < top(app, "Archived 1")).to_be(true)

	app:click(`{SIDE} >> role:button "Asleep 1"`)
	app:frames(40)
	expect(shows(app, "Tidy the tests")).to_be(true)
end)

test("sidebar projects: inter-project breathing room separates groups and Show menu contextualizes inactive options", function()
	local app = open()
	app:set_state(`{K}shell_sidebar_organize`, { "project" })
	app:frames(40)
	local pitch = top(app, "Tidy the tests") - top(app, "Write the docs")
	local gap_between = top(app, "Borealis") - top(app, "Tidy the tests")
	expect(gap_between).to_be(pitch + 6)

	app:click(`{SIDE} >> role:button "Sidebar view options"`)
	app:frames(20)
	local function menu_line(label: string): string
		for l in app:tree():gmatch("[^\n]+") do
			if l:find(` checkbox "{label}"`, 1, true) then
				return l
			end
		end
		return ""
	end
	-- In Compact mode with By project only, Branch, Location, and Device icon are disabled
	expect(menu_line("Branch"):find("disabled", 1, true) ~= nil).to_be(true)
	expect(menu_line("Location"):find("disabled", 1, true) ~= nil).to_be(true)
	expect(menu_line("Device icon"):find("disabled", 1, true) ~= nil).to_be(true)
	expect(menu_line("Separate Navigators"):find("checked", 1, true) ~= nil).to_be(true)

	-- Turning Compact off live inside the menu re-enables Branch and Location
	app:click('role:switch "Compact"')
	app:frames(20)
	expect(menu_line("Branch"):find("disabled", 1, true)).to_be_nil()
	expect(menu_line("Location"):find("disabled", 1, true)).to_be_nil()
end)

test("sidebar navigators: both compact switches fit a short window and the menu scrolls", function()
	local app = open()
	app:resize(890, 600)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Sidebar view options"')
	app:frames(30)
	app:click('role:switch "Compact Navigators"')
	app:frames(20)
	expect(app:state(K .. "shell_sidebar_compact_navigators")).to_be(true)
	app:scroll("#sidebar-options-scroll", 720)
	app:frames(35)
	app:click('role:menuitem "Create section"')
	app:frames(30)
	expect(#app:state("shell_places").sections).to_be(1)
	expect(app:error()).to_be_nil()
end)
