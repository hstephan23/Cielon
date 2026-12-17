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

local function set_presence(app: any, chat_id: string, members: { any })
	local cur = table.clone((app:state("multiplayer_stub_presence") :: any) or {})
	cur[chat_id] = members
	app:set_state("multiplayer_stub_presence", cur)
	app:command("multiplayer_stub.sync_presence")
	wait(app, 5)
end

local function presence_sent(app: any): { any }
	return (app:state("multiplayer_stub_presence_sent") :: any) or {}
end

local function record_visits(app: any): { any }
	return (app:state("multiplayer_stub_record_visit_calls") :: any) or {}
end

local function set_active_org(app: any, org_id: string?)
	local prev: any = app:state("account") or {}
	local next_a = table.clone(prev)
	next_a.organization_id = org_id
	app:set_state("account", next_a)
	wait(app, 5)
end

local function rect_of(app: any, sel: string): (number?, number?, number?, number?)
	local x, y, w, h = app:tree(sel):match("^%s*@%d+[^\n]- ([%-%d.]+),([%-%d.]+) ([%d.]+)x([%d.]+)")
	return tonumber(x), tonumber(y), tonumber(w), tonumber(h)
end

local function expect_visible_in(app: any, container: string, item: string)
	expect(app:has(item)).to_be(true)
	local _, cy, _, ch = rect_of(app, container)
	local _, iy, _, ih = rect_of(app, item)
	expect(cy ~= nil and ch ~= nil and iy ~= nil and ih ~= nil).to_be(true)
	if cy and ch and iy and ih then
		expect(iy + ih > cy).to_be(true)
		expect(iy < cy + ch).to_be(true)
	end
end

local function long_messages(count: number): { any }
	local out = {}
	for i = 1, count do
		local id = string.format("m_%02d", i)
		local role = if i % 2 == 1 then "user" else "assistant"
		local text = `Message {id} with enough content to occupy multiple lines in a tall shared thread so scrolling across different window sizes is exercised cleanly.`
		table.insert(out, {
			id = id,
			role = role,
			model = if role == "assistant" then "Claude" else nil,
			text = text,
			copy = text,
			created_at = 1760000000000 + i * 1000,
			at = "10:00 AM",
		})
	end
	return out
end

