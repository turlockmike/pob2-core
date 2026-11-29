//! CAP-08 Phase 1 pipeline: environment setup and the player stages of `calcs.perform` that
//! precede `calcs.defence` (docs/specs/CAP-08 §6.1 stages 1, 3–6, 13, 15; §6.2).
//!
//! [`init_env`] is the player/enemy part of PoB2 `calcs.initEnv`: class base attributes, the
//! common `calcs.initModDB` mods, per-level Life / Mana / Accuracy, resistance penalty, config
//! mods, the item ModDB merge (from a CAP-05 [`EquipmentState`]), item-granted passives, the
//! allocated tree mods (keystones as `Keystone` markers) and the quiver / amulet bonus-effect
//! re-scaling. [`perform`] runs keystone merges, slot bonus effects, flask and charm buffs
//! (`CharmLimit`, `EmptyCharms`), attributes and their bonuses, requirements, charges, the misc
//! buffs that touch Phase 1 outputs, and then [`crate::defence::defence`]. Skills are CAP-06:
//! the only skill input is the optional [`MainSkillFacts`] that drives PoB's combat conditions.
//! Every rounding happens at the same point and with the same primitive as in PoB2.


mod buffs;
mod enemy;
mod init;
mod pools;

pub use buffs::{charges, curse_limits, merge_keystones, misc_buffs};
pub(crate) use buffs::{merge_buff, payload_mod, same_params};
pub(crate) use enemy::enemy_modifier_mods;
pub use init::{init_env, init_mod_db};
pub(crate) use init::{lua_coerce, lua_num, sourced};
pub use pools::{actor_weapon_conditions, attribs_conditions, calculate_attributes, requirements};

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use pob2_mods::{ActorCtx, Mod, ModDB, ModKind, QueryConfig};

use buffs::{extra_auras, flask_outputs, merge_charms, merge_flasks};
use enemy::{apply_enemy_modifiers, slot_bonus_effects};

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::equipment::{EquipmentState, EquippedSlot};
use crate::tree::{NodeInput, TreeInput};
use crate::CAP08;

/// Buff mode (`calcsInput.misc_buffMode`; the main env always uses `Effective`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuffMode {
    Unbuffed,
    Buffed,
    Combat,
    #[default]
    Effective,
}

impl BuffMode {
    /// `(mode_buffs, mode_combat, mode_effective)`.
    // @spec CAP-08#4
    pub fn flags(self) -> (bool, bool, bool) {
        match self {
            BuffMode::Unbuffed => (false, false, false),
            BuffMode::Buffed => (true, false, false),
            BuffMode::Combat => (true, true, false),
            BuffMode::Effective => (true, true, true),
        }
    }
}

/// Main-skill facts from CAP-06 that PoB reads while setting combat conditions
/// (`actor.mainSkill.skillFlags` / `skillTypes`). `None` in [`PerformOptions`] = no main skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MainSkillFacts {
    pub attack: bool,
    pub spell: bool,
    pub hit: bool,
    pub minion: bool,
    pub duration: bool,
    pub totem: bool,
    pub trap: bool,
    pub mine: bool,
    pub triggered: bool,
    pub movement: bool,
    pub channel: bool,
    pub vaal: bool,
    pub bear: bool,
    pub wolf: bool,
    pub wyvern: bool,
}

/// Evaluation options of the Phase 1 pipeline.
#[derive(Debug, Clone, Copy, Default)]
pub struct PerformOptions {
    pub buff_mode: BuffMode,
    pub main_skill: Option<MainSkillFacts>,
    /// `hasActiveSkillExposureSource` per element (Fire, Cold, Lightning): an active skill can
    /// apply that exposure (CAP-06 skill set; all false without skills).
    pub skill_exposure: [bool; 3],
    /// Distinct skill-type counts of the skill list (`None` = no skill set, Phase 1).
    pub skill_type_counts: Option<SkillTypeCounts>,
}

/// Distinct granted-effect counts over `env.player.activeSkillList` that `calcs.perform` stores
/// as player multipliers in its skill loop (CAP-08 §6.1): `PersistentMinionTypes` (skills with
/// `SkillType.Minion` and `SkillType.Persistent`, e.g. read by Muster), `AmmoTypes`
/// (`CrossbowAmmoSkill`) and `GrenadeTypes` (`Grenade`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SkillTypeCounts {
    pub persistent_minion_types: f64,
    pub ammo_types: f64,
    pub grenade_types: f64,
}

/// Player output keys (`env.player.output`, oracle names).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    values: BTreeMap<String, f64>,
}

