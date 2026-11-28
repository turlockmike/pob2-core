-- pob2core.phase5_probe: Phase 5 deep oracle probe (Full DPS roll-up, player defence EHP / maximum hit taken and
-- breakdown provenance anchors; CAP-08 §6.5-6.7, §10.4, §10.7).
--
-- Reads PoB2's own live objects after a full recalc and returns plain JSON-able tables:
--   * Full DPS (calcs.calcFullDPS) for one or more Full DPS memberships ("saved" | "all" | list of group indices):
--     the build's own mainOutput roll-up (FullDPS, FullDotDPS and the SkillDPS rows in PoB's display order), the
--     raw calcFullDPS totals and rows (roll-up merge order) called directly (best ailment values, impale / decay / DoT sums, culling multiplier),
--     the best-ailment rows with their remembered sources, and every member group's own isolated calcFullDPS run
--     (the per-pass candidates the merge picks the best ignite / bleed / poison from);
--   * player defence estimations (calcs.buildDefenceEstimations): the requested named keys from mainOutput plus every
--     scalar the estimation stage writes, found by diffing a fresh MAIN env performed with and without skipEHP (the
--     values themselves are mainOutput's), and the CAP-10 enemy hit profile (config input / preset placeholder);
--   * breakdown provenance anchors: PoB's ModDB:Tabulate rows per bucket (BASE / INC / MORE / OVERRIDE / FLAG) for the
--     exact queries PoB runs for a stat (pool Life / Spirit / Mana, EnergyShield, hit DPS damage queries with the
--     skill cfg, ignite queries with the skill's igniteCfg, the Infernal Legion ignite on the derived actor), the
--     same query's Sum / More / Override / Flag results, the per-layer MORE products and top contributing sources.
-- Like the Phase 1-4 probes it never re-implements a formula for a reported value: every number is a value PoB2
-- computed or a PoB2 ModDB query result. The `formula` / `recomputed` fields restate PoB's own expressions over its own
-- query results purely as live cross-checks (the LIVE_TESTS below); they are labelled as such.

local core = require("pob2core")
local P1 = require("pob2core.phase1_probe")
local P2 = require("pob2core.phase2_probe")
local P4 = require("pob2core.phase4_probe")

local P = { version = "1.0.0" }

local t_insert, t_sort, t_concat = table.insert, table.sort, table.concat
local m_huge, m_floor, m_abs, m_min, m_max = math.huge, math.floor, math.abs, math.min, math.max
local obj, plain = P1.obj, P1.plain

-- Full DPS roll-up keys (CAP-08 §6.6) mapped from calcFullDPS's return table.
P.FULLDPS_FIELDS = {
	{ "FullDPS", "combinedDPS" }, { "TotalDotDPS", "TotalDotDPS" }, { "CullMultiplier", "cullingMulti" },
	{ "CullingDPS", "cullingDPS" }, { "FullDoTComponentDPS", "dotDPS" }, { "IgniteDPS", "igniteDPS" },
	{ "BleedDPS", "bleedDPS" }, { "PoisonDPS", "poisonDPS" }, { "BurningGroundDPS", "burningGroundDPS" },
	{ "CausticGroundDPS", "causticGroundDPS" }, { "CorruptingBloodDPS", "corruptingBloodDPS" },
	{ "ImpaleDPS", "impaleDPS" }, { "DecayDPS", "decayDPS" },
}
-- calcFullDPS merge modes (Calcs.lua mergeStatsSpec): best-of ailments with the source row name they emit.
P.BEST_OF = {
	{ "IgniteDPS", "igniteDPS", "Best Ignite DPS" }, { "BleedDPS", "bleedDPS", "Best Bleed DPS" },
	{ "PoisonDPS", "poisonDPS", "Best Poison DPS" }, { "BurningGroundDPS", "burningGroundDPS", "Best Burning Ground DPS" },
	{ "CausticGroundDPS", "causticGroundDPS", "Best Caustic Ground DPS" },
	{ "CorruptingBloodDPS", "corruptingBloodDPS", "Best Corr. Blood DPS" },
}
P.ADDED = { { "ImpaleDPS", "impaleDPS", "Full Impale DPS" }, { "DecayDPS", "decayDPS", "Full Decay DPS" },
	{ "FullDoTComponentDPS", "dotDPS", "Full DoT DPS" } }
P.ROLLUP_ROWS = { ["Best Ignite DPS"] = true, ["Best Bleed DPS"] = true, ["Best Poison DPS"] = true,
	["Best Burning Ground DPS"] = true, ["Best Caustic Ground DPS"] = true, ["Best Corr. Blood DPS"] = true,
	["Full Impale DPS"] = true, ["Full Decay DPS"] = true, ["Full DoT DPS"] = true, ["Full Culling DPS"] = true }

-- Requested player defence keys (CAP-08 §6.5, §10.4); a key PoB2 does not produce is listed under absent.
P.DEFENCE_KEYS = {
	"TotalEHP", "TotalNumberOfHits", "NumberOfDamagingHits", "NumberOfMitigatedDamagingHits", "EHPSurvivalTime",
	"PhysicalMaximumHitTaken", "FireMaximumHitTaken", "ColdMaximumHitTaken", "LightningMaximumHitTaken",
	"ChaosMaximumHitTaken", "SecondMinimalMaximumHitTaken",
	"PhysicalTotalHitPool", "FireTotalHitPool", "ColdTotalHitPool", "LightningTotalHitPool", "ChaosTotalHitPool",
	"PhysicalTakenHit", "FireTakenHit", "ColdTakenHit", "LightningTakenHit", "ChaosTakenHit",
	"PhysicalDamageReduction", "FireDamageReduction", "ColdDamageReduction", "LightningDamageReduction",
	"ChaosDamageReduction", "PhysicalResist", "FireResist", "ColdResist", "LightningResist", "ChaosResist",
	"FireResistTotal", "ColdResistTotal", "LightningResistTotal", "ChaosResistTotal",
	"Life", "LifeUnreserved", "LifeRecoverable", "EnergyShield", "Mana", "ManaUnreserved", "Ward",
	"Armour", "Evasion", "MeleeEvadeChance", "ProjectileEvadeChance", "SpellEvadeChance", "MeleeNotHitChance",
	"ProjectileNotHitChance", "SpellNotHitChance", "AverageNotHitChance", "AverageEvadeChance",
	"BlockChance", "SpellBlockChance", "EffectiveAverageBlockChance", "BlockEffect", "DeflectChance", "DeflectEffect",
	"EnemyCritChance", "EnemyCritEffect", "AverageDamageTaken", "totalEnemyDamage", "totalEnemyDamageIn",
	"totalTakenDamage", "totalTakenHit", "enemySkillTime", "ConfiguredDamageChance", "ConfiguredNotHitChance",
	"ConfiguredEvadeChance", "MovementSpeedMod", "ActionSpeedMod", "EffectiveMovementSpeedMod",
	"TotalSpectreLife", "TotalCompanionLife", "SpectreAllyDamageMitigation", "CompanionAllyDamageMitigation",
	"sharedMindOverMatter", "sharedMoMHitPool", "ChaosInoculation", "LifeHitPool",
}
P.DAMAGE_TYPES = { "Physical", "Lightning", "Cold", "Fire", "Chaos" }
P.ELEMENTAL = { Lightning = true, Cold = true, Fire = true }
-- CAP-10 §6.4 enemy hit profile inputs read by buildDefenceEstimations (config input, else preset placeholder).
P.ENEMY_PROFILE_KEYS = { "enemyIsBoss", "enemyLevel", "enemyDamageType", "enemySpeed", "enemyCritChance",
	"enemyCritDamage", "enemyPhysicalDamage", "enemyLightningDamage", "enemyColdDamage", "enemyFireDamage",
	"enemyChaosDamage", "enemyPhysicalOverwhelm", "enemyLightningPen", "enemyColdPen", "enemyFirePen", "enemyChaosPen" }
P.BUCKETS = { "BASE", "INC", "MORE", "OVERRIDE", "FLAG" }
P.TOP_SOURCES = 12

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

-- Named keys of one output table plus the requested keys PoB did not produce.
-- @spec CAP-08#6.5, CAP-08#10.4
local function named(out, keys)
	local o, absent = obj(), {}
	for _, k in ipairs(keys) do
		local v = out and out[k]
		if scalar(v) then o[k] = v else t_insert(absent, k) end
	end
	return o, absent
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

-- socket group -> 1-based index; Full DPS member list in socket-group order.
-- @spec CAP-08#6.6
local function members()
	local fd = {}
	for i, s in ipairs(build.skillsTab.socketGroupList) do if s.includeInFullDPS then t_insert(fd, i) end end
	return fd
end

-- @spec CAP-08#6.6, CAP-12#6.3
local function recalc()
	build.modFlag = true
	build.buildFlag = true
	runCallback("OnFrame")
end

-- Set Full DPS membership: "saved" keeps the build's flags, "all" flags every group, a list flags exactly those groups.
-- Returns the previous flags so the caller restores them.
-- @spec CAP-08#6.6, CAP-12#6.3
local function set_members(mode)
	local saved = {}
	local want
	if type(mode) == "table" then
		want = {}
		for _, i in ipairs(mode) do want[tonumber(i)] = true end
	elseif mode ~= "saved" and mode ~= "all" then
		error({ code = "bad_fulldps", message = "unknown Full DPS mode " .. tostring(mode) })
	end
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do
		saved[i] = sg.includeInFullDPS
		if mode == "all" then sg.includeInFullDPS = true
		elseif want then sg.includeInFullDPS = want[i] or false end
	end
	return saved
end

-- @spec CAP-08#6.6
local function restore_members(saved)
	for i, sg in ipairs(build.skillsTab.socketGroupList or {}) do sg.includeInFullDPS = saved[i] end
end

-- ---------------------------------------------------------------- Full DPS (CAP-08 §6.6)
-- One SkillDPS row as PoB stored it (`skills`: mainOutput display order; `rollup_skills`: calcFullDPS merge order).
-- @spec CAP-08#6.6, CAP-08#4
local function ser_skill_rows(list)
	local rows = {}
	for i, r in ipairs(type(list) == "table" and list or {}) do
		rows[i] = { name = r.name, dps = r.dps, count = r.count, skillPart = r.skillPart, source = r.source,
			trigger = r.trigger and tostring(r.trigger) or nil, rollup = P.ROLLUP_ROWS[r.name] or false }
	end
	return rows
end

-- calcs.calcFullDPS called directly (the CALCULATOR pass buildOutput runs), every scalar of its return table.
-- @spec CAP-08#6.6
local function direct_fulldps()
	local C = build.calcsTab.calcs
	local r = C.calcFullDPS(build, "CALCULATOR", {}, nil)
	local raw = obj()
	for _, f in ipairs(P.FULLDPS_FIELDS) do raw[f[1]] = r[f[2]] or 0 end
	return raw, ser_skill_rows(r.skills)
end

-- Row multiset in canonical order: mainOutput.SkillDPS is display-sorted in place (Build.lua sorts it by dps x count,
-- descending) while calcFullDPS returns roll-up insertion order, so the two are compared as multisets.
-- @spec CAP-08#6.6, CAP-12#4
local function sorted_canon(rows)
	local ks = {}
	for i, r in ipairs(rows) do ks[i] = canon(r) end
	t_sort(ks)
	return ks
end

-- Best-ailment rows (name -> {dps, source}) read from a SkillDPS row list.
-- @spec CAP-08#6.6
local function best_rows(rows)
	local o = obj()
	for _, b in ipairs(P.BEST_OF) do
		for _, r in ipairs(rows) do
			if r.name == b[3] then o[b[1]] = { dps = r.dps, source = r.source } end
		end
	end
	return o
end

-- Full DPS for one membership: mainOutput roll-up + direct calcFullDPS + every member's isolated run.
-- @spec CAP-08#6.6, CAP-08#7, CAP-08#10.4
function P.fulldps(mode)
	local saved = set_members(mode)
	local ok, res = pcall(function()
		recalc()
		local out = build.calcsTab.mainOutput
		local fd = members()
		local rows = ser_skill_rows(out.SkillDPS)
		local raw, drows = direct_fulldps()
		local per = {}
		for _, g in ipairs(fd) do
			local inner = set_members({ g })
			local ok2, graw, grows = pcall(direct_fulldps)
			restore_members(inner)
			if not ok2 then error(graw, 0) end
			t_insert(per, { group = g, label = build.skillsTab.socketGroupList[g].label or "", summary = graw,
				best = best_rows(grows), skills = grows })
		end
		return {
			mode = type(mode) == "table" and "list" or mode, requested = type(mode) == "table" and mode or nil,
			groups = fd, FullDPS = out.FullDPS, FullDotDPS = out.FullDotDPS, skills = rows, summary = raw,
			best = best_rows(rows), rollup_skills = drows, direct_skills_match = canon(sorted_canon(drows)) == canon(sorted_canon(rows)),
			per_group = per,
		}
	end)
	restore_members(saved)
	recalc()
	if not ok then error(res, 0) end
	return res
end

-- ---------------------------------------------------------------- defence EHP (CAP-08 §6.5)
-- Scalar keys buildDefenceEstimations writes: present (or different) after perform(env) but not perform(env, true).
-- @spec CAP-08#6.5, CAP-08#10.4
local function estimation_keys()
	local C = build.calcsTab.calcs
	local skipEnv = C.initEnv(build, "MAIN")
	C.perform(skipEnv, true)
	local fullEnv = C.initEnv(build, "MAIN")
	C.perform(fullEnv)
	local a, b = skipEnv.player.output, fullEnv.player.output
	local keys = {}
	for _, k in ipairs(sorted_keys(b)) do
		local v = b[k]
		if type(k) == "string" and scalar(v) and a[k] ~= v then t_insert(keys, k) end
	end
	return keys, b
end

-- @spec CAP-10#6.4, CAP-08#6.5
local function enemy_profile()
	local ct = build.configTab
	local input = ct.configSets[ct.activeConfigSetId].input
	local o = obj()
	for _, k in ipairs(P.ENEMY_PROFILE_KEYS) do
		o[k] = { input = plain(input[k]), placeholder = plain(ct.placeholder and ct.placeholder[k]) }
	end
	return o
end

-- Player defence estimations from mainOutput (named + every estimation-stage scalar) and the enemy hit profile.
-- @spec CAP-08#6.5, CAP-08#10.4, CAP-08#8
function P.defence()
	local out = build.calcsTab.mainOutput
	local n, absent = named(out, P.DEFENCE_KEYS)
	local keys, twin = estimation_keys()
	local est, twin_diff = obj(), {}
	for _, k in ipairs(keys) do
		est[k] = out[k]
		if out[k] ~= twin[k] then t_insert(twin_diff, k) end
	end
	local mh = obj()
	for _, t in ipairs(P.DAMAGE_TYPES) do mh[t] = out[t .. "MaximumHitTaken"] end
	return {
		named = n, absent = absent, estimation_keys = keys, estimation = est, twin_mismatch = twin_diff,
		maximum_hit = mh, enemy = enemy_profile(), damageCategory = build.configTab.input.enemyDamageType or "Average",
		ehpMisc = { ehpCalcMaxIterationsToCalc = data.misc.ehpCalcMaxIterationsToCalc, ehpCalcSpeedUp = data.misc.ehpCalcSpeedUp,
			ehpCalcMaxDamage = data.misc.ehpCalcMaxDamage, maxHitSmoothingPasses = data.misc.maxHitSmoothingPasses },
	}
end

-- ---------------------------------------------------------------- breakdown provenance (CAP-08 §6.7, §10.7)
-- One tabulated row: the mod, its evaluated value, and the DB layer (0 = queried store, 1 = its parent, ...).
-- @spec CAP-08#6.7, CAP-03#5, CAP-03#11.2
local function ser_row(t, layer)
	local mod = t.mod
	local tags = {}
	for i = 1, #mod do tags[i] = plain(mod[i]) end
	return { name = mod.name, type = mod.type, value = plain(t.value), source = mod.source and tostring(mod.source) or nil,
		flags = mod.flags or 0, keywordFlags = mod.keywordFlags or 0, layer = layer, tags = tags }
end

-- Layer index of every mod object reachable from a store (ModDB mods[name] lists or ModList arrays + parents).
-- @spec CAP-03#5
local function layer_index(db, names)
	local idx, layer, d = {}, 0, db
	while d do
		if d.mods then
			for _, nm in ipairs(names) do
				for _, mod in ipairs(d.mods[nm] or {}) do if idx[mod] == nil then idx[mod] = layer end end
			end
		else
			for _, mod in ipairs(d) do if idx[mod] == nil then idx[mod] = layer end end
		end
		layer = layer + 1
		d = d.parent
	end
	return idx, layer
end

-- @spec CAP-12#4, CAP-08#6.7
local function row_sort(rows)
	local keyed = {}
	for i, r in ipairs(rows) do
		keyed[i] = { k = t_concat({ tostring(r.name), tostring(r.source), canon(r.value), tostring(r.flags),
			tostring(r.keywordFlags), tostring(r.layer), canon(r.tags) }, "\1"), r = r }
	end
	t_sort(keyed, function(a, b) return a.k < b.k end)
	local out = {}
	for i, x in ipairs(keyed) do out[i] = x.r end
	return out
end

-- Top contributing sources of one bucket (value summed per source label) and per source kind (prefix before ':').
-- @spec CAP-08#6.7, CAP-08#10.7
local function top_sources(rows)
	local by, kinds = {}, {}
	for _, r in ipairs(rows) do
		if finite(r.value) then
			local s = r.source or "?"
			by[s] = by[s] or { source = s, value = 0, count = 0 }
			by[s].value = by[s].value + r.value
			by[s].count = by[s].count + 1
			local kind = s:match("^[^:]+") or s
			kinds[kind] = (kinds[kind] or 0) + r.value
		end
	end
	local list = {}
	for _, s in ipairs(sorted_keys(by)) do t_insert(list, by[s]) end
	t_sort(list, function(a, b)
		if m_abs(a.value) ~= m_abs(b.value) then return m_abs(a.value) > m_abs(b.value) end
		return a.source < b.source
	end)
	local top = {}
	for i = 1, m_min(#list, P.TOP_SOURCES) do top[i] = list[i] end
	local ko = obj()
	for _, k in ipairs(sorted_keys(kinds)) do ko[k] = kinds[k] end
	return top, ko, #list
end

-- One query (names + cfg) on one store: Tabulate rows per bucket, PoB's own Sum/More/Override/Flag, the row sums and
-- the MORE product recomputed per layer with PoB's rounding (round(x, 2) per layer, or the highPrecisionMods floor).
-- @spec CAP-08#6.7, CAP-08#10.7, CAP-03#5, CAP-03#11.2
local function query(db, cfg, label, names)
	local u = table.unpack or unpack
	local idx, nlayers = layer_index(db, names)
	local q = { label = label, names = names, cfg = cfg and { flags = cfg.flags or 0, keywordFlags = cfg.keywordFlags or 0,
		skillName = cfg.skillName, source = cfg.source } or nil, rows = obj(), row_sums = obj(), top_sources = obj(),
		source_kinds = obj(), source_count = obj() }
	local prod, prec = {}, {}
	for l = 0, nlayers - 1 do prod[l] = 1 end
	for _, bucket in ipairs(P.BUCKETS) do
		local tab = db:Tabulate(bucket, cfg, u(names))
		local rows, sum = {}, 0
		for _, t in ipairs(tab) do
			local layer = idx[t.mod] or -1
			t_insert(rows, ser_row(t, layer))
			if (bucket == "BASE" or bucket == "INC") and finite(t.value) then sum = sum + t.value end
			if bucket == "MORE" and finite(t.value) then
				prod[layer] = (prod[layer] or 1) * (1 + t.value / 100)
				local hp = data.highPrecisionMods[t.mod.name] and data.highPrecisionMods[t.mod.name][t.mod.type]
				if hp then prec[layer] = m_max(prec[layer] or hp, hp) end
			end
		end
		q.rows[bucket] = row_sort(rows)
		if bucket == "BASE" or bucket == "INC" then q.row_sums[bucket] = sum end
		q.top_sources[bucket], q.source_kinds[bucket], q.source_count[bucket] = top_sources(rows)
	end
	local more = 1
	for l = 0, nlayers - 1 do
		if prec[l] then
			local power = 10 ^ prec[l]
			more = m_floor(more * prod[l] * power) / power
		else
			more = more * round(prod[l] or 1, 2)
		end
	end
	q.row_sums.MORE = more
	q.sums = { BASE = db:Sum("BASE", cfg, u(names)), INC = db:Sum("INC", cfg, u(names)), MORE = db:More(cfg, u(names)),
		OVERRIDE = plain(db:Override(cfg, u(names))), FLAG = db:Flag(cfg, u(names)) and true or false }
	q.layers = nlayers
	return q
end

-- Query sets per anchor kind (the queries PoB itself runs for that output; CalcDefence doActorLifeManaSpirit,
-- CalcOffence damage / ailment sections).
-- @spec CAP-08#6.7, CAP-08#10.7
local function pool_queries(stat)
	return { { stat, { stat } }, { "Extra" .. stat, { "Extra" .. stat } }, { stat .. "Total", { stat .. "Total" } },
		{ stat .. "Convert", { stat .. "ConvertToEnergyShield", stat .. "ConvertToArmour", stat .. "ConvertToEvasion" } } }
end

-- @spec CAP-08#6.7, CAP-08#6.3
local function hit_queries()
	local qs = {}
	for _, t in ipairs(P.DAMAGE_TYPES) do
		t_insert(qs, { t .. "Damage", P.ELEMENTAL[t] and { "Damage", t .. "Damage", "ElementalDamage" } or { "Damage", t .. "Damage" } })
	end
	for _, s in ipairs({ "Speed", "CritChance", "CritMultiplier", "DPS" }) do t_insert(qs, { s, { s } }) end
	return qs
end

-- @spec CAP-08#6.7, CAP-08#6.4
local IGNITE_QUERIES = { { "IgniteDamage", { "Damage", "FireDamage", "ElementalDamage" } },
	{ "AilmentMagnitude", { "AilmentMagnitude" } }, { "AilmentEffect", { "AilmentEffect" } } }
local ENEMY_IGNITE_TAKEN = { "DamageTaken", "DamageTakenOverTime", "FireDamageTaken", "FireDamageTakenOverTime",
	"ElementalDamageTaken" }

-- @spec CAP-08#6.7
local function run_queries(db, cfg, list)
	local o = {}
	for _, q in ipairs(list) do t_insert(o, query(db, cfg, q[1], q[2])) end
	return o
end

-- Pool formula of CalcDefence doActorLifeManaSpirit restated over PoB's own query results (cross-check only).
-- @spec CAP-08#6.2, CAP-08#10.7
local function pool_formula(qs)
	local base, extra, total = qs[1].sums.BASE, qs[2].sums.BASE, qs[3].sums.BASE
	local inc, more = qs[1].sums.INC, qs[1].sums.MORE
	local conv = m_min(qs[4].sums.BASE, 100)
	local override = qs[1].sums.OVERRIDE
	return { base = base, extra = extra, total = total, inc = inc, more = more, conv = conv, override = override,
		value = override or m_max(round((base * (1 - conv / 100) + extra) * (1 + inc / 100) * more + total), 1) }
end

-- The Infernal Legion derived actor of the current main skill (fresh MAIN env; Calcs.lua calcFullDPS steps).
-- @spec CAP-07#6.5, CAP-08#6.6
local function il_actor()
	local C = build.calcsTab.calcs
	local env = C.initEnv(build, "MAIN")
	C.perform(env)
	local m = env.minion
	if not m then return nil end
	for _, s in ipairs(m.activeSkillList or {}) do
		local ge = s.activeEffect and s.activeEffect.grantedEffect
		if ge and ge.id == "InfernalLegion" and s ~= m.mainSkill then
			local name = C.getActiveSkillDisplayName(env.player.mainSkill) .. " (Infernal Legion)"
			m.mainSkill = s
			C.offence(env, m, s)
			return env, m, s, name
		end
	end
	return nil
end

-- One provenance anchor: spec = { id, kind = pool|energy_shield|hit_dps|ignite_dps|il_ignite_dps, stat, group }.
-- The group (when given) becomes the main skill first; the previous main group is restored by the caller.
-- @spec CAP-08#6.7, CAP-08#10.7, CAP-08#4
function P.breakdown(spec)
	if spec.group then P2.set_main(spec.group) end
	local env = build.calcsTab.mainEnv
	local out = build.calcsTab.mainOutput
	local kind = spec.kind
	local r = { id = spec.id, kind = kind, stat = spec.stat, group = spec.group, mainSocketGroup = build.mainSocketGroup }
	if kind == "pool" then
		r.queries = run_queries(env.player.modDB, nil, pool_queries(spec.stat))
		r.output = out[spec.stat]
		r.formula = pool_formula(r.queries)
	elseif kind == "energy_shield" then
		r.queries = run_queries(env.player.modDB, nil, { { "EnergyShield", { "EnergyShield" } }, { "Defences", { "Defences" } } })
		r.output = out.EnergyShield
		r.outputs = (named(out, { "EnergyShield", "EnergyShieldRecharge", "EnergyShieldRegenRecovery", "MaximumEnergyShield" }))
	elseif kind == "hit_dps" then
		local skill = env.player.mainSkill
		r.skill = skill.activeEffect.grantedEffect.id
		r.queries = run_queries(skill.skillModList, skill.skillCfg, hit_queries())
		r.output = out[spec.stat]
		r.outputs = (named(out, { "TotalDPS", "CombinedDPS", "AverageHit", "AverageDamage", "Speed", "CritChance",
			"CritMultiplier", "HitChance", "TotalDotDPS", "WithDotDPS", "IgniteDPS" }))
	elseif kind == "ignite_dps" then
		local skill = env.player.mainSkill
		r.skill = skill.activeEffect.grantedEffect.id
		local cfg = skill.igniteCfg or skill.skillCfg
		r.cfg_source = skill.igniteCfg and "igniteCfg" or "skillCfg"
		r.queries = run_queries(skill.skillModList, cfg, IGNITE_QUERIES)
		t_insert(r.queries, query(env.enemyDB, cfg, "EnemyFireDotTaken", ENEMY_IGNITE_TAKEN))
		r.output = out.IgniteDPS
		r.outputs = (named(out, { "IgniteDPS", "IgniteDamage", "IgniteChance", "IgniteDuration", "IgniteEffMult",
			"IgniteStacksMax", "CombinedDPS" }))
	elseif kind == "il_ignite_dps" then
		local ienv, m, s, name = il_actor()
		if not ienv then error({ code = "bad_anchor", message = "group " .. tostring(spec.group) .. " has no Infernal Legion actor" }) end
		r.skill, r.actor = s.activeEffect.grantedEffect.id, name
		local cfg = s.igniteCfg or s.skillCfg
		r.cfg_source = s.igniteCfg and "igniteCfg" or "skillCfg"
		r.queries = run_queries(s.skillModList, cfg, IGNITE_QUERIES)
		t_insert(r.queries, query(ienv.enemyDB, cfg, "EnemyFireDotTaken", ENEMY_IGNITE_TAKEN))
		r.output = m.output.IgniteDPS
		r.outputs = (named(m.output, { "IgniteDPS", "IgniteDamage", "IgniteChance", "IgniteDuration", "IgniteEffMult",
			"IgniteStacksMax" }))
	else
		error({ code = "bad_anchor", message = "unknown breakdown kind " .. tostring(kind) })
	end
	local lines = {}
	local cenv = build.calcsTab.calcsEnv
	local bd = kind == "il_ignite_dps" and nil or (cenv and cenv.player and cenv.player.breakdown and cenv.player.breakdown[spec.stat])
	for _, l in ipairs(type(bd) == "table" and bd or {}) do if type(l) == "string" then t_insert(lines, l) end end
	r.calcs_breakdown_lines = lines
	return r
end

-- ---------------------------------------------------------------- evaluation
-- opts: { main = g?, fulldps = [ {id, mode} ], breakdowns = [spec], defence = bool }
--   -> { main, labels, weaponSet, saved_fulldps, defence, fulldps = {[id] = ...}, breakdowns = {[id] = ...}, invariants }
-- @spec CAP-08#10.4, CAP-08#10.7, CAP-12#6.3
function P.evaluate(opts)
	local main = tonumber(opts.main) or build.mainSocketGroup
	P2.set_main(main)
	local env = build.calcsTab.mainEnv
	local e = { main = main, mainSocketGroup = build.mainSocketGroup, weaponSet = env.weaponSet,
		labels = P2.group_labels(), saved_fulldps = members(), fulldps = obj(), breakdowns = obj() }
	if opts.defence ~= false then e.defence = P.defence() end
	for _, f in ipairs(opts.fulldps or {}) do e.fulldps[f.id] = P.fulldps(f.mode) end
	for _, b in ipairs(opts.breakdowns or {}) do
		e.breakdowns[b.id] = P.breakdown(b)
		P2.set_main(main)
	end
	e.warnings = P1.warnings()
	e.invariants = P.run_invariants(e)
	return e
end

-- Phase 5 builds reuse the Phase 4 recipe interpreter (Phase 2 socket groups + minion main-skill selection).
-- @spec CAP-12#6.1
function P.construct(recipe)
	return P4.construct(recipe)
end

-- ---------------------------------------------------------------- live invariants (every captured evaluation)
-- @spec CAP-12#4
local function rel_close(a, b, tol)
	if a == b then return true end
	return m_abs(a - b) <= tol * m_max(m_abs(a), m_abs(b), 1)
end

-- The build's own roll-up (buildOutput) equals calcFullDPS called directly, bit for bit and row for row (as row
-- multisets: the sidebar re-sorts mainOutput.SkillDPS), and
-- FullDotDPS is calcFullDPS's TotalDotDPS.
-- @spec CAP-08#6.6, CAP-08#10.6
function P.test_fulldps_direct_invariants(e)
	for _, id in ipairs(sorted_keys(e.fulldps)) do
		local f = e.fulldps[id]
		if f.FullDPS ~= f.summary.FullDPS then return false, id .. ": mainOutput FullDPS != calcFullDPS combinedDPS" end
		if f.FullDotDPS ~= f.summary.TotalDotDPS then return false, id .. ": FullDotDPS != calcFullDPS TotalDotDPS" end
		if not f.direct_skills_match then return false, id .. ": SkillDPS rows differ from calcFullDPS rows (as multisets)" end
	end
	return true
end

-- Best-of ailments: the roll-up's ignite / bleed / poison / ground values are the MAX over the member groups' own
-- runs (never the sum) with that group's source; impale, decay and DoT add; TotalDotDPS = min(sum, DotDpsCap);
-- FullDPS = (hit rows x count + impale + TotalDotDPS) x culling multiplier.
-- @spec CAP-08#6.6, CAP-08#7, CAP-08#10.4
function P.test_fulldps_best_of_invariants(e)
	for _, id in ipairs(sorted_keys(e.fulldps)) do
		local f = e.fulldps[id]
		local s = f.summary
		for _, b in ipairs(P.BEST_OF) do
			local best, src = 0, nil
			for _, pg in ipairs(f.per_group) do
				local v = pg.summary[b[1]]
				if v > best then best, src = v, pg.best[b[1]] and pg.best[b[1]].source end
			end
			if s[b[1]] ~= best then return false, id .. ": " .. b[1] .. " " .. s[b[1]] .. " != best member " .. best end
			if best > 0 and (not f.best[b[1]] or f.best[b[1]].source ~= src) then return false, id .. ": " .. b[1] .. " source" end
		end
		for _, a in ipairs(P.ADDED) do
			local sum = 0
			for _, pg in ipairs(f.per_group) do sum = sum + pg.summary[a[1]] end
			if not rel_close(s[a[1]], sum, 1e-12) then return false, id .. ": " .. a[1] .. " != member sum" end
		end
		local dot = 0
		for _, b in ipairs(P.BEST_OF) do dot = dot + s[b[1]] end
		dot = m_min(dot + s.DecayDPS + s.FullDoTComponentDPS, data.misc.DotDpsCap)
		if not rel_close(s.TotalDotDPS, dot, 1e-12) then return false, id .. ": TotalDotDPS != min(best + decay + dot, cap)" end
		local hits = 0
		for _, r in ipairs(f.skills) do if not r.rollup then hits = hits + r.dps * r.count end end
		local combined = hits + s.ImpaleDPS + s.TotalDotDPS
		if s.CullMultiplier > 0 then combined = combined + combined * (s.CullMultiplier - 1) end
		if not rel_close(s.FullDPS, combined, 1e-12) then return false, id .. ": FullDPS != rows + impale + dot, culled" end
	end
	return true
end

-- Defence estimations: the twin env reproduces every estimation value, TotalEHP = hits x damage in, the second minimal
-- maximum hit is not below the minimal one, and every requested max-hit / EHP key exists and is finite.
-- @spec CAP-08#6.5, CAP-08#10.4, CAP-08#8
function P.test_ehp_invariants(e)
	local d = e.defence
	if not d then return true end
	if #d.twin_mismatch > 0 then return false, "twin env differs on " .. t_concat(d.twin_mismatch, ",", 1, m_min(5, #d.twin_mismatch)) end
	if #d.estimation_keys == 0 then return false, "buildDefenceEstimations wrote no scalar" end
	local n = d.named
	-- Chaos Inoculation makes the player immune to chaos: PoB's max-hit loop finds no finite pool (partMin == huge)
	-- and stores ChaosMaximumHitTaken = math.huge, which serializes as absent. Exactly that case is allowed.
	local ci = n.ChaosInoculation == true
	for _, k in ipairs({ "TotalEHP", "PhysicalMaximumHitTaken", "FireMaximumHitTaken", "ColdMaximumHitTaken",
			"LightningMaximumHitTaken", "ChaosMaximumHitTaken", "TotalNumberOfHits", "totalEnemyDamageIn" }) do
		if k == "ChaosMaximumHitTaken" and ci then
			if d.maximum_hit.Chaos ~= m_huge then return false, "CI but ChaosMaximumHitTaken is not math.huge" end
		elseif not finite(n[k]) then return false, "missing " .. k end
	end
	if n.TotalEHP ~= n.TotalNumberOfHits * n.totalEnemyDamageIn then return false, "TotalEHP != TotalNumberOfHits x totalEnemyDamageIn" end
	local lo = m_huge
	for _, t in ipairs(P.DAMAGE_TYPES) do lo = m_min(lo, d.maximum_hit[t]) end
	if n.SecondMinimalMaximumHitTaken and n.SecondMinimalMaximumHitTaken < lo then return false, "second minimal max hit below minimal" end
	return true
end

-- Breakdown buckets: BASE / INC rows sum to PoB's Sum, MORE rows multiply (per layer, PoB rounding) to PoB's More,
-- and pool anchors' formula over the query results reproduces the output.
-- @spec CAP-08#6.7, CAP-08#10.7, CAP-03#5
function P.test_breakdown_invariants(e)
	for _, id in ipairs(sorted_keys(e.breakdowns)) do
		local b = e.breakdowns[id]
		for _, q in ipairs(b.queries) do
			if q.row_sums.BASE ~= q.sums.BASE then return false, id .. "/" .. q.label .. ": BASE rows != Sum" end
			if q.row_sums.INC ~= q.sums.INC then return false, id .. "/" .. q.label .. ": INC rows != Sum" end
			if q.row_sums.MORE ~= q.sums.MORE then return false, id .. "/" .. q.label .. ": MORE rows != More" end
			if q.sums.FLAG ~= (#q.rows.FLAG > 0) then return false, id .. "/" .. q.label .. ": FLAG rows != Flag" end
		end
		if b.formula and b.stat == "Life" and b.formula.value ~= b.output then
			return false, id .. ": pool formula " .. tostring(b.formula.value) .. " != output " .. tostring(b.output)
		end
	end
	return true
end

P.LIVE_TESTS = { "test_fulldps_direct_invariants", "test_fulldps_best_of_invariants", "test_ehp_invariants",
	"test_breakdown_invariants" }

-- @spec CAP-12#16.1, CAP-08#10.4
function P.run_invariants(e)
	local o = obj()
	for _, name in ipairs(P.LIVE_TESTS) do
		local ok, res, msg = pcall(P[name], e)
		if not ok then o[name] = { ok = false, message = tostring(type(res) == "table" and res.message or res) }
		else o[name] = { ok = res and true or false, message = msg } end
	end
	return o
end

-- ---------------------------------------------------------------- self-check (no build needed)
-- @spec CAP-12#4, CAP-08#6.6
function P.test_phase5_key_list()
	for _, list in ipairs({ P.DEFENCE_KEYS, P.ENEMY_PROFILE_KEYS, P.BUCKETS }) do
		local seen = {}
		for _, k in ipairs(list) do
			if seen[k] then return false, "duplicate key " .. k end
			seen[k] = true
		end
	end
	local rows = {}
	for _, b in ipairs(P.BEST_OF) do rows[b[3]] = true end
	for _, a in ipairs(P.ADDED) do rows[a[3]] = true end
	rows["Full Culling DPS"] = true
	for k in pairs(P.ROLLUP_ROWS) do if not rows[k] then return false, "roll-up row without merge rule " .. k end end
	for k in pairs(rows) do if not P.ROLLUP_ROWS[k] then return false, "merge rule without roll-up row " .. k end end
	return true
end

return P
