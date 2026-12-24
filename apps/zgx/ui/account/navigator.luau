-- Cielon Navigator reactive store & engine RPC client.

local host = require("@app/screens/settings/host")
local route = require("@app/screens/shell/route")

local M = {}

export type ExecutionTarget = {
	kind: "sameHost" | "cloud" | "device",
	deviceId: string?,
}

export type AgentTarget = {
	harness: string,
	model: string?,
	reasoning: string?,
	target: ExecutionTarget,
}

export type CrewRoleSpec = {
	role: string,
	description: string,
	preferred: { AgentTarget },
	defaultIsolation: "auto" | "shared" | "worktree" | "cloud" | "remote",
	maxThreads: number?,
	enabled: boolean?,
	workerAccess: string?,
}

export type CrewPreset = {
	id: string,
	name: string,
	scope: ("builtin" | "profileLocal" | "orgShared")?,
	description: string?,
	defaultNavigator: AgentTarget?,
	roles: { CrewRoleSpec }?,
	requireReviewer: boolean?,
	crossHarnessReview: boolean?,
	allowHarnesses: { string }?,
	denyHarnesses: { string }?,
	defaultTarget: ExecutionTarget?,
	maxConcurrentWorkers: number?,
	maxDepth: number?,
	workerAccess: string?,
}

export type NavigatorSettings = {
	defaultCrewPresetId: string,
	defaultAvatar: string?,
	defaultWorkerAccess: string,
	defaultRequireReviewer: boolean,
	maxConcurrentWorkers: number,
	maxRetriesPerTask: number,
	maxDepth: number,
	stallTimeoutSecs: number,
	errorLoopThreshold: number,
	softBudgetUsd: number?,
	landMode: string,
	defaultWritePolicy: ("whenQuiescent" | "readOnly")?,
	presets: { CrewPreset }?,
}

export type WavingRig = {
	id: string,
	body_src: string,
	hand_src: string,
	pivot_x: number,
	pivot_y: number,
	hand_ratio: number,
	glow: { number },
}

export type CardColors = {
	light: string,
	hi: string,
	mid: string,
	lo: string,
}

export type NavigatorPalette = {
	is_custom: boolean,
	hue: number,
	base_hue: number,
	hue_shift_deg: number,
	color: string,
	light: string,
	hi: string,
	mid: string,
	lo: string,
	glow: { number },
	variant: string,
}

export type UsedHueEntry = {
	hue: number,
	same_project: boolean?,
}

export type NavigatorIdentityPatch = {
	name: string?,
	clear_name: boolean?,
	accent_hue: number?,
	clear_accent_hue: boolean?,
}

export type AvatarSpec = {
	id: string,
	label: string,
	default_name: string,
	src: string,
	color: string,
	colors: CardColors,
	light: string,
	hi: string,
	mid: string,
	lo: string,
	base_hue: number,
	glow: { number },
	rig: WavingRig,
}

local COLOR_FAMILIES: { string } = {
	"Ruby",
	"Tangerine",
	"Honey",
	"Lime",
	"Leaf",
	"Mint",
	"Lagoon",
	"Sky",
	"Indigo",
	"Violet",
	"Orchid",
	"Rose",
}

function M.normalize_hue(raw: any): number?
	if type(raw) ~= "number" or raw ~= raw or raw == math.huge or raw == -math.huge then
		return nil
	end
	local h = math.floor(raw) % 360
	return if h == 0 then 0 else h
end

function M.hex_to_hue(hex: string): number?
	if type(hex) ~= "string" then
		return nil
	end
	local clean = string.match(hex, "^%s*#?([0-9a-fA-F]+)%s*$")
	if not clean then
		return nil
	end
	local r: number?, g: number?, b: number? = nil, nil, nil
	if #clean == 3 then
		local c1, c2, c3 = string.sub(clean, 1, 1), string.sub(clean, 2, 2), string.sub(clean, 3, 3)
		r = tonumber(c1 .. c1, 16)
		g = tonumber(c2 .. c2, 16)
		b = tonumber(c3 .. c3, 16)
	elseif #clean == 6 then
		r = tonumber(string.sub(clean, 1, 2), 16)
		g = tonumber(string.sub(clean, 3, 4), 16)
		b = tonumber(string.sub(clean, 5, 6), 16)
	else
		return nil
	end
	if not r or not g or not b then
		return nil
	end
	local hi = math.max(r, g, b)
	local lo = math.min(r, g, b)
	local d = hi - lo
	if d == 0 then
		return 0
	end
	local raw: number
	if hi == r then
		raw = (g - b) / d
	elseif hi == g then
		raw = 2 + (b - r) / d
	else
		raw = 4 + (r - g) / d
	end
	local h = math.floor(360 + 60 * raw + 0.5) % 360
	return if h == 0 then 0 else h
end

function M.hue_to_rgb(h: number, s: number, l: number): (number, number, number)
	local hue = h % 360
	local sat = math.clamp(s, 0, 1)
	local lig = math.clamp(l, 0, 1)
	local a = sat * math.min(lig, 1 - lig)
	local function channel(n: number): number
		local k = (n + hue / 30) % 12
		return math.clamp(lig - a * math.max(-1, math.min(k - 3, 9 - k, 1)), 0, 1)
	end
	return channel(0), channel(8), channel(4)
end

function M.hue_to_hex(h: number, s: number, l: number): string
	local r, g, b = M.hue_to_rgb(h, s, l)
	return string.format(
		"#%02x%02x%02x",
		math.floor(r * 255 + 0.5),
		math.floor(g * 255 + 0.5),
		math.floor(b * 255 + 0.5)
	)
end

function M.hue_distance(a: number, b: number): number
	return math.abs(((a - b + 540) % 360) - 180)
end

function M.tone_for_hue(h: number): {
	hue: number,
	color: string,
	light: string,
	hi: string,
	mid: string,
	lo: string,
	glow: { number },
	variant: string,
}
	local hue = M.normalize_hue(h) or 0
	local family = COLOR_FAMILIES[(math.floor((hue + 15) / 30) % 12) + 1]
	local gr, gg, gb = M.hue_to_rgb(hue, 0.90, 0.64)
	return {
		hue = hue,
		color = M.hue_to_hex(hue, 0.90, 0.78),
		light = M.hue_to_hex(hue, 0.87, 0.81),
		hi = M.hue_to_hex(hue, 0.71, 0.54),
		mid = M.hue_to_hex((hue + 21) % 360, 0.53, 0.31),
		lo = M.hue_to_hex(hue, 0.36, 0.115),
		glow = { gr, gg, gb },
		variant = string.format("%s %03d", family, hue),
	}
end

