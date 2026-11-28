-- pob2core.phase4_probe: Phase 4 deep oracle probe (minions, spectres, companions, totems and the Infernal Legion
-- derived actor; CAP-07 + CAP-08).
--
-- Reads PoB2's own live objects after a full recalc and returns plain JSON-able tables:
--   * per evaluated socket group (made the main skill, Full DPS isolated to it like the moonlaif baseline capture):
--     the summoning skill, the MinionActor PoB built in createMinionSkills/initMinionModDB (template, level,
--     hiddenDamageFixup, weapon data, item slots, count), its skill list and resolved main skill, every scalar of
--     `output.Minion`, sorted minion ModDB rows (the inheritance ground truth), ModDB query sums, conditions and
--     multipliers, the player outputs that depend on minions (Spirit, Life, TotalSpectreLife / TotalCompanionLife),
--     totem outputs, Full DPS rows and diagnostics;
--   * the Infernal Legion derived actor through PoB's exact calcFullDPS mechanism: a fresh calcs.initEnv("MAIN") +
--     calcs.perform, then calcs.offence(env, env.minion, ilSkill) on the minion's InfernalLegion skill when it is
--     not the minion's main skill (Calcs.lua calcFullDPS), captured with its PoB display id
--     "<skill> (Infernal Legion)";
--   * a template sweep (CAP-07 §10.4): every Minions.lua/Spectres.lua template is evaluated live through a host
--     socket group (Spectre / Companion / Skeletal Warrior gem) at chosen minion levels. The level is set by
--     pointing data.minionLevelTable[host gem level] at the wanted level for one recalc, so PoB's own
--     createMinionSkills/initMinionModDB code computes every value; the table is restored afterwards. The level
--     "exhausted" removes that table entry instead, reaching PoB's `or 1` minion-level fallback (CAP-07 §6.1): real
--     builds never get there because CalcTools clamps gem level to #grantedEffect.levels (40).
-- Like the Phase 1-3 probes it never re-implements a formula for a reported value: every number is a value PoB2
-- computed or a PoB2 ModDB query result. The `derived` blocks of the sweep restate PoB's base-stat expressions over
-- PoB's own data tables purely as live cross-checks (test_template_invariants); they are labelled as such.

local core = require("pob2core")
local P1 = require("pob2core.phase1_probe")
local P2 = require("pob2core.phase2_probe")

local P = { version = "1.0.0" }

local t_insert, t_sort, t_concat = table.insert, table.sort, table.concat
local m_huge, m_floor = math.huge, math.floor
local obj, plain = P1.obj, P1.plain

-- Requested minion output keys (README §3 Phase 4 gate, CAP-07 §10.1-10.2, CAP-12 §6.3 item 4). Names are PoB2
-- output keys; a key PoB2 does not produce for a minion is listed under minion_absent, never invented.
P.MINION_KEYS = {
	"Life", "LifeUnreserved", "EnergyShield", "Armour", "Evasion", "Ward", "Mana", "Spirit",
	"FireResist", "ColdResist", "LightningResist", "ChaosResist", "PhysicalResist",
	"FireResistTotal", "ColdResistTotal", "LightningResistTotal", "ChaosResistTotal",
	"LifeInc", "LifeMore", "LifeNetScaling", "LifeRegenRecovery", "LifeRegen", "LifeDegen", "LifeRecovery",
	"EnergyShieldRegenRecovery", "EnergyShieldRecharge", "Str", "Dex", "Int",
	"Speed", "HitSpeed", "Time", "AverageHit", "AverageDamage", "TotalDPS", "TotalDot", "TotalDotDPS", "CombinedDPS",
	"WithDotDPS", "CritChance", "CritMultiplier", "CritEffect", "HitChance", "Accuracy",
	"IgniteDPS", "BleedDPS", "PoisonDPS", "ImpaleDPS", "DecayDPS", "CullMultiplier",
	"IgniteChance", "BleedChance", "PoisonChance", "ShockChance", "ChillChance", "FreezeChance",
	"PhysicalHitAverage", "FireHitAverage", "ColdHitAverage", "LightningHitAverage", "ChaosHitAverage",
	"MovementSpeedMod", "EffectiveMovementSpeedMod", "ActionSpeedMod", "TotalEHP",
}

-- Player outputs that depend on minion groups (reservation, ally Life pools, Full DPS roll-up).
P.PLAYER_KEYS = {
	"Spirit", "SpiritReserved", "SpiritUnreserved", "SpiritReservedPercent", "Life", "LifeUnreserved", "LifeReserved",
	"Mana", "ManaUnreserved", "TotalSpectreLife", "TotalCompanionLife", "SpectreAllyDamageMitigation",
	"CompanionAllyDamageMitigation", "ActiveMinionLimit", "ActiveSpectreLimit", "TotalDPS", "CombinedDPS", "FullDPS",
	"FullDotDPS", "TotalEHP",
}

-- Calcs.lua harvestFields: the minion actor fields calcFullDPS reads for the roll-up (CAP-07 §6.6).
P.HARVEST = { "TotalDPS", "BleedDPS", "CorruptingBloodDPS", "IgniteDPS", "BurningGroundDPS", "PoisonDPS",
	"CausticGroundDPS", "ImpaleDPS", "DecayDPS", "TotalDot", "CullMultiplier" }

