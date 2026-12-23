local SIDE = "#shell-sidebar"
local ON = "screens/shell/activity.luau::shell_sidebar_activity"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:set_state(ON, true)
	app:frames(40)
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

local function settle(app: any)
	app:frames(40)
end

local function wait_ms(app: any, ms: number)
	app:wait('"never shown, only waited past"', { timeout_ms = ms })
	settle(app)
end

test("Activity: requests come before running and recent work, with archives folded at the foot", function()
	local app = open()
	expect(shows(app, "Atlas")).to_be(false)
	expect(shows(app, "Borealis")).to_be(false)
	expect(top(app, "Needs you") < top(app, "Ship the release")).to_be(true)
	expect(top(app, "Ship the release") < top(app, "Running 1")).to_be(true)
	expect(top(app, "Running 1") < top(app, "Fix the build")).to_be(true)
	expect(top(app, "Fix the build") < top(app, "Recent")).to_be(true)
	expect(top(app, "Recent") < top(app, "Write the docs")).to_be(true)
	expect(top(app, "Write the docs") < top(app, "Tidy the tests")).to_be(true)
	expect(top(app, "Tidy the tests") < top(app, "Answer the review")).to_be(true)
	expect(shows(app, "Old experiment")).to_be(false)
	expect(top(app, "Archived 1") - top(app, "Answer the review") > 150).to_be(true)
end)

test("Activity: Running folds independently and remembers the choice across views", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Running 1"`)
	settle(app)
	expect(shows(app, "Fix the build")).to_be(false)
	expect(shows(app, "Ship the release")).to_be(true)
	expect(shows(app, "Write the docs")).to_be(true)
	app:set_state(ON, false)
	settle(app)
	app:set_state(ON, true)
	settle(app)
	expect(shows(app, "Fix the build")).to_be(false)
	app:click(`{SIDE} >> role:button "Running 1"`)
	settle(app)
	expect(shows(app, "Fix the build")).to_be(true)
end)

test("Activity: completed work is first in Recent and an empty Running group disappears", function()
	local app = open()
	expect(top(app, "Fix the build") < top(app, "Recent")).to_be(true)
	app:command("finish")
	settle(app)
	expect(shows(app, "Running")).to_be(false)
	expect(top(app, "Recent") < top(app, "Fix the build")).to_be(true)
	expect(top(app, "Fix the build") < top(app, "Write the docs")).to_be(true)
end)

test("Activity: disabling the running group still keeps requests first", function()
	local app = open()
	app:set_state("screens/shell/activity.luau::activity_working_shelf", false)
	settle(app)
	expect(shows(app, "Running")).to_be(false)
	expect(top(app, "Ship the release") < top(app, "Recent")).to_be(true)
	expect(top(app, "Recent") < top(app, "Fix the build")).to_be(true)
end)

test("Activity: a pinned request appears once and returns to the same pin order after a reply", function()
	local app = open()
	app:set_state("shell_places", { pinned = { "a2", "a3" }, sections = {} })
	app:set_state("chat.asks", { a3 = "question" })
	settle(app)
	expect(top(app, "Tidy the tests") < top(app, "Pinned")).to_be(true)
	expect(app:count('#shell-sidebar >> role:button "Tidy the tests"')).to_be(1)
	app:set_state("chat.asks", {})
	settle(app)
	expect(top(app, "Pinned") < top(app, "Write the docs")).to_be(true)
	expect(top(app, "Write the docs") < top(app, "Tidy the tests")).to_be(true)
	expect(top(app, "Tidy the tests") < top(app, "Running")).to_be(true)
	expect(table.concat(app:state("shell_places").pinned, ",")).to_be("a2,a3")
end)

test("Activity: a chat waiting on its tests is under way, and Stop waiting brings it back", function()
	local app = open()
	app:command("wait_on_tests")
	settle(app)
	expect(shows(app, "Running 2")).to_be(true)
	expect(top(app, "Write the docs") < top(app, "Recent")).to_be(true)
	app:right_click(`{SIDE} >> role:button "Write the docs"`)
	settle(app)
	app:click('"Stop waiting"')
	settle(app)
	expect(top(app, "Recent") < top(app, "Write the docs")).to_be(true)
	expect(top(app, "Running") < top(app, "Fix the build")).to_be(true)
end)

test("Activity: a chat waiting on its subagents stays among Running, its row the size it was, and Stop ends them", function()
	local app = open()
	app:command("work")
	settle(app)
	local function row(label: string): string
		for line in app:tree(SIDE):gmatch("[^\n]+") do
			if line:find(` button "{label}`, 1, true) then
				return (line:match("(%-?%d+,%-?%d+ %d+x%d+)"))
			end
		end
		error(`no "{label}"`)
	end
	local docs, build = row("Write the docs"), row("Fix the build")
	app:command("delegate")
	settle(app)
	expect(shows(app, "Waiting")).to_be(false)
	expect(row("Write the docs")).to_be(docs)
	expect(row("Fix the build")).to_be(build)
	app:right_click(`{SIDE} >> role:button "Write the docs"`)
	settle(app)
	expect(app:has('"Stop waiting"')).to_be(false)
	app:click('"Stop subagents"')
	settle(app)
	expect(app:state("calls")).to_contain("stop:a2")
end)

