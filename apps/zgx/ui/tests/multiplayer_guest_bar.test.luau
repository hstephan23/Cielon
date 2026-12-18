--!strict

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

local function showing(app: any, sel: string): boolean
	if not app:has(sel) then
		return false
	end
	local first = string.match(app:tree(sel .. "[1]"), "[^\n]+") or ""
	return string.find(first, " hidden", 1, true) == nil
end

local function message_focused(app: any): boolean
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(" focused", 1, true) then
			return line:find('textbox "Message"', 1, true) ~= nil
		end
	end
	return false
end

test("multiplayer-guest-bar: driver, frozen, and viewer show clean origin bar with context ring only, while owner keeps full controls", function()
	local app = mount_signed_in(true)
	app:set_state("fixture.chats", {
		sh_org_cloud_driver = {
			session = {
				id = "sh_org_cloud_driver",
				state = "ready",
				title = "Org auth refactor",
				device = "cloud-org-1",
				cloud = true,
				shared = true,
				role = "driver",
				frozen = false,
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
				context_tokens = 42000,
				context_window = 200000,
				api_usage = { cost_usd = 1.25 },
			},
			messages = {
				{ id = "m1", role = "assistant", text = "Org cloud reply." },
			},
		},
		sh_direct_viewer = {
			session = {
				id = "sh_direct_viewer",
				state = "ready",
				title = "Billing webhook audit",
				device = "cloud-personal-1",
				cloud = true,
				shared = true,
				role = "viewer",
				frozen = false,
				owner_user_id = "user_alan",
				host_kind = "personal_cloud",
				context_tokens = 30000,
				context_window = 200000,
			},
			messages = {
				{ id = "m2", role = "assistant", text = "Personal cloud reply." },
			},
		},
		sh_frozen_local = {
			session = {
				id = "sh_frozen_local",
				state = "ready",
				title = "Frozen prod trace",
				device = "grace-mbp",
				cloud = false,
				shared = true,
				role = "driver",
				frozen = true,
				owner_user_id = "user_grace",
				host_kind = "local",
			},
			messages = {
				{ id = "m3", role = "assistant", text = "Frozen local reply." },
			},
		},
	})
	app:frames(15)

	-- 1) Driver on Org Cloud: clean origin bar, owner pickers and API usage removed, context ring kept
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(25)
	expect(app:has("#composer-toolbar >> #composer-origin")).to_be(true)
	expect(app:tree("#composer-toolbar >> #composer-origin")).to_contain("From")
	expect(app:text("#composer-origin-owner[1]")).to_be("Grace Hopper")
	expect(app:text("#composer-origin-host[1]")).to_be("Org Cloud")
	expect(app:has("#composer-origin-host-icon >> .origin-host-cloud")).to_be(true)
	expect(app:has('#composer-toolbar >> role:button "Access"')).to_be(false)
	expect(app:has('#composer-toolbar >> role:button "Branch"')).to_be(false)
	expect(app:has('#composer-toolbar >> role:button "Model"')).to_be(false)
	expect(app:has("#composer-toolbar >> #composer-api-usage")).to_be(false)
	expect(showing(app, "#composer-toolbar >> #composer-context")).to_be(true)
	-- Clicking blank room in the guest footer still gives focus to the draft
	app:click('role:textbox "Message"')
	app:key("Escape")
	app:frames(15)
	expect(message_focused(app)).to_be(false)
	app:click("#composer-toolbar")
	app:frames(15)
	expect(message_focused(app)).to_be(true)

	-- 2) Frozen Local share: clean origin bar with laptop icon, no owner pickers, context ring hidden without window
	app:click("#shared-row-sh_frozen_local")
	app:frames(25)
	expect(app:has("#composer-toolbar >> #composer-origin")).to_be(true)
	expect(app:text("#composer-origin-owner[1]")).to_be("Grace Hopper")
	expect(app:text("#composer-origin-host[1]")).to_be("Local")
	expect(app:has("#composer-origin-host-icon >> .origin-host-laptop")).to_be(true)
	expect(app:has('#composer-toolbar >> role:button "Access"')).to_be(false)
	expect(app:has('#composer-toolbar >> role:button "Model"')).to_be(false)
	expect(showing(app, "#composer-toolbar >> #composer-context")).to_be(false)

	-- 3) Read-only Viewer: inline comment composer gets matching origin footer + context ring
	app:click("#shared-row-sh_direct_viewer")
	app:frames(25)
	expect(app:has("#inline-comment-composer")).to_be(true)
	expect(app:has("#inline-comment-toolbar >> #inline-comment-origin")).to_be(true)
	expect(app:tree("#inline-comment-origin")).to_contain("From")
	expect(app:text("#inline-comment-origin-owner[1]")).to_be("Alan Turing")
	expect(app:text("#inline-comment-origin-host[1]")).to_be("Personal Cloud")
	expect(app:has("#inline-comment-origin-host-icon >> .origin-host-cloud")).to_be(true)
	expect(showing(app, "#inline-comment-toolbar >> #inline-comment-context")).to_be(true)

	-- 4) Viewer granted temporary control switches to main composer with guest origin bar (no owner pickers)
	local grant = {
		seq = 1,
		id = "cg_1",
		chat_id = "sh_direct_viewer",
		requester_user_id = "user_ada",
		scope = "one_turn",
		status = "approved",
		expires_at = (os.time() + 900) * 1000,
		max_turns = 1,
		used_turns = 0,
	}
	app:set_state("multiplayer.control_grants", {
		org_id = "org_1",
		chat_id = "sh_direct_viewer",
		grants = { grant },
		active_grant = grant,
		supports_control_grants = true,
		state = "ready",
	})
	app:frames(25)
	expect(app:has("#inline-comment-composer")).to_be(false)
	expect(app:has("#composer-toolbar >> #composer-origin")).to_be(true)
	expect(app:text("#composer-origin-owner[1]")).to_be("Alan Turing")
	expect(app:text("#composer-origin-host[1]")).to_be("Personal Cloud")
	expect(app:has('#composer-toolbar >> role:button "Access"')).to_be(false)
	expect(app:has('#composer-toolbar >> role:button "Model"')).to_be(false)
	expect(showing(app, "#composer-toolbar >> #composer-context")).to_be(true)

	-- 5) Returning to an owned shared chat restores the full owner toolbar cleanly
	app:command("multiplayer_stub.seed_owned_local_share")
	app:frames(20)
	app:click("#shared-row-a1")
	app:frames(25)
	expect(app:has("#composer-toolbar >> #composer-origin")).to_be(false)
	expect(app:has('#composer-toolbar >> role:button "Access"')).to_be(true)
	expect(app:has('#composer-toolbar >> role:button "Model"')).to_be(true)

	-- 6) Returning to a private owned chat also keeps the full owner toolbar cleanly
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(25)
	expect(app:has("#composer-toolbar >> #composer-origin")).to_be(false)
	expect(app:has('#composer-toolbar >> role:button "Access"')).to_be(true)
	expect(app:has('#composer-toolbar >> role:button "Model"')).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("multiplayer-guest-bar: split panes show guest origin footer for unfocused Driver and Viewer chats", function()
	local app = mount_signed_in(true)
	app:set_state("fixture.chats", {
		sh_org_cloud_driver = {
			session = {
				id = "sh_org_cloud_driver",
				state = "ready",
				title = "Org auth refactor",
				device = "cloud-org-1",
				cloud = true,
				shared = true,
				role = "driver",
				frozen = false,
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
				context_tokens = 25000,
				context_window = 100000,
			},
			messages = {
				{ id = "s1", role = "assistant", text = "Split driver." },
			},
		},
		sh_direct_viewer = {
			session = {
				id = "sh_direct_viewer",
				state = "ready",
				title = "Billing webhook audit",
				device = "cloud-personal-1",
				cloud = true,
				shared = true,
				role = "viewer",
				frozen = false,
				owner_user_id = "user_alan",
				host_kind = "personal_cloud",
				context_tokens = 12000,
				context_window = 100000,
			},
			messages = {
				{ id = "s2", role = "assistant", text = "Split viewer." },
			},
		},
	})
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { { kind = "leaf", id = "sh_org_cloud_driver" }, { kind = "leaf", id = "sh_direct_viewer" } } },
	})
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(40)

	-- Focused Driver uses main composer origin bar
	expect(app:text("#chat-composer >> #composer-origin-owner[1]")).to_be("Grace Hopper")
	expect(app:text("#chat-composer >> #composer-origin-host[1]")).to_be("Org Cloud")
	expect(app:has('#chat-composer >> #composer-toolbar >> role:button "Access"')).to_be(false)
	expect(app:has('#chat-composer >> #composer-toolbar >> role:button "Model"')).to_be(false)

	-- Unfocused Viewer split pane renders inline viewer origin bar + context ring
	expect(app:has("#lane-split-sh_direct_viewer >> #inline-comment-origin")).to_be(true)
	expect(app:text("#lane-split-sh_direct_viewer >> #inline-comment-origin-owner[1]")).to_be("Alan Turing")
	expect(app:text("#lane-split-sh_direct_viewer >> #inline-comment-origin-host[1]")).to_be("Personal Cloud")
	expect(showing(app, "#lane-split-sh_direct_viewer >> #inline-comment-context")).to_be(true)

	-- Focus the Viewer pane: unfocused Driver split pane renders lane composer origin bar with no owner pickers
	app:click("#shared-row-sh_direct_viewer")
	app:frames(40)
	expect(app:has("#chat-composer >> #inline-comment-origin")).to_be(true)
	expect(app:text("#chat-composer >> #inline-comment-origin-owner[1]")).to_be("Alan Turing")
	expect(app:has("#lane-split-sh_org_cloud_driver >> #composer-origin")).to_be(true)
	expect(app:text("#lane-split-sh_org_cloud_driver >> #composer-origin-owner[1]")).to_be("Grace Hopper")
	expect(app:text("#lane-split-sh_org_cloud_driver >> #composer-origin-host[1]")).to_be("Org Cloud")
	expect(app:has('#lane-split-sh_org_cloud_driver >> role:button "Access"')).to_be(false)
	expect(app:has('#lane-split-sh_org_cloud_driver >> role:button "Model"')).to_be(false)
	expect(app:error()).to_be_nil()
end)