-- Keys read from the minion output after calcs.offence on the Infernal Legion skill (CAP-07 §6.5).
P.IL_KEYS = { "IgniteDPS", "IgniteDamage", "IgniteChance", "IgniteChanceOnHit", "IgniteChanceOnCrit", "IgniteDuration",
	"IgniteStacksMax", "IgniteEffMult", "AverageHit", "AverageDamage", "TotalDPS", "CombinedDPS", "TotalDot",
	"TotalDotDPS", "CritChance", "CritMultiplier", "CritEffect", "HitChance", "Speed", "Time", "Life",
	"FireHitAverage", "FireCritAverage", "WithDotDPS", "WithIgniteDPS", "BleedDPS", "PoisonDPS" }

-- Minion ModDB stats whose BASE/INC/MORE sums are captured (cfg = nil).
P.MINION_QUERY_STATS = { "Life", "EnergyShield", "LifeConvertToEnergyShield", "Armour", "Evasion", "Defences",
	"FireResist", "ColdResist", "LightningResist", "ChaosResist", "ElementalResist", "FireResistMax", "Damage",
	"PhysicalDamage", "FireDamage", "Speed", "CritChance", "CritMultiplier", "Str", "Dex", "Int", "Accuracy",
	"LifeRegen", "LifeRegenPercent", "FireDegen", "MovementSpeed", "AreaOfEffect" }
P.MINION_FLAGS = { "CannotBeEvaded", "Condition:FullLife", "Condition:Ignited", "Condition:Burning",
	"MinionsAreUndamagable" }

-- Template sweep: minion base-stat ModDB rows written by initMinionModDB (source "Base" / "Hidden Level Scaling").
P.SWEEP_BASE_STATS = { "Life", "LifeConvertToEnergyShield", "Armour", "Evasion", "FireResist", "ColdResist",
	"LightningResist", "ChaosResist", "CritMultiplier", "ProjectileCount", "Damage" }
P.SWEEP_OUT_KEYS = { "Life", "EnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist",
	"ChaosResist", "Speed", "AverageHit", "TotalDPS", "CritChance", "CritMultiplier", "HitChance" }
P.TEMPLATE_FIELDS = { "name", "life", "energyShield", "armour", "evasion", "fireResist", "coldResist",
	"lightningResist", "chaosResist", "companionFireResist", "companionColdResist", "companionLightningResist",
	"companionChaosResist", "damage", "damageSpread", "damageFixup", "attackTime", "attackRange", "accuracy",
	"critChance", "baseDamageIgnoresAttackSpeed", "spectreReservation", "companionReservation", "monsterCategory",
	"limit", "hostile", "weaponType1", "weaponType2", "baseMovementSpeed" }
P.TABLES = { "monsterAllyLifeTable", "monsterLifeTable", "monsterAllyDamageTable", "monsterDamageTable",
	"monsterArmourTable", "monsterEvasionTable" }

-- @spec CAP-12#4
local function finite(v)
	return type(v) == "number" and v == v and v ~= m_huge and v ~= -m_huge
end

-- @spec CAP-12#4
local function scalar(v)
	return finite(v) or type(v) == "boolean" or type(v) == "string"
end

-- Every scalar (finite number / boolean / string) of a flat table, keys sorted by the encoder.
-- @spec CAP-07#10.2, CAP-12#4
local function scalars(t)
	local o = obj()
	for k, v in pairs(t or {}) do
		if type(k) == "string" and scalar(v) then o[k] = v end
	end
	return o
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

-- Named keys of one output table plus the requested keys PoB did not produce.
-- @spec CAP-07#10.1, CAP-07#10.2
local function named(out, keys)
	local o, absent = obj(), {}
	for _, k in ipairs(keys) do
		local v = out and out[k]
		if scalar(v) then o[k] = v else t_insert(absent, k) end
	end
	return o, absent
end

-- One PoB mod as {name,type,value,flags,keywordFlags,source,tags} (same shape as phase1/phase3 probes).
-- @spec CAP-07#6.3, CAP-03#11.2
local function ser_mod(mod, value)
	local tags = {}
	for i = 1, #mod do tags[i] = plain(mod[i]) end
	return {
		name = mod.name, type = mod.type, value = plain(value ~= nil and value or mod.value), flags = mod.flags or 0,
		keywordFlags = mod.keywordFlags or 0, source = mod.source and tostring(mod.source) or nil, tags = tags,
	}
end

-- Canonical text of a JSON-able value (sorted keys, %.17g numbers) for deterministic row ordering.
-- @spec CAP-12#4
local function canon(v)
	local tv = type(v)
	if tv == "number" then return string.format("%.17g", v) end
	if tv ~= "table" then return tostring(v) end
	local parts = {}
	for _, k in ipairs(sorted_keys(v)) do t_insert(parts, tostring(k) .. "=" .. canon(v[k])) end
	return "{" .. t_concat(parts, ",") .. "}"
end

-- PoB adds some mods while iterating object-keyed tables (address-dependent order), so rows sort canonically.
-- @spec CAP-12#4, CAP-07#6.3
local function sort_rows(rows)
	local keyed = {}
	for i, r in ipairs(rows) do
		keyed[i] = { k = t_concat({ tostring(r.name), tostring(r.type), tostring(r.source), canon(r.value),
			tostring(r.flags), tostring(r.keywordFlags), canon(r.tags) }, "\1"), r = r }
	end
	t_sort(keyed, function(a, b) return a.k < b.k end)
	local out = {}
	for i, x in ipairs(keyed) do out[i] = x.r end
	return out
end

-- Every mod of a ModDB/ModList, sorted canonically.
-- @spec CAP-07#6.3, CAP-07#10.5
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

-- @spec CAP-10#6.2, CAP-07#6.3
local function conditions(db)
	local out = {}
	for _, k in ipairs(sorted_keys(db and db.conditions)) do
		if db.conditions[k] then t_insert(out, tostring(k)) end
	end
	return out
end

