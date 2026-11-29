//! CAP-09 §7 – §9 sweeps over an immutable [`BaseSnapshot`]: Node Power, the Power Report
//! (`pathValue` + `path_steps`), the heatmap scale and the upgrade sweeps (anoint, support, item,
//! rune, config).
//!
//! - **Candidates** ([`select_candidates`]) follow the oracle's `phase6_probe.candidate_list`
//!   (PoB `PowerBuilder`): `modKey ≠ ""`, not granted, not hidden behind a locked ascendancy,
//!   unallocated (or `allocated = true` refunds / explicit ids), reachable (`pathDist < 1000`,
//!   intuitive-leap lowering), `max_depth`, then the Rust filters (type, ascendancy, keyword,
//!   weapon-set mode).
//! - **Dedupe** (pob-redux Patch 0002): one evaluation per *cache key* =
//!   `("+"|"-") modKey | type [| attribute] | allocMode [| r<i> …] [| m<mode>]`, where `r<i>` are
//!   the 1-based `env.radiusJewelList` indices whose radius covers the node. Cache keys are sorted
//!   lexicographically; [`shard`] partitions them by index modulo the shard count.
//! - **Parallelism** (§8): work stealing over the sorted key list (`std::thread::scope` + an
//!   `AtomicUsize` cursor); each result lands in a pre-sized slot and rows are merged in key /
//!   candidate order, so 1 thread and N threads produce byte-identical results.
//! - **Cancellation**: a [`SweepControl`] carries a cancel flag, a deadline and a progress
//!   callback; a stopped sweep returns the rows completed so far with `partial = true` and a
//!   `sweep.cancelled` diagnostic.
//!
//! Tree what-ifs go through [`BaseSnapshot::evaluate_tree_delta_req`] with a [`DeltaRequest`]
//! built from the selectors (`need_main` / `need_ehp` / `need_fulldps`), so a Full-DPS-only sweep
//! never runs the main evaluation or the EHP stage. Upgrade sweeps evaluate CAP-09 §4 overlays
//! through [`whatif`].

// `Diagnostic` is the engine's error type (as in `overlay.rs`).
#![allow(clippy::result_large_err)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use pob2_data::model::node_flags;
use pob2_data::{Diagnostic, Pack, Severity};
use pob2_model::ConfigValue;
use pob2_mods::{Lit, ListPayload, LitTable, Mod, ModParser, ModValue, Tag};
use pob2_tree::EffectiveTree;
use serde_json::{json, Value as J};

use crate::constants::GameData;
use crate::gem::SkillCatalog;
use crate::overlay::{offence_defence, whatif, Engine, OverlayEdit, RedFlag, Scorecard, StatSelector, StatSource, WhatifOptions};
use crate::perform::{evaluate_env, PerformOptions};
use crate::phase1::TreeData;
use crate::phase2::Phase2Evaluation;
use crate::skills::{can_support, resolve_skills, SkillContext, SkillOptions, SupportTarget};
use crate::snapshot::{BaseSnapshot, DeltaRequest, TreeEdit};
use crate::CAP09;

/// The oracle's `pathDist` for an unreachable node.
const UNREACHABLE_DIST: u32 = 1000;

/// Name of PoB's default Node Power pair (`CalcsTab:CalculateCombinedOffDefStat`).
pub const PAIR: &str = "offence/defence";

/// CAP-09 §9 config sensitivity default: every `enemyIsBoss` preset value.
pub const BOSS_VALUES: [&str; 4] = ["None", "Boss", "Pinnacle", "Uber"];

// ---- Control ----------------------------------------------------------------------------------

/// Cancellation token, deadline and progress callback of one sweep (CAP-09 §5).
#[derive(Clone, Default)]
pub struct SweepControl<'a> {
    /// Set to `true` from any thread to stop the sweep after the evaluations in flight.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Stop once this instant has passed.
    pub deadline: Option<Instant>,
    /// `(completed, total)` work units, called from the worker threads.
    pub progress: Option<&'a (dyn Fn(usize, usize) + Sync)>,
}

impl std::fmt::Debug for SweepControl<'_> {
    // @spec CAP-09#5
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SweepControl").field("cancel", &self.cancel).field("deadline", &self.deadline).field("progress", &self.progress.is_some()).finish()
    }
}

impl SweepControl<'_> {
    /// `true` once the cancel flag is set or the deadline has passed.
    // @spec CAP-09#5, CAP-09#11
    pub fn stopped(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            self.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) || self.deadline.is_some_and(|d| Instant::now() >= d)
        }
    }
}

/// Start a wall-clock timer (`None` on `wasm32`, where `std::time::Instant::now` is unavailable).
// @spec CAP-09#5
pub(crate) fn clock_start() -> Option<Instant> {
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Some(Instant::now())
    }
}

/// Elapsed milliseconds since [`clock_start`] (`0.0` on `wasm32`).
// @spec CAP-09#5
pub(crate) fn clock_elapsed_ms(t0: Option<Instant>) -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = t0;
        0.0
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        t0.map_or(0.0, |t| t.elapsed().as_secs_f64() * 1e3)
    }
}

/// Worker count: `0` = the available cores (always `1` on `wasm32`).
// @spec CAP-09#8
fn thread_count(threads: usize) -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = threads;
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if threads == 0 {
            std::thread::available_parallelism().map_or(1, |n| n.get())
        } else {
            threads
        }
    }
}

/// Work-stealing map over `0..n`: workers pull the next index from an `AtomicUsize` cursor and
/// keep `(index, result)` pairs; after the join every result is written into its pre-sized slot,
/// so the output order never depends on scheduling. Returns the slots (`None` = not run because
/// the sweep was stopped).
// @spec CAP-09#8, CAP-09#5
pub(crate) fn par_run<R: Send>(n: usize, threads: usize, ctl: &SweepControl<'_>, f: impl Fn(usize) -> R + Sync) -> Vec<Option<R>> {
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let worker = || {
        let mut out = Vec::new();
        loop {
            if ctl.stopped() {
                break;
            }
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= n {
                break;
            }
            out.push((i, f(i)));
            let d = done.fetch_add(1, Ordering::Relaxed) + 1;
            if let Some(p) = ctl.progress {
                p(d, n);
            }
        }
        out
    };
    let mut slots: Vec<Option<R>> = (0..n).map(|_| None).collect();
    let threads = thread_count(threads).clamp(1, n.max(1));
    #[cfg(not(target_arch = "wasm32"))]
    if threads > 1 {
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads).map(|_| s.spawn(worker)).collect();
            for h in handles {
                for (i, r) in h.join().expect("sweep worker panicked") {
                    slots[i] = Some(r);
                }
            }
        });
        return slots;
    }
    let _ = threads;
    for (i, r) in worker() {
        slots[i] = Some(r);
    }
    slots
}

/// `sweep.cancelled` warning for a sweep that stopped with `done` of `total` units.
// @spec CAP-09#5, CAP-09#11
fn cancelled(done: usize, total: usize) -> Diagnostic {
    Diagnostic::warning("sweep.cancelled", CAP09, "sweep", format!("sweep stopped after {done} of {total} evaluations; rows are partial"))
}

// ---- Wire shapes (mirror pob2_sdk::phase6, minus schema / pack_hash / identity) ---------------

/// `filters.ascendancy` (`pob2_sdk::AscendancyFilter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AscendancyFilter {
    Only,
    Exclude,
}

/// Candidate filters (`pob2_sdk::NodePowerFilters`, CAP-09 §7.1 item 7).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodePowerFilters {
    /// Node types to keep: `normal`, `notable`, `keystone`, `socket`, `attribute` (any case).
    pub node_type: Option<Vec<String>>,
    pub ascendancy: Option<AscendancyFilter>,
    /// Case-insensitive substring over the node name and stat lines.
    pub keyword: Option<String>,
    /// Weapon-set mode (1 / 2): unallocated candidates are added in that set, allocated ones must
    /// belong to it.
    pub mode: Option<u8>,
}

