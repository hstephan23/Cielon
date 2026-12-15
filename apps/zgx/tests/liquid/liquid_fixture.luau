local shell = require("./shell_fixture")
local liquid = require("@ds/liquid")
local colors = require("@ds/palettes")
local route = require("@app/screens/shell/route")
local appearance = require("@app/screens/shell/appearance")
local values = ui.state("liquid_samples", {} :: { [string]: string })

ui.command {
	id = "liquid.appearance", title = "Appearance",
	run = function()
		route.settings("appearance")
	end,
}
ui.command {
	id = "liquid.wallpaper", title = "Set an image",
	run = function()
		appearance.image:set({ path = "assets/art/glass-sky.webp", name = "Sky", w = 1600, h = 1000, zoom = 1, x = 0.5, y = 0.5 })
		appearance.choose("image")
	end,
}
ui.command {
	id = "liquid.sample", title = "Inspect the pane colors",
	run = function()
		local t = assert(liquid.theme(nil))
		local sample: { [string]: string } = {}
		local tokens: { [string]: string } = { sidebar = "zeron.sidebar.tint", chat = "zeron.inset.bg", input = "zeron.composer.tint" }
		for name, key in tokens do
			local tint = t[key]
			sample[name] = tint
			if liquid.adaptive:get() and liquid.glass_only:get() then
				local opacity = if #tint == 9 then (tonumber(tint:sub(8), 16) :: number) / 255 else 1
				for _, bg in { "#ffffff", "#000000" } do
					local under = colors.mix(bg, colors.alpha(tint, 1), opacity)
					assert(colors.contrast(t["text.secondary"], under) >= 4.5, name)
				end
			end
		end
		values:set(sample)
	end,
}
return shell
