--!strict
-- Canonical Fleet mention link helpers (`zeron-role:<slug>` and `zeron-navigator:<chat_id>`),
-- display names, icons, parsing, and plain-text canonicalization.

local Icon = require("@ds/icon")

local M = {}

M.ROLE_SCHEME = "zeron-role:"
M.NAVIGATOR_SCHEME = "zeron-navigator:"
M.NAVIGATOR_ICON = "star" :: Icon.Name

function M.valid_role(slug: any): boolean
	return type(slug) == "string"
		and #slug >= 1
		and #slug <= 64
		and string.match(slug, "^[a-z0-9][a-z0-9_%-]*$") ~= nil
end

function M.valid_chat_id(id: any): boolean
	return type(id) == "string"
		and #id >= 1
		and #id <= 128
		and string.match(id, "^[%w_%-]+$") ~= nil
end

local function escape_label(raw: string): string
	local one_line = string.match((string.gsub(raw, "%s+", " ")), "^%s*(.-)%s*$") or ""
	return (string.gsub(one_line, "[\\%[%]`]", function(c: string): string
		return "\\" .. c
	end))
end

local function with_at(raw: string): string
	if string.sub(raw, 1, 1) == "@" then
		return raw
	end
	return "@" .. raw
end

function M.role_link(slug: string, label: string?): string?
	if not M.valid_role(slug) then
		return nil
	end
	local raw = if type(label) == "string" and label ~= "" then label else slug
	return `[{escape_label(with_at(raw))}]({M.ROLE_SCHEME}{slug})`
end

function M.navigator_link(chat_id: string, label: string?): string?
	if not M.valid_chat_id(chat_id) then
		return nil
	end
	local raw = if type(label) == "string" and label ~= "" then label else "navigator"
	return `[{escape_label(with_at(raw))}]({M.NAVIGATOR_SCHEME}{chat_id})`
end

function M.parse_role(target: any): string?
	if type(target) ~= "string" then
		return nil
	end
	local slug = string.match(target, "^zeron%-role:(.+)$")
	return if slug and M.valid_role(slug) then slug else nil
end

function M.parse_navigator(target: any): string?
	if type(target) ~= "string" then
		return nil
	end
	local id = string.match(target, "^zeron%-navigator:(.+)$")
	return if id and M.valid_chat_id(id) then id else nil
end

local SPECIAL_WORDS: { [string]: string } = {
	ui = "UI",
	ux = "UX",
	api = "API",
	qa = "QA",
	ios = "iOS",
	macos = "macOS",
	css = "CSS",
	html = "HTML",
	sql = "SQL",
	db = "DB",
	ci = "CI",
	cd = "CD",
	ml = "ML",
	ai = "AI",
	cli = "CLI",
	sdk = "SDK",
	mcp = "MCP",
	perf = "Perf",
	["and"] = "&",
}

function M.role_display_name(slug: string): string
	if type(slug) ~= "string" or slug == "" then
		return ""
	end
	local words: { string } = {}
	for part in string.gmatch(slug, "[^%-_]+") do
		local lower = string.lower(part)
		local special = SPECIAL_WORDS[lower]
		if special then
			table.insert(words, special)
		else
			table.insert(words, string.upper(string.sub(lower, 1, 1)) .. string.sub(lower, 2))
		end
	end
	return if #words > 0 then table.concat(words, " ") else slug
end

function M.role_icon(slug: string): Icon.Name
	local lower = if type(slug) == "string" then string.lower(slug) else ""
	if
		string.find(lower, "visual", 1, true)
		or string.find(lower, "design", 1, true)
		or string.find(lower, "style", 1, true)
		or string.find(lower, "theme", 1, true)
		or string.match(lower, "^ui[%-%_]") ~= nil
		or string.match(lower, "[%-%_]ui$") ~= nil
		or string.match(lower, "[%-%_]ui[%-%_]") ~= nil
		or lower == "ui"
		or lower == "ux"
	then
		return "palette"
	elseif
		string.find(lower, "review", 1, true)
		or string.find(lower, "audit", 1, true)
		or string.find(lower, "secur", 1, true)
	then
		return "shield-check"
	elseif
		string.find(lower, "scout", 1, true)
		or string.find(lower, "research", 1, true)
		or string.find(lower, "explor", 1, true)
		or string.find(lower, "search", 1, true)
	then
		return "search"
	elseif string.find(lower, "test", 1, true) or lower == "qa" or string.match(lower, "^qa[%-%_]") ~= nil then
		return "action-test"
	elseif string.find(lower, "debug", 1, true) or string.find(lower, "bug", 1, true) then
		return "action-debug"
	elseif string.find(lower, "integrat", 1, true) or string.find(lower, "merge", 1, true) then
		return "git-merge"
	elseif string.find(lower, "build", 1, true) or string.find(lower, "deploy", 1, true) or string.find(lower, "release", 1, true) then
		return "action-build"
	elseif string.find(lower, "doc", 1, true) or string.find(lower, "write", 1, true) then
		return "document"
	elseif
		string.find(lower, "implement", 1, true)
		or string.find(lower, "coder", 1, true)
		or string.find(lower, "code", 1, true)
		or string.find(lower, "engineer", 1, true)
	then
		return "file-code"
	end
	return "bot"
