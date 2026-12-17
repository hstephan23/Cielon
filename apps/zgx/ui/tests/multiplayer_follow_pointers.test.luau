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
	app:wait("#never-shown", { timeout_ms = 140 })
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

local function settle_timers(app: any)
	app:wait("#never-shown", { timeout_ms = 260 })
	app:frames(10)
end

local function last_sent_viewport(app: any, chat_id: string): any
	local sent = presence_sent(app)
	for i = #sent, 1, -1 do
		if sent[i].chat_id == chat_id and type(sent[i].viewport) == "table" then
			return sent[i].viewport
		end
	end
	return nil
end

local function last_sent_pointer(app: any, chat_id: string): any
	local sent = presence_sent(app)
	for i = #sent, 1, -1 do
		if sent[i].chat_id == chat_id and type(sent[i].pointer) == "table" then
			return sent[i].pointer
		end
	end
	return nil
end

test("multiplayer-follow: isolates rooms on chat switch, publishes live-end viewport on open, Jump to latest, new messages, and split leader", function()
	local app = boot(1200, 620)
	local cid = "sh_org_cloud_driver"
	local second = "sh_direct_viewer"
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
	local msgs = long_messages(30)
	seed_chat(app, cid, sess, msgs)
	seed_chat(app, second, {
		id = second,
		state = "ready",
		title = "Direct chat",
		project = "atlas",
		cloud = true,
		device = "cloud-org-1",
		role = "viewer",
		shared = true,
		frozen = false,
		owner_user_id = "user_grace",
		host_kind = "org_cloud",
	}, {
		{ id = "other_1", role = "user", text = "Only message in new chat", created_at = 1760000000000, at = "10:00 AM" },
	})

	-- Opening at live end publishes m_30 immediately.
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 10)
	settle_timers(app)
	expect_visible_in(app, "#transcript", '#transcript >> ~"Message m_30"')
	local vp1 = last_sent_viewport(app, cid)
	expect(vp1 ~= nil and vp1.message_id).to_be("m_30")

	-- New durable message arriving at live end updates leader viewport cleanly.
	local next_msgs = table.clone(msgs)
	table.insert(next_msgs, {
		id = "m_31",
		role = "assistant",
		model = "Claude",
		text = "Message m_31 freshly completed at live end",
		copy = "Message m_31 freshly completed at live end",
		created_at = 1760000031000,
		at = "10:01 AM",
	})
	seed_chat(app, cid, sess, next_msgs)
	settle_timers(app)
	local vp_new = last_sent_viewport(app, cid)
	expect(vp_new ~= nil and vp_new.message_id).to_be("m_31")

	-- Scrolling up updates leader viewport to an earlier row; Jump to latest returns leader viewport to m_31.
	app:wheel("#transcript", { dy = -1600 })
	settle_timers(app)
	expect(app:wait('role:button ~"Jump to latest"', { timeout_ms = 1800 })).to_be(true)
	local vp_up = last_sent_viewport(app, cid)
	expect(vp_up ~= nil and vp_up.message_id ~= "m_31").to_be(true)
	local scrolled_id = vp_up.message_id

	app:click('role:button ~"Jump to latest"')
	settle_timers(app)
	settle_timers(app)
	expect_visible_in(app, "#transcript", '#transcript >> ~"Message m_31"')
	local vp_back = last_sent_viewport(app, cid)
	expect(vp_back ~= nil and vp_back.message_id).to_be("m_31")

	-- Scroll up again, then switch to sh_direct_viewer -> previous chat's anchor NEVER leaks into sh_direct_viewer!
	app:wheel("#transcript", { dy = -1600 })
	settle_timers(app)
	local vp_before_switch = last_sent_viewport(app, cid)
	local prev_id = if vp_before_switch then vp_before_switch.message_id else scrolled_id
	local before_n = #presence_sent(app)
	app:click("#shared-row-sh_direct_viewer")
	settle_timers(app)
	local sent = presence_sent(app)
	for i = before_n + 1, #sent do
		if sent[i].chat_id == second and type(sent[i].viewport) == "table" then
			expect(sent[i].viewport.message_id == prev_id).to_be(false)
		end
	end
	expect(last_sent_viewport(app, second).message_id).to_be("other_1")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-follow: split leader publishes its live-end message cleanly without echo", function()
	local app = boot(1440, 620)
	local cid = "sh_org_cloud_driver"
	local second = "sh_direct_viewer"
	seed_chat(app, cid, {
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
	}, long_messages(30))
	app:set_state("inset_split_trees", {
		{ kind = "row", children = { { kind = "leaf", id = cid }, { kind = "leaf", id = second } } },
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 12)
	settle_timers(app)
	expect(app:has("#lane-split-sh_org_cloud_driver")).to_be(true)
	expect(last_sent_viewport(app, cid).message_id).to_be("m_30")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-pointers: normalizes array picks for pointers and M2 comments, invalidates on restart, and rejects unscoped, non-expiring, or out-of-scope preview routes", function()
	local app = boot(1280, 820)
	local cid = "sh_org_cloud_driver"
	seed_chat(app, cid, {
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
	}, long_messages(12))
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 8)

	-- Service scoped to /checkout: out-of-scope /admin preview follow NEVER navigates even to base page!
	app:set_state("previews", {
		chat = cid,
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout Preview", url = "https://preview.local/checkout", started = 1760000100 },
		},
	})
	wait(app, 5)
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = { kind = "preview", preview_id = "web-3000", preview_path = "/admin", revision = "1760000100", seq = 2 },
		},
	})
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 6)
	expect(app:has("#panel-browser-point-preview")).to_be(false)
	expect(app:has("#follow-status-note")).to_be(true)
	app:click("#follow-stop-btn")
	wait(app, 4)

	-- Open /checkout on active service and deliver annotate_script array-form rect/viewport.
	app:set_state("fixture_web_url_cmd", "https://preview.local/checkout?session_token=secret#pay")
	app:command("fixture.open_browser_url")
	wait(app, 6)
	expect(app:has("#panel-browser-point-preview")).to_be(true)
	app:click('role:checkbox "Annotate"')
	wait(app, 4)
	app:set_state("fixture_web_msg", {
		kind = "zeron.annotation",
		nonce = app:state("fixture_web_nonce"),
		event = "pick",
		pick = {
			url = "https://preview.local/checkout",
			element = "button",
			selector = "button.pay-now",
			text = "Pay",
			rect = { 100, 200, 80, 40 },
			viewport = { 1000, 800 },
		},
	})
	app:command("fixture.web_message")
	wait(app, 5)

	-- Array pick supplies exact normalized coords for BOTH M4 pointer and M2 preview comment!
	app:click("#panel-browser-point-preview")
	settle_timers(app)
	local p = last_sent_pointer(app, cid)
	expect(p ~= nil).to_be(true)
	expect(p.x).to_be(0.14)
	expect(p.y).to_be(0.275)
	expect(p.rect ~= nil and p.rect.w).to_be(0.08)

	-- Preview restart on the SAME route invalidates the previous pick!
	app:set_state("previews", {
		chat = cid,
		ready = true,
		services = {
			{ id = "web-3000", name = "Checkout Preview", url = "https://preview.local/checkout", started = 1760000200 },
		},
	})
	wait(app, 5)
	app:click("#panel-browser-point-preview")
	settle_timers(app)
	local p_after = last_sent_pointer(app, cid)
	expect(p_after ~= nil and p_after.revision).to_be("1760000200")
	expect(p_after.rect).to_be(nil)

	-- Re-pick with array geometry on the restarted service -> M2 preview comment ALSO gets exact 0.14 / 0.275!
	app:click('role:checkbox "Annotate"')
	wait(app, 4)
	app:set_state("fixture_web_msg", {
		kind = "zeron.annotation",
		nonce = app:state("fixture_web_nonce"),
		event = "pick",
		pick = {
			url = "https://preview.local/checkout",
			element = "button",
			selector = "button.pay-now",
			text = "Pay",
			rect = { 100, 200, 80, 40 },
			viewport = { 1000, 800 },
		},
	})
	app:command("fixture.web_message")
	wait(app, 5)
	app:click("#panel-browser-comment-preview")
	wait(app, 6)
	local t = app:state("multiplayer_comment_reply_target") :: any
	expect(t ~= nil and t.anchor ~= nil).to_be(true)
	expect(t.anchor.selector).to_be("button.pay-now")
	expect(t.anchor.x).to_be(0.14)
	expect(t.anchor.y).to_be(0.275)

	-- Return to browser tab for pointer suppression checks.
	app:set_state("fixture_web_url_cmd", "https://preview.local/checkout")
	app:command("fixture.open_browser_url")
	wait(app, 6)

	-- Unscoped pointer (missing subtarget/revision) and non-expiring pointer (missing expires_at) NEVER display!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = { kind = "preview", target_id = "web-3000", x = 0.5, y = 0.45, seq = 2, expires_at = (os.time() + 10) * 1000 },
		},
	})
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = { kind = "preview", target_id = "web-3000", subtarget = "/checkout", revision = "1760000200", x = 0.5, y = 0.45, seq = 3 },
		},
	})
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)

	-- Pointer high-water mark persists across explicit clear so delayed seq=2 cannot resurrect!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = { kind = "preview", target_id = "web-3000", subtarget = "/checkout", revision = "1760000200", x = 0.5, y = 0.45, seq = 9, expires_at = (os.time() + 10) * 1000 },
		},
	})
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(true)
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
		},
	})
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			pointer = { kind = "preview", target_id = "web-3000", subtarget = "/checkout", revision = "1760000200", x = 0.2, y = 0.2, seq = 7, expires_at = (os.time() + 10) * 1000 },
		},
	})
	expect(app:has("#live-pointer-preview-user_grace_dev-laptop")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-follow: older delayed viewport cannot override a newer unloaded leader viewport", function()
	local app = boot(1200, 620)
	local cid = "sh_org_cloud_driver"
	seed_chat(app, cid, {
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
	}, long_messages(30))
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 8)

	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = { kind = "message", message_id = "m_01", seq = 2 },
		},
	})
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	wait(app, 8)
	expect(app:has("#follow-active-banner")).to_be(true)

	-- Newer seq=6 points to unloaded m_85 -> status note shown.
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = { kind = "message", message_id = "m_85", seq = 6 },
		},
	})
	expect(app:has("#follow-status-note")).to_be(true)

	-- Delayed older seq=4 (m_15) must NOT override seq=6 or clear status note!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = { kind = "message", message_id = "m_15", seq = 4 },
		},
	})
	expect(app:has("#follow-status-note")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("multiplayer-pointers: long diff highlight aligns with scrollable hunk across scroll/resize and follower reaches indicated hunk", function()
	local lines: { any } = { { kind = "hunk", text = "@@ -1,1 +1,50 @@" } }
	for i = 1, 50 do
		table.insert(lines, { kind = "+", new = i, text = `added row {i}` })
	end
	table.insert(lines, { kind = "hunk", text = "@@ -81,1 +130,1 @@" })
	table.insert(lines, { kind = "+", new = 130, text = "offscreen target content" })
	local tool = {
		id = "tool_long_1",
		kind = "edit",
		verb = "Edited",
		target = "src/auth.rs",
		added = 51,
		removed = 0,
		diff = { kind = "diff", path = "src/auth.rs", added = 51, removed = 0, lines = lines },
	}
	local app = boot(1400, 960)
	local cid = "sh_org_cloud_driver"
	seed_chat(app, cid, {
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
	}, {
		{
			id = "m_04",
			role = "assistant",
			model = "Claude",
			text = "Updates",
			copy = "Updates",
			at = "10:01 AM",
			tools = {
				tool,
				{ id = "tool_b", kind = "edit", verb = "Edited", target = "src/other.rs", added = 1, removed = 1 },
			},
		},
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 8)

	-- Follower starts with diff collapsed -> Follow Grace's diff viewport on hunk 2 (L130) auto-opens & scrolls inner diff to hunk 2!
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = {
				kind = "diff",
				message_id = "m_04",
				artifact_id = "tool_long_1",
				file_path = "src/auth.rs",
				hunk_header = "@@ -81,1 +130,1 @@",
				line = 130,
				revision = "m_04",
				seq = 2,
			},
			pointer = {
				kind = "diff",
				target_id = "tool_long_1",
				subtarget = "src/auth.rs",
				revision = "m_04",
				x = 0.5,
				y = 0.96,
				rect = { x = 0.02, y = 0.95, w = 0.96, h = 0.05 },
				label = "L130",
				seq = 2,
				expires_at = (os.time() + 10) * 1000,
			},
		},
	})
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	settle_timers(app)
	wait(app, 12)

	-- Diff automatically expanded and scrolled inner well so both hunk 2 and aligned highlight rect are visible in #tool-diff-scroll-tool_long_1!
	expect(app:has("#tool-diff-scroll-tool_long_1")).to_be(true)
	expect(app:has("#tool-diff-point-2")).to_be(true)
	expect_visible_in(app, "#tool-diff-scroll-tool_long_1", '~"offscreen target content"')
	local rect_sel = "#live-pointer-rect-diff-user_grace_dev-laptop"
	expect_visible_in(app, "#tool-diff-scroll-tool_long_1", rect_sel)
	local _, ry1, _, rh1 = rect_of(app, rect_sel)
	local _, ty1, _, th1 = rect_of(app, '~"offscreen target content"')
	expect(ry1 ~= nil and ty1 ~= nil and rh1 ~= nil and th1 ~= nil).to_be(true)
	if ry1 and ty1 and rh1 and th1 then
		expect(math.abs(ty1 - ry1) <= math.max(rh1, th1) + 45).to_be(true)
	end

	-- Resizing window preserves alignment between target row and highlight rect!
	app:resize(1120, 840)
	wait(app, 8)
	local _, ry2, _, rh2 = rect_of(app, rect_sel)
	local _, ty2, _, th2 = rect_of(app, '~"offscreen target content"')
	expect(ry2 ~= nil and ty2 ~= nil and rh2 ~= nil and th2 ~= nil).to_be(true)
	if ry2 and ty2 and rh2 and th2 then
		expect(math.abs(ty2 - ry2) <= math.max(rh2, th2) + 45).to_be(true)
	end

	-- Inner diff wheel immediately breaks away from Follow and keeps highlight locked to hunk content!
	app:wheel("#tool-diff-scroll-tool_long_1", { dy = -200 })
	wait(app, 6)
	expect(app:has("#follow-active-banner")).to_be(false)
	local _, ry3, _, rh3 = rect_of(app, rect_sel)
	local _, ty3, _, th3 = rect_of(app, '~"offscreen target content"')
	if ry3 and ty3 and rh3 and th3 then
		expect(math.abs(ty3 - ry3) <= math.max(rh3, th3) + 45).to_be(true)
	end
	expect(app:error()).to_be(nil)
