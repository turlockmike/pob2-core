//! Upgrade sweeps over CAP-09 §4 overlays: anoint, support gem, item, rune and config sensitivity
//! comparisons (CAP-09 §9).

use std::collections::BTreeSet;

use pob2_data::{Diagnostic, Severity};
use pob2_model::ConfigValue;
use serde_json::json;

use super::candidates::{lua_num, main_tree};
use super::node_power::{rank_key, stat_plan};
use super::{cancelled, par_run, thread_count, UpgradeCandidate, UpgradeKind, UpgradeResult, UpgradeRow, UpgradeSpec, BOSS_VALUES};
use crate::overlay::{whatif, Engine, OverlayEdit, WhatifOptions};
use crate::perform::{evaluate_env, PerformOptions};
use crate::skills::{can_support, resolve_skills, SkillContext, SkillOptions, SupportTarget};
use crate::snapshot::BaseSnapshot;
use crate::CAP09;

/// Tie-break key of an upgrade row: numeric ids compare as numbers (anoint node ids), else as
/// strings (oracle `id ASC`).
fn id_order(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        _ => a.cmp(b),
    }
}

/// Evaluate upgrade candidates in parallel (one [`whatif`] each), rank by `rank_stat` delta
/// (value DESC, id ASC). Rejected overlays are reported as diagnostics and counted in `skipped`.
pub fn upgrade_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, kind: UpgradeKind, cands: &[UpgradeCandidate], spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let mut stats: Vec<String> = if spec.stats.is_empty() { crate::overlay::DEFAULT_STATS.iter().map(|s| s.to_string()).collect() } else { spec.stats.clone() };
    if !stats.contains(&spec.rank_stat) {
        stats.push(spec.rank_stat.clone());
    }
    // Request-level selector errors surface once, before any work.
    stat_plan(snap, &stats, spec.fulldps)?;
    let opts = WhatifOptions { stats: stats.clone(), fulldps: spec.fulldps, ehp: None, scorecard: spec.scorecard, debug_verify: false };
    let slots = par_run(cands.len(), thread_count(spec.threads), &spec.control, |i| whatif(eng, snap, &cands[i].edits, &opts));
    let mut rows = Vec::new();
    let mut diagnostics = Vec::new();
    let (mut evals, mut skipped) = (0u64, 0u64);
    for (c, s) in cands.iter().zip(slots) {
        match s {
            None => {}
            Some(Err(d)) => {
                skipped += 1;
                diagnostics.push(Diagnostic { severity: Severity::Warning, ..d }.with_data(json!({ "candidate": c.id })));
            }
            Some(Ok(r)) => {
                evals += 1;
                let requirements: Vec<String> = r.red_flags.iter().filter(|f| f.code == "attribute_unmet").filter_map(|f| f.stat.clone()).collect();
                rows.push(UpgradeRow {
                    id: Some(c.id.clone()),
                    label: c.label.clone(),
                    value: r.delta.get(&spec.rank_stat).copied().flatten(),
                    rank: None,
                    stats: Some(stats.clone()),
                    before: Some(r.before),
                    after: Some(r.after),
                    delta: r.delta,
                    pct: r.pct,
                    scorecard: r.scorecard,
                    red_flags: Some(r.red_flags),
                    edits: c.edits.clone(),
                    recipe: c.recipe.clone(),
                    requirements_failed: (!requirements.is_empty()).then_some(requirements),
                });
            }
        }
    }
    let partial = evals + skipped < cands.len() as u64;
    if partial {
        diagnostics.push(cancelled((evals + skipped) as usize, cands.len()));
    }
    rows.sort_by(|a, b| rank_key(b.value).total_cmp(&rank_key(a.value)).then_with(|| id_order(a.id.as_deref().unwrap_or(""), b.id.as_deref().unwrap_or(""))));
    for (i, r) in rows.iter_mut().enumerate() {
        r.rank = Some(i as u32 + 1);
    }
    if let Some(l) = spec.limit {
        rows.truncate(l);
    }
    Ok(UpgradeResult { kind: kind.as_str().into(), stat: spec.rank_stat.clone(), rows, candidates: cands.len() as u64, evals, skipped: (skipped > 0).then_some(skipped), partial: partial.then_some(true), diagnostics })
}

/// Instill notables (non-empty `recipe`) that are neither allocated nor granted, id ASC (oracle
/// `anoint_pool`).
pub fn anoint_pool(snap: &BaseSnapshot) -> Vec<u32> {
    let t = main_tree(snap);
    let g = &t.ctx.graph;
    let mut ids: Vec<u32> = (0..g.len() as u32).filter(|&i| !g.node(i).recipe.is_empty() && !t.is_allocated(i) && !t.is_granted(i) && !snap.granted_ids.contains(&g.hash(i))).map(|i| g.hash(i)).collect();
    ids.sort_unstable();
    ids
}

