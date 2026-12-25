//! Static game data the engine reads from the Data Pack (CAP-01): character / game constants,
//! `data.misc`, weapon type info, item bases (weapon / armour / flask / charm blocks,
//! requirements, Spirit, charm slots) and augments (`Data/ModRunes.lua`), decoded once into
//! plain Rust values so per-evaluation work never touches the pack's generic `Value` tree.

use std::collections::BTreeMap;
use std::sync::Arc;

use pob2_data::{Pack, Value};
use serde_json::Value as J;

use crate::config::ConfigSchema;

/// Weapon type facts (`data.weaponTypeInfo`).
#[derive(Debug, Clone, PartialEq)]
pub struct WeaponTypeInfo {
    pub flag: String,
    pub melee: bool,
    pub one_hand: bool,
    pub label: Option<String>,
}

/// Weapon block of an item base (`base.weapon`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BaseWeapon {
    /// `PhysicalMin`, `FireMax`, … keyed by `<Type>Min|Max`.
    pub damage: BTreeMap<String, f64>,
    pub attack_rate_base: f64,
    pub crit_chance_base: f64,
    pub range: f64,
    pub reload_time_base: Option<f64>,
}

/// Armour block of an item base (`base.armour`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BaseArmour {
    pub armour: f64,
    pub evasion: f64,
    pub energy_shield: f64,
    pub ward: f64,
    pub block_chance: Option<f64>,
    pub movement_penalty: Option<f64>,
}

/// Flask block of an item base (`base.flask`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BaseFlask {
    pub life: Option<f64>,
    pub mana: Option<f64>,
    pub duration: f64,
    pub charges_max: f64,
    pub charges_used: f64,
    pub buff: Vec<String>,
}

/// Charm block of an item base (`base.charm`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BaseCharm {
    pub duration: f64,
    pub charges_max: f64,
    pub charges_used: f64,
    pub buff: Vec<String>,
}

/// One item base, decoded from the pack (`data.itemBases[name]`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BaseInfo {
    pub name: String,
    pub item_type: String,
    pub sub_type: Option<String>,
    pub tags: Vec<String>,
    pub implicit: Option<String>,
    pub quality: Option<f64>,
    pub socket_limit: Option<f64>,
    pub spirit: Option<f64>,
    pub charm_limit: Option<f64>,
    pub req_str: f64,
    pub req_dex: f64,
    pub req_int: f64,
    pub req_level: Option<f64>,
    pub weapon: Option<BaseWeapon>,
    pub armour: Option<BaseArmour>,
    pub flask: Option<BaseFlask>,
    pub charm: Option<BaseCharm>,
}

impl BaseInfo {
    /// `base.tags[tag]`.
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }
}

/// One augment entry for one slot category (`data.itemMods.Runes[name][category]`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RuneInfo {
    pub name: String,
    pub category: String,
    /// `Rune`, `SoulCore`, `Idol`, `AbyssalEye`, `CongealedMist`.
    pub kind: String,
    pub level_req: f64,
    pub local_mod: bool,
    pub lines: Vec<String>,
    pub stat_order: Vec<f64>,
    pub bonded_lines: Vec<String>,
    pub bonded_stat_order: Vec<f64>,
    pub limit: Option<f64>,
    pub limit_id: Option<String>,
    pub can_socket_in_unique: bool,
    pub can_socket_in_jewellery: bool,
    pub can_socket_in_corrupted: bool,
}

/// PoE2 ruleset version governing engine-level constants & mechanics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub enum RulesVersion {
    /// Early Access `0.5.5h` mechanics (preserves exact 0.5.5h pack parity).
    #[default]
    V0_5,
    /// Full Release `1.0.0` ("Conquerors of Wraeclast") mechanics.
    V1_0,
}

impl RulesVersion {
    /// Parse a CLI / RPC / env rules selector (`"0.5"`, `"0.5.5h"`, `"1.0"`, `"1.0.0"`).
    pub fn parse(s: &str) -> Result<Self, String> {
        let t = s.trim();
        if t == "0.5" || t.starts_with("0.5.") {
            Ok(Self::V0_5)
        } else if t == "1.0" || t.starts_with("1.0.") || t == "1" {
            Ok(Self::V1_0)
        } else {
            Err(format!("unsupported rules version {s:?}: expected \"0.5\" or \"1.0\""))
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::V0_5 => "0.5",
            Self::V1_0 => "1.0",
        }
    }

    #[inline]
    pub fn is_1_0(self) -> bool {
        matches!(self, Self::V1_0)
    }

    /// Infer default ruleset from `pack.header().game_version` (`1.*` -> `V1_0`, else `V0_5`).
    pub fn from_game_version(v: &str) -> Self {
        let t = v.trim();
        if t.starts_with("1.") || t == "1" {
            Self::V1_0
        } else {
            Self::V0_5
        }
    }
}

