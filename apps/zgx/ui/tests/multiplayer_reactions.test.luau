--!strict

local function wait(app: any, n: number?)
	app:frames((n or 4) * 3)
end

local function leaf(id: string): any
	return { kind = "leaf", id = id }
end

local function stub_reactions(app: any, chat_id: string): { any }
	local map = (app:state("multiplayer_stub_reactions") :: any) or {}
	return map[chat_id] or {}
end

local function set_stub_reactions(app: any, chat_id: string, list: { any })
	local map = table.clone((app:state("multiplayer_stub_reactions") :: any) or {})
	map[chat_id] = list
	app:set_state("multiplayer_stub_reactions", map)
	wait(app, 5)
end

local function stub_sent(app: any): { any }
	return (app:state("fixture_sent") :: any) or {}
end

local function boot(w: number?, h: number?): any
	local app = mount("shell_fixture.luau")
	app:resize(w or 1280, h or 820)
	app:command("settings_stub.sign_in")
	app:command("multiplayer_stub.seed_default")
	wait(app, 6)
	return app
end

local function seed_chat(app: any, chat_id: string, session: any, messages: { any })
	local cur = table.clone((app:state("fixture.chats") :: any) or {})
	cur[chat_id] = {
		session = session,
		messages = messages,
	}
	app:set_state("fixture.chats", cur)
	wait(app, 5)
end

