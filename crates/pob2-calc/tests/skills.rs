//! CAP-06 integration tests on the real Data Pack and moonlaif (pack-derived expectations).
mod common;
use common::*;
use pob2_calc::skills::*;
use pob2_calc::{evaluate_env, PerformOptions, SkillCatalog};
use std::sync::OnceLock;

fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("catalog"))
}

#[test]
fn moonlaif_skill_set() {
    let t = std::time::Instant::now();
    let _ = catalog();
    eprintln!("catalog {:?}", t.elapsed());
    let case = moonlaif();
    let eq = case.equipment();
    eprintln!("granted {:?}", eq.granted_skills);
    let env = evaluate_env(game(), &case.doc, &case.tree, &case.config, &eq, &PerformOptions::default());
    let cx = SkillContext { catalog: catalog(), game: game() };
    let t = std::time::Instant::now();
    let ss = resolve_skills(&cx, &case.doc, &eq, &env.player, &SkillOptions::default());
    eprintln!("resolve {:?}", t.elapsed());
    for s in &ss.skills {
        eprintln!("G{} #{} {} [{}] lvl {}/{} q{} set{} ws{:?}/{} env{} slot {:?} item {} minion {:?} flags {:?}", s.group, s.gem_index, s.effect.id, s.display_name, s.authored_level, s.level, s.quality, s.stat_set_index, s.binding, s.using_set, s.in_env_set, s.slot, s.from_item, s.minion, s.skill_flags);
        eprintln!("   supports {:?}", s.supports.iter().map(|x| format!("{}@{}q{}", x.effect_id, x.level, x.quality)).collect::<Vec<_>>());
        eprintln!("   superseded {:?} rejected {:?}", s.superseded.iter().map(|x| x.effect_id.clone()).collect::<Vec<_>>(), s.rejected.iter().map(|(x, r)| format!("{}:{}", x.effect_id, r.code())).collect::<Vec<_>>());
        eprintln!("   cast {:?} crit {:?} cd {:?} dur {:?} costs {:?} res {:?} hooks {:?} trusted {}", s.cast_time, s.crit_chance, s.cooldown, s.duration, s.costs, s.reservation, s.hooks, s.trusted);
    }
    eprintln!("main {:?} group_count {} other {:?}", ss.main().map(|s| &s.effect.id), ss.group_count, ss.other_set_groups);
    for d in &ss.diagnostics { if d.code != "skill.unmapped_stat" && d.code != "skill.support_ineligible" { eprintln!("{:?} {} {} {}", d.severity, d.code, d.subject, d.message); } }
    // One active skill per gem group (group 9 yields Blasphemy + Temporal Chains).
    for g in 1..=10 {
        assert!(!ss.group(g).is_empty(), "group {g} has an active skill");
    }
    assert_eq!(ss.group(9).len(), 2);
    // Group 1: item-granted Skeletal Warrior bound to the sceptre's weapon set.
    let sw = ss.group(1)[0];
    assert!(sw.from_item && sw.binding == WeaponSetBinding::Set1 && sw.slot.as_deref() == Some("Weapon 1"));
    // Group 5: Frost Bomb with its five supports applied, level-row data from the pack.
    let fb = ss.group(5)[0];
    assert_eq!(fb.effect.id, "FrostBombPlayer");
    assert_eq!(fb.supports.len(), 5);
    assert_eq!((fb.cast_time, fb.crit_chance, fb.cooldown), (Some(0.8), Some(13.0), Some(6.0)));
    assert!(fb.cost("Mana").is_some_and(|c| c.base > 0.0 && c.total >= c.final_base));
    // Group 9: Blasphemy supports the curse, not the aura itself.
    assert!(ss.group(9)[1].support_ids().contains(&"SupportBlasphemyPlayer"));
    assert!(ss.group(9)[0].rejected.iter().any(|(s, r)| s.effect_id == "SupportBlasphemyPlayer" && *r == IneligibleReason::RequiredTypeMissing));
    // Dark Consequences' hook (Doedre's Undoing, group 2) is native: no unsupported-hook record
    // for it. The one error is Overcharge (group 7), which 1.0 renamed to Overamplification.
    assert!(ss.diagnostics_with("skill.unsupported_hook").iter().all(|d| d.data.as_ref().and_then(|v| v["hook"].as_str()) != Some(pob2_calc::hooks::DARK_CONSEQUENCES_HOOK)));
    let errors: Vec<_> = ss.diagnostics.iter().filter(|d| d.is_error()).map(|d| (d.code.as_str(), d.subject.as_str())).collect();
    assert_eq!(errors, [("skill.unknown_gem", "Overcharge")]);
}