-- @spec CAP-10#6.2, CAP-07#6.3
local function multipliers(db)
	local o = obj()
	for _, k in ipairs(sorted_keys(db and db.multipliers)) do
		local v = db.multipliers[k]
		if finite(v) and v ~= 0 then o[tostring(k)] = v end
	end
	return o
end

-- @spec CAP-07#4.3
local function weapon(wd)
	if type(wd) ~= "table" then return nil end
	return scalars(wd)
end

-- @spec CAP-07#4.2
local function template(md)
	if not md then return nil end
	local t = obj()
	for _, k in ipairs(P.TEMPLATE_FIELDS) do
		if scalar(md[k]) then t[k] = md[k] end
	end
	local skills = {}
	for i, s in ipairs(md.skillList or {}) do skills[i] = s end
	t.skillList = skills
	local tags = {}
	for _, v in ipairs(md.monsterTags or {}) do t_insert(tags, tostring(v)) end
	t_sort(tags)
	t.monsterTags = tags
	t.modList = ser_modstore(md.modList)
	return t
end

-- socket group -> 1-based index in the skills tab
-- @spec CAP-06#4.2
local function group_index()
	local idx = {}
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do idx[sg] = i end
	return idx
end

-- PoB2 keeps an active skill's flag set on its active effect's stat set (CalcActiveSkill createActiveSkill:
-- activeEffect.statSet.skillFlags, activeEffect.statSetCalcs.skillFlags in CALCS mode); activeSkill.skillFlags is
-- never assigned in PoB2, so every flag check goes through here.
-- @spec CAP-07#4.1, CAP-06#4.2
local function skill_flags(skill, mode)
	local ae = skill and skill.activeEffect
	if not ae then return {} end
	local ss = (mode == "CALCS" and ae.statSetCalcs) or ae.statSet
	return (ss and ss.skillFlags) or skill.skillFlags or {}
end

-- @spec CAP-07#4.1, CAP-06#4.2
local function sorted_flags(sf)
	local out = {}
	for _, k in ipairs(sorted_keys(sf)) do if sf[k] == true then t_insert(out, tostring(k)) end end
	return out
end

-- @spec CAP-07#4.1
local function minion_kind(skill)
	local ge = skill.activeEffect.grantedEffect
	local sf = skill_flags(skill)
	if sf.summonBeast then return "companion" end
	if sf.spectre then return "spectre" end
	if ge.name:match("^Companion") then return "companion" end
	if ge.name:match("^Spectre") then return "spectre" end
	return "minion"
end

-- ---------------------------------------------------------------- minion actor (CAP-07 §4.3, §6.1-6.4)
-- One minion skill: id, level, main flag and the accepted supports (effectList order).
-- @spec CAP-07#5, CAP-06#6.4
local function ser_minion_skill(s, i, main)
	local ae = s.activeEffect
	local sup = {}
	for j, se in ipairs(s.effectList or {}) do
		if j > 1 then t_insert(sup, { id = se.grantedEffect.id, name = se.grantedEffect.name, level = se.level }) end
	end
	return {
		index = i, id = ae.grantedEffect.id, name = ae.grantedEffect.name, level = ae.level, quality = ae.quality,
		isMain = s == main, hidden = ae.grantedEffect.hidden and true or false, skillPartName = s.skillPartName,
		supports = sup, disableReason = s.disableReason,
	}
end

-- @spec CAP-07#6.3, CAP-07#10.5
local function minion_queries(db)
	local o = obj()
	for _, stat in ipairs(P.MINION_QUERY_STATS) do
		o[stat] = { BASE = db:Sum("BASE", nil, stat), INC = db:Sum("INC", nil, stat), MORE = db:More(nil, stat) }
	end
	local f = obj()
	for _, flag in ipairs(P.MINION_FLAGS) do f[flag] = db:Flag(nil, flag) and true or false end
	o.flags = f
	return o
end

-- The summoning skill's minion as PoB built it, plus its outputs after calcs.perform.
-- @spec CAP-07#4.3, CAP-07#6.1, CAP-07#6.2, CAP-07#6.3, CAP-07#6.4, CAP-07#10.1, CAP-07#10.2
function P.minion_record(env, skill)
	local m = skill.minion
	if not m then return nil end
	local md = m.minionData
	local count, enabled = build.calcsTab.calcs.getActiveSkillCount(skill)
	local skills = {}
	for i, s in ipairs(m.activeSkillList or {}) do skills[i] = ser_minion_skill(s, i, m.mainSkill) end
	local mout = m.output or {}
	local mnamed, mabsent = named(mout, P.MINION_KEYS)
	local slots = {}
	for _, k in ipairs(sorted_keys(m.itemList)) do t_insert(slots, tostring(k)) end
	local uses = {}
	for _, k in ipairs(sorted_keys(m.uses)) do if m.uses[k] then t_insert(uses, tostring(k)) end end
	return {
		kind = minion_kind(skill), type = m.type, name = md and md.name or nil, known = md ~= nil,
		level = m.level, hostile = m.hostile and true or false, count = count, countEnabled = enabled and true or false,
		hiddenDamageFixup = m.hiddenDamageFixup, lifeTableValue = m.lifeTable and m.lifeTable[m.level] or nil,
		weaponData1 = weapon(m.weaponData1), weaponData2 = weapon(m.weaponData2), uses = uses, itemSlots = slots,
		template = template(md),
		skills = skills, main_skill_id = m.mainSkill and m.mainSkill.activeEffect.grantedEffect.id or nil,
		main_skill = m.mainSkill and P2.ser_active_skill(m.mainSkill) or nil,
		named = mnamed, absent = mabsent, output = scalars(mout),
		moddb = ser_modstore(m.modDB), queries = minion_queries(m.modDB),
		conditions = conditions(m.modDB), multipliers = multipliers(m.modDB),
	}
