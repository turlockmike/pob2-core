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
//! through [`crate::overlay::whatif`].

// `Diagnostic` is the engine's error type (as in `overlay.rs`).
#![allow(clippy::result_large_err)]

mod candidates;
mod node_power;
mod power_report;
mod upgrade;

pub use candidates::{format_mod, mod_key, radius_jewel_indices, select_candidates, shard, Candidate, CandidateSet};
pub use node_power::{compute_heatmap_scale, node_power, node_power_multi};
pub use power_report::{path_power, path_target, power_report, power_report_multi, PathKind, PathTarget};
pub use upgrade::{anoint_pool, anoint_sweep, config_sweep, item_sweep, rune_sweep, support_pool, support_sweep, upgrade_sweep, ItemCandidate, SupportPool};

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use pob2_data::Diagnostic;
use serde_json::{json, Value as J};

use crate::overlay::{OverlayEdit, RedFlag, Scorecard};
#[allow(unused_imports)]
use crate::snapshot::{BaseSnapshot, DeltaRequest};
use crate::CAP09;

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
pub(super) fn thread_count(threads: usize) -> usize {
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
    par_run_chunked(n, threads, 1, ctl, f)
}

#[cfg(not(target_arch = "wasm32"))]
mod worker_pool {
    use std::any::Any;
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    struct Job {
        run: unsafe fn(*const (), usize),
        ctx: *const (),
        panicked: *const Mutex<Option<Box<dyn Any + Send>>>,
    }

    // SAFETY: `Job` is only visible to workers during the synchronous `execute` barrier; the
    // caller blocks until every active worker exits before freeing `ctx` and `panicked`.
    unsafe impl Send for Job {}

    struct PoolState {
        job: Option<Job>,
        generation: u64,
        active_workers: usize,
        done_workers: usize,
    }

    pub(super) struct SweepPool {
        run_lock: Mutex<()>,
        shared: Arc<(Mutex<PoolState>, Condvar, Condvar)>,
        capacity: usize,
    }

    static POOL: OnceLock<SweepPool> = OnceLock::new();

    /// Process-wide persistent worker pool for CAP-09 parallel sweeps (spawns OS threads once,
    /// keeping thread-local `pob2-mods` stat interners and allocator arenas warm across stages).
    // @spec CAP-09#8, CAP-09#5
    pub(super) fn global() -> &'static SweepPool {
        POOL.get_or_init(|| {
            let capacity = std::thread::available_parallelism().map_or(1, |n| n.get()).saturating_sub(1);
            let shared = Arc::new((
                Mutex::new(PoolState { job: None, generation: 0, active_workers: 0, done_workers: 0 }),
                Condvar::new(),
                Condvar::new(),
            ));
            for id in 1..=capacity {
                let s = Arc::clone(&shared);
                let _ = std::thread::Builder::new().name(format!("pob2-sweep-{id}")).spawn(move || {
                    let (mu, wake, done) = &*s;
                    let mut seen = 0u64;
                    loop {
                        let (run_fn, ctx, panicked) = {
                            let mut g = mu.lock().expect("sweep pool poisoned");
                            while g.generation == seen || id > g.active_workers {
                                g = wake.wait(g).expect("sweep pool poisoned");
                            }
                            seen = g.generation;
                            let j = g.job.as_ref().expect("active job");
                            (j.run, j.ctx, j.panicked)
                        };
                        let res = catch_unwind(AssertUnwindSafe(|| unsafe { run_fn(ctx, id) }));
                        if let Err(payload) = res {
                            // SAFETY: `panicked` lives on the caller's stack until `done_workers == active_workers`.
                            let slot = unsafe { &*panicked };
                            if let Ok(mut guard) = slot.lock() {
                                if guard.is_none() {
                                    *guard = Some(payload);
                                }
                            }
                        }
                        let mut g = mu.lock().expect("sweep pool poisoned");
                        g.done_workers += 1;
                        if g.done_workers == g.active_workers {
                            done.notify_one();
                        }
                    }
                });
            }
            SweepPool { run_lock: Mutex::new(()), shared, capacity }
        })
    }

    impl SweepPool {
        /// Run `worker_fn(worker_id)` on `threads` threads (`0` on the calling thread, `1..threads`
        /// on pooled workers). Returns `false` if the pool is already busy or has fewer workers
        /// than requested so the caller falls back cleanly to `std::thread::scope`.
        // @spec CAP-09#8, CAP-09#5
        pub(super) fn try_run<F: Fn(usize) + Sync>(&self, threads: usize, worker_fn: &F) -> bool {
            let need = threads.saturating_sub(1);
            if need == 0 || need > self.capacity {
                return false;
            }
            let Ok(_guard) = self.run_lock.try_lock() else {
                return false;
            };
            // @spec CAP-09#8, CAP-09#5
            unsafe fn trampoline<F: Fn(usize) + Sync>(ctx: *const (), id: usize) {
                let f = unsafe { &*(ctx as *const F) };
                f(id);
            }
            let panicked: Mutex<Option<Box<dyn Any + Send>>> = Mutex::new(None);
            let (mu, wake, done) = &*self.shared;
            {
                let mut g = mu.lock().expect("sweep pool poisoned");
                g.job = Some(Job {
                    run: trampoline::<F>,
                    ctx: (worker_fn as *const F).cast(),
                    panicked: &panicked as *const _,
                });
                g.active_workers = need;
                g.done_workers = 0;
                g.generation = g.generation.wrapping_add(1);
                wake.notify_all();
            }
            let local_res = catch_unwind(AssertUnwindSafe(|| worker_fn(0)));
            {
                let mut g = mu.lock().expect("sweep pool poisoned");
                while g.done_workers < need {
                    g = done.wait(g).expect("sweep pool poisoned");
                }
                g.job = None;
                g.active_workers = 0;
            }
            if let Err(p) = local_res {
                resume_unwind(p);
            }
            if let Some(p) = panicked.into_inner().ok().flatten() {
                resume_unwind(p);
            }
            true
        }
    }
}

