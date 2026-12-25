//! Minions, spectres, companions and totems as actors (docs/specs/CAP-07 §4, §6.1–6.4, §6.7).
//!
//! A minion-creating active skill yields a [`MinionSetup`] (everything `initMinionModDB` and
//! `addMinionModifiers` read from the summoning skill, extracted from the pass-1 skill set) and
//! a [`MinionActor`] (template, level, base stats, weapon). During `perform` the main skill's
//! minion becomes `env.minion` ([`MinionState`]): its ModDB is built at the start of the
//! pipeline ([`init_minion_mod_db`]), receives `MinionModifier` payloads after the player's
//! attributes ([`add_minion_modifiers`]), the player's buffs / auras / `AllyPresence` couplings
//! after the buff step, and runs through the ordinary CAP-08 stage functions in a minion env
//! ([`with_minion_env`]) whose parent is the player ModDB, in the order of CAP-07 §6.7.
//!
//! Base-stat formulas reproduce PoB2's rounding points exactly; [`template_base_stats`] is a
//! pure helper over the pack's templates and tables (CAP-07 §10.4 template sweep).

use std::collections::BTreeMap;

use pob2_data::model::Monster;
use pob2_data::{Diagnostic, Pack};
use pob2_mods::{Lit, ListPayload, Mod, ModDB, ModFlags, ModKind, ModValue, QueryConfig};
use serde_json::Value as J;

use pob2_model::BuildDoc;

use crate::buffs::SkillEffects;
use crate::config::ConfigContext;
use crate::constants::{CombatData, GameData, MinionTables};
use crate::gem::{GrantedEffect, SkillCatalog};
use crate::offence::{offence_on, OffenceResult};
use crate::perform::{ActorWeapons, Env, MainSkillFacts, Output};
use crate::skills::{build_minion_skill, ActiveSkill, MinionSkillCtx, SkillCfg, SkillContext, SkillOptions};

/// Capability id of the diagnostics raised here.
pub(crate) const CAP07: &str = "CAP-07";

/// Actor kinds a summoning skill can create (CAP-07 §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum MinionKind {
    /// `Data/Minions.lua` template selected by the skill's `minionList`.
    #[default]
    Minion,
    /// `Data/Spectres.lua` monster selected by the gem's `minion_choice` (`Spectre: …`).
    Spectre,
    /// A spectre / beast template summoned as a companion (`Companion: …`, `summonBeast`).
    Companion,
    /// A totem (`totemLevel = minionLevelTable[totem skill level]`).
    Totem,
}

impl MinionKind {
    /// Spectres and companions use monster damage and the hidden damage fixup.
    pub fn monster_damage(self) -> bool {
        matches!(self, MinionKind::Spectre | MinionKind::Companion)
    }

    /// The kind of a summoning effect by its name (`^Spectre` / `^Companion` with a minion list).
    pub fn of_effect(eff: &GrantedEffect) -> MinionKind {
        let listed = eff.minion_list_present || !eff.minion_list.is_empty();
        if listed && eff.name.starts_with("Spectre") {
            MinionKind::Spectre
        } else if listed && eff.name.starts_with("Companion") {
            MinionKind::Companion
        } else {
            MinionKind::Minion
        }
    }
}

/// A minion / spectre template decoded from the pack (CAP-07 §4.2).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MinionTemplate {
    /// Minion key (`RaisedSkeletonWarriors`) or spectre metadata id.
    pub id: String,
    pub name: String,
    pub life: f64,
    pub energy_shield: Option<f64>,
    pub armour: Option<f64>,
    pub evasion: Option<f64>,
    /// Fire, Cold, Lightning, Chaos.
    pub resists: [f64; 4],
    pub companion_resists: [f64; 4],
    pub damage: f64,
    pub damage_spread: f64,
    pub attack_time: f64,
    pub base_damage_ignores_attack_speed: bool,
    pub crit_chance: f64,
    pub attack_range: Option<f64>,
    pub weapon_type1: Option<String>,
    pub weapon_type2: Option<String>,
    pub skill_list: Vec<String>,
    pub mod_list: Vec<Mod>,
    pub monster_tags: Vec<String>,
    pub limit: Option<String>,
    pub hostile: bool,
    pub spectre_reservation: Option<f64>,
    pub companion_reservation: Option<f64>,
}

/// Number field of a template's `stats` JSON.
fn snum(stats: &J, key: &str) -> Option<f64> {
    stats.get(key).and_then(J::as_f64)
}

impl MinionTemplate {
    /// Decode a pack monster (`stats` JSON carries resists, armour, evasion, speeds, modList).
    pub fn from_monster(pack: &Pack, m: &Monster) -> MinionTemplate {
        let stats = m.stats.to_json(pack.symbols());
        let id = pack.str(m.id).to_string();
        // `fireResist` … / `companionFireResist` … (lower camel case like Data/Spectres.lua).
        let res = |p: &str| ["Fire", "Cold", "Lightning", "Chaos"].map(|e| {
            let key = if p.is_empty() { format!("{}Resist", e.to_lowercase()) } else { format!("{p}{e}Resist") };
            snum(&stats, &key).unwrap_or(0.0)
        });
        let mod_list = stats
            .get("modList")
            .and_then(J::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| crate::gem::mod_from_ir(v, &id))
            .map(|mut x| {
                // `Data/Minions.lua` mods carry no source (`mod(...)` without one).
                x.source_label = None;
                x
            })
            .collect();
        MinionTemplate {
            name: pack.str(m.name).to_string(),
            life: m.life,
            energy_shield: snum(&stats, "energyShield"),
            armour: snum(&stats, "armour"),
            evasion: snum(&stats, "evasion"),
            resists: res(""),
            companion_resists: res("companion"),
            damage: m.damage,
            damage_spread: snum(&stats, "damageSpread").unwrap_or(0.0),
            attack_time: snum(&stats, "attackTime").unwrap_or(1.0),
            base_damage_ignores_attack_speed: stats.get("baseDamageIgnoresAttackSpeed").and_then(J::as_bool).unwrap_or(false),
            crit_chance: snum(&stats, "critChance").unwrap_or(0.0),
            attack_range: snum(&stats, "attackRange"),
            weapon_type1: stats.get("weaponType1").and_then(J::as_str).map(str::to_string),
            weapon_type2: stats.get("weaponType2").and_then(J::as_str).map(str::to_string),
            skill_list: m.skill_list.iter().map(|s| pack.str(*s).to_string()).collect(),
            mod_list,
            monster_tags: m.monster_tags.iter().map(|s| pack.str(*s).to_string()).collect(),
            // Data.lua: `spectre.limit = "ActiveSpectreLimit"` for every Data/Spectres.lua entry.
            limit: if m.kind == pob2_data::model::MonsterKind::Spectre {
                Some("ActiveSpectreLimit".into())
            } else {
                stats
                    .get("limit")
                    .and_then(J::as_str)
                    .map(str::to_string)
                    .or_else(|| match id.as_str() {
                        "RavenousSwarm" => Some("ActiveRavenousSwarmLimit".into()),
                        "SummonedHellhound" => Some("ActiveInfernalHoundLimit".into()),
                        _ => None,
                    })
            },
            hostile: stats.get("hostile").and_then(J::as_bool).unwrap_or(false),
            spectre_reservation: m.spectre_reservation,
            companion_reservation: m.companion_reservation,
            id,
        }
    }

    /// `env.data.minions[id]`: a minion key, else a spectre metadata id.
    pub fn lookup(pack: &Pack, id: &str) -> Option<MinionTemplate> {
        pack.minion(id).or_else(|| pack.spectre(id)).map(|m| MinionTemplate::from_monster(pack, m))
    }
}

/// Inputs of the minion level rule (CAP-07 §6.1), in PoB's precedence order.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LevelInputs {
    /// `skillData.minionLevelIsEnemyLevel`.
    pub is_enemy_level: bool,
    pub enemy_level: f64,
    /// `minionLevelIsTriggeredSkillLevel` with the triggering support's `activeSkillLevel`.
    pub triggered_skill_level: Option<u32>,
    /// `skillData.minionLevelIsPlayerLevel` (a level cap).
    pub player_level_cap: Option<f64>,
    pub character_level: f64,
    /// `skillData.minionLevel`.
    pub explicit: Option<f64>,
    /// The summoning skill's gem level (`activeEffect.level`).
    pub gem_level: u32,
}

/// Minion level (CAP-07 §6.1): enemy level, triggered-skill level, capped player level,
/// explicit level, `minionLevelTable[gem level]`, else 1; clamped to 1..=100. A gem level past
/// the table falls to 1 like the oracle and yields `minion.level_table_exhausted` (warning).
pub fn resolve_level(tables: &MinionTables, inp: &LevelInputs, subject: &str) -> (f64, Option<Diagnostic>) {
    let mut diag = None;
    let level = if inp.is_enemy_level {
        inp.enemy_level
    } else if let Some(l) = inp.triggered_skill_level.and_then(|l| tables.level_for_gem(l)) {
        l
    } else if let Some(cap) = inp.player_level_cap {
        f64::min(inp.character_level, cap)
    } else if let Some(l) = inp.explicit {
        l
    } else if let Some(l) = tables.level_for_gem(inp.gem_level) {
        l
    } else {
        diag = Some(Diagnostic::warning("minion.level_table_exhausted", CAP07, subject, format!("gem level {} is past the {}-entry minionLevelTable; the minion is level 1 as in PoB2", inp.gem_level, tables.level_table.len())).with_data(serde_json::json!({"gem_level": inp.gem_level})));
        1.0
    };
    (level.clamp(1.0, 100.0), diag)
}

/// Totem level: `minionLevelTable[totem skill level] or 1` (CAP-07 §4.1).
pub fn totem_level(tables: &MinionTables, skill_level: u32) -> f64 {
    tables.level_for_gem(skill_level).unwrap_or(1.0)
}

/// Minion skill level (CAP-07 §6.1): with more than one level row, the highest row whose
/// `levelRequirement ≤ minion level` (PoB walks rows upward and stops at the first that is too
/// high); a single-row skill stays at level 1.
pub fn minion_skill_level(effect: &GrantedEffect, minion_level: f64) -> u32 {
    let border = effect.level_border();
    if border <= 1 {
        return 1;
    }
    let mut level = 1;
    for l in 1..=border {
        let req = effect.level(l).and_then(|r| r.get("levelRequirement")).unwrap_or(0.0);
        if req > minion_level {
            break;
        }
        level = l;
    }
    level
}

/// `round(x, places)` (PoB `round`: half away from zero at the given precision).
fn round_to(x: f64, places: i32) -> f64 {
    let p = libm::pow(10.0, places as f64);
    libm::floor(x * p + 0.5) / p
}

/// Hidden damage fixup (CAP-07 §6.2): for monster-damage minions
/// `round(monsterAllyDamageTable[level] / damageTable[level] × SpectreBeastDamageFixup, 2) − 1`,
/// else 0.
pub fn hidden_damage_fixup(game: &GameData, level: f64, monster_damage: bool) -> f64 {
    if !monster_damage {
        return 0.0;
    }
    let t = &game.minion;
    let fixup = game.misc.get("SpectreBeastDamageFixup").copied().unwrap_or(1.25);
    let d = CombatData::at(&t.monster_damage, level);
    if d == 0.0 {
        return 0.0;
    }
    round_to(CombatData::at(&t.ally_damage, level) / d * fixup, 2) - 1.0
}

/// Base stats of a template at a level (CAP-07 §6.2), with PoB2's rounding points.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BaseStats {
    pub level: f64,
    /// `floor(lifeTable[level] × life [× mapLevelLifeMult])` (Life BASE).
    pub life: f64,
    /// `LifeConvertToEnergyShield` BASE (`energyShield × 100`), when the template has ES.
    pub life_to_energy_shield: Option<f64>,
    /// `round(monsterArmourTable[level] × armour)`.
    pub armour: f64,
    /// `round(monsterEvasionTable[level] × evasion)`.
    pub evasion: f64,
    pub hidden_damage_fixup: f64,
    /// `floor(damageTable[level]) × damage [× attackTime]`.
    pub base_damage: f64,
    /// `floor(base × (1 ∓ damageSpread))`.
    pub physical_min: f64,
    pub physical_max: f64,
    /// `1 / attackTime`.
    pub attack_rate: f64,
}

/// Pure base stats of a pack template (CAP-07 §6.2, §10.4): `template` is a minion key or a
/// spectre metadata id. `None` when the pack has no such template.
pub fn template_base_stats(pack: &Pack, game: &GameData, kind: MinionKind, template: &str, level: f64, enemy_level: f64) -> Option<BaseStats> {
    MinionTemplate::lookup(pack, template).map(|t| base_stats(game, kind, &t, level, enemy_level))
}

/// [`template_base_stats`] over a decoded template.
pub fn base_stats(game: &GameData, kind: MinionKind, t: &MinionTemplate, level: f64, enemy_level: f64) -> BaseStats {
    let tb = &game.minion;
    let monster_damage = kind.monster_damage();
    let life_table = if t.hostile { &tb.monster_life } else { &tb.ally_life };
    let mut life = CombatData::at(life_table, level) * t.life;
    if t.hostile {
        life *= tb.map_level_life_mult.get(&(enemy_level as u32)).copied().unwrap_or(1.0);
    }
    let damage_table = if monster_damage || t.hostile { &tb.monster_damage } else { &tb.ally_damage };
    let mut damage = libm::floor(CombatData::at(damage_table, level)) * t.damage;
    if !t.base_damage_ignores_attack_speed {
        damage *= t.attack_time;
    }
    BaseStats {
        level,
        life: libm::floor(life),
        life_to_energy_shield: t.energy_shield.map(|es| es * 100.0),
        armour: round_to(CombatData::at(&game.combat.monster_armour, level) * t.armour.unwrap_or(1.0), 0),
        evasion: round_to(CombatData::at(&game.combat.monster_evasion, level) * t.evasion.unwrap_or(1.0), 0),
        hidden_damage_fixup: hidden_damage_fixup(game, level, monster_damage),
        base_damage: damage,
        physical_min: libm::floor(damage * (1.0 - t.damage_spread)),
        physical_max: libm::floor(damage * (1.0 + t.damage_spread)),
        attack_rate: 1.0 / t.attack_time,
    }
}

