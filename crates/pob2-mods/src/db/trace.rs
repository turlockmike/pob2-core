//! Read tracing for CAP-09 §6.2 incremental tree-delta reuse: records every ModDB query made
//! inside a [`ReadTrace::scope`] on the current thread with zero-overhead fast path when inactive.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::flags::KeywordFlags;
use crate::model::{Mod, ModKind};

use super::{ModDB, QueryConfig, StatId};

impl<'p> ModDB<'p> {
    /// Mark this layer as holding what-if-variable mods (see [`ReadTrace`]): only queries whose
    /// layer chain contains a traced layer, and raw / whole-layer reads of a traced layer, are
    /// recorded. Every DB a tree mod (or a copy of one) enters must be marked.
    // @spec CAP-09#6.2
    pub fn set_traced(&mut self, v: bool) {
        self.traced = v;
    }

    /// Whether this layer is traced ([`Self::set_traced`]).
    // @spec CAP-09#6.2
    pub fn is_traced(&self) -> bool {
        self.traced
    }

    /// Whether a read through this DB (own layer or any parent) must be recorded.
    // @spec CAP-09#6.2
    #[inline]
    fn chain_traced(&self) -> bool {
        TRACE_ACTIVE.load(Ordering::Relaxed) != 0 && self.layers().any(|l| l.traced)
    }

    /// Record a filtered query when the layer chain is traced.
    // @spec CAP-09#6.2
    #[inline]
    pub(super) fn trace_q(&self, kinds: u8, cfg: &QueryConfig<'_>, stats: &[&str]) {
        if self.chain_traced() {
            trace_query(kinds, cfg, stats);
        }
    }

    /// Record a filtered query by [`StatId`] when the layer chain is traced.
    // @spec CAP-09#6.2
    #[inline]
    pub(super) fn trace_q_ids(&self, kinds: u8, cfg: &QueryConfig<'_>, stats: &[StatId]) {
        if self.chain_traced() {
            let names: Vec<&'static str> = stats.iter().map(|id| id.as_str()).collect();
            trace_query(kinds, cfg, &names);
        }
    }

    /// Record an unfiltered own-layer bucket read when this layer is traced.
    // @spec CAP-09#6.2
    #[inline]
    pub(super) fn trace_own_raw(&self, name: &str) {
        if self.traced {
            trace_raw(name);
        }
    }

    /// Record a whole-layer read when this layer is traced.
    // @spec CAP-09#6.2
    #[inline]
    pub(super) fn trace_own_all(&self) {
        if self.traced {
            trace_all();
        }
    }
}

/// Number of live [`ReadTrace::scope`]s on any thread: the zero-overhead fast path is one relaxed
/// load when no trace is recording.
static TRACE_ACTIVE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The recorders of this thread's open scopes (innermost last); every read lands in all of them,
    /// so an outer trace is always a superset of the traces nested in it.
    static TRACE_STACK: RefCell<Vec<ReadTrace>> = const { RefCell::new(Vec::new()) };
}

/// Kind mask covering every [`ModKind`] (`Tabulate(nil, …)`, raw bucket reads).
pub const ALL_KINDS: u8 = 0xFF;

/// Bit of a [`ModKind`] in [`ReadEntry::kinds_mask`]; every `Other` kind shares the top bit.
// @spec CAP-09#6.2
pub fn kind_bit(k: &ModKind) -> u8 {
    match k {
        ModKind::Base => 1,
        ModKind::Inc => 2,
        ModKind::More => 4,
        ModKind::Override => 8,
        ModKind::Flag => 16,
        ModKind::List => 32,
        ModKind::Max => 64,
        ModKind::Other(_) => 128,
    }
}

/// What the traced code asked of one stat name, over every query that named it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReadEntry {
    /// [`kind_bit`]s of the kinds queried.
    pub kinds_mask: u8,
    /// Bitwise OR of every query's `cfg.flags`.
    pub flags_union: u64,
    /// Bitwise OR of every query's `cfg.keyword_flags` (the `MATCH_ALL` marker excluded).
    pub kw_union: u64,
    /// The bucket was read without flag filtering (`mods()`, `ReplaceMod`).
    pub any_flags: bool,
    /// The bucket was read without keyword filtering.
    pub any_kw: bool,
}

/// Every ModDB read made on this thread inside a [`ReadTrace::scope`], keyed by stat name.
///
/// Soundness: a query over stat `s` only ever looks at mods named `s` whose kind it asks for and
/// that pass `base_match` (`cfg.flags ⊇ mod.flags`, `MatchKeywordFlags`). [`Self::mod_can_affect`]
/// returns `false` only when no recorded query could have matched the mod, so adding or removing
/// such a mod leaves every recorded query's answer — and therefore the traced computation, which
/// observes mods only through these reads — bit-identical.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReadTrace {
    pub stats: BTreeMap<String, ReadEntry>,
    /// A whole-DB read (`names()`, `len()`, `is_empty()`): every mod may matter.
    pub queried_all: bool,
}

