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

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use pob2_mods::round::round0;
use pob2_mods::{ActorCtx, KeywordFlags, Lit, LitTable, ListPayload, Mod, ModDB, ModFlags, ModKind, ModValue, QueryConfig, Tag, TagKind};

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

/// Tag parameters `ModStore:EvalMod` uses in arithmetic (`tag.percent / 100`, `/ tag.div`, …).
const ARITHMETIC_TAG_PARAMS: [&str; 6] = ["percent", "div", "limit", "base", "threshold", "thresholdPercent"];

/// Lua arithmetic coercion of a numeric-string mod value: ModCache keeps some values as strings
/// (`value = "100"`), which `ModStore:Sum` / `More` add as numbers. Numeric (non-FLAG,
/// non-LIST) mods whose string parses as a number carry that number; likewise numeric-string
/// arithmetic tag parameters (`{ type = "PercentStat", percent = "6" }` from a parser capture).
// @spec CAP-03#5, CAP-08#6.5
pub(crate) fn lua_coerce(mut m: Mod) -> Mod {
    if !matches!(m.kind, ModKind::Flag | ModKind::List) {
        if let ModValue::Str(v) = &m.value {
            if let Ok(n) = v.trim().parse::<f64>() {
                m.value = ModValue::Number(n);
            }
        }
    }
    for t in m.tags.iter_mut() {
        for k in ARITHMETIC_TAG_PARAMS {
            if let Some(Lit::Str(v)) = t.params.get(k) {
                if let Ok(n) = v.trim().parse::<f64>() {
                    t.params.insert(k.to_string(), Lit::Num(n));
                }
            }
        }
    }
    m
}

/// Mod with a text source (`modLib.createMod(…, source)`).
// @spec CAP-08#4
pub(crate) fn sourced(mut m: Mod, source: &str) -> Mod {
    m.source_label = Some(source.to_string());
    m
}

/// `{ type = "Condition", var = v [, neg = true] }`.
// @spec CAP-08#4
fn cond(var: &str, neg: bool) -> Tag {
    let t = Tag::condition(var);
    if neg {
        t.with("neg", true)
    } else {
        t
    }
}

/// `{ type = "Multiplier", var = v, … }` with extra numeric / string fields.
// @spec CAP-08#4
fn mult(var: &str, extra: &[(&str, Lit)]) -> Tag {
    let mut t = Tag::new(TagKind::Multiplier).with("var", var);
    for (k, v) in extra {
        t = t.with(k, v.clone());
    }
    t
}

/// `calcs.initModDB(env, modDB)`: stats and conditions common to the player and the enemy.
// @spec CAP-08#6.1, CAP-08#6.5
pub fn init_mod_db(db: &mut ModDB<'_>, game: &GameData, modes: (bool, bool, bool)) {
    let c = |k: &str| game.char_const(k);
    let base = |name: &str, v: f64| sourced(Mod::num(name, ModKind::Base, v), "Base");
    let max_res = c("base_maximum_all_resistances_%");
    for r in ["FireResistMax", "ColdResistMax", "LightningResistMax", "ChaosResistMax"] {
        db.add_mod(base(r, max_res));
    }
    for r in ["TotemFireResistMax", "TotemColdResistMax", "TotemLightningResistMax", "TotemChaosResistMax"] {
        db.add_mod(base(r, 75.0));
    }
    let block_max = c("object_inherent_base_maximum_block_%_from_ot");
    db.add_mod(base("BaseBlockChanceMax", block_max));
    db.add_mod(base("BaseSpellBlockChanceMax", block_max));
    db.add_mod(base("SpellDodgeChanceMax", 75.0));
    db.add_mod(base("ChargeDuration", 15.0));
    db.add_mod(base("PowerChargesMax", c("max_power_charges")));
    db.add_mod(base("FrenzyChargesMax", c("max_frenzy_charges")));
    db.add_mod(base("EnduranceChargesMax", c("max_endurance_charges")));
    db.add_mod(base("MaximumRage", game.game_const("BaseMaximumRage")));
    for (n, v) in [
        ("SiphoningChargesMax", 0.0),
        ("ChallengerChargesMax", 0.0),
        ("BlitzChargesMax", 0.0),
        ("InspirationChargesMax", 5.0),
        ("CrabBarriersMax", 0.0),
        ("BrutalChargesMax", 0.0),
        ("AbsorptionChargesMax", 0.0),
        ("AfflictionChargesMax", 0.0),
        ("BloodChargesMax", 5.0),
        ("MaxLifeLeechRate", 20.0),
        ("MaxManaLeechRate", 20.0),
        ("ImpaleStacksMax", 5.0),
        ("IgniteStacksMax", 1.0),
        ("BleedStacksMax", 1.0),
        ("PoisonStacksMax", 1.0),
        ("MaxEnergyShieldLeechRate", 10.0),
        ("MaxLifeLeechInstance", 10.0),
        ("MaxManaLeechInstance", 10.0),
        ("MaxEnergyShieldLeechInstance", 10.0),
        ("TrapThrowingTime", 0.6),
        ("MineLayingTime", 0.3),
        ("WarcryCastTime", 0.8),
        ("TotemPlacementTime", 0.6),
        ("BallistaPlacementTime", 0.35),
        ("ShockStacksMax", 1.0),
        ("ChillStacksMax", 1.0),
        ("ScorchStacksMax", 1.0),
    ] {
        db.add_mod(base(n, v));
    }
    let tagged = |name: &str, kind: ModKind, v: f64, tags: Vec<Tag>| {
        let mut m = sourced(Mod::num(name, kind, v), "Base");
        m.tags = tags;
        m
    };
    db.add_mod(tagged("MovementSpeed", ModKind::Inc, -30.0, vec![cond("Maimed", false)]));
    db.add_mod(tagged("Evasion", ModKind::Inc, -15.0, vec![cond("Maimed", false)]));
    db.add_mod(tagged("MovementSpeed", ModKind::Inc, -30.0, vec![cond("Hindered", false)]));
    let pct_life = Tag::new(TagKind::PercentStat).with("stat", "Life").with("percent", 1.0);
    db.add_mod(tagged("AilmentThreshold", ModKind::Base, 50.0, vec![pct_life.clone()]));
    db.add_mod(tagged("PoiseThreshold", ModKind::Base, 50.0, vec![pct_life]));
    db.add_mod(tagged("DamageTaken", ModKind::Inc, 10.0, vec![cond("Intimidated", false)]));
    db.add_mod(tagged("DamageTaken", ModKind::Inc, 10.0, vec![cond("Intimidated", true), cond("Party:Intimidated", false)]));
    db.add_mod(tagged("Damage", ModKind::Inc, -10.0, vec![cond("Intimidated", false)]));
    db.add_mod(tagged("Damage", ModKind::Inc, -10.0, vec![cond("Intimidated", true), cond("Party:Intimidated", false)]));
    db.add_mod(tagged("DamageTaken", ModKind::Inc, 10.0, vec![cond("Unnerved", false)]).with_flags(ModFlags::SPELL));
    db.add_mod(tagged("DamageTaken", ModKind::Inc, 10.0, vec![cond("Unnerved", true), cond("Party:Unnerved", false)]).with_flags(ModFlags::SPELL));
    db.add_mod(tagged("Damage", ModKind::More, -10.0, vec![cond("Debilitated", false)]));
    let faerie = mult("FaerieFireStack", &[("limit", Lit::Num(10.0)), ("actor", Lit::Str("enemy".into()))]);
    db.add_mod(sourced(Mod::num("DamageGainAsRandom", ModKind::Base, 2.0).tag(faerie), "Faerie Fire"));
    db.add_mod(sourced(Mod::flag("Condition:Burning").tag(Tag::new(TagKind::Other("IgnoreCond".into()))).tag(cond("Ignited", false)), "Base"));
    let poison = Tag::new(TagKind::MultiplierThreshold).with("var", "PoisonStack").with("threshold", 1.0);
    db.add_mod(sourced(Mod::flag("Condition:Poisoned").tag(Tag::new(TagKind::Other("IgnoreCond".into()))).tag(poison), "Base"));
    let enemy_cond = |var: &str| Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", var);
    db.add_mod(tagged("ShockBase", ModKind::Base, game.game_const("BaseShockMagnitude"), vec![enemy_cond("Shocked")]));
    db.add_mod(tagged("ChillBase", ModKind::Base, 30.0, vec![enemy_cond("Chilled")]));
    for (flag, var) in [
        ("Blind", "Blinded"),
        ("Chill", "Chilled"),
        ("Freeze", "Frozen"),
        ("Fortify", "Fortify"),
        ("Fortified", "Fortified"),
        ("Fanaticism", "Fanaticism"),
        ("Onslaught", "Onslaught"),
        ("UnholyMight", "UnholyMight"),
        ("ChaoticMight", "ChaoticMight"),
        ("Adrenaline", "Adrenaline"),
        ("LesserMassiveShrine", "LesserMassiveShrine"),
        ("LesserBrutalShrine", "LesserBrutalShrine"),
        ("DiamondShrine", "DiamondShrine"),
        ("MassiveShrine", "MassiveShrine"),
        ("AlchemistsGenius", "AlchemistsGenius"),
        ("LuckyHits", "LuckyHits"),
    ] {
        db.add_mod(sourced(Mod::flag(flag).tag(cond(var, false)), "Base"));
    }
    db.add_mod(tagged("HeavyStunBuildup", ModKind::More, 50.0, vec![cond("Dazed", false)]));
    db.add_mod(Mod::flag("ColdCannotHeavyStun"));
    db.add_mod(sourced(Mod::flag("Convergence").tag(cond("Convergence", false)), "Base"));
    db.add_mod(tagged("PhysicalDamageReduction", ModKind::Base, -15.0, vec![cond("Crushed", false)]));
    db.add_mod(base("CritChanceCap", 100.0));
    db.add_mod(base("PresenceRadius", c("base_presence_radius")));
    db.add_mod(base("SurroundedRadius", game.misc("SurroundedRadiusBase")));
    db.add_mod(base("SurroundedMinimum", game.game_const("BaseRequiredEnemiesToBeConsideredSurrounded")));
    db.set_condition("Buffed", modes.0);
    db.set_condition("Combat", modes.1);
    db.set_condition("Effective", modes.2);
}

