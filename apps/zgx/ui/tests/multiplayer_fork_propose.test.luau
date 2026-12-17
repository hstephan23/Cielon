--!strict

local function wait(app: any, n: number?)
	app:frames((n or 4) * 3)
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

local function set_proposals(app: any, chat_id: string, list: { any }, room_head: number?)
	local cur = table.clone((app:state("multiplayer_stub_proposals") :: any) or {})
	cur[chat_id] = list
	app:set_state("multiplayer_stub_proposals", cur)
	if room_head ~= nil then
		local heads = table.clone((app:state("multiplayer_stub_proposals_room_head") :: any) or {})
		heads[chat_id] = room_head
		app:set_state("multiplayer_stub_proposals_room_head", heads)
	end
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 5)
end

local function stub_proposals(app: any, chat_id: string): { any }
	local all: any = app:state("multiplayer_stub_proposals") or {}
	return all[chat_id] or {}
end

local function stub_shares(app: any): { [string]: any }
	return (app:state("multiplayer_stub_shares") :: any) or {}
end

local function stub_sent(app: any): { any }
	return (app:state("fixture_sent") :: any) or {}
end

local link_seq = 0

local function set_user(app: any, id: string, first_name: string, email: string)
	local cur: any = app:state("account") or {}
	local next_a = table.clone(cur)
	next_a.user = {
		id = id,
		first_name = first_name,
		email = email,
	}
	app:set_state("account", next_a)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 5)
end

local function set_share_role(app: any, chat_id: string, role: string, frozen: boolean?)
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local s = shares[chat_id]
	if s then
		local copy = table.clone(s)
		copy.role = role
		if frozen ~= nil then
			copy.frozen = frozen
		end
		shares[chat_id] = copy
		app:set_state("multiplayer_stub_shares", shares)
		app:command("multiplayer_stub.sync_inbox")
		wait(app, 5)
	end
end

local function revoke_share(app: any, chat_id: string)
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	shares[chat_id] = nil
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 5)
end

local function open_chat(app: any, chat_id: string)
	link_seq += 1
	app:set_state("app.link", { seq = link_seq, chat = chat_id })
	wait(app, 8)
end

local function make_private_fork_messages(): { any }
	return {
		{
			id = "m_base",
			role = "assistant",
			model = "Claude",
			text = "Original shared baseline response.",
			copy = "Original shared baseline response.",
			at = "10:00 AM",
		},
		{
			id = "fork:fork_priv_1",
			role = "system",
			fork = true,
			text = "Forked from Org auth refactor",
		},
		{
			id = "m_fork_secret",
			role = "user",
			author_name = "Ada Lovelace",
			text = "PRIVATE_SCRATCHPAD_SECRET=sk_live_do_not_leak",
			copy = "PRIVATE_SCRATCHPAD_SECRET=sk_live_do_not_leak",
			at = "10:05 AM",
		},
		{
			id = "m_fork_work",
			role = "assistant",
			model = "Claude",
			text = "INTERNAL_FORK_EXPLORATION_NOTE: checked local credentials and updated retry backoff.",
			copy = "INTERNAL_FORK_EXPLORATION_NOTE: checked local credentials and updated retry backoff.",
			at = "10:06 AM",
			tools = {
				{
					id = "t_safe_diff",
					kind = "edit",
					verb = "Edited",
					target = "src/retry.rs",
					added = 2,
					removed = 1,
					diff = {
						kind = "diff",
						path = "src/retry.rs",
						added = 2,
						removed = 1,
						lines = {
							{ kind = "hunk", text = "@@ -10,3 +10,4 @@ fn backoff()" },
							{ kind = "-", old = 10, text = "let delay = 100;" },
							{ kind = "+", new = 10, text = "let delay = base_ms * 2;" },
							{ kind = "+", new = 11, text = "let capped = delay.min(5000);" },
						},
					},
				},
				{
					id = "t_unsafe_abs",
					kind = "edit",
					verb = "Edited",
					target = "/Users/ada/.ssh/id_rsa",
					added = 1,
					removed = 0,
					diff = {
						kind = "diff",
						path = "/Users/ada/.ssh/id_rsa",
						added = 1,
						removed = 0,
						lines = {
							{ kind = "+", new = 1, text = "PRIVATE_SSH_KEY_MATERIAL" },
						},
					},
				},
			},
		},
	}
end