end

-- ---------------------------------------------------------------- derived actors (CAP-07 §6.5-6.6)
-- Infernal Legion via calcFullDPS's own steps on a fresh MAIN env (the cached main env is never mutated).
-- @spec CAP-07#6.5, CAP-07#6.6, CAP-07#4.4, CAP-07#10.3
function P.derived_actors(g)
	local C = build.calcsTab.calcs
	local env = C.initEnv(build, "MAIN")
	C.perform(env)
	local skill = env.player.mainSkill
	local m = env.minion
	local res = { mechanism = "calcs.initEnv(MAIN) + calcs.perform + calcs.offence(env, env.minion, InfernalLegion) [Calcs.lua calcFullDPS]",
		actors = {}, il_present = false, il_is_main_skill = false }
	if not m or not skill or skill.minion ~= m then return res end
	local ilSkill
	for _, s in ipairs(m.activeSkillList or {}) do
		local ge = s.activeEffect and s.activeEffect.grantedEffect
		if ge and ge.id == "InfernalLegion" then
			res.il_present = true
			if s == m.mainSkill then res.il_is_main_skill = true elseif not ilSkill then ilSkill = s end
		end
	end
	if not ilSkill then return res end
	local lifeBefore = m.output.Life
	local skillName = C.getActiveSkillDisplayName(skill)
	m.mainSkill = ilSkill
	C.offence(env, m, ilSkill)
	local out = m.output
	local harvest = obj()
	for _, k in ipairs(P.HARVEST) do if finite(out[k]) then harvest[k] = out[k] end end
	local n, absent = named(out, P.IL_KEYS)
	local sdb, cfg = ilSkill.skillModList, ilSkill.skillCfg
	t_insert(res.actors, {
		id = skillName .. " (Infernal Legion)", kind = "infernal_legion", owner_group = g, owner_type = m.type,
		owner_skill = skillName, skill = "InfernalLegion", count = 1,
		IL_IgniteDPS = out.IgniteDPS, harvest = harvest, named = n, absent = absent,
		minion_life_before = lifeBefore, skillData = scalars(ilSkill.skillData),
		critChanceInc = sdb:Sum("INC", cfg, "CritChance"), critMultiplierInc = sdb:Sum("INC", cfg, "CritMultiplier"),
		critMultiplierBase = sdb:Sum("BASE", cfg, "CritMultiplier"),
		infernalLegionBaseDamage = m.modDB.multipliers["InfernalLegionBaseDamage"],
		enemyIgniteChance = sdb:Sum("BASE", cfg, "EnemyIgniteChance"),
	})
	return res
end

-- ---------------------------------------------------------------- Full DPS rows (CAP-07 §6.6)
-- @spec CAP-07#6.6, CAP-08#6.6
local function fulldps(out)
	local rows, best = {}, nil
	for i, r in ipairs(type(out.SkillDPS) == "table" and out.SkillDPS or {}) do
		rows[i] = { name = r.name, dps = r.dps, count = r.count, skillPart = r.skillPart, source = r.source,
			trigger = r.trigger and tostring(r.trigger) or nil }
		if r.name == "Best Ignite DPS" then best = rows[i] end
	end
	return { FullDPS = out.FullDPS, FullDotDPS = out.FullDotDPS, skills = rows, best_ignite = best }
end

-- Totem outputs of a totem main skill (CAP-07 §4.1 totem row; totemLevel from minionLevelTable). The totem flag is
-- read from the stat set's skillFlags (skill_flags), where CalcActiveSkill sets it for SummonsTotem / UsedByTotem.
-- @spec CAP-07#4.1, CAP-08#6.6
local function totem(skill, out, mode)
	if not skill_flags(skill, mode).totem then return nil end
	local o = obj()
	for k, v in pairs(out) do
		if type(k) == "string" and (k:sub(1, 5) == "Totem" or k == "ActiveTotemLimit") and scalar(v) then o[k] = v end
	end
	local gl = skill.activeEffect.level
	local tb = skill.skillData.totemBase
	return { totemLevel = skill.skillData.totemLevel, skillTotemId = skill.skillTotemId, gemLevel = gl,
		totemBaseSkillLevel = tb and tb.skillLevel or nil, totemBaseSkill = tb and tb.grantedEffect and tb.grantedEffect.id or nil,
		totemLifeMult = skill.skillTotemId and data.totemLifeMult[skill.skillTotemId] or nil,
		monsterAllyLifeTableValue = skill.skillData.totemLevel and data.monsterAllyLifeTable[skill.skillData.totemLevel] or nil,
		minionLevelTableValue = data.minionLevelTable[gl], output = o }
end

-- Reservation inputs/results of the summoning skill (spectreReservation flat / companionReservation percent).
-- @spec CAP-07#6.4, CAP-06#6.6
local function reservation(skill)
	local sd = skill.skillData or {}
	local m = skill.minion
	return {
		spiritReservationFlat = sd.spiritReservationFlat, spiritReservationPercent = sd.spiritReservationPercent,
		SpiritReservedBase = sd.SpiritReservedBase, SpiritReservedPercent = sd.SpiritReservedPercent,
		spectreReservation = m and m.minionData and m.minionData.spectreReservation or nil,
		companionReservation = m and m.minionData and m.minionData.companionReservation or nil,
	}
end