test("multiplayer-follow: follows teammate across window sizes without feedback loops or visit churn, and breaks away immediately on local scroll or Escape", function()
	local app = boot(960, 560)
	local cid = "sh_org_cloud_driver"
	local sess = {
		id = cid,
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		cloud = true,
		device = "cloud-org-1",
		role = "driver",
		shared = true,
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	seed_chat(app, cid, sess, long_messages(30))
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = { kind = "message", message_id = "m_04", seq = 2, updated_at = os.time() * 1000 },
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	expect(app:has("#presence-follow-trigger")).to_be(true)
	expect(app:has("#follow-active-banner")).to_be(false)

	-- Open teammate avatar popover and click Follow on Grace.
	app:click("#presence-follow-trigger")
	wait(app, 5)
	expect(app:has("#presence-follow-menu")).to_be(true)
	expect(app:has("#presence-follow-btn-user_grace-dev-laptop")).to_be(true)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 8)
	expect(app:has("#follow-active-banner")).to_be(true)
	expect(app:tree("#follow-active-banner")).to_contain("Grace Hopper")

	-- Verify m_04 is brought into the visible transcript viewport, and zero outbound viewport echo happened!
	local sent_before = #presence_sent(app)
	local visits_before = #record_visits(app)
	expect_visible_in(app, "#transcript", '#transcript >> ~"Message m_04"')

	-- Resize to a very different window size and move Grace to m_18 -> follower follows by stable ID cleanly!
	app:resize(1320, 480)
	wait(app, 4)
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = { kind = "message", message_id = "m_18", seq = 3, updated_at = os.time() * 1000 },
		},
	})
	wait(app, 8)
	expect(app:has("#follow-active-banner")).to_be(true)
	expect_visible_in(app, "#transcript", '#transcript >> ~"Message m_18"')

	-- No viewport echo feedback loop and zero durable visit writes while following!
	local sent_after = presence_sent(app)
	for i = sent_before + 1, #sent_after do
		expect(sent_after[i].viewport).to_be(nil)
	end
	expect(#record_visits(app)).to_be(visits_before)

	-- Local scroll immediately breaks away from Follow!
	app:wheel('#transcript >> ~"Message m_18"', { dy = -120 })
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)

	-- Re-follow Grace, then press Escape -> immediately breaks away from Follow!
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 6)
	expect(app:has("#follow-active-banner")).to_be(true)
	app:key("Escape")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)

	-- Re-follow Grace and click explicit Stop following button.
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 6)
	expect(app:has("#follow-active-banner")).to_be(true)
	app:click("#follow-stop-btn")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-follow: isolates two devices for one participant, drops delayed stale frames, supports older peers, and retires on leave, revocation, and org switch", function()
	local app = boot(1180, 700)
	local cid = "sh_org_cloud_driver"
	local sess = {
		id = cid,
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		cloud = true,
		device = "cloud-org-1",
		role = "driver",
		shared = true,
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	seed_chat(app, cid, sess, long_messages(28))

	-- Grace on two devices (dev-laptop on m_05, dev-tablet on m_24) + Alan on an older client (no viewport/pointer).
	local now = os.time() * 1000
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = now,
			viewport = { kind = "message", message_id = "m_05", seq = 5, updated_at = now },
		},
		{
			user_id = "user_grace",
			device_id = "dev-tablet",
			state = "commenting",
			role = "owner",
			updated_at = now,
			viewport = { kind = "message", message_id = "m_24", seq = 2, updated_at = now },
		},
		{
			user_id = "user_alan",
			device_id = "old-cli",
			state = "viewing",
			role = "viewer",
			updated_at = now,
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click("#presence-follow-trigger")
	wait(app, 5)
	expect(app:has("#presence-follow-btn-user_grace-dev-laptop")).to_be(true)
	expect(app:has("#presence-follow-btn-user_grace-dev-tablet")).to_be(true)
	expect(app:has("#presence-follow-btn-user_alan-old-cli")).to_be(true)
	expect(app:tree("#presence-follow-menu")).to_contain("dev-laptop")
	expect(app:tree("#presence-follow-menu")).to_contain("dev-tablet")

	-- Follow Grace's laptop specifically.
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 8)
	expect(app:has("#follow-active-banner")).to_be(true)
	expect(app:tree("#follow-active-banner")).to_contain("dev-laptop")
	expect_visible_in(app, "#transcript", '#transcript >> ~"Message m_05"')

	-- Tablet moves to m_28 AND laptop receives a delayed stale seq (seq 2 < 5, m_28) -> must NOT hijack or regress!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = now + 50,
			viewport = { kind = "message", message_id = "m_28", seq = 2, updated_at = now - 500 },
		},
		{
			user_id = "user_grace",
			device_id = "dev-tablet",
			state = "viewing",
			role = "owner",
			updated_at = now + 50,
			viewport = { kind = "message", message_id = "m_28", seq = 9, updated_at = now + 50 },
		},
	})
	wait(app, 6)
	expect(app:has("#follow-active-banner")).to_be(true)
	expect_visible_in(app, "#transcript", '#transcript >> ~"Message m_05"')

	-- Tablet disconnects while laptop stays active -> Follow of laptop continues uninterrupted!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = now + 100,
			viewport = { kind = "message", message_id = "m_05", seq = 5, updated_at = now + 100 },
		},
	})
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(true)

	-- Laptop leaves -> Follow immediately retires!
	set_presence(app, cid, {})
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)

	-- Re-follow, then revoke share access -> Follow immediately retires!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = now + 200,
			viewport = { kind = "message", message_id = "m_05", seq = 6, updated_at = now + 200 },
		},
	})
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(true)
	local shares = table.clone((app:state("multiplayer_stub_shares") :: any) or {})
	local saved_share = shares[cid]
	shares[cid] = nil
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)

	-- Restore share, re-follow, then disconnect presence -> Follow immediately retires!
	shares[cid] = saved_share
	app:set_state("multiplayer_stub_shares", shares)
	app:command("multiplayer_stub.sync_inbox")
	wait(app, 5)
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(true)
	app:set_state("multiplayer_stub_presence_state", "disconnected")
	app:command("multiplayer_stub.sync_presence")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)

	-- Reconnect, re-follow, then switch chat -> Follow retires cleanly without sticking to the old thread!
	app:set_state("multiplayer_stub_presence_state", "ready")
	app:command("multiplayer_stub.sync_presence")
	wait(app, 5)
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(true)
	app:click('#shell-sidebar >> "Fix the build"')
	wait(app, 6)
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	expect(app:has("#follow-active-banner")).to_be(false)

	-- Re-follow, then switch org -> Follow immediately retires!
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(true)
	set_active_org(app, "org_2")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-pointers: renders artifact-normalized shared preview pointers across resizes, suppresses revision/route/private mismatches, and never leaks private URLs", function()
	local app = boot(1280, 820)
	local cid = "sh_org_cloud_driver"
	local sess = {
		id = cid,
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		cloud = true,
		device = "cloud-org-1",
		role = "driver",
		shared = true,
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	seed_chat(app, cid, sess, {
		{ id = "m1", role = "assistant", model = "Claude", text = "Preview ready", copy = "Preview ready", at = "10:01 AM" },
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)

	-- 1. Open a private/unmatched URL with secret query token -> Point button hidden & ZERO overlay rendered!
	local future_exp = (os.time() + 60) * 1000
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = {
				kind = "preview",
				preview_id = "web-3000",
				preview_path = "/checkout",
				revision = "1760000100",
				seq = 1,
			},
			pointer = {
				kind = "preview",
				target_id = "web-3000",
				subtarget = "/checkout",
				revision = "1760000100",
				x = 0.5,
				y = 0.4,
				rect = { x = 0.25, y = 0.25, w = 0.5, h = 0.2 },
				label = "Pay CTA",
				seq = 3,
				expires_at = future_exp,
			},
		},
	})
	app:set_state("fixture_web_url_cmd", "https://private.internal/admin?token=supersecret#top")
	app:command("fixture.open_browser_url")
	wait(app, 6)
	expect(app:has("#panel-browser-point-preview")).to_be(false)
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)

	-- Follow Grace while preview service is unavailable -> shows preview_unavailable status note, never navigates to private URL!
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 6)
	expect(app:has("#follow-status-note")).to_be(true)
	app:click("#follow-stop-btn")
	wait(app, 4)

	-- 2. Activate matching shared preview service + navigate to /checkout?session_token=secret123#pay -> overlay renders!
	app:set_state("previews", {
		chat = cid,
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout Preview", url = "https://preview.local", started = 1760000100 },
		},
	})
	app:set_state("fixture_web_url_cmd", "https://preview.local/checkout?session_token=secret123#pay")
	app:command("fixture.web_navigate")
	wait(app, 6)
	expect(app:has("#panel-browser-point-preview")).to_be(true)
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(true)
	expect(app:has("#live-pointer-rect-preview-user_grace_dev-laptop")).to_be(true)
	expect(app:tree("#live-pointer-preview-user_grace_dev-laptop")).to_contain("Grace Hopper")
	expect(app:tree("#live-pointer-preview-user_grace_dev-laptop")).to_contain("Pay CTA")

	-- Resize window -> normalized [0..1] highlight rect scales proportionally to artifact bounds (not fixed pixels)!
	local _, _, rw1, rh1 = rect_of(app, "#live-pointer-rect-preview-user_grace_dev-laptop")
	local px1, py1 = rect_of(app, "#live-pointer-preview-user_grace_dev-laptop")
	app:resize(1540, 940)
	wait(app, 6)
	local _, _, rw2, rh2 = rect_of(app, "#live-pointer-rect-preview-user_grace_dev-laptop")
	expect(rw1 ~= nil and rw2 ~= nil and rh1 ~= nil and rh2 ~= nil).to_be(true)
	if rw1 and rw2 and rh1 and rh2 then
		expect(rw2 > rw1 or rh2 > rh1).to_be(true)
	end

	-- Live movement update on the same device moves the pointer chip reactively without remounting!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = {
				kind = "preview",
				target_id = "web-3000",
				subtarget = "/checkout",
				revision = "1760000100",
				x = 0.8,
				y = 0.75,
				rect = { x = 0.25, y = 0.25, w = 0.5, h = 0.2 },
				label = "Total line",
				seq = 4,
				expires_at = future_exp,
			},
		},
	})
	wait(app, 5)
	local px2, py2 = rect_of(app, "#live-pointer-preview-user_grace_dev-laptop")
	expect(app:tree("#live-pointer-preview-user_grace_dev-laptop")).to_contain("Total line")
	if px1 and py1 and px2 and py2 then
		expect(px2 > px1 or py2 > py1).to_be(true)
	end

	-- Delayed stale pointer seq (seq 1 < 4) is suppressed rather than reverting the live overlay!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = {
				kind = "preview",
				target_id = "web-3000",
				subtarget = "/checkout",
				revision = "1760000100",
				x = 0.1,
				y = 0.1,
				label = "Old stale spot",
				seq = 1,
				expires_at = future_exp,
			},
		},
	})
	wait(app, 5)
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)

	-- Restore current seq=5 pointer for remaining checks.
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = {
				kind = "preview",
				target_id = "web-3000",
				subtarget = "/checkout",
				revision = "1760000100",
				x = 0.5,
				y = 0.4,
				rect = { x = 0.25, y = 0.25, w = 0.5, h = 0.2 },
				label = "Pay CTA",
				seq = 5,
				expires_at = future_exp,
			},
		},
	})
	wait(app, 5)
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(true)

	-- Click Point on shared preview -> emits ONLY safe preview_id, clean pathname, revision, normalized [0..1] coords (NO secret token or host!).
	local before_point = #presence_sent(app)
	app:click("#panel-browser-point-preview")
	wait(app, 6)
	local sent = presence_sent(app)
	local found_ptr: any = nil
	for i = before_point + 1, #sent do
		if type(sent[i].pointer) == "table" then
			found_ptr = sent[i].pointer
		end
	end
	expect(found_ptr ~= nil).to_be(true)
	expect(found_ptr.kind).to_be("preview")
	expect(found_ptr.target_id).to_be("web-3000")
	expect(found_ptr.subtarget).to_be("/checkout")
	expect(found_ptr.revision).to_be("1760000100")
	expect(found_ptr.x >= 0 and found_ptr.x <= 1).to_be(true)
	expect(found_ptr.y >= 0 and found_ptr.y <= 1).to_be(true)
	expect(found_ptr.url).to_be(nil)

	-- 3. Subtarget/route mismatch (/settings vs /checkout) -> overlay suppressed immediately!
	app:set_state("fixture_web_url_cmd", "https://preview.local/settings")
	app:command("fixture.web_navigate")
	wait(app, 6)
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)

	-- Return to /checkout -> overlay returns, then preview restarts with new `started` revision -> suppressed!
	app:set_state("fixture_web_url_cmd", "https://preview.local/checkout")
	app:command("fixture.web_navigate")
	wait(app, 6)
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(true)

	app:set_state("previews", {
		chat = cid,
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout Preview", url = "https://preview.local", started = 1760000999 },
		},
	})
	wait(app, 6)
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)

	-- 4. Restore revision and test expired pointer -> suppressed immediately!
	app:set_state("previews", {
		chat = cid,
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout Preview", url = "https://preview.local", started = 1760000100 },
		},
	})
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = {
				kind = "preview",
				target_id = "web-3000",
				subtarget = "/checkout",
				revision = "1760000100",
				x = 0.5,
				y = 0.4,
				seq = 6,
				expires_at = 1000, -- expired!
			},
		},
	})
	wait(app, 5)
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-pointers: renders diff pointers on safe relative paths, omits unsafe absolute diffs, suppresses mismatched revisions, and never self-echoes", function()
	local app = boot(1280, 820)
	local cid = "sh_org_cloud_driver"
	local sess = {
		id = cid,
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		cloud = true,
		device = "cloud-org-1",
		role = "driver",
		shared = true,
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	seed_chat(app, cid, sess, {
		{
			id = "m_diff_safe",
			role = "assistant",
			model = "Claude",
			text = "Updated auth verification",
			copy = "Updated auth verification",
			at = "10:01 AM",
			tools = {
				{
					id = "tool_diff_1",
					kind = "edit",
					verb = "Edited",
					target = "src/auth.rs",
					added = 1,
					removed = 0,
					diff = {
						kind = "diff",
						path = "src/auth.rs",
						added = 1,
						removed = 0,
						lines = {
							{ kind = "hunk", text = "@@ -10,2 +10,3 @@ fn verify()" },
							{ kind = " ", old = 10, new = 10, text = "let claims = decode(hdr)?;" },
							{ kind = "+", new = 11, text = "validate_expiry(&claims)?;" },
						},
					},
				},
				{
					id = "tool_diff_abs",
					kind = "edit",
					verb = "Edited",
					target = "/Users/secret/private.env",
					added = 1,
					removed = 0,
					diff = {
						kind = "diff",
						path = "/Users/secret/private.env",
						added = 1,
						removed = 0,
						lines = {
							{ kind = "hunk", text = "@@ -1,1 +1,2 @@" },
							{ kind = "+", new = 2, text = "TOKEN=123" },
						},
					},
				},
			},
		},
	})

	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 6)
	app:click('role:button "Edited 2 files"')
	wait(app, 6)
	app:click('role:button "Edited src/auth.rs"')
	wait(app, 6)

	-- Safe relative diff exposes Point button; clicking it emits ONLY relative path + normalized [0..1] coords!
	expect(app:has("#tool-diff-point")).to_be(true)
	local before = #presence_sent(app)
	app:click("#tool-diff-point")
	wait(app, 6)
	local sent = presence_sent(app)
	local found_ptr: any = nil
	local found_vp: any = nil
	for i = before + 1, #sent do
		if type(sent[i].pointer) == "table" then
			found_ptr = sent[i].pointer
		end
		if type(sent[i].viewport) == "table" then
			found_vp = sent[i].viewport
		end
	end
	expect(found_ptr ~= nil).to_be(true)
	expect(found_ptr.kind).to_be("diff")
	expect(found_ptr.target_id).to_be("tool_diff_1")
	expect(found_ptr.subtarget).to_be("src/auth.rs")
	expect(found_ptr.revision).to_be("m_diff_safe")
	expect(found_ptr.x >= 0 and found_ptr.x <= 1).to_be(true)
	expect(found_ptr.y >= 0 and found_ptr.y <= 1).to_be(true)
	expect(found_vp ~= nil).to_be(true)
	expect(found_vp.file_path).to_be("src/auth.rs")

	-- Own pointer NEVER echoes into Ada's diff overlay!
	expect(app:has("#live-pointer-diff-user_ada_dev-local")).to_be(false)

	-- Matching Grace diff pointer renders labeled chip + highlight rect!
	local future_exp = (os.time() + 60) * 1000
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = {
				kind = "diff",
				target_id = "tool_diff_1",
				subtarget = "src/auth.rs",
				revision = "m_diff_safe",
				x = 0.5,
				y = 0.45,
				rect = { x = 0.02, y = 0.2, w = 0.96, h = 0.3 },
				label = "L11",
				seq = 4,
				expires_at = future_exp,
			},
		},
	})
	wait(app, 6)
	expect(app:has("#live-pointer-diff-user_grace_dev-laptop")).to_be(true)
	expect(app:has("#live-pointer-rect-diff-user_grace_dev-laptop")).to_be(true)
	expect(app:tree("#live-pointer-diff-user_grace_dev-laptop")).to_contain("L11")

	-- Mismatched revision suppresses overlay immediately!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = {
				kind = "diff",
				target_id = "tool_diff_1",
				subtarget = "src/auth.rs",
				revision = "m_different_rev",
				x = 0.5,
				y = 0.45,
				seq = 5,
				expires_at = future_exp,
			},
		},
	})
	wait(app, 5)
	expect(app:has("#live-pointer-diff-user_grace_dev-laptop")).to_be(false)

	-- Unsafe absolute-path diff omits Point button AND overlay!
	-- Collapse the safe diff first so we verify the unsafe diff itself adds zero Point button.
	app:click('role:button "Edited src/auth.rs"')
	wait(app, 4)
	app:click('role:button "Edited /Users/secret/private.env"')
	wait(app, 5)
	expect(app:has("#tool-diff-point")).to_be(false)
	expect(app:has("#live-pointer-overlay-diff-tool_diff_abs")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-follow-split: split lane displays Follow banner, follows teammate viewport, and breaks away on Escape or local scroll", function()
	local app = boot(1400, 820)
	local cid = "sh_org_cloud_driver"
	local sess = {
		id = cid,
		state = "ready",
		title = "Org auth refactor",
		project = "atlas",
		cloud = true,
		device = "cloud-org-1",
		role = "driver",
		shared = true,
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}
	seed_chat(app, cid, sess, long_messages(28))
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = { kind = "message", message_id = "m_06", seq = 2, updated_at = os.time() * 1000 },
		},
	})

	-- Open shared thread in a split layout so lane_tab mounts the shared thread.
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { { kind = "leaf", id = cid }, { kind = "leaf", id = "sh_direct_viewer" } } },
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 10)

	-- Follow Grace from header popover -> Follow banner appears in split lane and brings m_06 into view.
	app:click("#presence-follow-trigger")
	wait(app, 5)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 8)
	expect(app:has(`#lane-split-{cid} >> #follow-active-banner`)).to_be(true)
	expect(app:has(`#lane-split-{cid} >> ~"Message m_06"`)).to_be(true)

	-- Pressing Escape breaks away immediately.
	app:key("Escape")
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)

	-- Re-follow Grace in the split pane, then local scroll breaks away immediately!
	app:click("#presence-follow-trigger")
	wait(app, 5)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 8)
	expect(app:has(`#lane-split-{cid} >> #follow-active-banner`)).to_be(true)
	app:wheel(`#lane-split-{cid} >> ~"Message m_06"`, { dy = -120 })
	wait(app, 5)
	expect(app:has("#follow-active-banner")).to_be(false)
	expect(app:error()).to_be(nil)
end)