end

-- Extract canonical `zeron-role:<slug>` and `zeron-navigator:<id>` targets already present
-- in markdown link syntax `[...](zeron-...)`, skipping fenced and inline code.
function M.extract_links(text: string): (string?, { string })
	local nav_id: string? = nil
	local roles: { string } = {}
	local seen_roles: { [string]: boolean } = {}
	if type(text) ~= "string" or not string.find(text, "zeron-", 1, true) then
		return nav_id, roles
	end
	local prose = string.gsub(text, "```.-```", " ")
	prose = string.gsub(prose, "`[^`\n]+`", " ")
	for id in string.gmatch(prose, "%[[^%]%c]+%]%(zeron%-navigator:([%w_%-]+)%)") do
		if M.valid_chat_id(id) and nav_id == nil then
			nav_id = id
		end
	end
	for slug in string.gmatch(prose, "%[[^%]%c]+%]%(zeron%-role:([a-z0-9][a-z0-9_%-]*)%)") do
		if M.valid_role(slug) and not seen_roles[slug] then
			seen_roles[slug] = true
			table.insert(roles, slug)
		end
	end
	return nav_id, roles
end

-- Canonicalize bare standalone `@navigator` and `@<role_slug>` mentions in prose into
-- canonical markdown links (`[@navigator](zeron-navigator:<id>)`, `[@<slug>](zeron-role:<slug>)`),
-- leaving fenced code, inline code, emails, paths, and existing markdown links untouched.
function M.canonicalize(text: string, role_slugs: { [string]: boolean }?, parent_navigator_id: string?): string
	if type(text) ~= "string" or not string.find(text, "@", 1, true) then
		return text
	end
	local has_roles = type(role_slugs) == "table" and next(role_slugs) ~= nil
	local nav_id = if M.valid_chat_id(parent_navigator_id) then parent_navigator_id else nil
	if not has_roles and not nav_id then
		return text
	end
	local out: { string } = {}
	local n = #text
	local i = 1
	local in_fence = false
	while i <= n do
		-- Fenced code blocks at start of line
		if (i == 1 or string.byte(text, i - 1) == 10) and string.sub(text, i, i + 2) == "```" then
			in_fence = not in_fence
			local nl = string.find(text, "\n", i + 3, true)
			local finish = if nl then nl else n
			table.insert(out, string.sub(text, i, finish))
			i = finish + 1
		elseif in_fence then
			local nl = string.find(text, "\n", i, true)
			local finish = if nl then nl else n
			table.insert(out, string.sub(text, i, finish))
			i = finish + 1
		elseif string.byte(text, i) == 96 then -- inline code `...`
			local close = string.find(text, "`", i + 1, true)
			local nl = string.find(text, "\n", i + 1, true)
			if close and (not nl or close < nl) then
				table.insert(out, string.sub(text, i, close))
				i = close + 1
			else
				table.insert(out, "`")
				i += 1
			end
		elseif string.byte(text, i) == 91 then -- existing markdown link `[...](...)`
			local s, e = string.find(text, "^%[[^%]%c]+%]%(zeron%-[^%)%c]+%)", i)
			if s and e then
				table.insert(out, string.sub(text, s, e))
				i = e + 1
			else
				table.insert(out, "[")
				i += 1
			end
		elseif string.byte(text, i) == 64 then -- '@'
			local left = if i > 1 then string.sub(text, i - 1, i - 1) else ""
			local word = string.match(text, "^([%w._%-]+)", i + 1)
			local replacement: string? = nil
			local consume_len = 0
			if word and not string.match(left, "[%w._%%+@/\\%-%[]") then
				local trimmed = string.gsub(word, "%.+$", "")
				local after_pos = i + 1 + #word
				local right = if after_pos <= n then string.sub(text, after_pos, after_pos) else ""
				if trimmed ~= "" and not string.match(right, "[@/\\]") then
					local lower = string.lower(trimmed)
					if lower == "navigator" and nav_id then
						replacement = M.navigator_link(nav_id)
						consume_len = 1 + #trimmed
					elseif role_slugs and role_slugs[lower] and M.valid_role(lower) then
						replacement = M.role_link(lower)
						consume_len = 1 + #trimmed
					end
				end
			end
			if replacement and consume_len > 0 then
				table.insert(out, replacement)
				i += consume_len
			else
				table.insert(out, "@")
				i += 1
			end
		else
			local next_special = string.find(text, "[`%[@\n]", i + 1)
			local finish = if next_special then next_special - 1 else n
			table.insert(out, string.sub(text, i, finish))
			i = finish + 1
		end
	end
	return table.concat(out)
end

return M