/// CAP-09 SweepSpec for `node_power` / `heatmap` / `power_report` (`pob2_sdk::NodePowerParams`).
#[derive(Debug, Clone)]
pub struct SweepSpec<'a> {
    /// Selector; `None` = the `offence/defence` pair.
    pub stat: Option<String>,
    pub max_depth: Option<u32>,
    /// Heatmap scale over `perPoint` instead of `value`.
    pub per_point: bool,
    /// Include allocated nodes (refund candidates).
    pub allocated: bool,
    /// Truncate after ranking.
    pub limit: Option<usize>,
    /// Power Report over every selected candidate (path values).
    pub path: bool,
    /// Power Report `path_steps` (cumulative power along each path).
    pub path_steps: bool,
    pub filters: NodePowerFilters,
    /// Explicit targets (validated; allocated ids allowed).
    pub ids: Option<Vec<u32>>,
    /// `(index, count)`: index is 0-based, keys with `key_index % count == index` are owned.
    pub shard: Option<(u32, u32)>,
    /// `false` rejects `IL` / `FullDPS` (`sweep.stat_needs_fulldps`).
    pub fulldps: bool,
    /// Worker threads (`0` = available cores).
    pub threads: usize,
    pub control: SweepControl<'a>,
}

impl Default for SweepSpec<'_> {
    // @spec CAP-09#5, CAP-09#7.1
    fn default() -> Self {
        SweepSpec { stat: None, max_depth: None, per_point: false, allocated: false, limit: None, path: false, path_steps: false, filters: NodePowerFilters::default(), ids: None, shard: None, fulldps: true, threads: 0, control: SweepControl::default() }
    }
}

/// One Power Report path step (`pob2_sdk::PowerReportPathStep`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PowerReportPathStep {
    pub id: u32,
    pub name: Option<String>,
    /// Gain of this step: `cumulative[k] - cumulative[k-1]`.
    pub value: Option<f64>,
    /// Delta after adding (removing) the path prefix up to and including this node.
    pub cumulative: Option<f64>,
    /// Points spent up to this step.
    pub dist: Option<u32>,
}

/// `SweepRow.asc` (`pob2_sdk::AscRef`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AscRef {
    Flag(bool),
    Name(String),
}

/// One SweepResult row (`pob2_sdk::SweepRow`; wire `type` / `perPoint` / `pathValue`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SweepRow {
    pub id: u32,
    pub name: String,
    pub node_type: Option<String>,
    pub alloc: bool,
    pub dist: u32,
    pub asc: Option<Option<AscRef>>,
    pub value: Option<f64>,
    pub per_point: Option<f64>,
    pub path_value: Option<Option<f64>>,
    pub offence: Option<Option<f64>>,
    pub defence: Option<Option<f64>>,
    pub rank: Option<u32>,
    pub path: Option<Vec<u32>>,
    pub path_steps: Option<Vec<PowerReportPathStep>>,
    pub variant: Option<String>,
}

/// CAP-09 SweepResult (`pob2_sdk::SweepResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SweepResult {
    pub stat: String,
    pub rows: Vec<SweepRow>,
    pub candidates: u64,
    pub evals: u64,
    pub unique_keys: Option<u64>,
    pub ms: Option<f64>,
    pub threads: Option<u32>,
    pub partial: Option<bool>,
    pub diagnostics: Vec<Diagnostic>,
}

/// `heatmap.scale` (`pob2_sdk::HeatmapScale`): nearest-rank quantiles over the rows' `field`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeatmapScale {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    pub field: Option<String>,
}

/// `upgrade` sweep kind (`pob2_sdk::UpgradeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradeKind {
    Anoint,
    Support,
    Item,
    Rune,
    Config,
}

impl UpgradeKind {
    /// Wire name (`anoint`, `support`, …).
    // @spec CAP-09#9
    pub fn as_str(self) -> &'static str {
        match self {
            UpgradeKind::Anoint => "anoint",
            UpgradeKind::Support => "support",
            UpgradeKind::Item => "item",
            UpgradeKind::Rune => "rune",
            UpgradeKind::Config => "config",
        }
    }
}

/// One ranked upgrade row (`pob2_sdk::UpgradeRow`; `edits` are engine [`OverlayEdit`]s).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpgradeRow {
    pub id: Option<String>,
    pub label: String,
    pub value: Option<f64>,
    pub rank: Option<u32>,
    pub stats: Option<Vec<String>>,
    pub before: Option<BTreeMap<String, Option<f64>>>,
    pub after: Option<BTreeMap<String, Option<f64>>>,
    pub delta: BTreeMap<String, Option<f64>>,
    pub pct: BTreeMap<String, Option<f64>>,
    pub scorecard: Option<Scorecard>,
    pub red_flags: Option<Vec<RedFlag>>,
    pub edits: Vec<OverlayEdit>,
    pub recipe: Option<Vec<String>>,
    pub requirements_failed: Option<Vec<String>>,
}

/// `upgrade` result (`pob2_sdk::UpgradeResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpgradeResult {
    pub kind: String,
    pub stat: String,
    pub rows: Vec<UpgradeRow>,
    pub candidates: u64,
    pub evals: u64,
    pub skipped: Option<u64>,
    pub partial: Option<bool>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Options of an upgrade sweep.
#[derive(Debug, Clone)]
pub struct UpgradeSpec<'a> {
    /// Reported selectors (default: CAP-09 §13.1 default stats); `rank_stat` is always added.
    pub stats: Vec<String>,
    /// Ranking selector (default `AllDPS`).
    pub rank_stat: String,
    /// 5-Dimension Scorecard + Red Flags per row.
    pub scorecard: bool,
    pub fulldps: bool,
    pub limit: Option<usize>,
    pub threads: usize,
    pub control: SweepControl<'a>,
}

impl Default for UpgradeSpec<'_> {
    // @spec CAP-09#9
    fn default() -> Self {
        UpgradeSpec { stats: Vec::new(), rank_stat: "AllDPS".into(), scorecard: false, fulldps: true, limit: None, threads: 0, control: SweepControl::default() }
    }
}

/// One upgrade candidate overlay.
#[derive(Debug, Clone, PartialEq)]
pub struct UpgradeCandidate {
    pub id: String,
    pub label: String,
    pub edits: Vec<OverlayEdit>,
    pub recipe: Option<Vec<String>>,
}

// ---- modKey / cache key -----------------------------------------------------------------------

/// Lua `tostring(number)` (`%.14g`).
// @spec CAP-09#7.2
fn lua_num(v: f64) -> String {
    if v.is_finite() && v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let s = format!("{:.13e}", v);
    match s.split_once('e') {
        Some((m, e)) => {
            let exp: i32 = e.parse().unwrap_or(0);
            if (-5..14).contains(&exp) {
                let digits = (13 - exp).max(0) as usize;
                let f = format!("{:.*}", digits, v);
                if f.contains('.') {
                    f.trim_end_matches('0').trim_end_matches('.').to_string()
                } else {
                    f
                }
            } else {
                let m = m.trim_end_matches('0').trim_end_matches('.');
                format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
            }
        }
        None => s,
    }
}

/// Lua `tostring` of a scalar literal (tables fall back to [`fmt_lit`]).
// @spec CAP-09#7.2
fn lit_scalar(l: &Lit) -> String {
    match l {
        Lit::Nil => "nil".into(),
        Lit::Bool(b) => b.to_string(),
        Lit::Num(n) => lua_num(*n),
        Lit::Str(s) => s.clone(),
        Lit::Table(_) => fmt_lit(l),
    }
}

/// A Lua table key: array indices sort before string keys (`paramNameSort`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LuaKey {
    Index(usize),
    Name(String),
}

impl LuaKey {
    // @spec CAP-09#7.2
    fn render(&self) -> String {
        match self {
            LuaKey::Index(i) => i.to_string(),
            LuaKey::Name(n) => n.clone(),
        }
    }
}