/// The player-only base mods of `calcs.initEnv` (after `initModDB`).
// @spec CAP-08#6.1, CAP-08#6.2, CAP-08#6.5
fn init_player_base(db: &mut ModDB<'_>, game: &GameData, config: &ConfigContext) {
    let c = |k: &str| game.char_const(k);
    let base = |name: &str, v: f64| sourced(Mod::num(name, ModKind::Base, v), "Base");
    let level_tag = |b: f64| mult("Level", &[("base", Lit::Num(b))]);
    db.add_mod(base("Life", c("life_per_level")).tag(level_tag(16.0)));
    db.add_mod(base("Mana", c("mana_per_level")).tag(level_tag(30.0)));
    let per_mana = Tag::new(TagKind::PerStat).with("stat", "Mana").with("div", 1.0);
    db.add_mod(base("ManaRegen", game.misc("ManaRegenBase")).tag(per_mana).tag(cond("NoInherentManaRegen", true)));
    db.add_mod(base("WardRegenPercent", game.game_const("BaseWardRegenerationPercentPerMinute") / 60.0));
    for n in ["Spirit", "Devotion", "Tribute"] {
        db.add_mod(base(n, 0.0));
    }
    db.add_mod(base("Evasion", c("base_evasion_rating")));
    let acc = c("accuracy_rating_per_level");
    db.add_mod(base("Accuracy", acc).tag(level_tag(-acc)));
    db.add_mod(base("CritMultiplier", c("base_critical_hit_damage_bonus")));
    db.add_mod(base("DotMultiplier", 50.0).tag(cond("CriticalStrike", false)));
    let penalty = config.resistance_penalty;
    for r in ["FireResist", "ColdResist", "LightningResist"] {
        db.add_mod(base(r, penalty));
    }
    db.add_mod(base("ChaosResist", 0.0));
    for (r, v) in [("TotemFireResist", 40.0), ("TotemColdResist", 40.0), ("TotemLightningResist", 40.0), ("TotemChaosResist", 20.0)] {
        db.add_mod(base(r, v));
    }
    db.add_mod(base("MaximumFortification", c("base_max_fortification")));
    db.add_mod(base("MaximumValour", 50.0));
    db.add_mod(base("SoulEaterMax", 45.0));
    db.add_mod(base("Multiplier:IntensityLimit", 3.0));
    db.add_mod(base("Multiplier:DemonFlameMaximum", 10.0));
    let rampage = mult("Rampage", &[("limit", Lit::Num(c("max_rampage_stacks") / 20.0)), ("div", Lit::Num(20.0))]);
    db.add_mod(sourced(Mod::num("Damage", ModKind::Inc, c("damage_+%_per_10_rampage_stacks")).tag(rampage.clone()), "Base"));
    db.add_mod(sourced(Mod::num("MovementSpeed", ModKind::Inc, c("movement_velocity_+%_per_10_rampage_stacks")).tag(rampage), "Base"));
    db.add_mod(sourced(Mod::num("Speed", ModKind::Inc, 5.0).with_flags(ModFlags::ATTACK).tag(mult("SoulEater", &[])), "Base"));
    db.add_mod(sourced(Mod::num("Speed", ModKind::Inc, 5.0).with_flags(ModFlags::CAST).tag(mult("SoulEater", &[])), "Base"));
    db.add_mod(base("ActiveTrapLimit", c("base_number_of_traps_allowed")));
    db.add_mod(base("ActiveMineLimit", c("base_number_of_remote_mines_allowed")));
    for (n, v) in [("MineThrowCount", 1.0), ("TrapThrowCount", 1.0), ("ActiveBrandLimit", 3.0), ("EnemyCurseLimit", 1.0), ("EnemyMarkLimit", 1.0), ("SocketedCursesHexLimitValue", 1.0), ("ProjectileCount", 1.0)] {
        db.add_mod(base(n, v));
    }
    db.add_mod(sourced(Mod::num("PhysicalHeavyStunBuildup", ModKind::More, c("physical_hit_damage_stun_multiplier_+%_final_from_ot")), "Physical Damage"));
    db.add_mod(sourced(Mod::num("EnemyHeavyStunBuildup", ModKind::More, c("melee_hit_damage_stun_multiplier_+%_final_from_ot")).with_flags(ModFlags::MELEE), "Melee Damage"));
    let mut vars = LitTable::new();
    vars.seq = vec![Lit::Str("Moving".into()), Lit::Str("BleedAggravated".into())];
    let moving = Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("varList", vars);
    let bleed = KeywordFlags::BLEED;
    db.add_mod(sourced(Mod::num("AilmentMagnitude", ModKind::More, 100.0).with_keywords(bleed).tag(moving).tag(cond("NoExtraBleedDamageToMovingEnemy", true)), "Base"));
    db.add_mod(sourced(Mod::flag("Condition:BloodStance").tag(cond("SandStance", true)), "Base"));
    db.add_mod(sourced(Mod::flag("Condition:PrideMinEffect").tag(cond("PrideMaxEffect", true)), "Base"));
    db.add_mod(sourced(Mod::num("MovementSpeed", ModKind::Inc, 50.0).tag(cond("Sprinting", false)), "Base"));
    db.add_mod(sourced(Mod::flag("Condition:CanSprint").tag(cond("CannotSprint", true)), "Base"));
    db.add_mod(base("PerBrutalTripleDamageChance", c("chance_to_deal_triple_damage_%_per_brutal_charge")));
    db.add_mod(base("PerAfflictionAilmentDamage", 8.0));
    db.add_mod(base("PerAfflictionNonDamageEffect", 8.0));
    db.add_mod(base("PerAbsorptionElementalEnergyShieldRecoup", c("elemental_damage_taken_goes_to_energy_shield_over_4_seconds_%_per_absorption_charge")));
    db.add_mod(base("CharmLimit", 0.0));
    db.add_mod(base("ManaDegenPercent", 1.0).tag(mult("EffectiveManaBurnStacks", &[])));
    db.add_mod(base("LifeDegenPercent", 1.0).tag(mult("WeepingWoundsStacks", &[])));
    db.add_mod(base("WeaponSwapSpeed", c("base_weapon_swap_duration_ms")));
    let tailwind = || mult("Tailwind", &[("limit", Lit::Num(10.0))]);
    db.add_mod(sourced(Mod::num("Speed", ModKind::Inc, 2.0).with_flags(ModFlags::ATTACK).tag(tailwind()), "Base"));
    db.add_mod(sourced(Mod::num("Speed", ModKind::Inc, 2.0).with_flags(ModFlags::CAST).tag(tailwind()), "Base"));
    db.add_mod(sourced(Mod::num("MovementSpeed", ModKind::Inc, 1.0).tag(tailwind()), "Base"));
    db.add_mod(sourced(Mod::num("DeflectEffect", ModKind::Inc, 1.0).tag(tailwind()), "Base"));
    db.add_mod(sourced(Mod::num("Evasion", ModKind::Inc, 10.0).tag(tailwind()), "Base"));
    db.add_mod(base("SkillSlots", 9.0));
    db.add_mod(base("MaxLineageCount", 1.0));
    db.add_mod(base("Multiplier:AncestralBoostEffect", 1.0).tag(cond("AncestrallyBoosted", false)));
    db.add_mod(sourced(Mod::new("Condition:Empowered", ModKind::Flag, ModValue::Number(1.0)).tag(cond("AncestrallyBoosted", false)), "Base"));
}