impl Output {
    /// Output value, if produced.
    // @spec CAP-08#5
    pub fn get(&self, key: &str) -> Option<f64> {
        self.values.get(key).copied()
    }

    /// Output value or 0 (`output[key] or 0`).
    // @spec CAP-08#5
    pub fn num(&self, key: &str) -> f64 {
        self.get(key).unwrap_or(0.0)
    }

    /// Write one output key.
    // @spec CAP-08#5
    pub fn set(&mut self, key: &str, v: f64) {
        self.values.insert(key.to_string(), v);
    }

    /// Delete one output key (`output[key] = nil`).
    // @spec CAP-08#5
    pub fn remove(&mut self, key: &str) {
        self.values.remove(key);
    }

    /// All keys in name order.
    // @spec CAP-08#5
    pub fn iter(&self) -> impl Iterator<Item = (&str, f64)> {
        self.values.iter().map(|(k, v)| (k.as_str(), *v))
    }
}

/// One evaluation environment (CAP-08 §4 `Env` + `ActorState` for the player and enemy).
pub struct Env<'a> {
    pub game: &'a GameData,
    pub tree: &'a TreeInput,
    pub equipment: &'a EquipmentState,
    pub player: ModDB<'static>,
    pub enemy: ModDB<'static>,
    pub output: Output,
    pub level: f64,
    pub enemy_level: f64,
    pub weapon_set: u8,
    pub mode_buffs: bool,
    pub mode_combat: bool,
    pub mode_effective: bool,
    /// `env.player.itemList` (non-flask, non-charm items) in slot order.
    pub item_list: Vec<&'a EquippedSlot>,
    /// `env.flasks` / `env.charms`: active entries in slot order.
    pub flasks: Vec<&'a EquippedSlot>,
    pub charms: Vec<&'a EquippedSlot>,
    /// Item-granted passive nodes (`env.grantedPassives`) not already allocated.
    pub granted: Vec<NodeInput>,
    pub keystones_added: BTreeSet<String>,
    pub main_skill: Option<MainSkillFacts>,
    pub skill_exposure: [bool; 3],
    /// Skill-list type counts of the skill loop (`PersistentMinionTypes`, …).
    pub skill_type_counts: Option<SkillTypeCounts>,
    /// CAP-06 skill buffs / debuffs / curses / exposure facts applied by [`perform`]
    /// (`None` = no skill set, Phase 1).
    pub skill_effects: Option<crate::buffs::SkillEffects>,
    /// CAP-06 reserving skills of the env (`activeSkillList` rows of
    /// `doActorLifeManaSpiritReservation`; empty = no skill set, Phase 1).
    pub skill_reservations: Vec<crate::reservation::ReservationEntry>,
    /// CAP-06 `env.requirementsTableGems` (gem and "Support Gems" rows; empty = no skill set,
    /// Phase 1).
    pub skill_requirements: Vec<crate::skills::GemRequirementRow>,
    /// `configInput.conditionLowEnergyShield`.
    pub config_low_es: bool,
    /// `configInput.conditionLowLife`.
    pub config_low_life: bool,
    /// `configInput.EHPUnluckyWorstOf` (1 when unset).
    pub unlucky_worst_of: f64,
    pub diagnostics: Vec<Diagnostic>,
    /// `actor.parent`: the parent ModDB of a minion env (`None` for the player env).
    pub parent: Option<&'a ModDB<'static>>,
    /// `actor.weaponData1/2.type` of an actor without items (minions); `None` = read the
    /// weapon slots of `item_list` (player).
    pub actor_weapons: Option<ActorWeapons>,
    /// CAP-07 summoning-skill facts of every minion group of the skill set (pass 1).
    pub minion_setups: Vec<crate::minions::MinionSetup>,
    /// Index into [`Self::minion_setups`] of the main skill's minion (`env.minion`).
    pub main_minion: Option<usize>,
    /// The main skill's minion actor while `perform` runs it (`env.minion`).
    pub minion: Option<Box<crate::minions::MinionState>>,
}

/// Weapon types of an actor whose weapons are not items (`minion.weaponData1.type`,
/// `minion.weaponData2.type`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ActorWeapons {
    /// `weaponData1.type` (`"None"` when unarmed).
    pub weapon1: String,
    /// `weaponData2.type` (`None` = the empty table PoB gives minions).
    pub weapon2: Option<String>,
    /// `weaponData1` as an offence `source` table (`AttackRate`, `CritChance`,
    /// `<Type>Min|Max`, `Range`).
    pub data1: Option<std::collections::BTreeMap<String, f64>>,
}

