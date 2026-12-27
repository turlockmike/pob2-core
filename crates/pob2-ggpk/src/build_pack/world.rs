//! Monsters (spectres & minions), constants (`misc_data`, `costs`), quest rewards, config, world, and hooks.

use crate::csd::CsdDatabase;
use crate::datc64::{Dat64Table, GrantedEffectRow};
use crate::diff::strip_ggg_markup;
use crate::semantics::{merge_spectre_skills, SemanticBundle};

/// Largest Spirit discount of a Spectre. Source: the 1.0.0 patch notes ("up to 35% less" for
/// monsters with lower life and damage).
const SPECTRE_SPIRIT_MAX_DISCOUNT: f64 = 0.35;
/// ESTIMATE: life and damage multiplier (geometric mean) up to which a Spectre gets the whole
/// discount, and from which it gets none. Neither the patch notes nor the client tables say how the
/// discount falls off; low confidence. The engine reports `skill.spectre_spirit_estimate`.
const SPECTRE_SPIRIT_DISCOUNT_RANGE: (f64, f64) = (1.0, 2.0);

/// Share of the undiscounted Spirit reservation that a Spectre costs in 1.0.
fn spectre_spirit_scale(life_mult: f64, damage_mult: f64) -> f64 {
    let power = (life_mult.max(0.0) * damage_mult.max(0.0)).sqrt();
    let (full, none) = SPECTRE_SPIRIT_DISCOUNT_RANGE;
    let t = ((power - full) / (none - full)).clamp(0.0, 1.0);
    1.0 - SPECTRE_SPIRIT_MAX_DISCOUNT + SPECTRE_SPIRIT_MAX_DISCOUNT * t
}
use crate::slice1::Slice1Data;
use crate::slice5::{QuestStaticRewardEntry, Slice5Report};
use crate::templates::GggTemplate;
use pob2_data::model::*;
use pob2_data::{Interner, Sym, Value};
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Convert live `QuestStaticRewards` rows into `ConfigSection::quest_rewards` + generated
/// `ConfigOption` entries compatible with `pob2_calc::config::ConfigSchema` & `TreeGraph`.
fn build_quest_rewards_and_options(
    qsr: &[QuestStaticRewardEntry],
    csd_general: &CsdDatabase,
    i: &mut Interner,
) -> (Value, Vec<ConfigOption>) {
    let mut by_flag: HashMap<&str, &crate::slice5::QuestStaticRewardEntry> = HashMap::new();
    for row in qsr {
        if !row.quest_flag_id.is_empty() {
            by_flag.insert(row.quest_flag_id.as_str(), row);
        }
    }
    let render_flag = |flag: &str| -> String {
        let Some(row) = by_flag.get(flag) else {
            return String::new();
        };
        let mut smap = BTreeMap::new();
        for (sid, val) in &row.stats {
            if sid == "number_of_broken_faces" {
                continue;
            }
            smap.insert(sid.clone(), (i64::from(*val), i64::from(*val)));
        }
        csd_general.describe_stats(&smap).join("\n\t")
    };

    let mut entries: Vec<J> = Vec::new();
    let push_stat = |entries: &mut Vec<J>, act: i32, desc: &str, area: &str, info: &str, flag: &str| {
        let stat = render_flag(flag);
        if !stat.is_empty() {
            entries.push(json!({
                "Act": act,
                "Description": desc,
                "Area": area,
                "Info": info,
                "Stat": stat,
                "useConfig": true,
            }));
        }
    };
    let push_opts = |entries: &mut Vec<J>, act: i32, desc: &str, area: &str, info: &str, flags: &[&str]| {
        let opts: Vec<String> = flags
            .iter()
            .map(|f| render_flag(f))
            .filter(|s| !s.is_empty())
            .collect();
        if !opts.is_empty() {
            entries.push(json!({
                "Act": act,
                "Description": desc,
                "Area": area,
                "Info": info,
                "Options": opts,
                "useConfig": true,
            }));
        }
    };

    // Campaign static & choice rewards directly rendered from `QuestStaticRewards.datc64` via `.csd`
    push_stat(&mut entries, 1, "Act 1", "Clearfell", "Beira", "CroneDropUsed");
    push_stat(&mut entries, 1, "Act 1", "Freythorn", "King In The Mists", "SpiritDraught1Used");
    push_stat(&mut entries, 1, "Act 1", "Ogham Manor", "Candlemass", "ManorGargoyleUsed");
    push_opts(
        &mut entries,
        2,
        "Act 2",
        "Valley of the Titans",
        "Medallion",
        &["MedallionSerpentActive", "MedallionHyenaActive"],
    );
    push_stat(&mut entries, 2, "Act 2", "Spires of Deshar", "Sisters of Garukhan Shrine", "KinarhaShrineActivated");
    push_stat(&mut entries, 3, "Act 3", "Azak Bog", "Ignagduk", "SpiritDraught2Used");
    push_opts(
        &mut entries,
        3,
        "Act 3",
        "Venom Crypts",
        "Venom Draught",
        &["SnakeLadyPotionUsed1", "SnakeLadyPotionUsed2", "SnakeLadyPotionUsed3"],
    );
    push_stat(&mut entries, 3, "Act 3", "Jiquani's Machinarium", "Blackjaw", "SoulCoreConsumableUsed");
    push_stat(&mut entries, 4, "Act 4", "Eye of Hinekora", "Silent Hall", "NavaliCorpseActivated");
    push_opts(
        &mut entries,
        4,
        "Act 4",
        "Eye of Hinekora",
        "Tribal Medicine",
        &["Act4KaomTotemUsed", "Act4RakiataTotemUsed"],
    );
    push_opts(&mut entries, 4, "Act 4", "Halls Of The Dead", "Tawhoa's Test", &["Tattoo1Used", "Tattoo1_2Used"]);
    push_opts(&mut entries, 4, "Act 4", "Halls Of The Dead", "Tasalio's Test", &["Tattoo2Used", "Tattoo2_2Used"]);
    push_opts(&mut entries, 4, "Act 4", "Halls Of The Dead", "Ngamahu's Test", &["Tattoo3Used", "Tattoo3_2Used"]);
    push_opts(
        &mut entries,
        4,
        "Act 4",
        "Abandoned Prison",
        "Goddess of Justice",
        &["JusticeScaleActive1", "JusticeScaleActive2"],
    );
    push_stat(&mut entries, 5, "Interlude 2", "Khari Crossing", "Molten Shrine", "InterludeP2_1TitansHeadUsed");
    push_opts(
        &mut entries,
        5,
        "Interlude 2",
        "Qimah",
        "Seven Pillars",
        &[
            "InterludeP2Sekhemas_01",
            "InterludeP2Sekhemas_02",
            "InterludeP2Sekhemas_03",
            "InterludeP2Sekhemas_04",
            "InterludeP2Sekhemas_05",
            "InterludeP2Sekhemas_06",
            "InterludeP2Sekhemas_07",
        ],
    );
    push_stat(&mut entries, 5, "Interlude 3", "Kriar Village", "Lythara", "GemcrustSkullUsed");

    // Campaign +2 Weapon Set Skill Point books (drives `TreeGraph::quest_points` = 24)
    let mut point_idx = 0usize;
    for row in qsr {
        let f = row.quest_flag_id.as_str();
        if row.weapon_passives == 2
            && row.weapon_set_points == 2
            && !f.contains("Test")
            && !f.starts_with("OLD_")
        {
            point_idx += 1;
            entries.push(json!({
                "Act": row.act.max(1),
                "Description": format!("QuestPoints{point_idx}"),
                "Area": if row.quest_name.is_empty() { f } else { &row.quest_name },
                "Info": f,
                "Stat": "+2 Weapon Set Passive Skill Points",
                "questPoints": 2,
                "useConfig": false,
            }));
        }
    }

    // Synthesize generated `ConfigOption` entries for every `useConfig: true` quest reward
    let mut options: Vec<ConfigOption> = Vec::new();
    let sec_sym = i.intern("Quest Rewards");
    let check_sym = i.intern("check");
    let list_sym = i.intern("list");
    for (idx, e) in entries.iter().enumerate() {
        if e.get("useConfig").and_then(J::as_bool) != Some(true) {
            continue;
        }
        let desc = e.get("Description").and_then(J::as_str).unwrap_or("");
        let area = e.get("Area").and_then(J::as_str).unwrap_or("");
        let info = e.get("Info").and_then(J::as_str).unwrap_or("");
        let var = format!("quest{desc}{area}{info}");
        let label = format!("{desc}: {area} ({info})");
        let (kind, extra) = if let Some(opts) = e.get("Options").and_then(J::as_array) {
            let mut list_vals = vec![json!({"val": "None", "label": "None"})];
            for o in opts {
                if let Some(s) = o.as_str() {
                    list_vals.push(json!({"val": s, "label": s}));
                }
            }
            (list_sym, Value::from_json(&json!({ "list": list_vals, "defaultIndex": 1 }), i))
        } else {
            (check_sym, Value::from_json(&json!({ "defaultState": true }), i))
        };
        options.push(ConfigOption {
            index: idx as u32,
            var: Some(i.intern(&var)),
            label: Some(i.intern(&label)),
            kind: Some(kind),
            section: Some(sec_sym),
            generated: true,
            apply_hook: None,
            extra,
        });
    }

    (Value::from_json(&J::Array(entries), i), options)
}