/// The `(key, value)` pairs of a table, `type` first, then indices ascending, then names
/// ascending (the `formatValue` / `formatTag` parameter order).
// @spec CAP-09#7.2
fn table_entries(t: &LitTable) -> Vec<(LuaKey, &Lit)> {
    let mut e: Vec<(LuaKey, &Lit)> = t.seq.iter().enumerate().filter(|(_, v)| !v.is_nil()).map(|(i, v)| (LuaKey::Index(i + 1), v)).collect();
    e.extend(t.map.iter().filter(|(_, v)| !v.is_nil()).map(|(k, v)| (LuaKey::Name(k.clone()), v)));
    e.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(p) = e.iter().position(|(k, _)| *k == LuaKey::Name("type".into())) {
        let ty = e.remove(p);
        e.insert(0, ty);
    }
    e
}

/// `modLib.formatValue` of a literal: scalars via `tostring`; tables as `{k=v/…}` with a `mod`
/// field rendered `mod=[formatMod]`.
// @spec CAP-09#7.2
fn fmt_lit(l: &Lit) -> String {
    let Lit::Table(t) = l else { return lit_scalar(l) };
    let parts: Vec<String> = table_entries(t)
        .into_iter()
        .map(|(k, v)| match (&k, v) {
            (LuaKey::Name(n), Lit::Table(m)) if n == "mod" => format!("mod=[{}]", format_lit_mod(m)),
            _ => format!("{}={}", k.render(), fmt_lit(v)),
        })
        .collect();
    format!("{{{}}}", parts.join("/"))
}

/// `modLib.formatMod` of a mod still held as a Lua table (`value`, `name`, `type`, `flags`,
/// `keywordFlags`, tags in the array part).
// @spec CAP-09#7.2
fn format_lit_mod(t: &LitTable) -> String {
    let field = |k: &str| t.get(k).map(lit_scalar).unwrap_or_else(|| "nil".into());
    let bits = |k: &str| match t.get(k) {
        Some(Lit::Num(n)) => *n as u64,
        _ => 0,
    };
    let value = t.get("value").map_or_else(|| "nil".into(), fmt_lit);
    let tags: Vec<String> = t.seq.iter().filter_map(|v| if let Lit::Table(tag) = v { Some(fmt_tag_table(tag)) } else { None }).collect();
    let tags = if tags.is_empty() { "-".to_string() } else { tags.join(",") };
    format!("{value} = {}|{}|{}|{}|{tags}", field("name"), field("type"), fmt_flags(bits("flags"), &MOD_FLAG_NAMES), fmt_flags(bits("keywordFlags"), &KEYWORD_FLAG_NAMES))
}

/// A `formatTag` parameter value: tables become `{…}` — an array of tables via `formatTags`,
/// an array of scalars comma-joined, otherwise the table formatted as a tag.
// @spec CAP-09#7.2
fn fmt_tag_param(v: &Lit) -> String {
    let Lit::Table(t) = v else { return lit_scalar(v) };
    let inner = match t.seq.first() {
        Some(Lit::Table(_)) => t.seq.iter().map(|e| if let Lit::Table(x) = e { fmt_tag_table(x) } else { lit_scalar(e) }).collect::<Vec<_>>().join(","),
        Some(_) => t.seq.iter().map(lit_scalar).collect::<Vec<_>>().join(","),
        None => fmt_tag_table(t),
    };
    format!("{{{inner}}}")
}

/// `modLib.formatTag` of a tag held as a Lua table.
// @spec CAP-09#7.2
fn fmt_tag_table(t: &LitTable) -> String {
    table_entries(t).into_iter().map(|(k, v)| format!("{}={}", k.render(), fmt_tag_param(v))).collect::<Vec<_>>().join("/")
}

/// `modLib.formatTag`: `type=<kind>` then the parameters by key.
// @spec CAP-09#7.2
fn fmt_tag(t: &Tag) -> String {
    let mut parts = Vec::new();
    if let Some(k) = &t.kind {
        parts.push(format!("type={}", k.as_str()));
    }
    parts.extend(t.params.iter().filter(|(_, v)| !v.is_nil()).map(|(k, v)| format!("{k}={}", fmt_tag_param(v))));
    parts.join("/")
}

/// `modLib.formatValue` of a mod value (nested mods formatted without their source).
// @spec CAP-09#7.2
fn fmt_value(v: &ModValue) -> String {
    match v {
        ModValue::Nil => "nil".into(),
        ModValue::Number(n) => lua_num(*n),
        ModValue::Bool(b) => b.to_string(),
        ModValue::Str(s) => s.clone(),
        ModValue::List(ListPayload::Wrapped { inner, fields }) => {
            let mut parts: Vec<(LuaKey, String)> = vec![(LuaKey::Name("mod".into()), format!("mod=[{}]", format_mod(inner)))];
            parts.extend(fields.iter().filter(|(_, v)| !v.is_nil()).map(|(k, v)| (LuaKey::Name(k.clone()), format!("{k}={}", fmt_lit(v)))));
            parts.sort_by(|a, b| a.0.cmp(&b.0));
            if let Some(p) = parts.iter().position(|(k, _)| *k == LuaKey::Name("type".into())) {
                let ty = parts.remove(p);
                parts.insert(0, ty);
            }
            format!("{{{}}}", parts.into_iter().map(|(_, s)| s).collect::<Vec<_>>().join("/"))
        }
        ModValue::List(ListPayload::JewelFunc { func_type, rule, caps }) => format!("{{func={func_type}:{rule}:{}}}", caps.join(",")),
        ModValue::List(ListPayload::Custom(t)) => fmt_lit(&Lit::Table(t.clone())),
    }
}

/// PoB `ModFlag` (`Data/Global.lua`), name → bit set.
const MOD_FLAG_NAMES: [(&str, u64); 33] = [
    ("Attack", 0x1),
    ("Spell", 0x2),
    ("Hit", 0x4),
    ("Dot", 0x8),
    ("Cast", 0x10),
    ("Thorns", 0x20),
    ("Melee", 0x100),
    ("Area", 0x200),
    ("Projectile", 0x400),
    ("SourceMask", 0x600),
    ("Ailment", 0x800),
    ("MeleeHit", 0x1000),
    ("Weapon", 0x2000),
    ("Axe", 0x1_0000),
    ("Bow", 0x2_0000),
    ("Claw", 0x4_0000),
    ("Dagger", 0x8_0000),
    ("Mace", 0x10_0000),
    ("Staff", 0x20_0000),
    ("Sword", 0x40_0000),
    ("Wand", 0x80_0000),
    ("Unarmed", 0x100_0000),
    ("Fishing", 0x200_0000),
    ("Crossbow", 0x400_0000),
    ("Flail", 0x800_0000),
    ("Spear", 0x1000_0000),
    ("Warstaff", 0x2000_0000),
    ("Talisman", 0x4000_0000),
    ("WeaponMelee", 0x1_0000_0000),
    ("WeaponRanged", 0x2_0000_0000),
    ("Weapon1H", 0x4_0000_0000),
    ("Weapon2H", 0x8_0000_0000),
    ("WeaponMask", 0xF_5FFF_0000),
];

/// PoB `KeywordFlag` (`Data/Global.lua`), name → bit set.
const KEYWORD_FLAG_NAMES: [(&str, u64); 30] = [
    ("Aura", 0x1),
    ("Curse", 0x2),
    ("Warcry", 0x4),
    ("Movement", 0x8),
    ("Physical", 0x10),
    ("Fire", 0x20),
    ("Cold", 0x40),
    ("Lightning", 0x80),
    ("Chaos", 0x100),
    ("Vaal", 0x200),
    ("Bow", 0x400),
    ("Arrow", 0x800),
    ("Trap", 0x1000),
    ("Mine", 0x2000),
    ("Totem", 0x4000),
    ("Minion", 0x8000),
    ("Attack", 0x1_0000),
    ("Spell", 0x2_0000),
    ("Hit", 0x4_0000),
    ("Ailment", 0x8_0000),
    ("Brand", 0x10_0000),
    ("Poison", 0x20_0000),
    ("Bleed", 0x40_0000),
    ("Ignite", 0x80_0000),
    ("PhysicalDot", 0x100_0000),
    ("LightningDot", 0x200_0000),
    ("ColdDot", 0x400_0000),
    ("FireDot", 0x800_0000),
    ("ChaosDot", 0x1000_0000),
    ("MatchAll", 0x4000_0000),
];

