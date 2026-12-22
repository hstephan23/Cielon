--!strict

local SIDE = "#shell-sidebar"
local ACTIVITY = "screens/shell/activity.luau::shell_sidebar_activity"
local ARCHIVE_AFTER = "screens/shell/activity.luau::activity_archive_after"
local SHOWN_ARCHIVED = "screens/shell/sidebar.luau::shell_sidebar_show_archived"

local function signed_in(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	return app
end

local function calls(app: any): string
	return (app:state("calls") :: string?) or ""
end

local function list_has(list: any, want: string): boolean
	if type(list) ~= "table" then
		return false
	end
	for _, v in list do
		if v == want then
			return true
		end
	end
	return false
end

local function wait_ms(app: any, ms: number)
	app:wait('"never shown, only waited past"', { timeout_ms = ms })
	app:frames(30)
end

test("sidebar-mp-polish: delete and project removal dialogs warn for shared and cloud chats", function()
	local app = signed_in()
	app:command("multiplayer_stub.seed_owned_local_share")
	app:frames(20)

	-- Single delete of a shared chat warns about teammates and Team Notes.
	app:right_click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(20)
	app:click('role:menuitem "Delete…"')
	app:frames(30)
	local single_dialog = 'role:dialog "Delete session?"'
	expect(app:has(`{single_dialog} >> "“Fix the build” will be permanently deleted. This can’t be undone. Teammates will lose access and its Team Notes will be removed."`)).to_be(true)
	app:key("Escape")
	app:frames(20)

	-- Multi-select delete warns with the count of included shared sessions.
	app:set_state("shell_sidebar_marked", { a1 = true, a2 = true })
	app:frames(15)
	app:right_click(`{SIDE} >> role:button "Fix the build"`)
	app:frames(20)
	app:click('role:menuitem "Delete…"')
	app:frames(30)
	local multi_dialog = 'role:dialog "Delete 2 sessions?"'
	expect(app:has(`{multi_dialog} >> "2 sessions will be permanently deleted. This can’t be undone. 1 shared session is included — teammates will lose access and its Team Notes will be removed."`)).to_be(true)
	app:key("Escape")
	app:frames(20)
	app:set_state("shell_sidebar_marked", {})
	app:frames(10)

	-- Project removal dialog warns when the project contains shared chats.
	app:right_click(`{SIDE} >> role:button "Atlas"`)
	app:frames(20)
	app:click('role:menuitem "Remove…"')
	app:frames(30)
	local project_dialog = 'role:dialog "Remove project?"'
	expect(app:has(`{project_dialog} >> ~"1 shared session is included — teammates will lose access and its Team Notes will be removed."`)).to_be(true)
	app:key("Escape")
	app:frames(20)

	-- Single delete of a Cloud chat warns that its Cloud machine will also be deleted.
	app:command("fixture.cloud_projects")
	app:frames(25)
	app:right_click(`{SIDE} >> role:button "Cloud docs"`)
	app:frames(20)
	app:click('role:menuitem "Delete…"')
	app:frames(30)
	expect(app:has(`{single_dialog} >> "“Cloud docs” will be permanently deleted. This can’t be undone. Its Cloud machine will also be deleted."`)).to_be(true)
	app:key("Escape")
	app:frames(15)
	expect(app:error()).to_be_nil()
end)

test("sidebar-mp-polish: archiving and deleting from sidebar evicts split pane and forgets deleted route history", function()
	local app = signed_in()

	-- Open a2, then split a3 beside it.
	app:click(`{SIDE} >> role:button "Write the docs"`)
	app:frames(25)
	app:right_click(`{SIDE} >> role:button "Tidy the tests"`)
	app:frames(20)
	app:click('role:menuitem "Open in split"')
	app:frames(30)
	expect(list_has(app:state("split.grouped"), "a2")).to_be(true)
	expect(list_has(app:state("split.grouped"), "a3")).to_be(true)

	-- Archive the unfocused split pane (a2) from the sidebar.
	app:right_click(`{SIDE} >> role:button "Write the docs"`)
	app:frames(20)
	app:click('role:menuitem "Archive"')
	app:frames(30)
	expect(calls(app)).to_contain("archive:a2")
	expect(list_has(app:state("split.grouped"), "a2")).to_be(false)
	expect(app:state("shell_route_path")).to_be("/session/a3")

	-- Split b1 beside a3, then delete b1 from the sidebar and verify split eviction + route history scrub.
	app:right_click(`{SIDE} >> role:button "Ship the release"`)
	app:frames(20)
	app:click('role:menuitem "Open in split"')
	app:frames(30)
	expect(list_has(app:state("split.grouped"), "b1")).to_be(true)
	expect(list_has(app:state("split.grouped"), "a3")).to_be(true)

	app:right_click(`{SIDE} >> role:button "Ship the release"`)
	app:frames(20)
	app:click('role:menuitem "Delete…"')
	app:frames(30)
	app:click('role:dialog "Delete session?" >> role:button "Delete"')
	app:frames(40)
	expect(calls(app)).to_contain("delete:b1")
	expect(list_has(app:state("split.grouped"), "b1")).to_be(false)
	expect(app:state("shell_route_path")).to_be("/session/a3")
	local hist = app:state("shell_route_history")
	expect(list_has(hist and hist.entries, "/session/b1")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("sidebar-mp-polish: hover archive button and custom section Archive all guard working and waiting chats", function()
	local app = signed_in()
	app:command("wait_on_tests")
	app:frames(20)

	-- Working chat (a1) does not offer hover Archive button.
	local working_row = `{SIDE} >> role:button "Fix the build"`
	app:hover(working_row)
	app:frames(20)
	expect(app:has(`{working_row} >> role:button "Archive"`)).to_be(false)

	-- Waiting chat (a2) does not offer hover Archive button.
	local waiting_row = `{SIDE} >> role:button "Write the docs"`
	app:hover(waiting_row)
	app:frames(20)
	expect(app:has(`{waiting_row} >> role:button "Archive"`)).to_be(false)

	-- Idle chat (a3) still offers hover Archive button.
	local idle_row = `{SIDE} >> role:button "Tidy the tests"`
	app:hover(idle_row)
	app:frames(20)
	expect(app:has(`{idle_row} >> role:button "Archive"`)).to_be(true)

	-- Custom section "Archive all" skips working (a1) and waiting (a2), archiving only idle (a3).
	app:set_state("shell_places", {
		pinned = {},
		sections = { { id = "mix", name = "Mixed", sessions = { "a1", "a2", "a3" } } },
	})
	app:frames(30)
	app:hover(`{SIDE} >> "Mixed"`)
	app:frames(15)
	app:click(`{SIDE} >> role:button "Section options"`)
	app:frames(20)
	app:click('role:menuitem "Archive all"')
	app:frames(30)
	expect(calls(app)).to_contain("archive:a3")
	expect(calls(app)).never.to_contain("archive:a1")
	expect(calls(app)).never.to_contain("archive:a2")
	expect(app:error()).to_be_nil()
end)

test("sidebar-mp-polish: Activity auto-archive skips shared chat with active multiplayer presence or recent share activity", function()
	local app = signed_in()
	app:set_state(ACTIVITY, true)
	app:frames(30)
	-- Open a different chat (a2) so b2 is NOT the open chat, and pane presence syncs.
	app:click(`{SIDE} >> role:button "Write the docs"`)
	app:frames(20)

	local old_ts = os.time() - 3 * 86400
	local share_b2 = {
		chat_id = "b2",
		org_id = "org_1",
		owner_user_id = "user_ada",
		host_device_id = "box",
		host_kind = "local",
		space_id = "borealis",
		title = "Answer the review",
		org_role = "none",
		local_terminal_opt_in = false,
		local_write_opt_in = false,
		owner_only_approvals = true,
		frozen = false,
		acl_version = 1,
		updated_at = old_ts,
		role = "owner",
		members = { { user_id = "user_grace", role = "viewer", invited_by = "user_ada" } },
		supports_control_grants = true,
	}
	app:set_state("multiplayer_stub_shares", { b2 = share_b2 })
	app:set_state("multiplayer_stub_order", { "b2" })
	app:set_state("multiplayer_stub_pane_chats", { "b2" })
	app:set_state("multiplayer_stub_presence", {
		b2 = { { user_id = "user_grace", state = "viewing", role = "viewer", updated_at = os.time() } },
	})
	app:command("multiplayer_stub.set_shares_state")
	app:frames(20)

	-- Wait past initial baseline sweep, then turn on 1-day auto-archive.
	wait_ms(app, 1100)
	app:set_state(ARCHIVE_AFTER, 1)
	wait_ms(app, 300)
	expect(calls(app)).never.to_contain("archive:b2")
	expect(app:tree(SIDE):find(' button "Answer the review', 1, true) ~= nil).to_be(true)

	-- Clear active presence, but give the share recent multiplayer activity (e.g., Team Note posted 60s ago).
	local recent_share = table.clone(share_b2)
	recent_share.updated_at = os.time() - 60
	app:set_state("multiplayer_stub_presence", {})
	app:set_state("multiplayer_stub_shares", { b2 = recent_share })
	app:command("multiplayer_stub.set_shares_state")
	app:frames(15)
	app:set_state(ARCHIVE_AFTER, 0)
	app:frames(10)
	app:set_state(ARCHIVE_AFTER, 1)
	wait_ms(app, 300)
	expect(calls(app)).never.to_contain("archive:b2")

	-- Once presence is gone AND share activity is old, auto-archive proceeds.
	app:set_state("multiplayer_stub_shares", { b2 = share_b2 })
	app:command("multiplayer_stub.set_shares_state")
	app:frames(15)
	app:set_state(ARCHIVE_AFTER, 0)
	app:frames(10)
	app:set_state(ARCHIVE_AFTER, 1)
	wait_ms(app, 300)
	expect(calls(app)).to_contain("archive:b2")
	expect(app:error()).to_be_nil()
end)

test("sidebar-mp-polish: Cmd+Shift+A (shell.archive) refuses waiting and non-owner shared chats", function()
	local app = signed_in()

	-- 1. Waiting chat: shell.archive refuses.
	app:command("wait_on_tests")
	app:frames(20)
	app:click(`{SIDE} >> role:button "Write the docs"`)
	app:frames(25)
	expect(app:state("shell_route_path")).to_be("/session/a2")
	app:command("shell.archive")
	app:frames(25)
	expect(calls(app)).never.to_contain("archive:a2")
	expect(app:state("shell_route_path")).to_be("/session/a2")

	-- 2. Non-owner shared chat (viewer role on idle chat a3): shell.archive refuses.
	app:set_state("multiplayer_stub_shares", {
		a3 = {
			chat_id = "a3",
			org_id = "org_1",
			owner_user_id = "user_grace",
			host_device_id = "grace-mbp",
			host_kind = "local",
			space_id = "atlas",
			title = "Tidy the tests",
			org_role = "none",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 1,
			role = "viewer",
			members = { { user_id = "user_ada", role = "viewer", invited_by = "user_grace" } },
			supports_control_grants = true,
		},
	})
	app:set_state("multiplayer_stub_order", { "a3" })
	app:command("multiplayer_stub.set_shares_state")
	app:frames(20)
	app:click("#shared-row-a3")
	app:frames(25)
	expect(app:state("shell_route_path")).to_be("/session/a3")
	app:command("shell.archive")
	app:frames(25)
	expect(calls(app)).never.to_contain("archive:a3")
	expect(app:state("shell_route_path")).to_be("/session/a3")

	-- 3. Owned idle chat (b2): shell.archive succeeds cleanly.
	app:click(`{SIDE} >> role:button "Answer the review"`)
	app:frames(25)
	expect(app:state("shell_route_path")).to_be("/session/b2")
	app:command("shell.archive")
	app:frames(25)
	expect(calls(app)).to_contain("archive:b2")
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:error()).to_be_nil()
end)

test("sidebar-mp-polish: Archived shelf right-click context menu restores and deletes, and shows Archived owner badge", function()
	local app = signed_in()
	app:set_state(SHOWN_ARCHIVED, true)
	app:frames(20)

	-- Seed an owned archived share on z1 ("Old experiment").
	app:set_state("multiplayer_stub_shares", {
		z1 = {
			chat_id = "z1",
			org_id = "org_1",
			owner_user_id = "user_ada",
			host_device_id = "mac",
			host_kind = "local",
			space_id = "atlas",
			title = "Old experiment",
			org_role = "none",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			archived = true,
			acl_version = 1,
			role = "owner",
			members = { { user_id = "user_grace", role = "viewer", invited_by = "user_ada" } },
			supports_control_grants = true,
		},
	})
	app:set_state("multiplayer_stub_order", { "z1" })
	app:command("multiplayer_stub.set_shares_state")
	app:frames(20)

	-- Archived share must NOT appear in active Shared section.
	expect(app:has("#shared-list >> #shared-row-z1")).to_be(false)

	-- Under "Shared by me" filter, the archived owned share stays available on the Archived shelf without false empty state.
	app:click('#sharing-filter >> role:button "Filter by sharing"')
	app:frames(16)
	app:click('role:menuitem "Shared by me"')
	app:frames(20)
	expect(app:has("#sidebar-empty")).to_be(false)
	expect(app:has(`{SIDE} >> "Archived"`)).to_be(true)
	local old_row = `{SIDE} >> role:button "Old experiment"`
	if not app:has(old_row) then
		app:click(`{SIDE} >> "Archived"`)
		app:frames(50)
	end
	expect(app:has(old_row)).to_be(true)
	expect(app:has(`{old_row} >> #shared-row-z1`)).to_be(true)
	expect(app:tree(`{old_row} >> #shared-row-z1`)).to_contain("Archived")

	-- Right-click context menu on archived shelf row offers Restore to sidebar and Delete… (with shared warning).
	app:right_click(old_row)
	app:frames(20)
	expect(app:has('role:menuitem "Restore to sidebar"')).to_be(true)
	expect(app:has('role:menuitem "Delete…"')).to_be(true)
	app:click('role:menuitem "Delete…"')
	app:frames(30)
	expect(app:has('role:dialog "Delete session?" >> "“Old experiment” will be permanently deleted. This can’t be undone. Teammates will lose access and its Team Notes will be removed."')).to_be(true)
	app:key("Escape")
	app:frames(20)

	-- Restore to sidebar via archived shelf context menu.
	app:right_click(old_row)
	app:frames(20)
	app:click('role:menuitem "Restore to sidebar"')
	app:frames(30)
	expect(calls(app)).to_contain("unarchive:z1")
	expect(app:error()).to_be_nil()
end)