/// CAP-09 §9 anoint ranking: one `grant_passive` per pool notable (or the explicit `ids`, or
/// `sample` evenly spaced over the id-sorted pool: `pool[floor(k · |pool| / n)]`).
pub fn anoint_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, ids: Option<&[u32]>, sample: Option<usize>, spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let pool = anoint_pool(snap);
    let ids: Vec<u32> = match ids {
        Some(v) => v.to_vec(),
        None => {
            let n = sample.unwrap_or(pool.len()).min(pool.len());
            (0..n).map(|k| pool[k * pool.len() / n]).collect()
        }
    };
    let g = &eng.tree.ctx.graph;
    let cands: Vec<UpgradeCandidate> = ids
        .iter()
        .map(|&h| {
            let n = g.index(h).map(|i| g.node(i));
            UpgradeCandidate { id: h.to_string(), label: n.map(|n| n.name.clone()).unwrap_or_default(), edits: vec![OverlayEdit::GrantPassive { node: h }], recipe: Some(n.map(|n| n.recipe.clone()).unwrap_or_default()) }
        })
        .collect();
    upgrade_sweep(eng, snap, UpgradeKind::Anoint, &cands, spec)
}

/// The support gems a socket group could take (oracle `support_sweep` enumeration).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SupportPool {
    /// Eligible support names, name ASC (truncated to `limit`).
    pub names: Vec<String>,
    /// Supports no active skill of the group can take (never evaluated).
    pub skipped: usize,
    /// Supports already socketed in the group.
    pub already_socketed: usize,
}

/// Returns true for GGG internal placeholder / Do-Not-Translate support gems leaked into raw packs
/// (e.g. `"DNT-UNUSED Spiral Projectiles I"`, `"DNT Arbiters Calling"`, `"[DNT] ..."`).
fn is_placeholder_support_name(name: &str) -> bool {
    let trimmed = name.trim();
    let upper = trimmed.to_ascii_uppercase();
    upper == "DNT"
        || upper.starts_with("DNT ")
        || upper.starts_with("DNT-")
        || upper.starts_with("[DNT]")
        || upper.contains("UNUSED")
}

/// Lineage support gems removed from the live PoE2 1.0 (`Conquerors of Wraeclast`) drop pool
/// (still present in raw GGPK data for Standard character import, so never offer them in 1.0 sweeps).
pub(crate) fn is_removed_1_0_support(name: &str) -> bool {
    matches!(
        name.trim(),
        "Brutus' Brain" | "Catha's Brilliance"
    )
}

/// PoE2 1.0 supports verified in-game to be non-socketable on Minion / Spectre skills even when
/// generic `minionSkillTypes` overlap (`Hyrri's Draw` is Bow-Attacks-only; `Sevira's Devotion`
/// cannot socket into Minions in-game). Still allowed on non-minion player skills!
pub(crate) fn is_minion_ineligible_1_0_support(name: &str) -> bool {
    matches!(
        name.trim(),
        "Hyrri's Draw" | "Sevira's Devotion"
    )
}

