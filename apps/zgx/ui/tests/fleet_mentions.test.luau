--!strict

local FleetLinks = require("../screens/chat/fleet_links")

local BOX = '#chat-composer >> role:textbox'

local CUSTOM_PRESETS = {
	{
		id = "design-fleet",
		name = "Design Fleet",
		scope = "profileLocal",
		description = "Visual polish and engineering fleet.",
		roles = {
			{
				role = "ui-and-visual-specialist",
				description = "Audits spacing, typography, visual hierarchy, and component polish.",
				preferred = {
					{ harness = "claude-code", model = "claude-opus-4-6", target = { kind = "sameHost" } },
				},
				defaultIsolation = "shared",
				enabled = true,
			},
			{
				role = "reviewer",
				description = "Read-only diff auditor verifying correctness and tests.",
				preferred = {
					{ harness = "codex", model = "gpt-5.4", target = { kind = "sameHost" } },
				},
				defaultIsolation = "shared",
				enabled = true,
			},
			{
				role = "disabled-role",
				description = "Should not appear in autocomplete.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = false,
			},
		},
	},
}

local function mount_shell_with_fleet(sign_in: boolean?): any
	local app = mount("shell_fixture.luau")
	app:resize(1400, 900)
	app:frames(30)
	if sign_in then
		app:command("settings_stub.sign_in")
		app:frames(20)
		app:command("multiplayer_stub.seed_default")
		app:frames(20)
	end
	app:set_state("navigator_presets", CUSTOM_PRESETS)
	app:set_state("navigator_settings", {
		defaultCrewPresetId = "design-fleet",
		defaultWorkerAccess = "inherit",
		defaultRequireReviewer = false,
		maxConcurrentWorkers = 4,
		maxRetriesPerTask = 2,
		maxDepth = 2,
		stallTimeoutSecs = 600,
		errorLoopThreshold = 3,
		landMode = "merge",
		presets = CUSTOM_PRESETS,
	})
	app:set_state("navigator_loaded", true)
	app:frames(10)
	return app
end

test("fleet-mentions: fleet_links validates, formats, parses, and canonicalizes role and navigator links", function()
	expect(FleetLinks.valid_role("ui-and-visual-specialist")).to_be(true)
	expect(FleetLinks.valid_role("reviewer")).to_be(true)
	expect(FleetLinks.valid_role("qa_2")).to_be(true)
	expect(FleetLinks.valid_role("")).to_be(false)
	expect(FleetLinks.valid_role("-bad")).to_be(false)
	expect(FleetLinks.valid_role("UpperCase")).to_be(false)
	expect(FleetLinks.valid_role("has space")).to_be(false)

	expect(FleetLinks.role_link("ui-and-visual-specialist")).to_be("[@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist)")
	expect(FleetLinks.navigator_link("nav_42")).to_be("[@navigator](zeron-navigator:nav_42)")
	expect(FleetLinks.parse_role("zeron-role:ui-and-visual-specialist")).to_be("ui-and-visual-specialist")
	expect(FleetLinks.parse_role("zeron-role:Bad!")).to_be_nil()
	expect(FleetLinks.parse_navigator("zeron-navigator:nav_42")).to_be("nav_42")
	expect(FleetLinks.parse_navigator("zeron-chat:nav_42")).to_be_nil()

	expect(FleetLinks.role_display_name("ui-and-visual-specialist")).to_be("UI & Visual Specialist")
	expect(FleetLinks.role_display_name("ios-api-qa")).to_be("iOS API QA")
	expect(FleetLinks.role_icon("ui-and-visual-specialist")).to_be("palette")
	expect(FleetLinks.role_icon("reviewer")).to_be("shield-check")
	expect(FleetLinks.role_icon("scout")).to_be("search")
	expect(FleetLinks.role_icon("tester")).to_be("action-test")
	expect(FleetLinks.role_icon("implementer")).to_be("file-code")

	local canon = FleetLinks.canonicalize(
		"@navigator ask @ui-and-visual-specialist (not `@reviewer` or me@reviewer or [@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist))",
		{ ["ui-and-visual-specialist"] = true, reviewer = true },
		"nav_42"
	)
	expect(canon).to_contain("[@navigator](zeron-navigator:nav_42)")
	expect(canon).to_contain("ask [@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist)")
	expect(canon).to_contain("`@reviewer`")
	expect(canon).to_contain("me@reviewer")
end)