end)

test("multiplayer-pointers: prefers matched hunk over overlapping old/new line numbers and skips held/optimistic live-end rows until confirmed", function()
	-- 1. Deletion of old lines 1..50 followed by addition at new line 12: matched hunk header wins over old line 12!
	local lines: { any } = { { kind = "hunk", text = "@@ -1,50 +0,0 @@" } }
	for i = 1, 50 do
		table.insert(lines, { kind = "-", old = i, text = `removed row {i}` })
	end
	table.insert(lines, { kind = "hunk", text = "@@ -61,0 +12,1 @@" })
	table.insert(lines, { kind = "+", new = 12, text = "new line twelve target" })
	local app = boot(1400, 960)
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
			id = "m_04",
			role = "assistant",
			model = "Claude",
			text = "Updates",
			copy = "Updates",
			at = "10:01 AM",
			tools = {
				{
					id = "tool_overlap_1",
					kind = "edit",
					verb = "Edited",
					target = "src/auth.rs",
					added = 1,
					removed = 50,
					diff = { kind = "diff", path = "src/auth.rs", added = 1, removed = 50, lines = lines },
				},
				{ id = "tool_b", kind = "edit", verb = "Edited", target = "src/other.rs", added = 1, removed = 1 },
			},
		},
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 8)
	set_presence(app, cid, {
		{
			user_id = "user_grace",
			device_id = "dev-laptop",
			state = "viewing",
			role = "owner",
			updated_at = os.time() * 1000,
			viewport = {
				kind = "diff",
				message_id = "m_04",
				artifact_id = "tool_overlap_1",
				file_path = "src/auth.rs",
				hunk_header = "@@ -61,0 +12,1 @@",
				line = 12,
				revision = "m_04",
				seq = 2,
			},
			pointer = {
				kind = "diff",
				target_id = "tool_overlap_1",
				subtarget = "src/auth.rs",
				revision = "m_04",
				x = 0.5,
				y = 0.96,
				rect = { x = 0.02, y = 0.95, w = 0.96, h = 0.05 },
				label = "L12",
				seq = 2,
				expires_at = (os.time() + 10) * 1000,
			},
		},
	})
	app:click("#presence-follow-trigger")
	wait(app, 4)
	app:click("#presence-follow-btn-user_grace-dev-laptop")
	settle_timers(app)
	wait(app, 12)
	expect_visible_in(app, "#tool-diff-scroll-tool_overlap_1", '~"new line twelve target"')
	expect_visible_in(app, "#tool-diff-scroll-tool_overlap_1", "#live-pointer-rect-diff-user_grace_dev-laptop")
	expect(app:error()).to_be(nil)
