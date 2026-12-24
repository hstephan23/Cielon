-- Mission Control uses the shell's session feed. Reading it never opens a
-- session or marks it as seen. A request belongs to the chat that issued it.
local sessions = require("@account/sessions")
local navigator = require("@account/navigator")
local multiplayer = require("@account/multiplayer")
local sharing = require("@app/screens/shell/sidebar_sharing")
local streamer = require("@app/screens/shell/streamer")

local M = {}
local asks = ui.shared("chat.asks", {} :: { [string]: string })
local details = ui.shared("chat.ask_details", {} :: { [string]: any })
local NO_PROJECT = "::no_project"

local NAMES: { [string]: string } = {
	navigator_agent_01_glacier_blue = "Atlas",
	navigator_agent_02_golden_amber = "Aurelia",
	navigator_agent_03_lime_mint = "Mint",
	navigator_agent_04_cyberpunk_violet = "Iris",
	navigator_agent_05_sakura_pink = "Sakura",
	navigator_agent_06_coral_sunset = "Sol",
	navigator_agent_07_volcanic_ruby = "Ember",
	navigator_agent_08_ocean_teal = "Reef",
	navigator_agent_09_cyber_charcoal = "Onyx",
	navigator_agent_10_steampunk_bronze = "Brass",
	navigator_agent_11_lavender_sky = "Luna",
	navigator_agent_12_forest_moss = "Fern",
	navigator_agent_13_snow_white = "Polar",
	navigator_agent_14_cosmic_navy = "Vega",
	navigator_agent_15_autumn_amber = "Maple",
	navigator_agent_16_matrix_green = "Neo",
}

function M.captain_name(id: string): string?
	return NAMES[id]
end

local LABELS: { [string]: string } = {
	approval = "Needs review", input = "Needs input", blocked = "Blocked",
	working = "Working", waiting = "Waiting", connecting = "Connecting",
	failed = "Failed", done = "Done",
}

local function text(value: any): string?
	return if type(value) == "string" and value ~= "" then value else nil
end

local function recent(a: any, b: any): boolean
	if a.updated ~= b.updated then
		return a.updated > b.updated
	end
	return a.id < b.id
end

-- Match the sidebar's repository groups. Only expose names for projects
-- visible in Streamer Mode, even when a single chat was explicitly allowed.
local function project_groups(all: { sessions.Project })
	local oldest: { [string]: sessions.Project } = {}
	for _, p in all do
		local repo = text(p.repository)
		if repo then
			local first = oldest[repo]
			if not first or (p.created or math.huge) < (first.created or math.huge)
				or (p.created == first.created and p.id < first.id) then
				oldest[repo] = p
			end
		end
	end
	local projects, by_id = {}, {} :: { [string]: sessions.Project }
	for _, p in all do
		local first = oldest[p.repository or ""] or p
		if streamer.project_visible(first.id) then
			by_id[p.id] = first
			if p.id == first.id then
				table.insert(projects, { id = p.id, name = p.name })
			end
		end
	end
	return projects, by_id
end

function M.snapshot(project_id: string?): any
	local now = sessions.now:get()
	local projects, by_id = project_groups(now.projects)
	local pending, prompts = asks:get(), details:get()
	local cards, decisions, agents = {}, {}, {}
	local children = now.children or {}
	local seen: { [string]: boolean } = {}
	local loose = false
	for _, root in now.chats do
		if not sharing.in_projects(root.id) or not streamer.chat_visible(root.id) then
			continue
		end
		local group = if root.project then by_id[root.project] else nil
		local gid = if group then group.id else NO_PROJECT
		loose = loose or group == nil
		if project_id and project_id ~= "" and gid ~= project_id then
			continue
		end
		local project = if group then group.name else "Chats"
		local owner = if root.kind == "navigator" then root.id else nil
		local title = text(root.title) or (if owner then "Navigator" else "Untitled chat")
		local avatar, name = "", ""
		if owner then
			local config = root.navigator
			local spec = navigator.avatar_for((if type(config) == "table" then text(config.avatar) else nil) or root.navigator_avatar, owner)
			avatar = spec.id
			name = NAMES[avatar] or spec.label
		end

		-- Descendants are keyed separately from top-level sessions. Walk the
		-- live tree once, avoiding duplicate rows for a surfaced subagent ask.
		local queue: { any } = { root }
		local i = 1
		local marks: { string } = {}
		local count, working = 0, false
		local need: string? = nil
		local updated = root.updated or 0
		while i <= #queue do
			local c = queue[i]
			i += 1
			if seen[c.id] then
				continue
			end
			seen[c.id] = true
			if c ~= root then
				local share = multiplayer.share_for(c.id)
				if (share and share.role ~= "owner") or not streamer.chat_visible(c.id) then
					continue
				end
				count += 1
			end
			for _, child in children[c.id] or {} do
				table.insert(queue, child)
			end
			local mark = text(c.agent) or navigator.harness_mark(c.harness or "")
			if owner and mark and #marks < 3 and not table.find(marks, mark) then
				table.insert(marks, mark)
			end
			local state = pending[c.id] or c.status or ""
			if state == "question" then
				state = "input"
			end
			local attention = state == "approval" or state == "input" or state == "blocked"
			local active = state == "working" or state == "connecting" or state == "waiting"
			updated = math.max(updated, c.updated or 0)
			if not attention and not active then
				continue
			end
			local chat_title = text(c.title) or title
			local label = LABELS[state]
			local row = {
				id = c.id,
				owner = owner,
				name = if owner then name else text(c.harness_name) or text(c.harness) or "Chat",
				avatar = avatar,
				mark = mark,
				title = chat_title,
				detail = if c == root then project else title,
				status = label,
				updated = c.updated or 0,
			}
			if attention then
				if not need or state == "approval" then
					need = state
				end
				local prompt = prompts[c.id]
				if pending[c.id] and prompt and not streamer.active:get() then
					local question = text(prompt.detail) or text(prompt.command)
					if question then
						row.title = string.gsub(question, "%s+", " ")
						row.detail = chat_title
					end
				end
				table.insert(decisions, row)
			end
			working = working or active
			table.insert(agents, row)
		end
		if owner then
			table.insert(cards, {
				id = owner, name = name, avatar = avatar, title = title, project = project,
				count = math.max(count, (root.running_subagents or 0) + (root.working_side_chats or 0)), marks = marks, updated = updated,
				status = if need then LABELS[need] elseif working then "Working" else LABELS[root.status or ""] or "Idle",
				needs = need ~= nil, working = working,
			})
		end
	end
	if loose then
		table.insert(projects, { id = NO_PROJECT, name = "Chats" })
	end
	table.sort(cards, recent)
	table.sort(decisions, recent)
	table.sort(agents, recent)
	return { projects = projects, cards = cards, decisions = decisions, agents = agents }
end

return M