/// Decoded static data for one Data Pack.
#[derive(Debug, Clone)]
pub struct GameData {
    pub pack_hash: String,
    pub game_version: String,
    pub character: BTreeMap<String, f64>,
    pub game: BTreeMap<String, f64>,
    /// `data.misc` magic numbers (`MaxResistCap`, `BlockChanceCap`, …).
    pub misc: BTreeMap<String, f64>,
    pub weapon_types: BTreeMap<String, WeaponTypeInfo>,
    pub monster_accuracy: Vec<f64>,
    /// Shared so a parsed item holds its base without a deep copy.
    pub bases: BTreeMap<String, Arc<BaseInfo>>,
    /// name → category → entry.
    pub runes: BTreeMap<String, BTreeMap<String, RuneInfo>>,
    /// `(tree version, class name)` → class base attributes (`classStats.base_str|dex|int`).
    pub classes: BTreeMap<(String, String), ClassBase>,
    pub config: ConfigSchema,
    /// Monster tables, boss means and ailment data the offence stages read (CAP-08 §6.3–6.4).
    pub combat: CombatData,
    /// Minion level / life / damage tables and monster constants (CAP-07 §6.1–6.2).
    pub minion: MinionTables,
    /// `calcs.initModDB` result per `(buffs, combat, effective, rules_1_0)` mode, built once and leaked
    /// (at most 16 small tables per `GameData`) so minion ModDBs can layer over it as a
    /// `'static` parent instead of re-adding ~90 base mods per actor (CAP-07 §10.6).
    pub(crate) init_db_cache: [std::sync::OnceLock<&'static pob2_mods::ModDB<'static>>; 16],
}

impl GameData {
    /// Default ruleset inferred from the loaded pack's `game_version`.
    #[inline]
    pub fn default_rules(&self) -> RulesVersion {
        RulesVersion::from_game_version(&self.game_version)
    }

    /// The cached `calcs.initModDB(env, modDB)` ModDB of a mode triple under the pack's default rules.
    pub fn init_db(&self, modes: (bool, bool, bool)) -> &'static pob2_mods::ModDB<'static> {
        self.init_db_for(modes, self.default_rules())
    }

    /// The cached `calcs.initModDB(env, modDB)` ModDB of a mode triple and explicit [`RulesVersion`].
    pub fn init_db_for(&self, modes: (bool, bool, bool), rules: RulesVersion) -> &'static pob2_mods::ModDB<'static> {
        let i = usize::from(modes.0) | usize::from(modes.1) << 1 | usize::from(modes.2) << 2 | (usize::from(rules.is_1_0()) << 3);
        self.init_db_cache[i].get_or_init(|| {
            let mut db = pob2_mods::ModDB::new();
            crate::perform::init_mod_db_for(&mut db, self, modes, rules);
            Box::leak(Box::new(db))
        })
    }
}

/// Static minion data of `Data/Misc.lua` (`minionLevelTable`, ally / monster life and damage
/// tables, `mapLevelLifeMult`, `monsterConstants`, `playerMinionIntrinsicStats`). Level tables
/// are 1-based like [`CombatData::at`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MinionTables {
    /// `data.minionLevelTable[gem level]` (40 entries, gem levels 1–40 → minion levels 2–80).
    pub level_table: Vec<f64>,
    pub ally_life: Vec<f64>,
    pub ally_damage: Vec<f64>,
    pub monster_life: Vec<f64>,
    pub monster_damage: Vec<f64>,
    /// `data.mapLevelLifeMult[enemy level]` (integral levels as keys).
    pub map_level_life_mult: BTreeMap<u32, f64>,
    pub monster_constants: BTreeMap<String, f64>,
    pub player_minion_intrinsic: BTreeMap<String, f64>,
    /// `data.totemLifeMult[skillTotemId]`.
    pub totem_life_mult: BTreeMap<u32, f64>,
}

impl MinionTables {
    /// Decode from the pack's `misc_data` JSON.
    pub fn decode(misc_data: &J) -> MinionTables {
        let map_level_life_mult = misc_data
            .get("mapLevelLifeMult")
            .and_then(J::as_object)
            .map(|o| o.iter().filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, v.as_f64()?))).collect())
            .unwrap_or_default();
        MinionTables {
            level_table: jnums(misc_data.get("minionLevelTable")),
            ally_life: jnums(misc_data.get("monsterAllyLifeTable")),
            ally_damage: jnums(misc_data.get("monsterAllyDamageTable")),
            monster_life: jnums(misc_data.get("monsterLifeTable")),
            monster_damage: jnums(misc_data.get("monsterDamageTable")),
            map_level_life_mult,
            monster_constants: jmap(misc_data.get("monsterConstants")),
            player_minion_intrinsic: jmap(misc_data.get("playerMinionIntrinsicStats")),
            totem_life_mult: jmap(misc_data.get("totemLifeMult")).into_iter().filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, v))).collect(),
        }
    }

    /// `data.minionLevelTable[gem_level]`, `None` past the table (Lua `nil`).
    pub fn level_for_gem(&self, gem_level: u32) -> Option<f64> {
        if gem_level == 0 {
            return None;
        }
        self.level_table.get(gem_level as usize - 1).copied()
    }

    /// `data.monsterConstants[key]` (0 when absent).
    pub fn monster_const(&self, key: &str) -> f64 {
        self.monster_constants.get(key).copied().unwrap_or(0.0)
    }

    /// `data.playerMinionIntrinsicStats[key]` (0 when absent).
    pub fn intrinsic(&self, key: &str) -> f64 {
        self.player_minion_intrinsic.get(key).copied().unwrap_or(0.0)
    }
}

/// `data.nonDamagingAilment[name]`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NonDamagingAilment {
    pub associated_type: String,
    pub default: Option<f64>,
    pub duration: f64,
    pub max: f64,
    pub min: f64,
    pub precision: f64,
}

/// `data.unarmedWeaponData[classId]`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct UnarmedWeapon {
    pub attack_rate: f64,
    pub crit_chance: f64,
    pub physical_min: f64,
    pub physical_max: f64,
}