/// Chunked work-stealing map over `0..n` (same deterministic slot ordering as [`par_run`], with
/// reduced atomic contention on cheap setup loops and the calling thread acting as worker #0).
// @spec CAP-09#8, CAP-09#5
pub(crate) fn par_run_chunked<R: Send>(n: usize, threads: usize, chunk: usize, ctl: &SweepControl<'_>, f: impl Fn(usize) -> R + Sync) -> Vec<Option<R>> {
    let chunk = chunk.max(1);
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let has_progress = ctl.progress.is_some();
    let worker = || {
        let mut out = Vec::new();
        loop {
            if ctl.stopped() {
                break;
            }
            let start = next.fetch_add(chunk, Ordering::Relaxed);
            if start >= n {
                break;
            }
            let end = (start + chunk).min(n);
            for i in start..end {
                if i > start && ctl.stopped() {
                    return out;
                }
                out.push((i, f(i)));
                if has_progress {
                    let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                    if let Some(p) = ctl.progress {
                        p(d, n);
                    }
                }
            }
        }
        out
    };
    let mut slots: Vec<Option<R>> = (0..n).map(|_| None).collect();
    let threads = thread_count(threads).clamp(1, n.max(1));
    #[cfg(not(target_arch = "wasm32"))]
    if threads > 1 {
        let buckets: Vec<std::sync::Mutex<Vec<(usize, R)>>> = (0..threads).map(|_| std::sync::Mutex::new(Vec::new())).collect();
        let run_pooled = |wid: usize| {
            let local = worker();
            *buckets[wid].lock().expect("bucket poisoned") = local;
        };
        if worker_pool::global().try_run(threads, &run_pooled) {
            for b in buckets {
                for (i, r) in b.into_inner().expect("bucket poisoned") {
                    slots[i] = Some(r);
                }
            }
            return slots;
        }
        std::thread::scope(|s| {
            let handles: Vec<_> = (1..threads).map(|_| s.spawn(worker)).collect();
            let local = worker();
            for (i, r) in local {
                slots[i] = Some(r);
            }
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
pub(super) fn cancelled(done: usize, total: usize) -> Diagnostic {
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