/// `modLib.formatFlags`: every named flag whose bits are all set, sorted by name and
/// comma-joined (`-` when none).
// @spec CAP-09#7.2
fn fmt_flags(flags: u64, names: &[(&str, u64)]) -> String {
    let mut hit: Vec<&str> = names.iter().filter(|(_, v)| flags & v == *v).map(|(n, _)| *n).collect();
    hit.sort_unstable();
    if hit.is_empty() {
        "-".into()
    } else {
        hit.join(",")
    }
}

/// `modLib.formatMod`: `value = name|TYPE|flags|keywordFlags|tags` (flag names via
/// `formatFlags`; tags `type=…/key=value`, comma-separated; `-` when empty).
// @spec CAP-09#7.2
pub fn format_mod(m: &Mod) -> String {
    let tags = if m.tags.is_empty() { "-".to_string() } else { m.tags.iter().map(fmt_tag).collect::<Vec<_>>().join(",") };
    format!("{} = {}|{}|{}|{}|{}", fmt_value(&m.value), m.name, m.kind.as_str(), fmt_flags(m.flags.0, &MOD_FLAG_NAMES), fmt_flags(m.keyword_flags.0, &KEYWORD_FLAG_NAMES), tags)
}

/// `true` for the class-start `Condition:ConnectedTo<Class>Start` FLAG that PoB adds to
/// `node.modList` *after* `ProcessStats` built `node.modKey` (`PassiveTree.lua`), so it never
/// takes part in the key.
// @spec CAP-09#7.2, CAP-04#4.1
fn is_connected_flag(m: &Mod) -> bool {
    m.name.starts_with("Condition:ConnectedTo") && m.name.ends_with("Start") && m.kind.as_str() == "FLAG"
}

/// PoB `node.modKey`: `[formatMod(mod)]` over the node's parsed-line mods (`""` = no mods); the
/// class-start `ConnectedTo` flag is excluded as in PoB.
// @spec CAP-09#7.1, CAP-09#7.2
pub fn mod_key(mods: &[Mod]) -> String {
    mods.iter().filter(|m| !is_connected_flag(m)).map(|m| format!("[{}]", format_mod(m))).collect()
}

/// `env.radiusJewelList` coverage: for every node index, the 1-based list indices of the radius
/// jewel functions whose radius holds it (one list entry per jewel function, a function-less
/// radius jewel counting once, active non-sinister sockets in socket order).
// @spec CAP-09#7.2, CAP-04#6.5
pub fn radius_jewel_indices(t: &EffectiveTree) -> Vec<Vec<u32>> {
    let g = &t.ctx.graph;
    let mut out = vec![Vec::new(); g.len()];
    let mut index = 0u32;
    for j in t.jewels.iter().filter(|j| j.active && !g.node(j.socket).has(node_flags::SINISTER)) {
        let Some(r) = j.facts.radius else { continue };
        let nodes = g.in_radius(j.socket, r);
        for _ in 0..j.facts.funcs.len().max(1) {
            index += 1;
            for &i in nodes {
                out[i as usize].push(index);
            }
        }
    }
    out
}

// ---- Candidates -------------------------------------------------------------------------------

/// One Node Power candidate (CAP-09 §4 `Candidate`).
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// Node hash.
    pub id: u32,
    /// Graph index.
    pub idx: u32,
    pub name: String,
    /// PoB `node.type`.
    pub node_type: String,
    pub is_attribute: bool,
    pub alloc: bool,
    pub dist: u32,
    pub asc: Option<String>,
    pub mod_key: String,
    /// `("+"|"-") .. modKey` (CAP-09 §7.2).
    pub effect_key: String,
    /// Patch-0002 suffix: `|type[|attribute]|allocMode[|r<i>…][|m<mode>]`.
    pub key_suffix: String,
    /// Weapon set an unallocated candidate is added in (0 = both).
    pub add_mode: u8,
}

impl Candidate {
    /// Patch-0002 cache key (`effect_key .. key_suffix`).
    // @spec CAP-09#7.2, CAP-09#8
    pub fn cache_key(&self) -> String {
        format!("{}{}", self.effect_key, self.key_suffix)
    }

    /// The single-node overlay (`add_nodes` / `remove_nodes`).
    // @spec CAP-09#7.3
    pub fn tree_edit(&self) -> TreeEdit {
        set_edit(self.alloc, &[self.id], self.add_mode)
    }
}

/// Candidates (id ASC) with their distinct effect keys and Patch-0002 cache keys.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CandidateSet {
    pub rows: Vec<Candidate>,
    /// Distinct effect keys (CAP-09 §7.2).
    pub unique_keys: usize,
    /// Distinct cache keys, sorted lexicographically (the §8 work units).
    pub cache_keys: Vec<String>,
    /// Per row: index into `cache_keys`.
    pub key_of: Vec<usize>,
}

impl CandidateSet {
    /// Distinct Patch-0002 cache keys.
    // @spec CAP-09#7.2
    pub fn unique_cache_keys(&self) -> usize {
        self.cache_keys.len()
    }

    /// Per cache key: the rows sharing it (id ASC).
    // @spec CAP-09#7.2, CAP-09#8
    pub fn members(&self) -> Vec<Vec<usize>> {
        let mut m = vec![Vec::new(); self.cache_keys.len()];
        for (r, &k) in self.key_of.iter().enumerate() {
            m[k].push(r);
        }
        m
    }

    /// Restrict to the cache keys of [`shard`] `(index, count)`; key indices are renumbered.
    // @spec CAP-09#8
    pub fn sharded(&self, index: u32, count: u32) -> CandidateSet {
        let own = shard(self.cache_keys.len(), index, count);
        let remap: BTreeMap<usize, usize> = own.iter().enumerate().map(|(n, &o)| (o, n)).collect();
        let mut out = CandidateSet { cache_keys: own.iter().map(|&k| self.cache_keys[k].clone()).collect(), ..Default::default() };
        let mut effects = BTreeSet::new();
        for (r, c) in self.rows.iter().enumerate() {
            if let Some(&n) = remap.get(&self.key_of[r]) {
                effects.insert(c.effect_key.clone());
                out.rows.push(c.clone());
                out.key_of.push(n);
            }
        }
        out.unique_keys = effects.len();
        out
    }
}

/// Key indices owned by shard `index` of `count` over `n` sorted keys (`i % count == index`):
/// the shards of `0..count` partition `0..n` exactly.
// @spec CAP-09#8
pub fn shard(n: usize, index: u32, count: u32) -> Vec<usize> {
    let count = count.max(1) as usize;
    (0..n).filter(|i| i % count == index as usize).collect()
}

/// The effective tree the candidates are read from (the main env's weapon set).
// @spec CAP-09#7.1
fn main_tree(snap: &BaseSnapshot) -> &EffectiveTree {
    &snap.sets[usize::from(snap.weapon_set.clamp(1, 2) - 1)].effective
}

/// `sweep.unknown_node` error.
// @spec CAP-09#11
fn unknown_node(h: u32) -> Diagnostic {
    Diagnostic::error("sweep.unknown_node", CAP09, h.to_string(), format!("no passive node {h}"))
}

/// PowerBuilder distance (oracle `distance`): allocated = 0, else `pathDist` (1000 =
/// unreachable) lowered by allocated intuitive-leap-like providers to `max(min(leap.pathDist,
/// dist), 1)`.
// @spec CAP-09#7.1, CAP-04#10.3
fn distance(t: &EffectiveTree, idx: u32) -> u32 {
    if t.is_allocated(idx) {
        return 0;
    }
    let mut dist = t.path_dist(idx).map_or(UNREACHABLE_DIST, u32::from);
    for &p in t.paths.leap.get(&idx).map(Vec::as_slice).unwrap_or(&[]) {
        if t.is_allocated(p) {
            // An allocated provider has `leap.pathDist = 0`: `max(min(0, dist), 1) = 1`.
            dist = 1;
        }
    }
    dist
}

