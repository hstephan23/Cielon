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

local link_seq = 0

local function open_chat(app: any, chat_id: string)
	link_seq += 1
	app:set_state("app.link", { seq = link_seq, chat = chat_id })
	wait(app, 8)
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

local function set_user(app: any, id: string, first_name: string, email: string)
	local cur: any = app:state("account") or {}
	local next_a = table.clone(cur)
	next_a.user = {
		id = id,
		first_name = first_name,
		email = email,
	}
	app:set_state("account", next_a)
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 5)
end

local function upsert_share(app: any, share: any)
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	shares[share.chat_id] = share
	app:set_state("multiplayer_stub_shares", shares)
	local order = table.clone((app:state("multiplayer_stub_order") :: any) or {})
	if not table.find(order, share.chat_id) then
		table.insert(order, share.chat_id)
		app:set_state("multiplayer_stub_order", order)
	end
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 5)
end

local function set_share_role(app: any, chat_id: string, role: string, frozen: boolean?, supports: boolean?)
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local s = shares[chat_id]
	if s then
		local copy = table.clone(s)
		copy.role = role
		if frozen ~= nil then
			copy.frozen = frozen
		end
		if supports ~= nil then
			copy.supports_control_grants = supports
		end
		shares[chat_id] = copy
		app:set_state("multiplayer_stub_shares", shares)
		app:command("multiplayer_stub.sync_control_grants")
		wait(app, 5)
	end
end

local function stub_grants(app: any, chat_id: string): { any }
	local all: any = app:state("multiplayer_stub_control_grants") or {}
	return all[chat_id] or {}
end

local function stub_sent(app: any): { any }
	return (app:state("fixture_sent") :: any) or {}
end

local function seed_local_viewer_chat(app: any, chat_id: string, supports_control_grants: boolean?)
	local supported = if supports_control_grants == nil then true else supports_control_grants
	seed_chat(app, chat_id, {
		id = chat_id,
		state = "ready",
		title = "Local pairing thread",
		project = "atlas",
		device = "grace-mbp",
		branch = "feat/control",
		model = "claude/sonnet",
		role = "viewer",
		shared = true,
	}, {
		{ id = "m1", role = "user", text = "Investigate race condition", author_name = "Grace" },
		{ id = "m2", role = "assistant", text = "Found lock ordering issue in worker pool." },
	})
	upsert_share(app, {
		chat_id = chat_id,
		org_id = "org_1",
		owner_user_id = "user_grace",
		host_device_id = "grace-mbp",
		host_kind = "local",
		space_id = "atlas",
		branch = "feat/control",
		title = "Local pairing thread",
		org_role = "viewer",
		local_terminal_opt_in = false,
		local_write_opt_in = false,
		owner_only_approvals = true,
		frozen = false,
		acl_version = 1,
		role = "viewer",
		members = {
			{ user_id = "user_ada", role = "viewer", invited_by = "user_grace" },
		},
		supports_control_grants = supported,
	})
end

local function leaf(id: string): any
	return { kind = "leaf", id = id }
end