/// Offence-side static data: monster level tables (1-based by level), the boss armour /
/// evasion means of `data.bossStats`, and the ailment type tables of `Data.lua`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CombatData {
    pub monster_armour: Vec<f64>,
    pub monster_evasion: Vec<f64>,
    pub monster_ailment_threshold: Vec<f64>,
    pub monster_poise_threshold: Vec<f64>,
    pub monster_life: Vec<f64>,
    /// `data.bossStats`: `[Pinnacle, Uber]` armour / evasion means (percent of monster value).
    pub boss_armour_mean: [f64; 2],
    pub boss_evasion_mean: [f64; 2],
    pub non_damaging: BTreeMap<String, NonDamagingAilment>,
    /// `data.defaultAilmentDamageTypes[ailment].DamageType`.
    pub ailment_damage_type: BTreeMap<String, String>,
    /// `data.defaultAilmentDamageTypes[ailment].ScalesFrom` (set keys).
    pub ailment_scales_from: BTreeMap<String, Vec<String>>,
    /// `data.buildupTypes[ailment].ScalesFrom` (set keys).
    pub buildup_scales_from: BTreeMap<String, Vec<String>>,
    pub unarmed: BTreeMap<String, UnarmedWeapon>,
    /// `data.cursePriority` (curse names, slots, `SocketPriorityBase`, `CurseFromAura`, …).
    pub curse_priority: BTreeMap<String, f64>,
}

impl CombatData {
    /// `table[level]` of a 1-based monster table (0 outside the table).
    pub fn at(table: &[f64], level: f64) -> f64 {
        let i = level as usize;
        if i == 0 {
            return 0.0;
        }
        table.get(i - 1).copied().unwrap_or(0.0)
    }

    /// Decode from the pack's `misc_data`, `data_lua` and `world.bosses` JSON.
    pub fn decode(misc_data: &J, data_lua: &J, bosses: &J) -> CombatData {
        let set_keys = |v: Option<&J>| -> Vec<String> { v.and_then(J::as_object).map(|o| o.iter().filter(|(_, x)| x.as_bool() == Some(true)).map(|(k, _)| k.clone()).collect()).unwrap_or_default() };
        let mut out = CombatData {
            monster_armour: jnums(misc_data.get("monsterArmourTable")),
            monster_evasion: jnums(misc_data.get("monsterEvasionTable")),
            monster_ailment_threshold: jnums(misc_data.get("monsterAilmentThresholdTable")),
            monster_poise_threshold: jnums(misc_data.get("monsterPoiseThresholdTable")),
            monster_life: jnums(misc_data.get("monsterLifeTable")),
            ..Default::default()
        };
        for (name, a) in data_lua.get("nonDamagingAilment").and_then(J::as_object).into_iter().flatten() {
            out.non_damaging.insert(
                name.clone(),
                NonDamagingAilment {
                    associated_type: jstr(a.get("associatedType")).unwrap_or_default(),
                    default: jnum(a.get("default")),
                    duration: jnum(a.get("duration")).unwrap_or(0.0),
                    max: jnum(a.get("max")).unwrap_or(0.0),
                    min: jnum(a.get("min")).unwrap_or(0.0),
                    precision: jnum(a.get("precision")).unwrap_or(0.0),
                },
            );
        }
        for (name, a) in data_lua.get("defaultAilmentDamageTypes").and_then(J::as_object).into_iter().flatten() {
            if let Some(t) = jstr(a.get("DamageType")) {
                out.ailment_damage_type.insert(name.clone(), t);
            }
            out.ailment_scales_from.insert(name.clone(), set_keys(a.get("ScalesFrom")));
        }
        for (name, a) in data_lua.get("buildupTypes").and_then(J::as_object).into_iter().flatten() {
            out.buildup_scales_from.insert(name.clone(), set_keys(a.get("ScalesFrom")));
        }
        out.curse_priority = jmap(data_lua.get("cursePriority"));
        for (id, w) in data_lua.get("unarmedWeaponData").and_then(J::as_object).into_iter().flatten() {
            out.unarmed.insert(
                id.clone(),
                UnarmedWeapon {
                    attack_rate: jnum(w.get("AttackRate")).unwrap_or(0.0),
                    crit_chance: jnum(w.get("CritChance")).unwrap_or(0.0),
                    physical_min: jnum(w.get("PhysicalMin")).unwrap_or(0.0),
                    physical_max: jnum(w.get("PhysicalMax")).unwrap_or(0.0),
                },
            );
        }
        // `data.bossStats` (Data.lua "Load bosses"): 100 + mean multiplier over all / uber bosses.
        let (mut n, mut nu, mut a, mut e, mut au, mut eu) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for b in bosses.as_object().into_iter().flat_map(|o| o.values()) {
            let am = jnum(b.get("armourMult")).unwrap_or(0.0);
            let em = jnum(b.get("evasionMult")).unwrap_or(0.0);
            if b.get("isUber").and_then(J::as_bool) == Some(true) {
                nu += 1.0;
                au += am;
                eu += em;
            }
            n += 1.0;
            a += am;
            e += em;
        }
        let mean = |t: f64, c: f64| if c > 0.0 { 100.0 + t / c } else { 100.0 };
        out.boss_armour_mean = [mean(a, n), mean(au, nu)];
        out.boss_evasion_mean = [mean(e, n), mean(eu, nu)];
        out
    }
}

