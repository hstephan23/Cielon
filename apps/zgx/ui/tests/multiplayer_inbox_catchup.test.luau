--!strict

local function wait(app: any, n: number?)
	app:frames((n or 4) * 3)
end

local function stub_sent(app: any): { any }
	return (app:state("fixture_sent") :: any) or {}
end

local function stub_record_visits(app: any, chat_id: string?): { any }
	local all = (app:state("multiplayer_stub_record_visit_calls") :: any) or {}
	if not chat_id then
		return all
	end
	local out = {}
	for _, entry in all do
		if entry.chat_id == chat_id then
			table.insert(out, entry)
		end
	end
	return out
end

local function stub_calls(app: any): { string }
	return (app:state("multiplayer_stub_calls") :: any) or {}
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

local function set_stub_comments(app: any, chat_id: string, list: { any })
	local map = table.clone((app:state("multiplayer_stub_comments") :: any) or {})
	map[chat_id] = list
	app:set_state("multiplayer_stub_comments", map)
	wait(app, 4)
end

local function set_inbox(app: any, list: { any })
	app:set_state("multiplayer_stub_inbox_notifications", list)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 4)
end

local function set_visits(app: any, map: { [string]: any })
	app:set_state("multiplayer_stub_visits", map)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 4)
end

local function set_active_user(app: any, user_id: string, name: string, email: string)
	local prev: any = app:state("account") or {}
	local next_a = table.clone(prev)
	next_a.user = {
		id = user_id,
		name = name,
		first_name = name,
		email = email,
	}
	app:set_state("account", next_a)
	wait(app, 5)
end

local function set_active_org(app: any, org_id: string?)
	local prev: any = app:state("account") or {}
	local next_a = table.clone(prev)
	next_a.organization_id = org_id
	app:set_state("account", next_a)
	wait(app, 5)
end

local function wait_modal_close(app: any)
	app:wait('"never shown"', { timeout_ms = 250 })
	app:frames(10)
end