/// `minion.weaponData1` of a template (CAP-07 §4.3).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MinionWeapon {
    /// `weaponType1 or "None"`, or the player's weapon type when the minion uses it.
    pub weapon_type: String,
    pub attack_rate: f64,
    pub crit_chance: f64,
    pub physical_min: f64,
    pub physical_max: f64,
    pub range: Option<f64>,
    /// The minion wields the player's weapon (bow + quiver, The Iron Mass, `minionUses`).
    pub from_player: bool,
    /// Every `<Type>Min|Max` of the weapon (the player's weapon damage table when the minion
    /// wields it; otherwise the template's physical range).
    pub damage: BTreeMap<String, f64>,
    /// `AttackSpeedInc` of a player weapon (0 for template weapons).
    pub attack_speed_inc: f64,
}

impl MinionWeapon {
    /// `minion.weaponData1` as the offence `source` table of an attack pass.
    pub fn source(&self) -> BTreeMap<String, f64> {
        let mut m = self.damage.clone();
        m.entry("PhysicalMin".into()).or_insert(self.physical_min);
        m.entry("PhysicalMax".into()).or_insert(self.physical_max);
        m.insert("AttackRate".into(), self.attack_rate);
        m.insert("CritChance".into(), self.crit_chance);
        if self.from_player {
            m.insert("AttackSpeedInc".into(), self.attack_speed_inc);
        }
        if let Some(r) = self.range {
            m.insert("Range".into(), r);
        }
        m
    }
}

/// A minion actor (CAP-07 §4.3): immutable per env.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MinionActor {
    pub kind: MinionKind,
    /// Shared with the catalog's pre-decoded template (no per-build decode or clone).
    pub template: std::sync::Arc<MinionTemplate>,
    pub level: f64,
    pub base: BaseStats,
    pub weapon: MinionWeapon,
    /// `minion.weaponData2.type` (only set when the minion uses the player's off-hand).
    pub weapon2_type: Option<String>,
    /// The minion's skill ids (`minionData.skillList` filtered by `minionList`) plus
    /// `ExtraMinionSkill` grants.
    pub skill_list: Vec<String>,
    /// 1-based `skillMinionSkill`, clamped to the list.
    pub main_skill_index: usize,
    /// `getActiveSkillCount` of the summoning skill.
    pub count: f64,
    pub diagnostics: Vec<Diagnostic>,
}

/// A derived actor (CAP-07 §4.4): the Infernal Legion ignite of a minion.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DerivedActor {
    /// `"<skill display name> (Infernal Legion)"`.
    pub id: String,
    /// Socket group of the owning minion.
    pub owner_group: usize,
    /// `InfernalLegion`.
    pub skill_id: String,
    pub count: f64,
    /// Offence outputs of the IL skill on the minion (`IgniteDPS`, `AverageHit = 0`,
    /// `TotalDPS = 0`, …); empty until the minion's offence runs.
    pub outputs: Output,
}

/// Summoning-skill facts of one minion group (pass 1), everything the minion stages read from
/// the summoning skill (CAP-07 §6.3).
#[derive(Debug, Clone, PartialEq)]
pub struct MinionSetup {
    pub group: usize,
    pub skill_id: String,
    pub skill_display_name: String,
    pub actor: MinionActor,
    /// `activeSkill.extraSkillModList` (step 1).
    pub extra_skill_mods: Vec<Mod>,
    /// `MinionModifier` payloads of the summoning skill's ModDB after the type filter (step 5).
    pub minion_modifiers: Vec<Mod>,
    /// `skillTypes[SkillType.Companion]`.
    pub companion: bool,
    /// `skillFlags.summonBeast` (companion resist columns).
    pub summon_beast: bool,
    /// `skillFlags.spectre`.
    pub spectre: bool,
    /// `skillTypes[SkillType.MinionsAreUndamagable]`.
    pub undamageable: bool,
    pub disabled: bool,
    /// `skillData.minionUseBowAndQuiver`.
    pub use_bow_and_quiver: bool,
    /// `grantedEffect.minionUses` slots.
    pub uses: Vec<String>,
    /// The summoning skill's cfg (for `MinionModifier` lists of buff mod lists).
    pub skill_cfg: SkillCfg,
    /// `minion.mainSkill` facts for the minion's combat conditions.
    pub main_skill: Option<MainSkillFacts>,
    /// Derived actors of the minion (Infernal Legion).
    pub derived: Vec<DerivedActor>,
    /// `minionData.limit` facts of the summoning skill (CalcPerform skill loop).
    pub limit: Option<MinionLimit>,
    /// PoE2 1.0 meta minions (e.g. Summon Demon Magus): socketed spell gem levels keyed by
    /// granted effect ID so `build_minion_skill` caps the minion's spell level to the socketed gem.
    pub socketed_skill_levels: BTreeMap<String, u32>,
    /// PoE2 1.0 `Summon Squire` (`SquireCompanionPlayer`) companion setup, when this minion is a
    /// Squire evaluated by [`crate::squire::evaluate_squire`].
    pub squire: Option<crate::squire::SquireSetup>,
}

/// The summoning skill's `minionData.limit` terms (CalcPerform skill loop, CAP-07 §6.4).
#[derive(Debug, Clone, PartialEq)]
pub struct MinionLimit {
    /// `minionData.limit` (`ActiveSkeletonLimit`, `ActiveSpectreLimit`, …).
    pub name: String,
    /// `skillModList:Sum("BASE", nil, limit)`.
    pub base: f64,
    /// `calcLib.val(skillModList, limit) × skillModList:More(skillCfg, "ActiveMinionLimit")`.
    pub scaled: f64,
}

/// `env.minion` while `perform` runs it.
#[derive(Debug, Clone)]
pub struct MinionState {
    /// Index into `env.minion_setups`.
    pub setup: usize,
    pub db: ModDB<'static>,
    pub output: Output,
    pub keystones_added: std::collections::BTreeSet<String>,
}

/// The evaluated main-skill minion of a Phase 2 evaluation (`env.minion` + `output.Minion`).
#[derive(Debug, Clone)]
pub struct MinionEvaluation {
    pub group: usize,
    pub skill_id: String,
    pub actor: MinionActor,
    pub derived: Vec<DerivedActor>,
    /// `output.Minion` (pools, defences, recovery, and the offence of the minion's main skill:
    /// `Speed`, `AverageHit`, `TotalDPS`, `CombinedDPS`, ailment DPS, …) plus `LifeInc` /
    /// `LifeMore` / `LifeNetScaling` (`Sum("INC", "Life")`, `More("Life")`, their product).
    pub output: Output,
    /// `minion.mainSkill` effect id, when the minion's skills were built.
    pub main_skill_id: Option<String>,
    /// The minion main skill's full offence result (per-hand outputs, final skill flags).
    pub offence: Option<crate::offence::OffenceResult>,
    /// Minion ModDB rows (inheritance ground truth for breakdowns).
    pub mod_db: ModDB<'static>,
    /// `env.player.modDB` after `perform`: the minion store's `actor.parent` / `actor.player`.
    pub parent_db: ModDB<'static>,
    /// `env.enemy.modDB` after `perform`: the minion store's `actor.enemy`.
    pub enemy_db: ModDB<'static>,
}

impl MinionEvaluation {
    /// `output.Minion[key]`.
    pub fn get(&self, key: &str) -> Option<f64> {
        self.output.get(key)
    }

    /// `minion.modDB:Sum(kind, nil, stat)` / `:More(nil, stat)`: a `cfg = nil` query that still
    /// sees the store's actor (`actor = "parent"` / `"enemy"` tags read the player / enemy
    /// ModDB, e.g. Muster's `Multiplier:PersistentMinionTypes` on the parent).
    pub fn query(&self, kind: ModKind, stat: &str) -> f64 {
        let q = minion_store_cfg(&self.parent_db, &self.enemy_db);
        match kind {
            ModKind::More => self.mod_db.more(&q, &[stat]),
            k => self.mod_db.sum(k, &q, &[stat]),
        }
    }
}

/// The empty cfg of a minion ModDB query with the minion store's actor (`actor.parent` and
/// `actor.player` = the player, `actor.enemy` = the enemy).
fn minion_store_cfg<'a>(player: &'a ModDB<'a>, enemy: &'a ModDB<'a>) -> QueryConfig<'a> {
    QueryConfig { actors: pob2_mods::ActorCtx { enemy: Some(enemy), parent: Some(player), player: Some(player), ..Default::default() }, ..QueryConfig::new() }
}

/// `skillData[key]` truth.
fn data_flag(s: &ActiveSkill<'_>, key: &str) -> bool {
    s.skill_data.get(key).is_some_and(|v| *v != 0.0)
}

/// Facts of a minion skill effect for the minion's combat conditions (`minion.mainSkill`).
pub fn minion_skill_facts(cat: &SkillCatalog, eff: &GrantedEffect) -> MainSkillFacts {
    let flags: Vec<&str> = eff.stat_sets.first().map(|s| s.base_flags.iter().map(String::as_str).collect()).unwrap_or_default();
    let f = |n: &str| flags.contains(&n);
    let t = |n: &str| cat.skill_types.has(&eff.skill_types, n);
    MainSkillFacts {
        attack: f("attack"),
        spell: f("spell"),
        hit: f("hit")
            || t("Attack")
            || t("Damage")
            || t("Projectile")
            || (t("Spell") && eff.stat_sets.first().is_some_and(|s| s.stats.iter().any(|st| st.starts_with("spell_minimum_base_") && st.ends_with("_damage")))),
        minion: true,
        duration: f("duration"),
        totem: f("totem"),
        trap: f("trap"),
        mine: f("mine"),
        triggered: t("Triggered"),
        movement: t("Movement"),
        channel: t("Channel"),
        vaal: t("Vaal"),
        bear: t("Bear"),
        wolf: t("Wolf"),
        wyvern: t("Wyvern"),
    }
}

/// The `MinionModifier` payloads of a value list, filtered by optional minion `type`.
pub fn minion_modifier_payloads(values: Vec<ModValue>, minion_type: &str) -> Vec<Mod> {
    values
        .into_iter()
        .filter_map(|v| match v {
            ModValue::List(ListPayload::Wrapped { inner, fields }) => {
                let ok = match fields.get("type") {
                    None | Some(Lit::Nil) => true,
                    Some(Lit::Str(t)) => t == minion_type,
                    Some(_) => false,
                };
                ok.then_some(*inner)
            }
            _ => None,
        })
        .collect()
}

/// `modList:List(skillCfg, "MinionModifier")` filtered by minion `type` over a skill ModDB and
/// its parents, in `List` order: untagged payloads are type-checked in place and only the
/// matching inner mods are cloned (CAP-07 §10.6); tagged rows go through the tag evaluator.
pub fn skill_minion_modifiers(db: &ModDB<'_>, q: &QueryConfig<'_>, minion_type: &str) -> Vec<Mod> {
    let type_ok = |fields: &BTreeMap<String, Lit>| match fields.get("type") {
        None | Some(Lit::Nil) => true,
        Some(Lit::Str(t)) => t == minion_type,
        Some(_) => false,
    };
    if q.source.is_some() {
        // Source-filtered cfg: exact `List` semantics.
        return minion_modifier_payloads(db.list(q, &["MinionModifier"]), minion_type);
    }
    let mut out = Vec::new();
    let mut layer = Some(db);
    while let Some(d) = layer {
        for m in d.mods("MinionModifier") {
            if m.kind != ModKind::List || !q.flags.contains(m.flags) || !pob2_mods::KeywordFlags::matches(q.keyword_flags, m.keyword_flags) {
                continue;
            }
            if m.tags.is_empty() {
                if let ModValue::List(ListPayload::Wrapped { inner, fields }) = &m.value {
                    if type_ok(fields) {
                        out.push(inherit_source((**inner).clone(), m));
                    }
                }
            } else if let Some(ModValue::List(ListPayload::Wrapped { inner, fields })) = db.eval_mod(m, q) {
                if type_ok(&fields) {
                    out.push(inherit_source(*inner, m));
                }
            }
        }
        layer = d.parent();
    }
    out
}

/// Own-layer-only [`skill_minion_modifiers`]: collects `MinionModifier` payloads from `db`'s
/// own skill layer without reading `db.parent()` (the player ModDB), so Pass 1 does not depend
/// on player/tree `MinionModifier`s; Pass 2 merges the player layer in [`perform_after_attribs`].
pub(crate) fn skill_minion_modifiers_own_pub(db: &ModDB<'_>, q: &QueryConfig<'_>, minion_type: &str) -> Vec<Mod> {
    skill_minion_modifiers_own(db, q, minion_type)
}

fn skill_minion_modifiers_own(db: &ModDB<'_>, q: &QueryConfig<'_>, minion_type: &str) -> Vec<Mod> {
    if q.source.is_some() {
        return minion_modifier_payloads(db.list(q, &["MinionModifier"]), minion_type);
    }
    let type_ok = |fields: &BTreeMap<String, Lit>| match fields.get("type") {
        None | Some(Lit::Nil) => true,
        Some(Lit::Str(t)) => t == minion_type,
        Some(_) => false,
    };
    let mut out = Vec::new();
    for m in db.mods("MinionModifier") {
        if m.kind != ModKind::List || !q.flags.contains(m.flags) || !pob2_mods::KeywordFlags::matches(q.keyword_flags, m.keyword_flags) {
            continue;
        }
        if m.tags.is_empty() {
            if let ModValue::List(ListPayload::Wrapped { inner, fields }) = &m.value {
                if type_ok(fields) {
                    out.push(inherit_source((**inner).clone(), m));
                }
            }
        } else if let Some(ModValue::List(ListPayload::Wrapped { inner, fields })) = db.eval_mod(m, q) {
            if type_ok(&fields) {
                out.push(inherit_source(*inner, m));
            }
        }
    }
    out
}

/// `addMinionModifiers(modList, skillCfg, minion)`: add every `MinionModifier` payload whose
/// optional `type` matches the minion.
pub fn add_minion_modifiers(db: &mut ModDB<'_>, payloads: &[Mod]) {
    db.add_list(payloads.iter().cloned());
}

/// `modLib.setSource` also stamps the wrapped `value.mod`: a payload without its own source
/// carries the outer mod's (e.g. a jewel's `Item:<slot>:<name>`).
fn inherit_source(mut inner: Mod, outer: &Mod) -> Mod {
    if inner.source_label.as_deref().is_none_or(str::is_empty) {
        inner.source_label = outer.source_label.clone();
    }
    inner
}