/// Support gems the gem selector lists (support effect, not item- or tree-granted, not legacy), name ASC,
/// with CAP-06 eligibility (`can_support`) against the group's active skills.
pub fn support_pool(eng: &Engine<'_>, snap: &BaseSnapshot, group: u32, limit: Option<usize>) -> Result<SupportPool, Diagnostic> {
    let doc = &snap.doc;
    let groups = doc.groups();
    let grp = groups.get((group as usize).wrapping_sub(1)).ok_or_else(|| Diagnostic::error("overlay.invalid_edit", CAP09, "overlay", format!("no socket group {group}")))?;
    let cat = eng.cat;
    let rules = snap.opts.build.perform.rules.unwrap_or_else(|| eng.game.default_rules());
    let is_v1 = rules.is_1_0();
    let present: BTreeSet<String> = grp.gems.iter().filter_map(|g| g.gem_id.as_deref().and_then(|id| cat.gems.get(id)).map(|d| d.name.clone()).or_else(|| (!g.name_spec.is_empty()).then(|| g.name_spec.clone()))).collect();
    let ws = snap.weapon_set.clamp(1, 2);
    let set = &snap.sets[usize::from(ws - 1)];
    let env = evaluate_env(eng.game, doc, &set.tree_input, &snap.config, &set.equipment, &PerformOptions::default());
    let sopts = SkillOptions { weapon_set: Some(ws), main_socket_group: snap.opts.main_socket_group, ..Default::default() };
    let ss = resolve_skills(&SkillContext { catalog: cat, game: eng.game }, doc, &set.equipment, &env.player, &sopts);
    let actives = ss.group(group as usize);
    let all_minion_actives = !actives.is_empty()
        && actives.iter().all(|a| {
            a.has_type(cat, "Minion")
                || a.has_type(cat, "CreatesMinion")
                || a.has_type(cat, "CreatesUndeadMinion")
                || a.effect.id.starts_with("SummonSpectre")
        });
    let mut list: Vec<(&str, &str)> = cat
        .gems
        .values()
        .filter_map(|g| {
            let e = cat.effect(&g.granted_effect_id)?;
            let keep = e.support
                && !e.from_item
                && !e.from_tree
                && !is_placeholder_support_name(&g.name)
                && (eng.game.pob_model
                    || !(e.legacy
                        || g.has_tag("legacy")
                        || (is_v1 && is_removed_1_0_support(&g.name))
                        || (is_v1 && all_minion_actives && is_minion_ineligible_1_0_support(&g.name))));
            keep.then_some((g.name.as_str(), g.id.as_str()))
        })
        .collect();
    list.sort();
    // A gem is added by name, so gems that share one are a single candidate.
    list.dedup_by_key(|x| x.0);
    // Precompute resolved minion/spectre/beast sub-skill effects and unioned skill types per active
    // skill so supports valid for a Spectre's or Beast's `skill_list` sub-skills (e.g. Attack /
    // Projectile / Spell / Area / Strike) are never wrongly excluded by the generic summoning gem.
    // 1.0 rules only: the 0.5 pool is PoB2's `canGrantedEffectSupportActiveSkill` against the
    // summoning skill alone, so a 0.5 replay must keep that enumeration.
    let active_minion_info: Vec<(Option<BTreeSet<u32>>, Vec<&crate::gem::GrantedEffect>)> = actives
        .iter()
        .map(|a| {
            if !is_v1 {
                return (None, Vec::new());
            }
            let tmpl_id = a
                .minion
                .as_deref()
                .or_else(|| a.effect.minion_list.first().map(String::as_str));
            let Some(mid) = tmpl_id else {
                return (None, Vec::new());
            };
            let Some(tmpl) = cat.template(mid) else {
                return (None, Vec::new());
            };
            let mut combined = a.minion_skill_types.clone().unwrap_or_default();
            let mut subs = Vec::new();
            for sid in &tmpl.skill_list {
                if let Some(sub_eff) = cat.effect(sid) {
                    combined.extend(sub_eff.skill_types.iter().copied());
                    subs.push(sub_eff);
                }
            }
            let combined_opt = (!combined.is_empty()).then_some(combined);
            (combined_opt, subs)
        })
        .collect();
    let mut pool = SupportPool::default();
    for (name, id) in list {
        if present.contains(name) {
            pool.already_socketed += 1;
            continue;
        }
        let eff = cat.gems.get(id).and_then(|g| cat.effect(&g.granted_effect_id)).expect("support effect");
        let ok = actives.iter().zip(&active_minion_info).any(|(a, (combined_minion_types, sub_effects))| {
            let t = SupportTarget {
                effect: a.effect,
                has_gem: a.gem.is_some(),
                source_from_item: a.from_item,
                skill_types: &a.skill_types,
                minion_skill_types: combined_minion_types.as_ref().or(a.minion_skill_types.as_ref()),
                summon: None,
                actor_is_player: true,
            };
            if can_support(cat, eff, false, &t).is_ok() {
                return true;
            }
            if !eff.ignore_minion_types {
                return sub_effects.iter().any(|sub| {
                    let st = SupportTarget {
                        effect: sub,
                        has_gem: a.gem.is_some(),
                        source_from_item: a.from_item,
                        skill_types: &sub.skill_types,
                        minion_skill_types: sub.minion_skill_types.as_ref(),
                        summon: None,
                        actor_is_player: false,
                    };
                    can_support(cat, eff, false, &st).is_ok()
                });
            }
            false
        });
        if !ok {
            pool.skipped += 1;
        } else if limit.is_none_or(|l| pool.names.len() < l) {
            pool.names.push(name.to_string());
        }
    }
    Ok(pool)
}

