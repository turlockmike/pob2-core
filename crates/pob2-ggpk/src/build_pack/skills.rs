//! Skill gems, granted effects, per-level stats, and skill detail assembly.

use super::stat_sets::StatSetTables;
use super::stats::{build_cost_types, build_skill_type_id_map, build_skills_globals};
use crate::datc64::{
    BaseItemTypeRow, Dat64Table, GrantedEffectPerLevelRow, GrantedEffectRow, SkillGemRow,
};
use crate::diff::strip_ggg_markup;
use crate::semantics::{apply_skill_overlay, SemanticBundle};
use pob2_data::model::*;
use pob2_data::{Interner, Sym, Value};
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[allow(clippy::too_many_arguments)]
/// Colour of a gem by its dominant attribute requirement: 1 red, 2 green, 3 blue, 4 white
/// (upstream `Export/Scripts/skills.lua` `gemColor`).
fn gem_color(str_req: i32, dex_req: i32, int_req: i32) -> f64 {
    if str_req >= 50 {
        1.0
    } else if int_req >= 50 {
        3.0
    } else if dex_req >= 50 {
        2.0
    } else {
        4.0
    }
}

pub(super) fn build_skills_and_details(
    tables: &HashMap<String, Dat64Table>,
    base_rows: &[BaseItemTypeRow],
    gem_rows: &[SkillGemRow],
    ge_rows: &[GrantedEffectRow],
    gepl_rows: &[GrantedEffectPerLevelRow],
    semantics: Option<&SemanticBundle>,
    i: &mut Interner,
) -> Result<(SkillsSection, SkillDetailsSection, Vec<J>), String> {
    let stats_tbl = &tables["Stats"];
    let sgf_tbl = &tables["SupportGemFamily"];
    let sup_tbl = &tables["SupportGems"];
    let sg_tbl = &tables["SkillGems"];
    let ge_tbl = &tables["GrantedEffects"];
    let as_tbl = &tables["ActiveSkills"];
    let ast_tbl = &tables["ActiveSkillType"];
    let ct_tbl = &tables["CostTypes"];
    let gess_tbl = &tables["GrantedEffectStatSets"];
    let gesspl_tbl = &tables["GrantedEffectStatSetsPerLevel"];
    let geqs_tbl = &tables["GrantedEffectQualityStats"];
    let gemeff_tbl = &tables["GemEffects"];
    let gemtag_tbl = &tables["GemTags"];
    let iepl_tbl = &tables["ItemExperiencePerLevel"];

    let (cost_resources, costs_json_arr) = build_cost_types(ct_tbl, stats_tbl);

    // Canonical ActiveSkillType id lookup (pinned to parser-rules SkillType IDs across patches)
    let ast_id_by_row: Vec<String> = (0..ast_tbl.row_count)
        .map(|r| ast_tbl.get_str(r, "Id"))
        .collect();
    let (ast_row_to_id, skill_type_globals_map) = build_skill_type_id_map(ast_tbl);
    let ast_id = |r: usize| -> u32 { ast_row_to_id.get(r).copied().unwrap_or((r + 1) as u32) };
    let triggered_ast_row: Option<usize> = ast_id_by_row.iter().position(|s| s == "Triggered");

    // ItemExperiencePerLevel: (ItemExperienceType row) -> Vec<(Level, PlayerLevel)>
    let mut exp_req_by_type: HashMap<usize, BTreeMap<i32, i32>> = HashMap::new();
    for r in 0..iepl_tbl.row_count {
        if let Some(et) = iepl_tbl.get_key(r, "ItemExperienceType") {
            let lvl = iepl_tbl.get_i32(r, "Level");
            let plvl = iepl_tbl.get_i32(r, "PlayerLevel");
            exp_req_by_type.entry(et).or_default().insert(lvl, plvl);
        }
    }

    // SupportGems: SkillGem row -> (families, is_lineage)
    let mut fam_by_sg_row: HashMap<usize, (Vec<String>, bool)> = HashMap::new();
    for r in 0..sup_tbl.row_count {
        if let Some(sg_row) = sup_tbl.get_key(r, "SkillGem") {
            let fams: Vec<String> = sup_tbl
                .get_key_list(r, "Family")
                .into_iter()
                .filter(|&fr| fr < sgf_tbl.row_count)
                .map(|fr| sgf_tbl.get_str(fr, "Id"))
                .collect();
            let lineage = sup_tbl.get_bool(r, "Lineage");
            fam_by_sg_row.insert(sg_row, (fams, lineage));
        }
    }

    // GrantedEffectQualityStats: GrantedEffect row -> (qualityStats, altQualityStats)
    let mut qual_by_ge: HashMap<usize, (Vec<J>, Vec<J>)> = HashMap::new();
    for r in 0..geqs_tbl.row_count {
        let Some(ge_r) = geqs_tbl.get_key(r, "GrantedEffect") else {
            continue;
        };
        let gs = geqs_tbl.get_key_list(r, "GrantedStats");
        let gv = geqs_tbl.get_i32_list(r, "StatValues");
        let mut q_arr = Vec::new();
        for (idx, &srow) in gs.iter().enumerate() {
            if srow < stats_tbl.row_count {
                let sid = stats_tbl.get_str(srow, "Id");
                let val = f64::from(gv.get(idx).copied().unwrap_or(0)) / 1000.0;
                q_arr.push(json!([sid, val]));
            }
        }
        let als = geqs_tbl.get_key_list(r, "AltStats");
        let alv = geqs_tbl.get_i32_list(r, "AltStatValues");
        let mut aq_arr = Vec::new();
        for (idx, &srow) in als.iter().enumerate() {
            if srow < stats_tbl.row_count {
                let sid = stats_tbl.get_str(srow, "Id");
                let val = f64::from(alv.get(idx).copied().unwrap_or(0)) / 1000.0;
                aq_arr.push(json!([sid, val]));
            }
        }
        qual_by_ge.insert(ge_r, (q_arr, aq_arr));
    }

    // GrantedEffectStatSetsPerLevel grouped by GrantedEffectStatSets row
    let mut gesspl_by_set: HashMap<usize, Vec<usize>> = HashMap::new();
    for r in 0..gesspl_tbl.row_count {
        if let Some(ss_r) = gesspl_tbl.get_key(r, "GrantedEffectStatSets") {
            gesspl_by_set.entry(ss_r).or_default().push(r);
        }
    }

    // GrantedEffectsPerLevel grouped by GrantedEffect row
    let mut gepl_by_ge: HashMap<usize, Vec<&GrantedEffectPerLevelRow>> =
        HashMap::new();
    for row in gepl_rows {
        if let Some(ge_r) = row.granted_effect {
            gepl_by_ge.entry(ge_r).or_default().push(row);
        }
    }

    // Link SkillGems -> GemEffects -> GrantedEffects (`gems` + per-GE gem metadata)
    struct GemLinkMeta {
        exp_type: Option<usize>,
        display_name: String,
        families: Vec<String>,
        is_lineage: bool,
        is_legacy: bool,
        color: f64,
    }
    let mut sg_info_by_ge: HashMap<usize, GemLinkMeta> = HashMap::new();
    let mut gems: Vec<Gem> = Vec::new();
    for g in gem_rows {
        let Some(br) = g.base_item_type else {
            continue;
        };
        let Some(bit) = base_rows.get(br) else {
            continue;
        };
        let raw_nm = strip_ggg_markup(&bit.name);
        if bit.id.is_empty()
            || raw_nm.is_empty()
            || raw_nm.starts_with("[DNT")
            || raw_nm.starts_with("[UNUSED")
        {
            continue;
        }
        let (fams_str, is_lineage) = fam_by_sg_row
            .get(&g.row)
            .cloned()
            .unwrap_or_else(|| (Vec::new(), false));
        // In PoE2 1.0, removed/legacy/unreleased support gems remain in `SkillGems.datc64`
        // for backwards compatibility with Standard items, but have empty `CraftingTypes` and
        // `Lineage = false` (e.g. Fire Penetration II, Bleed I-IV, Armour Break I-III, DNT-*).
        let is_legacy =
            g.is_support && sg_tbl.get_key_list(g.row, "CraftingTypes").is_empty() && !is_lineage;
        let color = gem_color(g.str_req, g.dex_req, g.int_req);
        let fams: Vec<Sym> = fams_str.iter().map(|s| i.intern(s)).collect();
        let exp_type = sg_tbl.get_key(g.row, "GemLevelProgression");
        let gem_eff_rows = sg_tbl.get_key_list(g.row, "GemEffects");
        let primary_geff = gem_eff_rows
            .first()
            .copied()
            .filter(|&r| r < gemeff_tbl.row_count);

        let (variant_id_str, primary_ge_id, add_ge_ids, gem_tags, disp_order, display_nm, base_type_nm) =
            if let Some(eff_r) = primary_geff {
                let eff_id = gemeff_tbl.get_str(eff_r, "Id");
                let eff_name = strip_ggg_markup(&gemeff_tbl.get_str(eff_r, "Name"));
                let ge_row_opt = gemeff_tbl.get_key(eff_r, "GrantedEffect");
                let ge_id = ge_row_opt
                    .and_then(|gr| ge_rows.get(gr))
                    .map(|gr| gr.id.clone())
                    .unwrap_or_else(|| bit.id.clone());
                let add_ids: Vec<String> = gemeff_tbl
                    .get_key_list(eff_r, "AdditionalGrantedEffects")
                    .into_iter()
                    .filter_map(|gr| ge_rows.get(gr))
                    .map(|gr| gr.id.clone())
                    .collect();
                let mut tags_vec: Vec<String> = gemeff_tbl
                    .get_key_list(eff_r, "Tags")
                    .into_iter()
                    .filter(|&tr| tr < gemtag_tbl.row_count)
                    .map(|tr| gemtag_tbl.get_str(tr, "Id").to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                if g.is_support && !tags_vec.iter().any(|t| t == "support") {
                    tags_vec.push("support".into());
                }
                if is_lineage && !tags_vec.iter().any(|t| t == "lineage") {
                    tags_vec.push("lineage".into());
                }
                if is_legacy && !tags_vec.iter().any(|t| t == "legacy") {
                    tags_vec.push("legacy".into());
                }
                let order = gemeff_tbl.get_i32_list(eff_r, "GrantedEffectDisplayOrder");
                let active_display = ge_row_opt
                    .and_then(|gr| ge_tbl.get_key(gr, "ActiveSkill"))
                    .filter(|&ar| ar < as_tbl.row_count)
                    .map(|ar| strip_ggg_markup(&as_tbl.get_str(ar, "DisplayName")))
                    .filter(|s| !s.is_empty());
                let named_by_effect = !eff_name.is_empty();
                let nm_clean = if g.is_support && bit.id != "Metadata/Items/Gems/SupportGemBarrage"
                {
                    raw_nm.strip_suffix(" Support").unwrap_or(&raw_nm).to_string()
                } else if let Some(ad) = active_display
                    .as_ref()
                    .filter(|s| s.starts_with("Spectre:") || s.starts_with("Companion:"))
                {
                    ad.clone()
                } else if !eff_name.is_empty() {
                    eff_name
                } else if let Some(ad) = &active_display {
                    ad.clone()
                } else {
                    raw_nm.clone()
                };
                if let Some(gr) = ge_row_opt {
                    sg_info_by_ge
                        .entry(gr)
                        .and_modify(|m| m.is_legacy &= is_legacy)
                        .or_insert_with(|| GemLinkMeta {
                            exp_type,
                            display_name: nm_clean.clone(),
                            families: fams_str.clone(),
                            is_lineage,
                            is_legacy,
                            color,
                        });
                }
                for agr in gemeff_tbl.get_key_list(eff_r, "AdditionalGrantedEffects") {
                    sg_info_by_ge
                        .entry(agr)
                        .and_modify(|m| m.is_legacy &= is_legacy)
                        .or_insert_with(|| GemLinkMeta {
                            exp_type,
                            display_name: nm_clean.clone(),
                            families: fams_str.clone(),
                            is_lineage,
                            is_legacy,
                            color,
                        });
                }
                // The gem is named after its item; only the skill it grants uses the active skill's
                // name (item "Skeletal Warrior", skill "Skeletal Warrior Minion").
                let gem_name = if g.is_support || named_by_effect || nm_clean.starts_with("Spectre:") || nm_clean.starts_with("Companion:") {
                    nm_clean
                } else {
                    raw_nm.strip_suffix(" Support").unwrap_or(&raw_nm).to_string()
                };
                (
                    if eff_id.is_empty() { bit.id.clone() } else { eff_id },
                    ge_id,
                    add_ids,
                    tags_vec,
                    order,
                    gem_name,
                    raw_nm.clone(),
                )
            } else {
                let nm_clean = if g.is_support && bit.id != "Metadata/Items/Gems/SupportGemBarrage"
                {
                    raw_nm.strip_suffix(" Support").unwrap_or(&raw_nm).to_string()
                } else {
                    raw_nm.clone()
                };
                let mut tags_vec = if g.is_support {
                    vec!["support".into()]
                } else {
                    Vec::new()
                };
                if is_lineage {
                    tags_vec.push("lineage".into());
                }
                if is_legacy {
                    tags_vec.push("legacy".into());
                }
                (
                    bit.id.clone(),
                    bit.id.clone(),
                    Vec::new(),
                    tags_vec,
                    Vec::new(),
                    nm_clean,
                    raw_nm.clone(),
                )
            };

        let extra = if disp_order.is_empty() {
            Value::Null
        } else {
            Value::from_json(&json!({ "grantedEffectDisplayOrder": disp_order }), i)
        };
        let id_sym = i.intern(&bit.id);
        // The client's own string is "Spectre: {0} ".
        let name_sym = i.intern(display_nm.trim());
        let base_type_sym = i.intern(&base_type_nm);
        let variant_sym = i.intern(&variant_id_str);
        let ge_sym = i.intern(&primary_ge_id);
        gems.push(Gem {
            id: id_sym,
            name: name_sym,
            base_type_name: Some(base_type_sym),
            game_id: id_sym,
            variant_id: variant_sym,
            granted_effect_id: ge_sym,
            additional_granted_effects: add_ge_ids.iter().map(|s| i.intern(s)).collect(),
            additional_stat_sets: Vec::new(),
            support: g.is_support,
            tags: gem_tags.iter().map(|s| i.intern(s)).collect(),
            gem_type: None,
            tag_string: None,
            gem_family: fams,
            req_str: f64::from(g.str_req),
            req_dex: f64::from(g.dex_req),
            req_int: f64::from(g.int_req),
            tier: f64::from(g.tier),
            natural_max_level: 20.0,
            extra,
        });
    }
    gems.sort_by(|a, b| i.get(a.id).cmp(i.get(b.id)));
    gems.dedup_by(|a, b| a.id == b.id);

    // EffectivenessCostConstants lookup (`skills.lua:627`: FloatStatsValues / InterpolationBases.Value)
    let ecc_tbl = &tables["EffectivenessCostConstants"];
    let ecc_vals: Vec<f64> = (0..ecc_tbl.row_count)
        .map(|r| f64::from(ecc_tbl.get_f32(r, "Value")))
        .collect();
    let set_tables = StatSetTables {
        sets: gess_tbl,
        per_level: gesspl_tbl,
        stats: stats_tbl,
        labels: &tables["GrantedEffectLabels"],
        rows_by_set: &gesspl_by_set,
        effectiveness: &ecc_vals,
    };
    let set_row_by_id: HashMap<String, usize> = (0..gess_tbl.row_count).map(|r| (gess_tbl.get_str(r, "Id"), r)).collect();

    let skill_allow: Option<BTreeSet<&str>> = semantics
        .filter(|sem| !sem.skill_allowlist.is_empty())
        .map(|sem| sem.skill_allowlist.iter().map(String::as_str).collect());
    let mut skills_with_details: Vec<(Skill, Value)> = Vec::with_capacity(ge_rows.len());
    for ge in ge_rows {
        if ge.id.is_empty() {
            continue;
        }
        if let Some(allow) = &skill_allow {
            if !allow.contains(ge.id.as_str()) && !sg_info_by_ge.contains_key(&ge.row) {
                continue;
            }
        }
        let id_sym = i.intern(&ge.id);
        let active_row = ge_tbl
            .get_key(ge.row, "ActiveSkill")
            .filter(|&ar| ar < as_tbl.row_count);
        let active_name = active_row
            .map(|ar| strip_ggg_markup(&as_tbl.get_str(ar, "DisplayName")))
            .filter(|s| !s.is_empty());
        let sg_meta = sg_info_by_ge.get(&ge.row);
        let display_name = active_name
            .clone()
            .or_else(|| sg_meta.map(|m| m.display_name.clone()))
            .unwrap_or_else(|| ge.id.clone());
        let name_sym = i.intern(&display_name);

        let cost_type_rows = ge_tbl.get_key_list(ge.row, "CostType");
        let exp_req_map = sg_meta
            .and_then(|m| m.exp_type)
            .and_then(|et| exp_req_by_type.get(&et));

        let mut primary_spl_by_lvl: HashMap<i32, usize> = HashMap::new();
        if let Some(ss_r) = ge.stat_set.filter(|&r| r < gess_tbl.row_count) {
            if let Some(spls) = gesspl_by_set.get(&ss_r) {
                for &sr in spls {
                    primary_spl_by_lvl.insert(gesspl_tbl.get_i32(sr, "GemLevel"), sr);
                }
            }
        }

        let mut levels_obj = Map::new();
        let mut level_count = 0u32;
        if let Some(rows) = gepl_by_ge.get(&ge.row) {
            let mut sorted_rows = rows.clone();
            sorted_rows.sort_by_key(|r| r.level);
            let mut prev_lvl_req = 0i32;
            for (idx, row) in sorted_rows.iter().enumerate() {
                let lvl_key = if row.level > 0 { row.level } else { (idx + 1) as i32 };
                level_count += 1;
                let mut lo = Map::new();
                let req = exp_req_map
                    .and_then(|m| m.get(&lvl_key).copied())
                    .unwrap_or(0)
                    .max(prev_lvl_req);
                prev_lvl_req = req;
                lo.insert("levelRequirement".into(), json!(req));
                let mut cost_obj = Map::new();
                for (ci, &ct_row) in cost_type_rows.iter().enumerate() {
                    if let Some(res_name) = cost_resources.get(ct_row) {
                        if let Some(&amt) = row.cost_amounts.get(ci) {
                            // A cost of 0 is still a cost: added costs apply to it.
                            cost_obj.insert(res_name.clone(), json!(amt));
                        }
                    }
                }
                if row.vaal_souls != 0 {
                    cost_obj.insert("Soul".into(), json!(row.vaal_souls));
                }
                if !cost_obj.is_empty() {
                    lo.insert("cost".into(), J::Object(cost_obj));
                }
                if row.spirit_reservation != 0 {
                    lo.insert("spiritReservationFlat".into(), json!(row.spirit_reservation));
                }
                if row.reservation_multiplier != 0 && row.reservation_multiplier != 100 {
                    lo.insert(
                        "reservationMultiplier".into(),
                        json!(row.reservation_multiplier - 100),
                    );
                }
                if row.cost_multiplier != 0 && row.cost_multiplier != 100 {
                    lo.insert("manaMultiplier".into(), json!(row.cost_multiplier - 100));
                }
                if row.cooldown != 0 {
                    lo.insert("cooldown".into(), json!(f64::from(row.cooldown) / 1000.0));
                }
                if row.stored_uses != 0 {
                    lo.insert("storedUses".into(), json!(row.stored_uses));
                }
                if row.attack_speed_multiplier != 0 {
                    lo.insert(
                        "attackSpeedMultiplier".into(),
                        json!(row.attack_speed_multiplier),
                    );
                }
                if row.additional_attack_time != 0 {
                    lo.insert("additionalAttackTime".into(), json!(f64::from(row.additional_attack_time) / 1000.0));
                }
                if row.attack_time != 0 {
                    lo.insert("attackTime".into(), json!(row.attack_time));
                }
                if row.pvp_damage_multiplier != 0 {
                    lo.insert(
                        "PvPDamageMultiplier".into(),
                        json!(row.pvp_damage_multiplier),
                    );
                }
                if let Some(&sr) = primary_spl_by_lvl.get(&lvl_key) {
                    for column in ["AttackCritChance", "OffhandCritChance"] {
                        let crit = gesspl_tbl.get_i32(sr, column);
                        if crit != 0 {
                            lo.insert("critChance".into(), json!(f64::from(crit) / 100.0));
                        }
                    }
                    let bm = gesspl_tbl.get_i32(sr, "BaseMultiplier");
                    if bm != 0 {
                        lo.insert("baseMultiplier".into(), json!(f64::from(bm + 10000) / 10000.0));
                    }
                }
                levels_obj.insert(lvl_key.to_string(), J::Object(lo));
            }
        }

        let mut detail_map = Map::new();
        detail_map.insert("name".into(), json!(display_name));
        if ge.is_support {
            detail_map.insert("support".into(), json!(true));
            let req_types: Vec<u32> = ge_tbl
                .get_key_list(ge.row, "SupportTypes")
                .into_iter()
                .map(ast_id)
                .collect();
            let add_rows = ge_tbl.get_key_list(ge.row, "AddTypes");
            let is_trigger = triggered_ast_row.is_some_and(|tr| add_rows.contains(&tr));
            let add_types: Vec<u32> = add_rows.into_iter().map(ast_id).collect();
            let exc_types: Vec<u32> = ge_tbl
                .get_key_list(ge.row, "ExcludeTypes")
                .into_iter()
                .map(ast_id)
                .collect();
            detail_map.insert("requireSkillTypes".into(), json!(req_types));
            detail_map.insert("addSkillTypes".into(), json!(add_types));
            detail_map.insert("excludeSkillTypes".into(), json!(exc_types));
            if is_trigger {
                detail_map.insert("isTrigger".into(), json!(true));
            }
            if ge_tbl.get_bool(ge.row, "SupportGemsOnly") {
                detail_map.insert("supportGemsOnly".into(), json!(true));
            }
            if ge_tbl.get_bool(ge.row, "IgnoreMinionTypes") {
                detail_map.insert("ignoreMinionTypes".into(), json!(true));
            }
            if let Some(m) = sg_meta {
                if !m.families.is_empty() {
                    detail_map.insert("gemFamily".into(), json!(m.families));
                }
                if m.is_lineage {
                    detail_map.insert("isLineage".into(), json!(true));
                }
                if m.is_legacy {
                    detail_map.insert("legacy".into(), json!(true));
                }
            }
        } else {
            detail_map.insert("castTime".into(), json!(f64::from(ge.cast_time) / 1000.0));
            if ge_tbl.get_bool(ge.row, "CannotBeSupported") {
                detail_map.insert("cannotBeSupported".into(), json!(true));
            }
            if let Some(ar) = active_row {
                let mut st_obj = Map::new();
                for tr in as_tbl.get_key_list(ar, "SkillTypes") {
                    st_obj.insert(ast_id(tr).to_string(), json!(true));
                }
                detail_map.insert("skillTypes".into(), J::Object(st_obj));
                let m_rows = as_tbl.get_key_list(ar, "MinionSkillTypes");
                if !m_rows.is_empty() {
                    let mut mt_obj = Map::new();
                    for tr in m_rows {
                        mt_obj.insert(ast_id(tr).to_string(), json!(true));
                    }
                    detail_map.insert("minionSkillTypes".into(), J::Object(mt_obj));
                }
                let totem = as_tbl.get_i32(ar, "SkillTotem");
                if (0..25).contains(&totem) {
                    detail_map.insert("skillTotemId".into(), json!(totem));
                }
                let as_id = as_tbl.get_str(ar, "Id").to_ascii_lowercase();
                if as_id.contains("spectre") || as_id.contains("tame_beast") {
                    detail_map.insert("minionList".into(), json!([]));
                }
            }
        }
        if let Some((q, aq)) = qual_by_ge.get(&ge.row) {
            if !q.is_empty() {
                detail_map.insert("qualityStats".into(), J::Array(q.clone()));
            }
            if !aq.is_empty() {
                detail_map.insert("altQualityStats".into(), J::Array(aq.clone()));
            }
        }
        detail_map.insert("levels".into(), J::Object(levels_obj));

        let overlay = semantics.and_then(|sem| sem.skill_overlays.get(&ge.id));
        let primary = ge.stat_set.filter(|&r| r < gess_tbl.row_count);
        // Saved builds pick a stat set by its position in PathOfBuilding's list, which can leave
        // out sets the game has.
        let set_rows: Vec<usize> = match overlay.filter(|ov| !ov.stat_set_ids.is_empty()) {
            Some(ov) => ov
                .stat_set_ids
                .iter()
                .map(|id| set_row_by_id.get(id).copied().ok_or_else(|| format!("stat set {id} of {} is not in GrantedEffectStatSets", ge.id)))
                .collect::<Result<_, _>>()?,
            None if semantics.is_some() => primary.into_iter().collect(),
            None => primary.into_iter().chain(ge_tbl.get_key_list(ge.row, "AdditionalStatSets").into_iter().filter(|&r| r < gess_tbl.row_count)).collect(),
        };
        let stat_sets_arr: Vec<J> = set_rows.iter().enumerate().map(|(n, &r)| set_tables.json(r, (n > 0).then(|| set_rows[0]), &display_name)).collect();
        let stat_set_count = stat_sets_arr.len() as u32;
        if !stat_sets_arr.is_empty() {
            detail_map.insert("statSets".into(), J::Array(stat_sets_arr));
        }

        let skill_types_ids: Vec<u32> = active_row
            .map(|ar| {
                as_tbl
                    .get_key_list(ar, "SkillTypes")
                    .into_iter()
                    .map(ast_id)
                    .collect()
            })
            .unwrap_or_default();

        let mut sk_hooks: Vec<Sym> = Vec::new();
        let mut sk_minion_list: Vec<Sym> = Vec::new();
        let mut sk_name_sym = name_sym;
        if let Some(sem) = semantics {
            if let Some(ov) = sem.skill_overlays.get(&ge.id) {
                let h = apply_skill_overlay(&mut detail_map, ov);
                sk_hooks = h.iter().map(|s| i.intern(s)).collect();
                if let Some(ml) = &ov.minion_list {
                    sk_minion_list = ml.iter().map(|s| i.intern(s)).collect();
                }
                if let Some(nm) = &ov.name_override {
                    sk_name_sym = i.intern(nm);
                } else if let Some(nm) = ov.fallback_name.as_ref().filter(|_| unusable_name(&display_name, &ge.id)) {
                    sk_name_sym = i.intern(nm);
                    detail_map.insert("name".into(), J::String(nm.clone()));
                }
            }
        }

        let color = sg_meta.map(|m| m.color);
        if let Some(c) = color {
            detail_map.insert("color".into(), json!(c));
        }
        let detail = Value::from_json(&J::Object(detail_map), i);
        let sk = Skill {
            id: id_sym,
            name: sk_name_sym,
            file: None,
            support: ge.is_support,
            hidden: sg_meta.is_none(),
            color,
            cast_time: (!ge.is_support).then(|| f64::from(ge.cast_time) / 1000.0),
            skill_types: skill_types_ids,
            minion_list: sk_minion_list,
            hooks: sk_hooks,
            level_count,
            stat_set_count,
        };
        skills_with_details.push((sk, detail));
    }
    if let Some(sem) = semantics {
        let existing_sk: BTreeSet<String> = skills_with_details
            .iter()
            .map(|(sk, _)| i.get(sk.id).to_string())
            .collect();
        for (syn_id, syn_detail) in &sem.synthetic_skills {
            if existing_sk.contains(syn_id) {
                continue;
            }
            let id_sym = i.intern(syn_id);
            let nm = syn_detail
                .get("name")
                .and_then(J::as_str)
                .unwrap_or(syn_id.as_str());
            let name_sym = i.intern(nm);
            let hooks: Vec<Sym> = sem
                .skill_overlays
                .get(syn_id)
                .map(|ov| ov.hooks.iter().map(|s| i.intern(s)).collect())
                .unwrap_or_default();
            let minion_list: Vec<Sym> = sem
                .skill_overlays
                .get(syn_id)
                .and_then(|ov| ov.minion_list.as_ref())
                .map(|ml| ml.iter().map(|s| i.intern(s)).collect())
                .unwrap_or_default();
            let lvl_count = syn_detail
                .get("levels")
                .and_then(J::as_object)
                .map(Map::len)
                .unwrap_or(0) as u32;
            let ss_count = syn_detail
                .get("statSets")
                .and_then(J::as_array)
                .map(Vec::len)
                .unwrap_or(0) as u32;
            let detail = Value::from_json(syn_detail, i);
            let sk = Skill {
                id: id_sym,
                name: name_sym,
                file: None,
                support: syn_detail.get("support").and_then(J::as_bool).unwrap_or(false),
                hidden: syn_detail.get("hidden").and_then(J::as_bool).unwrap_or(false),
                color: None,
                cast_time: syn_detail.get("castTime").and_then(J::as_f64),
                skill_types: Vec::new(),
                minion_list,
                hooks,
                level_count: lvl_count,
                stat_set_count: ss_count,
            };
            skills_with_details.push((sk, detail));
        }
    }
    skills_with_details.sort_by(|a, b| i.get(a.0.id).cmp(i.get(b.0.id)));
    skills_with_details.dedup_by(|a, b| a.0.id == b.0.id);
    let (skills, details): (Vec<Skill>, Vec<Value>) = skills_with_details.into_iter().unzip();

    let skills_globals = build_skills_globals(skill_type_globals_map, i);
    let skills_section = SkillsSection {
        gems,
        skills,
        globals: skills_globals,
    };
    let stat_map = match semantics {
        Some(sem) if !sem.skill_stat_map.is_empty() => {
            let m: Map<String, J> = sem
                .skill_stat_map
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            Value::from_json(&J::Object(m), i)
        }
        _ => Value::Null,
    };
    let skill_details = SkillDetailsSection { details, stat_map };
    Ok((skills_section, skill_details, costs_json_arr))
}

/// The client has no display name for this skill (monster attacks: the ID is all there is), or only
/// a template such as `Command: {0}` or `Cloud of Vipers (<<support_context_attack>>)`.
fn unusable_name(name: &str, id: &str) -> bool {
    name.is_empty() || name == id || name.contains("{0}") || name.contains("<<")
}

#[cfg(test)]
mod tests {
    use super::gem_color;

    #[test]
    fn gem_colour_follows_the_dominant_attribute() {
        assert_eq!(gem_color(100, 0, 0), 1.0);
        assert_eq!(gem_color(0, 100, 0), 2.0);
        assert_eq!(gem_color(0, 50, 50), 3.0);
        assert_eq!(gem_color(0, 0, 0), 4.0);
    }
}
