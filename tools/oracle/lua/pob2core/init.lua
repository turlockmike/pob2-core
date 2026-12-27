-- pob2core: a thin, stateful library over Path of Building 2's own calc engine.
--
-- All game math comes from the vendored PoB2 checkout (vendor/PathOfBuilding-PoE2,
-- upstream dev + Infernal Legion branch). This file only drives
-- PoB's public objects: HeadlessWrapper boot, build loading, calcsTab's misc
-- calculator (the same override path PoB's tooltips and Node Power use), and
-- the passive spec. It never re-implements a formula.
--
-- The process must run with cwd = <checkout>/src, because PoB's dofile paths
-- are relative. tools/oracle/python/pob2core (Engine) handles that.

local M = { version = "0.1.0" }

local clock = os.clock
local hasSocket, socket = pcall(require, "socket")
-- @spec CAP-12#4
local function now_ms()
	if hasSocket and socket.gettime then return socket.gettime() * 1000 end
	return clock() * 1000
end
M.now_ms = now_ms

local booted = false
local loaded = nil -- { source = "xml"|"code"|"json", name = ... }

-- ---------------------------------------------------------------- boot
-- @spec CAP-12#4
function M.boot()
	if booted then return end
	-- PoB logs boot chatter with print(); keep stdout clean for JSON.
	local stderr = io.stderr
	_G.print = function(...)
		local n = select("#", ...)
		for i = 1, n do
			if i > 1 then stderr:write("\t") end
			stderr:write(tostring(select(i, ...)))
		end
		stderr:write("\n")
	end
	local t0 = now_ms()
	local corrections = require("pob2core.corrections")
	corrections.install()
	dofile("HeadlessWrapper.lua")
	corrections.check()
	booted = true
	M.boot_ms = now_ms() - t0
end

-- @spec CAP-12#4
local function need_build()
	if not loaded then error({ code = "no_build", message = "no build loaded; call load first" }) end
end

-- @spec CAP-12#4
local function recalc()
	build.buildFlag = true
	runCallback("OnFrame")
end

-- ---------------------------------------------------------------- load
-- @spec CAP-12#4
local function decode_code(code)
	code = code:gsub("%s", "")
	local raw = common.base64.decode(code:gsub("-", "+"):gsub("_", "/"))
	local ok, zlib = pcall(require, "zlib")
	if not ok then error({ code = "no_zlib", message = "build codes need lua-zlib on LUA_CPATH" }) end
	local stream = zlib.inflate()
	local xml = stream(raw)
	return xml
end

-- opts: { xml = text } | { code = text } | { json = text (GGG character API) } ; name optional
-- @spec CAP-12#4
function M.load(opts)
	M.boot()
	local t0 = now_ms()
	if opts.xml then
		loadBuildFromXML(opts.xml, opts.name or "pob2core")
		loaded = { source = "xml" }
	elseif opts.code then
		loadBuildFromXML(decode_code(opts.code), opts.name or "pob2core")
		loaded = { source = "code" }
	elseif opts.json then
		local dkjson = require("dkjson")
		local t = type(opts.json) == "string" and dkjson.decode(opts.json) or opts.json
		local char = t.character or t
		if debug.getinfo(loadBuildFromJSON, "u").nparams == 1 then
			loadBuildFromJSON(dkjson.encode(char))
		else
			loadBuildFromJSON(char, char)
		end
		loaded = { source = "json" }
	else
		error({ code = "bad_args", message = "load needs xml, code or json" })
	end
	recalc()
	loaded.ms = now_ms() - t0
	return M.info()
end

-- @spec CAP-12#4, CAP-12#6.3
function M.info()
	need_build()
	local spec = build.spec
	local alloc = 0
	for _, n in pairs(spec.allocNodes) do if n.type ~= "ClassStart" and n.type ~= "AscendClassStart" then alloc = alloc + 1 end end
	return {
		source = loaded.source,
		load_ms = loaded.ms,
		class = spec.curClassName,
		ascendancy = spec.curAscendClassName,
		level = build.characterLevel,
		treeVersion = spec.treeVersion,
		allocatedNodes = alloc,
		mainSocketGroup = build.mainSocketGroup,
	}
end

-- ---------------------------------------------------------------- skills / config
-- @spec CAP-12#4, CAP-12#6.3
function M.groups()
	need_build()
	local out = {}
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do
		local gems = {}
		for _, g in ipairs(sg.gemList or {}) do gems[#gems + 1] = g.nameSpec or "?" end
		out[#out + 1] = {
			index = i, label = sg.label or "", slot = sg.slot or "", enabled = sg.enabled ~= false,
			includeInFullDPS = sg.includeInFullDPS and true or false, gems = gems,
			main = (i == build.mainSocketGroup),
		}
	end
	return out
end

-- Pick the main socket group by 1-based index or by gem/label substring.
-- @spec CAP-12#4, CAP-12#6.3
function M.set_main(sel)
	need_build()
	local idx = tonumber(sel)
	if not idx then
		local q = tostring(sel):lower()
		for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do
			local hay = (sg.label or ""):lower()
			for _, g in ipairs(sg.gemList or {}) do hay = hay .. " " .. (g.nameSpec or ""):lower() end
			if hay:find(q, 1, true) then idx = i break end
		end
	end
	local sg = idx and build.skillsTab.socketGroupList[idx]
	if not sg then error({ code = "not_found", message = "no socket group matches " .. tostring(sel) }) end
	build.mainSocketGroup = idx
	sg.mainActiveSkill = 1
	sg.mainActiveSkillCalcs = 1
	build.modFlag = true
	recalc()
	return idx
end

-- Full DPS membership: list of group indexes, or "all", or "none".
-- @spec CAP-12#4, CAP-12#6.3
function M.set_fulldps(sel)
	need_build()
	local want = {}
	if type(sel) == "table" then for _, i in ipairs(sel) do want[tonumber(i)] = true end end
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do
		sg.includeInFullDPS = (sel == "all") or want[i] or false
	end
	recalc()
end

-- PoB ConfigTab inputs, e.g. { enemyIsBoss = "Pinnacle", conditionEnemyIgnited = true }
-- @spec CAP-12#4
function M.set_config(kv)
	need_build()
	local ct = build.configTab
	local input = ct.configSets and ct.configSets[ct.activeConfigSetId] and ct.configSets[ct.activeConfigSetId].input or ct.input
	for k, v in pairs(kv) do input[k] = v end
	ct.input = input
	if ct.BuildModList then ct:BuildModList() end
	build.modFlag = true
	recalc()
end

-- ---------------------------------------------------------------- stats
M.PLAYER_STATS = {
	"TotalEHP", "Life", "LifeUnreserved", "Mana", "ManaUnreserved", "EnergyShield", "Armour", "Evasion",
	"Spirit", "PhysicalDamageReduction", "PhysicalMaximumHitTaken", "FireMaximumHitTaken",
	"ColdMaximumHitTaken", "LightningMaximumHitTaken", "ChaosMaximumHitTaken",
	"FireResist", "ColdResist", "LightningResist", "ChaosResist", "BlockChance", "SpellBlockChance",
	"LifeRegenRecovery", "EnergyShieldRegenRecovery", "ManaRegenRecovery", "EffectiveMovementSpeedMod",
	"AverageHit", "Speed", "CritChance", "CritMultiplier", "HitChance",
	"TotalDPS", "TotalDotDPS", "CombinedDPS", "FullDPS", "FullDotDPS", "Str", "Dex", "Int",
}
M.MINION_STATS = {
	"Life", "EnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist", "ChaosResist",
	"Speed", "AverageHit", "TotalDPS", "TotalDotDPS", "CombinedDPS", "CritChance", "CritMultiplier", "HitChance",
	"LifeRegenRecovery",
}

-- @spec CAP-12#4
local function pick(src, fields)
	local o = {}
	if not src then return o end
	for _, k in ipairs(fields) do
		local v = src[k]
		if type(v) == "number" then
			if v ~= v or v == math.huge or v == -math.huge then v = nil end
			o[k] = v
		elseif type(v) == "string" or type(v) == "boolean" then o[k] = v end
	end
	return o
end

-- @spec CAP-12#4
local function full_skills(out)
	local rows, il = {}, nil
	for _, s in ipairs(type(out.SkillDPS) == "table" and out.SkillDPS or {}) do
		local src = tostring(s.source or s.sourceName or "")
		rows[#rows + 1] = { name = s.name, part = s.skillPart, dps = s.dps, count = s.count or 1, source = src }
		if src:sub(-#"(Infernal Legion)") == "(Infernal Legion)" then il = (il or 0) + (s.dps or 0) end
	end
	return rows, il
end

-- Shape a calc output table into the summary JSON agents consume.
-- @spec CAP-12#4
local function shape(out)
	local r = { player = pick(out, M.PLAYER_STATS) }
	if out.Minion then
		r.minion = pick(out.Minion, M.MINION_STATS)
		local env = build.calcsTab.mainEnv
		local mn = env and env.player and env.player.mainSkill and env.player.mainSkill.minion
		if mn then r.minion.type = mn.type end
	end
	local rows, il = full_skills(out)
	if #rows > 0 then r.fullDPS = rows end
	if il then r.infernalLegionIgniteDPS = il end
	return r
end

-- @spec CAP-12#4, CAP-12#6.3
function M.summary()
	need_build()
	local out = build.calcsTab.mainOutput
	local r = shape(out)
	r.build = M.info()
	local sg = build.skillsTab.socketGroupList[build.mainSocketGroup]
	if sg and sg.gemList and sg.gemList[1] then r.build.mainSkill = sg.gemList[1].nameSpec end
	return r
end

-- Value of a named stat from a calc output: "Life", "CombinedDPS", "Minion.CombinedDPS", "IL", "TotalDPS+Minion".
-- @spec CAP-12#4
local function stat_value(out, stat)
	if stat == "IL" or stat == "InfernalLegion" then
		local _, il = full_skills(out); return il or 0
	elseif stat == "AllDPS" then
		-- player + minion combined DPS + full-DPS roll-up when present (PoB's own offence metric basis)
		return (out.CombinedDPS or 0) + (out.Minion and out.Minion.CombinedDPS or 0)
	end
	local a, b = stat:match("^(%w+)%.(.+)$")
	if a then return (out[a] and type(out[a]) == "table" and tonumber(out[a][b])) or 0 end
	return tonumber(out[stat]) or 0
end
M.stat_value = stat_value

-- ---------------------------------------------------------------- what-if
-- @spec CAP-12#4
local function node_by_id(id)
	local n = build.spec.nodes[tonumber(id)]
	if not n then error({ code = "not_found", message = "no passive node " .. tostring(id) }) end
	return n
end

local DEFAULT_STATS = { "CombinedDPS", "Minion.CombinedDPS", "FullDPS", "IL", "TotalEHP", "Life", "EnergyShield" }

-- opts: { add = {ids}, remove = {ids}, stats = {...}, fulldps = bool, fast = bool }
-- Uses calcsTab's misc calculator override (no tree mutation), exactly like PoB's tooltips.
-- @spec CAP-12#4, CAP-12#6.3
function M.whatif(opts)
	need_build()
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local override = {}
	if opts.add and #opts.add > 0 then
		override.addNodes = {}
		for _, id in ipairs(opts.add) do override.addNodes[node_by_id(id)] = true end
	end
	if opts.remove and #opts.remove > 0 then
		override.removeNodes = {}
		for _, id in ipairs(opts.remove) do override.removeNodes[node_by_id(id)] = true end
	end
	local fast = opts.fast and { skipEHP = true } or nil
	local t0 = now_ms()
	local out = calcFunc(override, opts.fulldps ~= false, fast)
	local ms = now_ms() - t0
	local stats = opts.stats or DEFAULT_STATS
	local delta = {}
	for _, s in ipairs(stats) do
		local b, a = stat_value(base, s), stat_value(out, s)
		delta[s] = { before = b, after = a, delta = a - b, pct = b ~= 0 and (a - b) / math.abs(b) * 100 or nil }
	end
	return { delta = delta, ms = ms }
end

-- ---------------------------------------------------------------- node power sweep
-- opts: { stat = "CombinedDPS"|... (default: PoB offence/defence pair), maxDepth, allocated = bool,
--         shard = {i, n}, limit, fast = bool, fulldps = bool, ids = {...} }
-- @spec CAP-12#4, CAP-12#6.3
function M.nodepower(opts)
	need_build()
	opts = opts or {}
	local calcsTab = build.calcsTab
	local calcFunc, base = calcsTab:GetMiscCalculator()
	local granted = calcsTab.mainEnv.grantedPassives or {}
	local useFull = opts.fulldps ~= false
	local fast = opts.fast and { skipEHP = true } or nil
	local cache, evals = {}, 0

	-- Candidate list in deterministic order so shards partition cleanly across workers.
	local ids = {}
	if opts.ids then
		for _, id in ipairs(opts.ids) do ids[#ids + 1] = tonumber(id) end
	else
		for id, node in pairs(build.spec.nodes) do
			if node.modKey and node.modKey ~= "" and not granted[id] and (opts.allocated or not node.alloc) then
				local dist = node.alloc and 0 or (node.pathDist or 1000)
				if not node.alloc and (dist >= 1000) then dist = nil end -- unreachable
				if dist and (not opts.maxDepth or dist <= opts.maxDepth) then ids[#ids + 1] = id end
			end
		end
	end
	table.sort(ids)
	if opts.shard then
		-- Shard by unique mod set (not by node) so workers never repeat an eval:
		-- travel nodes share modKeys, and PoB caches by modKey too.
		local si, sn = opts.shard[1], opts.shard[2]
		local keyOf, keys, seen = {}, {}, {}
		for _, id in ipairs(ids) do
			local n = build.spec.nodes[id]
			local k = n and ((n.alloc and "-" or "+") .. n.modKey) or tostring(id)
			keyOf[id] = k
			if not seen[k] then seen[k] = true; keys[#keys + 1] = k end
		end
		table.sort(keys)
		local mine = {}
		for i, k in ipairs(keys) do if (i - 1) % sn == si - 1 then mine[k] = true end end
		local keep = {}
		for _, id in ipairs(ids) do if mine[keyOf[id]] then keep[#keep + 1] = id end end
		ids = keep
	end

	local t0 = now_ms()
	local rows = {}
	for _, id in ipairs(ids) do
		local node = build.spec.nodes[id]
		if node then
			local key = (node.alloc and "-" or "+") .. node.modKey
			local out = cache[key]
			if not out then
				out = calcFunc(node.alloc and { removeNodes = { [node] = true } } or { addNodes = { [node] = true } }, useFull, fast)
				-- calcFunc can hand back a reused env's output table; snapshot what we read.
				if fast then
					out = { CombinedDPS = out.CombinedDPS, FullDPS = out.FullDPS, SkillDPS = out.SkillDPS,
						Minion = out.Minion and { CombinedDPS = out.Minion.CombinedDPS, Life = out.Minion.Life } or nil,
						Life = out.Life, LifeUnreserved = out.LifeUnreserved, EnergyShield = out.EnergyShield,
						EnergyShieldRecoveryCap = out.EnergyShieldRecoveryCap, Armour = out.Armour, Evasion = out.Evasion,
						LifeRegenRecovery = out.LifeRegenRecovery, EnergyShieldRegenRecovery = out.EnergyShieldRegenRecovery,
						TotalEHP = out.TotalEHP, Mana = out.Mana, Spirit = out.Spirit }
				end
				cache[key] = out
				evals = evals + 1
			end
			local row = { id = id, name = node.dn, type = node.type, alloc = node.alloc or false,
				dist = node.alloc and 0 or node.pathDist, asc = node.ascendancyName }
			if opts.stat then
				local v = stat_value(out, opts.stat) - stat_value(base, opts.stat)
				row.value = v
				row.perPoint = (row.dist and row.dist > 0) and v / row.dist or v
			else
				local off, def = calcsTab:CalculateCombinedOffDefStat(out, base)
				if node.alloc then off, def = -off, -def end
				row.offence, row.defence = off, def
				row.value = off
			end
			rows[#rows + 1] = row
		end
	end
	local ms = now_ms() - t0
	table.sort(rows, function(a, b) return (a.value or 0) > (b.value or 0) end)
	if opts.limit and opts.limit < #rows then
		local cut = {}
		for i = 1, opts.limit do cut[i] = rows[i] end
		rows = cut
	end
	return { nodes = rows, candidates = #ids, evals = evals, ms = ms, stat = opts.stat or "offence/defence" }
end

-- ---------------------------------------------------------------- real tree mutation
-- Allocates/deallocates for real (path recompute + full recalc). Use for committing a plan;
-- use whatif for exploration.
-- @spec CAP-12#4
function M.allocate(ids)
	need_build()
	for _, id in ipairs(ids or {}) do
		local n = node_by_id(id)
		if not n.alloc then build.spec:AllocNode(n, n.path) end
	end
	build.spec:AddUndoState()
	build.spec:BuildAllDependsAndPaths()
	recalc()
	return M.info()
end

-- @spec CAP-12#4
function M.deallocate(ids)
	need_build()
	for _, id in ipairs(ids or {}) do
		local n = node_by_id(id)
		if n.alloc then build.spec:DeallocNode(n) end
	end
	build.spec:BuildAllDependsAndPaths()
	recalc()
	return M.info()
end

-- @spec CAP-12#4
function M.export_xml()
	need_build()
	return build:SaveDB("code")
end

-- @spec CAP-12#4
function M.search_nodes(q, limit)
	need_build()
	q = tostring(q):lower()
	local out = {}
	for id, n in pairs(build.spec.nodes) do
		local hay = (n.dn or ""):lower()
		if n.sd then for _, line in ipairs(n.sd) do hay = hay .. "\n" .. line:lower() end end
		if hay:find(q, 1, true) then
			out[#out + 1] = { id = id, name = n.dn, type = n.type, alloc = n.alloc or false, dist = n.pathDist, stats = n.sd }
		end
	end
	table.sort(out, function(a, b) return (a.dist or 1e9) < (b.dist or 1e9) end)
	if limit and #out > limit then for i = #out, limit + 1, -1 do out[i] = nil end end
	return out
end

return M
