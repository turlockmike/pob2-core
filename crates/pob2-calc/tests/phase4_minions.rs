//! CAP-07 Phase 4 Part 1A: minion / spectre actors, inheritance, pools and defence.
//!
//! The six moonlaif minion groups (skeletal Warriors, Cleric, Storm Mage, Reaver and the
//! spectres TwilightOrderPlagueBringer / BogCorpseOneHandAxe) run through the pure-Rust
//! pipeline [`evaluate_build_phase2`] with each summoning group as the main skill; their
//! `output.Minion` pools, defences, resistances and Life regeneration must equal
//! `fixtures/moonlaif.baseline.json`. The unit tests pin the level rule, the hidden damage
//! fixup, unknown-template diagnostics, the inheritance steps (Necromantic Talisman, The Iron
//! Mass, `MinionModifier` type filter), companion resist columns and the actor build budget.
//! Only expected values come from the fixtures; every compared number is computed by the engine.

mod common;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use common::*;
use pob2_calc::equipment::EquipmentState;
use pob2_calc::minions::{base_stats, build_minion_setup, hidden_damage_fixup, init_minion_mod_db, minion_modifier_payloads, minion_skill_level, resolve_level, template_base_stats, totem_level, LevelInputs, MinionKind, MinionSetup, MinionTemplate};
use pob2_calc::phase2::minion_setups;
use pob2_calc::{evaluate_build_phase2, evaluate_env, resolve_skills, Env, Phase2Evaluation, Phase2Options, PerformOptions, SkillCatalog, SkillContext, SkillOptions, SkillSet};
use pob2_data::Severity;
use pob2_mods::{Lit, ListPayload, Mod, ModDB, ModKind, ModValue, QueryConfig};
use serde_json::Value as J;

/// The moonlaif minion groups: socket group, minion type (baseline key), actor kind.
const GROUPS: [(u32, &str, MinionKind); 6] = [
    (1, "RaisedSkeletonWarriors", MinionKind::Minion),
    (3, "RaisedSkeletonCleric", MinionKind::Minion),
    (4, "Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer", MinionKind::Spectre),
    (7, "RaisedSkeletonStormMage", MinionKind::Minion),
    (8, "Metadata/Monsters/BogBodies/BogCorpseOneHandAxe", MinionKind::Spectre),
    (10, "RaisedSkeletonReaver", MinionKind::Minion),
];

/// Baseline keys compared exactly (integral pools, defences, resistances, Life regeneration —
/// `LifeRegenRecovery` is computed by the same expression and rounding as CalcDefence.lua).
const EXACT_KEYS: [&str; 11] = ["Life", "EnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "PhysicalResist", "LifeInc", "LifeRegenRecovery"];
/// Baseline keys compared at rel 1e-9 (Life MORE product and the net scaling).
const FLOAT_KEYS: [&str; 2] = ["LifeMore", "LifeNetScaling"];

// @spec CAP-06#4.1
fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

/// The moonlaif Phase 1 case (BuildDoc, oracle tree, config) built once.
// @spec CAP-12#4
fn case() -> &'static Case {
    static C: OnceLock<Case> = OnceLock::new();
    C.get_or_init(moonlaif)
}

/// `fixtures/moonlaif.baseline.json` (`minions.<type>.<key>`).
// @spec CAP-07#10.1, CAP-12#4
fn baseline() -> &'static J {
    static B: OnceLock<J> = OnceLock::new();
    B.get_or_init(|| json("fixtures/moonlaif.baseline.json"))
}

/// End-to-end evaluation with `group` as the main socket group.
// @spec CAP-08#5, CAP-07#6.7
fn eval(group: u32) -> Phase2Evaluation {
    evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &case().doc, &Phase2Options { main_socket_group: Some(group), ..Default::default() })
}

/// rel 1e-9 (abs 1e-9 near zero).
// @spec CAP-07#10.2, README#5.5
fn close(got: f64, want: f64) -> bool {
    (got - want).abs() <= 1e-9 * f64::max(1.0, want.abs())
}

