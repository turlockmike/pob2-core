//! Interned [`StatId`] table, fast non-cryptographic [`fx_hash_str`] (pure ALU, zero TLS on hot
//! `&str` queries), and 512-bit 2-hash [`PresenceBloom`] for `ModDB` (`wasm32-unknown-unknown`-safe,
//! CAP-03 §5).
//!
//! C2 determinism: `StatId` values and 64-bit hashes are internal lookup keys only. Every
//! externally visible iteration (e.g. `ModDB::names`) sorts by `&str`, and every query (`Sum`,
//! `More`, `Flag`, `Override`, `List`, `Tabulate`, `HasMod`) iterates the caller's stat slice in
//! exact order and each bucket's `Vec<Mod>` in exact insertion order — never iterating a hash
//! table for floating-point accumulation.

use std::borrow::Borrow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{OnceLock, RwLock};

/// Compact interned identifier for a stat name (`Mod::name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StatId(pub u32);

const FX_K: u64 = 0x517c_c1b7_2722_0a95;

/// Fast deterministic 64-bit FxHash of a stat name (`>= 1`, never `0`, so `0` can serve as an
/// empty-slot sentinel in open-addressed tables). Pure ALU, zero allocations, zero TLS.
// @spec CAP-03#5
#[inline(always)]
pub(super) fn fx_hash_str(s: &str) -> u64 {
    let mut bytes = s.as_bytes();
    let mut hash: u64 = bytes.len() as u64;
    while bytes.len() >= 8 {
        let w = u64::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]]);
        hash = (hash.rotate_left(5) ^ w).wrapping_mul(FX_K);
        bytes = &bytes[8..];
    }
    if bytes.len() >= 4 {
        let w = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64;
        hash = (hash.rotate_left(5) ^ w).wrapping_mul(FX_K);
        bytes = &bytes[4..];
    }
    if bytes.len() >= 2 {
        let w = u16::from_ne_bytes([bytes[0], bytes[1]]) as u64;
        hash = (hash.rotate_left(5) ^ w).wrapping_mul(FX_K);
        bytes = &bytes[2..];
    }
    if !bytes.is_empty() {
        hash = (hash.rotate_left(5) ^ (bytes[0] as u64)).wrapping_mul(FX_K);
    }
    // Final avalanche so both low and high 32-bit halves have strong entropy for bloom + table indexing.
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51_afd7_ed55_8ccd);
    hash ^= hash >> 33;
    hash | 1
}

/// Fast non-cryptographic hasher (FxHash) with zero external crate dependencies.
#[derive(Default)]
pub struct FxHasher {
    hash: u64,
}

impl FxHasher {
    // @spec CAP-03#5
    #[inline(always)]
    fn mix(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(FX_K);
    }
}

impl Hasher for FxHasher {
    // @spec CAP-03#5
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.hash ^ (self.hash >> 32)
    }

    // @spec CAP-03#5
    #[inline(always)]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            let w = u64::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]]);
            self.mix(w);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let w = u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64;
            self.mix(w);
            bytes = &bytes[4..];
        }
        if bytes.len() >= 2 {
            let w = u16::from_ne_bytes([bytes[0], bytes[1]]) as u64;
            self.mix(w);
            bytes = &bytes[2..];
        }
        if !bytes.is_empty() {
            self.mix(bytes[0] as u64);
        }
    }

    // @spec CAP-03#5
    #[inline(always)]
    fn write_u8(&mut self, i: u8) {
        self.mix(i as u64);
    }

    // @spec CAP-03#5
    #[inline(always)]
    fn write_u32(&mut self, i: u32) {
        self.mix(i as u64);
    }

    // @spec CAP-03#5
    #[inline(always)]
    fn write_u64(&mut self, i: u64) {
        self.mix(i);
    }

    // @spec CAP-03#5
    #[inline(always)]
    fn write_usize(&mut self, i: usize) {
        self.mix(i as u64);
    }
}

/// [`BuildHasher`] for [`FxHasher`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FxBuildHasher;

impl BuildHasher for FxBuildHasher {
    type Hasher = FxHasher;

    // @spec CAP-03#5
    #[inline(always)]
    fn build_hasher(&self) -> FxHasher {
        FxHasher::default()
    }
}

/// HashMap backed by [`FxBuildHasher`]. Never iterated in floating-point-sensitive code.
pub type FxHashMap<K, V> = HashMap<K, V, FxBuildHasher>;

/// Create an empty [`FxHashMap`] with zero initial heap allocation.
// @spec CAP-03#5
#[inline]
pub(super) fn fx_map<K, V>() -> FxHashMap<K, V> {
    HashMap::with_hasher(FxBuildHasher)
}

