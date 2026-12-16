--!strict

local auth = require("@account/auth")
local multiplayer = require("@account/multiplayer")
local route = require("@app/screens/shell/route")
local settings_store = require("@app/screens/settings/store")
local MentionAccess = require("@app/screens/chat/mention_access")
local SendDestination = require("@app/screens/chat/send_destination")
local Comments = require("@app/screens/chat/thread_comments")
local chat_store = require("@app/screens/chat/store")
local ds = require("@ds")
local comment_ds = require("@ds/comment")
local locale = require("@ds/locale")

local M = {}

local function resolve_chat_id(props: { session: any }): string?
	local s = props.session
	if type(s) == "function" then
		local v = s()
		if type(v) == "string" and v ~= "" then
			return v
		elseif type(v) == "table" and type(v.id) == "string" and v.id ~= "" then
			return v.id
		end
	elseif type(s) == "string" and s ~= "" then
		return s
	elseif type(s) == "table" and type(s.id) == "string" and s.id ~= "" then
		return s.id
	end
	local rs = route.session:get()
	return if rs then rs.id else nil
end

local function trailing_mention_query(text: string): string?
	local q = string.match(text, "^@([%w_%-%.]*)$")
	if q ~= nil then
		return q
	end
	return string.match(text, "%s@([%w_%-%.]*)$")
end

local function trim(text: string): string
	return string.match(text, "^%s*(.-)%s*$") or ""
end

local function collect_mentions(body: string, picked: { string }, members: { any }, my_id: string?): { string }
	local seen: { [string]: boolean } = {}
	local out: { string } = {}
	for _, uid in picked do
		if uid ~= "" and not seen[uid] then
			seen[uid] = true
			table.insert(out, uid)
		end
	end
	for token in string.gmatch(` {body}`, "%s@([%w_%-%.]+)") do
		local q = string.lower((string.gsub(token, "%.+$", "")))
		for _, m in members do
			local uid = multiplayer.member_user_id(m, my_id)
			if uid and not seen[uid] then
				local tok = string.lower(multiplayer.mention_handle(m, my_id))
				if tok == q or string.lower(uid) == q then
					seen[uid] = true
					table.insert(out, uid)
				end
			end
		end
	end
	return out
end

local function current_org_id(): string?
	local a = auth.account:peek() :: any
	return if type(a) == "table" then a.organization_id else nil
end

local function note_error_message(err: any): string
	local s = if type(err) == "table" and type(err.message) == "string"
		then err.message
		elseif type(err) == "string" then err
		else ""
	if s == "stale" then
		return locale.s("multiplayer.error.stale")
	elseif s == "offline" then
		return locale.s("multiplayer.error.offline")
	elseif s == "forbidden" then
		return locale.s("multiplayer.error.forbidden")
	elseif s == "frozen" then
		return locale.s("multiplayer.error.frozen")
	end
	return locale.s("multiplayer.error.generic")
end

