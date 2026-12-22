local function chat(id: string, status: string?, turn: string?, fresh: boolean?): any
	return {
		id = id,
		title = id,
		device = "here",
		status = status,
		updated = 0,
		created = 0,
		turn = turn,
		turn_fresh = if fresh == nil then true else fresh,
	}
end

local function publish(app: any, chats: { any })
	app:set_state("sessions", {
		state = "ready",
		devices = {},
		projects = {},
		chats = chats,
		archived = {},
		places = { pinned = {}, sections = {} },
		places_ready = true,
	})
	app:frames(2)
end

local function played(app: any): { string }
	local out = {}
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		local sound = string.match(c, "^sound%.play:(.+)$")
		if sound then
			table.insert(out, sound)
		end
	end
	return out
end

local function settle(app: any)
	app:wait("#never-shown", { timeout_ms = 2400 })
	app:frames(3)
end

local function open(chats: { any }): any
	local app = mount("chimes_fixture.luau")
	publish(app, chats)
	return app
end

test("chimes: your own send never rings done", function()
	local app = open({ chat("a", nil, "t1") })
	publish(app, { chat("a", "done", "t1") })
	publish(app, { chat("a", "working", "t1") })
	publish(app, { chat("a", "working", "t2") })
	publish(app, { chat("a", "done", "t3") })
	publish(app, { chat("a", "working", "t3") })
	settle(app)
	expect(#played(app)).to_be(0)

	publish(app, { chat("a", "done", "t4") })
	expect(#played(app)).to_be(0)
	settle(app)
	expect(table.concat(played(app), ",")).to_be("shutter/done")
	settle(app)
	expect(#played(app)).to_be(1)
end)

test("chimes: a chat's first turn finishing rings done", function()
	local app = open({ chat("new", "working", nil) })
	publish(app, { chat("new", "done", "t1") })
	settle(app)
	expect(table.concat(played(app), ",")).to_be("shutter/done")
end)

test("chimes: an old row coming back, or a session row returning, never rings", function()
	local app = open({ chat("a", nil, "t1") })
	publish(app, { chat("a", "done", "t2", false) })
	publish(app, { chat("a", nil, nil) })
	publish(app, { chat("a", nil, "t2") })
	settle(app)
	expect(#played(app)).to_be(0)
end)

test("chimes: questions and failures ring at once", function()
	local app = open({ chat("q", "working", "t1"), chat("f", "working", "t1") })
	publish(app, { chat("q", "input", "t1"), chat("f", "working", "t1") })
	expect(table.concat(played(app), ",")).to_be("shutter/request")
	publish(app, { chat("q", "input", "t1"), chat("f", "failed", "t1") })
	expect(table.concat(played(app), ",")).to_be("shutter/request,shutter/attention")
end)

test("chimes: Task completed off keeps done quiet, the rest still ring", function()
	local app = open({ chat("a", "working", "t1") })
	app:set_state("settings_sound_done", false)
	publish(app, { chat("a", "done", "t2") })
	settle(app)
	expect(#played(app)).to_be(0)
	publish(app, { chat("a", "input", "t2") })
	expect(table.concat(played(app), ",")).to_be("shutter/request")
end)

test("chimes: Rounded sound style routes done, request, and attention to legacy bare cues", function()
	local app = open({ chat("a", "working", "t1"), chat("f", "working", "t1") })
	app:set_state("settings_sound_pack", "rounded")
	publish(app, { chat("a", "input", "t1"), chat("f", "working", "t1") })
	expect(table.concat(played(app), ",")).to_be("request")
	publish(app, { chat("a", "input", "t1"), chat("f", "failed", "t1") })
	expect(table.concat(played(app), ",")).to_be("request,attention")
	publish(app, { chat("a", "done", "t2"), chat("f", "failed", "t1") })
	settle(app)
	expect(table.concat(played(app), ",")).to_be("request,attention,done")
end)

test("chimes: Cielon Liquid sound style routes done, request, and attention to liquid cues", function()
	local app = open({ chat("a", "working", "t1"), chat("f", "working", "t1") })
	app:set_state("settings_sound_pack", "liquid")
	publish(app, { chat("a", "input", "t1"), chat("f", "working", "t1") })
	expect(table.concat(played(app), ",")).to_be("liquid/request")
	publish(app, { chat("a", "input", "t1"), chat("f", "failed", "t1") })
	expect(table.concat(played(app), ",")).to_be("liquid/request,liquid/attention")
	publish(app, { chat("a", "done", "t2"), chat("f", "failed", "t1") })
	settle(app)
	expect(table.concat(played(app), ",")).to_be("liquid/request,liquid/attention,liquid/done")
end)

test("chimes: marimba, drum, and piano packs route to their own cues and unknown packs fall back to shutter", function()
	local app = open({ chat("a", "working", "t1"), chat("f", "working", "t1") })
	app:set_state("settings_sound_pack", "handdrum")
	publish(app, { chat("a", "input", "t1"), chat("f", "working", "t1") })
	expect(table.concat(played(app), ",")).to_be("handdrum/request")
	app:set_state("settings_sound_pack", "feltpiano")
	publish(app, { chat("a", "input", "t1"), chat("f", "failed", "t1") })
	expect(table.concat(played(app), ",")).to_be("handdrum/request,feltpiano/attention")
	app:set_state("settings_sound_pack", "marimba")
	publish(app, { chat("a", "done", "t2"), chat("f", "failed", "t1") })
	settle(app)
	expect(table.concat(played(app), ",")).to_be("handdrum/request,feltpiano/attention,marimba/done")
	app:set_state("settings_sound_pack", "nonexistent_pack")
	publish(app, { chat("a", "input", "t2"), chat("f", "failed", "t1") })
	expect(table.concat(played(app), ",")).to_be("handdrum/request,feltpiano/attention,marimba/done,shutter/request")
	publish(app, { chat("a", "done", "t3"), chat("f", "failed", "t1") })
	settle(app)
	expect(table.concat(played(app), ",")).to_be("handdrum/request,feltpiano/attention,marimba/done,shutter/request,shutter/done")
end)
