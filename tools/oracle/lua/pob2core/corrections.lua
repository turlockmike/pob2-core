-- Corrections to upstream PathOfBuilding-PoE2 that the oracle applies while PoB loads.
--
-- Each entry fixes ONE place where the pinned upstream release is known to disagree with the PoE2 1.0
-- client or the official patch notes, so the values downstream of it can still be compared with PoB's
-- own arithmetic. The checkout itself is never modified. Rules for an entry:
--   * `evidence` says why upstream is wrong. "Ours differs" is not evidence.
--   * `find` must occur exactly once in `file`; anything else stops the oracle. When upstream fixes the
--     problem the entry therefore fails loudly and must be deleted.
--   * `confidence = "estimate"` marks values that the client data does not contain.
-- The IDs are recorded in every snapshot header (`oracle.corrections`) and in docs/divergences.json.

local M = {}

M.list = {
	{
		id = "minion_hidden_level_scaling",
		file = "Modules/CalcActiveSkill.lua",
		confidence = "confirmed",
		evidence = "1.0.0 patch notes: the Raised Monster / Tamed Beast level scaling sets only their base Physical Attack Damage; it had been applied to all of their damage. The gems now carry the remaining 25% as active_skill_hidden_minion_damage_+%_final (1.0.1 client, SummonSpectrePlayer and SummonBeastPlayer).",
		find = "local damageTable = (monsterDamage or minion.minionData.hostile) and env.data.monsterDamageTable or env.data.monsterAllyDamageTable",
		replace = "local damageTable = minion.minionData.hostile and env.data.monsterDamageTable or env.data.monsterAllyDamageTable",
	},
	{
		id = "minion_hidden_level_scaling",
		file = "Modules/CalcActiveSkill.lua",
		confidence = "confirmed",
		evidence = "See above.",
		find = "minion.hiddenDamageFixup = monsterDamage and (",
		replace = "minion.hiddenDamageFixup = false and (",
	},
	{
		id = "minion_hidden_damage_stat",
		file = "Data/SkillStatMap.lua",
		confidence = "confirmed",
		evidence = "Client constant stat active_skill_hidden_minion_damage_+%_final (25) has no upstream mapping.",
		find = "return {",
		replace = 'return {\n["active_skill_hidden_minion_damage_+%_final"] = { mod("MinionModifier", "LIST", { mod = mod("Damage", "MORE", nil) }) },',
	},
	{
		id = "socketed_jewel_effect_wording",
		file = "Modules/ModParser.lua",
		confidence = "confirmed",
		evidence = "1.0 reworded Crystalline Phylactery to '100% increased Effect of bonuses gained from Socketed Jewel'; upstream leaves the line unparsed and drops the bonus.",
		find = '["effect of socketed jewels"] = "SocketedJewelEffect",',
		replace = '["effect of socketed jewels"] = "SocketedJewelEffect",\n\t["effect of bonuses gained from socketed jewel"] = "SocketedJewelEffect",',
	},
	{
		id = "socketed_jewel_effect_wording",
		file = "Data/ModCache.lua",
		confidence = "confirmed",
		evidence = "The cached failed parse of the same line.",
		find = 'c["100% increased Effect of bonuses gained from Socketed Jewel"]={{[1]={flags=0,keywordFlags=0,name="LocalEffect",type="INC",value=100}},"  of bonuses gained from Socketed Jewel "}',
		replace = 'c["100% increased Effect of bonuses gained from Socketed Jewel"]=nil',
	},
	{
		id = "fully_broken_armour_once",
		file = "Modules/CalcPerform.lua",
		confidence = "confirmed",
		evidence = "doActorMisc runs for the player and again for the minion, and both runs add the 25% to the one shared enemy, so a build with a minion gets 50%. The 1.0 keyword text gives Fully Broken Armour one 25% increase.",
		find = 'if enemyDB:Flag(nil, "Condition:ArmourFullyBroken") then',
		replace = 'if actor ~= env.minion and enemyDB:Flag(nil, "Condition:ArmourFullyBroken") then',
	},
	{
		id = "spectre_life_regeneration",
		file = "Modules/CalcPerform.lua",
		confidence = "estimate",
		evidence = "In-game 1.0 tooltips of two Spectres (Plague Harvester, Vaal Guard) show 20% of maximum Life regenerated per second. The stat was not found in the client tables.",
		find = 'minion.modDB:NewMod("Damage", "MORE", minion.hiddenDamageFixup * 100, "Hidden Level Scaling")',
		replace = 'minion.modDB:NewMod("Damage", "MORE", minion.hiddenDamageFixup * 100, "Hidden Level Scaling")\n\tif skillFlags.spectre then minion.modDB:NewMod("LifeRegenPercent", "BASE", 20, "Spectre") end',
	},
	{
		id = "spectre_reservation_discount",
		file = "Data/Spectres.lua",
		confidence = "estimate",
		evidence = "1.0.0 patch notes: Bind Spectre reserves up to 35% less Spirit for monsters with lower Life and Damage. The exact curve is not in the client tables; this is the estimate of crates/pob2-ggpk/src/build_pack/world.rs.",
		find = "    return minions\nend",
		replace = [[
	-- Upstream stores only floor(50 * x ^ 0.75) and floor(sqrt(x) * 100) / 100 * 30 of the client's
	-- experience multiplier x (whole percent); recover x so the discount applies before rounding.
	local x_of = {}
	for percent = 2000, 1, -1 do
		local x = percent / 100
		x_of[math.floor(x ^ 0.75 * 50) .. "/" .. math.floor(x ^ 0.5 * 100) / 100 * 30] = x
	end
	for id, m in pairs(minions) do
		if m.spectreReservation then
			local x = x_of[m.spectreReservation .. "/" .. m.companionReservation] or error("no experience multiplier for " .. id)
			local power = math.sqrt(math.max(m.life, 0) * math.max(m.damage, 0))
			m.boundSpiritReservation = math.floor(x ^ 0.75 * 50 * (0.65 + 0.35 * math.min(math.max(power - 1, 0), 1)))
		end
	end
	return minions
end]],
	},
	{
		id = "spectre_reservation_discount",
		file = "Modules/CalcDefence.lua",
		confidence = "estimate",
		evidence = "Uses the value above. Data.spectreReservation stays as it was, because the character import matches on it.",
		find = "activeSkill.skillData.spiritReservationFlat = activeSkill.minion.minionData.spectreReservation",
		replace = "activeSkill.skillData.spiritReservationFlat = activeSkill.minion.minionData.boundSpiritReservation",
	},
}