test("fleet-mentions: typing @visual matches @ui-and-visual-specialist, inserts role chip, and dispatches in regular chat", function()
	local app = mount_shell_with_fleet(false)
	app:set_state("fixture.chats", {
		a1 = {
			session = {
				id = "a1",
				state = "ready",
				title = "Fix the build",
				project = "atlas",
				device = "mac",
				running = false,
				steers = true,
			},
			messages = {
				{ id = "m1", role = "assistant", text = "Ready to help." },
			},
		},
	})
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(20)

	-- Typing @visual filters @ completions to UI & Visual Specialist (and hides disabled-role)
	app:type(BOX, "@visual")
	app:frames(20)
	local launcher = app:tree("#mention-launcher")
	expect(launcher).to_contain("UI & Visual Specialist")
	expect(launcher).never.to_contain("disabled-role")

	-- Pressing Enter inserts the @ui-and-visual-specialist role chip
	app:key("Enter")
	app:frames(15)
	expect(app:text(BOX)).to_contain("@ui-and-visual-specialist")

	-- Pre-send destination pill shows specialist spawn badge & preferred model/harness even in singleplayer
	expect(app:has("#chat-composer >> #composer-destination")).to_be(true)
	expect(app:tree("#chat-composer >> #composer-destination-badge")).to_contain("@ui-and-visual-specialist")
	expect(app:text("#chat-composer >> #composer-destination-detail")).to_be("Spawns @ui-and-visual-specialist specialist (Claude Code · claude-opus-4-6)")

	-- Typing a prompt and sending invokes chat.dispatch_fleet_role instead of chat.send
	app:type(BOX, "fix spacing")
	app:frames(10)
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(25)

	local dispatched = (app:state("fixture_dispatched_fleet_role") :: any) or {}
	local sent = (app:state("fixture_sent") :: any) or {}
	expect(#sent).to_be(0)
	expect(#dispatched).to_be(1)
	expect(dispatched[1].parent_chat_id).to_be("a1")
	expect(dispatched[1].role).to_be("ui-and-visual-specialist")
	expect(dispatched[1].prompt).to_contain("[@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist)")
	expect(dispatched[1].prompt).to_contain("fix spacing")
	expect(app:tree()).to_contain("Dispatched @ui-and-visual-specialist")
	expect(app:error()).to_be_nil()
end)

test("fleet-mentions: subagent chat matches @nav, chains @navigator @ui-and-visual-specialist, bypasses wait, and routes to parent Navigator", function()
	local app = mount_shell_with_fleet(false)
	app:set_state("settings_send_while_running", "wait")
	app:set_state("fixture.chats", {
		a1 = {
			session = {
				id = "a1",
				state = "ready",
				title = "Worker subagent",
				project = "atlas",
				device = "mac",
				running = true,
				steers = true,
				parent_chat_id = "nav_root",
				child_kind = "subagent",
				parent_title = "Design Overhaul Mission",
				parent_navigator_id = "nav_root",
				parent_navigator_title = "Design Overhaul Mission",
				parent_navigator_crew_preset_id = "design-fleet",
			},
			messages = {
				{ id = "m1", role = "assistant", text = "Working on component layout..." },
				{ id = "m2", role = "user", text = "Check with [@navigator](zeron-navigator:nav_root) first" },
			},
		},
		nav_root = {
			session = {
				id = "nav_root",
				state = "ready",
				title = "Design Overhaul Mission",
				project = "atlas",
				device = "mac",
				kind = "navigator",
				navigator = { crewPresetId = "design-fleet" },
			},
			messages = {
				{ id = "nm1", role = "assistant", text = "Navigator coordinating fleet." },
			},
		},
	})
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(20)

	-- Typing @nav surfaces @navigator pointing at Design Overhaul Mission
	app:type(BOX, "@nav")
	app:frames(20)
	local launcher = app:tree("#mention-launcher")
	expect(launcher).to_contain("Navigator")
	expect(launcher).to_contain("Design Overhaul Mission")
	app:key("Enter")
	app:frames(15)
	expect(app:text(BOX)).to_contain("@navigator")

	-- Standalone @navigator destination pill shows Navigator routing
	expect(app:tree("#chat-composer >> #composer-destination-badge")).to_contain("Navigator")
	expect(app:text("#chat-composer >> #composer-destination-detail")).to_be("Routes directly to Design Overhaul Mission with this subagent's context")

	-- Chain @ui-and-visual-specialist after @navigator
	app:type(BOX, "@visual")
	app:frames(20)
	app:key("Enter")
	app:frames(15)
	app:type(BOX, "tighten padding")
	app:frames(15)

	-- Destination pill shows combined Navigator + role badge & detail
	expect(app:tree("#chat-composer >> #composer-destination-badge")).to_contain("Navigator · @ui-and-visual-specialist")
	expect(app:text("#chat-composer >> #composer-destination-detail")).to_be("Routes to Design Overhaul Mission and directs it to dispatch @ui-and-visual-specialist")

	-- Even while subagent is running in Wait mode, sending routes straight to Navigator
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(25)

	local routed = (app:state("fixture_routed_to_navigator") :: any) or {}
	local sent = (app:state("fixture_sent") :: any) or {}
	expect(#sent).to_be(0)
	expect(#routed).to_be(1)
	expect(routed[1].from_chat_id).to_be("a1")
	expect(routed[1].record_in_subagent).to_be(true)
	expect(#routed[1].role_mentions).to_be(1)
	expect(routed[1].role_mentions[1]).to_be("ui-and-visual-specialist")
	expect(routed[1].text).to_contain("[@navigator](zeron-navigator:nav_root)")
	expect(routed[1].text).to_contain("[@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist)")
	expect(app:tree()).to_contain("Sent to Design Overhaul Mission")

	-- Standalone @ui-and-visual-specialist in a subagent chat also routes to parent Navigator
	app:fill(BOX, "@ui-and-visual-specialist check contrast")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Navigator · @ui-and-visual-specialist")
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(25)
	routed = (app:state("fixture_routed_to_navigator") :: any) or {}
	expect(#routed).to_be(2)
	expect(routed[2].role_mentions[1]).to_be("ui-and-visual-specialist")
	expect(routed[2].text).to_contain("[@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist)")

	-- Clicking the @navigator chip in the transcript navigates to nav_root
	app:click('role:link ~"@navigator"')
	app:frames(25)
	expect(app:state("fixture_open_chat")).to_be("nav_root")
	expect(app:error()).to_be_nil()
end)

test("fleet-mentions: Navigator chat directs @role via normal store.send with canonical zeron-role link", function()
	local app = mount_shell_with_fleet(false)
	app:set_state("fixture.chats", {
		a1 = {
			session = {
				id = "a1",
				state = "ready",
				title = "Design Navigator",
				project = "atlas",
				device = "mac",
				kind = "navigator",
				navigator = { crewPresetId = "design-fleet" },
				running = false,
				steers = true,
			},
			messages = {
				{ id = "m1", role = "assistant", text = "Fleet standing by." },
			},
		},
	})
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(20)

	app:fill(BOX, "@ui-and-visual-specialist fix spacing")
	app:frames(15)
	local dest = app:tree("#chat-composer >> #composer-destination")
	expect(dest).to_contain("@ui-and-visual-specialist")
	expect(dest).to_contain("Directs Navigator to dispatch @ui-and-visual-specialist")

	app:click('#chat-composer >> role:button "Send message"')
	app:frames(25)

	local sent = (app:state("fixture_sent") :: any) or {}
	local dispatched = (app:state("fixture_dispatched_fleet_role") :: any) or {}
	expect(#dispatched).to_be(0)
	expect(#sent).to_be(1)
	expect(sent[1].session).to_be("a1")
	expect(sent[1].text).to_be("[@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist) fix spacing")
	expect(sent[1].human_only == true).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("fleet-mentions: mentioning a teammate alongside @navigator or @role is never treated as human_only", function()
	local app = mount_shell_with_fleet(true)
	app:set_state("fixture.chats", {
		sh_org_cloud_driver = {
			session = {
				id = "sh_org_cloud_driver",
				state = "ready",
				title = "Shared Navigator",
				project = "atlas",
				device = "cloud-org-1",
				cloud = true,
				shared = true,
				role = "driver",
				frozen = false,
				running = false,
				steers = true,
				kind = "navigator",
				navigator = { crewPresetId = "design-fleet" },
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
			},
			messages = {
				{ id = "m1", role = "assistant", text = "Shared Navigator ready." },
			},
		},
	})
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)

	-- @grace alone is Thread discussion (human_only)
	app:fill(BOX, "@grace thoughts on spacing?")
	app:frames(15)
	expect(app:tree("#chat-composer >> #composer-destination")).to_contain("Thread discussion")

	-- @grace + @ui-and-visual-specialist is NOT human_only; it directs the Navigator
	app:fill(BOX, "@grace @ui-and-visual-specialist polish the header")
	app:frames(15)
	local dest = app:tree("#chat-composer >> #composer-destination")
	expect(dest).to_contain("Directs Navigator to dispatch @ui-and-visual-specialist")
	expect(string.find(dest, "Thread discussion", 1, true) == nil).to_be(true)

	app:click('#chat-composer >> role:button "Send message"')
	app:frames(25)
	local sent = (app:state("fixture_sent") :: any) or {}
	expect(#sent).to_be(1)
	expect(sent[1].human_only == true).to_be(false)
	expect(sent[1].text).to_contain("[@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist)")

	-- Same for @grace + @navigator inside a shared subagent chat: routes to Navigator, never human_only
	app:set_state("fixture.chats", {
		sh_org_cloud_driver = {
			session = {
				id = "sh_org_cloud_driver",
				state = "ready",
				title = "Shared Subagent",
				project = "atlas",
				device = "cloud-org-1",
				cloud = true,
				shared = true,
				role = "driver",
				frozen = false,
				running = false,
				steers = true,
				parent_chat_id = "nav_shared",
				child_kind = "subagent",
				parent_navigator_id = "nav_shared",
				parent_navigator_title = "Release Navigator",
				parent_navigator_crew_preset_id = "design-fleet",
				owner_user_id = "user_grace",
				host_kind = "org_cloud",
			},
			messages = {
				{ id = "m1", role = "assistant", text = "Shared subagent ready." },
			},
		},
	})
	app:frames(15)
	app:fill(BOX, "@grace @navigator please review this")
	app:frames(15)
	local sub_dest = app:tree("#chat-composer >> #composer-destination")
	expect(sub_dest).to_contain("Routes directly to Release Navigator")
	expect(string.find(sub_dest, "Thread discussion", 1, true) == nil).to_be(true)
	app:click('#chat-composer >> role:button "Send message"')
	app:frames(25)
	local routed = (app:state("fixture_routed_to_navigator") :: any) or {}
	expect(#routed).to_be(1)
	expect(routed[1].from_chat_id).to_be("sh_org_cloud_driver")
	expect(app:error()).to_be_nil()
end)