function M.Tab(props: { session: any, key: string?, tab: any?, inline: boolean?, messages: any? }): Node
	local inline = props.inline == true
	local draft = ui.use_state("")
	local edit_draft = ui.use_state("")
	local editing_id = ui.use_state(nil :: string?)
	local selected_mentions = ui.use_state({} :: { string })
	local picker_forced = ui.use_state(false)
	local busy = ui.use_state(false)
	local error_msg = ui.use_state(nil :: any)

	ui.effect(function()
		if auth.signed_in:get() and #settings_store.members:peek() == 0 then
			settings_store.load_members()
		end
	end)

	local chat_id = ui.computed(function(): string?
		return resolve_chat_id(props)
	end)

	local reactive_org_id = ui.computed(function(): string?
		local a = auth.account:get() :: any
		return if type(a) == "table" then a.organization_id else nil
	end)

	local comments = ui.computed(function(): { multiplayer.ChatComment }
		return multiplayer.comments_for(chat_id:get())
	end)

	local comments_state = multiplayer.comments_state

	local mention_index = ui.use_state(1)

	local function ensure_members_loaded()
		if #settings_store.members:peek() > 0 or not auth.signed_in:peek() then
			return
		end
		local st = settings_store.status:peek()
		if settings_store.org:peek() == nil then
			if st.orgs ~= "loading" then
				settings_store.load_orgs(function(ok: boolean)
					if ok and #settings_store.members:peek() == 0 and settings_store.status:peek().members ~= "loading" then
						settings_store.load_members()
					end
				end)
			end
		elseif st.members ~= "loading" then
			settings_store.load_members()
		end
	end

	local mention_query = ui.computed(function(): string?
		return trailing_mention_query(draft:get())
	end)

	local mention_candidates = ui.computed(function(): { any }
		local q = mention_query:get()
		local show = picker_forced:get() or q ~= nil
		if not show then
			return {}
		end
		local query = string.lower(q or "")
		local members = settings_store.members:get()
		local out: { any } = {}
		for _, m in members do
			if inline and #out >= 5 then break end
			if query == "" then
				table.insert(out, m)
			else
				local name_l = string.lower(tostring(m.name or ""))
				local handle_l = string.lower(tostring(m.username or m.handle or ""))
				local email_l = string.lower(tostring(m.email or ""))
				if string.find(name_l, query, 1, true)
					or string.find(handle_l, query, 1, true)
					or string.find(email_l, query, 1, true)
				then
					table.insert(out, m)
				end
			end
		end
		return out
	end)

	local last_mention_key = ""
	ui.effect(function()
		local q = mention_query:get()
		if q ~= nil then
			ensure_members_loaded()
		end
		local forced = picker_forced:get()
		local list = mention_candidates:get()
		local key = `{if forced then "1" else "0"}:{q or ""}:{#list}`
		if key ~= last_mention_key then
			last_mention_key = key
			mention_index:set(1)
		elseif #list > 0 and mention_index:peek() > #list then
			mention_index:set(1)
		end
	end)

	local last_commenting = ui.use_state(false)
	local prev_scope: string? = nil
	ui.effect(function()
		local id = chat_id:get()
		local org = reactive_org_id:get()
		local scope = `{id or ""}:{org or ""}`
		if prev_scope ~= nil and prev_scope ~= scope then
			draft:set("")
			busy:set(false)
			error_msg:set(nil)
			editing_id:set(nil)
			edit_draft:set("")
			selected_mentions:set({})
			picker_forced:set(false)
			last_commenting:set(false)
		end
		prev_scope = scope
	end)

	local function same_scope(req_chat: string, req_org: string?): boolean
		return chat_id:peek() == req_chat and current_org_id() == req_org
	end

	ui.effect(function()
		local id = chat_id:get()
		local typing = trim(draft:get()) ~= ""
		local is_shared = id ~= nil and multiplayer.share_for(id) ~= nil
		if is_shared and id and typing ~= last_commenting:peek() then
			last_commenting:set(typing)
			pcall(multiplayer.set_presence, id, if typing then "commenting" else "viewing")
		end
	end)

	local function insert_mention(member: any)
		local me: any = auth.user:peek()
		local my_id = if me and type(me.id) == "string" then me.id else nil
		local uid = multiplayer.member_user_id(member, my_id)
		local token = multiplayer.mention_handle(member, my_id)
		local cur = draft:peek()
		local replaced, count = string.gsub(cur, "^@([%w_%-%.]*)$", `@{token} `, 1)
		if count == 0 then
			replaced, count = string.gsub(cur, "(%s)@([%w_%-%.]*)$", `%1@{token} `, 1)
		end
		if count > 0 then
			draft:set(replaced)
		else
			local sep = if cur ~= "" and not string.match(cur, "%s$") then " " else ""
			draft:set(`{cur}{sep}@{token} `)
		end
		if uid and uid ~= "" then
			local next_mentions = table.clone(selected_mentions:peek())
			if not table.find(next_mentions, uid) then
				table.insert(next_mentions, uid)
				selected_mentions:set(next_mentions)
			end
		end
		picker_forced:set(false)
		mention_index:set(1)
	end

	-- A picker selection stops authorizing an invitation when its token disappears.
	local function still_picked(): { string }
		local picked = selected_mentions:get()
		if #picked == 0 then return {} end
		local tokens: { [string]: boolean } = {}
		for token in string.gmatch(" " .. draft:get(), "%s@([%w_%.%-]+)") do
			tokens[string.lower((string.gsub(token, "%.+$", "")))] = true
		end
		local live = {}
		local me: any = auth.user:get()
		for _, m in settings_store.members:get() do
			local uid = multiplayer.member_user_id(m, me and me.id)
			if uid and table.find(picked, uid) and tokens[string.lower(multiplayer.mention_handle(m, me and me.id))] then
				table.insert(live, uid)
			end
		end
		return live
	end
	ui.effect(function()
		local live = still_picked()
		if #live < #selected_mentions:peek() then selected_mentions:set(live) end
	end)
	local access_plan = ui.computed(function(): MentionAccess.Plan?
		return MentionAccess.plan(chat_id:get(), still_picked(), chat_store.session:get())
	end)

	local function submit_note()
		local id = chat_id:peek()
		local body = trim(draft:peek())
		if not id or id == "" or body == "" or busy:peek() then
			return
		end
		local sh = multiplayer.peek_share_for(id)
		if inline and (not sh or sh.frozen or sh.role ~= "viewer") then
			error_msg:set(note_error_message("stale"))
			return
		end
		local messages = props.messages or chat_store.messages
		local session = chat_store.session:peek()
		local anchor = if props.messages or (session and session.id == id) then Comments.anchor(messages) else nil
		local original = draft:peek()
		local invitation = access_plan:peek()
		local req_chat = id
		local req_org = current_org_id()
		local me: any = auth.user:peek()
		local my_id = if me and type(me.id) == "string" then me.id else nil
		local mentions = collect_mentions(body, still_picked(), settings_store.members:peek(), my_id)
		busy:set(true)
		error_msg:set(nil)
		multiplayer
			.post_comment(id, body, { mentions = mentions, reply_to_message_id = anchor })
			:after(function()
				MentionAccess.sent(req_chat, invitation)
				if not same_scope(req_chat, req_org) then
					return
				end
				busy:set(false)
				if draft:peek() ~= original then return end
				draft:set("")
				selected_mentions:set({})
				picker_forced:set(false)
			end, function(err: any)
				if not same_scope(req_chat, req_org) then
					return
				end
				busy:set(false)
				error_msg:set(note_error_message(err))
			end)
	end

	local function comment_row(comment: multiplayer.ChatComment): Node
		return ui.presence(function(): string
			local share = multiplayer.share_for(chat_id:get())
			return `{if share then share.role else ""}:{tostring(share and share.frozen)}:{comment.id}:{tostring(editing_id:get() == comment.id)}:{tostring(comment.edited_at)}:{comment.body}`
		end, function(): Node
			local members = settings_store.members:get()
			local me: any = auth.user:get()
			local my_id = if me and type(me.id) == "string" then me.id else nil
			local author = multiplayer.resolve_member(comment.author_user_id, members, me)
			local mine = my_id ~= nil and comment.author_user_id == my_id
			local is_editing = editing_id:get() == comment.id
			local is_edited = comment.edited_at ~= nil and comment.edited_at ~= "" and comment.edited_at ~= false

			local edit_content: Node? = if is_editing
				then ui.column {
					w_full = true,
					gap = "$space.2",
					ui.div {
						id = `team-note-edit-input-{comment.id}`,
						w_full = true,
						ds.TextArea {
							w_full = true,
							value = edit_draft,
							label = locale.t("multiplayer.notes.edit_placeholder"),
							rows = 2,
							max_rows = 5,
							placeholder = locale.t("multiplayer.notes.edit_placeholder"),
						},
					},
					ui.row {
						gap = "$space.2",
						items = "center",
						ds.Button {
							id = `team-note-save-{comment.id}`,
							size = "xs",
							tone = "primary",
							on_click = function()
								local id = chat_id:peek()
								local body = trim(edit_draft:peek())
								if not id or body == "" or busy:peek() then
									return
								end
								local req_chat = id
								local req_org = current_org_id()
								busy:set(true)
								error_msg:set(nil)
								multiplayer
									.edit_comment(id, comment.id, body)
									:after(function()
										if not same_scope(req_chat, req_org) then
											return
										end
										busy:set(false)
										editing_id:set(nil)
										edit_draft:set("")
									end, function(err: any)
										if not same_scope(req_chat, req_org) then
											return
										end
										busy:set(false)
										error_msg:set(note_error_message(err))
									end)
							end,
							locale.t("multiplayer.notes.save"),
						},
						ds.Button {
							id = `team-note-cancel-{comment.id}`,
							size = "xs",
							tone = "ghost",
							on_click = function()
								editing_id:set(nil)
								edit_draft:set("")
							end,
							locale.t("multiplayer.notes.cancel"),
						},
					},
				}
				else nil

			local actions: { comment_ds.Action }? = if mine
				then {
					{
						id = `team-note-edit-{comment.id}`,
						icon = "pen",
						label = locale.t("multiplayer.notes.edit"),
						on_click = function()
							editing_id:set(comment.id)
							edit_draft:set(comment.body)
						end,
					},
					{
						id = `team-note-delete-{comment.id}`,
						icon = "trash-bin-minimalistic",
						label = locale.t("multiplayer.notes.delete"),
						danger = true,
						on_click = function()
							local id = chat_id:peek()
							if not id or busy:peek() then
								return
							end
							local req_chat = id
							local req_org = current_org_id()
							busy:set(true)
							error_msg:set(nil)
							multiplayer
								.delete_comment(id, comment.id)
								:after(function()
									if not same_scope(req_chat, req_org) then
										return
									end
									busy:set(false)
									if editing_id:peek() == comment.id then
										editing_id:set(nil)
									end
								end, function(err: any)
									if not same_scope(req_chat, req_org) then
										return
									end
									busy:set(false)
									error_msg:set(note_error_message(err))
								end)
						end,
					},
				}
				else nil

			local share = multiplayer.share_for(chat_id:get())
			if not mine and Comments.can_review(share) then
				local org = current_org_id()
				actions = {
					{
						id = `team-note-review-{comment.id}`,
						icon = "pen",
						label = locale.t("multiplayer.notes.review"),
						on_click = function()
							local id = comment.chat_id
							if not same_scope(id, org) then return end
							Comments.review(comment, author.name)
						end,
					},
				}
			end

			return ui.div {
				id = `team-note-{comment.id}`,
				w_full = true,
				ds.CommentCard {
					author = {
						id = author.user_id,
						name = author.name,
						src = author.avatar,
					},
					at = multiplayer.parse_timestamp(comment.created_at),
					body = comment.body,
					mine = mine,
					edited = is_edited,
					actions = actions :: any,
					content = edit_content,
				},
			}
		end)
	end

	local input = ui.column {
		w_full = true,
		shrink = 0,
		gap = "$space.2",
		ui.show(function(): boolean
			return #mention_candidates:get() > 0 or picker_forced:get()
		end, ui.column {
			id = if inline then "inline-comment-mention-picker" else "team-notes-mention-picker",
			w_full = true,
			shrink = 0,
			p = "$space.1",
			rounded = "$radius.md",
			bg = "$surface.raised",
			border = "$border.subtle",
			gap = "$space.1",
			ui.each(mention_candidates, function(member: any): Node
				local me: any = auth.user:peek()
				local my_id = if me and type(me.id) == "string" then me.id else nil
				local uid = multiplayer.member_user_id(member, my_id) or ""
				local who = multiplayer.resolve_member(uid, settings_store.members:get(), me)
				local function is_selected(): boolean
					local list = mention_candidates:get()
					local idx = mention_index:get()
					return list[idx] == member
				end
				return ui.button {
					id = if inline then `inline-comment-mention-{uid}` else `team-note-mention-{uid}`,
					role = "option",
					selected = is_selected,
					w_full = true,
					px = "$space.2",
					py = "$space.1",
					rounded = "$radius.sm",
					cursor = "pointer",
					bg = function(): string
						return if is_selected() then "$hover" else "#00000000"
					end,
					border = 0,
					hover = {},
					active = { bg = "$pressed" },
					focus = { outline = 0, border = 0 },
					label = who.name,
					on_hover = function(inside: boolean)
						if inside then
							local pos = table.find(mention_candidates:peek(), member)
							if pos then
								mention_index:set(pos)
							end
						end
					end,
					on_click = function()
						insert_mention(member)
					end,
					ds.Person {
						id = who.user_id,
						name = who.name,
						src = who.avatar,
						detail = `@{multiplayer.mention_handle(member, my_id)}`,
						size = 20,
					},
				}
			end, {
				key = function(member: any): string
					return multiplayer.member_user_id(member) or tostring(member.name or "")
				end,
			}),
			ui.show(function(): boolean
				return #mention_candidates:get() == 0 and picker_forced:get()
			end, ui.row {
				id = if inline then "inline-comment-mention-empty" else "team-notes-mention-empty",
				w_full = true,
				px = "$space.2",
				py = "$space.1",
				items = "center",
				ui.text {
					function(): string
						local st = settings_store.status:get()
						if st.orgs == "loading" or st.members == "loading" then
							return locale.s("ds.mention_launcher.loading")
						end
						return locale.s("ds.mention_launcher.empty.people")
					end,
					literal = true,
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
			}),
		}),
		if not inline then ui.div { h = 1, w_full = true, shrink = 0, bg = "$border.subtle" } else nil,
		ui.column {
			w_full = true,
			shrink = 0,
			gap = "$space.2",
			pt = "$space.2",
			ui.row {
				id = if inline then "inline-comment-destination" else "team-notes-destination",
				class = "composer-destination",
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.row {
					shrink = 0,
					items = "center",
					gap = "$space.1",
					px = "$space.2",
					py = "$zeron.space.hair",
					rounded = "$radius.full",
					bg = "$zeron.secondary.bg",
					color = "$text.secondary",
					ds.Icon { name = "eye-closed", size = 12 },
					ui.text {
						function(): string
							return SendDestination.team_note(inline, nil).badge
						end,
						literal = true,
						shrink = 0,
						text_size = "$font.size.xs",
						weight = "$font.weight.medium",
					},
				},
				ui.text {
					function(): string
						return SendDestination.team_note(inline, nil).detail
					end,
					literal = true,
					grow = 1,
					min_w = 0,
					wrap = true,
					text_size = "$font.size.xs",
					color = "$text.secondary",
				},
			},
			ui.show(function(): boolean return access_plan:get() ~= nil end, ui.text {
				id = if inline then "inline-comment-invite-hint" else "team-notes-invite-hint",
				function(): string
					local plan = access_plan:get()
					return if plan then MentionAccess.hint(plan) else ""
				end,
				literal = true,
				text_size = "$font.size.sm",
				color = "$text.secondary",
				wrap = true,
			}),
			ui.div {
				id = if inline then "inline-comment-input-wrap" else "team-notes-input-wrap",
				w_full = true,
				ds.TextArea {
					w_full = true,
					value = draft,
					label = locale.t(if inline then "multiplayer.notes.comment" else "multiplayer.notes.input_label"),
					placeholder = locale.t(if inline then "multiplayer.notes.inline_placeholder" else "multiplayer.notes.placeholder"),
					rows = if inline then 1 else 2,
					max_rows = 5,
					on_key = function(e: any): boolean
						local list = mention_candidates:peek()
						if #list == 0 then
							if inline and e.key == "Enter" and not e.shift and not e.alt then
								submit_note()
								return true
							end
							if e.key == "Escape" and picker_forced:peek() then
								picker_forced:set(false)
								return true
							end
							return false
						end
						if e.key == "ArrowDown" or e.key == "ArrowUp" then
							local step = if e.key == "ArrowDown" then 1 else -1
							mention_index:set((mention_index:peek() - 1 + step) % #list + 1)
							return true
						elseif (e.key == "Enter" and not e.cmd) or e.key == "Tab" then
							local chosen = list[mention_index:peek()] or list[1]
							if chosen then
								insert_mention(chosen)
								return true
							end
						elseif e.key == "Escape" then
							picker_forced:set(false)
							return true
						end
						return false
					end,
					on_submit = function()
						submit_note()
					end,
				},
			},
			ui.show(function(): boolean
				return error_msg:get() ~= nil
			end, ui.text {
				function(): any
					return error_msg:get() or ""
				end,
				text_size = "$font.size.xs",
				color = "$zeron.destructive.ink",
			}),
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ds.Button {
					id = if inline then "inline-comment-mention-btn" else "team-notes-mention-btn",
					size = "xs",
					tone = "ghost",
					on_click = function()
						local next_open = not picker_forced:peek()
						picker_forced:set(next_open)
						if next_open then
							ensure_members_loaded()
						end
					end,
					locale.t("multiplayer.notes.mention_btn"),
				},
				ui.div { grow = 1 },
				ds.Button {
					id = if inline then "inline-comment-post-btn" else "team-notes-post-btn",
					size = "sm",
					tone = "primary",
					disabled = function(): boolean
						local id = chat_id:get()
						return busy:get() or not id or trim(draft:get()) == ""
					end,
					busy = busy,
					on_click = submit_note,
					locale.t(if inline then "multiplayer.notes.post_comment" else "multiplayer.notes.post"),
				},
			},
		},
	}
	if inline then
		return ui.column {
			id = "inline-comment-composer",
			w_full = true,
			rounded = "$radius.lg",
			p = "$space.2",
			bg = "$surface.raised",
			border = "$border.subtle",
			input,
		}
	end

	return ui.column {
		id = "team-notes-panel",
		w_full = true,
		h_full = true,
		min_h = 0,
		gap = "$space.2",
		p = "$space.3",
		ui.div {
			id = "team-notes-agent-notice",
			w_full = true,
			shrink = 0,
			ds.Banner {
				tone = "info",
				icon = "eye-closed",
				title = locale.t("multiplayer.notes.private_notice"),
			},
		},
		ui.show(function(): boolean
			return comments_state:get() == "disconnected"
		end, ui.div {
			id = "team-notes-disconnected-banner",
			w_full = true,
			shrink = 0,
			ds.Banner {
				tone = "warning",
				icon = "wifi-off",
				title = locale.t("multiplayer.notes.disconnected_banner"),
				action = {
					label = locale.t("common.retry"),
					on_click = function()
						multiplayer.retry_active()
					end,
				},
			},
		}),
		ui.show(function(): boolean
			return comments_state:get() == "failed"
		end, ui.div {
			id = "team-notes-failed-callout",
			w_full = true,
			shrink = 0,
			ds.Callout {
				tone = "danger",
				title = locale.t("multiplayer.notes.failed_title"),
				body = locale.t("multiplayer.notes.failed_body"),
				action = {
					label = locale.t("common.retry"),
					primary = true,
					on_click = function()
						multiplayer.retry_active()
					end,
				},
			},
		}),
		ui.scroll {
			id = "team-notes-stream",
			grow = 1,
			w_full = true,
			min_h = 0,
			overscroll = "contain",
			ui.column {
				w_full = true,
				gap = "$space.2",
				ui.show(function(): boolean
					return comments_state:get() == "loading"
				end, ui.row {
					id = "team-notes-loading",
					w_full = true,
					items = "center",
					justify = "center",
					gap = "$space.2",
					py = "$space.4",
					ds.ProgressRing { size = 14, tone = "neutral", label = locale.t("multiplayer.notes.loading") },
					ui.text {
						locale.t("multiplayer.notes.loading"),
						text_size = "$font.size.sm",
						color = "$text.secondary",
					},
				}),
				ui.each(comments, comment_row, {
					key = function(c: multiplayer.ChatComment): string
						return `{c.id}:{c.seq}:{tostring(c.edited_at)}:{c.body}`
					end,
				}),
				ui.show(function(): boolean
					local st = comments_state:get()
					return #comments:get() == 0 and st ~= "loading" and st ~= "disconnected" and st ~= "failed"
				end, ui.div {
					id = "team-notes-empty",
					w_full = true,
					py = "$space.6",
					ds.EmptyState {
						icon = "chat-round-line",
						size = "sm",
						title = locale.t("multiplayer.notes.empty_title") :: any,
						body = locale.t("multiplayer.notes.empty_body") :: any,
					},
				}),
			},
		},
		input,
	}
end

-- A separate draft and send path prevent a comment becoming a prompt on promotion.
function M.with_viewer_input(id: () -> string?, viewer: () -> boolean, messages: any, agent: Node, resize: ((size: { w: number, h: number }) -> ())?): Node
	return ui.column {
		w_full = true,
		ui.show(function(): boolean return not viewer() end, agent),
		ui.presence(function(): string?
			return if viewer() then id() else nil
		end, function(chat: string): Node
			return ui.column {
				w_full = true,
				on_resize = resize,
				M.Tab { session = chat, inline = true, messages = messages },
			}
		end),
	}
end

return M
