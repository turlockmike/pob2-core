//! Opt-in `ModDB` hot-path call counters (`--features pob2-mods/profile-counters`).
//! Compiled out completely in default builds (zero overhead, zero behavior change).

use std::sync::atomic::{AtomicU64, Ordering};

/// Snapshot of `ModDB` call counts collected since the last [`reset_profile_counters`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ProfileCounters {
    pub sum: u64,
    pub more: u64,
    pub flag: u64,
    pub override_val: u64,
    pub list: u64,
    pub tabulate: u64,
    pub has_mod: u64,
    pub add_mod: u64,
    pub bucket_lookups: u64,
    pub bucket_hits: u64,
    pub bucket_misses: u64,
    pub mods_scanned: u64,
    pub moddb_clones: u64,
    pub moddb_new: u64,
}

pub(crate) static CNT_SUM: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_MORE: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_FLAG: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_OVERRIDE: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_LIST: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_TABULATE: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_HAS_MOD: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_ADD_MOD: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_BUCKET_LOOKUPS: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_BUCKET_HITS: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_BUCKET_MISSES: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_MODS_SCANNED: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_CLONES: AtomicU64 = AtomicU64::new(0);
pub(crate) static CNT_NEW: AtomicU64 = AtomicU64::new(0);

/// Reset all `ModDB` profiling counters to zero.
// @spec CAP-03#5
pub fn reset_profile_counters() {
    for c in [
        &CNT_SUM,
        &CNT_MORE,
        &CNT_FLAG,
        &CNT_OVERRIDE,
        &CNT_LIST,
        &CNT_TABULATE,
        &CNT_HAS_MOD,
        &CNT_ADD_MOD,
        &CNT_BUCKET_LOOKUPS,
        &CNT_BUCKET_HITS,
        &CNT_BUCKET_MISSES,
        &CNT_MODS_SCANNED,
        &CNT_CLONES,
        &CNT_NEW,
    ] {
        c.store(0, Ordering::Relaxed);
    }
}

/// Read the current `ModDB` profiling counters.
// @spec CAP-03#5
pub fn snapshot_profile_counters() -> ProfileCounters {
    ProfileCounters {
        sum: CNT_SUM.load(Ordering::Relaxed),
        more: CNT_MORE.load(Ordering::Relaxed),
        flag: CNT_FLAG.load(Ordering::Relaxed),
        override_val: CNT_OVERRIDE.load(Ordering::Relaxed),
        list: CNT_LIST.load(Ordering::Relaxed),
        tabulate: CNT_TABULATE.load(Ordering::Relaxed),
        has_mod: CNT_HAS_MOD.load(Ordering::Relaxed),
        add_mod: CNT_ADD_MOD.load(Ordering::Relaxed),
        bucket_lookups: CNT_BUCKET_LOOKUPS.load(Ordering::Relaxed),
        bucket_hits: CNT_BUCKET_HITS.load(Ordering::Relaxed),
        bucket_misses: CNT_BUCKET_MISSES.load(Ordering::Relaxed),
        mods_scanned: CNT_MODS_SCANNED.load(Ordering::Relaxed),
        moddb_clones: CNT_CLONES.load(Ordering::Relaxed),
        moddb_new: CNT_NEW.load(Ordering::Relaxed),
    }
}
