-- pob2core.phase2_probe: Phase 2 deep oracle probe (single-skill offence, ailments, skill resolution).
--
-- Reads PoB2's own live objects after a full recalc and returns plain JSON-able tables:
--   * skill resolution per socket group from build.calcsTab.mainEnv (env.player.activeSkillList after
--     calcs.initEnv + buildActiveSkillModList): gem levels/quality, active skill ids, stat sets, supports
--     accepted (membership in activeSkill.effectList) vs rejected/superseded, skill types and flags;
--   * offence per evaluated main group from mainOutput (MAIN env) plus the CALCS env (calcsOutput), which
--     is the only place PoB emits per-damage-type hit Min/Max and effective-DPS multipliers;
--   * the enemy side the main skill hits (resists, penetration, exposure, DamageTaken).
-- Like pob2core/init.lua and phase1_probe.lua it never re-implements a formula: every number is a value
-- PoB2 computed. The only logic is serialization, the support-rejection *reason* label (PoB's own
-- predicates from calcLib.canGrantedEffectSupportActiveSkill, evaluated in its order, cross-checked against
-- PoB's effectList verdict), boss-preset selection through the ConfigTab dropdown path, and the
-- `construct` recipe interpreter that adds socket groups through SkillsTab:PasteSocketGroup on top of a
-- phase1_probe build and exports with build:SaveDB, so every Phase 2 fixture is a real PoB2 XML build.

local core = require("pob2core")
local P1 = require("pob2core.phase1_probe")

local P = { version = "1.0.0" }

local t_insert, t_sort = table.insert, table.sort
local m_huge = math.huge
local obj, plain = P1.obj, P1.plain

-- Requested Phase 2 offence metrics (README §3 Phase 2 gate, CAP-08 §10 item 2). Names are PoB2 output keys;
-- a key PoB2 does not produce for a skill is listed under offence_absent, never invented.
P.OFFENCE_KEYS = {
	"AverageHit", "AverageDamage", "AverageBurstDamage", "Speed", "HitSpeed", "Time", "CastRate", "Cooldown",
	"EffectiveCooldown", "CritChance", "CritMultiplier", "CritEffect", "HitChance", "AccuracyHitChance", "Accuracy",
	"TotalDPS", "TotalDot", "TotalDotDPS", "CombinedDPS", "CombinedAvg", "WithDotDPS", "CullMultiplier",
	"BleedDPS", "IgniteDPS", "PoisonDPS", "TotalBleedDPS", "TotalIgniteDPS", "TotalPoisonDPS", "ImpaleDPS",
	"IgniteChance", "BleedChance", "PoisonChance", "ChillChance", "ShockChance", "FreezeChance",
	"IgniteChanceOnHit", "IgniteChanceOnCrit", "BleedChanceOnHit", "BleedChanceOnCrit",
	"PoisonChanceOnHit", "PoisonChanceOnCrit", "ChillChanceOnHit", "ShockChanceOnHit",
	"FreezeChanceOnHit", "FreezeChanceOnCrit", "ElectrocuteChanceOnHit",
	"IgniteDamage", "BleedDamage", "PoisonDamage", "IgniteDuration", "BleedDuration", "PoisonDuration",
	"IgniteStacksMax", "PoisonStacksMax", "BleedStacksMax", "IgniteStackPotential", "PoisonStackPotential",
	"IgniteMagnitudeEffect", "BleedMagnitudeEffect", "PoisonMagnitudeEffect", "IgniteEffMult", "BleedEffMult",
	"PoisonEffMult", "IgniteRollAverage", "BleedRollAverage", "PoisonRollAverage",
	"ChillEffect", "ShockEffect", "ChillEffectMod", "ShockEffectMod", "ChillDuration", "ShockDuration",
	"FreezeDurationMod", "ChillDurationMod", "CurrentChill", "CurrentShock", "MaximumShock",
	"FreezeBuildupAvg", "ElectrocuteBuildupAvg", "EnemyAilmentThreshold",
	"PhysicalHitAverage", "LightningHitAverage", "ColdHitAverage", "FireHitAverage", "ChaosHitAverage",
	"PhysicalCritAverage", "LightningCritAverage", "ColdCritAverage", "FireCritAverage", "ChaosCritAverage",
	"ManaCost", "LifeCost", "ManaCostRaw", "ESCost", "GemLevel", "GemQuality",
}

local DAMAGE_TYPES = { "Physical", "Lightning", "Cold", "Fire", "Chaos" }
local ELEMENTAL = { Lightning = true, Cold = true, Fire = true }
local PRESETS = { mapping = "None", boss = "Boss", pinnacle = "Pinnacle", uber = "Uber" }
P.PRESETS = PRESETS

-- @spec CAP-12#4
local function finite(v)
	return type(v) == "number" and v == v and v ~= m_huge and v ~= -m_huge
end

-- @spec CAP-12#4
local function scalar(v)
	return finite(v) or type(v) == "boolean" or type(v) == "string"
end

-- Every scalar (finite number / boolean / string) of a flat output table, keys sorted by the encoder.
-- @spec CAP-08#10.2, CAP-12#4
local function scalars(t)
	local o = obj()
	for k, v in pairs(t or {}) do
		if type(k) == "string" and scalar(v) then o[k] = v end
	end
	return o
end

-- @spec CAP-06#4.3, CAP-12#4
local function sorted_true_keys(t)
	local out = {}
	for k, v in pairs(t or {}) do if v then t_insert(out, tostring(k)) end end
	t_sort(out)
	return out
end

local skillTypeName
-- SkillType enum value -> name (PoB's global SkillType table), built once.
-- @spec CAP-06#4.1
local function type_names(set)
	if not skillTypeName then
		skillTypeName = {}
		-- Some values have two names (Damage / Hit); pairs() order is random, so take the first by name.
		for name, v in pairs(SkillType) do
			if not skillTypeName[v] or name < skillTypeName[v] then skillTypeName[v] = name end
		end
	end
	local out = {}
	for v, on in pairs(set or {}) do
		if on then t_insert(out, skillTypeName[v] or tostring(v)) end
	end
	t_sort(out)
	return out
end

-- @spec CAP-06#6.3
local function type_expr_names(expr)
	local out = {}
	for i, tok in ipairs(expr or {}) do
		if type(tok) == "number" then out[i] = (skillTypeName and skillTypeName[tok]) or tostring(tok)
		else out[i] = tostring(tok) end
	end
	return out
end

-- ---------------------------------------------------------------- skill resolution
-- Why calcLib.canGrantedEffectSupportActiveSkill(support, activeSkill) is false, in its own check order;
-- "accepted" when every check passes. Uses PoB's calcLib.doesTypeExpressionMatch for the type checks.
-- @spec CAP-06#6.3
function P.support_reason(ge, activeSkill)
	local ae = activeSkill.activeEffect
	if ae.grantedEffect.cannotBeSupported then return "cannot_be_supported" end
	if ge.supportGemsOnly and not ae.gemData then return "support_gems_only" end
	if ge.fromItem and ge.support and (ae.grantedEffect.fromItem
			or (ae.grantedEffect.modSource and ae.grantedEffect.modSource:sub(1, 4) == "Item")
			or (ae.srcInstance and ae.srcInstance.fromItem)) then
		return "item_support_on_item_skill"
	end
	local types = activeSkill.summonSkill and activeSkill.summonSkill.skillTypes or activeSkill.skillTypes
	local minionTypes = not ge.ignoreMinionTypes and (activeSkill.summonSkill and activeSkill.summonSkill.minionSkillTypes or activeSkill.minionSkillTypes)
	if ge.excludeSkillTypes[1] and calcLib.doesTypeExpressionMatch(ge.excludeSkillTypes, types) then return "excluded_skill_type" end
	if ge.isTrigger and activeSkill.actor.enemy.player ~= activeSkill.actor then return "trigger_on_non_player" end
	if ge.requireSkillTypes[1] and not calcLib.doesTypeExpressionMatch(ge.requireSkillTypes, types, minionTypes) then
		return "required_skill_type_missing"
	end
	return "accepted"
end

-- @spec CAP-06#6.2, CAP-06#6.4
local function ser_support(se, activeSkill, accepted)
	local ge = se.grantedEffect
	local reason = P.support_reason(ge, activeSkill)
	return {
		id = ge.id, name = ge.name, gem = se.gemData and se.gemData.name or nil, level = se.level, quality = se.quality,
		accepted = accepted and true or false, reason = reason,
		reason_consistent = ((reason == "accepted") == (accepted and true or false)),
		superseded = se.superseded and true or false, fromItem = ge.fromItem and true or false,
		gemFamily = ge.gemFamily and plain(ge.gemFamily) or nil, plusVersionOf = ge.plusVersionOf,
		lineage = (se.gemData and se.gemData.tags and se.gemData.tags.lineage) and true or false,
		addSkillTypes = type_names((function()
			local s = {}
			for _, t in pairs(ge.addSkillTypes or {}) do s[t] = true end
			return s
		end)()),
		requireSkillTypes = type_expr_names(ge.requireSkillTypes), excludeSkillTypes = type_expr_names(ge.excludeSkillTypes),
	}
end

-- Level-row data PoB reads for this effect level (cost, cooldown, crit, multiplier, requirement) - raw data.
-- @spec CAP-06#6.2, CAP-06#6.7
local function level_row(ge, level)
	local row = ge.levels and ge.levels[level]
	if not row then return { missing = true } end
	return {
		levelRequirement = row.levelRequirement, cost = plain(row.cost or {}), cooldown = row.cooldown,
		storedUses = row.storedUses, critChance = row.critChance, baseMultiplier = row.baseMultiplier,
		damageEffectiveness = row.damageEffectiveness, attackSpeedMultiplier = row.attackSpeedMultiplier,
		actorLevel = row.actorLevel, spiritReservationFlat = row.spiritReservationFlat,
	}
end

-- One resolved active skill: the effect PoB built, its accepted supports (effectList order) and the
-- supports in its candidate list it rejected, with the reason.
-- @spec CAP-06#2.1, CAP-06#6.2, CAP-06#6.3, CAP-06#6.4, CAP-06#6.5
function P.ser_active_skill(skill)
	local ae = skill.activeEffect
	local ge = ae.grantedEffect
	local inList = {}
	local supports, rejected = {}, {}
	for i, se in ipairs(skill.effectList or {}) do
		if i > 1 then
			inList[se] = true
			t_insert(supports, ser_support(se, skill, true))
		end
	end
	for _, se in ipairs(skill.supportList or {}) do
		if not inList[se] then t_insert(rejected, ser_support(se, skill, false)) end
	end
	local statSet = ae.statSet or ae.statSetCalcs or {}
	local set = statSet.statSet
	local skillData = obj()
	for k, v in pairs(skill.skillData or {}) do
		if type(k) == "string" and scalar(v) then skillData[k] = v end
	end
	return {
		id = ge.id, name = ge.name, gem = ae.gemData and ae.gemData.name or nil,
		gemId = ae.gemData and ae.gemData.id or nil, level = ae.level, quality = ae.quality,
		srcLevel = ae.srcInstance and ae.srcInstance.level or nil, srcQuality = ae.srcInstance and ae.srcInstance.quality or nil,
		corrupted = ae.corrupted and true or false, corruptLevel = ae.corruptLevel,
		statSetIndex = statSet.index, statSetLabel = set and set.label or nil, statSetCount = #(ge.statSets or {}),
		skillPart = skill.skillPart, skillPartName = skill.skillPartName,
		skillStageCount = ae.srcInstance and ae.srcInstance.skillStageCount or nil,
		skillTypes = type_names(skill.skillTypes), baseSkillTypes = type_names(ge.skillTypes),
		skillFlags = sorted_true_keys(skill.skillFlags), weaponSet = skill.socketGroup and skill.socketGroup.usingSkillSet or nil,
		castTime = ge.castTime, levelRow = level_row(ge, ae.level),
		supports = supports, rejected_supports = rejected, skillData = skillData,
		slotName = skill.slotName, disableReason = skill.disableReason,
	}
end

-- Authored vs effective gem fields for one gem instance of a socket group.
-- @spec CAP-06#4.2, CAP-06#6.2, CAP-06#6.4
local function ser_gem(gem)
	local gd = gem.gemData
	local ge = gd and gd.grantedEffect or gem.grantedEffect
	local de = gem.displayEffect
	local se = gem.supportEffect
	local statSet = obj()
	for k, v in pairs(gem.statSet or {}) do
		if type(k) == "string" and finite(v) then statSet[k] = v end
	end
	return {
		nameSpec = gem.nameSpec, gemId = gd and gd.id or nil, skillId = ge and ge.id or gem.skillId,
		support = (ge and ge.support) and true or false, enabled = gem.enabled ~= false,
		level = gem.level, quality = gem.quality, count = gem.count, corrupted = gem.corrupted and true or false,
		corruptLevel = gem.corruptLevel, statSet = statSet, skillPart = gem.skillPart,
		skillStageCount = gem.skillStageCount, reqLevel = gem.reqLevel, reqStr = gem.reqStr, reqDex = gem.reqDex,
		reqInt = gem.reqInt, errMsg = gem.errMsg, naturalMaxLevel = gd and gd.naturalMaxLevel or nil,
		gemFamily = (ge and ge.gemFamily) and plain(ge.gemFamily) or nil,
		lineage = (gd and gd.tags and gd.tags.lineage) and true or false,
		effective_level = de and de.level or nil, effective_quality = de and de.quality or nil,
		superseded = (se and se.superseded) and true or false,
	}
end

-- Skill resolution for every socket group in the MAIN env (CAP-06 §10 item 1 ground truth).
-- @spec CAP-06#10.1, CAP-06#6.1, CAP-06#6.2, CAP-06#6.3, CAP-06#6.4, CAP-06#6.5
function P.skills()
	local env = build.calcsTab.mainEnv
	local byGroup = {}
	for _, skill in ipairs(env.player.activeSkillList or {}) do
		local g = skill.socketGroup
		if g then
			byGroup[g] = byGroup[g] or {}
			t_insert(byGroup[g], skill)
		end
	end
	local groups = {}
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do
		local gems = {}
		for j, gem in ipairs(sg.gemList or {}) do gems[j] = ser_gem(gem) end
		local active = {}
		for j, skill in ipairs(byGroup[sg] or {}) do active[j] = P.ser_active_skill(skill) end
		groups[i] = {
			index = i, label = sg.label or "", displayLabel = sg.displayLabel, enabled = sg.enabled ~= false,
			includeInFullDPS = sg.includeInFullDPS and true or false, slot = sg.slot, source = sg.source,
			set1 = sg.set1 ~= false, set2 = sg.set2 ~= false, usingSkillSet = sg.usingSkillSet,
			inEnvWeaponSet = sg.usingSkillSet == env.weaponSet, mainActiveSkill = sg.mainActiveSkill,
			gems = gems, active_skills = active,
		}
	end
	local main = env.player.mainSkill
	return {
		envWeaponSet = env.weaponSet, mainSocketGroup = build.mainSocketGroup,
		mainSkill = main and P.ser_active_skill(main) or nil,
		maxLineageCount = env.modDB:Sum("BASE", nil, "MaxLineageCount"), skillSlots = env.modDB:Sum("BASE", nil, "SkillSlots"),
		groups = groups,
	}
end

-- ---------------------------------------------------------------- offence + enemy
-- The enemy side of the main skill's hit: config resist, ModDB resist terms, penetration from the skill,
-- exposure flags/rows and DamageTaken. All are PoB ModDB query results (CAP-08 §6.3 mitigation inputs).
-- @spec CAP-08#6.3, CAP-10#6.4
function P.enemy(env)
	local skill = env.player.mainSkill
	local cfg = skill and skill.skillCfg
	local sdb = skill and skill.skillModList
	local edb = env.enemyDB
	local ct = build.configTab
	local placeholder = ct.configSets[ct.activeConfigSetId].placeholder or {}
	local r = obj()
	for _, dt in ipairs(DAMAGE_TYPES) do
		local ele = ELEMENTAL[dt] and "ElementalResist" or nil
		local rows = {}
		for _, t in ipairs(edb:Tabulate("BASE", cfg, dt .. "Resist", ele)) do
			t_insert(rows, { value = plain(t.value), source = t.mod.source and tostring(t.mod.source) or nil, name = t.mod.name })
		end
		local e = {
			config = env.configInput["enemy" .. dt .. "Resist"], configPlaceholder = placeholder["enemy" .. dt .. "Resist"],
			resistBase = edb:Sum("BASE", cfg, dt .. "Resist", ele), resistMod = calcLib.mod(edb, cfg, dt .. "Resist", ele),
			resistOverride = edb:Override(cfg, dt .. "Resist"), resistRows = rows,
			hasExposure = edb:Flag(nil, "Condition:Has" .. dt .. "Exposure") and true or false,
			damageTakenInc = edb:Sum("INC", cfg, "DamageTaken", dt .. "DamageTaken"),
			damageTakenMore = edb:More(cfg, "DamageTaken", dt .. "DamageTaken"),
		}
		if sdb then
			if ELEMENTAL[dt] then
				e.penetration = sdb:Sum("BASE", cfg, dt .. "Penetration", "ElementalPenetration")
				e.penetrationMinimum = sdb:Sum("BASE", cfg, dt .. "PenetrationMinimum", "ElementalPenetrationMinimum")
			elseif dt == "Chaos" then
				e.penetration = sdb:Sum("BASE", cfg, "ChaosPenetration")
			end
		end
		r[dt] = e
	end
	return {
		level = env.enemyLevel, types = r,
		damageTakenMore = edb:More(cfg, "DamageTaken"), damageTakenInc = edb:Sum("INC", cfg, "DamageTaken"),
		hasExposure = edb:Flag(nil, "Condition:HasExposure") and true or false,
		isBoss = edb:Flag(nil, "Condition:Unique") and true or false,
		isPinnacle = edb:Flag(nil, "Condition:PinnacleBoss") and true or false,
		armour = edb:Sum("BASE", nil, "Armour"), evasion = edb:Sum("BASE", nil, "Evasion"),
		enemyIsBoss = env.configInput.enemyIsBoss,
	}
end

-- Named offence keys of one output table plus the requested keys PoB did not produce.
-- @spec CAP-08#10.2, CAP-08#6.3, CAP-08#6.4
local function named(out)
	local o, absent = obj(), {}
	for _, k in ipairs(P.OFFENCE_KEYS) do
		local v = out[k]
		if scalar(v) then o[k] = v else t_insert(absent, k) end
	end
	return o, absent
end

-- Per-hand (MainHand/OffHand) scalar outputs PoB keeps in sub-tables for attacks.
-- @spec CAP-08#6.3
local function hands(out)
	local h = obj()
	for _, side in ipairs({ "MainHand", "OffHand" }) do
		if type(out[side]) == "table" then h[side] = scalars(out[side]) end
	end
	return h
end

-- CALCS-env-only per-type numbers (CalcOffence writes <Type>Min/Max/EffMult only when env.mode == "CALCS").
-- @spec CAP-08#6.3, CAP-08#6.9
local function calcs_extras(out)
	local o = obj()
	for _, src in ipairs({ { "", out }, { "MainHand.", type(out.MainHand) == "table" and out.MainHand or nil },
			{ "OffHand.", type(out.OffHand) == "table" and out.OffHand or nil } }) do
		local pre, t = src[1], src[2]
		if t then
			for _, dt in ipairs(DAMAGE_TYPES) do
				for _, suffix in ipairs({ "Min", "Max", "EffMult", "HitAverage", "CritAverage", "SummedMinBase", "SummedMaxBase" }) do
					local v = t[dt .. suffix]
					if finite(v) then o[pre .. dt .. suffix] = v end
				end
			end
			for _, k in ipairs({ "TotalMin", "TotalMax", "AverageHit", "TotalDPS", "CombinedDPS", "Speed", "HitChance",
					"CritChance", "CritMultiplier", "IgniteDPS", "BleedDPS", "PoisonDPS", "TotalDotDPS" }) do
				if finite(t[k]) then o[pre .. k] = t[k] end
			end
		end
	end
	return o
end

-- Select main group `g` (and active skill `active`, default 1) in both the MAIN env and the CALCS env
-- (calcsTab.input.skill_number), then recalc - the same state a user reaches through the sidebar and the
-- Calcs tab socket-group selector.
-- @spec CAP-06#5, CAP-08#5
function P.set_main(g, active)
	g = tonumber(g)
	local sg = build.skillsTab.socketGroupList[g]
	if not sg then error({ code = "not_found", message = "no socket group " .. tostring(g) }) end
	build.mainSocketGroup = g
	build.calcsTab.input.skill_number = g
	sg.mainActiveSkill = active or 1
	sg.mainActiveSkillCalcs = active or 1
	build.modFlag = true
	build.buildFlag = true
	runCallback("OnFrame")
	return g
end

-- Choose a CAP-10 preset through the ConfigTab dropdown path (input + dropdown selIndex, BuildModList).
-- @spec CAP-10#6.4, CAP-12#6.2
function P.set_preset(name)
	local val = PRESETS[name]
	if not val then error({ code = "bad_preset", message = "unknown preset " .. tostring(name) }) end
	local ct = build.configTab
	ct.configSets[ct.activeConfigSetId].input.enemyIsBoss = val
	if ct.varControls and ct.varControls.enemyIsBoss then ct.varControls.enemyIsBoss:SelByValue(val, "val") end
	ct:BuildModList()
	build.modFlag = true
	build.buildFlag = true
	runCallback("OnFrame")
	return { enemyIsBoss = val }
end

-- Evaluate one main group: MAIN-env offence (named + every scalar), CALCS-env per-type extras, enemy side,
-- the resolved main skill and the Phase 1 player pools under the same state.
-- @spec CAP-08#10.2, CAP-06#10.4, CAP-06#10.5, CAP-08#6.3, CAP-08#6.4
function P.evaluate_group(g, active)
	P.set_main(g, active)
	local env = build.calcsTab.mainEnv
	local out = build.calcsTab.mainOutput
	local cout = build.calcsTab.calcsOutput or {}
	local cenv = build.calcsTab.calcsEnv
	local off, absent = named(out)
	local main = env.player.mainSkill
	local cmain = cenv and cenv.player and cenv.player.mainSkill
	local warnings = obj()
	for _, k in ipairs((function()
		local ks = {}
		for k in pairs(env.itemWarnings or {}) do t_insert(ks, k) end
		t_sort(ks)
		return ks
	end)()) do warnings[k] = plain(env.itemWarnings[k]) end
	return {
		group = g, mainSocketGroup = build.mainSocketGroup, weaponSet = env.weaponSet,
		main_skill = main and P.ser_active_skill(main) or nil,
		calcs_main_skill_id = cmain and cmain.activeEffect.grantedEffect.id or nil,
		offence = off, offence_absent = absent, output = scalars(out), hands = hands(out),
		calcs = calcs_extras(cout), calcs_named = (named(cout)),
		enemy = P.enemy(env), player = P1.player(), itemWarnings = warnings, warnings = P1.warnings(),
	}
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

-- Index of the first socket group whose label equals `label` (labels are set by construct recipes).
-- @spec CAP-06#4.2
function P.group_by_label(label)
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do
		if sg.label == label then return i end
	end
	error({ code = "not_found", message = "no socket group labelled " .. tostring(label) })
end

-- @spec CAP-06#4.2
function P.group_labels()
	local out = {}
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do out[i] = sg.label or "" end
	return out
end

-- Item lines and custom-modifier lines PoB could not fully parse (a fixture must not depend on a silent drop).
-- @spec CAP-12#6.1, CAP-03#11.3
function P.unparsed()
	local rows = {}
	local tab = build.itemsTab
	for _, slot in ipairs(tab.orderedSlots) do
		local item = tab.items[slot.selItemId]
		if item then
			for _, sec in ipairs({ "enchant", "rune", "implicit", "explicit" }) do
				for _, ml in ipairs(item[sec .. "ModLines"] or {}) do
					if ml.extra or #(ml.modList or {}) == 0 then
						t_insert(rows, { slot = slot.slotName, section = sec, line = ml.line, unparsed = ml.extra and tostring(ml.extra) or "no mods" })
					end
				end
			end
		end
	end
	for _, c in ipairs(P1.custom_mods()) do
		if not c.applied then t_insert(rows, { slot = "Custom", section = "config", line = c.line, unparsed = c.unparsed or "not applied" }) end
	end
	return rows
end

-- ---------------------------------------------------------------- construct (Phase 2 recipes)
-- Apply per-gem settings a user makes in the gem slot controls (stat set, stage count, enabled, count).
-- @spec CAP-06#4.2, CAP-06#6.5, CAP-12#6.1
local function apply_gem_settings(sg, settings, log)
	for _, s in ipairs(settings or {}) do
		local gem = sg.gemList[s.gem]
		if not gem then error({ code = "bad_recipe", message = "no gem " .. tostring(s.gem) .. " in group " .. tostring(sg.label) }) end
		local id = gem.skillId or (gem.gemData and gem.gemData.grantedEffectId)
		if s.statSet then
			gem.statSet = { [id] = s.statSet }
			gem.statSetCalcs = { [id] = s.statSet }
		end
		if s.stageCount then gem.skillStageCount = s.stageCount; gem.skillStageCountCalcs = s.stageCount end
		if s.enabled ~= nil then gem.enabled = s.enabled end
		if s.count then gem.count = s.count end
		t_insert(log, { op = "gem_setting", group = sg.label, gem = s.gem, skillId = id, statSet = s.statSet,
			stageCount = s.stageCount, enabled = s.enabled, count = s.count })
	end
end

-- recipe = { base = <phase1_probe recipe>, groups = [ {label, text, includeInFullDPS, enabled, gems = [settings]} ],
--            main = "<label>", steps_after = [phase1-style config/custom_mods steps] } -> { xml, log }
-- The base build (class, tree, items, config) is made by phase1_probe.construct and re-loaded; socket groups are
-- added through SkillsTab:PasteSocketGroup (PoB's own copy/paste text format) and the build is saved with SaveDB.
-- @spec CAP-12#6.1, CAP-06#4.2, CAP-06#6.1
function P.construct(recipe)
	local base = P1.construct(recipe.base)
	core.load({ xml = base.xml, name = "pob2core-phase2" })
	local log = { { op = "base", steps = #base.log } }
	for _, e in ipairs(base.log) do t_insert(log, e) end
	for _, g in ipairs(recipe.groups or {}) do
		build.skillsTab:PasteSocketGroup("Label: " .. g.label .. "\n" .. g.text)
		runCallback("OnFrame")
		-- recalcs may add/remove item-granted default groups, so locate the pasted group by its (unique) label
		local sg
		for _, x in ipairs(build.skillsTab.socketGroupList) do
			if x.label == g.label then
				if sg then error({ code = "bad_recipe", message = "duplicate group label " .. g.label }) end
				sg = x
			end
		end
		if not sg then error({ code = "bad_recipe", message = "paste did not create group " .. g.label }) end
		-- PoB refuses to look up item-granted gems (e.g. Skeletal Warrior) by name, but an imported build carries
		-- their gem id: resolve those the same way so the recipes keep covering them.
		for i, gem in ipairs(sg.gemList) do
			if not gem.gemData and not gem.grantedEffect then
				local id = data.gemForBaseName[gem.nameSpec:lower()]
				if not id then error({ code = "bad_recipe", message = "unknown gem " .. gem.nameSpec .. " in group " .. g.label }) end
				gem.gemId, gem.errMsg = id, nil
				build.skillsTab:ProcessSocketGroup(sg)
				if not sg.gemList[i].gemData then
					error({ code = "bad_recipe", message = "gem " .. gem.nameSpec .. " did not resolve in group " .. g.label })
				end
			end
		end
		if g.includeInFullDPS ~= nil then sg.includeInFullDPS = g.includeInFullDPS end
		if g.enabled ~= nil then sg.enabled = g.enabled end
		apply_gem_settings(sg, g.gems, log)
		local names = {}
		for _, gem in ipairs(sg.gemList) do t_insert(names, { nameSpec = gem.nameSpec, level = gem.level, quality = gem.quality, errMsg = gem.errMsg }) end
		t_insert(log, { op = "group", label = g.label, gems = names })
	end
	local input = build.configTab.configSets[build.configTab.activeConfigSetId].input
	for _, step in ipairs(recipe.steps_after or {}) do
		if step.op == "config" then
			for k, v in pairs(step.input) do input[k] = v end
		else
			error({ code = "bad_recipe", message = "unknown steps_after op " .. tostring(step.op) })
		end
	end
	build.configTab:BuildModList()
	if recipe.main then
		build.mainSocketGroup = P.group_by_label(recipe.main)
		build.calcsTab.input.skill_number = build.mainSocketGroup
	end
	build.modFlag = true
	build.buildFlag = true
	runCallback("OnFrame")
	t_insert(log, { op = "main", group = build.mainSocketGroup, labels = P.group_labels() })
	return { xml = build:SaveDB("pob2core-phase2"), log = log }
end

-- ---------------------------------------------------------------- self-check (no build needed)
-- @spec CAP-12#4, CAP-06#6.3
function P.test_offence_key_list()
	local seen = {}
	for _, k in ipairs(P.OFFENCE_KEYS) do
		if seen[k] then return false, "duplicate offence key " .. k end
		seen[k] = true
	end
	for _, k in ipairs({ "AverageHit", "TotalDPS", "CombinedDPS", "IgniteDPS", "BleedDPS", "PoisonDPS", "HitChance" }) do
		if not seen[k] then return false, "missing offence key " .. k end
	end
	return true
end

return P