/// `true` when an `unlockConstraint` ascendancy node is not allocated (oracle
/// `hidden_by_locked_ascendancy`).
// @spec CAP-09#7.1
fn hidden_by_locked_ascendancy(t: &EffectiveTree, idx: u32) -> bool {
    let g = &t.ctx.graph;
    g.node(idx).unlock.iter().any(|&u| g.node(u).asc != 0 && !t.is_allocated(u))
}

/// Rust candidate filters (CAP-09 §7.1 item 7).
// @spec CAP-09#7.1
fn passes_filters(t: &EffectiveTree, idx: u32, f: &NodePowerFilters) -> bool {
    let g = &t.ctx.graph;
    let n = g.node(idx);
    if let Some(types) = &f.node_type {
        let ty = n.ntype.as_str().to_ascii_lowercase();
        if !types.iter().any(|w| {
            let w = w.to_ascii_lowercase();
            w == ty || (w == "attribute" && n.is_attribute)
        }) {
            return false;
        }
    }
    match f.ascendancy {
        Some(AscendancyFilter::Only) if n.asc == 0 => return false,
        Some(AscendancyFilter::Exclude) if n.asc != 0 => return false,
        _ => {}
    }
    if let Some(k) = f.keyword.as_deref().map(str::to_lowercase).filter(|k| !k.is_empty()) {
        let hit = t.name(idx).to_lowercase().contains(&k) || n.stats.iter().any(|s| s.to_lowercase().contains(&k));
        if !hit {
            return false;
        }
    }
    if let (Some(m), true) = (f.mode, t.is_allocated(idx)) {
        if t.paths.mode[idx as usize] != m {
            return false;
        }
    }
    true
}

/// CAP-09 §7.1 candidate selection (oracle `phase6_probe.candidate_list`), id ASC, with the §7.2
/// effect keys and the Patch-0002 cache keys.
// @spec CAP-09#7.1, CAP-09#7.2, CAP-09#10
pub fn select_candidates(snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<CandidateSet, Diagnostic> {
    let t = main_tree(snap);
    let g = &t.ctx.graph;
    let only: Option<BTreeSet<u32>> = match &spec.ids {
        Some(ids) => Some(ids.iter().map(|&h| g.index(h).ok_or_else(|| unknown_node(h))).collect::<Result<_, _>>()?),
        None => None,
    };
    let radius = radius_jewel_indices(t);
    let add_mode = spec.filters.mode.filter(|m| *m == 1 || *m == 2).unwrap_or(0);
    let mut rows: Vec<Candidate> = Vec::new();
    for idx in 0..g.len() as u32 {
        if only.as_ref().is_some_and(|o| !o.contains(&idx)) {
            continue;
        }
        let stats = t.stats(idx);
        if !stats.has_mod_key {
            continue;
        }
        let key = mod_key(&stats.mods);
        let h = g.hash(idx);
        let alloc = t.is_allocated(idx);
        if key.is_empty() || t.is_granted(idx) || snap.granted_ids.contains(&h) || hidden_by_locked_ascendancy(t, idx) || !(spec.allocated || only.is_some() || !alloc) {
            continue;
        }
        let dist = distance(t, idx);
        if !(alloc || dist < UNREACHABLE_DIST) || spec.max_depth.is_some_and(|m| dist > m) || !passes_filters(t, idx, &spec.filters) {
            continue;
        }
        let n = g.node(idx);
        let alloc_mode = if alloc { t.paths.mode[idx as usize] } else { 0 };
        let mut suffix = format!("|{}{}|{}", n.ntype.as_str(), if n.is_attribute { "|attribute" } else { "" }, alloc_mode);
        for r in &radius[idx as usize] {
            suffix.push_str(&format!("|r{r}"));
        }
        let mode = if alloc { 0 } else { add_mode };
        if mode != 0 {
            suffix.push_str(&format!("|m{mode}"));
        }
        let asc = (n.asc != 0).then(|| g.ascendancies.get(n.asc as usize).cloned().unwrap_or_default());
        rows.push(Candidate {
            id: h,
            idx,
            name: t.name(idx).to_string(),
            node_type: n.ntype.as_str().to_string(),
            is_attribute: n.is_attribute,
            alloc,
            dist,
            asc,
            effect_key: format!("{}{key}", if alloc { "-" } else { "+" }),
            mod_key: key,
            key_suffix: suffix,
            add_mode: mode,
        });
    }
    rows.sort_by_key(|c| c.id);
    let keys: BTreeSet<String> = rows.iter().map(Candidate::cache_key).collect();
    let cache_keys: Vec<String> = keys.into_iter().collect();
    let index: BTreeMap<&str, usize> = cache_keys.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
    let key_of = rows.iter().map(|c| index[c.cache_key().as_str()]).collect();
    let unique_keys = rows.iter().map(|c| c.effect_key.as_str()).collect::<BTreeSet<_>>().len();
    let set = CandidateSet { key_of, unique_keys, cache_keys, rows };
    Ok(match spec.shard {
        Some((i, n)) => set.sharded(i, n),
        None => set,
    })
}

// ---- Stat plumbing ----------------------------------------------------------------------------

/// The selectors of a sweep with the stage request they need and the base values they read.
struct StatPlan<'s> {
    sels: Vec<StatSelector>,
    req: DeltaRequest,
    before_eval: &'s Phase2Evaluation,
    before: StatSource<'s>,
    base_values: Vec<f64>,
}

/// One measured selector: `value` (`offence` for the pair) and the pair's `defence`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Measure {
    value: f64,
    defence: Option<f64>,
}

/// Validate selectors (`sweep.unknown_stat`, `sweep.stat_needs_fulldps`) and build the
/// [`DeltaRequest`] exactly like [`whatif`] does: `need_ehp` when a selector reads an EHP output
/// or a key the EHP stage rewrites on this snapshot.
// @spec CAP-09#4, CAP-09#5, CAP-09#7.3, CAP-09#11
fn stat_plan<'s>(snap: &'s BaseSnapshot, names: &[String], fulldps: bool) -> Result<StatPlan<'s>, Diagnostic> {
    let sels: Vec<StatSelector> = names.iter().map(|s| StatSelector::parse(s)).collect();
    let used_full_dps = snap.fulldps.as_ref().is_some_and(|f| f.result.has_rows());
    let base_src = StatSource { eval: Some(&snap.base_eval), fulldps: snap.fulldps.as_ref().map(|f| &*f.result), used_full_dps };
    for s in &sels {
        if s.needs_fulldps() {
            if !fulldps || snap.fulldps.is_none() {
                return Err(Diagnostic::error("sweep.stat_needs_fulldps", CAP09, s.name(), format!("{} needs fulldps = true", s.name())));
            }
        } else {
            s.read_stat(&base_src)?;
        }
    }
    let differs = |s: &StatSelector| match s {
        StatSelector::Key(k) => snap.base_eval.output(k).map(f64::to_bits) != snap.main_no_ehp_eval.output(k).map(f64::to_bits),
        StatSelector::Minion(k) => {
            let m = |e: &Phase2Evaluation| e.minion.as_ref().and_then(|x| x.output.get(k)).map(f64::to_bits);
            m(&snap.base_eval) != m(&snap.main_no_ehp_eval)
        }
        _ => false,
    };
    let need_ehp = sels.iter().any(|s| s.needs_ehp() || differs(s));
    let req = DeltaRequest { need_main: sels.iter().any(StatSelector::needs_main), need_ehp, need_fulldps: sels.iter().any(StatSelector::needs_fulldps) };
    let before_eval: &Phase2Evaluation = if need_ehp { &snap.base_eval } else { &snap.main_no_ehp_eval };
    let before = StatSource { eval: Some(before_eval), ..base_src };
    let base_values = sels.iter().map(|s| s.read_stat(&before).ok().flatten().unwrap_or(0.0)).collect();
    Ok(StatPlan { sels, req, before_eval, before, base_values })
}

