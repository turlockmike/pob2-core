//! ModDB query engine (CAP-03 §5): a deterministic, insertion-ordered mod store with PoB2's exact
//! query semantics — a port of `Classes/ModStore.lua`, `Classes/ModDB.lua` (`*InternalMulti`),
//! `ModStore:EvalMod` (every tag predicate/scaler), `ModStore:ScaleAddMod` and `calcLib.val/mod`.
//!
//! Layering: a `ModDB` may borrow a parent (`ModDB::with_parent`), so CAP-09 overlays compose with
//! zero cloning. Exactly as in PoB, every query walks own layer then parent chain, tags are always
//! evaluated against the *queried* (top) store, sums nest right (`own + parent(...)`) and `More`
//! rounds per layer before multiplying the parent's layer result.
//!
//! Actor context (`ModStore.actor`: enemy/parent/player mod DBs, item list, minion monster tags,
//! Varunastra "all one-handed" markers) lives in `QueryConfig::actors`, because borrowed actors
//! cannot form PoB's player ↔ enemy reference cycle; nested queries on an actor's DB reuse it.
//! Actor output stats (`GetStat`) come from `ModDB::stats` (own layer, then parents), then
//! `QueryConfig::skill_stats`; derived reservation stats are populated there by CAP-08.

mod eval;
mod flat_map;
mod insert;
#[cfg(feature = "profile-counters")]
mod profile;
mod query;
mod stat_id;
mod tags;
mod trace;

#[cfg(test)]
mod tests;

pub use flat_map::{CowFlatMap, ExactEq};
#[cfg(feature = "profile-counters")]
pub use profile::{reset_profile_counters, snapshot_profile_counters, ProfileCounters};
pub use query::source_prefix;
pub use stat_id::{FxBuildHasher, FxHashMap, FxHasher, StatGroup, StatId};
pub use trace::{kind_bit, ReadEntry, ReadTrace, ALL_KINDS};

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use crate::flags::{KeywordFlags, ModFlags};
use crate::model::{Mod, ModKind, ModValue, SourceId};

use stat_id::{fx_hash_str, fx_map, PresenceBloom};

/// `data.highPrecisionMods` (`[name][type]` → decimals) plus `data.defaultHighPrecision`.
/// Keyed by stat *and* kind exactly as PoB (`CritChance` BASE is high precision, its MORE is not).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HighPrecisionMods {
    present: PresenceBloom,
    by_stat: FxHashMap<String, Vec<(ModKind, u32)>>,
    /// `data.defaultHighPrecision`: decimals kept when scaling a non-integer value.
    pub default_precision: u32,
}

/// PoB2 `Modules/Data.lua` `data.highPrecisionMods` (fork commit pinned in `vendor/`).
const POB2_HIGH_PRECISION: &[(&str, &str, u32)] = &[
    ("CritChance", "BASE", 2),
    ("SelfCritChance", "BASE", 2),
    ("LifeRegenPercent", "BASE", 2),
    ("ManaRegenPercent", "BASE", 2),
    ("EnergyShieldRegenPercent", "BASE", 2),
    ("WardRegenPercent", "BASE", 2),
    ("LifeRegen", "BASE", 1),
    ("ManaRegen", "BASE", 1),
    ("EnergyShieldRegen", "BASE", 1),
    ("WardRegen", "BASE", 1),
    ("RageRegen", "BASE", 1),
    ("LifeDegenPercent", "BASE", 2),
    ("ManaDegenPercent", "BASE", 2),
    ("EnergyShieldDegenPercent", "BASE", 2),
    ("LifeDegen", "BASE", 1),
    ("ManaDegen", "BASE", 1),
    ("EnergyShieldDegen", "BASE", 1),
    ("DamageLifeLeech", "BASE", 2),
    ("PhysicalDamageLifeLeech", "BASE", 2),
    ("ElementalDamageLifeLeech", "BASE", 2),
    ("FireDamageLifeLeech", "BASE", 2),
    ("ColdDamageLifeLeech", "BASE", 2),
    ("LightningDamageLifeLeech", "BASE", 2),
    ("ChaosDamageLifeLeech", "BASE", 2),
    ("DamageManaLeech", "BASE", 2),
    ("PhysicalDamageManaLeech", "BASE", 2),
    ("ElementalDamageManaLeech", "BASE", 2),
    ("FireDamageManaLeech", "BASE", 2),
    ("ColdDamageManaLeech", "BASE", 2),
    ("LightningDamageManaLeech", "BASE", 2),
    ("ChaosDamageManaLeech", "BASE", 2),
    ("DamageEnergyShieldLeech", "BASE", 2),
    ("PhysicalDamageEnergyShieldLeech", "BASE", 2),
    ("ElementalDamageEnergyShieldLeech", "BASE", 2),
    ("FireDamageEnergyShieldLeech", "BASE", 2),
    ("ColdDamageEnergyShieldLeech", "BASE", 2),
    ("LightningDamageEnergyShieldLeech", "BASE", 2),
    ("ChaosDamageEnergyShieldLeech", "BASE", 2),
    ("SupportManaMultiplier", "MORE", 4),
    ("ReservationMultiplier", "MORE", 4),
];

impl HighPrecisionMods {
    /// Empty table (no high-precision stats) with `defaultHighPrecision = 1`.
    // @spec CAP-03#5
    pub fn empty() -> Self {
        HighPrecisionMods { present: PresenceBloom::default(), by_stat: fx_map(), default_precision: 1 }
    }

    /// PoB2's built-in table (`Modules/Data.lua`).
    // @spec CAP-03#5
    pub fn pob2_default() -> Self {
        Self::from_pairs(POB2_HIGH_PRECISION.iter().map(|&(n, k, p)| (n, k, p)), 1)
    }

