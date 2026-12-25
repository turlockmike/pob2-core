//! Zero-API clipboard Trade2 results-page & stacked item-block ranker (`pob2 rank-listings`).
//!
//! Parses either a `Ctrl+A, Ctrl+C` PoE2 Trade2 search results page OR stacked `Ctrl+C` / PoB
//! item blocks via [`pob2_model::listings`], strips seller `Bonded:` / `{rune}` lines, optionally
//! carries over the player's currently equipped runes (up to candidate socket count) & Amulet
//! anoint, evaluates every candidate in parallel against a single [`BaseSnapshot`], and returns:
//! - `ranked`: listings sorted by primary stat gain descending with price, DPS/EHP/pool/res deltas,
//!   RedFlags, and exact `not_counted` (unparsed) item lines
//! - `price_steps`: per-currency Pareto frontier (no cheaper listing yields >= gain)
//! - `better_but_break`: higher-gain listings blocked by a single fixable RedFlag (with fix hint).

use std::collections::BTreeMap;

use pob2_calc::item::parse_item;
use pob2_calc::overlay::{self, OverlayEdit, WhatifOptions};
use pob2_calc::snapshot::BaseSnapshot;
use pob2_calc::{BuildOptions, FullDpsSelection, Phase2Options};
use pob2_model::listings::{apply_player_augments, parse_listings, ListingParseOptions, ParsedListing};
use pob2_model::{BuildDoc, Item};
use pob2_sdk::{ErrorObject, RedFlag, SummaryParams, SCHEMA};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::calc;
use crate::engine::Engine;
use crate::server::CancelToken;

