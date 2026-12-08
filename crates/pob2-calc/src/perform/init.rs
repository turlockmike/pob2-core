//! Environment and ModDB initialization (`init_mod_db`, `init_env`), Lua coercion, and tag/source helpers.

use std::collections::BTreeSet;

use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use pob2_mods::{KeywordFlags, Lit, LitTable, Mod, ModDB, ModFlags, ModKind, ModValue, Tag, TagKind};

use super::{Env, Output, PerformOptions};
use crate::config::ConfigContext;
use crate::constants::{GameData, RulesVersion};
use crate::equipment::EquipmentState;
use crate::tree::TreeInput;
use crate::CAP08;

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
pub(super) fn cond(var: &str, neg: bool) -> Tag {
    let t = Tag::condition(var);
    if neg {
        t.with("neg", true)
    } else {
        t
    }
}

/// `{ type = "Multiplier", var = v, … }` with extra numeric / string fields.
// @spec CAP-08#4
pub(super) fn mult(var: &str, extra: &[(&str, Lit)]) -> Tag {
    let mut t = Tag::new(TagKind::Multiplier).with("var", var);
    for (k, v) in extra {
        t = t.with(k, v.clone());
    }
    t
}

/// `calcs.initModDB(env, modDB)`: stats and conditions common to the player and the enemy.
// @spec CAP-08#6.1, CAP-08#6.5
pub fn init_mod_db(db: &mut ModDB<'_>, game: &GameData, modes: (bool, bool, bool)) {
    init_mod_db_for(db, game, modes, game.default_rules());
}