    /// Build from `(name, type string, decimals)` rows, e.g. `RuleSet::high_precision`.
    // @spec CAP-03#5
    pub fn from_pairs<N: AsRef<str>, K: AsRef<str>>(rows: impl IntoIterator<Item = (N, K, u32)>, default_precision: u32) -> Self {
        let mut t = HighPrecisionMods { present: PresenceBloom::default(), by_stat: fx_map(), default_precision };
        for (n, k, p) in rows {
            t.insert(n.as_ref(), ModKind::parse(k.as_ref()), p);
        }
        t
    }

    /// Set the precision of `name`/`kind`.
    // @spec CAP-03#5
    pub fn insert(&mut self, name: &str, kind: ModKind, decimals: u32) {
        self.present.set(fx_hash_str(name));
        let row = self.by_stat.entry(name.to_string()).or_default();
        match row.iter_mut().find(|(k, _)| *k == kind) {
            Some(slot) => slot.1 = decimals,
            None => row.push((kind, decimals)),
        }
    }

    /// `data.highPrecisionMods[name][type]`.
    // @spec CAP-03#5
    pub fn get(&self, name: &str, kind: &ModKind) -> Option<u32> {
        self.get_hash(fx_hash_str(name), name, kind)
    }

    /// `data.highPrecisionMods[name][type]` with precomputed hash + bloom fast-reject (1 ns).
    // @spec CAP-03#5
    #[inline]
    pub(super) fn get_hash(&self, h: u64, name: &str, kind: &ModKind) -> Option<u32> {
        if !self.present.may_contain(h) {
            return None;
        }
        self.by_stat.get(name)?.iter().find(|(k, _)| k == kind).map(|(_, p)| *p)
    }
}

/// Shared handle to [`HighPrecisionMods`]: the built-in PoB2 default table is a zero-atomic
/// `&'static` reference (avoiding cross-core `Arc` refcount contention across parallel sweeps),
/// while custom tables use `Arc`.
#[derive(Debug, Clone, PartialEq)]
pub enum HighPrecisionTable {
    Static(&'static HighPrecisionMods),
    Shared(Arc<HighPrecisionMods>),
}

impl std::ops::Deref for HighPrecisionTable {
    type Target = HighPrecisionMods;

    // @spec CAP-03#5
    #[inline(always)]
    fn deref(&self) -> &HighPrecisionMods {
        match self {
            HighPrecisionTable::Static(r) => r,
            HighPrecisionTable::Shared(a) => a,
        }
    }
}

impl From<Arc<HighPrecisionMods>> for HighPrecisionTable {
    // @spec CAP-03#5
    #[inline]
    fn from(a: Arc<HighPrecisionMods>) -> Self {
        HighPrecisionTable::Shared(a)
    }
}

impl From<HighPrecisionMods> for HighPrecisionTable {
    // @spec CAP-03#5
    #[inline]
    fn from(t: HighPrecisionMods) -> Self {
        HighPrecisionTable::Shared(Arc::new(t))
    }
}

/// Process-wide shared PoB2 default table (one allocation, zero-atomic `&'static` handle).
// @spec CAP-03#5
#[inline]
fn default_high_precision() -> HighPrecisionTable {
    static DEFAULT: OnceLock<HighPrecisionMods> = OnceLock::new();
    HighPrecisionTable::Static(DEFAULT.get_or_init(HighPrecisionMods::pob2_default))
}

/// Skill gem facts consulted by `SocketedIn{keyword}`, `GemTag` and `BaseFlag` (`cfg.skillGem`).
#[derive(Debug, Clone, Copy, Default)]
pub struct GemInfo<'a> {
    /// Gem display name (`gemData.name`).
    pub name: &'a str,
    /// Lower-case gem tags (`gemData.tags` keys that are set).
    pub tags: &'a [&'a str],
    pub corrupted: bool,
    /// `grantedEffect.statSets[1].baseFlags` set keys, when the gem has a stat set.
    pub base_flags: Option<&'a [&'a str]>,
}

/// One equipped item as `ItemCondition` sees it (`actor.itemList[slot]`, `cfg.item`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ItemInfo<'a> {
    pub slot: &'a str,
    pub name: &'a str,
    /// `NORMAL` / `MAGIC` / `RARE` / `UNIQUE`.
    pub rarity: &'a str,
    /// Item type (`Jewel`, `Ring`, …).
    pub item_type: &'a str,
    pub corrupted: bool,
    /// Active explicit mod lines.
    pub explicit_lines: &'a [&'a str],
    /// Active enchant + implicit mod lines.
    pub other_lines: &'a [&'a str],
}

/// The store's actor (`ModStore.actor`): other actors' mod DBs plus actor-level facts.
#[derive(Debug, Clone, Copy, Default)]
pub struct ActorCtx<'a> {
    pub enemy: Option<&'a ModDB<'a>>,
    pub parent: Option<&'a ModDB<'a>>,
    pub player: Option<&'a ModDB<'a>>,
    pub minion: Option<&'a ModDB<'a>>,
    /// `actor.itemList` (`None` for actors without items, e.g. minions).
    pub items: Option<&'a [ItemInfo<'a>]>,
    /// `actor.minionData.monsterTags`.
    pub monster_tags: Option<&'a [&'a str]>,
    /// Varunastra: the `countsAsAll1H` weapon's `Added<Condition>` markers.
    pub all_one_h_added: Option<&'a BTreeMap<String, bool>>,
}

impl<'a> ActorCtx<'a> {
    /// PoB `getActor(self, actorType)`.
    // @spec CAP-03#4.2
    pub fn get(&self, actor: &str) -> Option<&'a ModDB<'a>> {
        match actor {
            "enemy" => self.enemy,
            "parent" => self.parent,
            "player" => self.player,
            "minion" => self.minion,
            _ => None,
        }
    }
}

