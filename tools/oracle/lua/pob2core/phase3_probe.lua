-- pob2core.phase3_probe: Phase 3 deep oracle probe (reservation, buffs, curses/marks/Blasphemy, charges,
-- flasks/charms, enemy debuffs and exposure).
--
-- Reads PoB2's own live objects after a full recalc and returns plain JSON-able tables:
--   * reservation from calcs.perform -> doActorLifeManaSpiritReservation: the pool outputs
--     (<Pool>, <Pool>Reserved, <Pool>Unreserved, <Pool>ReservedPercent, ...), the actor accumulators
--     (reserved_<Pool>Base / reserved_<Pool>Percent), every reserving active skill's skillData results
--     (<Pool>ReservedBase / <Pool>ReservedPercent) with the ModDB query terms PoB feeds the formula, per socket
--     group sums, and the CALCS env breakdown rows;
--   * curses from env.curseSlots (applied order, priority, mark flag, scaled mod lists), every curse/mark
--     candidate skill (applied or dropped) and the curse-effect query terms PoB uses;
--   * buffs/debuffs PoB merged (env.buffs / env.debuffs / env.minionBuffs), AffectedBy* conditions;
--   * charges, recovery and flask/charm outputs, active flasks/charms with their data and buff mods;
--   * the enemy side after debuffs: ModDB rows for resists/exposure/damage taken/action speed, conditions,
--     multipliers and calcs.actionSpeedMod(enemy).
-- Like phase1_probe/phase2_probe it never re-implements a formula: every number is a value PoB2 computed or a
-- PoB2 ModDB query result. The only logic is serialization, deterministic ordering, and the reservation
-- `counted` label (PoB's own activeInWeaponSet predicate, cross-checked against the pool totals).

local core = require("pob2core")
local P1 = require("pob2core.phase1_probe")
local P2 = require("pob2core.phase2_probe")

local P = { version = "1.0.0" }

local t_insert, t_sort, t_concat = table.insert, table.sort, table.concat
local m_huge, m_ceil = math.huge, math.ceil
local obj, plain = P1.obj, P1.plain

P.POOLS = { "Life", "Mana", "Spirit" }
P.POOL_SUFFIXES = { "", "Reserved", "Unreserved", "ReservedPercent", "UnreservedPercent",
	"UncancellableReservation", "CancellableReservation" }

-- Requested Phase 3 output keys (README §3 Phase 3 gate). Names are PoB2 output keys; a key PoB2 does not
-- produce is listed under phase3_absent, never invented.
P.PHASE3_KEYS = {
	-- curses / marks
	"EnemyCurseLimit", "EnemyMarkLimit",
	-- charges
	"PowerCharges", "PowerChargesMin", "PowerChargesMax", "PowerChargesDuration", "RemovablePowerCharges",
	"FrenzyCharges", "FrenzyChargesMin", "FrenzyChargesMax", "FrenzyChargesDuration", "RemovableFrenzyCharges",
	"EnduranceCharges", "EnduranceChargesMin", "EnduranceChargesMax", "EnduranceChargesDuration",
	"RemovableEnduranceCharges", "TotalCharges", "RemovableTotalCharges",
	-- recovery
	"LifeRegen", "LifeRegenRecovery", "LifeRegenPercent", "LifeRecoveryRateMod", "LifeDegen", "LifeRecovery",
	"ManaRegen", "ManaRegenRecovery", "ManaRegenPercent", "ManaRecoveryRateMod", "ManaDegen", "ManaRecovery",
	"EnergyShieldRegen", "EnergyShieldRegenRecovery", "EnergyShieldRegenPercent", "EnergyShieldRecoveryRateMod",
	"EnergyShieldRecovery", "EnergyShieldRecharge",
	-- flasks / charms
	"CharmLimit", "EmptyCharms", "CharmEffect", "FlaskEffect", "LifeFlaskRecovery", "ManaFlaskRecovery",
	"FlaskChargeGen", "LifeFlaskChargeGen", "ManaFlaskChargeGen", "UtilityFlaskChargeGen",
	-- speed / misc buffs
	"ActionSpeedMod", "MovementSpeedMod", "EffectiveMovementSpeedMod",
}

local DAMAGE_TYPES = { "Physical", "Lightning", "Cold", "Fire", "Chaos" }
local ELEMENTAL = { Lightning = true, Cold = true, Fire = true }

-- Enemy ModDB stats whose rows (all mod types, evaluated values, sources) are captured after debuffs.
P.ENEMY_STATS = { "ElementalResist", "DamageTaken", "ElementalDamageTaken", "ActionSpeed",
	"TemporalChainsActionSpeed", "CurseEffectOnSelf", "ExposureEffectOnSelf", "ShockVal", "ChillVal",
	"Multiplier:WitheredStack", "Multiplier:ShockStacks", "Armour", "Evasion" }
for _, dt in ipairs(DAMAGE_TYPES) do
	t_insert(P.ENEMY_STATS, dt .. "Resist")
	t_insert(P.ENEMY_STATS, dt .. "DamageTaken")
	if ELEMENTAL[dt] then t_insert(P.ENEMY_STATS, dt .. "Exposure") end
end

-- @spec CAP-12#4
local function finite(v)
	return type(v) == "number" and v == v and v ~= m_huge and v ~= -m_huge
end

-- @spec CAP-12#4
local function scalar(v)
	return finite(v) or type(v) == "boolean" or type(v) == "string"
end

-- @spec CAP-12#4
local function sorted_keys(t)
	local ks = {}
	for k in pairs(t or {}) do t_insert(ks, k) end
	t_sort(ks, function(a, b)
		if type(a) == type(b) and type(a) ~= "table" then return a < b end
		return tostring(a) < tostring(b)
	end)
	return ks
end

-- One PoB mod as {name,type,value,flags,keywordFlags,source,tags} (same shape as phase1_probe).
-- @spec CAP-03#11.2, CAP-06#6.8
local function ser_mod(mod, value)
	local tags = {}
	for i = 1, #mod do tags[i] = plain(mod[i]) end
	return {
		name = mod.name, type = mod.type, value = plain(value ~= nil and value or mod.value), flags = mod.flags or 0,
		keywordFlags = mod.keywordFlags or 0, source = mod.source and tostring(mod.source) or nil, tags = tags,
	}
end

-- Deterministic order for mod rows: PoB inserts some lists while iterating tables keyed by objects
-- (pairs order is address-dependent), so serialized lists are sorted by a canonical text key.
-- @spec CAP-12#4, CAP-03#11.2
local function canon(v)
	local tv = type(v)
	if tv == "number" then return string.format("%.17g", v) end
	if tv ~= "table" then return tostring(v) end
	local parts = {}
	for _, k in ipairs(sorted_keys(v)) do t_insert(parts, tostring(k) .. "=" .. canon(v[k])) end
	return "{" .. t_concat(parts, ",") .. "}"
end

-- @spec CAP-12#4, CAP-03#11.2
local function row_key(r)
	return t_concat({ tostring(r.name), tostring(r.type), tostring(r.source), canon(r.value), tostring(r.flags),
		tostring(r.keywordFlags), canon(r.tags) }, "\1")
end

-- @spec CAP-12#4, CAP-03#11.2
local function sort_rows(rows)
	local keyed = {}
	for i, r in ipairs(rows) do keyed[i] = { k = row_key(r), r = r } end
	t_sort(keyed, function(a, b) return a.k < b.k end)
	local out = {}
	for i, x in ipairs(keyed) do out[i] = x.r end
	return out
end

-- Every mod of a ModList/ModDB (both keep mods by name), sorted canonically.
-- @spec CAP-03#11.2, CAP-06#6.8
local function ser_modstore(store)
	local rows = {}
	if not store then return rows end
	if store.mods then
		for _, name in ipairs(sorted_keys(store.mods)) do
			for _, mod in ipairs(store.mods[name]) do t_insert(rows, ser_mod(mod)) end
		end
	else
		for _, mod in ipairs(store) do t_insert(rows, ser_mod(mod)) end
	end
	return sort_rows(rows)
end

-- Named keys of one output table plus the requested keys PoB did not produce.
-- @spec CAP-08#10.2, CAP-06#10.3
local function named(out, keys)
	local o, absent = obj(), {}
	for _, k in ipairs(keys) do
		local v = out and out[k]
		if scalar(v) then o[k] = v else t_insert(absent, k) end
	end
	return o, absent
end

-- True conditions / non-zero multipliers of a ModDB, optionally filtered by a name prefix.
-- @spec CAP-10#6.2, CAP-06#6.8
local function conditions(db, prefix)
	local out = {}
	for _, k in ipairs(sorted_keys(db and db.conditions)) do
		if db.conditions[k] and (not prefix or tostring(k):sub(1, #prefix) == prefix) then t_insert(out, tostring(k)) end
	end
	return out
end

-- @spec CAP-10#6.2, CAP-10#6.8
local function multipliers(db)
	local o = obj()
	for _, k in ipairs(sorted_keys(db and db.multipliers)) do
		local v = db.multipliers[k]
		if finite(v) and v ~= 0 then o[tostring(k)] = v end
	end
	return o
end

-- socket group -> 1-based index in the skills tab
-- @spec CAP-06#4.2
local function group_index()
	local idx = {}
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do idx[sg] = i end
	return idx
end

-- ---------------------------------------------------------------- reservation (CAP-06 §6.6)
-- Inputs PoB's doActorLifeManaSpiritReservation reads for one pool of one skill, plus the skillData results.
-- @spec CAP-06#6.6
local function skill_pool(skill, name)
	local sd, lvl = skill.skillData or {}, skill.activeEffect.grantedEffectLevel or {}
	local sdb, cfg = skill.skillModList, skill.skillCfg
	local lower = name:sub(1, 1):lower() .. name:sub(2)
	return {
		baseFlat = sd[lower .. "ReservationFlat"] or lvl[lower .. "ReservationFlat"],
		basePercent = sd[lower .. "ReservationPercent"] or lvl[lower .. "ReservationPercent"],
		blasphemyFlat = sd["blasphemyReservationFlat" .. name],
		forcedFlat = sd[name .. "ReservationFlatForced"], forcedPercent = sd[name .. "ReservationPercentForced"],
		inc = sdb:Sum("INC", cfg, name .. "Reserved", "Reserved"),
		more = sdb:More(cfg, name .. "Reserved", "Reserved"),
		efficiency = sdb:Sum("INC", cfg, name .. "ReservationEfficiency", "ReservationEfficiency"),
		efficiencyMore = sdb:More(cfg, name .. "ReservationEfficiency", "ReservationEfficiency"),
		reservedBase = sd[name .. "ReservedBase"], reservedPercent = sd[name .. "ReservedPercent"],
	}
end

-- PoB counts a skill in an actor's pools when its actor is that actor or it reserves in all weapon sets
-- (activeInWeaponSet), it has HasReservation (or Autoexertion) and not ReservationBecomesCost.
-- @spec CAP-06#6.6, CAP-06#6.1
local function reserving(skill, actor)
	local types = skill.skillTypes or {}
	local inSet = skill.actor == actor or (skill.skillData and skill.skillData.reservesInAllWeaponSets) and true or false
	local has = (types[SkillType.HasReservation] or (skill.skillData and skill.skillData.SupportedByAutoexertion))
		and not types[SkillType.ReservationBecomesCost]
	return inSet, has and true or false
end

-- @spec CAP-06#6.6, CAP-06#10.3, CAP-08#6.9
function P.reservation(env, out)
	local actor = env.player
	local gidx = group_index()
	local pools = obj()
	for _, pool in ipairs(P.POOLS) do
		local p = obj()
		for _, suf in ipairs(P.POOL_SUFFIXES) do
			local v = out[pool .. suf]
			if finite(v) then p[suf == "" and "max" or suf] = v end
		end
		p.actorReservedBase = actor["reserved_" .. pool .. "Base"]
		p.actorReservedPercent = actor["reserved_" .. pool .. "Percent"]
		p.actorUncancellable = actor["uncancellable_" .. pool .. "Reservation"]
		pools[pool] = p
	end
	local skills, groups = {}, obj()
	for _, skill in ipairs(actor.activeSkillList or {}) do
		local inSet, has = reserving(skill, actor)
		local sd = skill.skillData or {}
		local any = has
		for _, pool in ipairs(P.POOLS) do
			if sd[pool .. "ReservedBase"] or sd[pool .. "ReservedPercent"] then any = true end
		end
		if any then
			local sg = skill.socketGroup
			local gi = sg and gidx[sg] or nil
			local ps = obj()
			for _, pool in ipairs(P.POOLS) do ps[pool] = skill_pool(skill, pool) end
			local instances
			local src = skill.activeEffect.srcInstance
			if skill.skillTypes[SkillType.IsBlasphemy] and src and src.supportEffect and src.supportEffect.isSupporting then
				instances = 0
				for _ in pairs(src.supportEffect.isSupporting) do instances = instances + 1 end
			end
			local counted = inSet and has
			local rec = {
				group = gi, label = sg and sg.label or nil, id = skill.activeEffect.grantedEffect.id,
				name = skill.activeEffect.grantedEffect.name, weaponSet = sg and sg.usingSkillSet or nil,
				actorIsEnvPlayer = skill.actor == actor, reservesInAllWeaponSets = sd.reservesInAllWeaponSets and true or false,
				hasReservation = has, counted = counted,
				reservationMultiplier = skill.skillModList:More(skill.skillCfg, "ReservationMultiplier"),
				isBlasphemy = skill.skillTypes[SkillType.IsBlasphemy] and true or false, blasphemyInstances = instances,
				minionFreeSpiritCount = skill.skillModList:Sum("BASE", skill.skillCfg, "MinionFreeSpiritCount"),
				pools = ps,
			}
			t_insert(skills, rec)
			if counted and gi then
				local key = tostring(gi)
				local g = groups[key] or { group = gi, label = sg.label or "", weaponSet = sg.usingSkillSet, skills = {},
					Spirit = 0, Mana = 0, Life = 0, SpiritPercent = 0, ManaPercent = 0, LifePercent = 0 }
				t_insert(g.skills, rec.id)
				for _, pool in ipairs(P.POOLS) do
					local pct = sd[pool .. "ReservedPercent"] or 0
					local base = sd[pool .. "ReservedBase"] or 0
					-- skillData ReservedBase includes ceil(pool x percent / 100) when a percent part exists
					g[pool] = g[pool] + base
					g[pool .. "Percent"] = g[pool .. "Percent"] + pct
				end
				groups[key] = g
			end
		end
	end
	-- consistency of the counted label with PoB's own accumulators (flat-only pools are exact sums)
	local consistent = obj()
	for _, pool in ipairs(P.POOLS) do
		local flat, pct = 0, 0
		for _, s in ipairs(skills) do
			if s.counted then
				local sp = s.pools[pool]
				local p = sp.reservedPercent or 0
				local b = sp.reservedBase or 0
				if p ~= 0 then b = b - m_ceil((out[pool] or 0) * p / 100) end
				flat, pct = flat + b, pct + p
			end
		end
		consistent[pool] = (flat == (actor["reserved_" .. pool .. "Base"] or 0)) and (math.abs(pct - (actor["reserved_" .. pool .. "Percent"] or 0)) < 1e-9)
	end
	return { pools = pools, skills = skills, groups = groups, counted_consistent = consistent }
end

-- CALCS env reservation breakdown rows (only the CALCS env carries breakdowns).
-- @spec CAP-06#6.6, CAP-08#6.7
function P.reservation_breakdown(cenv)
	local bd = cenv and cenv.player and cenv.player.breakdown
	local o = obj()
	for _, pool in ipairs(P.POOLS) do
		local b = bd and bd[pool .. "Reserved"]
		if b and b.reservations then o[pool] = plain(b.reservations) end
	end
	return o
end

-- ---------------------------------------------------------------- curses / marks (CAP-06 §6.8)
-- @spec CAP-06#6.8
local function ser_curse(c, i)
	local mods = {}
	if c.modList then mods = ser_modstore(c.modList) end
	return {
		slot = i, name = c.name, priority = c.priority, isMark = c.isMark and true or false,
		fromPlayer = c.fromPlayer and true or false, ignoreCurseLimit = c.ignoreCurseLimit and true or false,
		socketedCursesHexLimit = c.socketedCursesHexLimit and true or false, mods = mods,
		buffMods = c.buffModList and ser_modstore(c.buffModList) or nil,
	}
end

-- Applied curse slots in PoB's order + every curse/mark candidate skill with the effect query terms.
-- @spec CAP-06#6.8, CAP-06#10.6, CAP-10#6.4
function P.curses(env, out)
	local slots, applied = {}, {}
	for i, c in ipairs(env.curseSlots or {}) do
		slots[i] = ser_curse(c, i)
		applied[c.name] = (applied[c.name] or 0) + 1
	end
	local edb = env.enemyDB
	local gidx = group_index()
	local candidates = {}
	for _, skill in ipairs(env.player.activeSkillList or {}) do
		for _, buff in ipairs(skill.buffList or {}) do
			if buff.type == "Curse" or buff.type == "CurseBuff" then
				local sdb, cfg = skill.skillModList, skill.skillCfg
				local isAura = skill.skillTypes[SkillType.Aura] and true or false
				local isMark = skill.skillTypes[SkillType.Mark] and true or false
				t_insert(candidates, {
					group = skill.socketGroup and gidx[skill.socketGroup] or nil, label = skill.socketGroup and skill.socketGroup.label or nil,
					skill = skill.activeEffect.grantedEffect.id, buff = buff.name, buffType = buff.type,
					isMark = isMark, isAura = isAura, actorIsEnvPlayer = skill.actor == env.player,
					applied = applied[buff.name] ~= nil,
					curseEffectInc = sdb:Sum("INC", cfg, "CurseEffect"), auraEffectInc = isAura and sdb:Sum("INC", cfg, "AuraEffect") or nil,
					curseEffectMore = sdb:More(cfg, "CurseEffect"), magnitudeMod = calcLib.mod(sdb, cfg, "Magnitude"),
					enemyCurseEffectOnSelfInc = edb:Sum("INC", nil, "CurseEffectOnSelf"),
					enemyCurseEffectOnSelfMore = edb:More(nil, "CurseEffectOnSelf"),
					ignoreCurseLimit = (skill.skillData and skill.skillData.ignoreCurseLimit) and true or false,
				})
			end
		end
	end
	return {
		EnemyCurseLimit = out.EnemyCurseLimit, EnemyMarkLimit = out.EnemyMarkLimit,
		curseLimitIsMaxPowerCharges = env.modDB:Flag(nil, "CurseLimitIsMaximumPowerCharges") and true or false,
		enemyHexproof = edb:Flag(nil, "Hexproof") and true or false,
		curseOnEnemy = env.modDB.multipliers["CurseOnEnemy"],
		slots = slots, applied_order = (function()
			local n = {}
			for i, c in ipairs(env.curseSlots or {}) do n[i] = c.name end
			return n
		end)(), candidates = candidates,
		enemyCursed = edb:Flag(nil, "Condition:Cursed") and true or false,
		enemyMarked = edb:Flag(nil, "Condition:Marked") and true or false,
	}
end

-- ---------------------------------------------------------------- buffs / auras / heralds (CAP-06 §6.8)
-- @spec CAP-06#6.8, CAP-06#6.1
local function ser_bufftable(t)
	local o = obj()
	for _, name in ipairs(sorted_keys(t)) do
		local ml = t[name]
		o[tostring(name)] = { notBuff = (type(ml) == "table" and ml.notBuff) and true or false, mods = ser_modstore(ml) }
	end
	return o
end

-- @spec CAP-06#6.8, CAP-06#6.1
function P.buffs(env)
	local db = env.player.modDB
	local active = {}
	local gidx = group_index()
	for _, skill in ipairs(env.player.activeSkillList or {}) do
		local names = {}
		local order = {}
		for i, b in ipairs(skill.buffList or {}) do
			t_insert(names, { name = b.name, type = b.type })
			order[names[#names]] = i
		end
		-- buffList order is not stable across runs (Curse vs Buff can flip), so sort by (type, name, list index).
		t_sort(names, function(a, b)
			local at, bt = tostring(a.type), tostring(b.type)
			if at ~= bt then return at < bt end
			local an, bn = tostring(a.name), tostring(b.name)
			if an ~= bn then return an < bn end
			return order[a] < order[b]
		end)
		if #names > 0 then
			t_insert(active, {
				group = skill.socketGroup and gidx[skill.socketGroup] or nil, skill = skill.activeEffect.grantedEffect.id,
				weaponSet = skill.socketGroup and skill.socketGroup.usingSkillSet or nil,
				actorIsEnvPlayer = skill.actor == env.player, buffs = names,
				buffEffectInc = skill.skillModList:Sum("INC", skill.skillCfg, "BuffEffect"),
				auraEffectInc = skill.skillModList:Sum("INC", skill.skillCfg, "AuraEffect"),
			})
		end
	end
	return {
		envWeaponSet = env.weaponSet, buffs = ser_bufftable(env.buffs), debuffs = ser_bufftable(env.debuffs),
		minionBuffs = ser_bufftable(env.minionBuffs), skills = active,
		affectedBy = conditions(db, "AffectedBy"), buffOnSelf = db.multipliers["BuffOnSelf"],
		otherWeaponSetEnvs = (function()
			local s = {}
			for k in pairs(env.weaponSetEnvs or {}) do t_insert(s, k) end
			t_sort(s)
			return s
		end)(),
	}
end

-- ---------------------------------------------------------------- flasks / charms (CAP-05 §6.5-6.6)
-- @spec CAP-05#6.5, CAP-05#6.6
local function ser_used(env, set, dataKey)
	local items = {}
	for item in pairs(set or {}) do t_insert(items, item) end
	t_sort(items, function(a, b)
		local ia, ib = env.itemSlotIndex and env.itemSlotIndex[a] or 0, env.itemSlotIndex and env.itemSlotIndex[b] or 0
		if ia ~= ib then return ia < ib end
		return (a.id or 0) < (b.id or 0)
	end)
	local out = {}
	for i, item in ipairs(items) do
		out[i] = {
			id = item.id, name = item.name, title = item.title, baseName = item.baseName, subType = item.base and item.base.subType,
			rarity = item.rarity, quality = item.quality, slotIndex = env.itemSlotIndex and env.itemSlotIndex[item] or nil,
			data = item[dataKey] and plain(item[dataKey]) or nil, buffMods = ser_modstore(item.buffModList),
		}
	end
	return out
end

-- @spec CAP-05#6.5, CAP-05#6.6, CAP-05#10.1
function P.flasks(env, out, cout)
	local db = env.player.modDB
	return {
		flasks = ser_used(env, env.flasks, "flaskData"), charms = ser_used(env, env.charms, "charmData"),
		using = conditions(db, "Using"),
		charmLimitQuery = math.min(db:Override(nil, "CharmLimit") or db:Sum("BASE", nil, "CharmLimit"), 3),
		flaskEffectInc = db:Sum("INC", nil, "FlaskEffect"), charmEffectInc = db:Sum("INC", { actor = "player" }, "CharmEffect"),
		calcs_CharmLimit = cout and cout.CharmLimit, calcs_EmptyCharms = cout and cout.EmptyCharms,
		calcs_CharmEffect = cout and cout.CharmEffect, calcs_FlaskEffect = cout and cout.FlaskEffect,
		lifeFlaskRecoveryMultiplier = db.multipliers["LifeFlaskRecovery"],
	}
end

-- ---------------------------------------------------------------- enemy after debuffs (CAP-08 §6.3)
-- @spec CAP-08#6.3, CAP-06#6.8, CAP-10#6.4
function P.enemy_debuffs(env, out)
	local edb = env.enemyDB
	local rows = obj()
	for _, stat in ipairs(P.ENEMY_STATS) do
		local r = {}
		for _, t in ipairs(edb:Tabulate(nil, nil, stat)) do t_insert(r, ser_mod(t.mod, t.value)) end
		if #r > 0 then rows[stat] = sort_rows(r) end
	end
	local sums = obj()
	for _, dt in ipairs(DAMAGE_TYPES) do
		sums[dt .. "Resist"] = edb:Sum("BASE", nil, dt .. "Resist", ELEMENTAL[dt] and "ElementalResist" or nil)
		sums[dt .. "DamageTakenInc"] = edb:Sum("INC", nil, "DamageTaken", dt .. "DamageTaken")
		if ELEMENTAL[dt] then sums[dt .. "Exposure"] = edb:Sum("BASE", nil, dt .. "Exposure") end
	end
	sums.ActionSpeedInc = edb:Sum("INC", nil, "ActionSpeed")
	sums.TemporalChainsActionSpeedInc = edb:Sum("INC", nil, "TemporalChainsActionSpeed")
	sums.DamageTakenMore = edb:More(nil, "DamageTaken")
	local C = build.calcsTab.calcs
	local enemyOut = obj()
	for k, v in pairs(out or {}) do
		if type(k) == "string" and k:sub(1, 5) == "Enemy" and scalar(v) then enemyOut[k] = v end
	end
	return {
		actionSpeedMod = C and C.actionSpeedMod and C.actionSpeedMod(env.enemy) or nil,
		temporalChainsEffectCap = data.misc.TemporalChainsEffectCap,
		sums = sums, rows = rows, conditions = conditions(edb), multipliers = multipliers(edb),
		output_enemy_keys = enemyOut,
	}
end

-- ---------------------------------------------------------------- charges (CAP-10 §6.8)
-- Config-driven charge state: Condition:Use<Type>Charges flag and the <Type>Charges OVERRIDE PoB reads.
-- @spec CAP-10#6.8
function P.charges(env)
	local db = env.player.modDB
	local o = obj()
	for _, kind in ipairs({ "Power", "Frenzy", "Endurance" }) do
		o[kind] = { use = db:Flag(nil, "Condition:Use" .. kind .. "Charges") and true or false,
			override = db:Override(nil, kind .. "Charges"), multiplier = db.multipliers[kind .. "Charge"] }
	end
	return o
end

-- ---------------------------------------------------------------- evaluation
-- Phase 3 sections for the current MAIN env (main group already selected) + CALCS-env cross values.
-- @spec CAP-06#10.3, CAP-06#10.6, CAP-05#10.1, CAP-10#6.8, CAP-08#10.2
function P.phase3_state()
	local env = build.calcsTab.mainEnv
	local out = build.calcsTab.mainOutput
	local cenv = build.calcsTab.calcsEnv
	local cout = build.calcsTab.calcsOutput or {}
	local n, absent = named(out, P.PHASE3_KEYS)
	local cn = named(cout, P.PHASE3_KEYS)
	return {
		weaponSet = env.weaponSet, named = n, absent = absent, calcs_named = cn,
		reservation = P.reservation(env, out), reservation_breakdown = P.reservation_breakdown(cenv),
		curses = P.curses(env, out), buffs = P.buffs(env), flasks = P.flasks(env, out, cout),
		enemy = P.enemy_debuffs(env, out), charges = P.charges(env),
		player_conditions = conditions(env.player.modDB), player_multipliers = multipliers(env.player.modDB),
	}
end

-- Phase 2 evaluation of group g (offence, enemy, player pools) plus the Phase 3 sections.
-- @spec CAP-08#10.2, CAP-06#10.3, CAP-06#10.5, CAP-06#10.6
function P.evaluate_group(g, active)
	local e = P2.evaluate_group(g, active)
	e.phase3 = P.phase3_state()
	e.phase3.invariants = P.run_invariants(e.phase3)
	return e
end

-- opts: { groups = {g...}, active = {[g] = idx} } -> { ["<g>"] = evaluation }
-- @spec CAP-08#10.2, CAP-12#6.3
function P.evaluate(opts)
	local r = obj()
	for _, g in ipairs(opts.groups or {}) do
		r[tostring(g)] = P.evaluate_group(g, opts.active and opts.active[tostring(g)])
	end
	return r
end

-- Phase 3 builds reuse the Phase 2 recipe interpreter (phase1 base + pasted socket groups, whose paste text can
-- carry `Weapon Set: Set N`), so every fixture is a real PoB2 XML build saved with build:SaveDB.
-- @spec CAP-12#6.1, CAP-06#6.1
function P.construct(recipe)
	return P2.construct(recipe)
end

-- ---------------------------------------------------------------- live invariants (run on every captured evaluation)
-- Pool totals equal PoB's accumulators: Reserved = min(base + ceil(max x percent / 100), max), Unreserved =
-- max - reserved, and the per-skill `counted` label reproduces the accumulators exactly.
-- @spec CAP-06#10.3, CAP-06#6.6, CAP-08#6.9
function P.test_reservation_invariants(state)
	local r = state.reservation
	for _, pool in ipairs(P.POOLS) do
		local p = r.pools[pool]
		local max = p.max or 0
		local reserved = (p.actorReservedBase or 0) + m_ceil(max * (p.actorReservedPercent or 0) / 100)
		if not r.counted_consistent[pool] then return false, pool .. ": counted skills do not sum to PoB's accumulators" end
		if p.Reserved ~= math.min(reserved, max) then return false, pool .. ": Reserved != min(base + ceil(max*pct/100), max)" end
		if p.Unreserved ~= max - reserved then return false, pool .. ": Unreserved != max - reserved" end
		if p.Reserved ~= math.floor(p.Reserved) then return false, pool .. ": Reserved is not an integer" end
	end
	return true
end

-- Applied curse slots respect the curse and mark limits, carry unique names, and every candidate marked
-- applied is in a slot; CurseOnEnemy counts the non-mark slots.
-- @spec CAP-06#10.6, CAP-06#6.8
function P.test_curse_slot_invariants(state)
	local c = state.curses
	local curses, marks, names = 0, 0, {}
	for _, s in ipairs(c.slots) do
		if names[s.name] then return false, "curse " .. s.name .. " occupies two slots" end
		names[s.name] = true
		if s.isMark then marks = marks + 1
		elseif not s.ignoreCurseLimit and not s.socketedCursesHexLimit then curses = curses + 1 end
	end
	if curses > (c.EnemyCurseLimit or 0) then return false, "more limited curses than EnemyCurseLimit" end
	if marks > (c.EnemyMarkLimit or 0) then return false, "more marks than EnemyMarkLimit" end
	for _, cand in ipairs(c.candidates) do
		if cand.applied and not names[cand.buff] then return false, "applied candidate " .. cand.buff .. " not in a slot" end
	end
	local nonMark = 0
	for _, s in ipairs(c.slots) do if not s.isMark then nonMark = nonMark + 1 end end
	if (c.curseOnEnemy or 0) ~= nonMark then return false, "CurseOnEnemy != non-mark slot count" end
	return true
end

-- Active charge counts are 0 unless Use<Type>Charges is set, then the configured override (PoB does not clamp
-- it to the maximum) or the maximum; TotalCharges is their sum.
-- @spec CAP-10#6.8, CAP-10#6.2
function P.test_charge_invariants(state)
	local n, ch = state.named, state.charges
	local total = 0
	for _, kind in ipairs({ "Power", "Frenzy", "Endurance" }) do
		local v, max, min = n[kind .. "Charges"], n[kind .. "ChargesMax"], n[kind .. "ChargesMin"] or 0
		local c = ch[kind]
		if v == nil or max == nil then return false, kind .. " charge outputs missing" end
		local want = 0
		if c.use then want = c.override or max end
		want = math.max(want, math.min(max, min))
		if v ~= want then return false, kind .. "Charges != (use ? override or max : 0) floored at min" end
		total = total + v
	end
	if n.TotalCharges ~= total then return false, "TotalCharges != Power + Frenzy + Endurance" end
	return true
end

-- CharmLimit is capped at 3, the CALCS env reports the same limit, and flask/charm `Using*` conditions
-- are set exactly when an item of that kind is active.
-- @spec CAP-05#6.6, CAP-05#6.5
function P.test_flask_charm_invariants(state)
	local f = state.flasks
	if f.charmLimitQuery > 3 then return false, "CharmLimit above the cap of 3" end
	if f.calcs_CharmLimit ~= nil and f.calcs_CharmLimit ~= f.charmLimitQuery then return false, "CALCS CharmLimit != ModDB query" end
	local using = {}
	for _, u in ipairs(f.using) do using[u] = true end
	if (#f.flasks > 0) ~= (using.UsingFlask == true) then return false, "UsingFlask does not match active flasks" end
	if #f.charms > 0 and f.charmLimitQuery > 0 and not using.UsingCharm then return false, "active charm under the limit without UsingCharm" end
	return true
end

P.LIVE_TESTS = { "test_reservation_invariants", "test_curse_slot_invariants", "test_charge_invariants",
	"test_flask_charm_invariants" }

-- @spec CAP-06#10.3, CAP-06#10.6, CAP-12#16.1
function P.run_invariants(state)
	local o = obj()
	for _, name in ipairs(P.LIVE_TESTS) do
		local ok, res, msg = pcall(P[name], state)
		if not ok then o[name] = { ok = false, message = tostring(res) }
		else o[name] = { ok = res and true or false, message = msg } end
	end
	return o
end

-- ---------------------------------------------------------------- self-check (no build needed)
-- @spec CAP-12#4, CAP-06#6.6
function P.test_phase3_key_list()
	local seen = {}
	for _, k in ipairs(P.PHASE3_KEYS) do
		if seen[k] then return false, "duplicate phase3 key " .. k end
		seen[k] = true
	end
	for _, k in ipairs({ "EnemyCurseLimit", "PowerChargesMax", "FrenzyChargesMax", "EnduranceChargesMax",
			"LifeRegenRecovery", "ManaRegenRecovery", "EnergyShieldRegenRecovery", "CharmLimit" }) do
		if not seen[k] then return false, "missing phase3 key " .. k end
	end
	if #P.POOL_SUFFIXES ~= 7 or P.POOL_SUFFIXES[1] ~= "" then return false, "bad pool suffix list" end
	return true
end

return P
