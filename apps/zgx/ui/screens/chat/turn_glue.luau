-- A transcript's `turn_state` for a session (screens/chat/turn_state, the rules): what its host is (its Cloud session, the device it's on) read here, the rules ov

local cloud = require("@account/cloud")
local org_cloud = require("@account/org_cloud")
local sessions = require("@account/sessions")
local TurnState = require("@app/screens/chat/turn_state")

local M = {}

local TICK = ui.state("chat_turn_tick", 0)
local due: { [number]: boolean } = {}
local stepped: { [string]: TurnState.State } = {}

local function judge_again_at(at: number)
	local key = math.ceil(at)
	if due[key] then
		return
	end
	due[key] = true
	ui.after(math.max(0, (key - os.time()) * 1000) + 100, function()
		due[key] = nil
		TICK:set(TICK:peek() + 1)
	end)
end

local function answered(messages: any): boolean
	for i = messages:len(), 1, -1 do
		if messages:at(i).role == "assistant" then
			return true
		end
	end
	return false
end

function M.of(session: () -> any, messages: any?): (m: any, sending: boolean) -> TurnState.State?
	return function(m: any, sending: boolean): TurnState.State?
		local s = session()
		if not s or s.state ~= "ready" then
			return nil
		end
		TICK:get()
		local now = os.time()
		local started = m.started or m.since
		if started and now - started < TurnState.GRACE then
			judge_again_at(started + TurnState.GRACE)
		end
		local stream_heard = if type(s.stream_heard) == "number" then s.stream_heard else nil
		if stream_heard and now - stream_heard < TurnState.STREAM_FRESH then
			judge_again_at(stream_heard + TurnState.STREAM_FRESH)
		end
		local on_cloud = cloud.on_device(s.device) or s.cloud == true
		local machine: any = if on_cloud then cloud.session_for(s.id, s.device) else nil
		if sending and on_cloud and m.id then
			cloud.sending(m.id)
		end
		if sending and on_cloud and not machine and messages and not answered(messages) then
			machine = { state = "provisioning", unknown = true }
		end
		local stream_live = stream_heard ~= nil and now - stream_heard < TurnState.STREAM_FRESH
		if
			not sending
			and on_cloud
			and stream_live
			and machine
			and (machine.state == "sleeping" or machine.state == "stopping")
		then
			local is_org = cloud.is_org_device(s.device) or s.host_kind == "org_cloud"
			local fetched = cloud.sessions_fetched_at_for(if is_org then "org-cloud-" else s.device)
			if fetched > 0 and (stream_heard :: number) > fetched then
				ui.after(0, function()
					if is_org then
						org_cloud.load_sessions()
					else
						cloud.load_sessions()
					end
				end)
				machine = nil
			end
		end
		local wake_failed = false
		if sending and machine and machine.chat then
			wake_failed = cloud.wake_state(machine.chat).failure ~= nil
		end
		local unreachable, host = false, nil
		local here = sessions.now:get().here
		if not machine and s.device and s.device ~= here then
			for _, d in sessions.now:get().devices or {} do
				if d.id == s.device then
					unreachable, host = d.online == false, d.name
				end
			end
		end
		local untracked = s.shared == true and s.role ~= "owner" and s.frozen ~= true
		local settled = not sending
			and (
				s.resuming == true
				or s.turn_waiting == true
				or (type(m.id) == "string" and s.last_completed_turn == m.id)
			)
		local turn: TurnState.Turn = {
			streaming = true,
			sending = sending,
			live = s.running == true,
			started = started,
			now = now,
			cloud = machine,
			wake_failed = wake_failed,
			held = m.held == true,
			setup = type(m.id) == "string" and string.sub(m.id, -12) == ".cloud-setup",
			host_unreachable = unreachable,
			host = host,
			untracked = untracked,
			stream_heard = stream_heard,
			sessions_ready = s.sessions_ready,
			settled = settled,
		}
		local said = TurnState.of(turn)
		if type(m.id) == "string" then
			if sending then
				said = TurnState.keep_step(stepped[m.id], said, turn)
				stepped[m.id] = if said and said.step then said else nil
			else
				stepped[m.id] = nil
			end
		end
		return said
	end
end

return M
