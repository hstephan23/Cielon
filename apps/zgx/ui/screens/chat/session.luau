-- A session's page: its conversation, virtualized (ds/transcript), a reply streaming into it in place, and room at its foot for the composer, which docks there (s

local ds = require("@ds")
local locale = require("@ds/locale")
local multiplayer = require("@account/multiplayer")
local T = require("@ds/transcript")
local Comments = require("@app/screens/chat/thread_comments")
local CatchUp = require("@app/screens/chat/catch_up")
local ControlGrants = require("@app/screens/chat/control_grants")
local Follow = require("@app/screens/chat/follow")
local PointerOverlay = require("@app/screens/chat/pointer_overlay")
local Reactions = require("@app/screens/chat/message_reactions")
local store = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")
local streamer = require("@app/screens/shell/streamer")
local lanes = require("@app/screens/chat/lanes")
local TurnGlue = require("@app/screens/chat/turn_glue")
local shared = require("@app/screens/chat/shared")
local prefs = require("@app/screens/settings/prefs")
local settings_store = require("@app/screens/settings/store")
local ReplyImages = require("@app/screens/chat/reply_images")
local FileLinks = require("@app/screens/chat/file_links")
local LinkChips = require("@app/screens/chat/link_chips")
local LinkMenu = require("@app/screens/chat/link_menu")
local Find = require("@app/screens/chat/find")
local boundary = require("@app/screens/shell/boundary")

local function unavailable_state(state: string?): boolean
	return state == "missing" or state == "deleted" or state == "revoked"
end

local pictures = ReplyImages.for_session(function(): any
	local s = store.session:get()
	return if s and not unavailable_state(s.state) then s else nil
end)
local sessions = require("@account/sessions")
local sent_pictures = ReplyImages.for_attachments(function(): any
	local s = store.session:get()
	if not s or unavailable_state(s.state) then
		return nil
	end
	return { id = s.id, device = s.device, cwd = s.cwd, here = sessions.here:get() }
end)

export type Id = string | () -> string? | State<string?> | nil

local Dock = require("@app/screens/chat/dock")

local function resolve(id: Id): () -> string?
	if type(id) == "string" then
		return function()
			return id
		end
	elseif type(id) == "function" then
		return id :: () -> string?
	elseif id ~= nil then
		local s = id :: any
		return function()
			return s:get()
		end
	end
	return function()
		local now = route.current:get()
		return if now.name == "session" then now.session else nil
	end
end

local SKELETON_AFTER = 400
local made = 0

local function loading(): Node
	return ui.column {
		id = "chat-session-loading",
		w_full = true,
		h_full = true,
		items = "center",
		pt = "$space.8",
		px = "$space.5",
		ui.column {
			w_full = true,
			max_w = function(): number
				return prefs.conversation_width:get()
			end,
			gap = "$space.3",
			ui.row { w_full = true, justify = "end", ds.Skeleton { w = 220, h = 36, rounded = "$zeron.prose.bubble.radius" } },
			ds.Skeleton { w = 120 },
			ds.Skeleton { w_full = true },
			ds.Skeleton { w = "80%" },
			ds.Skeleton { w = "60%" },
		},
	}
end

