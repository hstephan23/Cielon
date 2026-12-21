-- Display-only masking for Streamer Mode: shortens local home-directory paths,
-- masks personal device names, and redacts obvious credential patterns in rendered
-- text and tool outputs without mutating stored transcripts or code diffs.

local locale = require("@self/locale")

local M = {}

local active_ok, active_shared = pcall(ui.shared, "streamer.active", false)
M.active = if active_ok and active_shared then active_shared else ui.state("ds_redact_active", false)

local SENSITIVE_ENV = {
	"API_KEY",
	"SECRET",
	"TOKEN",
	"PASSWORD",
	"PASSWD",
	"PRIVATE_KEY",
	"ACCESS_KEY",
	"CLIENT_SECRET",
	"AUTH_KEY",
	"WEBHOOK_KEY",
}

local function is_sensitive_env(name: string): boolean
	for _, needle in SENSITIVE_ENV do
		if string.find(name, needle, 1, true) ~= nil then
			return true
		end
	end
	return false
end

local function is_placeholder(val: string): boolean
	local lower = string.lower(val)
	if string.sub(val, 1, 1) == "$" or string.find(val, "[REDACTED", 1, true) ~= nil then
		return true
	end
	for _, word in { "your_", "your-", "example", "placeholder", "changeme", "replace", "dummy", "fake", "test-only", "xxxx", "0000" } do
		if string.find(lower, word, 1, true) ~= nil then
			return true
		end
	end
	return false
end

function M.path_always(text: string): string
	if text == "" then
		return text
	end
	local out = string.gsub(text, "/Users/[^/%s\"'`:;,%)%]}>]+", "~")
	out = string.gsub(out, "/home/[^/%s\"'`:;,%)%]}>]+", "~")
	out = string.gsub(out, "[A-Za-z]:\\Users\\[^\\/%s\"'`:;,%)%]}>]+", "~")
	return out
end

function M.secrets_always(text: string): string
	if text == "" then
		return text
	end
	local out = text
	-- Full or partial PEM private key blocks
	out = string.gsub(
		out,
		"%-%-%-%-%-BEGIN [A-Z0-9 ]*PRIVATE KEY%-%-%-%-%-.-%-%-%-%-%-END [A-Z0-9 ]*PRIVATE KEY%-%-%-%-%-",
		"[REDACTED PRIVATE KEY]"
	)
	out = string.gsub(out, "%-%-%-%-%-BEGIN [A-Z0-9 ]*PRIVATE KEY%-%-%-%-%-[^\n]*", "[REDACTED PRIVATE KEY]")
	-- Bearer tokens
	out = string.gsub(out, "([Bb][Ee][Aa][Rr][Ee][Rr]%s+)([%w%._%-~%+/=]+)", function(prefix: string, tok: string): string
		return if #tok >= 16 then prefix .. "[REDACTED]" else prefix .. tok
	end)
	-- OpenAI / Anthropic / Stripe-style sk- or sk_ secret keys
	out = string.gsub(out, "sk[%-%_][%w_%-]+", function(tok: string): string
		return if #tok >= 20 and not is_placeholder(tok) then "[REDACTED]" else tok
	end)
	-- GitHub personal / OAuth / fine-grained tokens
	out = string.gsub(out, "github_pat_[%w_]+", function(tok: string): string
		return if #tok >= 24 then "[REDACTED]" else tok
	end)
	out = string.gsub(out, "gh[pousr]_[%w]+", function(tok: string): string
		return if #tok >= 20 then "[REDACTED]" else tok
	end)
	-- AWS access key IDs
	out = string.gsub(out, "A[KS]IA[0-9A-Z]+", function(tok: string): string
		return if #tok == 20 then "[REDACTED]" else tok
	end)
	-- Google API keys
	out = string.gsub(out, "AIza[%w_%-]+", function(tok: string): string
		return if #tok >= 35 then "[REDACTED]" else tok
	end)
	-- Slack tokens
	out = string.gsub(out, "xox[baprs]%-[%w%-]+", function(tok: string): string
		return if #tok >= 18 then "[REDACTED]" else tok
	end)
	-- JWTs (three base64url segments starting with eyJ)
	out = string.gsub(out, "eyJ[%w_%-]+%.eyJ[%w_%-]+%.[%w_%-]+", function(tok: string): string
		return if #tok >= 40 then "[REDACTED JWT]" else tok
	end)
	-- Common KEY=value / SECRET=value environment assignments
	out = string.gsub(out, "([A-Z][A-Z0-9_]*)(%s*=%s*)([\"']?)([^%s\"'`<>]+)([\"']?)", function(k: string, eq: string, q1: string, v: string, q2: string): string
		if is_sensitive_env(k) and #v >= 12 and not is_placeholder(v) then
			return `{k}{eq}{q1}[REDACTED]{q2}`
		end
		return `{k}{eq}{q1}{v}{q2}`
	end)
	return out
end

function M.path(text: string): string
	if not M.active:get() then
		return text
	end
	return M.path_always(text)
end

function M.secrets(text: string): string
	if not M.active:get() then
		return text
	end
	return M.secrets_always(text)
end

function M.text(text: string): string
	if not M.active:get() or text == "" then
		return text
	end
	return M.secrets_always(M.path_always(text))
end

function M.device(name: string?, here: boolean?, cloud: boolean?): string?
	if not M.active:get() then
		return name
	end
	if here then
		return locale.s("ds.redact.this_device")
	end
	if cloud then
		return locale.s("ds.redact.cloud")
	end
	if name == nil or name == "" then
		return name
	end
	return locale.s("ds.redact.remote_device")
end

return M
