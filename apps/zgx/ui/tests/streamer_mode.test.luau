test("streamer mode: redacts paths, secrets, devices, forces PrivateText, and suppresses toasts", function()
	local app = mount("streamer_fixture.luau")
	app:resize(800, 600)
	app:frames(20)

	-- Inactive: text and devices pass through verbatim, PrivateText is shown
	local off = app:state("streamer_fixture_results") :: any
	expect(off.path_mac).to_be("~/dev/zeron/README.md")
	expect(off.path_linux).to_be("~/project")
	expect(off.path_win).to_be("~\\work\\app.rs")
	expect(off.secret_bearer).to_be("Authorization: Bearer [REDACTED]")
	expect(off.secret_sk).to_be("key=[REDACTED]")
	expect(off.secret_ghp).to_be("token [REDACTED]")
	expect(off.secret_aws).to_be("aws [REDACTED] here")
	expect(off.secret_env).to_be("OPENAI_API_KEY=[REDACTED]")
	expect(off.secret_pem).to_be("[REDACTED PRIVATE KEY]")
	expect(off.placeholder_env).to_be("OPENAI_API_KEY=your_api_key_here")
	expect(off.placeholder_var).to_be("TOKEN=$MY_TOKEN")
	expect(off.live_text).to_be("/Users/harrison/app ghp_1234567890abcdefghijklmnop")
	expect(off.dev_here).to_be("Harrison's MacBook")
	expect(off.dev_remote).to_be("Work Linux Box")
	expect(off.dev_cloud).to_be("Cloud VM")
	expect(off.private_hidden).to_be(false)
	expect(app:tree("#streamer-fixture"):find("harrison@private.dev", 1, true) ~= nil).to_be(true)

	-- Active: text/devices masked, PrivateText force-locked (no switch role), unsafe toasts suppressed
	app:set_state("streamer_fixture_active", true)
	app:frames(20)
	local on = app:state("streamer_fixture_results") :: any
	expect(on.live_text).to_be("~/app [REDACTED]")
	expect(on.dev_here).to_be("This device")
	expect(on.dev_remote).to_be("Remote device")
	expect(on.dev_cloud).to_be("Cloud")
	expect(on.toast_suppressed).to_be(0)
	expect(on.toast_safe > 0).to_be(true)
	expect(on.private_hidden).to_be(true)
	expect(app:tree("#streamer-fixture"):find("harrison@private.dev", 1, true) == nil).to_be(true)
	expect(app:has('#streamer-fixture >> role:switch')).to_be(false)
end)

test("streamer mode: hides non-open chats and projects, shows pill, and requires confirmation to turn off", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 820)
	app:frames(30)

	-- Open a1 ("Fix the build" in Atlas) first
	app:click('#sidebar >> "Fix the build"')
	app:frames(20)
	expect(app:tree("#sidebar"):find("Fix the build", 1, true) ~= nil).to_be(true)
	expect(app:tree("#sidebar"):find("Write the docs", 1, true) ~= nil).to_be(true)
	expect(app:tree("#sidebar"):find("Ship the release", 1, true) ~= nil).to_be(true)
	expect(app:tree("#sidebar"):find("Borealis", 1, true) ~= nil).to_be(true)

	-- Turn ON Streamer Mode via command (Cmd+Shift+S)
	app:command("shell.streamer_mode")
	app:frames(30)

	-- Title-bar indicator pill appears
	expect(app:has("#titlebar-streamer-pill")).to_be(true)

	-- Only open chat ("Fix the build") and its project ("Atlas") remain visible; other chats & projects are hidden
	local bar = app:tree("#sidebar")
	expect(bar:find("Fix the build", 1, true) ~= nil).to_be(true)
	expect(bar:find("Atlas", 1, true) ~= nil).to_be(true)
	expect(bar:find("Write the docs", 1, true) == nil).to_be(true)
	expect(bar:find("Tidy the tests", 1, true) == nil).to_be(true)
	expect(bar:find("Borealis", 1, true) == nil).to_be(true)
	expect(bar:find("Ship the release", 1, true) == nil).to_be(true)

	-- User footer is masked to "Streamer"
	local shell_bar = app:tree("#shell-sidebar")
	expect(shell_bar:find("Streamer", 1, true) ~= nil).to_be(true)

	-- Triggering Streamer Mode again asks for confirmation (does NOT immediately reveal hidden chats!)
	app:command("shell.streamer_mode")
	app:frames(20)
	expect(app:has("#streamer-confirm-off")).to_be(true)
	expect(app:tree("#sidebar"):find("Borealis", 1, true) == nil).to_be(true)

	-- Canceling keeps Streamer Mode ON
	app:key("Escape")
	app:frames(20)
	expect(app:has("#titlebar-streamer-pill")).to_be(true)
	expect(app:tree("#sidebar"):find("Borealis", 1, true) == nil).to_be(true)

	-- Confirming turn-off restores all chats & projects and removes the pill
	app:command("shell.streamer_mode")
	app:frames(20)
	app:click("#streamer-confirm-off")
	app:frames(30)
	expect(app:has("#titlebar-streamer-pill")).to_be(false)
	local restored = app:tree("#sidebar")
	expect(restored:find("Borealis", 1, true) ~= nil).to_be(true)
	expect(restored:find("Write the docs", 1, true) ~= nil).to_be(true)
	expect(restored:find("Ship the release", 1, true) ~= nil).to_be(true)