impl StatPlan<'_> {
    /// Evaluate one tree overlay and measure every selector (`after − base`; the pair is
    /// `CalculateCombinedOffDefStat`, sign-flipped for removals when `flip`).
    // @spec CAP-09#7.3, CAP-09#6.2
    fn measure(&self, eng: &Engine<'_>, snap: &BaseSnapshot, edit: &TreeEdit, flip: bool) -> Vec<Measure> {
        let r = snap.evaluate_tree_delta_req(eng.pack, eng.game, eng.parser, eng.tree, eng.cat, edit, self.req);
        let after = StatSource { eval: r.eval.as_deref(), fulldps: r.fulldps.as_deref(), used_full_dps: self.before.used_full_dps };
        self.sels
            .iter()
            .zip(&self.base_values)
            .map(|(s, &b)| match s {
                StatSelector::OffenceDefence => {
                    let (o, d) = after.eval.map_or((0.0, 0.0), |a| offence_defence(self.before_eval, a));
                    let o = if o.is_finite() { o } else { 0.0 };
                    let d = if d.is_finite() { d } else { 0.0 };
                    if flip {
                        Measure { value: -o, defence: Some(-d) }
                    } else {
                        Measure { value: o, defence: Some(d) }
                    }
                }
                _ => Measure { value: s.read_stat(&after).ok().flatten().unwrap_or(0.0) - b, defence: None },
            })
            .collect()
    }
}

/// `(alloc ? remove_nodes : add_nodes)` over `ids` (added in weapon set `mode`).
// @spec CAP-09#7.3, CAP-09#7.4
fn set_edit(alloc: bool, ids: &[u32], mode: u8) -> TreeEdit {
    if alloc {
        TreeEdit { remove: ids.to_vec(), ..Default::default() }
    } else if mode == 0 {
        TreeEdit { add: ids.to_vec(), ..Default::default() }
    } else {
        TreeEdit { add_mode: ids.iter().map(|&h| (h, mode)).collect(), ..Default::default() }
    }
}

/// `perPoint = value / dist` when `dist > 0`, else `value`.
// @spec CAP-09#7.3, CAP-09#7.5
fn per_point(v: f64, dist: u32) -> f64 {
    if dist > 0 {
        v / f64::from(dist)
    } else {
        v
    }
}

/// Sort key of a value: NaN last, `-0.0 == 0.0` (Lua `>` semantics for the oracle's rows).
// @spec CAP-09#7.5
fn rank_key(v: Option<f64>) -> f64 {
    match v {
        Some(x) if x.is_nan() => f64::NEG_INFINITY,
        Some(0.0) => 0.0,
        Some(x) => x,
        None => f64::NEG_INFINITY,
    }
}

/// CAP-09 §7.5 total order (value DESC, id ASC), 1-based `rank`, then `limit`.
// @spec CAP-09#7.5
fn rank_rows(rows: &mut Vec<SweepRow>, by: impl Fn(&SweepRow) -> Option<f64>, limit: Option<usize>) {
    rows.sort_by(|a, b| rank_key(by(b)).total_cmp(&rank_key(by(a))).then(a.id.cmp(&b.id)));
    for (i, r) in rows.iter_mut().enumerate() {
        r.rank = Some(i as u32 + 1);
    }
    if let Some(l) = limit {
        rows.truncate(l);
    }
}

/// The row skeleton of a candidate.
// @spec CAP-09#4, CAP-09#7.3
fn base_row(c: &Candidate) -> SweepRow {
    SweepRow { id: c.id, name: c.name.clone(), node_type: Some(c.node_type.clone()), alloc: c.alloc, dist: c.dist, asc: Some(c.asc.clone().map(AscRef::Name)), ..Default::default() }
}

/// The selector names a spec asks for (`None` = the pair).
// @spec CAP-09#7.3
fn spec_stat(spec: &SweepSpec<'_>) -> String {
    spec.stat.clone().unwrap_or_else(|| PAIR.to_string())
}

// ---- Node Power -------------------------------------------------------------------------------

