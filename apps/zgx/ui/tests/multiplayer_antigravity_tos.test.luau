--!strict

local AGY_SHARE_NOTICE = "Google Antigravity's Terms of Service keep individual OAuth accounts owner-driven. Teammates can still join as Viewers (with Team Notes and Fork & Propose). Shared Driver access requires GEMINI_API_KEY, Google Cloud enterprise auth (agent-platform), or an Org Cloud sandbox."
local CODEX_SHARE_NOTICE = "OpenAI's Terms of Use keep individual ChatGPT/Codex OAuth accounts owner-driven. Teammates can still join as Viewers (with Team Notes and Fork & Propose). Shared Driver access requires OPENAI_API_KEY or an Org Cloud sandbox."
local CLAUDE_SHARE_NOTICE = "Anthropic's Consumer Terms keep individual Claude OAuth accounts owner-driven. Teammates can still join as Viewers (with Team Notes and Fork & Propose). Shared Driver access requires ANTHROPIC_API_KEY, enterprise auth (Bedrock, Vertex, or Foundry), or an Org Cloud sandbox."
local GENERIC_SHARE_NOTICE = "This provider's Terms keep individual OAuth accounts owner-driven. Teammates can still join as Viewers (with Team Notes and Fork & Propose). Shared Driver access requires an API key, enterprise auth, or an Org Cloud sandbox."

local AGY_SHARE_ERROR = "Shared driving is disabled for individual Antigravity OAuth accounts under Google Antigravity's Terms of Service. Invite teammates as Viewers (Team Notes and Fork & Propose stay available), or use GEMINI_API_KEY, Google Cloud enterprise auth (agent-platform), or an Org Cloud sandbox."
local CODEX_SHARE_ERROR = "Shared driving is disabled for individual ChatGPT/Codex OAuth accounts under OpenAI's Terms of Use. Invite teammates as Viewers (Team Notes and Fork & Propose stay available), or use OPENAI_API_KEY or an Org Cloud sandbox."
local CLAUDE_SHARE_ERROR = "Shared driving is disabled for individual Claude OAuth accounts under Anthropic's Consumer Terms. Invite teammates as Viewers (Team Notes and Fork & Propose stay available), or use ANTHROPIC_API_KEY, enterprise auth (Bedrock, Vertex, or Foundry), or an Org Cloud sandbox."
local GENERIC_SHARE_ERROR = "Shared driving is disabled for individual OAuth accounts under this provider's Terms. Invite teammates as Viewers (Team Notes and Fork & Propose stay available), or use an API key, enterprise auth, or an Org Cloud sandbox."

local AGY_CONTROL_ERROR = "Antigravity individual OAuth accounts are owner-driven under Google Antigravity's Terms of Service. Use Team Notes or Fork & Propose, or switch to GEMINI_API_KEY, Google Cloud enterprise auth (agent-platform), or an Org Cloud sandbox."
local CODEX_CONTROL_ERROR = "Codex individual OAuth accounts are owner-driven under OpenAI's Terms of Use. Use Team Notes or Fork & Propose, or switch to OPENAI_API_KEY or an Org Cloud sandbox."
local CLAUDE_CONTROL_ERROR = "Claude individual OAuth accounts are owner-driven under Anthropic's Consumer Terms. Use Team Notes or Fork & Propose, or switch to ANTHROPIC_API_KEY, enterprise auth (Bedrock, Vertex, or Foundry), or an Org Cloud sandbox."
local GENERIC_CONTROL_ERROR = "Individual OAuth accounts on this provider are owner-driven under its Terms. Use Team Notes or Fork & Propose, or switch to an API key, enterprise auth, or an Org Cloud sandbox."

local RAW_AGY_REJECTION = "Google Antigravity Terms of Service do not allow sharing an individual Antigravity account across users. Use Team Notes or Fork & Propose onto your own machine, or configure GEMINI_API_KEY / enterprise auth for shared driving."
local RAW_CODEX_REJECTION = "OpenAI Terms of Use do not allow sharing an individual ChatGPT/Codex account across users. Use Team Notes or Fork & Propose onto your own machine, or configure OPENAI_API_KEY / Org Cloud for shared driving."
local RAW_CLAUDE_REJECTION = "Anthropic Consumer Terms do not allow sharing an individual Claude account across users. Use Team Notes or Fork & Propose onto your own machine, or configure ANTHROPIC_API_KEY / enterprise auth / Org Cloud for shared driving."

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