-- Diagnostic codes the oracle state implies (CAP-07 §8 vocabulary), plus PoB's own warnings.
-- @spec CAP-07#8, CAP-07#6.1
local function diagnostics(env, skill)
	local codes = {}
	local gl = skill.activeEffect.level
	if skill.activeEffect.grantedEffect.minionList or skill.minion then
		if data.minionLevelTable[gl] == nil and not skill.skillData.minionLevel then t_insert(codes, "minion.level_table_exhausted") end
	end
	if skill.minion and not skill.minion.minionData then t_insert(codes, "minion.unknown_minion") end
	local warn = obj()
	for _, k in ipairs(sorted_keys(env.itemWarnings)) do warn[tostring(k)] = plain(env.itemWarnings[k]) end
	return { codes = codes, gemLevel = gl, minionLevelTableValue = data.minionLevelTable[gl], itemWarnings = warn,
		warnings = P1.warnings() }
end

-- ---------------------------------------------------------------- evaluation
-- Full DPS membership for one evaluation: "isolate" (only g, the baseline capture method), "all", "saved", or a
-- list of group indices. Returns the saved flags so they can be restored.
-- @spec CAP-07#6.6, CAP-12#6.3
local function set_fulldps(g, mode)
	local saved = {}
	local want
	if type(mode) == "table" then
		want = {}
		for _, i in ipairs(mode) do want[tonumber(i)] = true end
	end
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do
		saved[i] = sg.includeInFullDPS
		if mode == "all" then sg.includeInFullDPS = true
		elseif want then sg.includeInFullDPS = want[i] or false
		elseif mode ~= "saved" then sg.includeInFullDPS = (i == g) end
	end
	return saved
end

-- Evaluate group g as the main skill: summoning skill, minion actor, derived actors, player/totem/Full DPS state.
-- @spec CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-07#6.6, CAP-08#10.2
function P.evaluate_group(g, active, mode)
	g = tonumber(g)
	local saved = set_fulldps(g, mode or "isolate")
	P2.set_main(g, active)
	local env = build.calcsTab.mainEnv
	local out = build.calcsTab.mainOutput
	local skill = env.player.mainSkill
	local sg = build.skillsTab.socketGroupList[g]
	local pn, pabsent = named(out, P.PLAYER_KEYS)
	local fd = {}
	for i, s in ipairs(build.skillsTab.socketGroupList) do if s.includeInFullDPS then t_insert(fd, i) end end
	local e = {
		group = g, label = sg.label or "", mainSocketGroup = build.mainSocketGroup, weaponSet = env.weaponSet,
		groupWeaponSet = sg.usingSkillSet, fulldps_mode = type(mode) == "table" and "list" or (mode or "isolate"),
		fulldps_groups = fd,
		summoner = P2.ser_active_skill(skill), summoner_kind = skill.minion and minion_kind(skill) or nil,
		summoner_flags = sorted_flags(skill_flags(skill, env.mode)),
		minion = P.minion_record(env, skill), totem = totem(skill, out, env.mode), reservation = reservation(skill),
		player = pn, player_absent = pabsent, player_phase1 = P1.player(), fulldps = fulldps(out),
		diagnostics = diagnostics(env, skill),
	}
	e.derived_actors = P.derived_actors(g)
	e.invariants = P.run_invariants(e)
	for i, s in ipairs(build.skillsTab.socketGroupList) do s.includeInFullDPS = saved[i] end
	return e
end

-- opts: { groups = {g...}, active = {["g"] = idx}, fulldps = mode } -> { ["<g>"] = evaluation }
-- @spec CAP-07#10.1, CAP-12#6.3
function P.evaluate(opts)
	local r = obj()
	for _, g in ipairs(opts.groups or {}) do
		r[tostring(g)] = P.evaluate_group(g, opts.active and opts.active[tostring(g)], opts.fulldps)
	end
	build.modFlag = true
	build.buildFlag = true
	runCallback("OnFrame")
	return r
end

-- Phase 4 builds reuse the Phase 2 recipe interpreter (phase1 base + pasted socket groups), so every fixture is a
-- real PoB2 XML build saved with build:SaveDB. One Phase 4 gem setting is layered on top: `minionSkillId` picks the
-- minion's main skill (gem.skillMinionSkill, the index PoB's skills tab stores) by granted-effect id, resolved from
-- the minion's live activeSkillList after a recalc, e.g. "InfernalLegion" to make IL the minion main skill (CAP-07 §7).
-- @spec CAP-12#6.1, CAP-07#6.4, CAP-07#7
function P.construct(recipe)
	local res = P2.construct(recipe)
	local want = {}
	for _, g in ipairs(recipe.groups or {}) do
		for _, s in ipairs(g.gems or {}) do
			if s.minionSkillId then t_insert(want, { label = g.label, gem = s.gem, id = s.minionSkillId }) end
		end
	end
	if #want == 0 then return res end
	core.load({ xml = res.xml, name = "pob2core-phase2" })
	for _, w in ipairs(want) do
		local g = P2.group_by_label(w.label)
		P2.set_main(g)
		local skill = build.calcsTab.mainEnv.player.mainSkill
		local m = skill and skill.minion
		local idx
		for i, s in ipairs(m and m.activeSkillList or {}) do
			if not idx and s.activeEffect.grantedEffect.id == w.id then idx = i end
		end
		if not idx then error({ code = "bad_recipe", message = "group " .. w.label .. ": minion has no skill " .. w.id }) end
		local gem = build.skillsTab.socketGroupList[g].gemList[w.gem]
		gem.skillMinionSkill, gem.skillMinionSkillCalcs = idx, idx
		t_insert(res.log, { op = "minion_skill", group = w.label, gem = w.gem, skillId = w.id, index = idx })
	end
	if recipe.main then P2.set_main(P2.group_by_label(recipe.main)) end
	build.modFlag = true
	build.buildFlag = true
	runCallback("OnFrame")
	res.xml = build:SaveDB("pob2core-phase2")
	return res
