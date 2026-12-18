local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

local function mount_signed_in(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	return app
end

test("multi-org: sidebar org switcher switches orgs, accepts invites, and creates orgs", function()
	local app = mount_signed_in()
	app:command("settings_stub.add_pending_invite")
	expect(app:has('#shell-sidebar >> #sidebar-org-switcher >> "Analytical Engines"')).to_be(true)
	expect(app:has('#shell-sidebar >> #sidebar-org-switcher >> "Admin"')).to_be(true)

	-- Open dropdown: fetches pending invitations and shows Create organization action.
	app:click("#sidebar-org-switcher")
	app:frames(20)
	expect(app:has('"Babbage Foundry"')).to_be(true)
	expect(app:has('"Create organization…"')).to_be(true)

	-- Accept pending invitation -> switches into Babbage Foundry.
	app:click('role:button "Accept"')
	app:frames(30)
	expect(asked(app, "account.accept_invitation:pinv_2")).to_be(true)
	expect(asked(app, "account.switch_org:org_invited")).to_be(true)
	expect(asked(app, "account.org_policies:org_invited")).to_be(true)
	expect(app:has('#shell-sidebar >> #sidebar-org-switcher >> "Babbage Foundry"')).to_be(true)

	-- Create a new organization -> creates and switches into it.
	app:click("#sidebar-org-switcher")
	app:frames(20)
	app:click('"Create organization…"')
	app:frames(20)
	app:fill('role:dialog "Create an organization" >> role:textbox "Organization name"', "Ada Research")
	app:frames(5)
	app:click('role:dialog "Create an organization" >> role:button "Create"')
	app:frames(30)
	expect(asked(app, "account.create_org:Ada Research")).to_be(true)
	expect(asked(app, "account.switch_org:org_3")).to_be(true)
	expect(asked(app, "account.org_policies:org_3")).to_be(true)
	expect(app:has('#shell-sidebar >> #sidebar-org-switcher >> "Ada Research"')).to_be(true)
end)

test("multi-org: Settings -> Organization manages policies, role gating, and leave modal", function()
	local app = mount_signed_in()
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Organization"`)
	app:frames(30)
	expect(asked(app, "account.org_policies:org_1")).to_be(true)
	expect(app:has(`{PAGE} >> "Allow org-wide session sharing"`)).to_be(true)
	expect(app:has(`{PAGE} >> "Delete organization"`)).to_be(true)

	-- Toggle policy switch as admin.
	app:click(`{PAGE} >> role:switch "Allow org-wide session sharing"`)
	app:frames(20)
	expect(asked(app, "account.update_org_policies:org_1")).to_be(true)

	-- Open Leave confirmation dialog and surface last_admin / sole_member errors cleanly.
	app:scroll(PAGE, 3000)
	app:frames(5)
	app:click(`{PAGE} >> "Leave organization"`)
	app:frames(20)
	expect(app:has('role:dialog "Leave Analytical Engines?"')).to_be(true)
	app:click('role:dialog "Leave Analytical Engines?" >> role:button "Cancel"')
	app:frames(15)

	-- Delete organization requires exact name and triggers step-up flow.
	app:click(`{PAGE} >> "Delete organization"`)
	app:frames(20)
	expect(app:has('role:dialog "Delete Analytical Engines?"')).to_be(true)
	app:fill('role:dialog "Delete Analytical Engines?" >> role:textbox', "Analytical Engines")
	app:frames(5)
	app:set_state("settings_stub_delete_word", "step_up_required")
	app:set_state("settings_stub_step_up_word", "wait")
	app:click('role:dialog "Delete Analytical Engines?" >> role:button "Delete organization"')
	app:frames(20)
	expect(asked(app, "account.delete_org:org_1")).to_be(true)
	expect(asked(app, "account.delete_org_signed_in:org_1")).to_be(true)
	expect(app:has('role:dialog "Delete Analytical Engines?" >> "Finish signing in to confirm"')).to_be(true)
	app:click('role:dialog "Delete Analytical Engines?" >> role:button "Cancel"')
	app:frames(20)
	expect(asked(app, "account.cancel_step_up")).to_be(true)

	-- Non-admin member cannot see Delete organization or flip policy switches.
	local member_app = mount("shell_fixture.luau")
	member_app:resize(1200, 900)
	member_app:frames(30)
	member_app:command("settings_stub.not_admin")
	member_app:command("settings_stub.sign_in")
	member_app:frames(20)
	member_app:command("shell.settings")
	member_app:frames(20)
	member_app:click(`{NAV} >> role:tab "Organization"`)
	member_app:frames(30)
	expect(member_app:has(`{PAGE} >> "Read-only — only organization admins can change security policies."`)).to_be(true)
	expect(member_app:has(`{PAGE} >> "Delete organization"`)).to_be(false)
end)

test("multi-org: Community native local mode submits Server password without blur-submit and supports Settings empty states", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in_native_local")
	app:frames(20)

	-- Sidebar shows Personal (Local) switcher and non-empty Local label in footer.
	expect(app:has('#shell-sidebar >> #sidebar-org-switcher >> "Personal (Local)"')).to_be(true)
	expect(app:has('#shell-sidebar >> #sidebar-org-switcher >> "Local"')).to_be(true)

	-- Settings -> Organization and Members show Create organization and Join with invite code actions.
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Members"`)
	app:frames(20)
	expect(app:has(`{PAGE} >> role:button "Create organization"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Join with invite code"`)).to_be(true)

	app:click(`{NAV} >> role:tab "Organization"`)
	app:frames(20)
	expect(app:has(`{PAGE} >> role:button "Create organization"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Join with invite code"`)).to_be(true)

	-- Create organization modal opens cleanly over Settings, moving between fields does NOT prematurely submit, and Server password is sent.
	app:click(`{PAGE} >> role:button "Create organization"`)
	app:frames(20)
	expect(app:has('role:dialog "Create an organization" >> "Organization name"')).to_be(true)
	expect(app:has('role:dialog "Create an organization" >> "Server password"')).to_be(true)
	expect(app:has('role:dialog "Create an organization" >> "Server URL (optional)"')).to_be(true)
	app:type('role:dialog "Create an organization" >> role:textbox "Organization name"', "Edge Team")
	app:type('role:dialog "Create an organization" >> role:textbox "Server password"', "top-secret")
	app:frames(10)
	expect(asked(app, "account.create_org:Edge Team")).to_be(false)
	expect(app:state("shell_org_create_secret")).to_be("top-secret")
	app:click('role:dialog "Create an organization" >> role:button "Create"')
	app:frames(30)
	expect(asked(app, "account.create_org:Edge Team:secret=top-secret")).to_be(true)
	expect(app:has(`{PAGE} >> "Allow org-wide session sharing"`)).to_be(true)
end)