/// Port of the player / enemy part of `calcs.initEnv` on top of a CAP-05 equipment state.
// @spec CAP-08#4, CAP-08#6.1, CAP-08#6.2, CAP-05#6.1.6, CAP-05#6.4
pub fn init_env<'a>(game: &'a GameData, doc: &BuildDoc, tree: &'a TreeInput, config: &ConfigContext, equipment: &'a EquipmentState, opts: &PerformOptions) -> Env<'a> {
    let modes = opts.buff_mode.flags();
    let mut env = Env {
        game,
        tree,
        equipment,
        player: {
            // The player ModDB receives the tree mods: reads through it are what a what-if
            // snapshot records (CAP-09 §6.2).
            let mut db = ModDB::new();
            db.set_traced(true);
            db
        },
        enemy: ModDB::new(),
        output: Output::default(),
        level: doc.character.level as f64,
        enemy_level: config.enemy_level,
        weapon_set: equipment.weapon_set.max(1),
        mode_buffs: modes.0,
        mode_combat: modes.1,
        mode_effective: modes.2,
        item_list: equipment.items.iter().collect(),
        flasks: equipment.active_flasks().collect(),
        charms: equipment.active_charms().collect(),
        granted: Vec::new(),
        keystones_added: BTreeSet::new(),
        main_skill: opts.main_skill,
        skill_exposure: opts.skill_exposure,
        skill_type_counts: opts.skill_type_counts,
        skill_effects: None,
        skill_reservations: Vec::new(),
        skill_requirements: Vec::new(),
        config_low_es: config.flag("conditionLowEnergyShield"),
        config_low_life: config.flag("conditionLowLife"),
        unlucky_worst_of: config.number("EHPUnluckyWorstOf").unwrap_or(1.0),
        diagnostics: Vec::new(),
        parent: None,
        actor_weapons: None,
        minion_setups: Vec::new(),
        main_minion: None,
        minion: None,
    };
    let class = game.class_base(&doc.tree_version, &doc.character.class).unwrap_or_else(|| {
        env.diagnostics.push(Diagnostic::error("calc.unknown_class", CAP08, &doc.character.class, "class not in the pack tree; base attributes are 0"));
        Default::default()
    });
    for (stat, v) in [("Str", class.str), ("Dex", class.dex), ("Int", class.int)] {
        env.player.add_mod(sourced(Mod::num(stat, ModKind::Base, v), "Base"));
    }
    env.player.set_multiplier("Level", env.level.clamp(1.0, 100.0));
    init_mod_db(&mut env.player, game, modes);
    init_player_base(&mut env.player, game, config);

    init_mod_db(&mut env.enemy, game, modes);
    let acc_idx = (env.enemy_level.max(1.0) as usize).saturating_sub(1);
    let enemy_acc = game.monster_accuracy.get(acc_idx).copied().unwrap_or(0.0);
    env.enemy.add_mod(sourced(Mod::num("Accuracy", ModKind::Base, enemy_acc), "Base"));
    let combat = Tag::new(TagKind::ActorCondition).with("actor", "player").with("var", "Combat");
    env.enemy.add_mod(sourced(Mod::flag("Condition:AgainstDamageOverTime").with_flags(ModFlags::DOT).tag(combat), "Base"));

    env.player.add_list(config.player_mods.iter().cloned());
    env.enemy.add_list(config.enemy_mods.iter().cloned());
    // Phase 11: PoE2 condition / multiplier vars no PoB2 module sets (mechanics::conditions).
    env.player.add_list(crate::mechanics::conditions::alias_mods());
    env.player.add_list(crate::mechanics::conditions::config_mods(config));

    let notables = tree.allocated_notable_count();
    if notables > 0 {
        env.player.add_mod(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, notables as f64));
    }
    let masteries = tree.nodes.iter().filter(|n| n.kind == crate::tree::NodeKind::Mastery).count();
    if masteries > 0 {
        env.player.add_mod(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, masteries as f64));
    }
    let ws = format!("Condition:WeaponSet{}", env.weapon_set);
    env.player.add_mod(sourced(Mod::flag(&ws), "Weapon Set"));

    // Item merge: `initEnv` NewMods (CharmLimit, Spirit), then `mergeDB(env.modDB, env.itemModDB)`.
    env.player.add_list(equipment.player_mods.iter().cloned().map(lua_coerce));
    env.player.add_list(equipment.item_mods.iter().cloned().map(lua_coerce));
    for (k, v) in &equipment.conditions {
        env.player.set_condition(k, *v);
    }
    for (k, v) in &equipment.multipliers {
        env.player.set_multiplier(k, *v);
    }
    env.diagnostics.extend(equipment.diagnostics.iter().cloned());

    // Item-granted passives (`GrantedPassive`, e.g. anoints and `Allocates X`).
    let granted_names: Vec<String> = env.player.list(&env.q(), &["GrantedPassive"]).into_iter().filter_map(|v| if let ModValue::Str(s) = v { Some(s) } else { None }).collect();
    for name in granted_names {
        match tree.lookup_passive(&name) {
            Some(node) if !tree.is_allocated(node.id) && !env.granted.iter().any(|g| g.id == node.id) => {
                let mut n = node.clone();
                n.alloc_mode = 0;
                n.granted = true;
                env.granted.push(n);
            }
            Some(_) => {}
            None => env.diagnostics.push(Diagnostic::warning("calc.unsupported_hook", CAP08, &name, "granted passive not found in the tree catalog; no effect")),
        }
    }

    // Allocated passives (keystones contribute `Keystone` markers, merged by `mergeKeystones`).
    env.player.add_list(tree.mod_list(false).into_iter().map(lua_coerce));
    for n in &env.granted {
        env.player.add_list(TreeInput::node_mods(n, false).into_iter().map(lua_coerce));
    }

    // Quiver / amulet bonus effect (`EffectOfBonusesFromQuiver|Amulet`), scaled re-adds.
    if let Some(w2) = env.item("Weapon 2").filter(|s| s.item.item_type == "Quiver") {
        let scale = env.sum(ModKind::Inc, &["EffectOfBonusesFromQuiver"]) / 100.0;
        let label = format!("Many Sources:{}% Quiver Bonus Effect", lua_num(scale * 100.0));
        let list: Vec<Mod> = w2.item.mods.iter().map(|m| sourced(m.clone(), &label)).collect();
        env.player.scaled_insert(&list, scale, None);
    }
    if let Some(am) = env.item("Amulet").filter(|s| s.item.item_type == "Amulet") {
        let scale = env.sum(ModKind::Inc, &["EffectOfBonusesFromAmulet"]) / 100.0;
        let label = format!("Many Sources:{}% Amulet Bonus Effect", lua_num(scale * 100.0));
        let list: Vec<Mod> = am.item.mods.iter().map(|m| sourced(m.clone(), &label)).collect();
        env.player.scaled_insert(&list, scale, None);
    }
    env
}