/// [`init_mod_db`] for an explicit [`RulesVersion`].
pub fn init_mod_db_for(db: &mut ModDB<'_>, game: &GameData, modes: (bool, bool, bool), rules: RulesVersion) {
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
        ("ImpaleStacksMax", if rules.is_1_0() { 20.0 } else { 5.0 }),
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

/// Pre-built COW `ModDB` snapshots for fast [`init_env`] during CAP-09 sweeps (avoids rebuilding
/// ~550 static class/base/config/alias/item/tree mods from scratch on every overlay).
#[derive(Debug, Clone)]
pub(crate) struct InitEnvCache {
    pub buff_mode: super::BuffMode,
    pub rules: RulesVersion,
    pub weapon_set: u8,
    /// `env.player` after class attrs, `init_mod_db`, `init_player_base`, `config`, `alias_mods`,
    /// `config_mods`, and `Condition:WeaponSet{ws}` — before `equipment` and `tree`.
    pub pre_equip_player: ModDB<'static>,
    /// `pre_equip_player` plus all non-jewel equipment mods/conditions/multipliers (when every
    /// `Jewel *` slot sits at the tail of `equipment.item_mods`), for fast plain-jewel removals.
    pub pre_jewels_player: Option<(ModDB<'static>, usize)>,
    /// `pre_equip_player` plus base `equipment` mods, conditions, and multipliers — before `tree`.
    pub pre_tree_player: ModDB<'static>,
    /// Full post-`init_env` `env.player` on the base `TreeInput` (for pure-add and bucket-diff overlays).
    pub post_init_player: ModDB<'static>,
    /// Base `env.enemy` after `init_mod_db`, enemy accuracy, `AgainstDamageOverTime`, and `config.enemy_mods`.
    pub base_enemy: ModDB<'static>,
    /// Base `env.granted` passives (reused when `post_init_player` is used).
    pub base_granted: Vec<crate::tree::NodeInput>,
    /// Whether Weapon 2 is a Quiver or Amulet slot is equipped (quiver/amulet re-scaling check).
    pub has_quiver_or_amulet: bool,
    /// Pre-coerced `TreeInput::node_mods(n, false)` for every base node (parallel to `base_tree.nodes`).
    pub base_node_coerced: Vec<Vec<Mod>>,
    /// Parallel flags for notable (`Notable && !granted`) and mastery nodes of `base_tree.nodes`.
    pub base_node_is_notable: Vec<bool>,
    pub base_node_is_mastery: Vec<bool>,
    pub base_notables: usize,
    pub base_masteries: usize,
    /// Base tree node mods indexed by stat name in ascending `base_pos` order (for O(touched-stats)
    /// bucket-diff rebuilds on removals and mixed patches).
    pub base_tree_by_stat: pob2_mods::db::FxHashMap<String, Vec<(usize, Mod)>>,
    /// Coerced `base_tree.jewel_mods` indexed by stat name.
    pub base_tree_jewel_by_stat: pob2_mods::db::FxHashMap<String, Vec<Mod>>,
    /// Coerced `base_granted` node mods indexed by stat name.
    pub base_granted_by_stat: pob2_mods::db::FxHashMap<String, Vec<Mod>>,
    /// Quiver / Amulet bonus-effect tail mods on the base build indexed by stat name.
    pub base_qa_by_stat: pob2_mods::db::FxHashMap<String, Vec<Mod>>,
}

/// Cached post-`init_env` base state for one distinct removed plain-jewel subset (built lazily once
/// per subset, ~5 entries per build), enabling O(touched-stats) bucket-diff `init_env_cached` even
/// when an overlay prunes plain socketed jewels.
#[derive(Debug, Clone)]
pub(crate) struct PlainJewelInitCache {
    pub equipment: std::sync::Arc<EquipmentState>,
    pub pre_tree: std::sync::Arc<ModDB<'static>>,
    pub post_init: std::sync::Arc<ModDB<'static>>,
    pub granted: Vec<crate::tree::NodeInput>,
    pub granted_by_stat: pob2_mods::db::FxHashMap<String, Vec<Mod>>,
    pub qa_by_stat: pob2_mods::db::FxHashMap<String, Vec<Mod>>,
}

impl InitEnvCache {
    /// `true` when [`init_env_cached`] can apply `patch` via its O(touched-stats) bucket-diff
    /// fast path without touching `tree.nodes` (so callers can skip `NodePatch::apply`).
    // @spec CAP-08#4, CAP-09#6.2
    pub(crate) fn can_bucket_diff_patch(
        &self,
        patch: &crate::snapshot::NodePatch,
        equip_reused: bool,
        jewel_init: Option<&PlainJewelInitCache>,
        buff_mode: super::BuffMode,
        ws: u8,
    ) -> bool {
        if buff_mode != self.buff_mode || ws.max(1) != self.weapon_set || (!equip_reused && jewel_init.is_none()) {
            return false;
        }
        let pre_tree = match jewel_init {
            Some(ji) => &*ji.pre_tree,
            None => &self.pre_tree_player,
        };
        if !pre_tree.mods("Multiplier:AllocatedNotable").is_empty() || !pre_tree.mods("Multiplier:AllocatedMastery").is_empty() {
            return false;
        }
        let mod_ok = |m: &Mod| {
            m.name != "Keystone"
                && m.name != "GrantedPassive"
                && (!self.has_quiver_or_amulet || !matches!(m.name.as_str(), "EffectOfBonusesFromQuiver" | "EffectOfBonusesFromAmulet"))
        };
        let insert_ok = |node: &crate::tree::NodeInput| node.kind != crate::tree::NodeKind::Keystone && node.mods.iter().all(mod_ok);
        let remove_ok = |pos: usize| self.base_node_coerced.get(pos).is_some_and(|v| v.iter().all(mod_ok));
        match patch {
            crate::snapshot::NodePatch::Insert { node, .. } => insert_ok(node),
            crate::snapshot::NodePatch::Remove { pos } => remove_ok(*pos),
            crate::snapshot::NodePatch::Batch(ops) => ops.iter().all(|op| match op {
                crate::snapshot::PatchOp::Insert { node, .. } => insert_ok(node),
                crate::snapshot::PatchOp::Remove { pos } => remove_ok(*pos),
            }),
        }
    }
}

/// Build an [`InitEnvCache`] once per weapon set in [`crate::snapshot::BaseSnapshot::build`].
// @spec CAP-08#4, CAP-08#6.1, CAP-09#6.2
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_init_env_cache(game: &GameData, doc: &BuildDoc, tree: &TreeInput, config: &ConfigContext, equipment: &EquipmentState, buff_mode: super::BuffMode, rules: Option<RulesVersion>) -> InitEnvCache {
    let resolved_rules = rules.unwrap_or_else(|| game.default_rules());
    let modes = buff_mode.flags();
    let weapon_set = equipment.weapon_set.max(1);
    let level = doc.character.level as f64;
    let enemy_level = config.enemy_level;

    let mut pre_equip_player = ModDB::new();
    let class = game.class_base(&doc.tree_version, &doc.character.class).unwrap_or_default();
    for (stat, v) in [("Str", class.str), ("Dex", class.dex), ("Int", class.int)] {
        pre_equip_player.add_mod(sourced(Mod::num(stat, ModKind::Base, v), "Base"));
    }
    pre_equip_player.set_multiplier("Level", level.clamp(1.0, 100.0));
    init_mod_db_for(&mut pre_equip_player, game, modes, resolved_rules);
    init_player_base(&mut pre_equip_player, game, config);
    pre_equip_player.add_list(config.player_mods.iter().cloned());
    pre_equip_player.add_list(crate::mechanics::conditions::alias_mods());
    pre_equip_player.add_list(crate::mechanics::config_mods_for(config, resolved_rules));
    let ws = format!("Condition:WeaponSet{weapon_set}");
    pre_equip_player.add_mod(sourced(Mod::flag(&ws), "Weapon Set"));

    let mut base_enemy = ModDB::new();
    init_mod_db_for(&mut base_enemy, game, modes, resolved_rules);
    let acc_idx = (enemy_level.max(1.0) as usize).saturating_sub(1);
    let enemy_acc = game.monster_accuracy.get(acc_idx).copied().unwrap_or(0.0);
    base_enemy.add_mod(sourced(Mod::num("Accuracy", ModKind::Base, enemy_acc), "Base"));
    let combat = Tag::new(TagKind::ActorCondition).with("actor", "player").with("var", "Combat");
    base_enemy.add_mod(sourced(Mod::flag("Condition:AgainstDamageOverTime").with_flags(ModFlags::DOT).tag(combat), "Base"));
    base_enemy.add_list(config.enemy_mods.iter().cloned());

    // Build `pre_jewels_player` when all `Jewel *` slots sit contiguously at the tail of
    // `equipment.items` and `equipment.item_mods`.
    let first_jewel = equipment.items.iter().position(|s| s.slot.starts_with("Jewel "));
    let pre_jewels_player = first_jewel.and_then(|fj| {
        if !equipment.items[fj..].iter().all(|s| s.slot.starts_with("Jewel ") && s.scale == 1.0) {
            return None;
        }
        let jewel_mod_len: usize = equipment.items[fj..].iter().map(|s| s.item.mods.len()).sum();
        let non_jewel_len = equipment.item_mods.len().checked_sub(jewel_mod_len)?;
        let mut cursor = non_jewel_len;
        for s in &equipment.items[fj..] {
            let end = cursor + s.item.mods.len();
            if equipment.item_mods.get(cursor..end)? != s.item.mods.as_slice() {
                return None;
            }
            cursor = end;
        }
        let mut db = pre_equip_player.clone();
        db.add_list(equipment.player_mods.iter().cloned().map(lua_coerce));
        db.add_list(equipment.item_mods[..non_jewel_len].iter().cloned().map(lua_coerce));
        for (k, v) in &equipment.conditions {
            db.set_condition(k, *v);
        }
        for (k, v) in &equipment.multipliers {
            if !k.starts_with("RunesSocketedInJewel ") {
                db.set_multiplier(k, *v);
            }
        }
        Some((db, non_jewel_len))
    });

    let mut pre_tree_player = pre_equip_player.clone();
    pre_tree_player.add_list(equipment.player_mods.iter().cloned().map(lua_coerce));
    pre_tree_player.add_list(equipment.item_mods.iter().cloned().map(lua_coerce));
    for (k, v) in &equipment.conditions {
        pre_tree_player.set_condition(k, *v);
    }
    for (k, v) in &equipment.multipliers {
        pre_tree_player.set_multiplier(k, *v);
    }

    let full_env = init_env(game, doc, tree, config, equipment, &PerformOptions { buff_mode, rules: Some(resolved_rules), ..Default::default() });
    let mut post_init_player = full_env.player;
    post_init_player.set_traced(false);
    let base_granted = full_env.granted;
    let has_quiver_or_amulet = equipment.item("Weapon 2").is_some_and(|i| i.item_type == "Quiver") || equipment.item("Amulet").is_some_and(|i| i.item_type == "Amulet");

    let mut base_node_coerced: Vec<Vec<Mod>> = Vec::with_capacity(tree.nodes.len());
    let mut base_node_is_notable: Vec<bool> = Vec::with_capacity(tree.nodes.len());
    let mut base_node_is_mastery: Vec<bool> = Vec::with_capacity(tree.nodes.len());
    let mut base_notables = 0usize;
    let mut base_masteries = 0usize;
    let mut base_tree_by_stat: pob2_mods::db::FxHashMap<String, Vec<(usize, Mod)>> = Default::default();
    for (pos, n) in tree.nodes.iter().enumerate() {
        let is_not = n.kind == crate::tree::NodeKind::Notable && !n.granted;
        let is_mas = n.kind == crate::tree::NodeKind::Mastery;
        base_node_is_notable.push(is_not);
        base_node_is_mastery.push(is_mas);
        if is_not { base_notables += 1; }
        if is_mas { base_masteries += 1; }
        let coerced: Vec<Mod> = TreeInput::node_mods(n, false).into_iter().map(lua_coerce).collect();
        for m in &coerced {
            base_tree_by_stat.entry(m.name.clone()).or_default().push((pos, m.clone()));
        }
        base_node_coerced.push(coerced);
    }
    let mut base_tree_jewel_by_stat: pob2_mods::db::FxHashMap<String, Vec<Mod>> = Default::default();
    for m in tree.jewel_mods.iter().cloned().map(lua_coerce) {
        base_tree_jewel_by_stat.entry(m.name.clone()).or_default().push(m);
    }
    let mut base_granted_by_stat: pob2_mods::db::FxHashMap<String, Vec<Mod>> = Default::default();
    for n in &base_granted {
        for m in TreeInput::node_mods(n, false).into_iter().map(lua_coerce) {
            base_granted_by_stat.entry(m.name.clone()).or_default().push(m);
        }
    }
    let base_qa_by_stat = compute_qa_by_stat(&post_init_player, equipment);

    pre_equip_player.freeze();
    let mut pre_jewels_player = pre_jewels_player;
    if let Some((db, _)) = &mut pre_jewels_player {
        db.freeze();
    }
    pre_tree_player.freeze();
    post_init_player.freeze();
    base_enemy.freeze();

    InitEnvCache {
        buff_mode,
        rules: resolved_rules,
        weapon_set,
        pre_equip_player,
        pre_jewels_player,
        pre_tree_player,
        post_init_player,
        base_enemy,
        base_granted,
        has_quiver_or_amulet,
        base_node_coerced,
        base_node_is_notable,
        base_node_is_mastery,
        base_notables,
        base_masteries,
        base_tree_by_stat,
        base_tree_jewel_by_stat,
        base_granted_by_stat,
        base_qa_by_stat,
    }
}

/// Compute the Quiver / Amulet bonus-effect scaled tail mods grouped by stat name.
// @spec CAP-08#4, CAP-08#6.1, CAP-09#6.2
fn compute_qa_by_stat(player: &ModDB<'static>, equipment: &EquipmentState) -> pob2_mods::db::FxHashMap<String, Vec<Mod>> {
    let mut out: pob2_mods::db::FxHashMap<String, Vec<Mod>> = Default::default();
    let q0 = pob2_mods::QueryConfig::new();
    let mut tmp = ModDB::new();
    if let Some(w2) = equipment.items.iter().find(|s| s.slot == "Weapon 2" && s.item.item_type == "Quiver") {
        let scale = player.sum(ModKind::Inc, &q0, &["EffectOfBonusesFromQuiver"]) / 100.0;
        let label = format!("Many Sources:{}% Quiver Bonus Effect", lua_num(scale * 100.0));
        let list: Vec<Mod> = w2.item.mods.iter().map(|m| sourced(m.clone(), &label)).collect();
        tmp.scaled_insert(&list, scale, None);
    }
    if let Some(am) = equipment.items.iter().find(|s| s.slot == "Amulet" && s.item.item_type == "Amulet") {
        let scale = player.sum(ModKind::Inc, &q0, &["EffectOfBonusesFromAmulet"]) / 100.0;
        let label = format!("Many Sources:{}% Amulet Bonus Effect", lua_num(scale * 100.0));
        let list: Vec<Mod> = am.item.mods.iter().map(|m| sourced(m.clone(), &label)).collect();
        tmp.scaled_insert(&list, scale, None);
    }
    for name in tmp.names() {
        out.insert(name.to_string(), tmp.mods(name).to_vec());
    }
    out
}

/// Build a [`PlainJewelInitCache`] for a plain-jewel-stripped `equipment` once per distinct
/// removed jewel subset, using COW-cloning from `cache.pre_jewels_player`.
// @spec CAP-08#4, CAP-09#6.2
pub(crate) fn build_plain_jewel_init_cache(
    cache: &InitEnvCache,
    base_tree: &TreeInput,
    equipment: std::sync::Arc<EquipmentState>,
) -> PlainJewelInitCache {
    let pre_tree = build_pre_tree_for_plain_jewels(cache, &equipment);
    let mut post_init = pre_tree.clone();
    if cache.base_notables > 0 {
        post_init.add_mod(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, cache.base_notables as f64));
    }
    if cache.base_masteries > 0 {
        post_init.add_mod(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, cache.base_masteries as f64));
    }
    let q0 = pob2_mods::QueryConfig::new();
    let granted_names: Vec<String> = post_init.list(&q0, &["GrantedPassive"]).into_iter().filter_map(|v| if let ModValue::Str(s) = v { Some(s) } else { None }).collect();
    let mut granted = Vec::new();
    for name in granted_names {
        if let Some(node) = base_tree.lookup_passive(&name) {
            if !base_tree.is_allocated(node.id) && !granted.iter().any(|g: &crate::tree::NodeInput| g.id == node.id) {
                let mut n = node.clone();
                n.alloc_mode = 0;
                n.granted = true;
                granted.push(n);
            }
        }
    }
    for coerced in &cache.base_node_coerced {
        post_init.add_list(coerced.iter().cloned());
    }
    for mods in cache.base_tree_jewel_by_stat.values() {
        post_init.add_list(mods.iter().cloned());
    }
    let mut granted_by_stat: pob2_mods::db::FxHashMap<String, Vec<Mod>> = Default::default();
    for n in &granted {
        for m in TreeInput::node_mods(n, false).into_iter().map(lua_coerce) {
            granted_by_stat.entry(m.name.clone()).or_default().push(m.clone());
            post_init.add_mod(m);
        }
    }
    let qa_by_stat = compute_qa_by_stat(&post_init, &equipment);
    for mods in qa_by_stat.values() {
        post_init.add_list(mods.iter().cloned());
    }
    let mut pre_tree = pre_tree;
    pre_tree.freeze();
    post_init.freeze();
    PlainJewelInitCache {
        equipment,
        pre_tree: std::sync::Arc::new(pre_tree),
        post_init: std::sync::Arc::new(post_init),
        granted,
        granted_by_stat,
        qa_by_stat,
    }
}

