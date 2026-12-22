-- Companion Panel → Mission Board tab for Cielon Navigator sessions.
-- Surfaces live worker approvals ("Needs approval" / "Question"), guardrail soft-pauses,
-- resolved Worker Access policy, structured mission tasks with live worker status/model,
-- dependency chains, isolated-only Land controls, and 1-click "Open crew in Split".

local ds = require("@ds")
local toast = require("@ds/toast")
local chat = require("@app/screens/chat/store")
local lanes = require("@app/screens/chat/lanes")
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local AvatarPicker = require("@app/screens/chat/navigator_avatar_picker")
local splits = require("@app/screens/shell/split")

local M = {}

local child_asks = ui.shared("chat.asks", {} :: { [string]: string })
local child_ask_details = ui.shared("chat.ask_details", {} :: { [string]: any })

local ACCESS_OPTIONS: { { value: string, label: string } } = {
	{ value = "inherit", label = "Match Navigator" },
	{ value = "supervised", label = "Supervised" },
	{ value = "auto-accept-edits", label = "Auto-accept edits" },
	{ value = "auto", label = "Auto" },
	{ value = "full-access", label = "Full access" },
}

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

local function child_approvals(
	parent_id: string,
	board: any,
	children_list: { any },
	child_by_id: { [string]: any },
	asks: { [string]: string },
	details: { [string]: any }
): { any }
	local out = {}
	local seen: { [string]: boolean } = {}

	local function consider(chat_id: string?, fallback_title: string?)
		if type(chat_id) ~= "string" or chat_id == "" or seen[chat_id] then
			return
		end
		seen[chat_id] = true
		local kind = asks[chat_id]
		if kind == "approval" or kind == "question" or kind == "input" then
			local child = child_by_id[chat_id] or { id = chat_id, title = fallback_title or "Worker" }
			table.insert(out, {
				child = child,
				kind = kind,
				detail = details[chat_id],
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
			for _, cid in { tk.workerChatId, tk.reviewerChatId } do
				if type(cid) == "string" and cid ~= "" and not seen[cid] and #ids < splits.MAX then
					seen[cid] = true
					table.insert(ids, cid)
				end
			end
		end
	end
	for _, c in children_list do
		if type(c.id) == "string" and not seen[c.id] and #ids < splits.MAX then
			seen[c.id] = true
			table.insert(ids, c.id)
		end
	end
	return ids
end

local function approval_card(parent_id: string, item: any): Node
	local child = item.child
	local detail = item.detail
	local req_id = if type(detail) == "table" and type(detail.request) == "string" then detail.request else ""
	local prompt = if type(detail) == "table" and type(detail.command) == "string" and detail.command ~= ""
		then detail.command
		elseif type(detail) == "table" and type(detail.detail) == "string" and detail.detail ~= ""
		then detail.detail
		else (child.title or "Worker requests confirmation")
	local is_approval = item.kind == "approval"
	return ui.column {
		id = `mission-approval-{child.id}`,
		w_full = true,
		min_w = 0,
		gap = "$space.2",
		p = "$space.3",
		rounded = "$radius.lg",
		bg = "$surface.raised",
		border = 1,
		border_color = "$warning",
		ui.row {
			w_full = true,
			min_w = 0,
			justify = "between",
			items = "center",
			gap = "$space.2",
			ds.Badge {
				if is_approval then "Needs approval" else "Question",
				tone = "warning",
				size = "sm",
			},
			ui.text {
				child.title or "Worker",
				literal = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
				truncate = true,
				shrink = 1,
				min_w = 0,
			},
		},
		ui.text {
			prompt,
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
			if is_approval
				then ui.row {
					w_full = true,
					gap = "$space.2",
					ds.Button {
						tone = "primary",
						size = "sm",
						grow = 1,
						on_click = function()
							chat.respond_child(child.id, req_id, "once")
						end,
						"Allow once",
					},
					ds.Button {
						tone = "ghost",
						size = "sm",
						on_click = function()
							chat.respond_child(child.id, req_id, "deny")
						end,
						"Deny",
					},
				}
				else ds.Button {
					tone = "secondary",
					size = "sm",
					on_click = function()
						lanes.open(parent_id, { kind = "side_chat", id = child.id, title = child.title })
					end,
					"Open worker to answer",
				},
		},
	}
end

local function task_row(
	parent_id: string,
	tk: any,
	busy_map: State<{ [string]: boolean }>,
	child_by_id: { [string]: any },
	asks: { [string]: string },
	title_by_id: { [string]: string }
): Node
	local worker_id = if type(tk.workerChatId) == "string" and tk.workerChatId ~= "" then tk.workerChatId else nil
	local reviewer_id = if type(tk.reviewerChatId) == "string" and tk.reviewerChatId ~= "" then tk.reviewerChatId else nil
	local live_child = if worker_id then child_by_id[worker_id] else nil
	local live_ask = (if worker_id then asks[worker_id] else nil)
		or (if reviewer_id then asks[reviewer_id] else nil)

	local label, tone = status_meta(tk.status)
	local ask_highlight = false
	if live_ask == "approval" then
		label, tone = "Needs approval", "warning"
		ask_highlight = true
	elseif live_ask == "question" or live_ask == "input" then
		label, tone = "Question", "warning"
		ask_highlight = true
	elseif tk.status == "running" and type(live_child) == "table" and live_child.status == "failed" then
		label, tone = "Failed", "danger"
	end

	local diff_txt = if type(tk.diffAdded) == "number" or type(tk.diffRemoved) == "number"
		then `+{tk.diffAdded or 0} -{tk.diffRemoved or 0}`
		else nil

	local meta_parts: { string } = {}
	if type(tk.role) == "string" and tk.role ~= "" then
		table.insert(meta_parts, tk.role)
	end
	local harness_label = if type(tk.harness) == "string" and tk.harness ~= ""
		then tk.harness
		elseif type(live_child) == "table" and type(live_child.harness_name) == "string" and live_child.harness_name ~= ""
		then live_child.harness_name
		elseif type(live_child) == "table" and type(live_child.harness) == "string" and live_child.harness ~= ""
		then live_child.harness
		else nil
	if harness_label then
		table.insert(meta_parts, harness_label)
	end
	local model_label = clean_model_name(
		if type(tk.model) == "string" and tk.model ~= ""
			then tk.model
			elseif type(live_child) == "table" then live_child.model
			else nil,
		tk.harness
	)
	if model_label then
		table.insert(meta_parts, model_label)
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

	local is_planned = tk.status == "planned" or tk.status == nil
	local is_terminal = tk.status == "landed" or tk.status == "cancelled"
	local has_isolated_target = tk.isolation == "worktree"
		or tk.isolation == "cloud"
		or tk.isolation == "remote"
		or (type(tk.branch) == "string" and tk.branch ~= "")
	local status_landable = not is_planned
		and tk.status ~= "running"
		and tk.status ~= "landing"
		and not is_terminal
	local can_land = status_landable and has_isolated_target
	local can_restore = tk.worktreeHibernated == true and type(tk.worktreePath) == "string" and tk.worktreePath ~= ""

	local function is_busy(): boolean
		return busy_map:get()[tk.id] == true
	end

	local function discard_task()
		busy_map:set_key({ tk.id }, true)
		navigator.discard_task(parent_id, tk.id, "Cancelled from Mission Board"):after(function()
			busy_map:set_key({ tk.id }, ui.null)
		end, function()
			busy_map:set_key({ tk.id }, ui.null)
		end)
	end

	local waiting_node: Node? = nil
	if is_planned and type(tk.dependsOn) == "table" and #tk.dependsOn > 0 then
		local dep_names: { string } = {}
		for _, dep_id in tk.dependsOn do
			if type(dep_id) == "string" and dep_id ~= "" then
				table.insert(dep_names, title_by_id[dep_id] or dep_id)
			end
		end
		if #dep_names > 0 then
			waiting_node = ui.text {
				`Waiting on: {table.concat(dep_names, ", ")}`,
				literal = true,
				w_full = true,
				min_w = 0,
				wrap = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			}
		end
	end

	local review_node: Node? = nil
	if type(tk.review) == "table" then
		local rev = tk.review
		local approved = rev and rev.verdict == "approved"
		review_node = ui.row {
			items = "center",
			gap = "$space.2",
			ds.Badge {
				if approved then "Reviewer approved" else "Changes requested",
				tone = if approved then "success" else "warning",
				size = "sm",
			},
			ui.text {
				rev and rev.harness or "",
				literal = true,
				text_size = "$font.size.xs",
				color = "$text.tertiary",
			},
		}
	end

	local err_node: Node? = nil
	if type(tk.lastError) == "string" and tk.lastError ~= "" then
		err_node = ui.text {
			tk.lastError,
			literal = true,
			w_full = true,
			min_w = 0,
			wrap = true,
			text_size = "$font.size.xs",
			color = "$danger",
		}
	end

	local actions: { Node } = {}
	if not is_planned then
		if worker_id then
			table.insert(actions, ds.Button {
				tone = "ghost",
				size = "xs",
				on_click = function()
					lanes.open(parent_id, { kind = "side_chat", id = worker_id, title = tk.title })
				end,
				"Inspect",
			})
		end
		if can_land then
			table.insert(actions, ds.Button {
				tone = "secondary",
				size = "xs",
				disabled = is_busy,
				on_click = function()
					busy_map:set_key({ tk.id }, true)
					navigator.land_task(parent_id, tk.id):after(function(res: any)
						busy_map:set_key({ tk.id }, ui.null)
						if type(res) == "table" and res.status == "conflict" then
							toast.show { title = "Merge conflict", body = "Target checkout kept clean — ask Navigator to spawn an Integrator.", tone = "warning" }
						else
							toast.show { title = "Task landed", body = tk.title or tk.id, tone = "success" }
						end
					end, function(err: any)
						busy_map:set_key({ tk.id }, ui.null)
						toast.show { title = "Could not land task", body = err and err.message or "Unknown error", tone = "danger" }
					end)
				end,
				"Land",
			})
		end
		if can_restore then
			table.insert(actions, ds.Button {
				tone = "ghost",
				size = "xs",
				disabled = is_busy,
				on_click = function()
					busy_map:set_key({ tk.id }, true)
					navigator.restore_worktree(parent_id, tk.id):after(function()
						busy_map:set_key({ tk.id }, ui.null)
						toast.show { title = "Worktree restored", body = tk.branch or tk.id, tone = "success" }
					end, function(err: any)
						busy_map:set_key({ tk.id }, ui.null)
						toast.show { title = "Restore failed", body = err and err.message or "Unknown error", tone = "danger" }
					end)
				end,
				"Restore worktree",
			})
		end
		if not is_terminal and #actions > 0 then
			table.insert(actions, ds.Button {
				tone = "ghost",
				size = "xs",
				disabled = is_busy,
				on_click = discard_task,
				"Cancel",
			})
		end
	end

	return ui.column {
		id = `mission-task-{tk.id}`,
		key = tk.id,
		w_full = true,
		min_w = 0,
		gap = "$space.2",
		p = "$space.3",
		rounded = "$radius.md",
		bg = "$surface.base",
		border = 1,
		border_color = if ask_highlight then "$warning" else "$border.subtle",
		ui.row {
			w_full = true,
			min_w = 0,
			justify = "between",
			items = "center",
			gap = "$space.2",
			ui.text {
				tk.title or tk.id,
				literal = true,
				text_size = "$font.size.sm",
				weight = "$font.weight.medium",
				color = "$text.primary",
				truncate = true,
				grow = 1,
				min_w = 0,
			},
			ui.row {
				items = "center",
				gap = "$space.1",
				shrink = 0,
				ds.Badge { label, tone = tone :: any, size = "sm" },
				if is_planned
					then ds.Button {
						tone = "ghost",
						size = "xs",
						icon = true,
						tooltip = "Cancel task",
						disabled = is_busy,
						on_click = discard_task,
						ds.Icon { name = "close", size = 12 },
					}
					else nil,
			},
		},
		if #meta_parts > 0 or diff_txt
			then ui.row {
				w_full = true,
				min_w = 0,
				justify = "between",
				items = "center",
				gap = "$space.2",
				ui.text {
					table.concat(meta_parts, " · "),
					literal = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
					truncate = true,
					grow = 1,
					min_w = 0,
				},
				if diff_txt
					then ui.text {
						diff_txt,
						literal = true,
						shrink = 0,
						text_size = "$font.size.xs",
						color = "$text.secondary",
						tabular = true,
					}
					else nil,
			}
			else nil,
		waiting_node,
		review_node,
		err_node,
		if #actions > 0
			then ui.row {
				w_full = true,
				gap = "$space.1",
				flex_wrap = true,
				table.unpack(actions),
			}
			else nil,
	}
end

M.Tab = ui.component(function(_props: { session: any?, key: string?, tab: any? }): Node
	local busy_map = ui.use_state({} :: { [string]: boolean })
	local continuing = ui.use_state(false)
	local picking_avatar = ui.use_state(false)
	local picking_access = ui.use_state(false)

	return ui.column {
		id = "mission-board-tab",
		w_full = true,
		h_full = true,
		min_w = 0,
		min_h = 0,
		ui.presence(function(): string
			local s = chat.session:get()
			if not s or not s.id then
				return ""
			end
			local cid = s.id :: string
			local nav_cfg = s.navigator
			local board = s.mission
			local preset = navigator.preset_by_id(nav_cfg and nav_cfg.crewPresetId)
			local nav_settings = navigator.settings:get()
			local now = sessions.now:get()
			local asks = child_asks:get() or {}
			local details = child_ask_details:get() or {}
			local children_list, child_by_id = children_index(cid, now)

			local parts: { string } = {
				cid,
				s.kind or "",
				s.access or "",
				if type(board) == "table" then tostring(board.updatedAt or "1") else "0",
				if type(board) == "table" then (board.status or "") else "",
				if type(board) == "table" then tostring(board.wave or 0) else "0",
				if nav_cfg then (nav_cfg.crewPresetId or "") else "",
				if nav_cfg then (nav_cfg.avatar or "") else "",
				if nav_cfg then (nav_cfg.workerAccess or "") else "",
				if nav_cfg then (nav_cfg.writePolicy or "") else "",
				if nav_cfg then tostring(nav_cfg.maxConcurrentWorkers or 0) else "0",
				if navigator.effective_require_reviewer(nav_cfg, preset) then "1" else "0",
				if preset then tostring(preset.maxConcurrentWorkers or 0) else "0",
				if preset then (preset.workerAccess or "") else "",
				if nav_settings then tostring(nav_settings.maxConcurrentWorkers or 0) else "0",
				if nav_settings then (nav_settings.defaultWorkerAccess or "") else "",
				if nav_settings then (nav_settings.defaultWritePolicy or "") else "",
			}

			local tracked: { [string]: boolean } = {}
			local function push_worker_sig(wid: string?)
				if type(wid) ~= "string" or wid == "" or tracked[wid] then
					return
				end
				tracked[wid] = true
				local c = child_by_id[wid]
				local ask = asks[wid] or ""
				local det = details[wid]
				local det_sig = if type(det) == "table"
					then `{det.request or ""}:{det.kind or ""}:{det.command or ""}:{det.detail or ""}`
					else ""
				local child_sig = if type(c) == "table"
					then `{c.status or ""}:{c.model or ""}:{c.harness or ""}:{c.title or ""}`
					else ""
				table.insert(parts, `w[{wid}={child_sig}|{ask}|{det_sig}]`)
			end

			if type(board) == "table" and type(board.tasks) == "table" then
				for _, tk in board.tasks do
					if type(tk) == "table" then
						table.insert(parts, `t[{tk.id or ""}:{tk.status or ""}:{tk.branch or ""}:{tk.model or ""}]`)
						push_worker_sig(tk.workerChatId)
						push_worker_sig(tk.reviewerChatId)
					end
				end
			end
			for _, c in children_list do
				if type(c) == "table" then
					push_worker_sig(c.id)
				end
			end

			return table.concat(parts, ";")
		end, function(): Node
			local s = chat.session:get()
			if not s or not s.id then
				return ds.EmptyState {
					icon = "star",
					size = "sm",
					fill = true,
					title = "Mission Board",
					body = "Open a Navigator chat to track its live crew, reviews, worktrees, and landed commits.",
				}
			end
			local cid = s.id :: string
			local nav = s.navigator
			local board = s.mission
			local now = sessions.now:peek()
			local asks = child_asks:peek() or {}
			local details = child_ask_details:peek() or {}
			local children_list, child_by_id = children_index(cid, now)
			local approvals = child_approvals(cid, board, children_list, child_by_id, asks, details)
			local tasks = if type(board) == "table" and type(board.tasks) == "table" then board.tasks else {}
			local crew_ids = crew_chat_ids(cid, board, children_list)
			local cost = format_usd(s.api_usage)
			local preset_label = navigator.preset_name(nav and nav.crewPresetId)
			local preset = navigator.preset_by_id(nav and nav.crewPresetId)
			local nav_settings = navigator.settings:peek()
			local eff_threads: number? = if nav and type(nav.maxConcurrentWorkers) == "number" and nav.maxConcurrentWorkers > 0
				then nav.maxConcurrentWorkers
				elseif preset and type(preset.maxConcurrentWorkers) == "number" and preset.maxConcurrentWorkers > 0
				then preset.maxConcurrentWorkers
				elseif nav_settings and type(nav_settings.maxConcurrentWorkers) == "number" and nav_settings.maxConcurrentWorkers > 0
				then nav_settings.maxConcurrentWorkers
				else nil

			local eff_policy = navigator.effective_worker_access_policy(nav, preset)
			local eff_reviewer = navigator.effective_require_reviewer(nav, preset)
			local access_badge_label = if eff_policy == "inherit"
				then navigator.resolve_worker_access_label("inherit", s.access)
				else `Workers: {navigator.access_label(eff_policy)}`

			local title_by_id: { [string]: string } = {}
			local active_count = 0
			local live_children_active = 0
			for _, c in children_list do
				if type(c) == "table" and (c.status == "working" or c.status == "connecting" or c.status == "input" or c.status == "approval") then
					live_children_active += 1
				end
			end
			for _, tk in tasks do
				if type(tk) == "table" then
					if type(tk.id) == "string" and tk.id ~= "" then
						title_by_id[tk.id] = if type(tk.title) == "string" and tk.title ~= "" then tk.title else tk.id
					end
					local w_ask = if type(tk.workerChatId) == "string" then asks[tk.workerChatId] else nil
					if tk.status == "running" or tk.status == "reviewing" or tk.status == "awaitingInput" or tk.status == "landing" or w_ask ~= nil then
						active_count += 1
					end
				end
			end
			local write_policy = navigator.effective_write_policy(nav)
			local write_unlocked = navigator.is_quiescent_writable(nav, board, math.max(active_count, live_children_active))

			local guardrail_node: Node? = nil
			if type(board) == "table" and board.status == "pausedGuardrail" then
				guardrail_node = ui.column {
					w_full = true,
					min_w = 0,
					gap = "$space.2",
					p = "$space.3",
					rounded = "$radius.lg",
					bg = "$surface.raised",
					border = 1,
					border_color = "$warning",
					ds.Badge { "Guardrail pause", tone = "warning", size = "sm" },
					ui.text {
						pause_label(board.pauseReason),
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
							disabled = continuing,
							on_click = function()
								continuing:set(true)
								navigator.continue_mission(cid, { extraRetries = 2, extraBudgetUsd = 2.0 }):after(function()
									continuing:set(false)
								end, function()
									continuing:set(false)
								end)
							end,
							"Continue (+extend)",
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
			end

			return ui.column {
				w_full = true,
				h_full = true,
				min_w = 0,
				min_h = 0,
				-- Header strip
				ui.column {
					w_full = true,
					min_w = 0,
					gap = "$space.2",
					px = "$space.3",
					py = "$space.3",
					ui.row {
						w_full = true,
						min_w = 0,
						justify = "between",
						items = "center",
						gap = "$space.2",
						flex_wrap = true,
						ui.row {
							items = "center",
							gap = "$space.2",
							ui.div {
								id = "mission-navigator-logo",
								cursor = "pointer",
								p = "$zeron.space.hair",
								shrink = 0,
								rounded = "$radius.xl",
								bg = "$surface.raised",
								border = 1,
								border_color = function(): string
									return if picking_avatar:get() then "$accent" else "$border"
								end,
								tooltip = "Change Navigator icon",
								on_click = function()
									picking_avatar:set(not picking_avatar:peek())
									picking_access:set(false)
								end,
								ui.image {
									src = navigator.avatar_src(nav and nav.avatar, cid),
									w = 44,
									h = 44,
									fit = "cover",
									rounded = "$radius.lg",
								},
							},
							ui.column {
								gap = "$zeron.space.hair",
								min_w = 0,
								ui.text {
									if type(board) == "table" and board.wave then `Mission · Wave {board.wave}` else "Navigator Mission",
									literal = true,
									text_size = "$font.size.sm",
									weight = "$font.weight.semibold",
									color = "$text.primary",
								},
								ui.text {
									preset_label,
									literal = true,
									text_size = "$font.size.xs",
									color = "$text.tertiary",
								},
							},
						},
						ui.div {
							id = "mission-worker-access",
							cursor = "pointer",
							on_click = function()
								picking_access:set(not picking_access:peek())
								picking_avatar:set(false)
							end,
							ds.Badge {
								access_badge_label,
								tone = "accent",
								size = "sm",
								tooltip = if write_policy == "readOnly"
									then "Strict read-only policy: Navigator always delegates edits while workers run with this access policy (scouts and reviewers stay read-only). Click to adjust."
									else "Navigator delegates edits while workers run with this access policy (scouts and reviewers stay read-only), and unlocks direct write access once all tasks are landed. Click to adjust.",
							},
						},
					},
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.1",
						flex_wrap = true,
						ds.Badge { preset_label, tone = "neutral", size = "sm" },
						if write_unlocked
							then ui.div {
								id = "mission-write-phase",
								ds.Badge {
									"Direct write unlocked",
									tone = "info",
									size = "sm",
									tooltip = "All mission tasks are landed with zero active workers — Navigator can now make direct edits, run tests, and commit/push on this branch (bounded by the Access pill).",
								},
							}
							elseif write_policy == "readOnly"
							then ui.div {
								id = "mission-write-phase",
								ds.Badge {
									"Always read-only",
									tone = "neutral",
									size = "sm",
									tooltip = "Strict read-only policy is enabled in Navigator settings; all writes are delegated to workers.",
								},
							}
							else nil,
						if eff_threads
							then ds.Badge { `Max {eff_threads} threads`, tone = "neutral", size = "sm" }
							else nil,
						if eff_reviewer
							then ds.Badge { "Reviewer gate", tone = "success", size = "sm" }
							else nil,
						ds.Button {
							id = "mission-configure-crew",
							tone = "ghost",
							size = "xs",
							on_click = function()
								navigator.open_crew_settings(nav and nav.crewPresetId)
							end,
							"Configure crew",
						},
					},
					ui.show(picking_access, function()
						local opt_buttons: { Node } = {}
						for _, opt in ACCESS_OPTIONS do
							local val = opt.value
							local is_active = eff_policy == val
							table.insert(opt_buttons, ds.Button {
								size = "xs",
								tone = if is_active then "primary" else "secondary",
								on_click = function()
									local next_nav: { [string]: any } = if type(nav) == "table" then table.clone(nav) else {}
									next_nav.workerAccess = val
									picking_access:set(false)
									navigator.set_chat_navigator(cid, "navigator", next_nav)
								end,
								opt.label,
							})
						end
						return ui.column {
							w_full = true,
							gap = "$space.2",
							p = "$space.2",
							rounded = "$radius.md",
							bg = "$surface.base",
							border = 1,
							border_color = "$border.subtle",
							ui.text {
								"Worker access policy for this Navigator (scouts & reviewers always remain read-only):",
								literal = true,
								w_full = true,
								min_w = 0,
								wrap = true,
								text_size = "$font.size.xs",
								color = "$text.tertiary",
							},
							ui.row {
								w_full = true,
								gap = "$space.1",
								flex_wrap = true,
								table.unpack(opt_buttons),
							},
						}
					end),
					ui.show(picking_avatar, function()
						return ui.column {
							w_full = true,
							p = "$space.2",
							rounded = "$radius.md",
							bg = "$surface.base",
							border = 1,
							border_color = "$border.subtle",
							AvatarPicker.Picker {
								value = function(): string?
									return nav and nav.avatar or nil
								end,
								include_random = false,
								compact = true,
								on_select = function(id: string?)
									if not id then
										return
									end
									local next_nav: { [string]: any } = if type(nav) == "table" then table.clone(nav) else {}
									next_nav.avatar = id
									picking_avatar:set(false)
									navigator.set_chat_navigator(cid, "navigator", next_nav)
								end,
							},
						}
					end),
					if type(board) == "table" and type(board.goal) == "string" and board.goal ~= ""
						then ui.text {
							id = "mission-board-goal",
							board.goal,
							literal = true,
							w_full = true,
							min_w = 0,
							wrap = true,
							line_height = 18,
							text_size = "$font.size.xs",
							color = "$text.secondary",
						}
						else nil,
				},
				ui.div { h = 1, w_full = true, shrink = 0, bg = "$border.subtle" },
				-- Scrollable body: Needs approval + Guardrail Pause + Tasks
				ui.column {
					w_full = true,
					min_w = 0,
					grow = 1,
					min_h = 0,
					overflow = "scroll",
					p = "$space.3",
					gap = "$space.2",
					guardrail_node,
					if #approvals > 0
						then ui.column {
							w_full = true,
							min_w = 0,
							gap = "$space.2",
							table.unpack(
								(function(): { Node }
									local nodes = {}
									for _, a in approvals do
										table.insert(nodes, approval_card(cid, a))
									end
									return nodes
								end)()
							),
						}
						else nil,
					if #tasks == 0
						then ds.EmptyState {
							icon = "checklist",
							size = "sm",
							title = "Waiting for Navigator plan",
							body = "Send a goal and Navigator will populate tasks, dispatch workers, track reviews, and land clean work here.",
						}
						else ui.column {
							w_full = true,
							min_w = 0,
							gap = "$space.2",
							table.unpack(
								(function(): { Node }
									local rows = {}
									for _, tk in tasks do
										table.insert(rows, task_row(cid, tk, busy_map, child_by_id, asks, title_by_id))
									end
									return rows
								end)()
							),
						},
				},
				ui.div { h = 1, w_full = true, shrink = 0, bg = "$border.subtle" },
				-- Footer strip: cost rollup + 1-click Open crew in Split
				ui.column {
					w_full = true,
					gap = "$space.2",
					px = "$space.3",
					py = "$space.2",
					ui.row {
						w_full = true,
						justify = "between",
						items = "center",
						ui.text {
							if cost then `{cost} · {active_count} active · {#tasks} tasks` else `{active_count} active · {#tasks} tasks`,
							literal = true,
							text_size = "$font.size.xs",
							color = "$text.tertiary",
							tabular = true,
						},
					},
					ds.Button {
						tone = "secondary",
						size = "sm",
						w_full = true,
						disabled = #crew_ids < 2,
						on_click = function()
							local preset_layout: any = if #crew_ids == 3 then "studio" elseif #crew_ids >= 4 then "grid" else "columns"
							splits.open_many(crew_ids, preset_layout)
						end,
						if #crew_ids >= 2 then `Open crew in Split ({#crew_ids})` else "Open crew in Split",
					},
				},
			}
		end, { w_full = true, h_full = true, min_w = 0 }),
	}
end)

return M