/// Lua `tostring(number)` for integral and simple decimal values (source labels only).
// @spec CAP-08#6.7
pub(crate) fn lua_num(v: f64) -> String {
    if v == libm::trunc(v) && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// `mergeKeystones(env)`: add the mods of every newly listed keystone once.
// @spec CAP-08#6.1
pub fn merge_keystones(env: &mut Env<'_>) {
    let rows: Vec<(String, Option<String>)> = env
        .player
        .tabulate(Some(ModKind::List), &env.q(), &["Keystone"])
        .into_iter()
        .filter_map(|r| match &r.value {
            ModValue::Str(s) => Some((s.clone(), r.modifier.source_label.clone())),
            _ => None,
        })
        .collect();
    for (name, source) in rows {
        if env.keystones_added.contains(&name) {
            continue;
        }
        let Some(mods) = env.tree.keystone_mods(&name) else { continue };
        env.keystones_added.insert(name);
        let re_source = source.as_deref().filter(|s| !s.to_lowercase().contains("tree"));
        for m in mods {
            let m = match re_source {
                Some(s) => sourced(m, s),
                None => m,
            };
            env.player.add_mod(lua_coerce(m));
        }
    }
}

/// Same mod parameters (`modLib.compareModParams`): name, type, flags, keyword flags, tags.
// @spec CAP-08#6.1
pub(crate) fn same_params(a: &Mod, b: &Mod) -> bool {
    a.name == b.name && a.kind == b.kind && a.flags == b.flags && a.keyword_flags == b.keyword_flags && a.tags == b.tags
}

/// `mergeBuff(src, destTable, destKey)`: non-LIST mods with equal params keep the larger value.
// @spec CAP-05#6.5, CAP-05#6.6
pub(crate) fn merge_buff(dest: &mut Vec<Mod>, src: Vec<Mod>) {
    for m in src {
        if m.kind != ModKind::List {
            if let Some(d) = dest.iter_mut().find(|d| same_params(&m, d)) {
                if let (Some(dv), Some(mv)) = (d.number(), m.number()) {
                    if mv > dv {
                        *d = m;
                    }
                }
                continue;
            }
        }
        dest.push(m);
    }
}

/// Insertion-ordered keyed buff lists (PoB's `flaskBuffs[key]` tables).
#[derive(Default)]
struct BuffTable {
    keys: Vec<String>,
    lists: BTreeMap<String, Vec<Mod>>,
}

impl BuffTable {
    /// `mergeBuff(src, self, key)`.
    // @spec CAP-05#6.5, CAP-05#6.6
    fn merge(&mut self, key: &str, src: Vec<Mod>) {
        if !self.lists.contains_key(key) {
            self.keys.push(key.to_string());
        }
        merge_buff(self.lists.entry(key.to_string()).or_default(), src);
    }

    /// Every buff list in first-insertion order.
    // @spec CAP-05#6.5, CAP-05#6.6
    fn into_mods(mut self) -> Vec<Mod> {
        let mut out = Vec::new();
        for k in &self.keys {
            out.extend(self.lists.remove(k).unwrap_or_default());
        }
        out
    }
}

/// `modLib.formatModParams` stand-in used as a buff key for non-unique flasks / charms.
// @spec CAP-05#6.5
fn params_key(mods: &[Mod]) -> String {
    let mut key = String::new();
    for m in mods {
        key.push_str(&format!("{}|{}|{}|{}|{:?}&", m.name, m.kind.as_str(), m.flags.0, m.keyword_flags.0, m.tags));
    }
    key
}

/// Scaled copy of a list (`ModList:ScaleAddList` into a fresh list).
// @spec CAP-05#6.5, CAP-05#6.6
fn scaled(mods: &[Mod], scale: f64) -> Vec<Mod> {
    if scale == 1.0 {
        mods.to_vec()
    } else {
        crate::item::scale_mods(mods, scale)
    }
}

/// The flask outputs `calcs.perform` writes before merging flasks: `FlaskEffect` (player
/// `FlaskEffect` INC) and the charge generation per second, `FlaskChargeGen` = BASE
/// `FlaskChargesGenerated`, plus the Life / Mana / Utility specific BASE for each flask type.
// @spec CAP-05#6.5, CAP-08#6.1
fn flask_outputs(env: &mut Env<'_>) {
    let q_player = QueryConfig { actor: Some("player"), ..env.q() };
    let effect_inc = env.player.sum(ModKind::Inc, &q_player, &["FlaskEffect"]);
    let gen = env.sum(ModKind::Base, &["FlaskChargesGenerated"]);
    let per_type: Vec<(String, f64)> = ["Life", "Mana", "Utility"].iter().map(|t| (format!("{t}FlaskChargeGen"), gen + env.sum(ModKind::Base, &[&format!("{t}FlaskChargesGenerated")]))).collect();
    env.out("FlaskEffect", effect_inc);
    env.out("FlaskChargeGen", gen);
    for (k, v) in per_type {
        env.out(&k, v);
    }
}

/// `mergeFlasks(env.flasks, false, true)` for the player (minion sharing is CAP-07).
// @spec CAP-05#6.5, CAP-08#6.1
fn merge_flasks(env: &mut Env<'_>) {
    let q_player = QueryConfig { actor: Some("player"), ..env.q() };
    let effect_inc = env.player.sum(ModKind::Inc, &q_player, &["FlaskEffect"]);
    let effect_inc_magic = env.player.sum(ModKind::Inc, &q_player, &["MagicUtilityFlaskEffect"]);
    let no_life_outside_leech = env.flag(&["CannotRecoverLifeOutsideLeech"]);
    let mut buffs = BuffTable::default();
    let mut conds: Vec<String> = Vec::new();
    let flasks = env.flasks.clone();
    for f in &flasks {
        let it = &f.item;
        let base_flask = f.parsed.base.flask.as_ref();
        conds.push("UsingFlask".into());
        conds.push(format!("Using{}", it.base_name.split_whitespace().collect::<String>()));
        if base_flask.is_some_and(|b| b.life.is_some()) && !no_life_outside_leech {
            conds.push("UsingLifeFlask".into());
        }
        if base_flask.is_some_and(|b| b.mana.is_some()) {
            conds.push("UsingManaFlask".into());
        }
        let fd_inc = it.flask_data.as_ref().map_or(0.0, |d| d.effect_inc);
        let mut inc = effect_inc + fd_inc;
        if it.rarity == pob2_model::Rarity::Magic && !base_flask.is_some_and(|b| b.life.is_some() || b.mana.is_some()) {
            inc += effect_inc_magic;
        }
        let effect = 1.0 + inc / 100.0;
        if !it.buff_mods.is_empty() {
            let src = scaled(&it.buff_mods, effect);
            buffs.merge(&it.base_name, src);
        }
        if !it.mods.is_empty() {
            let src = scaled(&it.mods, effect);
            let key = if it.rarity.is_unique() { it.title.clone().unwrap_or_default() } else { params_key(&it.mods) };
            buffs.merge(&key, src);
        }
    }
    if !env.flag(&["FlasksDoNotApplyToPlayer"]) {
        for c in conds {
            env.player.set_condition(&c, true);
        }
        env.player.add_list(buffs.into_mods());
    }
}

/// `mergeCharms(env.charms)` with `CharmLimit = min(Override or Σ BASE, 3)`.
// @spec CAP-05#6.6, CAP-08#6.1
fn merge_charms(env: &mut Env<'_>) {
    let q_player = QueryConfig { actor: Some("player"), ..env.q() };
    let effect_inc = env.player.sum(ModKind::Inc, &q_player, &["CharmEffect"]);
    let effect_inc_magic = env.player.sum(ModKind::Inc, &q_player, &["MagicCharmEffect"]);
    let mut limit = f64::min(env.override_num(&["CharmLimit"]).unwrap_or_else(|| env.sum(ModKind::Base, &["CharmLimit"])), 3.0);
    env.out("CharmEffect", effect_inc);
    env.out("CharmLimit", limit);
    let mut buffs = BuffTable::default();
    let mut conds: Vec<String> = Vec::new();
    let charms = env.charms.clone();
    for (i, c) in charms.iter().enumerate() {
        if limit <= 0.0 {
            for skipped in &charms[i..] {
                env.diagnostics.push(Diagnostic::info("calc.charm_over_limit", CAP08, &skipped.slot, "active charm beyond CharmLimit; not applied"));
            }
            break;
        }
        limit -= 1.0;
        let it = &c.item;
        conds.push("UsingCharm".into());
        conds.push(format!("Using{}", it.base_name.split_whitespace().collect::<String>()));
        let mut inc = effect_inc + it.charm_data.as_ref().map_or(0.0, |d| d.effect_inc);
        if it.rarity == pob2_model::Rarity::Magic {
            inc += effect_inc_magic;
        }
        let effect = 1.0 + inc / 100.0;
        if !it.buff_mods.is_empty() {
            let src = scaled(&it.buff_mods, effect);
            buffs.merge(&it.base_name, src);
        }
        if !it.mods.is_empty() {
            let src = scaled(&it.mods, effect);
            let key = if it.rarity.is_unique() { it.title.clone().unwrap_or_default() } else { params_key(&it.mods) };
            buffs.merge(&key, src);
        }
    }
    env.out("EmptyCharms", limit);
    for c in conds {
        env.player.set_condition(&c, true);
    }
    env.player.add_list(buffs.into_mods());
}

/// `calculateAttributes`: two passes of `max(round(val(stat)), 0)` plus attribute conditions.
// @spec CAP-08#6.2, CAP-08#6.9
pub fn calculate_attributes(env: &mut Env<'_>) {
    for _ in 0..2 {
        for stat in ["Str", "Dex", "Int"] {
            let v = f64::max(round0(env.val(stat)), 0.0);
            env.out(stat, v);
        }
        let (s, d, i) = (env.output.num("Str"), env.output.num("Dex"), env.output.num("Int"));
        let mut sorted = [s, d, i];
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        env.out("LowestAttribute", sorted[0]);
        let c = &mut env.player;
        c.set_condition("TwoHighestAttributesEqual", sorted[1] == sorted[2]);
        c.set_condition("DexHigherThanInt", d > i);
        c.set_condition("StrHigherThanInt", s > i);
        c.set_condition("IntHigherThanDex", i > d);
        c.set_condition("StrHigherThanDex", s > d);
        c.set_condition("IntHigherThanStr", i > s);
        c.set_condition("DexHigherThanStr", d > s);
        c.set_condition("StrHighestAttribute", s >= d && s >= i);
        c.set_condition("IntHighestAttribute", i >= s && i >= d);
        c.set_condition("DexHighestAttribute", d >= s && d >= i);
        c.set_condition("IntSingleHighestAttribute", i > s && i > d);
        c.set_condition("DexSingleHighestAttribute", d > s && d > i);
    }
}

/// `calcBuffRadius(actor, key)` for `Presence` / `Surrounded`.
// @spec CAP-08#6.2
fn calc_buff_radius(env: &mut Env<'_>, key: &str) {
    let radius_key = format!("{key}Radius");
    let area_key = format!("{key}Area");
    let base = env.sum(ModKind::Base, &[&radius_key]);
    let inc = env.sum(ModKind::Inc, &[&radius_key]);
    let more = env.more(&[&radius_key]);
    let scaled_radius = env.override_num(&[&radius_key]).unwrap_or(base * (1.0 + inc / 100.0) * more);
    let base_area = std::f64::consts::PI * (scaled_radius * scaled_radius);
    let inc_area = env.sum(ModKind::Inc, &[&area_key]);
    let more_area = env.more(&[&area_key]);
    let scaled_area = env.override_num(&[&area_key]).unwrap_or(base_area * (1.0 + inc_area / 100.0) * more_area);
    let final_radius = libm::floor(libm::sqrt(scaled_area / std::f64::consts::PI));
    env.out(&radius_key, final_radius);
    env.out(&format!("{radius_key}Metres"), final_radius / 10.0);
    if scaled_radius / base != 1.0 {
        env.out(&format!("{key}Mod"), scaled_radius / base);
    }
}

/// `doActorAttribsConditions(env, env.player)`.
// @spec CAP-08#6.1, CAP-08#6.2
pub fn attribs_conditions(env: &mut Env<'_>) {
    let (set, owned) = match env.actor_weapons.clone() {
        Some(aw) => actor_weapon_conditions(env.game, &aw),
        None => item_weapon_conditions(env),
    };
    for (k, v) in set {
        env.player.set_condition(k, v);
    }
    for k in owned {
        env.player.set_condition(&k, true);
    }
    attribs_conditions_rest(env);
}

/// Weapon conditions of an actor without items (`doActorAttribsConditions` for a minion: no
/// item slots, so `OffHandIsEmpty`, no martial-weapon / armour-slot conditions, and
/// `weaponData2` only when it has a type).
// @spec CAP-07#6.7, CAP-08#6.1
pub fn actor_weapon_conditions(game: &GameData, aw: &ActorWeapons) -> (Vec<(&'static str, bool)>, Vec<String>) {
    let mut set: Vec<(&'static str, bool)> = vec![("OffHandIsEmpty", true)];
    let mut owned: Vec<String> = Vec::new();
    let hand = |t: &str, set: &mut Vec<(&'static str, bool)>, owned: &mut Vec<String>| {
        if let Some(info) = game.weapon_types.get(t) {
            owned.push(format!("Using{}", info.flag));
            if info.melee {
                set.push(("UsingMeleeWeapon", true));
            }
            set.push((if info.one_hand { "UsingOneHandedWeapon" } else { "UsingTwoHandedWeapon" }, true));
        }
    };
    if aw.weapon1 == "None" {
        set.push(("Unarmed", true));
        set.push(("Unencumbered", true));
    } else {
        hand(&aw.weapon1, &mut set, &mut owned);
    }
    if let Some(w2) = aw.weapon2.as_deref() {
        if w2 != "None" {
            hand(w2, &mut set, &mut owned);
        }
        set.push(("DualWielding", true));
        let a = aw.weapon1.as_str();
        if a == "Claw" && w2 == "Claw" {
            set.push(("DualWieldingClaws", true));
        }
        if a == "Dagger" && w2 == "Dagger" {
            set.push(("DualWieldingDaggers", true));
        }
        let (ia, ib) = (game.weapon_types.get(a), game.weapon_types.get(w2));
        let label = |t: &str, i: Option<&crate::constants::WeaponTypeInfo>| i.and_then(|i| i.label.clone()).unwrap_or_else(|| t.to_string());
        if label(a, ia) != label(w2, ib) && ia.is_some_and(|i| i.one_hand) && ib.is_some_and(|i| i.one_hand) {
            set.push(("WieldingDifferentWeaponTypes", true));
        }
    }
    (set, owned)
}

/// Weapon / armour-slot conditions of the player from its item slots.
// @spec CAP-08#6.1, CAP-08#6.2
fn item_weapon_conditions(env: &Env<'_>) -> (Vec<(&'static str, bool)>, Vec<String>) {
    let mut set: Vec<(&'static str, bool)> = Vec::new();
    let w1 = env.item("Weapon 1");
    let w2 = env.item("Weapon 2");
    match w2.map(|s| s.item.item_type.as_str()) {
        Some("Shield") => set.push(("UsingShield", true)),
        Some("Focus") => set.push(("UsingFocus", true)),
        None => set.push(("OffHandIsEmpty", true)),
        _ => {}
    }
    let mut owned: Vec<String> = Vec::new();
    let wd1 = w1.and_then(|s| s.item.weapon_data.as_ref());
    match wd1 {
        None => {
            set.push(("Unarmed", true));
            if w2.is_none() && env.item("Gloves").is_none() {
                set.push(("Unencumbered", true));
            }
        }
        Some(wd) => {
            if let Some(info) = env.game.weapon_types.get(&wd.weapon_type) {
                owned.push(format!("Using{}", info.flag));
                if info.melee {
                    set.push(("UsingMeleeWeapon", true));
                }
                set.push((if info.one_hand { "UsingOneHandedWeapon" } else { "UsingTwoHandedWeapon" }, true));
            }
            set.push(("UsingMartialWeapon", true));
        }
    }
    for slot in ["Helmet", "Body Armour", "Gloves", "Boots"] {
        if env.item(slot).is_some() {
            owned.push(format!("Using{slot}"));
        }
    }
    let wd2 = w2.and_then(|s| s.item.weapon_data.as_ref());
    if let Some(wd) = wd2 {
        if let Some(info) = env.game.weapon_types.get(&wd.weapon_type) {
            owned.push(format!("Using{}", info.flag));
            if info.melee {
                set.push(("UsingMeleeWeapon", true));
            }
            set.push((if info.one_hand { "UsingOneHandedWeapon" } else { "UsingTwoHandedWeapon" }, true));
        }
    }
    if let (Some(a), Some(b)) = (wd1, wd2) {
        set.push(("DualWielding", true));
        if a.weapon_type == "Claw" && b.weapon_type == "Claw" {
            set.push(("DualWieldingClaws", true));
        }
        if a.weapon_type == "Dagger" && b.weapon_type == "Dagger" {
            set.push(("DualWieldingDaggers", true));
        }
        let (ia, ib) = (env.game.weapon_types.get(&a.weapon_type), env.game.weapon_types.get(&b.weapon_type));
        let label = |t: &str, i: Option<&crate::constants::WeaponTypeInfo>| i.and_then(|i| i.label.clone()).unwrap_or_else(|| t.to_string());
        if label(&a.weapon_type, ia) != label(&b.weapon_type, ib) && ia.is_some_and(|i| i.one_hand) && ib.is_some_and(|i| i.one_hand) {
            set.push(("WieldingDifferentWeaponTypes", true));
        }
    }
    (set, owned)
}

/// `doActorAttribsConditions` after the weapon conditions: combat conditions of the main skill,
/// shrines, exposure, attributes and their bonuses, Presence / Surrounded radii.
// @spec CAP-08#6.1, CAP-08#6.2
fn attribs_conditions_rest(env: &mut Env<'_>) {
    if env.mode_combat {
        if let Some(ms) = env.main_skill {
            let c = &mut env.player;
            if !ms.triggered && !ms.trap && !ms.mine && !ms.totem {
                if ms.attack {
                    c.set_condition("AttackedRecently", true);
                } else if ms.spell {
                    c.set_condition("CastSpellRecently", true);
                }
                if ms.movement {
                    c.set_condition("UsedMovementSkillRecently", true);
                }
                if ms.minion && !ms.duration {
                    c.set_condition("UsedMinionSkillRecently", true);
                }
                if ms.vaal {
                    c.set_condition("UsedVaalSkillRecently", true);
                }
                if ms.channel {
                    c.set_condition("Channelling", true);
                }
            }
            if ms.bear {
                c.set_condition("Shapeshifted", true);
                c.set_condition("BearForm", true);
                for t in ["Fire", "Cold", "Lightning"] {
                    c.add_mod(sourced(Mod::num(&format!("ArmourAppliesTo{t}DamageTaken"), ModKind::Base, 30.0), "Bear Form"));
                }
                c.add_mod(sourced(Mod::num("Armour", ModKind::Base, 10.0).tag(mult("Level", &[("base", Lit::Num(10.0))])), "Bear Form"));
            }
            if ms.wolf {
                c.set_condition("Shapeshifted", true);
                c.set_condition("WolfForm", true);
                c.add_mod(sourced(Mod::num("MovementSpeed", ModKind::Inc, 30.0), "Wolf Form"));
            }
            if ms.wyvern {
                c.set_condition("Shapeshifted", true);
                c.set_condition("WyvernForm", true);
                for n in ["EnergyShieldRechargeFaster", "StunThreshold", "AilmentThreshold"] {
                    c.add_mod(sourced(Mod::num(n, ModKind::Inc, 50.0), "Wyvern Form"));
                }
            }
            if ms.hit && !ms.trap && !ms.mine && !ms.totem {
                c.set_condition("HitRecently", true);
                if ms.spell {
                    c.set_condition("HitSpellRecently", true);
                }
            }
            if ms.totem {
                c.set_condition("HaveTotem", true);
                c.set_condition("SummonedTotemRecently", true);
                if ms.hit {
                    c.set_condition("TotemsHitRecently", true);
                    if ms.spell {
                        c.set_condition("TotemsSpellHitRecently", true);
                    }
                }
            }
            if ms.mine {
                c.set_condition("DetonatedMinesRecently", true);
            }
            if ms.trap {
                c.set_condition("TriggeredTrapsRecently", true);
            }
        }
        let crit_alt = env.flag(&["CritAlwaysAltAilments"]) && !env.flag(&["NeverCrit"]);
        if env.sum(ModKind::Base, &["EnemyScorchChance"]) > 0.0 || crit_alt || env.flag(&["IgniteCanScorch"]) {
            env.player.set_condition("CanInflictScorch", true);
        }
        if env.sum(ModKind::Base, &["EnemyBrittleChance"]) > 0.0 || crit_alt {
            env.player.set_condition("CanInflictBrittle", true);
        }
        if env.sum(ModKind::Base, &["EnemySapChance"]) > 0.0 || crit_alt {
            env.player.set_condition("CanInflictSap", true);
        }
        let shrine = 1.0 + env.sum(ModKind::Inc, &["BuffEffectOnSelf", "ShrineBuffEffect"]) / 100.0;
        if env.flag(&["LesserMassiveShrine"]) {
            let v = libm::floor(20.0 * shrine);
            env.new_mod(Mod::num("Life", ModKind::Inc, v), "Lesser Massive Shrine");
            env.new_mod(Mod::num("AreaOfEffect", ModKind::Inc, v), "Lesser Massive Shrine");
        }
        if env.flag(&["LesserBrutalShrine"]) {
            let v = libm::floor(20.0 * shrine);
            env.new_mod(Mod::num("Damage", ModKind::Inc, v), "Lesser Brutal Shrine");
            env.new_mod(Mod::num("EnemyStunDuration", ModKind::Inc, v), "Lesser Brutal Shrine");
            env.new_mod(Mod::num("EnemyKnockbackChance", ModKind::Inc, 100.0), "Lesser Brutal Shrine");
        }
        if env.flag(&["DiamondShrine"]) {
            env.new_mod(Mod::num("CritChance", ModKind::Override, 100.0), "Diamond Shrine");
        }
        if env.flag(&["MassiveShrine"]) {
            let v = libm::floor(40.0 * shrine);
            env.new_mod(Mod::num("Life", ModKind::Inc, v), "Massive Shrine");
            env.new_mod(Mod::num("AreaOfEffect", ModKind::Inc, v), "Massive Shrine");
        }
        if env.flag(&["Gigantic"]) {
            env.new_mod(Mod::num("Life", ModKind::More, 20.0), "Gigantic");
            env.new_mod(Mod::num("Damage", ModKind::More, 20.0), "Gigantic");
        }
    }
    if env.mode_effective {
        for (i, elem) in ["Fire", "Cold", "Lightning"].into_iter().enumerate() {
            let chance = format!("{elem}ExposureChance");
            if env.sum(ModKind::Base, &[&chance]) > 0.0 || env.player.has_mod(ModKind::Flag, &env.q(), &["InflictExposure"]) || env.skill_exposure[i] {
                let c = format!("CanApply{elem}Exposure");
                env.player.set_condition(&c, true);
                env.new_mod(Mod::flag(&format!("Condition:{c}")), "Exposure");
            }
        }
    }

    calculate_attributes(env);
    let total = env.output.num("Str") + env.output.num("Dex") + env.output.num("Int");
    env.out("TotalAttr", total);
    let dev = env.sum(ModKind::Base, &["Devotion"]);
    env.out("Devotion", dev);
    let trib = env.sum(ModKind::Base, &["Tribute"]);
    env.out("Tribute", trib);

    if !env.flag(&["NoAttributeBonuses"]) {
        let m = if env.flag(&["DoubledInherentAttributeBonuses"]) { 2.0 } else { 1.0 };
        let (s, d, i) = (env.output.num("Str"), env.output.num("Dex"), env.output.num("Int"));
        if !env.flag(&["NoStrengthAttributeBonuses"]) && !env.flag(&["NoStrBonusToLife"]) {
            let per = if env.flag(&["HalvesLifeFromStrength"]) { 1.0 } else { 2.0 };
            env.new_mod(Mod::num("Life", ModKind::Base, s * per * m), "Strength");
        }
        if !env.flag(&["NoDexterityAttributeBonuses"]) && !env.flag(&["NoDexBonusToAccuracy"]) {
            let per = env.override_num(&["DexAccBonusOverride"]).unwrap_or_else(|| env.game.misc("AccuracyPerDexBase"));
            env.new_mod(Mod::num("Accuracy", ModKind::Base, d * per * m), "Dexterity");
        }
        if !env.flag(&["NoIntelligenceAttributeBonuses"]) && !env.flag(&["NoIntBonusToMana"]) {
            env.new_mod(Mod::num("Mana", ModKind::Base, i * 2.0 * m), "Intelligence");
        }
    }
    calc_buff_radius(env, "Presence");
    calc_buff_radius(env, "Surrounded");
    let distance = f64::max(env.sum(ModKind::Base, &["Multiplier:enemyDistance"]), 0.0);
    let minimum = f64::max(env.sum(ModKind::Base, &["SurroundedMinimum"]), 1.0);
    let in_presence = env.output.num("PresenceRadius") >= distance;
    let surrounded = minimum == 1.0 && env.output.num("SurroundedRadius") >= distance;
    env.player.set_condition("EnemyInPresence", in_presence);
    env.player.set_condition("Surrounded", surrounded);
}

/// Attribute requirements (`env.requirementsTable` = item rows then the CAP-06 gem rows):
/// per-slot `<Attr>RequirementsOn<Slot>` and `Req<Attr>` with `calc.requirement_unmet`. Item
/// rows scale by the item / weapon multiplier, gem rows by `GlobalGemAttributeRequirements`
/// (compared against the highest attribute under
/// `GemAttributeRequirementsSatisfiedByHighestAttribute`), the "Support Gems" row is unscaled.
// @spec CAP-08#6.1, CAP-08#8, CAP-06#6.1
pub fn requirements(env: &mut Env<'_>) {
    let item_mult = env.calc_mod(&["GlobalAttributeRequirements", "GlobalItemAttributeRequirements"]);
    let gem_mult = env.calc_mod(&["GlobalAttributeRequirements", "GlobalGemAttributeRequirements"]);
    let weapon_mult = env.calc_mod(&["GlobalAttributeRequirements", "GlobalItemAttributeRequirements", "GlobalWeaponAttributeRequirements"]);
    env.out("GlobalItemAttributeRequirements", item_mult);
    env.out("GlobalGemAttributeRequirements", gem_mult);
    env.out("GlobalWeaponAttributeRequirements", weapon_mult);
    let highest_flag = env.flag(&["GemAttributeRequirementsSatisfiedByHighestAttribute"]);
    let highest = if highest_flag { ["Str", "Dex", "Int"].iter().map(|a| env.output.num(a)).fold(0.0, f64::max) } else { 0.0 };
    let ignore = env.flag(&["IgnoreAttributeRequirements"]);
    let str_melee = env.flag(&["StrengthSatisfiesMeleeWeaponsAndSkills"]);
    let rows = env.equipment.requirements.clone();
    let gem_rows = env.skill_requirements.clone();
    for attr in ["Str", "Dex", "Int"] {
        let pick = |s: f64, d: f64, i: f64| match attr {
            "Str" => s,
            "Dex" => d,
            _ => i,
        };
        let mut best = 0.0;
        let mut best_source: Option<String> = None;
        for r in &rows {
            let raw = pick(r.str, r.dex, r.int);
            if raw <= 0.0 {
                continue;
            }
            let slot = env.item(&r.slot);
            let is_weapon = slot.is_some_and(|s| s.item.is_weapon());
            let req = libm::floor(raw * if is_weapon { weapon_mult } else { item_mult });
            env.out(&format!("{attr}RequirementsOn{}", r.slot), req);
            let melee = is_weapon && slot.and_then(|s| s.item.weapon_data.as_ref()).and_then(|w| env.game.weapon_types.get(&w.weapon_type)).is_some_and(|i| i.melee);
            let cmp = if str_melee && melee && attr != "Str" { f64::max(best, env.output.num("Str")) } else { best };
            if req > cmp {
                best = req;
                best_source = Some(r.slot.clone());
            }
        }
        for r in &gem_rows {
            let raw = pick(r.str, r.dex, r.int);
            if raw <= 0.0 {
                continue;
            }
            let req = if r.support_gems { libm::floor(raw) } else { libm::floor(raw * gem_mult) };
            let satisfying = if highest_flag && !r.support_gems { highest } else { best };
            let melee = !r.support_gems && r.melee;
            let cmp = if str_melee && melee && attr != "Str" { f64::max(satisfying, env.output.num("Str")) } else { satisfying };
            if req > cmp {
                best = req;
                best_source = Some(r.name.clone());
            }
        }
        if ignore {
            best = 0.0;
        }
        let key = format!("Req{attr}");
        if best > env.output.num(&key) {
            env.out(&key, best);
            let have = if highest_flag && best_source.as_deref().is_some_and(|n| gem_rows.iter().any(|r| !r.support_gems && r.name == n)) { highest } else { env.output.num(attr) };
            if best > have {
                let source = best_source.unwrap_or_default();
                env.diagnostics.push(
                    Diagnostic::warning("calc.requirement_unmet", CAP08, &source, format!("{attr} requirement {best} exceeds {attr} {have}"))
                        .with_data(serde_json::json!({"attribute": attr, "required": best, "have": have})),
                );
            }
        }
    }
}

/// `doActorCharges` for the player: minimum / maximum / duration of Power, Frenzy and Endurance
/// charges (with the `Maximum…IsMaximum…` links and OVERRIDEs), the alternate charges
/// (Siphoning, Challenger, Blitz, Inspiration, Brutal, Absorption, Affliction, Blood, Spirit),
/// the active counts from `Condition:Use<Type>Charges` (count = OVERRIDE `<Type>Charges` or the
/// maximum, never below `min(max, min)`), the `…ConvertTo…` charges, `HaveMaximum<Type>Charges`,
/// totals / removable counts and the `<Type>Charge` multipliers per-charge mods read.
// @spec CAP-08#6.1, CAP-08#6.2
pub fn charges(env: &mut Env<'_>) {
    let pos = |v: f64| f64::max(v, 0.0);
    let sum = |env: &Env<'_>, n: &str| env.sum(ModKind::Base, &[n]);
    let charge_duration = sum(env, "ChargeDuration");
    let duration = |env: &Env<'_>, kind: &str| libm::floor(charge_duration * env.calc_mod(&[&format!("{kind}ChargesDuration"), "ChargeDuration"]));
    let mut power_min = pos(sum(env, "PowerChargesMin"));
    let power_max = env.override_num(&["PowerChargesMax"]).unwrap_or_else(|| pos(sum(env, "PowerChargesMax")));
    let power_duration = duration(env, "Power");
    let frenzy_link = env.flag(&["MaximumFrenzyChargesIsMaximumPowerCharges"]);
    let mut frenzy_min = pos(sum(env, "FrenzyChargesMin"));
    let frenzy_max = env.override_num(&["FrenzyChargesMax"]).unwrap_or_else(|| pos(if frenzy_link { power_max } else { sum(env, "FrenzyChargesMax") }));
    let frenzy_duration = duration(env, "Frenzy");
    let endurance_link = env.flag(&["MaximumEnduranceChargesIsMaximumFrenzyCharges"]);
    let mut endurance_min = pos(sum(env, "EnduranceChargesMin"));
    let endurance_max = pos(env.override_num(&["EnduranceChargesMax"]).unwrap_or_else(|| if endurance_link { frenzy_max } else { sum(env, "EnduranceChargesMax") }));
    let endurance_duration = duration(env, "Endurance");
    let f = |env: &Env<'_>, n: &str| env.flag(&[n]);
    let brutal_min = pos(if f(env, "MinimumEnduranceChargesEqualsMinimumBrutalCharges") { if f(env, "MinimumEnduranceChargesIsMaximumEnduranceCharges") { endurance_max } else { endurance_min } } else { 0.0 });
    let brutal_max = pos(if f(env, "MaximumEnduranceChargesEqualsMaximumBrutalCharges") { endurance_max } else { 0.0 });
    let absorption_min = pos(if f(env, "MinimumPowerChargesEqualsMinimumAbsorptionCharges") { if f(env, "MinimumPowerChargesIsMaximumPowerCharges") { power_max } else { power_min } } else { 0.0 });
    let absorption_max = pos(if f(env, "MaximumPowerChargesEqualsMaximumAbsorptionCharges") { power_max } else { 0.0 });
    let affliction_min = pos(if f(env, "MinimumFrenzyChargesEqualsMinimumAfflictionCharges") { if f(env, "MinimumFrenzyChargesIsMaximumFrenzyCharges") { frenzy_max } else { frenzy_min } } else { 0.0 });
    let affliction_max = pos(if f(env, "MaximumFrenzyChargesEqualsMaximumAfflictionCharges") { frenzy_max } else { 0.0 });
    let alt_max: Vec<(&str, f64)> = ["Siphoning", "Challenger", "Blitz", "Inspiration", "Blood", "Spirit"].iter().map(|k| (*k, pos(sum(env, &format!("{k}ChargesMax"))))).collect();
    let alt = |k: &str| alt_max.iter().find(|(n, _)| *n == k).map_or(0.0, |x| x.1);
    let crab_max = pos(sum(env, "CrabBarriersMax"));
    if f(env, "MinimumFrenzyChargesIsMaximumFrenzyCharges") {
        frenzy_min = frenzy_max;
    }
    if f(env, "MinimumEnduranceChargesIsMaximumEnduranceCharges") {
        endurance_min = endurance_max;
    }
    if f(env, "MinimumPowerChargesIsMaximumPowerCharges") {
        power_min = power_max;
    }
    // Active counts.
    let used = |env: &Env<'_>, kind: &str, max: f64| if env.flag(&[&format!("Condition:Use{kind}Charges")]) { env.override_num(&[&format!("{kind}Charges")]).unwrap_or(max) } else { 0.0 };
    let (mut power, mut absorption) = (used(env, "Power", power_max), 0.0);
    if f(env, "PowerChargesConvertToAbsorptionCharges") {
        absorption = f64::max(power, f64::min(absorption_max, absorption_min));
        power = 0.0;
    } else {
        power = f64::max(power, f64::min(power_max, power_min));
    }
    let removable_power = pos(power - power_min);
    let extra_consumable = if removable_power > 0.0 { sum(env, "Multiplier:ExtraConsumablePowerCharges") } else { 0.0 };
    let removable_power = removable_power + extra_consumable;
    let (mut frenzy, mut affliction) = (used(env, "Frenzy", frenzy_max), 0.0);
    if f(env, "FrenzyChargesConvertToAfflictionCharges") {
        affliction = f64::max(frenzy, f64::min(affliction_max, affliction_min));
        frenzy = 0.0;
    } else {
        frenzy = f64::max(frenzy, f64::min(frenzy_max, frenzy_min));
    }
    let removable_frenzy = pos(frenzy - frenzy_min);
    let (mut endurance, mut brutal) = (used(env, "Endurance", endurance_max), 0.0);
    if f(env, "EnduranceChargesConvertToBrutalCharges") {
        brutal = f64::max(endurance, f64::min(brutal_max, brutal_min));
        endurance = 0.0;
    } else {
        endurance = f64::max(endurance, f64::min(endurance_max, endurance_min));
    }
    let removable_endurance = pos(endurance - endurance_min);
    let flagged = |env: &Env<'_>, flag: &str, kind: &str, max: f64| if env.flag(&[flag]) { env.override_num(&[kind]).unwrap_or(max) } else { 0.0 };
    let siphoning = flagged(env, "UseSiphoningCharges", "SiphoningCharges", alt("Siphoning"));
    let challenger = flagged(env, "UseChallengerCharges", "ChallengerCharges", alt("Challenger"));
    let blitz = flagged(env, "UseBlitzCharges", "BlitzCharges", alt("Blitz"));
    // `if actor == env.player`: a minion env (whose parent is the player) keeps 0.
    let inspiration = if env.parent.is_none() { env.override_num(&["InspirationCharges"]).unwrap_or(alt("Inspiration")) } else { 0.0 };
    let ghost = flagged(env, "UseGhostShrouds", "GhostShrouds", 3.0);
    let blood = f64::min(env.override_num(&["BloodCharges"]).unwrap_or(alt("Blood")), alt("Blood"));
    let spirit = f64::min(env.override_num(&["SpiritCharges"]).unwrap_or(0.0), alt("Spirit"));
    let crab = f64::min(env.override_num(&["CrabBarriers"]).unwrap_or(crab_max), crab_max);
    if f(env, "HaveMaximumPowerCharges") {
        power = power_max;
    }
    if f(env, "HaveMaximumFrenzyCharges") {
        frenzy = frenzy_max;
    }
    if f(env, "HaveMaximumEnduranceCharges") {
        endurance = endurance_max;
    }
    let total = power + frenzy + endurance;
    let removable_total = removable_endurance + removable_frenzy + removable_power;
    for (k, v) in [
        ("PowerChargesMin", power_min),
        ("PowerChargesMax", power_max),
        ("PowerChargesDuration", power_duration),
        ("FrenzyChargesMin", frenzy_min),
        ("FrenzyChargesMax", frenzy_max),
        ("FrenzyChargesDuration", frenzy_duration),
        ("EnduranceChargesMin", endurance_min),
        ("EnduranceChargesMax", endurance_max),
        ("EnduranceChargesDuration", endurance_duration),
        ("SiphoningChargesMax", alt("Siphoning")),
        ("ChallengerChargesMax", alt("Challenger")),
        ("BlitzChargesMax", alt("Blitz")),
        ("InspirationChargesMax", alt("Inspiration")),
        ("CrabBarriersMax", crab_max),
        ("BrutalChargesMin", brutal_min),
        ("BrutalChargesMax", brutal_max),
        ("AbsorptionChargesMin", absorption_min),
        ("AbsorptionChargesMax", absorption_max),
        ("AfflictionChargesMin", affliction_min),
        ("AfflictionChargesMax", affliction_max),
        ("BloodChargesMax", alt("Blood")),
        ("SpiritChargesMax", alt("Spirit")),
        ("PowerCharges", power),
        ("FrenzyCharges", frenzy),
        ("EnduranceCharges", endurance),
        ("SiphoningCharges", siphoning),
        ("ChallengerCharges", challenger),
        ("BlitzCharges", blitz),
        ("InspirationCharges", inspiration),
        ("GhostShrouds", ghost),
        ("BrutalCharges", brutal),
        ("AbsorptionCharges", absorption),
        ("AfflictionCharges", affliction),
        ("BloodCharges", blood),
        ("SpiritCharges", spirit),
        ("CrabBarriers", crab),
        ("RemovablePowerCharges", removable_power),
        ("RemovableFrenzyCharges", removable_frenzy),
        ("RemovableEnduranceCharges", removable_endurance),
        ("TotalCharges", total),
        ("RemovableTotalCharges", removable_total),
    ] {
        env.out(k, v);
    }
    for (k, v) in [
        ("PowerCharge", power),
        ("PowerChargeMax", power_max),
        ("RemovablePowerCharge", removable_power),
        ("FrenzyCharge", frenzy),
        ("RemovableFrenzyCharge", removable_frenzy),
        ("EnduranceCharge", endurance),
        ("RemovableEnduranceCharge", removable_endurance),
        ("TotalCharges", total),
        ("RemovableTotalCharges", removable_total),
        ("SiphoningCharge", siphoning),
        ("ChallengerCharge", challenger),
        ("BlitzCharge", blitz),
        ("InspirationCharge", inspiration),
        ("GhostShroud", ghost),
        ("CrabBarrier", crab),
        ("BrutalCharge", brutal),
        ("AbsorptionCharge", absorption),
        ("AfflictionCharge", affliction),
        ("BloodCharge", blood),
        ("SpiritCharge", spirit),
    ] {
        env.player.set_multiplier(k, v);
    }
}

/// `output.EnemyCurseLimit` (maximum Power Charges with `CurseLimitIsMaximumPowerCharges`,
/// else Σ BASE `EnemyCurseLimit`) and `output.EnemyMarkLimit` (Σ BASE `EnemyMarkLimit`).
// @spec CAP-06#6.8, CAP-08#6.1
pub fn curse_limits(env: &Env<'_>) -> (f64, f64) {
    let curse = if env.flag(&["CurseLimitIsMaximumPowerCharges"]) { env.output.num("PowerChargesMax") } else { env.sum(ModKind::Base, &["EnemyCurseLimit"]) };
    (curse, env.sum(ModKind::Base, &["EnemyMarkLimit"]))
}

/// The `doActorMisc` buffs that change Phase 1 outputs (movement / action speed, evasion,
/// physical damage reduction): Onslaught, Adrenaline, Her Embrace, Elusive, Withered (on the
/// enemy from `WitherEffectStack`, on self from `CanBeWithered`), Blind, Chill and Freeze on
/// self, Maddening Presence.
// @spec CAP-08#6.1
pub fn misc_buffs(env: &mut Env<'_>) {
    if !env.mode_combat {
        return;
    }
    let buff_inc = env.sum(ModKind::Inc, &["BuffEffectOnSelf"]);
    if env.flag(&["Onslaught"]) {
        let onslaught_inc = env.sum(ModKind::Inc, &["OnslaughtEffect", "BuffEffectOnSelf"]) / 100.0;
        let effect = libm::floor(10.0 * (1.0 + onslaught_inc));
        env.new_mod(Mod::num("Speed", ModKind::Inc, 2.0 * effect).with_flags(ModFlags::ATTACK), "Onslaught");
        env.new_mod(Mod::num("Speed", ModKind::Inc, 2.0 * effect).with_flags(ModFlags::CAST), "Onslaught");
        env.new_mod(Mod::num("WarcrySpeed", ModKind::Inc, 2.0 * effect), "Onslaught");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, effect), "Onslaught");
    }
    if env.flag(&["UnholyMight"]) {
        let effect = 1.0 + buff_inc / 100.0;
        env.new_mod(Mod::num("Multiplier:UnholyMightMagnitude", ModKind::Base, 100.0), "Unholy Might");
        env.new_mod(Mod::num("DamageGainAsChaos", ModKind::Base, 0.3 * effect).tag(mult("UnholyMightMagnitude", &[])), "Unholy Might");
    }
    if env.flag(&["ChaoticMight"]) {
        let effect = libm::floor(30.0 * (1.0 + buff_inc / 100.0));
        env.new_mod(Mod::num("PhysicalDamageGainAsChaos", ModKind::Base, effect), "Chaotic Might");
    }
    if env.flag(&["Adrenaline"]) {
        let e = 1.0 + buff_inc / 100.0;
        env.new_mod(Mod::num("Damage", ModKind::Inc, libm::floor(100.0 * e)), "Adrenaline");
        env.new_mod(Mod::num("Speed", ModKind::Inc, libm::floor(25.0 * e)).with_flags(ModFlags::ATTACK), "Adrenaline");
        env.new_mod(Mod::num("Speed", ModKind::Inc, libm::floor(25.0 * e)).with_flags(ModFlags::CAST), "Adrenaline");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, libm::floor(25.0 * e)), "Adrenaline");
        env.new_mod(Mod::num("PhysicalDamageReduction", ModKind::Base, libm::floor(10.0 * e)), "Adrenaline");
    }
    if env.flag(&["HerEmbrace"]) {
        env.player.set_condition("HerEmbrace", true);
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, 20.0), "Her Embrace");
    }
    if env.flag(&["Elusive"]) {
        let q = QueryConfig { source: Some("Skill"), ..env.q() };
        let max_skill_inc = env.player.max_val(&q, &["ElusiveEffect"]).unwrap_or(0.0);
        let inc = env.sum(ModKind::Inc, &["ElusiveEffect", "BuffEffectOnSelf"]) + max_skill_inc;
        let effect = 1.0 + inc / 100.0;
        env.player.set_condition("Elusive", true);
        env.new_mod(Mod::num("AvoidAllDamageFromHitsChance", ModKind::Base, libm::floor(15.0 * effect)), "Elusive");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, libm::floor(30.0 * effect)), "Elusive");
    }
    if let Some(effect) = env.max(&["WitherEffectStack"]) {
        env.new_mod(Mod::flag("Condition:CanWither"), "Config");
        let withered = || mult("WitheredStack", &[("limit", Lit::Num(10.0))]);
        let mut m = sourced(Mod::num("ChaosDamageTaken", ModKind::Inc, effect).tag(withered()), "Withered");
        env.enemy.add_mod(m.clone());
        if env.flag(&["WitherIncreasesFireDamageTaken"]) {
            m.name = "FireDamageTaken".into();
            env.enemy.add_mod(m);
        }
    }
    if env.flag(&["Condition:CanBeWithered"]) {
        let effect = 5.0 * (100.0 + env.sum(ModKind::Inc, &["WitherEffectOnSelf"])) / 100.0 * env.more(&["WitherEffectOnSelf"]);
        env.new_mod(Mod::num("ChaosDamageTaken", ModKind::Inc, effect).tag(mult("WitheredStack", &[("limit", Lit::Num(10.0))])), "Withered");
    }
    if env.flag(&["Blind"]) && !env.flag(&["CannotBeBlinded"]) && !env.flag(&["IgnoreBlindHitChance"]) {
        let mut effect = 1.0 + env.sum(ModKind::Inc, &["BlindEffect", "BuffEffectOnSelf"]) / 100.0;
        if let Some(o) = env.override_num(&["BlindEffect"]) {
            effect = f64::min(o / 100.0, effect);
        }
        let base = if env.flag(&["BlindEffectReversed"]) { 20.0 } else { -20.0 };
        env.new_mod(Mod::num("Accuracy", ModKind::More, libm::floor(base * effect)), "Blind");
        env.new_mod(Mod::num("Evasion", ModKind::More, libm::floor(base * effect)), "Blind");
    }
    if env.flag(&["Chill"]) {
        let chill = env.override_num(&["ChillVal"]).unwrap_or(30.0);
        let chill_self = if env.flag(&["Condition:ChilledSelf"]) { env.sum(ModKind::Inc, &["EnemyChillMagnitude"]) / 100.0 } else { 0.0 };
        let total = env.calc_mod(&["SelfChillEffect"]) + chill_self;
        let max = env.override_num(&["ChillMax"]).unwrap_or_else(|| env.game.game_const("ChillMaxEffect"));
        let effect = f64::min(f64::max(libm::floor(chill * total), 0.0), max);
        let sign = if env.flag(&["SelfChillEffectIsReversed"]) { 1.0 } else { -1.0 };
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, effect * sign), "Chill");
    }
    if env.flag(&["Freeze"]) {
        let effect = f64::max(libm::floor(70.0 * env.calc_mod(&["SelfChillEffect"])), 0.0);
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, -effect), "Freeze");
    }
    rage(env);
    if env.flag(&["HasMaddeningPresence"]) {
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, -10.0), "Maddening Presence");
        env.new_mod(Mod::num("Damage", ModKind::Inc, -10.0), "Maddening Presence");
    }
}