/// Base attributes of a character class (`tree.classes[classId].base_str` …).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ClassBase {
    /// `env.classId` = `spec.curClassId`: the class's `integerId` (`PassiveTree` re-keys
    /// `tree.classes` by it), e.g. Witch = 1 — the key of `data.unarmedWeaponData`, not the
    /// class's position in tree.json.
    pub id: u32,
    pub str: f64,
    pub dex: f64,
    pub int: f64,
}

/// Number from a JSON value.
pub(crate) fn jnum(v: Option<&J>) -> Option<f64> {
    v.and_then(J::as_f64)
}

/// String from a JSON value.
pub(crate) fn jstr(v: Option<&J>) -> Option<String> {
    v.and_then(J::as_str).map(str::to_string)
}

/// Lua-style sequence: a JSON array, or an object with `"1".."n"` keys.
pub(crate) fn jseq(v: Option<&J>) -> Vec<J> {
    match v {
        Some(J::Array(a)) => a.clone(),
        Some(J::Object(o)) => {
            let mut out = Vec::new();
            let mut i = 1;
            while let Some(x) = o.get(&i.to_string()) {
                out.push(x.clone());
                i += 1;
            }
            out
        }
        _ => Vec::new(),
    }
}

/// `Vec<f64>` from a JSON array / sequence.
fn jnums(v: Option<&J>) -> Vec<f64> {
    jseq(v).iter().filter_map(J::as_f64).collect()
}

/// Numeric map from a JSON object (non-numbers skipped).
fn jmap(v: Option<&J>) -> BTreeMap<String, f64> {
    v.and_then(J::as_object).map(|o| o.iter().filter_map(|(k, x)| x.as_f64().map(|n| (k.clone(), n))).collect()).unwrap_or_default()
}

impl GameData {
    /// Decode the engine's static data from a pack.
    pub fn from_pack(pack: &Pack) -> Result<GameData, String> {
        let syms = pack.symbols();
        let constants = pack.constants().map_err(|e| format!("pack constants: {e}"))?.to_json(syms);
        let misc_data = constants.get("misc_data").cloned().unwrap_or(J::Null);
        let data_lua = constants.get("data_lua").cloned().unwrap_or(J::Null);
        let mut weapon_types: BTreeMap<String, WeaponTypeInfo> = data_lua
            .get("weaponTypeInfo")
            .and_then(J::as_object)
            .map(|o| {
                o.iter()
                    .map(|(k, v)| {
                        let info = WeaponTypeInfo {
                            flag: jstr(v.get("flag")).unwrap_or_default(),
                            melee: v.get("melee").and_then(J::as_bool).unwrap_or(false),
                            one_hand: v.get("oneHand").and_then(J::as_bool).unwrap_or(false),
                            label: jstr(v.get("label")),
                        };
                        (k.clone(), info)
                    })
                    .collect()
            })
            .unwrap_or_default();
        // PoE2 1.0 GGPK bases emit Quarterstaves as `item_type = "Warstaff"`, while `data_lua`
        // may only define `"Staff"` (with subType Warstaff) or `"Quarterstaff"`. Ensure `"Warstaff"`
        // resolves as a 2H melee weapon with ModFlag `Warstaff` so Quarterstaff skills calculate DPS.
        weapon_types.entry("Warstaff".into()).or_insert_with(|| WeaponTypeInfo {
            flag: "Warstaff".into(),
            melee: true,
            one_hand: false,
            label: Some("Quarterstaff".into()),
        });
        let mut bases = BTreeMap::new();
        for b in &pack.items().bases {
            let info = decode_base(pack, b);
            bases.insert(info.name.clone(), Arc::new(info));
        }
        let mut runes: BTreeMap<String, BTreeMap<String, RuneInfo>> = BTreeMap::new();
        for r in &pack.items().runes {
            let extra = r.extra.to_json(syms);
            let bonded = extra.get("bonded");
            let info = RuneInfo {
                name: pack.str(r.name).to_string(),
                category: pack.str(r.slot).to_string(),
                kind: pack.str(r.kind).to_string(),
                level_req: r.level_req,
                local_mod: r.local_mod,
                lines: r.lines.iter().map(|s| pack.str(*s).to_string()).collect(),
                stat_order: r.stat_order.clone(),
                bonded_lines: r.bonded_lines.iter().map(|s| pack.str(*s).to_string()).collect(),
                bonded_stat_order: jnums(bonded.and_then(|b| b.get("statOrder"))),
                limit: r.limit,
                limit_id: r.limit_id.map(|s| pack.str(s).to_string()),
                can_socket_in_unique: extra.get("canSocketInUniqueItems").and_then(J::as_bool).unwrap_or(false),
                can_socket_in_jewellery: extra.get("canSocketInJewellery").and_then(J::as_bool).unwrap_or(false),
                can_socket_in_corrupted: extra.get("canSocketInCorruptedSanctified").and_then(J::as_bool).unwrap_or(false),
            };
            runes.entry(info.name.clone()).or_default().insert(info.category.clone(), info);
        }
        if pack.header().game_version.trim() == "1.0.0" {
            install_poe2_1_0_1_item_overrides(&mut bases, &mut runes);
        }
        if RulesVersion::from_game_version(&pack.header().game_version).is_1_0() {
            fill_poe2_1_0_1_base_gaps(&mut bases);
        }
        let mut classes = BTreeMap::new();
        for t in pack.trees() {
            for c in &t.classes {
                let base = ClassBase { id: c.integer_id, str: c.base_str, dex: c.base_dex, int: c.base_int };
                classes.insert((pack.str(t.version).to_string(), pack.str(c.name).to_string()), base);
            }
        }
        let bosses = pack.world().map(|w| w.bosses.to_json(syms)).unwrap_or(J::Null);
        let combat = CombatData::decode(&misc_data, &data_lua, &bosses);
        let mut config = ConfigSchema::from_pack(pack);
        config.enemy_defaults = crate::config::EnemyDefaults {
            monster_armour: combat.monster_armour.clone(),
            monster_evasion: combat.monster_evasion.clone(),
            armour_mean: combat.boss_armour_mean,
            evasion_mean: combat.boss_evasion_mean,
        };
        Ok(GameData {
            combat,
            pack_hash: pack.pack_hash().to_string(),
            game_version: pack.header().game_version.clone(),
            character: jmap(misc_data.get("characterConstants")),
            game: jmap(misc_data.get("gameConstants")),
            misc: jmap(data_lua.get("misc")),
            init_db_cache: Default::default(),
            weapon_types,
            monster_accuracy: jnums(misc_data.get("monsterAccuracyTable")),
            bases,
            runes,
            classes,
            config,
            minion: MinionTables::decode(&misc_data),
        })
    }

