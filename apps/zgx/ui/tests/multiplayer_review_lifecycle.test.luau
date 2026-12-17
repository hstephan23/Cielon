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

local function set_stub_comments(app: any, chat_id: string, list: { any })
	local map = table.clone((app:state("multiplayer_stub_comments") :: any) or {})
	map[chat_id] = list
	app:set_state("multiplayer_stub_comments", map)
	wait(app, 4)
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

local function find_comment_by_id(list: { any }, id: string): any?
	for _, c in list do
		if c.id == id then
			return c
		end
	end
	return nil
end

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

test("multiplayer-review: message selection persists excerpt and offsets and shows saved excerpt when target is unloaded", function()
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
	local m1_text = "Implemented short-lived JWT rotation with refresh guard"
	seed_chat(app, "sh_org_cloud_driver", sess, {
		{ id = "m1", role = "assistant", model = "Claude", text = m1_text, copy = m1_text, at = "10:01 AM" },
		{ id = "m2", role = "user", author_name = "Grace Hopper", text = "Follow-up deployment check", copy = "Follow-up deployment check", at = "10:02 AM" },
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- Select a specific excerpt within m1 and open Team Notes from the floating pill
	local x, y, w, h = bounds_of(app:tree("#transcript"), "Implemented short-lived JWT")
	expect(x ~= nil and y ~= nil and w ~= nil and h ~= nil).to_be(true)
	local box = { x = (x :: number) + 4, y = (y :: number) + 2, w = math.max(40, (w :: number) - 8), h = math.max(16, h :: number) }
	app:set_state("fixture_selection", { text = "short-lived JWT", top = box, bottom = box })
	app:click('~"Implemented short-lived JWT"')
	wait(app, 6)
	expect(app:has("#selection-comment-btn")).to_be(true)
	app:click("#selection-comment-btn")
	wait(app, 6)

	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("short-lived JWT")

	app:fill("#team-notes-input-wrap >> role:textbox", "Check token expiry skew here")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)

	local posted = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Check token expiry skew here")
	expect(posted ~= nil).to_be(true)
	expect(posted.reply_to_message_id).to_be("m1")
	expect(posted.anchor ~= nil).to_be(true)
	expect(posted.anchor.kind).to_be("message")
	expect(posted.anchor.message_id).to_be("m1")
	expect(posted.anchor.excerpt).to_be("short-lived JWT")
	expect(posted.anchor.start_offset).to_be(12)
	expect(posted.anchor.end_offset).to_be(27)

	-- Selected-excerpt comment renders its quoted excerpt inline under m1
	expect(app:has(`#thread-comment-{posted.id}`)).to_be(true)
	expect(app:has(`#thread-comment-excerpt-{posted.id}`)).to_be(true)
	expect(app:tree(`#thread-comment-excerpt-{posted.id}`)).to_contain("short-lived JWT")

	-- When m1 is unloaded from transcript, comment is NOT relocated to m2 and Team Notes shows the saved excerpt fallback
	seed_chat(app, "sh_org_cloud_driver", sess, {
		{ id = "m2", role = "user", author_name = "Grace Hopper", text = "Follow-up deployment check", copy = "Follow-up deployment check", at = "10:02 AM" },
	})
	expect(app:has(`#thread-comment-{posted.id}`)).to_be(false)
	expect(app:has(`#team-note-anchor-missing-{posted.id}`)).to_be(true)
	expect(app:tree(`#team-note-anchor-missing-{posted.id}`)).to_contain("short-lived JWT")
	expect(#stub_sent(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: diff hunk, code, and preview anchors persist metadata and enforce stale and permission fallbacks", function()
	local app = boot(1400, 860)
	local driver_sess = {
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
	seed_chat(app, "sh_org_cloud_driver", driver_sess, {
		{
			id = "m_diff",
			role = "assistant",
			model = "Claude",
			text = "Updated token validation in auth middleware.",
			copy = "Updated token validation in auth middleware.",
			at = "10:05 AM",
			tools = {
				{
					id = "t_edit_auth",
					kind = "edit",
					verb = "Edited",
					target = "src/auth.rs",
					added = 1,
					removed = 0,
					diff = {
						kind = "diff",
						path = "src/auth.rs",
						added = 1,
						removed = 0,
						lines = {
							{ kind = "hunk", text = "@@ -10,3 +10,4 @@ fn verify()" },
							{ kind = " ", old = 10, new = 10, text = "let claims = decode(hdr)?;" },
							{ kind = "+", new = 11, text = "validate_expiry(&claims)?;" },
						},
					},
				},
			},
		},
		{ id = "m_tail", role = "user", author_name = "Grace Hopper", text = "Looks solid", copy = "Looks solid", at = "10:06 AM" },
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- Expand activity group and edit tool row to reveal diff and Comment on diff button
	app:click('role:button "Edited 1 file"')
	wait(app, 6)
	app:click('role:button "Edited src/auth.rs"')
	wait(app, 6)
	expect(app:has("#tool-diff-comment")).to_be(true)
	app:click("#tool-diff-comment")
	wait(app, 6)

	expect(app:has("#team-notes-panel")).to_be(true)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	expect(app:tree("#team-notes-reply-target")).to_contain("Diff · src/auth.rs:L11")
	expect(app:tree("#team-notes-reply-target")).to_contain("validate_expiry")

	app:fill("#team-notes-input-wrap >> role:textbox", "Handle clock skew of 30s here")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)

	local diff_comment = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Handle clock skew of 30s here")
	expect(diff_comment ~= nil).to_be(true)
	expect(diff_comment.anchor ~= nil).to_be(true)
	expect(diff_comment.anchor.kind).to_be("diff")
	expect(diff_comment.anchor.file_path).to_be("src/auth.rs")
	expect(diff_comment.anchor.start_line).to_be(11)
	expect(diff_comment.anchor.side).to_be("new")
	expect(diff_comment.anchor.hunk_header).to_be("@@ -10,3 +10,4 @@ fn verify()")
	expect(diff_comment.anchor.revision).to_be("m_diff")
	expect(app:has("#team-notes-reply-target")).to_be(false)
	-- Diff-anchored note renders in Team Notes (not falsely duplicated inline under m_tail)
	expect(app:has(`#thread-comment-{diff_comment.id}`)).to_be(false)
	expect(app:has(`#team-note-anchor-diff-{diff_comment.id}`)).to_be(true)
	expect(app:tree(`#team-note-anchor-diff-{diff_comment.id}`)).to_contain("src/auth.rs:L11")

	-- Viewer session with code & preview anchors: viewer NEVER gets file access or unavailable preview links
	local viewer_sess = {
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
	}
	seed_chat(app, "sh_direct_viewer", viewer_sess, {
		{ id = "v1", role = "assistant", model = "Claude", text = "Audited webhook retries", copy = "Audited webhook retries", at = "11:00 AM" },
	})
	set_stub_comments(app, "sh_direct_viewer", {
		{
			id = "c_code",
			chat_id = "sh_direct_viewer",
			author_user_id = "user_grace",
			body = "Keep signature comparison constant-time",
			created_at = "2026-04-12T11:01:00Z",
			rev_seq = 1,
			anchor = {
				kind = "code",
				file_path = "src/webhook/verify.rs",
				start_line = 42,
				end_line = 48,
				revision = "a1b2c3d",
				excerpt = "subtle::ConstantTimeEq::ct_eq(sig, expected)",
			},
		},
		{
			id = "c_prev",
			chat_id = "sh_direct_viewer",
			author_user_id = "user_grace",
			body = "Confirm button spacing on narrow viewport",
			created_at = "2026-04-12T11:02:00Z",
			rev_seq = 2,
			anchor = {
				kind = "preview",
				preview_id = "web-3000",
				url = "https://preview.local/checkout",
				label = "Checkout modal",
				selector = "button.pay-now",
				x = 0.5,
				y = 0.72,
				excerpt = "Pay $49.00",
			},
		},
	})

	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	app:click("#titlebar >> #share-team-notes-btn")
	wait(app, 6)

	-- Code anchor shows file/lines, revision, saved excerpt, and stale/unavailable notice (viewer cannot open owner's local files)
	expect(app:has("#team-note-anchor-code-c_code")).to_be(true)
	expect(app:tree("#team-note-anchor-code-c_code")).to_contain("src/webhook/verify.rs:L42-L48")
	expect(app:tree("#team-note-anchor-code-c_code")).to_contain("rev a1b2c3d")
	expect(app:tree("#team-note-anchor-code-c_code")).to_contain("ct_eq")
	expect(app:has("#team-note-anchor-stale-c_code")).to_be(true)

	-- Preview anchor shows label, saved excerpt, and stale/unavailable notice when preview isn't active/permitted
	expect(app:has("#team-note-anchor-preview-c_prev")).to_be(true)
	expect(app:tree("#team-note-anchor-preview-c_prev")).to_contain("Checkout modal")
	expect(app:tree("#team-note-anchor-preview-c_prev")).to_contain("Pay $49.00")
	expect(app:has("#team-note-anchor-stale-c_prev")).to_be(true)

	-- Once the shared preview service IS live/permitted for this chat, stale fallback clears without exposing local files
	app:set_state("previews", {
		chat = "sh_direct_viewer",
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout modal", url = "https://preview.local/checkout" },
		},
	})
	wait(app, 6)
	expect(app:has("#team-note-anchor-stale-c_prev")).to_be(false)
	expect(app:has("#team-note-anchor-stale-c_code")).to_be(true)
	app:set_state("previews", nil)
	wait(app, 4)

	-- Neither code nor preview anchor was silently attached under transcript message v1
	expect(app:has("#thread-comment-c_code")).to_be(false)
	expect(app:has("#thread-comment-c_prev")).to_be(false)
	expect(#stub_sent(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: resolve and reopen attribute author, filter list, enforce viewer ACL, and respect frozen state", function()
	local app = boot(1400, 860)
	-- Driver session (signed-in stub user is user_ada): can resolve/reopen any teammate's comment
	local driver_sess = {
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
	seed_chat(app, "sh_org_cloud_driver", driver_sess, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Added retry backoff", copy = "Added retry backoff", at = "10:01 AM" },
	})
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			id = "c_open",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Cap max backoff at 30 seconds",
			reply_to_message_id = "m1",
			created_at = "2026-04-12T10:02:00Z",
			rev_seq = 1,
		},
		{
			id = "c_second",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_linus",
			body = "Add jitter to avoid thundering herd",
			reply_to_message_id = "m1",
			created_at = "2026-04-12T10:03:00Z",
			rev_seq = 2,
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click("#titlebar >> #share-team-notes-btn")
	wait(app, 6)

	-- Resolve c_open via Team Notes card
	app:hover("#team-note-c_open")
	wait(app, 4)
	expect(app:has("#team-note-resolve-c_open")).to_be(true)
	app:click("#team-note-resolve-c_open")
	wait(app, 6)

	local resolved = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_open")
	expect(resolved ~= nil).to_be(true)
	expect(resolved.resolved_at ~= nil).to_be(true)
	expect(resolved.resolved_by_user_id).to_be("user_ada")
	expect(app:has("#team-note-resolved-c_open")).to_be(true)
	expect(app:tree("#team-note-resolved-c_open")).to_contain("Resolved by Ada Lovelace")
	expect(app:has("#thread-comment-resolved-c_open")).to_be(true)

	-- Filter bar appears once at least one comment is resolved
	expect(app:has("#team-notes-filter-bar")).to_be(true)
	app:click("#team-notes-filter-open")
	wait(app, 4)
	expect(app:has("#team-note-c_open")).to_be(false)
	expect(app:has("#team-note-c_second")).to_be(true)

	app:click("#team-notes-filter-resolved")
	wait(app, 4)
	expect(app:has("#team-note-c_open")).to_be(true)
	expect(app:has("#team-note-c_second")).to_be(false)

	app:click("#team-notes-filter-all")
	wait(app, 4)
	expect(app:has("#team-note-c_open")).to_be(true)
	expect(app:has("#team-note-c_second")).to_be(true)

	-- Reopen c_open clears attribution
	app:hover("#team-note-c_open")
	wait(app, 4)
	app:click("#team-note-resolve-c_open")
	wait(app, 6)
	local reopened = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_open")
	expect(reopened.resolved_at).to_be(nil)
	expect(reopened.resolved_by_user_id).to_be(nil)
	expect(app:has("#team-note-resolved-c_open")).to_be(false)

	-- Viewer ACL: can resolve own comment, CANNOT resolve another member's comment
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
		{ id = "v1", role = "assistant", model = "Claude", text = "Webhook log output", copy = "Webhook log output", at = "11:00 AM" },
	})
	set_stub_comments(app, "sh_direct_viewer", {
		{ id = "cv_other", chat_id = "sh_direct_viewer", author_user_id = "user_grace", body = "Owner note", reply_to_message_id = "v1", created_at = "2026-04-12T11:01:00Z", rev_seq = 1 },
		{ id = "cv_mine", chat_id = "sh_direct_viewer", author_user_id = "user_ada", body = "Viewer own note", reply_to_message_id = "v1", created_at = "2026-04-12T11:02:00Z", rev_seq = 2 },
	})
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	app:hover("#thread-comment-cv_other")
	wait(app, 4)
	expect(app:has("#thread-resolve-cv_other")).to_be(false)
	app:hover("#thread-comment-cv_mine")
	wait(app, 4)
	expect(app:has("#thread-resolve-cv_mine")).to_be(true)
	app:click("#thread-resolve-cv_mine")
	wait(app, 6)
	local mine_res = find_comment_by_id(stub_comments(app, "sh_direct_viewer"), "cv_mine")
	expect(mine_res.resolved_at ~= nil).to_be(true)
	expect(mine_res.resolved_by_user_id).to_be("user_ada")

	-- Frozen session: resolve controls hidden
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
		{ id = "f1", role = "assistant", model = "Claude", text = "Incident trace", copy = "Incident trace", at = "09:10 AM" },
	})
	set_stub_comments(app, "sh_frozen_local", {
		{ id = "cf_1", chat_id = "sh_frozen_local", author_user_id = "user_ada", body = "Frozen thread note", reply_to_message_id = "f1", created_at = "2026-04-12T09:11:00Z", rev_seq = 1 },
	})
	app:click("#shared-row-sh_frozen_local")
	wait(app, 6)
	app:hover("#thread-comment-cf_1")
	wait(app, 4)
	expect(app:has("#thread-resolve-cf_1")).to_be(false)
	expect(#stub_sent(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: Review in composer preserves unsent draft, links deliberate agent send and result out-of-band, and jumps cleanly", function()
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
	local msgs = {
		{ id = "m1", role = "assistant", model = "Claude", text = "Initial JWT middleware draft", copy = "Initial JWT middleware draft", at = "10:01 AM" },
	}
	seed_chat(app, "sh_org_cloud_driver", sess, msgs)
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			id = "c_rev",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Reject tokens signed with none algorithm",
			reply_to_message_id = "m1",
			created_at = "2026-04-12T10:02:00Z",
			rev_seq = 1,
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- Existing unsent text in composer must be preserved when staging Review in composer
	app:fill("#chat-composer >> role:textbox", "Keep my existing notes.")
	wait(app, 3)

	app:hover("#thread-comment-c_rev")
	wait(app, 4)
	expect(app:has("#thread-review-c_rev")).to_be(true)
	app:click("#thread-review-c_rev")
	wait(app, 5)

	-- Editable draft contains both original text and suggestion, with ZERO control tokens and ZERO auto-send
	local composer_tree = app:tree("#chat-composer >> role:textbox")
	expect(composer_tree).to_contain("Keep my existing notes.")
	expect(composer_tree).to_contain("Reject tokens signed with none algorithm")
	expect(string.find(composer_tree, "c_rev", 1, true)).to_be(nil)
	expect(#stub_sent(app)).to_be(0)

	-- Out-of-band review link pill is shown and cancellable without erasing draft
	expect(app:has("#composer-review-link")).to_be(true)
	expect(app:tree("#composer-review-link")).to_contain("Reviewing note from Grace Hopper")
	app:click("#composer-review-link-clear")
	wait(app, 4)
	expect(app:has("#composer-review-link")).to_be(false)
	expect(app:tree("#chat-composer >> role:textbox")).to_contain("Keep my existing notes.")

	-- Re-stage review, then send an inline @grace human-only discussion first:
	-- must NOT link human-only discussion as the reviewed agent request!
	app:fill("#chat-composer >> role:textbox", "")
	wait(app, 2)
	app:hover("#thread-comment-c_rev")
	wait(app, 4)
	app:click("#thread-review-c_rev")
	wait(app, 4)
	expect(app:has("#composer-review-link")).to_be(true)
	app:fill("#chat-composer >> role:textbox", "@grace quick question before running")
	wait(app, 3)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	local after_human = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_rev")
	expect(after_human.reviewed_request_message_id).to_be(nil)
	expect(app:has("#composer-review-link")).to_be(true)

	-- Now send a deliberate agent prompt: links reviewed_request_message_id and clears pill
	app:fill("#chat-composer >> role:textbox", "@zeron reject alg=none tokens and add a test")
	wait(app, 3)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)

	expect(app:has("#composer-review-link")).to_be(false)
	local after_send = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_rev")
	expect(after_send ~= nil).to_be(true)
	expect(type(after_send.reviewed_request_message_id)).to_be("string")
	local req_mid = after_send.reviewed_request_message_id
	expect(after_send.reviewed_by_user_id).to_be("user_ada")
	expect(app:has("#thread-comment-review-request-c_rev")).to_be(true)

	-- When the assistant finishes replying after req_mid, reviewed_result_message_id links automatically
	local updated_msgs = {
		msgs[1],
		{ id = req_mid, role = "user", author_name = "Ada Lovelace", text = "@zeron reject alg=none tokens and add a test", copy = "@zeron reject alg=none tokens and add a test", at = "10:03 AM" },
		{ id = "m_result", role = "assistant", model = "Claude", text = "Rejected alg=none and added unit tests.", copy = "Rejected alg=none and added unit tests.", at = "10:04 AM", streaming = false },
	}
	seed_chat(app, "sh_org_cloud_driver", sess, updated_msgs)
	wait(app, 6)

	local after_result = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_rev")
	expect(after_result.reviewed_request_message_id).to_be(req_mid)
	expect(after_result.reviewed_result_message_id).to_be("m_result")
	expect(app:has("#thread-comment-review-result-c_rev")).to_be(true)

	-- Clicking Result chip jumps to and highlights m_result (open Team Notes so chip is immediately visible even if m1 scrolled)
	app:click("#titlebar >> #share-team-notes-btn")
	wait(app, 6)
	expect(app:has("#team-note-review-result-c_rev")).to_be(true)
	app:click("#team-note-review-result-c_rev")
	wait(app, 6)
	local hl = app:state("multiplayer_comment_highlight") :: any
	expect(hl ~= nil).to_be(true)
	expect(hl.message_id).to_be("m_result")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: split pane composer preserves out-of-band review link and links deliberate send and result", function()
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
	local msgs = {
		{ id = "sm1", role = "assistant", model = "Claude", text = "Split pane initial reply", copy = "Split pane initial reply", at = "10:01 AM" },
	}
	seed_chat(app, "sh_org_cloud_driver", sess, msgs)
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			id = "c_split",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Verify rate limit header",
			reply_to_message_id = "sm1",
			created_at = "2026-04-12T10:02:00Z",
			rev_seq = 1,
		},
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
		{ id = "sv1", role = "assistant", model = "Claude", text = "Other split pane", copy = "Other split pane", at = "10:00 AM" },
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { leaf("sh_org_cloud_driver"), leaf("sh_direct_viewer") } },
	})
	wait(app, 6)

	app:hover("#lane-split-sh_org_cloud_driver >> #thread-comment-c_split")
	wait(app, 4)
	app:click("#lane-split-sh_org_cloud_driver >> #thread-review-c_split")
	wait(app, 6)

	-- Focused split pane composer docks at #chat-composer (and unfocused panes use lane composer)
	expect(app:has("#chat-composer >> #composer-review-link")).to_be(true)
	expect(#stub_sent(app)).to_be(0)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)

	expect(app:has("#chat-composer >> #composer-review-link")).to_be(false)
	local after_send = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_split")
	expect(type(after_send.reviewed_request_message_id)).to_be("string")
	local req_mid = after_send.reviewed_request_message_id

	seed_chat(app, "sh_org_cloud_driver", sess, {
		msgs[1],
		{ id = req_mid, role = "user", author_name = "Ada Lovelace", text = "@zeron Verify rate limit header", copy = "@zeron Verify rate limit header", at = "10:03 AM" },
		{ id = "sm_res", role = "assistant", model = "Claude", text = "Verified rate limit header.", copy = "Verified rate limit header.", at = "10:04 AM", streaming = false },
	})
	wait(app, 6)

	local after_res = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_split")
	expect(after_res.reviewed_result_message_id).to_be("sm_res")
	expect(app:has("#lane-split-sh_org_cloud_driver >> #thread-comment-review-result-c_split")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: queued review correlates by stable queue ID, ignores other participants, survives independent reviews, and does not link interrupted or cancelled turns", function()
	local app = boot(1400, 860)
	local sess = {
		id = "sh_org_cloud_driver",
		state = "ready",
		running = true,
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
		{ id = "m1", role = "assistant", model = "Claude", text = "Initial JWT middleware draft", copy = "Initial JWT middleware draft", at = "10:01 AM" },
	}
	seed_chat(app, "sh_org_cloud_driver", sess, msgs)
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			id = "c_q1",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Reject tokens signed with none algorithm",
			reply_to_message_id = "m1",
			created_at = "2026-04-12T10:02:00Z",
			rev_seq = 1,
		},
		{
			id = "c_q2",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_linus",
			body = "Audit refresh token TTL",
			reply_to_message_id = "m1",
			created_at = "2026-04-12T10:02:30Z",
			rev_seq = 2,
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:set_state("settings_send_while_running", "queue")
	wait(app, 4)

	-- Queue review for c_q1
	app:hover("#thread-comment-c_q1")
	wait(app, 4)
	app:click("#thread-review-c_q1")
	wait(app, 4)
	app:click('#chat-composer >> role:button "Queue message"')
	wait(app, 6)
	expect(app:has("#composer-review-link")).to_be(false)
	local sent1 = stub_sent(app)[1]
	expect(type(sent1.queued_id)).to_be("string")
	local q1_id = sent1.queued_id

	-- Queue a second independent review for c_q2 in the same chat
	app:hover("#thread-comment-c_q2")
	wait(app, 4)
	app:click("#thread-review-c_q2")
	wait(app, 4)
	app:click('#chat-composer >> role:button "Queue message"')
	wait(app, 6)
	local sent2 = stub_sent(app)[2]
	expect(type(sent2.queued_id)).to_be("string")
	local q2_id = sent2.queued_id

	-- Another participant's turn + reply lands first: NEITHER c_q1 NOR c_q2 may bind to it!
	seed_chat(app, "sh_org_cloud_driver", sess, {
		msgs[1],
		{ id = "other_user_turn", role = "user", author_user_id = "user_grace", author_name = "Grace Hopper", text = "Check docs first", at = "10:03 AM" },
		{ id = "other_user_reply", role = "assistant", model = "Claude", text = "Checked docs.", at = "10:04 AM", streaming = false },
	})
	wait(app, 6)
	local q1_mid = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_q1")
	local q2_mid = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_q2")
	expect(q1_mid.reviewed_request_message_id).to_be(nil)
	expect(q1_mid.reviewed_result_message_id).to_be(nil)
	expect(q2_mid.reviewed_request_message_id).to_be(nil)

	-- Now q1 lands and gets interrupted by next_request before producing an assistant reply,
	-- while q2 lands cleanly and gets its own completed reply res_q2.
	seed_chat(app, "sh_org_cloud_driver", sess, {
		msgs[1],
		{ id = "other_user_turn", role = "user", author_user_id = "user_grace", text = "Check docs first", at = "10:03 AM" },
		{ id = "other_user_reply", role = "assistant", model = "Claude", text = "Checked docs.", at = "10:04 AM", streaming = false },
		{ id = q1_id, role = "user", author_user_id = "user_ada", text = "Review c_q1", at = "10:05 AM" },
		{ id = "interrupter_req", role = "user", author_user_id = "user_grace", text = "Stop. Do something else.", at = "10:06 AM" },
		{ id = "interrupter_reply", role = "assistant", model = "Claude", text = "Did something else.", at = "10:07 AM", streaming = false },
		{ id = q2_id, role = "user", author_user_id = "user_ada", text = "Review c_q2", at = "10:08 AM" },
		{ id = "res_q2", role = "assistant", model = "Claude", text = "Audited refresh token TTL.", at = "10:09 AM", streaming = false },
	})
	wait(app, 6)

	local q1_final = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_q1")
	local q2_final = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_q2")
	-- c_q1 linked its actual request q1_id, but did NOT misattribute interrupter_reply!
	expect(q1_final.reviewed_request_message_id).to_be(q1_id)
	expect(q1_final.reviewed_result_message_id).to_be(nil)
	-- c_q2 independently linked BOTH its exact q2_id and res_q2!
	expect(q2_final.reviewed_request_message_id).to_be(q2_id)
	expect(q2_final.reviewed_result_message_id).to_be("res_q2")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: transient request-link failure self-heals when reply finishes without silently losing the link", function()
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
	local msgs = {
		{ id = "m1", role = "assistant", model = "Claude", text = "Initial JWT middleware draft", copy = "Initial JWT middleware draft", at = "10:01 AM" },
	}
	seed_chat(app, "sh_org_cloud_driver", sess, msgs)
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			id = "c_retry",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Verify key rotation rollover",
			reply_to_message_id = "m1",
			created_at = "2026-04-12T10:02:00Z",
			rev_seq = 1,
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:hover("#thread-comment-c_retry")
	wait(app, 4)
	app:click("#thread-review-c_retry")
	wait(app, 4)

	-- Hold and fail the initial link_comment_review request after chat.send succeeds
	app:command("multiplayer_stub.hold_next_op")
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 4)
	app:command("multiplayer_stub.fail_held_ops")
	wait(app, 5)

	local sent_req = stub_sent(app)[1]
	expect(type(sent_req.message_id)).to_be("string")
	local mid = sent_req.message_id
	expect(find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_retry").reviewed_request_message_id).to_be(nil)

	-- When the assistant reply completes, both request and result link together cleanly
	seed_chat(app, "sh_org_cloud_driver", sess, {
		msgs[1],
		{ id = mid, role = "user", author_user_id = "user_ada", text = "@zeron Verify key rotation rollover", at = "10:03 AM" },
		{ id = "m_retry_res", role = "assistant", model = "Claude", text = "Key rotation rollover verified.", at = "10:04 AM", streaming = false },
	})
	wait(app, 6)

	local healed = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_retry")
	expect(healed.reviewed_request_message_id).to_be(mid)
	expect(healed.reviewed_result_message_id).to_be("m_retry_res")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: multi-hunk diffs target individual hunks with exact side and range", function()
	local app = boot(1400, 860)
	local driver_sess = {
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
	seed_chat(app, "sh_org_cloud_driver", driver_sess, {
		{
			id = "m_multi_hunk",
			role = "assistant",
			model = "Claude",
			text = "Updated verify and audit logging in auth.rs.",
			copy = "Updated verify and audit logging in auth.rs.",
			at = "10:05 AM",
			tools = {
				{
					id = "t_edit_multi",
					kind = "edit",
					verb = "Edited",
					target = "src/auth.rs",
					added = 2,
					removed = 1,
					diff = {
						kind = "diff",
						path = "src/auth.rs",
						added = 2,
						removed = 1,
						lines = {
							{ kind = "hunk", text = "@@ -10,3 +10,4 @@ fn verify()" },
							{ kind = " ", old = 10, new = 10, text = "let claims = decode(hdr)?;" },
							{ kind = "+", new = 11, text = "validate_expiry(&claims)?;" },
							{ kind = "hunk", text = "@@ -210,3 +211,4 @@ fn log()" },
							{ kind = "+", new = 212, text = "log_event();" },
							{ kind = "hunk", text = "@@ -300,3 +302,2 @@ fn legacy()" },
							{ kind = "-", old = 301, text = "allow_unsigned_dev();" },
						},
					},
				},
			},
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click('role:button "Edited 1 file"')
	wait(app, 6)
	app:click('role:button "Edited src/auth.rs"')
	wait(app, 6)

	-- Hunk 1 stays scoped strictly to line 11 (NOT 11..212)
	expect(app:has("#tool-diff-comment")).to_be(true)
	expect(app:has("#tool-diff-comment-2")).to_be(true)
	expect(app:has("#tool-diff-comment-3")).to_be(true)
	app:click("#tool-diff-comment")
	wait(app, 6)
	app:fill("#team-notes-input-wrap >> role:textbox", "Check hunk 1 clock skew")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)

	local h1 = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Check hunk 1 clock skew")
	expect(h1 ~= nil).to_be(true)
	expect(h1.anchor.kind).to_be("diff")
	expect(h1.anchor.file_path).to_be("src/auth.rs")
	expect(h1.anchor.start_line).to_be(11)
	expect(h1.anchor.end_line).to_be(11)
	expect(h1.anchor.side).to_be("new")
	expect(h1.anchor.hunk_header).to_be("@@ -10,3 +10,4 @@ fn verify()")
	expect(h1.anchor.revision).to_be("m_multi_hunk")

	-- Hunk 2 targets ONLY line 212
	app:click("#tool-diff-comment-2")
	wait(app, 6)
	app:fill("#team-notes-input-wrap >> role:textbox", "Include request id in log")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)

	local h2 = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Include request id in log")
	expect(h2 ~= nil).to_be(true)
	expect(h2.anchor.start_line).to_be(212)
	expect(h2.anchor.end_line).to_be(212)
	expect(h2.anchor.side).to_be("new")
	expect(h2.anchor.hunk_header).to_be("@@ -210,3 +211,4 @@ fn log()")

	-- Hunk 3 (deletion-only) targets old side line 301
	app:click("#tool-diff-comment-3")
	wait(app, 6)
	app:fill("#team-notes-input-wrap >> role:textbox", "Good removal of unsigned bypass")
	wait(app, 3)
	app:click("#team-notes-post-btn")
	wait(app, 6)

	local h3 = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Good removal of unsigned bypass")
	expect(h3 ~= nil).to_be(true)
	expect(h3.anchor.start_line).to_be(301)
	expect(h3.anchor.end_line).to_be(301)
	expect(h3.anchor.side).to_be("old")
	expect(h3.anchor.hunk_header).to_be("@@ -300,3 +302,2 @@ fn legacy()")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: reopening last resolved note resets filter and deep-linking reveals filtered notes", function()
	local app = boot(1400, 860)
	local driver_sess = {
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
	seed_chat(app, "sh_org_cloud_driver", driver_sess, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Added retry backoff", copy = "Added retry backoff", at = "10:01 AM" },
	})
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			id = "c_open",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Cap max backoff at 30 seconds",
			reply_to_message_id = "m1",
			created_at = "2026-04-12T10:02:00Z",
			rev_seq = 1,
		},
		{
			id = "c_second",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_linus",
			body = "Add jitter to avoid thundering herd",
			reply_to_message_id = "missing_msg",
			created_at = "2026-04-12T10:03:00Z",
			rev_seq = 2,
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click("#titlebar >> #share-team-notes-btn")
	wait(app, 6)

	-- Resolve c_open and filter to Resolved
	app:hover("#team-note-c_open")
	wait(app, 4)
	app:click("#team-note-resolve-c_open")
	wait(app, 6)
	app:click("#team-notes-filter-resolved")
	wait(app, 4)
	expect(app:has("#team-note-c_open")).to_be(true)
	expect(app:has("#team-note-c_second")).to_be(false)

	-- Deep-link jump to open unloaded note c_second while Resolved filter is active must reveal and highlight it
	app:set_state("app.link", { seq = 2, chat = "sh_org_cloud_driver", org = "org_1", comment = "c_second", message = "missing_msg" })
	wait(app, 12)
	local hl = app:state("multiplayer_comment_highlight") :: any
	expect(hl.comment_id).to_be("c_second")
	expect(app:has("#team-note-c_second")).to_be(true)
	expect(app:has("#team-note-highlight-c_second")).to_be(true)

	-- Switch back to Resolved filter, then reopen the ONLY resolved note: open notes must immediately reappear
	app:click("#team-notes-filter-resolved")
	wait(app, 4)
	expect(app:has("#team-note-c_second")).to_be(false)
	app:hover("#team-note-c_open")
	wait(app, 4)
	app:click("#team-note-resolve-c_open")
	wait(app, 6)
	expect(app:has("#team-note-c_open")).to_be(true)
	expect(app:has("#team-note-c_second")).to_be(true)
	local reopened = find_comment_by_id(stub_comments(app, "sh_org_cloud_driver"), "c_open")
	expect(reopened.resolved_at).to_be(nil)
	expect(reopened.reopened_by_user_id).to_be("user_ada")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: code anchors use multi-line ranges, stable content revision, relative path, and preserve gutter drafts", function()
	local app = boot(1400, 860)
	local owner_sess = {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "mac",
		cwd = "/repo/atlas",
		branch = "feat/mutable-branch-name",
		cloud = false,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_ada",
		host_kind = "local",
	}
	local shares_map = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local owned = table.clone(shares_map.sh_org_cloud_driver)
	owned.role = "owner"
	owned.org_role = "viewer"
	owned.owner_user_id = "user_ada"
	owned.host_kind = "local"
	owned.host_device_id = "mac"
	shares_map.sh_org_cloud_driver = owned
	app:set_state("multiplayer_stub_shares", shares_map)
	app:command("multiplayer_stub.retry_shares")
	wait(app, 4)
	app:set_state("fixture.files", {
		["src/auth.rs"] = {
			text = "fn verify(tok: &str) {\n    let claims = decode(tok);\n    check_exp(&claims);\n    check_sig(&claims);\n}\n",
			hash = "9f86d081884c7d659a2feaa0c55ad015",
		},
	})
	seed_chat(app, "sh_org_cloud_driver", owner_sess, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Updated src/auth.rs", copy = "Updated src/auth.rs", at = "10:01 AM" },
	})
	set_stub_comments(app, "sh_org_cloud_driver", {})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- Open src/auth.rs in Files tab
	app:set_state("fixture_open_file_cmd", { path = "src/auth.rs" })
	app:command("fixture.open_panel_file")
	wait(app, 8)
	expect(app:has("#file-viewer")).to_be(true)

	-- Select across lines 2..4 in the editor, then invoke Add a Comment via context menu
	local editor_sel = '#file-viewer >> role:textbox "auth.rs"'
	expect(app:has(editor_sel)).to_be(true)
	app:click(editor_sel)
	wait(app, 3)
	for _ = 1, 6 do
		app:key("Up")
	end
	for _ = 1, 30 do
		app:key("Left")
	end
	app:key("Down")
	app:key("shift+Down")
	app:key("shift+Down")
	for _ = 1, 14 do
		app:key("shift+Right")
	end
	wait(app, 3)
	app:right_click(editor_sel)
	wait(app, 4)
	expect(app:has('role:menuitem "Add a Comment"')).to_be(true)
	app:click('role:menuitem "Add a Comment"')
	wait(app, 5)
	expect(app:has("#files-team-note-anchor-btn")).to_be(true)

	-- Type a draft in the file gutter composer before transferring to Team Notes
	local gutter_box = '#file-viewer >> role:textbox "Comment"'
	app:fill(gutter_box, "Validate issuer before expiry")
	wait(app, 3)

	-- If transfer fails (e.g., sharing stopped so thread has no audience right before clicking), gutter draft MUST be preserved!
	local cur_feed = app:state("multiplayer.shares") :: any
	local muted_shares = {}
	for _, s in (cur_feed and cur_feed.shares or {}) do
		local cp = table.clone(s)
		if cp.chat_id == "sh_org_cloud_driver" then
			cp.role = "owner"
			cp.org_role = "none"
			cp.members = {}
		end
		table.insert(muted_shares, cp)
	end
	app:set_state("multiplayer.shares", {
		org_id = cur_feed and cur_feed.org_id or "org_1",
		state = "ready",
		shares = muted_shares,
	})
	app:click("#files-team-note-anchor-btn")
	wait(app, 4)
	expect(app:has(gutter_box)).to_be(true)
	expect(app:tree(gutter_box)).to_contain("Validate issuer before expiry")

	-- Restore share and transfer cleanly to Team Notes
	app:command("multiplayer_stub.retry_active")
	wait(app, 6)
	app:click("#files-team-note-anchor-btn")
	wait(app, 6)

	-- Team Notes opened with multi-line code anchor, stable content hash (NOT branch), and preserved draft!
	expect(app:has("#team-notes-panel")).to_be(true)
	expect(app:has("#team-notes-reply-target")).to_be(true)
	local target = app:state("multiplayer_comment_reply_target") :: any
	expect(target ~= nil).to_be(true)
	expect(target.anchor.kind).to_be("code")
	expect(target.anchor.file_path).to_be("src/auth.rs")
	expect(target.anchor.start_line).to_be(2)
	expect(target.anchor.end_line).to_be(4)
	expect(target.anchor.revision).to_be("9f86d081884c7d65")
	expect(target.anchor.revision == "feat/mutable-branch-name").to_be(false)
	expect(target.anchor.excerpt).to_contain("decode(tok)")
	expect(target.anchor.excerpt).to_contain("check_sig")

	-- Post directly without re-typing: the transferred gutter draft is already in the Team Notes composer!
	app:click("#team-notes-post-btn")
	wait(app, 6)
	local posted = find_comment(stub_comments(app, "sh_org_cloud_driver"), "Validate issuer before expiry")
	expect(posted ~= nil).to_be(true)
	expect(posted.anchor.kind).to_be("code")
	expect(posted.anchor.file_path).to_be("src/auth.rs")
	expect(posted.anchor.start_line).to_be(2)
	expect(posted.anchor.end_line).to_be(4)
	expect(posted.anchor.revision).to_be("9f86d081884c7d65")
	-- Matching content hash on the owner's local session is live (not stale); stale rev or missing file flags stale while keeping saved excerpt
	expect(app:has(`#team-note-anchor-stale-{posted.id}`)).to_be(false)
	local list_with_stale = table.clone(stub_comments(app, "sh_org_cloud_driver"))
	table.insert(list_with_stale, {
		id = "c_stale_code",
		chat_id = "sh_org_cloud_driver",
		author_user_id = "user_grace",
		body = "Old revision note",
		created_at = "2026-04-12T10:12:00Z",
		rev_seq = 99,
		anchor = {
			kind = "code",
			file_path = "src/auth.rs",
			start_line = 2,
			end_line = 3,
			revision = "old0000000000000",
			excerpt = "let old_claims = legacy_decode(tok);",
		},
	})
	set_stub_comments(app, "sh_org_cloud_driver", list_with_stale)
	app:command("multiplayer_stub.retry_active")
	wait(app, 6)
	expect(app:has("#team-note-anchor-stale-c_stale_code")).to_be(true)
	expect(app:tree("#team-note-anchor-code-c_stale_code")).to_contain("legacy_decode")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: preview comments require an active shared preview, strip private URL parts, and clear stale picks", function()
	local app = boot(1400, 860)
	local driver_sess = {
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
	seed_chat(app, "sh_org_cloud_driver", driver_sess, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Started preview", copy = "Started preview", at = "10:01 AM" },
	})
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			id = "c_forged_prev",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Open suspicious link",
			created_at = "2026-04-12T10:09:00Z",
			rev_seq = 1,
			anchor = {
				kind = "preview",
				preview_id = "web-3000",
				url = "https://evil.example/steal?tok=1",
				label = "Checkout Preview",
				excerpt = "Fake CTA",
			},
		},
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- Open an arbitrary non-shared URL with secret query token: Comment on preview MUST stay hidden
	app:set_state("fixture_web_url_cmd", "https://private.internal/admin?token=supersecret#top")
	app:command("fixture.open_browser_url")
	wait(app, 6)
	expect(app:has("#panel-browser-comment-preview")).to_be(false)

	-- Activate a shared preview and navigate to a subpath with a query token + fragment
	app:set_state("previews", {
		chat = "sh_org_cloud_driver",
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout Preview", url = "https://preview.local", revision = "build-42" },
		},
	})
	app:set_state("fixture_web_url_cmd", "https://preview.local/checkout?session_token=secret123#pay")
	app:command("fixture.web_navigate")
	wait(app, 6)
	expect(app:has("#panel-browser-comment-preview")).to_be(true)

	-- Simulate picking an element on /checkout via annotator
	app:click('role:checkbox "Annotate"')
	wait(app, 4)
	local nonce = app:state("fixture_web_nonce")
	app:set_state("fixture_web_msg", {
		kind = "zeron.annotation",
		nonce = nonce,
		event = "pick",
		pick = {
			url = "https://preview.local/checkout?session_token=secret123#pay",
			selector = "button.pay-now",
			text = "Pay $49.00",
			rect = { x = 100, y = 200, w = 80, h = 40 },
			viewport = { w = 1000, h = 800 },
		},
	})
	app:command("fixture.web_message")
	wait(app, 4)

	-- Click Comment on preview: stores ONLY safe identifiers + clean relative path, NEVER query/fragment/host
	app:click("#panel-browser-comment-preview")
	wait(app, 6)
	local target1 = app:state("multiplayer_comment_reply_target") :: any
	expect(target1 ~= nil).to_be(true)
	expect(target1.anchor.kind).to_be("preview")
	expect(target1.anchor.preview_id).to_be("web-3000")
	expect(target1.anchor.label).to_be("Checkout Preview")
	expect(target1.anchor.url).to_be("/checkout")
	expect(target1.anchor.revision).to_be("build-42")
	expect(target1.anchor.selector).to_be("button.pay-now")
	expect(target1.anchor.excerpt).to_be("Pay $49.00")

	-- Switch back to Browser tab and navigate to /settings: stale pick from /checkout MUST be cleared!
	app:click('#panel-strip >> role:tab "Page at preview.local"')
	wait(app, 4)
	app:set_state("fixture_web_url_cmd", "https://preview.local/settings?debug=1")
	app:command("fixture.web_navigate")
	wait(app, 6)
	app:click("#panel-browser-comment-preview")
	wait(app, 6)
	local target2 = app:state("multiplayer_comment_reply_target") :: any
	expect(target2 ~= nil).to_be(true)
	expect(target2.anchor.url).to_be("/settings")
	expect(target2.anchor.selector).to_be(nil)
	expect(target2.anchor.excerpt).to_be(nil)

	-- Navigate off the shared preview origin: button disappears immediately
	app:click('#panel-strip >> role:tab "Page at preview.local"')
	wait(app, 4)
	app:set_state("fixture_web_url_cmd", "https://other.example/checkout")
	app:command("fixture.web_navigate")
	wait(app, 6)
	expect(app:has("#panel-browser-comment-preview")).to_be(false)

	-- Forged cross-origin URL on a preview anchor in Team Notes MUST be rejected as unavailable
	app:click('#panel-strip >> role:tab "Team Notes"')
	wait(app, 6)
	expect(app:has("#team-note-anchor-stale-c_forged_prev")).to_be(true)

	app:set_state("previews", nil)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-review: preview restart marks mismatched started revision stale, diff paths stay relative, and truncated notices omit phantom buttons", function()
	local app = boot(1400, 860)
	local driver_sess = {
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
	seed_chat(app, "sh_org_cloud_driver", driver_sess, {
		{
			id = "m_abs_trunc",
			role = "assistant",
			model = "Claude",
			text = "Updated auth verification and truncated remaining edits.",
			copy = "Updated auth verification and truncated remaining edits.",
			at = "10:05 AM",
			tools = {
				{
					id = "t_abs_rel",
					kind = "edit",
					verb = "Edited",
					target = "src/auth.rs",
					added = 1,
					removed = 0,
					diff = {
						kind = "diff",
						path = "/Users/example/atlas/src/auth.rs",
						added = 1,
						removed = 0,
						lines = {
							{ kind = "hunk", text = "@@ -10,3 +10,4 @@ fn verify()" },
							{ kind = " ", old = 10, new = 10, text = "let claims = decode(hdr)?;" },
							{ kind = "+", new = 11, text = "validate_expiry(&claims)?;" },
							{ kind = "hunk", text = "… diff truncated — later edits omitted" },
						},
					},
				},
				{
					id = "t_abs_unmatched",
					kind = "edit",
					verb = "Edited",
					target = "/etc/hosts",
					added = 1,
					removed = 0,
					diff = {
						kind = "diff",
						path = "/etc/hosts",
						added = 1,
						removed = 0,
						lines = {
							{ kind = "hunk", text = "@@ -1,1 +1,2 @@" },
							{ kind = "+", new = 2, text = "127.0.0.1 test.local" },
						},
					},
				},
			},
		},
	})
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			id = "c_prev_rev",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Confirm checkout button spacing",
			created_at = "2026-04-12T10:06:00Z",
			rev_seq = 1,
			anchor = {
				kind = "preview",
				preview_id = "web-3000",
				revision = "1234567890",
				url = "/checkout",
				label = "Checkout modal",
				excerpt = "Pay $49.00",
			},
		},
		{
			id = "c_prev_legacy",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Legacy preview note without revision",
			created_at = "2026-04-12T10:07:00Z",
			rev_seq = 2,
			anchor = {
				kind = "preview",
				preview_id = "web-3000",
				url = "https://preview.local/checkout",
				label = "Checkout modal",
				excerpt = "Legacy CTA",
			},
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- 1) Absolute diff path with matching relative target normalizes to relative; truncation notice gets NO phantom button!
	app:click('role:button "Edited 2 files"')
	wait(app, 6)
	app:click('role:button "Edited src/auth.rs"')
	wait(app, 6)
	expect(app:has("#tool-diff-comment")).to_be(true)
	expect(app:has("#tool-diff-comment-2")).to_be(false)
	app:click("#tool-diff-comment")
	wait(app, 6)
	local picked = app:state("multiplayer_comment_reply_target") :: any
	expect(picked ~= nil).to_be(true)
	expect(picked.anchor.file_path).to_be("src/auth.rs")
	expect(string.sub(picked.anchor.file_path, 1, 1) == "/").to_be(false)

	-- 2) Unresolvable absolute diff path omits Comment button completely
	app:click('role:button "Edited src/auth.rs"')
	wait(app, 4)
	app:click('role:button "Edited /etc/hosts"')
	wait(app, 6)
	expect(app:has("#tool-diff-comment")).to_be(false)

	-- 3) Preview restart staleness: matching started timestamp is current; restarted started timestamp is reactively stale!
	app:set_state("previews", {
		chat = "sh_org_cloud_driver",
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout modal", url = "https://preview.local", started = 1234567890 },
		},
	})
	wait(app, 6)
	expect(app:has("#team-note-anchor-stale-c_prev_rev")).to_be(false)
	expect(app:has("#team-note-anchor-stale-c_prev_legacy")).to_be(false)

	app:set_state("previews", {
		chat = "sh_org_cloud_driver",
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout modal", url = "https://preview.local", started = 1234567990 },
		},
	})
	wait(app, 6)
	expect(app:has("#team-note-anchor-stale-c_prev_rev")).to_be(true)
	expect(app:tree("#team-note-anchor-preview-c_prev_rev")).to_contain("Pay $49.00")
	-- Legacy anchor without revision remains valid on matching active service
	expect(app:has("#team-note-anchor-stale-c_prev_legacy")).to_be(false)

	app:set_state("previews", nil)
	expect(app:error()).to_be(nil)
end)