/// The CAP-08 Phase 1 result for the player.
#[derive(Debug, Clone)]
pub struct Phase1Result {
    pub output: Output,
    pub diagnostics: Vec<Diagnostic>,
}

impl<'a> Env<'a> {
    /// Player query config with the store's actors (PoB `cfg = nil` on `env.modDB`, whose
    /// `actor.enemy` / `actor.player` are always set).
    // @spec CAP-08#4
    pub fn q(&self) -> QueryConfig<'_> {
        // `getActor("player")` of a minion resolves through its parent (ModStore `getActor`).
        let player: &ModDB<'_> = match self.parent {
            Some(p) => p,
            None => &self.player,
        };
        QueryConfig { actors: ActorCtx { enemy: Some(&self.enemy), player: Some(player), parent: self.parent.map(|p| p as &ModDB<'_>), ..Default::default() }, ..QueryConfig::new() }
    }

    /// Enemy query config.
    // @spec CAP-08#4
    pub fn qe(&self) -> QueryConfig<'_> {
        QueryConfig { actors: ActorCtx { enemy: Some(&self.player), player: Some(&self.player), ..Default::default() }, ..QueryConfig::new() }
    }

    /// `modDB:Sum(kind, nil, names…)` on the player.
    // @spec CAP-08#4
    pub fn sum(&self, kind: ModKind, names: &[&str]) -> f64 {
        self.player.sum(kind, &self.q(), names)
    }

    /// `modDB:More(nil, names…)`.
    // @spec CAP-08#4
    pub fn more(&self, names: &[&str]) -> f64 {
        self.player.more(&self.q(), names)
    }

    /// `modDB:Flag(nil, names…)`.
    // @spec CAP-08#4
    pub fn flag(&self, names: &[&str]) -> bool {
        self.player.flag(&self.q(), names)
    }

    /// `modDB:Override(nil, names…)` as a number.
    // @spec CAP-08#4
    pub fn override_num(&self, names: &[&str]) -> Option<f64> {
        self.player.override_val(&self.q(), names).and_then(|v| v.as_f64())
    }

    /// `modDB:Max(nil, names…)`.
    // @spec CAP-08#4
    pub fn max(&self, names: &[&str]) -> Option<f64> {
        self.player.max_val(&self.q(), names)
    }

    /// `calcLib.mod(modDB, nil, names…)`.
    // @spec CAP-08#4
    pub fn calc_mod(&self, names: &[&str]) -> f64 {
        (1.0 + self.sum(ModKind::Inc, names) / 100.0) * self.more(names)
    }

    /// `calcLib.val(modDB, name)`.
    // @spec CAP-08#4
    pub fn val(&self, name: &str) -> f64 {
        self.player.val(&self.q(), name)
    }

    /// Write an output key; it also becomes the actor stat that `PerStat` / `PercentStat` /
    /// `StatThreshold` tags read (`actor.output`).
    // @spec CAP-08#4
    pub fn out(&mut self, key: &str, v: f64) {
        self.output.set(key, v);
        self.player.set_stat(key, v);
    }

    /// `env.player.itemList[slot]`.
    // @spec CAP-08#4
    pub fn item(&self, slot: &str) -> Option<&'a EquippedSlot> {
        self.item_list.iter().copied().find(|s| s.slot == slot)
    }

    /// `env.player.modDB:NewMod(...)` with a text source.
    // @spec CAP-08#4
    pub fn new_mod(&mut self, m: Mod, source: &str) {
        self.player.add_mod(sourced(m, source));
    }
}