/// Query configuration (PoB `cfg`). `QueryConfig::default()` is an empty cfg table.
#[derive(Debug, Clone, Copy, Default)]
pub struct QueryConfig<'a> {
    pub flags: ModFlags,
    pub keyword_flags: KeywordFlags,
    /// Source filter: matches the part of the mod's source before `:` (`cfg.source`).
    pub source: Option<&'a str>,
    /// `cfg.ignoreSourceInCheckConditions` (Flag queries skip the source filter).
    pub ignore_source_in_check_conditions: bool,
    pub skill_name: Option<&'a str>,
    pub summon_skill_name: Option<&'a str>,
    /// `cfg.skillGrantedEffect.id`.
    pub skill_id: Option<&'a str>,
    pub skill_part: Option<f64>,
    /// Set `SkillType` values (`cfg.skillTypes`).
    pub skill_types: &'a [u32],
    pub skill_gem: Option<&'a GemInfo<'a>>,
    /// `cfg.baseFlags` set keys (used when the gem has no stat set).
    pub base_flags: &'a [&'a str],
    pub slot_name: Option<&'a str>,
    pub socket_color: Option<&'a str>,
    pub socket_num: Option<f64>,
    pub strength_gems: Option<f64>,
    pub dexterity_gems: Option<f64>,
    pub intelligence_gems: Option<f64>,
    pub skill_dist: Option<f64>,
    /// `cfg.actor` (`ActorCondition` without `var`).
    pub actor: Option<&'a str>,
    /// `cfg.item` (the item whose local mods are evaluated).
    pub item: Option<&'a ItemInfo<'a>>,
    /// `cfg.overrideCond`: forced condition values.
    pub override_cond: Option<&'a BTreeMap<String, bool>>,
    /// `cfg.skillCond`: per-skill conditions.
    pub skill_cond: Option<&'a BTreeMap<String, bool>>,
    /// `cfg.skillStats`: per-skill stat fallback for `GetStat`.
    pub skill_stats: Option<&'a BTreeMap<String, f64>>,
    /// Lower-case gem name → game id with Vaal dropped (`calcLib.getGameIdFromGemName(_, true)`).
    pub gem_game_ids: Option<&'a BTreeMap<String, String>>,
    pub actors: ActorCtx<'a>,
}

impl<'a> QueryConfig<'a> {
    /// Empty cfg.
    // @spec CAP-03#5
    pub fn new() -> Self {
        Self::default()
    }

    /// Builder: damage-mode flags.
    // @spec CAP-03#4.1
    pub fn with_flags(mut self, f: ModFlags) -> Self {
        self.flags = f;
        self
    }

    /// Builder: keyword flags.
    // @spec CAP-03#4.1
    pub fn with_keywords(mut self, k: KeywordFlags) -> Self {
        self.keyword_flags = k;
        self
    }

    /// Builder: source-prefix filter.
    // @spec CAP-03#4.3
    pub fn with_source(mut self, s: &'a str) -> Self {
        self.source = Some(s);
        self
    }

    /// Builder: skill name.
    // @spec CAP-03#4.2
    pub fn with_skill_name(mut self, s: &'a str) -> Self {
        self.skill_name = Some(s);
        self
    }

    /// Builder: slot name.
    // @spec CAP-03#4.2
    pub fn with_slot(mut self, s: &'a str) -> Self {
        self.slot_name = Some(s);
        self
    }
}

/// One `Tabulate` row: the evaluated value, the mod it came from and its source (provenance).
#[derive(Debug, Clone, PartialEq)]
pub struct TabulateRow<'m> {
    pub value: ModValue,
    pub modifier: &'m Mod,
    pub source: SourceId,
}

/// Maximum distinct buckets held inline in a contiguous `Vec` before promoting to [`FlatTable`].
/// Skill ModDBs typically hold 6–19 buckets (`main_skill` = 17 on `moonlaif`, 19 on `arch02`),
/// avoiding hash table allocations on ~90% of `ModDB::new()` instances.
const SMALL_BUCKET_CAP: usize = 20;

/// One slot in [`FlatTable`]: `hash == 0` marks an empty slot (`fx_hash_str` is always `>= 1`),
/// and `mods[0].name` holds the exact stat name with zero extra `String` allocation or `Arc` header.
#[derive(Debug, Clone)]
struct BucketSlot {
    hash: u64,
    mods: Vec<Mod>,
}

impl BucketSlot {
    // @spec CAP-03#5
    #[inline(always)]
    fn empty() -> Self {
        BucketSlot { hash: 0, mods: Vec::new() }
    }
}

/// Compact power-of-two open-addressed linear-probing table (<=50% load factor).
/// Fits an entire `player` ModDB (211 buckets in 512 slots = 16 KB) inside L1D cache with zero
/// `String` key copies, zero per-bucket `Arc` headers, and a single contiguous allocation.
#[derive(Debug, Clone)]
struct FlatTable {
    slots: Vec<BucketSlot>,
    len: usize,
}

impl FlatTable {
    // @spec CAP-03#5
    fn with_capacity(pow2: usize) -> Self {
        debug_assert!(pow2.is_power_of_two() && pow2 >= 8);
        FlatTable { slots: vec![BucketSlot::empty(); pow2], len: 0 }
    }

    // @spec CAP-03#5
    #[inline]
    fn get(&self, name: &str, h: u64) -> Option<&[Mod]> {
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        loop {
            let s = &self.slots[i];
            if s.hash == 0 {
                return None;
            }
            if s.hash == h && s.mods[0].name == name {
                return Some(s.mods.as_slice());
            }
            i = (i + 1) & mask;
        }
    }

    // @spec CAP-03#5
    #[inline]
    fn get_mut(&mut self, name: &str, h: u64) -> Option<&mut Vec<Mod>> {
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        loop {
            let s = &self.slots[i];
            if s.hash == 0 {
                return None;
            }
            if s.hash == h && s.mods[0].name == name {
                return Some(&mut self.slots[i].mods);
            }
            i = (i + 1) & mask;
        }
    }