local function Session(id: Id?): Node
	local which = resolve(id :: any)
	local function open_link(target: string)
		local chat = string.match(target, "^zeron%-chat:([%w%-_]+)$") or string.match(target, "^zeron%-navigator:([%w%-_]+)$")
		if chat then
			route.open_session(chat)
			return
		end
		local s = store.session:peek()
		local r = FileLinks.resolve(target, if s then s.cwd else nil)
		local panel: any = boundary.load("@app/screens/panel")
		local id = which()
		if r and not r.outside and panel and panel.open_file and id then
			(panel.open_file :: any)(id, r.path, route.project:peek(), { line = r.line, column = r.column, end_line = r.end_line })
		end
	end
	ui.effect(function()
		store.open(which())
	end)
	Comments.bind_review_results(which, store.messages)
	CatchUp.bind_tracker(which, store.messages, function(): any
		return store.session:get()
	end)
	-- Publish room-isolated durable visible message ID (including live end and Jump to latest).
	Follow.bind_leader_viewport(which, store.messages, shared.anchor, function(): any
		return store.session:get()
	end)
	ui.on_cleanup(function()
		ui.after(0, function()
			if route.current:peek().name ~= "session" then
				store.open(nil)
			end
		end)
	end)
	local offset = shared.offset
	local room = Dock.room(function(): number
		return shared.dock_h:get()
	end, function(): number
		return shared.dock_target:get()
	end)
	local entering: { id: string, at_end: boolean }? = nil
	ui.effect(function()
		local s = which()
		local left = shared.shown:peek()
		if s and s ~= left then
			ui.batch(function()
				local places = table.clone(shared.places:peek())
				if left then
					places[left] = shared.anchor:peek()
				end
				local back = places[s]
				shared.places:set(places)
				entering = { id = s, at_end = back == nil }
				offset:set(T.PAST_END)
				shared.anchor:set(back)
				shared.shown:set(s)
			end)
		end
	end)
	made += 1
	local waited = ui.state(`chat_session_waited_{made}`, "")
	ui.effect(function()
		local want = which()
		waited:set("")
		if want then
			ui.after(SKELETON_AFTER, function()
				if which() == want then
					waited:set(want)
				end
			end)
		end
	end)
	local kind = ui.computed(function(): string
		local s = store.session:get()
		local want = which()
		if not want then
			return "missing"
		end
		if not s or s.id ~= want or s.state == "loading" then
			return if waited:get() == want then "loading" else "waiting"
		end
		return s.state
	end)
	local session = ui.computed(function(): string?
		return which()
	end)
	local zone = shared.drop_zone("session")
	return ui.column {
		id = "chat-session",
		provide = { session = session },
		on_file_hover = zone.on_file_hover,
		on_file_drop = zone.on_file_drop,
		drop_when = zone.drop_when,
		on_drag_over = zone.on_drag_over,
		on_drag_leave = zone.on_drag_leave,
		on_hover = zone.on_hover,
		on_drop = zone.on_drop,
		w_full = true,
		h_full = true,
		min_h = 0,
		on_key = function(e): boolean
			if e.key == "Escape" and not e.shift and not e.cmd and not e.alt then
				if Follow.on_escape() then
					return true
				end
				local splits: any = boundary.load("@app/screens/shell/split")
				if splits and splits.unzoom and (splits.unzoom :: any)() == true then
					return true
				end
				return store.escape()
			end
			return false
		end,
		ui.presence(kind, function(k: string): Node
			if k == "waiting" then
				return ui.div { w_full = true, h_full = true }
			elseif k == "loading" then
				return loading()
			elseif k == "deleted" then
				return ds.EmptyState {
					icon = "trash-bin-minimalistic",
					title = ui.t("chat.session.deleted_title") :: any,
					body = ui.t("chat.session.deleted_body") :: any,
					action = {
						label = ui.t("chat.session.return_home") :: any,
						on_click = function()
							local cur_id = which()
							if cur_id then
								local splits_mod: any = boundary.load("@app/screens/shell/split")
								if splits_mod and splits_mod.evict_chat then
									splits_mod.evict_chat(cur_id)
								end
								route.forget_chat(cur_id)
							end
							route.new_chat(nil)
						end,
					},
					fill = true,
				}
			elseif k == "revoked" then
				return ds.EmptyState {
					icon = "shield-check",
					title = ui.t("chat.session.revoked_title") :: any,
					body = ui.t("chat.session.revoked_body") :: any,
					action = {
						label = ui.t("chat.session.return_home") :: any,
						on_click = function()
							local cur_id = which()
							if cur_id then
								local splits_mod: any = boundary.load("@app/screens/shell/split")
								if splits_mod and splits_mod.evict_chat then
									splits_mod.evict_chat(cur_id)
								end
								route.forget_chat(cur_id)
							end
							route.new_chat(nil)
						end,
					},
					fill = true,
				}
			elseif k == "missing" then
				return ds.EmptyState {
					icon = "chat-round-line",
					title = ui.t("chat.session.missing_title") :: any,
					body = ui.t("chat.session.missing_body") :: any,
					action = {
						label = ui.t("chat.session.new_chat") :: any,
						on_click = function()
							route.new_chat(nil)
						end,
					},
					fill = true,
				}
			elseif k == "offline" then
				return ds.EmptyState {
					icon = "wifi-off",
					title = ui.t("chat.session.offline_title") :: any,
					body = ui.t("chat.session.offline_body") :: any,
					action = {
						label = ui.t("common.retry") :: any,
						on_click = function()
							store.open(nil)
							store.open(which())
						end,
					},
					fill = true,
				}
			end
			local driver_banner_key = ui.computed(function(): string?
				if streamer.active:get() then
					return nil
				end
				local id = which()
				if not id then
					return nil
				end
				local s = store.session:get()
				local share = multiplayer.share_for(id)
				if not share or share.role ~= "driver" then
					return nil
				end
				if multiplayer.is_read_only(id) or multiplayer.is_composer_blocked(id, s) then
					return nil
				end
				local is_archived_guest = share.archived == true or (s ~= nil and s.id == id and s.archived == true)
				local is_frozen = share.frozen == true or (s ~= nil and s.id == id and s.frozen == true)
				if is_archived_guest or is_frozen then
					return nil
				end
				local odr = multiplayer.resolved_owner_driven_reason(id, share, s)
				if odr ~= nil then
					local can_fork = settings_store.features:get().driving == true
					return `owner_driven|{odr}|{tostring(can_fork)}|{id}`
				end
				return `usage|{share.host_kind}`
			end)
			local readonly_banner_key = ui.computed(function(): string?
				if streamer.active:get() then
					return nil
				end
				local id = which()
				if not id then
					return nil
				end
				local s = store.session:get()
				local share = multiplayer.share_for(id)
				local ro = multiplayer.is_composer_blocked(id, s)
				if not ro then
					return nil
				end
				local is_archived_guest = (share ~= nil and share.archived == true and share.role ~= "owner")
					or (s ~= nil and s.id == id and s.archived == true and s.role ~= "owner")
				local is_frozen = not is_archived_guest
					and ((share ~= nil and share.frozen == true) or (s ~= nil and s.id == id and s.frozen == true))
				local odr = if not is_archived_guest and not is_frozen
					then multiplayer.resolved_owner_driven_reason(id, share, s)
					else nil
				local can_fork = settings_store.features:get().driving == true
				local pol: any = settings_store.policies:get()
				local local_drivers_blocked = share ~= nil
					and share.host_kind == "local"
					and pol ~= nil
					and (pol.allowLocalHostDrivers == false or pol.allow_local_host_drivers == false)
				local can_request = not is_archived_guest
					and not is_frozen
					and odr == nil
					and ControlGrants.can_request_control(id)
					and multiplayer.supports_control_grants(id)
					and not local_drivers_blocked
				local kind_tag = if is_archived_guest
					then "archived"
					elseif is_frozen then "frozen"
					elseif odr ~= nil then "owner_driven"
					elseif share and share.host_kind == "local" then "local"
					else "viewer"
				return `{kind_tag}|{odr or ""}|{tostring(can_fork)}|{tostring(can_request)}|{id}`
			end)
			return ui.column {
				hook = "chat.transcript",
				w_full = true,
				h_full = true,
				min_h = 0,
				pb = Dock.page_pad(),
				ui.show(function(): boolean
					return not streamer.active:get()
				end, function(): Node
					return Follow.Banner(which)
				end),
				ui.show(function(): boolean
					return not streamer.active:get()
				end, function(): Node
					return ControlGrants.Banner(which)
				end),
				ui.presence(driver_banner_key, function(mode: string): Node
					if string.sub(mode, 1, 13) == "owner_driven|" then
						local odr, fork_str = string.match(mode, "^owner_driven|([^|]*)|([^|]*)|")
						local can_fork = fork_str == "true"
						local actions: { any } = {
							{
								label = locale.t("multiplayer.notes.button"),
								on_click = function()
									local panel: any = boundary.load("@app/screens/panel")
									if panel and panel.show_notes then
										panel.show_notes()
									end
								end,
							},
						}
						if can_fork then
							table.insert(actions, {
								label = locale.t("multiplayer.fork.button"),
								primary = true,
								on_click = function()
									local open_id = which()
									if open_id and open_id ~= "" then
										local modal: any = boundary.load("@app/screens/chat/fork_modal")
										if modal and modal.open_for then
											modal.open_for(open_id)
										end
									end
								end,
							})
						end
						return ui.div {
							id = "session-owner-driven-banner",
							w_full = true,
							px = "$space.4",
							pt = "$space.2",
							ds.Callout {
								tone = "warning",
								icon = "shield-check",
								title = ControlGrants.owner_driven_driver_message(odr),
								actions = actions,
							},
						}
					end
					local host = string.sub(mode, 7)
					return ui.div {
						id = "session-driver-usage",
						w_full = true,
						px = "$space.4",
						pt = "$space.2",
						ui.text {
							if host == "local" then locale.t("multiplayer.share.local_usage")
								elseif host == "org_cloud" then locale.t("multiplayer.share.org_usage")
								else locale.t("multiplayer.share.personal_usage"),
							w_full = true,
							text_size = "$font.size.sm",
							color = "$text.secondary",
						},
					}
				end),
				ui.presence(readonly_banner_key, function(mode: string): Node
					local kind_tag, odr_str, fork_str, req_str = string.match(mode, "^([^|]*)|([^|]*)|([^|]*)|([^|]*)|")
					local is_archived_guest = kind_tag == "archived"
					local is_frozen = kind_tag == "frozen"
					local is_owner_driven = kind_tag == "owner_driven"
					local odr = if odr_str ~= nil and odr_str ~= "" then odr_str else nil
					local can_fork = fork_str == "true"
					local can_request = req_str == "true"
					local actions: { any } = {}
					if not is_archived_guest then
						table.insert(actions, {
							label = locale.t("multiplayer.notes.button"),
							on_click = function()
								local panel: any = boundary.load("@app/screens/panel")
								if panel and panel.show_notes then
									panel.show_notes()
								end
							end,
						})
					end
					if can_request then
						table.insert(actions, {
							label = locale.t("multiplayer.control.request_button"),
							on_click = function()
								local open_id = which()
								if open_id and open_id ~= "" then
									ControlGrants.open_request_modal(open_id)
								end
							end,
						})
					end
					if can_fork then
						table.insert(actions, {
							label = locale.t("multiplayer.fork.button"),
							primary = true,
							on_click = function()
								local open_id = which()
								if open_id and open_id ~= "" then
									local modal: any = boundary.load("@app/screens/chat/fork_modal")
									if modal and modal.open_for then
										modal.open_for(open_id)
									end
								end
							end,
						})
					end
					if is_owner_driven then
						return ui.div {
							id = "session-readonly-banner",
							w_full = true,
							px = "$space.4",
							pt = "$space.2",
							ds.Callout {
								tone = "info",
								icon = "eye",
								title = ControlGrants.owner_driven_viewer_message(odr),
								actions = if #actions > 0 then actions else nil,
							},
						}
					end
					return ui.div {
						id = "session-readonly-banner",
						w_full = true,
						px = "$space.4",
						pt = "$space.2",
						ds.Banner {
							tone = if is_archived_guest then "neutral" elseif is_frozen then "warning" else "info",
							icon = if is_archived_guest then "archive-minimalistic" elseif is_frozen then "shield-check" else "eye",
							title = if is_archived_guest
								then locale.t("multiplayer.readonly.archived_banner")
								elseif is_frozen then locale.t("multiplayer.readonly.frozen_banner")
								elseif kind_tag == "local" then locale.t("multiplayer.readonly.local_banner")
								else locale.t("multiplayer.readonly.viewer_banner"),
							actions = if #actions > 0 then actions else nil,
						},
					}
				end),
				ui.column {
					w_full = true,
					grow = 1,
					min_h = 0,
					relative = true,
					T.Transcript {
						measure = function(): number
							return Dock.measure(true)
						end,
						side = Dock.THREAD_SIDE,
						fade_lead = 12,
						messages = store.messages,
						after_message = Comments.rows(which, store.messages),
						offset = offset,
						keep = shared.anchor,
						session = shared.shown,
						was_at_end = function(id: string): boolean?
							return if entering and entering.id == id then entering.at_end else nil
						end,
						foot = room.foot,
						foot_target = room.foot_target,
						beside = function(): number?
							return shared.pill_width_of("waiting", "window"):get()
						end,
						on_jump_width = shared.pill_teller("jump", "page"),
						draft = store.draft,
						compact = function(): boolean
							return prefs.compact_transcript:get()
						end,
						on_mention = shared.mention,
						chat_of = shared.chat_of,
						open_sender = function(chat: string, title: string)
							local s = which()
							if s then
								lanes.open(s, { kind = "side_chat", id = chat, title = title })
							end
						end,
						turn_state = TurnGlue.of(function(): any
							return store.session:get()
						end, store.messages),
						on_retry = function(message: string)
							local s = which()
							if s then
								store.retry(s, message)
							end
						end,
						on_attach = shared.attach_quote,
						on_comment = function(target: T.CommentTarget)
							Comments.select_target(which(), target, store.session:peek())
						end,
						on_comment_diff = function(target: T.DiffCommentTarget)
							Comments.select_anchor(which(), {
								kind = "diff",
								file_path = target.file_path,
								start_line = target.start_line,
								end_line = target.end_line,
								side = target.side,
								hunk_header = target.hunk_header,
								excerpt = target.excerpt,
								revision = target.message_id,
							}, nil, store.session:peek())
						end,
						on_point_diff = function(target: T.DiffPointTarget)
							local cid = which()
							if not cid or cid == "" then
								return
							end
							local tid = target.tool_id or target.message_id or ""
							if tid == "" then
								return
							end
							Follow.publish_viewport(cid, {
								kind = "diff",
								message_id = target.message_id,
								artifact_id = tid,
								file_path = target.file_path,
								hunk_header = target.hunk_header,
								line = target.line,
								revision = target.message_id,
							})
							Follow.publish_pointer(cid, {
								kind = "diff",
								target_id = tid,
								subtarget = target.file_path,
								revision = target.message_id,
								x = target.x,
								y = target.y,
								rect = target.rect,
								label = target.label,
							})
						end,
						diff_pointer_overlay = function(ctx: T.DiffOverlayContext): Node?
							local tid = ctx.tool_id or ctx.message_id
							if not tid or tid == "" then
								return nil
							end
							return PointerOverlay.View {
								chat_id = which,
								kind = "diff",
								target_id = function(): string?
									return tid
								end,
								revision = function(): string?
									return ctx.message_id
								end,
								subtarget = function(): string?
									return ctx.file_path
								end,
								overlay_id = `live-pointer-overlay-diff-{tid}`,
							}
						end,
						diff_follow_target = function(): T.DiffFollowTarget?
							local cid = which()
							local target = Follow.diff_follow_target:get()
							if target and cid and target.chat_id == cid then
								return target
							end
							return nil
						end,
						on_user_scroll = function()
							Follow.on_local_scroll(which())
						end,
						can_comment = function(): boolean
							return Comments.can_comment(which(), store.session:get())
						end,
						on_react = function(message_id: string)
							Reactions.toggle_picker(which(), message_id, store.session:peek())
						end,
						can_react = function(): boolean
							return Reactions.can_react(which(), store.session:get())
						end,
						reactions_bar = Reactions.bar(which, function(): any
							return store.session:get()
						end),
						scroll_to = Follow.bind_scroll(
							which,
							store.messages,
							Comments.bind_jump(which, store.messages, function(): any
								return store.session:get()
							end)
						),
						comment_rect = function(comment_id: string): { y: number?, height: number? }?
							return Comments.comment_rect(which(), comment_id)
						end,
						highlighted = function(): string?
							return Comments.highlighted_message(which())
						end,
						pictures = pictures,
						sent_pictures = sent_pictures,
						on_open_subagent = function(sub: any)
							local s = which()
							if s then
								lanes.open_subagent(s, sub)
							end
						end,
						open_link = open_link,
						link_chip = LinkChips(function(): any
							return store.session:peek()
						end),
						link_menu = LinkMenu(open_link, function(): any
							return store.session:peek()
						end),
						find = Find.marks(),
					},
					Find.Bar(),
				},
			}
		end, { w_full = true, grow = 1, min_h = 0 }),
		lanes.Overlay(),
	}
end

return Session