test("Activity: a subagent's approval moves its parent into Needs you", function()
	local app = open()
	app:command("delegate")
	app:command("delegate_asks")
	settle(app)
	expect(shows(app, "Running 1")).to_be(true)
	expect(top(app, "Write the docs") < top(app, "Running")).to_be(true)
	expect(app:tree('#shell-sidebar >> role:button "Write the docs"')).to_contain('text "Review"')
	expect(app:error()).to_be(nil)
end)

test("Activity: a chat that starts working moves into Running", function()
	local app = open()
	app:command("work")
	settle(app)
	expect(shows(app, "Running 2")).to_be(true)
	expect(top(app, "Write the docs") < top(app, "Recent")).to_be(true)
end)

test("Activity: a chat asleep waits in Asleep, saying when it wakes, and wears the alarm once it wakes", function()
	local app = open()
	app:command("sleep_a3")
	settle(app)
	expect(shows(app, "Asleep 1")).to_be(true)
	expect(shows(app, "Tidy the tests")).to_be(false)
	app:click(`{SIDE} >> role:button "Asleep 1"`)
	settle(app)
	expect(shows(app, "Tidy the tests")).to_be(true)
	expect(app:tree(SIDE):find('text "3h"', 1, true) ~= nil).to_be(true)
	app:command("woke")
	settle(app)
	expect(shows(app, "Asleep")).to_be(false)
	expect(top(app, "Tidy the tests") < top(app, "Write the docs")).to_be(true)
	expect(app:tree(SIDE):find('"Woke from sleep"', 1, true) ~= nil).to_be(true)
end)

test("Activity: Sleep's times are in the chat's menu, and Wake once it's asleep", function()
	local app = open()
	app:right_click(`{SIDE} >> role:button "Write the docs"`)
	settle(app)
	app:hover('"Sleep"')
	settle(app)
	expect(app:has('~"In 1 hour"')).to_be(true)
	expect(app:has('"Custom…"')).to_be(true)
	app:click('~"In 1 hour"')
	settle(app)
	expect(shows(app, "Asleep 1")).to_be(true)
	app:click(`{SIDE} >> role:button "Asleep 1"`)
	settle(app)
	app:right_click(`{SIDE} >> role:button "Write the docs"`)
	settle(app)
	app:click('"Wake"')
	settle(app)
	expect(shows(app, "Asleep")).to_be(false)
end)

test("Activity: the view menu opens its settings, and holds what it stands aside from out of reach", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Sidebar view options"`)
	settle(app)
	local function line(label: string): string
		for l in app:tree():gmatch("[^\n]+") do
			if l:find(`"{label}"`, 1, true) and not l:find(" button \"Activity\" ", 1, true) then
				return l
			end
		end
		return ""
	end
	expect(line("Activity"):find("checked", 1, true) ~= nil).to_be(true)
	expect(line("By device"):find("disabled", 1, true) ~= nil).to_be(true)
	expect(line("Last updated"):find("disabled", 1, true) ~= nil).to_be(true)
	expect(line("Empty projects"):find("disabled", 1, true) ~= nil).to_be(true)
	expect(line("Create section"):find("disabled", 1, true) ~= nil).to_be(true)
	app:click('role:button "Activity settings…"')
	settle(app)
	expect(app:has('"Activity sidebar"')).to_be(true)
	expect(app:has('"Archive idle chats"')).to_be(true)
end)

test("Activity: turned off from the view menu, the sidebar is grouped again", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Sidebar view options"`)
	settle(app)
	app:click('role:checkbox "Activity"')
	settle(app)
	expect(app:state(ON)).to_be(false)
	expect(shows(app, "Atlas")).to_be(true)
end)

test("Activity: Activity off, the sidebar is grouped as it was", function()
	local app = open()
	app:set_state(ON, false)
	settle(app)
	expect(shows(app, "Atlas")).to_be(true)
	expect(shows(app, "Running")).to_be(false)
	expect(shows(app, "Needs you")).to_be(false)
	expect(shows(app, "Recent")).to_be(false)
end)

test("Activity: idle chats are archived after the days set, never one waiting on you", function()
	local app = open()
	wait_ms(app, 1100)
	app:set_state("screens/shell/activity.luau::activity_archive_after", 1)
	wait_ms(app, 300)
	expect(shows(app, "Answer the review")).to_be(false)
	expect(shows(app, "Archived 2")).to_be(true)
	expect(shows(app, "Write the docs")).to_be(true)
	expect(shows(app, "Ship the release")).to_be(true)
end)