    // @spec CAP-03#5
    #[cold]
    fn grow(&mut self) {
        let new_cap = self.slots.len() * 2;
        let mask = new_cap - 1;
        let mut next = vec![BucketSlot::empty(); new_cap];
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

    /// Insert a bucket known not to exist yet.
    // @spec CAP-03#5
    #[inline]
    fn insert_new(&mut self, h: u64, bucket: Vec<Mod>) {
        if self.len * 2 >= self.slots.len() {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        while self.slots[i].hash != 0 {
            i = (i + 1) & mask;
        }
        self.slots[i] = BucketSlot { hash: h, mods: bucket };
        self.len += 1;
    }

    /// Backward-shift removal (no tombstones).
    // @spec CAP-09#6.2
    fn remove(&mut self, name: &str, h: u64) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        loop {
            let s = &self.slots[i];
            if s.hash == 0 {
                return 0;
            }
            if s.hash == h && s.mods[0].name == name {
                break;
            }
            i = (i + 1) & mask;
        }
        let old = std::mem::take(&mut self.slots[i].mods).len();
        self.slots[i].hash = 0;
        self.len -= 1;
        let mut hole = i;
        let mut j = (hole + 1) & mask;
        while self.slots[j].hash != 0 {
            let natural = (self.slots[j].hash as usize) & mask;
            // Move slot `j` into `hole` if `hole` lies cyclically in `[natural, j)`.
            let dist_j = j.wrapping_sub(natural) & mask;
            let dist_hole = hole.wrapping_sub(natural) & mask;
            if dist_hole < dist_j {
                self.slots.swap(hole, j);
                hole = j;
            }
            j = (j + 1) & mask;
        }
        old
    }
}

/// Compact bucket storage: contiguous `Vec` for tiny DBs (`<= 20` buckets), open-addressed
/// [`FlatTable`] for larger DBs (`player`, `enemy`). Never iterated in floating-point-sensitive code.
#[derive(Debug, Clone)]
enum BucketMap {
    Small(Vec<(u64, Vec<Mod>)>),
    Large(FlatTable),
}

impl BucketMap {
    // @spec CAP-03#5
    #[inline]
    fn new() -> Self {
        BucketMap::Small(Vec::new())
    }

    // @spec CAP-03#5
    #[inline]
    fn get(&self, name: &str, h: u64) -> Option<&[Mod]> {
        match self {
            BucketMap::Small(v) => v.iter().find(|(k, b)| *k == h && b[0].name == name).map(|(_, b)| b.as_slice()),
            BucketMap::Large(t) => t.get(name, h),
        }
    }

    // @spec CAP-03#5
    #[inline]
    fn get_mut(&mut self, name: &str, h: u64) -> Option<&mut Vec<Mod>> {
        match self {
            BucketMap::Small(v) => v.iter_mut().find(|(k, b)| *k == h && b[0].name == name).map(|(_, b)| b),
            BucketMap::Large(t) => t.get_mut(name, h),
        }
    }

    // @spec CAP-03#5
    #[inline]
    fn push_new(&mut self, h: u64, bucket: Vec<Mod>) {
        match self {
            BucketMap::Small(v) => {
                if v.len() < SMALL_BUCKET_CAP {
                    v.push((h, bucket));
                } else {
                    let mut tbl = FlatTable::with_capacity(64);
                    for (k, b) in v.drain(..) {
                        tbl.insert_new(k, b);
                    }
                    tbl.insert_new(h, bucket);
                    *self = BucketMap::Large(tbl);
                }
            }
            BucketMap::Large(t) => t.insert_new(h, bucket),
        }
    }

    // @spec CAP-03#5
    #[inline]
    fn add(&mut self, bloom: &mut PresenceBloom, h: u64, m: Mod) {
        if !bloom.may_contain(h) {
            bloom.set(h);
            self.push_new(h, vec![m]);
            return;
        }
        if let Some(bucket) = self.get_mut(&m.name, h) {
            bucket.push(m);
        } else {
            self.push_new(h, vec![m]);
        }
    }

    // @spec CAP-09#6.2
    fn rebuild_bloom(&self) -> PresenceBloom {
        let mut rebuilt = PresenceBloom::default();
        match self {
            BucketMap::Small(v) => {
                for &(k, _) in v.iter() {
                    rebuilt.set(k);
                }
            }
            BucketMap::Large(t) => {
                for s in &t.slots {
                    if s.hash != 0 {
                        rebuilt.set(s.hash);
                    }
                }
            }
        }
        rebuilt
    }

    // @spec CAP-09#6.2
    fn replace_inner(&mut self, bloom: &mut PresenceBloom, name: &str, h: u64, mods: Vec<Mod>, defer_bloom: bool) -> (usize, bool) {
        if mods.is_empty() {
            let old = match self {
                BucketMap::Small(v) => match v.iter().position(|(k, b)| *k == h && b[0].name == name) {
                    Some(i) => v.swap_remove(i).1.len(),
                    None => 0,
                },
                BucketMap::Large(t) => t.remove(name, h),
            };
            if old > 0 && !defer_bloom {
                *bloom = self.rebuild_bloom();
            }
            return (old, old > 0);
        }
        bloom.set(h);
        if let Some(slot) = self.get_mut(name, h) {
            let old = slot.len();
            *slot = mods;
            (old, false)
        } else {
            self.push_new(h, mods);
            (0, false)
        }
    }

    // @spec CAP-03#5
    fn sorted_names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = match self {
            BucketMap::Small(v) => v.iter().map(|(_, b)| b[0].name.as_str()).collect(),
            BucketMap::Large(t) => t.slots.iter().filter(|s| s.hash != 0).map(|s| s.mods[0].name.as_str()).collect(),
        };
        out.sort_unstable();
        out
    }

