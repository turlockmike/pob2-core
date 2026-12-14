//! Targeted `1.0.0` extraction of Spectres, Support Gems, Skill Gems, Uniques, and Atlas Passives.

use crate::bundle::BundleIndex;
use crate::csd::{describe_passive_points, CsdDatabase};
use crate::datc64::{
    decode_base_item_types, decode_granted_effects, decode_granted_effects_per_level,
    decode_passive_skills, decode_skill_gems, Dat64Table, SchemaFile,
};
use crate::diff::strip_ggg_markup;
use crate::psg::PsgGraph;
use pob2_data::Pack;
use serde::Serialize;
use serde_json::Value as J;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

fn parse_selected_tables(
    idx: &BundleIndex,
    schema: &SchemaFile,
    names: &[&str],
    codecs: &mut BTreeMap<String, usize>,
) -> Result<HashMap<String, Dat64Table>, String> {
    let mut out = HashMap::new();
    for &tname in names {
        let tschema = schema
            .tables
            .get(tname)
            .ok_or_else(|| format!("schema missing table '{tname}'"))?;
        let raw = idx.extract(&tschema.path, codecs)?;
        let parsed = Dat64Table::parse(tname, raw, tschema).map_err(|e| e.to_string())?;
        out.insert(tname.to_string(), parsed);
    }
    Ok(out)
}