/// Build a `pre_tree_player` `ModDB` for a plain-jewel-stripped `equipment` by COW-cloning
/// `cache.pre_jewels_player` and inserting only the remaining jewels' mods/multipliers.
// @spec CAP-08#4, CAP-09#6.2
pub(crate) fn build_pre_tree_for_plain_jewels(cache: &InitEnvCache, equipment: &EquipmentState) -> ModDB<'static> {
    if let Some((pre_jewels, non_jewel_len)) = &cache.pre_jewels_player {
        if equipment.item_mods.len() >= *non_jewel_len {
            let mut db = pre_jewels.clone();
            db.add_list(equipment.item_mods[*non_jewel_len..].iter().cloned().map(lua_coerce));
            for (k, v) in &equipment.multipliers {
                if k.starts_with("RunesSocketedInJewel ") {
                    db.set_multiplier(k, *v);
                }
            }
            return db;
        }
    }
    let mut db = cache.pre_equip_player.clone();
    db.add_list(equipment.player_mods.iter().cloned().map(lua_coerce));
    db.add_list(equipment.item_mods.iter().cloned().map(lua_coerce));
    for (k, v) in &equipment.conditions {
        db.set_condition(k, *v);
    }
    for (k, v) in &equipment.multipliers {
        db.set_multiplier(k, *v);
    }
    db
}