/// `MinionModifier` payloads inside a plain mod list (`modList:List(skillCfg, …)` over a list
/// with no actor: outer tags see no conditions).
pub fn list_minion_modifiers(mods: &[Mod], cfg: &SkillCfg, minion_type: &str) -> Vec<Mod> {
    let mm: Vec<Mod> = mods.iter().filter(|m| m.name == "MinionModifier" && m.kind == ModKind::List).cloned().collect();
    if mm.is_empty() {
        return Vec::new();
    }
    let mut db = ModDB::new();
    db.add_list(mm);
    minion_modifier_payloads(cfg.with(|q| db.list(q, &["MinionModifier"])), minion_type)
}

/// `createMinionSkills` skill ids (CAP-07 §5 `minion_skills`): the template's `skillList`
/// entries the pack defines, then each `ExtraMinionSkill` grant of the summoning skill whose
/// optional `minionList` names this minion type (in `List` order, duplicates kept like PoB);
/// `MeleeAtAnimationSpeed` when nothing remains.
pub fn minion_skill_ids(cat: &SkillCatalog, template: &MinionTemplate, minion_type: &str, env: &Env<'_>, s: &ActiveSkill<'_>) -> Vec<String> {
    let mut ids: Vec<String> = template.skill_list.iter().filter(|id| cat.effect(id).is_some()).cloned().collect();
    let extra = s.cfg.with(|q| {
        let mut q = *q;
        q.actors = crate::offence::Off::actors(env);
        s.skill_mod_db.list(&q, &["ExtraMinionSkill"])
    });
    for v in extra {
        let ModValue::List(ListPayload::Custom(t)) = v else { continue };
        let listed = match t.get("minionList") {
            None | Some(Lit::Nil) => true,
            Some(Lit::Table(l)) => l.seq.iter().chain(l.map.values()).any(|x| x.as_str() == Some(minion_type)),
            Some(_) => false,
        };
        if let (true, Some(id)) = (listed, t.get("skillId").and_then(Lit::as_str)) {
            if cat.effect(id).is_some() {
                ids.push(id.to_string());
            }
        }
    }
    if ids.is_empty() {
        ids.push("MeleeAtAnimationSpeed".into());
    }
    ids
}

/// The facts of one minion-summoning skill (pass 1; `env` is the pass-1 env whose player ModDB
/// is the skill ModDB's parent). `Err` carries `minion.unknown_minion` / `minion.unknown_spectre`
/// (error): the group yields no actor.
pub fn build_minion_setup(_pack: &Pack, game: &GameData, cat: &SkillCatalog, env: &Env<'_>, s: &ActiveSkill<'_>) -> Option<Result<MinionSetup, Diagnostic>> {
    let minion_type = s.minion.as_deref()?;
    let kind = MinionKind::of_effect(s.effect);
    let subject = format!("group {} {}", s.group, s.effect.id);
    let Some(template) = cat.template(minion_type).cloned() else {
        let code = if kind == MinionKind::Minion { "minion.unknown_minion" } else { "minion.unknown_spectre" };
        return Some(Err(Diagnostic::error(code, CAP07, &subject, format!("minion {minion_type:?} is not in the pack; the group yields no minion actor")).with_data(serde_json::json!({"minion": minion_type, "group": s.group}))));
    };
    let mut diagnostics = Vec::new();
    let sd = |k: &str| s.skill_data.get(k).copied().filter(|v| *v != 0.0);
    let inputs = LevelInputs {
        is_enemy_level: data_flag(s, "minionLevelIsEnemyLevel"),
        enemy_level: env.enemy_level,
        triggered_skill_level: None,
        player_level_cap: sd("minionLevelIsPlayerLevel"),
        character_level: env.level,
        explicit: sd("minionLevel"),
        gem_level: s.level,
    };
    let (level, d) = resolve_level(&game.minion, &inputs, &subject);
    diagnostics.extend(d);
    let mut base = base_stats(game, kind, &template, level, env.enemy_level);
    if env.rules.is_1_0() && kind.monster_damage() && !template.hostile {
        // PoE2 1.0.0 standardised Spectre / Tamed Beast damage calculations: the scaling from
        // `monsterDamageTable` to `monsterAllyDamageTable` now sets only their base Physical
        // Attack Damage instead of applying as a global `Damage MORE` ("Hidden Level Scaling")
        // to spells, flat added attack damage, and secondary effects like Infernal Legion
        // (~25% lower at gem lv10, ~55% at lv20, ~70% at lv30 on non-base-attack damage).
        // Summon Spectre carries its separate `active_skill_hidden_minion_damage_+%_final = 25`
        // directly on the gem.
        let t = &game.minion;
        let mut damage = libm::floor(CombatData::at(&t.ally_damage, level)) * template.damage;
        if !template.base_damage_ignores_attack_speed {
            damage *= template.attack_time;
        }
        base.base_damage = damage;
        base.physical_min = libm::floor(damage * (1.0 - template.damage_spread));
        base.physical_max = libm::floor(damage * (1.0 + template.damage_spread));
        base.hidden_damage_fixup = 0.0;
    }
    let player_w1 = env.item("Weapon 1").and_then(|x| x.item.weapon_data.as_ref());
    let use_bow = data_flag(s, "minionUseBowAndQuiver");
    let uses = s.effect.minion_uses.clone();
    let iron_mass = !env.equipment.iron_mass_mods.is_empty() && minion_type == "RaisedSkeleton";
    let player_weapon = |wd: &crate::item::WeaponData| MinionWeapon {
        weapon_type: wd.weapon_type.clone(),
        attack_rate: wd.attack_rate,
        crit_chance: wd.crit_chance,
        physical_min: wd.damage.get("PhysicalMin").copied().unwrap_or(0.0),
        physical_max: wd.damage.get("PhysicalMax").copied().unwrap_or(0.0),
        range: Some(wd.range),
        from_player: true,
        damage: wd.damage.clone(),
        attack_speed_inc: wd.attack_speed_inc,
    };
    let mut weapon = match player_w1 {
        Some(wd) if (use_bow && wd.weapon_type == "Bow") || iron_mass => player_weapon(wd),
        _ => MinionWeapon {
            weapon_type: template.weapon_type1.clone().unwrap_or_else(|| "None".into()),
            attack_rate: base.attack_rate,
            crit_chance: template.crit_chance,
            physical_min: base.physical_min,
            physical_max: base.physical_max,
            range: template.attack_range,
            from_player: false,
            damage: BTreeMap::from([("PhysicalMin".to_string(), base.physical_min), ("PhysicalMax".to_string(), base.physical_max)]),
            attack_speed_inc: 0.0,
        },
    };
    let mut weapon2_type = None;
    if s.effect.minion_has_item_set {
        diagnostics.push(Diagnostic::warning("minion.inheritance_unmodelled", CAP07, &subject, "minion item sets are not modelled; the minion uses no item set"));
    } else {
        if uses.iter().any(|u| u == "Weapon 1") {
            if let Some(wd) = player_w1 {
                weapon = player_weapon(wd);
            }
        }
        if uses.iter().any(|u| u == "Weapon 2") {
            weapon2_type = env.item("Weapon 2").and_then(|x| x.item.weapon_data.as_ref()).map(|wd| wd.weapon_type.clone());
        }
    }
    let skill_list = minion_skill_ids(cat, &template, minion_type, env, s);
    let default_index = if env.rules.is_1_0() && skill_list.len() > 1 && skill_list[0] == "MeleeAtAnimationSpeed" {
        // In PoE2 1.0, mortar/ranged/caster spectres (e.g. Vaal Guard) list the generic
        // `MeleeAtAnimationSpeed` fallback first and their signature skill (e.g. Explosive
        // Grenade) second. When the user/import did not explicitly pick a minion skill, default
        // to the signature skill rather than a melee basic attack.
        let sig_types: Vec<u32> = ["Grenade", "Projectile", "Spell", "Area"].into_iter().filter_map(|t| cat.skill_types.id(t)).collect();
        skill_list
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, id)| {
                id.as_str() != "InfernalLegion"
                    && cat.effect(id).is_some_and(|e| sig_types.iter().any(|t| e.skill_types.contains(t)))
            })
            .map(|(i, _)| i + 1)
            .unwrap_or(1)
    } else {
        1
    };
    let main_skill_index = (s.minion_skill_index.map(|i| i as usize).unwrap_or(default_index)).clamp(1, skill_list.len().max(1));
    let main_skill = skill_list.get(main_skill_index - 1).and_then(|id| cat.effect(id)).map(|e| minion_skill_facts(cat, e));
    let derived = skill_list
        .iter()
        .enumerate()
        .filter(|(i, id)| id.as_str() == "InfernalLegion" && i + 1 != main_skill_index)
        .take(1)
        .map(|_| DerivedActor { id: format!("{} (Infernal Legion)", s.display_name), owner_group: s.group, skill_id: "InfernalLegion".into(), count: 1.0, outputs: Output::default() })
        .collect();
    // Collect only the summoning skill's own-layer `MinionModifier`s in Pass 1; player/tree
    // `MinionModifier`s are merged in Pass 2 (`perform_after_attribs` / `minion_life_pool`) so
    // pure minion-tree edits do not invalidate `Pass1Output` (CAP-09 §6.2).
    let minion_modifiers = s.cfg.with(|q| {
        let mut q = *q;
        q.actors = crate::offence::Off::actors(env);
        skill_minion_modifiers_own(&s.skill_mod_db, &q, minion_type)
    });
    let limit = template.limit.clone().map(|name| {
        let q = QueryConfig { actors: crate::offence::Off::actors(env), ..QueryConfig::new() };
        let db = &s.skill_mod_db;
        let base = db.sum(ModKind::Base, &q, &[&name]);
        let val = if base != 0.0 { base * (1.0 + db.sum(ModKind::Inc, &q, &[&name]) / 100.0) * db.more(&q, &[&name]) } else { 0.0 };
        let more = s.cfg.with(|q| {
            let mut q = *q;
            q.actors = crate::offence::Off::actors(env);
            db.more(&q, &["ActiveMinionLimit"])
        });
        MinionLimit { name, base, scaled: val * more }
    });
    let actor = MinionActor { kind, level, base, weapon, weapon2_type, skill_list, main_skill_index, count: s.active_count, diagnostics, template };
    Some(Ok(MinionSetup {
        group: s.group,
        skill_id: s.effect.id.clone(),
        skill_display_name: s.display_name.clone(),
        extra_skill_mods: s.extra_skill_mod_list.clone(),
        minion_modifiers,
        companion: s.has_type(cat, "Companion"),
        summon_beast: s.flag("summonBeast"),
        spectre: s.flag("spectre"),
        undamageable: s.has_type(cat, "MinionsAreUndamagable") || s.has_type(cat, "MinionsAreUndamageable"),
        disabled: s.disabled.is_some() || s.flag("disable"),
        use_bow_and_quiver: use_bow,
        uses,
        skill_cfg: s.cfg.clone(),
        main_skill,
        derived,
        limit,
        socketed_skill_levels: BTreeMap::new(),
        squire: None,
        actor,
    }))
}