/// CAP-09 §9 support ranking: one `add_support` per eligible support of `group`; ineligible
/// supports are counted in `skipped` (never evaluated as zero).
pub fn support_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, group: u32, spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let pool = support_pool(eng, snap, group, None)?;
    let cands: Vec<UpgradeCandidate> = pool.names.iter().map(|n| UpgradeCandidate { id: n.clone(), label: n.clone(), edits: vec![OverlayEdit::AddSupport { group, gem: n.clone(), level: None }], recipe: None }).collect();
    let mut r = upgrade_sweep(eng, snap, UpgradeKind::Support, &cands, spec)?;
    r.skipped = Some(r.skipped.unwrap_or(0) + pool.skipped as u64);
    Ok(r)
}

/// One caller-supplied item candidate: label, slot and PoB item text (rare or unique).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemCandidate {
    pub label: String,
    pub slot: String,
    pub raw: String,
}

/// CAP-09 §9 item comparison: one `replace_item` per candidate (requirement failures per row).
pub fn item_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, items: &[ItemCandidate], spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let cands: Vec<UpgradeCandidate> = items.iter().enumerate().map(|(i, it)| UpgradeCandidate { id: format!("{i:04}"), label: it.label.clone(), edits: vec![OverlayEdit::ReplaceItem { slot: it.slot.clone(), raw: it.raw.clone() }], recipe: None }).collect();
    upgrade_sweep(eng, snap, UpgradeKind::Item, &cands, spec)
}

/// CAP-09 §9 rune comparison: `(slot, 0-based socket, rune)` per candidate.
pub fn rune_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, runes: &[(String, usize, String)], spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let cands: Vec<UpgradeCandidate> = runes
        .iter()
        .map(|(slot, socket, rune)| UpgradeCandidate { id: format!("{slot}#{}:{rune}", socket + 1), label: format!("{rune} in {slot} socket {}", socket + 1), edits: vec![OverlayEdit::ReplaceRune { slot: slot.clone(), socket: *socket, rune: rune.clone() }], recipe: None })
        .collect();
    upgrade_sweep(eng, snap, UpgradeKind::Rune, &cands, spec)
}

/// Lua `tostring` of a config value (the oracle's config row id).
fn config_id(v: &Option<ConfigValue>) -> String {
    match v {
        None => "nil".into(),
        Some(ConfigValue::Bool(b)) => b.to_string(),
        Some(ConfigValue::Number(n)) => lua_num(*n),
        Some(ConfigValue::String(s)) => s.clone(),
    }
}

/// CAP-09 §9 config sensitivity: one `set_config` per value of `var` (default `enemyIsBoss` ×
/// [`BOSS_VALUES`]).
pub fn config_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, var: Option<&str>, values: Option<&[Option<ConfigValue>]>, spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let var = var.unwrap_or("enemyIsBoss");
    let default: Vec<Option<ConfigValue>> = BOSS_VALUES.iter().map(|s| Some(ConfigValue::String(s.to_string()))).collect();
    let values = values.unwrap_or(&default);
    let cands: Vec<UpgradeCandidate> = values.iter().map(|v| UpgradeCandidate { id: config_id(v), label: format!("{var} = {}", config_id(v)), edits: vec![OverlayEdit::SetConfig { var: var.to_string(), value: v.clone() }], recipe: None }).collect();
    upgrade_sweep(eng, snap, UpgradeKind::Config, &cands, spec)
}

#[cfg(test)]
mod tests {
    use super::{is_minion_ineligible_1_0_support, is_placeholder_support_name, is_removed_1_0_support};

    #[test]
    fn placeholder_support_filter_catches_dnt_space_hyphen_bracket_and_unused() {
        assert!(is_placeholder_support_name("DNT-UNUSED Spiral Projectiles I"));
        assert!(is_placeholder_support_name("DNT Additional Maximum Stage"));
        assert!(is_placeholder_support_name("DNT Arbiters Calling"));
        assert!(is_placeholder_support_name("[DNT] Dev Gem"));
        assert!(is_placeholder_support_name("dnt unused test"));
        assert!(is_placeholder_support_name("DNT"));
        assert!(!is_placeholder_support_name("Hyrri's Draw"));
        assert!(!is_placeholder_support_name("Controlled Destruction"));
        assert!(!is_placeholder_support_name("Brutality III"));
    }

    #[test]
    fn poe2_1_0_support_exclusion_helpers_match_verified_live_rules() {
        assert!(is_removed_1_0_support("Brutus' Brain"));
        assert!(is_removed_1_0_support("Catha's Brilliance"));
        assert!(!is_removed_1_0_support("Uul-Netol's Embrace"));
        assert!(is_minion_ineligible_1_0_support("Hyrri's Draw"));
        assert!(is_minion_ineligible_1_0_support("Sevira's Devotion"));
        assert!(!is_minion_ineligible_1_0_support("Exploit Weakness"));
    }
}