end)

test("streamer mode: allowlisting a project keeps project visible while hiding its old chats", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 820)
	app:frames(30)

	-- Open a1 in Atlas
	app:click('#sidebar >> "Fix the build"')
	app:frames(20)

	-- Right-click Borealis project and mark "Show project in Streamer Mode"
	app:right_click('#sidebar >> "Borealis"')
	app:frames(20)
	app:click('role:menuitem "Show project in Streamer Mode"')
	app:frames(20)

	-- Turn ON Streamer Mode
	app:command("shell.streamer_mode")
	app:frames(30)

	-- Borealis project header is visible, but its older chats ("Ship the release", "Answer the review") stay hidden!
	local bar = app:tree("#sidebar")
	expect(bar:find("Borealis", 1, true) ~= nil).to_be(true)
	expect(bar:find("Ship the release", 1, true) == nil).to_be(true)
	expect(bar:find("Answer the review", 1, true) == nil).to_be(true)
	-- Active Atlas chat is still visible
	expect(bar:find("Fix the build", 1, true) ~= nil).to_be(true)
	expect(bar:find("Write the docs", 1, true) == nil).to_be(true)
end)

test("streamer mode: filters command palette and gates sensitive settings pages", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 820)
	app:frames(30)

	app:click('#sidebar >> "Fix the build"')
	app:frames(20)
	app:command("shell.streamer_mode")
	app:frames(30)

	-- Open Command Palette: hidden chats and archived chats must NOT appear; Streamer Mode action does
	app:command("shell.palette")
	app:frames(20)
	local pal = app:tree("#shell-palette")
	expect(pal:find("Ship the release", 1, true) == nil).to_be(true)
	expect(pal:find("Old experiment", 1, true) == nil).to_be(true)
	expect(pal:find("Turn off Streamer Mode", 1, true) ~= nil).to_be(true)
	app:key("Escape")
	app:frames(15)

	-- Open Settings: sensitive tabs (Usage, Devices, Archived) are hidden from nav; General/Appearance remain
	app:command("shell.settings")
	app:frames(30)
	local nav = app:tree("#settings-nav")
	expect(nav:find("General", 1, true) ~= nil).to_be(true)
	expect(nav:find("Appearance", 1, true) ~= nil).to_be(true)
	expect(nav:find("Archived", 1, true) == nil).to_be(true)
	expect(nav:find("Devices", 1, true) == nil).to_be(true)
	expect(nav:find("Usage", 1, true) == nil).to_be(true)

	-- Direct route to a sensitive page via deep link shows safe placeholder instead of leaking the screen
	app:set_state("app.link", { seq = 1, settings = "devices" })
	app:frames(25)
	expect(app:has("#settings-streamer-hidden")).to_be(true)
	expect(app:tree("#settings-streamer-hidden"):find("Hidden in Streamer Mode", 1, true) ~= nil).to_be(true)
end)

test("streamer mode: title-bar indicator pill menu hides indicator cleanly", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 820)
	app:frames(30)

	app:click('#sidebar >> "Fix the build"')
	app:frames(20)
	app:command("shell.streamer_mode")
	app:frames(25)
	expect(app:has("#titlebar-streamer-pill")).to_be(true)

	-- Click title-bar pill -> Hide title-bar indicator
	app:click("#titlebar-streamer-pill")
	app:frames(20)
	app:click("#streamer-menu-hide-indicator")
	app:frames(25)
	expect(app:has("#titlebar-streamer-pill")).to_be(false)
end)
