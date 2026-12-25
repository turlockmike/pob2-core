//! Equipped-gear weakest-slot auditor (`pob2 audit-gear`).
//!
//! Runs a single-[`BaseSnapshot`] pass over all equipped non-flask/non-charm gear slots:
//! - **Strip-slot impact**: `FullDPS`, `AllDPS`, `TotalEHP`, `Life`, `EnergyShield`, `Spirit`,
//!   and resistance deltas when each equipped slot is removed (`OverlayEdit::RemoveItem`).
//! - **Leave-one-mod-out dead-mod detection**: removes each parsed explicit/crafted/fractured/
//!   desecrated mod line on the item individually against the same `BaseSnapshot` and identifies
//!   mods that change zero tracked stats. Unparsed lines are kept strictly separate in
//!   `unparsed_mods` so an unparsed core mechanic is NEVER mislabelled as a dead mod.
//! - **Slot grade**: `Excellent` / `Strong` / `Solid` / `Weak` / `Very weak`, sorted weakest-first
//!   so users and agents immediately know which slot to run `pob2 weights --slot <S>` on.

use std::collections::BTreeMap;

use pob2_calc::item::parse_item;
use pob2_calc::overlay::{self, OverlayEdit, WhatifOptions};
use pob2_calc::snapshot::BaseSnapshot;
use pob2_calc::{BuildOptions, FullDpsSelection, Phase2Options};
use pob2_model::{itemtext, BuildDoc, Item, ModSection, Rarity};
use pob2_sdk::{ErrorObject, SummaryParams, SCHEMA};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::calc;
use crate::engine::Engine;
use crate::server::CancelToken;

/// Tracked stats checked by leave-one-mod-out dead-mod detection.
const TRACKED_MOD_STATS: &[&str] = &[
    "AllDPS",
    "CombinedDPS",
    "TotalEHP",
    "Life",
    "LifeUnreserved",
    "EnergyShield",
    "Mana",
    "ManaUnreserved",
    "Spirit",
    "SpiritUnreserved",
    "Armour",
    "Evasion",
    "FireResist",
    "ColdResist",
    "LightningResist",
    "ChaosResist",
    "Str",
    "Dex",
    "Int",
    "EffectiveMovementSpeedMod",
    "LootRarity",
    "BlockChance",
    "LifeRegenRecovery",
    "EnergyShieldRegenRecovery",
    "ManaRegenRecovery",
];

/// Request parameters for [`Engine::audit_gear`].
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AuditGearParams {
    #[serde(default)]
    pub build: Option<String>,
    /// Primary DPS stat (default: `"FullDPS"` when FullDPS active, else `"AllDPS"`).
    #[serde(default)]
    pub stat: Option<String>,
    /// Include socketed passive-tree jewels alongside main gear slots (default `false` — main
    /// gear slots only when false; pass `true` to include `Jewel <id>` slots too).
    #[serde(default)]
    pub include_jewels: Option<bool>,
    /// Worker thread count (default: engine workers).
    #[serde(default)]
    pub threads: Option<usize>,
    #[serde(default)]
    pub main: Option<Value>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub config: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub weapon_set: Option<u8>,
    #[serde(default, rename = "rulesVersion")]
    pub rules_version: Option<String>,
    #[serde(default, alias = "fulldps")]
    pub fulldps_groups: Option<Value>,
}

/// Stat deltas when the equipped item in a slot is removed (`removed - baseline`).
#[derive(Debug, Clone, Default, Serialize)]
pub struct StripImpact {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_dps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_dps_pct: Option<f64>,
    pub all_dps: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_dps_pct: Option<f64>,
    pub total_ehp: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_ehp_pct: Option<f64>,
    pub life: f64,
    pub energy_shield: f64,
    pub spirit: f64,
    pub fire_resist: f64,
    pub cold_resist: f64,
    pub lightning_resist: f64,
    pub chaos_resist: f64,
}