    /// Attach the config template rules (`packs/config-rules.json` bytes) to the schema.
    pub fn with_config_rules(mut self, bytes: &[u8]) -> Result<GameData, String> {
        self.config = std::mem::take(&mut self.config).with_rules_json(bytes)?;
        Ok(self)
    }

    /// Attach binary `postcard` config template rules (`P2CR`) to the schema.
    pub fn with_config_rules_postcard(mut self, bytes: &[u8]) -> Result<GameData, String> {
        self.config = std::mem::take(&mut self.config).with_rules_postcard(bytes)?;
        Ok(self)
    }

    /// Attach config template rules from either binary `postcard` (`P2CR`) or JSON bytes.
    pub fn with_config_rules_bytes(mut self, bytes: &[u8]) -> Result<GameData, String> {
        self.config = std::mem::take(&mut self.config).with_rules_bytes(bytes)?;
        Ok(self)
    }

    /// Base attributes of `class` in tree `version` (any version as a fallback).
    pub fn class_base(&self, version: &str, class: &str) -> Option<ClassBase> {
        self.classes
            .get(&(version.to_string(), class.to_string()))
            .or_else(|| self.classes.iter().rev().find(|((_, c), _)| c == class).map(|(_, b)| b))
            .copied()
    }

    /// `data.characterConstants[key]` (0 when absent).
    pub fn char_const(&self, key: &str) -> f64 {
        self.character.get(key).copied().unwrap_or(0.0)
    }

    /// `data.gameConstants[key]` (0 when absent).
    pub fn game_const(&self, key: &str) -> f64 {
        self.game.get(key).copied().unwrap_or(0.0)
    }

    /// `data.misc[key]`, with `RulesVersion` 1.0 overrides.
    pub fn misc_for(&self, key: &str, rules: RulesVersion) -> f64 {
        if rules.is_1_0() {
            match key {
                "IgniteDurationBase" => return 5.0,
                "PoisonDurationBase" => return 4.0,
                "BleedDurationBase" => return 8.0,
                "BleedPercentBase" => return 0.30,
                _ => {}
            }
        }
        self.misc(key)
    }

    /// `data.misc[key]`, falling back to the documented PoB2 default when the pack lacks it.
    pub fn misc(&self, key: &str) -> f64 {
        if let Some(v) = self.misc.get(key) {
            return *v;
        }
        match key {
            "MaxResistCap" | "BlockChanceCap" => 90.0,
            "ResistFloor" => -200.0,
            "AccuracyPerDexBase" => 6.0,
            "LowPoolThreshold" => 0.35,
            "TemporalChainsEffectCap" => 75.0,
            "EvadeChanceCap" => 95.0,
            "EnergyShieldRechargeBase" => self.char_const("energy_shield_recharge_rate_per_minute_%") / 60.0 / 100.0,
            "EnergyShieldRechargeDelay" => 4.0,
            _ => 0.0,
        }
    }

    /// Item base by exact name.
    pub fn base(&self, name: &str) -> Option<&BaseInfo> {
        self.bases.get(name).map(|b| &**b)
    }

    /// Shared handle of an item base (no deep copy).
    pub fn base_arc(&self, name: &str) -> Option<Arc<BaseInfo>> {
        self.bases.get(name).cloned()
    }

    /// `data.itemMods.Runes[name]` (all categories), if known.
    pub fn rune(&self, name: &str) -> Option<&BTreeMap<String, RuneInfo>> {
        self.runes.get(name)
    }

    /// Augment type of a rune (`Rune` / `SoulCore` / `Idol` / …): the type of its first entry,
    /// mirroring the oracle's `pairs` scan (every category of one augment shares a type).
    pub fn rune_kind(&self, name: &str) -> Option<&str> {
        self.runes.get(name).and_then(|m| m.values().next()).map(|r| r.kind.as_str())
    }
}

