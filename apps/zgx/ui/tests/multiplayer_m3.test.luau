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
	app:command("settings_stub.sign_in")
	app:frames(20)
	if seed then
		app:command("multiplayer_stub.seed_default")
		app:frames(20)
	end
	return app
end

test("multiplayer-m3: shared user messages show author attribution pill and omit when nil or sender is set", function()
	local app = mount_signed_in(true)
	app:set_state("fixture.chats", {
		sh_org_cloud_driver = {
			session = {
				id = "sh_org_cloud_driver",
				state = "ready",
				title = "Org auth refactor",
				project = "atlas",
				device = "cloud-org-1",
				cloud = true,
				shared = true,
				role = "driver",
				frozen = false,
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
			},
			messages = {
				{
					id = "u_grace",
					role = "user",
					text = "Let's inspect the session doc",
					author_user_id = "user_grace",
					author_name = "Grace Hopper",
				},
				{
					id = "a_reply",
					role = "assistant",
					text = "Inspecting now.",
					blocks = { { id = "b1", kind = "text", text = "Inspecting now." } },
				},
				{
					id = "u_legacy",
					role = "user",
					text = "Unattributed prompt",
				},
				{
					id = "u_sender",
					role = "user",
					text = "Forwarded side prompt",
					sender = { chat = "side_1", title = "Helper" },
					author_user_id = "user_grace",
					author_name = "Grace Hopper",
				},
			},
		},
		a1 = {
			session = {
				id = "a1",
				state = "ready",
				title = "Fix the build",
				project = "atlas",
				device = "mac",
				cloud = false,
			},
			messages = {
				{
					id = "u_personal",
					role = "user",
					text = "Personal prompt",
				},
			},
		},
	})
	app:frames(15)

	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(25)

	expect(app:count("#transcript >> .message-author")).to_be(1)
	expect(app:has('#transcript >> .message-author >> "Grace Hopper"')).to_be(true)
	expect(app:has('#transcript >> "Message from"')).to_be(true)
	expect(app:has('#transcript >> "Unattributed prompt"')).to_be(true)

	-- Switch to unshared personal session -> no author pill and no Fork button
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(25)
	expect(app:has("#transcript >> .message-author")).to_be(false)
	expect(app:has("#titlebar >> #share-fork-btn")).to_be(false)
	expect(app:has("#session-readonly-banner")).to_be(false)
end)

test("multiplayer-m3: Fork button appears in viewer banner and share controls and submits Local and Cloud forks", function()
	local app = mount_signed_in(true)

	-- Driver session exposes Fork inside the Share popover (not cluttering the idle titlebar)
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	expect(app:has("#titlebar >> #share-fork-btn")).to_be(false)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	expect(app:has("#share-fork-btn")).to_be(true)
	app:key("Escape")
	app:frames(10)
	expect(app:has("#session-readonly-banner")).to_be(false)

	-- Viewer session shows Fork in readonly banner and inside the Share popover
	app:click("#shared-row-sh_direct_viewer")
	app:frames(20)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:has('#session-readonly-banner >> role:button "Fork"')).to_be(true)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	expect(app:has("#share-fork-btn")).to_be(true)
	app:key("Escape")
	app:frames(10)

	-- Open Fork modal from viewer readonly banner
	app:click('#session-readonly-banner >> role:button "Fork"')
	app:frames(20)
	expect(app:has('role:dialog "Fork session"')).to_be(true)
	expect(app:has("#fork-target-segmented")).to_be(true)
	expect(app:has("#fork-space-field")).to_be(true)
	expect(app:has("#fork-local-branch-field")).to_be(true)
	expect(app:has("#fork-worktree-toggle")).to_be(true)

	-- Switch to Cloud target -> Cloud fields appear, local fields unmount
	app:click('#fork-target-segmented >> role:radio "Cloud"')
	app:frames(15)
	expect(app:has("#fork-cloud-repo-field")).to_be(true)
	expect(app:has("#fork-cloud-branch-field")).to_be(true)
	expect(app:has("#fork-local-fields")).to_be(false)

	-- Failing fork keeps modal open and shows inline error callout
	app:command("multiplayer_stub.fork_fail_next")
	app:fill('#fork-cloud-repo-field >> role:textbox', "https://github.com/acme/billing")
	app:fill('#fork-cloud-branch-field >> role:textbox', "audit-fix")
	app:frames(10)
	app:click('role:dialog "Fork session" >> role:button "Fork session"')
	app:frames(15)
	expect(app:has('role:dialog "Fork session"')).to_be(true)
	expect(app:has('#fork-modal-error >> "Blocked by organization policy"')).to_be(true)

	-- Switch back to Local project, configure branch + worktree + title, verify busy state, and submit
	app:click('#fork-target-segmented >> role:radio "Local project"')
	app:frames(15)
	expect(app:has("#fork-local-fields")).to_be(true)
	app:fill('#fork-local-branch-field >> role:textbox', "feat/my-fork")
	app:click('#fork-worktree-toggle >> role:switch')
	app:fill('#fork-title-field >> role:textbox', "Billing local fork")
	app:frames(10)

	app:command("multiplayer_stub.hold_fork")
	app:click('role:dialog "Fork session" >> role:button "Fork session"')
	app:frames(10)
	expect(app:has("#fork-modal-busy")).to_be(true)

	app:command("multiplayer_stub.finish_fork")
	app:wait('"never shown"', { timeout_ms = 250 })
	app:frames(10)
	expect(app:state("screens/chat/fork_modal.luau::chat_fork_modal_open")).to_be(false)
	expect(app:tree('role:dialog "Fork session"')).to_contain("hidden")
	expect(has_call(app, "multiplayer.fork_chat:sh_direct_viewer:local:borealis:feat/my-fork:true")).to_be(true)
	expect(app:state("shell_route_path")).to_be("/session/fork_1")
	expect(app:has("#session-readonly-banner")).to_be(false)

	-- Open shared Driver session again and fork to Cloud via Share popover Fork action
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	app:click("#share-fork-btn")
	app:frames(20)
	expect(app:state("screens/chat/fork_modal.luau::chat_fork_modal_open")).to_be(true)
	expect(string.find(app:tree('role:dialog "Fork session"'), "hidden", 1, true) == nil).to_be(true)
	app:click('#fork-target-segmented >> role:radio "Cloud"')
	app:frames(15)
	app:fill('#fork-cloud-repo-field >> role:textbox', "https://github.com/zeronsh/atlas")
	app:fill('#fork-cloud-branch-field >> role:textbox', "main")
	app:frames(10)
	app:click('role:dialog "Fork session" >> role:button "Fork session"')
	app:wait('"never shown"', { timeout_ms = 250 })
	app:frames(10)
	expect(app:state("screens/chat/fork_modal.luau::chat_fork_modal_open")).to_be(false)
	expect(app:tree('role:dialog "Fork session"')).to_contain("hidden")
	expect(has_call(app, "multiplayer.fork_chat:sh_org_cloud_driver:cloud:https://github.com/zeronsh/atlas:main")).to_be(true)
	expect(app:state("shell_route_path")).to_be("/session/fork_2")
end)

test("multiplayer-m3: Frozen session banner also exposes Fork trigger", function()
	local app = mount_signed_in(true)
	app:click("#shared-row-sh_frozen_local")
	app:frames(20)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:has('#session-readonly-banner >> role:button "Fork"')).to_be(true)
	app:click('#session-readonly-banner >> role:button "Fork"')
	app:frames(20)
	expect(app:has('role:dialog "Fork session"')).to_be(true)
end)