end)

test("multiplayer-follow: skips held, here, and waiting live-end rows until confirmed durable", function()
	local app = boot(1200, 620)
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
		{ id = "m_01", role = "user", text = "First message" },
		{ id = "m_02", role = "assistant", text = "Confirmed reply", copy = "Confirmed reply" },
		{ id = "pending_held", role = "user", here = true, held = true, text = "Unsent local draft" },
		{ id = "pending_failed", role = "user", waiting = "failed", text = "Failed send" },
	})
	app:click("#shared-row-sh_org_cloud_driver")
	wait(app, 10)
	settle_timers(app)
	expect(last_sent_viewport(app, cid).message_id).to_be("m_02")

	-- Confirming a pending row in place (same list length, clearing here/held/waiting) makes it eligible!
	seed_chat(app, cid, sess, {
		{ id = "m_01", role = "user", text = "First message" },
		{ id = "m_02", role = "assistant", text = "Confirmed reply", copy = "Confirmed reply" },
		{ id = "pending_held", role = "user", text = "Confirmed message now durable" },
		{ id = "pending_failed", role = "user", waiting = "failed", text = "Still failed send" },
	})
	settle_timers(app)
	expect(last_sent_viewport(app, cid).message_id).to_be("pending_held")

	-- Confirming the tail row in place (clearing waiting="failed") publishes it as the new live-end target!
	seed_chat(app, cid, sess, {
		{ id = "m_01", role = "user", text = "First message" },
		{ id = "m_02", role = "assistant", text = "Confirmed reply", copy = "Confirmed reply" },
		{ id = "pending_held", role = "user", text = "Confirmed message now durable" },
		{ id = "pending_failed", role = "user", text = "Now confirmed tail message" },
	})
	settle_timers(app)
	expect(last_sent_viewport(app, cid).message_id).to_be("pending_failed")
	expect(app:error()).to_be(nil)
end)