/// Request parameters for [`Engine::rank_listings`].
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RankListingsParams {
    #[serde(default)]
    pub build: Option<String>,
    /// Raw clipboard / Trade2 results-page text.
    pub text: String,
    /// Target PoB slot (e.g. `"Helmet"`, `"Amulet"`, `"Ring 1"`); auto-detected from base if omitted.
    #[serde(default)]
    pub slot: Option<String>,
    /// Primary ranking stat (default: `"FullDPS"` if FullDPS active, else `"AllDPS"`).
    #[serde(default)]
    pub stat: Option<String>,
    /// Strip seller `{rune}` / `Bonded:` lines (default `true`).
    #[serde(default)]
    pub strip_seller_runes: Option<bool>,
    /// Apply the player's currently equipped runes & Amulet anoint to candidates (default `true`).
    #[serde(default)]
    pub keep_player_augments: Option<bool>,
    /// Max ranked listings returned (`None` = all).
    #[serde(default)]
    pub limit: Option<usize>,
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

/// Core stat deltas reported for each evaluated listing.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ListingDeltas {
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

/// One ranked candidate listing.
#[derive(Debug, Clone, Serialize)]
pub struct RankedListing {
    /// 1-based position in the input text.
    pub index: usize,
    pub name: String,
    pub base: String,
    pub slot: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seller: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_level: Option<u32>,
    pub corrupted: bool,
    pub stat: String,
    pub delta: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pct: Option<f64>,
    pub deltas: ListingDeltas,
    pub red_flags: Vec<RedFlag>,
    /// Unparsed / partial modifier lines on this candidate item.
    pub not_counted: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub applied_runes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_anoint: Option<String>,
}

/// One step on the per-currency Pareto price frontier (no cheaper clean listing gives >= gain).
#[derive(Debug, Clone, Serialize)]
pub struct PriceStep {
    pub index: usize,
    pub name: String,
    pub price: f64,
    pub currency: String,
    pub delta: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pct: Option<f64>,
    pub gain_per_unit_price: f64,
}

/// A higher-gain listing blocked by a single fixable RedFlag (e.g. uncapped resist or unmet attribute).
#[derive(Debug, Clone, Serialize)]
pub struct BlockedListing {
    pub index: usize,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub delta: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pct: Option<f64>,
    pub red_flag: RedFlag,
    pub fix_hint: String,
}

/// Full response of [`Engine::rank_listings`].
#[derive(Debug, Clone, Serialize)]
pub struct RankListingsResult {
    pub schema: String,
    pub pack_hash: String,
    pub slot: String,
    pub stat: String,
    pub total_parsed: usize,
    pub evaluated: usize,
    pub skipped: usize,
    pub ranked: Vec<RankedListing>,
    /// Per-currency Pareto frontier (`currency -> steps` sorted by price ascending).
    pub price_steps: BTreeMap<String, Vec<PriceStep>>,
    /// Listings beating the best clean listing but blocked by a single fixable RedFlag.
    pub better_but_break: Vec<BlockedListing>,
    pub diagnostics: Vec<pob2_data::Diagnostic>,
}

/// Normalize user-supplied slot aliases (`helmet` → `Helmet`, `ring2` → `Ring 2`, `chest` → `Body Armour`, etc.).
pub fn normalize_slot_alias(raw: &str) -> String {
    let t = raw.trim();
    match t.to_ascii_lowercase().as_str() {
        "helm" | "helmet" => "Helmet".into(),
        "body" | "chest" | "body armour" | "body armor" | "armour" => "Body Armour".into(),
        "glove" | "gloves" => "Gloves".into(),
        "boot" | "boots" => "Boots".into(),
        "amulet" | "neck" => "Amulet".into(),
        "belt" | "waist" => "Belt".into(),
        "ring" | "ring1" | "ring 1" => "Ring 1".into(),
        "ring2" | "ring 2" => "Ring 2".into(),
        "ring3" | "ring 3" => "Ring 3".into(),
        "weapon" | "weapon1" | "weapon 1" | "mainhand" | "main hand" | "sceptre" | "wand" | "bow" | "staff" => "Weapon 1".into(),
        "weapon2" | "weapon 2" | "offhand" | "off hand" | "focus" | "shield" | "buckler" | "quiver" => "Weapon 2".into(),
        "weapon 1 swap" | "weapon1swap" => "Weapon 1 Swap".into(),
        "weapon 2 swap" | "weapon2swap" => "Weapon 2 Swap".into(),
        _ => t.to_owned(),
    }
}

/// Infer PoB slot name from a candidate item's base type or `Item Class:` header.
fn infer_slot(game: &pob2_calc::GameData, listing: &ParsedListing, doc: &BuildDoc) -> Option<String> {
    if let Some(base) = game.base(&listing.item.base_name) {
        let t = base.item_type.as_str();
        let slot = match t {
            "Helmet" | "Body Armour" | "Gloves" | "Boots" | "Amulet" | "Belt" => t.to_owned(),
            "Ring" => "Ring 1".to_owned(),
            "Focus" | "Quiver" | "Shield" | "Buckler" | "Tower Shield" | "Crest Shield" | "Targe" => "Weapon 2".to_owned(),
            "Jewel" => {
                // Prefer the first occupied jewel socket on the build if any.
                if let Some((&node, _)) = doc.passives.jewel_sockets.iter().next() {
                    format!("Jewel {node}")
                } else {
                    return None;
                }
            }
            _ if base.weapon.is_some() || matches!(t, "Wand" | "Sceptre" | "Staff") => "Weapon 1".to_owned(),
            _ => return None,
        };
        return Some(slot);
    }
    if let Some(cls) = listing.item_class.as_deref() {
        let low = cls.to_ascii_lowercase();
        if low.contains("helmet") {
            return Some("Helmet".into());
        } else if low.contains("body") {
            return Some("Body Armour".into());
        } else if low.contains("glove") {
            return Some("Gloves".into());
        } else if low.contains("boot") {
            return Some("Boots".into());
        } else if low.contains("amulet") {
            return Some("Amulet".into());
        } else if low.contains("belt") {
            return Some("Belt".into());
        } else if low.contains("ring") {
            return Some("Ring 1".into());
        } else if low.contains("focus") || low.contains("shield") || low.contains("buckler") || low.contains("quiver") {
            return Some("Weapon 2".into());
        } else if low.contains("sceptre") || low.contains("wand") || low.contains("staff") || low.contains("bow") || low.contains("mace") || low.contains("sword") || low.contains("spear") || low.contains("crossbow") || low.contains("quarterstaff") {
            return Some("Weapon 1".into());
        }
    }
    None
}

fn equipped_item_for_slot<'a>(doc: &'a BuildDoc, slot: &str) -> Option<&'a Item> {
    if let Some(node) = slot.strip_prefix("Jewel ").and_then(|s| s.parse::<u32>().ok()) {
        return doc.passives.jewel_sockets.get(&node).and_then(|id| doc.items.get(id));
    }
    doc.active_item_set()
        .and_then(|set| set.slots.iter().find(|s| s.name == slot))
        .and_then(|s| doc.items.get(&s.item_id))
}

