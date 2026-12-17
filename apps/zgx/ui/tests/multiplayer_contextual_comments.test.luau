--!strict

local function wait(app: any, n: number?)
	app:frames((n or 4) * 3)
end

local function leaf(id: string): any
	return { kind = "leaf", id = id }
end

local function stub_comments(app: any, chat_id: string): { any }
	local map = (app:state("multiplayer_stub_comments") :: any) or {}
	return map[chat_id] or {}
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

local function find_comment(list: { any }, body: string): any?
	for _, c in list do
		if c.body == body then
			return c
		end
	end
	return nil
end

test("multiplayer-comments: owner/driver selects an earlier message, keeps target across newer replies, clears on post or cancel, and preserves agent draft", function()
	local app = boot()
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
	local msgs = {
		{ id = "m1", role = "user", author_name = "Grace Hopper", text = "Earlier architecture decision about token rotation", copy = "Earlier architecture decision about token rotation", at = "10:01 AM" },
		{ id = "m2", role = "assistant", model = "Claude", text = "Implemented short-lived JWT rotation with refresh guard", copy = "Implemented short-lived JWT rotation with refresh guard", at = "10:02 AM" },
		{ id = "m3", role = "user", author_name = "Alan Turing", text = "Latest status update after tests passed", copy = "Latest status update after tests passed", at = "10:03 AM" },
	}
	seed_chat(app, "sh_org_cloud_driver", sess, msgs)

	app:click('#shared-row-sh_org_cloud_driver')
	wait(app, 6)

	-- Write an unsent agent draft first; contextual commenting must never touch it
	app:fill('#chat-composer >> role:textbox', "Keep my unsent agent draft")
	wait(app, 3)

	-- Hover earlier message m1 and click Comment on message
	app:hover('~"Earlier architecture decision"')
	wait(app, 4)
	expect(app:has("#message-comment-m1")).to_be(true)
	app:click("#message-comment-m1")
	wait(app, 6)

	-- Opens Team Notes panel with cancellable quote target; preserves agent draft and sends nothing to agent
	expect(app:has("#team-notes-panel")).to_be(true)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("Replying to Grace Hopper")
	expect(app:tree("#team-notes-reply-target")).to_contain("Earlier architecture decision about token rotation")
	expect(app:tree('#chat-composer >> role:textbox')).to_contain("Keep my unsent agent draft")
	expect(#stub_sent(app)).to_be(0)

	-- Incoming newer reply arrives while drafting note: quote target must stay pinned to m1
	local with_newer = table.clone(msgs)
	table.insert(with_newer, {
		id = "m4",
		role = "assistant",
		model = "Claude",
		text = "Brand new follow-up reply",
		copy = "Brand new follow-up reply",
		at = "10:04 AM",
	})
	seed_chat(app, "sh_org_cloud_driver", sess, with_newer)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("Replying to Grace Hopper")

	-- Post note and verify stable reply_to_message_id == "m1" (not m4)
	app:fill('#team-notes-input-wrap >> role:textbox', "Double-check revocation window here")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)

	local posted = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Double-check revocation window here")
	expect(posted ~= nil).to_be(true)
	expect(posted.reply_to_message_id).to_be("m1")
	-- Target clears after successful post; agent draft still untouched
	expect(app:has("#team-notes-reply-target")).to_be(false)
	expect(app:tree('#chat-composer >> role:textbox')).to_contain("Keep my unsent agent draft")
	expect(#stub_sent(app)).to_be(0)
	-- Rendered inline in transcript and shows anchor chip in Team Notes
	expect(app:has(`#thread-comment-{posted.id}`)).to_be(true)
	expect(app:has(`#team-note-anchor-{posted.id}`)).to_be(true)
	expect(app:tree(`#team-note-anchor-{posted.id}`)).to_contain("Grace Hopper")

	-- Selecting m2 then clearing target via clear button cancels quote cleanly
	app:hover('~"Implemented short-lived JWT"')
	wait(app, 4)
	app:click("#message-comment-m2")
	wait(app, 5)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("Replying to Claude")
	app:click("#team-notes-reply-clear")
	wait(app, 4)
	expect(app:has("#team-notes-reply-target")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-comments: error preserves draft and target, scope switch clears target, and frozen threads still allow commenting", function()
	local app = boot()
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
		{ id = "m1", role = "user", author_name = "Grace Hopper", text = "Original rollout checklist", copy = "Original rollout checklist", at = "10:01 AM" },
		{ id = "m2", role = "assistant", model = "Claude", text = "Completed step 1", copy = "Completed step 1", at = "10:02 AM" },
	})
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
		{ id = "f1", role = "user", author_name = "Grace Hopper", text = "Stack trace from incident", copy = "Stack trace from incident", at = "09:10 AM" },
		{ id = "f2", role = "assistant", model = "Claude", text = "Root cause was lock ordering", copy = "Root cause was lock ordering", at = "09:11 AM" },
	})

	app:click('#shared-row-sh_org_cloud_driver')
	wait(app, 6)
	app:hover('~"Original rollout checklist"')
	wait(app, 4)
	app:click("#message-comment-m1")
	wait(app, 5)
	expect(app:has("#team-notes-reply-target")).to_be(true)

	-- Hold and fail post_comment: draft AND target must both survive
	app:fill('#team-notes-input-wrap >> role:textbox', "Retryable feedback")
	wait(app, 3)
	app:command("multiplayer_stub.hold_next_op")
	app:click("#team-notes-post-btn")
	wait(app, 3)
	app:command("multiplayer_stub.fail_held_ops")
	wait(app, 5)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("Original rollout checklist")
	expect(app:tree('#team-notes-input-wrap >> role:textbox')).to_contain("Retryable feedback")

	-- Retry succeeds and clears target + draft while keeping m1 anchor
	app:click("#team-notes-post-btn")
	wait(app, 6)
	local retried = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Retryable feedback")
	expect(retried ~= nil).to_be(true)
	expect(retried.reply_to_message_id).to_be("m1")
	expect(app:has("#team-notes-reply-target")).to_be(false)

	-- Select m2, then switch to sh_frozen_local -> target clears on session switch
	app:hover('~"Completed step 1"')
	wait(app, 4)
	app:click("#message-comment-m2")
	wait(app, 4)
	expect(app:has("#team-notes-reply-target")).to_be(true)

	app:click('#shared-row-sh_frozen_local')
	wait(app, 6)
	expect(app:has("#team-notes-reply-target")).to_be(false)

	-- Frozen session still supports message-anchored Team Notes without enabling agent sends
	app:hover('~"Stack trace from incident"')
	wait(app, 4)
	expect(app:has("#message-comment-f1")).to_be(true)
	app:click("#message-comment-f1")
	wait(app, 5)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("Stack trace from incident")
	app:fill('#team-notes-input-wrap >> role:textbox', "Postmortem note on trace")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)
	local frozen_note = find_comment(stub_comments(app, "sh_frozen_local"), "Postmortem note on trace")
	expect(frozen_note ~= nil).to_be(true)
	expect(frozen_note.reply_to_message_id).to_be("f1")
	expect(#stub_sent(app)).to_be(0)

	-- Select f2 then switch org -> target clears immediately
	app:hover('~"Root cause was lock ordering"')
	wait(app, 4)
	app:click("#message-comment-f2")
	wait(app, 4)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	app:command("settings_stub.switch_to_org_2")
	wait(app, 6)
	expect(app:has("#team-notes-reply-target")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-comments: viewer inline composer, split panes, Review in composer, and role promotion behave safely", function()
	local app = boot(1400, 860)
	local viewer_sess = {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Billing webhook audit",
		project = "borealis",
		device = "cloud-personal-1",
		branch = "main",
		cloud = true,
		shared = true,
		role = "viewer",
		frozen = false,
		owner_user_id = "user_alan",
		host_kind = "personal_cloud",
	}
	local viewer_msgs = {
		{ id = "v1", role = "user", author_name = "Alan Turing", text = "Webhook signature verification step", copy = "Webhook signature verification step", at = "11:00 AM" },
		{ id = "v2", role = "assistant", model = "Claude", text = "Checked HMAC constant-time compare", copy = "Checked HMAC constant-time compare", at = "11:01 AM" },
	}
	seed_chat(app, "sh_direct_viewer", viewer_sess, viewer_msgs)

	app:click('#shared-row-sh_direct_viewer')
	wait(app, 6)
	expect(app:has("#inline-comment-composer")).to_be(true)

	-- Viewer hovers earlier message v1 and clicks Comment: targets inline composer without opening Team Notes or promoting
	app:hover('~"Webhook signature verification"')
	wait(app, 4)
	expect(app:has("#message-comment-v1")).to_be(true)
	app:click("#message-comment-v1")
	wait(app, 5)
	expect(app:has("#inline-comment-reply-target")).to_be(true)
	expect(app:tree("#inline-comment-reply-target")).to_contain("Replying to Alan Turing")
	expect(app:has("#team-notes-panel")).to_be(false)

	-- Newer message v3 arrives -> inline target remains pinned to v1
	local viewer_msgs_next = table.clone(viewer_msgs)
	table.insert(viewer_msgs_next, { id = "v3", role = "assistant", model = "Claude", text = "Added webhook replay test", copy = "Added webhook replay test", at = "11:02 AM" })
	seed_chat(app, "sh_direct_viewer", viewer_sess, viewer_msgs_next)
	expect(app:has("#inline-comment-reply-target")).to_be(true)

	app:fill('#inline-comment-input-wrap >> role:textbox', "Verify timestamp skew window")
	wait(app, 3)
	app:click("#inline-comment-post-btn")
	wait(app, 6)
	local v_note = find_comment(stub_comments(app, "sh_direct_viewer"), "Verify timestamp skew window")
	expect(v_note ~= nil).to_be(true)
	expect(v_note.reply_to_message_id).to_be("v1")
	expect(app:has("#inline-comment-reply-target")).to_be(false)
	expect(#stub_sent(app)).to_be(0)

	-- Selecting v2 and drafting a viewer comment, then getting promoted to Driver must NOT auto-send any prompt
	app:hover('~"Checked HMAC constant-time"')
	wait(app, 4)
	app:click("#message-comment-v2")
	wait(app, 4)
	app:fill('#inline-comment-input-wrap >> role:textbox', "Unfinished viewer note")
	wait(app, 3)
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local promoted = table.clone(shares.sh_direct_viewer)
	promoted.role = "driver"
	shares.sh_direct_viewer = promoted
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.set_shares_state")
	wait(app, 6)
	expect(#stub_sent(app)).to_be(0)
	expect(app:has("#inline-comment-composer")).to_be(false)

	-- Demote back to viewer for split-pane test
	promoted = table.clone(shares.sh_direct_viewer)
	promoted.role = "viewer"
	shares.sh_direct_viewer = promoted
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.set_shares_state")
	wait(app, 5)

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
		{ id = "d1", role = "user", author_name = "Grace Hopper", text = "Driver split pane message", copy = "Driver split pane message", at = "10:00 AM" },
	})

	-- Split view: focused driver pane + unfocused viewer pane
	app:click('#shared-row-sh_org_cloud_driver')
	wait(app, 5)
	app:fill('#chat-composer >> role:textbox', "Driver unsent split draft")
	wait(app, 3)
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { leaf("sh_org_cloud_driver"), leaf("sh_direct_viewer") } },
	})
	wait(app, 6)

	-- Comment on an earlier message in the unfocused viewer pane
	app:hover('#lane-split-sh_direct_viewer >> ~"Webhook signature verification"')
	wait(app, 4)
	expect(app:has("#lane-split-sh_direct_viewer >> #message-comment-v1")).to_be(true)
	app:click("#lane-split-sh_direct_viewer >> #message-comment-v1")
	wait(app, 5)
	-- Clicking in the viewer pane focuses that split pane with its inline reply target
	expect(app:has("#chat-composer >> #inline-comment-reply-target")).to_be(true)
	expect(app:tree("#chat-composer >> #inline-comment-reply-target")).to_contain("Replying to Alan Turing")
	-- The driver pane retains its unsent draft untouched
	expect(app:tree("#lane-split-sh_org_cloud_driver >> role:textbox")).to_contain("Driver unsent split draft")
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 5)
	expect(app:tree('#chat-composer >> role:textbox')).to_contain("Driver unsent split draft")

	-- Close split and verify Review in composer preserves existing owner draft on a1
	app:set_state("inset_split_trees", {})
	wait(app, 5)
	app:command("multiplayer_stub.seed_owned_local_share")
	seed_chat(app, "a1", {
		id = "a1",
		state = "ready",
		title = "Fix the build",
		project = "atlas",
		device = "mac",
		branch = "fix/build",
		cloud = false,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_ada",
		host_kind = "local",
	}, {
		{ id = "a1-m1", role = "user", text = "First build error", copy = "First build error", at = "08:00 AM" },
		{ id = "a1-m2", role = "assistant", model = "Claude", text = "Proposed patch ready", copy = "Proposed patch ready", at = "08:01 AM" },
	})
	app:click('#shared-row-a1')
	wait(app, 6)
	app:fill('#chat-composer >> role:textbox', "Existing owner draft")
	wait(app, 3)
	app:hover("#thread-comment-suggestion")
	wait(app, 4)
	app:click("#thread-review-suggestion")
	wait(app, 5)
	local draft_now = app:tree('#chat-composer >> role:textbox')
	expect(draft_now).to_contain("Existing owner draft")
	expect(draft_now).to_contain("@cielon Suggestion from Grace Hopper")
	expect(draft_now).to_contain("Please run the tests")
	expect(#stub_sent(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-comments: anchored notes for unloaded messages are never silently relocated to the latest message", function()
	local app = boot()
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
	-- Load only newer messages m2, m3 (older m_old_1 is not loaded yet)
	seed_chat(app, "sh_org_cloud_driver", sess, {
		{ id = "m2", role = "user", author_name = "Alan Turing", text = "Newer follow-up message", copy = "Newer follow-up message", at = "10:02 AM" },
		{ id = "m3", role = "assistant", model = "Claude", text = "Latest unrelated reply", copy = "Latest unrelated reply", at = "10:03 AM" },
	})

	local comments = table.clone((app:state("multiplayer_stub_comments") :: any) or {})
	comments.sh_org_cloud_driver = {
		{
			seq = 1,
			id = "note_unloaded",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Anchored to an earlier unloaded turn",
			reply_to_message_id = "m_old_1",
			mentions = {},
			created_at = os.time() - 60,
		},
		{
			seq = 2,
			id = "note_general",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_alan",
			body = "Unanchored general team note",
			reply_to_message_id = nil,
			mentions = {},
			created_at = os.time() - 30,
		},
	}
	app:set_state("multiplayer_stub_comments", comments)
	app:command("multiplayer_stub.set_comments_state")
	wait(app, 4)

	app:click('#shared-row-sh_org_cloud_driver')
	wait(app, 6)

	-- Unanchored general note renders in transcript, while anchored note for unloaded m_old_1 is NOT silently relocated to m3
	expect(app:has("#transcript >> #thread-comment-note_general")).to_be(true)
	expect(app:has("#transcript >> #thread-comment-note_unloaded")).to_be(false)

	-- Team Notes panel shows both notes and explicitly indicates the unloaded anchor
	app:click("#titlebar >> #share-team-notes-btn")
	wait(app, 5)
	expect(app:has("#team-note-note_unloaded")).to_be(true)
	expect(app:has("#team-note-anchor-missing-note_unloaded")).to_be(true)
	expect(app:tree("#team-note-anchor-missing-note_unloaded")).to_contain("Original message not loaded")

	-- Once m_old_1 loads into the transcript, the anchored note attaches to m_old_1 and updates its anchor chip
	seed_chat(app, "sh_org_cloud_driver", sess, {
		{ id = "m_old_1", role = "user", author_name = "Grace Hopper", text = "Original earlier turn now loaded", copy = "Original earlier turn now loaded", at = "10:01 AM" },
		{ id = "m2", role = "user", author_name = "Alan Turing", text = "Newer follow-up message", copy = "Newer follow-up message", at = "10:02 AM" },
		{ id = "m3", role = "assistant", model = "Claude", text = "Latest unrelated reply", copy = "Latest unrelated reply", at = "10:03 AM" },
	})
	expect(app:has("#transcript >> #thread-comment-note_unloaded")).to_be(true)
	expect(app:has("#team-note-anchor-missing-note_unloaded")).to_be(false)
	expect(app:has("#team-note-anchor-note_unloaded")).to_be(true)
	expect(app:tree("#team-note-anchor-note_unloaded")).to_contain("Original earlier turn now loaded")
	expect(app:error()).to_be(nil)
end)