end

-- ---------------------------------------------------------------- template sweep (CAP-07 §10.4)
-- Base-stat rows initMinionModDB wrote (source "Base", and "Hidden Level Scaling" for the Damage MORE).
-- @spec CAP-07#6.2, CAP-07#10.4
local function base_rows(db)
	local o = obj()
	for _, stat in ipairs(P.SWEEP_BASE_STATS) do
		for _, mod in ipairs(db.mods[stat] or {}) do
			local src = tostring(mod.source)
			if src == "Base" or src == "Hidden Level Scaling" then
				o[stat .. ":" .. mod.type .. ":" .. src] = mod.value
			end
		end
	end
	return o
end

-- PoB's base-stat expressions (CalcActiveSkill createMinionSkills / CalcPerform initMinionModDB) over PoB's own
-- data tables, kept only as the live cross-check of the PoB-computed values (test_template_invariants).
-- @spec CAP-07#6.2, CAP-07#10.4
local function derived(md, L, monsterDamage, companion)
	local d = data
	local dt = (monsterDamage or md.hostile) and d.monsterDamageTable or d.monsterAllyDamageTable
	local lifeTable = md.hostile and d.monsterLifeTable or d.monsterAllyLifeTable
	local dmg = m_floor(dt[L]) * md.damage
	if not md.baseDamageIgnoresAttackSpeed then dmg = dmg * md.attackTime end
	local fix = 0
	if monsterDamage then fix = round(d.monsterAllyDamageTable[L] / dt[L] * d.misc.SpectreBeastDamageFixup, 2) - 1 end
	return {
		life = m_floor(lifeTable[L] * md.life), armour = round(d.monsterArmourTable[L] * (md.armour or 1)),
		evasion = round(d.monsterEvasionTable[L] * (md.evasion or 1)), baseDamage = dmg, hiddenDamageFixup = fix,
		physicalMin = m_floor(dmg * (1 - md.damageSpread)), physicalMax = m_floor(dmg * (1 + md.damageSpread)),
		esConvert = md.energyShield and md.energyShield * 100 or nil,
		fireResist = companion and md.companionFireResist or md.fireResist,
		chaosResist = companion and md.companionChaosResist or md.chaosResist,
	}
end

-- One template at one level: a fresh MAIN env with the host group as main skill; everything read from PoB.
-- @spec CAP-07#6.1, CAP-07#6.2, CAP-07#10.4
local function sweep_one(C, id, L, kind)
	local env = C.initEnv(build, "MAIN")
	C.perform(env, true)
	local skill = env.player.mainSkill
	local m = skill and skill.minion
	if not m then return { level = L, error = "host skill built no minion" } end
	if m.type ~= id then return { level = L, error = "host built " .. tostring(m.type) } end
	local md = m.minionData
	local monsterDamage = kind ~= "minion"
	local tmplWeapon = not (m.uses and m.uses["Weapon 1"]) and not (skill.skillData.minionUseBowAndQuiver)
	local tables = obj()
	for _, t in ipairs(P.TABLES) do tables[t] = env.data[t] and env.data[t][m.level] or nil end
	local skills = {}
	for i, s in ipairs(m.activeSkillList or {}) do skills[i] = s.activeEffect.grantedEffect.id end
	return {
		level = L, minion_level = m.level, level_table_exhausted = data.minionLevelTable[skill.activeEffect.level] == nil,
		hiddenDamageFixup = m.hiddenDamageFixup,
		lifeTableValue = m.lifeTable[m.level], tables = tables,
		weapon = tmplWeapon and { PhysicalMin = m.weaponData1.PhysicalMin, PhysicalMax = m.weaponData1.PhysicalMax,
			AttackRate = m.weaponData1.AttackRate, CritChance = m.weaponData1.CritChance } or nil,
		template_weapon = tmplWeapon, base = base_rows(m.modDB), output = (named(m.output, P.SWEEP_OUT_KEYS)),
		main_skill = m.mainSkill and m.mainSkill.activeEffect.grantedEffect.id or nil, skills = skills,
		derived = derived(md, m.level, monsterDamage, kind == "companion"),
		summonBeast = skill_flags(skill, env.mode).summonBeast and true or false,
	}
end