/// Create an [`FxHashMap`] with reserved capacity.
// @spec CAP-03#5
#[inline]
pub(super) fn fx_map_with_capacity<K, V>(cap: usize) -> FxHashMap<K, V> {
    HashMap::with_capacity_and_hasher(cap, FxBuildHasher)
}

/// Global interner state (process-wide, append-only; `&'static str` entries live forever).
struct GlobalInterner {
    by_str: FxHashMap<&'static str, StatId>,
    entries: Vec<(&'static str, u64)>,
}

impl GlobalInterner {
    // @spec CAP-03#5
    fn new() -> Self {
        GlobalInterner { by_str: fx_map_with_capacity(512), entries: Vec::with_capacity(512) }
    }
}

static GLOBAL: OnceLock<RwLock<GlobalInterner>> = OnceLock::new();
static GLOBAL_GEN: AtomicUsize = AtomicUsize::new(0);

// @spec CAP-03#5
#[inline]
fn global() -> &'static RwLock<GlobalInterner> {
    GLOBAL.get_or_init(|| RwLock::new(GlobalInterner::new()))
}

#[derive(Eq)]
enum CachedKey {
    Static(&'static str),
    Owned(Box<str>),
}

impl CachedKey {
    // @spec CAP-03#5
    #[inline(always)]
    fn as_str(&self) -> &str {
        match self {
            CachedKey::Static(s) => s,
            CachedKey::Owned(b) => b,
        }
    }
}

impl Borrow<str> for CachedKey {
    // @spec CAP-03#5
    #[inline(always)]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for CachedKey {
    // @spec CAP-03#5
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Hash for CachedKey {
    // @spec CAP-03#5
    #[inline(always)]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

/// Per-thread L1 cache of the global interner (used by explicit `StatId` callers).
struct LocalIntern {
    by_str: FxHashMap<CachedKey, Option<StatId>>,
    by_id: Vec<(&'static str, u64)>,
    seen_gen: usize,
}

impl LocalIntern {
    // @spec CAP-03#5
    fn new() -> Self {
        LocalIntern { by_str: fx_map_with_capacity(128), by_id: Vec::new(), seen_gen: 0 }
    }
}

thread_local! {
    static LOCAL: RefCell<LocalIntern> = RefCell::new(LocalIntern::new());
}

impl StatId {
    /// Intern `name`, returning its process-wide [`StatId`]. Steady-state calls hit the
    /// thread-local cache with zero locks, zero atomics, and zero allocations.
    // @spec CAP-03#5
    #[inline]
    pub fn intern(name: &str) -> StatId {
        if let Some(id) = LOCAL.with(|c| c.borrow().by_str.get(name).copied().flatten()) {
            return id;
        }
        Self::intern_slow(name)
    }

    // @spec CAP-03#5
    #[cold]
    fn intern_slow(name: &str) -> StatId {
        let existing: Option<(&'static str, StatId)> = {
            let g = global().read().expect("stat interner poisoned");
            g.by_str.get_key_value(name).map(|(&s, &id)| (s, id))
        };
        let (interned_str, id) = match existing {
            Some(pair) => pair,
            None => {
                let mut g = global().write().expect("stat interner poisoned");
                if let Some((&s, &id)) = g.by_str.get_key_value(name) {
                    (s, id)
                } else {
                    let s: &'static str = Box::leak(name.to_owned().into_boxed_str());
                    let h = fx_hash_str(s);
                    let id = StatId(g.entries.len() as u32);
                    g.entries.push((s, h));
                    g.by_str.insert(s, id);
                    GLOBAL_GEN.fetch_add(1, Ordering::Release);
                    (s, id)
                }
            }
        };
        LOCAL.with(|c| {
            let mut local = c.borrow_mut();
            local.by_str.insert(CachedKey::Static(interned_str), Some(id));
        });
        id
    }

    /// Look up `name` without interning or allocating on unknown stats.
    // @spec CAP-03#5
    #[inline]
    pub fn lookup(name: &str) -> Option<StatId> {
        let fast = LOCAL.with(|c| {
            let local = c.borrow();
            match local.by_str.get(name) {
                Some(&Some(id)) => Some(Some(id)),
                Some(&None) if GLOBAL_GEN.load(Ordering::Acquire) == local.seen_gen => Some(None),
                _ => None,
            }
        });
        match fast {
            Some(res) => res,
            None => Self::lookup_slow(name),
        }
    }

    // @spec CAP-03#5
    #[cold]
    fn lookup_slow(name: &str) -> Option<StatId> {
        let (found, gen_now) = {
            let g = global().read().expect("stat interner poisoned");
            let pair = g.by_str.get_key_value(name).map(|(&s, &id)| (s, id));
            (pair, GLOBAL_GEN.load(Ordering::Acquire))
        };
        LOCAL.with(|c| {
            let mut local = c.borrow_mut();
            if local.seen_gen != gen_now {
                local.by_str.retain(|_, v| v.is_some());
                local.seen_gen = gen_now;
            }
            match found {
                Some((s, id)) => {
                    local.by_str.insert(CachedKey::Static(s), Some(id));
                    Some(id)
                }
                None => {
                    local.by_str.insert(CachedKey::Owned(name.into()), None);
                    None
                }
            }
        })
    }

    /// Resolve `(name, hash)` for a known [`StatId`] via a flat thread-local `Vec` mirror (1 array
    /// read after sync, zero locks).
    // @spec CAP-03#5
    #[inline]
    pub(super) fn resolve(self) -> (&'static str, u64) {
        let idx = self.0 as usize;
        let hit = LOCAL.with(|c| c.borrow().by_id.get(idx).copied());
        match hit {
            Some(pair) => pair,
            None => Self::resolve_slow(idx),
        }
    }

    // @spec CAP-03#5
    #[cold]
    fn resolve_slow(idx: usize) -> (&'static str, u64) {
        let snapshot: Vec<(&'static str, u64)> = {
            let g = global().read().expect("stat interner poisoned");
            g.entries.clone()
        };
        let pair = snapshot[idx];
        LOCAL.with(|c| {
            c.borrow_mut().by_id = snapshot;
        });
        pair
    }

    /// The interned stat name string.
    // @spec CAP-03#5
    #[inline]
    pub fn as_str(self) -> &'static str {
        self.resolve().0
    }
}

/// 512-bit (`[u64; 8]` = 64 bytes = 1 cache line) 2-hash bloom presence filter keyed by
/// [`fx_hash_str`]. Rejects ~99.5% of misses on `main_skill` (≤20 buckets), ~88% on `enemy`
/// (~100 buckets), and ~68% on `player` (~211 buckets) in one cache line with zero TLS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct PresenceBloom {
    words: [u64; 8],
}

impl PresenceBloom {
    // @spec CAP-03#5
    #[inline(always)]
    fn bits(h: u64) -> (usize, u64, usize, u64) {
        let h1 = h as u32;
        let h2 = (h >> 32) as u32;
        (((h1 >> 6) & 7) as usize, 1u64 << (h1 & 63), ((h2 >> 6) & 7) as usize, 1u64 << (h2 & 63))
    }