local function bounds_of(tree: string, needle: string): (number?, number?, number?, number?)
	for line in string.gmatch(tree, "[^\n]+") do
		if string.find(line, needle, 1, true) then
			local x, y, w, h = string.match(line, "(%d+),(%d+) (%d+)x(%d+)")
			if x and y and w and h then
				return tonumber(x), tonumber(y), tonumber(w), tonumber(h)
			end
		end
	end
	return nil, nil, nil, nil
end

test("multiplayer-comments: selecting text on an earlier message offers Comment in both the floating pill and context menu", function()
	local app = boot()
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
		{ id = "s1", role = "user", author_name = "Grace Hopper", text = "Rotate refresh tokens every fifteen minutes", copy = "Rotate refresh tokens every fifteen minutes", at = "10:01 AM" },
		{ id = "s2", role = "assistant", model = "Claude", text = "Updated token TTL and added unit coverage", copy = "Updated token TTL and added unit coverage", at = "10:02 AM" },
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- Measure the exact on-screen bounds of the earlier message s1
	local x, y, w, h = bounds_of(app:tree("#transcript"), "Rotate refresh tokens")
	expect(x ~= nil and y ~= nil and w ~= nil and h ~= nil).to_be(true)
	local box = { x = (x :: number) + 4, y = (y :: number) + 2, w = math.max(40, (w :: number) - 8), h = math.max(16, h :: number) }

	-- 1) Floating selection pill -> Comment captures selected quote and s1 message_id
	app:set_state("fixture_selection", { text = "fifteen minutes", top = box, bottom = box })
	app:click('~"Rotate refresh tokens"')
	wait(app, 6)
	expect(app:has("#selection-comment-btn")).to_be(true)
	app:click("#selection-comment-btn")
	wait(app, 6)
	expect(app:has("#team-notes-panel")).to_be(true)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("Replying to Grace Hopper")
	expect(app:tree("#team-notes-reply-target")).to_contain("fifteen minutes")

	app:fill('#team-notes-input-wrap >> role:textbox', "Should this be 30 minutes?")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)
	local sel_note = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Should this be 30 minutes?")
	expect(sel_note ~= nil).to_be(true)
	expect(sel_note.reply_to_message_id).to_be("s1")

	-- 2) Context menu on text selection also offers Comment (re-measure after Team Notes panel opened)
	local x2, y2, w2, h2 = bounds_of(app:tree("#transcript"), "Rotate refresh tokens")
	expect(x2 ~= nil and y2 ~= nil and w2 ~= nil and h2 ~= nil).to_be(true)
	local box2 = { x = (x2 :: number) + 4, y = (y2 :: number) + 2, w = math.max(40, (w2 :: number) - 8), h = math.max(16, h2 :: number) }
	app:set_state("fixture_selection", { text = "Rotate refresh tokens", top = box2, bottom = box2 })
	app:right_click('#transcript >> ~"Rotate refresh tokens"')
	wait(app, 6)
	expect(app:has('role:menuitem "Comment"')).to_be(true)
	app:click('role:menuitem "Comment"')
	wait(app, 6)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("Rotate refresh tokens")
	expect(app:error()).to_be(nil)
end)