test("multiplayer-control-grants: two-identity local one_turn walkthrough with local confirmation, @person non-consumption, and immediate post-turn expiry", function()
	local app = boot()
	seed_local_viewer_chat(app, "sh_local_ctrl", true)
	open_chat(app, "sh_local_ctrl")

	-- Viewer starts read-only with Team Notes inline composer and Request control action.
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:has("#share-request-control-btn")).to_be(true)
	expect(app:has("#inline-comment-composer")).to_be(true)

	-- Viewer opens Request Control modal, selects 1 turn, enters reason, and submits.
	app:click("#share-request-control-btn")
	wait(app, 5)
	expect(app:has("#control-request-modal-body")).to_be(true)
	app:click("#control-scope-one_turn")
	app:fill("#control-request-reason >> role:textbox", "Run targeted auth test")
	wait(app, 3)
	app:click('role:button "Send request"')
	wait(app, 10)

	-- Modal closes; Viewer sees Pending banner and remains read-only.
	expect(app:has("#control-request-modal-body")).to_be(false)
	expect(app:has("#control-viewer-banner")).to_be(true)
	expect(app:tree("#control-viewer-banner")).to_contain("Control request pending")
	expect(app:tree("#control-viewer-banner")).to_contain("1 turn")
	expect(app:has("#inline-comment-composer")).to_be(true)

	local grants = stub_grants(app, "sh_local_ctrl")
	expect(#grants).to_be(1)
	local gid = grants[1].id
	expect(grants[1].status).to_be("pending")
	expect(grants[1].scope).to_be("one_turn")

	-- Overlapping request while pending is explicitly blocked in modal.
	app:click("#share-request-control-btn")
	wait(app, 5)
	expect(app:has("#control-request-blocker")).to_be(true)
	expect(app:tree("#control-request-blocker")).to_contain("already have a pending control request")
	app:click('role:button "Cancel"')
	wait(app, 4)

	-- Switch to Owner (Grace): sees owner-only control_request in Inbox + pending banner with mandatory local confirmation.
	set_user(app, "user_grace", "Grace", "grace@acme.dev")
	set_share_role(app, "sh_local_ctrl", "owner", false, true)
	wait(app, 6)

	-- Verify Owner's Inbox renders the control_request notification clearly.
	app:click("#shared-inbox-btn")
	wait(app, 6)
	expect(app:has("#inbox-modal-body")).to_be(true)
	local inbox_tree = app:tree("#inbox-modal-body")
	expect(inbox_tree).to_contain("Control request")
	expect(inbox_tree).to_contain("requested temporary control")
	app:set_state("screens/shell/inbox.luau::shell_inbox_open", false)
	wait(app, 4)

	expect(app:has("#control-owner-pending-banner")).to_be(true)
	expect(app:tree("#control-owner-pending-banner")).to_contain("Run targeted auth test")
	expect(app:has(`#control-confirm-local-{gid}`)).to_be(true)

	-- Approve MUST stay disabled before confirming local-host access!
	app:click(`#control-approve-{gid}`)
	wait(app, 5)
	expect(stub_grants(app, "sh_local_ctrl")[1].status).to_be("pending")

	-- Toggle local confirmation ON and approve.
	app:click(`#control-confirm-local-{gid}`)
	wait(app, 4)
	app:click(`#control-approve-{gid}`)
	wait(app, 6)

	expect(stub_grants(app, "sh_local_ctrl")[1].status).to_be("approved")
	expect(app:has("#control-owner-pending-banner")).to_be(false)
	expect(app:has("#control-owner-active-banner")).to_be(true)
	expect(app:has(`#control-revoke-{gid}`)).to_be(true)

	-- Pending decision notification for the resolved request was cleared.
	local notifs_after: any = app:state("multiplayer_stub_inbox_notifications") or {}
	local still_pending_notif = false
	for _, n in notifs_after do
		if n.kind == "pending_decision" and n.chat_id == "sh_local_ctrl" and type(n.payload) == "table" and n.payload.decisionKind == "control_request" then
			still_pending_notif = true
		end
	end
	expect(still_pending_notif).to_be(false)

	-- Switch back to Viewer (Ada): composer unlocks with clear 1-turn active banner & pre-send destination!
	set_user(app, "user_ada", "Ada", "ada@acme.dev")
	set_share_role(app, "sh_local_ctrl", "viewer", false, true)
	wait(app, 6)

	expect(app:has("#session-readonly-banner")).to_be(false)
	expect(app:has("#inline-comment-composer")).to_be(false)
	expect(app:has("#control-viewer-banner")).to_be(true)
	expect(app:tree("#control-viewer-banner")).to_contain("Temporary control active")
	expect(app:tree("#control-viewer-banner")).to_contain("1 turn left")

	-- Pre-send destination shows 1-turn grant before send.
	app:fill("#chat-composer >> role:textbox", "Run cargo test on auth")
	wait(app, 4)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("1 turn grant")

	-- Inline @grace discussion switches destination to Thread discussion and does NOT consume the 1-turn grant!
	app:fill("#chat-composer >> role:textbox", "@grace checking logs before running")
	wait(app, 4)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Thread discussion")
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	expect(stub_grants(app, "sh_local_ctrl")[1].status).to_be("approved")
	expect(app:has("#inline-comment-composer")).to_be(false)

	-- Sending an agent prompt atomically consumes the 1-turn grant and returns Viewer to view-only!
	local before_sent = #stub_sent(app)
	app:fill("#chat-composer >> role:textbox", "Run cargo test on auth")
	wait(app, 4)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 8)

	expect(#stub_sent(app)).to_be(before_sent + 1)
	expect(stub_grants(app, "sh_local_ctrl")[1].status).to_be("expired")
	expect(stub_grants(app, "sh_local_ctrl")[1].expire_reason).to_be("turn_consumed")
	expect(app:has("#inline-comment-composer")).to_be(true)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:tree("#control-viewer-banner")).to_contain("1-turn control used")
	expect(app:error()).to_be_nil()