/// Audit report for one equipped gear slot.
#[derive(Debug, Clone, Serialize)]
pub struct SlotAudit {
    pub slot: String,
    pub item_name: String,
    pub base_name: String,
    pub rarity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_level: Option<u32>,
    pub corrupted: bool,
    /// Slot grade: `"Very weak"` | `"Weak"` | `"Solid"` | `"Strong"` | `"Excellent"`.
    pub grade: &'static str,
    /// Deterministic 0..=100 score used to assign `grade` and order slots weakest-first.
    pub score: f64,
    /// Deltas when this slot is stripped (`removed - baseline`; negative = slot contributes positively).
    pub strip_delta: StripImpact,
    /// Number of explicit (explicit/crafted/fractured/desecrated) mods on the item.
    pub explicit_mods: usize,
    /// Number of parsed explicit mods that measurably affect at least one tracked stat.
    pub useful_mods: usize,
    /// Parsed explicit mods that changed 0 tracked stats when removed individually.
    pub dead_mods: Vec<String>,
    /// Unparsed/partial lines on the item (kept separate from `dead_mods` for honesty).
    pub unparsed_mods: Vec<String>,
    /// Human-readable summary of why the slot received its grade.
    pub reasons: Vec<String>,
    /// Recommended follow-up CLI command for upgrading this slot.
    pub next_command: String,
}

/// Full output of [`Engine::audit_gear`].
#[derive(Debug, Clone, Serialize)]
pub struct AuditGearResult {
    pub schema: String,
    pub pack_hash: String,
    pub stat: String,
    pub weapon_set: u8,
    pub slots_audited: usize,
    /// Weakest-first slot audits.
    pub slots: Vec<SlotAudit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weakest_slot: Option<String>,
    pub diagnostics: Vec<pob2_data::Diagnostic>,
}

fn round2(v: f64) -> f64 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        0.0
    }
}

/// Deterministic slot grade from 0..=100 score.
pub fn grade_from_score(score: f64) -> &'static str {
    if score >= 80.0 {
        "Excellent"
    } else if score >= 62.0 {
        "Strong"
    } else if score >= 42.0 {
        "Solid"
    } else if score >= 22.0 {
        "Weak"
    } else {
        "Very weak"
    }
}

fn is_explicit_section(sec: ModSection) -> bool {
    matches!(sec, ModSection::Explicit | ModSection::Crafted | ModSection::Fractured | ModSection::Desecrated)
}

fn slot_cli_alias(slot: &str) -> String {
    match slot {
        "Helmet" => "helmet".into(),
        "Body Armour" => "body".into(),
        "Gloves" => "gloves".into(),
        "Boots" => "boots".into(),
        "Amulet" => "amulet".into(),
        "Belt" => "belt".into(),
        "Ring 1" => "ring1".into(),
        "Ring 2" => "ring2".into(),
        "Ring 3" => "ring3".into(),
        "Weapon 1" => "weapon1".into(),
        "Weapon 2" => "weapon2".into(),
        other => other.to_owned(),
    }
}

fn equipped_item_by_source<'a>(doc: &'a BuildDoc, source_slot: &str) -> Option<&'a Item> {
    if let Some(node) = source_slot.strip_prefix("Jewel ").and_then(|s| s.parse::<u32>().ok()) {
        return doc.passives.jewel_sockets.get(&node).and_then(|id| doc.items.get(id));
    }
    doc.active_item_set()
        .and_then(|set| set.slots.iter().find(|s| s.name == source_slot))
        .and_then(|s| doc.items.get(&s.item_id))
}