/// Run the Phase 1 stages of `calcs.perform` up to and including `calcs.defence`.
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-08#6.5, CAP-08#6.8
pub fn perform(env: &mut Env<'_>) {
    merge_keystones(env);
    crate::minions::perform_init(env);
    if !env.equipment.talisman_mods.is_empty() {
        env.item_list.retain(|s| s.slot != "Amulet");
    }
    if env.flag(&["AlchemistsGenius"]) {
        let e = 1.0 + env.sum(ModKind::Inc, &["BuffEffectOnSelf"]) / 100.0;
        env.new_mod(Mod::num("FlaskEffect", ModKind::Inc, libm::floor(10.0 * e)), "Alchemist's Genius");
        env.new_mod(Mod::num("FlaskChargesGained", ModKind::Inc, libm::floor(20.0 * e)), "Alchemist's Genius");
    }
    if env.flag(&["Condition:BannerPlanted"]) {
        let max = env.sum(ModKind::Base, &["MaximumValour"]);
        let stacks = env.sum(ModKind::Base, &["Multiplier:ValourStacks"]);
        env.new_mod(Mod::num("Multiplier:BannerValour", ModKind::Base, f64::min(stacks, max)), "Base");
    }
    if env.flag(&["CryWolfMinimumPower"]) && env.sum(ModKind::Base, &["WarcryPower"]) < 10.0 {
        env.new_mod(Mod::num("WarcryPower", ModKind::Override, 10.0), "Minimum Warcry Power from CryWolf");
    }
    if env.flag(&["WarcryInfinitePower"]) {
        env.new_mod(Mod::num("WarcryPower", ModKind::Override, 999999.0), "Warcries have infinite power");
    }
    let warcry = env.override_num(&["WarcryPower"]).unwrap_or_else(|| env.sum(ModKind::Base, &["WarcryPower"]));
    env.out("WarcryPower", warcry);
    env.player.set_multiplier("WarcryPower", warcry);
    apply_enemy_modifiers(env);
    crate::minions::perform_enemy_modifiers(env);
    // Skill loop: `env.modDB.multipliers[PersistentMinionTypes | AmmoTypes | GrenadeTypes]`.
    if let Some(c) = env.skill_type_counts {
        env.player.set_multiplier("PersistentMinionTypes", c.persistent_minion_types);
        env.player.set_multiplier("AmmoTypes", c.ammo_types);
        env.player.set_multiplier("GrenadeTypes", c.grenade_types);
    }
    crate::minions::perform_minion_limits(env);

    if env.flag(&["ConvertArmourESToLife"]) {
        for slot in ["Helmet", "Gloves", "Boots", "Body Armour", "Weapon 2", "Weapon 3"] {
            let Some(s) = env.item(slot) else { continue };
            if s.item.armour_data.is_some() {
                let es = s.item.armour_value("EnergyShield", env.level);
                if es > 0.0 {
                    env.new_mod(Mod::num("Life", ModKind::Base, es), &format!("{slot} ES to Life Conversion"));
                }
            }
        }
    }
    slot_bonus_effects(env);
    if env.flag(&["ConvertBodyArmourArmourEvasionToWard"]) {
        if let Some(s) = env.item("Body Armour").filter(|s| s.item.armour_data.is_some()) {
            let ward = s.item.armour_value("Evasion", env.level) + s.item.armour_value("Armour", env.level);
            if ward > 0.0 {
                let mult = env.sum(ModKind::Base, &["BodyArmourArmourEvasionToWardPercent"]) / 100.0;
                env.new_mod(Mod::num("Ward", ModKind::Base, ward * mult), "Body Armour Armour And Evasion Rating to Ward Conversion");
            }
        }
    }
    if env.flag(&["MagebloodEquipped"]) {
        env.diagnostics.push(Diagnostic::warning("calc.unsupported_hook", CAP08, "Mageblood", "Mageblood legacy effects are not modelled"));
    }
    flask_outputs(env);
    if env.mode_combat {
        merge_flasks(env);
        merge_charms(env);
        merge_keystones(env);
    }
    attribs_conditions(env);
    crate::minions::perform_after_attribs(env);
    requirements(env);
    if env.flag(&["Condition:OnConsecratedGround"]) {
        let e = 1.0 + env.sum(ModKind::Inc, &["ConsecratedGroundEffect"]) / 100.0;
        env.new_mod(Mod::num("LifeRegenPercent", ModKind::Base, 5.0 * e), "Consecrated Ground");
        env.new_mod(Mod::num("CurseEffectOnSelf", ModKind::Inc, -50.0 * e), "Consecrated Ground");
    }
    merge_keystones(env);
    crate::recovery::merge_flask_recovery(env);
    charges(env);
    let (curse_limit, mark_limit) = curse_limits(env);
    env.out("EnemyCurseLimit", curse_limit);
    env.out("EnemyMarkLimit", mark_limit);
    let effects = env.skill_effects.take();
    if let Some(fx) = &effects {
        crate::buffs::apply_effects(env, fx);
    }
    extra_auras(env);
    crate::minions::perform_after_buffs(env, effects.as_ref());
    merge_keystones(env);
    charges(env);
    misc_buffs(env);
    crate::minions::perform_after_misc(env);
    crate::minions::perform_pools(env);
    crate::defence::life_mana_spirit(env);
    crate::defence::defence(env);
    if let Some(fx) = &effects {
        crate::buffs::apply_exposure(env, &fx.exposure, fx.frost_bomb_exposure_cap);
    }
    env.skill_effects = effects;
    crate::minions::perform_defence(env);
    crate::mechanics::poe2_stats::player_outputs(env);
}

