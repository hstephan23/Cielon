-- Companion Panel → Mission Board tab for Cielon Navigator sessions.
-- Activity-bar visual language: calm de-duplicated header, anchored popovers,
-- quiet collapsible shelves (Needs you / Working / Planned / Completed),
-- borderless rows with bare 14px provider marks, FadeText titles, StatusIcons,
-- mono tabular diff stats, reason-specific guardrail recovery, and 1-click Split.

local ds = require("@ds")
local toast = require("@ds/toast")
local control = require("@ds/control")
local Menu = require("@ds/menu")
local chat = require("@app/screens/chat/store")
local lanes = require("@app/screens/chat/lanes")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local AvatarPicker = require("@app/screens/chat/navigator_avatar_picker")
local NavIdentity = require("@app/screens/chat/navigator_identity")
local splits = require("@app/screens/shell/split")

local M = {}

local child_asks = ui.shared("chat.asks", {} :: { [string]: string })
local child_ask_details = ui.shared("chat.ask_details", {} :: { [string]: any })

local ACCESS_OPTIONS: { { value: string, label: string } } = {
	{ value = "", label = "Fleet default" },
	{ value = "inherit", label = "Match Navigator" },
	{ value = "supervised", label = "Supervised" },
	{ value = "auto-accept-edits", label = "Auto-accept edits" },
	{ value = "auto", label = "Auto" },
	{ value = "full-access", label = "Full access" },
}

local HARNESS_MARKS: { [string]: string } = {
	["claude-code"] = "claude",
	claude = "claude",
	codex = "openai",
	openai = "openai",
	antigravity = "antigravity",
	cursor = "cursor",
	grok = "grok",
	devin = "devin",
	opencode = "opencode",
	pi = "pi",
	omp = "omp",
	hermes = "hermes",
	muse = "muse",
}

local function err_message(err: any): string
	if type(err) == "string" and err ~= "" then
		return err
	elseif type(err) == "table" then
		if type(err.message) == "string" and err.message ~= "" then
			return err.message
		elseif type(err.error) == "string" and err.error ~= "" then
			return err.error
		end
	end
	return "Unknown error"
end

local function harness_to_mark(harness: string?): string?
	if type(harness) ~= "string" or harness == "" then
		return nil
	end
	local lower = string.lower(harness)
	if HARNESS_MARKS[lower] then
		return HARNESS_MARKS[lower]
	end
	if string.sub(lower, 1, 4) == "acp." then
		return harness
	end
	return nil
end

local function status_meta(status: string?): (string, string)
	if status == "landed" then
		return "Landed", "success"
	elseif status == "reviewing" then
		return "Reviewing", "accent"
	elseif status == "running" then
		return "Running", "accent"
	elseif status == "landing" then
		return "Landing", "accent"
	elseif status == "awaitingInput" then
		return "Needs you", "warning"
	elseif status == "fixRequested" then
		return "Fix wave", "warning"
	elseif status == "failed" then
		return "Failed", "danger"
	elseif status == "cancelled" then
		return "Discarded", "neutral"
	end
	return "Planned", "neutral"
end

local function pause_label(reason: any): string
	if type(reason) ~= "table" then
		return "Navigator paused by a guardrail."
	end
	if reason.kind == "concurrencyCap" then
		return `Reached concurrency limit ({reason.limit} workers).`
	elseif reason.kind == "retryLimit" then
		return `Task "{reason.taskId}" reached {reason.attempts} fix waves.`
	elseif reason.kind == "depthLimit" then
		return `Reached max delegation depth ({reason.maxDepth}).`
	elseif reason.kind == "softBudget" then
		return `Reached soft budget (${string.format("%.2f", reason.spentUsd or 0)} / ${string.format("%.2f", reason.capUsd or 0)}).`
	elseif reason.kind == "rateLimitExhausted" then
		return `Provider "{reason.harness}" rate limit exhausted.`
	end
	return "Navigator paused by a guardrail."
end

-- A nil payload means the engine cannot increase this limit any further.
local function guardrail_action(
	reason: any, max_retries: number?, max_concurrent: number?, max_depth: number?
): (string, { [string]: any }?)
	local kind = if type(reason) == "table" then reason.kind else nil
	if kind == "retryLimit" then
		local limit = math.max(max_retries or 0, tonumber(reason.attempts) or 0)
		if limit >= 10 then
			return "At max (10 retries)", nil
		elseif limit == 9 then
			return "Add 1 retry", { extraRetries = 1 }
		end
		return "Add 2 retries", { extraRetries = 2 }
	elseif kind == "softBudget" then
		return "Raise budget (+$2)", { extraBudgetUsd = 2.0 }
	elseif kind == "concurrencyCap" then
		local limit = math.max(max_concurrent or 0, tonumber(reason.limit) or 0)
		if limit >= 12 then
			return "At max (12 workers)", nil
		elseif limit == 11 then
			return "Allow +1 worker", { extraConcurrency = 1 }
		end
		return "Allow +2 workers", { extraConcurrency = 2 }
	elseif kind == "depthLimit" then
		if math.max(max_depth or 0, tonumber(reason.maxDepth) or 0) >= 3 then
			return "At max depth (3)", nil
		end
		return "Allow deeper nesting", { extraDepth = 1 }
	end
	return "Continue", {}
end

local function format_usd(usage: any): string?
	if type(usage) ~= "table" then
		return nil
	end
	local usd = usage.total_usd or usage.usd
	if type(usd) ~= "number" or usd <= 0 then
		return nil
	end
	if usd < 0.01 then
		return "<$0.01"
	end
	return string.format("$%.2f", usd)
end