    // @spec CAP-03#5
    #[inline(always)]
    pub(super) fn set(&mut self, h: u64) {
        let (w1, m1, w2, m2) = Self::bits(h);
        self.words[w1] |= m1;
        self.words[w2] |= m2;
    }

    // @spec CAP-03#5
    #[inline(always)]
    pub(super) fn may_contain(&self, h: u64) -> bool {
        let (w1, m1, w2, m2) = Self::bits(h);
        (self.words[w1] & m1) != 0 && (self.words[w2] & m2) != 0
    }
}

/// Pre-hashed static set of stat names for fast exact group presence checks against a [`super::ModDB`]
/// (`O(min(group, small_layer))` via 512-bit bloom pre-filter + exact hash/name match, zero
/// allocations, zero TLS).
#[derive(Debug, Clone)]
pub struct StatGroup {
    bloom: PresenceBloom,
    entries: Vec<(&'static str, u64)>,
}

impl StatGroup {
    /// Build a deduplicated [`StatGroup`] from static stat names.
    // @spec CAP-03#5
    pub fn from_names(names: impl IntoIterator<Item = &'static str>) -> Self {
        let mut unique: Vec<&'static str> = names.into_iter().collect();
        unique.sort_unstable();
        unique.dedup();
        let mut bloom = PresenceBloom::default();
        let mut entries = Vec::with_capacity(unique.len());
        for name in unique {
            let h = fx_hash_str(name);
            bloom.set(h);
            entries.push((name, h));
        }
        StatGroup { bloom, entries }
    }

    /// `true` when `(name, h)` belongs to this group.
    // @spec CAP-03#5
    #[inline]
    pub(super) fn contains(&self, name: &str, h: u64) -> bool {
        if !self.bloom.may_contain(h) {
            return false;
        }
        self.entries.iter().any(|&(n, eh)| eh == h && n == name)
    }

    /// Pre-hashed `(name, hash)` entries in this group.
    // @spec CAP-03#5
    #[inline]
    pub(super) fn entries(&self) -> &[(&'static str, u64)] {
        &self.entries
    }
}