    /// Visit every non-empty `(hash, name, mods)` bucket (internal use only; never FP-sensitive).
    // @spec CAP-09#6.2
    fn for_each_bucket<'a>(&'a self, mut f: impl FnMut(u64, &'a str, &'a [Mod])) {
        match self {
            BucketMap::Small(v) => {
                for (h, b) in v {
                    f(*h, b[0].name.as_str(), b.as_slice());
                }
            }
            BucketMap::Large(t) => {
                for s in &t.slots {
                    if s.hash != 0 {
                        f(s.hash, s.mods[0].name.as_str(), s.mods.as_slice());
                    }
                }
            }
        }
    }
}

/// One bucket override in [`OverlayMap`]: either a non-empty replacement `Vec<Mod>` (reusing
/// `v[0].name` with zero key allocation) or a tombstone for an emptied base bucket.
#[derive(Debug, Clone)]
enum OverlayVal {
    Mods(Vec<Mod>),
    Tombstone(Box<str>),
}

impl OverlayVal {
    // @spec CAP-09#6.2
    #[inline(always)]
    fn name(&self) -> &str {
        match self {
            OverlayVal::Mods(v) => v[0].name.as_str(),
            OverlayVal::Tombstone(s) => s,
        }
    }

    // @spec CAP-09#6.2
    #[inline(always)]
    fn as_slice(&self) -> &[Mod] {
        match self {
            OverlayVal::Mods(v) => v.as_slice(),
            OverlayVal::Tombstone(_) => &[],
        }
    }
}

/// Small-by-default bucket override table layered over a frozen `Arc<BucketMap>`.
#[derive(Debug, Clone)]
enum OverlayMap {
    Small(Vec<(u64, OverlayVal)>),
    Large(Vec<(u64, Option<OverlayVal>)>, usize),
}

impl OverlayMap {
    // @spec CAP-09#6.2
    #[inline]
    fn new() -> Self {
        OverlayMap::Small(Vec::new())
    }

    // @spec CAP-09#6.2
    #[inline]
    fn is_empty(&self) -> bool {
        match self {
            OverlayMap::Small(v) => v.is_empty(),
            OverlayMap::Large(_, len) => *len == 0,
        }
    }

    // @spec CAP-09#6.2
    #[inline]
    fn get(&self, name: &str, h: u64) -> Option<&OverlayVal> {
        match self {
            OverlayMap::Small(v) => v.iter().find(|(k, val)| *k == h && val.name() == name).map(|(_, val)| val),
            OverlayMap::Large(slots, _) => {
                let mask = slots.len() - 1;
                let mut i = (h as usize) & mask;
                loop {
                    let (kh, opt) = &slots[i];
                    if *kh == 0 {
                        return None;
                    }
                    if *kh == h {
                        if let Some(val) = opt {
                            if val.name() == name {
                                return Some(val);
                            }
                        }
                    }
                    i = (i + 1) & mask;
                }
            }
        }
    }

    // @spec CAP-09#6.2
    #[inline]
    fn get_mut(&mut self, name: &str, h: u64) -> Option<&mut OverlayVal> {
        match self {
            OverlayMap::Small(v) => v.iter_mut().find(|(k, val)| *k == h && val.name() == name).map(|(_, val)| val),
            OverlayMap::Large(slots, _) => {
                let mask = slots.len() - 1;
                let mut i = (h as usize) & mask;
                loop {
                    let kh = slots[i].0;
                    if kh == 0 {
                        return None;
                    }
                    if kh == h && slots[i].1.as_ref().is_some_and(|v| v.name() == name) {
                        return slots[i].1.as_mut();
                    }
                    i = (i + 1) & mask;
                }
            }
        }
    }

    // @spec CAP-09#6.2
    fn insert_new(&mut self, h: u64, val: OverlayVal) {
        match self {
            OverlayMap::Small(v) => {
                if v.len() < 24 {
                    v.push((h, val));
                } else {
                    let mut slots: Vec<(u64, Option<OverlayVal>)> = vec![(0, None); 64];
                    let mask = 63;
                    let mut len = 0;
                    for (kh, ov) in v.drain(..).chain(std::iter::once((h, val))) {
                        let mut i = (kh as usize) & mask;
                        while slots[i].0 != 0 {
                            i = (i + 1) & mask;
                        }
                        slots[i] = (kh, Some(ov));
                        len += 1;
                    }
                    *self = OverlayMap::Large(slots, len);
                }
            }
            OverlayMap::Large(slots, len) => {
                if *len * 2 >= slots.len() {
                    let new_cap = slots.len() * 2;
                    let mask = new_cap - 1;
                    let mut next: Vec<(u64, Option<OverlayVal>)> = vec![(0, None); new_cap];
                    for (kh, ov) in slots.drain(..) {
                        if kh != 0 {
                            let mut i = (kh as usize) & mask;
                            while next[i].0 != 0 {
                                i = (i + 1) & mask;
                            }
                            next[i] = (kh, ov);
                        }
                    }
                    *slots = next;
                }
                let mask = slots.len() - 1;
                let mut i = (h as usize) & mask;
                while slots[i].0 != 0 {
                    i = (i + 1) & mask;
                }
                slots[i] = (h, Some(val));
                *len += 1;
            }
        }
    }

    // @spec CAP-09#6.2
    fn for_each<'a>(&'a self, mut f: impl FnMut(u64, &'a OverlayVal)) {
        match self {
            OverlayMap::Small(v) => {
                for (h, val) in v {
                    f(*h, val);
                }
            }
            OverlayMap::Large(slots, _) => {
                for (h, opt) in slots {
                    if let Some(val) = opt {
                        f(*h, val);
                    }
                }
            }
        }
    }
}

