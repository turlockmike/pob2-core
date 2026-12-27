-- pob2core.phase1_probe: Phase 1 deep oracle probe (pools, defences, tree, equipment, ModDB queries).
--
-- Reads PoB2's own live objects after a full recalc (build.calcsTab.mainOutput / mainEnv,
-- build.spec, build.itemsTab) and returns plain JSON-able tables. Like pob2core/init.lua it never
-- re-implements a formula: every number below is a value PoB2 computed. The only "logic" here is
-- (a) serialization (ids as string keys, sorted lists, cycle-safe mod tables) and (b) the
-- `construct` recipe interpreter that builds synthetic adversarial builds through PoB2's public
-- APIs (SelectClass, AllocNode, SwitchAttributeNode, ItemsTab:AddItem, ConfigTab inputs) and
-- exports them with build:SaveDB, so every adversarial fixture is a real PoB2 XML build.

local P = { version = "1.0.0" }

local t_insert, t_sort, t_concat = table.insert, table.sort, table.concat
local m_huge = math.huge

-- Phase 1 player metrics (CAP-12 §6.3 item 3; README §3 Phase 1 gate) read from mainOutput.
P.PLAYER_STATS = {
	"Str", "Dex", "Int", "ReqStr", "ReqDex", "ReqInt", "Omni",
	"Life", "LifeUnreserved", "LifeRecoverable", "LifeReserved", "LifeRegenRecovery", "LifeRecharge",
	"Mana", "ManaUnreserved", "ManaReserved", "ManaRegenRecovery",
	"EnergyShield", "EnergyShieldRecharge", "EnergyShieldRechargeDelay", "EnergyShieldRegenRecovery", "EnergyShieldRecoveryCap",
	"Ward", "Spirit", "SpiritUnreserved", "SpiritReserved",
	"Armour", "Evasion", "EvadeChance", "MeleeEvadeChance", "ProjectileEvadeChance", "PhysicalDamageReduction",
	"FireResist", "ColdResist", "LightningResist", "ChaosResist",
	"FireResistTotal", "ColdResistTotal", "LightningResistTotal", "ChaosResistTotal",
	"FireResistOverCap", "ColdResistOverCap", "LightningResistOverCap", "ChaosResistOverCap",
	"FireResistMax", "ColdResistMax", "LightningResistMax", "ChaosResistMax",
	"BlockChance", "BlockChanceMax", "BlockChanceOverCap", "SpellBlockChance", "SpellBlockChanceMax", "ShieldBlockChance",
	"EffectiveMovementSpeedMod", "MovementSpeedMod",
	"CharmLimit", "EmptyCharms", "LifeFlaskRecovery", "ManaFlaskRecovery",
	"GlobalItemAttributeRequirements", "GlobalWeaponAttributeRequirements",
	"PassivePointsToWeaponSetPoints", "ExtraPoints", "TotalEHP",
}

-- ModDB queries captured on every build: {kind, stat}. CAP-03 §11 item 2 query parity ground truth.
P.DEFAULT_QUERIES = {}
for _, stat in ipairs({ "Life", "Mana", "EnergyShield", "Armour", "Evasion", "Spirit", "Str", "Dex", "Int",
		"FireResist", "ColdResist", "LightningResist", "ChaosResist", "ElementalResist",
		"FireResistMax", "ColdResistMax", "LightningResistMax", "ChaosResistMax",
		"BlockChance", "SpellBlockChance", "MovementSpeed", "CharmLimit", "Defences", "PhysicalDamage" }) do
	for _, kind in ipairs({ "BASE", "INC", "MORE" }) do t_insert(P.DEFAULT_QUERIES, { kind = kind, stat = stat }) end
end
for _, flag in ipairs({ "ChaosInoculation", "Condition:WeaponSet1", "Condition:WeaponSet2", "Condition:UsingCharm",
		"Condition:UsingFlask", "CannotGainSpiritFromEquipment", "EnergyShieldToMana" }) do
	t_insert(P.DEFAULT_QUERIES, { kind = "FLAG", stat = flag })