/// Closes a scope (pops its recorder, lowers the live count), also when the closure unwinds.
struct ScopeGuard;

impl Drop for ScopeGuard {
    // @spec CAP-09#6.2
    fn drop(&mut self) {
        TRACE_STACK.with(|s| {
            s.borrow_mut().pop();
        });
        TRACE_ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

impl ReadTrace {
    /// Run `f`, recording every ModDB read it makes on this thread.
    // @spec CAP-09#6.2
    pub fn scope<T>(f: impl FnOnce() -> T) -> (T, ReadTrace) {
        TRACE_STACK.with(|s| s.borrow_mut().push(ReadTrace::default()));
        TRACE_ACTIVE.fetch_add(1, Ordering::Relaxed);
        let _guard = ScopeGuard;
        let out = f();
        let trace = TRACE_STACK.with(|s| s.borrow_mut().last_mut().map(std::mem::take)).unwrap_or_default();
        (out, trace)
    }

    /// `true` while at least one scope records on this thread.
    // @spec CAP-09#6.2
    pub fn is_recording() -> bool {
        TRACE_ACTIVE.load(Ordering::Relaxed) != 0 && TRACE_STACK.with(|s| !s.borrow().is_empty())
    }

    /// Fold `other` into `self` (the union of two traced computations).
    // @spec CAP-09#6.2
    pub fn merge(&mut self, other: &ReadTrace) {
        self.queried_all |= other.queried_all;
        for (k, e) in &other.stats {
            let d = self.stats.entry(k.clone()).or_default();
            d.kinds_mask |= e.kinds_mask;
            d.flags_union |= e.flags_union;
            d.kw_union |= e.kw_union;
            d.any_flags |= e.any_flags;
            d.any_kw |= e.any_kw;
        }
    }

    /// Whether adding or removing `m` could change any recorded read (no false negatives).
    // @spec CAP-09#6.2
    pub fn mod_can_affect(&self, m: &Mod) -> bool {
        if self.queried_all {
            return true;
        }
        let Some(e) = self.stats.get(m.name.as_str()) else { return false };
        if kind_bit(&m.kind) & e.kinds_mask == 0 {
            return false;
        }
        // `band(cfg.flags, mod.flags) == mod.flags`: a mod bit no query ever set never matches.
        if !e.any_flags && m.flags.0 & !e.flags_union != 0 {
            return false;
        }
        if !e.any_kw {
            let all = KeywordFlags::MATCH_ALL.0;
            let mk = m.keyword_flags.0 & !all;
            if m.keyword_flags.0 & all != 0 {
                // MATCH_ALL: some query must hold every mod bit.
                if mk & !e.kw_union != 0 {
                    return false;
                }
            } else if mk != 0 && mk & e.kw_union == 0 {
                // match-any: some query must share at least one bit.
                return false;
            }
        }
        true
    }

    /// `true` when any mod of `mods` could change a recorded read.
    // @spec CAP-09#6.2
    pub fn any_can_affect<'m>(&self, mods: impl IntoIterator<Item = &'m Mod>) -> bool {
        mods.into_iter().any(|m| self.mod_can_affect(m))
    }

    /// Record one read in this recorder.
    // @spec CAP-09#6.2
    fn record(&mut self, kinds: u8, flags: u64, kw: u64, raw: bool, stats: &[&str]) {
        for name in stats {
            let e = match self.stats.get_mut(*name) {
                Some(e) => e,
                None => self.stats.entry((*name).to_string()).or_default(),
            };
            e.kinds_mask |= kinds;
            e.flags_union |= flags;
            e.kw_union |= kw;
            e.any_flags |= raw;
            e.any_kw |= raw;
        }
    }
}

/// Apply `f` to every open recorder of this thread (no-op on the fast path).
// @spec CAP-09#6.2
#[inline]
fn with_recorders(f: impl Fn(&mut ReadTrace)) {
    if TRACE_ACTIVE.load(Ordering::Relaxed) == 0 {
        return;
    }
    TRACE_STACK.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            for t in s.iter_mut() {
                f(t);
            }
        }
    });
}

/// Record a filtered query (`Sum` / `More` / `Flag` / `Override` / `List` / `Tabulate` / `HasMod`).
// @spec CAP-09#6.2
#[inline]
fn trace_query(kinds: u8, cfg: &QueryConfig<'_>, stats: &[&str]) {
    with_recorders(|t| t.record(kinds, cfg.flags.0, cfg.keyword_flags.0 & !KeywordFlags::MATCH_ALL.0, false, stats));
}

/// Record an unfiltered read of one bucket (`mods()`, `ReplaceMod`).
// @spec CAP-09#6.2
#[inline]
fn trace_raw(name: &str) {
    with_recorders(|t| t.record(ALL_KINDS, 0, 0, true, &[name]));
}

/// Record a whole-DB read.
// @spec CAP-09#6.2
#[inline]
fn trace_all() {
    with_recorders(|t| t.queried_all = true);
}
