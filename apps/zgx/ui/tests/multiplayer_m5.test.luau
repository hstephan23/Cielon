--!strict

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function stub_calls(app: any, key: string): { string }
	return (app:state(key) :: any) or {}
end

local function has_call(app: any, key: string, prefix: string): boolean
	for _, c in stub_calls(app, key) do
		if string.sub(c, 1, #prefix) == prefix then
			return true
		end
	end
	return false
end

local function shows(app: any, scope: string, text: string): boolean
	return app:has(scope) and app:tree(scope):find(text, 1, true) ~= nil
end

local function count_occurrences(haystack: string, needle: string): number
	local n = 0
	local pos = 1
	while true do
		local found = haystack:find(needle, pos, true)
		if not found then
			break
		end
		n += 1
		pos = found + #needle
	end
	return n
end

local function mount_shell(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function mount_signed_in(): any
	local app = mount_shell()
	app:command("settings_stub.sign_in")
	app:frames(20)
	return app
end

test("multiplayer-m5: org_catalog store phases, stale cross-org reply cancellation, badge_for, and clear on sign-out", function()
	local app = mount_shell()

	-- Signed out: store starts unknown and all badge_for queries return false
	local initial = app:state("account/org_catalog.luau::account_org_catalog") :: any
	expect(initial.keys_phase).to_be("unknown")
	expect(initial.items_phase).to_be("unknown")
	expect(initial.org_id).to_be(nil)

	app:command("org_catalog_stub.probe_badges")
	app:frames(5)
	local out_probe = app:state("org_catalog_stub_badges") :: any
	expect(out_probe.focus_verified).to_be(false)
	expect(out_probe.airy_verified).to_be(false)
	expect(out_probe.dracula_verified).to_be(false)
	expect(out_probe.linear_verified).to_be(false)

	-- Hold org_1 initial load: store enters loading phase cleanly
	app:command("org_catalog_stub.hold_next")
	app:command("settings_stub.sign_in")
	app:frames(10)
	local during_load = app:state("account/org_catalog.luau::account_org_catalog") :: any
	expect(during_load.keys_phase).to_be("loading")
	expect(during_load.items_phase).to_be("loading")
	expect(during_load.org_id).to_be("org_1")

	-- Switch to org_2 BEFORE org_1 replies finish, then release held org_1 replies:
	-- org_1 replies must be ignored instead of overwriting org_2 state.
	app:command("org_catalog_stub.stop_holding")
	app:command("settings_stub.seed_second_org")
	app:frames(10)
	app:command("settings_stub.switch_to_org_2")
	app:frames(20)
	app:command("org_catalog_stub.release_held")
	app:frames(20)

	local after_switch = app:state("account/org_catalog.luau::account_org_catalog") :: any
	expect(after_switch.org_id).to_be("org_2")
	expect(after_switch.keys_phase).to_be("ready")
	expect(after_switch.items_phase).to_be("ready")
	expect(#after_switch.items).to_be(1)
	expect(after_switch.items[1].id).to_be("org2-lint")

	-- Sign out clears org_catalog store back to unknown and clears badges
	app:command("settings_stub.signed_out")
	app:frames(20)
	local cleared = app:state("account/org_catalog.luau::account_org_catalog") :: any
	expect(cleared.keys_phase).to_be("unknown")
	expect(cleared.items_phase).to_be("unknown")
	expect(cleared.org_id).to_be(nil)
	expect(#cleared.keys).to_be(0)
	expect(#cleared.items).to_be(0)

	app:command("org_catalog_stub.probe_badges")
	app:frames(5)
	local cleared_probe = app:state("org_catalog_stub_badges") :: any
	expect(cleared_probe.focus_verified).to_be(false)
	expect(cleared_probe.ping_verified).to_be(false)
	expect(cleared_probe.linear_verified).to_be(false)
end)

test("multiplayer-m5: settings org catalog renders signed-out state, keys, filter tabs, install flows, publish, and revoke", function()
	local app = mount_shell()
	app:command("shell.settings")
	app:frames(25)

	-- Signed out: Organization shows clean no-organization notice
	app:click(`{NAV} >> role:tab "Organization"`)
	app:frames(25)
	expect(shows(app, PAGE, "No active organization")).to_be(true)
	expect(app:has("#org-catalog-keys-section")).to_be(false)

	-- Sign in as admin: switch to Catalog tab; Trusted Signing Keys and Organization Catalog load
	app:command("settings_stub.sign_in")
	app:frames(25)
	app:click('#settings-organization-tabs >> role:tab "Catalog"')
	app:frames(25)
	expect(app:has("#org-catalog-keys-section")).to_be(true)
	expect(shows(app, "#org-catalog-keys-section", "Ada Mac")).to_be(true)
	expect(shows(app, "#org-catalog-keys-section", "Legacy CI Key")).to_be(true)
	expect(app:has("#org-catalog-items-section")).to_be(true)

	-- Add key handles step_up_required and succeeds when repeated
	app:command("org_catalog_stub.fail_next_step_up")
	app:click('#org-catalog-keys-section >> role:button "Add this device\'s key"')
	app:frames(20)
	expect((app:state("account/org_catalog.luau::account_org_catalog") :: any).error).to_be("step_up_required")
	expect(app:has('~"Step-up verification is required."')).to_be(true)
	app:set_state("ds/toast.luau::ds_toasts", {})
	app:frames(5)

	app:fill('#org-catalog-keys-section >> role:textbox "Key label"', "Build Mac")
	app:frames(5)
	if not has_call(app, "org_catalog_stub_calls", "org_catalog.add_key:Build Mac") then
		app:click('#org-catalog-keys-section >> role:button "Add this device\'s key"')
		app:frames(20)
	end
	expect(has_call(app, "org_catalog_stub_calls", "org_catalog.add_key:Build Mac")).to_be(true)
	expect(shows(app, "#org-catalog-keys-section", "Build Mac")).to_be(true)

	-- Filter tabs narrow visible items cleanly
	app:click('#org-catalog-kind-tabs >> role:tab ~"Themes"')
	app:frames(20)
	expect(app:has("#org-catalog-item-theme-dracula-1-0-0")).to_be(true)
	expect(app:has("#org-catalog-item-plugin-focus-1-0-0")).to_be(false)

	-- MCP install never auto-approves; routes user to Settings -> MCP
	app:click('#org-catalog-kind-tabs >> role:tab ~"MCP"')
	app:frames(20)
	expect(app:has("#org-catalog-item-mcp-linear-1-0-0")).to_be(true)
	app:click('#org-catalog-item-mcp-linear-1-0-0 >> role:button "Install"')
	app:frames(20)
	expect(has_call(app, "org_catalog_stub_calls", "org_catalog.install:mcp:linear:1.0.0")).to_be(true)
	expect(app:has("#org-catalog-mcp-pending-callout")).to_be(true)
	expect(shows(app, "#org-catalog-mcp-pending-callout", "Approve Linear in Settings → MCP")).to_be(true)
	expect((app:state("screens/settings/org_catalog.luau::settings_org_catalog_pending_mcp") :: any).request_id).to_be("mcp_req_org_1")
	app:click('#org-catalog-mcp-pending-callout >> role:button "Open Settings → MCP"')
	app:frames(25)
	expect(shows(app, PAGE, "Install Linear")).to_be(true)

	-- Return to Organization -> Catalog All tab: admin Publish & inline switches & Delete
	app:click(`{NAV} >> role:tab "Organization"`)
	app:frames(25)
	app:click('#settings-organization-tabs >> role:tab "Catalog"')
	app:frames(20)
	app:click('#org-catalog-kind-tabs >> role:tab ~"All"')
	app:frames(20)

	app:scroll("#org-catalog-kind-tabs", 1400)
	app:set_state("ds/toast.luau::ds_toasts", {})
	app:frames(20)
	expect(app:has("#org-catalog-publish-section")).to_be(true)
	app:fill('#org-catalog-publish-section >> role:textbox "Item ID"', "team-lint")
	app:fill('#org-catalog-publish-section >> role:textbox "Version"', "1.0.0")
	app:fill('#org-catalog-publish-section >> role:textbox "Name"', "Team Lint")
	app:frames(5)
	app:click('#org-catalog-publish-section >> role:button "Publish"')
	app:frames(20)
	expect(has_call(app, "org_catalog_stub_calls", "org_catalog.publish:plugin:team-lint:1.0.0")).to_be(true)
	expect(app:has("#org-catalog-item-plugin-team-lint-1-0-0")).to_be(true)

	-- Inline Recommended switch updates item
	app:scroll("#org-catalog-publish-section", -1400)
	app:frames(20)
	app:click('#org-catalog-item-plugin-team-lint-1-0-0 >> role:switch ~"Recommended"')
	app:frames(20)
	expect(has_call(app, "org_catalog_stub_calls", "org_catalog.update:plugin:team-lint:1.0.0")).to_be(true)

	-- Delete published item via confirm dialog
	app:click('#org-catalog-item-plugin-team-lint-1-0-0 >> role:button "Delete Team Lint"')
	app:frames(15)
	app:click('role:dialog ~"Delete Team Lint" >> role:button "Delete"')
	app:frames(20)
	expect(has_call(app, "org_catalog_stub_calls", "org_catalog.delete:plugin:team-lint:1.0.0")).to_be(true)
	expect(app:has("#org-catalog-item-plugin-team-lint-1-0-0")).to_be(false)

	-- Revoke Legacy CI Key: marks Ping as Key Revoked, disables Install, and flips badge_for
	app:scroll("#org-catalog-keys-section", -600)
	app:frames(20)
	app:click('#org-catalog-key-ed25519-old >> role:button "Revoke"')
	app:frames(15)
	app:click('role:dialog ~"Revoke this signing key?" >> role:button "Revoke"')
	app:frames(20)
	expect(has_call(app, "org_catalog_stub_calls", "org_catalog.revoke_key:ed25519:old")).to_be(true)

	expect(shows(app, "#org-catalog-item-plugin-ping-1-0-0", "Key Revoked")).to_be(true)
	expect(shows(app, "#org-catalog-item-plugin-ping-1-0-0", "Org Verified")).to_be(false)
	expect(app:tree("#org-catalog-item-plugin-ping-1-0-0")).to_contain("disabled")
	expect(has_call(app, "org_catalog_stub_calls", "org_catalog.install:plugin:ping")).to_be(false)

	app:command("org_catalog_stub.probe_badges")
	app:frames(5)
	local after_revoke = app:state("org_catalog_stub_badges") :: any
	expect(after_revoke.ping_verified).to_be(false)
	expect(after_revoke.ping_revoked).to_be(true)
	expect(after_revoke.focus_verified).to_be(true)
	expect(after_revoke.dracula_verified).to_be(true)

	-- Non-admin hides admin controls while keeping member Install
	app:command("settings_stub.signed_out")
	app:frames(15)
	app:command("settings_stub.not_admin")
	app:command("settings_stub.sign_in")
	app:frames(25)
	expect(app:has("#org-catalog-publish-section")).to_be(false)
	expect(app:has('#org-catalog-keys-section >> role:button "Revoke"')).to_be(false)
	expect(app:has('#org-catalog-item-plugin-focus-1-0-0 >> role:button "Install"')).to_be(true)
end)

test("multiplayer-m5: cross-screen badges on plugins, templates, themes, and settings mcp follow org verification and revocation", function()
	-- Plugins page
	local p_app = mount("plugins_fixture.luau")
	p_app:resize(1000, 800)
	p_app:frames(20)
	expect(p_app:tree():find("Org Verified", 1, true)).to_be(nil)

	p_app:command("org_catalog_stub.sign_in_org")
	p_app:command("arrive")
	p_app:frames(20)
	local signed_plugins_tree = p_app:tree()
	expect(count_occurrences(signed_plugins_tree, "Org Verified")).to_be(2)
	expect(count_occurrences(signed_plugins_tree, "Recommended")).to_be(2)

	p_app:command("org_catalog_stub.revoke_legacy_key")
	p_app:frames(20)
	local revoked_plugins_tree = p_app:tree()
	expect(count_occurrences(revoked_plugins_tree, "Org Verified")).to_be(1)
	expect(count_occurrences(revoked_plugins_tree, "Recommended")).to_be(1)

	p_app:command("org_catalog_stub.sign_out")
	p_app:frames(20)
	expect(p_app:tree():find("Org Verified", 1, true)).to_be(nil)

	-- Templates page
	local tpl_app = mount("templates_fixture.luau")
	tpl_app:resize(1000, 800)
	tpl_app:frames(20)
	expect(tpl_app:tree():find("Org Verified", 1, true)).to_be(nil)

	tpl_app:command("org_catalog_stub.sign_in_org")
	tpl_app:frames(20)
	local airy_tree = tpl_app:tree("#template-airy")
	expect(airy_tree).to_contain("Org Verified")
	expect(airy_tree).to_contain("Recommended")

	tpl_app:command("org_catalog_stub.sign_out")
	tpl_app:frames(20)
	expect(tpl_app:tree():find("Org Verified", 1, true)).to_be(nil)

	-- Themes page
	local th_app = mount("themes_fixture.luau")
	th_app:resize(1000, 900)
	th_app:frames(10)
	th_app:command("themes")
	th_app:frames(20)
	expect(th_app:tree():find("Org Verified", 1, true)).to_be(nil)

	th_app:command("org_catalog_stub.sign_in_org")
	th_app:frames(20)
	local dracula_tree = th_app:tree("#theme-dracula")
	expect(dracula_tree).to_contain("Org Verified")
	expect(dracula_tree).to_contain("Recommended")

	th_app:command("org_catalog_stub.sign_out")
	th_app:frames(20)
	expect(th_app:tree():find("Org Verified", 1, true)).to_be(nil)

	-- Settings -> MCP page
	local mcp_app = mount("mcp_page_fixture.luau")
	mcp_app:resize(1100, 850)
	mcp_app:frames(25)
	mcp_app:command("shell.settings")
	mcp_app:frames(20)
	mcp_app:click(`{NAV} >> role:tab "MCP"`)
	mcp_app:frames(20)
	mcp_app:command("mcp_page.add")
	mcp_app:frames(20)
	expect(mcp_app:tree(PAGE):find("Org Verified", 1, true)).to_be(nil)

	mcp_app:command("org_catalog_stub.sign_in_org")
	mcp_app:frames(20)
	local mcp_signed_tree = mcp_app:tree(PAGE)
	expect(mcp_signed_tree).to_contain("Org Verified")
	expect(mcp_signed_tree).to_contain("Recommended")

	mcp_app:command("org_catalog_stub.sign_out")
	mcp_app:frames(20)
	expect(mcp_app:tree(PAGE):find("Org Verified", 1, true)).to_be(nil)
end)

test("multiplayer-m5: plugins consent shows Org Verified badge while keeping armed capability consent required", function()
	local app = mount("consent_fixture.luau")
	app:resize(460, 540)
	app:frames(20)
	app:command("org_verified")
	app:frames(10)

	local tree = app:tree("#consent")
	expect(tree).to_contain("Allow Acme Audit?")
	expect(tree).to_contain("Org Verified")
	expect(tree).never.to_contain("Unknown author")

	-- Allow button stays disarmed before M.ARM_MS elapses (consent NOT bypassed)
	app:click("#consent-allow")
	app:frames(5)
	expect(app:state("calls")).to_be("")

	-- After arming completes, explicit Allow completes consent
	app:frames(50)
	app:click("#consent-allow")
	app:frames(20)
	expect(app:state("calls")).to_contain("decide:acme-audit:true:acme-1")
end)

test("multiplayer-m5: orgCatalog rollout flag hides publish and add-key controls while keeping list, install, delete, and key revoke available", function()
	local app = mount_signed_in()
	app:set_state("screens/settings/store.luau::settings_org_features", {
		multiplayer = true,
		driving = true,
		orgCloud = true,
		orgCatalog = false,
	})
	app:command("shell.settings")
	app:frames(25)
	app:click(`{NAV} >> role:tab "Organization"`)
	app:frames(25)
	app:click('#settings-organization-tabs >> role:tab "Catalog"')
	app:frames(25)

	expect(app:has("#org-catalog-keys-section")).to_be(true)
	expect(app:has('#org-catalog-keys-section >> role:button "Add this device\'s key"')).to_be(false)
	expect(app:has('#org-catalog-key-ed25519-old >> role:button "Revoke"')).to_be(true)
	expect(app:has("#org-catalog-items-section")).to_be(true)
	expect(app:has('#org-catalog-item-plugin-focus-1-0-0 >> role:button "Install"')).to_be(true)
	expect(app:has('#org-catalog-item-plugin-focus-1-0-0 >> role:button "Delete Focus"')).to_be(true)
	expect(app:has("#org-catalog-publish-section")).to_be(false)
end)