test("multiplayer-inbox: paginates past 100 notifications, filters by kind and unread, marks read and all read, and converges across reconnect", function()
	local app = boot()
	local kinds = { "mention", "share_invited", "review_request", "pending_decision" }
	local list: { any } = {}
	local base_ts = 1760000000000
	-- Seed 115 notifications (108 unread, 7 already read) across all 4 kinds.
	for i = 1, 115 do
		local kind = kinds[((i - 1) % #kinds) + 1]
		local id = string.format("notif_%03d", i)
		local payload: { [string]: any } = {
			orgId = "org_1",
			title = "Org auth refactor",
		}
		if kind == "mention" then
			payload.commentId = `cmt_{i}`
			payload.bodyPreview = `Mention preview #{i}`
		elseif kind == "share_invited" then
			payload.role = "driver"
		elseif kind == "review_request" then
			payload.commentId = `rev_{i}`
			payload.bodyPreview = `Review item #{i}`
		else
			payload.decisionKind = "approval"
			payload.toolName = "Bash"
			payload.bodyPreview = `Approve command #{i}`
		end
		table.insert(list, {
			id = id,
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = kind,
			chat_id = "sh_org_cloud_driver",
			payload = payload,
			created_at = base_ts + i * 1000,
			read_at = if i <= 7 then base_ts + 999999 else nil,
		})
	end
	set_inbox(app, list)

	-- Sidebar shows Personal Inbox button and exact authoritative unread count > 100 (108).
	expect(app:has("#shared-inbox-btn")).to_be(true)
	expect(app:has("#shared-inbox-badge")).to_be(true)
	expect(app:tree("#shared-inbox-badge")).to_contain("108")

	-- Open Inbox modal: first page loads 50 items (newest first: notif_115 .. notif_066) and offers Load more.
	app:click("#shared-inbox-btn")
	wait(app, 6)
	expect(app:has("#inbox-modal-body")).to_be(true)
	expect(app:has("#inbox-row-notif_115")).to_be(true)
	expect(app:has("#inbox-row-notif_066")).to_be(true)
	expect(app:has("#inbox-row-notif_065")).to_be(false)
	expect(app:has("#inbox-load-more-btn")).to_be(true)

	-- Walk past 100 across two Load more clicks to reach the oldest item (notif_001).
	app:click("#inbox-load-more-btn")
	wait(app, 5)
	expect(app:has("#inbox-row-notif_016")).to_be(true)
	expect(app:has("#inbox-load-more-btn")).to_be(true)

	app:click("#inbox-load-more-btn")
	wait(app, 5)
	expect(app:has("#inbox-row-notif_001")).to_be(true)
	expect(app:has("#inbox-load-more-btn")).to_be(false)

	-- Filter by Decisions -> only pending_decision items appear (notif_112 is pending_decision, notif_115 is review_request).
	app:click("#inbox-filter-pending_decision")
	wait(app, 5)
	expect(app:has("#inbox-row-notif_112")).to_be(true)
	expect(app:has("#inbox-row-notif_115")).to_be(false)

	-- Filter by Reviews -> review_request items appear.
	app:click("#inbox-filter-review_request")
	wait(app, 5)
	expect(app:has("#inbox-row-notif_115")).to_be(true)
	expect(app:has("#inbox-row-notif_112")).to_be(false)

	-- Filter by Unread and mark one item read durably -> unread count decrements to 107 and item leaves Unread view.
	app:click("#inbox-filter-unread")
	wait(app, 5)
	expect(app:has("#inbox-mark-read-notif_115")).to_be(true)
	app:click("#inbox-mark-read-notif_115")
	wait(app, 5)
	expect(app:has("#inbox-row-notif_115")).to_be(false)
	expect(app:tree("#shared-inbox-badge")).to_contain("107")
	expect(#stub_record_visits(app)).to_be(0)

	-- Simulate disconnect -> disconnected callout shows -> remote read happens -> reconnect converges count to 106.
	app:set_state("multiplayer_stub_inbox_state", "disconnected")
	wait(app, 4)
	expect(app:has("#inbox-state-disconnected")).to_be(true)

	local updated = table.clone((app:state("multiplayer_stub_inbox_notifications") :: any) or {})
	for i, n in updated do
		if n.id == "notif_114" then
			local copy = table.clone(n)
			copy.read_at = base_ts + 500000
			updated[i] = copy
		end
	end
	app:set_state("multiplayer_stub_inbox_notifications", updated)
	app:set_state("multiplayer_stub_inbox_state", "ready")
	wait(app, 6)
	expect(app:has("#inbox-state-disconnected")).to_be(false)
	expect(app:tree("#shared-inbox-badge")).to_contain("106")
	expect(app:has("#inbox-row-notif_114")).to_be(false)

	-- Mark all read -> unread count drops to 0 and unread empty state renders.
	app:click("#inbox-mark-all-read-btn")
	wait(app, 5)
	expect(app:has("#shared-inbox-badge")).to_be(false)
	expect(app:has("#inbox-empty")).to_be(true)
	expect(#stub_record_visits(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-inbox: clicking review request opens target thread and highlights comment, and Team Notes can request review", function()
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
		{ id = "m_1", role = "user", text = "Initial prompt" },
		{ id = "m_2", role = "assistant", text = "Updated middleware auth checks." },
	})
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			seq = 1,
			rev_seq = 1,
			id = "cmt_jump_1",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Please double-check the refresh token TTL here.",
			reply_to_message_id = "m_2",
			mentions = {},
			created_at = 1760000100,
		},
	})
	set_inbox(app, {
		{
			id = "notif_rev_1",
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = "review_request",
			chat_id = "sh_org_cloud_driver",
			payload = {
				orgId = "org_1",
				commentId = "cmt_jump_1",
				replyToMessageId = "m_2",
				bodyPreview = "Please double-check the refresh token TTL here.",
			},
			created_at = 1760000100000,
			read_at = nil,
		},
	})

	-- Open Inbox from home and click the review request item.
	app:click("#shared-inbox-btn")
	wait(app, 5)
	expect(app:has("#inbox-item-notif_rev_1")).to_be(true)
	app:click("#inbox-item-notif_rev_1")
	wait_modal_close(app)

	-- Modal closes, thread opens, Team Notes highlights the exact comment, and notification is acknowledged.
	expect(app:state("screens/shell/inbox.luau::shell_inbox_open")).to_be(false)
	expect(app:tree('role:dialog "Personal inbox"')).to_contain("hidden")
	expect(app:has("#team-note-highlight-cmt_jump_1")).to_be(true)
	expect(app:has("#shared-inbox-badge")).to_be(false)
	expect(#stub_record_visits(app)).to_be(0)

	-- Exercise the Team Notes Request review button on cmt_jump_1 (revealed on note hover).
	app:hover("#team-note-cmt_jump_1")
	wait(app, 3)
	expect(app:has("#team-note-request-review-cmt_jump_1")).to_be(true)
	app:click("#team-note-request-review-cmt_jump_1")
	wait(app, 5)
	local found_req_call = false
	for _, entry in stub_calls(app) do
		if entry == "multiplayer.request_comment_review:sh_org_cloud_driver:cmt_jump_1" then
			found_req_call = true
			break
		end
	end
	expect(found_req_call).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-inbox: revocation, org switch, and user switch immediately stop exposing prior notifications", function()
	local app = boot()
	-- Add a second share in org_2 so org switch has a valid target there.
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local order = table.clone((app:state("multiplayer_stub_order") :: any) or {})
	shares.sh_org2_chat = {
		chat_id = "sh_org2_chat",
		org_id = "org_2",
		owner_user_id = "user_ada",
		host_kind = "org_cloud",
		title = "Org Two Thread",
		org_role = "viewer",
		local_terminal_opt_in = false,
		local_write_opt_in = false,
		owner_only_approvals = true,
		frozen = false,
		acl_version = 1,
		role = "owner",
		members = { { user_id = "user_grace", role = "viewer" } },
	}
	table.insert(order, "sh_org2_chat")
	app:set_state("multiplayer_stub_shares", shares)
	app:set_state("multiplayer_stub_order", order)
	wait(app, 3)

	set_inbox(app, {
		{
			id = "n_org1_ada_unread",
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = "mention",
			chat_id = "sh_org_cloud_driver",
			payload = { orgId = "org_1", bodyPreview = "Org1 unread mention" },
			created_at = 1760000200000,
			read_at = nil,
		},
		{
			id = "n_org1_ada_read",
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = "mention",
			chat_id = "sh_org_cloud_driver",
			payload = { orgId = "org_1", bodyPreview = "Org1 historical read mention" },
			created_at = 1760000100000,
			read_at = 1760000150000,
		},
		{
			id = "n_org1_grace",
			recipient_user_id = "user_grace",
			actor_user_id = "user_ada",
			kind = "review_request",
			chat_id = "sh_org_cloud_driver",
			payload = { orgId = "org_1", bodyPreview = "Grace private review ping" },
			created_at = 1760000250000,
			read_at = nil,
		},
		{
			id = "n_org2_ada",
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = "share_invited",
			chat_id = "sh_org2_chat",
			payload = { orgId = "org_2", title = "Org Two Thread", role = "driver" },
			created_at = 1760000300000,
			read_at = nil,
		},
	})

	-- Ada in org_1 sees ONLY her org_1 items (not Grace's, not org_2's).
	app:click("#shared-inbox-btn")
	wait(app, 5)
	expect(app:has("#inbox-row-n_org1_ada_unread")).to_be(true)
	expect(app:has("#inbox-row-n_org1_ada_read")).to_be(true)
	expect(app:has("#inbox-row-n_org1_grace")).to_be(false)
	expect(app:has("#inbox-row-n_org2_ada")).to_be(false)
	expect(app:tree("#shared-inbox-badge")).to_contain("1")

	-- Switch to org_2 -> org_1 items vanish immediately and org_2 item appears.
	set_active_org(app, "org_2")
	wait(app, 5)
	expect(app:has("#inbox-row-n_org1_ada_unread")).to_be(false)
	expect(app:has("#inbox-row-n_org1_ada_read")).to_be(false)
	expect(app:has("#inbox-row-n_org2_ada")).to_be(true)

	-- Switch back to org_1 and then switch user to Grace -> Ada's items vanish and Grace sees hers.
	set_active_org(app, "org_1")
	wait(app, 5)
	set_active_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	wait(app, 5)
	expect(app:has("#inbox-row-n_org1_ada_unread")).to_be(false)
	expect(app:has("#inbox-row-n_org1_grace")).to_be(true)

	-- Switch back to Ada and revoke access to sh_org_cloud_driver -> BOTH read and unread items disappear immediately.
	set_active_user(app, "user_ada", "Ada Lovelace", "ada@acme.dev")
	wait(app, 5)
	expect(app:has("#inbox-row-n_org1_ada_unread")).to_be(true)
	expect(app:has("#inbox-row-n_org1_ada_read")).to_be(true)

	local after_revoke = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	after_revoke.sh_org_cloud_driver = nil
	app:set_state("multiplayer_stub_shares", after_revoke)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 5)
	expect(app:has("#inbox-row-n_org1_ada_unread")).to_be(false)
	expect(app:has("#inbox-row-n_org1_ada_read")).to_be(false)
	expect(app:has("#shared-inbox-badge")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-catch-up: builds local source-backed Decisions, Work done, and Open questions since previous visit with zero model calls", function()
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
		ask = {
			request = "req_ap_1",
			kind = "approval",
			approval = { tool = "Bash", summary = "cargo test --workspace" },
		},
	}
	seed_chat(app, "sh_org_cloud_driver", sess, {
		{ id = "m1", role = "user", text = "Earlier prompt before last visit" },
		{ id = "m2", role = "assistant", text = "Earlier reply before last visit" },
		{ id = "m3", role = "user", text = "Please address Grace's review" },
		{ id = "m4", role = "assistant", text = "Refactored token refresh logic" },
		{ id = "m5", role = "user", human_only = true, author_name = "Grace Hopper", text = "@ada should we keep the fallback path?" },
		{ id = "m6", role = "assistant", text = "Added null guard per Grace's review" },
	})
	set_stub_comments(app, "sh_org_cloud_driver", {
		{
			seq = 2,
			rev_seq = 2,
			id = "c_old",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Old comment before previous visit",
			mentions = {},
			created_at = 1760000010,
		},
		{
			seq = 5,
			rev_seq = 5,
			id = "c_res",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_ada",
			body = "Use short-lived tokens",
			mentions = {},
			created_at = 1760000100,
			resolved_at = 1760000120,
			resolved_by_user_id = "user_grace",
		},
		{
			seq = 6,
			rev_seq = 6,
			id = "c_reopen",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Check Safari cookie SameSite flag",
			mentions = {},
			created_at = 1760000130,
			reopened_at = 1760000150,
			reopened_by_user_id = "user_alan",
		},
		{
			seq = 7,
			rev_seq = 7,
			id = "c_reviewed",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Guard nil session in middleware",
			mentions = {},
			created_at = 1760000160,
			reviewed_request_message_id = "m3",
			reviewed_result_message_id = "m6",
			reviewed_by_user_id = "user_ada",
			reviewed_at = 1760000170,
		},
		{
			seq = 8,
			rev_seq = 8,
			id = "c_open",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Should we also rotate signing keys?",
			reply_to_message_id = "m4",
			mentions = {},
			created_at = 1760000180,
		},
	})
	-- Seed an unread notification too to verify Catch me up never alters notification read_at.
	set_inbox(app, {
		{
			id = "n_keep_unread",
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = "mention",
			chat_id = "sh_org_cloud_driver",
			payload = { orgId = "org_1", commentId = "c_open", bodyPreview = "Should we also rotate signing keys?" },
			created_at = 1760000180000,
			read_at = nil,
		},
	})
	set_visits(app, {
		["org_1:user_ada:sh_org_cloud_driver"] = {
			chat_id = "sh_org_cloud_driver",
			user_id = "user_ada",
			last_visited_at = 1760000050000,
			last_message_id = "m2",
			last_comment_seq = 3,
			last_reaction_seq = 0,
			updated_at = 1760000050000,
		},
	})

	-- Open the shared thread; Catch me up button and unseen badge appear.
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	expect(app:has("#share-catch-up-btn")).to_be(true)
	expect(app:has("#share-catch-up-badge")).to_be(true)
	expect(#stub_sent(app)).to_be(0)
	expect(#stub_record_visits(app)).to_be(0)

	-- Open Catch me up modal.
	app:click("#share-catch-up-btn")
	wait(app, 5)
	expect(app:has("#catch-up-modal-body")).to_be(true)
	expect(app:has("#catch-up-local-note")).to_be(true)

	-- Verify older items before previous visit are excluded.
	expect(app:has("#catch-up-item-work_msg-m2")).to_be(false)
	expect(app:has("#catch-up-item-open_note-c_old")).to_be(false)

	-- Verify Decisions section: pending approval, resolved by Grace, reopened by Alan.
	expect(app:has("#catch-up-section-decisions")).to_be(true)
	local decisions_tree = app:tree("#catch-up-section-decisions")
	expect(decisions_tree).to_contain("Bash")
	expect(decisions_tree).to_contain("Grace")
	expect(decisions_tree).to_contain("Alan")

	-- Verify Work done section: reviewed result and new assistant reply.
	expect(app:has("#catch-up-section-work")).to_be(true)
	expect(app:has("#catch-up-jump-result-review_result-c_reviewed")).to_be(true)
	expect(app:has("#catch-up-jump-work_msg-m4")).to_be(true)

	-- Verify Questions still open section: open Team Note + inline human question.
	expect(app:has("#catch-up-section-questions")).to_be(true)
	expect(app:has("#catch-up-jump-open_note-c_open")).to_be(true)
	expect(app:has("#catch-up-jump-human_q-m5")).to_be(true)

	-- Click a source jump link -> closes Catch me up and highlights target note in Team Notes.
	app:wheel("#catch-up-sections", { dy = 400 })
	wait(app, 3)
	app:click("#catch-up-jump-open_note-c_open")
	wait_modal_close(app)
	expect(app:state("screens/chat/catch_up.luau::chat_catch_up_open")).to_be(false)
	expect(app:tree('role:dialog "Catch me up"')).to_contain("hidden")
	expect(app:has("#team-note-highlight-c_open")).to_be(true)
	expect(#stub_record_visits(app)).to_be(0)

	-- Reopen Catch me up and click Mark caught up -> records visit cursor, clears summary, keeps inbox unread separate, zero model calls.
	app:click("#share-catch-up-btn")
	wait(app, 5)
	app:click("#catch-up-mark-seen-btn")
	wait(app, 6)
	local visits_recorded = stub_record_visits(app)
	expect(#visits_recorded).to_be(1)
	expect(visits_recorded[1].chat_id).to_be("sh_org_cloud_driver")
	expect(visits_recorded[1].last_message_id).to_be("m6")
	expect(visits_recorded[1].last_comment_seq).to_be(8)
	-- Past work, notes, and resolved/reopened decisions clear immediately while an unresolved live approval stays surfaced.
	expect(app:has("#catch-up-section-work")).to_be(false)
	expect(app:has("#catch-up-section-questions")).to_be(false)
	expect(app:has("#catch-up-item-resolved-c_res")).to_be(false)
	expect(app:has("#catch-up-item-ask-req_ap_1")).to_be(true)
	-- Once the live approval is resolved, Catch me up transitions immediately to the empty caught-up state.
	local cleared_sess = table.clone(sess)
	cleared_sess.ask = nil
	seed_chat(app, "sh_org_cloud_driver", cleared_sess, {
		{ id = "m1", role = "user", text = "Earlier prompt before last visit" },
		{ id = "m2", role = "assistant", text = "Earlier reply before last visit" },
		{ id = "m3", role = "user", text = "Please address Grace's review" },
		{ id = "m4", role = "assistant", text = "Refactored token refresh logic" },
		{ id = "m5", role = "user", human_only = true, author_name = "Grace Hopper", text = "@ada should we keep the fallback path?" },
		{ id = "m6", role = "assistant", text = "Added null guard per Grace's review" },
	})
	expect(app:has("#catch-up-empty")).to_be(true)
	expect(app:has("#catch-up-mark-seen-btn")).to_be(false)
	expect(app:has("#shared-inbox-badge")).to_be(true)
	expect(#stub_sent(app)).to_be(0)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-catch-up: failed, loading, disconnected, or partial loads never advance visit cursor and keep per-viewer history separate", function()
	local app = boot()
	local base_msgs = {
		{ id = "m1", role = "user", text = "Original turn" },
		{ id = "m2", role = "assistant", text = "New work after visit" },
	}
	local base_comments = {
		{
			seq = 1,
			rev_seq = 1,
			id = "c1",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Old note",
			mentions = {},
			created_at = 1760000010,
		},
		{
			seq = 4,
			rev_seq = 4,
			id = "c2",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_grace",
			body = "Unseen follow-up question?",
			mentions = {},
			created_at = 1760000200,
		},
	}
	set_stub_comments(app, "sh_org_cloud_driver", base_comments)
	set_visits(app, {
		["org_1:user_ada:sh_org_cloud_driver"] = {
			chat_id = "sh_org_cloud_driver",
			user_id = "user_ada",
			last_visited_at = 1760000050000,
			last_message_id = "m1",
			last_comment_seq = 1,
			last_reaction_seq = 0,
			updated_at = 1760000050000,
		},
		["org_1:user_grace:sh_org_cloud_driver"] = {
			chat_id = "sh_org_cloud_driver",
			user_id = "user_grace",
			last_visited_at = 1760000050000,
			last_message_id = "m1",
			last_comment_seq = 1,
			last_reaction_seq = 0,
			updated_at = 1760000050000,
		},
	})

	-- Case 1: Comments stream disconnected -> partial notice renders, Mark caught up disabled, leaving NEVER calls record_visit.
	seed_chat(app, "sh_org_cloud_driver", {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		shared = true,
		role = "driver",
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, base_msgs)
	app:set_state("multiplayer_stub_comments_state", "disconnected")
	wait(app, 3)

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click("#share-popover-trigger")
	wait(app, 5)
	app:click("#share-menu-catch-up")
	wait(app, 5)
	expect(app:has("#catch-up-partial-notice")).to_be(true)
	app:click("#catch-up-mark-seen-btn")
	wait(app, 4)
	expect(#stub_record_visits(app, "sh_org_cloud_driver")).to_be(0)
	-- Close modal and navigate away to another chat -> departure MUST NOT advance cursor.
	app:key("Escape")
	wait_modal_close(app)
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	expect(#stub_record_visits(app, "sh_org_cloud_driver")).to_be(0)

	-- Case 2: Transcript partial/loading -> leaving NEVER calls record_visit.
	app:set_state("multiplayer_stub_comments_state", "ready")
	seed_chat(app, "sh_org_cloud_driver", {
		id = "sh_org_cloud_driver",
		state = "ready",
		partial = true,
		title = "Org auth refactor",
		shared = true,
		role = "driver",
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, base_msgs)
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	expect(#stub_record_visits(app, "sh_org_cloud_driver")).to_be(0)

	-- Case 3: Complete successful load -> leaving records Ada's visit cleanly.
	seed_chat(app, "sh_org_cloud_driver", {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		shared = true,
		role = "driver",
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, base_msgs)
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	expect(app:has("#share-catch-up-badge")).to_be(true)
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	local recorded = stub_record_visits(app, "sh_org_cloud_driver")
	expect(#recorded).to_be(1)
	expect(recorded[1].user_id).to_be("user_ada")
	expect(recorded[1].last_message_id).to_be("m2")
	expect(recorded[1].last_comment_seq).to_be(4)

	-- Case 4: Per-viewer separation -> switching to Grace still shows unseen m2 & c2 for Grace!
	set_active_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	wait(app, 5)
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	expect(app:has("#share-catch-up-badge")).to_be(true)
	app:click("#share-catch-up-btn")
	wait(app, 5)
	expect(app:has("#catch-up-jump-work_msg-m2")).to_be(true)
	expect(app:has("#catch-up-jump-open_note-c2")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-inbox: defers jump read ack until session ready, cancels on failed open or navigation away, and allows explicit mark read", function()
	local app = boot()
	local cid = "sh_org_cloud_driver"
	local pending_item = {
		id = "live_req_missing",
		recipient_user_id = "user_ada",
		actor_user_id = "user_grace",
		kind = "pending_decision",
		chat_id = cid,
		payload = {
			orgId = "org_1",
			decisionId = "dec_missing_1",
			decisionKind = "question",
			replyToMessageId = "m2",
			bodyPreview = "Choose a color",
		},
		created_at = 1760000111000,
	}

	-- Case 1: Target chat opens in "missing" state -> must stay unread.
	seed_chat(app, cid, {
		id = cid,
		state = "missing",
		title = "Org auth refactor",
		shared = true,
		role = "driver",
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, {})
	set_inbox(app, { pending_item })
	app:click("#shared-inbox-btn")
	wait(app, 6)
	expect(app:has("#inbox-item-live_req_missing")).to_be(true)
	app:click("#inbox-item-live_req_missing")
	wait_modal_close(app)
	local stored1: any = app:state("multiplayer_stub_inbox_notifications")
	expect(stored1[1].read_at).to_be(nil)
	expect(app:has("#shared-inbox-badge")).to_be(true)

	-- Case 2: Target chat stays "loading" and user navigates away -> cancels deferred ack, stays unread.
	seed_chat(app, cid, {
		id = cid,
		state = "loading",
		title = "Org auth refactor",
		shared = true,
		role = "driver",
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, {})
	app:click("#shared-inbox-btn")
	wait(app, 6)
	app:click("#inbox-item-live_req_missing")
	wait_modal_close(app)
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	seed_chat(app, cid, {
		id = cid,
		state = "ready",
		title = "Org auth refactor",
		shared = true,
		role = "driver",
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, {
		{ id = "m1", role = "user", text = "Hello" },
	})
	local stored2: any = app:state("multiplayer_stub_inbox_notifications")
	expect(stored2[1].read_at).to_be(nil)
	expect(app:has("#shared-inbox-badge")).to_be(true)

	-- Case 3: Explicit Mark read still works directly without requiring target session open.
	app:click("#shared-inbox-btn")
	wait(app, 6)
	expect(app:has("#inbox-mark-read-live_req_missing")).to_be(true)
	app:click("#inbox-mark-read-live_req_missing")
	wait(app, 5)
	local stored3: any = app:state("multiplayer_stub_inbox_notifications")
	expect(stored3[1].read_at ~= nil).to_be(true)
	expect(app:has("#shared-inbox-badge")).to_be(false)

	-- Case 4: Delayed loading -> ready under same scope confirms deferred read ack.
	local ready_item = {
		id = "live_req_delayed",
		recipient_user_id = "user_ada",
		actor_user_id = "user_grace",
		kind = "mention",
		chat_id = cid,
		payload = { orgId = "org_1", bodyPreview = "Ready check" },
		created_at = 1760000120000,
	}
	seed_chat(app, cid, {
		id = cid,
		state = "loading",
		title = "Org auth refactor",
		shared = true,
		role = "driver",
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, {})
	set_inbox(app, { ready_item })
	app:click("#inbox-item-live_req_delayed")
	wait_modal_close(app)
	local stored4a: any = app:state("multiplayer_stub_inbox_notifications")
	expect(stored4a[1].read_at).to_be(nil)
	seed_chat(app, cid, {
		id = cid,
		state = "ready",
		title = "Org auth refactor",
		shared = true,
		role = "driver",
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, {
		{ id = "m1", role = "user", text = "Loaded" },
	})
	local stored4b: any = app:state("multiplayer_stub_inbox_notifications")
	expect(stored4b[1].read_at ~= nil).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-inbox: reconciles server clears, demotion, older pages, unread-only snapshots, and late HTTP page vs WS/auth races", function()
	local app = boot()
	local cid = "sh_org_cloud_driver"

	-- Build 55 items so page 2 exists:
	-- #1 (newest): live pending_decision
	-- #2: already-read mention (must survive unread-only hello snapshot!)
	-- #3..#54: older read mentions
	-- #55 (page 2): unread mention on page 2 + unread review_request on page 2
	local list: { any } = {
		{
			id = "live_dec",
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = "pending_decision",
			chat_id = cid,
			payload = { orgId = "org_1", decisionId = "d_live", decisionKind = "question", bodyPreview = "Pick strategy" },
			created_at = 1760000500000,
		},
		{
			id = "read_hist_top",
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = "mention",
			chat_id = cid,
			payload = { orgId = "org_1", bodyPreview = "Historical read note" },
			created_at = 1760000499000,
			read_at = 1760000499500,
		},
	}
	for i = 3, 53 do
		table.insert(list, {
			id = string.format("hist_%03d", i),
			recipient_user_id = "user_ada",
			actor_user_id = "user_grace",
			kind = "mention",
			chat_id = cid,
			payload = { orgId = "org_1", bodyPreview = `Old note {i}` },
			created_at = 1760000499000 - i * 1000,
			read_at = 1760000499500,
		})
	end
	table.insert(list, {
		id = "p2_review_req",
		recipient_user_id = "user_ada",
		actor_user_id = "user_grace",
		kind = "review_request",
		chat_id = cid,
		payload = { orgId = "org_1", bodyPreview = "Page 2 review request" },
		created_at = 1760000400000,
	})
	table.insert(list, {
		id = "p2_unread_mention",
		recipient_user_id = "user_ada",
		actor_user_id = "user_grace",
		kind = "mention",
		chat_id = cid,
		payload = { orgId = "org_1", bodyPreview = "Page 2 remote read target" },
		created_at = 1760000399000,
	})

	set_inbox(app, list)
	app:click("#shared-inbox-btn")
	wait(app, 6)
	expect(app:has("#inbox-item-live_dec")).to_be(true)
	expect(app:has("#inbox-item-read_hist_top")).to_be(true)
	expect(app:has("#inbox-load-more-btn")).to_be(true)

	-- Load page 2.
	app:click("#inbox-load-more-btn")
	wait(app, 6)
	expect(app:has("#inbox-item-p2_review_req")).to_be(true)
	expect(app:has("#inbox-item-p2_unread_mention")).to_be(true)

	-- 1. Unread-only WS hello snapshot (containing ONLY unread items, omitting read_hist_top!)
	--    after server clears live_dec -> live_dec disappears while read_hist_top STAYS intact!
	app:set_state("multiplayer_stub_inbox_live_override", {
		unread_only_hello = true,
		unread_count = 2,
		notifications = {
			list[54], -- p2_review_req
			list[55], -- p2_unread_mention
		},
	})
	wait(app, 6)
	expect(app:has("#inbox-item-live_dec")).to_be(false)
	expect(app:has("#inbox-item-read_hist_top")).to_be(true)

	-- 2. Remote read of older page 2 item via WS sync updates page 2 row without losing read history.
	app:set_state("multiplayer_stub_inbox_live_override", {
		unread_count = 1,
		notifications = { list[54] },
		last_sync = {
			unread_count = 1,
			read_ids = { "p2_unread_mention" },
			read_at = 1760000510000,
		},
	})
	wait(app, 6)
	expect(app:has("#inbox-item-p2_unread_mention")).to_be(true)
	expect(app:has("#inbox-mark-read-p2_unread_mention")).to_be(false)
	expect(app:has("#inbox-item-read_hist_top")).to_be(true)

	-- 3. Demoting Ada from driver to viewer on cid immediately removes page 2 review_request from open Inbox!
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local demoted = table.clone(shares[cid])
	demoted.role = "viewer"
	shares[cid] = demoted
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 6)
	expect(app:has("#inbox-item-p2_review_req")).to_be(false)
	expect(app:has("#inbox-item-read_hist_top")).to_be(true)

	-- Restore driver role and clear live override for HTTP vs WS race check.
	demoted.role = "driver"
	shares[cid] = demoted
	app:set_state("multiplayer_stub_shares", shares)
	app:set_state("multiplayer_stub_inbox_live_override", nil)
	app:key("Escape")
	wait_modal_close(app)

	-- 4. Late HTTP list_notifications page must not resurrect a decision cleared by WS while in flight.
	local fresh_dec = {
		id = "race_dec",
		recipient_user_id = "user_ada",
		actor_user_id = "user_grace",
		kind = "pending_decision",
		chat_id = cid,
		payload = { orgId = "org_1", decisionId = "d_race", decisionKind = "question", bodyPreview = "Stale HTTP row" },
		created_at = 1760000600000,
	}
	set_inbox(app, { fresh_dec })
	app:command("multiplayer_stub.hold_next_op")
	app:click("#shared-inbox-btn")
	wait(app, 4)
	-- While HTTP list_notifications is held with fresh_dec, WS clears fresh_dec on server!
	set_inbox(app, {})
	-- Now the stale HTTP page finishes -> fresh_dec must NOT resurrect!
	app:command("multiplayer_stub.finish_held_ops")
	wait(app, 6)
	expect(app:has("#inbox-item-race_dec")).to_be(false)
	expect(app:has("#shared-inbox-badge")).to_be(false)

	-- 5. Auth/org change while HTTP list_notifications is in flight discards the stale org's page.
	app:key("Escape")
	wait_modal_close(app)
	set_inbox(app, { fresh_dec })
	app:command("multiplayer_stub.hold_next_op")
	app:click("#shared-inbox-btn")
	wait(app, 4)
	set_active_org(app, "org_2")
	app:command("multiplayer_stub.finish_held_ops")
	wait(app, 6)
	expect(app:has("#inbox-item-race_dec")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-catch-up: uses numeric timestamps on missing baseline, guards un-timestamped windows, and excludes prose edits of older resolutions/results", function()
	local app = boot()
	local cid = "sh_org_cloud_driver"
	local sess = {
		id = cid,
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
	}

	-- Case 1: Baseline message is unloaded; desktop assistant rows carry numeric started (seconds)
	-- and desktop user rows carry numeric created_at (ms) alongside localized `at`.
	seed_chat(app, cid, sess, {
		{ id = "u_old", role = "user", created_at = 1760000000500, at = "Oct 9, 9:33 AM", text = "Old question?" },
		{ id = "a_old", role = "assistant", started = 1760000001, at = "Oct 9, 9:33 AM", text = "Old reply" },
		{ id = "u_new", role = "user", human_only = true, author_name = "Grace Hopper", created_at = 1760000090000, at = "Oct 9, 9:34 AM", text = "@ada check this?" },
		{ id = "a_new", role = "assistant", started = 1760000100, at = "Oct 9, 9:35 AM", text = "New reply", copy = "New reply", streaming = false },
	})
	set_stub_comments(app, cid, {})
	set_visits(app, {
		["org_1:user_ada:sh_org_cloud_driver"] = {
			chat_id = cid,
			user_id = "user_ada",
			last_visited_at = 1760000050000,
			last_message_id = "unloaded_prev",
			last_comment_seq = 3,
			last_reaction_seq = 0,
			updated_at = 1760000050000,
		},
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click("#share-catch-up-btn")
	wait(app, 5)
	expect(app:has("#catch-up-item-work_msg-a_old")).to_be(false)
	expect(app:has("#catch-up-item-work_msg-a_new")).to_be(true)
	expect(app:has("#catch-up-item-human_q-u_new")).to_be(true)
	app:key("Escape")
	wait_modal_close(app)

	-- Case 2: Un-timestamped window with missing baseline must NOT advance cursor on departure.
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 5)
	local before_un_ts = #stub_record_visits(app, cid)
	set_visits(app, {
		["org_1:user_ada:sh_org_cloud_driver"] = {
			chat_id = cid,
			user_id = "user_ada",
			last_visited_at = 1760000050000,
			last_message_id = "unloaded_missing",
			last_comment_seq = 3,
			last_reaction_seq = 0,
			updated_at = 1760000050000,
		},
	})
	seed_chat(app, cid, sess, {
		{ id = "m_loc_only", role = "assistant", at = "Oct 9, 9:35 AM", text = "No numeric timestamp" },
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)
	expect(#stub_record_visits(app, cid)).to_be(before_un_ts)

	-- Case 3: Body prose edit of previously resolved/reviewed note does not re-report old resolution or result.
	set_visits(app, {
		["org_1:user_ada:sh_org_cloud_driver"] = {
			chat_id = cid,
			user_id = "user_ada",
			last_visited_at = 1760000050000,
			last_message_id = "m2",
			last_comment_seq = 3,
			last_reaction_seq = 0,
			updated_at = 1760000050000,
		},
	})
	seed_chat(app, cid, sess, {
		{ id = "m1", role = "user", created_at = 1760000000000, text = "Prompt" },
		{ id = "m2", role = "assistant", created_at = 1760000010000, text = "Already seen result" },
	})
	set_stub_comments(app, cid, {
		{
			id = "old_note",
			seq = 1,
			rev_seq = 4,
			chat_id = cid,
			body = "Updated spelling only",
			author_user_id = "user_ada",
			created_at = 1760000000,
			edited_at = 1760000105,
			resolved_at = 1760000020,
			resolved_by_user_id = "user_grace",
			reviewed_at = 1760000010,
			reviewed_result_message_id = "m2",
			reviewed_request_message_id = "m1",
		},
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	expect(app:has("#share-catch-up-btn")).to_be(false)
	app:click("#share-popover-trigger")
	wait(app, 5)
	app:click("#share-menu-catch-up")
	wait(app, 5)
	expect(app:has("#catch-up-item-resolved-old_note")).to_be(false)
	expect(app:has("#catch-up-item-review_result-old_note")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-catch-up: preserves completed boundary across streaming replies, synthetic rows, leaving, completion while away, and returning", function()
	local app = boot()
	local cid = "sh_org_cloud_driver"
	local sess = {
		id = cid,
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
	}
	local m1 = { id = "m1", role = "user", created_at = 1760000040000, text = "Choose the color" }
	local sw = { id = "sw_1", role = "switch", text = "" }
	local optimistic = { id = "pending_u", role = "user", here = true, held = true, text = "Unsent local draft" }
	local m2_streaming = {
		id = "m2",
		role = "assistant",
		text = "Partial reply...",
		started = 1760000100,
		created_at = 1760000100000,
		streaming = true,
	}

	set_visits(app, {
		["org_1:user_ada:sh_org_cloud_driver"] = {
			chat_id = cid,
			user_id = "user_ada",
			last_visited_at = 1760000050000,
			last_message_id = "m1",
			last_comment_seq = 1,
			last_reaction_seq = 0,
			updated_at = 1760000050000,
		},
	})
	set_stub_comments(app, cid, {
		{
			id = "c_live",
			seq = 2,
			rev_seq = 2,
			chat_id = cid,
			author_user_id = "user_grace",
			body = "Note added while streaming",
			created_at = 1760000090,
		},
	})
	seed_chat(app, cid, sess, { m1, sw, optimistic, m2_streaming })

	-- Open while m2 is still streaming, press Mark caught up, then leave.
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click("#share-catch-up-btn")
	wait(app, 5)
	app:click("#catch-up-mark-seen-btn")
	wait(app, 6)
	app:key("Escape")
	wait_modal_close(app)
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 6)

	-- Neither Mark caught up nor departure may record m2 (streaming), sw_1 (synthetic), or pending_u (transient)!
	local calls_recorded = stub_record_visits(app, cid)
	expect(#calls_recorded >= 1).to_be(true)
	for _, call in calls_recorded do
		expect(call.last_message_id).to_be("m1")
		expect(call.visited_at < 1760000100000).to_be(true)
	end

	-- While Ada is away on sh_direct_viewer, m2 finishes streaming!
	local m2_done = {
		id = "m2",
		role = "assistant",
		text = "Finished choosing blue!",
		copy = "Finished choosing blue!",
		started = 1760000100,
		created_at = 1760000100000,
		at = "Oct 9, 9:35 AM",
		streaming = false,
	}
	seed_chat(app, cid, sess, { m1, sw, m2_done })

	-- Returning to the thread MUST surface the newly completed m2 in Catch me up -> Work done!
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	expect(app:has("#share-catch-up-badge")).to_be(true)
	app:click("#share-catch-up-btn")
	wait(app, 5)
	expect(app:has("#catch-up-item-work_msg-m2")).to_be(true)
	expect(app:error()).to_be(nil)
end)