/// Decode one pack base into [`BaseInfo`].
fn decode_base(pack: &Pack, b: &pob2_data::model::Base) -> BaseInfo {
    let extra = b.extra.to_json(pack.symbols());
    let req = extra.get("req");
    let weapon = extra.get("weapon").and_then(J::as_object).map(|w| {
        let mut damage = BTreeMap::new();
        for (k, v) in w {
            if k.ends_with("Min") || k.ends_with("Max") {
                if let Some(n) = v.as_f64() {
                    damage.insert(k.clone(), n);
                }
            }
        }
        BaseWeapon {
            damage,
            attack_rate_base: jnum(w.get("AttackRateBase")).unwrap_or(0.0),
            crit_chance_base: jnum(w.get("CritChanceBase")).unwrap_or(0.0),
            range: jnum(w.get("Range")).unwrap_or(0.0),
            reload_time_base: jnum(w.get("ReloadTimeBase")),
        }
    });
    let armour = extra.get("armour").and_then(J::as_object).map(|a| BaseArmour {
        armour: jnum(a.get("Armour")).unwrap_or(0.0),
        evasion: jnum(a.get("Evasion")).unwrap_or(0.0),
        energy_shield: jnum(a.get("EnergyShield")).unwrap_or(0.0),
        ward: jnum(a.get("Ward")).unwrap_or(0.0),
        block_chance: jnum(a.get("BlockChance")),
        movement_penalty: jnum(a.get("MovementPenalty")),
    });
    let strs = |v: Option<&J>| jseq(v).iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>();
    let flask = extra.get("flask").and_then(J::as_object).map(|f| BaseFlask {
        life: jnum(f.get("life")),
        mana: jnum(f.get("mana")),
        duration: jnum(f.get("duration")).unwrap_or(0.0),
        charges_max: jnum(f.get("chargesMax")).unwrap_or(0.0),
        charges_used: jnum(f.get("chargesUsed")).unwrap_or(0.0),
        buff: strs(f.get("buff")),
    });
    let charm = extra.get("charm").and_then(J::as_object).map(|c| BaseCharm {
        duration: jnum(c.get("duration")).unwrap_or(0.0),
        charges_max: jnum(c.get("chargesMax")).unwrap_or(0.0),
        charges_used: jnum(c.get("chargesUsed")).unwrap_or(0.0),
        buff: strs(c.get("buff")),
    });
    BaseInfo {
        name: pack.str(b.name).to_string(),
        item_type: pack.str(b.item_type).to_string(),
        sub_type: pack.opt_str(b.sub_type).map(str::to_string),
        tags: b.tags.iter().map(|t| pack.str(*t).to_string()).collect(),
        implicit: pack.opt_str(b.implicit).map(str::to_string),
        quality: b.quality,
        socket_limit: b.socket_limit,
        spirit: b.spirit,
        charm_limit: b.charm_limit,
        req_str: jnum(req.and_then(|r| r.get("str"))).unwrap_or(0.0),
        req_dex: jnum(req.and_then(|r| r.get("dex"))).unwrap_or(0.0),
        req_int: jnum(req.and_then(|r| r.get("int"))).unwrap_or(0.0),
        req_level: jnum(req.and_then(|r| r.get("level"))),
        weapon,
        armour,
        flask,
        charm,
    }
}

/// Fill what the client's base-item tables do not carry for bases added in PoE2 1.0.1: implicit
/// text, and the Cold damage of the two daggers used only by converted Verisium uniques.
///
/// Runs for every `1.x` pack and never replaces a value that is already there.
fn fill_poe2_1_0_1_base_gaps(bases: &mut BTreeMap<String, Arc<BaseInfo>>) {
    for (name, implicit) in [
        ("Enriched Crimson Amulet", "Regenerate (1.5-3)% of maximum Life per second"),
        ("Enriched Bloodstone Amulet", "(5-7)% increased maximum Life"),
        ("Runeforged Piercing Crossbow", "Bolts Pierce 1 additional target"),
        (
            "Runeforged Bloodletting Dagger",
            "Ambushing Hits with this Weapon inflict Corrupted Blood on Hit equal to (21-37)% of Damage dealt",
        ),
    ] {
        if let Some(base) = bases.get_mut(name).filter(|b| b.implicit.is_none()) {
            Arc::make_mut(base).implicit = Some(implicit.into());
        }
    }
    // `Winter's Bite`: 100% of base damage is Cold. `Seske's Spoon`: 25% is Cold.
    let cold_daggers: [(&str, &[(&str, f64)]); 2] = [
        ("Runeforged Glass Shank", &[("ColdMin", 30.0), ("ColdMax", 56.0)]),
        ("Runeforged Crone Knife", &[("PhysicalMin", 20.0), ("PhysicalMax", 41.0), ("ColdMin", 7.0), ("ColdMax", 14.0)]),
    ];
    for (name, damage) in cold_daggers {
        let Some(base) = bases.get_mut(name) else { continue };
        if let Some(weapon) = Arc::make_mut(base).weapon.as_mut().filter(|w| !w.damage.contains_key("ColdMax")) {
            weapon.damage = damage.iter().map(|(k, v)| ((*k).to_string(), *v)).collect();
        }
    }
}

