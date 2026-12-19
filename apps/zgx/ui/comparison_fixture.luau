local ds = require("@ds")
ds.setup()
local modal = require("@app/screens/chat/comparison")
local r = {
	id = "comparison", prompt = "Fix the return value", revision = "abcdef1234", ready = true,
	sides = {
		{ state = "complete", patch = "diff --git a/main b/main\n@@ -1 +1 @@\n-return 0\n+return 1", tests = { "Passed" } },
		{ state = "complete", patch = "+return true", tests = { "Failed" } },
	},
}
local saved = nil
modal.call = function(args)
	return { after = function(_, done)
		if args.op == "history" then done({ history = if saved then { {id = r.id, title = r.prompt} } else {} })
		elseif args.op == "catalog" then done({ models = { { id = "one", label = "First" }, { id = "two", label = "Second" } } })
		elseif args.op == "start" then done(r)
		elseif args.op == "get" then done(saved)
		elseif args.op == "vote" then
			saved = {
				id = r.id, prompt = r.prompt, revision = r.revision, ready = true, vote = args.choice,
				sides = {
					{ state = "complete", patch = r.sides[1].patch, tests = { "Passed" }, identity = "First", elapsed = 1200, usd = 0.02, tokens = 40 },
					{ state = "complete", patch = r.sides[2].patch, tests = { "Failed" }, identity = "Second" },
				},
			}
			done(saved)
		end
	end }
end
modal.open_for("fixture", "Fixture")
return ui.column { w_full = true, modal.Modal() }
