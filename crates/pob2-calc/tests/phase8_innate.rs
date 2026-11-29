//! Phase 8 innate item skills (CAP-06 §8, CAP-02 §6.2): a socket group bound to an item's granted
//! skill keeps the player's supports across `replace_item` swaps of the item in its slot.
//!
//! On moonlaif (Rattling Sceptre → innate Skeletal Warriors, 4 supports in group 1):
//! 1. same-skill swap (another Rattling Sceptre): skill and supports unchanged, no rebind notice;
//! 2. different-skill swap (a staff): the group re-binds to the staff's skill, supports are kept
//!    (ineligible ones are reported, never dropped from the BuildDoc);
//! 3. swap to an item with no innate skill: the group is disabled for the evaluation only.
mod common;
use common::*;
use pob2_calc::model::{itemtext, BuildDoc};
use pob2_calc::skills::*;
use pob2_calc::{evaluate_env, PerformOptions, SkillCatalog};
use std::sync::OnceLock;

/// Clipboard text of plain bases with their innate-skill implicit (as PoB / the game copy them).
const SCEPTRE: &str = "Rarity: NORMAL\nRattling Sceptre\nImplicits: 1\nGrants Skill: Level 19 Skeletal Warrior Minion";
const STAFF: &str = "Rarity: NORMAL\nAshen Staff\nImplicits: 1\nGrants Skill: Level 19 Firebolt";
const CLUB: &str = "Rarity: NORMAL\nWooden Club";

// @spec CAP-06#4.1
fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("catalog"))
}

/// Put `raw` item text into `slot` of the active item set (what `Edit::ReplaceItem` does).
// @spec CAP-06#8
fn swap(doc: &mut BuildDoc, slot: &str, raw: &str) {
    let id = doc.items.keys().next_back().copied().unwrap_or(0) + 1;
    doc.items.insert(id, itemtext::parse(id, raw));
    let si = doc.item_sets.iter().position(|s| s.id == doc.selection.active_item_set).unwrap_or(0);
    doc.item_sets[si].slots.iter_mut().find(|s| s.name == slot).expect("slot").item_id = id;
}

/// (group-1 active effect ids, applied supports, applied + rejected + superseded supports, codes).
// @spec CAP-06#8
fn group1(case: &Case) -> (Vec<String>, usize, usize, Vec<String>) {
    let eq = case.equipment();
    let env = evaluate_env(game(), &case.doc, &case.tree, &case.config, &eq, &PerformOptions::default());
    let cx = SkillContext { catalog: catalog(), game: game() };
    let ss = resolve_skills(&cx, &case.doc, &eq, &env.player, &SkillOptions::default());
    let g = ss.group(1);
    let ids = g.iter().map(|s| s.effect.id.clone()).collect();
    let kept = g.first().map_or(0, |s| s.supports.len());
    let all = g.first().map_or(0, |s| s.supports.len() + s.rejected.len() + s.superseded.len());
    let codes = ss.diagnostics.iter().map(|d| d.code.clone()).collect();
    (ids, kept, all, codes)
}

// @spec CAP-06#8, CAP-02#6.2
#[test]
fn moonlaif_innate_group_is_bound_to_weapon_1() {
    let case = moonlaif();
    assert_eq!(case.doc.groups()[0].innate_slot.as_deref(), Some("Weapon 1"));
    assert!(case.doc.groups()[1..].iter().all(|g| g.innate_slot.is_none()), "only the sceptre group is innate");
    let (ids, kept, all, codes) = group1(&case);
    assert_eq!(ids, ["SummonSkeletalWarriorsPlayer"]);
    assert_eq!((kept, all), (4, 4), "the four socketed supports apply");
    assert!(!codes.iter().any(|c| c.starts_with("skill.innate_")), "no innate notices on the imported build: {codes:?}");
}

// @spec CAP-06#8, CAP-09#4
#[test]
fn same_skill_swap_preserves_supports() {
    let mut case = moonlaif();
    let (base_ids, base_kept, _, _) = group1(&case);
    swap(&mut case.doc, "Weapon 1", SCEPTRE);
    let (ids, kept, all, codes) = group1(&case);
    assert_eq!(ids, base_ids, "another Rattling Sceptre still grants Skeletal Warriors");
    assert_eq!((kept, all), (base_kept, 4), "socketed supports preserved");
    assert!(!codes.iter().any(|c| c.starts_with("skill.innate_")), "{codes:?}");
}

// @spec CAP-06#8, CAP-06#6.3, CAP-09#4
#[test]
fn different_skill_swap_rebinds_and_keeps_supports() {
    let mut case = moonlaif();
    swap(&mut case.doc, "Weapon 1", STAFF);
    let eq = case.equipment();
    let granted: Vec<&str> = eq.granted_skills.iter().filter(|(s, _)| s == "Weapon 1").map(|(_, g)| g.skill_id.as_str()).collect();
    assert_eq!(granted.len(), 1, "Ashen Staff grants one innate skill: {granted:?}");
    let (ids, kept, all, codes) = group1(&case);
    assert_eq!(ids, [granted[0]], "group 1 re-bound to the staff's skill");
    assert!(kept < 4, "minion supports cannot support the staff's spell: {kept} applied");
    assert!(codes.iter().any(|c| c == "skill.support_ineligible"), "incompatible supports reported: {codes:?}");
    assert_eq!(all, 4, "all four supports stay on the group (applied or reported ineligible)");
    assert!(codes.iter().any(|c| c == "skill.innate_rebound"), "{codes:?}");
    assert_eq!(case.doc.groups()[0].gems.len(), 5, "the BuildDoc group is untouched");
}

// @spec CAP-06#8, CAP-09#4
#[test]
fn no_innate_swap_disables_group_and_keeps_supports() {
    let mut case = moonlaif();
    swap(&mut case.doc, "Weapon 1", CLUB);
    assert!(!case.equipment().granted_skills.iter().any(|(s, _)| s == "Weapon 1"), "a club grants no skill");
    let (ids, _, _, codes) = group1(&case);
    assert!(ids.is_empty(), "group 1 is disabled: {ids:?}");
    assert!(codes.iter().any(|c| c == "skill.innate_unbound"), "{codes:?}");
    assert_eq!(case.doc.groups()[0].gems.len(), 5, "supports remain in the BuildDoc for undo / swap back");
    // Swapping a sceptre back re-enables the group with its supports.
    swap(&mut case.doc, "Weapon 1", SCEPTRE);
    let (ids, kept, _, _) = group1(&case);
    assert_eq!((ids.len(), kept), (1, 4));
}