/// `calcs.initModDB` for a minion plus `initMinionModDB` (CAP-07 §6.2) and the first four
/// inheritance steps of §6.3 (template / extra skill mods, Necromantic Talisman and The Iron
/// Mass, bow + quiver and `minionUses` items, rounded attribute grants), in PoB's order.
pub fn init_minion_mod_db(env: &Env<'_>, setup: &MinionSetup) -> ModDB<'static> {
    let a = &setup.actor;
    let t = &a.template;
    let tb = &env.game.minion;
    // `calcs.initModDB(env, modDB)`: the shared base table is the bottom layer. Its mods are
    // the first rows of PoB's minion ModDB; every base value is integral or the only row of its
    // stat, so layered sums / products equal PoB's insertion-order ones.
    let mut db: ModDB<'static> = ModDB::with_parent(env.game.init_db_for((env.mode_buffs, env.mode_combat, env.mode_effective), env.rules));
    db.set_multiplier("Level", a.level);
    let base = |name: &str, kind: ModKind, v: f64, src: &str| crate::perform::sourced(Mod::num(name, kind, v), src);
    db.add_mod(base("Life", ModKind::Base, a.base.life, "Base"));
    if env.rules.is_1_0() && setup.spectre {
        // PoE2 1.0: Bound Spectres have an innate 20% of maximum Life regenerated per second
        // (verified against live in-game tooltips on Plague Harvester and Vaal Guard).
        db.add_mod(base("LifeRegenPercent", ModKind::Base, 20.0, "Spectre"));
    }
    if let Some(es) = a.base.life_to_energy_shield {
        db.add_mod(base("LifeConvertToEnergyShield", ModKind::Base, es, "Base"));
    }
    db.add_mod(base("Armour", ModKind::Base, a.base.armour, "Base"));
    db.add_mod(base("Evasion", ModKind::Base, a.base.evasion, "Base"));
    if env.flag(&["MinionAccuracyEqualsAccuracy"]) {
        let per_dex = env.override_num(&["DexAccBonusOverride"]).unwrap_or_else(|| env.game.misc("AccuracyPerDexBase"));
        db.add_mod(base("Accuracy", ModKind::Base, env.val("Accuracy") + env.val("Dex") * per_dex, "Player"));
    } else {
        let mut m = Mod::flag("CannotBeEvaded");
        m.value = ModValue::Number(1.0);
        db.add_mod(crate::perform::sourced(m, "Minion Attacks always hit"));
    }
    db.add_mod(base("CritMultiplier", ModKind::Base, tb.monster_const("base_critical_hit_damage_bonus") + tb.intrinsic("base_critical_hit_damage_bonus"), "Base"));
    let res = if setup.summon_beast { t.companion_resists } else { t.resists };
    for (i, e) in ["Fire", "Cold", "Lightning", "Chaos"].iter().enumerate() {
        db.add_mod(base(&format!("{e}Resist"), ModKind::Base, res[i], "Base"));
    }
    db.add_mod(base("ProjectileCount", ModKind::Base, 1.0, "Base"));
    db.add_mod(base("PhysicalHeavyStunBuildup", ModKind::More, tb.monster_const("physical_hit_damage_stun_multiplier_+%_final_from_ot"), "Physical Damage"));
    db.add_mod(base("EnemyHeavyStunBuildup", ModKind::More, tb.monster_const("melee_hit_damage_stun_multiplier_+%_final_from_ot"), "Melee Damage").with_flags(ModFlags::MELEE));
    db.add_mod(base("Damage", ModKind::More, a.base.hidden_damage_fixup * 100.0, "Hidden Level Scaling"));
    // Step 1: template modList, summoning skill's extraSkillModList.
    db.add_list(t.mod_list.iter().cloned());
    db.add_list(setup.extra_skill_mods.iter().cloned());
    // Step 2: Necromantic Talisman, The Iron Mass (Raised Skeletons).
    db.add_list(env.equipment.talisman_mods.iter().cloned());
    if t.id == "RaisedSkeleton" {
        db.add_list(env.equipment.iron_mass_mods.iter().cloned());
    }
    // Step 3: bow + quiver, `minionUses` item slots.
    if setup.use_bow_and_quiver {
        if let Some(w1) = env.item("Weapon 1").filter(|x| x.item.weapon_data.as_ref().is_some_and(|w| w.weapon_type == "Bow")) {
            db.add_list(w1.item.mods.iter().cloned());
        }
        if let Some(w2) = env.item("Weapon 2").filter(|x| x.item.item_type == "Quiver") {
            let scale = env.sum(ModKind::Inc, &["EffectOfBonusesFromQuiver"]) / 100.0;
            if scale > 0.0 {
                let label = format!("Many Sources:{}% Quiver Bonus Effect", crate::perform::lua_num(scale * 100.0));
                let list: Vec<Mod> = w2.item.mods.iter().map(|m| crate::perform::sourced(m.clone(), &label)).collect();
                db.scaled_insert(&list, scale, None);
            }
        }
    }
    for slot in &setup.uses {
        if let Some(it) = env.item(slot) {
            db.add_list(it.item.mods.iter().cloned());
        }
    }
    // Step 4: rounded attribute grants (lazily query Str/Dex only when a grant flag is active so
    // `ReadTrace` does not record unused attribute dependencies).
    let r0 = |x: f64| round_to(x, 0);
    let mut cached_str: Option<f64> = None;
    let mut get_str = || *cached_str.get_or_insert_with(|| env.val("Str"));
    if env.flag(&["StrengthAddedToMinions"]) {
        db.add_mod(base("Str", ModKind::Base, r0(get_str()), "Player"));
    }
    if env.flag(&["StrengthAddedToCompanions"]) && setup.companion {
        db.add_mod(base("Str", ModKind::Base, r0(get_str()), "Sturdy Ally"));
    }
    if env.flag(&["HalfStrengthAddedToMinions"]) {
        db.add_mod(base("Str", ModKind::Base, r0(get_str() * 0.5), "Player"));
    }
    let mut cached_dex: Option<f64> = None;
    let mut get_dex = || *cached_dex.get_or_insert_with(|| env.val("Dex"));
    if env.flag(&["DexterityAddedToMinions"]) {
        db.add_mod(base("Dex", ModKind::Base, r0(get_dex()), "Dead can Dance"));
    }
    if env.flag(&["DexterityAddedToCompanions"]) && setup.companion {
        db.add_mod(base("Dex", ModKind::Base, r0(get_dex()), "Tandem Assault"));
    }
    if setup.companion {
        let extra_rand = env.sum(ModKind::Base, &["CompanionDamageGainAsRandomElement"]);
        if extra_rand != 0.0 {
            db.add_mod(base("DamageGainAsRandom", ModKind::Base, extra_rand, "Companions in Presence"));
        }
        let ele_res = env.sum(ModKind::Base, &["CompanionElementalResist"]);
        if ele_res != 0.0 {
            db.add_mod(base("ElementalResist", ModKind::Base, ele_res, "Companions in Presence"));
        }
        for (src, dst) in [
            ("CompanionFireResist", "FireResist"),
            ("CompanionColdResist", "ColdResist"),
            ("CompanionLightningResist", "LightningResist"),
            ("CompanionChaosResist", "ChaosResist"),
        ] {
            let v = env.sum(ModKind::Base, &[src]);
            if v != 0.0 {
                db.add_mod(base(dst, ModKind::Base, v, "Companions in Presence"));
            }
        }
        // Idol of Silk (PoE2 1.0): "Companions in your Presence gain N Rage on hit".
        if env.sum(ModKind::Base, &["CompanionRageOnHit"]) > 0.0 {
            let mut flag = Mod::flag("Condition:CanGainRage");
            flag.source_label = Some("Companions in Presence".to_string());
            db.add_mod(flag);
            if db.sum(ModKind::Base, &QueryConfig::new(), &["MaximumRage"]) <= 0.0 {
                db.add_mod(base("MaximumRage", ModKind::Base, 30.0, "Base"));
            }
        }
    }
    db
}

/// Run `f` on a minion env using an explicit borrowed [`MinionSetup`] (zero `MinionSetup::clone`);
/// when `move_enemy` is `true`, moves `env.enemy` into `menv` and back out afterward instead of
/// cloning `env.enemy`.
fn with_minion_env_setup<R>(env: &mut Env<'_>, setup: &MinionSetup, move_enemy: bool, f: impl FnOnce(&mut Env<'_>) -> R) -> Option<R> {
    let mut st = env.minion.take()?;
    let level = setup.actor.level;
    let main_skill = setup.main_skill;
    let actor_weapons = ActorWeapons {
        weapon1: setup.actor.weapon.weapon_type.clone(),
        weapon2: setup.actor.weapon2_type.clone(),
        data1: Some(setup.actor.weapon.source()),
    };
    let enemy = if move_enemy { std::mem::take(&mut env.enemy) } else { env.enemy.clone() };
    let (r, db, enemy_back, output, keystones) = {
        let mut menv = Env {
            game: env.game,
            rules: env.rules,
            tree: env.tree,
            equipment: env.equipment,
            player: std::mem::take(&mut st.db),
            enemy,
            output: std::mem::take(&mut st.output),
            level,
            enemy_level: env.enemy_level,
            weapon_set: env.weapon_set,
            mode_buffs: env.mode_buffs,
            mode_combat: env.mode_combat,
            mode_effective: env.mode_effective,
            item_list: Vec::new(),
            flasks: Vec::new(),
            charms: Vec::new(),
            granted: Vec::new(),
            keystones_added: std::mem::take(&mut st.keystones_added),
            main_skill,
            skill_exposure: [false; 3],
            skill_type_counts: None,
            skill_effects: None,
            skill_reservations: Vec::new(),
            skill_requirements: Vec::new(),
            config_low_es: false,
            config_low_life: false,
            config_nearby_ally_set: false,
            unlucky_worst_of: env.unlucky_worst_of,
            diagnostics: Vec::new(),
            parent: Some(&env.player),
            actor_weapons: Some(actor_weapons),
            minion_setups: Vec::new(),
            main_minion: None,
            minion: None,
        };
        let r = f(&mut menv);
        (r, menv.player, menv.enemy, menv.output, menv.keystones_added)
    };
    if move_enemy {
        env.enemy = enemy_back;
    }
    st.db = db;
    st.output = output;
    st.keystones_added = keystones;
    env.minion = Some(st);
    Some(r)
}

/// Run `f` on a minion env: the ordinary CAP-08 stage functions see the minion ModDB as the
/// actor, the player ModDB as `parent` (and `getActor("player")`), a copy of the enemy, the
/// minion's level, weapon types and main skill, and no items / flasks / charms / skills.
pub fn with_minion_env<R>(env: &mut Env<'_>, f: impl FnOnce(&mut Env<'_>) -> R) -> Option<R> {
    let mut st = env.minion.take()?;
    let (level, main_skill, actor_weapons) = {
        let setup = env.minion_setups.get(st.setup)?;
        (
            setup.actor.level,
            setup.main_skill,
            ActorWeapons {
                weapon1: setup.actor.weapon.weapon_type.clone(),
                weapon2: setup.actor.weapon2_type.clone(),
                data1: Some(setup.actor.weapon.source()),
            },
        )
    };
    let enemy = env.enemy.clone();
    let (r, db, output, keystones) = {
        let mut menv = Env {
            game: env.game,
            rules: env.rules,
            tree: env.tree,
            equipment: env.equipment,
            player: std::mem::take(&mut st.db),
            enemy,
            output: std::mem::take(&mut st.output),
            level,
            enemy_level: env.enemy_level,
            weapon_set: env.weapon_set,
            mode_buffs: env.mode_buffs,
            mode_combat: env.mode_combat,
            mode_effective: env.mode_effective,
            item_list: Vec::new(),
            flasks: Vec::new(),
            charms: Vec::new(),
            granted: Vec::new(),
            keystones_added: std::mem::take(&mut st.keystones_added),
            main_skill,
            skill_exposure: [false; 3],
            skill_type_counts: None,
            skill_effects: None,
            skill_reservations: Vec::new(),
            skill_requirements: Vec::new(),
            config_low_es: false,
            config_low_life: false,
            config_nearby_ally_set: false,
            unlucky_worst_of: env.unlucky_worst_of,
            diagnostics: Vec::new(),
            parent: Some(&env.player),
            actor_weapons: Some(actor_weapons),
            minion_setups: Vec::new(),
            main_minion: None,
            minion: None,
        };
        let r = f(&mut menv);
        (r, menv.player, menv.output, menv.keystones_added)
    };
    st.db = db;
    st.output = output;
    st.keystones_added = keystones;
    env.minion = Some(st);
    Some(r)
}

/// Keystones listed on a minion (`for name in minion.modDB:List(nil, "Keystone")`): each
/// keystone's mod list is added (no dedup, as PoB).
fn minion_keystones(env: &mut Env<'_>) {
    let names: Vec<String> = env.player.list(&env.q(), &["Keystone"]).into_iter().filter_map(|v| if let ModValue::Str(s) = v { Some(s) } else { None }).collect();
    for name in names {
        if let Some(mods) = env.tree.keystone_mods(&name) {
            env.player.add_list(mods.into_iter().map(crate::perform::lua_coerce));
        }
    }
}

/// Start of `calcs.perform`: `env.minion = mainSkill.minion` with `initMinionModDB`.
pub fn perform_init(env: &mut Env<'_>) {
    let Some(i) = env.main_minion else { return };
    let Some(setup) = env.minion_setups.get(i) else { return };
    if setup.actor.template.hostile {
        env.diagnostics.push(Diagnostic::warning("minion.inheritance_unmodelled", CAP07, &setup.actor.template.id, "hostile minions (enemy parent) are not modelled; treated as allies"));
    }
    let db = init_minion_mod_db(env, setup);
    env.minion = Some(Box::new(MinionState { setup: i, db, output: Output::default(), keystones_added: Default::default() }));
}

/// `applyEnemyModifiers(env.minion)` (after the player's): the minion's `EnemyModifier`
/// payloads go to the shared enemy ModDB.
pub fn perform_enemy_modifiers(env: &mut Env<'_>) {
    if let Some(mods) = with_minion_env(env, |m| crate::perform::enemy_modifier_mods(m)) {
        env.enemy.add_list(mods);
    }
}

/// The CalcPerform skill loop's minion limits: for every enabled summoning skill with a
/// `minionData.limit`, `output[limit] = max(Sum("BASE", nil, limit), floor(Override(nil, limit)
/// or val(limit) × More("ActiveMinionLimit")), output[limit])`; the first skill of each limit
/// adds `Multiplier:SummonedMinion` / `Multiplier:MinionPresenceCount` (`Condition:Combat`).
pub fn perform_minion_limits(env: &mut Env<'_>) {
    let mut seen = std::collections::BTreeSet::new();
    let limits: Vec<MinionLimit> = env.minion_setups.iter().filter(|s| !s.disabled).filter_map(|s| s.limit.clone()).collect();
    let mut total_presence = 0.0_f64;
    for l in limits {
        let first = f64::max(l.base, env.output.get(&l.name).unwrap_or(0.0));
        env.output.set_str(&l.name, first);
        let lim = libm::floor(env.override_num(&[&l.name]).unwrap_or(l.scaled));
        let v = f64::max(lim, first);
        env.output.set_str(&l.name, v);
        if seen.insert(l.name.clone()) {
            total_presence += v;
            for name in ["Multiplier:SummonedMinion", "Multiplier:MinionPresenceCount"] {
                env.new_mod(Mod::num(name, ModKind::Base, v).tag(pob2_mods::Tag::condition("Combat")), "Config");
            }
        }
    }
    // Also count active enabled non-hostile minions without a positive `limit` key (e.g. Spirit-
    // reserving Skeletal Reavers/Spectres, Summon Squire, Companions) so `MinionPresenceCount`
    // and `NearbyAlly` work uniformly on every ally build.
    if total_presence == 0.0 {
        let extra_allies: f64 = env
            .minion_setups
            .iter()
            .filter(|s| !s.disabled && !s.actor.template.hostile)
            .map(|s| s.actor.count.max(1.0))
            .sum();
        if extra_allies > 0.0 {
            total_presence = extra_allies;
            env.new_mod(Mod::num("Multiplier:MinionPresenceCount", ModKind::Base, extra_allies).tag(pob2_mods::Tag::condition("Combat")), "Config");
        }
    }
    // Auto-bridge `NearbyAlly` when `MinionPresenceCount > 0` and `<Config>` did not explicitly
    // override `multiplierNearbyAlly` / `conditionNearbyAlly`, so "while you have an Ally in your
    // Presence" passives work automatically on minion/Squire/companion builds.
    let presence = if total_presence > 0.0 {
        total_presence
    } else {
        env.player.sum(ModKind::Base, &env.q(), &["Multiplier:MinionPresenceCount"])
    };
    if presence > 0.0
        && !env.config_nearby_ally_set
        && !env.player.conditions.contains_key("NearbyAlly")
        && env.player.mods("Multiplier:NearbyAlly").is_empty()
    {
        env.new_mod(Mod::num("Multiplier:NearbyAlly", ModKind::Base, presence).tag(pob2_mods::Tag::condition("Combat")), "MinionPresence");
        env.new_mod(Mod::flag("Condition:NearbyAlly").tag(pob2_mods::Tag::condition("Combat")), "MinionPresence");
    }
}

/// After the player's `doActorAttribsConditions`: `addMinionModifiers` from the summoning skill
/// (own layer from Pass 1, then the player layer on `env.player`), minion keystones and the
/// minion's own `doActorAttribsConditions`.
pub fn perform_after_attribs(env: &mut Env<'_>) {
    let Some(setup_idx) = env.minion.as_ref().map(|st| st.setup) else { return };
    let Some(setup) = env.minion_setups.get(setup_idx) else { return };
    let player_minion_mods = setup.skill_cfg.with(|q| {
        let mut q = *q;
        q.actors = crate::offence::Off::actors(env);
        skill_minion_modifiers(&env.player, &q, &setup.actor.template.id)
    });
    let st = env.minion.as_mut().expect("checked above");
    add_minion_modifiers(&mut st.db, &setup.minion_modifiers);
    add_minion_modifiers(&mut st.db, &player_minion_mods);
    with_minion_env(env, |m| {
        minion_keystones(m);
        crate::perform::attribs_conditions(m);
    });
}