fn describe_cascaded(dbs: &[&CsdDatabase], smap: &BTreeMap<String, (i64, i64)>) -> Vec<String> {
    if smap.is_empty() {
        return Vec::new();
    }
    let mut remaining = smap.clone();
    let mut out = Vec::new();
    for db in dbs {
        if remaining.is_empty() {
            break;
        }
        let mut chunk = BTreeMap::new();
        for (sid, &vals) in &remaining {
            if db.by_stat.contains_key(sid) {
                // Pull sibling stats needed by multi-stat descriptors too.
                if let Some(&didx) = db.by_stat.get(sid) {
                    for sname in &db.descriptors[didx].stats {
                        if let Some(&sv) = remaining.get(sname) {
                            chunk.insert(sname.clone(), sv);
                        }
                    }
                }
                chunk.insert(sid.clone(), vals);
            }
        }
        if !chunk.is_empty() {
            out.extend(db.describe_stats(&chunk));
            for k in chunk.keys() {
                remaining.remove(k);
            }
        }
    }
    for (sid, (mn, mx)) in remaining {
        if dbs.iter().any(|db| db.no_description.contains(&sid)) || (mn == 0 && mx == 0) {
            continue;
        }
        out.push(if mn == mx {
            format!("[raw] {sid}: {mn}")
        } else {
            format!("[raw] {sid}: {mn}..{mx}")
        });
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct SpectreEntry {
    pub id: String,
    pub name: String,
    pub life_mult: f64,
    pub damage_mult: f64,
    pub attack_time_s: f64,
    pub attack_range: i32,
    pub crit_chance_pct: f64,
    pub move_speed: i32,
    pub resists: [i32; 4],
    pub energy_shield_pct: f64,
    pub armour_pct: f64,
    pub evasion_pct: f64,
    pub spectre_reservation: Option<f64>,
    pub skills: Vec<String>,
    pub not_spectre: bool,
    pub has_override: bool,
    pub status_vs_0_5: String,
    pub changes_vs_0_5: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DefaultMonsterStatComparison {
    pub level: i32,
    pub monster_life_1_0: i32,
    pub monster_damage_1_0: f32,
    pub minion_life_1_0: i32,
    pub minion_damage_1_0: f32,
    pub minion_life_0_5: Option<i64>,
    pub minion_damage_0_5: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpectresDump {
    pub total_1_0: usize,
    pub new_count: usize,
    pub changed_count: usize,
    pub removed_count: usize,
    pub spectre_overrides_rows: usize,
    pub default_monster_stats_compare: Vec<DefaultMonsterStatComparison>,
    pub removed_from_0_5: Vec<String>,
    pub spectres: Vec<SpectreEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GemDumpEntry {
    pub id: String,
    pub name: String,
    pub base_name: String,
    pub support: bool,
    pub color: String,
    pub tier: i32,
    pub min_level_req: i32,
    pub str_weight: i32,
    pub dex_weight: i32,
    pub int_weight: i32,
    pub lineage: bool,
    pub families: Vec<String>,
    pub tags: Vec<String>,
    pub granted_effect_id: String,
    pub additional_effects: Vec<String>,
    pub cast_time_ms: i32,
    pub mana_multiplier_pct: Option<i32>,
    pub reservation_multiplier_pct: Option<i32>,
    pub spirit_reservation: Option<i32>,
    pub cooldown_ms: Option<i32>,
    pub cost_l1: Vec<String>,
    pub cost_l20: Vec<String>,
    pub quality_stats: Vec<String>,
    pub stat_lines_l1: Vec<String>,
    pub stat_lines_l20: Vec<String>,
    pub description: String,
    pub status_vs_0_5: String,
    pub changes_vs_0_5: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GemsCategoryDump {
    pub total_1_0: usize,
    pub new_count: usize,
    pub changed_count: usize,
    pub removed_count: usize,
    pub removed_from_0_5: Vec<String>,
    pub gems: Vec<GemDumpEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClientUniqueModEntry {
    pub row_index: usize,
    pub id: String,
    pub domain: i32,
    pub level: i32,
    pub mutated_vaal_groups: Vec<String>,
    pub granted_skills: Vec<String>,
    pub stat_lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UniqueDumpEntry {
    pub name: String,
    pub category: String,
    pub known_base_0_5: String,
    pub is_alternate_art: bool,
    pub show_if_empty_standard: bool,
    pub show_if_empty_challenge: bool,
    pub status_vs_0_5: String,
    pub variants_0_5: Vec<String>,
    pub meta_0_5: Vec<(String, String)>,
    pub implicits_0_5: u32,
    pub lines_0_5: Vec<String>,
    pub matched_client_mods: Vec<ClientUniqueModEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UniquesDump {
    pub note: String,
    pub total_layout_rows: usize,
    pub distinct_names: usize,
    pub new_count: usize,
    pub existing_count: usize,
    pub removed_count: usize,
    pub removed_from_0_5: Vec<String>,
    pub mages_legacy_count: usize,
    pub uniques: Vec<UniqueDumpEntry>,
    pub client_unique_mods: Vec<ClientUniqueModEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AtlasNodeEntry {
    pub hash: u32,
    pub internal_id: String,
    pub name: String,
    pub kind: String,
    pub atlas_subtree: String,
    pub atlas_group: String,
    pub is_root: bool,
    pub stats: Vec<String>,
    pub flavour_text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AtlasPassivesDump {
    pub psg_version: u16,
    pub psg_groups: usize,
    pub psg_root_passives: Vec<u64>,
    pub total_nodes: usize,
    pub keystones: usize,
    pub notables: usize,
    pub small_passives: usize,
    pub nodes: Vec<AtlasNodeEntry>,
}

fn gem_color_label(c: i32) -> String {
    match c {
        1 => "Str".into(),
        2 => "Dex".into(),
        3 => "Int".into(),
        4 => "White".into(),
        _ => format!("Color({c})"),
    }
}

fn build_spectres_dump(
    tables: &HashMap<String, Dat64Table>,
    ref_pack: &Pack,
) -> Result<SpectresDump, String> {
    let mv_tbl = &tables["MonsterVarieties"];
    let mt_tbl = &tables["MonsterTypes"];
    let mr_tbl = &tables["MonsterResistances"];
    let so_tbl = &tables["SpectreOverrides"];
    let dms_tbl = &tables["DefaultMonsterStats"];
    let ge_rows = decode_granted_effects(&tables["GrantedEffects"]);

    let mut override_targets: HashMap<usize, Vec<usize>> = HashMap::new();
    for r in 0..so_tbl.row_count {
        if let (Some(mon), Some(spec)) = (so_tbl.get_key(r, "Monster"), so_tbl.get_key(r, "Spectre")) {
            override_targets.entry(spec).or_default().push(mon);
        }
    }

    let ref_monsters = ref_pack.monsters();
    let mut ref_by_id: HashMap<String, (String, f64, f64, Vec<String>)> = HashMap::new();
    for m in &ref_monsters.spectres {
        let id = ref_pack.str(m.id).to_string();
        let name = ref_pack.str(m.name).to_string();
        let skills: Vec<String> = m
            .skill_list
            .iter()
            .map(|&s| ref_pack.str(s).to_string())
            .collect();
        ref_by_id.insert(id, (name, m.life, m.damage, skills));
    }

    let mut seen_ids = BTreeSet::new();
    let mut spectres = Vec::new();
    for r in 0..mv_tbl.row_count {
        let mid = mv_tbl.get_str(r, "Id");
        let name = strip_ggg_markup(&mv_tbl.get_str(r, "Name"));
        let not_spectre = mv_tbl.get_bool(r, "NotSpectre");
        let is_npc = mid.starts_with("Metadata/NPC/") || mid.contains("/NPC/");
        let is_boss = mv_tbl.get_bool(r, "BossHealthBar");
        let has_override = override_targets.contains_key(&r);
        let in_ref = ref_by_id.contains_key(&mid);
        if mid.is_empty() || name.is_empty() || (!in_ref && !has_override && (not_spectre || is_npc || is_boss)) {
            continue;
        }
        if !seen_ids.insert(mid.clone()) {
            continue;
        }

        let skills: Vec<String> = mv_tbl
            .get_key_list(r, "GrantedEffects")
            .into_iter()
            .filter_map(|ger| ge_rows.get(ger))
            .map(|ge| ge.id.clone())
            .filter(|s| !s.is_empty())
            .collect();
        let life_mult = f64::from(mv_tbl.get_i32(r, "LifeMultiplier")) / 100.0;
        let damage_mult = f64::from(mv_tbl.get_i32(r, "DamageMultiplier")) / 100.0;
        let exp_mult = mv_tbl.get_i32(r, "ExperienceMultiplier");
        let spectre_res = if exp_mult > 0 {
            let ef = f64::from(exp_mult) / 100.0;
            Some((ef.powf(0.75) * 50.0).floor())
        } else {
            None
        };

        let mut resists = [0i32; 4];
        let (mut es_pct, mut armour_pct, mut evasion_pct) = (0.0, 0.0, 0.0);
        if let Some(mt_r) = mv_tbl.get_key(r, "Type").filter(|&tr| tr < mt_tbl.row_count) {
            es_pct = f64::from(mt_tbl.get_i32(mt_r, "EnergyShield")) / 100.0;
            armour_pct = f64::from(mt_tbl.get_i32(mt_r, "Armour")) / 100.0;
            evasion_pct = f64::from(mt_tbl.get_i32(mt_r, "Evasion")) / 100.0;
            if let Some(&mr_r) = mt_tbl
                .get_key_list(mt_r, "Resistances")
                .first()
                .filter(|&&rr| rr < mr_tbl.row_count)
            {
                resists = [
                    mr_tbl.get_i32_list(mr_r, "NormalFire").first().copied().unwrap_or(0),
                    mr_tbl.get_i32_list(mr_r, "NormalCold").first().copied().unwrap_or(0),
                    mr_tbl.get_i32_list(mr_r, "NormalLightning").first().copied().unwrap_or(0),
                    mr_tbl.get_i32_list(mr_r, "NormalChaos").first().copied().unwrap_or(0),
                ];
            }
        }

        let mut changes = Vec::new();
        let status = if let Some((oname, olife, odmg, oskills)) = ref_by_id.get(&mid) {
            if oname != &name {
                changes.push(format!("name: {oname} -> {name}"));
            }
            if (*olife - life_mult).abs() > 1e-6 {
                changes.push(format!("life: {olife:.2} -> {life_mult:.2}"));
            }
            if (*odmg - damage_mult).abs() > 1e-6 {
                changes.push(format!("dmg: {odmg:.2} -> {damage_mult:.2}"));
            }
            if oskills != &skills {
                changes.push("skills changed".into());
            }
            if changes.is_empty() {
                "SAME".into()
            } else {
                "CHANGED".into()
            }
        } else {
            "NEW".into()
        };

        spectres.push(SpectreEntry {
            id: mid,
            name,
            life_mult,
            damage_mult,
            attack_time_s: f64::from(mv_tbl.get_i32(r, "AttackDuration")) / 1000.0,
            attack_range: mv_tbl.get_i32(r, "MaximumAttackRange"),
            crit_chance_pct: (f64::from(mv_tbl.get_f32(r, "AttackCrit")) * 10000.0).round() / 100.0,
            move_speed: mv_tbl.get_i32(r, "MovementSpeed"),
            resists,
            energy_shield_pct: es_pct,
            armour_pct,
            evasion_pct,
            spectre_reservation: spectre_res,
            skills,
            not_spectre,
            has_override,
            status_vs_0_5: status,
            changes_vs_0_5: changes,
        });
    }
    spectres.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));

    let mut removed: Vec<String> = ref_by_id
        .iter()
        .filter(|(id, _)| !seen_ids.contains(*id))
        .map(|(id, (nm, _, _, _))| format!("{nm} ({id})"))
        .collect();
    removed.sort();

    // Compare DefaultMonsterStats at levels 76, 80, 82 against 0.5.5h pack
    let ref_const = ref_pack.constants().map_err(|e| e.to_string())?.to_json(ref_pack.symbols());
    let ref_misc = ref_const.get("misc_data");
    let ref_ally_life = ref_misc.and_then(|m| m.get("monsterAllyLifeTable"));
    let ref_ally_dmg = ref_misc.and_then(|m| m.get("monsterAllyDamageTable"));
    fn lookup_lvl(tbl: Option<&J>, lvl: i32) -> Option<&J> {
        match tbl? {
            J::Object(m) => m.get(&lvl.to_string()),
            J::Array(a) => a.get((lvl - 1).max(0) as usize),
            _ => None,
        }
    }
    let mut dms_cmp = Vec::new();
    for r in 0..dms_tbl.row_count {
        let lvl: i32 = dms_tbl.get_str(r, "Level").parse().unwrap_or(0);
        if matches!(lvl, 76 | 80 | 82) {
            dms_cmp.push(DefaultMonsterStatComparison {
                level: lvl,
                monster_life_1_0: dms_tbl.get_i32(r, "MonsterLife"),
                monster_damage_1_0: dms_tbl.get_f32(r, "Damage"),
                minion_life_1_0: dms_tbl.get_i32(r, "MinionLife"),
                minion_damage_1_0: dms_tbl.get_f32(r, "MinionDamage"),
                minion_life_0_5: lookup_lvl(ref_ally_life, lvl).and_then(J::as_i64),
                minion_damage_0_5: lookup_lvl(ref_ally_dmg, lvl).and_then(J::as_f64),
            });
        }
    }

    let new_count = spectres.iter().filter(|s| s.status_vs_0_5 == "NEW").count();
    let changed_count = spectres.iter().filter(|s| s.status_vs_0_5 == "CHANGED").count();
    Ok(SpectresDump {
        total_1_0: spectres.len(),
        new_count,
        changed_count,
        removed_count: removed.len(),
        spectre_overrides_rows: so_tbl.row_count,
        default_monster_stats_compare: dms_cmp,
        removed_from_0_5: removed,
        spectres,
    })
}

fn collect_statset_level_stats(
    gess_tbl: &Dat64Table,
    gesspl_tbl: &Dat64Table,
    stats_tbl: &Dat64Table,
    ecc_vals: &[f64],
    gesspl_by_set: &HashMap<usize, Vec<usize>>,
    ss_row: usize,
    target_level: i32,
) -> BTreeMap<String, (i64, i64)> {
    let mut smap = BTreeMap::new();
    let ckeys = gess_tbl.get_key_list(ss_row, "ConstantStats");
    let cvals = gess_tbl.get_i32_list(ss_row, "ConstantStatsValues");
    for (idx, &sr) in ckeys.iter().enumerate() {
        if sr < stats_tbl.row_count {
            let sid = stats_tbl.get_str(sr, "Id");
            let v = i64::from(cvals.get(idx).copied().unwrap_or(0));
            smap.entry(sid).and_modify(|e: &mut (i64, i64)| { e.0 += v; e.1 += v; }).or_insert((v, v));
        }
    }
    for sr in gess_tbl.get_key_list(ss_row, "ImplicitStats") {
        if sr < stats_tbl.row_count {
            smap.entry(stats_tbl.get_str(sr, "Id")).or_insert((1, 1));
        }
    }

    let mut spl_rows = gesspl_by_set.get(&ss_row).cloned().unwrap_or_default();
    if spl_rows.is_empty() {
        return smap;
    }
    spl_rows.sort_by_key(|&r| gesspl_tbl.get_i32(r, "GemLevel"));
    let resolve_interp = spl_rows.len() > 5;
    let chosen = spl_rows
        .iter()
        .copied()
        .find(|&r| gesspl_tbl.get_i32(r, "GemLevel") == target_level)
        .or_else(|| spl_rows.last().copied());
    let Some(r) = chosen else {
        return smap;
    };

    let fstats = gesspl_tbl.get_key_list(r, "FloatStats");
    let bres = gesspl_tbl.get_i32_list(r, "BaseResolvedValues");
    let fvals = gesspl_tbl.get_f32_list(r, "FloatStatsValues");
    let ibases = gesspl_tbl.get_key_list(r, "InterpolationBases");
    for (idx, &sr) in fstats.iter().enumerate() {
        if sr >= stats_tbl.row_count {
            continue;
        }
        let sid = stats_tbl.get_str(sr, "Id");
        let val = if resolve_interp {
            bres.get(idx).copied().unwrap_or(0) as i64
        } else {
            let denom = ibases
                .get(idx)
                .and_then(|&er| ecc_vals.get(er))
                .copied()
                .unwrap_or(1.0)
                .max(0.00001);
            (f64::from(fvals.get(idx).copied().unwrap_or(0.0)) / denom).round() as i64
        };
        smap.entry(sid).and_modify(|e| { e.0 += val; e.1 += val; }).or_insert((val, val));
    }
    let astats = gesspl_tbl.get_key_list(r, "AdditionalStats");
    let avals = gesspl_tbl.get_i32_list(r, "AdditionalStatsValues");
    for (idx, &sr) in astats.iter().enumerate() {
        if sr >= stats_tbl.row_count {
            continue;
        }
        let sid = stats_tbl.get_str(sr, "Id");
        let val = i64::from(avals.get(idx).copied().unwrap_or(0));
        smap.entry(sid).and_modify(|e| { e.0 += val; e.1 += val; }).or_insert((val, val));
    }
    for sr in gesspl_tbl.get_key_list(r, "AdditionalBooleanStats") {
        if sr < stats_tbl.row_count {
            smap.entry(stats_tbl.get_str(sr, "Id")).or_insert((1, 1));
        }
    }
    smap
}

fn build_gems_dump(
    tables: &HashMap<String, Dat64Table>,
    skill_csds: &[&CsdDatabase],
    ref_pack: &Pack,
) -> Result<(GemsCategoryDump, GemsCategoryDump), String> {
    let stats_tbl = &tables["Stats"];
    let sgf_tbl = &tables["SupportGemFamily"];
    let sup_tbl = &tables["SupportGems"];
    let sg_tbl = &tables["SkillGems"];
    let ge_tbl = &tables["GrantedEffects"];
    let as_tbl = &tables["ActiveSkills"];
    let ct_tbl = &tables["CostTypes"];
    let gess_tbl = &tables["GrantedEffectStatSets"];
    let gesspl_tbl = &tables["GrantedEffectStatSetsPerLevel"];
    let geqs_tbl = &tables["GrantedEffectQualityStats"];
    let gemeff_tbl = &tables["GemEffects"];
    let gemtag_tbl = &tables["GemTags"];
    let ecc_tbl = &tables["EffectivenessCostConstants"];

    let ecc_vals: Vec<f64> = (0..ecc_tbl.row_count)
        .map(|r| f64::from(ecc_tbl.get_f32(r, "Value")))
        .collect();
    let cost_res: Vec<String> = (0..ct_tbl.row_count)
        .map(|r| ct_tbl.get_str(r, "Resource"))
        .collect();

    let base_rows = decode_base_item_types(&tables["BaseItemTypes"]);
    let gem_rows = decode_skill_gems(sg_tbl);
    let ge_rows = decode_granted_effects(ge_tbl);
    let gepl_rows = decode_granted_effects_per_level(&tables["GrantedEffectsPerLevel"]);

    let mut fam_by_sg: HashMap<usize, (Vec<String>, bool)> = HashMap::new();
    for r in 0..sup_tbl.row_count {
        if let Some(sg_r) = sup_tbl.get_key(r, "SkillGem") {
            let fams: Vec<String> = sup_tbl
                .get_key_list(r, "Family")
                .into_iter()
                .filter(|&fr| fr < sgf_tbl.row_count)
                .map(|fr| sgf_tbl.get_str(fr, "Id"))
                .collect();
            fam_by_sg.insert(sg_r, (fams, sup_tbl.get_bool(r, "Lineage")));
        }
    }

    let mut qual_by_ge: HashMap<usize, Vec<String>> = HashMap::new();
    for r in 0..geqs_tbl.row_count {
        let Some(ge_r) = geqs_tbl.get_key(r, "GrantedEffect") else {
            continue;
        };
        let mut smap = BTreeMap::new();
        let gs = geqs_tbl.get_key_list(r, "GrantedStats");
        let gv = geqs_tbl.get_i32_list(r, "StatValues");
        for (idx, &srow) in gs.iter().enumerate() {
            if srow < stats_tbl.row_count {
                // Quality values are stored *1000 per 1% -> show at +20% quality (*20 / 1000).
                let per20 = (f64::from(gv.get(idx).copied().unwrap_or(0)) * 20.0 / 1000.0).round() as i64;
                if per20 != 0 {
                    smap.insert(stats_tbl.get_str(srow, "Id"), (per20, per20));
                }
            }
        }
        if !smap.is_empty() {
            qual_by_ge.insert(ge_r, describe_cascaded(skill_csds, &smap));
        }
    }

    let mut gepl_by_ge: HashMap<usize, Vec<usize>> = HashMap::new();
    for (idx, row) in gepl_rows.iter().enumerate() {
        if let Some(ge_r) = row.granted_effect {
            gepl_by_ge.entry(ge_r).or_default().push(idx);
        }
    }
    let mut gesspl_by_set: HashMap<usize, Vec<usize>> = HashMap::new();
    for r in 0..gesspl_tbl.row_count {
        if let Some(ss_r) = gesspl_tbl.get_key(r, "GrantedEffectStatSets") {
            gesspl_by_set.entry(ss_r).or_default().push(r);
        }
    }

    // Index 0.5.5h pack gems by id, game_id, and (support, lowercase name)
    let ref_skills = ref_pack.skills();
    struct RefGemInfo {
        id: String,
        name: String,
        support: bool,
        tier: i32,
    }
    let mut ref_list: Vec<RefGemInfo> = Vec::with_capacity(ref_skills.gems.len());
    let mut ref_by_id: HashMap<String, usize> = HashMap::new();
    let mut ref_by_name: HashMap<(bool, String), usize> = HashMap::new();
    for rg in &ref_skills.gems {
        let idx = ref_list.len();
        let rid = ref_pack.str(rg.id).to_string();
        let gid = ref_pack.str(rg.game_id).to_string();
        let rname = ref_pack.str(rg.name).to_string();
        ref_by_id.insert(rid.clone(), idx);
        if !gid.is_empty() {
            ref_by_id.insert(gid, idx);
        }
        ref_by_name.entry((rg.support, rname.to_ascii_lowercase())).or_insert(idx);
        ref_list.push(RefGemInfo {
            id: rid,
            name: rname,
            support: rg.support,
            tier: rg.tier.round() as i32,
        });
    }

    let mut support_gems = Vec::new();
    let mut skill_gems = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut matched_refs = BTreeSet::new();

    for g in &gem_rows {
        let Some(bit) = g.base_item_type.and_then(|br| base_rows.get(br)) else {
            continue;
        };
        let raw_nm = strip_ggg_markup(&bit.name);
        if bit.id.is_empty() || raw_nm.is_empty() || raw_nm.starts_with("[DNT") || raw_nm.starts_with("[UNUSED") {
            continue;
        }
        if !seen_ids.insert(bit.id.clone()) {
            continue;
        }
        let (fams, lineage) = fam_by_sg.get(&g.row).cloned().unwrap_or_default();
        let eff_rows = sg_tbl.get_key_list(g.row, "GemEffects");
        let primary_eff = eff_rows.first().copied().filter(|&r| r < gemeff_tbl.row_count);

        let (display_name, ge_opt, add_ge_ids, tags, desc) = if let Some(er) = primary_eff {
            let eff_name = strip_ggg_markup(&gemeff_tbl.get_str(er, "Name"));
            let ge_opt = gemeff_tbl.get_key(er, "GrantedEffect").filter(|&gr| gr < ge_rows.len());
            let add_ids: Vec<String> = gemeff_tbl
                .get_key_list(er, "AdditionalGrantedEffects")
                .into_iter()
                .filter_map(|gr| ge_rows.get(gr))
                .map(|gr| gr.id.clone())
                .collect();
            let tags: Vec<String> = gemeff_tbl
                .get_key_list(er, "Tags")
                .into_iter()
                .filter(|&tr| tr < gemtag_tbl.row_count)
                .map(|tr| strip_ggg_markup(&gemtag_tbl.get_str(tr, "Name")))
                .filter(|s| !s.is_empty())
                .collect();
            let active_row = ge_opt.and_then(|gr| ge_tbl.get_key(gr, "ActiveSkill")).filter(|&ar| ar < as_tbl.row_count);
            let active_nm = active_row.map(|ar| strip_ggg_markup(&as_tbl.get_str(ar, "DisplayName"))).filter(|s| !s.is_empty());
            let is_sup = ge_opt.map_or(g.is_support, |gr| ge_rows[gr].is_support);
            let nm = if is_sup && bit.id != "Metadata/Items/Gems/SupportGemBarrage" {
                raw_nm.strip_suffix(" Support").unwrap_or(&raw_nm).to_string()
            } else if let Some(ad) = active_nm.as_ref().filter(|s| s.starts_with("Spectre:") || s.starts_with("Companion:")) {
                ad.clone()
            } else if !eff_name.is_empty() {
                eff_name
            } else {
                active_nm.unwrap_or_else(|| raw_nm.clone())
            };
            let eff_desc = strip_ggg_markup(&gemeff_tbl.get_str(er, "Description"));
            let act_desc = active_row.map(|ar| strip_ggg_markup(&as_tbl.get_str(ar, "Description"))).unwrap_or_default();
            let desc = if !eff_desc.is_empty() { eff_desc } else { act_desc };
            (nm, ge_opt, add_ids, tags, desc)
        } else {
            let nm = if g.is_support { raw_nm.strip_suffix(" Support").unwrap_or(&raw_nm).to_string() } else { raw_nm.clone() };
            (nm, None, Vec::new(), Vec::new(), String::new())
        };
        let eff_is_support = ge_opt.map_or(g.is_support, |gr| ge_rows[gr].is_support);

        let mut ge_id = String::new();
        let mut cast_time_ms = 0;
        let mut mana_mult = None;
        let mut res_mult = None;
        let mut spirit_res = None;
        let mut cooldown_ms = None;
        let mut cost_l1 = Vec::new();
        let mut cost_l20 = Vec::new();
        let mut quality_stats = Vec::new();
        let mut stat_lines_l1 = Vec::new();
        let mut stat_lines_l20 = Vec::new();

        if let Some(gr) = ge_opt {
            let ge = &ge_rows[gr];
            ge_id = ge.id.clone();
            cast_time_ms = ge.cast_time;
            quality_stats = qual_by_ge.get(&gr).cloned().unwrap_or_default();
            let ct_rows = ge_tbl.get_key_list(gr, "CostType");

            let fmt_costs = |row_idx: usize| -> Vec<String> {
                let row = &gepl_rows[row_idx];
                let mut cs = Vec::new();
                for (ci, &ctr) in ct_rows.iter().enumerate() {
                    if let (Some(rn), Some(&amt)) = (cost_res.get(ctr), row.cost_amounts.get(ci)) {
                        if amt != 0 {
                            cs.push(format!("{amt} {rn}"));
                        }
                    }
                }
                if row.vaal_souls != 0 {
                    cs.push(format!("{} Soul", row.vaal_souls));
                }
                cs
            };

            if let Some(idxs) = gepl_by_ge.get(&gr) {
                let mut sorted: Vec<usize> = idxs.clone();
                sorted.sort_by_key(|&ix| gepl_rows[ix].level);
                if let Some(&ix1) = sorted.first() {
                    let r1 = &gepl_rows[ix1];
                    if r1.cost_multiplier != 0 && r1.cost_multiplier != 100 {
                        mana_mult = Some(r1.cost_multiplier);
                    }
                    if r1.reservation_multiplier != 0 && r1.reservation_multiplier != 100 {
                        res_mult = Some(r1.reservation_multiplier);
                    }
                    if r1.spirit_reservation != 0 {
                        spirit_res = Some(r1.spirit_reservation);
                    }
                    if r1.cooldown != 0 {
                        cooldown_ms = Some(r1.cooldown);
                    }
                    cost_l1 = fmt_costs(ix1);
                }
                if let Some(ix20) = sorted.iter().copied().find(|&ix| gepl_rows[ix].level == 20).or_else(|| sorted.last().copied()) {
                    cost_l20 = fmt_costs(ix20);
                }
            }

            if let Some(ss_r) = ge.stat_set.filter(|&r| r < gess_tbl.row_count) {
                let sm1 = collect_statset_level_stats(gess_tbl, gesspl_tbl, stats_tbl, &ecc_vals, &gesspl_by_set, ss_r, 1);
                stat_lines_l1 = describe_cascaded(skill_csds, &sm1);
                if !eff_is_support {
                    let sm20 = collect_statset_level_stats(gess_tbl, gesspl_tbl, stats_tbl, &ecc_vals, &gesspl_by_set, ss_r, 20);
                    stat_lines_l20 = describe_cascaded(skill_csds, &sm20);
                }
            }
        }

        let tier = if g.is_support {
            let st = sg_tbl.get_i32(g.row, "SupportTier");
            if st > 0 { st } else { g.tier }
        } else {
            g.tier
        };

        let ref_match = ref_by_id
            .get(&bit.id)
            .copied()
            .or_else(|| ref_by_name.get(&(eff_is_support, display_name.to_ascii_lowercase())).copied())
            .or_else(|| {
                let trimmed = raw_nm.strip_suffix(" Support").unwrap_or(&raw_nm).to_ascii_lowercase();
                ref_by_name.get(&(eff_is_support, trimmed)).copied()
            });
        let mut changes = Vec::new();
        let status = if let Some(ri) = ref_match {
            matched_refs.insert(ri);
            let old = &ref_list[ri];
            if old.name != display_name {
                changes.push(format!("name: {} -> {display_name}", old.name));
            }
            if old.tier > 0 && g.tier > 0 && old.tier != g.tier {
                changes.push(format!("tier: {} -> {}", old.tier, g.tier));
            }
            if changes.is_empty() { "SAME".into() } else { "CHANGED".into() }
        } else {
            "NEW".into()
        };

        let entry = GemDumpEntry {
            id: bit.id.clone(),
            name: display_name,
            base_name: raw_nm,
            support: eff_is_support,
            color: gem_color_label(g.gem_colour),
            tier,
            min_level_req: g.min_level_req,
            str_weight: g.str_req,
            dex_weight: g.dex_req,
            int_weight: g.int_req,
            lineage,
            families: fams,
            tags,
            granted_effect_id: ge_id,
            additional_effects: add_ge_ids,
            cast_time_ms,
            mana_multiplier_pct: mana_mult,
            reservation_multiplier_pct: res_mult,
            spirit_reservation: spirit_res,
            cooldown_ms,
            cost_l1,
            cost_l20,
            quality_stats,
            stat_lines_l1,
            stat_lines_l20,
            description: desc,
            status_vs_0_5: status,
            changes_vs_0_5: changes,
        };
        if eff_is_support {
            support_gems.push(entry);
        } else {
            skill_gems.push(entry);
        }
    }

    support_gems.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    skill_gems.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));

    let mut removed_sup = Vec::new();
    let mut removed_sk = Vec::new();
    for (idx, old) in ref_list.iter().enumerate() {
        if !matched_refs.contains(&idx) {
            let line = format!("{} ({})", old.name, old.id);
            if old.support { removed_sup.push(line); } else { removed_sk.push(line); }
        }
    }
    removed_sup.sort();
    removed_sk.sort();

    let sup_new = support_gems.iter().filter(|g| g.status_vs_0_5 == "NEW").count();
    let sup_chg = support_gems.iter().filter(|g| g.status_vs_0_5 == "CHANGED").count();
    let sk_new = skill_gems.iter().filter(|g| g.status_vs_0_5 == "NEW").count();
    let sk_chg = skill_gems.iter().filter(|g| g.status_vs_0_5 == "CHANGED").count();

    Ok((
        GemsCategoryDump {
            total_1_0: support_gems.len(),
            new_count: sup_new,
            changed_count: sup_chg,
            removed_count: removed_sup.len(),
            removed_from_0_5: removed_sup,
            gems: support_gems,
        },
        GemsCategoryDump {
            total_1_0: skill_gems.len(),
            new_count: sk_new,
            changed_count: sk_chg,
            removed_count: removed_sk.len(),
            removed_from_0_5: removed_sk,
            gems: skill_gems,
        },
    ))
}

fn build_uniques_dump(
    tables: &HashMap<String, Dat64Table>,
    mod_csds: &[&CsdDatabase],
    ref_pack: &Pack,
) -> Result<UniquesDump, String> {
    let usl_tbl = &tables["UniqueStashLayout"];
    let ust_tbl = &tables["UniqueStashTypes"];
    let words_tbl = &tables["Words"];
    let uml_tbl = &tables["UniqueMagesLegacy"];
    let mods_tbl = &tables["Mods"];
    let stats_tbl = &tables["Stats"];
    let mut_tbl = &tables["Incursion2MutatedUniqueModsClient"];
    let ge_tbl = &tables["GrantedEffects"];
    let as_tbl = &tables["ActiveSkills"];
    let ge_rows = decode_granted_effects(ge_tbl);
    let gepl_rows = decode_granted_effects_per_level(&tables["GrantedEffectsPerLevel"]);

    // Map Mod row -> Incursion2MutatedUniqueModsClient group IDs
    let mut mutated_by_mod: HashMap<usize, Vec<String>> = HashMap::new();
    for r in 0..mut_tbl.row_count {
        let gid = mut_tbl.get_str(r, "Id");
        for mr in mut_tbl.get_key_list(r, "Mods") {
            mutated_by_mod.entry(mr).or_default().push(gid.clone());
        }
    }

    // Extract all 1.0 client Unique item mods (GenType == 3 in item/jewel/flask/desecrated domains
    // whose Id mentions Unique/VerisiumImplicit/Greentusk, OR referenced by Incursion2MutatedUniqueModsClient)
    let mut client_unique_mods: Vec<ClientUniqueModEntry> = Vec::new();
    for r in 0..mods_tbl.row_count {
        let gen = mods_tbl.get_i32(r, "GenerationType");
        let dom = mods_tbl.get_i32(r, "Domain");
        let mid = mods_tbl.get_str(r, "Id");
        let low = mid.to_ascii_lowercase();
        let is_mutated = mutated_by_mod.contains_key(&r);
        let is_item_domain = matches!(dom, 1 | 10 | 11 | 21 | 24 | 28 | 36);
        let is_unique_id = low.contains("unique")
            || low.contains("verisiumimplicit")
            || low.contains("greentusk");
        if !is_mutated && !(gen == 3 && is_item_domain && is_unique_id) {
            continue;
        }

        let mut smap: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for (scol, vcol) in [
            ("Stat1", "Stat1Value"),
            ("Stat2", "Stat2Value"),
            ("Stat3", "Stat3Value"),
            ("Stat4", "Stat4Value"),
            ("Stat5", "Stat5Value"),
            ("Stat6", "Stat6Value"),
        ] {
            if let Some(sr) = mods_tbl.get_key(r, scol).filter(|&k| k < stats_tbl.row_count) {
                let sid = stats_tbl.get_str(sr, "Id");
                if sid == "dummy_stat_display_nothing" {
                    continue;
                }
                let (lo, hi) = mods_tbl.get_interval(r, vcol);
                if lo == 0 && hi == 0 {
                    continue;
                }
                smap.entry(sid)
                    .and_modify(|e| {
                        e.0 += i64::from(lo);
                        e.1 += i64::from(hi);
                    })
                    .or_insert((i64::from(lo), i64::from(hi)));
            }
        }
        let stat_lines = describe_cascaded(mod_csds, &smap);

        let mut granted_skills: Vec<String> = Vec::new();
        for gepl_r in mods_tbl.get_key_list(r, "GrantedEffect") {
            if let Some(gepl) = gepl_rows.get(gepl_r) {
                if let Some(ge) = gepl.granted_effect.and_then(|gr| ge_rows.get(gr)) {
                    let sname = ge_tbl
                        .get_key(ge.row, "ActiveSkill")
                        .filter(|&ar| ar < as_tbl.row_count)
                        .map(|ar| strip_ggg_markup(&as_tbl.get_str(ar, "DisplayedName")))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| ge.id.clone());
                    granted_skills.push(format!("Grants Level {} {}", gepl.level, sname));
                }
            }
        }

        if stat_lines.is_empty() && granted_skills.is_empty() {
            continue;
        }
        let mut mut_groups = mutated_by_mod.get(&r).cloned().unwrap_or_default();
        mut_groups.sort();
        mut_groups.dedup();
        client_unique_mods.push(ClientUniqueModEntry {
            row_index: r,
            id: mid,
            domain: dom,
            level: mods_tbl.get_i32(r, "Level"),
            mutated_vaal_groups: mut_groups,
            granted_skills,
            stat_lines,
        });
    }

    struct RefUniqueInfo {
        base: String,
        variants: Vec<String>,
        meta: Vec<(String, String)>,
        implicits: u32,
        lines: Vec<String>,
    }
    let ref_items = ref_pack.items();
    let mut ref_by_name: HashMap<String, RefUniqueInfo> = HashMap::new();
    for u in &ref_items.uniques {
        let nm = ref_pack.str(u.name).to_ascii_lowercase();
        ref_by_name.entry(nm).or_insert_with(|| RefUniqueInfo {
            base: ref_pack.str(u.base).to_string(),
            variants: u.variants.iter().map(|&s| ref_pack.str(s).to_string()).collect(),
            meta: u
                .meta
                .iter()
                .map(|&(k, v)| (ref_pack.str(k).to_string(), strip_ggg_markup(ref_pack.str(v))))
                .collect(),
            implicits: u.implicits,
            lines: u.lines.iter().map(|&s| ref_pack.str(s).to_string()).collect(),
        });
    }

    let mut uniques = Vec::new();
    let mut seen_names = BTreeSet::new();
    let mut seen_lower = BTreeSet::new();
    for r in 0..usl_tbl.row_count {
        let Some(wr) = usl_tbl.get_key(r, "WordsKey").filter(|&k| k < words_tbl.row_count) else {
            continue;
        };
        let nm = strip_ggg_markup(&words_tbl.get_str(wr, "Text"));
        if nm.is_empty() || nm.starts_with("[DNT") || nm.starts_with("[UNUSED") {
            continue;
        }
        let category = usl_tbl
            .get_key(r, "UniqueStashTypes")
            .filter(|&k| k < ust_tbl.row_count)
            .map(|k| strip_ggg_markup(&ust_tbl.get_str(k, "Name")))
            .unwrap_or_default();
        let is_alt = usl_tbl.get_bool(r, "IsAlternateArt");
        let show_std = usl_tbl.get_bool(r, "ShowIfEmptyStandard");
        let show_chl = usl_tbl.get_bool(r, "ShowIfEmptyChallengeLeague");
        let lower = nm.to_ascii_lowercase();
        if !seen_names.insert((nm.clone(), category.clone(), is_alt)) {
            continue;
        }
        seen_lower.insert(lower.clone());

        let (status, known_base, variants_0_5, meta_0_5, implicits_0_5, lines_0_5) =
            if let Some(info) = ref_by_name.get(&lower) {
                (
                    "EXISTING".to_string(),
                    info.base.clone(),
                    info.variants.clone(),
                    info.meta.clone(),
                    info.implicits,
                    info.lines.clone(),
                )
            } else {
                ("NEW".to_string(), String::new(), Vec::new(), Vec::new(), 0, Vec::new())
            };

        // Heuristic client Mods.datc64 matches for NEW 1.0 uniques (full alnum token match only to avoid false positives)
        let mut matched_client_mods = Vec::new();
        if status == "NEW" {
            let tok: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            if tok.len() >= 5 {
                for cm in &client_unique_mods {
                    if cm.id.to_ascii_lowercase().contains(&tok) {
                        matched_client_mods.push(cm.clone());
                    }
                }
            }
        }

        uniques.push(UniqueDumpEntry {
            name: nm,
            category,
            known_base_0_5: known_base,
            is_alternate_art: is_alt,
            show_if_empty_standard: show_std,
            show_if_empty_challenge: show_chl,
            status_vs_0_5: status,
            variants_0_5,
            meta_0_5,
            implicits_0_5,
            lines_0_5,
            matched_client_mods,
        });
    }
    uniques.sort_by(|a, b| a.name.cmp(&b.name).then(a.is_alternate_art.cmp(&b.is_alternate_art)));

    let mut removed: Vec<String> = Vec::new();
    for u in &ref_items.uniques {
        let nm = ref_pack.str(u.name);
        if !seen_lower.contains(&nm.to_ascii_lowercase()) {
            removed.push(format!("{nm} ({})", ref_pack.str(u.base)));
        }
    }
    removed.sort();
    removed.dedup();

    let new_count = uniques.iter().filter(|u| !u.is_alternate_art && u.status_vs_0_5 == "NEW").count();
    let existing_count = uniques.iter().filter(|u| !u.is_alternate_art && u.status_vs_0_5 == "EXISTING").count();
    Ok(UniquesDump {
        note: "Existing 0.5.5h uniques include full base types, implicits, explicit mod lines, variants, and drop sources from poe2-0_5.pack. For brand-new 1.0.0 uniques, GGG keeps item-to-mod bindings server-side, so the Client Unique Mods view below exposes all 1.0.0 Unique* and Mutated Vaal unique mod definitions directly from Mods.datc64.".into(),
        total_layout_rows: usl_tbl.row_count,
        distinct_names: seen_lower.len(),
        new_count,
        existing_count,
        removed_count: removed.len(),
        removed_from_0_5: removed,
        mages_legacy_count: uml_tbl.row_count,
        uniques,
        client_unique_mods,
    })
}

fn build_atlas_dump(
    idx: &BundleIndex,
    tables: &HashMap<String, Dat64Table>,
    atlas_csds: &[&CsdDatabase],
    codecs: &mut BTreeMap<String, usize>,
) -> Result<AtlasPassivesDump, String> {
    let ps_tbl = &tables["PassiveSkills"];
    let stats_tbl = &tables["Stats"];
    let sub_tbl = &tables["AtlasPassiveSkillSubTrees"];

    let passive_rows = decode_passive_skills(ps_tbl);
    let mut ps_by_hash: HashMap<u32, usize> = HashMap::new();
    for (idx_row, pr) in passive_rows.iter().enumerate() {
        ps_by_hash.insert(u32::from(pr.node_hash), idx_row);
    }

    let psg_raw = idx.extract("metadata/atlasskillgraphs/atlasskillgraph.psg", codecs)?;
    let psg = PsgGraph::parse(&psg_raw)?;

    let mut seen_hashes = BTreeSet::new();
    let mut nodes = Vec::new();
    for grp in &psg.groups {
        for pn in &grp.nodes {
            if !seen_hashes.insert(pn.id) {
                continue;
            }
            let Some(&pr_idx) = ps_by_hash.get(&pn.id) else {
                continue;
            };
            let pr = &passive_rows[pr_idx];
            let mut smap = BTreeMap::new();
            for (si, &srow) in pr.stats.iter().enumerate() {
                if srow < stats_tbl.row_count {
                    let sid = stats_tbl.get_str(srow, "Id");
                    let v = i64::from(pr.stat_values.get(si).copied().unwrap_or(0));
                    smap.insert(sid, (v, v));
                }
            }
            let mut lines = describe_cascaded(atlas_csds, &smap);
            let pts = ps_tbl.get_i32(pr.row, "PassivePointsGranted");
            let wpts = ps_tbl.get_i32(pr.row, "WeaponPointsGranted");
            lines.extend(describe_passive_points(pts, wpts));

            let is_root = ps_tbl.get_bool(pr.row, "IsRootOfAtlas");
            let kind = if is_root || pr.is_only_image {
                "Root".to_string()
            } else if pr.keystone {
                "Keystone".to_string()
            } else if pr.notable {
                "Notable".to_string()
            } else {
                "Small".to_string()
            };
            let subtree = ps_tbl
                .get_key(pr.row, "AtlasSubTree")
                .filter(|&sr| sr < sub_tbl.row_count)
                .map(|sr| sub_tbl.get_str(sr, "Id"))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Core Atlas".into());

            nodes.push(AtlasNodeEntry {
                hash: pn.id,
                internal_id: pr.id.clone(),
                name: strip_ggg_markup(&pr.name),
                kind,
                atlas_subtree: subtree,
                atlas_group: ps_tbl.get_str(pr.row, "AtlasnodeGroup"),
                is_root,
                stats: lines,
                flavour_text: strip_ggg_markup(&ps_tbl.get_str(pr.row, "FlavourText")),
            });
        }
    }

    nodes.sort_by(|a, b| {
        let rank = |k: &str| match k {
            "Root" => 0,
            "Keystone" => 1,
            "Notable" => 2,
            _ => 3,
        };
        a.atlas_subtree
            .cmp(&b.atlas_subtree)
            .then(rank(&a.kind).cmp(&rank(&b.kind)))
            .then(a.name.cmp(&b.name))
            .then(a.hash.cmp(&b.hash))
    });

    let keystones = nodes.iter().filter(|n| n.kind == "Keystone").count();
    let notables = nodes.iter().filter(|n| n.kind == "Notable").count();
    let small_passives = nodes.iter().filter(|n| n.kind == "Small").count();

    Ok(AtlasPassivesDump {
        psg_version: psg.version,
        psg_groups: psg.groups.len(),
        psg_root_passives: psg.root_passives,
        total_nodes: nodes.len(),
        keystones,
        notables,
        small_passives,
        nodes,
    })
}

fn format_spectres_md(d: &SpectresDump) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# PoE2 1.0.0 Spectres ({} total | {} NEW | {} CHANGED | {} REMOVED vs 0.5.5h)\n", d.total_1_0, d.new_count, d.changed_count, d.removed_count);
    if !d.default_monster_stats_compare.is_empty() {
        let _ = writeln!(s, "## DefaultMonsterStats (Spectre/Minion Base Scaling)");
        let _ = writeln!(s, "| Level | 1.0 Monster Life | 1.0 Minion Life | 0.5 Minion Life | 1.0 Minion Dmg | 0.5 Minion Dmg |");
        let _ = writeln!(s, "|---:|---:|---:|---:|---:|---:|");
        for row in &d.default_monster_stats_compare {
            let _ = writeln!(
                s,
                "| {} | {} | {} | {} | {:.2} | {} |",
                row.level,
                row.monster_life_1_0,
                row.minion_life_1_0,
                row.minion_life_0_5.map_or("-".into(), |v| v.to_string()),
                row.minion_damage_1_0,
                row.minion_damage_0_5.map_or("-".into(), |v| format!("{v:.2}")),
            );
        }
        s.push('\n');
    }
    if !d.removed_from_0_5.is_empty() {
        let _ = writeln!(s, "## Removed from 0.5.5h ({})", d.removed_from_0_5.len());
        for r in &d.removed_from_0_5 {
            let _ = writeln!(s, "- {r}");
        }
        s.push('\n');
    }
    let _ = writeln!(s, "## New / Changed Spectres vs 0.5.5h");
    let _ = writeln!(s, "| Status | Name | Life | Dmg | Atk (s) | Res (F/C/L/Ch) | Resv | Diff / Skills |");
    let _ = writeln!(s, "|---|---|---:|---:|---:|---|---:|---|");
    for sp in d.spectres.iter().filter(|sp| sp.status_vs_0_5 != "SAME") {
        let res = format!("{}/{}/{}/{}", sp.resists[0], sp.resists[1], sp.resists[2], sp.resists[3]);
        let rsv = sp.spectre_reservation.map_or("-".into(), |v| format!("{v:.0}"));
        let diff = if sp.changes_vs_0_5.is_empty() { sp.skills.join(", ") } else { format!("{} ({})", sp.changes_vs_0_5.join("; "), sp.skills.join(", ")) };
        let _ = writeln!(s, "| {} | {} (`{}`) | {:.2} | {:.2} | {:.2} | {} | {} | {} |", sp.status_vs_0_5, sp.name, sp.id, sp.life_mult, sp.damage_mult, sp.attack_time_s, res, rsv, diff);
    }
    let _ = writeln!(s, "\n## All 1.0.0 Spectres ({})", d.spectres.len());
    let _ = writeln!(s, "| Name | Status | Life | Dmg | Atk (s) | Res (F/C/L/Ch) | Skills |");
    let _ = writeln!(s, "|---|---|---:|---:|---:|---|---|");
    for sp in &d.spectres {
        let res = format!("{}/{}/{}/{}", sp.resists[0], sp.resists[1], sp.resists[2], sp.resists[3]);
        let _ = writeln!(s, "| {} | {} | {:.2} | {:.2} | {:.2} | {} | {} |", sp.name, sp.status_vs_0_5, sp.life_mult, sp.damage_mult, sp.attack_time_s, res, sp.skills.join(", "));
    }
    s
}

fn write_gem_row(s: &mut String, g: &GemDumpEntry) {
    let fams_or_tags = if g.families.is_empty() {
        g.tags.join(", ")
    } else {
        format!("{} [{}]", g.tags.join(", "), g.families.join(", "))
    };
    let mut cost_bits = Vec::new();
    if let Some(m) = g.mana_multiplier_pct { cost_bits.push(format!("{m}% cost")); }
    if let Some(sp) = g.spirit_reservation { cost_bits.push(format!("{sp} Spirit")); }
    if !g.cost_l1.is_empty() { cost_bits.push(format!("L1: {}", g.cost_l1.join("/"))); }
    if !g.cost_l20.is_empty() && g.cost_l20 != g.cost_l1 { cost_bits.push(format!("L20: {}", g.cost_l20.join("/"))); }
    let mut stat_bits = g.stat_lines_l1.clone();
    if !g.quality_stats.is_empty() {
        stat_bits.push(format!("Q20: {}", g.quality_stats.join("; ")));
    }
    let lin = if g.lineage { " [Lineage]" } else { "" };
    let _ = writeln!(
        s,
        "| {}{} | {} | {} | {} | {} | {} | {} |",
        g.name,
        lin,
        g.status_vs_0_5,
        g.color,
        g.tier,
        fams_or_tags,
        cost_bits.join("; "),
        stat_bits.join(" · ").replace('|', "/")
    );
}

fn format_gems_md(title: &str, d: &GemsCategoryDump) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# PoE2 1.0.0 {title} ({} total | {} NEW | {} CHANGED | {} REMOVED vs 0.5.5h)\n", d.total_1_0, d.new_count, d.changed_count, d.removed_count);
    if !d.removed_from_0_5.is_empty() {
        let _ = writeln!(s, "## Removed from 0.5.5h ({})", d.removed_from_0_5.len());
        for r in &d.removed_from_0_5 {
            let _ = writeln!(s, "- {r}");
        }
        s.push('\n');
    }
    if d.new_count > 0 {
        let _ = writeln!(s, "## New in 1.0.0 ({})", d.new_count);
        let _ = writeln!(s, "| Name | Status | Color | Tier | Tags / Families | Mana Mult / Cost | L1 Stats & Quality |");
        let _ = writeln!(s, "|---|---|---|---:|---|---|---|");
        for g in d.gems.iter().filter(|g| g.status_vs_0_5 == "NEW") {
            write_gem_row(&mut s, g);
        }
        s.push('\n');
    }
    let _ = writeln!(s, "## All 1.0.0 {title} ({})", d.gems.len());
    let _ = writeln!(s, "| Name | Status | Color | Tier | Tags / Families | Mana Mult / Cost | L1 Stats & Quality |");
    let _ = writeln!(s, "|---|---|---|---:|---|---|---|");
    for g in &d.gems {
        write_gem_row(&mut s, g);
    }
    s
}

fn format_uniques_md(d: &UniquesDump) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# PoE2 1.0.0 Uniques ({} distinct names / {} layout rows | {} NEW | {} EXISTING | {} REMOVED vs 0.5.5h)\n", d.distinct_names, d.total_layout_rows, d.new_count, d.existing_count, d.removed_count);
    let _ = writeln!(s, "> {}\n", d.note);
    if !d.removed_from_0_5.is_empty() {
        let _ = writeln!(s, "## Missing from 1.0 UniqueStashLayout ({})", d.removed_from_0_5.len());
        for r in &d.removed_from_0_5 {
            let _ = writeln!(s, "- {r}");
        }
        s.push('\n');
    }
    let _ = writeln!(s, "## New in 1.0.0 ({})", d.new_count);
    let _ = writeln!(s, "| Name | Stash Category | Alt Art |");
    let _ = writeln!(s, "|---|---|---|");
    for u in d.uniques.iter().filter(|u| !u.is_alternate_art && u.status_vs_0_5 == "NEW") {
        let _ = writeln!(s, "| {} | {} | {} |", u.name, u.category, u.is_alternate_art);
    }
    let _ = writeln!(s, "\n## All Uniques in UniqueStashLayout ({})", d.uniques.len());
    let _ = writeln!(s, "| Name | Status | Category | 0.5 Base Type | Alt Art |");
    let _ = writeln!(s, "|---|---|---|---|---|");
    for u in &d.uniques {
        let _ = writeln!(s, "| {} | {} | {} | {} | {} |", u.name, u.status_vs_0_5, u.category, u.known_base_0_5, u.is_alternate_art);
    }
    s
}

fn format_atlas_md(d: &AtlasPassivesDump) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# PoE2 1.0.0 Atlas Passives ({} nodes: {} Keystones, {} Notables, {} Small | PSG v{})\n", d.total_nodes, d.keystones, d.notables, d.small_passives, d.psg_version);
    let mut by_sub: BTreeMap<String, Vec<&AtlasNodeEntry>> = BTreeMap::new();
    for n in &d.nodes {
        by_sub.entry(n.atlas_subtree.clone()).or_default().push(n);
    }
    for (sub, list) in by_sub {
        let _ = writeln!(s, "## {sub} ({} nodes)", list.len());
        let _ = writeln!(s, "| Kind | Name | ID | Hash | Stats |");
        let _ = writeln!(s, "|---|---|---|---:|---|");
        for n in list {
            let _ = writeln!(
                s,
                "| {} | {} | `{}` | {} | {} |",
                n.kind,
                n.name,
                n.internal_id,
                n.hash,
                n.stats.join("; ").replace('|', "/")
            );
        }
        s.push('\n');
    }
    s
}

pub fn run_dump_lists(
    poe2_dir: &Path,
    schema_path: &Path,
    ref_pack_path: &Path,
    out_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(out_dir)?;
    let schema = SchemaFile::load(schema_path)?;
    let ref_pack = Pack::open(ref_pack_path)?;
    let idx = BundleIndex::open(poe2_dir)?;
    let mut codecs = BTreeMap::new();

    let needed = [
        "MonsterVarieties",
        "MonsterTypes",
        "MonsterResistances",
        "SpectreOverrides",
        "DefaultMonsterStats",
        "GrantedEffects",
        "SkillGems",
        "SupportGems",
        "SupportGemFamily",
        "GemEffects",
        "GrantedEffectsPerLevel",
        "GrantedEffectStatSets",
        "GrantedEffectStatSetsPerLevel",
        "GrantedEffectQualityStats",
        "ActiveSkills",
        "BaseItemTypes",
        "GemTags",
        "Stats",
        "CostTypes",
        "EffectivenessCostConstants",
        "UniqueStashLayout",
        "UniqueStashTypes",
        "Words",
        "UniqueMagesLegacy",
        "Mods",
        "Incursion2MutatedUniqueModsClient",
        "PassiveSkills",
        "AtlasPassiveSkillSubTrees",
    ];
    let tables = parse_selected_tables(&idx, &schema, &needed, &mut codecs)?;

    let skill_csd = CsdDatabase::load_from_bundle(&idx, "skill_stat_descriptions.csd", &mut codecs)?;
    let gem_csd = CsdDatabase::load_from_bundle(&idx, "gem_stat_descriptions.csd", &mut codecs)?;
    let active_gem_csd = CsdDatabase::load_from_bundle(&idx, "active_skill_gem_stat_descriptions.csd", &mut codecs)?;
    let stat_csd = CsdDatabase::load_from_bundle(&idx, "stat_descriptions.csd", &mut codecs)?;
    let atlas_csd = CsdDatabase::load_from_bundle(&idx, "atlas_stat_descriptions.csd", &mut codecs)?;
    let passive_csd = CsdDatabase::load_from_bundle(&idx, "passive_skill_stat_descriptions.csd", &mut codecs)?;

    // 1. Spectres
    let spectres = build_spectres_dump(&tables, &ref_pack)?;
    fs::write(out_dir.join("1_0_spectres.json"), serde_json::to_string_pretty(&spectres)? + "\n")?;
    fs::write(out_dir.join("1_0_spectres.md"), format_spectres_md(&spectres))?;
    println!("1. Spectres: {} total ({} NEW, {} CHANGED, {} REMOVED)", spectres.total_1_0, spectres.new_count, spectres.changed_count, spectres.removed_count);

    // 2. Support Gems & 3. Skill Gems
    let (supports, skills) = build_gems_dump(&tables, &[&skill_csd, &active_gem_csd, &gem_csd, &stat_csd], &ref_pack)?;
    fs::write(out_dir.join("1_0_support_gems.json"), serde_json::to_string_pretty(&supports)? + "\n")?;
    fs::write(out_dir.join("1_0_support_gems.md"), format_gems_md("Support Gems", &supports))?;
    fs::write(out_dir.join("1_0_skill_gems.json"), serde_json::to_string_pretty(&skills)? + "\n")?;
    fs::write(out_dir.join("1_0_skill_gems.md"), format_gems_md("Skill Gems", &skills))?;
    println!("2. Support Gems: {} total ({} NEW, {} CHANGED, {} REMOVED)", supports.total_1_0, supports.new_count, supports.changed_count, supports.removed_count);
    println!("3. Skill Gems:   {} total ({} NEW, {} CHANGED, {} REMOVED)", skills.total_1_0, skills.new_count, skills.changed_count, skills.removed_count);

    // 4. Uniques
    let uniques = build_uniques_dump(&tables, &[&stat_csd, &passive_csd, &skill_csd, &gem_csd], &ref_pack)?;
    fs::write(out_dir.join("1_0_uniques.json"), serde_json::to_string_pretty(&uniques)? + "\n")?;
    fs::write(out_dir.join("1_0_uniques.md"), format_uniques_md(&uniques))?;
    println!("4. Uniques:      {} distinct ({} NEW, {} EXISTING, {} REMOVED, {} client unique mods)", uniques.distinct_names, uniques.new_count, uniques.existing_count, uniques.removed_count, uniques.client_unique_mods.len());

    // 5. Atlas Passives
    let atlas = build_atlas_dump(&idx, &tables, &[&atlas_csd, &passive_csd, &stat_csd], &mut codecs)?;
    fs::write(out_dir.join("1_0_atlas_passives.json"), serde_json::to_string_pretty(&atlas)? + "\n")?;
    fs::write(out_dir.join("1_0_atlas_passives.md"), format_atlas_md(&atlas))?;
    println!("5. Atlas:        {} nodes ({} Keystones, {} Notables, {} Small)", atlas.total_nodes, atlas.keystones, atlas.notables, atlas.small_passives);

    Ok(())
}
