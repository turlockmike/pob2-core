//! Copy-on-write flat hash map ([`CowFlatMap`]) for `ModDB::{conditions, multipliers, stats}`
//! (CAP-03 §4.2, §5):
//!
//! - Empty map is `None` (8 bytes, zero allocations on `ModDB::new()`).
//! - `Clone` is one `Arc::clone` (zero `String` or node allocations on `ModDB::clone()`).
//! - Small maps (`<= 24` entries) stay in a contiguous `Vec<(u64, Box<str>, V)>`; larger maps
//!   promote to a <=50%-load power-of-two open-addressed table keyed by `fx_hash_str`.
//! - Overwrites (`set(&str, V)`) never allocate a key string, and identical-value writes on a
//!   shared CoW map skip `Arc::make_mut` altogether.
//! - C2 determinism: `iter()` always yields entries sorted lexicographically by key.

use std::ops::Index;
use std::sync::Arc;

use super::stat_id::fx_hash_str;

const SMALL_KV_CAP: usize = 24;

#[derive(Debug, Clone)]
struct KvSlot<V> {
    hash: u64,
    entry: Option<(Box<str>, V)>,
}

impl<V> KvSlot<V> {
    // @spec CAP-03#4.2
    #[inline(always)]
    fn empty() -> Self {
        KvSlot { hash: 0, entry: None }
    }
}

#[derive(Debug, Clone)]
struct FlatKVTable<V> {
    slots: Vec<KvSlot<V>>,
    len: usize,
}

impl<V: Clone> FlatKVTable<V> {
    // @spec CAP-03#4.2
    fn with_capacity(pow2: usize) -> Self {
        debug_assert!(pow2.is_power_of_two() && pow2 >= 8);
        FlatKVTable { slots: vec![KvSlot::empty(); pow2], len: 0 }
    }

    // @spec CAP-03#4.2
    #[inline]
    fn get(&self, key: &str, h: u64) -> Option<&V> {
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        loop {
            let s = &self.slots[i];
            if s.hash == 0 {
                return None;
            }
            if s.hash == h {
                if let Some((k, v)) = &s.entry {
                    if &**k == key {
                        return Some(v);
                    }
                }
            }
            i = (i + 1) & mask;
        }
    }

    // @spec CAP-03#4.2
    #[cold]
    fn grow(&mut self) {
        let new_cap = self.slots.len() * 2;
        let mask = new_cap - 1;
        let mut next = vec![KvSlot::empty(); new_cap];
        for slot in self.slots.drain(..) {
            if slot.hash != 0 {
                let mut i = (slot.hash as usize) & mask;
                while next[i].hash != 0 {
                    i = (i + 1) & mask;
                }
                next[i] = slot;
            }
        }
        self.slots = next;
    }

    // @spec CAP-03#4.2
    fn insert_new(&mut self, h: u64, key: Box<str>, val: V) {
        if self.len * 2 >= self.slots.len() {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        while self.slots[i].hash != 0 {
            i = (i + 1) & mask;
        }
        self.slots[i] = KvSlot { hash: h, entry: Some((key, val)) };
        self.len += 1;
    }

    // @spec CAP-03#4.2
    fn set(&mut self, key: &str, h: u64, val: V) -> Option<V> {
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        loop {
            let s = &self.slots[i];
            if s.hash == 0 {
                break;
            }
            if s.hash == h && s.entry.as_ref().is_some_and(|(k, _)| &**k == key) {
                if let Some((_, slot_v)) = self.slots[i].entry.as_mut() {
                    return Some(std::mem::replace(slot_v, val));
                }
            }
            i = (i + 1) & mask;
        }
        self.insert_new(h, key.into(), val);
        None
    }
}

#[derive(Debug, Clone)]
enum FlatKV<V> {
    Small(Vec<(u64, Box<str>, V)>),
    Large(FlatKVTable<V>),
}

impl<V: Clone> FlatKV<V> {
    // @spec CAP-03#4.2
    #[inline]
    fn len(&self) -> usize {
        match self {
            FlatKV::Small(v) => v.len(),
            FlatKV::Large(t) => t.len,
        }
    }

    // @spec CAP-03#4.2
    #[inline]
    fn get(&self, key: &str, h: u64) -> Option<&V> {
        match self {
            FlatKV::Small(v) => v.iter().find(|(k_h, k, _)| *k_h == h && &**k == key).map(|(_, _, val)| val),
            FlatKV::Large(t) => t.get(key, h),
        }
    }