/// After the player's buff step: `addMinionModifiers` over the player's buff lists, the
/// `minionBuffs` (each scaled by skill-side and minion effect-on-self modifiers) and the
/// `ExtraAura` couplings (`Allies in your Presence …`, `onlyAllies` or not) scaled by the
/// minion's `BuffEffectOnSelf` / `AuraEffectOnSelf`.
pub fn perform_after_buffs(env: &mut Env<'_>, fx: Option<&SkillEffects>) {
    let Some(st) = env.minion.as_ref() else { return };
    let Some(setup) = env.minion_setups.get(st.setup).cloned() else { return };
    let minion_type = setup.actor.template.id.clone();
    let self_cannot_affect_allies = env.flag(&["SelfAurasCannotAffectAllies"]);
    let auras: Vec<Mod> = env
        .player
        .tabulate(None, &env.q(), &["ExtraAura"])
        .into_iter()
        .filter_map(|r| {
            // Blackened Heart's payload carries a positional GlobalEffect member (`Custom`).
            let (mut m, _) = crate::perform::payload_mod(&r.value)?;
            if m.source_label.is_none() {
                m.source_label = r.modifier.source_label.clone();
            }
            Some(m)
        })
        .collect();
    let buff_minion_mods = fx.map(|fx| list_minion_modifiers(&fx.player_mods, &setup.skill_cfg, &minion_type)).unwrap_or_default();
    let minion_buffs = fx.map(|fx| fx.minion_buffs.clone()).unwrap_or_default();
    let banner_planted = env.flag(&["Condition:BannerPlanted"]) || env.player.get_condition("BannerPlanted", &env.q());
    let banner_valour = env.sum(ModKind::Base, &["Multiplier:BannerValour"]);
    let active_banners = env.player.get_multiplier("ActiveBanners", &env.q());
    with_minion_env(env, |m| {
        add_minion_modifiers(&mut m.player, &buff_minion_mods);
        if banner_planted {
            m.player.set_condition("BannerPlanted", true);
            m.player.set_condition("BannerActive", true);
            if banner_valour > 0.0 {
                m.player.add_mod(Mod::num("Multiplier:BannerValour", ModKind::Base, banner_valour));
            }
            if active_banners > 0.0 {
                m.player.set_multiplier("ActiveBanners", active_banners);
            }
        }
        let hidden = m.flag(&["HiddenMonster"]);
        let mut table: BTreeMap<String, Vec<Mod>> = BTreeMap::new();
        for b in &minion_buffs {
            if hidden && (b.allies_only_grant || b.kind == "Aura") {
                continue;
            }
            m.player.set_condition(&format!("AffectedBy{}", b.name.replace(' ', "")), true);
            if b.kind == "Aura" {
                m.player.set_condition("AffectedByAura", true);
            }
            let names = b.on_self_names();
            let inc = b.skill_inc + m.sum(ModKind::Inc, names);
            let more = b.skill_more * m.more(names);
            let mut db = ModDB::new();
            db.scaled_insert(&b.mods, (1.0 + inc / 100.0) * more, None);
            let names_sorted: Vec<String> = db.names().map(str::to_string).collect();
            let src: Vec<Mod> = names_sorted.iter().flat_map(|n| db.mods(n).iter().cloned()).collect();
            crate::perform::merge_buff(table.entry(b.name.clone()).or_default(), src);
        }
        for (_, mods) in table {
            m.player.add_list(mods);
        }
        if !self_cannot_affect_allies && !hidden {
            let names = ["BuffEffectOnSelf", "AuraEffectOnSelf"];
            for a in &auras {
                let scale = (1.0 + m.sum(ModKind::Inc, &names) / 100.0) * m.more(&names);
                m.player.scaled_insert(std::slice::from_ref(a), scale, None);
            }
        }
    });
}

/// After the player's `doActorCharges` / `doActorMisc`: the same for the minion.
pub fn perform_after_misc(env: &mut Env<'_>) {
    with_minion_env(env, |m| {
        crate::perform::charges(m);
        crate::perform::misc_buffs(m);
    });
}

/// Minion Life / Mana / Spirit pools (`calcs.doActorLifeManaSpirit(minion)`) and the
/// spectre / companion Life totals of the player (`TotalSpectreLife`, `TotalCompanionLife`)
/// when the player takes damage from their Life before its own (CAP-07 §6.4, §6.7).
pub fn perform_pools(env: &mut Env<'_>) {
    with_minion_env(env, crate::defence::life_mana_spirit);
    let q = env.q();
    let spectre = env.player.has_mod(ModKind::Base, &q, &["TakenFromSpectresBeforeYou"]) && env.override_num(&["TotalSpectreLife"]).is_none();
    let companion = env.player.has_mod(ModKind::Base, &q, &["TakenFromCompanionBeforeYou", "TakenFromCompanionBeforeYouFromDeflected"]) && env.override_num(&["TotalCompanionLife"]).is_none();
    if spectre {
        let total = minion_life_pool(env, |s| s.spectre && !s.undamageable);
        env.new_mod(Mod::num("TotalSpectreLife", ModKind::Base, total), "Spectres");
    }
    if companion {
        let total = minion_life_pool(env, |s| s.companion && !s.undamageable);
        env.new_mod(Mod::num("TotalCompanionLife", ModKind::Base, total), "Companions");
    }
}

/// `calcMinionLifePool`: Life of every included minion group — the main minion's computed
/// pool, other groups through `initMinionModDB`, their `MinionModifier`s, keystones and
/// attributes.
pub fn minion_life_pool(env: &mut Env<'_>, include: impl Fn(&MinionSetup) -> bool) -> f64 {
    let main = env.minion.as_ref().map(|m| m.setup);
    let mut total = 0.0;
    for i in 0..env.minion_setups.len() {
        let setup = env.minion_setups[i].clone();
        if setup.disabled || !include(&setup) {
            continue;
        }
        if Some(i) == main {
            total += env.minion.as_ref().map_or(0.0, |m| m.output.num("Life"));
            continue;
        }
        let mut db = init_minion_mod_db(env, &setup);
        let player_minion_mods = setup.skill_cfg.with(|q| {
            let mut q = *q;
            q.actors = crate::offence::Off::actors(env);
            skill_minion_modifiers(&env.player, &q, &setup.actor.template.id)
        });
        add_minion_modifiers(&mut db, &setup.minion_modifiers);
        add_minion_modifiers(&mut db, &player_minion_mods);
        let saved = env.minion.replace(Box::new(MinionState { setup: i, db, output: Output::default(), keystones_added: Default::default() }));
        let life = with_minion_env(env, |m| {
            minion_keystones(m);
            crate::perform::attribs_conditions(m);
            crate::defence::life_mana_spirit(m);
            m.output.num("Life")
        })
        .unwrap_or(0.0);
        env.minion = saved;
        total += life;
    }
    total
}

/// `calcs.defence(env, env.minion)` (after the player's defence and offence inputs).
pub fn perform_defence(env: &mut Env<'_>) {
    with_minion_env(env, crate::defence::defence);
}

/// Minimal minion defence for offence-only sweeps: sets `ActionSpeedMod` (read by `offence_on`),
/// falling back to full [`crate::defence::defence`] if the minion has any pool-conversion or
/// resist-to-offence coupling flag that could alter `Life`/`Mana` or resist-scaled offence.
pub(crate) fn perform_defence_offence_only(env: &mut Env<'_>) {
    const COUPLING_FLAGS: &[&str] = &[
        "CritChanceIncreasedByOvercappedLightningRes",
        "CritChanceIncreasedByUncappedLightningRes",
        "CritChanceIncreasedByLightningRes",
        "EnemyFireResistEqualToYours",
        "EnemyColdResistEqualToYours",
        "EnemyLightningResistEqualToYours",
        "EnemyChaosResistEqualToYours",
        "EnemyPhysicalResistEqualToYours",
    ];
    with_minion_env(env, |m| {
        let needs_full = m.flag(COUPLING_FLAGS)
            || m.sum(ModKind::Base, &["EnergyShieldConvertToMana", "EnergyShieldConvertToLife", "LifeConvertToEnergyShield", "ManaConvertToEnergyShield"]) != 0.0;
        if needs_full {
            crate::defence::defence(m);
        } else {
            let asm = crate::defence::action_speed_mod(m);
            m.out("ActionSpeedMod", asm);
        }
    });
}

/// `calcs.createMinionSkills(env, summonSkill)` for the main skill's minion (CAP-07 §6.5): one
/// minion skill per id of the actor's skill list, built from the summoning skill's support list
/// over an empty parent (PoB builds them before the minion's ModDB is filled). Empty without a
/// main-skill minion.
pub fn create_minion_skills<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, env: &Env<'_>, summoner: &ActiveSkill<'_>, diags: &mut Vec<Diagnostic>) -> Vec<ActiveSkill<'a>> {
    let Some(setup) = env.minion.as_ref().and_then(|st| env.minion_setups.get(st.setup)) else { return Vec::new() };
    create_minion_skills_for(cx, doc, opts, env, summoner, setup, diags)
}

/// `calcs.createMinionSkills(env, summonSkill)` for the minion `setup` of any summoning skill
/// (the `Build minion skills` loop at the start of `calcs.perform` runs it for every
/// `activeSkill.minion`); `env.player` is the ModDB whose `SkillData` list the skills read.
pub fn create_minion_skills_for<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, env: &Env<'_>, summoner: &ActiveSkill<'_>, setup: &MinionSetup, diags: &mut Vec<Diagnostic>) -> Vec<ActiveSkill<'a>> {
    let a = &setup.actor;
    let ctx = MinionSkillCtx {
        summon_types: &summoner.skill_types,
        summon_minion_types: summoner.minion_skill_types.as_ref(),
        summon_skill_name: &summoner.effect.name,
        actor_level: a.level,
        template_damage: a.template.damage,
        template_name: &a.template.name,
        weapon1: Some(a.weapon.weapon_type.as_str()),
        weapon1_attack_rate: Some(a.weapon.attack_rate),
        player: &env.player,
        minion_damage_effectiveness: summoner.skill_data.get("minionDamageEffectiveness").copied().unwrap_or(0.0),
        socketed_levels: (!setup.socketed_skill_levels.is_empty()).then_some(&setup.socketed_skill_levels),
    };
    a.skill_list.iter().filter_map(|id| cx.catalog.effect(id)).map(|eff| build_minion_skill(cx, doc, opts, summoner, eff, &ctx, diags)).collect()
}

/// A copy of the skill ModDB layer `db` over `parent` (mods per stat in insertion order,
/// conditions, multipliers and stats): a minion skill's mods re-layered over the final minion
/// ModDB (`activeSkill.skillModList` whose parent is `minion.modDB`).
pub fn relayer_mod_db<'p>(db: &ModDB<'_>, parent: &'p ModDB<'p>) -> ModDB<'p> {
    db.clone_with_parent(Some(parent))
}

/// The offence of the main skill's minion (CAP-07 §4.4, §6.7).
#[derive(Debug, Clone)]
pub struct MinionOffence {
    /// `minion.mainSkill` effect id.
    pub main_skill_id: String,
    /// `calcs.offence(env, env.minion, env.minion.mainSkill)`.
    pub main: OffenceResult,
    /// `calcs.offence(env, env.minion, ilSkill)` when Infernal Legion is on the minion's skill
    /// list and is not its main skill (`calcFullDPS`'s derived actor).
    pub infernal_legion: Option<OffenceResult>,
}

/// Pre-built base minion `ModDB` and `Output` split around player-layer `MinionModifier`s:
/// `pre_buff_db` holds `init_minion_mod_db`, skill-own `MinionModifier`s, keystones, and
/// `attribs_conditions`; `post_buff_*` holds the exact delta written by `perform_after_buffs` and
/// `perform_after_misc`. Replaying `pre_buff_db -> player_minion_mods -> post_buff_*` preserves
/// bit-exact `ModDB` insertion order while skipping ~340 µs of repeated minion `perform` work.
#[derive(Debug, Clone)]
pub(crate) struct CachedMinionBase {
    pub setup_idx: usize,
    pub pre_buff_db: ModDB<'static>,
    /// Frozen `ModDB` with `pre_buff_db` + all base dynamic `MinionModifier`s + `post_buff_*`
    /// already applied, used by pure-add overlays to clone once and append only the added mods.
    pub post_base_db: ModDB<'static>,
    /// `true` when no base player `MinionModifier` carries tags (so `post_base_db` stays exact
    /// across pure-add overlays without re-evaluating base `MinionModifier` tags).
    pub post_base_db_safe: bool,
    pub post_buff_mods: Vec<Mod>,
    pub post_buff_conds: Vec<(String, bool)>,
    pub post_buff_mults: Vec<(String, f64)>,
    pub post_buff_stats: Vec<(String, f64)>,
    pub post_buff_output: Output,
    /// Player `ReadTrace` recorded during `init_minion_mod_db`, pool-coupling checks, and
    /// `perform_after_buffs` (`ExtraAura`, `SelfAurasCannotAffectAllies`, etc.).
    pub extra_aura_read: pob2_mods::ReadTrace,
    /// Minion `ReadTrace` recorded across `minion_keystones`, `attribs_conditions`,
    /// `perform_after_buffs`, and `perform_after_misc`. Any `MinionModifier` inner mod inert to
    /// `minion_self_read` (and not `EnemyModifier`) can be applied via [`install_fast_minion`]
    /// with 100% bit-exact equivalence to full minion `perform`.
    pub minion_self_read: pob2_mods::ReadTrace,
    /// Single baked `ModKind::Flag` base player minion mod (e.g. `Gigantic`) plus the alternate
    /// [`CachedMinionBase`] built without it, so removing that node still uses `install_fast_minion`.
    pub baked_flag: Option<String>,
    pub alt_without_baked: Option<Box<CachedMinionBase>>,
    /// Post-`life_mana_spirit` + `action_speed_mod` output (holds base `ActionSpeedMod`, `Life`,
    /// `Mana`, `Spirit` when `pools_skip_safe`).
    pub post_pools_output: Output,
    /// `minion.db` trace of `life_mana_spirit` (`Life`, `Mana`, `Spirit`, `EnergyShield`, etc.);
    /// when `off_reads_pools` is true, any overlay `MinionModifier` affecting `pools_read` forces
    /// `life_mana_spirit` to re-run in [`install_fast_minion`].
    pub pools_read: pob2_mods::ReadTrace,
    /// `minion.db` trace of `perform_defence_offence_only` (`ActionSpeed`, coupling flags, pool
    /// conversions); when an overlay's minion mods are inert to `asm_read` and `asm_skip_safe`,
    /// `perform_defence_offence_only` is skipped completely.
    pub asm_read: pob2_mods::ReadTrace,
    /// `true` when `perform_defence_offence_only` took the lightweight `ActionSpeedMod` branch.
    pub pools_skip_safe: bool,
    /// `true` when `base_player_mods` do not affect `asm_read` and `pools_skip_safe`.
    pub asm_skip_safe: bool,
    /// `true` when base minion offence observed minion pool outputs/stats/conditions (`Life`,
    /// `Mana`, `EnergyShield`, `Spirit`, `LowLife`, `FullLife`, `AccRatingHigherThanMaxLife`).
    pub off_reads_pools: bool,
}

