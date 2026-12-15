--!strict

local function calls(app: any): { string }
	return (app:state("multiplayer_stub_calls") :: any) or {}
end

local function has_call(app: any, prefix: string): boolean
	for _, c in calls(app) do
		if string.sub(c, 1, #prefix) == prefix then
			return true
		end
	end
	return false
end

local function mount_signed_in(seed: boolean?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	expect(app:has("#shell-sidebar >> #shared-section")).to_be(false)
	app:command("settings_stub.sign_in")
	app:frames(20)
	if seed then
		app:command("multiplayer_stub.seed_default")
		app:frames(20)
	end
	return app
end

test("multiplayer-m2: tabs, updates and sharing controls stay separate as the panel opens", function()
	local app = mount_signed_in(true)
	app:command("multiplayer_stub.seed_owned_local_share")
	app:frames(20)
	app:set_state("multiplayer_stub_presence", { a1 = {
		{ user_id = "user_grace", state = "typing", role = "driver", updated_at = os.time() },
		{ user_id = "user_alan", state = "viewing", role = "viewer", updated_at = os.time() },
	} })
	app:click("#shared-row-a1")
	app:set_state("updates", { rows = {
		{
			id = "here:codex", device = "here", here = true, connected = true, kind = "agent",
			harness = "codex", name = "Codex", phase = "available", installed = "1", latest = "2", action = "update",
		},
	} })
	app:frames(30)

	local function bounds(target: string): (number, number)
		local x, w = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),[%-%d.]+ ([%d.]+)x[%d.]+")
		return tonumber(x) :: number, tonumber(w) :: number
	end
	local function separate(left: string, right: string)
		local x, w = bounds(left)
		local next_x = bounds(right)
		if x + w > next_x then
			error(`{left} ends at {x + w}, overlapping {right} at {next_x}`)
		end
	end

	separate("#session-tabs-scroll", "#updates-button")
	separate("#updates-button", "#titlebar-share-controls")
	separate("#share-fork-btn", "#share-popover-trigger")
	app:click("#updates-button")
	app:frames(15)
	expect(app:has('role:button "Update · Codex"')).to_be(true)
	app:key("Escape")
	app:frames(15)
	app:click("#share-team-notes-btn")
	app:frames(40)
	separate("#updates-button", "#titlebar-share-controls")
	separate("#share-popover-trigger", "#panel-expand")
	app:resize(760, 600)
	app:frames(40)
	local _, narrow = bounds("#session-tabs-scroll")
	expect(narrow >= 100).to_be(true)
	separate("#session-tabs-scroll", "#updates-button")
	separate("#updates-button", "#presence-stack")
	separate("#share-popover-trigger", "#panel-expand")
	app:set_state("updates", { rows = {} })
	app:frames(20)
	local _, freed = bounds("#session-tabs-scroll")
	expect(freed > narrow).to_be(true)
	separate("#session-tabs-scroll", "#titlebar-share-controls")
	app:click("#share-popover-trigger")
	app:frames(15)
	expect(app:has("#share-popover")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("multiplayer-m2: shared sidebar shows host metadata, org tags, deduplicates Activity, and opens shared sessions with presence", function()
	local app = mount_signed_in(true)

	expect(app:has("#shell-sidebar >> #shared-section")).to_be(true)
	expect(app:has("#shared-filter-pills")).to_be(false)
	expect(app:has('#shell-sidebar >> #shared-row-sh_org_cloud_driver >> "Org auth refactor"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_org_cloud_driver >> "Org Cloud"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_org_cloud_driver >> "Driver"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_org_cloud_driver >> "· Org"')).to_be(false)

	expect(app:has('#shell-sidebar >> #shared-row-sh_direct_viewer >> "Billing webhook audit"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_direct_viewer >> "Personal Cloud"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_direct_viewer >> "Viewer"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_direct_viewer >> "· Org"')).to_be(false)

	expect(app:has('#shell-sidebar >> #shared-row-sh_frozen_local >> "Frozen prod trace"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_frozen_local >> "grace-mbp"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_frozen_local >> "· Org"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_frozen_local >> "Frozen"')).to_be(true)

	-- Shared sessions in Activity are deduplicated into the Shared section
	expect(app:count('#shell-sidebar >> "Fix the build"')).to_be(1)
	app:command("multiplayer_stub.seed_owned_local_share")
	app:frames(20)
	expect(app:has('#shell-sidebar >> #shared-row-a1 >> "Fix the build"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-a1 >> "MacBook Pro"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-a1 >> "Owner"')).to_be(true)
	expect(app:count('#shell-sidebar >> "Fix the build"')).to_be(1)

	-- Click opens the shared session and shows live presence + Team Notes badge
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/session/sh_org_cloud_driver")
	expect(app:has("#session-readonly-banner")).to_be(false)
	expect(app:has('#session-driver-usage >> "Org Cloud · Your turns use organization credits and count toward the creator’s limit."')).to_be(true)
	expect(app:has("#titlebar >> #presence-stack")).to_be(true)
	expect(app:has('#titlebar >> #presence-stack >> "Grace Hopper typing..."')).to_be(true)
	expect(app:has('#titlebar >> #share-team-notes-btn >> "1"')).to_be(true)

	-- Collapsing Shared hides the rows cleanly
	app:click("#shared-section-toggle")
	app:frames(10)
	expect(app:has("#shared-row-sh_org_cloud_driver")).to_be(false)
end)

test("multiplayer-m2: Share popover configures org access, members, local safety, stop sharing, and policy gating", function()
	local app = mount_signed_in(false)
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(20)
	expect(app:has("#session-readonly-banner")).to_be(false)
	expect(app:has("#titlebar >> #share-popover-trigger")).to_be(true)

	-- Open Share popover on Ada's local session (a1)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	expect(app:has("#share-popover")).to_be(true)
	expect(app:has("#share-switch-local-write")).to_be(false)
	expect(app:has("#share-switch-local-terminal")).to_be(false)
	expect(app:has("#share-switch-owner-approvals")).to_be(false)

	expect(app:tree("#share-execution")).to_contain("Drivers can send prompts")

	-- Grant org viewers access
	expect(app:has("#share-org-driver")).to_be(false)
	app:click("#share-org-viewer")
	app:frames(15)
	expect(has_call(app, "multiplayer.update_share:a1:viewer")).to_be(true)

	-- Local invites always begin as Viewer. Promotion requires a warning and confirmation.
	expect(app:has("#share-add-driver-user_grace")).to_be(false)
	app:click("#share-add-viewer-user_grace")
	app:frames(15)
	expect(has_call(app, "multiplayer.add_member:a1:user_grace:viewer")).to_be(true)
	expect(app:has("#share-member-role-user_grace")).to_be(true)
	app:click("#share-member-role-user_grace")
	app:frames(10)
	expect(app:tree("#share-execution")).to_contain("Grace Hopper")
	expect(app:has("#share-driver-warning")).to_be(true)
	expect(has_call(app, "multiplayer.add_member:a1:user_grace:driver")).to_be(false)
	app:click("#share-driver-cancel")
	app:frames(10)
	expect(app:has("#share-driver-confirm")).to_be(false)
	expect(has_call(app, "multiplayer.add_member:a1:user_grace:driver")).to_be(false)
	app:click("#share-member-role-user_grace")
	app:frames(10)
	app:click("#share-driver-confirm")
	app:frames(15)
	expect(has_call(app, "multiplayer.add_member:a1:user_grace:driver")).to_be(true)
	expect(app:tree("#share-member-user_grace")).to_contain("Driver")
	app:click("#share-member-role-user_grace")
	app:frames(10)
	expect(app:has("#share-driver-warning")).to_be(false)
	expect(app:tree("#share-member-user_grace")).to_contain("Viewer")
	app:click("#share-org-driver")
	app:frames(10)
	expect(app:tree("#share-execution")).to_contain("your whole organization")
	expect(has_call(app, "multiplayer.update_share:a1:driver")).to_be(false)
	app:click("#share-driver-confirm")
	app:frames(10)
	expect(has_call(app, "multiplayer.update_share:a1:driver")).to_be(true)
	app:click("#share-org-viewer")
	app:frames(10)

	app:click("#share-remove-user_grace")
	app:frames(15)
	expect(has_call(app, "multiplayer.remove_member:a1:user_grace")).to_be(true)
	expect(app:has("#share-member-user_grace")).to_be(false)

	-- Policy: disallow local-host drivers -> disables Org Drivers & member Driver button while leaving Org Viewers enabled
	app:command("multiplayer_stub.policy_allow_org_no_local_drivers")
	app:frames(15)
	expect(app:has("#share-org-driver")).to_be(false)
	expect(app:has("#share-add-driver-user_grace")).to_be(false)
	expect(app:tree("#share-org-viewer")).never.to_contain("disabled")

	-- Policy: disallow whole-org sharing -> disables Org Viewers and Org Drivers
	app:command("multiplayer_stub.policy_restrict_all")
	app:frames(15)
	expect(app:tree("#share-org-viewer")).to_contain("disabled")
	expect(app:has("#share-org-driver")).to_be(false)
	expect(app:has('#share-popover >> "Disabled by organization policy"')).to_be(true)

	-- Stop sharing removes share and closes popover
	app:click("#share-stop-btn")
	app:frames(15)
	expect(has_call(app, "multiplayer.unshare:a1")).to_be(true)

	-- Adding a teammate directly to an unshared chat creates the share via UpdateChatShare
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	app:click("#share-add-viewer-user_grace")
	app:frames(15)
	expect(has_call(app, "multiplayer.update_share:a1:none")).to_be(true)
	expect(app:has("#share-member-user_grace")).to_be(true)
end)

test("multiplayer-m2: a local Driver can message people and prompt the host agent", function()
	local app = mount_signed_in(false)
	app:command("multiplayer_stub.seed_local_driver")
	app:frames(20)
	app:click("#shared-row-a1")
	app:frames(20)
	expect(app:has("#session-readonly-banner")).to_be(false)
	expect(app:tree("#session-driver-usage")).to_contain("owner’s computer")
	for _, message in { "@grace please review", "Summarize the thread" } do
		app:fill('#chat-composer >> role:textbox', message)
		app:frames(15)
		app:key("Escape")
		app:frames(10)
		app:click('#chat-composer >> role:button "Send message"')
		app:frames(20)
	end
	local sent = app:state("fixture_sent") :: { any }
	expect(#sent).to_be(2)
	expect(sent[1].human_only).to_be(true)
	expect(sent[2].human_only == true).to_be(false)
end)

test("multiplayer-m2: an owner can review a local suggestion without running it", function()
	local app = mount_signed_in(false)
	app:command("multiplayer_stub.seed_owned_local_share")
	app:frames(20)
	app:click("#shared-row-a1")
	app:frames(20)
	app:fill('#chat-composer >> role:textbox', "Existing draft")
	app:click("#titlebar >> #share-team-notes-btn")
	app:frames(20)
	app:hover("#team-note-suggestion")
	app:frames(5)
	local before = #(app:state("fixture_sent") or {})
	app:click("#team-note-review-suggestion")
	app:frames(10)
	expect(app:tree("#chat-composer")).to_contain("Existing draft")
	expect(app:tree("#chat-composer")).to_contain("Please run the tests")
	expect(#(app:state("fixture_sent") or {})).to_be(before)
end)

test("multiplayer-m2: Team Notes displays non-agent notice, posts with @mention, edits, and deletes", function()
	local app = mount_signed_in(true)
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)

	-- Open Team Notes tab via titlebar button
	app:click("#titlebar >> #share-team-notes-btn")
	app:frames(20)
	expect(app:has("#team-notes-panel")).to_be(true)
	expect(app:has('#team-notes-agent-notice >> "Not visible to the coding agent"')).to_be(true)
	expect(app:has('#team-note-note_grace_1 >> "Please check token expiry handling"')).to_be(true)
	expect(app:has("#team-note-edit-note_grace_1")).to_be(false)

	-- Open @mention picker and insert @grace
	app:click("#team-notes-mention-btn")
	app:frames(10)
	expect(app:has("#team-notes-mention-picker")).to_be(true)
	app:click("#team-note-mention-user_grace")
	app:frames(10)

	app:fill('#team-notes-input-wrap >> role:textbox', "@grace check auth guard")
	app:frames(10)
	app:click("#team-notes-post-btn")
	app:frames(20)

	expect(has_call(app, "multiplayer.post_comment:sh_org_cloud_driver:user_grace:@grace check auth guard")).to_be(true)
	expect(app:has('#team-notes-stream >> "@grace check auth guard"')).to_be(true)

	-- Edit caller's posted note (note_101)
	app:hover("#team-note-note_101")
	app:frames(5)
	app:click("#team-note-edit-note_101")
	app:frames(15)
	app:fill('#team-note-edit-input-note_101 >> role:textbox', "Edited team note")
	app:frames(10)
	app:click("#team-note-save-note_101")
	app:frames(20)
	expect(has_call(app, "multiplayer.edit_comment:sh_org_cloud_driver:note_101:Edited team note")).to_be(true)
	expect(app:has('#team-notes-stream >> "Edited team note"')).to_be(true)
	expect(app:has('#team-note-note_101 >> "· edited"')).to_be(true)

	-- Delete caller's note
	app:hover("#team-note-note_101")
	app:frames(5)
	app:click("#team-note-delete-note_101")
	app:frames(20)
	expect(has_call(app, "multiplayer.delete_comment:sh_org_cloud_driver:note_101")).to_be(true)
	expect(app:has('#team-notes-stream >> "Edited team note"')).to_be(false)
end)

test("multiplayer-m2: Viewer and Frozen sessions display read-only banner and guard composer", function()
	local app = mount_signed_in(true)

	-- Viewer session
	app:click("#shared-row-sh_direct_viewer")
	app:frames(20)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:has('#session-readonly-banner >> "Viewing read-only — post a Team Note or wait for Driver access"')).to_be(true)
	app:fill('#chat-composer >> role:textbox', "Attempted turn")
	app:frames(10)
	expect(app:tree('#chat-composer >> role:button "Send message"')).to_contain("disabled")
	local before_sent = #(app:state("fixture_sent") or {})
	app:key("Return")
	app:frames(10)
	expect(#(app:state("fixture_sent") or {})).to_be(before_sent)

	-- Banner Team Notes button opens notes panel
	app:click('#session-readonly-banner >> role:button "Team Notes"')
	app:frames(20)
	expect(app:has("#team-notes-panel")).to_be(true)

	-- Frozen local session (even when caller has Driver role)
	app:click("#shared-row-sh_frozen_local")
	app:frames(20)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:has('#session-readonly-banner >> "This session is frozen — reading history and Team Notes only"')).to_be(true)
	expect(app:tree('#chat-composer >> role:button "Send message"')).to_contain("disabled")
end)

test("multiplayer-m2: local share UUID host_device_id resolves to device name or falls back to Local", function()
	local app = mount_signed_in(true)
	app:command("multiplayer_stub.seed_uuid_local_shares")
	app:frames(20)

	expect(app:has('#shell-sidebar >> #shared-row-sh_known_uuid >> "Harrison\'s MacBook"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_known_uuid >> "42c3145a-d8ab-4435-bc91-abe6a6ba4947"')).to_be(false)

	expect(app:has('#shell-sidebar >> #shared-row-sh_unknown_uuid >> "Local"')).to_be(true)
	expect(app:has('#shell-sidebar >> #shared-row-sh_unknown_uuid >> "99999999-8888-7777-6666-555555555555"')).to_be(false)

	expect(app:has('#shell-sidebar >> #shared-row-sh_frozen_local >> "grace-mbp"')).to_be(true)
end)

test("multiplayer-m2: chat composer @mention lists Zeron and members and requires @zeron when mentioning people", function()
	local app = mount_signed_in(true)
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)

	app:fill('#chat-composer >> role:textbox', "@")
	app:frames(20)
	expect(app:has("#mention-launcher")).to_be(true)
	expect(app:has('#mention-launcher >> role:tab "People"')).to_be(true)
	expect(app:has('#mention-launcher >> "Zeron"')).to_be(true)
	expect(app:has('#mention-launcher >> "Grace Hopper"')).to_be(true)
	expect(app:has('#mention-launcher >> "Alan Turing"')).to_be(true)

	app:fill('#chat-composer >> role:textbox', "@gra")
	app:frames(15)
	expect(app:has('#mention-launcher >> "Grace Hopper"')).to_be(true)
	expect(app:has('#mention-launcher >> "Alan Turing"')).to_be(false)

	app:key("Enter")
	app:frames(15)
	expect(app:has("#mention-launcher")).to_be(false)

	app:click('#chat-composer >> role:button "Send message"')
	app:frames(20)
	local sent = app:state("fixture_sent") :: { any }
	expect(sent ~= nil and #sent == 1).to_be(true)
	expect(sent[1].text).to_contain("@grace")
	expect(sent[1].human_only).to_be(true)
	expect(sent[1].mentions ~= nil and sent[1].mentions[1] == "user_grace").to_be(true)
	expect(app:tree("#transcript")).never.to_contain("Didn't call @zeron")

	-- Mentioning both a teammate and @zeron calls the agent.
	app:fill('#chat-composer >> role:textbox', "@grace @zeron please check this")
	app:frames(15)
	app:key("Escape")
	app:frames(10)
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(20)
	sent = app:state("fixture_sent") :: { any }
	expect(#sent).to_be(2)
	expect(sent[2].human_only == true).to_be(false)

	-- Plain message without @name calls the agent.
	app:fill('#chat-composer >> role:textbox', "Plain agent message")
	app:frames(15)
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(20)
	sent = app:state("fixture_sent") :: { any }
	expect(#sent).to_be(3)
	expect(sent[3].human_only == true).to_be(false)
end)

test("multiplayer-m2: Team Notes @mention ignores emails and supports keyboard insertion", function()
	local app = mount_signed_in(true)
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	app:click("#titlebar >> #share-team-notes-btn")
	app:frames(20)

	app:fill('#team-notes-input-wrap >> role:textbox', "Email user@example.com")
	app:frames(10)
	expect(app:has("#team-notes-mention-picker")).to_be(false)

	app:fill('#team-notes-input-wrap >> role:textbox', "Please check @gra")
	app:frames(10)
	expect(app:has("#team-notes-mention-picker")).to_be(true)
	expect(app:has("#team-note-mention-user_grace")).to_be(true)
	expect(app:has("#team-note-mention-user_alan")).to_be(false)

	app:key("Enter")
	app:frames(10)
	expect(app:has("#team-notes-mention-picker")).to_be(false)

	app:click("#team-notes-post-btn")
	app:frames(20)
	expect(has_call(app, "multiplayer.post_comment:sh_org_cloud_driver:user_grace:Please check @grace")).to_be(true)
end)
