-- Templates may add their own controls while inheriting the built-in Appearance page.
local search = require("@app/screens/settings/search")

return {
	entries = {} :: { search.Row },
	section = nil :: (() -> Node)?,
	wallpaper_hint = nil :: (() -> string?)?,
}