-- opts: { kind = "spectre"|"companion"|"minion", host = "<group label>", ids = {...}, levels = {L... | "exhausted"} }
-- -> { kind, host, host_skill, host_gem_level, templates = { [id] = { template, levels = [...] } } }
-- The host group becomes the main skill; the template is selected through build.spectreList / build.beastList
-- (spectre / companion) or the host skill's minionList (minion); the level through minionLevelTable[gem level].
-- Every patched value is restored before returning, even when an evaluation raises.
-- @spec CAP-07#10.4, CAP-07#6.1, CAP-07#6.2, CAP-07#6.4
function P.template_sweep(opts)
	local C = build.calcsTab.calcs
	local g = P2.group_by_label(opts.host)
	local sg = build.skillsTab.socketGroupList[g]
	build.mainSocketGroup = g
	build.calcsTab.input.skill_number = g
	sg.mainActiveSkill = 1
	local gem = sg.gemList[1]
	local gl = gem.level
	local ge = gem.gemData.grantedEffect
	local saved = { tbl = data.minionLevelTable[gl], spectre = build.spectreList, beast = build.beastList,
		minionList = ge.minionList, skillMinion = gem.skillMinion, skillMinionCalcs = gem.skillMinionCalcs }
	local res = { kind = opts.kind, host = opts.host, host_skill = ge.id, host_gem_level = gl,
		level_patch = "data.minionLevelTable[" .. gl .. "]", templates = obj() }
	local ok, err = pcall(function()
		for _, id in ipairs(opts.ids) do
			local md = data.minions[id]
			local rec = { template = template(md), levels = {} }
			if not md then rec.error = "unknown template" end
			if md then
				if opts.kind == "spectre" then build.spectreList = { id }
				elseif opts.kind == "companion" then build.beastList = { id }
				else ge.minionList = { id } end
				gem.skillMinion, gem.skillMinionCalcs = id, id
				for _, L in ipairs(opts.levels) do
					if L == "exhausted" then data.minionLevelTable[gl] = nil else data.minionLevelTable[gl] = L end
					local ok1, r = pcall(sweep_one, C, id, L, opts.kind)
					if not ok1 then r = { level = L, error = type(r) == "table" and (r.message or "error") or tostring(r) } end
					t_insert(rec.levels, r)
				end
			end
			res.templates[id] = rec
		end
	end)
	data.minionLevelTable[gl] = saved.tbl
	build.spectreList, build.beastList, ge.minionList = saved.spectre, saved.beast, saved.minionList
	gem.skillMinion, gem.skillMinionCalcs = saved.skillMinion, saved.skillMinionCalcs
	build.modFlag = true
	build.buildFlag = true
	runCallback("OnFrame")
	if not ok then error(err, 0) end
	res.invariants = P.run_template_invariants(res)
	return res
end

-- Deterministic template id lists: every Minions.lua key and every Spectres.lua key, sorted.
-- @spec CAP-07#4.1, CAP-07#10.4
function P.template_ids()
	local minions, spectres = {}, {}
	for id in pairs(data.spectres) do t_insert(spectres, id) end
	for id in pairs(data.minions) do if not data.spectres[id] then t_insert(minions, id) end end
	t_sort(minions)
	t_sort(spectres)
	return { minions = minions, spectres = spectres, minionLevelTable = plain(data.minionLevelTable) }
end

-- ---------------------------------------------------------------- live invariants (every captured evaluation)
-- Minion base rows and level: Life BASE row = floor(lifeTable[level] x template life), level inside 1..100, and the
-- level-table rule (gem level beyond the table falls to level 1).
-- @spec CAP-07#6.1, CAP-07#6.2
function P.test_minion_base_invariants(e)
	local m = e.minion
	if not m then return true end
	if m.level < 1 or m.level > 100 then return false, "minion level outside 1..100" end
	local d = e.diagnostics
	if d.minionLevelTableValue == nil and m.level ~= 1 and not e.summoner.skillData.minionLevel then
		return false, "gem level beyond minionLevelTable did not fall to minion level 1"
	end
	local lifeBase
	for _, r in ipairs(m.moddb) do
		if r.name == "Life" and r.type == "BASE" and r.source == "Base" then lifeBase = r.value end
	end
	if m.template and m.lifeTableValue and lifeBase ~= m_floor(m.lifeTableValue * m.template.life) then
		return false, "Life BASE row != floor(lifeTable[level] x template life)"
	end
	return true
end

