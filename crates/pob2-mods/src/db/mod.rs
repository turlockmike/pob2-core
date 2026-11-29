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
pub use stat_id::StatId;
pub use trace::{kind_bit, ReadEntry, ReadTrace, ALL_KINDS};

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use crate::flags::{KeywordFlags, ModFlags};
use crate::model::{Mod, ModKind, ModValue, SourceId};

use stat_id::{fx_hash_str, fx_map, FxHashMap, PresenceBloom};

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

/// Process-wide shared PoB2 default table (one allocation, shared by every `ModDB::new`).
// @spec CAP-03#5
fn default_high_precision() -> Arc<HighPrecisionMods> {
    static DEFAULT: OnceLock<Arc<HighPrecisionMods>> = OnceLock::new();
    Arc::clone(DEFAULT.get_or_init(|| Arc::new(HighPrecisionMods::pob2_default())))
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

/// One 16-byte slot in [`FlatTable`]: `hash == 0` marks an empty slot (`fx_hash_str` is always
/// `>= 1`), and `mods[0].name` holds the exact stat name with zero extra `String` allocation.
#[derive(Debug, Clone)]
struct BucketSlot {
    hash: u64,
    mods: Option<Arc<Vec<Mod>>>,
}

impl BucketSlot {
    // @spec CAP-03#5
    #[inline(always)]
    fn empty() -> Self {
        BucketSlot { hash: 0, mods: None }
    }
}

/// Compact power-of-two open-addressed linear-probing table (16 bytes/slot, <=50% load factor).
/// Fits an entire `player` ModDB (211 buckets in 512 slots = 8 KB) inside L1D cache with zero
/// `String` key copies and a single contiguous allocation.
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
            if s.hash == h {
                if let Some(b) = &s.mods {
                    if b[0].name == name {
                        return Some(b.as_slice());
                    }
                }
            }
            i = (i + 1) & mask;
        }
    }

    // @spec CAP-03#5
    #[inline]
    fn get_mut(&mut self, name: &str, h: u64) -> Option<&mut Arc<Vec<Mod>>> {
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        loop {
            let s = &self.slots[i];
            if s.hash == 0 {
                return None;
            }
            if s.hash == h && s.mods.as_ref().is_some_and(|b| b[0].name == name) {
                return self.slots[i].mods.as_mut();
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
    fn insert_new(&mut self, h: u64, bucket: Arc<Vec<Mod>>) {
        if self.len * 2 >= self.slots.len() {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut i = (h as usize) & mask;
        while self.slots[i].hash != 0 {
            i = (i + 1) & mask;
        }
        self.slots[i] = BucketSlot { hash: h, mods: Some(bucket) };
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
            if s.hash == h && s.mods.as_ref().is_some_and(|b| b[0].name == name) {
                break;
            }
            i = (i + 1) & mask;
        }
        let old = self.slots[i].mods.take().map_or(0, |b| b.len());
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

/// Compact bucket storage: contiguous 16-byte-per-entry `Vec` for tiny DBs (`<= 20` buckets),
/// open-addressed [`FlatTable`] for larger DBs (`player`, `enemy`). Never iterated in
/// floating-point-sensitive code.
#[derive(Debug, Clone)]
enum BucketMap {
    Small(Vec<(u64, Arc<Vec<Mod>>)>),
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
    fn get_mut(&mut self, name: &str, h: u64) -> Option<&mut Arc<Vec<Mod>>> {
        match self {
            BucketMap::Small(v) => v.iter_mut().find(|(k, b)| *k == h && b[0].name == name).map(|(_, b)| b),
            BucketMap::Large(t) => t.get_mut(name, h),
        }
    }

    // @spec CAP-03#5
    #[inline]
    fn push_new(&mut self, h: u64, bucket: Arc<Vec<Mod>>) {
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
            self.push_new(h, Arc::new(vec![m]));
            return;
        }
        if let Some(bucket) = self.get_mut(&m.name, h) {
            Arc::make_mut(bucket).push(m);
        } else {
            self.push_new(h, Arc::new(vec![m]));
        }
    }

    // @spec CAP-09#6.2
    fn replace(&mut self, bloom: &mut PresenceBloom, name: &str, h: u64, mods: Vec<Mod>) -> usize {
        if mods.is_empty() {
            let old = match self {
                BucketMap::Small(v) => match v.iter().position(|(k, b)| *k == h && b[0].name == name) {
                    Some(i) => v.swap_remove(i).1.len(),
                    None => 0,
                },
                BucketMap::Large(t) => t.remove(name, h),
            };
            if old > 0 {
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
                *bloom = rebuilt;
            }
            return old;
        }
        bloom.set(h);
        let new_arc = Arc::new(mods);
        if let Some(slot) = self.get_mut(name, h) {
            let old = slot.len();
            *slot = new_arc;
            old
        } else {
            self.push_new(h, new_arc);
            0
        }
    }

    /// Deterministically sorted stat names (C2: never exposes hash table order).
    // @spec CAP-03#5
    fn sorted_names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = match self {
            BucketMap::Small(v) => v.iter().map(|(_, b)| b[0].name.as_str()).collect(),
            BucketMap::Large(t) => t.slots.iter().filter_map(|s| s.mods.as_ref().map(|b| b[0].name.as_str())).collect(),
        };
        out.sort_unstable();
        out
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
    mods: BucketMap,
    count: usize,
    /// `ModStore.conditions`.
    pub conditions: CowFlatMap<bool>,
    /// `ModStore.multipliers`.
    pub multipliers: CowFlatMap<f64>,
    /// Actor output stats read by `StatThreshold` / `PerStat` / `PercentStat` (`actor.output`).
    pub stats: CowFlatMap<f64>,
    /// `data.highPrecisionMods` used by `More` (of the queried DB) and by scaled insertion.
    pub high_precision_mods: Arc<HighPrecisionMods>,
    parent: Option<&'p ModDB<'p>>,
    /// This layer holds what-if-variable (tree) mods: reads through it are recorded by an open
    /// [`ReadTrace::scope`]. `Clone` keeps the mark, so a copy of a traced DB stays traced.
    traced: bool,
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
            high_precision_mods: Arc::clone(&self.high_precision_mods),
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
            mods: BucketMap::new(),
            count: 0,
            conditions: CowFlatMap::new(),
            multipliers: CowFlatMap::new(),
            stats: CowFlatMap::new(),
            high_precision_mods: default_high_precision(),
            parent: None,
            traced: false,
        }
    }

    /// Empty overlay on `parent` (PoB `new("ModDB", parent)`); shares the parent's precision table.
    // @spec CAP-03#5
    pub fn with_parent(parent: &'p ModDB<'p>) -> Self {
        ModDB { high_precision_mods: Arc::clone(&parent.high_precision_mods), parent: Some(parent), ..ModDB::new() }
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

    /// Own layer then parents.
    // @spec CAP-03#5
    pub(super) fn layers(&self) -> impl Iterator<Item = &ModDB<'p>> + '_ {
        std::iter::successors(Some(self), |db| db.parent)
    }
}
