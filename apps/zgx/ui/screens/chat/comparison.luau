local ds = require("@ds")
local git = require("@ds/git")
local auth = require("@account/auth")
local streamer = require("@app/screens/shell/streamer")
local M = {}
local used = ui.shared("chat.compare_used", false)
local open = ui.state("compare_open", false)
local title = ui.state("compare_title", "")
local project_name = ui.state("compare_project_name", "")
local first = ui.state("compare_first", nil :: string?)
local second = ui.state("compare_second", nil :: string?)
local prompt = ui.state("compare_prompt", "")
local options = ui.state("compare_models", {} :: { any })
local history = ui.state("compare_history", {} :: { any })
local selected = ui.state("compare_selected", nil :: string?)
local review = ui.state("compare_review", nil :: any)
local busy = ui.state("compare_busy", false)
local message = ui.state("compare_message", "")
local space, sequence, account = "", 0, nil :: any

local function scope()
	local a = auth.account:get()
	return `{a.state}/{a.organization_id}/{if a.user then a.user.id else ""}`
end

local function running(r)
	return r.sides[1].state == "running" or r.sides[2].state == "running"
end

function M.call(args)
	return ui.call("projects.compare", args)
end

local function request(op, args, done)
	sequence += 1
	local seq = sequence
	args.space, args.op = space, op
	busy:set(true)
	message:set("")
	local function current()
		return open:peek() and sequence == seq and account == scope()
	end
	M.call(args):after(function(result)
		if not current() then return end
		busy:set(false)
		done(result)
	end, function()
		if not current() then return end
		busy:set(false)
		message:set(if op == "catalog" then ui.t("chat.comparison.error.catalog"):get()
			elseif op == "history" then ui.t("chat.comparison.error.history"):get()
			elseif op == "start" then ui.t("chat.comparison.error.start"):get()
			else ui.t("chat.comparison.error.refresh"):get())
	end)
end

local function show(result)
	local last = review:peek()
	if not last or last.id ~= result.id or last.vote ~= result.vote
		or last.sides[1].state ~= result.sides[1].state or last.sides[2].state ~= result.sides[2].state then
		review:set(result)
	end
	local seq = sequence
	if running(result) then
		ui.after(2000, function()
			if open:peek() and seq == sequence and account == scope() then
				request("get", { id = result.id }, show)
			end
		end)
	end
end

local function home()
	review:set(nil)
	selected:set(nil)
	first:set(nil)
	second:set(nil)
	prompt:set("")
	history:set({})
	options:set({})
	request("history", {}, function(res)
		local rows = {}
		for _, r in res.history do
			table.insert(rows, { value = r.id, label = `{r.title} · {r.id:sub(1, 6)}` })
		end
		history:set(rows)
		request("catalog", {}, function(data)
			local models = {}
			for _, m in data.models do
				table.insert(models, { value = m.id, label = m.label, description = m.id })
			end
			options:set(models)
			if #models < 2 then message:set(ui.t("chat.comparison.error.two_models"):get()) end
		end)
	end)
end

function M.close()
	open:set(false)
end

function M.open_for(id, name)
	if streamer.active:peek() then
		return
	end
	space, account = id, scope()
	project_name:set(name)
	title:set(ui.t("chat.comparison.title_project", { name = name }):get())
	used:set(true)
	open:set(true)
	home()
end

local function note(text, is_literal)
	return ui.text { text, literal = is_literal, wrap = true, color = "$text.secondary", text_size = "$font.size.sm" }
end

local function state_label(state: string): any
	if state == "running" then
		return ui.t("chat.comparison.state.running")
	elseif state == "complete" then
		return ui.t("chat.comparison.state.complete")
	elseif state == "failed" then
		return ui.t("chat.comparison.state.failed")
	elseif state == "canceled" then
		return ui.t("chat.comparison.state.canceled")
	elseif state == "interrupted" then
		return ui.t("chat.comparison.state.interrupted")
	end
	return state
end

