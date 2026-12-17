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
	app:click("#share-catch-up-btn")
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
