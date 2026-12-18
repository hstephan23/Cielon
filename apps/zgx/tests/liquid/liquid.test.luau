local function run(app: any, id: string)
	app:command(id)
	app:frames(40)
	expect(app:error()).to_be_nil()
end

local function open(): any
	local app = mount("liquid_fixture.luau")
	app:resize(1300, 1020)
	app:frames(35)
	run(app, "shell.new_chat")
	expect(app:has("#liquid-composer")).to_be(true)
	return app
end

local function settings(app: any)
	run(app, "liquid.appearance")
	app:scroll("#liquid-preview", 450)
	app:frames(40)
	expect(app:has("#liquid-preview")).to_be(true)
end

local function preset(app: any, name: string)
	app:click('#setting-liquid_preset >> role:button "Glass preset"')
	app:frames(20)
	app:click(`role:menuitem "{name}"`)
	app:frames(30)
	expect(app:tree("#setting-liquid_preset")).to_contain(name)
	expect(app:error()).to_be_nil()
end

test("Liquid: all presets, custom opacity, preview and reset", function()
	local app = open()
	settings(app)
	expect(app:has("#liquid-sample-input")).to_be(true)
	preset(app, "Smoked")
	expect(app:state("liquid_input_opacity")).to_be(90)
	preset(app, "Solid")
	expect(app:state("liquid_chat_opacity")).to_be(100)
	expect(app:has("#liquid-sky")).to_be(false)
	preset(app, "Crystal")
	expect(app:state("liquid_sidebar_opacity")).to_be(40)
	preset(app, "Frosted")
	run(app, "liquid.sample")
	local first = app:state("liquid_samples")
	for _, key in { "sidebar", "chat", "input" } do
		app:click(`#setting-liquid_{key} >> role:slider`)
		app:key("End")
		run(app, "liquid.sample")
		local after = app:state("liquid_samples")
		for _, k in { "sidebar", "chat", "input" } do
			expect(after[k] ~= first[k]).to_be(k == key)
		end
		app:key("ArrowLeft")
		app:frames(10)
		run(app, "liquid.sample")
		first = app:state("liquid_samples")
	end
	expect(app:tree("#setting-liquid_preset")).to_contain("Custom")
	app:click("#setting-liquid_adaptive >> role:switch")
	app:frames(20)
	expect(app:state("liquid_adaptive")).to_be(false)
	app:click('role:button "Reset to defaults"')
	app:frames(20)
	expect(app:state("liquid_adaptive")).to_be(true)
	expect(app:state("liquid_chat_opacity")).to_be(78)
	expect(app:state("liquid_sidebar_opacity")).to_be(75)
	expect(app:state("liquid_input_opacity")).to_be(78)
	expect(app:tree("#setting-liquid_preset")).to_contain("Frosted")
end)

test("Liquid: contrast protects both schemes and retains the requested opacity", function()
	local app = open()
	for _, name in { "sidebar", "chat", "input" } do
		app:set_state(`liquid_{name}_opacity`, 20)
	end
	for _, scheme in { "light", "dark" } do
		run(app, `theme_{scheme}`)
		app:set_state("liquid_adaptive", true)
		run(app, "liquid.sample")
		local safe = app:state("liquid_samples")
		app:set_state("liquid_adaptive", false)
		run(app, "liquid.sample")
		expect(safe.input == app:state("liquid_samples").input).to_be(false)
		expect(app:state("liquid_input_opacity")).to_be(20)
	end
	app:set_state("frosted", false)
	app:frames(30)
	expect(app:has("#liquid-composer")).to_be(false)
	expect(app:has("#chat-composer")).to_be(true)
end)

test("Liquid: glass only preserves the wallpaper and independent settings survive restart", function()
	local app = open()
	run(app, "liquid.wallpaper")
	expect(app:has("#wallpaper-layer")).to_be(false)
	settings(app)
	app:click("#setting-liquid_glass_only >> role:switch")
	app:frames(30)
	expect(app:has("#liquid-art")).to_be(true)
	app:click("#setting-liquid_desktop >> role:slider")
	app:key("End")
	app:frames(20)
	expect(app:state("liquid_background_dimming")).to_be(30)
	app:click("#setting-liquid_dim >> role:slider")
	app:key("Home")
	app:key("ArrowRight")
	app:frames(20)
	app:set_state("liquid_chat_opacity", 80)
	run(app, "shell.new_chat")
	expect(app:has("#wallpaper-layer")).to_be(true)
	local restart = mount("liquid_fixture.luau")
	restart:resize(865, 735)
	run(restart, "liquid.appearance")
	expect(restart:state("liquid_background_dimming")).to_be(5)
	expect(restart:state("liquid_desktop_blend")).to_be(100)
	expect(restart:state("liquid_chat_opacity")).to_be(80)
	expect(restart:tree("#setting-liquid_preset")).to_contain("Custom")
end)

local panes = { "sidebar", "chat", "input" }

local function opacity(tint: string): number
	return if #tint == 9 then math.round((tonumber(tint:sub(8), 16) :: number) * 100 / 255) else 100
end

test("Liquid: the preview follows the backdrop and applied opacity follows the rendered alpha", function()
	local app = open()
	settings(app)
	expect(app:has("#liquid-preview-art")).to_be(false)
	expect(app:tree("#liquid-sample-chat")).to_contain("Ready for review.")
	preset(app, "Crystal")
	for _, blur in { 40, 20, 0 } do
		app:set_state("window.blur", blur)
		run(app, "liquid.sample")
		for _, key in panes do
			local requested = app:state(`liquid_{key}_opacity`)
			local applied = opacity(app:state("liquid_samples")[key])
			expect(applied > requested).to_be(true)
			expect(app:tree(`#setting-liquid_{key}`)).to_contain(`Adaptive contrast raises {requested}% to {applied}%.`)
		end
	end
	app:set_state("liquid_glass_only", false)
	app:frames(20)
	expect(app:has("#liquid-preview-art")).to_be(true)
	expect(app:has("#liquid-preview-dim")).to_be(true)
	app:set_state("liquid_adaptive", false)
	run(app, "liquid.sample")
	for _, key in panes do
		expect(opacity(app:state("liquid_samples")[key])).to_be(app:state(`liquid_{key}_opacity`))
		expect(app:tree(`#setting-liquid_{key}`)).never.to_contain("Adaptive contrast raises")
	end
end)

test("Liquid: distinct presets maintain contrast across light and dark desktops", function()
	local app = open()
	settings(app)
	app:set_state("window.blur", 40)
	for _, scheme in { "light", "dark" } do
		run(app, `theme_{scheme}`)
		local previous: any = nil
		for _, name in { "Crystal", "Frosted", "Smoked", "Solid" } do
			preset(app, name)
			run(app, "liquid.sample")
			local current = app:state("liquid_samples")
			for _, key in panes do
				if previous then
					expect(opacity(current[key]) - opacity(previous[key]) >= 7).to_be(true)
				end
				if name ~= "Crystal" then
					expect(app:tree(`#setting-liquid_{key}`)).never.to_contain("Adaptive contrast raises")
				end
			end
			previous = current
		end
	end
end)