/// `value.mod` of a wrapper LIST payload plus its other named fields. Lua reads `value.mod`
/// whatever else the table holds, so a payload with positional members (Blackened Heart's
/// `{ mod = …, { type = "GlobalEffect", … } }`, kept lossless as `ListPayload::Custom`) yields
/// its inner mod exactly like a plain `Wrapped` one.
// @spec CAP-03#7, CAP-08#6.1
pub(crate) fn payload_mod(v: &ModValue) -> Option<(Mod, BTreeMap<String, Lit>)> {
    match v {
        ModValue::List(ListPayload::Wrapped { inner, fields }) => Some(((**inner).clone(), fields.clone())),
        ModValue::List(ListPayload::Custom(t)) => {
            let inner = t.get("mod").and_then(Mod::from_lit)?;
            let mut fields = t.map.clone();
            fields.remove("mod");
            Some((inner, fields))
        }
        _ => None,
    }
}

/// "Check for extra auras" of `calcs.perform`: every player `ExtraAura` payload that is not
/// `onlyAllies` is added scaled by `BuffEffectOnSelf` / `AuraEffectOnSelf` (counting towards
/// `BuffOnSelf` unless `notBuff`); with a totem main skill a `Totem`-renamed copy is added too
/// (except Speed / CritMultiplier / CritChance), unless self auras cannot affect allies.
// @spec CAP-08#6.1
fn extra_auras(env: &mut Env<'_>) {
    let rows: Vec<(Mod, bool, bool)> = env
        .player
        .tabulate(None, &env.q(), &["ExtraAura"])
        .into_iter()
        .filter_map(|r| {
            let (mut m, fields) = payload_mod(&r.value)?;
            let truthy = |k: &str| matches!(fields.get(k), Some(l) if !matches!(l, Lit::Nil | Lit::Bool(false)));
            if m.source_label.is_none() {
                m.source_label = r.modifier.source_label.clone();
            }
            Some((m, truthy("onlyAllies"), truthy("notBuff")))
        })
        .collect();
    let self_cannot_affect_allies = env.flag(&["SelfAurasCannotAffectAllies"]);
    let totem = env.main_skill.is_some_and(|m| m.totem);
    for (m, only_allies, not_buff) in rows {
        if !only_allies {
            let names = ["BuffEffectOnSelf", "AuraEffectOnSelf"];
            let scale = (1.0 + env.sum(ModKind::Inc, &names) / 100.0) * env.more(&names);
            env.player.scaled_insert(std::slice::from_ref(&m), scale, None);
            if !not_buff {
                let cur = env.player.multipliers.get("BuffOnSelf").copied().unwrap_or(0.0);
                env.player.set_multiplier("BuffOnSelf", cur + 1.0);
            }
        }
        if !self_cannot_affect_allies && totem && !matches!(m.name.as_str(), "Speed" | "CritMultiplier" | "CritChance") {
            let mut t = m.clone();
            t.name = match m.name.strip_prefix("Condition:") {
                Some(rest) => format!("Condition:Totem{rest}"),
                None => format!("Totem{}", m.name),
            };
            env.player.add_mod(t);
        }
    }
}