end
for _, stat in ipairs({ "Life", "CharmLimit", "ChaosResist", "FireResistMax", "ColdResistMax", "LightningResistMax" }) do
	t_insert(P.DEFAULT_QUERIES, { kind = "OVERRIDE", stat = stat })
end

-- ---------------------------------------------------------------- serialization helpers
local OBJECT = { __jsontype = "object" }
-- Mark a table as a JSON object so an empty map encodes as {} (dkjson's default for empty tables is []).
-- @spec CAP-12#4
local function obj(t)
	return setmetatable(t or {}, OBJECT)
end
P.obj = obj

-- @spec CAP-12#4
local function finite(v)
	return type(v) == "number" and v == v and v ~= m_huge and v ~= -m_huge
end

-- Cycle- and function-safe deep copy into JSON-able values; tables with only 1..n keys stay arrays,
-- every other key becomes a string (dkjson cannot encode sparse/mixed tables).
-- @spec CAP-12#4
local function plain(v, depth, seen)
	local tv = type(v)
	if tv == "number" then return finite(v) and v or nil end
	if tv == "string" or tv == "boolean" then return v end
	if tv ~= "table" then return nil end
	depth = depth or 0
	seen = seen or {}
	if seen[v] or depth > 6 then return "<ref>" end
	seen[v] = true
	local n, count = #v, 0
	for _ in pairs(v) do count = count + 1 end
	local out = {}
	if n > 0 and n == count then
		for i = 1, n do out[i] = plain(v[i], depth + 1, seen) end
	else
		obj(out)
		for k, x in pairs(v) do
			local kt = type(k)
			if kt == "string" or kt == "number" then out[tostring(k)] = plain(x, depth + 1, seen) end
		end
	end
	seen[v] = nil
	return out
end
P.plain = plain

-- @spec CAP-12#4
local function pick(src, fields)
	local o = obj()
	if not src then return o end
	for _, k in ipairs(fields) do
		local v = src[k]
		if finite(v) or type(v) == "boolean" or type(v) == "string" then o[k] = v end
	end
	return o
end

-- @spec CAP-12#4
local function sorted_keys(t)
	local ks = {}
	for k in pairs(t or {}) do t_insert(ks, k) end
	t_sort(ks, function(a, b)
		if type(a) == type(b) then return a < b end
		return tostring(a) < tostring(b)
	end)
	return ks
end

-- One PoB mod as {name,type,value,flags,keywordFlags,source,tags}.
-- @spec CAP-03#11.2, CAP-05#10.1
local function ser_mod(mod)
	local tags = {}
	for i = 1, #mod do tags[i] = plain(mod[i]) end
	return {
		name = mod.name, type = mod.type, value = plain(mod.value), flags = mod.flags or 0,
		keywordFlags = mod.keywordFlags or 0, source = mod.source and tostring(mod.source) or nil, tags = tags,
	}
end

-- @spec CAP-03#11.2, CAP-05#10.1
local function ser_modlist(list)
	local out = {}
	for i, mod in ipairs(list or {}) do out[i] = ser_mod(mod) end
	return out
end

-- ---------------------------------------------------------------- player
-- @spec CAP-12#6.3, CAP-12#4
function P.player()
	local out = build.calcsTab.mainOutput
	return pick(out, P.PLAYER_STATS)
end

-- ModDB queries against the main env player's modDB (cfg = nil).
-- @spec CAP-03#11.2
function P.moddb(queries)
	local env = build.calcsTab.mainEnv
	local db = env.player.modDB
	local rows = {}
	for _, q in ipairs(queries or P.DEFAULT_QUERIES) do
		local v
		if q.kind == "BASE" or q.kind == "INC" then v = db:Sum(q.kind, nil, q.stat)
		elseif q.kind == "MORE" then v = db:More(nil, q.stat)
		elseif q.kind == "FLAG" then v = db:Flag(nil, q.stat) and true or false
		elseif q.kind == "OVERRIDE" then v = db:Override(nil, q.stat)
		end
		local row = { kind = q.kind, stat = q.stat }
		if finite(v) or type(v) == "boolean" then row.value = v else row.absent = true end
		t_insert(rows, row)
	end
	return rows
end

-- ---------------------------------------------------------------- tree
-- Node stat lines in numeric-key order (sd can be sparse after jewel/timeless rewrites).
-- @spec CAP-04#10.2
local function stat_lines(sd)
	local idx, out = {}, {}
	for k, v in pairs(sd or {}) do if type(k) == "number" and type(v) == "string" then t_insert(idx, k) end end
	t_sort(idx)
	for _, k in ipairs(idx) do t_insert(out, sd[k]) end
	return out
end

-- opts: { node_mods = bool (serialize each allocated node's modList), paths = false (omit pathDist/depends maps) }
-- @spec CAP-04#10.1, CAP-04#10.3, CAP-04#10.4
function P.tree(opts)
	opts = opts or {}
	local spec = build.spec
	local env = build.calcsTab.mainEnv
	local granted = env and env.grantedPassives or {}
	local used, ascUsed, secUsed, sockets, ws1, ws2 = spec:CountAllocNodes()
	local alloc, starts, depends, nodes = {}, {}, obj(), obj()
	for _, id in ipairs(sorted_keys(spec.allocNodes)) do
		local n = spec.allocNodes[id]
		if n.type == "ClassStart" or n.type == "AscendClassStart" then
			t_insert(starts, id)
		else
			t_insert(alloc, id)
			local dep = {}
			for _, d in ipairs(n.depends or {}) do t_insert(dep, d.id) end
			t_sort(dep)
			depends[tostring(id)] = dep
			nodes[tostring(id)] = {
				name = n.dn, type = n.type, allocMode = n.allocMode or 0, ascendancy = n.ascendancyName,
				isAttribute = n.isAttribute or false, granted = granted[id] and true or false,
				stats = stat_lines(n.sd), mods = opts.node_mods and ser_modlist(n.modList) or nil,
			}
		end
	end
	local grantedList = {}
	for _, id in ipairs(sorted_keys(granted)) do
		local n = spec.nodes[id]
		t_insert(grantedList, { id = id, name = n and n.dn, in_allocNodes = spec.allocNodes[id] and true or false })
	end
	local attrs = obj()
	for _, id in ipairs(sorted_keys(spec.hashOverrides or {})) do
		if spec.allocNodes[id] then attrs[tostring(id)] = spec.hashOverrides[id].dn end
	end
	local pathDist, candidates, unreachable = obj(), 0, 0
	for id, n in pairs(spec.nodes) do
		if not n.alloc then
			local d = n.pathDist
			if finite(d) and d < 1000 then
				pathDist[tostring(id)] = d
				if n.modKey and n.modKey ~= "" and not granted[id] then candidates = candidates + 1 end
			else
				unreachable = unreachable + 1
			end
		end
	end
	local reachable = 0
	for _ in pairs(pathDist) do reachable = reachable + 1 end
	local result = {
		treeVersion = spec.treeVersion, class = spec.curClassName, ascendancy = spec.curAscendClassName,
		allocated = alloc, allocated_count = #alloc, class_starts = starts, nodes = nodes,
		granted = grantedList, attribute_overrides = attrs,
		points = { normal = used, ascendancy = ascUsed, secondary = secUsed, sockets = sockets, ws1 = ws1, ws2 = ws2,
			normal_minus_min_ws = used - math.min(ws1, ws2) },
		pathDist = pathDist, reachable_unallocated = reachable, unreachable_unallocated = unreachable,
		sweep_candidates = candidates, depends = depends,
	}
	if opts.paths == false then
		-- per-variant re-probe of an unchanged allocation: keep counts, drop the large maps
		result.pathDist, result.depends = nil, nil
	end
	return result
end

-- ---------------------------------------------------------------- items
-- @spec CAP-05#10.1, CAP-05#10.3
local function ser_item(item, slotNum)
	local r = {
		id = item.id, name = item.name, title = item.title, baseName = item.baseName, type = item.type,
		subType = item.base and item.base.subType, rarity = item.rarity, quality = item.quality,
		craftedQuality = item.craftedQuality, corrupted = item.corrupted and true or false,
		itemLevel = item.itemLevel, itemSocketCount = item.itemSocketCount or 0,
		runes = plain(item.runes or {}), requirements = plain(item.requirements or {}),
		spiritValue = item.spiritValue, charmLimit = item.charmLimit,
		armourData = item.armourData and plain(item.armourData) or nil,
		flaskData = item.flaskData and plain(item.flaskData) or nil,
		charmData = item.charmData and plain(item.charmData) or nil,
	}
	local lines = {}
	for _, sec in ipairs({ "enchant", "rune", "implicit", "explicit", "buff" }) do
		for _, ml in ipairs(item[sec .. "ModLines"] or {}) do
			t_insert(lines, { section = sec, line = ml.line, unparsed = ml.extra and tostring(ml.extra) or nil,
				mods = #(ml.modList or {}), variantActive = item:CheckModLineVariant(ml) and true or false })
		end
	end
	r.lines = lines
	if item.weaponData and item.weaponData[slotNum or 1] then r.weaponData = plain(item.weaponData[slotNum or 1]) end
	local list = item.modList or (item.slotModList and item.slotModList[slotNum or 1])
	r.modList = ser_modlist(list)
	r.buffModList = item.buffModList and ser_modlist(item.buffModList) or nil
	return r
end

-- @spec CAP-05#10.1, CAP-05#10.4
function P.items()
	local tab = build.itemsTab
	local env = build.calcsTab.mainEnv
	local out = build.calcsTab.mainOutput
	local slots = {}
	for _, slot in ipairs(tab.orderedSlots) do
		local item = tab.items[slot.selItemId]
		if item then
			local name = slot.slotName
			local s = {
				slot = name, slotNum = slot.slotNum, weaponSet = slot.weaponSet, active = slot.active and true or false,
				jewelNode = slot.nodeId, item = ser_item(item, slot.slotNum),
				inEnvFlasks = env.flasks and env.flasks[item] and true or false,
				inEnvCharms = env.charms and env.charms[item] and true or false,
			}
			local req = obj()
			for _, a in ipairs({ "Str", "Dex", "Int" }) do
				local v = out[a .. "RequirementsOn" .. name]
				if finite(v) then req[a] = v end
			end
			s.requirementsOnSlot = req
			t_insert(slots, s)
		end
	end
	local warnings = obj()
	for _, k in ipairs(sorted_keys(env.itemWarnings or {})) do warnings[k] = plain(env.itemWarnings[k]) end
	return {
		slots = slots, useSecondWeaponSet = tab.activeItemSet.useSecondWeaponSet and true or false,
		envWeaponSet = env.weaponSet, itemWarnings = warnings,
	}
end

-- ---------------------------------------------------------------- whole-build probe
-- @spec CAP-12#4, CAP-12#6.3
function P.warnings()
	local lines = {}
	local w = build.controls and build.controls.warnings and build.controls.warnings.lines
	for _, l in ipairs(w or {}) do t_insert(lines, (tostring(l):gsub("%^x%x%x%x%x%x%x", ""):gsub("%^%d", ""))) end
	t_sort(lines)
	return lines
end

-- @spec CAP-12#4, CAP-12#6.3, CAP-04#10.1, CAP-05#10.1
function P.probe(opts)
	opts = opts or {}
	local env = build.calcsTab.mainEnv
	local r = {
		build = {
			class = build.spec.curClassName, ascendancy = build.spec.curAscendClassName, level = build.characterLevel,
			treeVersion = build.spec.treeVersion, mainSocketGroup = build.mainSocketGroup, weaponSet = env.weaponSet,
		},
		player = P.player(),
		moddb = P.moddb(opts.queries_extra and (function()
			local q = {}
			for _, x in ipairs(P.DEFAULT_QUERIES) do t_insert(q, x) end
			for _, x in ipairs(opts.queries_extra) do t_insert(q, x) end
			return q
		end)() or nil),
		items = P.items(),
		warnings = P.warnings(),
		custom_mods = P.custom_mods(),
	}
	if opts.tree ~= false then r.tree = P.tree(opts) end
	return r
end

-- Replace the active config set's custom modifier text (the block ConfigTab:BuildModList applies and Save writes).
-- @spec CAP-03#11.2, CAP-12#6.2
local function put_custom_mods(text)
	local ct = build.configTab
	local set = ct.configSets[ct.activeConfigSetId]
	set.customModsList = { { title = "Default", enabled = true, text = text or "" } }
end

-- Parse status of every active custom modifier line (ConfigTab applies a line only when it parses fully).
-- @spec CAP-03#11.2, CAP-03#11.3
function P.custom_mods()
	local ct = build.configTab
	local set = ct.configSets[ct.activeConfigSetId]
	local rows = {}
	for _, block in ipairs(set.customModsList or {}) do
		if block.enabled ~= false and block.text then
			for line in block.text:gmatch("[^\n]+") do
				local stripped = StripEscapes(line):match("^%s*(.-)%s*$")
				if stripped ~= "" then
					local mods, extra = modLib.parseMod(stripped)
					t_insert(rows, { line = stripped, applied = (mods and not extra) and true or false,
						unparsed = extra and tostring(extra) or nil, mods = mods and ser_modlist(mods) or {} })
				end
			end
		end
	end
	return rows
end

-- @spec CAP-03#11.2, CAP-12#6.2
function P.set_custom_mods(text)
	put_custom_mods(text)
	build.configTab:BuildModList()
	build.buildFlag = true
	runCallback("OnFrame")
	return P.custom_mods()
end

-- Activate Weapon Set n. PoB evaluates the env in the main socket group's weapon set
-- (calcs.initEnv: override.weaponSet or skillsTab:GetSocketGroupWeaponSet(mainGroup)), so when the current main
-- group is bound to the other set, the lowest-index enabled group usable in set n becomes main, as a user would pick.
-- @spec CAP-04#10.4, CAP-05#10.4
function P.set_weapon_set(n)
	n = tonumber(n)
	build.itemsTab.activeItemSet.useSecondWeaponSet = (n == 2)
	build.buildFlag = true
	runCallback("OnFrame")
	if build.calcsTab.mainEnv.weaponSet ~= n then
		for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do
			if sg.enabled ~= false and build.skillsTab:GetSocketGroupWeaponSet(sg) == n then
				build.mainSocketGroup = i
				build.modFlag = true
				build.buildFlag = true
				runCallback("OnFrame")
				break
			end
		end
	end
	return build.calcsTab.mainEnv.weaponSet
end

-- ---------------------------------------------------------------- construct (adversarial build recipes)
-- @spec CAP-12#6.1
local function find_class(name)
	for id, c in pairs(build.spec.tree.classes) do
		if c.name == name then return id, c end
	end
	error({ code = "bad_recipe", message = "no class " .. tostring(name) })
end

-- Nearest unallocated node matching a predicate: lowest pathDist, then lowest id (deterministic).
-- @spec CAP-04#10.3, CAP-12#6.1
local function nearest(pred, leap)
	local best, bestId, bestD
	for id, n in pairs(build.spec.nodes) do
		local d = n.pathDist
		if leap then d = 0 end
		if not n.alloc and (leap or n.path) and finite(d) and d < 1000 and pred(n) then
			if not best or d < bestD or (d == bestD and id < bestId) then best, bestId, bestD = n, id, d end
		end
	end
	return best
end

-- Nodes inside the radius of the jewel socketed by the latest jewel_socket step (CAP-04 §6.5 membership).
-- @spec CAP-04#10.5, CAP-12#6.1
local function last_jewel_radius(log)
	for i = #log, 1, -1 do
		local e = log[i]
		if e.op == "item" and e.slot:match("^Jewel ") then
			local sock = build.spec.nodes[tonumber(e.slot:match("(%d+)"))]
			local item = build.itemsTab.items[e.id]
			local ri = item and item.jewelRadiusIndex
			return ri and sock.nodesInRadius and sock.nodesInRadius[ri] or {}
		end
	end
	return {}
end

-- @spec CAP-04#10.3, CAP-12#6.1
local function node_pred(step, log)
	local want = step.match and step.match:lower()
	local radius = step.in_jewel_radius and last_jewel_radius(log) or nil
	return function(n)
		if radius and not radius[n.id] then return false end
		if step.leap and #(n.intuitiveLeapLikesAffecting or {}) == 0 then return false end
		if step.id then return n.id == step.id end
		if step.name then return n.dn == step.name end
		if step.type and n.type ~= step.type then return false end
		if step.ascendancy ~= nil and (n.ascendancyName or false) ~= step.ascendancy then return false end
		if not step.ascendancy and n.ascendancyName then return false end
		if n.type == "Mastery" or n.type == "ClassStart" or n.type == "AscendClassStart" then return false end
		if want then
			local hay = (n.dn or ""):lower()
			for _, l in ipairs(n.sd or {}) do hay = hay .. "\n" .. l:lower() end
			return hay:find(want, 1, true) ~= nil
		end
		return true
	end
end

-- @spec CAP-04#10.4, CAP-12#6.1
local function alloc_step(spec, step, log)
	spec.allocMode = step.mode or 0
	spec.attributeIndex = step.attribute or spec.attributeIndex
	for _ = 1, step.count or 1 do
		spec:BuildAllDependsAndPaths()
		local n = nearest(node_pred(step, log), step.leap)
		if not n then error({ code = "bad_recipe", message = "no reachable node for step " .. (step.match or step.name or step.type or tostring(step.id)) }) end
		-- intuitive-leap-like nodes (From Nothing radius) allocate alone; PoB's AllocNode takes the altPath branch
		spec:AllocNode(n, step.leap and { n } or nil)
		t_insert(log, { op = "alloc", id = n.id, name = n.dn, mode = spec.allocMode })
	end
	spec.allocMode = 0
end

-- @spec CAP-05#10.1, CAP-12#6.1
local function item_step(step, log)
	local item = new("Item"):Item(step.raw)
	if not item.base then error({ code = "bad_recipe", message = "unknown item base in raw for slot " .. step.slot }) end
	build.itemsTab:AddItem(item, true)
	if step.slot:match("^Jewel ") then
		local nodeId = tonumber(step.slot:match("(%d+)"))
		build.spec.jewels[nodeId] = item.id
		if build.itemsTab.sockets[nodeId] then build.itemsTab.sockets[nodeId]:SetSelItemId(item.id) end
	else
		local slot = build.itemsTab.slots[step.slot]
		if not slot then error({ code = "bad_recipe", message = "no slot " .. step.slot }) end
		slot:SetSelItemId(item.id)
		if step.active ~= nil then
			slot.active = step.active
			if slot.controls and slot.controls.activate then slot.controls.activate.state = step.active end
			local set = build.itemsTab.activeItemSet
			if set and set[step.slot] then set[step.slot].active = step.active end
		end
	end
	t_insert(log, { op = "item", slot = step.slot, base = item.baseName, id = item.id })
end

-- PoE2 1.0 quest rewards are free-to-allocate tree nodes. Allocates the first one (ascending id) whose stats,
-- or the stats of one of its choices, contain `contains`.
-- @spec CAP-12#6.1
local function quest_option_step(spec, contains, log)
	local function has(sd)
		for _, l in ipairs(sd or {}) do if l:find(contains, 1, true) then return true end end
		return false
	end
	local ids = {}
	for id, n in pairs(spec.tree.nodes) do if n.isQuestReward then t_insert(ids, id) end end
	t_sort(ids)
	for _, id in ipairs(ids) do
		local effect
		for _, option in ipairs(spec.tree.nodes[id].options or {}) do
			if has(option.sd or option.stats) then effect = option.effectId break end
		end
		if effect or has(spec.tree.nodes[id].sd) then
			if effect and not spec:SwitchVariantNode(id, effect) then
				error({ code = "bad_recipe", message = "quest node " .. id .. " rejects choice " .. tostring(effect) })
			end
			local n = spec.nodes[id]
			if not n.alloc then spec:AllocNode(n) end
			t_insert(log, { op = "quest_option", id = id, effect = effect, name = n.dn })
			return
		end
	end
	error({ code = "bad_recipe", message = "no quest reward containing " .. contains })
end

-- recipe = { class, ascendancy?, level, steps = [ {op=...}, ... ] } -> { xml, log }
-- ops: alloc{match|name|id|type, count, mode, attribute, ascendancy}, cycle_attributes{order},
--      item{slot, raw, active}, jewel_socket{match|name, raw, mode}, config{input}, custom_mods{text},
--      quest_option{contains},
--      weapon_set{set}
-- @spec CAP-12#6.1, CAP-04#10.4, CAP-04#10.5, CAP-05#10.4
function P.construct(recipe)
	newBuild()
	local spec = build.spec
	local classId, class = find_class(recipe.class)
	spec:SelectClass(classId)
	if recipe.ascendancy then
		local found
		for aid, a in pairs(class.classes) do if a.name == recipe.ascendancy then found = aid end end
		if not found then error({ code = "bad_recipe", message = "no ascendancy " .. recipe.ascendancy }) end
		spec:SelectAscendClass(found)
	end
	build.characterLevel = recipe.level or 1
	build.characterLevelAutoMode = false
	if build.controls.characterLevel then build.controls.characterLevel:SetText(tostring(build.characterLevel)) end
	local log = {}
	local input = build.configTab.input
	for _, step in ipairs(recipe.steps or {}) do
		if step.op == "alloc" then
			alloc_step(spec, step, log)
		elseif step.op == "cycle_attributes" then
			-- switch allocated attribute nodes, ascending id, cycling through step.order (1=Str 2=Dex 3=Int)
			local ids = {}
			for id, n in pairs(spec.allocNodes) do if n.isAttribute then t_insert(ids, id) end end
			t_sort(ids)
			for i, id in ipairs(ids) do
				local idx = step.order[(i - 1) % #step.order + 1]
				spec:SwitchAttributeNode(id, idx)
				t_insert(log, { op = "attribute", id = id, index = idx })
			end
			spec:BuildAllDependsAndPaths()
		elseif step.op == "item" then
			item_step(step, log)
		elseif step.op == "jewel_socket" then
			-- nearest reachable socket; with near_type, only sockets whose jewel radius contains such a node
			local probeItem = new("Item"):Item(step.raw)
			local ri = probeItem.jewelRadiusIndex
			local pred = node_pred({ type = "Socket" }, log)
			local sockPred = pred
			if step.near_type and ri then
				sockPred = function(n)
					if not pred(n) or not n.nodesInRadius or not n.nodesInRadius[ri] then return false end
					for id in pairs(n.nodesInRadius[ri]) do
						local o = spec.nodes[id]
						if o and o.type == step.near_type and not o.ascendancyName then return true end
					end
					return false
				end
			end
			spec:BuildAllDependsAndPaths()
			local sockNode = nearest(sockPred)
			if not sockNode then error({ code = "bad_recipe", message = "no reachable jewel socket" }) end
			spec:AllocNode(sockNode)
			t_insert(log, { op = "alloc", id = sockNode.id, name = sockNode.dn, mode = 0 })
			item_step({ slot = "Jewel " .. sockNode.id, raw = step.raw }, log)
			spec:BuildAllDependsAndPaths()
		elseif step.op == "custom_mods" then
			put_custom_mods(step.text)
		elseif step.op == "config" then
			for k, v in pairs(step.input) do input[k] = v end
		elseif step.op == "quest_option" then
			quest_option_step(spec, step.contains, log)
		elseif step.op == "weapon_set" then
			build.itemsTab.activeItemSet.useSecondWeaponSet = (step.set == 2)
		else
			error({ code = "bad_recipe", message = "unknown op " .. tostring(step.op) })
		end
	end
	spec:BuildAllDependsAndPaths()
	build.configTab:BuildModList()
	build.itemsTab:PopulateSlots()
	build.buildFlag = true
	runCallback("OnFrame")
	return { xml = build:SaveDB("pob2core-adversarial"), log = log }
end

return P