/// Bucket storage backing a [`ModDB`]: either an unshared flat [`BucketMap`] (zero `Arc` overhead
/// for freshly built DBs) or a single frozen `Arc<BucketMap>` plus a tiny per-clone [`OverlayMap`]
/// of mutated/tombstoned buckets (1 `Arc::clone` and zero heap allocations on `Clone`, avoiding
/// per-bucket cross-core atomic contention across parallel sweeps).
#[derive(Debug, Clone)]
enum BucketStore {
    Owned(BucketMap),
    Shared {
        base: Arc<BucketMap>,
        overlay_bloom: PresenceBloom,
        overlay: OverlayMap,
    },
}

impl BucketStore {
    // @spec CAP-03#5
    #[inline]
    fn new() -> Self {
        BucketStore::Owned(BucketMap::new())
    }

    // @spec CAP-03#5
    #[inline]
    fn get(&self, name: &str, h: u64) -> Option<&[Mod]> {
        match self {
            BucketStore::Owned(bm) => bm.get(name, h),
            BucketStore::Shared { base, overlay_bloom, overlay } => {
                if overlay_bloom.may_contain(h) {
                    if let Some(ov) = overlay.get(name, h) {
                        let s = ov.as_slice();
                        return (!s.is_empty()).then_some(s);
                    }
                }
                base.get(name, h)
            }
        }
    }

    // @spec CAP-03#5
    #[inline]
    fn add(&mut self, bloom: &mut PresenceBloom, h: u64, m: Mod) {
        match self {
            BucketStore::Owned(bm) => bm.add(bloom, h, m),
            BucketStore::Shared { base, overlay_bloom, overlay } => {
                bloom.set(h);
                if overlay_bloom.may_contain(h) {
                    if let Some(ov) = overlay.get_mut(&m.name, h) {
                        match ov {
                            OverlayVal::Mods(v) => v.push(m),
                            OverlayVal::Tombstone(_) => *ov = OverlayVal::Mods(vec![m]),
                        }
                        return;
                    }
                }
                overlay_bloom.set(h);
                let bucket = match base.get(&m.name, h) {
                    Some(existing) => {
                        let mut v = Vec::with_capacity(existing.len() + 1);
                        v.extend_from_slice(existing);
                        v.push(m);
                        v
                    }
                    None => vec![m],
                };
                overlay.insert_new(h, OverlayVal::Mods(bucket));
            }
        }
    }

    /// Overwrite the first mod matching `(kind, flags, keyword_flags, source, source_label)` in
    /// place; returns `true` if replaced, `false` if appended as a new mod.
    // @spec CAP-03#5
    fn replace_mod(&mut self, bloom: &mut PresenceBloom, h: u64, m: Mod) -> bool {
        let same = |c: &Mod, m: &Mod| c.kind == m.kind && c.flags == m.flags && c.keyword_flags == m.keyword_flags && c.source == m.source && c.source_label == m.source_label;
        match self {
            BucketStore::Owned(bm) => {
                if bloom.may_contain(h) {
                    if let Some(bucket) = bm.get_mut(&m.name, h) {
                        if let Some(i) = bucket.iter().position(|c| same(c, &m)) {
                            bucket[i] = m;
                            return true;
                        }
                    }
                }
                bm.add(bloom, h, m);
                false
            }
            BucketStore::Shared { base, overlay_bloom, overlay } => {
                if bloom.may_contain(h) {
                    if overlay_bloom.may_contain(h) {
                        if let Some(ov) = overlay.get_mut(&m.name, h) {
                            if let OverlayVal::Mods(v) = ov {
                                if let Some(i) = v.iter().position(|c| same(c, &m)) {
                                    v[i] = m;
                                    return true;
                                }
                            }
                            match ov {
                                OverlayVal::Mods(v) => v.push(m),
                                OverlayVal::Tombstone(_) => *ov = OverlayVal::Mods(vec![m]),
                            }
                            return false;
                        }
                    }
                    if let Some(existing) = base.get(&m.name, h) {
                        overlay_bloom.set(h);
                        let mut v = existing.to_vec();
                        if let Some(i) = v.iter().position(|c| same(c, &m)) {
                            v[i] = m;
                            overlay.insert_new(h, OverlayVal::Mods(v));
                            return true;
                        }
                        v.push(m);
                        overlay.insert_new(h, OverlayVal::Mods(v));
                        return false;
                    }
                }
                bloom.set(h);
                overlay_bloom.set(h);
                overlay.insert_new(h, OverlayVal::Mods(vec![m]));
                false
            }
        }
    }

    // @spec CAP-09#6.2
    fn rebuild_bloom(&self) -> PresenceBloom {
        match self {
            BucketStore::Owned(bm) => bm.rebuild_bloom(),
            BucketStore::Shared { base, overlay_bloom, overlay } => {
                if overlay.is_empty() {
                    return base.rebuild_bloom();
                }
                let mut rebuilt = PresenceBloom::default();
                base.for_each_bucket(|h, name, _| {
                    if !overlay_bloom.may_contain(h) || overlay.get(name, h).is_none() {
                        rebuilt.set(h);
                    }
                });
                overlay.for_each(|h, val| {
                    if matches!(val, OverlayVal::Mods(_)) {
                        rebuilt.set(h);
                    }
                });
                rebuilt
            }
        }
    }