/// Compute a transparent 0..=100 score and explanatory reasons for an equipped slot.
#[allow(clippy::too_many_arguments)]
fn score_slot(
    rarity: Rarity,
    strip: &StripImpact,
    has_fulldps: bool,
    explicit_mods: usize,
    useful_mods: usize,
    dead_mods: &[String],
    unparsed_mods: &[String],
    grants_skill: bool,
) -> (f64, Vec<String>) {
    let mut reasons = Vec::new();
    let dps_loss_pct = if has_fulldps {
        (-strip.full_dps_pct.unwrap_or(0.0)).max((-strip.all_dps_pct.unwrap_or(0.0)).max(0.0))
    } else {
        (-strip.all_dps_pct.unwrap_or(0.0)).max(0.0)
    };
    let ehp_loss_pct = (-strip.total_ehp_pct.unwrap_or(0.0)).max(0.0);
    let spirit_contrib = (-strip.spirit).max(0.0);
    let res_contrib = (-strip.fire_resist).max(0.0)
        + (-strip.cold_resist).max(0.0)
        + (-strip.lightning_resist).max(0.0)
        + (-strip.chaos_resist).max(0.0) * 1.5;

    // 1. Impact score (0..65): DPS share + EHP share + Spirit + Resistances + Skill grant.
    let mut impact = 0.0_f64;
    impact += (dps_loss_pct * 1.8).min(38.0);
    impact += (ehp_loss_pct * 1.6).min(30.0);
    impact += (spirit_contrib * 0.25).min(15.0);
    impact += (res_contrib * 0.14).min(18.0);
    if grants_skill {
        impact += 15.0;
    }
    impact = impact.min(65.0);

    if dps_loss_pct >= 12.0 {
        reasons.push(format!("High DPS contribution (-{dps_loss_pct:.1}% if removed)"));
    } else if dps_loss_pct < 1.0 && ehp_loss_pct < 4.0 && spirit_contrib < 10.0 && res_contrib < 20.0 {
        reasons.push("Minimal impact on DPS, EHP, Spirit, and resistances".into());
    }
    if ehp_loss_pct >= 12.0 {
        reasons.push(format!("Strong EHP contribution (-{ehp_loss_pct:.1}% if removed)"));
    }
    if spirit_contrib >= 25.0 {
        reasons.push(format!("Provides +{spirit_contrib:.0} Spirit"));
    }

    // 2. Mod efficiency score (0..35).
    let mod_score = if rarity.is_unique() {
        let mut s = 26.0_f64;
        if !unparsed_mods.is_empty() {
            reasons.push(format!("{} unparsed unique mod(s) — verify manually before replacing", unparsed_mods.len()));
        }
        if !dead_mods.is_empty() {
            s -= (dead_mods.len() as f64 * 4.0).min(12.0);
            reasons.push(format!("{} dead explicit mod(s)", dead_mods.len()));
        }
        s.max(8.0)
    } else {
        let parsed_explicit = explicit_mods.saturating_sub(unparsed_mods.len());
        let ratio = if parsed_explicit == 0 {
            if !unparsed_mods.is_empty() { 0.75 } else { 0.0 }
        } else {
            useful_mods as f64 / parsed_explicit as f64
        };
        let affix_fill = (useful_mods as f64 / 5.0).min(1.0);
        let mut s = ratio * 22.0 + affix_fill * 13.0;
        if matches!(rarity, Rarity::Normal | Rarity::Magic) {
            s *= 0.5;
            reasons.push(format!("{} rarity item (low affix count)", rarity.as_str()));
        }
        if !dead_mods.is_empty() {
            s -= (dead_mods.len() as f64 * 5.0).min(18.0);
            reasons.push(format!("{} dead mod(s) out of {} explicit", dead_mods.len(), explicit_mods));
        }
        if useful_mods < 3 && !rarity.is_unique() && unparsed_mods.is_empty() {
            reasons.push(format!("Only {useful_mods} active explicit mod(s)"));
        }
        if !unparsed_mods.is_empty() {
            reasons.push(format!("{} unparsed mod(s) excluded from dead-mod check", unparsed_mods.len()));
        }
        s.clamp(0.0, 35.0)
    };

    let total = (impact + mod_score).clamp(0.0, 100.0);
    (round2(total), reasons)
}

impl Engine {
    /// Single-[`BaseSnapshot`] weakest-slot gear audit across all equipped non-flask/non-charm slots.
    pub fn audit_gear(&self, p: &AuditGearParams, token: &CancelToken) -> Result<AuditGearResult, ErrorObject> {
        let b = self.build_ref(p.build.as_deref())?;
        let sp = SummaryParams {
            main: p.main.clone(),
            preset: p.preset.clone(),
            config: p.config.clone(),
            weapon_set: p.weapon_set,
            rules_version: p.rules_version.clone(),
            fulldps: p.fulldps_groups.clone(),
            ..Default::default()
        };
        let overrides = calc::summary_overrides(&sp)?;
        let rules = calc::summary_rules(&sp)?;
        let main = calc::summary_main(&b.doc, &sp)?;
        let fulldps_sel = calc::summary_fulldps(&b.doc, &sp)?.unwrap_or(FullDpsSelection::Saved);
        let c = self.calc()?;
        let td = c.tree(&self.pack, &b.doc.tree_version)?;
        let cat = c.catalog(&self.pack)?;
        let parser = c.parser_for(&b.doc.tree_version, rules);

        let p2_opts = Phase2Options {
            build: BuildOptions {
                weapon_set: p.weapon_set,
                overrides,
                perform: pob2_calc::PerformOptions { rules, ..Default::default() },
                ..Default::default()
            },
            main_socket_group: Some(main),
            main_active_skill: None,
        };
        let snap = BaseSnapshot::build(&self.pack, &c.game, parser, &td, &cat, &b.doc, &p2_opts, fulldps_sel);
        let has_fulldps = snap.fulldps.as_ref().is_some_and(|f| f.result.has_rows());
        let primary_stat = match p.stat.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => s.to_owned(),
            None if has_fulldps => "FullDPS".to_owned(),
            None => "AllDPS".to_owned(),
        };
        let ws = snap.weapon_set.clamp(1, 2);
        let set_snap = &snap.sets[usize::from(ws - 1)];
        let include_jewels = p.include_jewels.unwrap_or(false);