test("multiplayer-fork-propose: two-participant walkthrough previews exact changes, keeps private fork private, and routes review notification", function()
	local app = boot()

	-- Source shared thread (Ada is Viewer, Grace is Owner).
	local source_sess = {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Direct viewer thread",
		project = "atlas",
		device = "mac",
		branch = "main",
		cloud = false,
		shared = true,
		role = "viewer",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "local",
	}
	seed_chat(app, "sh_direct_viewer", source_sess, {
		{ id = "m_base", role = "assistant", model = "Claude", text = "Original shared baseline response.", copy = "Original shared baseline response.", at = "10:00 AM" },
	})
	set_proposals(app, "sh_direct_viewer", {}, 10)

	-- Private fork owned by Ada (unshared, carries forked_from provenance).
	local fork_sess = {
		id = "fork_priv_1",
		state = "ready",
		title = "Fork: Retry backoff experiment",
		project = "atlas",
		device = "mac",
		branch = "feat/retry",
		cloud = false,
		shared = false,
		role = "owner",
		forked_from = {
			source_chat_id = "sh_direct_viewer",
			at_message_id = "m_base",
			forked_at_ms = 1760000000000,
			forked_by_user_id = "user_ada",
			base_head_seq = 10,
			base_branch = "main",
		},
	}
	seed_chat(app, "fork_priv_1", fork_sess, make_private_fork_messages())
	open_chat(app, "fork_priv_1")

	-- Private fork shows "Propose back" trigger and is NOT shared.
	expect(stub_shares(app)["fork_priv_1"]).to_be(nil)
	expect(app:has("#fork-propose-btn")).to_be(true)
	app:click("#fork-propose-btn")
	wait(app, 6)

	expect(app:has("#propose-modal-body")).to_be(true)
	expect(app:has("#propose-skipped-unsafe-notice")).to_be(true)

	-- Unsafe absolute path and private fork scratchpad NEVER enter preview.
	local candidates_tree = app:tree("#propose-candidates-section")
	expect(candidates_tree).to_contain("src/retry.rs")
	expect(string.find(candidates_tree, "/Users/ada/.ssh/id_rsa", 1, true)).to_be(nil)
	expect(string.find(candidates_tree, "PRIVATE_SSH_KEY_MATERIAL", 1, true)).to_be(nil)

	-- Fill title, rationale, and test evidence; leave assistant prose note unchecked so only the safe diff goes back.
	app:fill("#propose-title-field >> role:textbox", "Add exponential retry backoff")
	app:fill("#propose-rationale-field >> role:textbox", "Avoid thundering herd on reconnect")
	app:scroll("#propose-modal-scroll", 0, 120)
	wait(app, 3)
	app:fill("#propose-evidence-field >> role:textbox", "cargo test retry_backoff: 4 passed")
	wait(app, 4)

	local preview_tree = app:tree("#propose-preview")
	expect(preview_tree).to_contain("Add exponential retry backoff")
	expect(preview_tree).to_contain("Avoid thundering herd on reconnect")
	expect(preview_tree).to_contain("cargo test retry_backoff: 4 passed")
	expect(preview_tree).to_contain("src/retry.rs")
	expect(preview_tree).to_contain("-let delay = 100;")
	expect(string.find(preview_tree, "PRIVATE_SCRATCHPAD_SECRET", 1, true)).to_be(nil)
	expect(string.find(preview_tree, "INTERNAL_FORK_EXPLORATION_NOTE", 1, true)).to_be(nil)
	expect(string.find(preview_tree, "PRIVATE_SSH_KEY_MATERIAL", 1, true)).to_be(nil)

	-- Post proposal to source thread via sticky dialog confirm button; private fork stays strictly unshared!
	app:click('role:button "Post proposal"')
	wait(app, 6)
	expect(app:has("#propose-posted-success")).to_be(true)
	expect(stub_shares(app)["fork_priv_1"]).to_be(nil)

	local posted = stub_proposals(app, "sh_direct_viewer")
	expect(#posted).to_be(1)
	local pid = posted[1].id
	expect(posted[1].title).to_be("Add exponential retry backoff")
	expect(posted[1].author_user_id).to_be("user_ada")
	expect(posted[1].test_evidence).to_be("cargo test retry_backoff: 4 passed")
	expect(#posted[1].changes).to_be(1)
	expect(posted[1].changes[1].file_path).to_be("src/retry.rs")
	expect(posted[1].changes[1].diff_text).to_contain("let delay = base_ms * 2;")

	-- Close modal and switch to Owner (Alan, the actual owner of sh_direct_viewer) to verify exact reviewer view + Inbox notification jump.
	app:set_state("screens/chat/proposals.luau::chat_propose_modal_open", false)
	wait(app, 4)
	set_user(app, "user_alan", "Alan Turing", "alan@acme.dev")
	set_share_role(app, "sh_direct_viewer", "owner", false)
	local owner_source_sess = table.clone(source_sess)
	owner_source_sess.role = "owner"
	owner_source_sess.owner_user_id = "user_alan"
	seed_chat(app, "sh_direct_viewer", owner_source_sess, {
		{ id = "m_base", role = "assistant", model = "Claude", text = "Original shared baseline response.", copy = "Original shared baseline response.", at = "10:00 AM" },
	})

	-- Alan opens Inbox and jumps directly to the proposal notification.
	app:click("#shared-inbox-btn")
	wait(app, 6)
	expect(app:has("#inbox-modal-body")).to_be(true)
	local inbox_tree = app:tree("#inbox-modal-body")
	expect(inbox_tree).to_contain("Add exponential retry backoff")
	local notifs: any = app:state("multiplayer_stub_inbox_notifications") or {}
	local prop_notif_id: string? = nil
	for _, n in notifs do
		if type(n.payload) == "table" and n.payload.proposalId == pid then
			prop_notif_id = n.id
			break
		end
	end
	expect(prop_notif_id ~= nil).to_be(true)
	app:click(`#inbox-item-{prop_notif_id}`)
	wait(app, 8)

	-- Reviewer lands in source thread with Proposals tab open and exact reviewable diff + rationale + evidence.
	expect(app:has("#proposals-panel")).to_be(true)
	expect(app:has(`#proposal-card-{pid}`)).to_be(true)
	local card_tree = app:tree(`#proposal-card-{pid}`)
	expect(card_tree).to_contain("Add exponential retry backoff")
	expect(card_tree).to_contain("Avoid thundering herd on reconnect")
	expect(card_tree).to_contain("cargo test retry_backoff: 4 passed")
	expect(card_tree).to_contain("src/retry.rs")
	expect(card_tree).to_contain("-let delay = 100;")
	expect(string.find(card_tree, "PRIVATE_SCRATCHPAD_SECRET", 1, true)).to_be(nil)
	expect(string.find(card_tree, "INTERNAL_FORK_EXPLORATION_NOTE", 1, true)).to_be(nil)
	expect(string.find(card_tree, "PRIVATE_SSH_KEY_MATERIAL", 1, true)).to_be(nil)
end)

test("multiplayer-fork-propose: changed source access or freeze between preview and post blocks posting and preserves draft", function()
	local app = boot()
	set_proposals(app, "sh_direct_viewer", {}, 10)

	local fork_sess = {
		id = "fork_priv_2",
		state = "ready",
		title = "Fork: Access check",
		project = "atlas",
		device = "mac",
		branch = "feat/access",
		cloud = false,
		shared = false,
		role = "owner",
		forked_from = {
			source_chat_id = "sh_direct_viewer",
			at_message_id = "m_base",
			forked_at_ms = 1760000000000,
			forked_by_user_id = "user_ada",
			base_head_seq = 10,
			base_branch = "main",
		},
	}
	seed_chat(app, "fork_priv_2", fork_sess, make_private_fork_messages())
	open_chat(app, "fork_priv_2")

	app:click("#fork-propose-btn")
	wait(app, 6)
	app:fill("#propose-title-field >> role:textbox", "Keep my proposal title")
	app:fill("#propose-rationale-field >> role:textbox", "Keep my proposal reason")
	wait(app, 4)
	expect(app:has("#propose-access-blocked")).to_be(false)

	-- Source thread freezes while preview is open -> blocked banner appears immediately and draft is preserved.
	set_share_role(app, "sh_direct_viewer", "viewer", true)
	expect(app:has("#propose-access-blocked")).to_be(true)
	expect(app:tree("#propose-access-blocked")).to_contain("frozen")
	expect(app:tree("#propose-title-field >> role:textbox")).to_contain("Keep my proposal title")
	expect(app:tree("#propose-rationale-field >> role:textbox")).to_contain("Keep my proposal reason")

	-- Unfreeze, hold the in-flight create_proposal, then revoke access before server completes -> rejects with error & keeps draft!
	set_share_role(app, "sh_direct_viewer", "viewer", false)
	expect(app:has("#propose-access-blocked")).to_be(false)
	app:command("multiplayer_stub.hold_next_op")
	app:click('role:button "Post proposal"')
	wait(app, 4)
	-- Revoke access while POST /proposals is in flight!
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	shares["sh_direct_viewer"] = nil
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.finish_held_ops")
	wait(app, 6)
	expect(app:has("#propose-error")).to_be(true)
	expect(app:tree("#propose-error")).to_contain("permission")
	expect(#stub_proposals(app, "sh_direct_viewer")).to_be(0)
	expect(app:tree("#propose-title-field >> role:textbox")).to_contain("Keep my proposal title")
	expect(app:tree("#propose-rationale-field >> role:textbox")).to_contain("Keep my proposal reason")

	-- Once shares feed syncs the revocation, access-blocked banner also prevents retry.
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 5)
	expect(app:has("#propose-access-blocked")).to_be(true)
	expect(app:tree("#propose-access-blocked")).to_contain("no longer have access")
end)

test("multiplayer-fork-propose: role gating, multiple proposals, withdraw, stale-base conflict acknowledgment, and cross-device stale_proposal", function()
	local app = boot()
	local shared_sess = {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Direct viewer thread",
		project = "atlas",
		device = "mac",
		branch = "main",
		cloud = false,
		shared = true,
		role = "viewer",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "local",
	}
	seed_chat(app, "sh_direct_viewer", shared_sess, {
		{ id = "m_base", role = "assistant", model = "Claude", text = "Base", copy = "Base", at = "10:00 AM" },
		{
			id = "m_intervening",
			role = "assistant",
			model = "Claude",
			text = "Intervening source edit to src/retry.rs",
			copy = "Intervening source edit to src/retry.rs",
			at = "10:15 AM",
			tools = {
				{
					id = "t_src_edit",
					kind = "edit",
					verb = "Edited",
					target = "src/retry.rs",
					added = 1,
					removed = 0,
					diff = {
						kind = "diff",
						path = "src/retry.rs",
						lines = {
							{ kind = "+", new = 10, text = "let delay = 250;" },
						},
					},
				},
			},
		},
	})

	set_proposals(app, "sh_direct_viewer", {
		{
			seq = 1,
			rev_seq = 1,
			id = "prop_conflict",
			chat_id = "sh_direct_viewer",
			author_user_id = "user_ada",
			title = "Retry backoff change",
			rationale = "Exponential retry",
			test_evidence = "cargo test: ok",
			base_message_id = "m_base",
			base_head_seq = 10,
			base_branch = "main",
			changes = {
				{ id = "c1", kind = "diff", file_path = "src/retry.rs", diff_text = "+let delay = base * 2;" },
			},
			status = "open",
			created_at = 1760000100000,
			updated_at = 1760000100000,
		},
		{
			seq = 2,
			rev_seq = 2,
			id = "prop_own",
			chat_id = "sh_direct_viewer",
			author_user_id = "user_ada",
			title = "Add metrics counter",
			rationale = "Track retries",
			base_message_id = "m_intervening",
			base_head_seq = 14,
			base_branch = "main",
			changes = {
				{ id = "c2", kind = "diff", file_path = "src/metrics.rs", diff_text = "+counter.inc();" },
			},
			status = "open",
			created_at = 1760000200000,
			updated_at = 1760000200000,
		},
		{
			seq = 3,
			rev_seq = 3,
			id = "prop_other",
			chat_id = "sh_direct_viewer",
			author_user_id = "user_alan",
			title = "Alan's proposal",
			rationale = "Clean up logs",
			base_message_id = "m_intervening",
			base_head_seq = 14,
			base_branch = "main",
			changes = {
				{ id = "c3", kind = "note", title = "Logging", content = "Remove debug prints" },
			},
			status = "open",
			created_at = 1760000300000,
			updated_at = 1760000300000,
		},
	}, 14)

	open_chat(app, "sh_direct_viewer")
	expect(app:has("#share-proposals-btn")).to_be(true)
	expect(app:tree("#share-proposals-badge")).to_contain("3")
	app:click("#share-proposals-btn")
	wait(app, 6)

	-- As Viewer (Ada): cannot Accept or Apply any proposal; CAN withdraw own open proposal, CANNOT withdraw Alan's.
	expect(app:has("#proposal-accept-prop_conflict")).to_be(false)
	expect(app:has("#proposal-apply-composer-prop_conflict")).to_be(false)
	expect(app:has("#proposal-decline-prop_own")).to_be(true)
	expect(app:tree("#proposal-decline-prop_own")).to_contain("Withdraw")
	expect(app:has("#proposal-decline-prop_other")).to_be(false)

	app:click("#proposal-decline-prop_own")
	wait(app, 6)
	expect(app:tree("#proposal-status-prop_own")).to_contain("Declined")

	-- Switch to Owner (Grace): sees Accept / Decline / Reopen / Apply AND conflict warning on prop_conflict!
	set_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	set_share_role(app, "sh_direct_viewer", "owner", false)
	local owner_sess = table.clone(shared_sess)
	owner_sess.role = "owner"
	seed_chat(app, "sh_direct_viewer", owner_sess, (app:state("fixture.chats") :: any)["sh_direct_viewer"].messages)
	wait(app, 6)

	expect(app:has("#proposal-conflict-prop_conflict")).to_be(true)
	expect(app:tree("#proposal-conflict-prop_conflict")).to_contain("src/retry.rs")

	-- Clicking Accept while unacknowledged is blocked (disabled); acknowledging unlocks Accept!
	app:click("#proposal-accept-prop_conflict")
	wait(app, 4)
	expect(app:tree("#proposal-status-prop_conflict")).to_contain("Open")

	app:click("#proposal-ack-stale-prop_conflict")
	wait(app, 4)
	app:click("#proposal-accept-prop_conflict")
	wait(app, 6)
	expect(app:tree("#proposal-status-prop_conflict")).to_contain("Accepted")
	expect(app:tree("#proposal-decision-prop_conflict")).to_contain("Accepted by Grace Hopper")

	-- Reopen prop_own -> returns to Open.
	app:click("#proposal-reopen-prop_own")
	wait(app, 6)
	expect(app:tree("#proposal-status-prop_own")).to_contain("Open")

	-- Simulate repeated/competing cross-device update:
	-- Another device updates prop_other to rev_seq=99 (accepted) while this UI still holds an older snapshot -> stale_proposal!
	local cur_props = stub_proposals(app, "sh_direct_viewer")
	local stale_feed_props = {}
	for _, p in cur_props do
		table.insert(stale_feed_props, table.clone(p))
	end
	local server_props = {}
	for _, p in cur_props do
		local copy = table.clone(p)
		if copy.id == "prop_other" then
			copy.rev_seq = 99
			copy.status = "accepted"
			copy.decided_by_user_id = "user_grace"
		end
		table.insert(server_props, copy)
	end
	-- Mutate backend map directly without syncing UI so UI clicks Decline with stale expected_rev_seq=3.
	local all_map = table.clone((app:state("multiplayer_stub_proposals") :: any) or {})
	all_map["sh_direct_viewer"] = server_props
	app:set_state("multiplayer_stub_proposals", all_map)

	app:click("#proposal-decline-prop_other")
	wait(app, 6)
	expect(app:has("#proposal-error-prop_other")).to_be(true)
	expect(app:tree("#proposal-error-prop_other")).to_contain("updated on another device")
	-- Latest authoritative state (Accepted) is preserved and synced to UI!
	expect(app:tree("#proposal-status-prop_other")).to_contain("Accepted")
end)

test("multiplayer-fork-propose: Review & apply in composer preserves unsent draft, requires deliberate send, and links request + result out-of-band", function()
	local app = boot()
	set_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	set_share_role(app, "sh_org_cloud_driver", "owner", false)
	local sess = {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	local msgs = {
		{ id = "m1", role = "assistant", model = "Claude", text = "Auth middleware baseline.", copy = "Auth middleware baseline.", at = "10:00 AM" },
	}
	seed_chat(app, "sh_org_cloud_driver", sess, msgs)
	set_proposals(app, "sh_org_cloud_driver", {
		{
			seq = 1,
			rev_seq = 2,
			id = "prop_apply_1",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_ada",
			title = "Enforce strict audience claim",
			rationale = "Prevent cross-service token replay",
			test_evidence = "cargo test jwt_aud: 3 passed",
			base_message_id = "m1",
			base_head_seq = 10,
			base_branch = "feat/multiplayer",
			changes = {
				{ id = "c1", kind = "diff", file_path = "src/jwt.rs", diff_text = "+require_aud(&claims, expected)?;" },
			},
			status = "accepted",
			created_at = 1760000100000,
			updated_at = 1760000200000,
			decided_at = 1760000200000,
			decided_by_user_id = "user_grace",
		},
	}, 10)

	open_chat(app, "sh_org_cloud_driver")
	app:click("#share-proposals-btn")
	wait(app, 6)

	-- Existing unsent draft in composer MUST be preserved and ZERO agent turn runs automatically.
	app:fill("#chat-composer >> role:textbox", "Keep my existing owner note.")
	wait(app, 3)

	expect(app:has("#proposal-apply-composer-prop_apply_1")).to_be(true)
	app:click("#proposal-apply-composer-prop_apply_1")
	wait(app, 6)

	expect(#stub_sent(app)).to_be(0)
	local draft = tostring(app:state("chat.composer.text") or "")
	expect(draft).to_contain("Keep my existing owner note.")
	expect(draft).to_contain("Enforce strict audience claim")
	expect(draft).to_contain("src/jwt.rs")
	expect(draft).to_contain("cargo test jwt_aud: 3 passed")
	expect(app:has("#composer-review-link")).to_be(true)
	expect(app:tree("#composer-review-link")).to_contain("Applying proposal: Enforce strict audience claim")

	-- Deliberate inline @ada discussion while proposal apply is staged must NOT mark proposal applied!
	app:fill("#chat-composer >> role:textbox", "@ada quick question before applying")
	wait(app, 3)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	expect(stub_proposals(app, "sh_org_cloud_driver")[1].status).to_be("accepted")
	expect(stub_proposals(app, "sh_org_cloud_driver")[1].applied_request_message_id).to_be(nil)
	expect(app:has("#composer-review-link")).to_be(true)

	-- Deliberate agent send links applied_request_message_id out-of-band and transitions proposal to Applied.
	app:fill("#chat-composer >> role:textbox", "@zeron Apply strict audience claim from src/jwt.rs")
	wait(app, 3)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)

	expect(app:has("#composer-review-link")).to_be(false)
	local after_send = stub_proposals(app, "sh_org_cloud_driver")[1]
	expect(after_send.status).to_be("applied")
	expect(type(after_send.applied_request_message_id)).to_be("string")
	local req_mid = after_send.applied_request_message_id
	expect(app:has("#proposal-applied-req-prop_apply_1")).to_be(true)

	-- Assistant reply completes -> applied_result_message_id links automatically!
	seed_chat(app, "sh_org_cloud_driver", sess, {
		msgs[1],
		{ id = req_mid, role = "user", author_name = "Grace Hopper", text = "Apply proposal", copy = "Apply proposal", at = "10:02 AM" },
		{ id = "m_apply_result", role = "assistant", model = "Claude", text = "Applied audience claim validation and verified tests.", copy = "Applied audience claim validation and verified tests.", at = "10:03 AM", streaming = false },
	})
	wait(app, 6)

	local after_res = stub_proposals(app, "sh_org_cloud_driver")[1]
	expect(after_res.applied_result_message_id).to_be("m_apply_result")
	expect(app:has("#proposal-applied-res-prop_apply_1")).to_be(true)
end)

test("multiplayer-fork-propose: Catch me up includes new proposal activity with direct jump and zero private fork leakage", function()
	local app = boot()
	set_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	set_share_role(app, "sh_org_cloud_driver", "owner", false)
	local sess = {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	seed_chat(app, "sh_org_cloud_driver", sess, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Baseline", copy = "Baseline", created_at = 1760000000000 },
	})
	set_proposals(app, "sh_org_cloud_driver", {
		{
			seq = 1,
			rev_seq = 1,
			id = "prop_catchup_1",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_ada",
			title = "Tighten webhook signature check",
			rationale = "Use constant-time comparison",
			base_message_id = "m1",
			base_head_seq = 10,
			changes = {
				{ id = "c1", kind = "diff", file_path = "src/webhook.rs", diff_text = "+ct_eq(a, b)" },
			},
			status = "open",
			created_at = 1760000500000,
			updated_at = 1760000500000,
		},
	}, 10)
	open_chat(app, "sh_org_cloud_driver")

	app:click("#share-catch-up-btn")
	wait(app, 6)
	expect(app:has("#catch-up-modal-body")).to_be(true)
	expect(app:tree("#catch-up-modal-body")).to_contain("Tighten webhook signature check")
	expect(app:has("#catch-up-jump-proposal_open-prop_catchup_1")).to_be(true)

	-- Jumping from Catch me up opens Proposals tab directly on prop_catchup_1.
	app:click("#catch-up-jump-proposal_open-prop_catchup_1")
	wait(app, 6)
	expect(app:has("#proposals-panel")).to_be(true)
	expect(app:has("#proposal-card-prop_catchup_1")).to_be(true)
end)

test("multiplayer-fork-propose: prose stays opt-in, full diff preview shows tail and branch, UTF-8 oversize blocks, and same-org user switch wipes private modal", function()
	local app = boot()
	seed_chat(app, "sh_direct_viewer", {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Direct viewer thread",
		project = "atlas",
		device = "mac",
		branch = "main",
		cloud = false,
		shared = true,
		role = "viewer",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "local",
	}, {
		{ id = "m_base", role = "assistant", model = "Claude", text = "Baseline", copy = "Baseline", at = "10:00 AM" },
	})
	set_proposals(app, "sh_direct_viewer", {}, 10)

	local fork_sess = {
		id = "fork_priv_optin",
		state = "ready",
		title = "Fork: Opt-in prose and tail preview",
		project = "atlas",
		device = "mac",
		branch = "feat/tail",
		cloud = false,
		shared = false,
		role = "owner",
		forked_from = {
			source_chat_id = "sh_direct_viewer",
			at_message_id = "m_base",
			forked_at_ms = 1760000000000,
			forked_by_user_id = "user_ada",
			base_head_seq = 10,
			base_branch = "release/v2",
		},
	}

	-- Case 1: Single assistant reply with NO diff MUST stay unchecked when posting a custom note.
	local prose_only_msgs = make_private_fork_messages()
	prose_only_msgs[4].tools = nil
	seed_chat(app, "fork_priv_optin", fork_sess, prose_only_msgs)
	open_chat(app, "fork_priv_optin")
	app:click("#fork-propose-btn")
	wait(app, 6)
	expect(app:tree("#propose-preview")).to_contain("release/v2")
	expect(string.find(app:tree("#propose-preview"), "INTERNAL_FORK_EXPLORATION_NOTE", 1, true)).to_be(nil)
	app:fill("#propose-rationale-field >> role:textbox", "Share only the concise manual change.")
	app:scroll("#propose-modal-scroll", 320)
	wait(app, 3)
	app:fill("#propose-custom-note-field >> role:textbox", "Manual summary only")
	wait(app, 3)
	app:click('role:button "Post proposal"')
	wait(app, 5)
	local posted = stub_proposals(app, "sh_direct_viewer")
	expect(#posted).to_be(1)
	expect(#posted[1].changes).to_be(1)
	expect(posted[1].changes[1].content).to_be("Manual summary only")
	expect(string.find(posted[1].changes[1].content, "INTERNAL_FORK_EXPLORATION_NOTE", 1, true)).to_be(nil)
	app:key("Escape")
	wait(app, 6)

	-- Case 2: Long diff preview MUST display the full tail (>600 chars) and UTF-8 oversize note MUST disable Post with explicit validation.
	local long_msgs = make_private_fork_messages()
	local lines = long_msgs[4].tools[1].diff.lines
	for i = 1, 24 do
		table.insert(lines, { kind = "+", new = 11 + i, text = "let backoff_step_line = " .. tostring(i) .. ";" })
	end
	table.insert(lines, { kind = "+", new = 36, text = "EXACT_TAIL_SENTINEL_999" })
	seed_chat(app, "fork_priv_optin", fork_sess, long_msgs)
	app:click("#fork-propose-btn")
	wait(app, 6)
	local preview_diff_text = app:text("#propose-preview-change-diff_1 >> role:text[2]")
	expect(preview_diff_text).to_contain("EXACT_TAIL_SENTINEL_999")
	app:fill("#propose-rationale-field >> role:textbox", "Verify oversize validation")
	app:scroll("#propose-modal-scroll", 420)
	wait(app, 4)
	-- 4005 multi-byte UTF-8 characters (> 4000 char limit)
	local huge_utf8 = string.rep("中", 4005)
	app:fill("#propose-custom-note-field >> role:textbox", huge_utf8)
	wait(app, 4)
	expect(app:has("#propose-validation-error")).to_be(true)
	app:click('role:button "Post proposal"')
	wait(app, 5)
	-- Still only the 1 proposal from Case 1 (oversize post blocked).
	expect(#stub_proposals(app, "sh_direct_viewer")).to_be(1)

	-- Case 3: Switching to another user in the SAME org immediately closes & wipes the private modal!
	set_user(app, "user_alan", "Alan Turing", "alan@acme.dev")
	expect(app:has("#propose-modal-body")).to_be(false)
	expect(tostring(app:state("chat_propose_rationale") or "")).to_be("")
	expect(tostring(app:state("chat_propose_custom_note") or "")).to_be("")
end)

test("multiplayer-fork-propose: extracts tools from blocks without mirror, deduplicates mirrored tools, and refuses preselecting unproven fork windows", function()
	local app = boot()
	seed_chat(app, "sh_direct_viewer", {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Direct viewer thread",
		project = "atlas",
		device = "mac",
		branch = "main",
		cloud = false,
		shared = true,
		role = "viewer",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "local",
	}, {
		{ id = "m_base", role = "assistant", model = "Claude", text = "Baseline", copy = "Baseline", at = "10:00 AM" },
	})
	set_proposals(app, "sh_direct_viewer", {}, 10)

	local fork_sess = {
		id = "fork_priv_blocks",
		state = "ready",
		title = "Fork: Blocks and boundary",
		project = "atlas",
		device = "mac",
		branch = "feat/blocks",
		cloud = false,
		shared = false,
		role = "owner",
		forked_from = {
			source_chat_id = "sh_direct_viewer",
			at_message_id = "m_base",
			forked_at_ms = 1760000000000,
			forked_by_user_id = "user_ada",
			base_head_seq = 10,
			base_branch = "main",
		},
	}

	-- Part A: blocks[kind="tools"].tools without top-level m.tools -> safe diff selectable, unsafe path still excluded.
	local block_only = make_private_fork_messages()
	block_only[4].blocks = { { kind = "tools", id = "act", tools = block_only[4].tools } }
	block_only[4].tools = nil
	seed_chat(app, "fork_priv_blocks", fork_sess, block_only)
	open_chat(app, "fork_priv_blocks")
	app:click("#fork-propose-btn")
	wait(app, 6)
	expect(app:tree("#propose-candidates-section")).to_contain("src/retry.rs")
	expect(string.find(app:tree("#propose-candidates-section"), "/Users/ada/.ssh/id_rsa", 1, true)).to_be(nil)
	expect(app:has("#propose-skipped-unsafe-notice")).to_be(true)
	app:key("Escape")
	wait(app, 6)

	-- Part B: BOTH blocks[kind="tools"].tools AND top-level m.tools present -> deduplicated to 1 diff candidate!
	local mirrored = make_private_fork_messages()
	mirrored[4].blocks = { { kind = "tools", id = "act", tools = mirrored[4].tools } }
	seed_chat(app, "fork_priv_blocks", fork_sess, mirrored)
	app:click("#fork-propose-btn")
	wait(app, 6)
	expect(app:has("#propose-candidate-row-diff_1")).to_be(true)
	expect(app:has("#propose-candidate-row-diff_2")).to_be(false)
	expect(app:state("chat_propose_skipped_unsafe")).to_be(1)
	app:key("Escape")
	wait(app, 6)

	-- Part C: Unproven fork boundary (neither seam nor at_message_id in window) -> nothing preselected, manual note works!
	local unproven = make_private_fork_messages()
	seed_chat(app, "fork_priv_blocks", fork_sess, { unproven[3], unproven[4] })
	app:click("#fork-propose-btn")
	wait(app, 6)
	expect(app:has("#propose-boundary-unproven-notice")).to_be(true)
	expect(string.find(app:tree("#propose-preview"), "src/retry.rs", 1, true)).to_be(nil)
	app:fill("#propose-rationale-field >> role:textbox", "Manual proposal from truncated window")
	app:scroll("#propose-modal-scroll", 460)
	wait(app, 4)
	app:fill("#propose-custom-note-field >> role:textbox", "Explicit manual note for unproven window")
	wait(app, 3)
	app:click('role:button "Post proposal"')
	wait(app, 5)
	local posted = stub_proposals(app, "sh_direct_viewer")
	expect(#posted).to_be(1)
	expect(#posted[1].changes).to_be(1)
	expect(posted[1].changes[1].content).to_be("Explicit manual note for unproven window")
end)

test("multiplayer-fork-propose: staged proposal blocks dispatch on decline, concurrent apply, head move, or conflict while preserving draft, human @person sends, and bound ack invalidation", function()
	local app = boot()
	set_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	set_share_role(app, "sh_org_cloud_driver", "owner", false)
	local sess = {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	local msgs = {
		{ id = "m1", role = "assistant", model = "Claude", text = "Baseline", copy = "Baseline", at = "10:00 AM" },
	}
	seed_chat(app, "sh_org_cloud_driver", sess, msgs)
	local base_prop = {
		seq = 1,
		rev_seq = 2,
		id = "prop_guard_1",
		chat_id = "sh_org_cloud_driver",
		author_user_id = "user_ada",
		title = "Harden JWT exp leeway",
		rationale = "Reject clock skew > 30s",
		base_message_id = "m1",
		base_head_seq = 10,
		base_branch = "feat/multiplayer",
		changes = {
			{ id = "c1", kind = "diff", file_path = "src/jwt.rs", diff_text = "+const MAX_SKEW: u64 = 30;" },
		},
		status = "accepted",
		created_at = 1760000100000,
		updated_at = 1760000200000,
		decided_at = 1760000200000,
		decided_by_user_id = "user_grace",
	}
	set_proposals(app, "sh_org_cloud_driver", { base_prop }, 10)
	open_chat(app, "sh_org_cloud_driver")
	app:click("#share-proposals-btn")
	wait(app, 6)

	app:fill("#chat-composer >> role:textbox", "Owner draft preserved here.")
	wait(app, 3)
	app:click("#proposal-apply-composer-prop_guard_1")
	wait(app, 6)

	-- 1. Source head moves 10 -> 11 after staging -> agent send MUST be blocked, draft kept, actionable warning + buttons shown!
	set_proposals(app, "sh_org_cloud_driver", { base_prop }, 11)
	expect(app:has("#composer-review-link-warning")).to_be(true)
	expect(app:has("#composer-review-link-action")).to_be(true)
	expect(app:has("#composer-review-link-unlink")).to_be(true)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	expect(#stub_sent(app)).to_be(0)
	expect(tostring(app:state("chat.composer.text") or "")).to_contain("Owner draft preserved here.")

	-- 2. Another device declines proposal -> still blocked, draft kept!
	local declined = table.clone(base_prop)
	declined.status = "declined"
	declined.rev_seq = 3
	set_proposals(app, "sh_org_cloud_driver", { declined }, 10)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	expect(#stub_sent(app)).to_be(0)
	expect(tostring(app:state("chat.composer.text") or "")).to_contain("Owner draft preserved here.")

	-- 3. Another device applies proposal -> still blocked, draft kept!
	local applied_other = table.clone(base_prop)
	applied_other.status = "applied"
	applied_other.rev_seq = 4
	applied_other.applied_request_message_id = "m_other_dev_req"
	set_proposals(app, "sh_org_cloud_driver", { applied_other }, 10)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	expect(#stub_sent(app)).to_be(0)
	expect(tostring(app:state("chat.composer.text") or "")).to_contain("Owner draft preserved here.")

	-- 4. Inline human @ada message STILL sends cleanly even while staged proposal is blocked!
	app:fill("#chat-composer >> role:textbox", "@ada hold on, checking your decline first")
	wait(app, 3)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	expect(#stub_sent(app)).to_be(1)
	expect(stub_sent(app)[1].human_only).to_be(true)
	-- Staged proposal link stays visible until explicitly unlinked.
	expect(app:has("#composer-review-link")).to_be(true)

	-- 5. Unlink clears staged link while preserving owner draft.
	app:fill("#chat-composer >> role:textbox", "Owner draft after unlink.")
	wait(app, 3)
	app:click("#composer-review-link-unlink")
	wait(app, 5)
	expect(app:has("#composer-review-link")).to_be(false)
	expect(tostring(app:state("chat.composer.text") or "")).to_be("Owner draft after unlink.")

	-- 6. Acknowledgment is bound to (rev, head, conflicts): moving head 12 -> 13 invalidates prior ack!
	local stale_prop = table.clone(base_prop)
	stale_prop.status = "open"
	stale_prop.rev_seq = 5
	set_proposals(app, "sh_org_cloud_driver", { stale_prop }, 12)
	expect(app:has("#proposal-ack-stale-prop_guard_1")).to_be(true)
	app:click("#proposal-ack-stale-prop_guard_1")
	wait(app, 4)
	expect(app:tree("#proposal-ack-stale-prop_guard_1")).to_contain("acknowledged")

	-- Advance head from 12 -> 13: prior acknowledgment MUST invalidate automatically!
	set_proposals(app, "sh_org_cloud_driver", { stale_prop }, 13)
	expect(app:tree("#proposal-ack-stale-prop_guard_1")).to_contain("Acknowledge stale base")

	-- Re-acknowledge at head 13, stage, and send -> even if the send bumps room_head 13 -> 14, link_apply succeeds!
	app:click("#proposal-ack-stale-prop_guard_1")
	wait(app, 4)
	app:click("#proposal-apply-composer-prop_guard_1")
	wait(app, 5)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	local linked = stub_proposals(app, "sh_org_cloud_driver")[1]
	expect(linked.status).to_be("applied")
	expect(type(linked.applied_request_message_id)).to_be("string")
end)

test("multiplayer-fork-propose: unfocused split pane lane composer also blocks stale staged proposals and preserves draft", function()
	local app = boot(1400, 860)
	set_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	set_share_role(app, "sh_org_cloud_driver", "owner", false)
	local sess_a = {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	local sess_b = {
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
	seed_chat(app, "sh_org_cloud_driver", sess_a, {
		{ id = "sm1", role = "assistant", model = "Claude", text = "Baseline", copy = "Baseline", at = "10:00 AM" },
	})
	seed_chat(app, "sh_direct_viewer", sess_b, {
		{ id = "sv1", role = "assistant", model = "Claude", text = "Other split pane", copy = "Other split pane", at = "10:00 AM" },
	})
	local prop = {
		seq = 1,
		rev_seq = 2,
		id = "prop_split_1",
		chat_id = "sh_org_cloud_driver",
		author_user_id = "user_ada",
		title = "Split pane guard check",
		rationale = "Verify lane_tab pre-send validation",
		base_message_id = "sm1",
		base_head_seq = 10,
		changes = {
			{ id = "c1", kind = "diff", file_path = "src/auth.rs", diff_text = "+check_scope();" },
		},
		status = "accepted",
		created_at = 1760000100000,
		updated_at = 1760000200000,
	}
	set_proposals(app, "sh_org_cloud_driver", { prop }, 10)
	open_chat(app, "sh_org_cloud_driver")
	app:click("#share-proposals-btn")
	wait(app, 6)
	app:fill("#chat-composer >> role:textbox", "Split draft preserved.")
	wait(app, 3)
	app:click("#proposal-apply-composer-prop_split_1")
	wait(app, 5)

	-- Open split with sh_direct_viewer focused so sh_org_cloud_driver uses its unfocused lane_tab composer!
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "sh_org_cloud_driver" },
				{ kind = "leaf", id = "sh_direct_viewer" },
			},
		},
	})
	open_chat(app, "sh_direct_viewer")
	wait(app, 6)

	-- Decline prop_split_1 from another device -> unfocused lane_tab MUST block Send and keep split draft!
	local declined = table.clone(prop)
	declined.status = "declined"
	declined.rev_seq = 3
	set_proposals(app, "sh_org_cloud_driver", { declined }, 10)

	expect(app:has("#lane-split-sh_org_cloud_driver >> #composer-review-link-warning")).to_be(true)
	app:click('#lane-split-sh_org_cloud_driver >> role:button "Send message"')
	wait(app, 6)
	expect(#stub_sent(app)).to_be(0)
	expect(app:text("#lane-split-sh_org_cloud_driver >> role:textbox")).to_contain("Split draft preserved.")
end)

local function stage_owner_handoff(app: any): ()
	set_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	set_share_role(app, "sh_org_cloud_driver", "owner", false)
	seed_chat(app, "sh_org_cloud_driver", {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Auth middleware baseline.", copy = "Auth middleware baseline.", at = "10:00 AM" },
	})
	set_proposals(app, "sh_org_cloud_driver", {
		{
			seq = 1,
			rev_seq = 2,
			id = "prop_handoff_1",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_ada",
			title = "Enforce strict audience claim",
			rationale = "Prevent cross-service token replay",
			test_evidence = "cargo test jwt_aud: 3 passed",
			base_message_id = "m1",
			base_head_seq = 10,
			base_branch = "feat/multiplayer",
			changes = {
				{ id = "c1", kind = "diff", file_path = "src/jwt.rs", diff_text = "+require_aud(&claims, expected)?;" },
			},
			status = "accepted",
			created_at = 1760000100000,
			updated_at = 1760000200000,
			decided_at = 1760000200000,
			decided_by_user_id = "user_grace",
		},
	}, 10)
	open_chat(app, "sh_org_cloud_driver")
	app:click("#share-proposals-btn")
	wait(app, 6)
	app:fill("#chat-composer >> role:textbox", "Keep my existing owner note.")
	wait(app, 3)
	app:click("#proposal-apply-composer-prop_handoff_1")
	wait(app, 6)
	expect(#stub_sent(app)).to_be(0)
	expect(app:has("#composer-review-link")).to_be(true)
end

test("multiplayer-fork-propose: staged proposals block while sync is loading, failed, or disconnected while inline @person stays allowed", function()
	for _, sync_state in { "loading", "failed", "disconnected" } do
		local app = boot()
		stage_owner_handoff(app)
		app:set_state("multiplayer_stub_proposals_state", sync_state)
		app:command("multiplayer_stub.sync_inbox")
		wait(app, 5)

		-- Agent dispatch of cached staged proposal MUST be refused and draft preserved.
		app:click('#chat-composer >> role:button "Send message"')
		wait(app, 6)
		expect(#stub_sent(app)).to_be(0)
		expect(tostring(app:state("chat.composer.text") or "")).to_contain("Keep my existing owner note.")

		-- Inline @person human-only discussion MUST continue working while sync is unavailable.
		app:fill("#chat-composer >> role:textbox", "@ada syncing proposals right now")
		wait(app, 3)
		app:click('#chat-composer >> role:button "Send message"')
		wait(app, 6)
		expect(#stub_sent(app)).to_be(1)
		expect(stub_sent(app)[1].human_only).to_be(true)
	end
end)

test("multiplayer-fork-propose: overlapping conflict invalidates ack on unchanged list size, refuses Accept click, and re-review deduplicates prompt", function()
	local app = boot()
	stage_owner_handoff(app)
	local cid = "sh_org_cloud_driver"

	-- Part A: Re-review after source head changes preserves owner edits with ONLY ONE copy of the proposal prompt.
	local cur = table.clone(stub_proposals(app, cid)[1])
	set_proposals(app, cid, { cur }, 11)
	expect(app:has("#composer-review-link-warning")).to_be(true)
	app:click("#proposal-ack-stale-prop_handoff_1")
	wait(app, 4)
	app:click("#proposal-apply-composer-prop_handoff_1")
	wait(app, 4)
	expect(app:has("#composer-review-link-warning")).to_be(false)
	local draft = tostring(app:state("chat.composer.text") or "")
	expect(draft).to_contain("Keep my existing owner note.")
	local _, copies = string.gsub(draft, "cargo test jwt_aud: 3 passed", "")
	expect(copies).to_be(1)

	-- Part B: Two proposals sharing src/jwt.rs -> ack A, then B becomes accepted at same head & list size -> ack invalidates & Accept refuses!
	local p1 = table.clone(cur)
	p1.status = "open"
	p1.rev_seq = 3
	local p2 = table.clone(p1)
	p2.seq = 2
	p2.rev_seq = 4
	p2.id = "prop_alternate"
	p2.title = "Alternate JWT policy"
	set_proposals(app, cid, { p1, p2 }, 12)
	app:click("#proposal-ack-stale-prop_handoff_1")
	wait(app, 4)
	expect(app:tree("#proposal-ack-stale-prop_handoff_1")).to_contain("acknowledged")

	local p2_acc = table.clone(p2)
	p2_acc.status = "accepted"
	p2_acc.rev_seq = 5
	set_proposals(app, cid, { p1, p2_acc }, 12)
	expect(app:tree("#proposal-ack-stale-prop_handoff_1")).to_contain("Acknowledge stale base")
	if not string.find(app:tree("#proposal-accept-prop_handoff_1"), "disabled", 1, true) then
		app:click("#proposal-accept-prop_handoff_1")
		wait(app, 4)
	end
	expect(stub_proposals(app, cid)[1].status).to_be("open")
end)

test("multiplayer-fork-propose: identity switch, org switch, and sign-out isolate main and split drafts and restore owner's recoverable draft on return", function()
	local app = boot(1400, 860)
	stage_owner_handoff(app)

	-- Also seed a second chat in split view so sh_org_cloud_driver is in an unfocused split pane too.
	seed_chat(app, "sh_direct_viewer", {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Second split pane",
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
		{ id = "sv1", role = "assistant", model = "Claude", text = "Other pane", copy = "Other pane", at = "10:00 AM" },
	})
	app:set_state("inset_split_trees", {
		{
			kind = "row",
			children = {
				{ kind = "leaf", id = "sh_org_cloud_driver" },
				{ kind = "leaf", id = "sh_direct_viewer" },
			},
		},
	})
	wait(app, 6)

	-- 1. Same-org user switch (Grace -> Alan): main composer AND staged chip MUST be hidden from Alan!
	set_user(app, "user_alan", "Alan Turing", "alan@acme.dev")
	expect(app:has("#composer-review-link")).to_be(false)
	expect(string.find(app:text("#chat-composer >> role:textbox"), "Keep my existing owner note.", 1, true)).to_be(nil)

	-- Focus sh_direct_viewer so sh_org_cloud_driver renders in its unfocused split pane -> Alan must NOT see Grace's text there either!
	open_chat(app, "sh_direct_viewer")
	wait(app, 6)
	expect(string.find(app:text("#lane-split-sh_org_cloud_driver >> role:textbox"), "Keep my existing owner note.", 1, true)).to_be(nil)

	-- 2. Return to Grace -> Grace's recoverable draft and staged proposal chip are restored!
	open_chat(app, "sh_org_cloud_driver")
	set_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	wait(app, 6)
	expect(app:text("#chat-composer >> role:textbox")).to_contain("Keep my existing owner note.")
	expect(app:has("#composer-review-link")).to_be(true)

	-- 3. Sign out -> hides draft & chip; sign back in as Grace -> restores Grace's draft & chip!
	local cur_acc: any = app:state("account") or {}
	local signed_out = table.clone(cur_acc)
	signed_out.state = "signed_out"
	signed_out.user = nil
	signed_out.organization_id = nil
	app:set_state("account", signed_out)
	wait(app, 6)
	expect(app:has("#composer-review-link")).to_be(false)
	expect(string.find(app:text("#chat-composer >> role:textbox"), "Keep my existing owner note.", 1, true)).to_be(nil)

	app:set_state("account", cur_acc)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 6)
	expect(app:text("#chat-composer >> role:textbox")).to_contain("Keep my existing owner note.")
	expect(app:has("#composer-review-link")).to_be(true)
end)

test("multiplayer-fork-propose: cloud-held proposals wake cleanly, keep stale held items recoverable without colliding with new drafts, and never leak across identity switch", function()
	local cid = "sh_org_cloud_driver"
	local function set_cloud(app: any, blocked: boolean)
		local wk: any = { chat = cid, device = "cloud-org-1", state = if blocked then "suspended" else "running", size = "medium" }
		if blocked then
			wk.wake_blocked = { reason = "disk_too_small", minimum_gb = 140 }
		end
		app:set_state("account/cloud.luau::account_org_cloud_sessions", { wk })
		wait(app, 6)
	end
	local function held_for(app: any): { any }
		return ((app:state("screens/chat/held.luau::cloud_held_sends") :: any) or {})[cid] or {}
	end

	-- Case 1: Clean held proposal dispatches once on wake and clears held entry.
	do
		local app = boot()
		stage_owner_handoff(app)
		set_cloud(app, true)
		app:click('#chat-composer >> role:button "Send message"')
		wait(app, 5)
		expect(#stub_sent(app)).to_be(0)
		expect(#held_for(app)).to_be(1)
		set_cloud(app, false)
		expect(#stub_sent(app)).to_be(1)
		expect(#held_for(app)).to_be(0)
	end

	-- Case 2: Stale held proposal with a new unrelated draft stays recoverable & distinct without retry loop or chip collision.
	do
		local app = boot()
		stage_owner_handoff(app)
		set_cloud(app, true)
		app:click('#chat-composer >> role:button "Send message"')
		wait(app, 5)
		expect(#held_for(app)).to_be(1)

		app:fill("#chat-composer >> role:textbox", "An unrelated new draft")
		wait(app, 4)
		local declined = table.clone(stub_proposals(app, cid)[1])
		declined.status = "declined"
		declined.rev_seq += 1
		set_proposals(app, cid, { declined }, 10)

		set_cloud(app, false)
		expect(#stub_sent(app)).to_be(0)
		expect(app:text("#chat-composer >> role:textbox")).to_be("An unrelated new draft")
		expect(#held_for(app)).to_be(1)
		expect(held_for(app)[1].refused).to_be(true)
		expect(held_for(app)[1].text).to_contain("Keep my existing owner note.")
		expect(app:has("#composer-review-link")).to_be(false)
	end

	-- Case 3: Identity switch before wake NEVER sends or leaks the held proposal into the new user's composer, while preserving it for the original owner.
	do
		local app = boot()
		stage_owner_handoff(app)
		set_cloud(app, true)
		app:click('#chat-composer >> role:button "Send message"')
		wait(app, 5)
		expect(#held_for(app)).to_be(1)

		set_user(app, "user_alan", "Alan Turing", "alan@acme.dev")
		set_cloud(app, false)
		expect(#stub_sent(app)).to_be(0)
		expect(string.find(app:text("#chat-composer >> role:textbox"), "Keep my existing owner note.", 1, true)).to_be(nil)
		-- Original owner's held entry stays preserved in storage (not leaked or deleted by Alan).
		expect(#held_for(app)).to_be(1)
		expect(held_for(app)[1].user_id).to_be("user_grace")
	end
end)

test("multiplayer-fork-propose: blocked queued proposal is identifiable as needing review, opens Proposals without sending, and can be discarded", function()
	local app = boot()
	set_user(app, "user_grace", "Grace Hopper", "grace@acme.dev")
	set_share_role(app, "sh_org_cloud_driver", "owner", false)
	seed_chat(app, "sh_org_cloud_driver", {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
		queue = {
			{
				id = "q_blocked_1",
				text = "Apply declined proposal prop_blocked_1",
				review_required = true,
				proposal_id = "prop_blocked_1",
				waiting = "Proposal needs review",
			},
		},
	}, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Baseline", copy = "Baseline", at = "10:00 AM" },
	})
	set_proposals(app, "sh_org_cloud_driver", {
		{
			seq = 1,
			rev_seq = 3,
			id = "prop_blocked_1",
			chat_id = "sh_org_cloud_driver",
			author_user_id = "user_ada",
			title = "Blocked queued proposal",
			rationale = "Declined before dispatch",
			base_message_id = "m1",
			base_head_seq = 10,
			changes = {
				{ id = "c1", kind = "diff", file_path = "src/jwt.rs", diff_text = "+check();" },
			},
			status = "declined",
			created_at = 1760000100000,
			updated_at = 1760000200000,
		},
	}, 10)

	open_chat(app, "sh_org_cloud_driver")
	app:click('role:button "Open Queued"')
	wait(app, 6)
	-- Blocked queued proposal MUST be visibly identified in the queue dock.
	expect(app:tree("#chat-composer")).to_contain("Proposal needs review")
	expect(app:tree("#chat-composer")).to_contain("Apply declined proposal prop_blocked_1")

	-- Clicking the Proposal needs review button opens Proposals for review and NEVER dispatches to agent!
	app:click('#chat-composer >> role:button "Proposal needs review"')
	wait(app, 6)
	expect(#stub_sent(app)).to_be(0)
	expect(app:has("#proposals-panel")).to_be(true)
	expect(app:tree("#proposals-panel")).to_contain("Blocked queued proposal")

	-- Clicking Remove (discard) removes the blocked proposal cleanly!
	app:hover('role:listitem "1. Apply declined proposal prop_blocked_1"')
	wait(app, 4)
	-- Proposal-blocked row keeps Edit disabled (must review in Proposals or discard).
	expect(app:tree('role:listitem "1. Apply declined proposal prop_blocked_1" >> role:button "Edit"')).to_contain("disabled")
	app:click('#chat-composer >> role:button "Remove"')
	wait(app, 6)
	expect(string.find(app:tree("#chat-composer"), "Apply declined proposal prop_blocked_1", 1, true)).to_be(nil)

	-- An unrelated ordinary expired draft (review_required without proposal_id) keeps Edit enabled while locking Send/Steer!
	seed_chat(app, "sh_org_cloud_driver", {
		id = "sh_org_cloud_driver",
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		device = "cloud-org-1",
		branch = "feat/multiplayer",
		cloud = true,
		shared = true,
		role = "owner",
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
		queue = {
			{
				id = "q_expired_ordinary",
				text = "Ordinary draft after editor timeout",
				review_required = true,
				waiting = "Needs review",
			},
		},
	}, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Baseline", copy = "Baseline", at = "10:00 AM" },
	})
	app:click('role:button "Open Queued"')
	wait(app, 6)
	local ordinary_row = 'role:listitem "1. Ordinary draft after editor timeout"'
	app:hover(ordinary_row)
	wait(app, 4)
	expect(app:has(ordinary_row .. ' >> role:button "Needs review"')).to_be(true)
	expect(app:tree(ordinary_row .. ' >> role:button "Edit"')).never.to_contain("disabled")
	expect(#stub_sent(app)).to_be(0)
end)