    // @spec CAP-09#6.2
    fn replace_inner(&mut self, bloom: &mut PresenceBloom, name: &str, h: u64, mods: Vec<Mod>, defer_bloom: bool) -> (usize, bool) {
        match self {
            BucketStore::Owned(bm) => bm.replace_inner(bloom, name, h, mods, defer_bloom),
            BucketStore::Shared { base, overlay_bloom, overlay } => {
                let old = if overlay_bloom.may_contain(h) {
                    if let Some(ov) = overlay.get(name, h) {
                        ov.as_slice().len()
                    } else {
                        base.get(name, h).map_or(0, <[Mod]>::len)
                    }
                } else {
                    base.get(name, h).map_or(0, <[Mod]>::len)
                };
                if mods.is_empty() {
                    if old > 0 {
                        if let Some(ov) = overlay.get_mut(name, h) {
                            *ov = OverlayVal::Tombstone(name.into());
                        } else {
                            overlay_bloom.set(h);
                            overlay.insert_new(h, OverlayVal::Tombstone(name.into()));
                        }
                        if !defer_bloom {
                            *bloom = self.rebuild_bloom();
                        }
                        return (old, true);
                    }
                    return (0, false);
                }
                bloom.set(h);
                if overlay_bloom.may_contain(h) {
                    if let Some(ov) = overlay.get_mut(name, h) {
                        *ov = OverlayVal::Mods(mods);
                        return (old, false);
                    }
                }
                overlay_bloom.set(h);
                overlay.insert_new(h, OverlayVal::Mods(mods));
                (old, false)
            }
        }
    }

    // @spec CAP-09#6.2
    fn replace(&mut self, bloom: &mut PresenceBloom, name: &str, h: u64, mods: Vec<Mod>) -> usize {
        self.replace_inner(bloom, name, h, mods, false).0
    }

    // @spec CAP-03#5
    fn sorted_names(&self) -> Vec<&str> {
        match self {
            BucketStore::Owned(bm) => bm.sorted_names(),
            BucketStore::Shared { base, overlay_bloom, overlay } => {
                if overlay.is_empty() {
                    return base.sorted_names();
                }
                let mut out: Vec<&str> = Vec::new();
                base.for_each_bucket(|h, name, _| {
                    if !overlay_bloom.may_contain(h) || overlay.get(name, h).is_none() {
                        out.push(name);
                    }
                });
                overlay.for_each(|_, val| {
                    if let OverlayVal::Mods(v) = val {
                        out.push(v[0].name.as_str());
                    }
                });
                out.sort_unstable();
                out
            }
        }
    }

    /// Freeze this store into a single shared immutable `Arc<BucketMap>` with an empty overlay so
    /// subsequent `Clone`s do 1 `Arc::clone` and zero heap allocations.
    // @spec CAP-09#6.2
    fn freeze(&mut self) {
        let taken = std::mem::replace(self, BucketStore::Owned(BucketMap::new()));
        *self = match taken {
            BucketStore::Owned(bm) => BucketStore::Shared {
                base: Arc::new(bm),
                overlay_bloom: PresenceBloom::default(),
                overlay: OverlayMap::new(),
            },
            BucketStore::Shared { base, overlay_bloom, overlay } => {
                if overlay.is_empty() {
                    BucketStore::Shared { base, overlay_bloom, overlay }
                } else {
                    let mut merged = (*base).clone();
                    let mut dummy = PresenceBloom::default();
                    overlay.for_each(|h, val| match val {
                        OverlayVal::Mods(v) => {
                            let name = v[0].name.as_str();
                            merged.replace_inner(&mut dummy, name, h, v.clone(), true);
                        }
                        OverlayVal::Tombstone(name) => {
                            merged.replace_inner(&mut dummy, name, h, Vec::new(), true);
                        }
                    });
                    BucketStore::Shared {
                        base: Arc::new(merged),
                        overlay_bloom: PresenceBloom::default(),
                        overlay: OverlayMap::new(),
                    }
                }
            }
        };
    }
}

/// Deterministic, insertion-ordered mod store with an optional borrowed parent layer.
///
/// Buckets are copy-on-write (`Arc<Vec<Mod>>`) keyed by interned [`StatId`] behind a 512-bit
/// 2-hash presence bloom filter: cloning a populated DB copies only the bucket pointers, and the
/// first write to a shared bucket (`Arc::make_mut`) copies that bucket alone, so a clone stays a
/// single flat layer that queries exactly like a freshly built DB (CAP-09 §6.2).
#[derive(Debug)]
#[cfg_attr(not(feature = "profile-counters"), derive(Clone))]
pub struct ModDB<'p> {
    present: PresenceBloom,
    mods: BucketStore,
    count: usize,
    /// `ModStore.conditions`.
    pub conditions: CowFlatMap<bool>,
    /// `ModStore.multipliers`.
    pub multipliers: CowFlatMap<f64>,
    /// Actor output stats read by `StatThreshold` / `PerStat` / `PercentStat` (`actor.output`).
    pub stats: CowFlatMap<f64>,
    /// `data.highPrecisionMods` used by `More` (of the queried DB) and by scaled insertion.
    pub high_precision_mods: HighPrecisionTable,
    parent: Option<&'p ModDB<'p>>,
    /// This layer holds what-if-variable (tree) mods: `0` = untraced, `1` = traced, `2` = traced
    /// and tagged (`ReadTrace::tagged_read` is set whenever any read observes this layer).
    /// `Clone` keeps the mark, so a copy of a traced DB stays traced.
    traced: u8,
}

#[cfg(feature = "profile-counters")]
impl<'p> Clone for ModDB<'p> {
    // @spec CAP-03#5
    fn clone(&self) -> Self {
        profile::CNT_CLONES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ModDB {
            present: self.present,
            mods: self.mods.clone(),
            count: self.count,
            conditions: self.conditions.clone(),
            multipliers: self.multipliers.clone(),
            stats: self.stats.clone(),
            high_precision_mods: self.high_precision_mods.clone(),
            parent: self.parent,
            traced: self.traced,
        }
    }
}

impl Default for ModDB<'_> {
    // @spec CAP-03#5
    fn default() -> Self {
        ModDB::new()
    }
}

