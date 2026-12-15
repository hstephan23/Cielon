test("comment layout: viewer comments and Team Notes fill the available width", function()
	local app = mount("shell_fixture.luau")
	local function bounds(target: string): (number, number)
		local x, w = app:tree(target):match("^%s*@%d+[^\n]- ([%-%d.]+),[%-%d.]+ ([%d.]+)x[%d.]+")
		return tonumber(x) :: number, tonumber(w) :: number
	end
	local function check_field(wrap: string)
		local x, w = bounds(wrap)
		local tx, tw = bounds(wrap .. " >> role:textbox")
		local left, right = tx - x, x + w - tx - tw
		if left < 0 or left > 20 or math.abs(left - right) > 1 then
			error(`{wrap} has textbox insets of {left} and {right}`)
		end
	end
	local function check_inline()
		check_field("#inline-comment-input-wrap")
		local x, w = bounds("#thread-comment-note_101")
		local cx, cw = bounds("#inline-comment-composer")
		if math.abs(cx - x) > 1 or math.abs(cw - w) > 1 then
			error(`Composer spans {cx}–{cx + cw}, comment spans {x}–{x + w}`)
		end
	end

	app:resize(1380, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	app:command("multiplayer_stub.seed_default")
	app:frames(20)
	app:click("#shared-row-sh_direct_viewer")
	app:frames(25)
	app:fill("#inline-comment-input-wrap >> role:textbox", "What is the purpose of this application?")
	app:key("Return")
	app:frames(40)
	check_inline()
	app:resize(886, 800)
	app:frames(40)
	check_inline()

	app:resize(1420, 900)
	app:frames(40)
	app:click('#session-readonly-banner >> role:button "Team Notes"')
	app:frames(35)
	check_field("#team-notes-input-wrap")
	app:hover("#team-note-note_101")
	app:frames(5)
	app:click("#team-note-edit-note_101")
	app:frames(25)
	check_field("#team-note-edit-input-note_101")
	app:resize(886, 800)
	app:frames(40)
	check_field("#team-notes-input-wrap")
	check_field("#team-note-edit-input-note_101")
end)