fn sdk_red_flag(f: &pob2_calc::RedFlag) -> RedFlag {
    RedFlag {
        code: f.code.clone(),
        severity: f.severity,
        message: f.message.clone(),
        subject: f.subject.clone(),
        stat: f.stat.clone(),
        value: f.value,
        limit: f.limit,
    }
}

fn round2(v: f64) -> f64 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        0.0
    }
}

fn is_fixable_flag(f: &RedFlag) -> bool {
    matches!(f.code.as_str(), "resist_uncapped" | "attribute_unmet" | "spirit_over_reserved")
}

fn fix_hint_for(f: &RedFlag) -> String {
    let shortfall = match (f.value.flatten(), f.limit.flatten()) {
        (Some(v), Some(l)) => {
            let diff = (l - v).abs();
            format!(" ({diff:.0} short: {v:.0} vs {l:.0})")
        }
        _ => String::new(),
    };
    let stat = f.stat.as_deref().or(f.subject.as_deref()).unwrap_or(&f.code);
    match f.code.as_str() {
        "resist_uncapped" => format!("Fix {stat}{shortfall} via Flux, socketed rune, or passive/jewel resist"),
        "attribute_unmet" => format!("Fix {stat}{shortfall} via attribute travel node, rune, or jewellery roll"),
        "spirit_over_reserved" => format!("Fix {stat}{shortfall} by trimming reservation or adding Spirit"),
        _ => f.message.clone(),
    }
}

/// Build per-currency Pareto frontier (`price_steps`): within each currency, keep only clean
/// (0 RedFlag) positive-gain listings where no cheaper-or-equal listing achieves >= gain.
pub fn compute_price_steps(ranked: &[RankedListing]) -> BTreeMap<String, Vec<PriceStep>> {
    let mut by_cur: BTreeMap<String, Vec<&RankedListing>> = BTreeMap::new();
    for r in ranked {
        if !r.red_flags.is_empty() || r.delta <= 0.0 {
            continue;
        }
        if let (Some(price), Some(cur)) = (r.price, r.currency.as_deref()) {
            if price.is_finite() && price > 0.0 {
                by_cur.entry(cur.to_owned()).or_default().push(r);
            }
        }
    }
    let mut out = BTreeMap::new();
    for (cur, mut items) in by_cur {
        items.sort_by(|a, b| {
            let pa = a.price.unwrap_or(f64::INFINITY);
            let pb = b.price.unwrap_or(f64::INFINITY);
            pa.partial_cmp(&pb)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.delta.partial_cmp(&a.delta).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| a.index.cmp(&b.index))
        });
        let mut steps = Vec::new();
        let mut best_gain = 0.0_f64;
        for r in items {
            if r.delta > best_gain + 1e-9 {
                let price = r.price.unwrap_or(1.0);
                best_gain = r.delta;
                steps.push(PriceStep {
                    index: r.index,
                    name: r.name.clone(),
                    price,
                    currency: cur.clone(),
                    delta: round2(r.delta),
                    pct: r.pct.map(round2),
                    gain_per_unit_price: round2(r.delta / price),
                });
            }
        }
        if !steps.is_empty() {
            out.insert(cur, steps);
        }
    }
    out
}