/// Fast [`init_env`] reusing COW `ModDB`s from [`InitEnvCache`] (100% bit-identical to [`init_env`]).
/// Supports:
/// - `pure_add_nodes`: appends order-invariant added mods directly onto `cache.post_init_player`.
/// - `node_patch` (on either `equip_reused` or a `PlainJewelInitCache`): COW-clones `post_init`
///   and rebuilds ONLY the ~5–15 distinct buckets touched by the patch in exact PoB2 insertion order.
// @spec CAP-08#4, CAP-08#6.1, CAP-09#6.2
#[allow(clippy::too_many_arguments)]
pub(crate) fn init_env_cached<'a>(
    cache: &InitEnvCache,
    game: &'a GameData,
    doc: &BuildDoc,
    tree: &'a TreeInput,
    config: &ConfigContext,
    equipment: &'a EquipmentState,
    opts: &PerformOptions,
    equip_reused: bool,
    jewel_init: Option<&PlainJewelInitCache>,
    pure_add_nodes: Option<&[&crate::tree::NodeInput]>,
    node_patch: Option<&crate::snapshot::NodePatch>,
) -> Env<'a> {
    init_env_cached_ex(cache, game, doc, tree, config, equipment, opts, equip_reused, jewel_init, pure_add_nodes, node_patch, false, false)
}