local function clean_model_name(model: string?, harness: string?): string?
	if type(model) ~= "string" or model == "" then
		return nil
	end
	if type(harness) == "string" and harness ~= "" then
		local prefix = harness .. "/"
		if string.sub(model, 1, #prefix) == prefix then
			return string.sub(model, #prefix + 1)
		end
	end
	local slash = string.find(model, "/", 1, true)
	if slash and slash < #model then
		return string.sub(model, slash + 1)
	end
	return model
end

local function children_index(parent_id: string, now: any): ({ any }, { [string]: any })
	local list = if type(now) == "table" and type(now.children) == "table" and type(now.children[parent_id]) == "table"
		then now.children[parent_id]
		else {}
	local by_id: { [string]: any } = {}
	for _, c in list do
		if type(c) == "table" and type(c.id) == "string" and c.id ~= "" then
			by_id[c.id] = c
		end
	end
	return list, by_id
end

type ApprovalVM = {
	child_id: string,
	title: string,
	kind: string,
	is_approval: boolean,
	req_id: string,
	prompt: string,
}

local function child_approvals(
	board: any,
	children_list: { any },
	child_by_id: { [string]: any },
	asks: { [string]: string },
	details: { [string]: any }
): { ApprovalVM }
	local out: { ApprovalVM } = {}
	local seen: { [string]: boolean } = {}

	local function consider(chat_id: string?, fallback_title: string?)
		if type(chat_id) ~= "string" or chat_id == "" or seen[chat_id] then
			return
		end
		seen[chat_id] = true
		local kind = asks[chat_id]
		if kind == "approval" or kind == "question" or kind == "input" then
			local child = child_by_id[chat_id]
			local title = if type(child) == "table" and type(child.title) == "string" and child.title ~= ""
				then child.title
				else (fallback_title or "Worker")
			local detail = details[chat_id]
			local req_id = if type(detail) == "table" and type(detail.request) == "string" then detail.request else ""
			local prompt = if type(detail) == "table" and type(detail.command) == "string" and detail.command ~= ""
				then detail.command
				elseif type(detail) == "table" and type(detail.detail) == "string" and detail.detail ~= ""
				then detail.detail
				else (title or "Worker requests confirmation")
			table.insert(out, {
				child_id = chat_id,
				title = title,
				kind = kind,
				is_approval = kind == "approval",
				req_id = req_id,
				prompt = prompt,
			})
		end
	end

	-- Check all task worker & reviewer chats first so mission task approvals are never missed.
	if type(board) == "table" and type(board.tasks) == "table" then
		for _, tk in board.tasks do
			if type(tk) == "table" then
				consider(tk.workerChatId, tk.title or tk.id)
				consider(tk.reviewerChatId, if tk.title then `Reviewer · {tk.title}` else "Reviewer")
			end
		end
	end

	-- Also include any direct child chats of this Navigator.
	for _, child in children_list do
		if type(child) == "table" then
			consider(child.id, child.title)
		end
	end

	return out
end

local function crew_chat_ids(parent_id: string, board: any, children_list: { any }): { string }
	local ids = { parent_id }
	local seen: { [string]: boolean } = { [parent_id] = true }
	if type(board) == "table" and type(board.tasks) == "table" then
		for _, tk in board.tasks do
			if type(tk) == "table" then
				for _, cid in { tk.workerChatId, tk.reviewerChatId } do
					if type(cid) == "string" and cid ~= "" and not seen[cid] and #ids < splits.MAX then
						seen[cid] = true
						table.insert(ids, cid)
					end
				end
			end
		end
	end
	for _, c in children_list do
		if type(c) == "table" and type(c.id) == "string" and not seen[c.id] and #ids < splits.MAX then
			seen[c.id] = true
			table.insert(ids, c.id)
		end
	end
	return ids
end

type TaskVM = {
	id: string,
	title: string,
	shelf: "working" | "planned" | "completed",
	mark: string?,
	meta: string,
	status_ui: "working" | "done" | "approval" | "failed" | "planned" | "badge",
	badge_label: string,
	badge_tone: string,
	ask_highlight: boolean,
	is_failed: boolean,
	is_cancelled: boolean,
	is_planned: boolean,
	is_terminal: boolean,
	has_diff: boolean,
	diff_added: number,
	diff_removed: number,
	waiting_text: string,
	has_review: boolean,
	review_approved: boolean,
	review_harness: string,
	last_error: string,
	chat_id: string?,
	branch: string?,
	can_land: boolean,
	can_restore: boolean,
}

local function build_task_vm(
	tk: any,
	idx: number,
	child_by_id: { [string]: any },
	asks: { [string]: string },
	title_by_id: { [string]: string }
): TaskVM
	local tid = if type(tk.id) == "string" and tk.id ~= "" then tk.id else `task-{idx}`
	local title = if type(tk.title) == "string" and tk.title ~= "" then tk.title else tid
	local worker_id = if type(tk.workerChatId) == "string" and tk.workerChatId ~= "" then tk.workerChatId else nil
	local reviewer_id = if type(tk.reviewerChatId) == "string" and tk.reviewerChatId ~= "" then tk.reviewerChatId else nil
	local chat_id = worker_id or reviewer_id
	local live_child = if chat_id then child_by_id[chat_id] else nil
	local live_ask = (if worker_id then asks[worker_id] else nil)
		or (if reviewer_id then asks[reviewer_id] else nil)

	local label, tone = status_meta(tk.status)
	local ask_highlight = false
	local is_failed = tk.status == "failed"
	local is_cancelled = tk.status == "cancelled"
	local is_planned = (tk.status == "planned" or tk.status == nil) and live_ask == nil
	local is_terminal = tk.status == "landed" or tk.status == "failed" or tk.status == "cancelled"

	local status_ui: "working" | "done" | "approval" | "failed" | "planned" | "badge" = "badge"
	if live_ask == "approval" then
		label, tone = "Needs approval", "warning"
		ask_highlight = true
		status_ui = "approval"
	elseif live_ask == "question" or live_ask == "input" then
		label, tone = "Question", "warning"
		ask_highlight = true
		status_ui = "approval"
	elseif tk.status == "running" and type(live_child) == "table" and live_child.status == "failed" then
		label, tone = "Failed", "danger"
		is_failed = true
		status_ui = "failed"
	elseif tk.status == "failed" then
		status_ui = "failed"
	elseif tk.status == "running" or tk.status == "reviewing" or tk.status == "landing" then
		status_ui = "working"
	elseif tk.status == "landed" then
		status_ui = "done"
	elseif is_planned then
		status_ui = "planned"
	end

	local shelf: "working" | "planned" | "completed" = if is_terminal
		then "completed"
		elseif is_planned then "planned"
		else "working"

	local harness_raw: string? = if type(tk.harness) == "string" and tk.harness ~= ""
		then tk.harness
		elseif type(live_child) == "table" and type(live_child.harness_name) == "string" and live_child.harness_name ~= ""
		then live_child.harness_name
		elseif type(live_child) == "table" and type(live_child.harness) == "string" and live_child.harness ~= ""
		then live_child.harness
		else nil
	local mark = harness_to_mark(harness_raw)

	local meta_parts: { string } = {}
	local role_display = if type(tk.roleName) == "string" and tk.roleName ~= ""
		then tk.roleName
		elseif type(tk.role) == "string" and tk.role ~= ""
		then tk.role
		else nil
	if role_display then
		table.insert(meta_parts, role_display)
	end
	local model_label = clean_model_name(
		if type(tk.model) == "string" and tk.model ~= ""
			then tk.model
			elseif type(live_child) == "table" then live_child.model
			else nil,
		harness_raw
	)
	if model_label then
		table.insert(meta_parts, model_label)
	elseif harness_raw and not mark then
		table.insert(meta_parts, harness_raw)
	end
	if type(tk.branch) == "string" and tk.branch ~= "" then
		table.insert(meta_parts, tk.branch)
	elseif tk.isolation == "cloud" then
		table.insert(meta_parts, "Cloud")
	elseif tk.isolation == "shared" then
		table.insert(meta_parts, "shared")
	elseif tk.isolation == "worktree" then
		table.insert(meta_parts, "worktree")
	elseif tk.isolation == "remote" then
		table.insert(meta_parts, "remote")
	end
	if tk.worktreeHibernated == true then
		table.insert(meta_parts, "hibernated")
	end

	local status_landable = tk.status == "reviewing"
		or tk.status == "fixRequested"
		or tk.status == "awaitingInput"
	local has_isolated_target = tk.isolation == "worktree"
		or tk.isolation == "cloud"
		or tk.isolation == "remote"
		or (type(tk.branch) == "string" and tk.branch ~= "")
	local has_shared_target = tk.isolation == "shared" and worker_id ~= nil
	local can_land = status_landable and (has_isolated_target or has_shared_target)
	local can_restore = tk.worktreeHibernated == true and type(tk.worktreePath) == "string" and tk.worktreePath ~= ""

	local waiting_text = ""
	if is_planned and type(tk.dependsOn) == "table" and #tk.dependsOn > 0 then
		local dep_names: { string } = {}
		for _, dep_id in tk.dependsOn do
			if type(dep_id) == "string" and dep_id ~= "" then
				table.insert(dep_names, title_by_id[dep_id] or dep_id)
			end
		end
		if #dep_names > 0 then
			waiting_text = `Waiting on: {table.concat(dep_names, ", ")}`
		end
	end

	local has_review = type(tk.review) == "table"
	local review_approved = has_review and tk.review.verdict == "approved"
	local review_harness = if has_review and type(tk.review.harness) == "string" then tk.review.harness else ""
	local last_error = if type(tk.lastError) == "string" then tk.lastError else ""
	local has_diff = type(tk.diffAdded) == "number" or type(tk.diffRemoved) == "number"

	return {
		id = tid,
		title = title,
		shelf = shelf,
		mark = mark,
		meta = table.concat(meta_parts, " · "),
		status_ui = status_ui,
		badge_label = label,
		badge_tone = tone,
		ask_highlight = ask_highlight,
		is_failed = is_failed,
		is_cancelled = is_cancelled,
		is_planned = is_planned,
		is_terminal = is_terminal,
		has_diff = has_diff,
		diff_added = if type(tk.diffAdded) == "number" then tk.diffAdded else 0,
		diff_removed = if type(tk.diffRemoved) == "number" then tk.diffRemoved else 0,
		waiting_text = waiting_text,
		has_review = has_review,
		review_approved = review_approved,
		review_harness = review_harness,
		last_error = last_error,
		chat_id = chat_id,
		branch = if type(tk.branch) == "string" and tk.branch ~= "" then tk.branch else nil,
		can_land = can_land,
		can_restore = can_restore,
	}
end

local function save_navigator_config(cid: string, next_nav: { [string]: any }, err_title: string)
	local p: Promise<any>? = navigator.set_chat_navigator(cid, "navigator", next_nav)
	if p and p.after then
		p:after(function() end, function(err: any)
			toast.show {
				title = err_title,
				body = err_message(err),
				tone = "danger",
			}
		end)
	end
end

local function count_pill(count_fn: () -> number, hue: string, dot_kind: ds.StatusKind?): Node
	return ui.row {
		shrink = 0,
		relative = true,
		h = 16,
		px = "$space.1",
		gap = "$space.1",
		items = "center",
		rounded = "$radius.full",
		ui.div {
			absolute = true,
			left = 0,
			right = 0,
			top = 0,
			bottom = 0,
			rounded = "$radius.full",
			bg = hue,
			opacity = 0.1,
			pointer_events = "none",
		},
		if dot_kind
			then ds.StatusDot { kind = dot_kind, size = 5 }
			else ui.div { w = 5, h = 5, shrink = 0, rounded = "$radius.full", bg = hue, opacity = 0.75 },
		ui.text {
			function(): string
				local c = count_fn()
				return if c > 99 then "99+" else tostring(c)
			end,
			literal = true,
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
			color = hue,
			tabular = true,
		},
	}
end

local function shelf_header(props: {
	id: string?,
	title: string,
	open: State<boolean>,
	touched: State<boolean>?,
	count: () -> number,
	hue: string,
	dot_kind: ds.StatusKind?,
}): Node
	return ui.row {
		id = props.id,
		w_full = true,
		h = 26,
		px = "$space.2",
		gap = "$space.1",
		items = "center",
		rounded = "$radius.md",
		color = "$text.tertiary",
		cursor = "pointer",
		role = "button",
		expanded = function(): boolean
			return props.open:get()
		end,
		hover = { bg = "$hover", color = "$text.secondary" },
		active = { bg = "$pressed" },
		on_click = function()
			if props.touched then
				props.touched:set(true)
			end
			props.open:set(not props.open:peek())
		end,
		ui.div {
			shrink = 0,
			w = 12,
			h = 12,
			items = "center",
			justify = "center",
			ds.Icon {
				name = function()
					return if props.open:get() then "alt-arrow-down" else "alt-arrow-right"
				end :: any,
				size = 11,
			},
		},
		ds.FadeText {
			props.title,
			grow = 1,
			text_size = "$font.size.xs",
			weight = "$font.weight.medium",
		},
		count_pill(props.count, props.hue, props.dot_kind),
	}
end

local function approval_card(
	parent_id: string,
	first: ApprovalVM,
	now: State<any>,
	sending_map: State<{ [string]: boolean }>
): Node
	local child_id = first.child_id
	local function cur(): ApprovalVM
		return (now:get() or first) :: ApprovalVM
	end
	local function peek_cur(): ApprovalVM
		return (now:peek() or first) :: ApprovalVM
	end
	local function is_sending(): boolean
		return sending_map:get()[child_id] == true
	end
	local function respond(decision: string)
		local item = peek_cur()
		if item.req_id == "" then
			toast.show {
				title = "Approval unavailable",
				body = "Missing approval request ID — open the worker chat to respond.",
				tone = "warning",
			}
			return
		end
		sending_map:set_key({ child_id }, true)
		local p: Promise<any>? = chat.respond_child(item.child_id, item.req_id, decision)
		if p and p.after then
			p:after(function()
				sending_map:set_key({ child_id }, ui.null)
			end, function(err: any)
				sending_map:set_key({ child_id }, ui.null)
				toast.show {
					title = "Could not send response",
					body = err_message(err),
					tone = "danger",
				}
			end)
		else
			sending_map:set_key({ child_id }, ui.null)
		end
	end

	return ui.column {
		id = `mission-approval-{child_id}`,
		w_full = true,
		min_w = 0,
		gap = "$space.2",
		p = "$space.3",
		rounded = "$radius.lg",
		bg = "$zeron.tone.warning.wash",
		border = 1,
		border_color = "$zeron.tone.warning.edge",
		ui.row {
			w_full = true,
			min_w = 0,
			justify = "between",
			items = "center",
			gap = "$space.2",
			ds.Badge {
				function(): string
					return if cur().is_approval then "Needs approval" else "Question"
				end,
				tone = "warning",
				size = "sm",
			},
			ds.FadeText {
				function(): string
					return cur().title
				end,
				shrink = 1,
				min_w = 0,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		},
		ui.text {
			function(): string
				return cur().prompt
			end,
			literal = true,
			w_full = true,
			min_w = 0,
			wrap = true,
			text_size = "$font.size.sm",
			color = "$text.primary",
		},
		ui.show(
			function(): boolean
				return cur().is_approval
			end,
			function(): Node
				return ui.row {
					w_full = true,
					gap = "$space.2",
					ds.Button {
						tone = "primary",
						size = "sm",
						grow = 1,
						disabled = function(): boolean
							return is_sending() or cur().req_id == ""
						end,
						on_click = function()
							respond("once")
						end,
						"Allow once",
					},
					ds.Button {
						tone = "ghost",
						size = "sm",
						disabled = function(): boolean
							return is_sending() or cur().req_id == ""
						end,
						on_click = function()
							respond("deny")
						end,
						"Deny",
					},
				}
			end,
			function(): Node
				return ds.Button {
					tone = "secondary",
					size = "sm",
					w_full = true,
					on_click = function()
						local item = peek_cur()
						lanes.open(parent_id, { kind = "side_chat", id = item.child_id, title = item.title })
					end,
					"Open worker to answer",
				}
			end
		),
	}
end

local function task_row(parent_id: string, first: TaskVM, now: State<any>, busy_map: State<{ [string]: boolean }>): Node
	local tid = first.id
	local hovered = ui.use_state(false)
	local function cur(): TaskVM
		return (now:get() or first) :: TaskVM
	end
	local function peek_cur(): TaskVM
		return (now:peek() or first) :: TaskVM
	end
	local function is_busy(): boolean
		return busy_map:get()[tid] == true
	end
	local function open_task_chat()
		local vm = peek_cur()
		if vm.chat_id then
			lanes.open(parent_id, { kind = "side_chat", id = vm.chat_id, title = vm.title })
		end
	end
	local function discard_task()
		busy_map:set_key({ tid }, true)
		local p: Promise<any>? = navigator.discard_task(parent_id, tid, "Cancelled from Mission Board")
		if p and p.after then
			p:after(function()
				busy_map:set_key({ tid }, ui.null)
			end, function(err: any)
				busy_map:set_key({ tid }, ui.null)
				toast.show {
					title = "Could not cancel task",
					body = err_message(err),
					tone = "danger",
				}
			end)
		else
			busy_map:set_key({ tid }, ui.null)
		end
	end
	local function land_task()
		local vm = peek_cur()
		busy_map:set_key({ tid }, true)
		local p: Promise<any>? = navigator.land_task(parent_id, tid)
		if p and p.after then
			p:after(function(res: any)
				busy_map:set_key({ tid }, ui.null)
				if type(res) == "table" and res.status == "conflict" then
					toast.show {
						title = "Merge conflict",
						body = "Target checkout kept clean — ask Navigator to spawn an Integrator.",
						tone = "warning",
					}
				else
					toast.show { title = "Task landed", body = vm.title, tone = "success" }
				end
			end, function(err: any)
				busy_map:set_key({ tid }, ui.null)
				toast.show { title = "Could not land task", body = err_message(err), tone = "danger" }
			end)
		else
			busy_map:set_key({ tid }, ui.null)
		end
	end
	local function restore_worktree()
		local vm = peek_cur()
		busy_map:set_key({ tid }, true)
		local p: Promise<any>? = navigator.restore_worktree(parent_id, tid)
		if p and p.after then
			p:after(function()
				busy_map:set_key({ tid }, ui.null)
				toast.show { title = "Worktree restored", body = vm.branch or tid, tone = "success" }
			end, function(err: any)
				busy_map:set_key({ tid }, ui.null)
				toast.show { title = "Restore failed", body = err_message(err), tone = "danger" }
			end)
		else
			busy_map:set_key({ tid }, ui.null)
		end
	end

	return ui.div {
		id = `mission-task-{tid}`,
		w_full = true,
		min_w = 0,
		relative = true,
		rounded = "$radius.lg",
		overflow = "hidden",
		bg = function(): string
			local vm = cur()
			if vm.ask_highlight then
				return "$zeron.tone.warning.wash"
			elseif vm.is_failed then
				return "$zeron.tone.danger.wash"
			end
			return "#00000000"
		end,
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		on_hover = function(inside: boolean)
			hovered:set(inside)
		end,
		-- Subtle left accent bar ONLY for Needs approval / Question / Failed
		ui.show(function(): boolean
			local vm = cur()
			return vm.ask_highlight or vm.is_failed
		end, function(): Node
			return ui.div {
				absolute = true,
				left = 0,
				top = 4,
				bottom = 4,
				w = 2,
				rounded = "$radius.full",
				pointer_events = "none",
				bg = function(): string
					return if cur().ask_highlight then "$warning" else "$danger"
				end,
			}
		end),
		ui.column {
			w_full = true,
			min_w = 0,
			px = "$space.2",
			py = "$space.1",
			gap = "$space.1",
			-- Prefer the worker lane when the task has both chats.
			ui.row {
				w_full = true,
				min_w = 0,
				gap = "$space.2",
				items = "start",
				cursor = function(): Cursor
					return if cur().chat_id then "pointer" else "default"
				end,
				on_click = open_task_chat,
				-- Left: bare 14px provider ds.Mark or subtle muted dot when unassigned
				ui.div {
					w = 18,
					h = 18,
					shrink = 0,
					items = "center",
					justify = "center",
					color = "$text.secondary",
					opacity = function(): number
						local vm = cur()
						return if vm.is_terminal and not vm.is_failed then 0.55 else 0.92
					end,
					ui.presence(function(): string
						return cur().mark or ""
					end, function(mark_name: string): Node
						if mark_name == "" then
							return ui.div { w = 5, h = 5, rounded = "$radius.full", bg = "$text.disabled" }
						end
						return ds.Mark { name = mark_name :: any, size = 14, bare = true }
					end),
				},
				-- Center + Right content
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					-- Primary line: FadeText title + right-aligned diff stat + status indicator
					ui.row {
						w_full = true,
						min_w = 0,
						items = "center",
						gap = "$space.2",
						ds.FadeText {
							function(): string
								return cur().title
							end,
							grow = 1,
							text_size = "$font.size.sm",
							weight = "$font.weight.medium",
							color = function(): string
								return if cur().is_cancelled then "$text.tertiary" else "$text.primary"
							end,
						},
						ui.row {
							shrink = 0,
							-- Center the xs hit target without changing the line height on hover.
							h = 18,
							items = "center",
							gap = "$space.1",
							ui.show(function(): boolean
								return cur().has_diff
							end, function(): Node
								return ui.row {
									shrink = 0,
									gap = "$zeron.space.tight",
									items = "center",
									ui.text {
										function(): string
											return `+{cur().diff_added}`
										end,
										literal = true,
										font = "$font.mono",
										text_size = "$font.size.xs",
										tabular = true,
										color = "$success",
									},
									ui.text {
										function(): string
											return `−{cur().diff_removed}`
										end,
										literal = true,
										font = "$font.mono",
										text_size = "$font.size.xs",
										tabular = true,
										color = "$danger",
									},
								}
							end),
							ui.presence(function(): string
								local vm = cur()
								return `{vm.status_ui}:{vm.badge_label}:{vm.badge_tone}`
							end, function(): Node
								local vm = peek_cur()
								if vm.status_ui == "working" then
									return ui.div {
										shrink = 0,
										w = 16,
										h = 16,
										items = "center",
										justify = "center",
										tooltip = vm.badge_label,
										ds.StatusIcon { kind = "working", size = 14 },
									}
								elseif vm.status_ui == "done" then
									return ui.div {
										shrink = 0,
										w = 16,
										h = 16,
										items = "center",
										justify = "center",
										tooltip = vm.badge_label,
										ds.StatusIcon { kind = "done", size = 14 },
									}
								elseif vm.status_ui == "approval" then
									return ds.Badge { vm.badge_label, tone = "warning", size = "sm" }
								elseif vm.status_ui == "failed" then
									return ui.row {
										shrink = 0,
										items = "center",
										gap = "$zeron.space.hair",
										ds.StatusIcon { kind = "failed", size = 13 },
										ds.Badge { vm.badge_label, tone = "danger", size = "sm" },
									}
								elseif vm.status_ui == "planned" then
									return ui.div {}
								end
								return ds.Badge { vm.badge_label, tone = vm.badge_tone :: any, size = "sm" }
							end),
							ui.show(function(): boolean
								local vm = cur()
								return not vm.is_terminal and (vm.is_planned or hovered:get())
							end, function(): Node
								return ds.Button {
									tone = "ghost",
									size = "xs",
									icon = true,
									tooltip = "Cancel task",
									label = "Cancel",
									disabled = is_busy,
									on_click = discard_task,
									ds.Icon { name = "close", size = 12 },
								}
							end),
						},
					},
					-- Secondary detail line: {role_display} · {model} · {branch_or_isolation}
					ui.show(function(): boolean
						return cur().meta ~= ""
					end, function(): Node
						return ds.FadeText {
							function(): string
								return cur().meta
							end,
							w_full = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						}
					end),
					-- Planned dependency names
					ui.show(function(): boolean
						return cur().waiting_text ~= ""
					end, function(): Node
						return ui.text {
							function(): string
								return cur().waiting_text
							end,
							literal = true,
							w_full = true,
							min_w = 0,
							wrap = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						}
					end),
					-- Reviewer verdict line
					ui.show(function(): boolean
						return cur().has_review
					end, function(): Node
						return ui.row {
							w_full = true,
							min_w = 0,
							items = "center",
							gap = "$space.2",
							pt = "$zeron.space.hair",
							ui.presence(function(): string
								return if cur().review_approved then "approved" else "changes"
							end, function(verdict: string): Node
								local approved = verdict == "approved"
								return ds.Badge {
									if approved then "Reviewer approved" else "Changes requested",
									tone = if approved then "success" else "warning",
									size = "sm",
								}
							end),
							ui.show(function(): boolean
								return cur().review_harness ~= ""
							end, function(): Node
								return ui.text {
									function(): string
										return cur().review_harness
									end,
									literal = true,
									text_size = "$font.size.xs",
									color = "$text.tertiary",
									truncate = true,
								}
							end),
						}
					end),
					-- Error line when lastError is set
					ui.show(function(): boolean
						return cur().last_error ~= ""
					end, function(): Node
						return ui.text {
							function(): string
								return cur().last_error
							end,
							literal = true,
							w_full = true,
							min_w = 0,
							wrap = true,
							text_size = "$font.size.xs",
							color = "$danger",
						}
					end),
				},
			},
			-- Contextual action row outside the clickable task title.
			ui.show(function(): boolean
				local vm = cur()
				return vm.can_land or vm.can_restore
			end, function(): Node
				return ui.row {
					w_full = true,
					pl = ui.raw(26, "align contextual actions with the task title column"),
					gap = "$space.1",
					flex_wrap = true,
					ui.show(function(): boolean
						return cur().can_land
					end, function(): Node
						return ds.Button {
							tone = "secondary",
							size = "xs",
							disabled = is_busy,
							on_click = land_task,
							"Land",
						}
					end),
					ui.show(function(): boolean
						return cur().can_restore
					end, function(): Node
						return ds.Button {
							tone = "ghost",
							size = "xs",
							disabled = is_busy,
							on_click = restore_worktree,
							"Restore worktree",
						}
					end),
				}
			end),
		},
	}
end

-- Keep each separator with its label when the policy strip wraps.
local function policy_detail(props: { id: string?, text: string, dot: string?, tooltip: string? }): Node
	return ui.row {
		id = props.id,
		shrink = 0,
		items = "center",
		gap = "$space.1",
		tooltip = props.tooltip,
		ui.div {
			w = 4,
			h = 4,
			rounded = "$radius.full",
			bg = props.dot or "$text.tertiary",
			opacity = if props.dot then 0.8 else 0.5,
		},
		ui.text {
			props.text,
			literal = true,
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
	}
end

local function mission_goal(goal: string): Node
	local function text(value: string, collapsed: boolean): Node
		return ui.text {
			id = "mission-board-goal",
			value,
			literal = true,
			w_full = true,
			min_w = 0,
			wrap = true,
			lines = if collapsed then 2 else nil,
			truncate = collapsed,
			line_height = 18,
			text_size = "$font.size.xs",
			color = "$text.secondary",
		}
	end

	-- Cut at a word boundary on wide panels, and let ZGX clamp narrower previews.
	local cut = utf8.offset(goal, 116)
	if not cut or cut > #goal then
		return text(goal, false)
	end
	local prefix = string.sub(goal, 1, cut - 1)
	if string.find(goal, "^%S", cut) then
		prefix = string.match(prefix, "^(.*%S)%s") or prefix
	end
	local preview = string.gsub(prefix, "%s+", " ") .. "…"
	local expanded = ui.use_state(false)
	local function toggle_label(): string
		return if expanded:get() then "Show less" else "Show more"
	end
	return ui.button {
		w_full = true,
		min_w = 0,
		p = 0,
		items = "start",
		gap = "$space.1",
		rounded = "$radius.sm",
		cursor = "pointer",
		bg = "#00000000",
		color = "$text.tertiary",
		hover = { color = "$text.primary" },
		active = { color = "$text.primary" },
		focus = control.ring,
		label = toggle_label,
		tooltip = ds.Tooltip { toggle_label },
		expanded = expanded,
		on_click = function()
			expanded:set(not expanded:peek())
		end,
		ui.div {
			grow = 1,
			basis = 0,
			min_w = 0,
			ui.show(expanded, text(goal, false), text(preview, true)),
		},
		ui.div {
			h = 18,
			shrink = 0,
			justify = "center",
			ds.Icon {
				name = function()
					return if expanded:get() then "alt-arrow-up" else "alt-arrow-down"
				end,
				size = 11,
			},
		},
	}
end

type BoardSnapshot = {
	s: chat.Session,
	nav: any,
	preset_id: string,
	preset_label: string,
	avatar_id: string,
	avatar_src: string,
	name: string,
	palette: navigator.NavigatorPalette,
	eff_threads: number?,
	crew_default_policy: string,
	has_access_override: boolean,
	eff_policy: string,
	eff_reviewer: boolean,
	access_badge_label: string,
	write_policy: string,
	write_unlocked: boolean,
	is_paused: boolean,
	pause_reason: any,
	action_label: string?,
	continue_opts: { [string]: any }?,
	goal: string,
	wave: number?,
	cost: string?,
	active_count: number,
	total_tasks: number,
	needs_count: number,
	approvals: { ApprovalVM },
	working_tasks: { TaskVM },
	planned_tasks: { TaskVM },
	completed_tasks: { TaskVM },
	crew_ids: { string },
}

local ChatMissionView = ui.component(function(props: { cid: string }): Node
	local cid = props.cid
	local busy_map = ui.use_state({} :: { [string]: boolean })
	local sending_map = ui.use_state({} :: { [string]: boolean })
	local continuing = ui.use_state(false)
	local picking_avatar = ui.use_state(false)
	local editing_identity = ui.use_state(false)
	local hovering_avatar = ui.use_state(false)
	local picking_access = ui.use_state(false)
	local picking_crew = ui.use_state(false)
	local open_needs = ui.use_state(true)
	local open_working = ui.use_state(true)
	local open_planned = ui.use_state(true)
	local open_completed = ui.use_state(false)
	local completed_touched = ui.use_state(false)

	local snapshot = ui.computed(function(): BoardSnapshot
		local current = chat.session:get()
		local s: chat.Session = if current and current.id == cid then current else { id = cid, state = "idle" }
		local nav = s.navigator
		local avatar = navigator.avatar_for(type(nav) == "table" and nav.avatar or nil, cid)
		local board = s.mission
		local nav_settings = navigator.settings:get()
		local preset_id = if type(nav) == "table" and type(nav.crewPresetId) == "string" and nav.crewPresetId ~= ""
			then nav.crewPresetId
			else (nav_settings and nav_settings.defaultCrewPresetId) or "auto-crew"
		local preset = navigator.preset_by_id(preset_id)
		local preset_label = navigator.preset_name(preset_id)
		local now = sessions.now:get()
		local asks = child_asks:get() or {}
		local details = child_ask_details:get() or {}
		local children_list, child_by_id = children_index(cid, now)
		local approvals = child_approvals(board, children_list, child_by_id, asks, details)
		local raw_tasks = if type(board) == "table" and type(board.tasks) == "table" then board.tasks else {}
		local crew_ids = crew_chat_ids(cid, board, children_list)
		local cost = format_usd(s.api_usage)

		local eff_threads: number? = if type(nav) == "table" and type(nav.maxConcurrentWorkers) == "number" and nav.maxConcurrentWorkers > 0
			then nav.maxConcurrentWorkers
			elseif preset and type(preset.maxConcurrentWorkers) == "number" and preset.maxConcurrentWorkers > 0
			then preset.maxConcurrentWorkers
			elseif nav_settings and type(nav_settings.maxConcurrentWorkers) == "number" and nav_settings.maxConcurrentWorkers > 0
			then nav_settings.maxConcurrentWorkers
			else nil

		local crew_default_policy = if preset and type(preset.workerAccess) == "string" and preset.workerAccess ~= ""
			then preset.workerAccess
			elseif nav_settings and type(nav_settings.defaultWorkerAccess) == "string" and nav_settings.defaultWorkerAccess ~= ""
			then nav_settings.defaultWorkerAccess
			else "inherit"
		local has_access_override = type(nav) == "table" and type(nav.workerAccess) == "string" and nav.workerAccess ~= ""
		local eff_policy = navigator.effective_worker_access_policy(nav, preset)
		local eff_reviewer = navigator.effective_require_reviewer(nav, preset)
		local access_badge_label = if eff_policy == "inherit"
			then navigator.resolve_worker_access_label("inherit", s.access)
			else `Workers: {navigator.access_label(eff_policy)}`

		local is_paused = type(board) == "table" and board.status == "pausedGuardrail"
		local pause_reason = if is_paused then board.pauseReason else nil
		local retry_task_id = if type(pause_reason) == "table" and pause_reason.kind == "retryLimit"
			then pause_reason.taskId else nil
		local task_max_attempts: number? = nil
		local title_by_id: { [string]: string } = {}
		local active_count = 0
		local live_children_active = 0
		for _, c in children_list do
			if type(c) == "table" and (c.status == "working" or c.status == "connecting" or c.status == "input" or c.status == "approval") then
				live_children_active += 1
			end
		end
		for _, tk in raw_tasks do
			if type(tk) == "table" then
				if type(tk.id) == "string" and tk.id ~= "" then
					title_by_id[tk.id] = if type(tk.title) == "string" and tk.title ~= "" then tk.title else tk.id
					if tk.id == retry_task_id and type(tk.maxAttempts) == "number" and tk.maxAttempts > 0 then
						task_max_attempts = tk.maxAttempts
					end
				end
				local w_ask = if type(tk.workerChatId) == "string" then asks[tk.workerChatId] else nil
				if tk.status == "running" or tk.status == "reviewing" or tk.status == "awaitingInput" or tk.status == "landing" or w_ask ~= nil then
					active_count += 1
				end
			end
		end

		local working_tasks: { TaskVM } = {}
		local planned_tasks: { TaskVM } = {}
		local completed_tasks: { TaskVM } = {}
		for idx, tk in raw_tasks do
			if type(tk) == "table" then
				local vm = build_task_vm(tk, idx, child_by_id, asks, title_by_id)
				if vm.shelf == "working" then
					table.insert(working_tasks, vm)
				elseif vm.shelf == "planned" then
					table.insert(planned_tasks, vm)
				else
					table.insert(completed_tasks, vm)
				end
			end
		end

		local write_policy = navigator.effective_write_policy(nav)
		local write_unlocked = navigator.is_quiescent_writable(nav, board, math.max(active_count, live_children_active))
		local action_label, continue_opts
		if is_paused then
			local cfg = if type(nav) == "table" then nav else {}
			action_label, continue_opts = guardrail_action(
				pause_reason,
				task_max_attempts or cfg.maxRetriesPerTask or (nav_settings and nav_settings.maxRetriesPerTask),
				eff_threads,
				cfg.maxDepth or (preset and preset.maxDepth) or (nav_settings and nav_settings.maxDepth)
			)
		end
		local goal = if type(board) == "table" and type(board.goal) == "string" then board.goal else ""
		local wave = if type(board) == "table" and type(board.wave) == "number" then board.wave else nil

		return {
			s = s,
			nav = nav,
			preset_id = preset_id,
			preset_label = preset_label,
			avatar_id = avatar.id,
			avatar_src = avatar.src,
			name = navigator.chat_name(s, nav),
			palette = navigator.chat_palette(s, nav),
			eff_threads = eff_threads,
			crew_default_policy = crew_default_policy,
			has_access_override = has_access_override,
			eff_policy = eff_policy,
			eff_reviewer = eff_reviewer,
			access_badge_label = access_badge_label,
			write_policy = write_policy,
			write_unlocked = write_unlocked,
			is_paused = is_paused,
			pause_reason = pause_reason,
			action_label = action_label,
			continue_opts = continue_opts,
			goal = goal,
			wave = wave,
			cost = cost,
			active_count = active_count,
			total_tasks = #raw_tasks,
			approvals = approvals,
			needs_count = (if is_paused then 1 else 0) + #approvals,
			working_tasks = working_tasks,
			planned_tasks = planned_tasks,
			completed_tasks = completed_tasks,
			crew_ids = crew_ids,
		}
	end)

	local function snap()
		return snapshot:get()
	end
	local function snap_peek()
		return snapshot:peek()
	end

	local approvals_list = ui.computed(function(): { ApprovalVM }
		return snapshot:get().approvals
	end)
	local working_list = ui.computed(function(): { TaskVM }
		return snapshot:get().working_tasks
	end)
	local planned_list = ui.computed(function(): { TaskVM }
		return snapshot:get().planned_tasks
	end)
	local completed_list = ui.computed(function(): { TaskVM }
		return snapshot:get().completed_tasks
	end)

	ui.effect(function()
		if not completed_touched:get() then
			local st = snap()
			open_completed:set(#st.working_tasks == 0 and #st.planned_tasks == 0 and st.needs_count == 0)
		end
	end)

	local function identity_editor(open: State<boolean>): Node
		local initial = snap_peek()
		local initial_name = navigator.normalize_name(if type(initial.nav) == "table" then initial.nav.name else nil)
		local initial_hue = navigator.chat_accent_hue(initial.s, initial.nav)
		local name = ui.use_state(initial_name or "")
		local hue = ui.use_state(initial_hue)
		local original = ui.use_state(initial_hue == nil)
		local saving = false
		return NavIdentity.Editor {
			avatar_id = function(): string return snap().avatar_id end,
			exclude_chat_id = cid,
			seed = cid,
			project_id = function(): string? return snap().s.project end,
			name = name,
			hue = hue,
			is_original = original,
			show_save = true,
			on_save = function()
				if saving then return end
				-- Only patch edited fields on the latest config. Other settings
				-- may have changed in a different window while this was open.
				local next_name = navigator.normalize_name(name:peek())
				local next_hue = if original:peek() then nil else hue:peek()
				if next_name == initial_name and next_hue == initial_hue then
					open:set(false)
					return
				end
				local patch: navigator.NavigatorIdentityPatch = {}
				if next_name ~= initial_name then
					patch.name = next_name
					patch.clear_name = next_name == nil
				end
				if next_hue ~= initial_hue then
					patch.accent_hue = next_hue
					patch.clear_accent_hue = next_hue == nil
				end
				saving = true
				local cur_nav = snap_peek().nav
				navigator.update_navigator_identity(cid, cur_nav, patch):after(function()
					open:set(false)
				end, function(err: any)
					saving = false
					toast.show {
						title = "Could not update Navigator name and color",
						body = err_message(err),
						tone = "danger",
					}
				end)
			end,
		}
	end

	local horizon_chrome = ui.state("horizon_chrome_active", false)
	local function accent(): string
		return ui.raw(snap().palette.color, "the Navigator's selected accent")
	end
	local identity_trigger = ui.button {
		id = "mission-navigator-identity",
		label = "Navigator name and color",
		tooltip = "Edit Navigator name and color",
		expanded = editing_identity,
		items = "center", justify = "start",
		min_w = 0, max_w = "100%",
		gap = "$space.1", p = 0,
		cursor = "pointer",
		rounded = "$radius.sm",
		color = "$text.primary",
		bg = "#00000000",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		on_click = function()
			editing_identity:toggle()
			picking_avatar:set(false)
			picking_crew:set(false)
			picking_access:set(false)
		end,
		ui.show(horizon_chrome, ui.div {
			w = 8, h = 8, shrink = 0,
			bg = accent, rounded = "$radius.full",
			border = 1, border_color = "$border.subtle",
		}),
		ds.FadeText {
			function(): string return snap().name end,
			shrink = 1,
			text_size = "$font.size.md",
			weight = "$font.weight.semibold",
		},
		ds.Icon { name = "pen", size = 12, color = "$text.tertiary" },
	}
	local identity_control = ui.popover(Menu.panel {
		id = "mission-navigator-identity-popover",
		label = "Navigator name and color",
		open = editing_identity,
		anchor = identity_trigger,
		placement = { side = "bottom", align = "center", offset = 6 },
		w = ui.raw(256, "keep both identity panels within a narrow Mission Board"),
		p = "$space.3",
		build = function(): Node return identity_editor(editing_identity) end,
	})

	local avatar_trigger = ui.button {
		id = "mission-navigator-logo",
		cursor = "pointer",
		shrink = 0,
		p = 0,
		rounded = "$radius.xl",
		bg = "#00000000",
		hover = { bg = "#00000000" },
		active = { bg = "#00000000" },
		border = 1,
		border_over = true,
		border_color = function(): string
			if snap().palette.is_custom then return accent() end
			return if picking_avatar:get() then "$accent" elseif hovering_avatar:get() then "$border" else "$border.subtle"
		end,
		label = "Change Navigator icon",
		tooltip = "Change Navigator icon",
		expanded = picking_avatar,
		on_hover = function(inside: boolean)
			hovering_avatar:set(inside)
		end,
		on_click = function()
			local next_open = not picking_avatar:peek()
			picking_avatar:set(next_open)
			if next_open then
				editing_identity:set(false)
				picking_access:set(false)
				picking_crew:set(false)
			end
		end,
		ui.presence(function(): string
			return snap().avatar_src
		end, function(src: string): Node
			return ui.image {
				src = src,
				w = 50,
				h = 50,
				fit = "cover",
				rounded = "$radius.xl",
				layer_shader = NavIdentity.PORTRAIT_TINT,
				layer_on = function(): boolean return snap().palette.is_custom end,
				layer_params = function(): { { number } } return NavIdentity.tint_params(snap().palette) end,
			}
		end),
	}

	local avatar_control = ui.div {
		shrink = 0,
		ui.popover(Menu.panel {
			id = "mission-avatar-popover",
			open = picking_avatar,
			anchor = avatar_trigger,
			placement = { side = "bottom", align = "start", offset = 6 },
			w = ui.raw(256, "four avatars per row or the name and color editor"),
			p = "$space.3",
			build = function(): Node
				local customize = ui.use_state(false)
				return ui.column {
					w_full = true,
					gap = "$space.2",
					ui.show(customize, function(): Node
						return ui.column {
							w_full = true, gap = "$space.2",
							ds.Button {
								size = "xs", tone = "ghost", self = "start",
								on_click = function() customize:set(false) end,
								ds.Icon { name = "alt-arrow-left", size = 12 },
								ui.text { "Navigator icon", literal = true },
							},
							identity_editor(picking_avatar),
						}
					end, function(): Node
						return ui.column {
							w_full = true, gap = "$space.2",
							ui.text {
								"Navigator icon",
								literal = true,
								text_size = "$font.size.xs",
								weight = "$font.weight.medium",
								color = "$text.tertiary",
							},
							AvatarPicker.Picker {
								value = function(): string return snap().avatar_id end,
								include_random = false,
								compact = true,
								columns = 4,
								on_select = function(id: string?)
									if not id then return end
									local cur_nav = snap_peek().nav
									local next_nav: { [string]: any } = if type(cur_nav) == "table" then table.clone(cur_nav) else {}
									next_nav.avatar = id
									picking_avatar:set(false)
									save_navigator_config(cid, next_nav, "Could not update Navigator icon")
								end,
							},
							Menu.Rule(),
							ds.Button {
								size = "xs", tone = "ghost", w_full = true,
								on_click = function() customize:set(true) end,
								ui.div { w = 8, h = 8, rounded = "$radius.full", bg = accent },
								ui.text { "Name & color", literal = true, grow = 1 },
								ds.Icon { name = "alt-arrow-right", size = 12 },
							},
						}
					end),
				}
			end,
		}),
	}

	local crew_trigger = ui.row {
		id = "mission-crew-switcher",
		cursor = "pointer",
		items = "center",
		gap = "$zeron.space.hair",
		w_full = true,
		min_w = 0,
		rounded = "$radius.sm",
		color = "$text.tertiary",
		hover = { color = "$text.secondary" },
		tooltip = "Switch Fleet preset",
		on_click = function()
			local next_open = not picking_crew:peek()
			picking_crew:set(next_open)
			if next_open then
				editing_identity:set(false)
				picking_avatar:set(false)
				picking_access:set(false)
			end
		end,
		ds.FadeText {
			function(): string
				return snap().preset_label
			end,
			shrink = 1,
			min_w = 0,
			text_size = "$font.size.xs",
		},
		ui.div {
			shrink = 0,
			ds.Icon { name = "alt-arrow-down", size = 10 },
		},
	}

	local crew_control = ui.div {
		w_full = true,
		min_w = 0,
		ui.popover(Menu.panel {
			id = "mission-crew-popover",
			open = picking_crew,
			anchor = crew_trigger,
			placement = { side = "bottom", align = "center", offset = 6 },
			w = ui.raw(236, "mission fleet switcher popover width"),
			build = function(): Node
				return ui.column {
					w_full = true,
					Menu.Group {
						heading = "Fleet preset",
						ui.each(navigator.presets, function(p: any): Node
							local pid = p.id
							return Menu.Row {
								label = p.name,
								checked = function(): boolean
									return snap().preset_id == pid
								end,
								on_click = function()
									local cur_nav = snap_peek().nav
									local next_nav: { [string]: any } = if type(cur_nav) == "table" then table.clone(cur_nav) else {}
									next_nav.crewPresetId = pid
									picking_crew:set(false)
									save_navigator_config(cid, next_nav, "Could not switch fleet preset")
								end,
							}
						end, {
							key = function(p: any): string
								return p.id
							end,
							w_full = true,
							gap = "$zeron.list.gap",
						}),
					},
					Menu.Rule {},
					Menu.Group {
						Menu.Row {
							icon = "tuning",
							label = "Configure fleets…",
							on_click = function()
								picking_crew:set(false)
								navigator.open_crew_settings(snap_peek().preset_id)
							end,
						},
					},
				}
			end,
		}),
	}

	local access_trigger = ui.button {
		id = "mission-worker-access",
		cursor = "pointer",
		max_w = "100%",
		min_w = 0,
		items = "center",
		gap = "$space.1",
		px = "$space.1",
		py = "$zeron.space.hair",
		rounded = "$radius.md",
		bg = "#00000000",
		color = "$text.secondary",
		hover = { bg = "$hover" },
		active = { bg = "$pressed" },
		focus = control.ring,
		expanded = picking_access,
		tooltip = ds.Tooltip {
			function(): string
				if snap().write_policy == "readOnly" then
					return "Navigator always delegates edits. Scouts and reviewers stay read-only. Click to adjust worker access."
				end
				return "Navigator delegates edits until all tasks land. Scouts and reviewers stay read-only. Click to adjust worker access."
			end,
		},
		on_click = function()
			local next_open = not picking_access:peek()
			picking_access:set(next_open)
			if next_open then
				editing_identity:set(false)
				picking_avatar:set(false)
				picking_crew:set(false)
			end
		end,
		ui.text {
			function(): string
				return snap().access_badge_label
			end,
			literal = true,
			min_w = 0,
			truncate = true,
			text_size = "$font.size.xs",
		},
		ds.Icon { name = "alt-arrow-down", size = 9 },
	}

	local access_control = ui.div {
		shrink = 0,
		max_w = "100%",
		ui.popover(Menu.panel {
			id = "mission-access-popover",
			open = picking_access,
			anchor = access_trigger,
			placement = { side = "bottom", align = "start", offset = 6 },
			w = ui.raw(252, "mission worker access picker width"),
			build = function(): Node
				local option_rows: { Node } = {}
				for i, opt in ACCESS_OPTIONS do
					local val = opt.value
					if i == 2 then
						table.insert(option_rows, Menu.Rule {})
					end
					table.insert(option_rows, Menu.Row {
						label = opt.label,
						trail = if val == ""
							then {
								ui.text {
									function(): string
										return navigator.access_label(snap().crew_default_policy)
									end,
									literal = true,
									shrink = 0,
									text_size = "$font.size.xs",
									color = "$text.tertiary",
								},
							}
							else nil,
						checked = function(): boolean
							local st = snap()
							if val == "" then
								return not st.has_access_override
							end
							return st.has_access_override and st.eff_policy == val
						end,
						on_click = function()
							local cur_nav = snap_peek().nav
							local next_nav: { [string]: any } = if type(cur_nav) == "table" then table.clone(cur_nav) else {}
							if val == "" then
								next_nav.workerAccess = nil
							else
								next_nav.workerAccess = val
							end
							picking_access:set(false)
							save_navigator_config(cid, next_nav, "Could not update worker access")
						end,
					})
				end
				return ui.column {
					w_full = true,
					Menu.Group {
						heading = "Worker access",
						table.unpack(option_rows),
					},
					Menu.Rule {},
					ui.div {
						w_full = true,
						px = "$space.3",
						py = "$space.2",
						ui.text {
							"Scouts & reviewers always remain read-only.",
							literal = true,
							w_full = true,
							min_w = 0,
							wrap = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
						},
					},
				}
			end,
		}),
	}

	return ui.column {
		w_full = true,
		h_full = true,
		min_w = 0,
		min_h = 0,
		-- Lean, de-duplicated fixed header (clean at 360px and 280px)
		ui.column {
			id = "mission-board-header",
			w_full = true,
			min_w = 0,
			shrink = 0,
			gap = "$space.2",
			px = "$space.3",
			py = function(): any
				return if horizon_chrome:get() then "$space.2" else "$space.3"
			end,
			-- Horizon has its own portrait in the top bar. Keep the name and
			-- accent editable here in both shells.
			ui.row {
				w_full = true,
				min_w = 0,
				items = "center",
				gap = "$space.2",
				ui.show(function(): boolean return not horizon_chrome:get() end, avatar_control),
				ui.column {
					grow = 1,
					min_w = 0,
					gap = "$zeron.space.hair",
					identity_control,
					ui.presence(function(): number? return snap().wave end, function(w: number): Node
						return ui.text {
							`Mission · Wave {w}`,
							literal = true,
							text_size = "$font.size.xs",
							color = "$text.secondary",
						}
					end),
					crew_control,
				},
				ds.Button {
					id = "mission-configure-crew",
					tone = "ghost",
					size = "xs",
					icon = true,
					shrink = 0,
					label = "Configure fleet",
					tooltip = "Configure fleet preset & guardrails",
					on_click = function()
						navigator.open_crew_settings(snap_peek().preset_id)
					end,
					ds.Icon { name = "tuning", size = 14 },
				},
			},
			-- Worker access and effective policy
			ui.row {
				w_full = true,
				min_w = 0,
				items = "center",
				gap_x = "$zeron.space.tight",
				gap_y = "$zeron.space.hair",
				flex_wrap = true,
				access_control,
				ui.presence(function(): number?
					return snap().eff_threads
				end, function(limit: number): Node
					return policy_detail { text = `Max {limit} threads` }
				end),
				ui.show(function(): boolean
					return snap().eff_reviewer
				end, policy_detail { text = "Reviewer gate", dot = "$success" }),
				ui.presence(function(): string?
					local st = snap()
					if st.write_unlocked then
						return "unlocked"
					elseif st.write_policy == "readOnly" then
						return "readOnly"
					end
					return nil
				end, function(phase: string): Node
					local unlocked = phase == "unlocked"
					return policy_detail {
						id = "mission-write-phase",
						text = if unlocked then "Direct write unlocked" else "Always read-only",
						dot = if unlocked then "$info" else nil,
						tooltip = if unlocked
							then "All tasks have landed and no workers are active. Navigator can edit directly within the current access limits."
							else "Navigator is set to read-only and delegates all writes to workers.",
					}
				end),
			},
		},
		ui.div { h = 1, w_full = true, shrink = 0, bg = "$border.subtle" },
		-- Keep the viewport mounted for this chat so task updates preserve its offset.
		ui.scroll {
			id = "mission-board-scroll",
			w_full = true,
			min_w = 0,
			grow = 1,
			min_h = 0,
			overscroll = "contain",
			fade = { 12, 12 },
			fade_overflow = true,
			ui.column {
				w_full = true,
				min_w = 0,
				px = "$space.2",
				py = "$space.2",
				gap = "$space.3",
				-- Preserve expansion across task updates, resetting only when the goal changes.
				ui.presence(function(): string?
					local goal = snap().goal
					return if goal ~= "" then goal else nil
				end, function(goal: string): Node
					return ui.div {
						w_full = true,
						min_w = 0,
						px = "$space.2",
						pt = "$space.1",
						mission_goal(goal),
					}
				end),
				-- Shelf 1: Needs you (Guardrail pause + live worker approvals & questions)
				ui.show(function(): boolean
					return snap().needs_count > 0
				end, ui.column {
					id = "mission-shelf-needs",
					w_full = true,
					min_w = 0,
					gap = "$space.1",
					shelf_header {
						id = "mission-shelf-needs-head",
						title = "Needs you",
						open = open_needs,
						count = function(): number
							return snap().needs_count
						end,
						hue = "$zeron.status.approval",
						dot_kind = "approval",
					},
					ui.show(open_needs, ui.column {
						w_full = true,
						min_w = 0,
						gap = "$space.2",
						px = "$space.1",
						-- Guardrail pause banner with reason-specific extension button
						ui.presence(function(): string
							local st = snap()
							if not st.is_paused then
								return ""
							end
							local r = st.pause_reason
							local kind = if type(r) == "table" and type(r.kind) == "string" then r.kind else "unknown"
							return `{kind}:{pause_label(r)}:{st.action_label}`
						end, function(sig: string): Node
							if sig == "" then
								return ui.div {}
							end
							local st = snap_peek()
							local continue_opts = st.continue_opts
							return ui.column {
								w_full = true,
								min_w = 0,
								gap = "$space.2",
								p = "$space.3",
								rounded = "$radius.lg",
								bg = "$zeron.tone.warning.wash",
								border = 1,
								border_color = "$zeron.tone.warning.edge",
								ds.Badge { "Guardrail pause", tone = "warning", size = "sm" },
								ui.text {
									pause_label(st.pause_reason),
									literal = true,
									w_full = true,
									min_w = 0,
									wrap = true,
									text_size = "$font.size.sm",
									color = "$text.primary",
								},
								ui.row {
									w_full = true,
									gap = "$space.2",
									ds.Button {
										tone = "primary",
										size = "sm",
										grow = 1,
										disabled = if continue_opts then continuing else true,
										on_click = function()
											if not continue_opts then
												return
											end
											continuing:set(true)
											local p: Promise<any>? = navigator.continue_mission(cid, continue_opts :: any)
											if p and p.after then
												p:after(function()
													continuing:set(false)
												end, function(err: any)
													continuing:set(false)
													toast.show {
														title = "Could not continue mission",
														body = err_message(err),
														tone = "danger",
													}
												end)
											else
												continuing:set(false)
											end
										end,
										st.action_label,
									},
									ds.Button {
										tone = "ghost",
										size = "sm",
										on_click = function()
											chat.interrupt(cid)
										end,
										"Stop",
									},
								},
							}
						end),
						-- Live worker approval & question cards
						ui.each(approvals_list, function(item: ApprovalVM, _i: number, now: State<any>): Node
							return approval_card(cid, item, now, sending_map)
						end, {
							key = function(item: ApprovalVM): string
								return item.child_id
							end,
							w_full = true,
							min_w = 0,
							gap = "$space.2",
						}),
					}),
				}),
				-- Shelf 2: Working (active tasks — expanded by default)
				ui.show(function(): boolean
					return #working_list:get() > 0
				end, ui.column {
					id = "mission-shelf-working",
					w_full = true,
					min_w = 0,
					gap = "$zeron.list.gap",
					shelf_header {
						id = "mission-shelf-working-head",
						title = "Working",
						open = open_working,
						count = function(): number
							return #working_list:get()
						end,
						hue = "$zeron.status.working",
						dot_kind = "working",
					},
					ui.show(open_working, ui.each(working_list, function(vm: TaskVM, _i: number, now: State<any>): Node
						return task_row(cid, vm, now, busy_map)
					end, {
						key = function(vm: TaskVM): string
							return vm.id
						end,
						w_full = true,
						min_w = 0,
						gap = "$zeron.list.gap",
					})),
				}),
				-- Shelf 3: Planned (queued tasks — expanded by default)
				ui.show(function(): boolean
					return #planned_list:get() > 0
				end, ui.column {
					id = "mission-shelf-planned",
					w_full = true,
					min_w = 0,
					gap = "$zeron.list.gap",
					shelf_header {
						id = "mission-shelf-planned-head",
						title = "Planned",
						open = open_planned,
						count = function(): number
							return #planned_list:get()
						end,
						hue = "$text.tertiary",
					},
					ui.show(open_planned, ui.each(planned_list, function(vm: TaskVM, _i: number, now: State<any>): Node
						return task_row(cid, vm, now, busy_map)
					end, {
						key = function(vm: TaskVM): string
							return vm.id
						end,
						w_full = true,
						min_w = 0,
						gap = "$zeron.list.gap",
					})),
				}),
				-- Shelf 4: Completed (landed / failed / cancelled — collapsible with count pill)
				ui.show(function(): boolean
					return #completed_list:get() > 0
				end, ui.column {
					id = "mission-shelf-completed",
					w_full = true,
					min_w = 0,
					gap = "$zeron.list.gap",
					shelf_header {
						id = "mission-shelf-completed-head",
						title = "Completed",
						open = open_completed,
						touched = completed_touched,
						count = function(): number
							return #completed_list:get()
						end,
						hue = "$zeron.status.done",
						dot_kind = "done",
					},
					ui.show(open_completed, ui.each(completed_list, function(vm: TaskVM, _i: number, now: State<any>): Node
						return task_row(cid, vm, now, busy_map)
					end, {
						key = function(vm: TaskVM): string
							return vm.id
						end,
						w_full = true,
						min_w = 0,
						gap = "$zeron.list.gap",
					})),
				}),
				-- Empty state when no tasks have been planned yet
				ui.show(function(): boolean
					return snap().total_tasks == 0
				end, ds.EmptyState {
					icon = "checklist",
					size = "sm",
					title = "Waiting for Navigator plan",
					body = "Send a goal and Navigator will populate tasks, dispatch workers, track reviews, and land clean work here.",
				}),
			},
		},
		ui.div { h = 1, w_full = true, shrink = 0, bg = "$border.subtle" },
		-- Footer strip: cost rollup + 1-click Open fleet in Split
		ui.column {
			id = "mission-board-footer",
			w_full = true,
			shrink = 0,
			gap = "$space.2",
			px = "$space.3",
			py = "$space.2",
			ui.row {
				w_full = true,
				justify = "between",
				items = "center",
				ui.text {
					function(): string
						local st = snap()
						if st.cost then
							return `{st.cost} · {st.active_count} active · {st.total_tasks} tasks`
						end
						return `{st.active_count} active · {st.total_tasks} tasks`
					end,
					literal = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
					tabular = true,
				},
			},
			ui.show(function(): boolean
				return not horizon_chrome:get()
			end, ds.Button {
				tone = "secondary",
				size = "sm",
				w_full = true,
				disabled = function(): boolean
					return #snap().crew_ids < 2
				end,
				on_click = function()
					local ids = snap_peek().crew_ids
					if #ids < 2 then
						return
					end
					local preset_layout: any = if #ids == 3 then "studio" elseif #ids >= 4 then "grid" else "columns"
					splits.open_many(ids, preset_layout)
				end,
				ui.text {
					function(): string
						local n = #snap().crew_ids
						return if n >= 2 then `Open fleet in Split ({n})` else "Open fleet in Split"
					end,
					literal = true,
				},
			}),
		},
	}
end)

M.Tab = ui.component(function(_props: { session: any?, key: string?, tab: any? }): Node
	if navigator.ensure_loaded then
		navigator.ensure_loaded()
	elseif navigator.loaded and not navigator.loaded:peek() then
		navigator.load_settings()
	end

	return ui.column {
		id = "mission-board-tab",
		w_full = true,
		h_full = true,
		min_w = 0,
		min_h = 0,
		ui.presence(function(): string
			local s = chat.session:get()
			return if type(s) == "table" and type(s.id) == "string" then s.id else ""
		end, function(cid: string): Node
			if cid == "" then
				return ds.EmptyState {
					icon = "star",
					size = "sm",
					fill = true,
					title = "Mission Board",
					body = "Open a Navigator chat to track its live fleet, reviews, worktrees, and landed commits.",
				}
			end
			return ChatMissionView { cid = cid }
		end, { w_full = true, h_full = true, min_w = 0, min_h = 0 }),
	}
end)

return M
