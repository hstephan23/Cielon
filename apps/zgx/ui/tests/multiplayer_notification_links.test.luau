--!strict

local function wait(app: any, n: number?)
	app:frames((n or 4) * 3)
end

local function leaf(id: string): any
	return { kind = "leaf", id = id }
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
	wait(app, 6)
end

local function long_history(prefix: string, count: number): { any }
	local out = {}
	for i = 1, count do
		local is_user = (i % 2 == 1)
		table.insert(out, {
			id = `{prefix}_{i}`,
			role = if is_user then "user" else "assistant",
			author_name = if is_user then "Grace Hopper" else nil,
			model = if not is_user then "Claude" else nil,
			text = `Message number {i} in long thread {prefix} discussing auth rollout details and verification steps.`,
			copy = `Message number {i} in long thread {prefix} discussing auth rollout details and verification steps.`,
			at = `10:{string.format("%02d", i % 60)} AM`,
		})
	end
	return out
end

local function shared_session(id: string, title: string, role: string, frozen: boolean?): any
	return {
		id = id,
		state = "ready",
		title = title,
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = role,
		frozen = frozen == true,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
end

local link_seq = 0
local function bounds_of(app: any, sel: string): (number?, number?)
	local y, h = app:tree(sel):match("^%s*@%d+[^\n]- [%-%d.]+,([%-%d.]+) [%d.]+x([%d.]+)")
	return tonumber(y), tonumber(h)
end

local function emit_link(app: any, payload: { [string]: any }, explicit_seq: number?)
	if explicit_seq then
		link_seq = math.max(link_seq, explicit_seq)
	else
		link_seq += 1
	end
	local next_link = table.clone(payload)
	next_link.seq = explicit_seq or link_seq
	app:set_state("app.link", next_link)
	wait(app, 10)
end

test("multiplayer-links: mention notification opens long thread, scrolls to earlier anchored comment, and handles repeat activation", function()
	local app = boot()
	local msgs = long_history("lh", 60)
	seed_chat(app, "sh_org_cloud_driver", shared_session("sh_org_cloud_driver", "Org auth refactor", "driver"), msgs)

	local comments = table.clone((app:state("multiplayer_stub_comments") :: any) or {})
	comments.sh_org_cloud_driver = {
		{
			seq = 10,
			id = "note_early_8",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "@ada check early architecture step 8",
			reply_to_message_id = "lh_8",
			mentions = { "user_ada" },
			created_at = os.time() - 60,
		},
	}
	app:set_state("multiplayer_stub_comments", comments)
	app:command("multiplayer_stub.set_comments_state")
	wait(app, 4)

	-- Start on a different session (a1)
	app:click('#shell-sidebar >> "Fix the build"')
	wait(app, 5)

	-- Activate mention notification pointing to note_early_8 on earlier message lh_8
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "note_early_8",
		message = "lh_8",
		org = "org_1",
	})
	-- Let virtualization settle across 60 rows
	wait(app, 12)

	expect(app:has("#transcript >> #thread-comment-note_early_8")).to_be(true)
	expect(app:has("#transcript >> #comment-highlight-note_early_8")).to_be(true)
	expect(app:has('#transcript >> ~"Message number 8 in long thread lh"')).to_be(true)

	-- Scroll all the way back down to latest messages (away from lh_8)
	app:scroll("#transcript", 20000)
	wait(app, 8)
	expect(app:has('#transcript >> ~"Message number 60 in long thread lh"')).to_be(true)

	-- Repeat activation on the ALREADY open thread re-scrolls to lh_8 and re-highlights note_early_8
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "note_early_8",
		message = "lh_8",
		org = "org_1",
	})
	wait(app, 12)
	expect(app:has("#transcript >> #thread-comment-note_early_8")).to_be(true)
	expect(app:has("#transcript >> #comment-highlight-note_early_8")).to_be(true)
	expect(app:has('#transcript >> ~"Message number 8 in long thread lh"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-links: delayed transcript and comments loading still resolve and highlight the target", function()
	local app = boot()
	local msgs = long_history("dl", 40)

	-- Begin with transcript in loading state and comments feed in loading state
	local loading_sess = shared_session("sh_org_cloud_driver", "Org auth refactor", "driver")
	loading_sess.state = "loading"
	seed_chat(app, "sh_org_cloud_driver", loading_sess, {})
	app:set_state("multiplayer_stub_comments_state", "loading")
	app:command("multiplayer_stub.set_comments_state")
	wait(app, 4)

	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "note_delayed_6",
		message = "dl_6",
		org = "org_1",
	})

	-- Step 1: transcript finishes loading while comments are STILL loading
	seed_chat(app, "sh_org_cloud_driver", shared_session("sh_org_cloud_driver", "Org auth refactor", "driver"), msgs)
	wait(app, 6)
	-- Must NOT prematurely fall back to highlighting dl_6 as a message while comments are still loading
	expect(app:has("#transcript >> #message-highlight-dl_6")).to_be(false)

	-- Step 2: comments finish loading with note_delayed_6 anchored to dl_6
	local comments = table.clone((app:state("multiplayer_stub_comments") :: any) or {})
	comments.sh_org_cloud_driver = {
		{
			seq = 20,
			id = "note_delayed_6",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "@ada delayed note on dl_6",
			reply_to_message_id = "dl_6",
			mentions = { "user_ada" },
			created_at = os.time() - 30,
		},
	}
	app:set_state("multiplayer_stub_comments", comments)
	app:set_state("multiplayer_stub_comments_state", "ready")
	app:command("multiplayer_stub.set_comments_state")
	wait(app, 14)

	expect(app:has("#transcript >> #thread-comment-note_delayed_6")).to_be(true)
	expect(app:has("#transcript >> #comment-highlight-note_delayed_6")).to_be(true)
	expect(app:has('#transcript >> ~"Message number 6 in long thread dl"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-links: inline @person mention, deleted comment fallback, unknown target fallback, and unloaded-anchor Team Notes highlight", function()
	local app = boot()
	local msgs = long_history("fb", 40)
	seed_chat(app, "sh_org_cloud_driver", shared_session("sh_org_cloud_driver", "Org auth refactor", "driver"), msgs)

	local comments = table.clone((app:state("multiplayer_stub_comments") :: any) or {})
	comments.sh_org_cloud_driver = {
		{
			seq = 30,
			id = "note_unloaded_anchor",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "@ada comment anchored to unloaded message",
			reply_to_message_id = "fb_missing_older",
			mentions = { "user_ada" },
			created_at = os.time() - 20,
		},
		{
			seq = 31,
			id = "note_on_5",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_alan",
			body = "Anchor chip jump test",
			reply_to_message_id = "fb_5",
			mentions = {},
			created_at = os.time() - 10,
		},
	}
	app:set_state("multiplayer_stub_comments", comments)
	app:command("multiplayer_stub.set_comments_state")
	wait(app, 4)

	-- 1) Inline @person transcript mention (Edge encodes messageId into commentId with no replyToMessageId)
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "fb_7",
		org = "org_1",
	})
	wait(app, 12)
	expect(app:has("#transcript >> #message-highlight-fb_7")).to_be(true)
	expect(app:has('#transcript >> ~"Message number 7 in long thread fb"')).to_be(true)

	-- 2) Deleted/stale comment falls back to replyToMessageId (fb_12)
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "comment_was_deleted",
		message = "fb_12",
		org = "org_1",
	})
	wait(app, 12)
	expect(app:has("#transcript >> #message-highlight-fb_12")).to_be(true)
	expect(app:has('#transcript >> ~"Message number 12 in long thread fb"')).to_be(true)

	-- 3) Unknown comment AND unknown message falls back cleanly to the thread with no bogus highlight
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "ghost_comment",
		message = "ghost_message",
		org = "org_1",
	})
	wait(app, 8)
	expect(app:has("#transcript")).to_be(true)
	expect(app:has(".message-highlight")).to_be(false)
	expect(app:has(".comment-highlighted")).to_be(false)

	-- 4) Anchored comment whose message is not loaded opens Team Notes and highlights the comment there
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "note_unloaded_anchor",
		message = "fb_missing_older",
		org = "org_1",
	})
	wait(app, 10)
	expect(app:has("#team-notes-panel")).to_be(true)
	expect(app:has("#team-note-highlight-note_unloaded_anchor")).to_be(true)
	expect(app:has("#transcript >> #thread-comment-note_unloaded_anchor")).to_be(false)

	-- 5) Clicking an anchored quote chip in Team Notes jumps to and highlights that message in transcript
	app:click("#team-note-anchor-note_on_5")
	wait(app, 12)
	expect(app:has("#transcript >> #message-highlight-fb_5")).to_be(true)
	expect(app:has('#transcript >> ~"Message number 5 in long thread fb"')).to_be(true)

	-- 6) Mixed sequence: OS notification with a colliding app.link seq (1) right after local chip jump is NOT dropped
	app:set_state("shell_link_followed", 0)
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "fb_19",
		org = "org_1",
	}, 1)
	wait(app, 12)
	expect(app:has("#transcript >> #message-highlight-fb_19")).to_be(true)

	-- 7) Later plain chat link clears active highlight/pending state cleanly
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		org = "org_1",
	})
	wait(app, 8)
	expect(app:has(".message-highlight")).to_be(false)
	expect(app:has(".comment-highlighted")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-links: overflow scrolling reveals highlighted notes in Team Notes and inline comments beneath very tall replies", function()
	local app = boot(1280, 760)
	local tall_lines = {}
	for i = 1, 55 do
		table.insert(tall_lines, `Paragraph {i}: detailed implementation walk-through for auth token validation and retry logic across edge rooms.`)
	end
	local tall_body = table.concat(tall_lines, "\n\n")
	seed_chat(app, "sh_org_cloud_driver", shared_session("sh_org_cloud_driver", "Org auth refactor", "driver"), {
		{ id = "tall_1", role = "user", author_name = "Grace Hopper", text = "Explain the full token flow", copy = "Explain the full token flow", at = "10:00 AM" },
		{ id = "tall_2", role = "assistant", model = "Claude", text = tall_body, copy = tall_body, at = "10:01 AM" },
		{ id = "tall_3", role = "user", author_name = "Alan Turing", text = "Following up on step 1", copy = "Following up on step 1", at = "10:02 AM" },
		{ id = "tall_4", role = "assistant", model = "Claude", text = "Added follow-up tests and verified staging.", copy = "Added follow-up tests and verified staging.", at = "10:03 AM" },
	})

	-- Build 45 overflowing Team Notes (including one anchored to tall_2 and one anchored to an unloaded message near the bottom)
	local many_notes = {}
	for i = 1, 44 do
		table.insert(many_notes, {
			seq = i,
			id = `overflow_note_{i}`,
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = `Team note entry #{i} capturing review context and verification steps.`,
			reply_to_message_id = if i == 1 then "tall_2" else "unloaded_old_msg",
			mentions = { "user_ada" },
			created_at = os.time() - (100 - i),
		})
	end
	table.insert(many_notes, {
		seq = 45,
		id = "overflow_note_45",
		chat_id = "sh_org_cloud_driver",
		author_user_id = "user_alan",
		body = "@ada final deep-linked note at the bottom of overflowing Team Notes",
		reply_to_message_id = "unloaded_old_msg",
		mentions = { "user_ada" },
		created_at = os.time(),
	})
	local comments = table.clone((app:state("multiplayer_stub_comments") :: any) or {})
	comments.sh_org_cloud_driver = many_notes
	app:set_state("multiplayer_stub_comments", comments)
	app:command("multiplayer_stub.set_comments_state")
	wait(app, 5)

	-- 1) Highlighting overflow_note_1 under very tall reply tall_2 brings #thread-comment-overflow_note_1 into visible transcript bounds
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "overflow_note_1",
		message = "tall_2",
		org = "org_1",
	})
	wait(app, 18)
	expect(app:has("#transcript >> #comment-highlight-overflow_note_1")).to_be(true)
	local ty, th = bounds_of(app, "#transcript")
	local cy, ch = bounds_of(app, "#thread-comment-overflow_note_1")
	expect(ty ~= nil and th ~= nil and cy ~= nil and ch ~= nil).to_be(true)
	expect((cy :: number) >= (ty :: number) and (cy :: number) + (ch :: number) <= (ty :: number) + (th :: number)).to_be(true)

	-- 2) Highlighting overflow_note_45 (unloaded anchor) opens Team Notes and scrolls #team-notes-stream so #team-note-overflow_note_45 is inside the visible area
	emit_link(app, {
		chat = "sh_org_cloud_driver",
		comment = "overflow_note_45",
		message = "unloaded_old_msg",
		org = "org_1",
	})
	wait(app, 18)
	expect(app:has("#team-notes-panel")).to_be(true)
	expect(app:has("#team-note-highlight-overflow_note_45")).to_be(true)
	local sy, sh = bounds_of(app, "#team-notes-stream")
	local ny, nh = bounds_of(app, "#team-note-overflow_note_45")
	expect(sy ~= nil and sh ~= nil and ny ~= nil and nh ~= nil).to_be(true)
	expect((ny :: number) >= (sy :: number) and (ny :: number) + (nh :: number) <= (sy :: number) + (sh :: number)).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-links: wrong-org blocked, org switch cancels jump, frozen and split panes work, legacy & settings links intact", function()
	local app = boot(1400, 860)
	local frozen_msgs = long_history("fr", 30)
	seed_chat(app, "sh_frozen_local", shared_session("sh_frozen_local", "Frozen prod trace", "driver", true), frozen_msgs)
	local viewer_msgs = long_history("vw", 30)
	seed_chat(app, "sh_direct_viewer", shared_session("sh_direct_viewer", "Billing webhook audit", "viewer", false), viewer_msgs)
	seed_chat(app, "sh_org_cloud_driver", shared_session("sh_org_cloud_driver", "Org auth refactor", "driver", false), long_history("dr", 10))

	local comments = table.clone((app:state("multiplayer_stub_comments") :: any) or {})
	comments.sh_frozen_local = {
		{
			seq = 40,
			id = "note_frozen_4",
			chat_id = "sh_frozen_local",
			author_user_id = "user_grace",
			body = "@ada postmortem finding on step 4",
			reply_to_message_id = "fr_4",
			mentions = { "user_ada" },
			created_at = os.time() - 50,
		},
	}
	comments.sh_direct_viewer = {
		{
			seq = 41,
			id = "note_viewer_5",
			chat_id = "sh_direct_viewer",
			author_user_id = "user_alan",
			body = "@ada look at webhook step 5",
			reply_to_message_id = "vw_5",
			mentions = { "user_ada" },
			created_at = os.time() - 40,
		},
	}
	app:set_state("multiplayer_stub_comments", comments)
	app:command("multiplayer_stub.set_comments_state")
	wait(app, 4)

	-- Start on a1 in org_1
	app:click('#shell-sidebar >> "Fix the build"')
	wait(app, 5)

	-- 1) Wrong-org notification MUST NOT open sh_frozen_local or show any highlight
	emit_link(app, {
		chat = "sh_frozen_local",
		comment = "note_frozen_4",
		message = "fr_4",
		org = "org_2",
	})
	wait(app, 8)
	expect(app:has("#session-readonly-banner")).to_be(false)
	expect(app:has("#comment-highlight-note_frozen_4")).to_be(false)

	-- 2) Matching-org notification on frozen session opens frozen thread, scrolls to fr_4, highlights note_frozen_4
	emit_link(app, {
		chat = "sh_frozen_local",
		comment = "note_frozen_4",
		message = "fr_4",
		org = "org_1",
	})
	wait(app, 12)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:has("#transcript >> #comment-highlight-note_frozen_4")).to_be(true)
	expect(app:has('#transcript >> ~"Message number 4 in long thread fr"')).to_be(true)

	-- 3) Split session notification targets and highlights inside the split pane
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { leaf("sh_org_cloud_driver"), leaf("sh_direct_viewer") } },
	})
	wait(app, 6)
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	emit_link(app, {
		chat = "sh_direct_viewer",
		comment = "note_viewer_5",
		message = "vw_5",
		org = "org_1",
	})
	wait(app, 14)
	expect(app:has("#lane-split-sh_direct_viewer >> #comment-highlight-note_viewer_5")).to_be(true)
	expect(app:has('#lane-split-sh_direct_viewer >> ~"Message number 5 in long thread vw"')).to_be(true)

	-- 4) Switching org clears active highlight immediately
	app:command("settings_stub.switch_to_org_2")
	wait(app, 6)
	expect(app:has(".comment-highlighted")).to_be(false)
	expect(app:has(".message-highlight")).to_be(false)

	-- Restore org_1 and close split to verify legacy plain chat link & settings link
	app:set_state("inset_split_trees", {})
	app:command("settings_stub.sign_in")
	wait(app, 6)

	-- 5) Legacy plain chat link (no comment/message/org) still opens session
	seed_chat(app, "a2", {
		id = "a2",
		state = "ready",
		title = "Write the docs",
		project = "atlas",
		device = "mac",
		branch = "docs",
	}, {
		{ id = "a2_m1", role = "assistant", model = "Claude", text = "Legacy chat a2 loaded" },
	})
	emit_link(app, { chat = "a2" })
	wait(app, 6)
	expect(app:has('#transcript >> ~"Legacy chat a2 loaded"')).to_be(true)

	-- 6) Settings link (AGENT_UPDATES_TARGET -> "providers") still opens settings page
	emit_link(app, { settings = "providers" })
	wait(app, 6)
	expect(app:has("#settings-page")).to_be(true)
	expect(app:error()).to_be(nil)
end)