/// Apply verified PoE2 `1.0.1` base item & augment additions/fixes onto a `1.0.0` Data Pack.
///
/// Only runs when `pack.header().game_version == "1.0.0"` so `0.5.5h` packs stay untouched and
/// future native `1.0.1+` GGPK packs never get overwritten.
fn install_poe2_1_0_1_item_overrides(
    bases: &mut BTreeMap<String, Arc<BaseInfo>>,
    runes: &mut BTreeMap<String, BTreeMap<String, RuneInfo>>,
) {
    // 1. New 1.0.1 Enriched Amulet bases (`BaseItemTypes.datc64`, dlvl 65).
    for (name, implicit) in [
        ("Enriched Crimson Amulet", "Regenerate (1.5-3)% of maximum Life per second"),
        ("Enriched Bloodstone Amulet", "(5-7)% increased maximum Life"),
    ] {
        bases.entry(name.to_string()).or_insert_with(|| {
            Arc::new(BaseInfo {
                name: name.to_string(),
                item_type: "Amulet".into(),
                tags: vec!["amulet".into()],
                implicit: Some(implicit.into()),
                req_level: Some(65.0),
                ..Default::default()
            })
        });
    }

    // 2. Armour base fixes in 1.0.1:
    //    - `Runeforged Exquisite Vest`: 340 Evasion, 0 Energy Shield, 142 Ward, 3% MS penalty.
    //    - `Runemastered Knight Armour` (Irongrasp Verisium upgrade): 175 Armour, 159 Evasion, 130 Ward (+40%).
    if let Some(vest) = bases.get_mut("Runeforged Exquisite Vest") {
        let mut info = (**vest).clone();
        info.armour = Some(BaseArmour {
            armour: 0.0,
            evasion: 340.0,
            energy_shield: 0.0,
            ward: 142.0,
            block_chance: None,
            movement_penalty: Some(0.03),
        });
        info.tags.retain(|t| t != "int_armour");
        *vest = Arc::new(info);
    }
    if let Some(knight) = bases.get_mut("Runemastered Knight Armour") {
        let mut info = (**knight).clone();
        let mut arm = info.armour.unwrap_or_default();
        arm.armour = 175.0;
        arm.evasion = 159.0;
        arm.energy_shield = 0.0;
        arm.ward = 130.0;
        arm.movement_penalty = Some(0.04);
        info.armour = Some(arm);
        *knight = Arc::new(info);
    }

    // 3. New 1.0.1 Verisium Unique Runeforged Weapon bases (`Expedition2VerisiumCrafts.datc64`).
    //    Includes `Winter's Bite` (`Runeforged Glass Shank`, 100% base damage converted to Cold)
    //    and `Seske's Spoon` (`Runeforged Crone Knife`, 25% base damage Cold).
    #[allow(clippy::type_complexity)]
    let verisium_weapons: [(
        &str,
        &str,
        &str,
        f64,
        (f64, f64, f64),
        &[(&str, f64)],
        f64,
        f64,
        f64,
        Option<f64>,
        Option<&str>,
    ); 7] = [
        (
            "Runeforged Arced Blade",
            "Two Hand Sword",
            "two_hand_sword",
            48.0,
            (55.0, 40.0, 0.0),
            &[("PhysicalMin", 46.0), ("PhysicalMax", 85.0)],
            1.40,
            10.0,
            16.0,
            None,
            None,
        ),
        (
            "Runeforged Piercing Crossbow",
            "Crossbow",
            "crossbow",
            65.0,
            (74.0, 74.0, 0.0),
            &[("PhysicalMin", 27.0), ("PhysicalMax", 129.0)],
            1.55,
            12.0,
            120.0,
            Some(0.85),
            Some("Bolts Pierce 1 additional target"),
        ),
        (
            "Runeforged Shortsword",
            "One Hand Sword",
            "one_hand_sword",
            48.0,
            (40.0, 55.0, 0.0),
            &[("PhysicalMin", 74.0), ("PhysicalMax", 110.0)],
            1.55,
            5.0,
            13.0,
            None,
            None,
        ),
        (
            "Runeforged Sanctuary Sword",
            "One Hand Sword",
            "one_hand_sword",
            50.0,
            (41.0, 58.0, 0.0),
            &[("PhysicalMin", 57.0), ("PhysicalMax", 95.0)],
            1.45,
            5.0,
            13.0,
            None,
            None,
        ),
        (
            "Runeforged Glass Shank",
            "Dagger",
            "dagger",
            50.0,
            (0.0, 58.0, 41.0),
            &[("ColdMin", 30.0), ("ColdMax", 56.0)],
            1.85,
            15.0,
            14.0,
            None,
            None,
        ),
        (
            "Runeforged Crone Knife",
            "Dagger",
            "dagger",
            48.0,
            (0.0, 55.0, 55.0),
            &[("PhysicalMin", 20.0), ("PhysicalMax", 41.0), ("ColdMin", 7.0), ("ColdMax", 14.0)],
            1.80,
            17.0,
            14.0,
            None,
            None,
        ),
        (
            "Runeforged Bloodletting Dagger",
            "Dagger",
            "dagger",
            50.0,
            (0.0, 58.0, 41.0),
            &[("PhysicalMin", 20.0), ("PhysicalMax", 53.0)],
            1.70,
            16.0,
            14.0,
            None,
            Some("Ambushing Hits with this Weapon inflict Corrupted Blood on Hit equal to (21-37)% of Damage dealt"),
        ),
    ];
    for (name, item_type, tag, dlvl, (req_str, req_dex, req_int), dmg, aps, crit, range, reload, implicit) in verisium_weapons {
        bases.entry(name.to_string()).or_insert_with(|| {
            let damage = dmg.iter().map(|(k, v)| ((*k).to_string(), *v)).collect();
            Arc::new(BaseInfo {
                name: name.to_string(),
                item_type: item_type.into(),
                tags: vec![tag.into()],
                implicit: implicit.map(str::to_string),
                req_str,
                req_dex,
                req_int,
                req_level: Some(dlvl),
                weapon: Some(BaseWeapon {
                    damage,
                    attack_rate_base: aps,
                    crit_chance_base: crit,
                    range,
                    reload_time_base: reload,
                }),
                ..Default::default()
            })
        });
    }

    // 4. New 1.0.1 `Bat Idol` augment (`Metadata/Items/SoulCores/IdolBat`, dlvl 65, req 50,
    //    `Limited to: 1` `GenericLimit1`, Boots & Sceptre slots).
    runes.entry("Bat Idol".into()).or_insert_with(|| {
        let mut slots = BTreeMap::new();
        slots.insert(
            "boots".into(),
            RuneInfo {
                name: "Bat Idol".into(),
                category: "boots".into(),
                kind: "Idol".into(),
                level_req: 50.0,
                local_mod: false,
                lines: vec!["Drop Blood Ground while moving, dealing 25% of your maximum Life per second as Physical Damage".into()],
                stat_order: vec![0.0],
                bonded_lines: vec!["Regenerate 2% of maximum Life per second while Sprinting".into()],
                bonded_stat_order: vec![0.0],
                limit: Some(1.0),
                limit_id: Some("GenericLimit1".into()),
                can_socket_in_unique: true,
                can_socket_in_jewellery: false,
                can_socket_in_corrupted: false,
            },
        );
        slots.insert(
            "sceptre".into(),
            RuneInfo {
                name: "Bat Idol".into(),
                category: "sceptre".into(),
                kind: "Idol".into(),
                level_req: 50.0,
                local_mod: false,
                lines: vec!["Minions Leech 8% of Physical Attack Damage as Life".into()],
                stat_order: vec![0.0],
                bonded_lines: vec!["Minions Leeching Life from their Hits also causes you to Leech 25% of that much Life".into()],
                bonded_stat_order: vec![0.0],
                limit: Some(1.0),
                limit_id: Some("GenericLimit1".into()),
                can_socket_in_unique: true,
                can_socket_in_jewellery: false,
                can_socket_in_corrupted: false,
            },
        );
        slots
    });
}

