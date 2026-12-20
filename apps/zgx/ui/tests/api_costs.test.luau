local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function shows(app: any, scope: string, text: string): boolean
	return app:tree(scope):find(text, 1, true) ~= nil
end

local function open_settings(page: string?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("shell.settings")
	app:frames(20)
	if page then
		app:click(`{NAV} >> role:tab "{page}"`)
		app:frames(30)
	end
	return app
end

test("api-costs: Usage page shows past and future API costs, forecasts, charts, and breakdowns without Cloud", function()
	local app = open_settings("Usage")
	expect(app:state("shell_route_path")).to_be("/settings/usage")
	expect(app:has("#settings-usage-api-costs")).to_be(true)
	expect(app:has("#settings-usage-personal-body")).to_be(false)
	expect(app:text("#api-costs-month-actual")).to_be("—")
	expect(app:text("#api-costs-month-projected")).to_be("—")

	app:command("usage_stub.history")
	app:frames(30)

	expect(app:text("#api-costs-month-actual")).to_be("$150.00")
	expect(app:text("#api-costs-month-projected")).to_be("~$310.00")
	expect(app:text("#api-costs-daily-rate")).to_be("$10.00/day")
	expect(app:text("#api-costs-next-3m")).to_be("~$900.00")
	expect(app:text("#api-costs-all-time")).to_be("$520.00")
	expect(shows(app, PAGE, "Rolling average over the last 14 UTC days")).to_be(true)
	expect(shows(app, PAGE, "Annualized run rate: $3,650.00/yr")).to_be(true)
	expect(shows(app, PAGE, "Past $520.00 · Projected $1,060.00")).to_be(true)
	expect(app:has("#api-costs-chart-wrap >> .chart-plot")).to_be(true)

	-- Hovering the chart reveals legend values without error
	app:hover("#api-costs-chart-wrap >> .chart-plot")
	app:frames(10)
	expect(shows(app, "#api-costs-chart-wrap", "Actual")).to_be(true)
	expect(shows(app, "#api-costs-chart-wrap", "Projected")).to_be(true)

	-- Switch between Per period and Cumulative forecast curves
	app:click('#api-costs-mode >> role:radio "Cumulative"')
	app:frames(15)
	expect(app:state("settings_api_costs_mode")).to_be("cumulative")
	app:click('#api-costs-mode >> role:radio "Per period"')
	app:frames(15)
	expect(app:state("settings_api_costs_mode")).to_be("bars")

	-- Switch to daily current-month forecast window
	app:set_state("settings_api_costs_window", "daily_month")
	app:frames(20)
	expect(shows(app, PAGE, "Past $150.00 · Projected $160.00")).to_be(true)

	-- Model and chat breakdowns appear
	expect(shows(app, PAGE, "claude-opus-5")).to_be(true)
	expect(shows(app, PAGE, "$340.00")).to_be(true)
	expect(shows(app, PAGE, "gpt-6.3-astra")).to_be(true)
	expect(shows(app, PAGE, "Write the docs")).to_be(true)
	expect(shows(app, PAGE, "$280.00")).to_be(true)
	expect(shows(app, PAGE, "Legacy migration")).to_be(true)
	expect(shows(app, PAGE, "$160.00")).to_be(true)
	expect(shows(app, PAGE, "Archived")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("api-costs: Providers links directly to Settings -> Usage and search indexes API costs without Cloud", function()
	local app = open_settings("Providers")
	expect(app:has("#providers-open-usage")).to_be(true)
	app:click("#providers-open-usage")
	app:frames(25)
	expect(app:state("shell_route_path")).to_be("/settings/usage")
	expect(app:has("#settings-usage-api-costs")).to_be(true)

	app:type(`{NAV} >> #settings-search`, "forecast")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Past & future API costs"`)).to_be(true)
	expect(app:error()).to_be_nil()
end)
