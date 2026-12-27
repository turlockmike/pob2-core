-- pob2core.phase6_probe: Phase 6 oracle probe (CAP-09 incremental what-if, Node Power, path power and upgrade sweeps).
--
-- Drives PoB2's own override calculator (calcsTab:GetMiscCalculator -> calcs.getMiscCalculator, the path PoB's
-- tooltips and PowerBuilder use) and returns plain JSON-able tables:
--   * the Node Power candidate set (CalcsTab PowerBuilder rules, CAP-09 §7.1) with each candidate's CAP-09 §7.2
--     effect key ("+"/"-" .. modKey) and the pob-redux Patch 0002 cache-key suffix (type | attribute | allocMode |
--     covering radius jewels): nodes sharing a modKey can still calculate differently, so the probe evaluates one
--     calcFunc per *cache key* and reports both counts;
--   * `whatif` DeltaResults ({before, after, delta, pct}) for overlays of CAP-09 §4 edits: add/remove nodes,
--     grant_passive (Instill anoint via an anointed amulet copy, PoB ItemsTab:anointItem), replace_item / replace_rune
--     (repSlotName + repItem), toggle_flask / toggle_charm, set_gem / add_support (GemSelectControl's live gem-list
--     edit), set_main (override.mainSocketGroup), set_config / add_custom_mod (ConfigTab:BuildModList, restored after);
--   * `nodepower`: per-candidate values for named stat selectors and PoB's default offence/defence pair
--     (CalcsTab:CalculateCombinedOffDefStat, sign-flipped for allocated refunds), perPoint, max_depth / allocated;
--   * `path_power`: CAP-09 §7.4 pathValue (whole node.path added, or the node.depends orphan set removed);
--   * upgrade sweeps (CAP-09 §9): anoint, support gem and config sensitivity.
-- Every number is a PoB2 calcFunc output or the difference of two of them; no formula is re-implemented except the
-- stat selectors' documented sums (AllDPS, IL). All row lists are totally ordered (value DESC, id ASC; or id ASC).

local core = require("pob2core")
local P1 = require("pob2core.phase1_probe")
local P2 = require("pob2core.phase2_probe")

local P = { version = "1.0.0" }

local t_insert, t_sort, t_concat = table.insert, table.sort, table.concat
local m_huge, m_floor, m_abs = math.huge, math.floor, math.abs
local obj = P1.obj

-- CAP-09 §13.1 default what-if stats plus Spirit / Mana and the AllDPS selector.
P.DEFAULT_STATS = { "CombinedDPS", "Minion.CombinedDPS", "FullDPS", "IL", "TotalEHP", "Life", "EnergyShield", "Spirit",
	"Mana", "AllDPS" }
-- CAP-09 §7.3 named Node Power selectors exercised by the oracle.
P.NAMED_STATS = { "AllDPS", "FullDPS", "IL", "Life", "EnergyShield", "TotalEHP", "Minion.Life", "Minion.CombinedDPS" }
P.IL_SUFFIX = "(Infernal Legion)"
P.PAIR = "offence/defence"
-- CAP-09 §9 config sensitivity default: every enemyIsBoss preset value.
P.BOSS_VALUES = { "None", "Boss", "Pinnacle", "Uber" }

-- @spec CAP-12#4
local function finite(v)
	return type(v) == "number" and v == v and v ~= m_huge and v ~= -m_huge
end

-- @spec CAP-09#11
local function fail(code, message)
	error({ code = code, message = message }, 0)
end

-- @spec CAP-09#8, CAP-12#4
local function sorted_keys(t)
	local ks = {}
	for k in pairs(t or {}) do t_insert(ks, k) end
	t_sort(ks, function(a, b)
		if type(a) == type(b) then return a < b end
		return tostring(a) < tostring(b)
	end)
	return ks
end

-- JSON null for `pct` when before == 0 (CAP-09 §4 DeltaResult, v0 shape).
-- @spec CAP-09#4
local function null()
	return require("dkjson").null
end

-- @spec CAP-09#6.3, CAP-12#6.3
local function recalc()
	build.modFlag = true
	build.buildFlag = true
	runCallback("OnFrame")
end