-- Both art sets use the same identity. The hand square is half the body's
-- width and its center meets the cuff at this normalized point in the body.
local function avatar(
	id: string,
	label: string,
	default_name: string,
	x: number,
	y: number,
	glow: { number },
	color: string,
	light: string,
	hi: string,
	mid: string,
	lo: string
): AvatarSpec
	local base = `assets/navigator_agents/waving/{id}`
	local base_hue = M.hex_to_hue(hi) or 0
	return {
		id = id,
		label = label,
		default_name = default_name,
		src = `assets/navigator_agents/{id}.png`,
		color = color,
		colors = { light = light, hi = hi, mid = mid, lo = lo },
		light = light,
		hi = hi,
		mid = mid,
		lo = lo,
		base_hue = base_hue,
		glow = glow,
		rig = {
			id = id,
			body_src = `{base}_body.webp`,
			hand_src = `{base}_hand.webp`,
			pivot_x = x,
			pivot_y = y,
			hand_ratio = 0.5,
			glow = glow,
		},
	}
end

M.AVATARS = {
	avatar("navigator_agent_01_glacier_blue", "Glacier Blue", "Atlas", 0.79492, 0.65820, { 0.24, 0.85, 1.00 }, "#a1d0ff", "#a1dcff", "#487ce3", "#473690", "#151933"),
	avatar("navigator_agent_02_golden_amber", "Golden Amber", "Aurelia", 0.80469, 0.60742, { 1.00, 0.72, 0.18 }, "#ffce66", "#fff2ab", "#ffb038", "#a76319", "#42250f"),
	avatar("navigator_agent_03_lime_mint", "Lime Mint", "Mint", 0.80176, 0.68555, { 0.42, 0.94, 0.56 }, "#c2f883", "#eaffab", "#a9de4e", "#438244", "#132f24"),
	avatar("navigator_agent_04_cyberpunk_violet", "Cyberpunk Violet", "Iris", 0.78613, 0.67969, { 0.24, 0.88, 1.00 }, "#d4aeff", "#ffc6ea", "#b877ed", "#6d44ba", "#2c193e"),
	avatar("navigator_agent_05_sakura_pink", "Sakura Pink", "Sakura", 0.79688, 0.69922, { 1.00, 0.45, 0.74 }, "#ffc7df", "#ffc6ed", "#fa8eb3", "#ac4865", "#451730"),
	avatar("navigator_agent_06_coral_sunset", "Coral Sunset", "Sol", 0.79785, 0.66992, { 1.00, 0.56, 0.36 }, "#ffc28c", "#ffda91", "#fc8059", "#a43d3b", "#371e25"),
	avatar("navigator_agent_07_volcanic_ruby", "Volcanic Ruby", "Ember", 0.82617, 0.65625, { 1.00, 0.32, 0.24 }, "#ff8f88", "#ffae80", "#f44133", "#9b1f37", "#310f1b"),
	avatar("navigator_agent_08_ocean_teal", "Ocean Teal", "Reef", 0.79785, 0.62109, { 0.26, 0.92, 0.98 }, "#81e3c2", "#aaf7d2", "#41c89f", "#11616e", "#0d262b"),
	avatar("navigator_agent_09_cyber_charcoal", "Cyber Charcoal", "Onyx", 0.80566, 0.62109, { 0.24, 0.82, 1.00 }, "#78ceff", "#7cd9ff", "#3274a0", "#183548", "#0e1a25"),
	avatar("navigator_agent_10_steampunk_bronze", "Steampunk Bronze", "Brass", 0.78906, 0.68945, { 0.98, 0.68, 0.24 }, "#f4be89", "#edc695", "#b87643", "#684429", "#301f17"),
	avatar("navigator_agent_11_lavender_sky", "Lavender Sky", "Luna", 0.80176, 0.66992, { 0.86, 0.56, 1.00 }, "#e1ccff", "#ebdeff", "#b4a1ff", "#7558b6", "#302147"),
	avatar("navigator_agent_12_forest_moss", "Forest Moss", "Fern", 0.81055, 0.61523, { 0.44, 0.92, 0.52 }, "#beec90", "#c9e78c", "#79ad55", "#33663f", "#162a21"),
	avatar("navigator_agent_13_snow_white", "Snow White", "Polar", 0.80273, 0.66211, { 0.45, 0.84, 1.00 }, "#daecff", "#f5faff", "#acbdde", "#5e7698", "#202936"),
	avatar("navigator_agent_14_cosmic_navy", "Cosmic Navy", "Vega", 0.79395, 0.64844, { 0.28, 0.86, 1.00 }, "#b6b4ff", "#b9caff", "#6476d7", "#393589", "#13183a"),
	avatar("navigator_agent_15_autumn_amber", "Autumn Amber", "Maple", 0.79590, 0.69336, { 0.98, 0.62, 0.24 }, "#ffb660", "#ffd489", "#e97b25", "#9a4512", "#412016"),
	avatar("navigator_agent_16_matrix_green", "Matrix Green", "Neo", 0.80469, 0.63770, { 0.24, 1.00, 0.38 }, "#95f8ad", "#9effbf", "#28c274", "#105139", "#102820"),
} :: { AvatarSpec }

local AVATAR_BY_ID: { [string]: AvatarSpec } = {}
for _, a in M.AVATARS do
	AVATAR_BY_ID[a.id] = a
end

local function fnv1a_32(s: string): number
	local h = 2166136261
	for i = 1, #s do
		h = bit32.bxor(h, string.byte(s, i))
		-- 16777619 = 2^24 + 403; split so neither term exceeds 2^53 float64 precision.
		h = (bit32.lshift(h, 24) + h * 403) % 4294967296
	end
	return h
end

local rng_state = 0

local function next_u32(): number
	local entropy = fnv1a_32(`{os.time()}:{os.clock()}:{tostring({})}:{rng_state}`)
	local x = bit32.bxor(rng_state, entropy)
	if x == 0 then
		x = 0x9e3779b9
	end
	x = bit32.bxor(x, bit32.lshift(x, 13))
	x = bit32.bxor(x, bit32.rshift(x, 17))
	x = bit32.bxor(x, bit32.lshift(x, 5))
	rng_state = x
	return x
end

local function pick_random_avatar(avoid: string?): string
	local count = #M.AVATARS
	if count <= 1 then
		return M.AVATARS[1].id
	end
	if avoid then
		for i, a in M.AVATARS do
			if a.id == avoid then
				local pick = (next_u32() % (count - 1)) + 1
				return M.AVATARS[if pick >= i then pick + 1 else pick].id
			end
		end
	end
	return M.AVATARS[(next_u32() % count) + 1].id
end