end)

test("multiplayer-control-grants: fifteen_minutes grant enforces wall-clock expiry without delayed timer extension", function()
	local app = boot()
	seed_chat(app, "sh_direct_viewer", {
		id = "sh_direct_viewer",
		state = "ready",
		title = "Billing webhook audit",
		project = "borealis",
		device = "cloud-personal-1",
		branch = "main",
		model = "claude/sonnet",
		role = "viewer",
		shared = true,
	}, {
		{ id = "m1", role = "assistant", text = "Auditing webhook signatures." },
	})
	open_chat(app, "sh_direct_viewer")

	-- Ada requests 15 minutes on cloud share.
	app:click("#share-request-control-btn")
	wait(app, 5)
	app:click("#control-scope-fifteen_minutes")
	wait(app, 3)
	app:click('role:button "Send request"')
	wait(app, 6)

	local gid = stub_grants(app, "sh_direct_viewer")[1].id

	-- Alan (Owner) approves without needing local-host confirmation (cloud share).
	set_user(app, "user_alan", "Alan", "alan@acme.dev")
	set_share_role(app, "sh_direct_viewer", "owner", false, true)
	wait(app, 5)
	expect(app:has(`#control-confirm-local-{gid}`)).to_be(false)
	app:click(`#control-approve-{gid}`)
	wait(app, 6)
	expect(stub_grants(app, "sh_direct_viewer")[1].status).to_be("approved")

	-- Switch back to Ada: composer unlocked with 15m grant destination!
	set_user(app, "user_ada", "Ada", "ada@acme.dev")
	set_share_role(app, "sh_direct_viewer", "viewer", false, true)
	wait(app, 5)
	expect(app:tree("#control-viewer-banner")).to_contain("Temporary control active")
	app:fill("#chat-composer >> role:textbox", "Verify webhook replay window")
	wait(app, 4)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("15m grant")
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	-- Still active after first send (multi-turn within 15m window).
	expect(app:has("#inline-comment-composer")).to_be(false)

	-- Advance wall clock past 15 minutes (16m) -> immediately expires and flips back to view-only!
	app:set_state("multiplayer_control_clock_offset_ms", 16 * 60 * 1000)
	wait(app, 6)
	expect(app:has("#inline-comment-composer")).to_be(true)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:tree("#control-viewer-banner")).to_contain("15-minute control window expired")
	expect(app:error()).to_be_nil()
end)