-- ---------------------------------------------------------------- stat selectors (CAP-09 §4 StatSelector)
-- IL = sum of Full DPS rows whose source ends in "(Infernal Legion)"; present when such a row exists.
-- @spec CAP-09#4, CAP-07#6.5
local function il_value(out)
	local il, present = 0, false
	for _, s in ipairs(type(out.SkillDPS) == "table" and out.SkillDPS or {}) do
		local src = tostring(s.source or s.sourceName or "")
		if src:sub(-#P.IL_SUFFIX) == P.IL_SUFFIX then
			il = il + (s.dps or 0)
			present = true
		end
	end
	return il, present
end

-- Value of one selector in a calcFunc output -> value, present.
-- @spec CAP-09#4, CAP-09#10
function P.stat_value(out, stat)
	if stat == "IL" then return il_value(out) end
	if stat == "AllDPS" then
		local p, m = out.CombinedDPS, out.Minion and out.Minion.CombinedDPS
		return (finite(p) and p or 0) + (finite(m) and m or 0), finite(p) or finite(m)
	end
	local key = stat:match("^Minion%.(.+)$")
	local v
	if key then v = out.Minion and out.Minion[key] else v = out[stat] end
	if finite(v) then return v, true end
	return 0, false
end

-- Unknown selectors are an error (sweep.unknown_stat), never a silent 0.
-- @spec CAP-09#4, CAP-09#11
local function known_set()
	local k = { IL = true, AllDPS = true }
	for _, s in ipairs(P.DEFAULT_STATS) do k[s] = true end
	for _, s in ipairs(P.NAMED_STATS) do k[s] = true end
	for _, s in ipairs(core.PLAYER_STATS) do k[s] = true end
	for _, s in ipairs(core.MINION_STATS) do k["Minion." .. s] = true end
	return k
end

-- @spec CAP-09#4, CAP-09#7.3, CAP-09#11
local function check_stats(stats, base, fulldps)
	local known = known_set()
	for _, s in ipairs(stats) do
		if s ~= P.PAIR and not known[s] and not select(2, P.stat_value(base, s)) then
			fail("sweep.unknown_stat", "unknown stat selector " .. tostring(s))
		end
		if fulldps == false and (s == "IL" or s == "FullDPS") then
			fail("sweep.stat_needs_fulldps", s .. " needs fulldps = true")
		end
	end
end

-- One DeltaResult entry: {before, after, delta, pct}, pct = delta / |before| x 100 or null; absent flag when the
-- selector is missing from both outputs (sweep.stat_absent).
-- @spec CAP-09#4, CAP-09#10
local function delta_entry(base, out, stat)
	local b, bp = P.stat_value(base, stat)
	local a, ap = P.stat_value(out, stat)
	local d = a - b
	local e = { before = b, after = a, delta = d, pct = (b ~= 0) and (d / m_abs(b) * 100) or null() }
	if not bp and not ap then e.absent = true end
	return e
end

-- @spec CAP-09#4
local function delta_map(base, out, stats)
	local r = obj()
	for _, s in ipairs(stats) do r[s] = delta_entry(base, out, s) end
	return r
end

-- PoB's default Node Power pair over a calcFunc output (CalcsTab:CalculateCombinedOffDefStat(output, calcBase)).
-- @spec CAP-09#7.3
local function offdef(out, base, flip)
	local off, def = build.calcsTab:CalculateCombinedOffDefStat(out, base)
	if flip then off, def = -off, -def end
	return off, def
end

-- ---------------------------------------------------------------- context (main group / Full DPS / config)
-- ctx = { main = g?, fulldps = {g...} | "all" | "saved", preset = name?, config = {var = value}? }
-- @spec CAP-09#4, CAP-09#5, CAP-12#6.2, CAP-12#6.3
function P.setup(ctx)
	ctx = ctx or {}
	if ctx.preset then P2.set_preset(ctx.preset) end
	if ctx.config then core.set_config(ctx.config) end
	if ctx.main then P2.set_main(ctx.main) end
	if ctx.fulldps and ctx.fulldps ~= "saved" then core.set_fulldps(ctx.fulldps) end
	recalc()
	local fd = {}
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do if sg.includeInFullDPS then t_insert(fd, i) end end
	local _, base = build.calcsTab:GetMiscCalculator()
	local env = build.calcsTab.mainEnv
	return { main = build.mainSocketGroup, fulldps = fd, weaponSet = env.weaponSet, labels = P2.group_labels(),
		enemyIsBoss = build.configTab.input.enemyIsBoss or null(), base = delta_map(base, base, P.DEFAULT_STATS) }
end

-- ---------------------------------------------------------------- candidates (CAP-09 §7.1-7.2)
-- pob-redux Patch 0002 cache-key suffix: same modKey still differs by node type, attribute flag, allocMode and the
-- radius jewels (env.radiusJewelList index) covering the node.
-- @spec CAP-09#7.2, CAP-04#10.5
local function key_suffix(env, node)
	local s = "|" .. tostring(node.type) .. (node.isAttribute and "|attribute" or "") .. "|" .. tostring(node.allocMode or 0)
	for index, rad in ipairs(env.radiusJewelList or {}) do
		if rad.nodes and rad.nodes[node.id] then s = s .. "|r" .. index end
	end
	return s
end

-- @spec CAP-09#7.1
local function hidden_by_locked_ascendancy(node)
	if not node.unlockConstraint then return false end
	for _, uid in ipairs(node.unlockConstraint.nodes or {}) do
		local u = build.spec.nodes[uid]
		if u and u.ascendancyName and not u.alloc then return true end
	end
	return false
end

-- PowerBuilder distance with intuitive-leap-like reduction; allocated candidates use dist 0.
-- @spec CAP-09#7.1, CAP-04#10.3
local function distance(node)
	if node.alloc then return 0 end
	local dist = node.pathDist or 1000
	for _, leap in ipairs(node.intuitiveLeapLikesAffecting or {}) do
		if leap.alloc then dist = math.max(math.min(leap.pathDist or 1000, dist), 1) end
	end
	return dist
end

-- Candidate list, id ASC. opts = { allocated = bool, max_depth = n?, ids = {..}? (explicit, still validated) }
-- @spec CAP-09#7.1, CAP-09#7.2, CAP-09#10
function P.candidate_list(opts)
	opts = opts or {}
	local env = build.calcsTab.mainEnv
	local granted = env.grantedPassives or {}
	local only
	if opts.ids then
		only = {}
		for _, id in ipairs(opts.ids) do
			local n = build.spec.nodes[tonumber(id)]
			if not n then fail("sweep.unknown_node", "no passive node " .. tostring(id)) end
			only[n.id] = true
		end
	end
	local list = {}
	for id, node in pairs(build.spec.nodes) do
		if (not only or only[id]) and node.modKey and node.modKey ~= "" and not granted[id]
			and not hidden_by_locked_ascendancy(node) and (opts.allocated or only or not node.alloc) then
			local dist = distance(node)
			if (node.alloc or dist < 1000) and (not opts.max_depth or dist <= opts.max_depth) then
				t_insert(list, { node = node, id = id, dist = dist, key = (node.alloc and "-" or "+") .. node.modKey,
					suffix = key_suffix(env, node) })
			end
		end
	end
	t_sort(list, function(a, b) return a.id < b.id end)
	return list
end

-- @spec CAP-09#7.1, CAP-09#7.2
local function candidate_row(c)
	local n = c.node
	return { id = c.id, name = n.dn, type = n.type, alloc = n.alloc and true or false, dist = c.dist,
		asc = n.ascendancyName or null(), modKey = n.modKey, key_suffix = c.suffix,
		path_len = (not n.alloc and n.path) and #n.path or 0, depends_len = (n.alloc and n.depends) and #n.depends or 0 }
end

-- Distinct counts: CAP-09 §7.2 effect keys and Patch-0002 cache keys.
-- @spec CAP-09#7.2
local function key_counts(list)
	local k, e, nk, ne = {}, {}, 0, 0
	for _, c in ipairs(list) do
		if not k[c.key] then k[c.key] = true; nk = nk + 1 end
		if not e[c.key .. c.suffix] then e[c.key .. c.suffix] = true; ne = ne + 1 end
	end
	return nk, ne
end

-- @spec CAP-09#7.1, CAP-09#7.2
function P.candidates(opts)
	local list = P.candidate_list(opts)
	local rows, hist = {}, obj()
	for i, c in ipairs(list) do
		rows[i] = candidate_row(c)
		local d = tostring(c.dist)
		hist[d] = (hist[d] or 0) + 1
	end
	local nk, ne = key_counts(list)
	return { candidates = #list, unique_keys = nk, unique_cache_keys = ne, dist_histogram = hist, rows = rows }
end

-- ---------------------------------------------------------------- overlays (CAP-09 §4 Edit)
-- @spec CAP-09#4, CAP-09#10
local function node_of(id)
	local n = build.spec.nodes[tonumber(id)]
	if not n then fail("sweep.unknown_node", "no passive node " .. tostring(id)) end
	return n
end

-- @spec CAP-09#4, CAP-05#10.1
local function equipped(slotName)
	local slot = build.itemsTab.slots[slotName]
	if not slot then fail("overlay.invalid_edit", "no item slot " .. tostring(slotName)) end
	return build.itemsTab.items[slot.selItemId], slot
end

-- @spec CAP-09#4, CAP-05#10.1
local function new_item(raw)
	local item = new("Item"):Item(raw)
	if not item.base then fail("overlay.unknown_item", "unknown item base in replacement item") end
	return item
end

-- Anointed copy of the equipped amulet (ItemsTab:anointItem: enchant slot 1 replaced by "Allocates <name>").
-- @spec CAP-09#9, CAP-04#10.6
local function anointed_amulet(node)
	local cur = equipped("Amulet")
	if not cur then fail("overlay.invalid_edit", "grant_passive needs an equipped amulet") end
	local item = new("Item"):Item(cur:BuildRaw())
	item.id = cur.id
	if #item.enchantModLines >= 1 then table.remove(item.enchantModLines, 1) end
	t_insert(item.enchantModLines, 1, { enchant = true, line = "Allocates " .. node.dn })
	item:BuildAndParseRaw()
	local ok = false
	for _, ml in ipairs(item.enchantModLines) do
		if ml.line == "Allocates " .. node.dn and #(ml.modList or {}) > 0 and not ml.extra then ok = true end
	end
	if not ok then fail("overlay.invalid_edit", "anoint line did not parse: Allocates " .. node.dn) end
	return item
end

-- Gem data by display name (support or active), the same lookup the gem selector's exact-name match does.
-- @spec CAP-09#9, CAP-06#4.2
local function gem_by_name(name, support)
	-- Six names belong to a skill and a support gem (Unleash, Bone Shrapnel, ...). pairs() returns
	-- them in random order, so prefer the wanted kind and then the lowest id.
	local id, best
	for gid, g in pairs(build.data.gems) do
		if g.name == name then
			local fits = ((g.grantedEffect and g.grantedEffect.support) or false) == (support or false)
			if not id or (fits and not best) or (fits == best and gid < id) then id, best = gid, fits end
		end
	end
	if id then return id, build.data.gems[id] end
	fail("overlay.invalid_edit", "unknown gem " .. tostring(name))
end

-- @spec CAP-09#9, CAP-06#4.2
local function group_of(g)
	local sg = build.skillsTab.socketGroupList[tonumber(g)]
	if not sg then fail("overlay.invalid_edit", "no socket group " .. tostring(g)) end
	return sg
end

-- New gem instance (GemSelectControl:CalcOutputWithThisGem fields).
-- @spec CAP-09#9, CAP-06#4.2
local function gem_instance(gemId, gemData)
	local st = build.skillsTab
	local gi = { level = gemData.naturalMaxLevel, quality = st.defaultGemQuality or 0, count = 1, enabled = true,
		enableGlobal1 = true, enableGlobal2 = true, gemId = gemId, nameSpec = gemData.name,
		skillId = gemData.grantedEffectId, corrupted = st.defaultCorruptionState, corruptLevel = st.defaultCorruptionLevel }
	gi.gemData = gemData
	gi.level = st:ProcessGemLevel(gemData)
	return gi
end

-- Live config edit through the ConfigTab input + BuildModList path; returns the undo closure.
-- @spec CAP-09#4, CAP-10#6.4
local function config_edit(input)
	local ct = build.configTab
	local set = ct.configSets[ct.activeConfigSetId].input
	local old = {}
	for _, k in ipairs(sorted_keys(input)) do
		old[k] = { v = set[k] }
		set[k] = input[k]
	end
	ct:BuildModList()
	return function()
		for k, o in pairs(old) do set[k] = o.v end
		ct:BuildModList()
	end
end

-- Compile an edit list into a PoB override plus live mutations (applied now, undone by the returned closure).
-- @spec CAP-09#4, CAP-09#6.1, CAP-09#10
local function apply_edits(edits)
	local override, undo = {}, {}
	-- @spec CAP-09#4, CAP-09#6.1
	local function set_rep(slot, item)
		if override.repSlotName then fail("overlay.invalid_edit", "one item/rune/anoint replacement per overlay") end
		override.repSlotName, override.repItem = slot, item
	end
	local ok, err = pcall(function()
		for _, e in ipairs(edits or {}) do
			local op = e.op
			if op == "add_nodes" then
				override.addNodes = override.addNodes or {}
				for _, id in ipairs(e.ids) do override.addNodes[node_of(id)] = true end
			elseif op == "remove_nodes" then
				override.removeNodes = override.removeNodes or {}
				for _, id in ipairs(e.ids) do
					local n = node_of(id)
					if not n.alloc then fail("overlay.invalid_edit", "node " .. id .. " is not allocated") end
					override.removeNodes[n] = true
				end
			elseif op == "grant_passive" then
				local n = node_of(e.node)
				if not (n.recipe and #n.recipe >= 1) then fail("overlay.invalid_edit", "node " .. e.node .. " has no Instill recipe") end
				set_rep("Amulet", anointed_amulet(n))
			elseif op == "replace_item" then
				equipped(e.slot)
				set_rep(e.slot, new_item(e.raw))
			elseif op == "replace_rune" then
				local cur = equipped(e.slot)
				if not cur then fail("overlay.invalid_edit", "no item in " .. e.slot) end
				if not data.itemMods.Runes[e.rune] and e.rune ~= "None" then fail("overlay.unknown_item", "unknown rune " .. tostring(e.rune)) end
				local item = new("Item"):Item(cur:BuildRaw())
				item.id = cur.id
				if (e.index or 1) > (item.itemSocketCount or 0) then fail("overlay.invalid_edit", "rune socket " .. tostring(e.index) .. " out of range") end
				item.runes[e.index or 1] = e.rune
				item:UpdateRunes()
				item:BuildAndParseRaw()
				set_rep(e.slot, item)
			elseif op == "toggle_flask" or op == "toggle_charm" then
				local item = equipped(e.slot)
				if not item then fail("overlay.invalid_edit", "no item in " .. e.slot) end
				override[op == "toggle_flask" and "toggleFlask" or "toggleCharm"] = item
			elseif op == "set_main" then
				group_of(e.group)
				override.mainSocketGroup = tonumber(e.group)
			elseif op == "set_gem" then
				local sg = group_of(e.group)
				local gem = sg.gemList[e.index]
				if not gem then fail("overlay.invalid_edit", "no gem " .. tostring(e.index) .. " in group " .. tostring(e.group)) end
				local old = copyTable(gem, true)
				if e.name then
					local gid, gd = gem_by_name(e.name)
					gem.gemId, gem.nameSpec, gem.skillId, gem.gemData = gid, gd.name, gd.grantedEffectId, gd
				end
				if e.level then gem.level = e.level end
				if e.quality then gem.quality = e.quality end
				if e.enabled ~= nil then gem.enabled = e.enabled end
				gem.displayEffect = nil
				t_insert(undo, function()
					for _, k in ipairs({ "gemId", "nameSpec", "skillId", "gemData", "level", "quality", "enabled", "displayEffect" }) do gem[k] = old[k] end
				end)
			elseif op == "add_support" then
				local sg = group_of(e.group)
				local gid, gd = gem_by_name(e.name, true)
				local display = sg.displayGemList
				t_insert(sg.gemList, gem_instance(gid, gd))
				local idx = #sg.gemList
				t_insert(undo, function()
					table.remove(sg.gemList, idx)
					sg.displayGemList = display
				end)
			elseif op == "set_config" then
				t_insert(undo, config_edit(e.input))
			elseif op == "add_custom_mod" then
				local ct = build.configTab
				local set = ct.configSets[ct.activeConfigSetId]
				local saved = set.customModsList
				local list = {}
				for _, b in ipairs(saved or {}) do t_insert(list, b) end
				t_insert(list, { title = "whatif", enabled = true, text = e.line })
				set.customModsList = list
				ct:BuildModList()
				t_insert(undo, function() set.customModsList = saved; ct:BuildModList() end)
			else
				fail("overlay.invalid_edit", "unknown edit op " .. tostring(op))
			end
		end
	end)
	-- @spec CAP-09#6.1
	local function revert()
		for i = #undo, 1, -1 do undo[i]() end
	end
	if not ok then revert(); error(err, 0) end
	return override, revert, #undo > 0
end

-- Evaluate one overlay with the given calculator; live mutations are undone before returning.
-- @spec CAP-09#5, CAP-09#6.1
local function eval_overlay(calcFunc, edits, fulldps)
	local override, revert, live = apply_edits(edits)
	local ok, out = pcall(calcFunc, override, fulldps ~= false)
	revert()
	if not ok then error(out, 0) end
	return out, live
end

-- opts = { edits = [...], stats = [...]?, fulldps = bool? } -> DeltaResult
-- @spec CAP-09#4, CAP-09#5, CAP-09#13
function P.whatif(opts)
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local stats = opts.stats or P.DEFAULT_STATS
	check_stats(stats, base, opts.fulldps)
	local out, live = eval_overlay(calcFunc, opts.edits, opts.fulldps)
	local r = { edits = opts.edits or {}, stats = delta_map(base, out, stats) }
	if live then recalc() end
	return r
end

-- Many what-ifs on one base: opts = { items = [ {id, edits} ], stats } -> [ {id, edits, stats} ] (input order).
-- @spec CAP-09#4, CAP-09#5
function P.whatif_batch(opts)
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local stats = opts.stats or P.DEFAULT_STATS
	check_stats(stats, base, opts.fulldps)
	local rows, anyLive = {}, false
	for i, it in ipairs(opts.items or {}) do
		local out, live = eval_overlay(calcFunc, it.edits, opts.fulldps)
		anyLive = anyLive or live
		rows[i] = { id = it.id, edits = it.edits, stats = delta_map(base, out, stats) }
	end
	if anyLive then recalc() end
	return rows
end

-- ---------------------------------------------------------------- Node Power (CAP-09 §7.3-7.5)
-- Ranked order: value DESC, id ASC (CAP-09 §7.5 total order).
-- @spec CAP-09#7.5, CAP-09#8
local function rank(rows)
	t_sort(rows, function(a, b)
		if a.value ~= b.value then return a.value > b.value end
		return a.id < b.id
	end)
	return rows
end

-- @spec CAP-09#7.3, CAP-09#7.5
local function per_point(v, dist)
	if dist and dist > 0 then return v / dist end
	return v
end

-- Patch-0002 split report: every effect key ("+"/"-" .. modKey) whose candidates fall into more than one cache key
-- (different node type / attribute flag / allocMode / covering radius jewels). Per cache key: suffix, member ids and
-- the measured values; `differs` = some selector value differs between the cache keys of that effect key, i.e. a
-- modKey-only dedupe (CAP-09 §7.2) would have returned a wrong value for those members. Ordered by first member id.
-- @spec CAP-09#7.2, CAP-04#10.5
local function split_report(list, cache, members, stats)
	local byKey, order = {}, {}
	for _, c in ipairs(list) do
		local s = byKey[c.key]
		if not s then
			s = { firsts = {}, seen = {} }
			byKey[c.key] = s
			t_insert(order, c.key)
		end
		if not s.seen[c.suffix] then
			s.seen[c.suffix] = true
			t_insert(s.firsts, c)
		end
	end
	local splits, ndiff = {}, 0
	for _, key in ipairs(order) do
		local s = byKey[key]
		if #s.firsts > 1 then
			local ref = cache[key .. s.firsts[1].suffix]
			local rows, differ = {}, {}
			for _, c in ipairs(s.firsts) do
				local ck = key .. c.suffix
				local m = cache[ck]
				local ids, vals = {}, obj()
				for _, mc in ipairs(members[ck]) do t_insert(ids, mc.id) end
				for _, st in ipairs(stats) do
					if st == P.PAIR then
						vals.offence, vals.defence = m.off, m.def
						if m.off ~= ref.off or m.def ~= ref.def then differ[st] = true end
					else
						vals[st] = m[st]
						if m[st] ~= ref[st] then differ[st] = true end
					end
				end
				t_insert(rows, { suffix = c.suffix, ids = ids, values = vals })
			end
			local ds = sorted_keys(differ)
			if #ds > 0 then ndiff = ndiff + 1 end
			t_insert(splits, { key = key, cache_keys = rows, differs = #ds > 0, differs_stats = ds })
		end
	end
	return splits, ndiff
end

-- opts = { stats = [selector | "offence/defence"], max_depth, allocated, ids?, fulldps, verify_keys = n }
-- -> { candidates, unique_keys, unique_cache_keys, evals, tables = { [stat] = ranked rows }, key_checks, split_keys,
--      split_count, split_differs }
-- One calcFunc per Patch-0002 cache key; values fan back out to every candidate sharing it.
-- @spec CAP-09#7.1, CAP-09#7.2, CAP-09#7.3, CAP-09#7.5, CAP-09#10, CAP-09#13
function P.nodepower(opts)
	opts = opts or {}
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local stats = opts.stats or { P.PAIR }
	check_stats(stats, base, opts.fulldps)
	local list = P.candidate_list(opts)
	local cache, evals, members = {}, 0, {}
	-- @spec CAP-09#7.3
	local function measure(c, override)
		local out = calcFunc(override, opts.fulldps ~= false)
		local m = {}
		for _, s in ipairs(stats) do
			if s == P.PAIR then
				m.off, m.def = offdef(out, base, c.node.alloc)
			else
				m[s] = P.stat_value(out, s) - P.stat_value(base, s)
			end
		end
		return m
	end
	-- @spec CAP-09#7.3
	local function override_for(c)
		if c.node.alloc then return { removeNodes = { [c.node] = true } } end
		return { addNodes = { [c.node] = true } }
	end
	for _, c in ipairs(list) do
		local ck = c.key .. c.suffix
		if not cache[ck] then
			cache[ck] = measure(c, override_for(c))
			evals = evals + 1
			members[ck] = {}
		end
		t_insert(members[ck], c)
	end
	-- Red-team check: the last member (highest id) of up to verify_keys multi-member cache keys re-evaluated alone
	-- must reproduce the shared value bit for bit.
	local checks = {}
	local nverify = opts.verify_keys or 0
	if nverify > 0 then
		local multi = {}
		for ck, ms in pairs(members) do if #ms > 1 then t_insert(multi, ck) end end
		t_sort(multi, function(a, b) return members[a][1].id < members[b][1].id end)
		local step = math.max(1, m_floor(#multi / nverify))
		for i = 1, #multi, step do
			if #checks >= nverify then break end
			local ms = members[multi[i]]
			local c = ms[#ms]
			local m = measure(c, override_for(c))
			local same = true
			for k, v in pairs(cache[multi[i]]) do if m[k] ~= v then same = false end end
			t_insert(checks, { first = ms[1].id, last = c.id, members = #ms, same = same })
		end
	end
	local tables = obj()
	for _, s in ipairs(stats) do
		local rows = {}
		for _, c in ipairs(list) do
			local m = cache[c.key .. c.suffix]
			if s == P.PAIR then
				t_insert(rows, { id = c.id, value = m.off, offence = m.off, defence = m.def,
					perPoint = per_point(m.off, c.dist), defencePerPoint = per_point(m.def, c.dist) })
			else
				t_insert(rows, { id = c.id, value = m[s], perPoint = per_point(m[s], c.dist) })
			end
		end
		tables[s] = rank(rows)
	end
	local splits, ndiff = split_report(list, cache, members, stats)
	local nk, ne = key_counts(list)
	return { stats = stats, candidates = #list, unique_keys = nk, unique_cache_keys = ne, evals = evals,
		max_depth = opts.max_depth or null(), allocated = opts.allocated and true or false, tables = tables,
		key_checks = checks, split_keys = splits, split_count = #splits, split_differs = ndiff }
end

-- CAP-09 §7.4 path value for explicit targets: unallocated non-ascendancy dist > 1 adds the whole node.path,
-- allocated with > 1 dependents removes node.depends; otherwise pathValue = value.
-- opts = { ids = {...}, stats = [...] } -> rows (id ASC) { id, alloc, dist, path = {ids}, values, pathValues }
-- @spec CAP-09#7.4, CAP-09#10
function P.path_power(opts)
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local stats = opts.stats or { "AllDPS" }
	check_stats(stats, base, opts.fulldps)
	local list = P.candidate_list({ ids = opts.ids, allocated = true })
	local rows = {}
	-- @spec CAP-09#7.4
	local function vals(out, flip)
		local v = obj()
		for _, s in ipairs(stats) do
			if s == P.PAIR then
				local off, def = offdef(out, base, flip)
				v.offence, v.defence = off, def
			else
				v[s] = P.stat_value(out, s) - P.stat_value(base, s)
			end
		end
		return v
	end
	for _, c in ipairs(list) do
		local n = c.node
		local single = n.alloc and { removeNodes = { [n] = true } } or { addNodes = { [n] = true } }
		local v = vals(calcFunc(single, opts.fulldps ~= false), n.alloc)
		local set, ids, kind = nil, {}, "single"
		if not n.alloc and n.path and not n.ascendancyName and c.dist > 1 then
			set, kind = {}, "path"
			for _, pn in pairs(n.path) do set[pn] = true; t_insert(ids, pn.id) end
		elseif n.alloc and n.depends and not n.ascendancyName and #n.depends > 1 then
			set, kind = {}, "depends"
			for _, pn in pairs(n.depends) do set[pn] = true; t_insert(ids, pn.id) end
		end
		t_sort(ids)
		local pv = v
		if set then
			pv = vals(calcFunc(n.alloc and { removeNodes = set } or { addNodes = set }, opts.fulldps ~= false), n.alloc)
		end
		t_insert(rows, { id = c.id, name = n.dn, alloc = n.alloc and true or false, dist = c.dist, kind = kind,
			path = ids, values = v, pathValues = pv })
	end
	return rows
end

-- ---------------------------------------------------------------- upgrade sweeps (CAP-09 §9)
-- Rank DeltaResult rows by one stat's delta: value DESC, id ASC.
-- @spec CAP-09#9, CAP-09#7.5
local function rank_by(rows, stat)
	for _, r in ipairs(rows) do r.value = r.stats[stat].delta end
	return rank(rows)
end

-- Instill notables (non-empty node.recipe) that are neither allocated nor granted, id ASC.
-- @spec CAP-09#9, CAP-04#10.6
function P.anoint_pool()
	local granted = build.calcsTab.mainEnv.grantedPassives or {}
	local ids = {}
	for id, n in pairs(build.spec.tree.nodes) do
		local live = build.spec.nodes[id]
		if n.recipe and #n.recipe >= 1 and live and not live.alloc and not granted[id] then t_insert(ids, id) end
	end
	t_sort(ids)
	return ids
end

-- opts = { sample = n (evenly spaced over the id-sorted pool), ids = {..}?, stats, rank_stat }
-- @spec CAP-09#9, CAP-09#4
function P.anoint_sweep(opts)
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local stats = opts.stats or P.DEFAULT_STATS
	check_stats(stats, base, opts.fulldps)
	local pool = P.anoint_pool()
	local ids = opts.ids
	if not ids then
		ids = {}
		local n = opts.sample or #pool
		for k = 0, math.min(n, #pool) - 1 do t_insert(ids, pool[m_floor(k * #pool / math.min(n, #pool)) + 1]) end
	end
	local rows = {}
	for _, id in ipairs(ids) do
		local node = build.spec.nodes[id]
		local edits = { { op = "grant_passive", node = id } }
		local out = eval_overlay(calcFunc, edits, opts.fulldps)
		local recipe = {}
		for i, r in ipairs(node.recipe or {}) do recipe[i] = r end
		t_insert(rows, { id = id, name = node.dn, recipe = recipe, edit = edits[1], stats = delta_map(base, out, stats) })
	end
	return { pool = #pool, evaluated = #rows, rank_stat = opts.rank_stat or "AllDPS",
		rows = rank_by(rows, opts.rank_stat or "AllDPS") }
end

-- Support gems the gem selector would list (not item/tree-granted, not legacy), name ASC.
-- @spec CAP-09#9, CAP-06#4.2
local function support_gems()
	local list = {}
	for gid, g in pairs(build.data.gems) do
		local ge = g.grantedEffect
		if ge and ge.support and not ge.fromItem and not ge.fromTree and not ge.legacy then t_insert(list, { id = gid, data = g }) end
	end
	t_sort(list, function(a, b)
		if a.data.name ~= b.data.name then return a.data.name < b.data.name end
		return a.id < b.id
	end)
	return list
end

-- One add_support overlay per support passing calcLib.canGrantedEffectSupportActiveSkill for the group's
-- displaySkillList (GemSelectControl canSupport); ineligible and already-socketed supports are counted, not evaluated.
-- opts = { group, stats, rank_stat, limit? (first n eligible by name) }
-- @spec CAP-09#9, CAP-06#4.2, CAP-09#11
function P.support_sweep(opts)
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local stats = opts.stats or P.DEFAULT_STATS
	check_stats(stats, base, opts.fulldps)
	local sg = group_of(opts.group)
	local present = {}
	for _, gem in ipairs(sg.gemList or {}) do
		if gem.gemData then present[gem.gemData.name] = true end
	end
	local rows, skipped, already, names = {}, 0, 0, {}
	for _, s in ipairs(support_gems()) do
		if present[s.data.name] then
			already = already + 1
		else
			local ok = false
			for _, active in ipairs(sg.displaySkillList or {}) do
				if calcLib.canGrantedEffectSupportActiveSkill(s.data.grantedEffect, active) then ok = true break end
			end
			if not ok then
				skipped = skipped + 1
			elseif not opts.limit or #names < opts.limit then
				t_insert(names, s.data.name)
			end
		end
	end
	for _, name in ipairs(names) do
		local edits = { { op = "add_support", group = tonumber(opts.group), name = name } }
		local out = eval_overlay(calcFunc, edits, opts.fulldps)
		t_insert(rows, { id = name, edit = edits[1], stats = delta_map(base, out, stats) })
	end
	recalc()
	return { group = tonumber(opts.group), label = sg.label or "", eligible = #names, skipped = skipped,
		already_socketed = already, rank_stat = opts.rank_stat or "AllDPS", rows = rank_by(rows, opts.rank_stat or "AllDPS") }
end

-- One set_config overlay per value of `var` (default enemyIsBoss x None/Boss/Pinnacle/Uber).
-- @spec CAP-09#9, CAP-10#6.4
function P.config_sweep(opts)
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local stats = opts.stats or P.DEFAULT_STATS
	check_stats(stats, base, opts.fulldps)
	local var = opts.var or "enemyIsBoss"
	local rows = {}
	for _, val in ipairs(opts.values or P.BOSS_VALUES) do
		local edits = { { op = "set_config", input = { [var] = val } } }
		local out = eval_overlay(calcFunc, edits, opts.fulldps)
		t_insert(rows, { id = tostring(val), edit = edits[1], stats = delta_map(base, out, stats) })
	end
	recalc()
	return { var = var, saved = build.configTab.input[var] or null(), rank_stat = opts.rank_stat or "AllDPS",
		rows = rank_by(rows, opts.rank_stat or "AllDPS") }
end

-- ---------------------------------------------------------------- live invariants (CAP-09 §13)
-- No-op overlay reproduces the base exactly (delta 0, not <= eps) for every default stat.
-- @spec CAP-09#13, CAP-09#4
function P.test_noop_invariant()
	local calcFunc, base = build.calcsTab:GetMiscCalculator()
	local out = calcFunc({}, true)
	for _, s in ipairs(P.DEFAULT_STATS) do
		local d = P.stat_value(out, s) - P.stat_value(base, s)
		if d ~= 0 then return { ok = false, message = s .. " no-op delta " .. string.format("%.17g", d) } end
	end
	return { ok = true }
end

-- whatif(add top) == nodepower value for the top AllDPS candidate at max_depth 1 (CAP-09 §13.2, exact here: same
-- calculator), then allocate-for-real changes AllDPS by the same amount within 1e-6 and deallocating restores the
-- base Minion.CombinedDPS (CAP-09 §13.3).
-- @spec CAP-09#13, CAP-09#7.3
function P.test_whatif_equals_nodepower()
	local np = P.nodepower({ stats = { "AllDPS" }, max_depth = 1 })
	local top = np.tables.AllDPS[1]
	if not top then return { ok = true, message = "no dist-1 candidates" } end
	local w = P.whatif({ edits = { { op = "add_nodes", ids = { top.id } } }, stats = { "AllDPS", "Minion.CombinedDPS" } })
	if w.stats.AllDPS.delta ~= top.value then
		return { ok = false, message = string.format("whatif %.17g != nodepower %.17g (node %d)", w.stats.AllDPS.delta, top.value, top.id) }
	end
	local _, base = build.calcsTab:GetMiscCalculator()
	local before = P.stat_value(base, "AllDPS")
	local minionBefore = P.stat_value(base, "Minion.CombinedDPS")
	core.allocate({ top.id })
	local _, after = build.calcsTab:GetMiscCalculator()
	local real = P.stat_value(after, "AllDPS") - before
	core.deallocate({ top.id })
	local _, restored = build.calcsTab:GetMiscCalculator()
	local okAlloc = m_abs(real - top.value) <= 1e-6 * math.max(1, m_abs(top.value))
	local okRestore = P.stat_value(restored, "Minion.CombinedDPS") == minionBefore
	return { ok = okAlloc and okRestore, top = top.id, value = top.value, allocate_delta = real,
		message = (not okAlloc and "allocate delta differs") or (not okRestore and "deallocate did not restore") or nil }
end

-- @spec CAP-09#13, CAP-12#16.1
function P.run_invariants()
	return { noop = P.test_noop_invariant(), whatif_equals_nodepower = P.test_whatif_equals_nodepower() }
end

-- Phase 6 builds reuse the Phase 4 recipe interpreter (Phase 2 socket groups + minion main-skill selection).
-- @spec CAP-12#6.1
function P.construct(recipe)
	return require("pob2core.phase4_probe").construct(recipe)
end

-- Offline self-check: selector list shapes (no build needed).
-- @spec CAP-09#4, CAP-12#4
function P.test_phase6_lists()
	local seen = {}
	for _, s in ipairs(P.DEFAULT_STATS) do
		if seen[s] then return false, "duplicate default stat " .. s end
		seen[s] = true
	end
	for _, s in ipairs({ "CombinedDPS", "Minion.CombinedDPS", "FullDPS", "IL", "TotalEHP", "Life", "EnergyShield" }) do
		if not seen[s] then return false, "CAP-09 §13.1 default stat missing: " .. s end
	end
	return true, nil
end

return P