        let mut target_slots: Vec<(String, String, Item, bool)> = Vec::new();
        for eq in &set_snap.equipment.items {
            if !include_jewels && eq.source_slot.starts_with("Jewel ") {
                continue;
            }
            if let Some(item) = equipped_item_by_source(&b.doc, &eq.source_slot) {
                let grants_skill = !eq.parsed.granted_skills.is_empty();
                target_slots.push((eq.slot.clone(), eq.source_slot.clone(), item.clone(), grants_skill));
            }
        }

        let mut mod_stats: Vec<String> = TRACKED_MOD_STATS.iter().map(|s| (*s).to_owned()).collect();
        if has_fulldps {
            mod_stats.insert(0, "FullDPS".to_owned());
        }
        if !mod_stats.iter().any(|s| s == &primary_stat) {
            mod_stats.push(primary_stat.clone());
        }

        let eng = overlay::Engine {
            pack: &self.pack,
            game: &c.game,
            parser,
            tree: &td,
            cat: &cat,
        };
        let w_opts = WhatifOptions {
            stats: mod_stats.clone(),
            fulldps: has_fulldps,
            ehp: Some(true),
            scorecard: false,
            debug_verify: false,
        };
        let char_level = b.doc.character.level;

        let audit_one = |(env_slot, source_slot, item, grants_skill): &(String, String, Item, bool)| -> Result<SlotAudit, Box<pob2_data::Diagnostic>> {
            // 1. Strip-slot impact.
            let strip_res = overlay::whatif(&eng, &snap, &[OverlayEdit::RemoveItem { slot: source_slot.clone() }], &w_opts).map_err(Box::new)?;
            let d = |k: &str| strip_res.delta.get(k).copied().flatten().unwrap_or(0.0);
            let pct_of = |k: &str| strip_res.pct.get(k).copied().flatten();
            let strip_delta = StripImpact {
                full_dps: has_fulldps.then(|| round2(d("FullDPS"))),
                full_dps_pct: has_fulldps.then(|| pct_of("FullDPS")).flatten().map(round2),
                all_dps: round2(d("AllDPS")),
                all_dps_pct: pct_of("AllDPS").map(round2),
                total_ehp: round2(d("TotalEHP")),
                total_ehp_pct: pct_of("TotalEHP").map(round2),
                life: round2(d("Life")),
                energy_shield: round2(d("EnergyShield")),
                spirit: round2(d("Spirit")),
                fire_resist: round2(d("FireResist")),
                cold_resist: round2(d("ColdResist")),
                lightning_resist: round2(d("LightningResist")),
                chaos_resist: round2(d("ChaosResist")),
            };

            // 2. Identify unparsed lines on the item (never call unparsed lines "dead").
            let parsed_item = parse_item(&c.game, parser, item, char_level).ok();
            let unparsed_texts: Vec<String> = parsed_item
                .as_ref()
                .map(|pi| {
                    pi.lines
                        .iter()
                        .filter(|l| !l.applied && !l.text().trim().is_empty())
                        .map(|l| l.text().to_owned())
                        .collect()
                })
                .unwrap_or_default();

            // 3. Leave-one-mod-out dead-mod check on parsed explicit/crafted/fractured/desecrated mods.
            let mut explicit_mods = 0usize;
            let mut useful_mods = 0usize;
            let mut dead_mods = Vec::new();
            for (idx, m) in item.mods.iter().enumerate() {
                if !is_explicit_section(m.section) || m.text.trim().is_empty() {
                    continue;
                }
                explicit_mods += 1;
                if unparsed_texts.iter().any(|u| u == &m.text) {
                    continue;
                }
                let mut trimmed = item.clone();
                trimmed.mods.remove(idx);
                trimmed.raw = None;
                let raw_without = itemtext::build(&trimmed);
                let res = overlay::whatif(
                    &eng,
                    &snap,
                    &[OverlayEdit::ReplaceItem { slot: source_slot.clone(), raw: raw_without }],
                    &w_opts,
                );
                let changed = match res {
                    Ok(r) => r.delta.values().any(|v| v.is_some_and(|x| x.abs() > 1e-6)),
                    Err(_) => true, // conservative: never flag as dead if evaluation failed
                };
                if changed {
                    useful_mods += 1;
                } else {
                    dead_mods.push(m.text.clone());
                }
            }

            let (score, reasons) = score_slot(
                item.rarity,
                &strip_delta,
                has_fulldps,
                explicit_mods,
                useful_mods,
                &dead_mods,
                &unparsed_texts,
                *grants_skill,
            );
            let grade = grade_from_score(score);
            let next_command = format!("pob2 weights <BUILD> --slot {} --currency relative", slot_cli_alias(env_slot));

            Ok(SlotAudit {
                slot: env_slot.clone(),
                item_name: item.display_name(),
                base_name: item.base_name.clone(),
                rarity: item.rarity.as_str().to_owned(),
                item_level: item.item_level,
                corrupted: item.flags.corrupted,
                grade,
                score,
                strip_delta,
                explicit_mods,
                useful_mods,
                dead_mods,
                unparsed_mods: unparsed_texts,
                reasons,
                next_command,
            })
        };

