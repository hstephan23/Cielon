local ds = require("@ds")
ds.setup()

local redact = ds.redact
local toast = ds.toast
local PrivateText = ds.PrivateText

PrivateText.hidden:set(false)

local results = ui.state("streamer_fixture_results", {} :: { [string]: any })
local active = ui.state("streamer_fixture_active", false)

ui.effect(function()
	local on = active:get()
	if redact.active:peek() ~= on then
		redact.active:set(on)
	end
	if PrivateText.forced:peek() ~= on then
		PrivateText.forced:set(on)
	end
	if on then
		toast.clear_unsafe()
	end
end)

ui.effect(function()
	local on = redact.active:get()
	local priv = PrivateText.is_hidden()
	results:set({
		path_mac = redact.path_always("/Users/harrison/dev/zeron/README.md"),
		path_linux = redact.path_always("/home/alice/project"),
		path_win = redact.path_always("C:\\Users\\alice\\work\\app.rs"),
		secret_bearer = redact.secrets_always("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc123def456"),
		secret_sk = redact.secrets_always("key=sk-proj-1234567890abcdefghij1234"),
		secret_ghp = redact.secrets_always("token ghp_1234567890abcdefghijklmnop"),
		secret_aws = redact.secrets_always("aws AKIAIOSFODNN7EXAMPLE here"),
		secret_env = redact.secrets_always("OPENAI_API_KEY=real_live_secret_value_12345"),
		secret_pem = redact.secrets_always("-----BEGIN RSA PRIVATE KEY-----\nabc123\n-----END RSA PRIVATE KEY-----"),
		placeholder_env = redact.secrets_always("OPENAI_API_KEY=your_api_key_here"),
		placeholder_var = redact.secrets_always("TOKEN=$MY_TOKEN"),
		live_text = redact.text("/Users/harrison/app ghp_1234567890abcdefghijklmnop"),
		dev_here = redact.device("Harrison's MacBook", true, false),
		dev_remote = redact.device("Work Linux Box", false, false),
		dev_cloud = redact.device("Cloud VM", false, true),
		toast_suppressed = if on then toast.show({ title = "Private notification", body = "secret@company.com" }) else -1,
		toast_safe = if on then toast.show({ title = "Safe notice", streamer_safe = true }) else -1,
		private_hidden = priv,
	})
end)

return ui.column {
	id = "streamer-fixture",
	w_full = true,
	p = "$space.4",
	gap = "$space.2",
	ds.PrivateText { "harrison@private.dev", text_size = "$font.size.md" },
	ds.toast.Host {},
}
