local ds = require("@ds")
ds.setup()

local inline_draft = ui.state("ta_scroll_inline", "")
local multi_draft = ui.state("ta_scroll_multi", "")
local subject_draft = ui.state("ta_scroll_subject", "")
local container_w = ui.state("ta_scroll_width", 320)
local submitted = ui.state("ta_scroll_submitted", 0)

return ui.column {
	w = container_w,
	p = "$space.4",
	gap = "$space.4",
	ui.div {
		id = "ta-inline-wrap",
		w_full = true,
		ds.TextArea {
			w_full = true,
			value = inline_draft,
			label = "Inline comment",
			placeholder = "Add a comment…",
			rows = 1,
			max_rows = 5,
			on_key = function(e: any): boolean
				if e.key == "Enter" and not e.shift and not e.alt then
					submitted:set(submitted:peek() + 1)
					return true
				end
				return false
			end,
		},
	},
	ui.div {
		id = "ta-multi-wrap",
		w_full = true,
		ds.TextArea {
			w_full = true,
			value = multi_draft,
			label = "Notes",
			placeholder = "Write notes…",
			rows = 2,
			max_rows = 5,
		},
	},
	ui.div {
		id = "ta-subject-wrap",
		w_full = true,
		ds.TextArea {
			w_full = true,
			value = subject_draft,
			label = "Commit message",
			placeholder = "Summary",
			subject = { soft = 50, max = 72 },
			rows = 1,
			max_rows = 6,
		},
	},
}