-- Bound the number of mounted code rows while keeping the raw patch intact.
local function diff(patch, letter)
	local lines = string.split(patch, "\n")
	local page = ui.use_state(1)
	local count = math.ceil(#lines / 150)
	return ui.column {
		w_full = true, gap = "$space.2",
		if count > 1 then ui.row {
			gap = "$space.2", items = "center",
			ds.Button { ui.t("chat.comparison.previous"), size = "xs", tone = "secondary", disabled = function() return page:get() == 1 end,
				on_click = function() page:set(page:peek() - 1) end },
			note(function() return `{page:get()} / {count}` end, true),
			ds.Button { ui.t("chat.comparison.next"), size = "xs", tone = "secondary", disabled = function() return page:get() == count end,
				on_click = function() page:set(page:peek() + 1) end },
		} else nil,
		ui.presence(function() return tostring(page:get()) end, function(key)
			local rows = {}
			local start = (tonumber(key) - 1) * 150 + 1
			for i = start, math.min(start + 149, #lines) do
				local line = lines[i]
				local sign = line:sub(1, 1)
				if sign == "+" or sign == "-" or sign == " " then
					table.insert(rows, git.DiffLine { line = { kind = sign, text = line:sub(2) }, narrow = true, wrap = true })
				else
					table.insert(rows, note(line, true))
				end
			end
			return ui.scroll {
				id = `comparison-patch-{letter}-{key}`, w_full = true, max_h = 390,
				ui.column { w_full = true, table.unpack(rows) },
			}
		end),
	}
end

local function pane(s, letter, wide)
	local elapsed = function()
		return if s.elapsed
			then ui.t("chat.comparison.elapsed_s", { seconds = string.format("%.1f", s.elapsed / 1000) }):get()
			else ui.t("chat.comparison.time_unavailable"):get()
	end
	local cost = function()
		return if s.usd then string.format("~$%.4f", s.usd) else ui.t("chat.comparison.cost_unavailable"):get()
	end
	local tokens = function()
		return if s.tokens
			then ui.t("chat.comparison.tokens", { n = s.tokens }):get()
			else ui.t("chat.comparison.tokens_unavailable"):get()
	end
	return ui.column {
		id = `comparison-{letter}`, grow = if wide then 1 else nil, basis = if wide then 0 else nil,
		w_full = not wide, min_w = 0, gap = "$space.2",
		ui.row {
			gap = "$space.2", items = "center", flex_wrap = true,
			ds.Badge { letter, tone = "accent", look = "soft" },
			ui.text { state_label(s.state), weight = "$font.weight.semibold", color = "$text.primary" },
			if s.identity and s.patch ~= "" then ds.Button {
				ui.t("chat.comparison.copy_patch"), size = "xs", tone = "secondary", on_click = function() ui.clipboard.write(s.patch) end,
			} else nil,
		},
		if s.identity then ui.column {
			w_full = true,
			note(s.identity, true),
			note(ui.t("chat.comparison.stats", { elapsed = elapsed, tokens = tokens, cost = cost })),
		} else nil,
		note(if #s.tests == 0
			then ui.t("chat.comparison.no_tests")
			else ui.t("chat.comparison.test_commands", { commands = table.concat(s.tests, " · ") })),
		git.rule(),
		if s.patch ~= "" then diff(s.patch, letter) else note(if s.state == "running" then ui.t("chat.comparison.waiting_changes") else ui.t("chat.comparison.no_changes")),
	}
end

function M.Review(r, action, back)
	local narrow = ui.use_state(false)
	local function vote(choice)
		return ds.Button {
			if choice == "Tie" then ui.t("chat.comparison.vote_tie") else ui.t("chat.comparison.vote_choose", { choice = choice }),
			id = `comparison-vote-{choice}`, disabled = function() return busy:get() end,
			tone = if choice == "Tie" then "secondary" else "primary",
			on_click = function() action("vote", { id = r.id, choice = choice }) end,
		}
	end
	return ui.column {
		w_full = true, gap = "$space.3",
		on_resize = function(size) narrow:set(size.w < 680) end,
		note(`{r.prompt} · {r.revision:sub(1, 9)}`, true),
		if r.vote then ds.Banner {
			tone = "success",
			title = ui.t("chat.comparison.your_vote", {
				vote = function()
					return if r.vote == "Tie" then ui.t("chat.comparison.vote_tie"):get() else r.vote
				end,
			}),
			body = ui.t("chat.comparison.no_patch_applied"),
		}
			else note(ui.t("chat.comparison.blind_notice")),
		ui.presence(function() return if narrow:get() then "stack" else "pair" end, function(layout)
			local wide = layout == "pair"
			local container = if wide then ui.row else ui.column
			return container {
				id = `comparison-{layout}`, w_full = true, gap = "$space.4",
				pane(r.sides[1], "A", wide), pane(r.sides[2], "B", wide),
			}
		end),
		if not r.ready and not running(r) then note(ui.t("chat.comparison.both_must_complete")) else nil,
		ui.row {
			w_full = true, gap = "$space.2", flex_wrap = true,
			ds.Button { ui.t("chat.comparison.history_and_new"), tone = "secondary", on_click = back },
			ui.show(function() return message:get() ~= "" end, function()
				return ds.Button { ui.t("chat.comparison.refresh_result"), tone = "secondary", on_click = function() action("get", { id = r.id }) end }
			end),
			if running(r) then ds.Button { ui.t("chat.comparison.cancel_runs"), tone = "secondary", on_click = function() action("cancel", { id = r.id }) end } else nil,
			if r.ready and not r.vote then ui.row {
				gap = "$space.2", flex_wrap = true, vote("A"), vote("B"), vote("Tie"),
			} else nil,
		},
	}
end

local function form()
	local function picker(label, value)
		return ds.Select { label = label, value = value, w_full = true, placeholder = ui.t("chat.comparison.choose_model"),
			options = function() return options:get() end }
	end
	return ui.column {
		w_full = true, gap = "$space.3",
		ui.show(function() return #history:get() > 0 end, function()
			return ds.Select {
				label = ui.t("chat.comparison.history"), placeholder = ui.t("chat.comparison.reopen"), value = selected, w_full = true,
				options = function() return history:get() end,
				on_change = function(id) request("get", { id = id }, show) end,
			}
		end),
		note(ui.t("chat.comparison.form_note")),
		picker(ui.t("chat.comparison.first_model"), first), picker(ui.t("chat.comparison.second_model"), second),
		ds.TextArea { label = ui.t("chat.comparison.shared_task"), value = prompt, rows = 4, w_full = true, placeholder = ui.t("chat.comparison.shared_task_placeholder") },
		ui.row {
			gap = "$space.2", flex_wrap = true,
			ds.Button {
				ui.t("chat.comparison.start"), id = "comparison-start", tone = "primary",
				disabled = function()
					return busy:get() or not first:get() or not second:get() or first:get() == second:get() or not prompt:get():find("%S")
				end,
				on_click = function()
					request("start", { first = first:peek(), second = second:peek(), prompt = prompt:peek() }, show)
				end,
			},
			ds.Button { ui.t("chat.comparison.refresh"), tone = "secondary", disabled = function() return busy:get() end, on_click = home },
		},
	}
end

function M.Modal()
	ui.effect(function()
		if open:get() and (scope() ~= account or streamer.active:get()) then open:set(false) end
	end)
	return ds.Dialog {
		open = open,
		title = function()
			local name = project_name:get()
			return if name ~= "" then ui.t("chat.comparison.title_project", { name = name }):get() else title:get()
		end,
		size = "wide",
		cancel = ui.t("common.close"),
		ui.presence(function()
			local r = review:get()
			return if r then `{r.id}/{r.sides[1].state}/{r.sides[2].state}/{r.vote}` else "form"
		end, function(page)
			if page == "form" then return form() end
			return M.Review(review:peek(), function(op, args) request(op, args, show) end, home)
		end),
		ui.text { function() return message:get() end, wrap = true, color = "$text.secondary" },
	}
end
return M