/// [`init_env_cached`] with optional `skip_pre_def_vecs` (omitting `flasks`/`charms`/`granted`
/// clones when pre-defence is replayed from cache) and `skip_enemy_clone` (leaving `env.enemy`
/// empty when the caller replaces it from `post_perform_enemy` / `pre_wither_exp_enemy`).
// @spec CAP-08#4, CAP-08#6.1, CAP-09#6.2
#[allow(clippy::too_many_arguments)]
pub(crate) fn init_env_cached_ex<'a>(
    cache: &InitEnvCache,
    game: &'a GameData,
    doc: &BuildDoc,
    tree: &'a TreeInput,
    config: &ConfigContext,
    equipment: &'a EquipmentState,
    opts: &PerformOptions,
    equip_reused: bool,
    jewel_init: Option<&PlainJewelInitCache>,
    pure_add_nodes: Option<&[&crate::tree::NodeInput]>,
    node_patch: Option<&crate::snapshot::NodePatch>,
    skip_pre_def_vecs: bool,
    skip_enemy_clone: bool,
) -> Env<'a> {
    let rules = opts.rules.unwrap_or_else(|| game.default_rules());
    if opts.buff_mode != cache.buff_mode || rules != cache.rules || equipment.weapon_set.max(1) != cache.weapon_set {
        return init_env(game, doc, tree, config, equipment, opts);
    }
    let modes = opts.buff_mode.flags();
    let mut env = Env {
        game,
        rules,
        tree,
        equipment,
        player: ModDB::new(),
        enemy: if skip_enemy_clone { ModDB::new() } else { cache.base_enemy.clone() },
        output: Output::default(),
        level: doc.character.level as f64,
        enemy_level: config.enemy_level,
        weapon_set: cache.weapon_set,
        mode_buffs: modes.0,
        mode_combat: modes.1,
        mode_effective: modes.2,
        item_list: equipment.items.iter().collect(),
        flasks: if skip_pre_def_vecs { Vec::new() } else { equipment.active_flasks().collect() },
        charms: if skip_pre_def_vecs { Vec::new() } else { equipment.active_charms().collect() },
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

    // Fast path 1: pure-add plain overlay on reused equipment with safe (order-invariant integer
    // or empty-bucket) added mods, including Notables (`Multiplier:AllocatedNotable` sums integers).
    if equip_reused {
        if let Some(added) = pure_add_nodes {
            let can_fast_add = added.iter().all(|n| {
                n.kind != crate::tree::NodeKind::Keystone
                    && n.kind != crate::tree::NodeKind::Mastery
                    && n.mods.iter().all(|m| {
                        m.name != "GrantedPassive"
                            && (!cache.has_quiver_or_amulet || !matches!(m.name.as_str(), "EffectOfBonusesFromQuiver" | "EffectOfBonusesFromAmulet"))
                            && (m.kind == ModKind::Flag
                                || cache.post_init_player.mods(&m.name).is_empty()
                                || (matches!(m.kind, ModKind::Base | ModKind::Inc)
                                    && m.value.as_f64().is_some_and(|v| v.is_finite() && v == libm::trunc(v) && v.abs() < 1e12)))
                    })
            });
            if can_fast_add {
                env.player = cache.post_init_player.clone();
                env.player.set_traced(true);
                if !skip_pre_def_vecs {
                    env.granted = cache.base_granted.clone();
                }
                let mut added_notables = 0usize;
                for n in added {
                    if n.kind == crate::tree::NodeKind::Notable && !n.granted {
                        added_notables += 1;
                    }
                    env.player.add_list(crate::tree::TreeInput::node_mods(n, false).into_iter().map(lua_coerce));
                }
                if added_notables > 0 {
                    env.player.add_mod(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, added_notables as f64));
                }
                return env;
            }
        }
    }

    // Fast path 2: O(touched-stats) bucket-diff rebuild for ANY plain `NodePatch` (removals,
    // plain-jewel removals, or mixed batches) without cloning `TreeInput` or re-inserting the
    // ~100+ untouched base tree buckets.
    if let Some(patch) = node_patch {
        if equip_reused || jewel_init.is_some() {
            let (pre_tree, post_init, granted_slice, granted_by_stat, qa_by_stat) = match jewel_init {
                Some(ji) => (&*ji.pre_tree, &*ji.post_init, ji.granted.as_slice(), &ji.granted_by_stat, &ji.qa_by_stat),
                None => (&cache.pre_tree_player, &cache.post_init_player, cache.base_granted.as_slice(), &cache.base_granted_by_stat, &cache.base_qa_by_stat),
            };
            let mut removed_pos: Vec<usize> = Vec::new();
            let mut inserted: Vec<(usize, Vec<Mod>)> = Vec::new();
            let mut notable_delta: isize = 0;
            let mut mastery_delta: isize = 0;
            let mut safe = true;
            let single_op;
            let ops_slice: &[crate::snapshot::PatchOp] = match patch {
                crate::snapshot::NodePatch::Insert { pos, node } => {
                    single_op = [crate::snapshot::PatchOp::Insert { pos: *pos, node: node.clone() }];
                    &single_op
                }
                crate::snapshot::NodePatch::Remove { pos } => {
                    single_op = [crate::snapshot::PatchOp::Remove { pos: *pos }];
                    &single_op
                }
                crate::snapshot::NodePatch::Batch(ops) => ops.as_slice(),
            };
            for op in ops_slice {
                match op {
                    crate::snapshot::PatchOp::Insert { pos, node } => {
                        if node.kind == crate::tree::NodeKind::Keystone {
                            safe = false;
                            break;
                        }
                        let coerced: Vec<Mod> = TreeInput::node_mods(node, false).into_iter().map(lua_coerce).collect();
                        if coerced.iter().any(|m| {
                            m.name == "GrantedPassive"
                                || (cache.has_quiver_or_amulet && matches!(m.name.as_str(), "EffectOfBonusesFromQuiver" | "EffectOfBonusesFromAmulet"))
                        }) {
                            safe = false;
                            break;
                        }
                        if node.kind == crate::tree::NodeKind::Notable && !node.granted {
                            notable_delta += 1;
                        }
                        if node.kind == crate::tree::NodeKind::Mastery {
                            mastery_delta += 1;
                        }
                        inserted.push((*pos, coerced));
                    }
                    crate::snapshot::PatchOp::Remove { pos } => {
                        let Some(coerced) = cache.base_node_coerced.get(*pos) else {
                            safe = false;
                            break;
                        };
                        if coerced.iter().any(|m| {
                            m.name == "Keystone"
                                || m.name == "GrantedPassive"
                                || (cache.has_quiver_or_amulet && matches!(m.name.as_str(), "EffectOfBonusesFromQuiver" | "EffectOfBonusesFromAmulet"))
                        }) {
                            safe = false;
                            break;
                        }
                        if cache.base_node_is_notable[*pos] {
                            notable_delta -= 1;
                        }
                        if cache.base_node_is_mastery[*pos] {
                            mastery_delta -= 1;
                        }
                        removed_pos.push(*pos);
                    }
                }
            }
            if safe {
                removed_pos.sort_unstable();
                let mut touched: Vec<&str> = Vec::new();
                for &pos in &removed_pos {
                    for m in &cache.base_node_coerced[pos] {
                        touched.push(m.name.as_str());
                    }
                }
                for (_, mods) in &inserted {
                    for m in mods {
                        touched.push(m.name.as_str());
                    }
                }
                if notable_delta != 0 {
                    touched.push("Multiplier:AllocatedNotable");
                }
                if mastery_delta != 0 {
                    touched.push("Multiplier:AllocatedMastery");
                }
                touched.sort_unstable();
                touched.dedup();

                let new_notables = cache.base_notables.checked_add_signed(notable_delta).unwrap_or(0);
                let new_masteries = cache.base_masteries.checked_add_signed(mastery_delta).unwrap_or(0);
                // Ensure notable/mastery count ordering matches `init_env` (`pre_tree` has none).
                let count_ok = (notable_delta == 0 || pre_tree.mods("Multiplier:AllocatedNotable").is_empty())
                    && (mastery_delta == 0 || pre_tree.mods("Multiplier:AllocatedMastery").is_empty());
                if count_ok {
                    let mut player = post_init.clone();
                    player.set_traced(false);
                    let mut any_removed = false;
                    for stat in touched {
                        let mut bucket: Vec<Mod> = pre_tree.mods(stat).to_vec();
                        if stat == "Multiplier:AllocatedNotable" && new_notables > 0 {
                            bucket.push(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, new_notables as f64));
                        } else if stat == "Multiplier:AllocatedMastery" && new_masteries > 0 {
                            bucket.push(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, new_masteries as f64));
                        }
                        if inserted.is_empty() {
                            if let Some(base_entries) = cache.base_tree_by_stat.get(stat) {
                                for (pos, m) in base_entries {
                                    if removed_pos.binary_search(pos).is_err() {
                                        bucket.push(m.clone());
                                    }
                                }
                            }
                        } else {
                            // Merge base entries (skipping `removed_pos`) and `inserted` in exact
                            // ascending `pos` order (`Insert { pos }` precedes `base_pos == pos`).
                            let base_entries = cache.base_tree_by_stat.get(stat).map(Vec::as_slice).unwrap_or(&[]);
                            let mut bi = 0usize;
                            let mut ii = 0usize;
                            while bi < base_entries.len() || ii < inserted.len() {
                                let take_ins = if ii >= inserted.len() {
                                    false
                                } else if bi >= base_entries.len() {
                                    true
                                } else {
                                    inserted[ii].0 <= base_entries[bi].0
                                };
                                if take_ins {
                                    for m in &inserted[ii].1 {
                                        if m.name == stat {
                                            bucket.push(m.clone());
                                        }
                                    }
                                    ii += 1;
                                } else {
                                    let (pos, ref m) = base_entries[bi];
                                    if removed_pos.binary_search(&pos).is_err() {
                                        bucket.push(m.clone());
                                    }
                                    bi += 1;
                                }
                            }
                        }
                        if let Some(jm) = cache.base_tree_jewel_by_stat.get(stat) {
                            bucket.extend(jm.iter().cloned());
                        }
                        if let Some(gm) = granted_by_stat.get(stat) {
                            bucket.extend(gm.iter().cloned());
                        }
                        if let Some(qm) = qa_by_stat.get(stat) {
                            bucket.extend(qm.iter().cloned());
                        }
                        any_removed |= player.replace_bucket_defer_bloom(stat, bucket);
                    }
                    if any_removed {
                        player.rebuild_bloom();
                    }
                    player.set_traced(true);
                    env.player = player;
                    if !skip_pre_def_vecs {
                        env.granted = granted_slice.to_vec();
                    }
                    return env;
                }
            }
        }
    }

    if equip_reused {
        env.player = cache.pre_tree_player.clone();
    } else if let Some(ji) = jewel_init {
        env.player = (*ji.pre_tree).clone();
    } else {
        env.player = cache.pre_equip_player.clone();
        env.player.add_list(equipment.player_mods.iter().cloned().map(lua_coerce));
        env.player.add_list(equipment.item_mods.iter().cloned().map(lua_coerce));
        for (k, v) in &equipment.conditions {
            env.player.set_condition(k, *v);
        }
        for (k, v) in &equipment.multipliers {
            env.player.set_multiplier(k, *v);
        }
    }
    env.player.set_traced(true);

    let notables = tree.allocated_notable_count();
    if notables > 0 {
        env.player.add_mod(Mod::num("Multiplier:AllocatedNotable", ModKind::Base, notables as f64));
    }
    let masteries = tree.nodes.iter().filter(|n| n.kind == crate::tree::NodeKind::Mastery).count();
    if masteries > 0 {
        env.player.add_mod(Mod::num("Multiplier:AllocatedMastery", ModKind::Base, masteries as f64));
    }

    let granted_names: Vec<String> = env.player.list(&env.q(), &["GrantedPassive"]).into_iter().filter_map(|v| if let ModValue::Str(s) = v { Some(s) } else { None }).collect();
    for name in granted_names {
        if let Some(node) = tree.lookup_passive(&name) {
            if !tree.is_allocated(node.id) && !env.granted.iter().any(|g| g.id == node.id) {
                let mut n = node.clone();
                n.alloc_mode = 0;
                n.granted = true;
                env.granted.push(n);
            }
        }
    }

    env.player.add_list(tree.mod_list(false).into_iter().map(lua_coerce));
    for n in &env.granted {
        env.player.add_list(crate::tree::TreeInput::node_mods(n, false).into_iter().map(lua_coerce));
    }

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