/// Run `f` over the pass-1 env and skill set of moonlaif (the inputs [`minion_setups`] reads).
// @spec CAP-07#5, CAP-06#4.3
fn with_pass1<R>(eq: &EquipmentState, f: impl FnOnce(&Env<'_>, &mut SkillSet<'_>) -> R) -> R {
    let c = case();
    let env = evaluate_env(game(), &c.doc, &c.tree, &c.config, eq, &PerformOptions::default());
    let mut set = resolve_skills(&SkillContext { catalog: catalog(), game: game() }, &c.doc, eq, &env.player, &SkillOptions::default());
    f(&env, &mut set)
}

/// Index of the summoning skill of `group` in a skill set.
// @spec CAP-07#5
fn summoner(set: &SkillSet<'_>, group: u32) -> usize {
    set.skills.iter().position(|s| s.group == group as usize && s.minion.is_some()).unwrap_or_else(|| panic!("group {group} summons a minion"))
}

/// The minion setup of `group` from the pass-1 skill set.
// @spec CAP-07#5
fn setup_of(env: &Env<'_>, set: &SkillSet<'_>, group: u32) -> MinionSetup {
    let s = &set.skills[summoner(set, group)];
    build_minion_setup(pack(), game(), catalog(), env, s).expect("a summoning skill").expect("a known template")
}

/// `Sum(kind, stat)` over the BASE / INC rows of a minion ModDB whose source is `label`.
// @spec CAP-07#6.3
fn sourced_sum(db: &ModDB<'_>, kind: ModKind, stat: &str, label: &str) -> f64 {
    db.tabulate(Some(kind), &QueryConfig::new(), &[stat]).iter().filter(|r| r.modifier.source_label.as_deref() == Some(label)).filter_map(|r| r.value.as_f64()).sum()
}

/// A `MinionModifier` LIST mod wrapping `inner`, with an optional minion `type`.
// @spec CAP-07#6.3, CAP-03#5
fn minion_modifier(inner: Mod, ty: Option<&str>) -> Mod {
    let mut fields = BTreeMap::new();
    if let Some(t) = ty {
        fields.insert("type".to_string(), Lit::Str(t.into()));
    }
    let mut m = Mod::flag("MinionModifier");
    m.kind = ModKind::List;
    m.value = ModValue::List(ListPayload::Wrapped { inner: Box::new(inner), fields });
    m
}