/// Convert a pack value to JSON (helper for config option metadata).
pub(crate) fn value_json(pack: &Pack, v: &Value) -> J {
    v.to_json(pack.symbols())
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// A `GameData` with no pack content (unit tests of pipeline helpers).
    pub(crate) fn empty_game() -> GameData {
        GameData {
            pack_hash: String::new(),
            game_version: String::new(),
            character: BTreeMap::new(),
            game: BTreeMap::new(),
            misc: BTreeMap::new(),
            weapon_types: BTreeMap::new(),
            monster_accuracy: Vec::new(),
            bases: BTreeMap::new(),
            runes: BTreeMap::new(),
            classes: BTreeMap::new(),
            config: ConfigSchema::default(),
            combat: CombatData::default(),
            minion: MinionTables::default(),
            init_db_cache: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_sequence_helpers_follow_lua_tables() {
        let a = serde_json::json!([1, 2, 3]);
        assert_eq!(jnums(Some(&a)), vec![1.0, 2.0, 3.0]);
        let o = serde_json::json!({"1": "x", "2": "y", "statOrder": [5]});
        assert_eq!(jseq(Some(&o)).len(), 2);
        assert_eq!(jstr(o.get("1")), Some("x".into()));
        assert_eq!(jnum(None), None);
        let m = serde_json::json!({"a": 1, "b": "s"});
        assert_eq!(jmap(Some(&m)).len(), 1);
        let b = BaseInfo { tags: vec!["sceptre".into()], ..Default::default() };
        assert!(b.has_tag("sceptre") && !b.has_tag("wand"));
    }

    #[test]
    fn combat_data_decodes_tables_ailments_and_boss_means() {
        let misc = serde_json::json!({"monsterArmourTable": [10, 20, 30], "monsterPoiseThresholdTable": [5]});
        let lua = serde_json::json!({
            "nonDamagingAilment": {"Shock": {"associatedType": "Lightning", "default": 20, "duration": 8, "max": 100, "min": 20, "precision": 0}},
            "defaultAilmentDamageTypes": {"Poison": {"DamageType": "Chaos", "ScalesFrom": {"Chaos": true, "Physical": true}}},
            "buildupTypes": {"Pin": {"ScalesFrom": []}},
            "unarmedWeaponData": {"0": {"AttackRate": 1.65, "CritChance": 5, "PhysicalMin": 2, "PhysicalMax": 6}}
        });
        let bosses = serde_json::json!({"A": {"armourMult": 50, "evasionMult": 0, "isUber": true}, "B": {"armourMult": 0, "evasionMult": 100, "isUber": false}});
        let c = CombatData::decode(&misc, &lua, &bosses);
        assert_eq!((CombatData::at(&c.monster_armour, 2.0), CombatData::at(&c.monster_armour, 0.0), CombatData::at(&c.monster_armour, 9.0)), (20.0, 0.0, 0.0));
        assert_eq!(c.non_damaging["Shock"].default, Some(20.0));
        assert_eq!(c.ailment_damage_type["Poison"], "Chaos");
        assert_eq!(c.ailment_scales_from["Poison"], vec!["Chaos".to_string(), "Physical".to_string()]);
        assert!(c.buildup_scales_from["Pin"].is_empty());
        assert_eq!(c.unarmed["0"].physical_max, 6.0);
        assert_eq!((c.boss_armour_mean, c.boss_evasion_mean), ([125.0, 150.0], [150.0, 100.0]));
    }
}