test("multiplayer-reactions: add, toggle, multi-participant grouping, reconnect/edit preservation, and zero agent sends", function()
	local app = boot(1400, 860)
	local sess = {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "driver",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	seed_chat(app, "sh_org_cloud_driver", sess, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Shipped JWT rotation fix", copy = "Shipped JWT rotation fix", at = "10:01 AM" },
		{ id = "m2", role = "user", author_name = "Grace Hopper", text = "Looks clean!", copy = "Looks clean!", at = "10:02 AM" },
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- Hover m1, open reaction picker, and react with thumbs up
	app:hover('~"Shipped JWT rotation fix"')
	wait(app, 4)
	expect(app:has("#message-react-m1")).to_be(true)
	app:click("#message-react-m1")
	wait(app, 4)
	expect(app:has("#reaction-picker-m1")).to_be(true)
	app:click("#reaction-pick-m1-thumbs_up")
	wait(app, 6)

	expect(app:has("#reaction-picker-m1")).to_be(false)
	expect(app:has("#reaction-pill-m1-thumbs_up")).to_be(true)
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("1")
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("Ada Lovelace")
	expect(#stub_sent(app)).to_be(0)

	local raw_after_add = stub_reactions(app, "sh_org_cloud_driver")
	expect(#raw_after_add).to_be(1)
	expect(raw_after_add[1].user_id).to_be("user_ada")
	expect(raw_after_add[1].emoji).to_be("👍")

	-- Remote teammate reacts with same emoji + simulate reconnect duplicate entry for Ada -> grouped count is 2 (no duplicate!)
	local with_grace = table.clone(raw_after_add)
	table.insert(with_grace, {
		seq = 201,
		rev_seq = 201,
		chat_id = "sh_org_cloud_driver",
		message_id = "m1",
		user_id = "user_grace",
		emoji = "👍",
		created_at = "2026-04-12T10:03:00Z",
	})
	table.insert(with_grace, {
		seq = 202,
		rev_seq = 202,
		chat_id = "sh_org_cloud_driver",
		message_id = "m1",
		user_id = "user_ada",
		emoji = "👍",
		created_at = "2026-04-12T10:03:01Z",
	})
	set_stub_reactions(app, "sh_org_cloud_driver", with_grace)
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("2")
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("Ada Lovelace")
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("Grace Hopper")

	-- Normalize stub list to unique (user_id, emoji) then toggle Ada's reaction off -> count drops to 1 (Grace remains)
	set_stub_reactions(app, "sh_org_cloud_driver", {
		raw_after_add[1],
		{
			seq = 201,
			rev_seq = 201,
			chat_id = "sh_org_cloud_driver",
			message_id = "m1",
			user_id = "user_grace",
			emoji = "👍",
			created_at = "2026-04-12T10:03:00Z",
		},
	})
	app:click("#reaction-pill-m1-thumbs_up")
	wait(app, 6)
	expect(app:has("#reaction-pill-m1-thumbs_up")).to_be(true)
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("1")
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("Grace Hopper")

	-- Click pill again -> re-adds Ada's reaction cleanly (count returns to 2)
	app:click("#reaction-pill-m1-thumbs_up")
	wait(app, 6)
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("2")
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("Ada Lovelace")

	-- Add a second reaction via the "+" button on the reaction bar
	expect(app:has("#reaction-add-more-m1")).to_be(true)
	app:click("#reaction-add-more-m1")
	wait(app, 4)
	app:click("#reaction-pick-m1-rocket")
	wait(app, 6)
	expect(app:has("#reaction-pill-m1-rocket")).to_be(true)
	expect(app:tree("#reaction-pill-m1-rocket")).to_contain("1")

	-- Posting and editing a Team Note on m1 preserves all reactions without loss or duplication
	app:click("#titlebar >> #share-team-notes-btn")
	wait(app, 6)
	app:fill("#team-notes-input-wrap >> role:textbox", "Nice rollout")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)
	expect(app:has("#reaction-pill-m1-thumbs_up")).to_be(true)
	expect(app:tree("#reaction-pill-m1-thumbs_up")).to_contain("2")
	expect(app:has("#reaction-pill-m1-rocket")).to_be(true)
	expect(#stub_sent(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-reactions: viewer reacts freely, frozen threads stay read-only, unshared chats omit controls, org switch clears", function()
	local app = boot(1400, 860)
	-- 1) Viewer can react on non-frozen shared thread without sending agent messages
	seed_chat(app, "sh_direct_viewer", {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Billing webhook audit",
		project = "borealis",
		device = "grace-mbp",
		branch = "main",
		cloud = false,
		shared = true,
		role = "viewer",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "local",
	}, {
		{ id = "v1", role = "assistant", model = "Claude", text = "Verified webhook idempotency", copy = "Verified webhook idempotency", at = "11:00 AM" },
	})
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	app:hover('~"Verified webhook idempotency"')
	wait(app, 4)
	expect(app:has("#message-react-v1")).to_be(true)
	app:click("#message-react-v1")
	wait(app, 4)
	app:click("#reaction-pick-v1-tada")
	wait(app, 6)
	expect(app:has("#reaction-pill-v1-tada")).to_be(true)
	expect(app:tree("#reaction-pill-v1-tada")).to_contain("1")
	expect(#stub_sent(app)).to_be(0)

	-- 2) Frozen thread displays existing reactions read-only and hides add-reaction controls
	seed_chat(app, "sh_frozen_local", {
		id = "sh_frozen_local",
		state = "ready",
		title = "Frozen prod trace",
		project = "atlas",
		device = "grace-mbp",
		branch = "hotfix/lock",
		cloud = false,
		shared = true,
		role = "driver",
		frozen = true,
		owner_user_id = "user_grace",
		host_kind = "local",
	}, {
		{ id = "f1", role = "assistant", model = "Claude", text = "Captured deadlock backtrace", copy = "Captured deadlock backtrace", at = "09:10 AM" },
	})
	set_stub_reactions(app, "sh_frozen_local", {
		{
			seq = 1,
			rev_seq = 1,
			chat_id = "sh_frozen_local",
			message_id = "f1",
			user_id = "user_grace",
			emoji = "👀",
			created_at = "2026-04-12T09:11:00Z",
		},
	})
	app:click("#shared-row-sh_frozen_local")
	wait(app, 6)
	expect(app:has("#reaction-pill-f1-eyes")).to_be(true)
	expect(app:has("#reaction-add-more-f1")).to_be(false)
	app:hover('~"Captured deadlock backtrace"')
	wait(app, 4)
	expect(app:has("#message-react-f1")).to_be(false)

	-- 3) Unshared private chat has NO reaction controls
	seed_chat(app, "a2", {
		id = "a2",
		state = "ready",
		title = "Write the docs",
		project = "atlas",
		device = "mac",
		branch = "docs",
		cloud = false,
		shared = false,
	}, {
		{ id = "p1", role = "assistant", model = "Claude", text = "Private local answer", copy = "Private local answer", at = "12:00 PM" },
	})
	app:click('~"Write the docs"')
	wait(app, 6)
	app:hover('~"Private local answer"')
	wait(app, 4)
	expect(app:has("#message-react-p1")).to_be(false)

	-- 4) Org switch clears open picker and stale org reactions
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	app:hover('~"Verified webhook idempotency"')
	wait(app, 4)
	app:click("#message-react-v1")
	wait(app, 4)
	expect(app:has("#reaction-picker-v1")).to_be(true)
	app:command("settings_stub.switch_to_org_2")
	wait(app, 6)
	expect(app:has("#reaction-picker-v1")).to_be(false)
	expect(app:has("#reaction-pill-v1-tada")).to_be(false)
	expect(#stub_sent(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-reactions: split panes render and toggle reactions cleanly without agent turns", function()
	local app = boot(1400, 860)
	seed_chat(app, "sh_org_cloud_driver", {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "driver",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, {
		{ id = "sd1", role = "assistant", model = "Claude", text = "Driver pane turn", copy = "Driver pane turn", at = "10:00 AM" },
	})
	seed_chat(app, "sh_direct_viewer", {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Billing webhook audit",
		project = "borealis",
		device = "grace-mbp",
		branch = "main",
		cloud = false,
		shared = true,
		role = "viewer",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "local",
	}, {
		{ id = "sv1", role = "assistant", model = "Claude", text = "Viewer pane turn", copy = "Viewer pane turn", at = "10:01 AM" },
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { leaf("sh_org_cloud_driver"), leaf("sh_direct_viewer") } },
	})
	wait(app, 6)

	app:hover('#lane-split-sh_org_cloud_driver >> ~"Driver pane turn"')
	wait(app, 4)
	expect(app:has("#lane-split-sh_org_cloud_driver >> #message-react-sd1")).to_be(true)
	app:click("#lane-split-sh_org_cloud_driver >> #message-react-sd1")
	wait(app, 4)
	app:click("#lane-split-sh_org_cloud_driver >> #reaction-pick-sd1-check")
	wait(app, 6)
	expect(app:has("#lane-split-sh_org_cloud_driver >> #reaction-pill-sd1-check")).to_be(true)
	expect(app:tree("#lane-split-sh_org_cloud_driver >> #reaction-pill-sd1-check")).to_contain("1")

	-- Toggle off in split pane
	app:click("#lane-split-sh_org_cloud_driver >> #reaction-pill-sd1-check")
	wait(app, 6)
	expect(app:has("#lane-split-sh_org_cloud_driver >> #reaction-pill-sd1-check")).to_be(false)
	expect(#stub_sent(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)