-- Infernal Legion derived actor: hits are zeroed (pseudo-hit), the ignite exists, the id follows PoB's naming,
-- the ignite base reads undamaged Life, and when Full DPS's best ignite comes from IL it equals IL_IgniteDPS.
-- @spec CAP-07#6.5, CAP-07#6.6, CAP-07#10.3
function P.test_infernal_legion_invariants(e)
	local da = e.derived_actors
	for _, a in ipairs(da.actors) do
		if a.named.TotalDPS ~= 0 or a.named.AverageHit ~= 0 then return false, a.id .. ": IL hit outputs are not zero" end
		if not a.IL_IgniteDPS or a.IL_IgniteDPS <= 0 then return false, a.id .. ": no IL ignite" end
		if a.id:sub(-#" (Infernal Legion)") ~= " (Infernal Legion)" then return false, "bad IL actor id " .. a.id end
		if a.skillData.FireBonusMin ~= a.minion_life_before * a.skillData.selfFireExplosionLifeMultiplier then
			return false, a.id .. ": IL base != minion Life x selfFireExplosionLifeMultiplier"
		end
		if e.minion and a.minion_life_before ~= e.minion.named.Life then return false, a.id .. ": IL read a different minion Life" end
		local best = e.fulldps.best_ignite
		local inFull = false
		for _, gi in ipairs(e.fulldps_groups) do if gi == e.group then inFull = true end end
		if inFull and e.fulldps_mode == "isolate" then
			if not best then return false, a.id .. ": no Best Ignite row in Full DPS" end
			if best.dps < a.IL_IgniteDPS then return false, a.id .. ": Full DPS best ignite below IL ignite" end
			if best.source == a.id and best.dps ~= a.IL_IgniteDPS then return false, a.id .. ": Full DPS IL ignite != derived actor" end
		end
	end
	if da.il_is_main_skill and #da.actors > 0 then return false, "IL as minion main skill must not create a derived actor" end
	return true
end

-- Minion CombinedDPS never includes the IL actor, and Full DPS (isolated) counts the minion's TotalDPS x count.
-- @spec CAP-07#6.6, CAP-07#10.3
function P.test_minion_fulldps_invariants(e)
	local m = e.minion
	if not m then return true end
	if e.fulldps_mode ~= "isolate" then return true end
	local inFull = false
	for _, gi in ipairs(e.fulldps_groups) do if gi == e.group then inFull = true end end
	if not inFull then return true end
	local want = 0
	if (m.named.TotalDPS or 0) > 0 then want = m.named.TotalDPS * m.count end
	local got = 0
	for _, r in ipairs(e.fulldps.skills) do
		if r.name ~= "Best Ignite DPS" and r.skillPart and tostring(r.skillPart):sub(1, #(m.name or "") + 1) == (m.name or "") .. ":" then
			got = got + r.dps * (r.count or 1)
		end
	end
	if got ~= want then return false, "Full DPS minion rows " .. got .. " != TotalDPS x count " .. want end
	return true
end

-- Totem main skill: totemLevel = minionLevelTable[totem base skill level] (or 1) and TotemLife =
-- round(floor(monsterAllyLifeTable[totemLevel] x totemLifeMult[skillTotemId]) x TotemLifeMod) (CalcOffence).
-- @spec CAP-07#4.1, CAP-08#6.6
function P.test_totem_invariants(e)
	local t = e.totem
	if not t then
		for _, f in ipairs(e.summoner_flags) do if f == "totem" then return false, "totem flag without totem record" end end
		return true
	end
	if t.totemLevel ~= (data.minionLevelTable[t.totemBaseSkillLevel] or 1) then return false, "totemLevel != minionLevelTable[skill level]" end
	local o = t.output
	if o.TotemLife ~= round(m_floor(t.monsterAllyLifeTableValue * t.totemLifeMult) * o.TotemLifeMod) then
		return false, "TotemLife != round(floor(allyLifeTable[totemLevel] x totemLifeMult) x TotemLifeMod)"
	end
	return true
end

P.LIVE_TESTS = { "test_minion_base_invariants", "test_infernal_legion_invariants", "test_minion_fulldps_invariants",
	"test_totem_invariants" }

-- @spec CAP-07#10.1, CAP-12#16.1
function P.run_invariants(e)
	local o = obj()
	for _, name in ipairs(P.LIVE_TESTS) do
		local ok, res, msg = pcall(P[name], e)
		if not ok then o[name] = { ok = false, message = tostring(res) }
		else o[name] = { ok = res and true or false, message = msg } end
	end
	return o
end

-- Template sweep: PoB's live values equal its base-stat expressions over its own tables, every level was reached,
-- and the template weapon damage is floor(base damage x (1 -/+ spread)).
-- @spec CAP-07#10.4, CAP-07#6.2, CAP-07#6.1
function P.test_template_invariants(res)
	local bad, n = {}, 0
	for _, id in ipairs(sorted_keys(res.templates)) do
		local t = res.templates[id]
		for _, r in ipairs(t.levels) do
			n = n + 1
			-- @spec CAP-07#10.4
			local function fail(msg) t_insert(bad, id .. "@" .. tostring(r.level) .. ": " .. msg) end
			if r.error then fail(r.error)
			else
				local d = r.derived
				local want = r.level == "exhausted" and 1 or r.level
				if r.minion_level ~= want then fail("minion level " .. tostring(r.minion_level)) end
				if r.level_table_exhausted ~= (r.level == "exhausted") then fail("level table patch") end
				if r.base["Life:BASE:Base"] ~= d.life then fail("Life base") end
				if r.base["Armour:BASE:Base"] ~= d.armour then fail("Armour base") end
				if r.base["Evasion:BASE:Base"] ~= d.evasion then fail("Evasion base") end
				if r.hiddenDamageFixup ~= d.hiddenDamageFixup then fail("hiddenDamageFixup") end
				if r.base["Damage:MORE:Hidden Level Scaling"] ~= d.hiddenDamageFixup * 100 then fail("hidden scaling mod") end
				if r.base["LifeConvertToEnergyShield:BASE:Base"] ~= d.esConvert then fail("ES convert") end
				if r.base["FireResist:BASE:Base"] ~= d.fireResist or r.base["ChaosResist:BASE:Base"] ~= d.chaosResist then fail("resists") end
				if r.template_weapon and (r.weapon.PhysicalMin ~= d.physicalMin or r.weapon.PhysicalMax ~= d.physicalMax) then fail("weapon damage") end
			end
		end
	end
	if #bad > 0 then return false, #bad .. "/" .. n .. " failed: " .. t_concat(bad, "; ", 1, math.min(#bad, 5)) end
	return true, nil
end

-- @spec CAP-07#10.4, CAP-12#16.1
function P.run_template_invariants(res)
	local ok, r, msg = pcall(P.test_template_invariants, res)
	local o = obj()
	if not ok then o.test_template_invariants = { ok = false, message = tostring(r) }
	else o.test_template_invariants = { ok = r and true or false, message = msg } end
	return o
end

-- ---------------------------------------------------------------- self-check (no build needed)
-- @spec CAP-12#4, CAP-07#10.2
function P.test_phase4_key_list()
	for _, list in ipairs({ P.MINION_KEYS, P.PLAYER_KEYS, P.IL_KEYS, P.HARVEST, P.SWEEP_OUT_KEYS }) do
		local seen = {}
		for _, k in ipairs(list) do
			if seen[k] then return false, "duplicate key " .. k end
			seen[k] = true
		end
	end
	local seen = {}
	for _, k in ipairs(P.MINION_KEYS) do seen[k] = true end
	for _, k in ipairs({ "Life", "EnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist",
			"ChaosResist", "PhysicalResist", "LifeInc", "LifeMore", "LifeNetScaling", "Speed", "AverageHit", "TotalDPS",
			"TotalDotDPS", "CombinedDPS", "CritChance", "CritMultiplier", "HitChance", "LifeRegenRecovery",
			"EnergyShieldRegenRecovery", "IgniteDPS", "BleedDPS", "PoisonDPS" }) do
		if not seen[k] then return false, "missing minion key " .. k end
	end
	return true
end

return P
