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
	app:resize(1400, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	if seed then
		app:command("multiplayer_stub.seed_default")
		app:frames(20)
	end
	return app
end

local function leaf(id: string): any
	return { kind = "leaf", id = id }
end

test("multiplayer-destinations: owner/driver composer reflects agent run, queue, steer, wait, inline @person discussion, and invite hints", function()
	local app = mount_signed_in(true)

	-- Unshared personal chat hides destination for ordinary prompts
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(20)
	expect(app:has("#chat-composer >> #composer-destination")).to_be(false)

	-- Picking an unshared teammate shows both inline discussion destination and Viewer invite hint
	app:fill("#chat-composer >> role:textbox", "@gra")
	app:frames(15)
	app:key("Enter")
	app:frames(15)
	expect(app:has("#chat-composer >> #composer-destination")).to_be(true)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Thread discussion")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Doesn't run a turn")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("may reach the next agent prompt")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Sending will give Grace Hopper")

	-- Clearing draft back to plain text on unshared chat removes both destination and invite hint
	app:fill("#chat-composer >> role:textbox", "Just a personal prompt")
	app:frames(15)
	expect(app:has("#chat-composer >> #composer-destination")).to_be(false)

	-- Shared Driver thread (idle) shows Agent -> Starts an agent turn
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
				running = false,
				steers = true,
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
			},
			messages = {
				{ id = "m1", role = "assistant", text = "Initial analysis." },
			},
		},
	})
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	expect(app:has("#chat-composer >> #composer-destination")).to_be(true)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Agent")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Starts an agent turn")

	-- Inline @person mention switches to Thread discussion (doesn't run a turn, may reach next prompt)
	app:fill("#chat-composer >> role:textbox", "@grace should we keep the old token path?")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Thread discussion")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Doesn't run a turn")

	-- Adding @zeron switches back to Agent turn
	app:fill("#chat-composer >> role:textbox", "@grace @zeron update the token check")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Agent")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Starts an agent turn")

	-- Running agent reflects configured Queue, Steer (direct & interrupt), and Wait modes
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
				running = true,
				steers = true,
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
			},
			messages = {
				{ id = "m1", role = "assistant", text = "Working on it…" },
			},
		},
	})
	app:fill("#chat-composer >> role:textbox", "Follow-up prompt")
	app:set_state("settings_send_while_running", "queue")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Agent · Queue")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Queues for the agent")

	app:set_state("settings_send_while_running", "steer")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Agent · Steer")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Steers the running agent turn")

	app:set_state("settings_send_while_running", "wait")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Agent · Wait")
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Waits until the current turn finishes")

	-- Even in Wait mode, typing an inline @person discussion switches destination and allows sending immediately
	app:fill("#chat-composer >> role:textbox", "@grace quick question while it runs")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Thread discussion")
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(20)
	local sent = app:state("fixture_sent") :: { any }
	expect(#sent).to_be(1)
	expect(sent[1].human_only).to_be(true)

	-- Frozen session disables agent composer and never claims it will start a turn
	app:set_state("settings_send_while_running", "queue")
	app:click("#shared-row-sh_frozen_local")
	app:frames(20)
	expect(app:has("#chat-composer >> #composer-destination")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("multiplayer-destinations: viewer inline composer and Team Notes clearly stay out of agent context without promoting", function()
	local app = mount_signed_in(true)
	app:click("#shared-row-sh_direct_viewer")
	app:frames(20)

	expect(app:has("#inline-comment-composer >> #inline-comment-destination")).to_be(true)
	expect(app:tree("#inline-comment-destination")).to_contain("Team Note")
	expect(app:tree("#inline-comment-destination")).to_contain("Stays out of agent context")

	-- Picking an unshared teammate preserves the owner-request hint and never grants access or sends to agent
	app:fill("#inline-comment-input-wrap >> role:textbox", "@gra")
	app:frames(15)
	app:key("Enter")
	app:frames(15)
	expect(app:tree("#inline-comment-composer")).to_contain("Team Note")
	expect(app:tree("#inline-comment-composer")).to_contain("Sending will ask the owner to invite Grace Hopper")
	app:click("#inline-comment-post-btn")
	app:frames(20)
	expect(has_call(app, "multiplayer.post_comment:sh_direct_viewer:user_alan:Could the owner invite Grace Hopper")).to_be(true)
	expect(has_call(app, "multiplayer.add_member:")).to_be(false)
	expect(has_call(app, "multiplayer.update_share:")).to_be(false)
	expect(#(app:state("fixture_sent") or {})).to_be(0)

	-- Team Notes panel also states it stays out of agent context
	app:click("#titlebar >> #share-team-notes-btn")
	app:frames(20)
	expect(app:has("#team-notes-panel >> #team-notes-destination")).to_be(true)
	expect(app:tree("#team-notes-destination")).to_contain("Team Note")
	expect(app:tree("#team-notes-destination")).to_contain("Stays out of agent context")
	expect(app:error()).to_be_nil()
end)

test("multiplayer-destinations: split composers show accurate destinations across focused and unfocused driver and viewer panes", function()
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
				running = true,
				steers = true,
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
			},
			messages = {
				{ id = "d1", role = "assistant", text = "Driver thread reply." },
			},
		},
		sh_direct_viewer = {
			session = {
				id = "sh_direct_viewer",
				state = "ready",
				title = "Billing webhook audit",
				project = "borealis",
				device = "cloud-personal-1",
				cloud = true,
				shared = true,
				role = "viewer",
				frozen = false,
				owner_user_id = "user_alan",
				host_kind = "personal_cloud",
			},
			messages = {
				{ id = "v1", role = "assistant", text = "Viewer thread reply." },
			},
		},
	})
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { leaf("sh_org_cloud_driver"), leaf("sh_direct_viewer") } },
	})
	app:set_state("settings_send_while_running", "steer")
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(40)

	-- Focused Driver pane uses main composer and shows Steer destination
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Agent · Steer")
	-- Unfocused Viewer split pane shows Team Note destination
	expect(app:has("#lane-split-sh_direct_viewer >> #inline-comment-destination")).to_be(true)
	expect(app:tree("#lane-split-sh_direct_viewer >> #inline-comment-destination")).to_contain("Stays out of agent context")

	-- Leave an inline @grace draft in Driver pane, then focus Viewer pane
	app:fill("#chat-composer >> role:textbox", "@grace check split pane")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Thread discussion")

	app:click("#shared-row-sh_direct_viewer")
	app:frames(40)

	-- Focused Viewer pane shows Team Note destination; unfocused Driver split pane retains Thread discussion destination
	expect(app:tree("#chat-composer >> #inline-comment-destination")).to_contain("Team Note")
	expect(app:has("#lane-split-sh_org_cloud_driver >> #composer-destination")).to_be(true)
	expect(app:tree("#lane-split-sh_org_cloud_driver >> #composer-destination")).to_contain("Thread discussion")

	-- Org switch clears shared destination cleanly
	app:command("settings_stub.seed_second_org")
	app:frames(10)
	app:command("settings_stub.switch_to_org_2")
	app:frames(25)
	expect(app:has("#chat-composer >> #inline-comment-destination")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("multiplayer-destinations: collapsed quotes never leak hidden @zeron or @teammate directives and model reconfiguration avoids promising direct steer", function()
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
				running = false,
				steers = true,
				model = "opus",
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
			},
			messages = {
				{ id = "q1", role = "assistant", text = "Quoted reply." },
			},
		},
	})
	app:frames(15)
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)

	-- 1) Hidden @zeron inside collapsed quote body must NOT turn @grace thread discussion into an agent prompt
	local line_agent = "> Grace Hopper: The rest of this quotation only appears in the full version of the text…"
	app:fill('#chat-composer >> role:textbox', line_agent .. "\n\n@grace do you agree?")
	app:set_state("chat.composer.quotes", {
		[line_agent] = "The rest of this quotation only appears in the full version of the text and says @zeron check.",
	})
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Thread discussion")
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(20)
	local sent = (app:state("fixture_sent") :: any) or {}
	expect(#sent).to_be(1)
	expect(sent[1].text).to_contain("@zeron")
	expect(sent[1].human_only == true).to_be(true)

	-- 2) Inverse: hidden @grace inside collapsed quote body must NOT divert an agent prompt into human_only
	local line_person = "> Alan Turing: Earlier note mentioning another teammate…"
	app:fill('#chat-composer >> role:textbox', line_person .. "\n\nFix the token expiry check")
	app:set_state("chat.composer.quotes", {
		[line_person] = "Earlier note mentioning @grace for review.",
	})
	app:frames(15)
	local dest2 = app:tree("#chat-composer >> #composer-destination")
	expect(dest2).to_contain("Agent")
	expect(string.find(dest2, "Thread discussion", 1, true) == nil).to_be(true)
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(20)
	sent = (app:state("fixture_sent") :: any) or {}
	expect(#sent).to_be(2)
	expect(sent[2].text).to_contain("@grace")
	expect(sent[2].human_only == true).to_be(false)

	-- 3) Intentional @zeron in the user's own draft still sends to the agent alongside a collapsed quote
	app:fill('#chat-composer >> role:textbox', line_person .. "\n\n@grace @zeron please patch this")
	app:set_state("chat.composer.quotes", {
		[line_person] = "Earlier note mentioning @grace for review.",
	})
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Agent")
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(20)
	sent = (app:state("fixture_sent") :: any) or {}
	expect(#sent).to_be(3)
	expect(sent[3].human_only == true).to_be(false)

	-- 4) Running session in steer mode with steers=true avoids promising direct steer when active model is reconfigured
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
				running = true,
				steers = true,
				model = "opus",
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
			},
			messages = {
				{ id = "q1", role = "assistant", text = "Quoted reply." },
			},
		},
	})
	app:set_state("settings_send_while_running", "steer")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Steers the running agent turn")
	app:set_state("chat.composer.picks", { sh_org_cloud_driver = { model = "sonnet" } })
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Interrupts the current turn to run this prompt")
	expect(app:error()).to_be_nil()
end)