/// The Rage part of `doActorMisc`: `MinimumRage` raises the raw Rage multiplier; with
/// `Condition:CanGainRage` or `RageRegen` the configured Rage stacks (clamped to
/// `[MinimumRage, MaximumRage]`) give `RageEffect` (floored) as MORE attack (or spell) Damage.
// @spec CAP-08#6.1
fn rage(env: &mut Env<'_>) {
    let min_rage = env.sum(ModKind::Base, &["MinimumRage"]);
    if min_rage > env.player.multipliers.get("Rage").copied().unwrap_or(0.0) {
        env.player.set_multiplier("Rage", min_rage);
    }
    if !(env.flag(&["Condition:CanGainRage"]) || env.sum(ModKind::Base, &["RageRegen"]) > 0.0) {
        return;
    }
    let max_stacks = env.sum(ModKind::Base, &["MaximumRage"]) * env.calc_mod(&["MaximumRage"]);
    let min_stacks = f64::min(min_rage, max_stacks);
    let config = env.sum(ModKind::Base, &["Multiplier:RageStack"]);
    let stacks = f64::max(f64::min(config, max_stacks), if min_stacks > 0.0 { min_stacks } else { 0.0 });
    let effect = env.override_num(&["RageEffect"]).unwrap_or_else(|| libm::floor(stacks * env.calc_mod(&["RageEffect"])));
    env.out("RageEffect", effect);
    env.new_mod(Mod::num("Multiplier:RageEffect", ModKind::Base, effect), "Base");
    env.out("Rage", stacks);
    env.out("MaximumRage", max_stacks);
    env.new_mod(Mod::num("Multiplier:Rage", ModKind::Base, stacks), "Base");
    let flags = if env.flag(&["Condition:RageSpellDamage"]) { ModFlags::SPELL } else { ModFlags::ATTACK };
    env.new_mod(Mod::num("Damage", ModKind::More, effect).with_flags(flags), "Rage");
    if stacks == max_stacks {
        env.new_mod(Mod::flag("Condition:HaveMaximumRage"), "");
    }
    env.out("InherentRageLossDelay", 2.0 + env.sum(ModKind::Base, &["InherentRageLossDelay"]));
    let loss = if env.flag(&["InherentRageLossIsPrevented"]) { 0.0 } else { 10.0 * (1.0 + env.sum(ModKind::Inc, &["InherentRageLoss"]) / 100.0) };
    env.out("InherentRageLoss", loss);
}