    // @spec CAP-03#4.2
    fn set(&mut self, key: &str, h: u64, val: V) -> Option<V> {
        match self {
            FlatKV::Small(v) => {
                if let Some((_, _, slot_v)) = v.iter_mut().find(|(k_h, k, _)| *k_h == h && &**k == key) {
                    return Some(std::mem::replace(slot_v, val));
                }
                if v.len() < SMALL_KV_CAP {
                    v.push((h, key.into(), val));
                } else {
                    let mut tbl = FlatKVTable::with_capacity(64);
                    for (kh, k, existing) in v.drain(..) {
                        tbl.insert_new(kh, k, existing);
                    }
                    tbl.insert_new(h, key.into(), val);
                    *self = FlatKV::Large(tbl);
                }
                None
            }
            FlatKV::Large(t) => t.set(key, h, val),
        }
    }

    // @spec CAP-03#4.2
    fn sorted_entries(&self) -> Vec<(&str, &V)> {
        let mut out: Vec<(&str, &V)> = match self {
            FlatKV::Small(v) => v.iter().map(|(_, k, val)| (&**k, val)).collect(),
            FlatKV::Large(t) => t.slots.iter().filter_map(|s| s.entry.as_ref().map(|(k, val)| (&**k, val))).collect(),
        };
        out.sort_unstable_by(|a, b| a.0.cmp(b.0));
        out
    }
}

/// Bit-exact equality for CoW no-op write elision (preserves `-0.0` vs `+0.0` sign bits on `f64`).
pub trait ExactEq {
    fn exact_eq(&self, other: &Self) -> bool;
}

impl ExactEq for bool {
    // @spec CAP-03#4.2
    #[inline(always)]
    fn exact_eq(&self, other: &Self) -> bool {
        *self == *other
    }
}

impl ExactEq for f64 {
    // @spec CAP-03#4.2
    #[inline(always)]
    fn exact_eq(&self, other: &Self) -> bool {
        self.to_bits() == other.to_bits()
    }
}

/// Copy-on-write string-keyed flat map used for `ModDB::{conditions, multipliers, stats}`.
#[derive(Debug, Clone)]
pub struct CowFlatMap<V>(Option<Arc<FlatKV<V>>>);

impl<V> Default for CowFlatMap<V> {
    // @spec CAP-03#4.2
    #[inline]
    fn default() -> Self {
        CowFlatMap(None)
    }
}

impl<V: Clone> CowFlatMap<V> {
    /// Empty map (zero heap allocations).
    // @spec CAP-03#4.2
    #[inline]
    pub fn new() -> Self {
        CowFlatMap(None)
    }

    /// Number of stored entries.
    // @spec CAP-03#4.2
    #[inline]
    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |m| m.len())
    }

    /// `true` when empty.
    // @spec CAP-03#4.2
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Lookup by string key (0.5 ns when empty, ~2 ns via `fx_hash_str` when populated).
    // @spec CAP-03#4.2
    #[inline]
    pub fn get(&self, key: &str) -> Option<&V> {
        let inner = self.0.as_ref()?;
        inner.get(key, fx_hash_str(key))
    }

    /// Whether `key` is present.
    // @spec CAP-03#4.2
    #[inline]
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Set `key = val` without allocating a key string on overwrite (and skipping CoW clone when
    /// `key` already holds a bit-identical value).
    // @spec CAP-03#4.2
    #[inline]
    pub fn set(&mut self, key: &str, val: V) -> Option<V>
    where
        V: ExactEq,
    {
        let h = fx_hash_str(key);
        if let Some(inner) = self.0.as_ref() {
            if let Some(existing) = inner.get(key, h) {
                if existing.exact_eq(&val) {
                    return Some(val);
                }
            }
        }
        let inner = Arc::make_mut(self.0.get_or_insert_with(|| Arc::new(FlatKV::Small(Vec::with_capacity(8)))));
        inner.set(key, h, val)
    }

    /// `BTreeMap`-compatible insert taking an owned `String` key.
    // @spec CAP-03#4.2
    #[inline]
    pub fn insert(&mut self, key: String, val: V) -> Option<V>
    where
        V: ExactEq,
    {
        self.set(&key, val)
    }

    /// Deterministically sorted `(&str, &V)` iterator (C2).
    // @spec CAP-03#4.2
    pub fn iter(&self) -> std::vec::IntoIter<(&str, &V)> {
        match &self.0 {
            Some(inner) => inner.sorted_entries().into_iter(),
            None => Vec::new().into_iter(),
        }
    }
}

impl<V: Clone + PartialEq> PartialEq for CowFlatMap<V> {
    // @spec CAP-03#4.2
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => true,
            (Some(a), Some(b)) if a.len() == b.len() => a.sorted_entries() == b.sorted_entries(),
            _ => false,
        }
    }
}

impl<V: Clone> Index<&str> for CowFlatMap<V> {
    type Output = V;

    // @spec CAP-03#4.2
    fn index(&self, key: &str) -> &V {
        self.get(key).expect("no entry found for key")
    }
}
