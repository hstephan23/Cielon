local function box(app: any, sel: string): (number, number, number, number)
	local line = string.match(app:tree(sel), "[^\n]+") or ""
	local x, y, w, h = string.match(line, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
	expect(x ~= nil).to_be(true)
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

local function open_chat(app: any, title: string)
	app:click(`#shell-sidebar >> role:button "{title}"`)
	app:frames(40)
end

test("split studio: Open in split from sidebar builds a 1+2 studio layout for normal chats", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	open_chat(app, "Fix the build")
	expect(app:has("#titlebar-split-layout")).to_be(false)

	-- Split second chat beside a1 -> side by side
	app:right_click('#shell-sidebar >> role:button "Write the docs"')
	expect(app:wait('role:menuitem "Open in split"', { timeout_ms = 3000 })).to_be(true)
	app:click('role:menuitem "Open in split"')
	app:frames(60)
	expect(app:has("#split-pane-a1")).to_be(true)
	expect(app:has("#split-pane-a2")).to_be(true)
	expect(app:has("#titlebar-split-layout")).to_be(true)

	-- Split third chat -> automatically stacks on the right (1 + 2 Studio)
	app:right_click('#shell-sidebar >> role:button "Tidy the tests"')
	expect(app:wait('role:menuitem "Open in split"', { timeout_ms = 3000 })).to_be(true)
	app:click('role:menuitem "Open in split"')
	app:frames(60)

	local x1, y1, w1, h1 = box(app, "#split-pane-a1")
	local x2, y2, w2, h2 = box(app, "#split-pane-a2")
	local x3, y3, w3, h3 = box(app, "#split-pane-a3")
	-- a1 on the left spanning full height; a2 above a3 on the right
	expect(x2 > x1 + w1 - 2).to_be(true)
	expect(math.abs(x2 - x3) < 2).to_be(true)
	expect(y3 > y2 + h2 - 2).to_be(true)
	expect(h1 > h2 + 40).to_be(true)
	expect(w2 > 200 and w3 > 200 and h3 > 150).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("split studio: titlebar layout menu switches between Side by side, Grid, and 1 + 2 Studio", function()
	local app = mount("shell_fixture.luau")
	app:resize(1600, 860)
	app:frames(30)
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
				{ kind = "leaf", id = "a3" },
				{ kind = "leaf", id = "b1" },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	-- Switch to 2 x 2 Grid via titlebar menu
	app:click("#titlebar-split-layout")
	expect(app:wait("#split-layout-grid", { timeout_ms = 3000 })).to_be(true)
	app:click("#split-layout-grid")
	app:frames(60)

	local x1, y1, _, h1 = box(app, "#split-pane-a1")
	local x2, y2, _, _ = box(app, "#split-pane-a2")
	local x3, y3, _, _ = box(app, "#split-pane-a3")
	local x4, y4, _, _ = box(app, "#split-pane-b1")
	expect(math.abs(y1 - y2) < 2).to_be(true)
	expect(x2 > x1 + 100).to_be(true)
	expect(y3 > y1 + h1 - 2).to_be(true)
	expect(math.abs(y3 - y4) < 2).to_be(true)
	expect(x4 > x3 + 100).to_be(true)

	-- Switch to 1 + 2 Studio (focused pane a1 gets the full-height left column)
	app:click("#titlebar-split-layout")
	expect(app:wait("#split-layout-studio", { timeout_ms = 3000 })).to_be(true)
	app:click("#split-layout-studio")
	app:frames(60)
	local sx1, _, sw1, sh1 = box(app, "#split-pane-a1")
	local sx2, _, _, sh2 = box(app, "#split-pane-a2")
	expect(sx2 > sx1 + sw1 - 2).to_be(true)
	expect(sh1 > sh2 + 40).to_be(true)

	-- Switch to Side by side columns
	app:click("#titlebar-split-layout")
	expect(app:wait("#split-layout-columns", { timeout_ms = 3000 })).to_be(true)
	app:click("#split-layout-columns")
	app:frames(60)
	local _, cy1 = box(app, "#split-pane-a1")
	local _, cy2 = box(app, "#split-pane-a2")
	local _, cy3 = box(app, "#split-pane-a3")
	local _, cy4 = box(app, "#split-pane-b1")
	expect(math.abs(cy1 - cy2) < 2 and math.abs(cy2 - cy3) < 2 and math.abs(cy3 - cy4) < 2).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("split studio: zoom expands focused pane to full width and Escape restores the split with draft intact", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 840)
	app:frames(30)
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	local _, _, half_w = box(app, "#split-pane-a1")
	app:type('#shell-page >> role:textbox "Message"', "Keep this draft during zoom")
	app:frames(15)

	-- Zoom via command
	app:command("shell.split_zoom")
	app:frames(60)
	expect(app:has("#titlebar-split-unzoom")).to_be(true)
	local _, _, zoomed_w = box(app, "#split-pane-a1")
	expect(zoomed_w > half_w * 1.7).to_be(true)
	-- Non-zoomed sibling is hidden and dividers are gone
	expect(app:has("#lane-split-a2")).to_be(false)
	expect(app:has("#split-divider-row:/1")).to_be(false)

	-- Escape restores split cleanly
	app:key("Escape")
	app:frames(60)
	expect(app:has("#titlebar-split-unzoom")).to_be(false)
	expect(app:has("#lane-split-a2")).to_be(true)
	expect(app:has("#split-divider-row:/1")).to_be(true)
	local _, _, restored_w = box(app, "#split-pane-a1")
	expect(math.abs(restored_w - half_w) < 6).to_be(true)
	expect(app:tree('#shell-page >> role:textbox "Message"')).to_contain("Keep this draft during zoom")

	-- Zoom again and restore via titlebar Restore split button
	app:command("shell.split_zoom")
	app:frames(60)
	expect(app:has("#titlebar-split-unzoom")).to_be(true)
	app:click("#titlebar-split-unzoom")
	app:frames(60)
	expect(app:has("#titlebar-split-unzoom")).to_be(false)
	expect(app:has("#lane-split-a2")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("split studio: Open active chats in split from project menu opens project chats together", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	app:right_click('#shell-sidebar >> role:button "Atlas"')
	expect(app:wait('role:menuitem "Open active chats in split"', { timeout_ms = 3000 })).to_be(true)
	app:click('role:menuitem "Open active chats in split"')
	app:frames(60)
	expect(app:has("#split-pane-a1")).to_be(true)
	expect(app:has("#split-pane-a2")).to_be(true)
	expect(app:has("#split-pane-a3")).to_be(true)
	local x1, _, w1, h1 = box(app, "#split-pane-a1")
	local x2, _, _, h2 = box(app, "#split-pane-a2")
	expect(x2 > x1 + w1 - 2).to_be(true)
	expect(h1 > h2 + 40).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("split studio: tab context menu arranges split layouts and zoom", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			key = "a1",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
				{ kind = "leaf", id = "a3" },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	app:right_click("#session-tab-a1")
	expect(app:wait('role:menuitem "1 + 2 Studio"', { timeout_ms = 3000 })).to_be(true)
	app:click('role:menuitem "1 + 2 Studio"')
	app:frames(60)
	local x1, _, w1, h1 = box(app, "#split-pane-a1")
	local x2, _, _, h2 = box(app, "#split-pane-a2")
	expect(x2 > x1 + w1 - 2).to_be(true)
	expect(h1 > h2 + 40).to_be(true)

	app:right_click("#session-tab-a1")
	expect(app:wait('role:menuitem "Zoom pane"', { timeout_ms = 3000 })).to_be(true)
	app:click('role:menuitem "Zoom pane"')
	app:frames(60)
	expect(app:has("#titlebar-split-unzoom")).to_be(true)
	expect(app:has("#lane-split-a2")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("split studio: closing a pane from a 3-pane split keeps the remaining 2 panes", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "col", children = { { kind = "leaf", id = "a2" }, { kind = "leaf", id = "a3" } } },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	-- Focus a2 and press Cmd+W (shell.close) -> closes just a2 out of the split
	app:click("#split-pane-a2")
	app:frames(30)
	app:command("shell.close")
	app:frames(60)
	expect(app:has("#split-pane-a1")).to_be(true)
	expect(app:has("#split-pane-a3")).to_be(true)
	expect(app:has("#split-pane-a2")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("split studio: per-pane Chat | Files | Preview lenses work independently without stealing composer focus", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			shares = { 0.54, 0.46 },
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "col", children = { { kind = "leaf", id = "a2" }, { kind = "leaf", id = "a3" } } },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	app:type('#shell-page >> role:textbox "Message"', "Keep chatting on left")
	app:frames(15)

	-- Switch top-right pane a2 to Files while keeping left pane a1 focused
	app:click("#split-lens-files-a2")
	app:frames(60)
	expect(app:has("#split-files-a2")).to_be(true)
	expect(app:has("#lane-split-a2")).to_be(false)
	expect(app:state("fixture_open_chat")).to_be("a1")
	expect(app:has('#shell-page >> role:textbox "Message"')).to_be(true)
	expect(app:tree('#shell-page >> role:textbox "Message"')).to_contain("Keep chatting on left")
	expect(app:wait('#split-files-a2 >> "README.md"', { timeout_ms = 3000 })).to_be(true)

	-- Switch bottom-right pane a3 to Preview while still keeping a1 focused
	app:click("#split-lens-preview-a3")
	app:frames(60)
	expect(app:has("#split-preview-a3")).to_be(true)
	expect(app:has("#lane-split-a3")).to_be(false)
	expect(app:state("fixture_open_chat")).to_be("a1")
	expect(app:tree('#shell-page >> role:textbox "Message"')).to_contain("Keep chatting on left")

	-- Switch a2 and a3 back to Chat
	app:click("#split-lens-chat-a2")
	app:click("#split-lens-chat-a3")
	app:frames(60)
	expect(app:has("#lane-split-a2")).to_be(true)
	expect(app:has("#lane-split-a3")).to_be(true)
	expect(app:has("#split-files-a2")).to_be(false)
	expect(app:has("#split-preview-a3")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("split studio: switching focused pane to Files or Preview hides floating composer and Focus composer returns to Chat", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	app:type('#shell-page >> role:textbox "Message"', "Draft survives lens switch")
	app:frames(15)

	-- Switch focused pane a1 to Files -> floating composer hides
	app:click("#split-lens-files-a1")
	app:frames(60)
	expect(app:has("#split-files-a1")).to_be(true)
	expect(app:has('#shell-page >> role:textbox "Message"')).to_be(false)

	-- Switch focused pane a1 to Preview via command -> floating composer stays hidden
	app:command("shell.split_lens_preview")
	app:frames(60)
	expect(app:has("#split-preview-a1")).to_be(true)
	expect(app:has('#shell-page >> role:textbox "Message"')).to_be(false)

	-- Focus composer (Cmd+L) flips focused pane back to Chat with draft intact
	app:command("shell.focus_composer")
	app:frames(60)
	expect(app:has("#lane-split-a1")).to_be(true)
	expect(app:has('#shell-page >> role:textbox "Message"')).to_be(true)
	expect(app:tree('#shell-page >> role:textbox "Message"')).to_contain("Draft survives lens switch")
	expect(app:error()).to_be_nil()
end)

test("split studio: zooming a Files pane expands it cleanly and Escape restores the split", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 840)
	app:frames(30)
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	local _, _, half_w = box(app, "#split-pane-a2")
	app:click("#split-lens-files-a2")
	app:frames(60)
	expect(app:has("#split-files-a2")).to_be(true)

	-- Click zoom on a2 (which focuses & zooms a2 on Files)
	app:click("#split-zoom-a2")
	app:frames(60)
	expect(app:has("#titlebar-split-unzoom")).to_be(true)
	expect(app:has("#split-files-a2")).to_be(true)
	expect(app:has("#lane-split-a1")).to_be(false)
	expect(app:has('#shell-page >> role:textbox "Message"')).to_be(false)
	local _, _, zoomed_w = box(app, "#split-pane-a2")
	expect(zoomed_w > half_w * 1.7).to_be(true)

	-- Click into a2's files pane and press Escape -> unzooms back to 2-pane split
	app:click("#split-files-a2")
	app:frames(15)
	app:key("Escape")
	app:frames(60)
	expect(app:has("#titlebar-split-unzoom")).to_be(false)
	expect(app:has("#lane-split-a1")).to_be(true)
	expect(app:has("#split-files-a2")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("split studio: closing a Files pane resets its lens when reopened as a single chat", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 840)
	app:frames(30)
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	app:click("#split-lens-files-a2")
	app:frames(60)
	expect(app:has("#split-files-a2")).to_be(true)

	-- Close a2 from the split via header close button
	app:click("#split-close-a2")
	app:frames(60)
	expect(app:has("#split-header-a1")).to_be(false)

	-- Reopen a2 alone -> starts cleanly in Chat with its composer visible
	open_chat(app, "Write the docs")
	app:frames(60)
	expect(app:has('#shell-page >> role:textbox "Message"')).to_be(true)
	expect(app:error()).to_be_nil()
end)

local function long_shared_messages(count: number): { any }
	local out = {}
	for i = 1, count do
		local id = string.format("sm_%02d", i)
		local role = if i % 2 == 1 then "user" else "assistant"
		local text = `Shared message {id} with enough content to occupy multiple lines in a tall split pane thread.`
		table.insert(out, {
			id = id,
			role = role,
			model = if role == "assistant" then "Claude" else nil,
			text = text,
			copy = text,
			created_at = 1760000000000 + i * 1000,
			at = "10:00 AM",
		})
	end
	return out
end

test("split studio: multi-pane presence shows teammate avatars and 1-click Follow keeps solo chat focused", function()
	local app = mount("shell_fixture.luau")
	app:resize(1560, 860)
	app:command("settings_stub.sign_in")
	app:command("multiplayer_stub.seed_default")
	app:frames(30)

	local sh_id = "sh_org_cloud_driver"
	local cur_chats = table.clone((app:state("fixture.chats") :: any) or {})
	cur_chats[sh_id] = {
		session = {
			id = sh_id,
			state = "ready",
			title = "Org auth refactor",
			project = "atlas",
			cloud = true,
			device = "cloud-org-1",
			role = "driver",
			shared = true,
			frozen = false,
			owner_user_id = "user_grace",
			host_kind = "org_cloud",
		},
		messages = long_shared_messages(30),
	}
	app:set_state("fixture.chats", cur_chats)
	app:set_state("multiplayer_stub_presence", {
		[sh_id] = {
			{
				user_id = "user_grace",
				device_id = "dev-laptop",
				state = "viewing",
				role = "owner",
				updated_at = os.time() * 1000,
				open_door = true,
				viewport = { kind = "message", message_id = "sm_06", seq = 2, updated_at = os.time() * 1000 },
			},
		},
	})
	app:command("multiplayer_stub.sync_presence")
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = sh_id },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(60)

	-- Solo chat a1 is focused on the left; shared chat on the right shows live presence, Open door, and Follow
	expect(app:state("fixture_open_chat")).to_be("a1")
	expect(app:has(`#split-presence-{sh_id}`)).to_be(true)
	expect(app:has(`#split-open-door-{sh_id}`)).to_be(true)
	expect(app:has(`#split-follow-{sh_id}`)).to_be(true)

	-- Keep a draft in a1 while 1-clicking Follow on unfocused pane sh_id
	app:type('#shell-page >> role:textbox "Message"', "Draft in solo pane")
	app:frames(15)
	app:click(`#split-follow-{sh_id}`)
	app:frames(45)

	expect(app:state("fixture_open_chat")).to_be("a1")
	expect(app:tree('#shell-page >> role:textbox "Message"')).to_contain("Draft in solo pane")
	expect(app:has(`#lane-split-{sh_id} >> #follow-active-banner`)).to_be(true)
	expect(app:has(`#lane-split-{sh_id} >> ~"Shared message sm_06"`)).to_be(true)

	-- Teammate moves viewport to sm_22 -> unfocused right pane follows smoothly while a1 stays focused
	app:set_state("multiplayer_stub_presence", {
		[sh_id] = {
			{
				user_id = "user_grace",
				device_id = "dev-laptop",
				state = "viewing",
				role = "owner",
				updated_at = os.time() * 1000,
				open_door = true,
				viewport = { kind = "message", message_id = "sm_22", seq = 3, updated_at = os.time() * 1000 },
			},
		},
	})
	app:command("multiplayer_stub.sync_presence")
	app:frames(45)
	expect(app:state("fixture_open_chat")).to_be("a1")
	expect(app:has(`#lane-split-{sh_id} >> ~"Shared message sm_22"`)).to_be(true)

	-- Closing the followed pane automatically stops Follow
	app:click(`#split-close-{sh_id}`)
	app:frames(45)
	expect(app:has("#follow-active-banner")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("split studio: ambient Open door toggles from titlebar, badges sidebar, and 1-click split joins it beside solo work", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 860)
	app:command("settings_stub.sign_in")
	app:command("multiplayer_stub.seed_default")
	app:frames(30)

	local sh_id = "sh_org_cloud_driver"
	app:click(`#shared-row-{sh_id}`)
	app:frames(30)
	-- Idle titlebar stays clean: Open door pill is hidden until turned on via Share popover
	expect(app:has("#share-open-door-btn")).to_be(false)
	expect(app:has("#share-popover-trigger")).to_be(true)

	-- Toggle Open door ON from Share popover -> broadcasts open_door = true, shows active titlebar pill, and badges sidebar
	app:click("#share-popover-trigger")
	app:frames(15)
	app:click("#share-menu-open-door")
	app:frames(30)
	app:key("Escape")
	app:frames(10)
	local sent: { any } = (app:state("multiplayer_stub_presence_sent") :: any) or {}
	local saw_open_door = false
	for _, entry in sent do
		if entry.chat_id == sh_id and entry.open_door == true then
			saw_open_door = true
		end
	end
	expect(saw_open_door).to_be(true)
	expect(app:has("#share-open-door-btn")).to_be(true)
	expect(app:has(`#shared-open-door-{sh_id}`)).to_be(true)

	-- Switch to solo chat a1 -> Open-door shared row shows 1-click quick-split button
	open_chat(app, "Fix the build")
	app:frames(30)
	expect(app:has(`#shared-open-door-{sh_id}`)).to_be(true)
	expect(app:has(`#shared-split-{sh_id}`)).to_be(true)

	-- 1-click split pulls the Open-door chat beside a1 with the Open door indicator in its header
	app:click(`#shared-split-{sh_id}`)
	app:frames(60)
	expect(app:has("#split-pane-a1")).to_be(true)
	expect(app:has(`#split-pane-{sh_id}`)).to_be(true)
	expect(app:has(`#split-open-door-{sh_id}`)).to_be(true)
	expect(app:has("#share-open-door-btn")).to_be(true)

	-- Click the active Open door pill in the titlebar -> closes door and clears pill, sidebar badge, and pane header
	app:click("#share-open-door-btn")
	app:frames(30)
	expect(app:has("#share-open-door-btn")).to_be(false)
	expect(app:has(`#shared-open-door-{sh_id}`)).to_be(false)
	expect(app:has(`#split-open-door-{sh_id}`)).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("split studio: live typing pill shows teammate typing and live draft in unfocused split pane and header", function()
	local app = mount("shell_fixture.luau")
	app:resize(1560, 860)
	app:command("settings_stub.sign_in")
	app:command("multiplayer_stub.seed_default")
	app:frames(30)

	local sh_id = "sh_org_cloud_driver"
	local cur_chats = table.clone((app:state("fixture.chats") :: any) or {})
	cur_chats[sh_id] = {
		session = {
			id = sh_id,
			state = "ready",
			title = "Org auth refactor",
			project = "atlas",
			cloud = true,
			device = "cloud-org-1",
			role = "driver",
			shared = true,
			frozen = false,
			owner_user_id = "user_grace",
			host_kind = "org_cloud",
		},
		messages = long_shared_messages(8),
	}
	app:set_state("fixture.chats", cur_chats)
	app:set_state("multiplayer_stub_presence", {
		[sh_id] = {
			{
				user_id = "user_grace",
				device_id = "dev-laptop",
				state = "viewing",
				role = "owner",
				updated_at = os.time() * 1000,
			},
		},
	})
	app:command("multiplayer_stub.sync_presence")
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = sh_id },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(45)

	-- Initially idle: no typing pill and no header typing badge
	expect(app:has(`#live-typing-pill-{sh_id}`)).to_be(false)
	expect(app:has(`#split-typing-{sh_id}`)).to_be(false)

	-- Grace starts typing privately (no typing_draft) -> shows "Grace typing..." in pill + pane header
	app:set_state("multiplayer_stub_presence", {
		[sh_id] = {
			{
				user_id = "user_grace",
				device_id = "dev-laptop",
				state = "typing",
				role = "owner",
				updated_at = os.time() * 1000,
			},
		},
	})
	app:command("multiplayer_stub.sync_presence")
	app:frames(45)
	expect(app:state("fixture_open_chat")).to_be("a1")
	expect(app:has(`#live-typing-pill-{sh_id}`)).to_be(true)
	expect(app:tree(`#live-typing-pill-{sh_id}`)).to_contain("Grace Hopper typing...")
	expect(app:has(`#split-typing-{sh_id}`)).to_be(true)

	-- Grace enables live draft sharing -> pill updates live in-place to show exact draft text
	app:set_state("multiplayer_stub_presence", {
		[sh_id] = {
			{
				user_id = "user_grace",
				device_id = "dev-laptop",
				state = "typing",
				role = "owner",
				updated_at = os.time() * 1000,
				typing_draft = "Checking whether retry key survives restart",
			},
		},
	})
	app:command("multiplayer_stub.sync_presence")
	app:frames(45)
	expect(app:state("fixture_open_chat")).to_be("a1")
	expect(app:tree(`#live-typing-pill-{sh_id}`)).to_contain("Checking whether retry key survives restart")

	-- Grace stops typing -> both pill and pane header indicator disappear cleanly
	app:set_state("multiplayer_stub_presence", {
		[sh_id] = {
			{
				user_id = "user_grace",
				device_id = "dev-laptop",
				state = "viewing",
				role = "owner",
				updated_at = os.time() * 1000,
			},
		},
	})
	app:command("multiplayer_stub.sync_presence")
	app:frames(45)
	expect(app:has(`#live-typing-pill-{sh_id}`)).to_be(false)
	expect(app:has(`#split-typing-{sh_id}`)).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("split studio: composer emits typing privately by default, Share draft and Open door stream live draft, pausing clears immediately", function()
	local app = mount("shell_fixture.luau")
	app:resize(1500, 860)
	app:command("settings_stub.sign_in")
	app:command("multiplayer_stub.seed_default")
	app:frames(30)

	local sh_id = "sh_org_cloud_driver"
	app:click(`#shared-row-{sh_id}`)
	app:frames(30)
	-- Share draft stays out of the top titlebar; available inline above composer & in Share popover
	expect(app:has("#share-draft-btn")).to_be(false)

	-- Typing with Share draft OFF and Open door OFF emits state="typing" WITHOUT leaking draft text
	app:type('#shell-page >> role:textbox "Message"', "Private thinking draft")
	app:frames(30)
	expect(app:has("#composer-share-draft-toggle")).to_be(true)
	local sent1: { any } = (app:state("multiplayer_stub_presence_sent") :: any) or {}
	local last1 = sent1[#sent1]
	expect(last1).to_be_truthy()
	expect(last1.chat_id).to_be(sh_id)
	expect(last1.state).to_be("typing")
	expect(last1.typing_draft).to_be(false)

	-- Click inline Share draft toggle -> immediately streams live draft text
	app:click("#composer-share-draft-toggle")
	app:frames(30)
	local sent2: { any } = (app:state("multiplayer_stub_presence_sent") :: any) or {}
	local last2 = sent2[#sent2]
	expect(last2.chat_id).to_be(sh_id)
	expect(last2.state).to_be("typing")
	expect(last2.typing_draft).to_be("Private thinking draft")

	-- Open Share popover and toggle Share draft off -> immediately clears remote draft (typing_draft = false)
	app:click("#share-popover-trigger")
	app:frames(15)
	app:click("#share-menu-share-draft")
	app:frames(30)
	local sent3: { any } = (app:state("multiplayer_stub_presence_sent") :: any) or {}
	local last3 = sent3[#sent3]
	expect(last3.chat_id).to_be(sh_id)
	expect(last3.typing_draft).to_be(false)

	-- Clear override and enable Open door from Share popover -> typing automatically shares live draft while Open door is on
	app:set_state("chat_typing_share_draft", {})
	app:click("#share-menu-open-door")
	app:frames(30)
	app:key("Escape")
	app:frames(10)
	local sent4: { any } = (app:state("multiplayer_stub_presence_sent") :: any) or {}
	local saw_auto_draft = false
	for i = #sent3 + 1, #sent4 do
		local e = sent4[i]
		if e.chat_id == sh_id and e.state == "typing" and e.typing_draft == "Private thinking draft" then
			saw_auto_draft = true
		end
	end
	expect(saw_auto_draft).to_be(true)

	-- Toggling Open door OFF via the active titlebar pill immediately clears remote draft again
	app:click("#share-open-door-btn")
	app:frames(30)
	local sent5: { any } = (app:state("multiplayer_stub_presence_sent") :: any) or {}
	local saw_cleared = false
	for i = #sent4 + 1, #sent5 do
		local e = sent5[i]
		if e.chat_id == sh_id and e.typing_draft == false then
			saw_cleared = true
		end
	end
	expect(saw_cleared).to_be(true)
	expect(app:error()).to_be_nil()
end)

local function has_entry(list: { any }, target: any): boolean
	for _, v in list do
		if v == target then
			return true
		end
	end
	return false
end

test("split studio: closing focused middle pane keeps surviving panes mounted without grouped flip or closed Session mount", function()
	local app = mount("split_close_telemetry_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	app:command("fixture.start_close_telemetry")
	app:set_state("fixture.chats", {
		a1 = {
			session = { id = "a1", state = "ready", title = "Fix the build", running = true },
			messages = { { id = "a1-m1", role = "user", text = "Keep building" } },
			draft = { id = "a1-stream", text = "Compiling..." },
		},
		a2 = {
			session = { id = "a2", state = "ready", title = "Write the docs", running = true },
			messages = { { id = "a2-m1", role = "user", text = "Draft docs" } },
			draft = { id = "a2-stream", text = "Mid-turn streaming reply..." },
		},
		a3 = {
			session = { id = "a3", state = "ready", title = "Tidy the tests" },
			messages = { { id = "a3-m1", role = "assistant", text = "Tests tidy" } },
		},
	})
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			key = "triple",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
				{ kind = "leaf", id = "a3" },
			},
		},
	})
	open_chat(app, "Write the docs")
	app:frames(45)
	expect(app:state("fixture_open_chat")).to_be("a2")
	expect(app:has("#lane-split-a1")).to_be(true)
	expect(app:has("#lane-split-a2")).to_be(true)
	expect(app:has("#lane-split-a3")).to_be(true)

	-- Reset telemetry right before closing the focused middle mid-stream pane a2
	app:command("fixture.clear_close_telemetry")
	app:command("shell.close")
	app:frames(60)

	expect(app:state("fixture_open_chat")).to_be("a3")
	expect(app:has("#split-pane-a1")).to_be(true)
	expect(app:has("#split-pane-a3")).to_be(true)
	expect(app:has("#split-pane-a2")).to_be(false)
	expect(app:has("#lane-split-a1")).to_be(true)
	expect(app:has("#lane-split-a3")).to_be(true)

	local grouped_hist: { boolean } = (app:state("fixture_grouped_history") :: any) or {}
	expect(has_entry(grouped_hist, false)).to_be(false)

	local session_mounts: { string } = (app:state("fixture_session_mounts") :: any) or {}
	expect(#session_mounts).to_be(0)

	local pane_mounts: { string } = (app:state("fixture_split_pane_mounts") :: any) or {}
	expect(#pane_mounts).to_be(0)

	local pane_unmounts: { string } = (app:state("fixture_split_pane_unmounts") :: any) or {}
	expect(#pane_unmounts).to_be(1)
	expect(pane_unmounts[1]).to_be("a2")

	local watch_log: { string } = (app:state("fixture_lane_watch_log") :: any) or {}
	expect(#watch_log).to_be(1)
	expect(watch_log[1]).to_be("split-a2=nil")
	expect(app:error()).to_be_nil()

	-- Also verify closing a zoomed focused middle pane clears zoom in the same batch without a grouped flip
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			key = "triple",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
				{ kind = "leaf", id = "a3" },
			},
		},
	})
	open_chat(app, "Write the docs")
	app:frames(30)
	app:command("shell.split_zoom")
	app:frames(30)
	expect(app:has("#titlebar-split-unzoom")).to_be(true)

	app:command("fixture.clear_close_telemetry")
	app:command("shell.close")
	app:frames(60)
	expect(app:state("fixture_open_chat")).to_be("a3")
	expect(app:has("#titlebar-split-unzoom")).to_be(false)
	expect(app:has("#lane-split-a1")).to_be(true)
	expect(app:has("#lane-split-a3")).to_be(true)
	expect(has_entry((app:state("fixture_grouped_history") :: any) or {}, false)).to_be(false)
	expect(#((app:state("fixture_session_mounts") :: any) or {})).to_be(0)
	local zoomed_watch_log: { string } = (app:state("fixture_lane_watch_log") :: any) or {}
	expect(#zoomed_watch_log).to_be(1)
	expect(zoomed_watch_log[1]).to_be("split-a2=nil")
	expect(app:error()).to_be_nil()
end)

test("split studio: closing focused middle pane in multiplayer keeps pane presence and surviving Follow intact", function()
	local app = mount("split_close_telemetry_fixture.luau")
	app:resize(1560, 860)
	app:command("settings_stub.sign_in")
	app:command("multiplayer_stub.seed_default")
	app:command("fixture.start_close_telemetry")
	app:frames(30)

	local sh1 = "sh_org_cloud_driver"
	local sh2 = "sh_direct_viewer"
	local sh3 = "sh_frozen_local"
	local cur_chats = table.clone((app:state("fixture.chats") :: any) or {})
	cur_chats[sh1] = {
		session = {
			id = sh1,
			state = "ready",
			title = "Org auth refactor",
			project = "atlas",
			cloud = true,
			device = "cloud-org-1",
			role = "driver",
			shared = true,
			frozen = false,
			owner_user_id = "user_grace",
			host_kind = "org_cloud",
		},
		messages = long_shared_messages(12),
	}
	cur_chats[sh2] = {
		session = {
			id = sh2,
			state = "ready",
			title = "Billing webhook audit",
			project = "borealis",
			cloud = true,
			device = "cloud-personal-1",
			role = "viewer",
			shared = true,
			frozen = false,
			running = true,
			owner_user_id = "user_alan",
			host_kind = "personal_cloud",
		},
		messages = long_shared_messages(8),
		draft = { id = "sh2-stream", text = "Streaming shared update..." },
	}
	cur_chats[sh3] = {
		session = {
			id = sh3,
			state = "ready",
			title = "Frozen prod trace",
			project = "atlas",
			cloud = false,
			device = "grace-mbp",
			role = "driver",
			shared = true,
			frozen = true,
			owner_user_id = "user_grace",
			host_kind = "local",
		},
		messages = long_shared_messages(8),
	}
	app:set_state("fixture.chats", cur_chats)
	app:set_state("multiplayer_stub_presence", {
		[sh1] = {
			{
				user_id = "user_grace",
				device_id = "dev-laptop",
				state = "viewing",
				role = "owner",
				updated_at = os.time() * 1000,
				viewport = { kind = "message", message_id = "sm_04", seq = 2, updated_at = os.time() * 1000 },
			},
		},
		[sh2] = {
			{
				user_id = "user_alan",
				device_id = "dev-desk",
				state = "viewing",
				role = "owner",
				updated_at = os.time() * 1000,
			},
		},
		[sh3] = {
			{
				user_id = "user_grace",
				device_id = "dev-laptop",
				state = "viewing",
				role = "owner",
				updated_at = os.time() * 1000,
			},
		},
	})
	app:command("multiplayer_stub.sync_presence")
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			key = "mp3",
			children = {
				{ kind = "leaf", id = sh1 },
				{ kind = "leaf", id = sh2 },
				{ kind = "leaf", id = sh3 },
			},
		},
	})
	app:click(`#shared-row-{sh2}`)
	app:frames(60)
	expect(app:state("fixture_open_chat")).to_be(sh2)
	expect(app:has(`#lane-split-{sh1}`)).to_be(true)
	expect(app:has(`#lane-split-{sh2}`)).to_be(true)
	expect(app:has(`#lane-split-{sh3}`)).to_be(true)

	-- Start following Grace in surviving pane sh1 while middle pane sh2 is focused
	app:click(`#split-follow-{sh1}`)
	app:frames(30)
	expect(app:has(`#lane-split-{sh1} >> #follow-active-banner`)).to_be(true)

	app:command("fixture.clear_close_telemetry")
	app:set_state("multiplayer_stub_pane_watch_log", {})
	app:command("shell.close")
	app:frames(60)

	expect(app:state("fixture_open_chat")).to_be(sh3)
	expect(app:has(`#split-pane-{sh1}`)).to_be(true)
	expect(app:has(`#split-pane-{sh3}`)).to_be(true)
	expect(app:has(`#split-pane-{sh2}`)).to_be(false)
	expect(app:has(`#lane-split-{sh1} >> #follow-active-banner`)).to_be(true)

	expect(has_entry((app:state("fixture_grouped_history") :: any) or {}, false)).to_be(false)
	expect(#((app:state("fixture_session_mounts") :: any) or {})).to_be(0)
	expect(#((app:state("fixture_split_pane_mounts") :: any) or {})).to_be(0)
	local unmounts: { string } = (app:state("fixture_split_pane_unmounts") :: any) or {}
	expect(#unmounts).to_be(1)
	expect(unmounts[1]).to_be(sh2)

	local watch_log: { string } = (app:state("fixture_lane_watch_log") :: any) or {}
	expect(#watch_log).to_be(1)
	expect(watch_log[1]).to_be(`split-{sh2}=nil`)

	local pane_watch: { string } = (app:state("multiplayer_stub_pane_watch_log") :: any) or {}
	expect(has_entry(pane_watch, "")).to_be(false)
	expect(#pane_watch).to_be(1)
	expect(pane_watch[1]).to_be(`{sh1},{sh3}`)
	expect(app:error()).to_be_nil()
end)

test("split studio: closing 1 of 2 split panes alongside another solo tab keeps surviving pane without eviction or reorder", function()
	local app = mount("split_close_telemetry_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	app:command("fixture.start_close_telemetry")

	-- Case A: [pair(a1, a2), solo(b1)] -> focus a1 -> close a1 -> surviving a2 stays with key "pair", solo b1 evicted
	app:set_state("inset_split_trees", {
		{ kind = "row", key = "pair", children = { { kind = "leaf", id = "a1" }, { kind = "leaf", id = "a2" } } },
		{ kind = "leaf", id = "b1", key = "solo_b1" },
	})
	open_chat(app, "Fix the build")
	app:frames(45)
	expect(app:state("fixture_open_chat")).to_be("a1")

	app:command("fixture.clear_close_telemetry")
	app:command("shell.close")
	app:frames(60)

	expect(app:state("shell_route_path")).to_be("/session/a2")
	local trees_a: { any } = (app:state("inset_split_trees") :: any) or {}
	expect(#trees_a).to_be(1)
	expect(trees_a[1].kind).to_be("leaf")
	expect(trees_a[1].id).to_be("a2")
	expect(trees_a[1].key).to_be("pair")
	-- Session() should only mount for surviving chat a2, never for closed chat a1
	local mounts_a: { string } = (app:state("fixture_session_mounts") :: any) or {}
	expect(has_entry(mounts_a, "a1")).to_be(false)
	expect(has_entry(mounts_a, "a2")).to_be(true)

	-- Case B: [pair(a1, a2), other(a3, b2), solo(b1)] -> close focused a1 -> surviving a2 stays in slot 1 before "other"
	app:set_state("inset_split_trees", {
		{ kind = "row", key = "pair", children = { { kind = "leaf", id = "a1" }, { kind = "leaf", id = "a2" } } },
		{ kind = "row", key = "other", children = { { kind = "leaf", id = "a3" }, { kind = "leaf", id = "b2" } } },
		{ kind = "leaf", id = "b1", key = "solo_b1" },
	})
	open_chat(app, "Fix the build")
	app:frames(45)
	expect(app:state("fixture_open_chat")).to_be("a1")

	app:command("fixture.clear_close_telemetry")
	app:command("shell.close")
	app:frames(60)

	expect(app:state("shell_route_path")).to_be("/session/a2")
	local trees_b: { any } = (app:state("inset_split_trees") :: any) or {}
	expect(#trees_b).to_be(2)
	expect(trees_b[1].kind).to_be("leaf")
	expect(trees_b[1].id).to_be("a2")
	expect(trees_b[1].key).to_be("pair")
	expect(trees_b[2].key).to_be("other")
	local mounts_b: { string } = (app:state("fixture_session_mounts") :: any) or {}
	expect(has_entry(mounts_b, "a1")).to_be(false)
	expect(has_entry(mounts_b, "a2")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("split studio: lane_tab does not redundantly rewrite chat.composer.drafts when chosen is unchanged", function()
	local app = mount("split_close_telemetry_fixture.luau")
	app:resize(1500, 860)
	app:frames(30)
	app:command("fixture.start_close_telemetry")

	app:set_state("inset_split_trees", {
		{
			kind = "row",
			key = "triple",
			children = {
				{ kind = "leaf", id = "a1" },
				{ kind = "leaf", id = "a2" },
				{ kind = "leaf", id = "a3" },
			},
		},
	})
	open_chat(app, "Fix the build")
	app:frames(45)

	-- Mounting 3 split panes with unchanged empty chosen must not pollute chat.composer.drafts
	local drafts_after_mount: { [string]: any } = (app:state("chat.composer.drafts") :: any) or {}
	expect(drafts_after_mount.a1).to_be_nil()
	expect(drafts_after_mount.a2).to_be_nil()
	expect(drafts_after_mount.a3).to_be_nil()

	-- Focus switches and pane close with unchanged chosen must cause zero chat.composer.drafts rewrites
	app:command("fixture.clear_close_telemetry")
	app:click("#split-pane-a2")
	app:frames(30)
	app:click("#split-pane-a3")
	app:frames(30)
	app:click("#split-pane-a2")
	app:frames(30)
	app:command("shell.close")
	app:frames(45)

	expect(app:state("fixture_drafts_writes")).to_be(0)
	local drafts_after_close: { [string]: any } = (app:state("chat.composer.drafts") :: any) or {}
	expect(drafts_after_close.a1).to_be_nil()
	expect(drafts_after_close.a2).to_be_nil()
	expect(drafts_after_close.a3).to_be_nil()

	-- With a real draft in a1, focusing a3 and closing a1 does not spuriously write empty chosen entries for other panes
	app:click("#split-pane-a1")
	app:frames(20)
	app:type('#shell-page >> role:textbox "Message"', "Draft kept in a1")
	app:frames(15)
	app:click("#split-pane-a3")
	app:frames(20)
	local drafts_with_a1: { [string]: any } = (app:state("chat.composer.drafts") :: any) or {}
	expect(drafts_with_a1.a1 ~= nil and drafts_with_a1.a1.text == "Draft kept in a1").to_be(true)
	expect(drafts_with_a1.a3).to_be_nil()
	expect(app:error()).to_be_nil()
end)
