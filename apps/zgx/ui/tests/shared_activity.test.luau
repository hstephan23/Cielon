--!strict

local function signed_in(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	return app
end

test("shared activity: a background chat keeps its working indicator and updates in place", function()
	local app = signed_in()
	app:command("multiplayer_stub.seed_owned_local_share")
	app:frames(20)
	local row = '#shell-sidebar >> role:button "Fix the build"'
	expect(app:tree(row)).to_contain("Working")
	app:set_state("chat.asks", { a1 = "approval" })
	app:frames(10)
	expect(app:tree(row)).to_contain("Pending Approval")
	app:set_state("chat.asks", {})
	app:command("finish")
	app:frames(20)
	expect(app:tree(row)).to_contain("Completed")
	expect(app:tree(row)).never.to_contain("Working")
	expect(app:count('#shell-sidebar >> "Fix the build"')).to_be(1)
end)

test("shared activity: teammate presence and working status coexist until the open chat finishes", function()
	local app = signed_in()
	app:command("multiplayer_stub.seed_owned_local_share")
	app:frames(20)
	local row = '#shell-sidebar >> role:button "Fix the build"'
	app:set_state("multiplayer_stub_presence", { a1 = {
		{ user_id = "user_grace", state = "viewing", role = "viewer", updated_at = os.time() },
	} })
	app:click(row)
	app:frames(20)
	expect(app:tree(row)).to_contain("Working")
	expect(app:tree(row)).to_contain("Active teammates")
	app:command("finish")
	app:frames(20)
	expect(app:tree(row)).never.to_contain("Working")
	expect(app:tree(row)).to_contain("Active teammates")
end)

test("shared activity: a viewer sees an open remote reply through a teammate message", function()
	local app = signed_in()
	app:command("multiplayer_stub.seed_default")
	app:frames(20)
	local row = "#shared-row-sh_direct_viewer"
	expect(app:tree(row)).never.to_contain("Working")
	app:click(row)
	app:frames(20)
	local function reply(streaming: boolean)
		app:set_state("chat.messages", {
			{ id = "a", role = "assistant", streaming = streaming, started = os.time() - 120, text = "In progress" },
			{ id = "h", role = "user", human_only = true, text = "@teammate hi" },
		})
		app:frames(10)
	end
	reply(true)
	expect(app:tree(row)).to_contain("Working")
	expect(app:has('#transcript >> ~"Interrupted"')).to_be(false)
	expect(app:tree("#shared-row-sh_org_cloud_driver")).never.to_contain("Working")
	reply(false)
	expect(app:tree(row)).never.to_contain("Working")
end)

test("shared activity: a shared row updates its timestamp in place when share activity advances", function()
	local app = signed_in()
	app:command("multiplayer_stub.seed_default")
	app:frames(20)
	local row = "#shared-row-sh_direct_viewer"
	local function set_viewer_updated_at(updated_at_ms: number)
		local feed = table.clone(app:state("multiplayer.shares"))
		local shares = {}
		for _, share in feed.shares do
			local copy = table.clone(share)
			if copy.chat_id == "sh_direct_viewer" then
				copy.updated_at = updated_at_ms
			end
			table.insert(shares, copy)
		end
		feed.shares = shares
		app:set_state("multiplayer.shares", feed)
		app:frames(10)
	end
	set_viewer_updated_at((os.time() - 2 * 3600) * 1000)
	expect(app:tree(row)).to_contain('text "2h"')
	set_viewer_updated_at(os.time() * 1000)
	expect(app:tree(row)).to_contain('text "now"')
	expect(app:tree(row)).never.to_contain('text "2h"')
end)

test("shared activity: an open guest shared row reflects newer transcript messages", function()
	local app = signed_in()
	app:command("multiplayer_stub.seed_default")
	app:frames(20)
	local row = "#shared-row-sh_direct_viewer"
	local feed = table.clone(app:state("multiplayer.shares"))
	local shares = {}
	for _, share in feed.shares do
		local copy = table.clone(share)
		if copy.chat_id == "sh_direct_viewer" then
			copy.updated_at = (os.time() - 3 * 3600) * 1000
		end
		table.insert(shares, copy)
	end
	feed.shares = shares
	app:set_state("multiplayer.shares", feed)
	app:frames(10)
	expect(app:tree(row)).to_contain('text "3h"')
	app:click(row)
	app:frames(20)
	app:set_state("multiplayer_stub_presence_state", "idle")
	app:set_state("chat.messages", {
		{ id = "m1", role = "assistant", streaming = false, started = os.time(), text = "Just finished" },
	})
	app:frames(10)
	expect(app:tree(row)).to_contain('text "now"')
	expect(app:tree(row)).never.to_contain('text "3h"')
end)
