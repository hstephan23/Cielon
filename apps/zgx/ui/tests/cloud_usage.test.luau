local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("cloud_stub_calls") :: any) or {} do
		if c == entry then
			return true
		end
	end
	return false
end

local function asked_like(app: any, prefix: string): boolean
	for _, c in (app:state("cloud_stub_calls") :: any) or {} do
		if string.sub(c, 1, #prefix) == prefix then
			return true
		end
	end
	return false
end

local function open(page: string?, offer: boolean?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	if offer ~= false then
		app:command("cloud_stub.offer")
	end
	app:command("shell.settings")
	app:frames(20)
	if page then
		app:click(`{NAV} >> role:tab "{page}"`)
		app:frames(30)
	end
	return app
end

test("cloud-usage: Cloud is listed only while the account has Cloud, while Usage is always available for API costs", function()
	local app = open(nil, false)
	expect(app:has(`{NAV} >> role:tab "Cloud"`)).to_be(false)
	expect(app:has(`{NAV} >> role:tab "Usage"`)).to_be(true)
	expect(app:has(`{NAV} >> role:tab "Billing"`)).to_be(false)
	app:type(`{NAV} >> #settings-search`, "credits")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Daily usage"`)).to_be(false)
	app:fill(`{NAV} >> "Search settings"`, "")
	app:command("cloud_stub.offer")
	app:frames(20)
	expect(app:has(`{NAV} >> role:tab "Cloud"`)).to_be(true)
	expect(app:has(`{NAV} >> role:tab "Usage"`)).to_be(true)
	expect(app:has(`{NAV} >> role:tab "Billing"`)).to_be(false)
	app:type(`{NAV} >> #settings-search`, "daily usage")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Daily usage"`)).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/usage")
end)

test("cloud-usage: Cloud shows GitHub and the repositories it can open", function()
	local app = open("Cloud")
	expect(app:state("shell_route_path")).to_be("/settings/cloud")
	expect(shows(app, PAGE, "Run agents on machines of their own")).to_be(true)
	expect(app:has(`{PAGE} >> role:switch "Cloud"`)).to_be(false)
	expect(app:has(`{PAGE} >> #setting-usage`)).to_be(false)
	expect(shows(app, PAGE, "octo-example")).to_be(true)
	expect(shows(app, PAGE, "acme/atlas")).to_be(true)
	expect(shows(app, PAGE, "Private")).to_be(true)
	expect(shows(app, PAGE, "octo/tools")).to_be(true)
end)

test("cloud-usage: without GitHub, the block offers to connect and shows the code", function()
	local app = open("Cloud")
	app:command("cloud_stub.no_github")
	app:frames(30)
	expect(shows(app, PAGE, "Not connected")).to_be(true)
	expect(shows(app, PAGE, "acme/atlas")).to_be(false)
	app:click(`{PAGE} >> role:button "Connect"`)
	app:frames(30)
	expect(asked(app, "github.connect")).to_be(true)
	expect(shows(app, PAGE, "WDJB-MJHT")).to_be(true)
end)

test("cloud-usage: Usage shows credits, daily chart, active machines, and no billing UI", function()
	local app = open("Usage")
	expect(app:state("shell_route_path")).to_be("/settings/usage")
	expect(asked_like(app, "cloud.usage:")).to_be(true)
	expect(shows(app, PAGE, "44,095")).to_be(true)
	expect(shows(app, PAGE, "about 735 small-machine hours")).to_be(true)
	expect(shows(app, PAGE, "1,505 credits used")).to_be(true)
	expect(shows(app, PAGE, "44,095 credits left")).to_be(true)
	expect(shows(app, PAGE, "Awake machines")).to_be(true)
	expect(shows(app, PAGE, "0 / 5")).to_be(true)
	expect(app:has(`{PAGE} >> role:img "Oct 17, 604 credits"`)).to_be(true)
	-- No billing/purchase UI should appear
	expect(shows(app, PAGE, "Plans and credits can't be bought")).to_be(false)
	expect(shows(app, PAGE, "Choose Base")).to_be(false)
	expect(shows(app, PAGE, "Buy for")).to_be(false)
	expect(shows(app, PAGE, "Manage subscription")).to_be(false)
	expect(shows(app, PAGE, "No plan yet")).to_be(false)
	-- Active Cloud machine appears when a session exists
	app:command("cloud_stub.session.ready")
	app:frames(20)
	expect(shows(app, PAGE, "Cloud machines")).to_be(true)
	expect(shows(app, PAGE, "acme/atlas")).to_be(true)
	expect(shows(app, PAGE, "Awake")).to_be(true)
end)

test("cloud-usage: another range asks for its days", function()
	local app = open("Usage")
	app:command("cloud_stub.last_7_days")
	app:frames(30)
	local ranges = {}
	for _, c in (app:state("cloud_stub_calls") :: any) or {} do
		local from, to = string.match(c, "^cloud%.usage:([%d-]+):([%d-]+)$")
		if from then
			table.insert(ranges, { from = from, to = to })
		end
	end
	expect(#ranges).to_be(2)
	expect(ranges[1].to).to_be(ranges[2].to)
	expect(ranges[2].from > ranges[1].from).to_be(true)
	expect(app:text(`{PAGE} >> role:button "Usage range"`)).to_contain("Last 7 days")
end)

test("cloud-usage: a usage read that fails says so, and tries again", function()
	local app = open(nil)
	app:command("cloud_stub.fail_next")
	app:click(`{NAV} >> role:tab "Usage"`)
	app:frames(30)
	expect(shows(app, PAGE, "Couldn't load usage")).to_be(true)
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(30)
	expect(shows(app, PAGE, "Couldn't load usage")).to_be(false)
	expect(shows(app, PAGE, "44,095")).to_be(true)
end)

local function box(app: any, sel: string): (number, number, number, number)
	local line = string.match(app:tree(sel), "[^\n]+") or ""
	local x, y, w, h = string.match(line, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("cloud-usage: the usage bars spread across the card, wide and narrow", function()
	local app = open("Usage")
	for _, width in { 1400, 820 } do
		app:resize(width, 900)
		app:frames(30)
		local cx, _, cw = box(app, `{PAGE} >> #setting-usage`)
		local fx, _, fw = box(app, `{PAGE} >> role:img "Oct 1, 0 credits"`)
		local lx, _, lw = box(app, `{PAGE} >> role:img "Oct 30, 0 credits"`)
		expect(fx - cx < 24).to_be(true)
		expect(cx + cw - (lx + lw) < 24).to_be(true)
		expect(math.abs(fw - lw) < 0.6).to_be(true)
		expect(fw > 5).to_be(true)
	end
end)