/// Port of the player / enemy part of `calcs.initEnv` on top of a CAP-05 equipment state.
// @spec CAP-08#4, CAP-08#6.1, CAP-08#6.2, CAP-05#6.1.6, CAP-05#6.4
pub fn init_env<'a>(game: &'a GameData, doc: &BuildDoc, tree: &'a TreeInput, config: &ConfigContext, equipment: &'a EquipmentState, opts: &PerformOptions) -> Env<'a> {
    let modes = opts.buff_mode.flags();
    let rules = opts.rules.unwrap_or_else(|| game.default_rules());
    let mut env = Env {
        game,
        rules,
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
    init_mod_db_for(&mut env.player, game, modes, rules);
    init_player_base(&mut env.player, game, config);

    init_mod_db_for(&mut env.enemy, game, modes, rules);
    let acc_idx = (env.enemy_level.max(1.0) as usize).saturating_sub(1);
    let enemy_acc = game.monster_accuracy.get(acc_idx).copied().unwrap_or(0.0);
    env.enemy.add_mod(sourced(Mod::num("Accuracy", ModKind::Base, enemy_acc), "Base"));
    let combat = Tag::new(TagKind::ActorCondition).with("actor", "player").with("var", "Combat");
    env.enemy.add_mod(sourced(Mod::flag("Condition:AgainstDamageOverTime").with_flags(ModFlags::DOT).tag(combat), "Base"));

    env.player.add_list(config.player_mods.iter().cloned());
    env.enemy.add_list(config.enemy_mods.iter().cloned());
    // Phase 11: PoE2 condition / multiplier vars no PoB2 module sets (mechanics::conditions).
    env.player.add_list(crate::mechanics::conditions::alias_mods());
    env.player.add_list(crate::mechanics::config_mods_for(config, rules));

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