local function stub_grants(app: any, chat_id: string): { any }
	local all: any = app:state("multiplayer_stub_control_grants") or {}
	return all[chat_id] or {}
end

local function stub_calls(app: any): { string }
	return (app:state("multiplayer_stub_calls") :: any) or {}
end

local function has_call(app: any, prefix: string): boolean
	for _, c in stub_calls(app) do
		if string.sub(c, 1, #prefix) == prefix then
			return true
		end
	end
	return false
end

test("multiplayer-antigravity-tos: Share popover shows provider-specific ToS notices for Antigravity, Codex, Claude Code, and generic fallback, blocks Driver promotion, and unlocks for API key", function()
	local app = boot()

	-- 1. Unshared local chats across all 3 consumer OAuth providers (no Edge share yet).
	app:set_state("agents.on_device", {
		[""] = {
			antigravity = {
				{ id = "agy-oauth", email = "ada@gmail.com", active = true, auth_kind = "oauth", key = false, windows = {} },
			},
			codex = {
				{ id = "codex-oauth", email = "ada@openai.test", active = true, auth_kind = "oauth", key = false, windows = {} },
			},
			["claude-code"] = {
				{ id = "claude-oauth", email = "ada@anthropic.test", active = true, auth_kind = "oauth", key = false, windows = {} },
			},
		},
	})

	local cases = {
		{
			id = "agy_local_unshared",
			harness = "antigravity",
			model = "antigravity/gemini-2.5-pro",
			reason = "antigravity_consumer_oauth",
			notice = AGY_SHARE_NOTICE,
		},
		{
			id = "codex_local_unshared",
			harness = "codex",
			model = "codex/gpt-5.4",
			reason = "codex_consumer_oauth",
			notice = CODEX_SHARE_NOTICE,
		},
		{
			id = "claude_local_unshared",
			harness = "claude-code",
			model = "claude-code/sonnet",
			reason = "claude_consumer_oauth",
			notice = CLAUDE_SHARE_NOTICE,
		},
	}

	for _, c in cases do
		seed_chat(app, c.id, {
			id = c.id,
			state = "ready",
			title = `Local {c.harness} work`,
			project = "atlas",
			device = "mac",
			branch = "main",
			harness = c.harness,
			model = c.model,
			role = "owner",
		}, {
			{ id = "m1", role = "assistant", text = `Ready on {c.harness}.` },
		})
		open_chat(app, c.id)

		app:click("#titlebar >> #share-popover-trigger")
		wait(app, 5)
		expect(app:has("#share-popover")).to_be(true)
		expect(app:has("#share-provider-tos-notice")).to_be(true)
		expect(app:has(`#share-provider-tos-notice >> "{c.notice}"`)).to_be(true)

		-- Org Viewer works, while Org Driver is hidden; share creation stamps owner_driven_reason.
		app:click("#share-org-viewer")
		wait(app, 6)
		expect(has_call(app, `multiplayer.update_share:{c.id}:viewer`)).to_be(true)
		expect(app:has("#share-org-driver")).to_be(false)
		local created_shares: any = app:state("multiplayer_stub_shares") or {}
		expect(created_shares[c.id].owner_driven_reason).to_be(c.reason)

		-- Inviting a Viewer works, Driver promotion button is hidden, removing Viewer works cleanly.
		app:click("#share-add-viewer-user_grace")
		wait(app, 6)
		expect(has_call(app, `multiplayer.add_member:{c.id}:user_grace:viewer`)).to_be(true)
		expect(app:has("#share-member-user_grace")).to_be(true)
		expect(app:has("#share-member-role-user_grace")).to_be(false)
		expect(app:has("#share-driver-warning")).to_be(false)

		app:click("#share-remove-user_grace")
		wait(app, 6)
		expect(has_call(app, `multiplayer.remove_member:{c.id}:user_grace`)).to_be(true)
		expect(app:has("#share-member-user_grace")).to_be(false)

		app:key("Escape")
		wait(app, 4)
	end

	-- 2. Existing Driver on share with owner_driven_reason: demote Driver -> Viewer works,
	--    cannot re-promote, unknown future reason falls back to safe generic notice,
	--    and switching to api_key + clearing owner_driven_reason restores Driver controls.
	seed_chat(app, "codex_existing_driver", {
		id = "codex_existing_driver",
		state = "ready",
		title = "Codex shared thread",
		project = "atlas",
		device = "mac",
		branch = "main",
		harness = "codex",
		model = "codex/gpt-5.4",
		role = "owner",
		shared = true,
	}, {
		{ id = "m1", role = "assistant", text = "Existing shared session." },
	})
	upsert_share(app, {
		chat_id = "codex_existing_driver",
		org_id = "org_1",
		owner_user_id = "user_ada",
		host_device_id = "mac",
		host_kind = "local",
		space_id = "atlas",
		branch = "main",
		title = "Codex shared thread",
		org_role = "viewer",
		local_terminal_opt_in = false,
		local_write_opt_in = false,
		owner_only_approvals = true,
		frozen = false,
		acl_version = 2,
		role = "owner",
		members = {
			{ user_id = "user_grace", role = "driver", invited_by = "user_ada" },
		},
		supports_control_grants = false,
		owner_driven_reason = "codex_consumer_oauth",
	})
	open_chat(app, "codex_existing_driver")
	app:click("#titlebar >> #share-popover-trigger")
	wait(app, 5)
	expect(app:has(`#share-provider-tos-notice >> "{CODEX_SHARE_NOTICE}"`)).to_be(true)
	expect(app:has("#share-org-driver")).to_be(false)
	expect(app:has("#share-member-role-user_grace")).to_be(true)

	-- Demote Driver -> Viewer succeeds without opening Driver warning, then hides promotion button.
	app:click("#share-member-role-user_grace")
	wait(app, 6)
	expect(app:has("#share-driver-warning")).to_be(false)
	expect(app:tree("#share-member-user_grace")).to_contain("Viewer")
	expect(app:has("#share-member-role-user_grace")).to_be(false)

	-- Unknown future owner_driven_reason renders safe generic fallback notice and stays locked.
	local unk_shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local unk = table.clone(unk_shares.codex_existing_driver)
	unk.owner_driven_reason = "future_provider_oauth"
	unk_shares.codex_existing_driver = unk
	app:set_state("multiplayer_stub_shares", unk_shares)
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 6)
	expect(app:has(`#share-provider-tos-notice >> "{GENERIC_SHARE_NOTICE}"`)).to_be(true)
	expect(app:has("#share-org-driver")).to_be(false)

	-- Switching local active Codex account to api_key (and clearing owner_driven_reason) unlocks Drivers.
	app:set_state("agents.on_device", {
		[""] = {
			antigravity = {
				{ id = "agy-key", email = "Gemini API key", active = true, auth_kind = "api_key", key = true, windows = {} },
			},
			codex = {
				{ id = "codex-key", email = "OpenAI API key", active = true, auth_kind = "api_key", key = true, windows = {} },
			},
			["claude-code"] = {
				{ id = "claude-key", email = "Anthropic API key", active = true, auth_kind = "api_key", key = true, windows = {} },
			},
		},
	})
	local cleared_shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local cleared = table.clone(cleared_shares.codex_existing_driver)
	cleared.owner_driven_reason = nil
	cleared_shares.codex_existing_driver = cleared
	app:set_state("multiplayer_stub_shares", cleared_shares)
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 6)

	expect(app:has("#share-provider-tos-notice")).to_be(false)
	expect(app:has("#share-org-driver")).to_be(true)
	expect(app:has("#share-member-role-user_grace")).to_be(true)

	-- 3. Server-side provider_tos_owner_only error mapping in Share popover across all 3 providers + fallback.
	for _, err_case in {
		{ raw = "provider_tos_owner_only:antigravity_consumer_oauth", want = AGY_SHARE_ERROR },
		{ raw = RAW_CODEX_REJECTION, want = CODEX_SHARE_ERROR },
		{ raw = RAW_CLAUDE_REJECTION, want = CLAUDE_SHARE_ERROR },
		{ raw = "provider_tos_owner_only", want = GENERIC_SHARE_ERROR },
	} do
		app:set_state("multiplayer_stub_share_error", err_case.raw)
		wait(app, 3)
		app:click("#share-add-viewer-user_alan")
		wait(app, 6)
		expect(app:has("#share-popover-error")).to_be(true)
		expect(app:has(`#share-popover-error >> "{err_case.want}"`)).to_be(true)
		expect(app:tree("#share-popover-error")).never.to_contain("Could not update multiplayer state")
	end
	expect(app:error()).to_be_nil()