pub(super) fn build_monsters_section(
    game_version: &str,
    tables: &HashMap<String, Dat64Table>,
    ge_rows: &[GrantedEffectRow],
    semantics: Option<&SemanticBundle>,
    i: &mut Interner,
) -> MonstersSection {
    let is_1_0 = game_version.starts_with("1.");
    let mv_tbl = &tables["MonsterVarieties"];
    let mt_tbl = &tables["MonsterTypes"];
    let mr_tbl = &tables["MonsterResistances"];
    let allow_set: Option<BTreeSet<&str>> = semantics
        .filter(|sem| !sem.spectre_allowlist.is_empty())
        .map(|sem| sem.spectre_allowlist.iter().map(String::as_str).collect());
    let mut spectres: Vec<Monster> = Vec::new();
    for r in 0..mv_tbl.row_count {
        let mid = mv_tbl.get_str(r, "Id");
        let name = strip_ggg_markup(&mv_tbl.get_str(r, "Name"));
        if mid.is_empty() || name.is_empty() || mv_tbl.get_bool(r, "NotSpectre") {
            continue;
        }
        if let Some(allow) = &allow_set {
            if !allow.contains(mid.as_str()) {
                continue;
            }
        }
        let base_skills: Vec<String> = mv_tbl
            .get_key_list(r, "GrantedEffects")
            .into_iter()
            .filter_map(|ger| ge_rows.get(ger))
            .map(|ge| ge.id.clone())
            .collect();
        let life_mult = f64::from(mv_tbl.get_i32(r, "LifeMultiplier")) / 100.0;
        let damage_mult = f64::from(mv_tbl.get_i32(r, "DamageMultiplier")) / 100.0;
        let exp_mult = mv_tbl.get_i32(r, "ExperienceMultiplier");
        let (spectre_res, companion_res) = if exp_mult > 0 {
            let ef = f64::from(exp_mult) / 100.0;
            let base_spec = ef.powf(0.75) * 50.0;
            let spec_cost = if is_1_0 {
                (base_spec * spectre_spirit_scale(life_mult, damage_mult)).floor()
            } else {
                base_spec.floor()
            };
            (
                Some(spec_cost),
                // Whole hundredths times 30: one decimal place, without the binary64 tail.
                Some(((ef.sqrt() * 100.0).floor() * 3.0).round() / 10.0),
            )
        } else {
            (None, None)
        };
        let mut stats_obj = Map::new();
        stats_obj.insert(
            "attackTime".into(),
            json!(f64::from(mv_tbl.get_i32(r, "AttackDuration")) / 1000.0),
        );
        stats_obj.insert(
            "attackRange".into(),
            json!(mv_tbl.get_i32(r, "MaximumAttackRange")),
        );
        let crit_pct = (f64::from(mv_tbl.get_f32(r, "AttackCrit")) * 10000.0).round() / 100.0;
        stats_obj.insert("critChance".into(), json!(crit_pct));
        stats_obj.insert(
            "baseMovementSpeed".into(),
            json!(mv_tbl.get_i32(r, "MovementSpeed")),
        );
        if let Some(mt_r) = mv_tbl.get_key(r, "Type").filter(|&tr| tr < mt_tbl.row_count) {
            if mt_tbl.get_bool(mt_r, "BaseDamageIgnoresAttackSpeed") {
                stats_obj.insert("baseDamageIgnoresAttackSpeed".into(), json!(true));
            }
            let es = mt_tbl.get_i32(mt_r, "EnergyShield");
            if es != 0 {
                stats_obj.insert("energyShield".into(), json!(f64::from(es) / 100.0));
            }
            let arm = mt_tbl.get_i32(mt_r, "Armour");
            if arm != 0 {
                stats_obj.insert("armour".into(), json!(f64::from(arm) / 100.0));
            }
            let eva = mt_tbl.get_i32(mt_r, "Evasion");
            if eva != 0 {
                stats_obj.insert("evasion".into(), json!(f64::from(eva) / 100.0));
            }
            stats_obj.insert(
                "damageSpread".into(),
                json!(f64::from(mt_tbl.get_i32(mt_r, "DamageSpread")) / 100.0),
            );
            if let Some(&mr_r) = mt_tbl
                .get_key_list(mt_r, "Resistances")
                .first()
                .filter(|&&rr| rr < mr_tbl.row_count)
            {
                let first_i = |col: &str| mr_tbl.get_i32_list(mr_r, col).first().copied().unwrap_or(0);
                stats_obj.insert("fireResist".into(), json!(first_i("NormalFire")));
                stats_obj.insert("coldResist".into(), json!(first_i("NormalCold")));
                stats_obj.insert("lightningResist".into(), json!(first_i("NormalLightning")));
                stats_obj.insert("chaosResist".into(), json!(first_i("NormalChaos")));
                stats_obj.insert("companionFireResist".into(), json!(first_i("RareFire")));
                stats_obj.insert("companionColdResist".into(), json!(first_i("RareCold")));
                stats_obj.insert(
                    "companionLightningResist".into(),
                    json!(first_i("RareLightning")),
                );
                stats_obj.insert("companionChaosResist".into(), json!(first_i("RareChaos")));
            }
        }
        let mut monster_category = None;
        let mut monster_tags: Vec<Sym> = Vec::new();
        let mut final_skills = base_skills;
        if let Some(ov) = semantics.and_then(|sem| sem.spectre_overlays.get(&mid)) {
            monster_category = ov.monster_category.as_deref().map(|s| i.intern(s));
            monster_tags = ov.monster_tags.iter().map(|s| i.intern(s)).collect();
            final_skills = merge_spectre_skills(final_skills, &ov.extra_skills);
            if let Some(w1) = &ov.weapon_type1 {
                stats_obj.insert("weaponType1".into(), json!(w1));
            }
            if let Some(w2) = &ov.weapon_type2 {
                stats_obj.insert("weaponType2".into(), json!(w2));
            }
            if let Some(df) = ov.damage_fixup {
                stats_obj.insert("damageFixup".into(), json!(df));
            }
            if !ov.mod_list.is_empty() {
                stats_obj.insert("modList".into(), J::Array(ov.mod_list.clone()));
            }
        }
        let skill_list: Vec<Sym> = final_skills.iter().map(|s| i.intern(s)).collect();
        spectres.push(Monster {
            id: i.intern(&mid),
            kind: MonsterKind::Spectre,
            name: i.intern(&name),
            life: f64::from(mv_tbl.get_i32(r, "LifeMultiplier")) / 100.0,
            damage: f64::from(mv_tbl.get_i32(r, "DamageMultiplier")) / 100.0,
            spectre_reservation: spectre_res,
            companion_reservation: companion_res,
            monster_category,
            monster_tags,
            skill_list,
            stats: Value::from_json(&J::Object(stats_obj), i),
        });
    }
    spectres.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
    spectres.dedup_by(|a, b| a.id == b.id);

    let mut minions: Vec<Monster> = semantics
        .map(|sem| {
            sem.minions
                .iter()
                .map(|m| Monster {
                    id: i.intern(&m.id),
                    kind: MonsterKind::Minion,
                    name: i.intern(&m.name),
                    life: m.life,
                    damage: m.damage,
                    spectre_reservation: m.spectre_reservation,
                    companion_reservation: m.companion_reservation,
                    monster_category: m.monster_category.as_deref().map(|s| i.intern(s)),
                    monster_tags: m.monster_tags.iter().map(|s| i.intern(s)).collect(),
                    skill_list: m.skill_list.iter().map(|s| i.intern(s)).collect(),
                    stats: Value::from_json(&m.stats, i),
                })
                .collect()
        })
        .unwrap_or_default();
    minions.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
    MonstersSection { minions, spectres }
}