/// CAP-09 §7 Node Power for one selector (`spec.stat`, default `offence/defence`).
// @spec CAP-09#7.1, CAP-09#7.2, CAP-09#7.3, CAP-09#7.5, CAP-09#8
pub fn node_power(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<SweepResult, Diagnostic> {
    let eng = Engine { pack, game, parser, tree, cat };
    Ok(node_power_multi(&eng, snap, spec, &[spec_stat(spec)])?.remove(0))
}

/// Node Power for several selectors sharing one evaluation per Patch-0002 cache key (one
/// [`SweepResult`] per selector, in `stats` order).
// @spec CAP-09#7.2, CAP-09#7.3, CAP-09#7.5, CAP-09#8
pub fn node_power_multi(eng: &Engine<'_>, snap: &BaseSnapshot, spec: &SweepSpec<'_>, stats: &[String]) -> Result<Vec<SweepResult>, Diagnostic> {
    let t0 = clock_start();
    let plan = stat_plan(snap, stats, spec.fulldps)?;
    let set = select_candidates(snap, spec)?;
    let members = set.members();
    let threads = thread_count(spec.threads);
    let slots = par_run(set.cache_keys.len(), threads, &spec.control, |k| {
        let c = &set.rows[members[k][0]];
        plan.measure(eng, snap, &c.tree_edit(), c.alloc)
    });
    let evals = slots.iter().filter(|s| s.is_some()).count();
    let partial = evals < slots.len();
    let ms = clock_elapsed_ms(t0);
    let mut out = Vec::new();
    for (si, name) in stats.iter().enumerate() {
        let mut rows = Vec::new();
        for (r, c) in set.rows.iter().enumerate() {
            let Some(m) = slots[set.key_of[r]].as_ref().map(|v| v[si]) else { continue };
            let mut row = base_row(c);
            row.value = Some(m.value);
            row.per_point = Some(per_point(m.value, c.dist));
            if let Some(d) = m.defence {
                row.offence = Some(Some(m.value));
                row.defence = Some(Some(d));
            }
            rows.push(row);
        }
        let candidates = set.rows.len() as u64;
        rank_rows(&mut rows, |r| r.value, spec.limit);
        out.push(SweepResult {
            stat: name.clone(),
            rows,
            candidates,
            evals: evals as u64,
            unique_keys: Some(set.unique_keys as u64),
            ms: Some(ms),
            threads: Some(threads as u32),
            partial: partial.then_some(true),
            diagnostics: if partial { vec![cancelled(evals, set.cache_keys.len())] } else { Vec::new() },
        });
    }
    Ok(out)
}

/// Heatmap scale over the rows' `value` (or `perPoint`): min, max and nearest-rank p50 / p95 of
/// the finite values (`None` for an empty sweep).
// @spec CAP-09#7.5, CAP-11#5.3
pub fn compute_heatmap_scale(rows: &[SweepRow], per_point: bool) -> HeatmapScale {
    let mut v: Vec<f64> = rows.iter().filter_map(|r| if per_point { r.per_point } else { r.value }).filter(|x| x.is_finite()).collect();
    let field = Some(if per_point { "perPoint" } else { "value" }.to_string());
    if v.is_empty() {
        return HeatmapScale { field, ..Default::default() };
    }
    v.sort_by(f64::total_cmp);
    let q = |p: f64| v[((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1];
    HeatmapScale { min: Some(v[0]), max: Some(v[v.len() - 1]), p50: Some(q(0.5)), p95: Some(q(0.95)), field }
}

// ---- Power Report / path power ----------------------------------------------------------------

/// How a Power Report target's path value is formed (oracle `path_power.kind`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathKind {
    /// `pathValue = value` (dist ≤ 1, ascendancy, or ≤ 1 dependent).
    Single,
    /// Unallocated, non-ascendancy, dist > 1: `add_nodes{node.path}`.
    Path,
    /// Allocated, non-ascendancy, > 1 dependent: `remove_nodes{node.depends}`.
    Depends,
}

/// One Power Report target: its kind and the node order its steps follow (root side first for
/// a path; the node itself first for an orphan set).
#[derive(Debug, Clone, PartialEq)]
pub struct PathTarget {
    pub kind: PathKind,
    pub order: Vec<u32>,
}

/// CAP-09 §7.4 path set of a candidate (oracle `path_power`).
// @spec CAP-09#7.4
pub fn path_target(snap: &BaseSnapshot, c: &Candidate) -> PathTarget {
    let t = main_tree(snap);
    let g = &t.ctx.graph;
    let single = PathTarget { kind: PathKind::Single, order: vec![c.id] };
    if c.asc.is_some() {
        return single;
    }
    if !c.alloc && c.dist > 1 {
        if let Some(p) = t.path_to(c.idx, 0) {
            let mut order: Vec<u32> = p.nodes.iter().map(|&i| g.hash(i)).collect();
            order.reverse();
            return PathTarget { kind: PathKind::Path, order };
        }
    } else if c.alloc {
        let deps = t.orphans_if_removed(c.idx);
        if deps.len() > 1 {
            let mut rest: Vec<u32> = deps.iter().map(|&i| g.hash(i)).filter(|&h| h != c.id).collect();
            rest.sort_unstable();
            return PathTarget { kind: PathKind::Depends, order: std::iter::once(c.id).chain(rest).collect() };
        }
    }
    single
}

/// CAP-09 §7.4 Power Report for one selector: per target `value` (node alone), `pathValue` (whole
/// path / orphan set), `perPoint = pathValue / |path|`, `path` (sorted ids) and, with
/// `spec.path_steps`, the cumulative `path_steps`. Targets: `spec.ids`, else every candidate.
// @spec CAP-09#7.4, CAP-09#8
pub fn power_report(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<SweepResult, Diagnostic> {
    let eng = Engine { pack, game, parser, tree, cat };
    Ok(power_report_multi(&eng, snap, spec, &[spec_stat(spec)])?.remove(0))
}

/// Alias of [`power_report`] for explicit targets (CAP-09 §5 `path_power`).
// @spec CAP-09#7.4
pub fn path_power(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, snap: &BaseSnapshot, spec: &SweepSpec<'_>) -> Result<SweepResult, Diagnostic> {
    power_report(pack, game, parser, tree, cat, snap, spec)
}

/// Power Report for several selectors. Every overlay a target needs (the node alone, each path
/// prefix, the whole path) is a sorted node set; the distinct sets across all targets are
/// evaluated once each, in parallel, so shared travel prefixes cost one evaluation.
// @spec CAP-09#7.4, CAP-09#8
pub fn power_report_multi(eng: &Engine<'_>, snap: &BaseSnapshot, spec: &SweepSpec<'_>, stats: &[String]) -> Result<Vec<SweepResult>, Diagnostic> {
    let t0 = clock_start();
    let plan = stat_plan(snap, stats, spec.fulldps)?;
    let set = select_candidates(snap, &SweepSpec { allocated: spec.allocated || spec.ids.is_some(), ..spec.clone() })?;
    let targets: Vec<PathTarget> = set.rows.iter().map(|c| path_target(snap, c)).collect();
    let sorted = |ids: &[u32]| {
        let mut v = ids.to_vec();
        v.sort_unstable();
        v
    };
    // Every node set each target needs: (alloc, add_mode, sorted ids).
    let mut wanted: BTreeSet<(bool, u8, Vec<u32>)> = BTreeSet::new();
    for (c, t) in set.rows.iter().zip(&targets) {
        wanted.insert((c.alloc, c.add_mode, vec![c.id]));
        wanted.insert((c.alloc, c.add_mode, sorted(&t.order)));
        if spec.path_steps {
            for k in 1..=t.order.len() {
                wanted.insert((c.alloc, c.add_mode, sorted(&t.order[..k])));
            }
        }
    }
    let sets: Vec<(bool, u8, Vec<u32>)> = wanted.into_iter().collect();
    let threads = thread_count(spec.threads);
    let slots = par_run(sets.len(), threads, &spec.control, |i| {
        let (alloc, add_mode, ids) = &sets[i];
        plan.measure(eng, snap, &set_edit(*alloc, ids, *add_mode), *alloc)
    });
    let evals = slots.iter().filter(|s| s.is_some()).count();
    let partial = evals < slots.len();
    let index: BTreeMap<&(bool, u8, Vec<u32>), usize> = sets.iter().enumerate().map(|(i, s)| (s, i)).collect();
    let get = |alloc: bool, add_mode: u8, ids: &[u32]| -> Option<&Vec<Measure>> { slots[index[&(alloc, add_mode, sorted(ids))]].as_ref() };
    let names: BTreeMap<u32, String> = {
        let t = main_tree(snap);
        let g = &t.ctx.graph;
        targets.iter().flat_map(|t| t.order.iter()).filter_map(|&h| g.index(h).map(|i| (h, t.name(i).to_string()))).collect()
    };
    let ms = clock_elapsed_ms(t0);
    let mut out = Vec::new();
    for (si, name) in stats.iter().enumerate() {
        let mut rows = Vec::new();
        for (c, t) in set.rows.iter().zip(&targets) {
            let (Some(single), Some(whole)) = (get(c.alloc, c.add_mode, &[c.id]), get(c.alloc, c.add_mode, &t.order)) else { continue };
            let (v, pv) = (single[si], whole[si]);
            let mut row = base_row(c);
            row.value = Some(v.value);
            row.path_value = Some(Some(pv.value));
            row.per_point = Some(pv.value / t.order.len().max(1) as f64);
            if let Some(d) = v.defence {
                row.offence = Some(Some(v.value));
                row.defence = Some(Some(d));
            }
            row.path = Some(sorted(&t.order));
            if spec.path_steps {
                let mut steps = Vec::new();
                let mut prev = 0.0;
                let mut complete = true;
                for k in 1..=t.order.len() {
                    let Some(m) = get(c.alloc, c.add_mode, &t.order[..k]) else {
                        complete = false;
                        break;
                    };
                    let cum = m[si].value;
                    let h = t.order[k - 1];
                    steps.push(PowerReportPathStep { id: h, name: names.get(&h).cloned(), value: Some(cum - prev), cumulative: Some(cum), dist: Some(k as u32) });
                    prev = cum;
                }
                if !complete {
                    continue;
                }
                row.path_steps = Some(steps);
            }
            rows.push(row);
        }
        let candidates = set.rows.len() as u64;
        rank_rows(&mut rows, |r| r.path_value.flatten(), spec.limit);
        out.push(SweepResult {
            stat: name.clone(),
            rows,
            candidates,
            evals: evals as u64,
            unique_keys: Some(set.unique_keys as u64),
            ms: Some(ms),
            threads: Some(threads as u32),
            partial: partial.then_some(true),
            diagnostics: if partial { vec![cancelled(evals, sets.len())] } else { Vec::new() },
        });
    }
    Ok(out)
}

// ---- Upgrade sweeps ---------------------------------------------------------------------------

/// Tie-break key of an upgrade row: numeric ids compare as numbers (anoint node ids), else as
/// strings (oracle `id ASC`).
// @spec CAP-09#7.5, CAP-09#9
fn id_order(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        _ => a.cmp(b),
    }
}

/// Evaluate upgrade candidates in parallel (one [`whatif`] each), rank by `rank_stat` delta
/// (value DESC, id ASC). Rejected overlays are reported as diagnostics and counted in `skipped`.
// @spec CAP-09#9, CAP-09#7.5, CAP-09#8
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
// @spec CAP-09#9, CAP-04#10.6
pub fn anoint_pool(snap: &BaseSnapshot) -> Vec<u32> {
    let t = main_tree(snap);
    let g = &t.ctx.graph;
    let mut ids: Vec<u32> = (0..g.len() as u32).filter(|&i| !g.node(i).recipe.is_empty() && !t.is_allocated(i) && !t.is_granted(i) && !snap.granted_ids.contains(&g.hash(i))).map(|i| g.hash(i)).collect();
    ids.sort_unstable();
    ids
}

/// CAP-09 §9 anoint ranking: one `grant_passive` per pool notable (or the explicit `ids`, or
/// `sample` evenly spaced over the id-sorted pool: `pool[floor(k · |pool| / n)]`).
// @spec CAP-09#9, CAP-04#10.6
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

/// Support gems the gem selector lists (support effect, not item- or tree-granted, not legacy), name ASC,
/// with CAP-06 eligibility (`can_support`) against the group's active skills.
// @spec CAP-09#9, CAP-06#6.3
pub fn support_pool(eng: &Engine<'_>, snap: &BaseSnapshot, group: u32, limit: Option<usize>) -> Result<SupportPool, Diagnostic> {
    let doc = &snap.doc;
    let groups = doc.groups();
    let grp = groups.get((group as usize).wrapping_sub(1)).ok_or_else(|| Diagnostic::error("overlay.invalid_edit", CAP09, "overlay", format!("no socket group {group}")))?;
    let cat = eng.cat;
    let present: BTreeSet<String> = grp.gems.iter().filter_map(|g| g.gem_id.as_deref().and_then(|id| cat.gems.get(id)).map(|d| d.name.clone()).or_else(|| (!g.name_spec.is_empty()).then(|| g.name_spec.clone()))).collect();
    let ws = snap.weapon_set.clamp(1, 2);
    let set = &snap.sets[usize::from(ws - 1)];
    let env = evaluate_env(eng.game, doc, &set.tree_input, &snap.config, &set.equipment, &PerformOptions::default());
    let sopts = SkillOptions { weapon_set: Some(ws), main_socket_group: snap.opts.main_socket_group, ..Default::default() };
    let ss = resolve_skills(&SkillContext { catalog: cat, game: eng.game }, doc, &set.equipment, &env.player, &sopts);
    let actives = ss.group(group as usize);
    let mut list: Vec<(&str, &str)> = cat
        .gems
        .values()
        .filter_map(|g| {
            let e = cat.effect(&g.granted_effect_id)?;
            (e.support && !e.from_item && !e.from_tree && !e.legacy).then_some((g.name.as_str(), g.id.as_str()))
        })
        .collect();
    list.sort();
    let mut pool = SupportPool::default();
    for (name, id) in list {
        if present.contains(name) {
            pool.already_socketed += 1;
            continue;
        }
        let eff = cat.gems.get(id).and_then(|g| cat.effect(&g.granted_effect_id)).expect("support effect");
        let ok = actives.iter().any(|a| {
            let t = SupportTarget { effect: a.effect, has_gem: a.gem.is_some(), source_from_item: a.from_item, skill_types: &a.skill_types, minion_skill_types: a.minion_skill_types.as_ref(), summon: None, actor_is_player: true };
            can_support(cat, eff, false, &t).is_ok()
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
// @spec CAP-09#9, CAP-06#6.3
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
// @spec CAP-09#9, CAP-05#10.1
pub fn item_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, items: &[ItemCandidate], spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let cands: Vec<UpgradeCandidate> = items.iter().enumerate().map(|(i, it)| UpgradeCandidate { id: format!("{i:04}"), label: it.label.clone(), edits: vec![OverlayEdit::ReplaceItem { slot: it.slot.clone(), raw: it.raw.clone() }], recipe: None }).collect();
    upgrade_sweep(eng, snap, UpgradeKind::Item, &cands, spec)
}

/// CAP-09 §9 rune comparison: `(slot, 0-based socket, rune)` per candidate.
// @spec CAP-09#9, CAP-05#10.1
pub fn rune_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, runes: &[(String, usize, String)], spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let cands: Vec<UpgradeCandidate> = runes
        .iter()
        .map(|(slot, socket, rune)| UpgradeCandidate { id: format!("{slot}#{}:{rune}", socket + 1), label: format!("{rune} in {slot} socket {}", socket + 1), edits: vec![OverlayEdit::ReplaceRune { slot: slot.clone(), socket: *socket, rune: rune.clone() }], recipe: None })
        .collect();
    upgrade_sweep(eng, snap, UpgradeKind::Rune, &cands, spec)
}

/// Lua `tostring` of a config value (the oracle's config row id).
// @spec CAP-09#9, CAP-10#6.4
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
// @spec CAP-09#9, CAP-10#6.4
pub fn config_sweep(eng: &Engine<'_>, snap: &BaseSnapshot, var: Option<&str>, values: Option<&[Option<ConfigValue>]>, spec: &UpgradeSpec<'_>) -> Result<UpgradeResult, Diagnostic> {
    let var = var.unwrap_or("enemyIsBoss");
    let default: Vec<Option<ConfigValue>> = BOSS_VALUES.iter().map(|s| Some(ConfigValue::String(s.to_string()))).collect();
    let values = values.unwrap_or(&default);
    let cands: Vec<UpgradeCandidate> = values.iter().map(|v| UpgradeCandidate { id: config_id(v), label: format!("{var} = {}", config_id(v)), edits: vec![OverlayEdit::SetConfig { var: var.to_string(), value: v.clone() }], recipe: None }).collect();
    upgrade_sweep(eng, snap, UpgradeKind::Config, &cands, spec)
}

// ---- JSON (wire names; byte-identical across thread counts) -----------------------------------

/// Number or JSON null.
// @spec CAP-09#8
fn num(v: Option<f64>) -> J {
    v.map_or(J::Null, |x| json!(x))
}

/// One row in wire shape (`type`, `perPoint`, `pathValue`; absent options omitted).
// @spec CAP-09#4, CAP-09#8
pub fn row_json(r: &SweepRow) -> J {
    let mut m = serde_json::Map::new();
    m.insert("id".into(), json!(r.id));
    m.insert("name".into(), json!(r.name));
    if let Some(t) = &r.node_type {
        m.insert("type".into(), json!(t));
    }
    m.insert("alloc".into(), json!(r.alloc));
    m.insert("dist".into(), json!(r.dist));
    if let Some(a) = &r.asc {
        m.insert(
            "asc".into(),
            match a {
                None => J::Null,
                Some(AscRef::Flag(b)) => json!(b),
                Some(AscRef::Name(s)) => json!(s),
            },
        );
    }
    m.insert("value".into(), num(r.value));
    m.insert("perPoint".into(), num(r.per_point));
    for (k, v) in [("pathValue", r.path_value), ("offence", r.offence), ("defence", r.defence)] {
        if let Some(v) = v {
            m.insert(k.into(), num(v));
        }
    }
    if let Some(x) = r.rank {
        m.insert("rank".into(), json!(x));
    }
    if let Some(p) = &r.path {
        m.insert("path".into(), json!(p));
    }
    if let Some(s) = &r.path_steps {
        let steps: Vec<J> = s.iter().map(|s| json!({ "id": s.id, "name": s.name, "value": num(s.value), "cumulative": num(s.cumulative), "dist": s.dist })).collect();
        m.insert("path_steps".into(), J::Array(steps));
    }
    if let Some(v) = &r.variant {
        m.insert("variant".into(), json!(v));
    }
    J::Object(m)
}

/// A SweepResult in wire shape; `with_timing = false` drops `ms` (CAP-09 §8: byte-identical
/// minus timing fields).
// @spec CAP-09#8, CAP-09#4
pub fn sweep_json(r: &SweepResult, with_timing: bool) -> J {
    let mut m = serde_json::Map::new();
    m.insert("stat".into(), json!(r.stat));
    m.insert("rows".into(), J::Array(r.rows.iter().map(row_json).collect()));
    m.insert("candidates".into(), json!(r.candidates));
    m.insert("evals".into(), json!(r.evals));
    if let Some(u) = r.unique_keys {
        m.insert("unique_keys".into(), json!(u));
    }
    if with_timing {
        m.insert("ms".into(), num(r.ms));
        m.insert("threads".into(), json!(r.threads));
    }
    if let Some(p) = r.partial {
        m.insert("partial".into(), json!(p));
    }
    m.insert("diagnostics".into(), J::Array(r.diagnostics.iter().map(|d| json!({ "code": d.code, "message": d.message })).collect()));
    J::Object(m)
}