end)

test("multiplayer-antigravity-tos: Control Grants hides request button, blocks stale viewer modal, disables owner Approve while keeping Decline across Antigravity, Codex, Claude Code, and generic fallback", function()
	local app = boot()

	seed_chat(app, "oauth_ctrl_thread", {
		id = "oauth_ctrl_thread",
		state = "ready",
		title = "Consumer OAuth pairing",
		project = "atlas",
		device = "grace-mbp",
		branch = "feat/oauth",
		harness = "claude-code",
		model = "claude-code/sonnet",
		role = "viewer",
		shared = true,
	}, {
		{ id = "m1", role = "assistant", text = "Analyzing trace." },
	})
	upsert_share(app, {
		chat_id = "oauth_ctrl_thread",
		org_id = "org_1",
		owner_user_id = "user_grace",
		host_device_id = "grace-mbp",
		host_kind = "local",
		space_id = "atlas",
		branch = "feat/oauth",
		title = "Consumer OAuth pairing",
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
		supports_control_grants = true,
		owner_driven_reason = nil,
	})
	open_chat(app, "oauth_ctrl_thread")

	-- Viewer opens Request Control modal before owner_driven_reason arrives.
	expect(app:has("#share-request-control-btn")).to_be(true)
	app:click("#share-request-control-btn")
	wait(app, 5)
	expect(app:has("#control-request-modal-body")).to_be(true)

	-- Cycle all 3 known reasons + unknown fallback while modal is stale/open!
	for _, modal_case in {
		{ reason = "antigravity_consumer_oauth", want = AGY_CONTROL_ERROR },
		{ reason = "codex_consumer_oauth", want = CODEX_CONTROL_ERROR },
		{ reason = "claude_consumer_oauth", want = CLAUDE_CONTROL_ERROR },
		{ reason = "future_provider_oauth", want = GENERIC_CONTROL_ERROR },
	} do
		local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
		local updated = table.clone(shares.oauth_ctrl_thread)
		updated.owner_driven_reason = modal_case.reason
		updated.supports_control_grants = false
		shares.oauth_ctrl_thread = updated
		app:set_state("multiplayer_stub_shares", shares)
		app:command("multiplayer_stub.sync_control_grants")
		wait(app, 6)

		expect(app:has("#control-request-blocker")).to_be(true)
		expect(app:has(`#control-request-blocker >> "{modal_case.want}"`)).to_be(true)
		app:click('role:button "Send request"')
		wait(app, 4)
		expect(#stub_grants(app, "oauth_ctrl_thread")).to_be(0)
	end

	app:click('role:button "Cancel"')
	wait(app, 5)

	-- Back in the titlebar, Request Control button is hidden for viewer!
	expect(app:has("#share-request-control-btn")).to_be(false)

	-- Seed a pending control grant and switch to Owner (Grace).
	local all_grants = table.clone((app:state("multiplayer_stub_control_grants") :: any) or {})
	all_grants.oauth_ctrl_thread = {
		{
			seq = 1,
			rev_seq = 1,
			id = "cg_oauth_1",
			chat_id = "oauth_ctrl_thread",
			requester_user_id = "user_ada",
			scope = "one_turn",
			status = "pending",
			reason = "Run unit tests",
			created_at = os.time() * 1000,
			updated_at = os.time() * 1000,
			max_turns = 1,
			used_turns = 0,
		},
	}
	app:set_state("multiplayer_stub_control_grants", all_grants)
	set_user(app, "user_grace", "Grace", "grace@acme.dev")

	for _, owner_case in {
		{ reason = "antigravity_consumer_oauth", want = AGY_CONTROL_ERROR },
		{ reason = "codex_consumer_oauth", want = CODEX_CONTROL_ERROR },
		{ reason = "claude_consumer_oauth", want = CLAUDE_CONTROL_ERROR },
	} do
		local owner_shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
		local owner_sh = table.clone(owner_shares.oauth_ctrl_thread)
		owner_sh.role = "owner"
		owner_sh.owner_driven_reason = owner_case.reason
		owner_shares.oauth_ctrl_thread = owner_sh
		app:set_state("multiplayer_stub_shares", owner_shares)
		app:command("multiplayer_stub.sync_control_grants")
		wait(app, 6)

		expect(app:has("#control-owner-pending-banner")).to_be(true)
		expect(app:has("#control-tos-blocked-cg_oauth_1")).to_be(true)
		expect(app:has(`#control-owner-pending-banner >> "{owner_case.want}"`)).to_be(true)

		-- Approve is disabled -> clicking leaves grant pending.
		app:click("#control-approve-cg_oauth_1")
		wait(app, 4)
		expect(stub_grants(app, "oauth_ctrl_thread")[1].status).to_be("pending")
	end

	-- Also verify local owner detection works even when share.owner_driven_reason is nil (older Edge) on Claude Code!
	app:set_state("agents.on_device", {
		["grace-mbp"] = {
			["claude-code"] = {
				{ id = "claude-oauth", email = "grace@anthropic.test", active = true, auth_kind = "oauth", key = false, windows = {} },
			},
		},
	})
	local legacy_shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local legacy_sh = table.clone(legacy_shares.oauth_ctrl_thread)
	legacy_sh.owner_driven_reason = nil
	legacy_sh.supports_control_grants = true
	legacy_shares.oauth_ctrl_thread = legacy_sh
	app:set_state("multiplayer_stub_shares", legacy_shares)
	app:command("multiplayer_stub.sync_control_grants")
	wait(app, 6)
	expect(app:has("#control-tos-blocked-cg_oauth_1")).to_be(true)
	expect(app:has(`#control-owner-pending-banner >> "{CLAUDE_CONTROL_ERROR}"`)).to_be(true)
	app:click("#control-approve-cg_oauth_1")
	wait(app, 4)
	expect(stub_grants(app, "oauth_ctrl_thread")[1].status).to_be("pending")

	-- Decline stays enabled and transitions the pending request to declined!
	app:click("#control-decline-cg_oauth_1")
	wait(app, 6)
	expect(stub_grants(app, "oauth_ctrl_thread")[1].status).to_be("declined")
	expect(app:has("#control-owner-pending-banner")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("multiplayer-antigravity-tos-composer: main composer maps provider_tos_owner_only and raw doc_host ToS strings for Antigravity, Codex, Claude Code, and generic fallback", function()
	local app = boot()
	seed_chat(app, "oauth_driver_thread", {
		id = "oauth_driver_thread",
		state = "ready",
		title = "OAuth driver thread",
		project = "atlas",
		device = "grace-mbp",
		branch = "main",
		harness = "antigravity",
		model = "antigravity/gemini-2.5-pro",
		role = "driver",
		shared = true,
	}, {
		{ id = "m1", role = "assistant", text = "Previous reply." },
	})
	upsert_share(app, {
		chat_id = "oauth_driver_thread",
		org_id = "org_1",
		owner_user_id = "user_grace",
		host_device_id = "grace-mbp",
		host_kind = "local",
		space_id = "atlas",
		branch = "main",
		title = "OAuth driver thread",
		org_role = "driver",
		local_terminal_opt_in = false,
		local_write_opt_in = false,
		owner_only_approvals = true,
		frozen = false,
		acl_version = 1,
		role = "driver",
		members = {
			{ user_id = "user_ada", role = "driver", invited_by = "user_grace" },
		},
		supports_control_grants = false,
		owner_driven_reason = "antigravity_consumer_oauth",
	})
	open_chat(app, "oauth_driver_thread")

	local cases = {
		{ err = nil, want = AGY_CONTROL_ERROR, prompt = "Run antigravity via share reason" },
		{ err = RAW_AGY_REJECTION, want = AGY_CONTROL_ERROR, prompt = "Run antigravity raw" },
		{ err = RAW_CODEX_REJECTION, want = CODEX_CONTROL_ERROR, prompt = "Run codex raw" },
		{ err = RAW_CLAUDE_REJECTION, want = CLAUDE_CONTROL_ERROR, prompt = "Run claude raw" },
		{ err = "provider_tos_owner_only:codex_consumer_oauth", want = CODEX_CONTROL_ERROR, prompt = "Run codex tagged" },
		{ err = "provider_tos_owner_only:claude_consumer_oauth", want = CLAUDE_CONTROL_ERROR, prompt = "Run claude tagged" },
	}

	for _, c in cases do
		app:set_state("multiplayer_stub_send_error", c.err)
		wait(app, 3)
		app:fill("#chat-composer >> role:textbox", c.prompt)
		wait(app, 4)
		app:click('#chat-composer >> role:button "Send message"')
		wait(app, 8)
		expect(app:has(`#chat-composer >> role:listitem "{c.want}"`)).to_be(true)
		expect(app:tree("#chat-composer")).never.to_contain("Couldn't send")

		app:click('#chat-composer >> role:button "Open Alerts"')
		wait(app, 4)
		app:click(`#chat-composer >> role:button "Dismiss {c.want}"`)
		wait(app, 4)
		expect(app:has(`#chat-composer >> role:listitem "{c.want}"`)).to_be(false)
	end

	-- Unknown bare provider_tos_owner_only on a non-tagged share uses generic fallback.
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local sh = table.clone(shares.oauth_driver_thread)
	sh.owner_driven_reason = "future_provider_oauth"
	shares.oauth_driver_thread = sh
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.sync_control_grants")
	app:set_state("multiplayer_stub_send_error", "provider_tos_owner_only")
	wait(app, 4)
	app:fill("#chat-composer >> role:textbox", "Run generic fallback")
	wait(app, 4)
	app:click('#chat-composer >> role:button "Send message"')
	wait(app, 8)
	expect(app:has(`#chat-composer >> role:listitem "{GENERIC_CONTROL_ERROR}"`)).to_be(true)
	expect(app:tree("#chat-composer")).never.to_contain("Couldn't send")
	expect(app:error()).to_be_nil()
end)

test("multiplayer-antigravity-tos-composer: lane_tab composer maps provider_tos_owner_only and raw doc_host ToS strings for Antigravity, Codex, Claude Code, and generic fallback", function()
	local app = mount("lanes_fixture.luau")
	app:resize(1200, 900)
	wait(app, 8)
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	wait(app, 8)

	local cases = {
		{ err = "provider_tos_owner_only:antigravity_consumer_oauth", want = AGY_CONTROL_ERROR, prompt = "Run lane agy code" },
		{ err = RAW_AGY_REJECTION, want = AGY_CONTROL_ERROR, prompt = "Run lane agy raw" },
		{ err = RAW_CODEX_REJECTION, want = CODEX_CONTROL_ERROR, prompt = "Run lane codex raw" },
		{ err = RAW_CLAUDE_REJECTION, want = CLAUDE_CONTROL_ERROR, prompt = "Run lane claude raw" },
		{ err = "provider_tos_owner_only", want = CODEX_CONTROL_ERROR, prompt = "Run lane bare code on local codex lane" },
	}

	for _, c in cases do
		app:set_state("test_send_fail_message", c.err)
		wait(app, 3)
		app:fill(".side-chat-tab >> role:textbox", c.prompt)
		wait(app, 4)
		app:click('.side-chat-tab >> role:button "Send message"')
		wait(app, 8)
		expect(app:has(`.side-chat-tab >> role:listitem "{c.want}"`)).to_be(true)
		expect(app:tree(".side-chat-tab")).never.to_contain("Couldn't send")

		app:click('.side-chat-tab >> role:button "Open Alerts"')
		wait(app, 4)
		app:click(`.side-chat-tab >> role:button "Dismiss {c.want}"`)
		wait(app, 4)
		expect(app:has(`.side-chat-tab >> role:listitem "{c.want}"`)).to_be(false)
	end
	expect(app:error()).to_be_nil()
end)