/// `applyEnemyModifiers(env.player)`: player `EnemyModifier` payloads go to the enemy DB.
// @spec CAP-08#6.1
fn apply_enemy_modifiers(env: &mut Env<'_>) {
    let mods = enemy_modifier_mods(env);
    env.enemy.add_list(mods);
}

/// The `EnemyModifier` payloads of an env's actor, each with its own source or the outer one.
// @spec CAP-08#6.1, CAP-07#6.7
pub(crate) fn enemy_modifier_mods(env: &Env<'_>) -> Vec<Mod> {
    env
        .player
        .tabulate(None, &env.q(), &["EnemyModifier"])
        .into_iter()
        .filter_map(|r| match &r.value {
            ModValue::List(ListPayload::Wrapped { inner, .. }) => {
                let mut m = (**inner).clone();
                if m.source_label.is_none() {
                    m.source_label = r.modifier.source_label.clone();
                }
                Some(m)
            }
            _ => None,
        })
        .collect()
}

/// Item slot bonus effect (`EffectOfBonusesFrom<Slot>`, Amulet excluded): numeric BASE / INC
/// mods are grouped by params and re-added scaled; others are re-added scaled one by one.
// @spec CAP-05#6.4, CAP-08#6.1
fn slot_bonus_effects(env: &mut Env<'_>) {
    let slots: Vec<&EquippedSlot> = env.item_list.clone();
    for s in slots {
        if s.slot == "Amulet" {
            continue;
        }
        let eff = env.sum(ModKind::Inc, &[&format!("EffectOfBonusesFrom{}", s.slot)]) / 100.0;
        if eff <= 0.0 {
            continue;
        }
        let mut item = s;
        if s.item.name.contains("Kalandra's Touch") {
            let other = match s.slot.as_str() {
                "Ring 2" => Some("Ring 1"),
                "Ring 1" => Some("Ring 2"),
                _ => None,
            };
            match other.and_then(|o| env.item(o)) {
                Some(o) => item = o,
                None => continue,
            }
        }
        // `"Many Sources:" .. colorCodes.SOURCE .. tostring(slotEffectMod * 100)` (`%.14g`).
        let label = format!("Many Sources:^x88FFFF{}% {} Bonus Effect", pob2_mods::template::lua_num_str(eff * 100.0), s.slot);
        let mut grouped: Vec<Mod> = Vec::new();
        for m in &item.item.mods {
            if m.tags.iter().any(|t| t.kind == Some(TagKind::SocketedIn)) {
                continue;
            }
            if matches!(m.kind, ModKind::Base | ModKind::Inc) && m.number().is_some() {
                if let Some(g) = grouped.iter_mut().find(|g| same_params(g, m)) {
                    g.value = ModValue::Number(g.number().unwrap_or(0.0) + m.number().unwrap_or(0.0));
                } else {
                    grouped.push(sourced(m.clone(), &label));
                }
            } else {
                env.player.scaled_insert(&[sourced(m.clone(), &label)], eff, None);
            }
        }
        env.player.scaled_insert(&grouped, eff, None);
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
