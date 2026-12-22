#[test]
fn multiplayer_open_request_modal_and_personal_cloud_probe_passes() {
    use crate::plugins::live;

    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let root = tempfile::tempdir().expect("tempdir");
    let templates = root.path().join("templates");
    live::sync_zeron(&ui, &templates).expect("sync_zeron");
    let live_dir = templates.join(live::ZERON);
    let probe_fixture = live_dir.join("owner_driven_probe_fixture.luau");
    std::fs::write(
        &probe_fixture,
        r#"--!strict
local ds = require("@ds")
ds.setup()
local auth = require("@account/auth")
local agents = require("@account/agents")
local sessions = require("@account/sessions")
local multiplayer = require("@account/multiplayer")
local ControlGrants = require("@app/screens/chat/control_grants")
local settings_store = require("@app/screens/settings/store")

local probe_result = ui.state("owner_driven_probe_result", {} :: { [string]: any })
local target_chat = ui.state("owner_driven_probe_chat", "")

ui.command {
	id = "probe.setup_signed_in",
	title = "Sign in probe user",
	run = function()
		auth.account:set({
			state = "signed_in",
			organization_id = "org_1",
			user = { id = "user_ada", first_name = "Ada", email = "ada@acme.dev" },
		} :: any)
		settings_store.features:set({
			multiplayer = true,
			driving = true,
			orgCloud = true,
			orgCatalog = true,
		})
		settings_store.policies:set({
			allowWholeOrgShare = true,
			allowLocalHostDrivers = true,
		} :: any)
	end,
}

ui.command {
	id = "probe.open_request_modal",
	title = "Invoke ControlGrants.open_request_modal",
	run = function()
		ControlGrants.open_request_modal(target_chat:peek())
	end,
}

ui.command {
	id = "probe.close_request_modal",
	title = "Close ControlGrants modal",
	run = function()
		ControlGrants.close_request_modal()
	end,
}

ui.command {
	id = "probe.eval_personal_cloud",
	title = "Evaluate Personal Cloud owner-driven detection matrix",
	run = function()
		local out: { [string]: any } = {}
		sessions.now:set({
			state = "ready",
			here = "mac",
			devices = { { id = "mac", name = "Mac", platform = "macos", here = true } },
			projects = {},
			chats = {
				{ id = "pc_codex", title = "PC Codex", device = "cloud-personal-1", cloud = true, harness = "codex", model = "codex/gpt-5.4" },
				{ id = "pc_claude", title = "PC Claude", device = "cloud-personal-1", cloud = true, harness = "claude-code", model = "claude-code/sonnet" },
				{ id = "pc_agy", title = "PC Agy", device = "cloud-personal-1", cloud = true, harness = "antigravity", model = "antigravity/gemini-2.5-pro" },
				{ id = "org_codex", title = "Org Codex", device = "org-cloud-1", cloud = true, harness = "codex", model = "codex/gpt-5.4" },
			},
			archived = {},
			children = {},
		} :: any)
		multiplayer.shares_now:set({
			org_id = "org_1",
			shares = {},
			state = "ready",
			error = nil,
		})

		-- 1. Unloaded Cloud accounts -> MUST NOT false-positive (all nil), even if local has OAuth.
		agents.on_device:set({
			[""] = {
				antigravity = { { id = "loc-agy", active = true, auth_kind = "oauth", key = false } },
				codex = { { id = "loc-codex", active = true, auth_kind = "oauth", key = false } },
				["claude-code"] = { { id = "loc-claude", active = true, auth_kind = "oauth", key = false } },
			},
		})
		agents.now:set({
			state = "ready",
			target = "",
			list = {
				{ id = "antigravity", accounts = { { id = "loc-agy", active = true, auth_kind = "oauth", key = false } } },
				{ id = "codex", accounts = { { id = "loc-codex", active = true, auth_kind = "oauth", key = false } } },
				{ id = "claude-code", accounts = { { id = "loc-claude", active = true, auth_kind = "oauth", key = false } } },
			},
		} :: any)
		out.unloaded_codex = multiplayer.peek_resolved_owner_driven_reason("pc_codex", nil, nil)
		out.unloaded_claude = multiplayer.peek_resolved_owner_driven_reason("pc_claude", nil, nil)
		out.unloaded_agy = multiplayer.peek_resolved_owner_driven_reason("pc_agy", nil, nil)

		-- 2. Cloud accounts loaded via agents.on_device["cloud"] with API keys -> nil.
		agents.on_device:set({
			cloud = {
				antigravity = { { id = "c-agy-k", active = true, auth_kind = "api_key", key = true } },
				codex = { { id = "c-codex-k", active = true, auth_kind = "api_key", key = true } },
				["claude-code"] = { { id = "c-claude-k", active = true, auth_kind = "api-key", key = false } },
			},
		})
		out.apikey_codex = multiplayer.peek_resolved_owner_driven_reason("pc_codex", nil, nil)
		out.apikey_claude = multiplayer.peek_resolved_owner_driven_reason("pc_claude", nil, nil)
		out.apikey_agy = multiplayer.peek_resolved_owner_driven_reason("pc_agy", nil, nil)

		-- 3. Cloud accounts loaded via agents.on_device["cloud"] with non-API-key OAuth -> mapped reasons.
		agents.on_device:set({
			cloud = {
				antigravity = { { id = "c-agy-o", active = true, auth_kind = "oauth", key = false } },
				codex = {
					{ id = "c-codex-k", active = false, auth_kind = "api_key", key = true },
					{ id = "c-codex-o", active = true, auth_kind = "oauth", key = false },
				},
				["claude-code"] = { { id = "c-claude-o", active = true, auth_kind = "oauth", key = false } },
			},
		})
		out.oauth_codex = multiplayer.peek_resolved_owner_driven_reason("pc_codex", nil, nil)
		out.oauth_claude = multiplayer.peek_resolved_owner_driven_reason("pc_claude", nil, nil)
		out.oauth_agy = multiplayer.peek_resolved_owner_driven_reason("pc_agy", nil, nil)
		out.oauth_codex_reactive = multiplayer.resolved_owner_driven_reason("pc_codex", nil, nil)

		-- 4. Org Cloud NEVER returns a reason, even with OAuth Cloud accounts.
		out.org_cloud_unshared = multiplayer.peek_resolved_owner_driven_reason("org_codex", nil, nil)
		out.org_cloud_shared = multiplayer.peek_resolved_owner_driven_reason("org_codex", {
			chat_id = "org_codex",
			org_id = "org_1",
			owner_user_id = "user_ada",
			host_device_id = "org-cloud-1",
			host_kind = "org_cloud",
			org_role = "viewer",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 1,
			role = "owner",
			members = {},
		}, nil)

		-- 5. Non-owner Viewer on Personal Cloud with nil reason does not inherit caller's Cloud OAuth.
		out.pc_viewer_nil_reason = multiplayer.peek_resolved_owner_driven_reason("pc_codex", {
			chat_id = "pc_codex",
			org_id = "org_1",
			owner_user_id = "user_grace",
			host_device_id = "cloud-personal-1",
			host_kind = "personal_cloud",
			org_role = "viewer",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 1,
			role = "viewer",
			members = {},
		}, nil)

		-- 6. Explicit share.owner_driven_reason ALWAYS takes precedence on Personal Cloud.
		agents.on_device:set({
			cloud = {
				codex = { { id = "c-codex-k", active = true, auth_kind = "api_key", key = true } },
			},
		})
		out.pc_explicit_precedence = multiplayer.peek_resolved_owner_driven_reason("pc_codex", {
			chat_id = "pc_codex",
			org_id = "org_1",
			owner_user_id = "user_ada",
			host_device_id = "cloud-personal-1",
			host_kind = "personal_cloud",
			org_role = "viewer",
			local_terminal_opt_in = false,
			local_write_opt_in = false,
			owner_only_approvals = true,
			frozen = false,
			acl_version = 1,
			role = "owner",
			members = {},
			owner_driven_reason = "codex_consumer_oauth",
		}, nil)

		-- 7. Fallback to agents.now when target == "cloud" and agents.on_device is empty.
		agents.on_device:set({})
		agents.now:set({
			state = "ready",
			target = "cloud",
			list = {
				{ id = "codex", accounts = { { id = "now-codex-o", active = true, auth_kind = "oauth", key = false } } },
				{ id = "claude-code", accounts = { { id = "now-claude-k", active = true, auth_kind = "api_key", key = true } } },
				{ id = "antigravity", accounts = {} },
			},
		} :: any)
		out.now_cloud_codex_oauth = multiplayer.peek_resolved_owner_driven_reason("pc_codex", nil, nil)
		out.now_cloud_claude_apikey = multiplayer.peek_resolved_owner_driven_reason("pc_claude", nil, nil)
		out.now_cloud_agy_empty = multiplayer.peek_resolved_owner_driven_reason("pc_agy", nil, nil)

		probe_result:set(out)
	end,
}

return ui.column {
	w_full = true,
	h_full = true,
	ControlGrants.Modal(),
}
"#,
    )
    .expect("write probe fixture");
    let tests_dir = live_dir.join("tests");
    std::fs::create_dir_all(&tests_dir).expect("create tests dir");
    std::fs::write(
        tests_dir.join("owner_driven_probe.test.luau"),
        r##"--!strict
test("owner-driven-probe: ControlGrants.open_request_modal refuses owner-driven sessions and multiplayer detects Personal Cloud OAuth", function()
	local probe = mount("owner_driven_probe_fixture.luau")
	probe:resize(1000, 700)
	probe:command("probe.setup_signed_in")
	probe:frames(12)

	for _, reason in {
		"antigravity_consumer_oauth",
		"codex_consumer_oauth",
		"claude_consumer_oauth",
		"future_provider_oauth",
	} do
		probe:set_state("multiplayer.shares", {
			org_id = "org_1",
			state = "ready",
			shares = {
				{
					chat_id = "cg_probe_chat",
					org_id = "org_1",
					owner_user_id = "user_grace",
					host_device_id = "grace-mbp",
					host_kind = "local",
					org_role = "viewer",
					local_terminal_opt_in = false,
					local_write_opt_in = false,
					owner_only_approvals = true,
					frozen = false,
					acl_version = 1,
					role = "viewer",
					members = { { user_id = "user_ada", role = "viewer" } },
					supports_control_grants = true,
					owner_driven_reason = reason,
				},
			},
		})
		probe:set_state("owner_driven_probe_chat", "cg_probe_chat")
		probe:command("probe.open_request_modal")
		probe:frames(12)
		expect(probe:state("screens/chat/control_grants.luau::chat_control_modal_open")).to_be(false)
		expect(probe:has("#control-request-modal-body")).to_be(false)
	end

	probe:set_state("multiplayer.shares", {
		org_id = "org_1",
		state = "ready",
		shares = {
			{
				chat_id = "cg_probe_chat",
				org_id = "org_1",
				owner_user_id = "user_grace",
				host_device_id = "grace-mbp",
				host_kind = "local",
				org_role = "viewer",
				local_terminal_opt_in = false,
				local_write_opt_in = false,
				owner_only_approvals = true,
				frozen = false,
				acl_version = 1,
				role = "viewer",
				members = { { user_id = "user_ada", role = "viewer" } },
				supports_control_grants = true,
				owner_driven_reason = nil,
			},
		},
	})
	probe:command("probe.open_request_modal")
	probe:frames(15)
	expect(probe:state("screens/chat/control_grants.luau::chat_control_modal_open")).to_be(true)
	expect(probe:has("#control-request-modal-body")).to_be(true)
	probe:command("probe.close_request_modal")
	probe:frames(10)

	probe:command("probe.eval_personal_cloud")
	probe:frames(12)
	local r: any = probe:state("owner_driven_probe_result") or {}
	expect(r.unloaded_codex).to_be_nil()
	expect(r.unloaded_claude).to_be_nil()
	expect(r.unloaded_agy).to_be_nil()
	expect(r.apikey_codex).to_be_nil()
	expect(r.apikey_claude).to_be_nil()
	expect(r.apikey_agy).to_be_nil()
	expect(r.oauth_codex).to_be("codex_consumer_oauth")
	expect(r.oauth_claude).to_be("claude_consumer_oauth")
	expect(r.oauth_agy).to_be("antigravity_consumer_oauth")
	expect(r.oauth_codex_reactive).to_be("codex_consumer_oauth")
	expect(r.org_cloud_unshared).to_be_nil()
	expect(r.org_cloud_shared).to_be_nil()
	expect(r.pc_viewer_nil_reason).to_be_nil()
	expect(r.pc_explicit_precedence).to_be("codex_consumer_oauth")
	expect(r.now_cloud_codex_oauth).to_be("codex_consumer_oauth")
	expect(r.now_cloud_claude_apikey).to_be_nil()
	expect(r.now_cloud_agy_empty).to_be_nil()
	expect(probe:error()).to_be_nil()
end)
"##,
    )
    .expect("write probe test");

    let report = zgx_script::test_runner::run(&live_dir, Some("owner-driven-probe:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("probe luau test run");
    assert!(!report.outcomes.is_empty(), "no test matched owner-driven-probe:");
    assert_eq!(report.failed(), 0, "owner-driven-probe: {report:?}");
}