/// `true` when an inner mod wrapped by a player `MinionModifier` does NOT reference minion pool
/// stats/conditions (so skipping `life_mana_spirit` in [`install_fast_minion_ex`] is sound).
pub(crate) fn minion_inner_mod_pool_skip_safe(inner: &Mod) -> bool {
    use pob2_mods::TagKind;
    let is_pool_cond = |v: &str| {
        matches!(
            v,
            "LowLife"
                | "FullLife"
                | "LowMana"
                | "FullMana"
                | "LowEnergyShield"
                | "FullEnergyShield"
                | "MainHandAccRatingHigherThanMaxLife"
                | "OffHandAccRatingHigherThanMaxLife"
                | "SkillAccRatingHigherThanMaxLife"
        )
    };
    for t in &inner.tags {
        match t.kind {
            Some(TagKind::PerStat | TagKind::PercentStat | TagKind::StatThreshold) => {
                if let Some(s) = t.str("stat") {
                    if matches!(
                        s,
                        "Life" | "Mana" | "EnergyShield" | "Spirit" | "LifeUnreserved" | "ManaUnreserved" | "SpiritUnreserved" | "LowestOfMaximumLifeAndMaximumMana"
                    ) {
                        return false;
                    }
                }
            }
            Some(TagKind::Condition | TagKind::ActorCondition) => {
                if let Some(v) = t.str("var") {
                    if is_pool_cond(v) {
                        return false;
                    }
                }
                if let Some(pob2_mods::Lit::Table(tbl)) = t.params.get("varList") {
                    if tbl.seq.iter().any(|x| x.as_str().is_none_or(is_pool_cond)) {
                        return false;
                    }
                }
            }
            _ => {}
        }
    }
    true
}

/// `true` when a minion's own-DB `offence_on_ex` read trace (or skill types) observed any pool
/// value written by `life_mana_spirit`.
pub(crate) fn minion_off_reads_pools(tr: &pob2_mods::ReadTrace, skill_reservation_becomes_cost: bool) -> bool {
    if tr.queried_all || skill_reservation_becomes_cost {
        return true;
    }
    const POOL_STATS: [&str; 8] = [
        "Life",
        "Mana",
        "EnergyShield",
        "Spirit",
        "LifeUnreserved",
        "ManaUnreserved",
        "SpiritUnreserved",
        "LowestOfMaximumLifeAndMaximumMana",
    ];
    const POOL_CONDS: [&str; 9] = [
        "LowLife",
        "FullLife",
        "LowMana",
        "FullMana",
        "LowEnergyShield",
        "FullEnergyShield",
        "MainHandAccRatingHigherThanMaxLife",
        "OffHandAccRatingHigherThanMaxLife",
        "SkillAccRatingHigherThanMaxLife",
    ];
    POOL_STATS.iter().any(|s| tr.actor_stats.contains(*s)) || POOL_CONDS.iter().any(|c| tr.actor_conditions.contains(*c))
}

/// `true` when an inner mod wrapped by a player `MinionModifier` can be applied directly on top of
/// `base` via [`install_fast_minion`] with bit-exact equivalence to full minion `perform`.
pub(crate) fn minion_inner_mod_fast_safe(base: &CachedMinionBase, m: &Mod) -> bool {
    if m.name == "EnemyModifier" {
        return false;
    }
    if !base.minion_self_read.mod_can_affect(m) {
        return true;
    }
    m.kind == ModKind::Flag
        && m.tags.is_empty()
        && base.baked_flag.as_deref() == Some(m.name.as_str())
        && base.alt_without_baked.is_some()
}