impl<'p> ModDB<'p> {
    /// Empty root DB with PoB2's default `highPrecisionMods`.
    // @spec CAP-03#5
    pub fn new() -> Self {
        #[cfg(feature = "profile-counters")]
        profile::CNT_NEW.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ModDB {
            present: PresenceBloom::default(),
            mods: BucketStore::new(),
            count: 0,
            conditions: CowFlatMap::new(),
            multipliers: CowFlatMap::new(),
            stats: CowFlatMap::new(),
            high_precision_mods: default_high_precision(),
            parent: None,
            traced: 0,
        }
    }

    /// Empty overlay on `parent` (PoB `new("ModDB", parent)`); shares the parent's precision table.
    // @spec CAP-03#5
    pub fn with_parent(parent: &'p ModDB<'p>) -> Self {
        ModDB { high_precision_mods: parent.high_precision_mods.clone(), parent: Some(parent), ..ModDB::new() }
    }

    /// Freeze this DB's buckets into a single shared immutable snapshot so subsequent `Clone` /
    /// [`Self::clone_with_parent`] calls copy 1 `Arc` with zero heap allocations and zero
    /// per-bucket cross-core atomic contention.
    // @spec CAP-09#6.2
    pub fn freeze(&mut self) {
        self.mods.freeze();
    }

    /// Cheap copy-on-write clone of this layer re-parented over `parent` (1 `Arc` clone when
    /// frozen, zero per-bucket atomics or `Mod` clones).
    // @spec CAP-03#5, CAP-09#6.2
    pub fn clone_with_parent<'q>(&self, parent: Option<&'q ModDB<'q>>) -> ModDB<'q> {
        #[cfg(feature = "profile-counters")]
        profile::CNT_CLONES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ModDB {
            present: self.present,
            mods: self.mods.clone(),
            count: self.count,
            conditions: self.conditions.clone(),
            multipliers: self.multipliers.clone(),
            stats: self.stats.clone(),
            high_precision_mods: parent.map_or(&self.high_precision_mods, |p| &p.high_precision_mods).clone(),
            parent,
            traced: self.traced,
        }
    }

    /// The parent layer, if any.
    // @spec CAP-03#5
    pub fn parent(&self) -> Option<&'p ModDB<'p>> {
        self.parent
    }

    /// Number of mods in this layer (parents excluded).
    // @spec CAP-03#5
    pub fn len(&self) -> usize {
        self.trace_own_all();
        self.count
    }

    /// `true` when this layer holds no mods.
    // @spec CAP-03#5
    pub fn is_empty(&self) -> bool {
        self.trace_own_all();
        self.count == 0
    }

    /// This layer's mods for `name`, in insertion order.
    // @spec CAP-03#5
    pub fn mods(&self, name: &str) -> &[Mod] {
        self.trace_own_raw(name);
        self.bucket(name)
    }

    /// Untraced bucket access by precomputed `(name, hash)`, guarded by the 512-bit presence bloom.
    // @spec CAP-03#5
    #[inline]
    #[allow(clippy::manual_unwrap_or_default)]
    pub(super) fn bucket_hash(&self, name: &str, h: u64) -> &[Mod] {
        #[cfg(feature = "profile-counters")]
        profile::CNT_BUCKET_LOOKUPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if !self.present.may_contain(h) {
            #[cfg(feature = "profile-counters")]
            profile::CNT_BUCKET_MISSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return &[];
        }
        match self.mods.get(name, h) {
            Some(b) => {
                #[cfg(feature = "profile-counters")]
                {
                    profile::CNT_BUCKET_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    profile::CNT_MODS_SCANNED.fetch_add(b.len() as u64, std::sync::atomic::Ordering::Relaxed);
                }
                b
            }
            None => {
                #[cfg(feature = "profile-counters")]
                profile::CNT_BUCKET_MISSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                &[]
            }
        }
    }

    /// Untraced bucket access by stat name (queries hash once across layers).
    // @spec CAP-03#5
    #[inline]
    pub(super) fn bucket(&self, name: &str) -> &[Mod] {
        self.bucket_hash(name, fx_hash_str(name))
    }

    /// This layer's bucket for `name` (same as [`Self::mods`]): the slice a snapshot splices when
    /// it rebuilds one stat bucket with [`Self::replace_bucket`].
    // @spec CAP-09#6.2
    pub fn bucket_slice(&self, name: &str) -> &[Mod] {
        self.mods(name)
    }

    /// Stat names present in this layer (sorted).
    // @spec CAP-03#5
    pub fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.trace_own_all();
        self.mods.sorted_names().into_iter()
    }

    /// Exact, untraced check for whether ANY stat in `group` has a non-empty bucket in this DB or
    /// any parent layer. Callers MUST gate use on `!ReadTrace::is_recording()` so traced runs
    /// still record every individual query.
    // @spec CAP-03#5, CAP-09#6.2
    #[inline]
    pub fn has_any_in_group(&self, group: &StatGroup) -> bool {
        for l in self.layers() {
            if l.count == 0 {
                continue;
            }
            match &l.mods {
                BucketStore::Owned(BucketMap::Small(v)) if v.len() <= group.entries().len() => {
                    for (h, b) in v {
                        if group.contains(&b[0].name, *h) {
                            return true;
                        }
                    }
                }
                BucketStore::Shared { base, overlay, .. } if overlay.is_empty() => match &**base {
                    BucketMap::Small(v) if v.len() <= group.entries().len() => {
                        for (h, b) in v {
                            if group.contains(&b[0].name, *h) {
                                return true;
                            }
                        }
                    }
                    _ => {
                        for &(name, h) in group.entries() {
                            if l.present.may_contain(h) && base.get(name, h).is_some() {
                                return true;
                            }
                        }
                    }
                },
                _ => {
                    for &(name, h) in group.entries() {
                        if l.present.may_contain(h) && l.mods.get(name, h).is_some() {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// Own layer then parents.
    // @spec CAP-03#5
    pub(super) fn layers(&self) -> impl Iterator<Item = &ModDB<'p>> + '_ {
        std::iter::successors(Some(self), |db| db.parent)
    }
}