function M.avatar_for(avatar_id: string?, seed: string?): AvatarSpec
	if type(avatar_id) == "string" and AVATAR_BY_ID[avatar_id] then
		return AVATAR_BY_ID[avatar_id]
	end
	local idx = (fnv1a_32(seed or "") % #M.AVATARS) + 1
	return M.AVATARS[idx]
end

function M.avatar_src(avatar_id: string?, seed: string?): string
	return M.avatar_for(avatar_id, seed).src
end

function M.waving_rig_for(avatar_id: string?, seed: string?): WavingRig
	return M.avatar_for(avatar_id, seed).rig
end

function M.avatar_label(avatar_id: string?): string
	if not avatar_id or avatar_id == "" or avatar_id == "random" then
		return "Random"
	end
	local spec = AVATAR_BY_ID[avatar_id]
	return if spec then spec.label else "Random"
end

local NAME_MAX_CHARS = 48
M.NAME_MAX_CHARS = NAME_MAX_CHARS

function M.normalize_name(raw: string?): string?
	if type(raw) ~= "string" then
		return nil
	end
	local collapsed = string.gsub(raw, "[%s%c]+", " ")
	collapsed = string.gsub(collapsed, "^ ", "")
	collapsed = string.gsub(collapsed, " $", "")
	if collapsed == "" then
		return nil
	end
	local ok_len, n = pcall(utf8.len, collapsed)
	if ok_len and type(n) == "number" then
		if n > NAME_MAX_CHARS then
			local ok_off, cut = pcall(utf8.offset, collapsed, NAME_MAX_CHARS + 1)
			if ok_off and type(cut) == "number" then
				collapsed = string.sub(collapsed, 1, cut - 1)
			end
		end
	elseif #collapsed > NAME_MAX_CHARS then
		collapsed = string.sub(collapsed, 1, NAME_MAX_CHARS)
	end
	collapsed = string.gsub(collapsed, " +$", "")
	return if collapsed == "" then nil else collapsed
end

function M.default_name_for(avatar_id: string?, seed: string?): string
	return M.avatar_for(avatar_id, seed).default_name
end

function M.display_name(custom_name: string?, avatar_id: string?, seed: string?): string
	local clean = M.normalize_name(custom_name)
	if clean then
		return clean
	end
	return M.default_name_for(avatar_id, seed)
end

local function resolve_chat_avatar(chat: any?, nav_cfg: any?): (string?, string?)
	local avatar_id: string? = nil
	if type(nav_cfg) == "table" and type(nav_cfg.avatar) == "string" and nav_cfg.avatar ~= "" then
		avatar_id = nav_cfg.avatar
	elseif type(chat) == "table" then
		if type(chat.navigator) == "table" and type(chat.navigator.avatar) == "string" and chat.navigator.avatar ~= "" then
			avatar_id = chat.navigator.avatar
		elseif type(chat.navigator_avatar) == "string" and chat.navigator_avatar ~= "" then
			avatar_id = chat.navigator_avatar
		end
	end
	local seed = if type(chat) == "table" and type(chat.id) == "string" then chat.id else nil
	return avatar_id, seed
end

function M.chat_name(chat: any?, nav_cfg: any?): string
	local custom: string? = nil
	if type(nav_cfg) == "table" then
		custom = M.normalize_name(nav_cfg.name)
	end
	if not custom and type(chat) == "table" then
		if type(chat.navigator) == "table" then
			custom = M.normalize_name(chat.navigator.name)
		end
		if not custom then
			custom = M.normalize_name(chat.navigator_name)
		end
	end
	local avatar_id, seed = resolve_chat_avatar(chat, nav_cfg)
	return M.display_name(custom, avatar_id, seed)
end

function M.palette_for(avatar_id: string?, custom_hue: number?, seed: string?): NavigatorPalette
	local spec = M.avatar_for(avatar_id, seed)
	local h = M.normalize_hue(custom_hue)
	if h == nil then
		return {
			is_custom = false,
			hue = spec.base_hue,
			base_hue = spec.base_hue,
			hue_shift_deg = 0,
			color = spec.color,
			light = spec.light,
			hi = spec.hi,
			mid = spec.mid,
			lo = spec.lo,
			glow = spec.glow,
			variant = spec.label,
		}
	end
	local t = M.tone_for_hue(h)
	local shift = ((h - spec.base_hue + 540) % 360) - 180
	return {
		is_custom = true,
		hue = h,
		base_hue = spec.base_hue,
		hue_shift_deg = shift,
		color = t.color,
		light = t.light,
		hi = t.hi,
		mid = t.mid,
		lo = t.lo,
		glow = t.glow,
		variant = t.variant,
	}
end

function M.chat_accent_hue(chat: any?, nav_cfg: any?): number?
	if type(nav_cfg) == "table" then
		local h = M.normalize_hue(nav_cfg.accentHue)
		if h ~= nil then
			return h
		end
	end
	if type(chat) == "table" then
		if type(chat.navigator) == "table" then
			local h = M.normalize_hue(chat.navigator.accentHue)
			if h ~= nil then
				return h
			end
		end
		local h = M.normalize_hue(chat.navigator_accent_hue)
		if h ~= nil then
			return h
		end
	end
	return nil
end

function M.chat_palette(chat: any?, nav_cfg: any?): NavigatorPalette
	local avatar_id, seed = resolve_chat_avatar(chat, nav_cfg)
	local custom_hue = M.chat_accent_hue(chat, nav_cfg)
	return M.palette_for(avatar_id, custom_hue, seed)
end

function M.suggest_hue(
	used_entries: { UsedHueEntry }?,
	seed_index: number?,
	avoid_hues: { number }?
): number
	local used: { { hue: number, same_project: boolean } } = {}
	if type(used_entries) == "table" then
		for _, entry in used_entries do
			if type(entry) == "table" then
				local uh = M.normalize_hue(entry.hue)
				if uh ~= nil then
					table.insert(used, {
						hue = uh,
						same_project = entry.same_project == true,
					})
				end
			end
		end
	end
	local avoid: { number } = {}
	if type(avoid_hues) == "table" then
		for _, ah in avoid_hues do
			local nh = M.normalize_hue(ah)
			if nh ~= nil then
				table.insert(avoid, nh)
			end
		end
	end
	local seed = if type(seed_index) == "number" then math.floor(seed_index) else 0
	local offset = math.floor(137.508 * (seed + 1)) % 360
	local best = offset
	local best_score = -1e9
	for i = 0, 359 do
		local h = (i + offset) % 360
		local nearest = 180
		local local_min = 180
		for _, u in used do
			local d = M.hue_distance(h, u.hue)
			if d < nearest then
				nearest = d
			end
			if u.same_project and d < local_min then
				local_min = d
			end
		end
		local alt = 180
		for _, ah in avoid do
			local d = M.hue_distance(h, ah)
			if d < alt then
				alt = d
			end
		end
		local rating = math.min(22, nearest) * 2
			+ math.min(36, local_min)
			+ math.min(alt, 67)
			- (if nearest == 0 then 1000 else 0)
		if rating > best_score then
			best = h
			best_score = rating
		end
	end
	return best
end

local DEFAULT_PRESETS: { CrewPreset } = {
	{
		id = "auto-crew",
		name = "Auto Fleet",
		scope = "builtin",
		description = "Builds a fleet from connected harnesses with available capacity and isolates worktrees as needed.",
		requireReviewer = false,
		crossHarnessReview = true,
		allowHarnesses = {},
		denyHarnesses = {},
		defaultTarget = { kind = "sameHost" },
		roles = {
			{
				role = "implementer",
				description = "Writes code and tests in isolated worktrees when parallelized.",
				preferred = {},
				defaultIsolation = "auto",
				enabled = true,
			},
			{
				role = "scout",
				description = "Read-only exploration and research on the shared checkout.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = true,
			},
			{
				role = "reviewer",
				description = "Read-only diff auditor verifying correctness and tests.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = true,
			},
			{
				role = "integrator",
				description = "Short-lived specialist resolving git merge conflicts.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = true,
			},
		},
	},
	{
		id = "cross-review",
		name = "Cross-Review Fleet",
		scope = "builtin",
		description = "Requires a read-only reviewer on a different harness from the implementer before landing changes.",
		requireReviewer = true,
		crossHarnessReview = true,
		allowHarnesses = {},
		denyHarnesses = {},
		defaultTarget = { kind = "sameHost" },
		roles = {
			{
				role = "implementer",
				description = "Primary implementation worker (prefers Codex, then Claude Code).",
				preferred = {
					{ harness = "codex", target = { kind = "sameHost" } },
					{ harness = "claude-code", target = { kind = "sameHost" } },
				},
				defaultIsolation = "auto",
				enabled = true,
			},
			{
				role = "reviewer",
				description = "Independent read-only reviewer (prefers Claude Code, then Antigravity/Codex).",
				preferred = {
					{ harness = "claude-code", target = { kind = "sameHost" } },
					{ harness = "antigravity", target = { kind = "sameHost" } },
					{ harness = "codex", target = { kind = "sameHost" } },
				},
				defaultIsolation = "shared",
				enabled = true,
			},
			{
				role = "scout",
				description = "Fast read-only codebase scout.",
				preferred = {
					{ harness = "antigravity", target = { kind = "sameHost" } },
					{ harness = "claude-code", target = { kind = "sameHost" } },
				},
				defaultIsolation = "shared",
				enabled = true,
			},
		},
	},
	{
		id = "cloud-parallel",
		name = "Cloud Parallel Fleet",
		scope = "builtin",
		description = "Runs implementation and tests in parallel Cloud sandboxes and verifies the patches before landing.",
		requireReviewer = false,
		crossHarnessReview = true,
		allowHarnesses = {},
		denyHarnesses = {},
		defaultTarget = { kind = "cloud" },
		roles = {
			{
				role = "implementer",
				description = "Parallel worker running on an isolated Cloud sandbox.",
				preferred = {},
				defaultIsolation = "cloud",
				enabled = true,
			},
			{
				role = "tester",
				description = "Verification worker running suites on Cloud.",
				preferred = {},
				defaultIsolation = "cloud",
				enabled = true,
			},
			{
				role = "reviewer",
				description = "Local read-only reviewer checking incoming patches.",
				preferred = {},
				defaultIsolation = "shared",
				enabled = true,
			},
		},
	},
}

M.BUILTIN_IDS = {} :: { string }
local BUILTIN_BY_ID: { [string]: CrewPreset } = {}
for _, preset in DEFAULT_PRESETS do
	table.insert(M.BUILTIN_IDS, preset.id)
	BUILTIN_BY_ID[preset.id] = preset
end

local HARNESS_MARKS: { [string]: string } = {
	["claude-code"] = "claude",
	codex = "openai",
	antigravity = "antigravity",
	cursor = "cursor",
	grok = "grok",
	devin = "devin",
	opencode = "opencode",
	pi = "pi",
	omp = "omp",
	hermes = "hermes",
	muse = "muse",
}

function M.harness_mark(harness_id: string): string?
	return HARNESS_MARKS[harness_id]
end

-- State snapshots are immutable. Copy the list, retaining unchanged presets and
-- their routing tables when applying an optimistic edit.
local function merge_all_presets(custom: { CrewPreset }?): { CrewPreset }
	local out = table.clone(DEFAULT_PRESETS)
	local indices: { [string]: number } = {}
	for i, preset in out do
		indices[preset.id] = i
	end
	for _, preset in custom or {} do
		local i = indices[preset.id] or (#out + 1)
		indices[preset.id] = i
		out[i] = preset
	end
	return out
end

M.settings = ui.state("navigator_settings", nil :: NavigatorSettings?)
M.presets = ui.state("navigator_presets", DEFAULT_PRESETS)
M.crew = ui.state("navigator_crew", nil :: any)
M.loaded = ui.state("navigator_loaded", false)
M.loading = ui.state("navigator_loading", false)
M.load_error = ui.state("navigator_load_error", nil :: string?)
M.saving = ui.state("navigator_saving", false)

-- Settings navigation & Fleet Editor coordination (shared state avoids circular require)
export type EditorMode = "edit" | "new" | "duplicate"
M.editor_mode = ui.state("navigator_editor_mode", nil :: EditorMode?)
M.editor_draft = ui.state("navigator_editor_draft", nil :: CrewPreset?)
M.editing_preset_id = ui.state("navigator_editing_preset_id", nil :: string?)
M.settings_tab = ui.state("settings_navigator_tab", "crew")

-- New Chat creation choices (shared between Ribbon Horizon home.luau and composer.luau)
M.new_kind = ui.persist("navigator_new_kind", "standard" :: "standard" | "navigator")
-- Empty means no selection has been made yet. Explicit Auto Fleet and Random are real choices.
M.new_crew = ui.persist("navigator_new_crew", "")
-- Session override only; persistent default lives in Settings (defaultAvatar, Random when unset).
M.new_avatar = ui.state("navigator_new_avatar", "")
M.new_name = ui.state("navigator_new_name", "")
M.new_accent_hue = ui.state("navigator_new_accent_hue", nil :: number?)
M.new_accent_explicit = ui.state("navigator_new_accent_explicit", false)
M.new_accent_mode = ui.state("navigator_new_accent_mode", "auto" :: "auto" | "custom" | "original")
M.random_avatar = ui.state("navigator_random_avatar", pick_random_avatar(nil))
M.new_worker_access = ui.persist("navigator_new_worker_access", "")
M.new_reviewer = ui.persist("navigator_new_reviewer", "" :: any)
M.new_max_concurrent = ui.persist("navigator_new_max_concurrent", 0)

local random_avatar_consumed = false
local random_avatar_needs_roll = false
local active_home_token: any = nil

local function has_profile_default_avatar(settings: NavigatorSettings?): boolean
	return settings ~= nil
		and type(settings.defaultAvatar) == "string"
		and AVATAR_BY_ID[settings.defaultAvatar] ~= nil
end

local function is_random_mode(): boolean
	local av = M.new_avatar:peek()
	if av == "random" then
		return true
	end
	if type(av) == "string" and AVATAR_BY_ID[av] then
		return false
	end
	return not has_profile_default_avatar(M.settings:peek())
end

function M.roll_random_avatar(avoid: string?): string
	local skip = if avoid and AVATAR_BY_ID[avoid] then avoid else M.random_avatar:peek()
	local next_id = pick_random_avatar(skip)
	random_avatar_consumed = false
	random_avatar_needs_roll = false
	M.random_avatar:set(next_id)
	return next_id
end

function M.enter_home(token: any?)
	M.ensure_loaded()
	local owner = token or true
	if active_home_token == owner then
		return
	end
	local was_other_owner = active_home_token ~= nil and active_home_token ~= owner
	active_home_token = owner
	if (random_avatar_needs_roll or random_avatar_consumed or was_other_owner) and is_random_mode() then
		M.roll_random_avatar(M.random_avatar:peek())
	end
	random_avatar_needs_roll = false
end

function M.leave_home(token: any?, unmounted: boolean?)
	local owner = token or true
	if active_home_token == owner then
		active_home_token = nil
		random_avatar_needs_roll = true
	elseif unmounted and active_home_token == nil then
		random_avatar_needs_roll = true
	end
end

function M.release_random_avatar(avatar_id: string?)
	if type(avatar_id) == "string" and avatar_id ~= "" and M.random_avatar:peek() == avatar_id then
		random_avatar_consumed = false
	end
end

function M.home_avatar_id(): string
	local av = M.new_avatar:get()
	if type(av) == "string" and AVATAR_BY_ID[av] then
		return av
	end
	if av ~= "random" then
		local settings = M.settings:get()
		if has_profile_default_avatar(settings) then
			return (settings :: NavigatorSettings).defaultAvatar :: string
		end
	end
	return M.random_avatar:get()
end

function M.clear_new_name()
	M.new_name:set("")
end

function M.clear_new_identity()
	ui.batch(function()
		M.new_name:set("")
		M.new_accent_mode:set("auto")
		M.new_accent_hue:set(nil)
		M.new_accent_explicit:set(false)
	end)
end

function M.select_new_avatar(id: string?)
	if type(id) == "string" and AVATAR_BY_ID[id] then
		M.new_avatar:set(id)
	else
		local current = M.new_avatar:peek()
		local shown = if type(current) == "string" and AVATAR_BY_ID[current] then current else M.random_avatar:peek()
		ui.batch(function()
			M.new_avatar:set("random")
			M.roll_random_avatar(shown)
		end)
	end
end

local function normalize_reviewer_override(v: any): "" | "on" | "off"
	if v == "on" or v == true then
		return "on"
	elseif v == "off" or v == false then
		return "off"
	end
	return ""
end

function M.select_new_crew(preset_id: string)
	M.new_crew:set(preset_id)
	M.new_reviewer:set("")
end

function M.effective_require_reviewer(nav_cfg: any?, preset: CrewPreset?): boolean
	if type(nav_cfg) == "table" and type(nav_cfg.requireReviewer) == "boolean" then
		return nav_cfg.requireReviewer
	end
	if type(preset) == "table" and preset.requireReviewer == true then
		return true
	end
	local s = M.settings:get()
	return type(s) == "table" and s.defaultRequireReviewer == true
end

function M.effective_new_reviewer(): boolean
	local ov = normalize_reviewer_override(M.new_reviewer:get())
	if ov == "on" then
		return true
	elseif ov == "off" then
		return false
	end
	return M.effective_require_reviewer(nil, M.preset_by_id(M.new_crew:get()))
end

local ACCESS_LABELS: { [string]: string } = {
	inherit = "Match Navigator",
	supervised = "Supervised",
	["auto-accept-edits"] = "Auto-accept edits",
	auto = "Auto",
	["full-access"] = "Full access",
}

function M.access_label(mode: string?): string
	if type(mode) ~= "string" or mode == "" then
		return "Match Navigator"
	end
	return ACCESS_LABELS[mode] or mode
end

function M.resolve_worker_access_label(policy: string?, nav_access: string?): string
	if type(policy) ~= "string" or policy == "" or policy == "inherit" then
		if type(nav_access) == "string" and nav_access ~= "" and nav_access ~= "inherit" then
			return `Match Navigator ({M.access_label(nav_access)})`
		end
		return "Match Navigator"
	end
	return M.access_label(policy)
end

function M.effective_worker_access_policy(nav_cfg: any?, preset: CrewPreset?): string
	if type(nav_cfg) == "table" and type(nav_cfg.workerAccess) == "string" and nav_cfg.workerAccess ~= "" then
		return nav_cfg.workerAccess
	end
	if type(preset) == "table" and type(preset.workerAccess) == "string" and preset.workerAccess ~= "" then
		return preset.workerAccess
	end
	local s = M.settings:get()
	if type(s) == "table" and type(s.defaultWorkerAccess) == "string" and s.defaultWorkerAccess ~= "" then
		return s.defaultWorkerAccess
	end
	return "inherit"
end

function M.effective_write_policy(nav_cfg: any?): "whenQuiescent" | "readOnly"
	if type(nav_cfg) == "table" and (nav_cfg.writePolicy == "readOnly" or nav_cfg.writePolicy == "whenQuiescent") then
		return nav_cfg.writePolicy
	end
	local s = M.settings:get()
	if type(s) == "table" and s.defaultWritePolicy == "readOnly" then
		return "readOnly"
	end
	return "whenQuiescent"
end

function M.is_quiescent_writable(nav_cfg: any?, board: any?, active_workers: number): boolean
	if M.effective_write_policy(nav_cfg) == "readOnly" or active_workers > 0 then
		return false
	end
	if type(board) ~= "table" or board.status == "pausedGuardrail" then
		return false
	end
	local tasks = if type(board.tasks) == "table" then board.tasks else {}
	if #tasks == 0 then
		return board.status == "completed"
	end
	local any_landed = false
	for _, tk in tasks do
		if type(tk) == "table" then
			local st = tk.status
			if st ~= "landed" and st ~= "failed" and st ~= "cancelled" then
				return false
			end
			if st == "landed" then
				any_landed = true
			end
		end
	end
	return board.status == "completed" or any_landed
end

function M.is_builtin_id(id: string?): boolean
	return type(id) == "string" and BUILTIN_BY_ID[id] ~= nil
end

function M.is_customized_builtin(id: string?): boolean
	if not M.is_builtin_id(id) then
		return false
	end
	local s = M.settings:get()
	if not s or type(s.presets) ~= "table" then
		return false
	end
	for _, p in s.presets do
		if p.id == id then
			return true
		end
	end
	return false
end

function M.preset_by_id(id: string?): CrewPreset?
	local target = if type(id) == "string" and id ~= "" then id else "auto-crew"
	for _, p in M.presets:get() do
		if p.id == target then
			return p
		end
	end
	return BUILTIN_BY_ID[target]
end

function M.slug(name: string): string
	local slug = string.gsub(string.lower(name), "[^a-z0-9]+", "-")
	return (string.gsub(string.gsub(slug, "^%-", ""), "%-$", ""))
end

function M.unique_preset_id(name: string): string
	local base = M.slug(name)
	if base == "" then
		base = "custom-crew"
	end
	local id = base
	local n = 2
	while M.preset_by_id(id) do
		id = `{base}-{n}`
		n += 1
	end
	return id
end

local function open_editor(mode: EditorMode, id: string?, draft: CrewPreset?)
	ui.batch(function()
		M.settings_tab:set("crew")
		M.editing_preset_id:set(id)
		M.editor_draft:set(draft)
		M.editor_mode:set(mode)
		route.settings("navigator")
	end)
end

function M.close_crew_editor()
	ui.batch(function()
		M.editor_mode:set(nil)
		M.editing_preset_id:set(nil)
		M.editor_draft:set(nil)
	end)
end

function M.open_crew_settings(preset_id: string?)
	-- Defer resolving an implicit selection until the settings request has completed.
	local selected = if M.loaded:peek() then M.new_crew:peek() else nil
	open_editor("edit", if preset_id and preset_id ~= "" then preset_id else selected, nil)
end

function M.open_new_crew()
	local draft = table.clone(DEFAULT_PRESETS[1])
	draft.id = ""
	draft.name = ""
	draft.description = ""
	draft.scope = "profileLocal"
	local settings = M.settings:peek()
	draft.requireReviewer = settings ~= nil and settings.defaultRequireReviewer == true
	-- New fleets start with the implementer, scout and reviewer.
	local starter = {}
	for _, role in draft.roles or {} do
		if role.role ~= "integrator" then
			table.insert(starter, role)
		end
	end
	draft.roles = starter
	open_editor("new", nil, draft)
end

function M.open_duplicate_crew(preset: CrewPreset)
	local copy = table.clone(preset)
	copy.id = M.unique_preset_id(`{preset.id}-copy`)
	copy.name = `{preset.name} Copy`
	copy.scope = "profileLocal"
	open_editor("duplicate", copy.id, copy)
end

local function engine(method: string, params: { [string]: any }?): any
	return host.call("settings.engine", { method = method, params = params or {} })
end

local function rejected(message: string): any
	return {
		after = function(_self: any, _ok: any, fail: ((any) -> ())?)
			if fail then
				fail({ message = message })
			end
		end,
	}
end

-- Host promises have one listener and fixtures may resolve synchronously. Apply the store
-- transition before notifying callers, including callers attached after settlement.
local function request(
	method: string,
	params: any,
	on_ok: (any) -> (),
	on_error: (any) -> ()
): any
	local callbacks: { (boolean, any) -> () } = {}
	local success: boolean? = nil
	local result: any = nil
	local function settle(ok: boolean, value: any)
		success, result = ok, value
		if ok then
			on_ok(value)
		else
			on_error(value)
		end
		for _, callback in callbacks do
			callback(ok, value)
		end
	end
	local ok_call, promise = pcall(engine, method, params)
	local ptype = type(promise)
	local ok_after, after_fn = false, nil
	if ok_call and (ptype == "table" or ptype == "userdata") then
		ok_after, after_fn = pcall(function()
			return promise.after
		end)
	end
	if not ok_call or not ok_after or type(after_fn) ~= "function" then
		settle(false, { message = if not ok_call then tostring(promise) else "Navigator engine is unavailable." })
	else
		promise:after(function(reply: any)
			local valid = type(reply) == "table" and (if method == "ListCrew"
				then type(reply.harnesses) == "table"
				else type(reply.settings) == "table" and type(reply.settings.presets) == "table")
			if valid then
				settle(true, reply)
			else
				settle(false, { message = "The engine returned incomplete Navigator data. Please retry." })
			end
		end, function(err: any)
			local msg = if type(err) == "string" and err ~= ""
				then err
				elseif (type(err) == "table" or type(err) == "userdata") and type(err.message) == "string" and err.message ~= ""
					then err.message
				else nil
			settle(false, if msg then { message = msg } else err)
		end)
	end
	return {
		after = function(_self: any, done: ((any) -> ())?, fail: ((any) -> ())?)
			local function notify(ok: boolean, value: any)
				if ok and done then
					done(value)
				elseif not ok and fail then
					fail(value)
				end
			end
			if success ~= nil then
				notify(success, result)
			else
				table.insert(callbacks, notify)
			end
		end,
	}
end

local generation = 0
local settings_request: number? = nil
local crew_request: number? = nil
local settings_error: string? = nil
local crew_error: string? = nil
local settings_stale = ui.state("navigator_settings_stale", false)

local function next_request(): number
	generation += 1
	return generation
end

local function loading_changed()
	M.loading:set(settings_request ~= nil or crew_request ~= nil)
	-- Saves replace all Navigator settings. Wait for the profile read,
	-- independently of the slower ListCrew request.
	settings_stale:set(settings_request ~= nil or settings_error ~= nil)
	M.load_error:set(settings_error or crew_error)
end

local function has_preset(presets: { CrewPreset }, id: string?): boolean
	for _, preset in presets do
		if preset.id == id then
			return true
		end
	end
	return false
end

local function apply_settings(settings: NavigatorSettings, all: { CrewPreset }?, previous: NavigatorSettings?)
	M.settings:set(settings)
	local presets = if all and #all > 0 then table.clone(all) else merge_all_presets(settings.presets)
	-- The engine still supplies legacy built-in labels. Keep the wire snapshot
	-- intact and only replace stock copy, including on saved role overrides.
	for i, preset in presets do
		local builtin = BUILTIN_BY_ID[preset.id]
		if builtin and preset.name == string.gsub(builtin.name, "Fleet$", "Crew") then
			local display = table.clone(preset)
			display.name = builtin.name
			if not M.is_customized_builtin(preset.id) then
				display.description = builtin.description
			end
			presets[i] = display
		end
	end
	M.presets:set(presets)
	local selected = M.new_crew:peek()
	local changed_default = previous and previous.defaultCrewPresetId ~= settings.defaultCrewPresetId
		and has_preset(presets, previous.defaultCrewPresetId)
	if not has_preset(presets, selected) or changed_default then
		local default = settings.defaultCrewPresetId
		M.select_new_crew(if has_preset(presets, default) then default else "auto-crew")
	end
	local avatar = M.new_avatar:peek()
	if (avatar ~= "random" and not AVATAR_BY_ID[avatar]) or (previous and previous.defaultAvatar ~= settings.defaultAvatar) then
		local default = settings.defaultAvatar
		if default and AVATAR_BY_ID[default] then
			M.new_avatar:set(default)
		else
			M.new_avatar:set("")
			if previous and previous.defaultAvatar then
				M.roll_random_avatar(previous.defaultAvatar)
			end
		end
	end
end

function M.load_settings(): any
	if M.saving:peek() then
		return rejected("Navigator settings are being saved.")
	end
	local id = next_request()
	settings_request = id
	settings_error = nil
	loading_changed()
	return request("GetNavigatorSettings", {}, function(reply: any)
		if settings_request ~= id then
			return
		end
		ui.batch(function()
			settings_request = nil
			apply_settings(reply.settings, reply.allPresets, nil)
			M.loaded:set(true)
			loading_changed()
		end)
	end, function(err: any)
		if settings_request == id then
			settings_request = nil
			settings_error = err and err.message or "Could not load Navigator settings."
			loading_changed()
		end
	end)
end

function M.load_crew(chat_id: string?): any
	local id = next_request()
	crew_request = id
	crew_error = nil
	loading_changed()
	return request("ListCrew", { chatId = chat_id }, function(reply: any)
		if crew_request == id then
			crew_request = nil
			-- ListCrew can be much slower than a settings read or write. Only the
			-- settings RPCs own the preset list, even if this snapshot includes it.
			M.crew:set(reply)
			loading_changed()
		end
	end, function(err: any)
		if crew_request == id then
			crew_request = nil
			crew_error = err and err.message or "Could not load connected harnesses."
			loading_changed()
		end
	end)
end

function M.ensure_settings_loaded()
	if not settings_request and not M.saving:peek() and (not M.loaded:peek() or settings_error) then
		M.load_settings()
	end
end

function M.ensure_loaded()
	M.ensure_settings_loaded()
	if not crew_request and (not M.crew:peek() or crew_error) then
		M.load_crew(nil)
	end
end

local HARNESS_LABELS: { [string]: string } = {
	["claude-code"] = "Claude Code",
	codex = "Codex",
	antigravity = "Antigravity",
	cursor = "Cursor",
	grok = "Grok",
	devin = "Devin",
	opencode = "OpenCode",
	pi = "Pi",
	omp = "OMP",
	hermes = "Hermes",
	muse = "Muse",
}

function M.harness_label(harness_id: string?): string
	if type(harness_id) ~= "string" or harness_id == "" then
		return ""
	end
	return HARNESS_LABELS[harness_id] or harness_id
end

function M.preset_for_chat(session: any?): CrewPreset?
	local preset_id: string? = nil
	if type(session) == "table" then
		if type(session.navigator) == "table" and type(session.navigator.crewPresetId) == "string" and session.navigator.crewPresetId ~= "" then
			preset_id = session.navigator.crewPresetId
		elseif type(session.parent_navigator_crew_preset_id) == "string" and session.parent_navigator_crew_preset_id ~= "" then
			preset_id = session.parent_navigator_crew_preset_id
		end
	else
		local picked = M.new_crew:get()
		if type(picked) == "string" and picked ~= "" then
			preset_id = picked
		end
	end
	if not preset_id then
		local s = M.settings:get()
		if type(s) == "table" and type(s.defaultCrewPresetId) == "string" and s.defaultCrewPresetId ~= "" then
			preset_id = s.defaultCrewPresetId
		end
	end
	local preset = M.preset_by_id(preset_id)
	if preset then
		return preset
	end
	local all = M.presets:get()
	return if type(all) == "table" then all[1] else nil
end

function M.roles_for_chat(session: any?): { CrewRoleSpec }
	local preset = M.preset_for_chat(session)
	local out: { CrewRoleSpec } = {}
	if not preset or type(preset.roles) ~= "table" then
		return out
	end
	for _, spec in preset.roles do
		if type(spec) == "table" and spec.enabled ~= false and type(spec.role) == "string" and spec.role ~= "" then
			table.insert(out, spec)
		end
	end
	return out
end

function M.role_by_slug(slug: string?, session: any?): CrewRoleSpec?
	if type(slug) ~= "string" or slug == "" then
		return nil
	end
	local want = string.lower(slug)
	for _, spec in M.roles_for_chat(session) do
		if string.lower(spec.role) == want then
			return spec
		end
	end
	return nil
end

function M.role_target_label(spec: CrewRoleSpec?): string?
	if type(spec) ~= "table" or type(spec.preferred) ~= "table" or #spec.preferred == 0 then
		return nil
	end
	local first = spec.preferred[1]
	if type(first) ~= "table" or type(first.harness) ~= "string" or first.harness == "" then
		return nil
	end
	local h = M.harness_label(first.harness)
	if type(first.model) == "string" and first.model ~= "" then
		return `{h} · {first.model}`
	end
	return h
end

function M.role_summary(spec: CrewRoleSpec): string
	local parts: { string } = {}
	local target = M.role_target_label(spec)
	if target then
		table.insert(parts, target)
	end
	if type(spec.description) == "string" and spec.description ~= "" then
		table.insert(parts, spec.description)
	end
	return table.concat(parts, " · ")
end

-- Each loader advances its request generation, superseding older replies.
function M.refresh()
	if M.saving:peek() then
		return
	end
	M.load_settings()
	M.load_crew(nil)
end

function M.save_disabled(): boolean
	return M.saving:get() or settings_stale:get()
end

local NOT_LOADED = "Wait for Navigator settings to load before saving."

function M.save_settings(next_cfg: NavigatorSettings): any
	local previous = M.settings:peek()
	if not previous or settings_stale:peek() then
		return rejected(NOT_LOADED)
	end
	if M.saving:peek() then
		return rejected("A Navigator save is already in progress.")
	end
	local presets = M.presets:peek()
	local crew, avatar, reviewer = M.new_crew:peek(), M.new_avatar:peek(), M.new_reviewer:peek()
	ui.batch(function()
		M.saving:set(true)
		apply_settings(next_cfg, if next_cfg.presets == previous.presets then presets else nil, previous)
	end)
	local optimistic_crew, optimistic_avatar = M.new_crew:peek(), M.new_avatar:peek()
	local optimistic_reviewer = M.new_reviewer:peek()
	return request("SetNavigatorSettings", next_cfg, function(reply: any)
		ui.batch(function()
			apply_settings(reply.settings, reply.allPresets, nil)
			M.saving:set(false)
		end)
	end, function()
		ui.batch(function()
			M.settings:set(previous)
			M.presets:set(presets)
			-- Preserve a new Home selection made while the write was pending.
			if M.new_crew:peek() == optimistic_crew then
				M.new_crew:set(crew)
				if M.new_reviewer:peek() == optimistic_reviewer then
					M.new_reviewer:set(reviewer)
				end
			end
			if avatar ~= optimistic_avatar and M.new_avatar:peek() == optimistic_avatar then
				M.new_avatar:set(avatar)
			end
			M.saving:set(false)
		end)
	end)
end

function M.upsert_preset(preset: CrewPreset): any
	local base = M.settings:peek()
	if not base then
		return rejected(NOT_LOADED)
	end
	local next_cfg = table.clone(base)
	local list = table.clone(base.presets or {})
	local position = #list + 1
	for i, existing in list do
		if existing.id == preset.id then
			position = i
			break
		end
	end
	list[position] = preset
	next_cfg.presets = list
	return M.save_settings(next_cfg)
end

function M.remove_or_reset_preset(id: string): any
	local base = M.settings:peek()
	if not base then
		return rejected(NOT_LOADED)
	end
	local next_cfg = table.clone(base)
	local kept: { CrewPreset } = {}
	for _, existing in base.presets or {} do
		if existing.id ~= id then
			table.insert(kept, existing)
		end
	end
	next_cfg.presets = kept
	if not M.is_builtin_id(id) and next_cfg.defaultCrewPresetId == id then
		next_cfg.defaultCrewPresetId = "auto-crew"
	end
	return M.save_settings(next_cfg)
end

function M.land_task(chat_id: string, task_id: string, commit_message: string?): any
	return engine("LandMissionTask", {
		chatId = chat_id,
		taskId = task_id,
		commitMessage = commit_message,
	})
end

function M.discard_task(chat_id: string, task_id: string, reason: string?): any
	return engine("DiscardMissionTask", {
		chatId = chat_id,
		taskId = task_id,
		reason = reason,
	})
end

function M.continue_mission(
	chat_id: string,
	opts: { extraRetries: number?, extraBudgetUsd: number?, extraConcurrency: number?, extraDepth: number?, note: string? }?
): any
	local payload: { [string]: any } = { chatId = chat_id }
	if opts then
		payload.extraRetries = opts.extraRetries
		payload.extraBudgetUsd = opts.extraBudgetUsd
		payload.extraConcurrency = opts.extraConcurrency
		payload.extraDepth = opts.extraDepth
		payload.note = opts.note
	end
	return engine("ContinueNavigator", payload)
end

function M.restore_worktree(chat_id: string, task_id: string): any
	return engine("RestoreMissionWorktree", {
		chatId = chat_id,
		taskId = task_id,
	})
end

function M.set_chat_navigator(chat_id: string, kind: string, cfg: { [string]: any }?): any
	return host.call("sessions.set_navigator", {
		id = chat_id,
		kind = kind,
		navigator = cfg,
	})
end

function M.update_navigator_identity(
	chat_id: string,
	cur_nav: any?,
	patch: NavigatorIdentityPatch
): any
	local next_nav: { [string]: any } = if type(cur_nav) == "table" then table.clone(cur_nav) else {}
	if type(patch) == "table" then
		if patch.clear_name then
			next_nav.name = nil
		elseif patch.name ~= nil then
			next_nav.name = M.normalize_name(patch.name)
		end
		if patch.clear_accent_hue then
			next_nav.accentHue = nil
		elseif patch.accent_hue ~= nil then
			next_nav.accentHue = M.normalize_hue(patch.accent_hue)
		end
	end
	return M.set_chat_navigator(chat_id, "navigator", next_nav)
end

function M.rename_navigator(chat_id: string, cur_nav: any?, raw_name: string?): any
	local clean = M.normalize_name(raw_name)
	return M.update_navigator_identity(chat_id, cur_nav, {
		name = clean,
		clear_name = clean == nil,
	})
end

function M.preset_name(id: string?): string
	local target = id or "auto-crew"
	for _, p in M.presets:get() do
		if p.id == target then
			return p.name
		end
	end
	return target
end

function M.new_config(): { [string]: any }
	local crew = M.new_crew:peek()
	local settings = M.settings:peek()
	local av = M.new_avatar:peek()
	local has_profile_default = has_profile_default_avatar(settings)
	if av == "random" or (av == "" and settings ~= nil and not has_profile_default) then
		if random_avatar_consumed then
			av = M.roll_random_avatar(M.random_avatar:peek())
		else
			av = M.random_avatar:peek()
		end
		random_avatar_consumed = true
	end
	local wa = M.new_worker_access:peek()
	local rev_ov = normalize_reviewer_override(M.new_reviewer:peek())
	local max_c = M.new_max_concurrent:peek()
	local custom_name = M.normalize_name(M.new_name:peek())
	local accent_mode = M.new_accent_mode:peek()
	local custom_hue = if accent_mode ~= "original" then M.normalize_hue(M.new_accent_hue:peek()) else nil
	local cfg: { [string]: any } = {
		crewPresetId = if crew ~= "" then crew elseif settings then settings.defaultCrewPresetId else nil,
		avatar = if type(av) == "string" and av ~= "" then av else nil,
		readOnlyNavigator = true,
	}
	if custom_name then
		cfg.name = custom_name
	end
	if custom_hue ~= nil then
		cfg.accentHue = custom_hue
	end
	if rev_ov == "on" then
		cfg.requireReviewer = true
	elseif rev_ov == "off" then
		cfg.requireReviewer = false
	end
	if type(wa) == "string" and wa ~= "" then
		cfg.workerAccess = wa
	end
	if type(max_c) == "number" and max_c > 0 then
		cfg.maxConcurrentWorkers = math.clamp(math.floor(max_c), 1, 12)
	end
	return cfg
end

return M