/// `init_env` + `perform`, keeping the env: its player ModDB is the parent layer of every
/// CAP-06 skill ModDB ([`crate::skills::resolve_skills`]).
// @spec CAP-08#5, CAP-06#4.3
pub fn evaluate_env<'a>(game: &'a GameData, doc: &BuildDoc, tree: &'a TreeInput, config: &ConfigContext, equipment: &'a EquipmentState, opts: &PerformOptions) -> Env<'a> {
    let mut env = init_env(game, doc, tree, config, equipment, opts);
    perform(&mut env);
    env
}

/// One-call Phase 1 evaluation: `init_env` + `perform` for an equipment state.
// @spec CAP-08#5, CAP-08#10.1
pub fn evaluate_phase1(game: &GameData, doc: &BuildDoc, tree: &TreeInput, config: &ConfigContext, equipment: &EquipmentState, opts: &PerformOptions) -> Phase1Result {
    let mut env = init_env(game, doc, tree, config, equipment, opts);
    perform(&mut env);
    let mut diagnostics = config.diagnostics.clone();
    diagnostics.append(&mut env.diagnostics);
    Phase1Result { output: env.output, diagnostics }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::buffs::{params_key, scaled, BuffTable};
    use super::init::{cond, mult};
    use pob2_mods::Lit;

    // @spec CAP-08#4, CAP-08#5
    #[test]
    fn buff_modes_and_output_map() {
        assert_eq!(BuffMode::default().flags(), (true, true, true));
        assert_eq!(BuffMode::Unbuffed.flags(), (false, false, false));
        assert_eq!(BuffMode::Buffed.flags(), (true, false, false));
        assert_eq!(BuffMode::Combat.flags(), (true, true, false));
        let mut o = Output::default();
        o.set("Life", 10.0);
        assert_eq!(o.get("Life"), Some(10.0));
        assert_eq!(o.num("Mana"), 0.0);
        assert_eq!(o.iter().count(), 1);
        assert_eq!(lua_num(25.0), "25");
        assert_eq!(lua_num(12.5), "12.5");
    }

    // @spec CAP-05#6.5, CAP-05#6.6, CAP-08#6.1
    #[test]
    fn merge_buff_keeps_the_larger_value_and_scales() {
        let mut dest = vec![Mod::num("Armour", ModKind::Inc, 20.0)];
        merge_buff(&mut dest, vec![Mod::num("Armour", ModKind::Inc, 30.0), Mod::num("Evasion", ModKind::Inc, 5.0), Mod::num("Armour", ModKind::Inc, 10.0)]);
        assert_eq!(dest.len(), 2);
        assert_eq!(dest[0].number(), Some(30.0));
        let mut t = BuffTable::default();
        t.merge("b", vec![Mod::flag("X")]);
        t.merge("a", vec![Mod::num("Life", ModKind::Base, 1.0)]);
        t.merge("b", vec![Mod::flag("X")]);
        let all = t.into_mods();
        assert_eq!(all.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["X", "Life"]);
        assert!(same_params(&Mod::num("A", ModKind::Base, 1.0), &Mod::num("A", ModKind::Base, 2.0)));
        assert_ne!(params_key(&[Mod::num("A", ModKind::Base, 1.0)]), params_key(&[Mod::num("A", ModKind::Inc, 1.0)]));
        let s = scaled(&[Mod::num("Life", ModKind::Base, 10.0), Mod::num("Life", ModKind::Inc, 3.0), Mod::flag("F")], 1.5);
        assert_eq!(s.iter().map(|m| m.number()).collect::<Vec<_>>(), [Some(15.0), Some(4.0), None]);
        let tags = [cond("X", true), mult("Level", &[("base", Lit::Num(16.0))])];
        assert!(tags[0].flag("neg"));
        assert_eq!(tags[1].num("base"), Some(16.0));
    }

    // @spec CAP-08#6.1, CAP-08#6.5
    #[test]
    fn init_mod_db_sets_conditions_and_caps() {
        let game = crate::constants::tests_support::empty_game();
        let mut db = ModDB::new();
        init_mod_db(&mut db, &game, (true, false, true));
        assert!(db.conditions["Buffed"] && !db.conditions["Combat"] && db.conditions["Effective"]);
        assert_eq!(db.sum(ModKind::Base, &QueryConfig::new(), &["TotemFireResistMax"]), 75.0);
        db.set_condition("Maimed", true);
        assert_eq!(db.sum(ModKind::Inc, &QueryConfig::new(), &["MovementSpeed"]), -30.0);
        assert_eq!(db.sum(ModKind::Inc, &QueryConfig::new(), &["Evasion"]), -15.0);
    }
}