// @spec CAP-07#10.1, CAP-07#10.2, CAP-07#2, CAP-07#5, CAP-07#6.1, CAP-07#6.2, CAP-07#6.3, CAP-07#6.4, CAP-07#6.7, CAP-07#7, CAP-08#6.5, CAP-06#6.2
#[test]
fn moonlaif_minions_match_the_baseline_exactly() {
    let snap = json("fixtures/snapshots/moonlaif.phase2.oracle.json");
    let mut mismatches = Vec::new();
    let mut compared = 0;
    for (group, ty, kind) in GROUPS {
        let r = eval(group);
        let m = r.minion.as_ref().unwrap_or_else(|| panic!("group {group} has a main-skill minion"));
        assert_eq!((m.group, m.actor.template.id.as_str(), m.actor.kind), (group as usize, ty, kind));
        // The summoning skill's level is the oracle's (`+2 to Level of all Summon Spectre
        // Skills` reaches the spectre gems through their runtime name), and the minion level is
        // `minionLevelTable[skill level]`.
        let want_level = snap.pointer(&format!("/variants/saved/skills/groups/{}/active_skills/0/level", group - 1)).and_then(J::as_u64).expect("oracle skill level");
        let main = r.main_skill.as_ref().expect("main skill");
        assert_eq!(main.level as u64, want_level, "group {group} skill level");
        assert_eq!(m.actor.level, totem_level(&game().minion, main.level), "group {group} minion level");
        let want = &baseline()["minions"][ty];
        assert_eq!(want["MinionType"].as_str(), Some(ty));
        let mut row = Vec::new();
        for k in EXACT_KEYS.iter().chain(FLOAT_KEYS.iter()) {
            let w = want[*k].as_f64().unwrap_or_else(|| panic!("baseline {ty}.{k}"));
            compared += 1;
            let g = m.get(k);
            let ok = match g {
                Some(g) if FLOAT_KEYS.contains(k) => close(g, w),
                Some(g) => g == w,
                None => false,
            };
            if !ok {
                mismatches.push(format!("group {group} {ty}: {k}: got {g:?}, baseline {w}"));
            }
            row.push(format!("{k}={}", g.map_or("-".into(), |g| g.to_string())));
        }
        eprintln!("group {group:>2} {ty}: {}", row.join(" "));
        let errors: Vec<_> = r.diagnostics.iter().filter(|d| d.code.starts_with("minion.") && d.is_error()).collect();
        assert!(errors.is_empty(), "group {group}: {errors:?}");
    }
    assert_eq!(compared, 6 * (EXACT_KEYS.len() + FLOAT_KEYS.len()));
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

// @spec CAP-07#4.1, CAP-07#4.2, CAP-07#4.3, CAP-07#4.4, CAP-07#6.2, CAP-07#6.4, CAP-07#6.5, CAP-07#7
#[test]
fn moonlaif_actors_templates_weapons_and_derived_actors() {
    let eq = case().equipment();
    with_pass1(&eq, |env, set| {
        let (setups, main) = minion_setups(pack(), game(), catalog(), env, set, &mut Vec::new());
        assert_eq!(setups.len(), 6, "one actor per moonlaif minion group");
        assert_eq!(setups.iter().map(|s| s.group as u32).collect::<Vec<_>>(), GROUPS.map(|g| g.0));
        assert!(main.is_none() || setups[main.unwrap()].group == set.main().map_or(0, |s| s.group));
        for ((group, ty, kind), s) in GROUPS.iter().zip(&setups) {
            assert_eq!((s.actor.template.id.as_str(), s.actor.kind), (*ty, *kind), "group {group}");
            assert_eq!(s.spectre, *kind == MinionKind::Spectre, "group {group} spectre flag");
            assert!(!s.summon_beast && !s.disabled);
            // Infernal Legion (groups 4 and 8 only) is a separate derived actor.
            let il = s.actor.skill_list.iter().any(|x| x == "InfernalLegion");
            assert_eq!(il, *kind == MinionKind::Spectre, "group {group} IL skill");
            assert_eq!(s.derived.len(), usize::from(il));
            for d in &s.derived {
                assert_eq!((d.owner_group, d.skill_id.as_str(), d.count), (s.group, "InfernalLegion", 1.0));
                assert_eq!(d.id, format!("{} (Infernal Legion)", s.skill_display_name));
            }
            // Template weapon: `floor(base × (1 ∓ damageSpread))`, `1 / attackTime`.
            let t = &s.actor.template;
            let w = &s.actor.weapon;
            assert!(!w.from_player);
            assert_eq!(w.weapon_type, t.weapon_type1.clone().unwrap_or_else(|| "None".into()));
            assert_eq!((w.physical_min, w.physical_max), (libm::floor(s.actor.base.base_damage * (1.0 - t.damage_spread)), libm::floor(s.actor.base.base_damage * (1.0 + t.damage_spread))));
            assert_eq!(w.attack_rate, 1.0 / t.attack_time);
            // Pure template helper agrees with the actor's base stats.
            assert_eq!(template_base_stats(pack(), game(), *kind, ty, s.actor.level, env.enemy_level), Some(s.actor.base));
        }
        // Template decoding (Data/Minions.lua / Data/Spectres.lua values).
        let warriors = MinionTemplate::lookup(pack(), "RaisedSkeletonWarriors").expect("minion template");
        assert_eq!((warriors.life, warriors.energy_shield, warriors.weapon_type1.as_deref()), (0.88, None, Some("One Hand Sword")));
        let plague = MinionTemplate::lookup(pack(), GROUPS[2].1).expect("spectre template");
        assert_eq!((plague.life, plague.resists, plague.companion_resists), (2.0, [-30.0, 0.0, 0.0, 0.0], [-30.0, 0.0, 0.0, 0.0]));
        assert!(plague.spectre_reservation.is_some());
        // PlagueBringer at minion level 76: floor(monsterAllyLifeTable[76] 8924 × 2), armour
        // round(monsterArmourTable[76] 3829 × 1).
        let b = template_base_stats(pack(), game(), MinionKind::Spectre, GROUPS[2].1, 76.0, 85.0).expect("base stats");
        assert_eq!((b.life, b.armour, b.life_to_energy_shield), (17848.0, 3829.0, None));
        assert!(template_base_stats(pack(), game(), MinionKind::Minion, "NoSuchMinion", 10.0, 85.0).is_none());
    });
}

// @spec CAP-07#6.1, CAP-07#7, CAP-07#8, CAP-07#4.1
#[test]
fn level_rule_clamps_and_reports_an_exhausted_table() {
    let t = &game().minion;
    assert_eq!(t.level_table.len(), 40);
    assert_eq!((t.level_for_gem(1), t.level_for_gem(20), t.level_for_gem(40), t.level_for_gem(41), t.level_for_gem(0)), (Some(2.0), Some(40.0), Some(80.0), None, None));
    let base = LevelInputs { enemy_level: 83.0, character_level: 97.0, gem_level: 38, ..Default::default() };
    let lv = |i: &LevelInputs| resolve_level(t, i, "test");
    assert_eq!(lv(&base), (76.0, None));
    assert_eq!(lv(&LevelInputs { is_enemy_level: true, ..base }).0, 83.0);
    assert_eq!(lv(&LevelInputs { triggered_skill_level: Some(5), ..base }).0, 10.0);
    assert_eq!(lv(&LevelInputs { player_level_cap: Some(60.0), ..base }).0, 60.0);
    assert_eq!(lv(&LevelInputs { explicit: Some(250.0), ..base }).0, 100.0, "levels above 100 clamp");
    assert_eq!(lv(&LevelInputs { explicit: Some(-3.0), ..base }).0, 1.0, "levels below 1 clamp");
    let (level, d) = lv(&LevelInputs { gem_level: 41, ..base });
    let d = d.expect("diagnostic");
    assert_eq!((level, d.code.as_str(), d.severity), (1.0, "minion.level_table_exhausted", Severity::Warning));
    assert_eq!(totem_level(t, 41), 1.0);
    // Through the summoning skill: a level-41 Skeletal Warriors gem yields a level-1 actor and the
    // diagnostic reaches the evaluation's list.
    let eq = case().equipment();
    with_pass1(&eq, |env, set| {
        let i = summoner(set, 1);
        set.skills[i].level = 41;
        let s = setup_of(env, set, 1);
        assert_eq!(s.actor.level, 1.0);
        assert_eq!(s.actor.diagnostics.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(), ["minion.level_table_exhausted"]);
        let mut diags = Vec::new();
        let _ = minion_setups(pack(), game(), catalog(), env, set, &mut diags);
        assert_eq!(diags.iter().filter(|d| d.code == "minion.level_table_exhausted").count(), 1);
        // Minion skill level: the highest row whose levelRequirement ≤ minion level.
        for setup in [setup_of(env, set, 4), setup_of(env, set, 10)] {
            for id in &setup.actor.skill_list {
                let eff = catalog().effect(id).expect("minion skill effect");
                let l = minion_skill_level(eff, setup.actor.level);
                let req = |n: u32| eff.level(n).and_then(|r| r.get("levelRequirement")).unwrap_or(0.0);
                if eff.level_border() > 1 {
                    assert!(req(l) <= setup.actor.level, "{id} level {l}");
                    assert!(l == eff.level_border() || req(l + 1) > setup.actor.level, "{id} level {l}");
                } else {
                    assert_eq!(l, 1, "{id}: a single-row skill stays at level 1");
                }
            }
        }
    });
}

// @spec CAP-07#6.2, CAP-07#10.4
#[test]
fn hidden_damage_fixup_follows_the_table_formula() {
    let t = &game().minion;
    let fixup = game().misc.get("SpectreBeastDamageFixup").copied().expect("SpectreBeastDamageFixup");
    assert_eq!(fixup, 1.25);
    for level in [1.0, 40.0, 65.0, 74.0, 76.0, 80.0, 90.0] {
        let i = level as usize - 1;
        let want = libm::floor(t.ally_damage[i] / t.monster_damage[i] * fixup * 100.0 + 0.5) / 100.0 - 1.0;
        assert_eq!(hidden_damage_fixup(game(), level, true), want, "level {level}");
        assert_eq!(hidden_damage_fixup(game(), level, false), 0.0, "level {level}");
    }
    // Spectre base damage uses the monster damage table and carries the fixup; a skeleton does not.
    let plague = MinionTemplate::lookup(pack(), GROUPS[2].1).expect("spectre template");
    let b = base_stats(game(), MinionKind::Spectre, &plague, 76.0, 85.0);
    assert_eq!(b.hidden_damage_fixup, hidden_damage_fixup(game(), 76.0, true));
    assert!(b.hidden_damage_fixup > 0.0);
    let speed = if plague.base_damage_ignores_attack_speed { 1.0 } else { plague.attack_time };
    assert_eq!(b.base_damage, libm::floor(t.monster_damage[75]) * plague.damage * speed);
    let warriors = MinionTemplate::lookup(pack(), "RaisedSkeletonWarriors").expect("minion template");
    let w = base_stats(game(), MinionKind::Minion, &warriors, 64.0, 85.0);
    assert_eq!(w.hidden_damage_fixup, 0.0);
    let speed = if warriors.base_damage_ignores_attack_speed { 1.0 } else { warriors.attack_time };
    assert_eq!(w.base_damage, libm::floor(t.ally_damage[63]) * warriors.damage * speed);
}

// @spec CAP-07#6.4, CAP-07#8, CAP-07#5
#[test]
fn unknown_templates_yield_errors_and_no_actor() {
    let eq = case().equipment();
    with_pass1(&eq, |env, set| {
        for (group, code) in [(4, "minion.unknown_spectre"), (1, "minion.unknown_minion")] {
            let i = summoner(set, group);
            let saved = set.skills[i].minion.replace("Metadata/Monsters/NoSuchMonster".into());
            let err = build_minion_setup(pack(), game(), catalog(), env, &set.skills[i]).expect("a summoning skill").expect_err("unknown template");
            assert_eq!((err.code.as_str(), err.severity), (code, Severity::Error), "group {group}");
            let mut diags = Vec::new();
            let (setups, _) = minion_setups(pack(), game(), catalog(), env, set, &mut diags);
            assert_eq!(setups.len(), 5, "group {group} yields no actor");
            assert!(setups.iter().all(|s| s.group != group as usize));
            assert_eq!(diags.iter().filter(|d| d.code == code).count(), 1);
            set.skills[i].minion = saved;
        }
        // A non-summoning skill has no setup at all.
        let other = set.skills.iter().find(|s| s.minion.is_none()).expect("a non-minion skill");
        assert!(build_minion_setup(pack(), game(), catalog(), env, other).is_none());
    });
}

// @spec CAP-07#6.3, CAP-07#10.5, CAP-05#6.6
#[test]
fn talisman_iron_mass_and_minion_modifier_type_filter() {
    let eq = case().equipment();
    let mut talisman = eq.clone();
    talisman.talisman_mods = vec![{
        let mut m = Mod::num("Life", ModKind::Inc, 37.0);
        m.source_label = Some("Necromantic Talisman".into());
        m
    }];
    talisman.iron_mass_mods = vec![{
        let mut m = Mod::num("Armour", ModKind::Base, 999.0);
        m.source_label = Some("The Iron Mass".into());
        m
    }];
    let base = with_pass1(&eq, |env, set| (init_minion_mod_db(env, &setup_of(env, set, 1)), env.item("Amulet").is_some()));
    let tali = with_pass1(&talisman, |env, set| {
        assert!(env.item("Amulet").is_none(), "Necromantic Talisman removes the Amulet from the player's item list");
        init_minion_mod_db(env, &setup_of(env, set, 1))
    });
    assert!(base.1, "moonlaif wears an amulet");
    assert_eq!(sourced_sum(&base.0, ModKind::Inc, "Life", "Necromantic Talisman"), 0.0);
    assert_eq!(sourced_sum(&tali, ModKind::Inc, "Life", "Necromantic Talisman"), 37.0);
    // The Iron Mass reaches only `RaisedSkeleton`, never Skeletal Warriors.
    assert_eq!(sourced_sum(&tali, ModKind::Base, "Armour", "The Iron Mass"), 0.0);

    // `MinionModifier` payloads: untyped and matching-type payloads reach the minion, others not.
    with_pass1(&eq, |env, set| {
        let before = setup_of(env, set, 1).minion_modifiers.len();
        let i = summoner(set, 1);
        let db = &mut set.skills[i].skill_mod_db;
        db.add_mod(minion_modifier(Mod::num("Life", ModKind::Inc, 11.0), Some("RaisedSkeletonWarriors")));
        db.add_mod(minion_modifier(Mod::num("Life", ModKind::Inc, 13.0), Some("RaisedZombie")));
        db.add_mod(minion_modifier(Mod::num("Armour", ModKind::Inc, 7.0), None));
        let s = setup_of(env, set, 1);
        assert_eq!(s.minion_modifiers.len(), before + 2);
        let has = |name: &str, v: f64| s.minion_modifiers.iter().any(|m| m.name == name && m.kind == ModKind::Inc && m.value.as_f64() == Some(v));
        assert!(has("Life", 11.0) && has("Armour", 7.0) && !has("Life", 13.0));
        // The Cleric group is another minion type: the Warriors-typed payload is not on it.
        let cleric = setup_of(env, set, 3);
        assert!(!cleric.minion_modifiers.iter().any(|m| m.name == "Life" && m.value.as_f64() == Some(11.0)));
    });
    let wrap = |t: Option<&str>| match minion_modifier(Mod::num("Damage", ModKind::Inc, 5.0), t).value {
        v @ ModValue::List(_) => v,
        _ => unreachable!(),
    };
    assert_eq!(minion_modifier_payloads(vec![wrap(None), wrap(Some("A")), wrap(Some("B"))], "A").len(), 2);
}

// @spec CAP-07#6.2, CAP-07#6.4, CAP-07#4.2
#[test]
fn companions_use_the_companion_resist_columns() {
    // Data/Spectres.lua: fireResist 75, companionFireResist 50.
    let id = "Metadata/Monsters/LeagueAbyss/Lightless/Cocoon3Spectre";
    let t = MinionTemplate::lookup(pack(), id).expect("spectre template");
    assert_eq!((t.resists[0], t.companion_resists[0]), (75.0, 50.0));
    let eq = case().equipment();
    with_pass1(&eq, |env, set| {
        let mut s = setup_of(env, set, 4);
        s.actor.template = std::sync::Arc::new(t.clone());
        let res = |s: &MinionSetup| ["FireResist", "ColdResist", "LightningResist", "ChaosResist"].map(|r| init_minion_mod_db(env, s).sum(ModKind::Base, &QueryConfig::new(), &[r]));
        let spectre = res(&s);
        s.summon_beast = true;
        let companion = res(&s);
        for i in 0..4 {
            assert_eq!(companion[i] - spectre[i], t.companion_resists[i] - t.resists[i], "resist {i}");
        }
    });
}

// @spec CAP-07#10.6, CAP-08#10.8
#[test]
fn building_all_moonlaif_minion_actors_is_fast() {
    let slack = if cfg!(debug_assertions) { 20.0 } else { 1.0 };
    let eq = case().equipment();
    with_pass1(&eq, |env, set| {
        let skills: Vec<usize> = GROUPS.iter().map(|g| summoner(set, g.0)).collect();
        let build = || {
            skills
                .iter()
                .map(|&i| {
                    let s = build_minion_setup(pack(), game(), catalog(), env, &set.skills[i]).expect("summoner").expect("known");
                    let db = init_minion_mod_db(env, &s);
                    (s, db)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(build().len(), 6);
        let us = (0..200).map(|_| { let t = std::time::Instant::now(); std::hint::black_box(build()); t.elapsed().as_secs_f64() * 1e6 }).fold(f64::INFINITY, f64::min);
        eprintln!("building all 6 moonlaif minion actors (setup + initMinionModDB): {us:.1} us (budget {} us)", 300.0 * slack);
        assert!(us < 300.0 * slack, "minion actors {us:.1} us exceed {} us", 300.0 * slack);
    });
}

/// Minion offence keys compared against `minion.output` of the Phase 4 oracle (rel 1e-9).
const OFFENCE_KEYS: [&str; 9] = ["CombinedDPS", "TotalDPS", "TotalDotDPS", "Speed", "AverageHit", "CritChance", "CritMultiplier", "HitChance", "IgniteDPS"];

// @spec CAP-07#4.4, CAP-07#6.5, CAP-07#6.7, CAP-07#10.1, CAP-07#10.2
#[test]
fn moonlaif_minion_offence_and_infernal_legion_match_the_oracle() {
    let snap = json("fixtures/snapshots/moonlaif.phase4.oracle.json");
    let mut mismatches = Vec::new();
    for variant in ["saved", "mapping", "pinnacle", "uber"] {
        let v = &snap["variants"][variant];
        let mut build = pob2_calc::BuildOptions::default();
        if let Some(p) = v["variant"].get("preset").and_then(J::as_str) {
            let val = match p { "mapping" => "None", "pinnacle" => "Pinnacle", "uber" => "Uber", o => panic!("{o}") };
            build.overrides = build.overrides.set("enemyIsBoss", pob2_model::ConfigValue::String(val.into()));
        }
        for (group, ty, _) in GROUPS {
            let r = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &case().doc, &Phase2Options { build: build.clone(), main_socket_group: Some(group), main_active_skill: None });
            let m = r.minion.as_ref().expect("minion");
            let e = &v["evaluations"][group.to_string()];
            assert_eq!(m.main_skill_id.as_deref(), e["minion"]["main_skill_id"].as_str(), "{variant} group {group} main skill");
            for k in OFFENCE_KEYS {
                let want = e["minion"]["output"].get(k).and_then(J::as_f64);
                let got = m.get(k);
                let ok = match (got, want) { (Some(g), Some(w)) => close(g, w), (None, None) => true, _ => false };
                if !ok { mismatches.push(format!("{variant} group {group} {ty}: {k}: got {got:?}, oracle {want:?}")); }
            }
            // Infernal Legion: a derived actor only when it is not the minion's main skill; its
            // ignite never enters the minion's CombinedDPS.
            let actors = e["derived_actors"]["actors"].as_array().cloned().unwrap_or_default();
            assert_eq!(m.derived.len(), actors.len(), "{variant} group {group} derived actors");
            for (d, a) in m.derived.iter().zip(&actors) {
                assert_eq!(d.id, a["id"].as_str().unwrap_or_default());
                let want = a["IL_IgniteDPS"].as_f64().expect("IL_IgniteDPS");
                let got = d.outputs.get("IgniteDPS");
                if !got.is_some_and(|g| close(g, want)) { mismatches.push(format!("{variant} group {group}: IL IgniteDPS got {got:?}, oracle {want}")); }
                assert_eq!(d.outputs.get("TotalDPS"), Some(0.0));
                if variant == "saved" { assert!(snap["anchor"]["il_groups"][group.to_string()].as_f64().is_some_and(|a| close(a, want))); }
            }
            if variant == "saved" { assert_eq!(baseline()["minions"][ty]["MinionType"].as_str(), Some(ty)); }
        }
    }
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}

/// Infernal Legion derived-actor keys compared against the oracle: the crit fields PoB2's reused
/// `minion.output` carries over (`if not output.CritEffect`), the fire crit average built on
/// them and the ignite.
const IL_REUSE_KEYS: [&str; 6] = ["CritChance", "CritMultiplier", "CritEffect", "FireCritAverage", "IgniteDPS", "TotalDPS"];

// @spec CAP-07#4.4, CAP-08#6.3, CAP-07#10.1, CAP-07#10.2
#[test]
fn infernal_legion_on_spell_minions_reuses_the_minion_crit_output() {
    // P4-Red-2 unseen build u4_il_edge_cases: `calcFullDPS` runs the IL offence on the minion's
    // uncleared output. Spell minions (Frost Wraith, Skeletal Frost Mage) leave a top-level
    // `CritEffect`, so IL keeps their CritMultiplier/CritEffect (ignoring its own `CritMultiplier
    // BASE -50`); attack minions keep crit under MainHand, so IL computes its own (x1.5 / x1.65).
    let snap = json("fixtures/snapshots/il_spell_minion.oracle.json");
    let rel = snap["input"]["path"].as_str().expect("input path");
    let text = String::from_utf8(bytes(rel)).expect("utf8");
    let doc = pob2_model::import(&text, Some(pack()), &pob2_model::ImportOptions::default()).expect("u4 imports");
    let mut mismatches = Vec::new();
    let mut reused = 0;
    for variant in snap["variant_order"].as_array().expect("variant order").iter().filter_map(J::as_str) {
        let v = &snap["variants"][variant];
        let mut build = variant_options(&v["variant"]);
        if let Some(p) = v["variant"].get("preset").and_then(J::as_str) {
            let val = match p { "mapping" => "None", "pinnacle" => "Pinnacle", "uber" => "Uber", o => panic!("{o}") };
            build.overrides = build.overrides.set("enemyIsBoss", pob2_model::ConfigValue::String(val.into()));
        }
        for (g, e) in v["evaluations"].as_object().expect("evaluations") {
            let group: u32 = g.parse().expect("group");
            let r = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &Phase2Options { build: build.clone(), main_socket_group: Some(group), main_active_skill: None });
            let m = r.minion.as_ref().expect("minion");
            assert_eq!(m.main_skill_id.as_deref(), e["main_skill_id"].as_str(), "{variant} group {group} main skill");
            let actors = e["actors"].as_array().expect("actors");
            assert_eq!(m.derived.len(), actors.len(), "{variant} group {group} derived actors");
            for (d, a) in m.derived.iter().zip(actors) {
                assert_eq!(d.id, a["id"].as_str().unwrap_or_default());
                if a["named"]["CritEffect"].as_f64().is_some_and(|c| c != 1.0) {
                    reused += 1;
                }
                for k in IL_REUSE_KEYS {
                    let want = a["named"].get(k).and_then(J::as_f64);
                    let got = d.outputs.get(k);
                    let ok = match (got, want) { (Some(g), Some(w)) => close(g, w), (None, None) => true, _ => false };
                    if !ok { mismatches.push(format!("{variant} group {group} {}: {k}: got {got:?}, oracle {want:?}", d.id)); }
                }
            }
        }
    }
    // Both spell minions in all five variants exercise the reused-crit path.
    assert_eq!(reused, 10, "spell-minion IL actors with a carried-over CritEffect");
    assert!(mismatches.is_empty(), "{} mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
}
