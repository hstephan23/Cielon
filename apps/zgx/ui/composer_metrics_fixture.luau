local ds = require("@ds")
local Layout = require("@ds/composer_layout")
local Metrics = require("@ds/composer_metrics")
ds.setup()

local value = ui.state("fixture_metrics_text", "")
local width = ui.state("fixture_metrics_width", 320)
local viewport = ui.state("fixture_metrics_viewport", 800)
local editor_key = ui.state("fixture_metrics_editor", 1)
local use_estimate = ui.state("fixture_metrics_estimate", false)
local field = ui.ref()
local metrics = Metrics.use {
	value = value,
	width = function(peek: boolean?)
		return if peek then width:peek() else width:get()
	end,
	editor = field,
	keep = "fixture",
	estimate = function(line_height: number)
		if not use_estimate:peek() then
			return nil
		end
		local capped = Layout.capped_lines(line_height)
		return Layout.estimate_lines(1 + #value:find("\n", { limit = capped - 1 }), line_height)
	end,
}
local result = ui.state("fixture_metrics_result", {} :: any)
local history = ui.state("fixture_metrics_history", {} :: { string })
local probe = ui.state("fixture_metrics_probe", nil :: any)
ui.effect(function()
	local r = metrics.result:get()
	result:set(r)
	local h = table.clone(history:peek())
	table.insert(h, r.status)
	history:set(h)
end)

ui.command {
	id = "fixture.metrics.type",
	title = "Larger composer type",
	run = function()
		ui.theme.tokens { zeron = { composer = { text = 18, line = 28 } } }
	end,
}

ui.command {
	id = "fixture.metrics.probe_defer",
	title = "Observe metrics right after the next after(0) slot",
	run = function()
		probe:set(nil)
		ui.after(0, function()
			probe:set(metrics.result:peek())
		end)
	end,
}

return ui.div {
	w = viewport,
	h_full = true,
	relative = true,
	ui.presence(function(): string return tostring(editor_key:get()) end, function(): Node
		return ui.textarea {
			id = "metrics-editor",
			ref = field,
			value = value,
			w_full = true,
			h = 22,
			text_size = "$zeron.composer.text",
			line_height = "$zeron.composer.line",
			highlight = function(line)
				local a, b = string.find(line, "@[%w_]+")
				return if a then { { a, b, weight = 700 } } else {}
			end,
		}
	end),
}