        type AuditOutcome = Result<SlotAudit, Box<pob2_data::Diagnostic>>;
        let outcomes: Vec<AuditOutcome> = {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let workers = p
                    .threads
                    .unwrap_or_else(|| self.opts.workers.max(1) as usize)
                    .clamp(1, 16)
                    .min(target_slots.len().max(1));
                if workers <= 1 || target_slots.len() <= 2 {
                    let mut out = Vec::with_capacity(target_slots.len());
                    for entry in &target_slots {
                        if token.is_cancelled() {
                            return Err(ErrorObject::cancelled("audit_gear cancelled", Vec::new()));
                        }
                        out.push(audit_one(entry));
                    }
                    out
                } else {
                    let next_idx = std::sync::atomic::AtomicUsize::new(0);
                    let results: Vec<std::sync::Mutex<Option<AuditOutcome>>> =
                        (0..target_slots.len()).map(|_| std::sync::Mutex::new(None)).collect();
                    std::thread::scope(|s| {
                        for _ in 0..workers {
                            s.spawn(|| loop {
                                if token.is_cancelled() {
                                    break;
                                }
                                let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if i >= target_slots.len() {
                                    break;
                                }
                                let r = audit_one(&target_slots[i]);
                                *results[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                            });
                        }
                    });
                    if token.is_cancelled() {
                        return Err(ErrorObject::cancelled("audit_gear cancelled", Vec::new()));
                    }
                    results
                        .into_iter()
                        .map(|m| {
                            m.into_inner()
                                .unwrap_or_else(|e| e.into_inner())
                                .unwrap_or_else(|| Err(Box::new(pob2_data::Diagnostic::warning("audit.skipped", "CAP-09", "slot", "slot audit did not run"))))
                        })
                        .collect()
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                let mut out = Vec::with_capacity(target_slots.len());
                for entry in &target_slots {
                    if token.is_cancelled() {
                        return Err(ErrorObject::cancelled("audit_gear cancelled", Vec::new()));
                    }
                    out.push(audit_one(entry));
                }
                out
            }
        };

        let mut slots = Vec::with_capacity(outcomes.len());
        let mut diagnostics = Vec::new();
        for o in outcomes {
            match o {
                Ok(s) => slots.push(s),
                Err(d) => diagnostics.push(*d),
            }
        }

        // Weakest-first sort (score ascending, tie-break by slot name for determinism).
        slots.sort_by(|a, b| {
            a.score
                .partial_cmp(&b.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.slot.cmp(&b.slot))
        });

        let weakest_slot = slots.first().map(|s| s.slot.clone());
        let slots_audited = slots.len();

        Ok(AuditGearResult {
            schema: SCHEMA.to_owned(),
            pack_hash: self.pack.pack_hash().to_owned(),
            stat: primary_stat,
            weapon_set: ws,
            slots_audited,
            slots,
            weakest_slot,
            diagnostics,
        })
    }
}