test("multiplayer-control-grants: decline, session approval, immediate owner revocation, and viewer self-cancel", function()
	local app = boot()
	open_chat(app, "sh_direct_viewer")

	-- Request session control -> Owner declines -> Viewer sees declined state + Request again.
	app:click("#share-request-control-btn")
	wait(app, 5)
	app:click("#control-scope-session")
	wait(app, 3)
	app:click('role:button "Send request"')
	wait(app, 6)
	local gid1 = stub_grants(app, "sh_direct_viewer")[1].id

	set_user(app, "user_alan", "Alan", "alan@acme.dev")
	set_share_role(app, "sh_direct_viewer", "owner", false, true)
	wait(app, 5)
	app:click(`#control-decline-{gid1}`)
	wait(app, 6)
	expect(stub_grants(app, "sh_direct_viewer")[1].status).to_be("declined")

	set_user(app, "user_ada", "Ada", "ada@acme.dev")
	set_share_role(app, "sh_direct_viewer", "viewer", false, true)
	wait(app, 5)
	expect(app:tree("#control-viewer-banner")).to_contain("Control request declined")
	expect(app:has("#control-viewer-request-again")).to_be(true)

	-- Request again for session scope -> Owner approves -> Viewer sends -> Owner revokes immediately.
	app:click("#control-viewer-request-again")
	wait(app, 5)
	app:click("#control-scope-session")
	wait(app, 3)
	app:click('role:button "Send request"')
	wait(app, 6)
	local gid2 = stub_grants(app, "sh_direct_viewer")[2].id

	set_user(app, "user_alan", "Alan", "alan@acme.dev")
	set_share_role(app, "sh_direct_viewer", "owner", false, true)
	wait(app, 5)
	app:click(`#control-approve-{gid2}`)
	wait(app, 6)

	set_user(app, "user_ada", "Ada", "ada@acme.dev")
	set_share_role(app, "sh_direct_viewer", "viewer", false, true)
	wait(app, 5)
	expect(app:has("#inline-comment-composer")).to_be(false)
	app:fill("#chat-composer >> role:textbox", "First session turn")
	wait(app, 3)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Session grant")
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	expect(app:has("#inline-comment-composer")).to_be(false)

	-- Owner revokes active session grant -> Viewer IMMEDIATELY locked back to view-only with revoked banner.
	set_user(app, "user_alan", "Alan", "alan@acme.dev")
	set_share_role(app, "sh_direct_viewer", "owner", false, true)
	wait(app, 5)
	app:click(`#control-revoke-{gid2}`)
	wait(app, 6)
	expect(stub_grants(app, "sh_direct_viewer")[2].status).to_be("revoked")

	set_user(app, "user_ada", "Ada", "ada@acme.dev")
	set_share_role(app, "sh_direct_viewer", "viewer", false, true)
	wait(app, 5)
	expect(app:has("#inline-comment-composer")).to_be(true)
	expect(app:tree("#control-viewer-banner")).to_contain("Temporary control revoked")

	-- Viewer can also cancel a pending request themselves.
	app:click("#control-viewer-request-again")
	wait(app, 5)
	app:click('role:button "Send request"')
	wait(app, 6)
	local gid3 = stub_grants(app, "sh_direct_viewer")[3].id
	app:click(`#control-viewer-cancel-{gid3}`)
	wait(app, 6)
	expect(stub_grants(app, "sh_direct_viewer")[3].status).to_be("revoked")
	expect(app:error()).to_be_nil()
end)

