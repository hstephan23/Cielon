local node = require("./shell_fixture")

local lanes = require("@app/screens/chat/lanes") :: any
local chat_mod = require("@app/screens/chat") :: any
local lane_tab_mod = require("@app/screens/chat/lane_tab") :: any
local splits_mod = require("@app/screens/shell/split")
local route = require("@app/screens/shell/route")

local close_telemetry = ui.state("fixture_close_telemetry", false)
local lane_watch_log = ui.state("fixture_lane_watch_log", {} :: { string })
local session_mounts = ui.state("fixture_session_mounts", {} :: { string })
local split_pane_mounts = ui.state("fixture_split_pane_mounts", {} :: { string })
local split_pane_unmounts = ui.state("fixture_split_pane_unmounts", {} :: { string })
local grouped_history = ui.state("fixture_grouped_history", {} :: { boolean })
local drafts_writes = ui.state("fixture_drafts_writes", 0)

local real_lanes_watch = lanes.watch
lanes.watch = function(slot: string, id: string?, frozen: boolean?, chat: string?)
	if close_telemetry:peek() then
		lane_watch_log:push(`{slot}={id or "nil"}`)
	end
	return real_lanes_watch(slot, id, frozen, chat)
end

local real_chat_session = chat_mod.Session
chat_mod.Session = function(id: any): Node
	if close_telemetry:peek() then
		local cur = route.current:peek()
		local who = if type(id) == "string" then id elseif cur.name == "session" then cur.session or "" else ""
		session_mounts:push(who)
	end
	return real_chat_session(id)
end

local real_lane_tab = lane_tab_mod.Tab
lane_tab_mod.Tab = function(props: any): Node
	if close_telemetry:peek() then
		local tab = if type(props) == "table" then props.tab else nil
		local is_split = type(tab) == "table" and type(tab.data) == "table" and tab.data.split == true
		if is_split and type(tab.chat) == "string" then
			local cid = tab.chat
			split_pane_mounts:push(cid)
			ui.on_cleanup(function()
				if close_telemetry:peek() then
					split_pane_unmounts:push(cid)
				end
			end)
		end
	end
	return real_lane_tab(props)
end

local drafts_shared = ui.shared("chat.composer.drafts", {} :: { [string]: any })
ui.effect(function()
	if not close_telemetry:get() then
		return
	end
	grouped_history:push(#splits_mod.members:get() >= 2)
end)
ui.effect(function()
	if not close_telemetry:get() then
		return
	end
	drafts_shared:get()
	drafts_writes:add(1)
end)

ui.command {
	id = "fixture.start_close_telemetry",
	title = "Fixture: start close telemetry",
	run = function()
		lane_watch_log:set({})
		session_mounts:set({})
		split_pane_mounts:set({})
		split_pane_unmounts:set({})
		grouped_history:set({})
		drafts_writes:set(0)
		close_telemetry:set(true)
	end,
}
ui.command {
	id = "fixture.clear_close_telemetry",
	title = "Fixture: clear close telemetry",
	run = function()
		lane_watch_log:set({})
		session_mounts:set({})
		split_pane_mounts:set({})
		split_pane_unmounts:set({})
		grouped_history:set({})
		drafts_writes:set(0)
	end,
}

return node