/// Build a [`CachedMinionBase`] once during [`crate::snapshot::BaseSnapshot::build`] on a
/// post-player-`perform` `env`. Returns `None` if there is no main minion or if any base
/// player-layer `MinionModifier` / player-to-minion coupling fails fast-path invariants.
pub(crate) fn build_cached_minion_base(env: &mut Env<'_>, fx: Option<&SkillEffects>) -> Option<CachedMinionBase> {
    let setup_idx = env.main_minion?;
    let setup = env.minion_setups.get(setup_idx)?.clone();
    if setup.actor.template.hostile || setup.use_bow_and_quiver || !setup.uses.is_empty() || setup.squire.is_some() {
        return None;
    }
    let base_player_mods = setup.skill_cfg.with(|q| {
        let mut q = *q;
        q.actors = crate::offence::Off::actors(env);
        skill_minion_modifiers(&env.player, &q, &setup.actor.template.id)
    });
    let has_parent_stat_buff = fx.is_some_and(|fx| {
        fx.minion_buffs.iter().any(|b| {
            b.mods.iter().any(|m| {
                m.tags
                    .iter()
                    .any(|t| matches!(t.kind, Some(pob2_mods::TagKind::PercentStat | pob2_mods::TagKind::PerStat)) && t.str("actor") == Some("parent"))
            })
        })
    });
    if has_parent_stat_buff {
        return None;
    }
    let ((db, coupled), extra_aura_read) = pob2_mods::ReadTrace::scope(|| {
        let q = env.q();
        let coupled = env.flag(&[
            "MinionAccuracyEqualsAccuracy",
            "StrengthAddedToMinions",
            "StrengthAddedToCompanions",
            "HalfStrengthAddedToMinions",
            "DexterityAddedToMinions",
            "DexterityAddedToCompanions",
        ]) || env.player.has_mod(
            ModKind::Base,
            &q,
            &["TakenFromSpectresBeforeYou", "TakenFromCompanionBeforeYou", "TakenFromCompanionBeforeYouFromDeflected"],
        ) || (setup.companion
            && env.player.has_mod(
                ModKind::Base,
                &q,
                &[
                    "CompanionDamageGainAsRandomElement",
                    "CompanionElementalResist",
                    "CompanionFireResist",
                    "CompanionColdResist",
                    "CompanionLightningResist",
                    "CompanionChaosResist",
                    "CompanionRageOnHit",
                ],
            ));
        let db = init_minion_mod_db(env, &setup);
        (db, coupled)
    });
    if coupled {
        return None;
    }
    let mut db = db;
    db.set_traced(true);
    add_minion_modifiers(&mut db, &setup.minion_modifiers);
    // Probe `minion_self_read` with `base_player_mods` present so we know the exact minion reads
    // across `minion_keystones`, `attribs_conditions`, `perform_after_buffs`, and `perform_after_misc`.
    let mut probe_db = db.clone();
    add_minion_modifiers(&mut probe_db, &base_player_mods);
    let saved = env.minion.replace(Box::new(MinionState { setup: setup_idx, db: probe_db, output: Output::default(), keystones_added: Default::default() }));
    let has_enemy_mods = with_minion_env(env, |m| !crate::perform::enemy_modifier_mods(m).is_empty()).unwrap_or(false);
    if has_enemy_mods {
        env.minion = saved;
        return None;
    }
    let ((), minion_self_read) = pob2_mods::ReadTrace::scope(|| {
        with_minion_env(env, |m| {
            minion_keystones(m);
            crate::perform::attribs_conditions(m);
        });
        perform_after_buffs(env, fx);
        perform_after_misc(env);
    });
    let _ = env.minion.take();

    // Partition `base_player_mods` into `baked` (mods affecting `minion_self_read`, e.g. `Gigantic`)
    // and `dynamic` (added live in `install_fast_minion`). Baking is sound & insertion-order exact
    // whenever every baked mod is a `Flag` (never shares numeric buckets with `dynamic` mods).
    let mut baked = Vec::new();
    for m in &base_player_mods {
        if m.name == "EnemyModifier" {
            env.minion = saved;
            return None;
        }
        if minion_self_read.mod_can_affect(m) {
            if m.kind != ModKind::Flag {
                env.minion = saved;
                return None;
            }
            baked.push(m.clone());
        }
    }
    // Build one variant of `CachedMinionBase` from an already-initialized `base_db` + `baked_mods`.
    let build_variant = |env: &mut Env<'_>, base_db: &ModDB<'static>, baked_mods: &[Mod], extra_base: &pob2_mods::ReadTrace, self_base: &pob2_mods::ReadTrace| -> Option<CachedMinionBase> {
        let mut db = base_db.clone();
        if !baked_mods.is_empty() {
            add_minion_modifiers(&mut db, baked_mods);
        }
        let mut extra_aura_read = extra_base.clone();
        let mut minion_self_read = self_base.clone();
        let saved_v = env.minion.replace(Box::new(MinionState { setup: setup_idx, db, output: Output::default(), keystones_added: Default::default() }));
        let ((), pre_read) = pob2_mods::ReadTrace::scope(|| {
            with_minion_env(env, |m| {
                minion_keystones(m);
                crate::perform::attribs_conditions(m);
            });
        });
        minion_self_read.merge(&pre_read);
        let st_ref = env.minion.as_ref().expect("just installed");
        let mut pre_buff_db = st_ref.db.clone();
        pre_buff_db.set_traced(false);
        let mod_counts: BTreeMap<String, usize> = pre_buff_db.names().map(|n| (n.to_string(), pre_buff_db.mods(n).len())).collect();
        let conds_before: BTreeMap<String, bool> = pre_buff_db.conditions.iter().map(|(k, &v)| (k.to_string(), v)).collect();
        let mults_before: BTreeMap<String, f64> = pre_buff_db.multipliers.iter().map(|(k, &v)| (k.to_string(), v)).collect();
        let stats_before: BTreeMap<String, f64> = pre_buff_db.stats.iter().map(|(k, &v)| (k.to_string(), v)).collect();

        let ((), buffs_read) = pob2_mods::ReadTrace::scope(|| {
            perform_after_buffs(env, fx);
        });
        extra_aura_read.merge(&buffs_read);
        minion_self_read.merge(&buffs_read);
        let ((), misc_read) = pob2_mods::ReadTrace::scope(|| {
            perform_after_misc(env);
        });
        minion_self_read.merge(&misc_read);

        let st_mid = env.minion.as_ref().expect("just installed");
        let mut post_buff_mods = Vec::new();
        for name in st_mid.db.names() {
            let prev = mod_counts.get(name).copied().unwrap_or(0);
            let slice = st_mid.db.mods(name);
            if slice.len() > prev {
                post_buff_mods.extend(slice[prev..].iter().cloned());
            }
        }
        let post_buff_conds = st_mid.db.conditions.iter().filter(|&(k, &v)| conds_before.get(k).copied() != Some(v)).map(|(k, &v)| (k.to_string(), v)).collect();
        let post_buff_mults = st_mid.db.multipliers.iter().filter(|&(k, &v)| mults_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect();
        let post_buff_stats = st_mid.db.stats.iter().filter(|&(k, &v)| stats_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect();
        let post_buff_output = st_mid.output.clone();

        // Capture post-`life_mana_spirit` + `action_speed_mod` output WITH dynamic `base_player_mods`
        // applied (after `pre_buff_db` and `post_buff_*` are already snapshotted) so `post_pools_output`
        // holds exact base minion `Life`/`Mana`/`Spirit`/`ActionSpeedMod` for IL and pool-skip paths.
        if let Some(m) = env.minion.as_mut() {
            for pm in &base_player_mods {
                if pm.kind == ModKind::Flag && minion_self_read.mod_can_affect(pm) {
                    continue;
                }
                m.db.add_mod(pm.clone());
            }
        }
        let post_base_db_safe = env.player.mods("MinionModifier").iter().all(|m| m.tags.is_empty());
        let mut post_base_db = env.minion.as_ref().expect("just installed").db.clone();
        post_base_db.set_traced(false);
        post_base_db.freeze();
        let ((), pools_read) = pob2_mods::ReadTrace::scope(|| {
            with_minion_env(env, crate::defence::life_mana_spirit);
        });
        let (needs_full_def, asm_read) = pob2_mods::ReadTrace::scope(|| {
            const COUPLING_FLAGS: &[&str] = &[
                "CritChanceIncreasedByOvercappedLightningRes",
                "CritChanceIncreasedByUncappedLightningRes",
                "CritChanceIncreasedByLightningRes",
                "EnemyFireResistEqualToYours",
                "EnemyColdResistEqualToYours",
                "EnemyLightningResistEqualToYours",
                "EnemyChaosResistEqualToYours",
                "EnemyPhysicalResistEqualToYours",
            ];
            with_minion_env(env, |m| {
                let needs_full = m.flag(COUPLING_FLAGS)
                    || m.sum(ModKind::Base, &["EnergyShieldConvertToMana", "EnergyShieldConvertToLife", "LifeConvertToEnergyShield", "ManaConvertToEnergyShield"]) != 0.0;
                if needs_full {
                    crate::defence::defence(m);
                } else {
                    let asm = crate::defence::action_speed_mod(m);
                    m.out("ActionSpeedMod", asm);
                }
                needs_full
            })
            .unwrap_or(false)
        });
        let st = env.minion.take().expect("just installed");
        env.minion = saved_v;
        let pools_skip_safe = !needs_full_def;
        let asm_skip_safe = pools_skip_safe;
        pre_buff_db.freeze();
        Some(CachedMinionBase {
            setup_idx,
            pre_buff_db,
            post_base_db,
            post_base_db_safe,
            post_buff_mods,
            post_buff_conds,
            post_buff_mults,
            post_buff_stats,
            post_buff_output,
            extra_aura_read,
            minion_self_read,
            baked_flag: None,
            alt_without_baked: None,
            post_pools_output: st.output,
            pools_read,
            asm_read,
            pools_skip_safe,
            asm_skip_safe,
            off_reads_pools: true,
        })
    };

    let mut primary = build_variant(env, &db, &baked, &extra_aura_read, &minion_self_read)?;
    env.minion = saved;

    // Re-verify no `dynamic` base mod was pulled into `minion_self_read` on the second pass.
    if base_player_mods.iter().any(|m| m.kind != ModKind::Flag && primary.minion_self_read.mod_can_affect(m)) {
        return None;
    }

    // When a single untagged Flag mod was baked (e.g. `Gigantic`), also build the alternate state
    // without it so overlays that remove that node still use `install_fast_minion`.
    let distinct_baked: std::collections::BTreeSet<&str> = baked.iter().filter(|m| m.tags.is_empty()).map(|m| m.name.as_str()).collect();
    if distinct_baked.len() == 1 && baked.iter().all(|m| m.tags.is_empty()) {
        let flag_name = (*distinct_baked.iter().next().expect("len == 1")).to_string();
        if let Some(alt) = build_variant(env, &db, &[], &extra_aura_read, &minion_self_read) {
            primary.extra_aura_read.merge(&alt.extra_aura_read);
            primary.minion_self_read.merge(&alt.minion_self_read);
            primary.asm_read.merge(&alt.asm_read);
            primary.pools_skip_safe &= alt.pools_skip_safe;
            primary.asm_skip_safe &= alt.asm_skip_safe;
            primary.baked_flag = Some(flag_name);
            primary.alt_without_baked = Some(Box::new(alt));
        }
    }
    Some(primary)
}

/// Probe whether `main_skill` on `env.minion` reads any minion pool stat/condition written by
/// `life_mana_spirit` (`Life`, `Mana`, `EnergyShield`, `Spirit`, `LowLife`, `FullLife`, etc.).
pub(crate) fn probe_minion_off_reads_pools(env: &mut Env<'_>, config: &ConfigContext, cat: &SkillCatalog, main_skill: Option<&ActiveSkill<'_>>) -> bool {
    let Some(s) = main_skill else { return false };
    if cat.skill_types.has(&s.skill_types, "ReservationBecomesCost") {
        return true;
    }
    let saved_p = env.player.is_traced();
    let saved_e = env.enemy.is_traced();
    env.player.set_traced(false);
    env.enemy.set_traced(false);
    if let Some(m) = env.minion.as_mut() {
        m.db.set_traced(true);
    }
    let ((), tr_self) = pob2_mods::ReadTrace::scope(|| {
        with_minion_env(env, |m| {
            let menv: &Env<'_> = m;
            let mut skill_probe = s.clone();
            skill_probe.skill_mod_db = relayer_mod_db(&skill_probe.skill_mod_db, &menv.player);
            let _ = crate::offence::offence_on_ex(menv, config, cat, &mut skill_probe, None, Default::default(), true);
        });
    });
    if let Some(m) = env.minion.as_mut() {
        m.db.set_traced(false);
    }
    env.player.set_traced(saved_p);
    env.enemy.set_traced(saved_e);
    minion_off_reads_pools(&tr_self, false)
}

/// Probe the exact `ReadTrace` on `minion.db` across the minion's main skill + optional Infernal
/// Legion skill (plus `life_mana_spirit` if pools are read by offence or IL), returning
/// `(off_reads_pools, inner_off_read)`.
pub(crate) fn probe_minion_inner_off_trace(
    env: &mut Env<'_>,
    config: &ConfigContext,
    cat: &SkillCatalog,
    main_skill: Option<&ActiveSkill<'_>>,
    il_skill: Option<&ActiveSkill<'_>>,
) -> (bool, pob2_mods::ReadTrace) {
    let saved_p = env.player.is_traced();
    let saved_e = env.enemy.is_traced();
    env.player.set_traced(false);
    env.enemy.set_traced(false);
    if let Some(m) = env.minion.as_mut() {
        m.db.set_traced(true);
    }
    let ((), mut tr_self) = pob2_mods::ReadTrace::scope(|| {
        if let Some(s) = main_skill {
            with_minion_env(env, |m| {
                let menv: &Env<'_> = m;
                let mut skill_probe = s.clone();
                skill_probe.skill_mod_db = relayer_mod_db(&skill_probe.skill_mod_db, &menv.player);
                let main_out = crate::offence::offence_on_ex(menv, config, cat, &mut skill_probe, None, Default::default(), true);
                if let Some(il) = il_skill {
                    let prior = il_reused_output(&main_out.output);
                    let mut il_probe = il.clone();
                    il_probe.skill_mod_db = relayer_mod_db(&il_probe.skill_mod_db, &menv.player);
                    let _ = crate::offence::offence_on_ex(menv, config, cat, &mut il_probe, None, prior, true);
                }
            });
        }
    });
    let reads_pools = il_skill.is_some()
        || main_skill.is_some_and(|s| cat.skill_types.has(&s.skill_types, "ReservationBecomesCost"))
        || minion_off_reads_pools(&tr_self, false);
    if reads_pools {
        let ((), tr_pools) = pob2_mods::ReadTrace::scope(|| {
            with_minion_env(env, crate::defence::life_mana_spirit);
        });
        tr_self.merge(&tr_pools);
    }
    if let Some(m) = env.minion.as_mut() {
        m.db.set_traced(false);
    }
    env.player.set_traced(saved_p);
    env.enemy.set_traced(saved_e);
    (reads_pools, tr_self)
}

/// Fast sweep minion installation: when `pure_add_nodes` is `Some(added)` and every added
/// `MinionModifier` is untagged, order-invariant, and inert to `minion_self_read`, COW-clones
/// [`CachedMinionBase::post_base_db`] and appends ONLY the added `MinionModifier`s (skipping
/// the full `skill_minion_modifiers` scan and ~100-mod replay). Otherwise replays
/// `pre_buff_db -> player_minion_mods -> post_buff_*` in exact PoB2 insertion order.
pub(crate) fn install_fast_minion_ex(
    env: &mut Env<'_>,
    setup: &MinionSetup,
    base: &CachedMinionBase,
    skip_pools: bool,
    skip_asm: bool,
    pure_add_nodes: Option<&[&crate::tree::NodeInput]>,
) {
    let fast_add_db = pure_add_nodes.filter(|_| base.post_base_db_safe).and_then(|added| {
        let template_id = setup.actor.template.id.as_str();
        let mut extra_mods: Vec<Mod> = Vec::new();
        for n in added {
            if n.kind == crate::tree::NodeKind::Keystone || n.kind == crate::tree::NodeKind::Mastery || n.alloc_mode != 0 {
                return None;
            }
            for m in &n.mods {
                if m.name != "MinionModifier" {
                    continue;
                }
                if m.kind != ModKind::List || !m.tags.is_empty() || m.flags != pob2_mods::ModFlags::NONE || m.keyword_flags != pob2_mods::KeywordFlags::NONE {
                    return None;
                }
                match &m.value {
                    ModValue::List(ListPayload::Wrapped { inner, fields }) => {
                        let ok = match fields.get("type") {
                            None | Some(Lit::Nil) => true,
                            Some(Lit::Str(t)) => t == template_id,
                            Some(_) => false,
                        };
                        if !ok {
                            continue;
                        }
                        if base.minion_self_read.mod_can_affect(inner) {
                            return None;
                        }
                        let order_ok = inner.kind == ModKind::Flag
                            || base.post_base_db.mods(&inner.name).is_empty()
                            || (matches!(inner.kind, ModKind::Base | ModKind::Inc)
                                && inner.value.as_f64().is_some_and(|v| v.is_finite() && v == libm::trunc(v) && v.abs() < 1e12));
                        if !order_ok {
                            return None;
                        }
                        extra_mods.push(inherit_source((**inner).clone(), m));
                    }
                    _ => return None,
                }
            }
        }
        let mut db = base.post_base_db.clone();
        for m in extra_mods {
            db.add_mod(m);
        }
        Some(db)
    });

    let (active, db) = if let Some(db) = fast_add_db {
        (base, db)
    } else {
        let player_minion_mods = setup.skill_cfg.with(|q| {
            let mut q = *q;
            q.actors = crate::offence::Off::actors(env);
            skill_minion_modifiers(&env.player, &q, &setup.actor.template.id)
        });
        let active = match (&base.baked_flag, &base.alt_without_baked) {
            (Some(flag_name), Some(alt)) => {
                let has_flag = player_minion_mods.iter().any(|m| m.kind == ModKind::Flag && m.name == *flag_name && m.value.truthy());
                if has_flag { base } else { alt.as_ref() }
            }
            _ => base,
        };
        let mut db = active.pre_buff_db.clone();
        for m in player_minion_mods {
            if m.kind == ModKind::Flag && active.minion_self_read.mod_can_affect(&m) {
                continue;
            }
            db.add_mod(m);
        }
        if !active.post_buff_mods.is_empty() {
            db.add_list(active.post_buff_mods.iter().cloned());
        }
        for (k, v) in &active.post_buff_conds {
            db.set_condition(k, *v);
        }
        for (k, v) in &active.post_buff_mults {
            db.set_multiplier(k, *v);
        }
        for (k, v) in &active.post_buff_stats {
            db.set_stat(k, *v);
        }
        (active, db)
    };
    let can_skip_pools = skip_pools && active.pools_skip_safe;
    let can_skip_asm = can_skip_pools && skip_asm && active.asm_skip_safe;
    env.minion = Some(Box::new(MinionState {
        setup: active.setup_idx,
        db,
        output: if can_skip_pools { active.post_pools_output.clone() } else { active.post_buff_output.clone() },
        keystones_added: Default::default(),
    }));
    if !can_skip_pools {
        with_minion_env_setup(env, setup, true, crate::defence::life_mana_spirit);
    }
    if !can_skip_asm {
        with_minion_env_setup(env, setup, true, |m| {
            const COUPLING_FLAGS: &[&str] = &[
                "CritChanceIncreasedByOvercappedLightningRes",
                "CritChanceIncreasedByUncappedLightningRes",
                "CritChanceIncreasedByLightningRes",
                "EnemyFireResistEqualToYours",
                "EnemyColdResistEqualToYours",
                "EnemyLightningResistEqualToYours",
                "EnemyChaosResistEqualToYours",
                "EnemyPhysicalResistEqualToYours",
            ];
            let needs_full = m.flag(COUPLING_FLAGS)
                || m.sum(ModKind::Base, &["EnergyShieldConvertToMana", "EnergyShieldConvertToLife", "LifeConvertToEnergyShield", "ManaConvertToEnergyShield"]) != 0.0;
            if needs_full {
                crate::defence::defence(m);
            } else {
                let asm = crate::defence::action_speed_mod(m);
                m.out("ActionSpeedMod", asm);
            }
        });
    }
}

/// [`install_fast_minion_ex`] without pure-add node shortcut.
pub(crate) fn install_fast_minion(env: &mut Env<'_>, setup: &MinionSetup, base: &CachedMinionBase, skip_pools: bool, skip_asm: bool) {
    install_fast_minion_ex(env, setup, base, skip_pools, skip_asm, None);
}

/// Fast sweep path step 1: build ONLY the main minion skill (skipping unused secondary minion
/// skills and Infernal Legion).
pub(crate) fn create_minion_main_skill<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, env: &Env<'_>, summoner: &ActiveSkill<'_>) -> Option<ActiveSkill<'a>> {
    let setup = env.minion.as_ref().and_then(|st| env.minion_setups.get(st.setup))?;
    let a = &setup.actor;
    let valid_ids: Vec<&str> = a.skill_list.iter().filter(|id| cx.catalog.effect(id).is_some()).map(String::as_str).collect();
    if valid_ids.is_empty() {
        return None;
    }
    let main_index = a.main_skill_index.clamp(1, valid_ids.len()) - 1;
    let eff = cx.catalog.effect(valid_ids[main_index])?;
    let ctx = MinionSkillCtx {
        summon_types: &summoner.skill_types,
        summon_minion_types: summoner.minion_skill_types.as_ref(),
        summon_skill_name: &summoner.effect.name,
        actor_level: a.level,
        template_damage: a.template.damage,
        template_name: &a.template.name,
        weapon1: Some(a.weapon.weapon_type.as_str()),
        weapon1_attack_rate: Some(a.weapon.attack_rate),
        player: &env.player,
        minion_damage_effectiveness: summoner.skill_data.get("minionDamageEffectiveness").copied().unwrap_or(0.0),
        socketed_levels: (!setup.socketed_skill_levels.is_empty()).then_some(&setup.socketed_skill_levels),
    };
    let mut diags = Vec::new();
    Some(build_minion_skill(cx, doc, opts, summoner, eff, &ctx, &mut diags))
}

/// Fast sweep path step 2: compute only the main minion skill's `OffenceResult` and move the
/// merged minion [`Output`] out of `env.minion` with zero `ModDB` clones.
pub(crate) fn minion_offence_main_sweep(env: &mut Env<'_>, config: &ConfigContext, cat: &SkillCatalog, main_skill: Option<ActiveSkill<'_>>) -> Option<Output> {
    let setup_idx = env.minion.as_ref()?.setup;
    if env.minion_setups.get(setup_idx).is_some_and(|s| s.squire.is_some()) {
        let setup = env.minion_setups[setup_idx].clone();
        let out = crate::squire::evaluate_squire(env, &setup, config);
        let _ = env.minion.take();
        return Some(out);
    }
    let main_out = main_skill.and_then(|s| {
        with_minion_env(env, |m| {
            let menv: &Env<'_> = m;
            let mut skill = s;
            skill.skill_mod_db = relayer_mod_db(&skill.skill_mod_db, &menv.player);
            crate::offence::offence_on_ex(menv, config, cat, &mut skill, None, Default::default(), true)
        })
    });
    let mut out = env.minion.take().map(|st| st.output).unwrap_or_default();
    if let Some(o) = main_out {
        out.merge_from(&o.output);
    }
    Some(out)
}