-- `text` of `file` (a path below src/) with every correction for it applied.
function M.apply(file, text)
	text = text:gsub("\r\n", "\n")
	for _, c in ipairs(M.list) do
		if c.file == file then
			local s, e = text:find(c.find, 1, true)
			if not s or text:find(c.find, e + 1, true) then
				error("oracle correction " .. c.id .. ": expected exactly one match in " .. file)
			end
			text = text:sub(1, s - 1) .. c.replace .. text:sub(e + 1)
			c.applied = true
		end
	end
	return text
end

-- Applies `list` to PoB's LoadModule (through `loadfile`) and to `require`.
-- @spec CAP-12#8
function M.install()
	local files = {}
	for _, c in ipairs(M.list) do files[c.file] = true end
	local plain_loadfile = loadfile
	_G.loadfile = function(name, ...)
		local file = type(name) == "string" and name:gsub("^%./", "")
		if not files[file] then return plain_loadfile(name, ...) end
		local f = assert(io.open(name, "rb"))
		local text = f:read("*a")
		f:close()
		return loadstring(M.apply(file, text), "@" .. name)
	end
	for file in pairs(files) do
		package.preload[file:gsub("%.lua$", ""):gsub("/", ".")] = function(...) return assert(loadfile(file))(...) end
	end
end

-- Every correction must have reached a loaded file.
function M.check()
	for _, c in ipairs(M.list) do
		if not c.applied then error("oracle correction " .. c.id .. " was never applied: " .. c.file .. " was not loaded") end
	end
end

return M