/// Build `better_but_break`: listings that beat the best clean listing's gain (or > 0 if no
/// clean listing exists) but are blocked by a single fixable RedFlag.
pub fn compute_better_but_break(ranked: &[RankedListing]) -> Vec<BlockedListing> {
    let best_clean = ranked
        .iter()
        .filter(|r| r.red_flags.is_empty())
        .map(|r| r.delta)
        .fold(0.0_f64, f64::max);
    let mut out: Vec<BlockedListing> = ranked
        .iter()
        .filter(|r| r.delta > best_clean + 1e-9 && r.red_flags.len() == 1 && is_fixable_flag(&r.red_flags[0]))
        .map(|r| {
            let rf = r.red_flags[0].clone();
            let fix_hint = fix_hint_for(&rf);
            BlockedListing {
                index: r.index,
                name: r.name.clone(),
                price: r.price,
                currency: r.currency.clone(),
                delta: round2(r.delta),
                pct: r.pct.map(round2),
                red_flag: rf,
                fix_hint,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.delta
            .partial_cmp(&a.delta)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.index.cmp(&b.index))
    });
    out
}

impl Engine {
    /// Zero-API clipboard Trade2 results-page & stacked item-block ranker.
    pub fn rank_listings(&self, p: &RankListingsParams, token: &CancelToken) -> Result<RankListingsResult, ErrorObject> {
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

        let parse_opts = ListingParseOptions {
            strip_seller_runes: p.strip_seller_runes.unwrap_or(true),
        };
        let parsed = parse_listings(&p.text, parse_opts);
        if parsed.is_empty() {
            return Err(ErrorObject::bad_args("no item listings could be parsed from input text"));
        }

        let slot = match p.slot.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => normalize_slot_alias(s),
            None => parsed
                .iter()
                .find_map(|l| infer_slot(&c.game, l, &b.doc))
                .ok_or_else(|| ErrorObject::bad_args("could not infer equipment slot from listings; pass --slot SLOT"))?,
        };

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

        let mut stats = vec![
            "AllDPS".to_owned(),
            "TotalEHP".to_owned(),
            "Life".to_owned(),
            "EnergyShield".to_owned(),
            "Spirit".to_owned(),
            "FireResist".to_owned(),
            "ColdResist".to_owned(),
            "LightningResist".to_owned(),
            "ChaosResist".to_owned(),
        ];
        if has_fulldps {
            stats.insert(0, "FullDPS".to_owned());
        }
        if !stats.iter().any(|s| s == &primary_stat) {
            stats.push(primary_stat.clone());
        }

        let keep_augments = p.keep_player_augments.unwrap_or(true);
        let equipped = if keep_augments {
            equipped_item_for_slot(&b.doc, &slot).cloned()
        } else {
            None
        };

        // Pre-prepare candidate inputs deterministically.
        struct Prepared {
            listing: ParsedListing,
            eval_raw: String,
            applied_runes: Vec<String>,
            applied_anoint: Option<String>,
            not_counted: Vec<String>,
        }

        let mut prepared = Vec::with_capacity(parsed.len());
        let mut diagnostics = Vec::new();
        let char_level = b.doc.character.level;
        for listing in parsed {
            let (eval_raw, applied_runes, applied_anoint) = match &equipped {
                Some(eq) => apply_player_augments(&listing.pob_raw, eq, &slot),
                None => (listing.pob_raw.clone(), Vec::new(), None),
            };
            let cand_item = pob2_model::itemtext::parse(listing.index as u32, &eval_raw);
            let not_counted = match parse_item(&c.game, parser, &cand_item, char_level) {
                Ok(pi) => pi
                    .lines
                    .iter()
                    .filter(|l| !l.applied && !l.text().trim().is_empty())
                    .map(|l| l.text().to_owned())
                    .collect(),
                Err(_) => Vec::new(),
            };
            prepared.push(Prepared { listing, eval_raw, applied_runes, applied_anoint, not_counted });
        }