/// Constants derived from client tables outside the decoded slices.
pub(super) struct ClientMisc {
    /// Change to the Critical Damage Bonus per re-roll of an inevitable critical hit.
    pub inevitable_crit_bonus_per_reroll: f64,
    /// Life multiplier by skill totem.
    pub totem_life_mult: std::collections::BTreeMap<String, f64>,
    /// Wildwood Empowerment lines by lower-case charm name.
    pub charm_empowerments: std::collections::BTreeMap<String, Vec<String>>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_constants_config_world_hooks(
    s1: &Slice1Data,
    s5: &Slice5Report,
    char_ot: &GggTemplate,
    mon_ot: &GggTemplate,
    csd_general: &CsdDatabase,
    costs_json_arr: Vec<J>,
    semantics: Option<&SemanticBundle>,
    client: ClientMisc,
    i: &mut Interner,
) -> (Value, ConfigSection, WorldSection, HooksSection) {
    let dms = &s1.default_monster_stats;
    let char_consts = char_ot.numeric_constants(&["Stats", "Pathfinding"]);
    let mon_consts = mon_ot.numeric_constants(&["Stats"]);
    let mut constants_map = Map::new();
    constants_map.insert("costs".into(), J::Array(costs_json_arr));
    if let Some(sem) = semantics {
        if !sem.data_lua.is_null() {
            constants_map.insert("data_lua".into(), sem.data_lua.clone());
        }
    }
    constants_map.insert(
        "misc_data".into(),
        json!({
            "gameConstants": s1.game_constants,
            "characterConstants": char_consts,
            "monsterConstants": mon_consts,
            "monsterLifeTable": dms.iter().map(|r| r.monster_life).collect::<Vec<_>>(),
            "monsterDamageTable": dms.iter().map(|r| r.damage).collect::<Vec<_>>(),
            "monsterArmourTable": dms.iter().map(|r| r.armour).collect::<Vec<_>>(),
            "monsterEvasionTable": dms.iter().map(|r| r.evasion).collect::<Vec<_>>(),
            "monsterAccuracyTable": dms.iter().map(|r| r.accuracy).collect::<Vec<_>>(),
            "monsterAilmentThresholdTable": dms.iter().map(|r| r.ailment_threshold).collect::<Vec<_>>(),
            "monsterPoiseThresholdTable": dms.iter().map(|r| r.poise_threshold).collect::<Vec<_>>(),
            "monsterAllyLifeTable": dms.iter().map(|r| r.minion_life).collect::<Vec<_>>(),
            "monsterAllyDamageTable": dms.iter().map(|r| r.minion_damage).collect::<Vec<_>>(),
            "minionLevelTable": s1.minion_gem_level_scaling.values().copied().collect::<Vec<_>>(),
            "playerMinionIntrinsicStats": s1.player_minion_intrinsic_stats,
            "mapLevelLifeMult": s1.map_level_life_mult,
            "mapLevelBossLifeMult": s1.map_level_boss_life_mult,
            "mapLevelBossAilmentMult": s1.map_level_boss_ailment_mult,
            "resistancePenaltyPerAreaLevel": s1.resistance_penalty_per_area_level,
            "totemLifeMult": client.totem_life_mult,
            "inevitableCritDamageBonusPerReroll": client.inevitable_crit_bonus_per_reroll,
            "charmEmpowerments": client.charm_empowerments,
            "effectivenessCostConstants": s1.effectiveness_cost_constants,
        }),
    );
    let constants = Value::from_json(&J::Object(constants_map), i);
    let (quest_rewards, mut quest_options) =
        build_quest_rewards_and_options(&s5.quest_static_rewards, csd_general, i);
    let mut all_config_options: Vec<ConfigOption> = semantics
        .map(|sem| {
            sem.config_options
                .iter()
                .map(|o| ConfigOption {
                    index: o.index,
                    var: o.var.as_deref().map(|s| i.intern(s)),
                    label: o.label.as_deref().map(|s| i.intern(s)),
                    kind: o.kind.as_deref().map(|s| i.intern(s)),
                    section: o.section.as_deref().map(|s| i.intern(s)),
                    generated: false,
                    apply_hook: o.apply_hook.as_deref().map(|s| i.intern(s)),
                    extra: Value::from_json(&o.extra, i),
                })
                .collect()
        })
        .unwrap_or_default();
    let base_idx = all_config_options.len() as u32;
    for (k, o) in quest_options.iter_mut().enumerate() {
        o.index = base_idx + k as u32;
    }
    all_config_options.extend(quest_options);
    let config_section = ConfigSection {
        options: all_config_options,
        quest_rewards,
    };

    let world_section = match semantics {
        Some(sem) if !sem.world_bosses.is_null() => WorldSection {
            bosses: Value::from_json(&sem.world_bosses, i),
            ..WorldSection::default()
        },
        _ => WorldSection::default(),
    };
    let empty_sym = i.intern("");
    let mut hooks_vec: Vec<Hook> = semantics
        .map(|sem| {
            sem.hooks
                .iter()
                .map(|(id, imp)| Hook {
                    id: i.intern(id),
                    owner: empty_sym,
                    kind: empty_sym,
                    source_file: empty_sym,
                    line: 0,
                    implemented: *imp,
                })
                .collect()
        })
        .unwrap_or_default();
    hooks_vec.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
    hooks_vec.dedup_by(|a, b| a.id == b.id);
    let hooks_section = HooksSection { hooks: hooks_vec };
    (constants, config_section, world_section, hooks_section)
}

#[cfg(test)]
mod tests {
    use super::spectre_spirit_scale;

    #[test]
    fn spectre_discount_is_full_for_weak_monsters_and_gone_for_strong_ones() {
        assert_eq!(spectre_spirit_scale(0.5, 0.5), 0.65);
        assert_eq!(spectre_spirit_scale(1.0, 1.0), 0.65);
        assert_eq!(spectre_spirit_scale(1.5, 1.5), 0.825);
        assert_eq!(spectre_spirit_scale(2.0, 2.0), 1.0);
        assert_eq!(spectre_spirit_scale(3.0, 3.0), 1.0);
    }
}
