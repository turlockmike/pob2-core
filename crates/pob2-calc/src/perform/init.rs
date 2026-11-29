//! Environment and ModDB initialization (`init_mod_db`, `init_env`), Lua coercion, and tag/source helpers.

use std::collections::BTreeSet;

use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use pob2_mods::{KeywordFlags, Lit, LitTable, Mod, ModDB, ModFlags, ModKind, ModValue, Tag, TagKind};

use super::{Env, Output, PerformOptions};
use crate::config::ConfigContext;
use crate::constants::GameData;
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
    env.player.add_list(crate::mechanics::config_mods(config));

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