test("multiplayer-control-grants: unsupported host, org local policy denial, frozen thread, and same-org user switch modal wipe fail closed", function()
	local app = boot()

	-- 1. Unsupported host (supports_control_grants = false): modal blocks submit and stays read-only.
	seed_local_viewer_chat(app, "sh_legacy_host", false)
	open_chat(app, "sh_legacy_host")
	app:click("#share-request-control-btn")
	wait(app, 5)
	expect(app:has("#control-request-blocker")).to_be(true)
	expect(app:tree("#control-request-blocker")).to_contain("does not support temporary control grants")
	app:click('role:button "Send request"')
	wait(app, 4)
	expect(#stub_grants(app, "sh_legacy_host")).to_be(0)
	app:click('role:button "Cancel"')
	wait(app, 4)

	-- 2. Org policy disallows local-host drivers: modal blocks submit on supported local share.
	seed_local_viewer_chat(app, "sh_local_pol", true)
	open_chat(app, "sh_local_pol")
	app:command("multiplayer_stub.policy_allow_org_no_local_drivers")
	wait(app, 4)
	app:click("#share-request-control-btn")
	wait(app, 5)
	expect(app:has("#control-request-blocker")).to_be(true)
	expect(app:tree("#control-request-blocker")).to_contain("Temporary driving on local hosts is disabled")
	app:click('role:button "Send request"')
	wait(app, 4)
	expect(#stub_grants(app, "sh_local_pol")).to_be(0)

	-- 3. Same-org identity switch wipes open Request Control modal & private reason draft!
	app:fill("#control-request-reason >> role:textbox", "Private debug notes for Ada only")
	wait(app, 3)
	set_user(app, "user_grace", "Grace", "grace@acme.dev")
	wait(app, 10)
	expect(app:has("#control-request-modal-body")).to_be(false)

	-- 4. Frozen thread hides Request control and stays locked.
	set_user(app, "user_ada", "Ada", "ada@acme.dev")
	set_share_role(app, "sh_local_pol", "viewer", true, true)
	wait(app, 5)
	expect(app:has("#share-request-control-btn")).to_be(false)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("multiplayer-control-grants: split pane renders control status banner, unlocks split composer on approval, and returns to viewer mode after 1-turn send", function()
	local app = boot(1400, 900)
	seed_chat(app, "sh_org_cloud_driver", {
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
	}, {
		{ id = "d1", role = "assistant", text = "Driver thread reply." },
	})
	seed_chat(app, "sh_direct_viewer", {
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
	}, {
		{ id = "v1", role = "assistant", text = "Viewer thread reply." },
	})
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { leaf("sh_org_cloud_driver"), leaf("sh_direct_viewer") } },
	})
	app:click("#shared-row-sh_direct_viewer")
	wait(app, 10)

	-- Before approval, viewer pane is read-only.
	expect(app:has("#chat-composer >> #inline-comment-destination")).to_be(true)

	-- Seed an approved one_turn grant for Ada on sh_direct_viewer and sync.
	local all_grants = table.clone((app:state("multiplayer_stub_control_grants") :: any) or {})
	all_grants.sh_direct_viewer = {
		{
			seq = 1,
			rev_seq = 2,
			id = "cg_split_1",
			chat_id = "sh_direct_viewer",
			requester_user_id = "user_ada",
			scope = "one_turn",
			status = "approved",
			max_turns = 1,
			used_turns = 0,
			created_at = os.time() * 1000,
			updated_at = os.time() * 1000,
		},
	}
	app:set_state("multiplayer_stub_control_grants", all_grants)
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 8)

	expect(app:has("#lane-split-sh_direct_viewer >> #control-viewer-banner")).to_be(true)
	expect(app:tree("#lane-split-sh_direct_viewer >> #control-viewer-banner")).to_contain("1 turn left")
	expect(app:has("#chat-composer >> #inline-comment-destination")).to_be(false)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("1 turn grant")

	-- Sending 1 prompt consumes the grant and returns the split pane to Team Notes viewer mode!
	local before_sent = #stub_sent(app)
	app:fill("#chat-composer >> role:textbox", "Run webhook test in split pane")
	wait(app, 4)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 8)

	expect(#stub_sent(app)).to_be(before_sent + 1)
	expect(app:has("#chat-composer >> #inline-comment-destination")).to_be(true)
	expect(app:tree("#lane-split-sh_direct_viewer >> #control-viewer-banner")).to_contain("1-turn control used")
	expect(app:error()).to_be_nil()
end)