/// Fast sweep path step 1 for Full DPS: build ONLY the main minion skill and (when Infernal Legion
/// is present as a derived actor) the Infernal Legion skill.
pub(crate) fn create_minion_sweep_skills<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, env: &Env<'_>, summoner: &ActiveSkill<'_>) -> (Option<ActiveSkill<'a>>, Option<ActiveSkill<'a>>) {
    let Some(setup) = env.minion.as_ref().and_then(|st| env.minion_setups.get(st.setup)) else {
        return (None, None);
    };
    let a = &setup.actor;
    let valid_ids: Vec<&str> = a.skill_list.iter().filter(|id| cx.catalog.effect(id).is_some()).map(String::as_str).collect();
    if valid_ids.is_empty() {
        return (None, None);
    }
    let main_index = a.main_skill_index.clamp(1, valid_ids.len()) - 1;
    let ctx = MinionSkillCtx {
        summon_types: &summoner.skill_types,
        summon_minion_types: summoner.minion_skill_types.as_ref(),
        summon_skill_name: &summoner.effect.name,
        actor_level: a.level,
        template_damage: a.template.damage,
        template_name: &a.template.name,
        weapon1: Some(a.weapon.weapon_type.as_str()),
        weapon1_attack_rate: Some(a.weapon.attack_rate),
        player: &env.player,
        minion_damage_effectiveness: summoner.skill_data.get("minionDamageEffectiveness").copied().unwrap_or(0.0),
        socketed_levels: (!setup.socketed_skill_levels.is_empty()).then_some(&setup.socketed_skill_levels),
    };
    let mut diags = Vec::new();
    let main_skill = cx.catalog.effect(valid_ids[main_index]).map(|eff| build_minion_skill(cx, doc, opts, summoner, eff, &ctx, &mut diags));
    let il_skill = valid_ids
        .iter()
        .enumerate()
        .find(|(i, id)| **id == crate::infernal_legion::SKILL_ID && *i != main_index)
        .and_then(|(_, id)| cx.catalog.effect(id))
        .map(|eff| build_minion_skill(cx, doc, opts, summoner, eff, &ctx, &mut diags));
    (main_skill, il_skill)
}

/// Fast sweep path step 2 for Full DPS (uncached skills): compute main minion skill + optional
/// Infernal Legion derived actor output without cloning `MinionEvaluation` `ModDB`s.
pub(crate) fn minion_offence_fulldps_sweep(
    env: &mut Env<'_>,
    config: &ConfigContext,
    cat: &SkillCatalog,
    main_skill: Option<ActiveSkill<'_>>,
    il_skill: Option<ActiveSkill<'_>>,
) -> Option<(Output, Option<Output>)> {
    let setup_idx = env.minion.as_ref()?.setup;
    if env.minion_setups.get(setup_idx).is_some_and(|s| s.squire.is_some()) {
        let setup = env.minion_setups[setup_idx].clone();
        let out = crate::squire::evaluate_squire(env, &setup, config);
        let _ = env.minion.take();
        return Some((out, None));
    }
    let res = main_skill.and_then(|s| {
        with_minion_env(env, |m| {
            let menv: &Env<'_> = m;
            let mut skill = s;
            skill.skill_mod_db = relayer_mod_db(&skill.skill_mod_db, &menv.player);
            let main_out = crate::offence::offence_on_ex(menv, config, cat, &mut skill, None, Default::default(), true);
            let il_out = il_skill.map(|mut il| {
                let prior = il_reused_output(&main_out.output);
                il.skill_mod_db = relayer_mod_db(&il.skill_mod_db, &menv.player);
                crate::offence::offence_on_ex(menv, config, cat, &mut il, None, prior, true)
            });
            (main_out, il_out)
        })
    });
    let mut out = env.minion.take().map(|st| st.output).unwrap_or_default();
    let mut il_merged = None;
    if let Some((main_o, il_o)) = res {
        out.merge_from(&main_o.output);
        if let Some(il) = il_o {
            let mut merged = out.clone();
            merged.merge_from(&il.output);
            il_merged = Some(merged);
        }
    }
    Some((out, il_merged))
}

/// Fast sweep path step 2 for Full DPS with cached [`crate::skills::CachedActiveSkill`]s:
/// evaluates the minion main skill + optional Infernal Legion derived actor directly over
/// `&menv.player` without `relayer_mod_db` or `env.enemy` clones.
pub(crate) fn minion_offence_fulldps_sweep_cached(
    env: &mut Env<'_>,
    config: &ConfigContext,
    cat: &SkillCatalog,
    cached_main: Option<&crate::skills::CachedActiveSkill>,
    cached_il: Option<&crate::skills::CachedActiveSkill>,
    setup: Option<&MinionSetup>,
) -> Option<(Output, Option<Output>)> {
    let setup_idx = env.minion.as_ref()?.setup;
    if let Some(sq) = setup.filter(|s| s.squire.is_some()).cloned().or_else(|| env.minion_setups.get(setup_idx).filter(|s| s.squire.is_some()).cloned()) {
        let out = crate::squire::evaluate_squire(env, &sq, config);
        let _ = env.minion.take();
        return Some((out, None));
    }
    let res = cached_main.and_then(|cs| {
        let run = |m: &mut Env<'_>| {
            let menv: &Env<'_> = m;
            let mut skill = cs.instantiate_for_offence(cat, Some(&menv.player))?;
            let main_out = crate::offence::offence_on_ex(menv, config, cat, &mut skill, None, Default::default(), true);
            let il_out = cached_il.and_then(|il_cs| {
                let prior = il_reused_output(&main_out.output);
                let mut il_skill = il_cs.instantiate_for_offence(cat, Some(&menv.player))?;
                Some(crate::offence::offence_on_ex(menv, config, cat, &mut il_skill, None, prior, true))
            });
            Some((main_out, il_out))
        };
        match setup {
            Some(s) => with_minion_env_setup(env, s, true, run),
            None => with_minion_env(env, run),
        }
    });
    let mut out = env.minion.take().map(|st| st.output).unwrap_or_default();
    let mut il_merged = None;
    if let Some(Some((main_o, il_o))) = res {
        out.merge_from(&main_o.output);
        if let Some(il) = il_o {
            let mut merged = out.clone();
            merged.merge_from(&il.output);
            il_merged = Some(merged);
        }
    }
    Some((out, il_merged))
}

/// Fast sweep path step 2 with a cached [`crate::skills::CachedActiveSkill`]: instantiates the
/// minion skill directly over `&menv.player` without an intermediate `relayer_mod_db`, `MinionSetup`,
/// or `env.enemy` clone.
pub(crate) fn minion_offence_main_sweep_cached(
    env: &mut Env<'_>,
    config: &ConfigContext,
    cat: &SkillCatalog,
    cached_skill: Option<&crate::skills::CachedActiveSkill>,
    setup: Option<&MinionSetup>,
) -> Option<Output> {
    let setup_idx = env.minion.as_ref()?.setup;
    if let Some(sq) = setup.filter(|s| s.squire.is_some()).cloned().or_else(|| env.minion_setups.get(setup_idx).filter(|s| s.squire.is_some()).cloned()) {
        let out = crate::squire::evaluate_squire(env, &sq, config);
        let _ = env.minion.take();
        return Some(out);
    }
    let main_out = cached_skill.and_then(|cs| {
        let run = |m: &mut Env<'_>| {
            let menv: &Env<'_> = m;
            let mut skill = cs.instantiate_for_offence(cat, Some(&menv.player))?;
            Some(crate::offence::offence_on_ex(menv, config, cat, &mut skill, None, Default::default(), true))
        };
        match setup {
            Some(s) => with_minion_env_setup(env, s, true, run),
            None => with_minion_env(env, run),
        }
    });
    let mut out = env.minion.take().map(|st| st.output).unwrap_or_default();
    if let Some(Some(o)) = main_out {
        out.merge_from(&o.output);
    }
    Some(out)
}

/// `calcs.offence(env, env.minion, env.minion.mainSkill)` at the end of `calcs.perform` (after
/// the player's offence), then — as `calcFullDPS` does for a minion in Full DPS — the offence
/// of the first Infernal Legion skill that is not the minion's main skill. Each runs on a copy
/// of the minion skill re-layered over the final minion ModDB, in the minion env (the minion's
/// output holds its pools and defences; the enemy is the env's after the player's offence).
pub fn minion_offence(env: &mut Env<'_>, config: &ConfigContext, cat: &SkillCatalog, skills: &[ActiveSkill<'_>]) -> Option<MinionOffence> {
    let setup_idx = env.minion.as_ref()?.setup;
    if env.minion_setups.get(setup_idx).is_some_and(|s| s.squire.is_some()) {
        let setup = env.minion_setups[setup_idx].clone();
        let output = crate::squire::evaluate_squire(env, &setup, config);
        let main_skill_id = setup
            .actor
            .skill_list
            .get(setup.actor.main_skill_index.saturating_sub(1))
            .cloned()
            .unwrap_or_else(|| crate::squire::SQUIRE_SKILL_ID.into());
        return Some(MinionOffence {
            main_skill_id,
            main: OffenceResult { output, ..Default::default() },
            infernal_legion: None,
        });
    }
    let main_index = env.minion.as_ref().and_then(|st| env.minion_setups.get(st.setup)).map(|s| s.actor.main_skill_index)?;
    let main_index = main_index.clamp(1, skills.len().max(1)) - 1;
    let main = skills.get(main_index)?;
    let il = skills.iter().enumerate().find(|(i, s)| s.effect.id == crate::infernal_legion::SKILL_ID && *i != main_index).map(|(_, s)| s);
    with_minion_env(env, |m| {
        let menv: &Env<'_> = m;
        let run = |s: &ActiveSkill<'_>, prior: Output| {
            let mut skill = s.clone();
            skill.skill_mod_db = relayer_mod_db(&s.skill_mod_db, &menv.player);
            offence_on(menv, config, cat, &mut skill, None, prior)
        };
        let main_out = run(main, Default::default());
        // `calcFullDPS` runs the IL offence on `minion.output` without clearing it: a main skill
        // that sets top-level crit (a spell; attacks keep it under `MainHand`) leaves `CritEffect`
        // there, so IL's `if not output.CritEffect` block is skipped and its fields persist.
        let prior = il_reused_output(&main_out.output);
        MinionOffence { main_skill_id: main.effect.id.clone(), main: main_out, infernal_legion: il.map(|s| run(s, prior)) }
    })
}

/// The top-level fields of the minion's main-skill output that PoB2's reused `minion.output`
/// carries into the Infernal Legion offence and that `calcs.offence` only writes inside its
/// `if not output.CritEffect` block (`CalcOffence.lua` crit multiplier section). Empty when the
/// main skill left no top-level `CritEffect`, so IL computes its own crit multiplier.
fn il_reused_output(main: &Output) -> Output {
    let mut prior = Output::default();
    if main.get("CritEffect").is_some() {
        for k in ["CritEffect", "CritMultiplier", "PreEffectiveCritMultiplier", "BonusCritDotMultiplier", "CritBifurcates"] {
            if let Some(v) = main.get(k) {
                prior.set(k, v);
            }
        }
    }
    prior
}

/// The evaluated minion of an env after `perform` (`None` without a main-skill minion), with
/// the minion offence merged into `output.Minion` and the Infernal Legion outputs on its
/// derived actor (the minion's output overwritten by the IL offence, as `captureFields` sees
/// it; never part of the minion's `CombinedDPS`).
pub fn evaluation(env: &Env<'_>, offence: Option<MinionOffence>) -> Option<MinionEvaluation> {
    let st = env.minion.as_ref()?;
    let setup = env.minion_setups.get(st.setup)?;
    let mut output = st.output.clone();
    let q = minion_store_cfg(&env.player, &env.enemy);
    let inc = st.db.sum(ModKind::Inc, &q, &["Life"]);
    let more = st.db.more(&q, &["Life"]);
    output.set("LifeInc", inc);
    output.set("LifeMore", more);
    output.set("LifeNetScaling", (1.0 + inc / 100.0) * more);
    let mut derived = setup.derived.clone();
    let (main_skill_id, main) = match offence {
        Some(o) => {
            output.merge_from(&o.main.output);
            if let (Some(il), Some(d)) = (&o.infernal_legion, derived.first_mut()) {
                let mut out = output.clone();
                out.merge_from(&il.output);
                d.outputs = out;
            }
            (Some(o.main_skill_id), Some(o.main))
        }
        None => (None, None),
    };
    Some(MinionEvaluation { group: setup.group, skill_id: setup.skill_id.clone(), actor: setup.actor.clone(), derived, output, mod_db: st.db.clone(), parent_db: env.player.clone(), enemy_db: env.enemy.clone(), main_skill_id, offence: main })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_precedence_and_exhausted_table() {
        let tables = MinionTables { level_table: (1..=40).map(|i| 2.0 * i as f64).collect(), ..Default::default() };
        let base = LevelInputs { enemy_level: 83.0, character_level: 97.0, gem_level: 20, ..Default::default() };
        assert_eq!(resolve_level(&tables, &base, "x").0, 40.0);
        assert_eq!(resolve_level(&tables, &LevelInputs { is_enemy_level: true, ..base }, "x").0, 83.0);
        assert_eq!(resolve_level(&tables, &LevelInputs { triggered_skill_level: Some(10), ..base }, "x").0, 20.0);
        assert_eq!(resolve_level(&tables, &LevelInputs { player_level_cap: Some(60.0), ..base }, "x").0, 60.0);
        assert_eq!(resolve_level(&tables, &LevelInputs { explicit: Some(150.0), ..base }, "x").0, 100.0);
        let (l, d) = resolve_level(&tables, &LevelInputs { gem_level: 41, ..base }, "x");
        assert_eq!(l, 1.0);
        assert_eq!(d.map(|d| d.code), Some("minion.level_table_exhausted".to_string()));
        assert_eq!(totem_level(&tables, 41), 1.0);
        assert_eq!(totem_level(&tables, 40), 80.0);
    }

    #[test]
    fn rounding_and_kind_helpers() {
        assert_eq!(round_to(1.244, 2), 1.24);
        assert_eq!(round_to(1.245_000_1, 2), 1.25);
        assert_eq!(round_to(2.5, 0), 3.0);
        assert!(MinionKind::Spectre.monster_damage() && MinionKind::Companion.monster_damage());
        assert!(!MinionKind::Minion.monster_damage() && !MinionKind::Totem.monster_damage());
    }

    #[test]
    fn minion_modifier_type_filter() {
        let wrap = |name: &str, ty: Option<&str>| {
            let mut fields = BTreeMap::new();
            if let Some(t) = ty {
                fields.insert("type".to_string(), Lit::Str(t.into()));
            }
            ModValue::List(ListPayload::Wrapped { inner: Box::new(Mod::num(name, ModKind::Inc, 10.0)), fields })
        };
        let got = minion_modifier_payloads(vec![wrap("Life", None), wrap("Damage", Some("RaisedSkeletonWarriors")), wrap("Speed", Some("RaisedZombie"))], "RaisedSkeletonWarriors");
        assert_eq!(got.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Life", "Damage"]);
        let mut db = ModDB::new();
        add_minion_modifiers(&mut db, &got);
        assert_eq!(db.sum(ModKind::Inc, &QueryConfig::new(), &["Life"]), 10.0);
    }
}
