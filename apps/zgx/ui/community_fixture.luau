ui.shared("cielon.community", true)
local ds = require("@ds")
ds.setup()
local onboarding = require("@app/screens/onboarding")
require("@app/screens/onboarding/actions").apply_scheme = function() end
return onboarding()
