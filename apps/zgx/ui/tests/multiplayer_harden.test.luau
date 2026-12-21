--!strict

local function calls(app: any): { string }
	return (app:state("multiplayer_stub_calls") :: any) or {}
end

local function count_calls(app: any, exact: string): number
	local n = 0
	for _, c in calls(app) do
		if c == exact then
			n += 1
		end
	end
	return n
end

local function has_call(app: any, prefix: string): boolean
	for _, c in calls(app) do
		if string.sub(c, 1, #prefix) == prefix then
			return true
		end
	end
	return false
end

local function mount_signed_in(seed: boolean?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	if seed then
		app:command("multiplayer_stub.seed_default")
		app:frames(20)
	end
	return app
end

test("multiplayer-harden: shared_section renders explicit loading, disconnected, failed, and zero-node empty states", function()
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)

	-- Signed out: Shared section is not mounted at all
	expect(app:has("#shell-sidebar >> #shared-section")).to_be(false)

	-- Signed in with 0 shares and ready: Shared section mounts zero nodes
	app:command("settings_stub.sign_in")
	app:frames(20)
	expect(app:has("#shell-sidebar >> #shared-section")).to_be(false)

	-- Loading with 0 shares: Shared section mounts loading indicator
	app:set_state("multiplayer_stub_shares_state", "loading")
	app:frames(15)
	expect(app:has("#shell-sidebar >> #shared-section")).to_be(true)
	expect(app:has("#shared-state-loading")).to_be(true)
	expect(app:has("#shared-empty-filter")).to_be(false)

	-- Failed with 0 shares: Shared section shows failed notice + Retry button calling retry_shares
	app:set_state("multiplayer_stub_shares_state", "failed")
	app:frames(15)
	expect(app:has("#shared-state-notice")).to_be(true)
	expect(app:has('#shared-state-notice >> "Couldn\'t load shared sessions"')).to_be(true)
	expect(app:has("#shared-retry-btn")).to_be(true)
	app:click("#shared-retry-btn")
	app:frames(15)
	expect(count_calls(app, "multiplayer.retry_shares")).to_be(1)
	expect(app:has("#shell-sidebar >> #shared-section")).to_be(false)

	-- Ready with seeded shares -> disconnected (including offline alias) preserves cached shares and offers retry
	app:command("multiplayer_stub.seed_default")
	app:frames(20)
	expect(app:has("#shared-row-sh_org_cloud_driver")).to_be(true)

	app:set_state("multiplayer_stub_shares_state", "offline")
	app:frames(15)
	expect(app:has("#shared-state-notice")).to_be(true)
	expect(app:has('#shared-state-notice >> "Shared feed disconnected"')).to_be(true)
	expect(app:has("#shared-row-sh_org_cloud_driver")).to_be(true)
	app:click("#shared-retry-btn")
	app:frames(15)
	expect(count_calls(app, "multiplayer.retry_shares")).to_be(1)
	expect(app:has("#shared-state-notice")).to_be(false)
end)

test("multiplayer-harden: team_notes renders distinct loading, disconnected, failed, and ready-empty states and guards async callbacks", function()
	local app = mount_signed_in(true)

	-- Open session with 0 notes (sh_frozen_local) and open Team Notes panel
	app:click("#shared-row-sh_frozen_local")
	app:frames(20)
	app:click("#titlebar >> #share-team-notes-btn")
	app:frames(20)
	expect(app:has("#team-notes-panel")).to_be(true)
	expect(app:has("#team-notes-empty")).to_be(true)

	-- Loading state hides empty state and shows loading indicator
	app:set_state("multiplayer_stub_comments_state", "loading")
	app:frames(15)
	expect(app:has("#team-notes-loading")).to_be(true)
	expect(app:has("#team-notes-empty")).to_be(false)

	-- Failed state shows error callout with retry button calling multiplayer.retry_active()
	app:set_state("multiplayer_stub_comments_state", "failed")
	app:frames(15)
	expect(app:has("#team-notes-failed-callout")).to_be(true)
	expect(app:has('#team-notes-failed-callout >> "Couldn\'t load team notes"')).to_be(true)
	app:click('#team-notes-failed-callout >> role:button "Try again"')
	app:frames(15)
	expect(count_calls(app, "multiplayer.retry_active")).to_be(1)
	expect(app:has("#team-notes-failed-callout")).to_be(false)
	expect(app:has("#team-notes-empty")).to_be(true)

	-- Switch to session with cached notes (sh_org_cloud_driver), open Team Notes tab, and transition ready -> disconnected
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	app:click("#titlebar >> #share-team-notes-btn")
	app:frames(20)
	expect(app:has('#team-note-note_grace_1 >> "Please check token expiry handling"')).to_be(true)
	app:set_state("multiplayer_stub_comments_state", "disconnected")
	app:frames(15)
	expect(app:has("#team-notes-disconnected-banner")).to_be(true)
	expect(app:has('#team-note-note_grace_1 >> "Please check token expiry handling"')).to_be(true)
	app:click('#team-notes-disconnected-banner >> role:button "Try again"')
	app:frames(15)
	expect(count_calls(app, "multiplayer.retry_active")).to_be(2)
	expect(app:has("#team-notes-disconnected-banner")).to_be(false)

	-- Hold post_comment on local session a1 while switching org; stale failure must not set error on Team Notes
	app:command("settings_stub.seed_second_org")
	app:frames(10)
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(20)
	app:click("#titlebar >> #share-team-notes-btn")
	app:frames(20)
	app:fill('#team-notes-input-wrap >> role:textbox', "Note before org switch")
	app:frames(10)
	app:command("multiplayer_stub.hold_next_op")
	app:click("#team-notes-post-btn")
	app:frames(10)
	app:command("settings_stub.switch_to_org_2")
	app:frames(20)
	app:fill('#team-notes-input-wrap >> role:textbox', "Draft after org switch")
	app:frames(10)
	app:command("multiplayer_stub.fail_held_ops")
	app:frames(15)
	expect(app:has('#team-notes-panel >> "Could not update multiplayer state"')).to_be(false)
	expect(app:tree('#team-notes-input-wrap >> role:textbox')).to_contain("Draft after org switch")
end)

test("multiplayer-harden: fork_modal ignores stale completions across close, reopen, and org switch", function()
	local app = mount_signed_in(true)
	app:command("settings_stub.seed_second_org")
	app:frames(15)

	-- Open Fork modal for sh_direct_viewer, hold fork_chat, then close modal before completion
	app:click("#shared-row-sh_direct_viewer")
	app:frames(20)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	app:click("#share-fork-btn")
	app:frames(20)
	expect(app:state("screens/chat/fork_modal.luau::chat_fork_modal_open")).to_be(true)

	app:command("multiplayer_stub.hold_fork")
	app:click('role:dialog "Fork session" >> role:button "Fork session"')
	app:frames(10)
	expect(app:has("#fork-modal-busy")).to_be(true)

	-- Close modal via state and reopen for sh_org_cloud_driver while first fork is still held
	app:set_state("screens/chat/fork_modal.luau::chat_fork_modal_open", false)
	app:frames(10)
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	app:click("#share-fork-btn")
	app:frames(20)
	app:fill('#fork-title-field >> role:textbox', "Keep my title draft")
	app:frames(5)

	-- Completing the stale first fork must NOT close the new modal, clear its draft, or navigate away
	app:command("multiplayer_stub.finish_fork")
	app:frames(15)
	expect(app:state("screens/chat/fork_modal.luau::chat_fork_modal_open")).to_be(true)
	expect(app:state("shell_route_path")).to_be("/session/sh_org_cloud_driver")
	expect(app:tree('#fork-title-field >> role:textbox')).to_contain("Keep my title draft")

	-- Switching organization while Fork modal is open auto-closes it cleanly
	app:command("settings_stub.switch_to_org_2")
	app:frames(20)
	expect(app:state("screens/chat/fork_modal.luau::chat_fork_modal_open")).to_be(false)
end)

test("multiplayer-harden: share_controls scopes presence by (org_id, chat_id), re-announces on ready, and guards popover callbacks", function()
	local app = mount_signed_in(true)
	app:command("settings_stub.seed_second_org")
	app:frames(15)

	-- Viewing sh_org_cloud_driver announces viewing
	app:click("#shared-row-sh_org_cloud_driver")
	app:frames(20)
	expect(count_calls(app, "multiplayer.set_presence:sh_org_cloud_driver:viewing")).to_be(1)

	-- Disconnected -> ready re-announces viewing presence
	app:set_state("multiplayer_stub_presence_state", "disconnected")
	app:frames(10)
	app:set_state("multiplayer_stub_presence_state", "ready")
	app:frames(15)
	expect(count_calls(app, "multiplayer.set_presence:sh_org_cloud_driver:viewing")).to_be(2)

	-- Switching to another shared session in the same org sends left for previous and viewing for new
	app:click("#shared-row-sh_frozen_local")
	app:frames(20)
	expect(count_calls(app, "multiplayer.set_presence:sh_org_cloud_driver:left")).to_be(1)
	expect(count_calls(app, "multiplayer.set_presence:sh_frozen_local:viewing")).to_be(1)

	-- Switching org must NOT send cross-org left presence onto org_2
	app:click("#sidebar-org-switcher")
	app:frames(15)
	app:click('"Babbage Labs"')
	app:frames(25)
	expect(count_calls(app, "multiplayer.set_presence:sh_frozen_local:left")).to_be(0)
	expect(has_call(app, "multiplayer.set_presence:sh_frozen_local:left")).to_be(false)
end)

test("multiplayer-harden: settings store guards org-scoped callbacks across org switch", function()
	local app = mount_signed_in(false)
	app:command("settings_stub.seed_second_org")
	app:frames(15)
	app:command("shell.settings")
	app:frames(20)
	app:click('#settings-nav >> role:tab "Organization"')
	app:frames(25)
	expect(app:has('#settings-page >> "Analytical Engines"')).to_be(true)

	-- Hold org_1 policy update in flight, switch to org_2, then fail the stale org_1 call
	app:command("settings_stub.hold_mutations")
	app:click('#settings-page >> role:switch "Allow org-wide session sharing"')
	app:frames(10)
	expect(app:tree('#settings-page >> role:switch "Allow org-wide session sharing"')).to_contain("unchecked")

	app:command("settings_stub.switch_to_org_2")
	app:frames(25)
	expect(app:has('#settings-page >> "org_2"')).to_be(true)
	expect(app:has('#settings-page >> ~"Babbage Labs"')).to_be(true)

	app:command("settings_stub.release_mutations_fail")
	app:frames(20)
	expect(app:has('"Couldn\'t save organization policies"')).to_be(false)
	expect(app:has('#settings-page >> "org_2"')).to_be(true)
	expect(app:tree('#settings-page >> role:switch "Allow org-wide session sharing"')).to_contain("unchecked")
end)

test("multiplayer-harden: rollout feature gates hide disabled creation/upgrade controls while preserving owner management and viewer notes", function()
	local app = mount_signed_in(true)
	app:command("cloud_stub.offer")
	app:command("cloud_stub.org_enable")
	app:frames(15)

	-- 1) features.multiplayer = false hides Share Chat on unshared personal session
	app:set_state("screens/settings/store.luau::settings_org_features", {
		multiplayer = false,
		driving = false,
		orgCloud = true,
		orgCatalog = true,
	})
	app:frames(10)
	app:click('#shell-sidebar >> "Fix the build"')
	app:frames(20)
	expect(app:has("#titlebar >> #share-popover-trigger")).to_be(false)

	-- Existing shared chat owned by Ada still lets owner view status, remove members, and Stop Sharing
	app:set_state("screens/settings/store.luau::settings_org_features", {
		multiplayer = true,
		driving = true,
		orgCloud = true,
		orgCatalog = true,
	})
	app:command("multiplayer_stub.seed_owned_cloud_share")
	app:frames(15)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(15)
	app:click("#share-org-viewer")
	expect(app:has("#share-add-driver-user_grace")).to_be(false)
	app:click("#share-add-viewer-user_grace")
	app:frames(15)
	expect(has_call(app, "multiplayer.add_member:a1:user_grace:viewer")).to_be(true)
	app:click("#share-member-role-user_grace")
	app:frames(15)
	expect(app:has("#share-member-user_grace")).to_be(true)

	app:set_state("screens/settings/store.luau::settings_org_features", {
		multiplayer = false,
		driving = false,
		orgCloud = true,
		orgCatalog = true,
	})
	app:frames(15)
	expect(app:has("#titlebar >> #share-popover-trigger")).to_be(true)
	expect(app:has("#share-org-viewer")).to_be(false)
	expect(app:has("#share-org-driver")).to_be(false)
	expect(app:has("#share-candidate-user_alan")).to_be(false)
	expect(app:has("#share-member-user_grace")).to_be(true)
	expect(app:has("#share-remove-user_grace")).to_be(true)
	expect(app:has("#share-stop-btn")).to_be(true)

	-- 2) features.multiplayer = true, features.driving = false hides driver & fork controls, keeps viewer + downgrade + Team Notes
	app:set_state("screens/settings/store.luau::settings_org_features", {
		multiplayer = true,
		driving = false,
		orgCloud = true,
		orgCatalog = true,
	})
	app:frames(15)
	expect(app:has("#titlebar >> #share-fork-btn")).to_be(false)
	expect(app:has("#titlebar >> #share-team-notes-btn")).to_be(true)
	expect(app:has("#share-org-viewer")).to_be(true)
	expect(app:has("#share-org-driver")).to_be(false)
	expect(app:has("#share-add-viewer-user_alan")).to_be(true)
	expect(app:has("#share-add-driver-user_alan")).to_be(false)
	expect(app:has("#share-switch-local-write")).to_be(false)
	expect(app:has("#share-switch-local-terminal")).to_be(false)
	-- Downgrading existing Driver to Viewer still works, then re-promotion is hidden
	expect(app:has("#share-member-role-user_grace")).to_be(true)
	app:click("#share-member-role-user_grace")
	app:frames(15)
	expect(has_call(app, "multiplayer.add_member:a1:user_grace:viewer")).to_be(true)
	expect(app:has("#share-member-role-user_grace")).to_be(false)
	app:click("#titlebar >> #share-popover-trigger")
	app:frames(10)

	-- Readonly banner keeps Team Notes and hides Fork when driving = false
	app:click("#shared-row-sh_direct_viewer")
	app:frames(20)
	expect(app:has("#session-readonly-banner")).to_be(true)
	expect(app:has('#session-readonly-banner >> role:button "Team Notes"')).to_be(true)
	expect(app:has('#session-readonly-banner >> role:button "Fork"')).to_be(false)

	-- 3) features.driving = true, features.orgCloud = false hides Org Cloud option in Fork modal
	app:set_state("screens/settings/store.luau::settings_org_features", {
		multiplayer = true,
		driving = true,
		orgCloud = false,
		orgCatalog = true,
	})
	app:frames(15)
	expect(app:has('#session-readonly-banner >> role:button "Fork"')).to_be(true)
	app:click('#session-readonly-banner >> role:button "Fork"')
	app:frames(20)
	app:click('#fork-target-segmented >> role:radio "Cloud"')
	app:frames(15)
	expect(app:has("#fork-cloud-repo-field")).to_be(true)
	expect(app:has("#fork-cloud-scope-field")).to_be(false)
end)