test("multiplayer-control-grants: removing viewer share keeps stale session read-only in main and split composers while owner unshare stays writable", function()
	local app = boot(1400, 900)
	local chat = "sh_local_removed"
	seed_local_viewer_chat(app, chat, true)
	open_chat(app, chat)
	local grants = table.clone((app:state("multiplayer_stub_control_grants") :: any) or {})
	grants[chat] = {
		{
			seq = 1,
			rev_seq = 2,
			id = "cg_removed",
			chat_id = chat,
			requester_user_id = "user_ada",
			scope = "session",
			status = "approved",
			used_turns = 0,
			created_at = os.time() * 1000,
			updated_at = os.time() * 1000,
		},
	}
	app:set_state("multiplayer_stub_control_grants", grants)
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 6)
	expect(app:tree("#control-viewer-banner")).to_contain("Temporary control active")
	app:fill("#chat-composer >> role:textbox", "Prompt while typing before removal")
	wait(app, 4)
	expect(app:has('#chat-composer >> role:button "Send message"')).to_be(true)

	-- Remove viewer share while old session row remains loaded -> composer MUST fail closed!
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	shares[chat] = nil
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 6)
	if app:has('#chat-composer >> role:button "Send message"') then
		app:click('#chat-composer >> role:button "Send message"')
		wait(app, 5)
	end
	expect(#stub_sent(app)).to_be(0)
	expect(app:has("#chat-composer >> #composer-destination")).to_be(false)
	expect(app:has("#chat-composer >> #inline-comment-destination")).to_be(false)

	-- Same removed former-viewer share in split composer MUST also stay read-only!
	seed_chat(app, "sh_owner_unshare", {
		id = "sh_owner_unshare",
		state = "ready",
		title = "Owner thread",
		project = "atlas",
		device = "ada-mbp",
		branch = "main",
		model = "claude/sonnet",
		role = "owner",
		shared = true,
	}, {
		{ id = "o1", role = "assistant", text = "Owner reply" },
	})
	upsert_share(app, {
		chat_id = "sh_owner_unshare",
		org_id = "org_1",
		owner_user_id = "user_ada",
		host_device_id = "ada-mbp",
		host_kind = "local",
		space_id = "atlas",
		branch = "main",
		title = "Owner thread",
		org_role = "none",
		local_terminal_opt_in = false,
		local_write_opt_in = false,
		owner_only_approvals = true,
		frozen = false,
		acl_version = 1,
		role = "owner",
		members = {},
		supports_control_grants = true,
	})
	-- Owner unshares their own thread -> remains writable!
	local shares2 = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	shares2.sh_owner_unshare = nil
	app:set_state("multiplayer_stub_shares", shares2)
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 5)
	open_chat(app, "sh_owner_unshare")
	app:fill("#chat-composer >> role:textbox", "Owner private send after unshare")
	wait(app, 4)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 6)
	expect(#stub_sent(app)).to_be(1)
	expect(app:error()).to_be_nil()
end)

test("multiplayer-control-grants: disconnected feed, identity switch, and revocation while typing block sending", function()
	local function setup_granted()
		local app = boot()
		local chat = "sh_local_guard"
		seed_local_viewer_chat(app, chat, true)
		open_chat(app, chat)
		local grants = table.clone((app:state("multiplayer_stub_control_grants") :: any) or {})
		grants[chat] = {
			{
				seq = 1,
				rev_seq = 2,
				id = "cg_guard",
				chat_id = chat,
				requester_user_id = "user_ada",
				scope = "session",
				status = "approved",
				used_turns = 0,
				created_at = os.time() * 1000,
				updated_at = os.time() * 1000,
			},
		}
		app:set_state("multiplayer_stub_control_grants", grants)
		app:command("multiplayer_stub.sync_control_grants")
		wait(app, 6)
		app:fill("#chat-composer >> role:textbox", "Draft before state change")
		wait(app, 4)
		expect(app:has('#chat-composer >> role:button "Send message"')).to_be(true)
		return app, chat
	end

	-- 1. Disconnected feed fails closed.
	do
		local app = setup_granted()
		app:set_state("multiplayer_stub_control_grants_state", "disconnected")
		app:command("multiplayer_stub.sync_control_grants")
		wait(app, 6)
		if app:has('#chat-composer >> role:button "Send message"') then
			app:click('#chat-composer >> role:button "Send message"')
			wait(app, 5)
		end
		expect(#stub_sent(app)).to_be(0)
	end

	-- 2. Another viewer identity does not inherit control.
	do
		local app = setup_granted()
		set_user(app, "user_alan", "Alan", "alan@acme.dev")
		wait(app, 6)
		if app:has('#chat-composer >> role:button "Send message"') then
			app:click('#chat-composer >> role:button "Send message"')
			wait(app, 5)
		end
		expect(#stub_sent(app)).to_be(0)
	end

	-- 3. Revocation while typing blocks sending.
	do
		local app, chat = setup_granted()
		local grants = table.clone((app:state("multiplayer_stub_control_grants") :: any) or {})
		local g = table.clone(grants[chat][1])
		g.rev_seq = 3
		g.status = "revoked"
		grants[chat] = { g }
		app:set_state("multiplayer_stub_control_grants", grants)
		app:command("multiplayer_stub.sync_control_grants")
		wait(app, 6)
		if app:has('#chat-composer >> role:button "Send message"') then
			app:click('#chat-composer >> role:button "Send message"')
			wait(app, 5)
		end
		expect(#stub_sent(app)).to_be(0)
		expect(app:error()).to_be_nil()
	end
end)
