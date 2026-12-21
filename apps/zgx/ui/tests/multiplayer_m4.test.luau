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

local function mount_signed_in(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	return app
end

test("multiplayer-m4: cloud.on_device, is_org_device, and signed-out nil org helpers", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("cloud_stub.probe_m4")
	app:frames(5)

	local probe = app:state("cloud_stub_m4_probe") :: any
	expect(probe.on_cloud).to_be(true)
	expect(probe.on_org).to_be(true)
	expect(probe.on_mac).to_be(false)
	expect(probe.on_nil).to_be(false)

	expect(probe.is_org_true).to_be(true)
	expect(probe.is_org_personal).to_be(false)
	expect(probe.is_org_mac).to_be(false)
	expect(probe.is_org_nil).to_be(false)

	expect(probe.signed_out_active_org).to_be(nil)
	expect(probe.signed_out_offered).to_be(false)
	expect(probe.signed_out_on).to_be(false)
	expect(probe.signed_out_device).to_be(nil)
	expect(probe.signed_out_machine).to_be(nil)
	expect(probe.signed_out_reach).to_be(nil)
	expect(probe.signed_out_org_name).to_be(nil)
	expect(probe.signed_out_cap_hint).to_be(nil)
	expect(probe.signed_out_err).to_be(nil)

	expect(probe.signed_out_vault_org).to_be(nil)
	expect(probe.signed_out_vault_admin).to_be(false)
	expect(probe.signed_out_vault_leases).to_be(false)
	expect(probe.signed_out_vault_gh).to_be(nil)
	expect(probe.signed_out_vault_err).to_be(nil)
end)

test("multiplayer-m4: org_cloud and org_vault track phases, never auto-enable, and drop stale cross-org responses", function()
	local app = mount_signed_in()

	-- Signed into org_1: Org Cloud load never auto-calls cloud.org_enable and drops stale responses on org switch.
	app:command("cloud_stub.org_hold_next")
	app:command("cloud_stub.org_offer")
	app:frames(10)
	local during_load = app:state("account/org_cloud.luau::account_org_cloud") :: any
	expect(during_load.phase).to_be("loading")
	expect(during_load.org_id).to_be("org_1")
	expect(has_call(app, "cloud_stub_calls", "cloud.org_enable")).to_be(false)

	-- Switch to org_2 while org_1 response is still held: store clears before switching, then stale org_1 response is ignored.
	app:command("settings_stub.seed_second_org")
	app:frames(10)
	app:command("settings_stub.switch_to_org_2")
	app:frames(15)
	app:command("cloud_stub.org_release_held")
	app:frames(15)

	local after_switch = app:state("account/org_cloud.luau::account_org_cloud") :: any
	expect(after_switch.org_id).to_be("org_2")
	expect(has_call(app, "cloud_stub_calls", "cloud.org_enable")).to_be(false)

	-- Clear resets both org_cloud and org_vault back to unknown phase on sign out.
	app:command("settings_stub.signed_out")
	app:frames(20)
	local signed_out_cloud = app:state("account/org_cloud.luau::account_org_cloud") :: any
	local signed_out_vault = app:state("account/org_vault.luau::account_org_vault") :: any
	expect(signed_out_cloud.phase).to_be("unknown")
	expect(signed_out_vault.phase).to_be("unknown")
end)

test("multiplayer-m4: composer device picker and fork modal select Personal vs Org Cloud and gate on spend cap", function()
	local app = mount_signed_in()
	app:command("multiplayer_stub.seed_default")
	app:command("cloud_stub.offer")
	app:command("cloud_stub.org_enable")
	app:frames(20)

	-- Open Settings -> Organization once so org_name ("Analytical Engines") is synced, then return to new chat
	app:command("shell.settings")
	app:frames(15)
	app:click(`{NAV} >> role:tab "Organization"`)
	app:frames(20)
	app:command("shell.new_chat")
	app:frames(25)

	-- Seed a local project synced to acme/atlas so both Personal Cloud and Org Cloud list it
	app:set_state("sessions", {
		state = "ready",
		here = "mac",
		devices = {
			{ id = "mac", name = "MacBook Pro", platform = "macos", here = true, online = true, seen = os.time() },
		},
		projects = {
			{ id = "p_atlas", name = "Atlas", device = "mac", path = "/work/atlas", git = true, github = "acme/atlas", repository = "github.com/acme/atlas", created = 100 },
		},
		chats = {},
		archived = {},
		places = { pinned = {}, sections = {} },
		places_ready = true,
		children = {},
	})
	app:frames(20)

	-- Open composer Where -> Device menu: both Personal Cloud and <Org Name> Cloud appear.
	app:click('role:button "Branch"')
	app:frames(15)
	app:click('role:menuitem "Device"')
	app:frames(15)
	expect(app:has('role:option ~"Personal Cloud"')).to_be(true)
	expect(app:has('role:option ~"Analytical Engines Cloud"')).to_be(true)

	-- Select Analytical Engines Cloud -> routes branch list through org_cloud.branches.
	app:click('role:option ~"Analytical Engines Cloud"')
	app:frames(25)
	expect(has_call(app, "cloud_stub_calls", "cloud.org_branches:acme/atlas")).to_be(true)
	app:key("Escape")
	app:key("Escape")
	app:frames(10)

	-- Simulate member spend cap exceeded -> Org Cloud option disabled with cap hint.
	app:set_state("cloud_stub_org_member_credits", 500)
	app:set_state("cloud_stub_org_member_cap", 500)
	app:command("cloud_stub.org_enable")
	app:frames(20)
	app:click('role:button "Branch"')
	app:frames(15)
	app:click('role:menuitem "Device"')
	app:frames(15)
	expect(app:has('role:option ~"Analytical Engines Cloud" >> ~"spend limit"')).to_be(true)
	app:click('role:option ~"Analytical Engines Cloud"')
	app:frames(10)
	expect(app:state("chat_device") ~= "org-cloud").to_be(true)
	app:key("Escape")
	app:key("Escape")
	app:frames(10)

	-- Fork modal shows Personal vs Org Cloud scope picker and submits selected scope.
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	app:click("#share-fork-btn")
	app:frames(20)
	expect(app:has("#fork-target-segmented")).to_be(true)
	app:click('#fork-target-segmented >> role:radio "Cloud"')
	app:frames(15)
	expect(app:has("#fork-cloud-scope-segmented")).to_be(true)
	-- Cap exceeded disables org fork submit and shows notice
	expect(app:has("#fork-org-cloud-notice")).to_be(true)

	-- Clear cap -> submit org-scoped fork
	app:set_state("cloud_stub_org_member_cap", nil)
	app:command("cloud_stub.org_enable")
	app:frames(15)
	app:click('#fork-cloud-scope-segmented >> role:radio ~"Analytical Engines"')
	app:fill('#fork-cloud-repo-field >> role:textbox', "https://github.com/zeronsh/atlas")
	app:fill('#fork-cloud-branch-field >> role:textbox', "main")
	app:frames(10)
	app:click('role:dialog "Fork session" >> role:button "Fork session"')
	app:frames(20)
	expect(has_call(app, "multiplayer_stub_calls", "multiplayer.fork_chat:sh_org_cloud_driver:cloud:https://github.com/zeronsh/atlas:main:org")).to_be(true)
end)

test("multiplayer-m4: settings cloud and usage show Personal vs Org Cloud tabs, admin toggle, member usage, and read-only gating", function()
	local app = mount_signed_in()
	app:command("cloud_stub.offer")
	app:command("cloud_stub.org_offer")
	app:command("shell.settings")
	app:frames(25)

	app:click(`{NAV} >> role:tab "Cloud"`)
	app:frames(25)
	expect(app:has("#settings-cloud-tabs")).to_be(true)

	-- Switch to Org Cloud tab: initially disabled, admin enables it
	app:click('#settings-cloud-tabs >> role:tab "Org Cloud"')
	app:frames(25)
	expect(shows(app, "#org-cloud-status-section", "Disabled")).to_be(true)
	expect(app:has('#org-cloud-status-section >> role:button "Enable Org Cloud"')).to_be(true)
	app:click('#org-cloud-status-section >> role:button "Enable Org Cloud"')
	app:frames(25)
	expect(has_call(app, "cloud_stub_calls", "cloud.org_enable")).to_be(true)
	expect(shows(app, "#org-cloud-status-section", "Enabled")).to_be(true)
	expect(app:has("#org-cloud-github-section")).to_be(true)

	-- Open Settings -> Usage -> Org Cloud tab
	app:click(`{NAV} >> role:tab "Usage"`)
	app:frames(25)
	expect(app:has("#settings-usage-tabs")).to_be(true)
	app:click('#settings-usage-tabs >> role:tab "Org Cloud"')
	app:frames(25)
	expect(app:has("#settings-usage-org-body")).to_be(true)
	expect(shows(app, "#settings-usage-org-body", "9,500")).to_be(true)
	expect(shows(app, "#settings-usage-org-body", "360 credits used")).to_be(true)
	expect(app:has("#org-cloud-member-usage-section")).to_be(true)
	expect(shows(app, "#org-cloud-member-usage-section", "Ada Lovelace")).to_be(true)
	expect(shows(app, "#settings-usage-org-body", "Choose Base")).to_be(false)
	expect(shows(app, "#settings-usage-org-body", "Buy for")).to_be(false)

	-- Non-admin member sees read-only notice on Org Cloud and usage without billing chrome on Usage
	app:command("settings_stub.not_admin")
	app:set_state("cloud_stub_org_is_admin", false)
	app:click(`{NAV} >> role:tab "Cloud"`)
	app:frames(25)
	app:click('#settings-cloud-tabs >> role:tab "Org Cloud"')
	app:frames(25)
	expect(shows(app, "#org-cloud-status-section", "View only")).to_be(true)
	expect(app:has('#org-cloud-status-section >> role:button "Disable Org Cloud"')).to_be(false)

	app:click(`{NAV} >> role:tab "Usage"`)
	app:frames(25)
	app:click('#settings-usage-tabs >> role:tab "Org Cloud"')
	app:frames(25)
	expect(shows(app, "#settings-usage-org-body", "9,500")).to_be(true)
	expect(shows(app, "#settings-usage-org-body", "Only organization admins")).to_be(false)
end)

test("multiplayer-m4: settings organization policies, members cap editor, and providers org vault", function()
	local app = mount_signed_in()
	app:command("cloud_stub.offer")
	app:command("cloud_stub.org_enable")
	app:command("shell.settings")
	app:frames(25)

	-- Organization policies include Org Cloud toggle and default member cap
	app:click(`{NAV} >> role:tab "Organization"`)
	app:frames(25)
	expect(app:has(`{PAGE} >> role:switch "Enable Org Cloud"`)).to_be(true)
	expect(app:has(`{PAGE} >> "Default member monthly credit cap"`)).to_be(true)
	app:click(`{PAGE} >> role:switch "Enable Org Cloud"`)
	app:frames(20)
	expect(has_call(app, "settings_stub_calls", "account.update_org_policies:org_1")).to_be(true)

	-- Members tab shows Org Cloud usage & Set cap dialog
	app:click('#settings-organization-tabs >> role:tab "Members"')
	app:frames(25)
	expect(app:has("#members-org-cloud-usage-section")).to_be(true)
	expect(app:has('#members-org-cloud-usage-section >> role:button "Set cap"[1]')).to_be(true)
	app:click('#members-org-cloud-usage-section >> role:button "Set cap"[1]')
	app:frames(15)
	app:fill('role:dialog ~"Monthly credit cap" >> role:textbox', "600")
	app:frames(5)
	app:click('role:dialog ~"Monthly credit cap" >> role:button "Save"')
	app:frames(20)
	expect(has_call(app, "cloud_stub_calls", "cloud.org_set_member_cap:user_ada:600")).to_be(true)

	-- Providers shows Org Vault keys, Org GitHub App, local leases switch, and device enrollment
	app:click(`{NAV} >> role:tab "Providers"`)
	app:frames(25)
	expect(app:has("#providers-org-vault-section")).to_be(true)
	expect(has_call(app, "cloud_stub_calls", "vault.org_status:org_1")).to_be(true)

	-- Configure Anthropic org API key via dialog
	app:click('#org-vault-keys >> role:button "Set key"[1]')
	app:frames(15)
	app:fill('role:dialog ~"Anthropic" >> role:textbox', "sk-ant-org-secret")
	app:frames(5)
	app:click('role:dialog ~"Anthropic" >> role:button "Save"')
	app:frames(20)
	expect(has_call(app, "cloud_stub_calls", "vault.org_put_api_key:anthropic-key")).to_be(true)
	expect(shows(app, "#org-vault-keys", "Configured in Org Vault")).to_be(true)

	-- Enable local vault leases policy and enroll this device
	app:scroll(PAGE, 3000)
	app:frames(10)
	app:click('#org-vault-leases >> role:switch "Allow local org credential leases"')
	app:frames(20)
	expect(has_call(app, "settings_stub_calls", "account.update_org_policies:org_1")).to_be(true)
	app:click('#org-vault-leases >> role:button "Enroll device"')
	app:frames(20)
	expect(has_call(app, "cloud_stub_calls", "vault.org_enroll_device")).to_be(true)
	expect(shows(app, "#org-vault-leases", "Enrolled")).to_be(true)
end)