        let eng = overlay::Engine {
            pack: &self.pack,
            game: &c.game,
            parser,
            tree: &td,
            cat: &cat,
        };
        let w_opts = WhatifOptions {
            stats: stats.clone(),
            fulldps: has_fulldps,
            ehp: Some(true),
            scorecard: false,
            debug_verify: false,
        };

        let eval_one = |prep: &Prepared| -> Result<RankedListing, Box<pob2_data::Diagnostic>> {
            let edit = OverlayEdit::ReplaceItem { slot: slot.clone(), raw: prep.eval_raw.clone() };
            let res = overlay::whatif(&eng, &snap, &[edit], &w_opts).map_err(Box::new)?;
            let d = |k: &str| res.delta.get(k).copied().flatten().unwrap_or(0.0);
            let pct_of = |k: &str| res.pct.get(k).copied().flatten();
            let primary_delta = d(&primary_stat);
            let primary_pct = pct_of(&primary_stat);
            let deltas = ListingDeltas {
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
            let red_flags: Vec<RedFlag> = res.red_flags.iter().map(sdk_red_flag).collect();
            Ok(RankedListing {
                index: prep.listing.index,
                name: prep.listing.item.display_name(),
                base: prep.listing.item.base_name.clone(),
                slot: slot.clone(),
                price: prep.listing.price,
                currency: prep.listing.currency.clone(),
                seller: prep.listing.seller.clone(),
                item_level: prep.listing.item.item_level,
                corrupted: prep.listing.item.flags.corrupted,
                stat: primary_stat.clone(),
                delta: round2(primary_delta),
                pct: primary_pct.map(round2),
                deltas,
                red_flags,
                not_counted: prep.not_counted.clone(),
                applied_runes: prep.applied_runes.clone(),
                applied_anoint: prep.applied_anoint.clone(),
            })
        };

        type ListingOutcome = Result<RankedListing, Box<pob2_data::Diagnostic>>;
        let total_parsed = prepared.len();
        let outcomes: Vec<ListingOutcome> = {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let workers = p
                    .threads
                    .unwrap_or_else(|| self.opts.workers.max(1) as usize)
                    .clamp(1, 16)
                    .min(prepared.len().max(1));
                if workers <= 1 || prepared.len() <= 2 {
                    let mut out = Vec::with_capacity(prepared.len());
                    for prep in &prepared {
                        if token.is_cancelled() {
                            return Err(ErrorObject::cancelled("rank_listings cancelled", Vec::new()));
                        }
                        out.push(eval_one(prep));
                    }
                    out
                } else {
                    let next_idx = std::sync::atomic::AtomicUsize::new(0);
                    let results: Vec<std::sync::Mutex<Option<ListingOutcome>>> =
                        (0..prepared.len()).map(|_| std::sync::Mutex::new(None)).collect();
                    std::thread::scope(|s| {
                        for _ in 0..workers {
                            s.spawn(|| loop {
                                if token.is_cancelled() {
                                    break;
                                }
                                let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if i >= prepared.len() {
                                    break;
                                }
                                let r = eval_one(&prepared[i]);
                                *results[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                            });
                        }
                    });
                    if token.is_cancelled() {
                        return Err(ErrorObject::cancelled("rank_listings cancelled", Vec::new()));
                    }
                    results
                        .into_iter()
                        .map(|m| {
                            m.into_inner()
                                .unwrap_or_else(|e| e.into_inner())
                                .unwrap_or_else(|| Err(Box::new(pob2_data::Diagnostic::warning("rank.skipped", "CAP-09", "listing", "listing evaluation did not run"))))
                        })
                        .collect()
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                let mut out = Vec::with_capacity(prepared.len());
                for prep in &prepared {
                    if token.is_cancelled() {
                        return Err(ErrorObject::cancelled("rank_listings cancelled", Vec::new()));
                    }
                    out.push(eval_one(prep));
                }
                out
            }
        };

        let mut ranked = Vec::with_capacity(outcomes.len());
        let mut skipped = 0usize;
        for (i, outcome) in outcomes.into_iter().enumerate() {
            match outcome {
                Ok(row) => ranked.push(row),
                Err(d) => {
                    skipped += 1;
                    diagnostics.push(
                        pob2_data::Diagnostic::warning(
                            d.code,
                            d.cap,
                            format!("listing #{}", i + 1),
                            d.message,
                        )
                        .with_data(json!({ "listing": i + 1 })),
                    );
                }
            }
        }

        // Deterministic sort: highest delta first, then lower price, then original input order.
        ranked.sort_by(|a, b| {
            b.delta
                .partial_cmp(&a.delta)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    let pa = a.price.unwrap_or(f64::INFINITY);
                    let pb = b.price.unwrap_or(f64::INFINITY);
                    pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.index.cmp(&b.index))
        });

        let price_steps = compute_price_steps(&ranked);
        let better_but_break = compute_better_but_break(&ranked);
        let evaluated = ranked.len();
        if let Some(lim) = p.limit {
            ranked.truncate(lim);
        }

        Ok(RankListingsResult {
            schema: SCHEMA.to_owned(),
            pack_hash: self.pack.pack_hash().to_owned(),
            slot,
            stat: primary_stat,
            total_parsed,
            evaluated,
            skipped,
            ranked,
            price_steps,
            better_but_break,
            diagnostics,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pob2_data::Severity;

    fn mk_row(idx: usize, price: f64, cur: &str, delta: f64, flags: Vec<RedFlag>) -> RankedListing {
        RankedListing {
            index: idx,
            name: format!("Item {idx}"),
            base: "Kamasan Tiara".into(),
            slot: "Helmet".into(),
            price: Some(price),
            currency: Some(cur.into()),
            seller: None,
            item_level: Some(82),
            corrupted: false,
            stat: "AllDPS".into(),
            delta,
            pct: Some(delta / 100.0),
            deltas: ListingDeltas::default(),
            red_flags: flags,
            not_counted: Vec::new(),
            applied_runes: Vec::new(),
            applied_anoint: None,
        }
    }

    #[test]
    fn price_steps_and_better_but_break_invariants() {
        let rf_res = RedFlag {
            code: "resist_uncapped".into(),
            severity: Severity::Warning,
            message: "FireResist below cap".into(),
            subject: Some("FireResist".into()),
            stat: Some("FireResist".into()),
            value: Some(Some(62.0)),
            limit: Some(Some(75.0)),
        };
        let rf_attr = RedFlag {
            code: "attribute_unmet".into(),
            severity: Severity::Warning,
            message: "Str below req".into(),
            subject: Some("Str".into()),
            stat: Some("Str".into()),
            value: Some(Some(80.0)),
            limit: Some(Some(100.0)),
        };
        let ranked = vec![
            mk_row(1, 5.0, "divine", 5000.0, vec![rf_res.clone()]),                // beats best clean (3000) with 1 fixable flag -> better_but_break!
            mk_row(2, 6.0, "divine", 6000.0, vec![rf_res.clone(), rf_attr]),       // 2 flags -> NOT single-flag better_but_break
            mk_row(3, 4.0, "divine", 3000.0, vec![]),                              // clean step 2 (4d -> +3000)
            mk_row(4, 3.0, "divine", 1500.0, vec![]),                              // dominated by idx 5 (1d -> +2000)
            mk_row(5, 1.0, "divine", 2000.0, vec![]),                              // clean step 1 (1d -> +2000)
            mk_row(6, 50.0, "chaos", 1200.0, vec![]),                              // separate currency frontier
        ];
        let steps = compute_price_steps(&ranked);
        assert_eq!(steps["divine"].len(), 2);
        assert_eq!((steps["divine"][0].index, steps["divine"][0].price), (5, 1.0));
        assert_eq!((steps["divine"][1].index, steps["divine"][1].price), (3, 4.0));
        assert_eq!(steps["chaos"].len(), 1);
        assert_eq!(steps["chaos"][0].index, 6);

        let blocked = compute_better_but_break(&ranked);
        assert_eq!(blocked.len(), 1);
        assert_eq!(blocked[0].index, 1);
        assert!(blocked[0].fix_hint.contains("FireResist"));
    }
}
