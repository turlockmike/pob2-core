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

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use crate::flags::{KeywordFlags, ModFlags};
use crate::lit::Lit;
use crate::model::{ListPayload, Mod, ModKind, ModValue, SourceId, SourceKind, Tag, TagKind};
use crate::round;

/// `data.highPrecisionMods` (`[name][type]` → decimals) plus `data.defaultHighPrecision`.
/// Keyed by stat *and* kind exactly as PoB (`CritChance` BASE is high precision, its MORE is not).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HighPrecisionMods {
    by_stat: BTreeMap<String, Vec<(ModKind, u32)>>,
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
        HighPrecisionMods { by_stat: BTreeMap::new(), default_precision: 1 }
    }

    /// PoB2's built-in table (`Modules/Data.lua`).
    // @spec CAP-03#5
    pub fn pob2_default() -> Self {
        Self::from_pairs(POB2_HIGH_PRECISION.iter().map(|&(n, k, p)| (n, k, p)), 1)
    }

    /// Build from `(name, type string, decimals)` rows, e.g. `RuleSet::high_precision`.
    // @spec CAP-03#5
    pub fn from_pairs<N: AsRef<str>, K: AsRef<str>>(rows: impl IntoIterator<Item = (N, K, u32)>, default_precision: u32) -> Self {
        let mut t = HighPrecisionMods { by_stat: BTreeMap::new(), default_precision };
        for (n, k, p) in rows {
            t.insert(n.as_ref(), ModKind::parse(k.as_ref()), p);
        }
        t
    }

    /// Set the precision of `name`/`kind`.
    // @spec CAP-03#5
    pub fn insert(&mut self, name: &str, kind: ModKind, decimals: u32) {
        let row = self.by_stat.entry(name.to_string()).or_default();
        match row.iter_mut().find(|(k, _)| *k == kind) {
            Some(slot) => slot.1 = decimals,
            None => row.push((kind, decimals)),
        }
    }

    /// `data.highPrecisionMods[name][type]`.
    // @spec CAP-03#5
    pub fn get(&self, name: &str, kind: &ModKind) -> Option<u32> {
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

/// Per-layer `globalLimits` accumulator (`globalLimitKey` → running total).
type GlobalLimits<'m> = Vec<(&'m str, f64)>;

/// How a query applies `cfg.source`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceMode {
    /// `Sum`: prefix match or whole-source match.
    Sum,
    /// Every other query: prefix match.
    Prefix,
    /// `Flag` with `ignoreSourceInCheckConditions`.
    Ignore,
}

/// Deterministic, insertion-ordered mod store with an optional borrowed parent layer.
///
/// Buckets are copy-on-write (`Arc<Vec<Mod>>`): cloning a populated DB copies only the bucket
/// pointers, and the first write to a shared bucket (`Arc::make_mut`) copies that bucket alone, so
/// a clone stays a single flat layer that queries exactly like a freshly built DB (CAP-09 §6.2).
#[derive(Debug, Clone)]
pub struct ModDB<'p> {
    mods: BTreeMap<String, Arc<Vec<Mod>>>,
    count: usize,
    /// `ModStore.conditions`.
    pub conditions: BTreeMap<String, bool>,
    /// `ModStore.multipliers`.
    pub multipliers: BTreeMap<String, f64>,
    /// Actor output stats read by `StatThreshold` / `PerStat` / `PercentStat` (`actor.output`).
    pub stats: BTreeMap<String, f64>,
    /// `data.highPrecisionMods` used by `More` (of the queried DB) and by scaled insertion.
    pub high_precision_mods: Arc<HighPrecisionMods>,
    parent: Option<&'p ModDB<'p>>,
    /// This layer holds what-if-variable (tree) mods: reads through it are recorded by an open
    /// [`ReadTrace::scope`]. `Clone` keeps the mark, so a copy of a traced DB stays traced.
    traced: bool,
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
        ModDB {
            mods: BTreeMap::new(),
            count: 0,
            conditions: BTreeMap::new(),
            multipliers: BTreeMap::new(),
            stats: BTreeMap::new(),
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
    fn trace_q(&self, kinds: u8, cfg: &QueryConfig<'_>, stats: &[&str]) {
        if self.chain_traced() {
            trace_query(kinds, cfg, stats);
        }
    }

    /// Record an unfiltered own-layer bucket read when this layer is traced.
    // @spec CAP-09#6.2
    #[inline]
    fn trace_own_raw(&self, name: &str) {
        if self.traced {
            trace_raw(name);
        }
    }

    /// Record a whole-layer read when this layer is traced.
    // @spec CAP-09#6.2
    #[inline]
    fn trace_own_all(&self) {
        if self.traced {
            trace_all();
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

    /// Untraced bucket access used by the query engine itself (queries record their own reads).
    // @spec CAP-03#5
    fn bucket(&self, name: &str) -> &[Mod] {
        self.mods.get(name).map(|b| b.as_slice()).unwrap_or(&[])
    }

    /// This layer's bucket for `name` (same as [`Self::mods`]): the slice a snapshot splices when
    /// it rebuilds one stat bucket with [`Self::replace_bucket`].
    // @spec CAP-09#6.2
    pub fn bucket_slice(&self, name: &str) -> &[Mod] {
        self.mods(name)
    }

    /// Replace this layer's whole bucket for `name` (insertion order = `mods` order); an empty
    /// `mods` removes the bucket. Other buckets stay shared with any CoW clone.
    // @spec CAP-09#6.2
    pub fn replace_bucket(&mut self, name: &str, mods: Vec<Mod>) {
        debug_assert!(mods.iter().all(|m| m.name == name), "replace_bucket: mod name differs from bucket");
        let old = self.mods.get(name).map_or(0, |b| b.len());
        self.count = self.count - old + mods.len();
        if mods.is_empty() {
            self.mods.remove(name);
        } else {
            self.mods.insert(name.to_string(), Arc::new(mods));
        }
    }

    /// Stat names present in this layer (sorted).
    // @spec CAP-03#5
    pub fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.trace_own_all();
        self.mods.keys().map(String::as_str)
    }

    /// `AddMod`.
    // @spec CAP-03#5
    pub fn add_mod(&mut self, m: Mod) {
        match self.mods.get_mut(m.name.as_str()) {
            Some(bucket) => Arc::make_mut(bucket).push(m),
            None => {
                self.mods.insert(m.name.clone(), Arc::new(vec![m]));
            }
        }
        self.count += 1;
    }

    /// `ReplaceMod`: overwrite this layer's first mod with the same name, type, flags, keyword
    /// flags and source (`ModDB:ReplaceModInternal`), else add it. Parent layers are borrowed
    /// and never written, so a mod matching only in a parent is added to this layer.
    // @spec CAP-03#5
    pub fn replace_mod(&mut self, m: Mod) {
        self.trace_own_raw(&m.name);
        if let Some(bucket) = self.mods.get_mut(m.name.as_str()) {
            let same = |c: &Mod| c.kind == m.kind && c.flags == m.flags && c.keyword_flags == m.keyword_flags && c.source == m.source && c.source_label == m.source_label;
            if let Some(i) = bucket.iter().position(same) {
                Arc::make_mut(bucket)[i] = m;
                return;
            }
        }
        self.add_mod(m);
    }

    /// `AddList`.
    // @spec CAP-03#5
    pub fn add_list(&mut self, mods: impl IntoIterator<Item = Mod>) {
        for m in mods {
            self.add_mod(m);
        }
    }

    /// `ScaleAddList(mods, scale)` (truncating), optionally re-sourcing each mod (`setSource`).
    // @spec CAP-03#5
    pub fn scaled_insert(&mut self, mods: &[Mod], scale: f64, source_override: Option<SourceId>) {
        self.scaled_insert_with(mods, scale, false, source_override);
    }

    /// `ScaleAddList(mods, scale, roundToNearest)`.
    // @spec CAP-03#5
    pub fn scaled_insert_with(&mut self, mods: &[Mod], scale: f64, round_to_nearest: bool, source_override: Option<SourceId>) {
        for m in mods {
            let mut out = if scale == 1.0 { m.clone() } else { scale_mod(m, scale, round_to_nearest, &self.high_precision_mods) };
            if let Some(s) = source_override {
                set_source(&mut out, s);
            }
            self.add_mod(out);
        }
    }

    /// Set a condition (`modDB.conditions[var] = v`).
    // @spec CAP-03#4.2
    pub fn set_condition(&mut self, var: &str, v: bool) {
        self.conditions.insert(var.to_string(), v);
    }

    /// Set a multiplier (`modDB.multipliers[var] = v`).
    // @spec CAP-03#4.2
    pub fn set_multiplier(&mut self, var: &str, v: f64) {
        self.multipliers.insert(var.to_string(), v);
    }

    /// Set an actor output stat.
    // @spec CAP-03#4.2
    pub fn set_stat(&mut self, stat: &str, v: f64) {
        self.stats.insert(stat.to_string(), v);
    }

    /// Own layer then parents.
    // @spec CAP-03#5
    fn layers(&self) -> impl Iterator<Item = &ModDB<'p>> + '_ {
        std::iter::successors(Some(self), |db| db.parent)
    }

    // ---------------------------------------------------------------- queries (CAP-03 §5)

    /// `Sum(kind, cfg, stats…)`: matching values (tags evaluated) over own layer and parents.
    // @spec CAP-03#5
    pub fn sum(&self, kind: ModKind, cfg: &QueryConfig<'_>, stats: &[&str]) -> f64 {
        self.trace_q(kind_bit(&kind), cfg, stats);
        self.sum_layer(self, &kind, cfg, stats)
    }

    /// `ModDB:SumInternalMulti` for one layer, nesting right into the parent (`own + parent`).
    // @spec CAP-03#5
    fn sum_layer(&self, ctx: &ModDB<'_>, kind: &ModKind, cfg: &QueryConfig<'_>, stats: &[&str]) -> f64 {
        let mut result = 0.0;
        let mut limits: GlobalLimits<'_> = Vec::new();
        for name in stats {
            for m in self.bucket(name) {
                if m.kind == *kind && base_match(m, cfg) && source_ok(m, cfg, SourceMode::Sum) {
                    let v = if m.tags.is_empty() {
                        m.value.as_f64()
                    } else {
                        ctx.eval_inner(m, cfg, Some(&mut limits)).and_then(|v| v.as_f64())
                    };
                    result += v.unwrap_or(0.0);
                }
            }
        }
        match self.parent {
            Some(p) => result + p.sum_layer(ctx, kind, cfg, stats),
            None => result,
        }
    }

    /// `More(cfg, stats…)`: per layer, the product of `(1 + v/100)` per name is rounded to 2
    /// decimals — or floored to `p` decimals once any matching mod has a `highPrecisionMods`
    /// precision `p` — and the layer result multiplies the parent's.
    // @spec CAP-03#5
    pub fn more(&self, cfg: &QueryConfig<'_>, stats: &[&str]) -> f64 {
        self.trace_q(kind_bit(&ModKind::More), cfg, stats);
        self.more_layer(self, cfg, stats)
    }

    /// `ModDB:MoreInternalMulti` for one layer.
    // @spec CAP-03#5
    fn more_layer(&self, ctx: &ModDB<'_>, cfg: &QueryConfig<'_>, stats: &[&str]) -> f64 {
        let hp = &ctx.high_precision_mods;
        let mut result = 1.0;
        let mut precision: Option<u32> = None;
        let mut limits: GlobalLimits<'_> = Vec::new();
        for name in stats {
            let mut mod_result = 1.0;
            for m in self.bucket(name) {
                if m.kind == ModKind::More && base_match(m, cfg) && source_ok(m, cfg, SourceMode::Prefix) {
                    let v = if m.tags.is_empty() {
                        m.value.as_f64()
                    } else {
                        ctx.eval_inner(m, cfg, Some(&mut limits)).and_then(|v| v.as_f64())
                    };
                    mod_result *= 1.0 + v.unwrap_or(0.0) / 100.0;
                    let p = hp.get(&m.name, &m.kind);
                    precision = match precision {
                        Some(cur) => Some(cur.max(p.unwrap_or(cur))),
                        None => p,
                    };
                }
            }
            result = match precision {
                Some(p) => round::floor_to(result * mod_result, p),
                None => result * round::round(mod_result, 2),
            };
        }
        match self.parent {
            Some(p) => result * p.more_layer(ctx, cfg, stats),
            None => result,
        }
    }

    /// `Flag(cfg, stats…)`: any matching truthy FLAG (own layer first).
    // @spec CAP-03#5
    pub fn flag(&self, cfg: &QueryConfig<'_>, stats: &[&str]) -> bool {
        self.trace_q(kind_bit(&ModKind::Flag), cfg, stats);
        let mode = if cfg.ignore_source_in_check_conditions { SourceMode::Ignore } else { SourceMode::Prefix };
        for db in self.layers() {
            for name in stats {
                for m in db.bucket(name) {
                    if m.kind == ModKind::Flag && base_match(m, cfg) && source_ok(m, cfg, mode) {
                        let hit = if m.tags.is_empty() {
                            m.value.truthy()
                        } else {
                            self.eval_inner(m, cfg, None).is_some_and(|v| v.truthy())
                        };
                        if hit {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// `Override(cfg, stats…)`: first matching truthy OVERRIDE, own layer before parents.
    // @spec CAP-03#5
    pub fn override_val(&self, cfg: &QueryConfig<'_>, stats: &[&str]) -> Option<ModValue> {
        self.trace_q(kind_bit(&ModKind::Override), cfg, stats);
        for db in self.layers() {
            for name in stats {
                for m in db.bucket(name) {
                    if m.kind == ModKind::Override && base_match(m, cfg) && source_ok(m, cfg, SourceMode::Prefix) {
                        if m.tags.is_empty() {
                            if m.value.truthy() {
                                return Some(m.value.clone());
                            }
                        } else if let Some(v) = self.eval_inner(m, cfg, None).filter(|v| v.truthy()) {
                            return Some(v.into_owned());
                        }
                    }
                }
            }
        }
        None
    }

    /// `List(cfg, stats…)`: every matching truthy LIST payload, in insertion order, own layer first.
    // @spec CAP-03#5
    pub fn list(&self, cfg: &QueryConfig<'_>, stats: &[&str]) -> Vec<ModValue> {
        self.trace_q(kind_bit(&ModKind::List), cfg, stats);
        let mut out = Vec::new();
        for db in self.layers() {
            for name in stats {
                for m in db.bucket(name) {
                    if m.kind == ModKind::List && base_match(m, cfg) && source_ok(m, cfg, SourceMode::Prefix) {
                        if m.tags.is_empty() {
                            if m.value.truthy() {
                                out.push(m.value.clone());
                            }
                        } else if let Some(v) = self.eval_inner(m, cfg, None).filter(|v| v.truthy()) {
                            out.push(v.into_owned());
                        }
                    }
                }
            }
        }
        out
    }

    /// `Tabulate(kind, cfg, stats…)`: matching `(value, mod, source)` rows with a truthy value that
    /// is non-zero (zero is kept for OVERRIDE); `kind = None` matches every kind.
    // @spec CAP-03#5, CAP-03#4.3
    pub fn tabulate(&self, kind: Option<ModKind>, cfg: &QueryConfig<'_>, stats: &[&str]) -> Vec<TabulateRow<'_>> {
        self.trace_q(kind.as_ref().map_or(ALL_KINDS, kind_bit), cfg, stats);
        let mut out = Vec::new();
        for db in self.layers() {
            let mut limits: GlobalLimits<'_> = Vec::new();
            for name in stats {
                for m in db.bucket(name) {
                    let kind_ok = kind.as_ref().is_none_or(|k| m.kind == *k);
                    if kind_ok && base_match(m, cfg) && source_ok(m, cfg, SourceMode::Prefix) {
                        let v = if m.tags.is_empty() {
                            Some(Cow::Borrowed(&m.value))
                        } else {
                            self.eval_inner(m, cfg, Some(&mut limits))
                        };
                        let Some(v) = v else { continue };
                        let nonzero = !matches!(*v, ModValue::Number(n) if n == 0.0);
                        if v.truthy() && (nonzero || m.kind == ModKind::Override) {
                            out.push(TabulateRow { value: v.into_owned(), modifier: m, source: m.source });
                        }
                    }
                }
            }
        }
        out
    }

    /// `Max(cfg, stats…)`: the largest positive matching MAX value (`None` when none is > 0).
    // @spec CAP-03#5
    pub fn max_val(&self, cfg: &QueryConfig<'_>, stats: &[&str]) -> Option<f64> {
        let mut max: Option<f64> = None;
        for row in self.tabulate(Some(ModKind::Max), cfg, stats) {
            let Some(v) = self.eval_inner(row.modifier, cfg, None).and_then(|v| v.as_f64()) else { continue };
            if v > max.unwrap_or(0.0) {
                max = Some(v);
            }
        }
        max
    }

    /// `HasMod(kind, cfg, stats…)`: whether any mod matches flags/keywords/source (tags ignored).
    // @spec CAP-03#5
    pub fn has_mod(&self, kind: ModKind, cfg: &QueryConfig<'_>, stats: &[&str]) -> bool {
        self.trace_q(kind_bit(&kind), cfg, stats);
        self.layers().any(|db| {
            stats.iter().any(|name| {
                db.bucket(name).iter().any(|m| m.kind == kind && base_match(m, cfg) && source_ok(m, cfg, SourceMode::Prefix))
            })
        })
    }

    /// `calcLib.mod`: `(1 + INC/100) × MORE`.
    // @spec CAP-03#5
    pub fn mod_mult(&self, cfg: &QueryConfig<'_>, stats: &[&str]) -> f64 {
        let inc = 1.0 + self.sum(ModKind::Inc, cfg, stats) / 100.0;
        inc * self.more(cfg, stats)
    }

    /// `calcLib.val`: `BASE × (1 + INC/100) × MORE`, or `0` when `BASE == 0`.
    // @spec CAP-03#5
    pub fn val(&self, cfg: &QueryConfig<'_>, stat: &str) -> f64 {
        let base = self.sum(ModKind::Base, cfg, &[stat]);
        if base != 0.0 {
            base * self.mod_mult(cfg, &[stat])
        } else {
            0.0
        }
    }

    // ---------------------------------------------------------------- actor state

    /// `GetCondition(var, cfg)`: `cfg.overrideCond`, own/parent conditions, then a
    /// `Condition:<var>` FLAG query.
    // @spec CAP-03#4.2
    pub fn get_condition(&self, var: &str, cfg: &QueryConfig<'_>) -> bool {
        self.condition_inner(var, cfg, false)
    }

    /// `GetCondition(var, cfg, noMod)`.
    // @spec CAP-03#4.2
    fn condition_inner(&self, var: &str, cfg: &QueryConfig<'_>, no_mod: bool) -> bool {
        if let Some(v) = cfg.override_cond.and_then(|m| m.get(var)) {
            return *v;
        }
        if self.conditions.get(var).copied().unwrap_or(false) {
            return true;
        }
        if self.parent.is_some_and(|p| p.condition_inner(var, cfg, true)) {
            return true;
        }
        !no_mod && with_prefixed("Condition:", var, |name| self.flag(cfg, &[name]))
    }

    /// `GetMultiplier(var, cfg)`: a `Multiplier:<var>` OVERRIDE, else own + parents' multipliers
    /// plus the `Multiplier:<var>` BASE sum.
    // @spec CAP-03#4.2
    pub fn get_multiplier(&self, var: &str, cfg: &QueryConfig<'_>) -> f64 {
        self.multiplier_inner(var, cfg, false)
    }

    /// `GetMultiplier(var, cfg, noMod)`.
    // @spec CAP-03#4.2
    fn multiplier_inner(&self, var: &str, cfg: &QueryConfig<'_>, no_mod: bool) -> f64 {
        if !no_mod {
            let ov = with_prefixed("Multiplier:", var, |name| self.override_val(cfg, &[name]));
            if let Some(ModValue::Number(n)) = ov {
                return n;
            }
        }
        let own = self.multipliers.get(var).copied().unwrap_or(0.0);
        let parent = self.parent.map_or(0.0, |p| p.multiplier_inner(var, cfg, true));
        let summed = if no_mod { 0.0 } else { with_prefixed("Multiplier:", var, |name| self.sum(ModKind::Base, cfg, &[name])) };
        own + parent + summed
    }

    /// `GetStat(stat, cfg)`: actor output (own layer, then parents), then `cfg.skillStats`, else 0.
    // @spec CAP-03#4.2
    pub fn get_stat(&self, stat: &str, cfg: &QueryConfig<'_>) -> f64 {
        self.layers()
            .find_map(|db| db.stats.get(stat).copied())
            .or_else(|| cfg.skill_stats.and_then(|s| s.get(stat).copied()))
            .unwrap_or(0.0)
    }

    /// `EvalMod(mod, cfg)`: the mod's value after every tag, or `None` when a predicate fails.
    // @spec CAP-03#4.2
    pub fn eval_mod(&self, m: &Mod, cfg: &QueryConfig<'_>) -> Option<ModValue> {
        self.eval_inner(m, cfg, None).map(Cow::into_owned)
    }

    /// `ModStore:EvalMod(mod, cfg, globalLimits)` with `self` as the evaluating store.
    // @spec CAP-03#4.2
    fn eval_inner<'m>(&self, m: &'m Mod, cfg: &QueryConfig<'_>, limits: Option<&mut GlobalLimits<'m>>) -> Option<Cow<'m, ModValue>> {
        let mut value: Cow<'m, ModValue> = Cow::Borrowed(&m.value);
        for tag in &m.tags {
            let Some(kind) = &tag.kind else { continue };
            match kind {
                TagKind::Multiplier => self.tag_multiplier(tag, cfg, &mut value)?,
                TagKind::MultiplierThreshold => self.tag_multiplier_threshold(tag, cfg)?,
                TagKind::PerStat => self.tag_per_stat(tag, cfg, &mut value),
                TagKind::PercentStat => self.tag_percent_stat(tag, cfg, &mut value),
                TagKind::StatThreshold => self.tag_stat_threshold(tag, cfg)?,
                TagKind::DistanceRamp => tag_distance_ramp(tag, cfg, &mut value)?,
                TagKind::Limit => {
                    let limit = tag.num("limit").unwrap_or_else(|| self.multiplier_opt(tag.str("limitVar"), cfg));
                    let neg = tag.flag("neg");
                    map_number(&mut value, |v| if neg { lua_max(v, -limit) } else { lua_min(v, limit) });
                }
                TagKind::Condition => self.tag_condition(tag, cfg)?,
                TagKind::ActorCondition => self.tag_actor_condition(tag, cfg)?,
                TagKind::ItemCondition => tag_item_condition(tag, cfg)?,
                TagKind::SocketedIn => tag_socketed_in(tag, cfg)?,
                TagKind::SkillName => tag_skill_name(tag, cfg)?,
                TagKind::SkillId => {
                    if cfg.skill_id.is_none() || cfg.skill_id != tag.str("skillId") {
                        return None;
                    }
                }
                TagKind::SkillPart => {
                    let matched = if tag.get("skillPartList").is_some() {
                        cfg.skill_part.is_some_and(|p| list_items(tag, "skillPartList").any(|l| l.as_f64() == Some(p)))
                    } else {
                        tag.num("skillPart") == cfg.skill_part
                    };
                    negate_check(tag, matched)?;
                }
                TagKind::SkillType => {
                    let has = |n: Option<f64>| n.is_some_and(|n| cfg.skill_types.iter().any(|&t| f64::from(t) == n));
                    let matched = if tag.get("skillTypeList").is_some() {
                        list_items(tag, "skillTypeList").any(|l| has(l.as_f64()))
                    } else {
                        has(tag.num("skillType"))
                    };
                    negate_check(tag, matched)?;
                }
                TagKind::GemTag => {
                    let has = |t: &str| cfg.skill_gem.is_some_and(|g| g.tags.iter().any(|x| x.eq_ignore_ascii_case(t)));
                    let matched = if tag.get("gemTagList").is_some() {
                        str_items(tag, "gemTagList").any(has)
                    } else {
                        tag.str("gemTag").is_some_and(has)
                    };
                    negate_check(tag, matched)?;
                }
                TagKind::BaseFlag => {
                    let flags = cfg.skill_gem.and_then(|g| g.base_flags).unwrap_or(cfg.base_flags);
                    let matched = tag.str("baseFlag").is_some_and(|f| flags.contains(&f));
                    negate_check(tag, matched)?;
                }
                TagKind::SlotName => {
                    let matched = if tag.get("slotNameList").is_some() {
                        cfg.slot_name.is_some_and(|s| str_items(tag, "slotNameList").any(|x| x == s))
                    } else {
                        tag.str("slotName") == cfg.slot_name
                    };
                    negate_check(tag, matched)?;
                }
                TagKind::ModFlagOr => {
                    let f = ModFlags(tag.num("modFlags").unwrap_or(0.0) as u64);
                    if !cfg.flags.intersects(f) {
                        return None;
                    }
                }
                TagKind::KeywordFlagAnd => {
                    let k = KeywordFlags(tag.num("keywordFlags").unwrap_or(0.0) as u64);
                    if !cfg.keyword_flags.contains(k) {
                        return None;
                    }
                }
                TagKind::MonsterTag => {
                    let tags = cfg.actors.monster_tags?;
                    let wanted = |name: &str| {
                        if tag.get("monsterTagList").is_some() {
                            str_items(tag, "monsterTagList").any(|x| x.eq_ignore_ascii_case(name))
                        } else {
                            tag.str("monsterTag").is_some_and(|x| x.eq_ignore_ascii_case(name))
                        }
                    };
                    let matched = tags.iter().any(|t| wanted(t));
                    negate_check(tag, matched)?;
                }
                // Marker tags EvalMod does not evaluate (GlobalEffect is consumed by CAP-06 buff
                // merging; SlotNumber/InSlot/DisablesItem/Global by item setup).
                TagKind::GlobalEffect
                | TagKind::Global
                | TagKind::SlotNumber
                | TagKind::InSlot
                | TagKind::DisablesItem
                | TagKind::Other(_) => {}
            }
        }
        if let Some(limits) = limits {
            for tag in &m.tags {
                let (Some(cap), Some(key)) = (tag.num("globalLimit"), tag.str("globalLimitKey")) else { continue };
                if !value.truthy() {
                    value = Cow::Owned(ModValue::Number(0.0));
                }
                let Some(mut v) = value.as_f64() else { continue };
                let idx = match limits.iter().position(|(k, _)| *k == key) {
                    Some(i) => i,
                    None => {
                        limits.push((key, 0.0));
                        limits.len() - 1
                    }
                };
                let used = limits[idx].1;
                if used + v > cap {
                    v = cap - used;
                }
                limits[idx].1 = used + v;
                value = Cow::Owned(ModValue::Number(v));
            }
        }
        Some(value)
    }

    /// `GetMultiplier` for an optional var (a missing var reads 0).
    // @spec CAP-03#4.2
    fn multiplier_opt(&self, var: Option<&str>, cfg: &QueryConfig<'_>) -> f64 {
        var.map_or(0.0, |v| self.get_multiplier(v, cfg))
    }

    /// `Multiplier` tag: scale by `floor(var / div + 0.0001)` with limits, `base` and `invert`.
    // @spec CAP-03#4.2
    fn tag_multiplier(&self, tag: &Tag, cfg: &QueryConfig<'_>, value: &mut Cow<'_, ModValue>) -> Option<()> {
        let limit_target: &ModDB<'_> = match tag.str("limitActor") {
            Some(a) => cfg.actors.get(a)?,
            None => self,
        };
        let target: &ModDB<'_> = match tag.str("actor") {
            Some(a) => cfg.actors.get(a)?,
            None => self,
        };
        let base = if tag.get("varList").is_some() {
            str_items(tag, "varList").fold(0.0, |acc, var| acc + target.get_multiplier(var, cfg))
        } else {
            target.multiplier_opt(tag.str("var"), cfg)
        };
        let div = match tag.str("divVar") {
            Some(dv) => self.get_multiplier(dv, cfg),
            None => tag.num("div").unwrap_or(1.0),
        };
        let mut mult = libm::floor(base / div + 0.0001);
        let (mut limit_total, mut limit_neg_total) = (None, None);
        if tag.get("limit").is_some() || tag.get("limitVar").is_some() {
            let limit = tag.num("limit").unwrap_or_else(|| limit_target.multiplier_opt(tag.str("limitVar"), cfg));
            if tag.flag("limitTotal") {
                limit_total = Some(limit);
            } else if tag.flag("limitNegTotal") {
                limit_neg_total = Some(limit);
            } else {
                mult = lua_min(mult, limit);
            }
        }
        if tag.flag("invert") && mult != 0.0 {
            mult = 1.0 / mult;
        }
        let add = tag.num("base").unwrap_or(0.0);
        map_number(value, |v| {
            let mut v = v * mult + add;
            if let Some(l) = limit_total {
                v = lua_min(v, l);
            }
            if let Some(l) = limit_neg_total {
                v = lua_max(v, l);
            }
            v
        });
        Some(())
    }

    /// `MultiplierThreshold` tag: pass when the multiplier is ≥ (or `upper` ≤, `equals` ==) the
    /// threshold.
    // @spec CAP-03#4.2
    fn tag_multiplier_threshold(&self, tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
        let threshold_target: &ModDB<'_> = match tag.str("thresholdActor") {
            Some(a) => cfg.actors.get(a)?,
            None => self,
        };
        let target: &ModDB<'_> = match tag.str("actor") {
            Some(a) => cfg.actors.get(a)?,
            None => self,
        };
        let mult = if tag.get("varList").is_some() {
            str_items(tag, "varList").fold(0.0, |acc, var| acc + target.get_multiplier(var, cfg))
        } else {
            target.multiplier_opt(tag.str("var"), cfg)
        };
        let threshold = match tag.num("threshold") {
            Some(t) => t,
            None => {
                let t: &ModDB<'_> = if tag.get("thresholdActor").is_some() { threshold_target } else { target };
                t.multiplier_opt(tag.str("thresholdVar"), cfg)
            }
        };
        let upper = tag.flag("upper");
        if (upper && mult > threshold) || (tag.flag("equals") && mult != threshold) || (!upper && mult < threshold) {
            return None;
        }
        Some(())
    }

    /// Sum of `GetStat` over `statList` (or `stat`) on `target`.
    // @spec CAP-03#4.2
    fn stat_base(target: &ModDB<'_>, tag: &Tag, cfg: &QueryConfig<'_>) -> f64 {
        if tag.get("statList").is_some() {
            str_items(tag, "statList").fold(0.0, |acc, s| acc + target.get_stat(s, cfg))
        } else {
            tag.str("stat").map_or(0.0, |s| target.get_stat(s, cfg))
        }
    }

    /// `PerStat` tag: scale by `floor(stat / div + 0.0001)` (actor falls back to self).
    // @spec CAP-03#4.2
    fn tag_per_stat(&self, tag: &Tag, cfg: &QueryConfig<'_>, value: &mut Cow<'_, ModValue>) {
        let target: &ModDB<'_> = tag.str("actor").and_then(|a| cfg.actors.get(a)).unwrap_or(self);
        let base = Self::stat_base(target, tag, cfg);
        let div = match tag.str("divVar") {
            Some(dv) => self.get_multiplier(dv, cfg),
            None => tag.num("div").unwrap_or(1.0),
        };
        let mut mult = libm::floor(base / div + 0.0001);
        let mut limit_total = None;
        if tag.get("limit").is_some() || tag.get("limitVar").is_some() {
            let limit = tag.num("limit").unwrap_or_else(|| self.multiplier_opt(tag.str("limitVar"), cfg));
            if tag.flag("limitTotal") {
                limit_total = Some(limit);
            } else {
                mult = lua_min(mult, limit);
            }
        }
        let add = tag.num("base").unwrap_or(0.0);
        map_number(value, |v| {
            let v = v * mult + add;
            limit_total.map_or(v, |l| lua_min(v, l))
        });
    }

    /// `PercentStat` tag: value = `ceil(value × stat × percent/100 + base)`.
    // @spec CAP-03#4.2
    fn tag_percent_stat(&self, tag: &Tag, cfg: &QueryConfig<'_>, value: &mut Cow<'_, ModValue>) {
        let target: &ModDB<'_> = tag.str("actor").and_then(|a| cfg.actors.get(a)).unwrap_or(self);
        let base = Self::stat_base(target, tag, cfg);
        let percent = tag.num("percent").or_else(|| tag.str("percentVar").map(|v| self.get_multiplier(v, cfg)));
        let mut mult = base * percent.map_or(1.0, |p| p / 100.0);
        if tag.flag("floor") {
            mult = libm::floor(mult);
        }
        let mut limit_total = None;
        if tag.get("limit").is_some() || tag.get("limitVar").is_some() {
            let limit = tag.num("limit").unwrap_or_else(|| self.multiplier_opt(tag.str("limitVar"), cfg));
            if tag.flag("limitTotal") {
                limit_total = Some(limit);
            } else {
                mult = lua_min(mult, limit);
            }
        }
        let add = tag.num("base").unwrap_or(0.0);
        map_number(value, |v| {
            let v = libm::ceil(v * mult + add);
            limit_total.map_or(v, |l| lua_min(v, l))
        });
    }

    /// `StatThreshold` tag: pass when the stat is ≥ (`upper`: ≤) the threshold.
    // @spec CAP-03#4.2
    fn tag_stat_threshold(&self, tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
        let stat = Self::stat_base(self, tag, cfg);
        let mut threshold = tag.num("threshold").unwrap_or_else(|| tag.str("thresholdStat").map_or(0.0, |s| self.get_stat(s, cfg)));
        if tag.get("thresholdPercent").is_some() || tag.get("thresholdPercentVar").is_some() {
            let pct = tag.num("thresholdPercent").unwrap_or_else(|| self.multiplier_opt(tag.str("thresholdPercentVar"), cfg));
            threshold *= pct / 100.0;
        }
        let upper = tag.flag("upper");
        if (upper && stat > threshold) || (!upper && stat < threshold) {
            return None;
        }
        Some(())
    }

    /// `Condition` tag (`var`/`varList`, `neg`, `cfg.skillCond`, Varunastra markers).
    // @spec CAP-03#4.2
    fn tag_condition(&self, tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
        let neg = tag.flag("neg");
        let added = |var: &str| cfg.actors.all_one_h_added.and_then(|m| with_prefixed("Added", var, |k| m.get(k).copied()));
        let holds = |var: &str| self.get_condition(var, cfg) || cfg.skill_cond.is_some_and(|c| c.get(var).copied().unwrap_or(false));
        let mut matched = false;
        if tag.get("varList").is_some() {
            for var in str_items(tag, "varList") {
                match added(var) {
                    Some(a) if neg => {
                        if !a {
                            return None;
                        }
                    }
                    _ => {
                        if holds(var) {
                            matched = true;
                            break;
                        }
                    }
                }
            }
        } else {
            let var = tag.str("var");
            match var.and_then(added) {
                Some(a) if neg => {
                    if !a {
                        return None;
                    }
                }
                _ => matched = var.is_some_and(holds),
            }
        }
        negate_check(tag, matched)
    }

    /// `ActorCondition` tag: a condition on another actor, or `cfg.actor == actor`.
    // @spec CAP-03#4.2
    fn tag_actor_condition(&self, tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
        let actor = tag.str("actor");
        let target: Option<&ModDB<'_>> = match actor {
            Some(a) => cfg.actors.get(a),
            None => Some(self),
        };
        let has_var = tag.get("var").is_some() || tag.get("varList").is_some();
        let matched = match target {
            Some(t) if has_var => {
                if tag.get("varList").is_some() {
                    str_items(tag, "varList").any(|v| t.get_condition(v, cfg))
                } else {
                    tag.str("var").is_some_and(|v| t.get_condition(v, cfg))
                }
            }
            _ => actor.is_some() && actor == cfg.actor,
        };
        negate_check(tag, matched)
    }
}

// -------------------------------------------------------------------- free helpers

/// `band(flags, mod.flags) == mod.flags and MatchKeywordFlags(keywordFlags, mod.keywordFlags)`.
// @spec CAP-03#4.1, CAP-03#5
fn base_match(m: &Mod, cfg: &QueryConfig<'_>) -> bool {
    cfg.flags.contains(m.flags) && KeywordFlags::matches(cfg.keyword_flags, m.keyword_flags)
}

/// Lua `s:match("[^:]+")`: the first run of non-colon characters.
// @spec CAP-03#4.3
fn first_segment(s: &str) -> Option<&str> {
    let s = s.trim_start_matches(':');
    let seg = s.split(':').next().unwrap_or("");
    (!seg.is_empty()).then_some(seg)
}

/// PoB source-string prefix of a source kind (`Source::label` before `:`).
// @spec CAP-03#4.3
fn kind_prefix(k: SourceKind) -> Option<&'static str> {
    Some(match k {
        SourceKind::Base => "Base",
        SourceKind::Tree => "Tree",
        SourceKind::Item => "Item",
        SourceKind::Rune => "Rune",
        SourceKind::Jewel => "Jewel",
        SourceKind::Gem => "Skill",
        SourceKind::Config => "Config",
        SourceKind::Buff => "Buff",
        SourceKind::Derived => "Derived",
        SourceKind::None | SourceKind::Text => return None,
    })
}

/// The mod's whole PoB source string when known without a table lookup (`mod.source` text).
/// An env-assigned `SourceId` overrides the parser's label, as PoB's `modLib.setSource` does.
// @spec CAP-03#4.3
fn source_text(m: &Mod) -> Option<&str> {
    match m.source.kind() {
        SourceKind::None | SourceKind::Text => m.source_label.as_deref(),
        _ => None,
    }
}

/// The part of the mod's source before `:`.
// @spec CAP-03#4.3
pub fn source_prefix(m: &Mod) -> Option<&str> {
    kind_prefix(m.source.kind()).or_else(|| source_text(m).and_then(first_segment))
}

/// `cfg.source` filter; a mod without a source never matches a set filter.
// @spec CAP-03#4.3
fn source_ok(m: &Mod, cfg: &QueryConfig<'_>, mode: SourceMode) -> bool {
    let Some(want) = cfg.source else { return true };
    match mode {
        SourceMode::Ignore => true,
        SourceMode::Prefix => source_prefix(m) == Some(want),
        SourceMode::Sum => source_prefix(m) == Some(want) || source_text(m) == Some(want),
    }
}

/// Run `f` on `prefix ++ var` built in a stack buffer (PoB's cached `"Condition:"..var` names).
// @spec CAP-03#4.2
fn with_prefixed<R>(prefix: &str, var: &str, f: impl FnOnce(&str) -> R) -> R {
    let mut buf = [0u8; 128];
    let n = prefix.len() + var.len();
    if n <= buf.len() {
        buf[..prefix.len()].copy_from_slice(prefix.as_bytes());
        buf[prefix.len()..n].copy_from_slice(var.as_bytes());
        match std::str::from_utf8(&buf[..n]) {
            Ok(s) => f(s),
            Err(_) => f(&format!("{prefix}{var}")),
        }
    } else {
        f(&format!("{prefix}{var}"))
    }
}

/// Array-then-hash items of a table parameter (Lua `pairs` over a list).
// @spec CAP-03#4.2
fn list_items<'t>(tag: &'t Tag, key: &str) -> impl Iterator<Item = &'t Lit> + 't {
    let t = match tag.get(key) {
        Some(Lit::Table(t)) => Some(t),
        _ => None,
    };
    t.into_iter().flat_map(|t| t.seq.iter().chain(t.map.values()))
}

/// String items of a list parameter.
// @spec CAP-03#4.2
fn str_items<'t>(tag: &'t Tag, key: &str) -> impl Iterator<Item = &'t str> + 't {
    list_items(tag, key).filter_map(Lit::as_str)
}

/// Apply `neg` and fail the mod when the predicate does not hold.
// @spec CAP-03#4.2
fn negate_check(tag: &Tag, matched: bool) -> Option<()> {
    (matched != tag.flag("neg")).then_some(())
}

/// LuaJIT `math.min(a, b)`.
// @spec CAP-03#4.2
fn lua_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// LuaJIT `math.max(a, b)`.
// @spec CAP-03#4.2
fn lua_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// Scale a numeric value in place: a plain number, a wrapper's `value.mod.value`, or a table's
/// `value.value` (EvalMod's table branch). Other values are left unchanged.
// @spec CAP-03#4.2
fn map_number(value: &mut Cow<'_, ModValue>, f: impl Fn(f64) -> f64) {
    match value.as_ref() {
        ModValue::Number(n) => {
            let n = f(*n);
            *value = Cow::Owned(ModValue::Number(n));
        }
        ModValue::List(ListPayload::Wrapped { inner, .. }) => {
            if let ModValue::Number(n) = inner.value {
                if let ModValue::List(ListPayload::Wrapped { inner, .. }) = value.to_mut() {
                    inner.value = ModValue::Number(f(n));
                }
            }
        }
        ModValue::List(ListPayload::Custom(t)) => {
            if let Some(n) = t.get("value").and_then(Lit::as_f64) {
                if let ModValue::List(ListPayload::Custom(t)) = value.to_mut() {
                    t.set("value", Lit::Num(f(n)));
                }
            }
        }
        _ => {}
    }
}

/// `DistanceRamp` tag: piecewise-linear factor over `ramp = {{dist, factor}, …}` at
/// `cfg.skillDist`; fails without a distance.
// @spec CAP-03#4.2
fn tag_distance_ramp(tag: &Tag, cfg: &QueryConfig<'_>, value: &mut Cow<'_, ModValue>) -> Option<()> {
    let dist = cfg.skill_dist?;
    let ramp = match tag.get("ramp") {
        Some(Lit::Table(t)) => &t.seq,
        _ => return Some(()),
    };
    let point = |i: usize| -> Option<(f64, f64)> {
        let p = ramp.get(i)?.as_table()?;
        Some((p.at(1)?.as_f64()?, p.at(2)?.as_f64()?))
    };
    let (Some(first), Some(last)) = (point(0), ramp.len().checked_sub(1).and_then(point)) else { return Some(()) };
    let factor = if dist <= first.0 {
        Some(first.1)
    } else if dist >= last.0 {
        Some(last.1)
    } else {
        (0..ramp.len()).find_map(|i| {
            let (d0, v0) = point(i)?;
            let (d1, v1) = point(i + 1)?;
            (dist <= d1).then(|| v0 + (v1 - v0) * (dist - d0) / (d1 - d0))
        })
    };
    if let Some(k) = factor {
        map_number(value, |v| v * k);
    }
    Some(())
}

/// `calcLib.gemIsType(gem, type)` (without transfigured matching).
// @spec CAP-03#4.2
fn gem_is_type(gem: &GemInfo<'_>, ty: &str) -> bool {
    let has = |t: &str| gem.tags.iter().any(|x| x.eq_ignore_ascii_case(t));
    let name = gem.name.to_ascii_lowercase();
    let active = matches!(ty, "active skill" | "grants_active_skill" | "skill");
    ty == "all"
        || (ty == "corrupted" && gem.corrupted)
        || (ty == "elemental" && (has("fire") || has("cold") || has("lightning")))
        || (ty == "aoe" && has("area"))
        || (ty == "trap or mine" && (has("trap") || has("mine")))
        || (active && has("grants_active_skill") && !has("support"))
        || (ty == "non-vaal" && !has("vaal"))
        || ty == name
        || ty == name.strip_prefix("vaal ").unwrap_or(&name)
        || (!active && has(ty))
}

/// `SocketedIn` tag: slot / gem keyword / socket colour / socket count predicates.
// @spec CAP-03#4.2
fn tag_socketed_in(tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
    let slot_name = tag.str("slotName");
    let keyword = tag.str("keyword");
    let color = tag.str("socketColor");
    let has_slot_type = tag.get("slotType").is_some();
    if slot_name.is_none() && keyword.is_none() && color.is_none() && !has_slot_type {
        return None;
    }
    let mut checks: [Option<bool>; 3] = [None; 3];
    if has_slot_type {
        checks[0] = Some(true);
    } else if let Some(s) = slot_name {
        checks[0] = Some(Some(s) == cfg.slot_name);
    }
    let sockets = tag.get("sockets");
    let sockets_all = sockets.and_then(Lit::as_str) == Some("all");
    if let Some(k) = keyword {
        checks[1] = Some(cfg.skill_gem.is_some_and(|g| gem_is_type(g, k)));
    } else if color.is_some() && !sockets_all {
        checks[1] = Some(color == cfg.socket_color);
    }
    if let Some(s) = sockets {
        let count = match color {
            Some("R") => cfg.strength_gems,
            Some("G") => cfg.dexterity_gems,
            Some("B") => cfg.intelligence_gems,
            _ => None,
        }
        .unwrap_or(0.0);
        checks[2] = Some(match s {
            Lit::Str(a) if a == "all" => {
                let total = cfg.intelligence_gems.unwrap_or(0.0) + cfg.dexterity_gems.unwrap_or(0.0) + cfg.strength_gems.unwrap_or(0.0);
                total == count && total > 0.0
            }
            Lit::Table(t) if cfg.socket_num.is_some() => t.seq.iter().any(|x| x.as_f64() == cfg.socket_num),
            Lit::Num(n) => count < *n,
            _ => return None,
        });
    }
    let neg = tag.flag("neg");
    if checks.iter().flatten().any(|&v| v == neg) {
        return None;
    }
    Some(())
}

/// ASCII case-insensitive substring test (Lua `lower():find(x, 1, true)`).
// @spec CAP-03#4.2
fn contains_ci(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    n.is_empty() || h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// `SkillName` tag: exact / partial (case-insensitive) or transfigured-aware game-id match.
// @spec CAP-03#4.2
fn tag_skill_name(tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
    let summon = tag.flag("summonSkill");
    let matched = if tag.flag("includeTransfigured") {
        let gid = |name: &str| -> Option<&str> { cfg.gem_game_ids?.get(&name.to_ascii_lowercase()).map(String::as_str) };
        let own = if summon { cfg.summon_skill_name } else { cfg.skill_name };
        let match_id = own.and_then(gid).unwrap_or("");
        if tag.get("skillNameList").is_some() {
            str_items(tag, "skillNameList").any(|n| gid(n) == Some(match_id))
        } else {
            tag.str("skillName").is_some_and(|n| gid(n) == Some(match_id))
        }
    } else {
        let name = if summon { cfg.summon_skill_name } else { cfg.skill_name }.unwrap_or("");
        let partial = tag.flag("partialMatch");
        let hit = |x: &str| (partial && contains_ci(name, x)) || x.eq_ignore_ascii_case(name);
        if tag.get("skillNameList").is_some() {
            str_items(tag, "skillNameList").any(hit)
        } else {
            tag.str("skillName").is_some_and(hit)
        }
    };
    negate_check(tag, matched)
}

/// PoB `itemSlot:lower():gsub("(%l)(%w*)", upperFirst)` + trim: title-case each word.
// @spec CAP-03#4.2
fn title_slot(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut prev_alnum = false;
    for c in lower.chars() {
        if !prev_alnum && c.is_ascii_lowercase() {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
        prev_alnum = c.is_ascii_alphanumeric();
    }
    out.trim().to_string()
}

/// `Item:FindModifierSubstring(substring)`: an active line contains `substring` but not
/// `substring .. " modifier"`; `explicit ` restricts the search to explicit lines.
/// PoB's tag-special tables (`data.itemTagSpecial*`) are applied by CAP-05 item setup.
// @spec CAP-03#4.2
fn find_modifier_substring(item: &ItemInfo<'_>, substring: &str) -> bool {
    let explicit = substring.contains("explicit ");
    let sub = substring.replace("explicit ", "");
    let with_mod = format!("{sub} modifier");
    let check = |l: &&str| contains_ci(l, &sub) && !contains_ci(l, &with_mod);
    item.explicit_lines.iter().any(check) || (!explicit && item.other_lines.iter().any(check))
}

/// `ItemCondition` tag: rarity / corruption / modifier-substring predicates on equipped items.
// @spec CAP-03#4.2
fn tag_item_condition(tag: &Tag, cfg: &QueryConfig<'_>) -> Option<()> {
    let slot = title_slot(tag.str("itemSlot").unwrap_or(""));
    let all_slots = tag.flag("allSlots");
    let kalandra = |i: &ItemInfo<'_>| i.name.contains("Kalandra's Touch");
    let mut items: Vec<(String, &ItemInfo<'_>)> = Vec::new();
    if all_slots {
        for it in cfg.actors.items.unwrap_or(&[]) {
            items.push((it.slot.to_string(), it));
        }
    } else if let Some(list) = cfg.actors.items {
        let find = |s: &str| list.iter().find(|i| i.slot == s);
        if tag.flag("bothSlots") {
            let (n1, n2) = (format!("{slot} 1"), format!("{slot} 2"));
            let (mut s1, mut s2) = (find(&n1), find(&n2));
            if s1.is_some_and(kalandra) {
                s1 = s2;
            }
            if s2.is_some_and(kalandra) {
                s2 = s1;
            }
            if let (Some(a), Some(b)) = (s1, s2) {
                items.push((n1, a));
                items.push((n2, b));
            }
        } else {
            let mut item = find(&slot).or(cfg.item);
            if item.is_some_and(kalandra) {
                let swapped = match slot.as_bytes().last() {
                    Some(b'1') => format!("{}2", &slot[..slot.len() - 1]),
                    Some(b'2') => format!("{}1", &slot[..slot.len() - 1]),
                    _ => slot.clone(),
                };
                item = find(&swapped);
            }
            if let Some(it) = item.or(cfg.item) {
                items.push((slot.clone(), it));
            }
        }
    }
    let neg = tag.flag("neg");
    let mut matches: Vec<bool> = Vec::new();
    if let Some(search) = tag.str("searchCond") {
        let search = search.to_ascii_lowercase();
        let exclude_self = tag.flag("excludeSelf");
        for (s, it) in &items {
            if ((!all_slots || it.item_type != "Jewel") && *s != slot) || !exclude_self {
                matches.push(find_modifier_substring(it, &search));
            }
        }
    }
    if let Some(r) = tag.str("rarityCond") {
        matches.extend(items.iter().map(|(_, it)| it.rarity == r));
    }
    if tag.flag("corruptedCond") {
        matches.extend(items.iter().map(|(_, it)| it.corrupted));
    }
    let ok = !matches.contains(&neg);
    if !ok || (items.is_empty() && !neg) {
        return None;
    }
    Some(())
}

/// `modLib.setSource`: re-source a mod and a wrapper's inner mod.
// @spec CAP-03#4.3, CAP-03#5
fn set_source(m: &mut Mod, s: SourceId) {
    m.source = s;
    if let ModValue::List(ListPayload::Wrapped { inner, .. }) = &mut m.value {
        inner.source = s;
    }
}

/// `ScaleAddMod`'s numeric rule: floor to `highPrecisionMods` precision (or the default for
/// non-integers), else `roundSymmetric` when rounding to nearest, else truncate `round(v·s, 2)`.
// @spec CAP-03#5
fn scale_number(name: &str, kind: &ModKind, v: f64, scale: f64, round_to_nearest: bool, hp: &HighPrecisionMods) -> f64 {
    let precision = hp.get(name, kind).or_else(|| (libm::floor(v) != v).then_some(hp.default_precision));
    if let Some(p) = precision {
        round::floor_to(v * scale, p)
    } else if round_to_nearest {
        round::round_symmetric(v * scale)
    } else {
        round::trunc(round::round(v * scale, 2))
    }
}

/// `ModStore:ScaleAddMod` without the insert: an unscalable mod is returned unchanged.
// @spec CAP-03#5
fn scale_mod(m: &Mod, scale: f64, round_to_nearest: bool, hp: &HighPrecisionMods) -> Mod {
    let mut out = m.clone();
    if m.tags.iter().any(|t| t.flag("unscalable")) {
        return out;
    }
    match &mut out.value {
        ModValue::Number(v) => *v = scale_number(&m.name, &m.kind, *v, scale, round_to_nearest, hp),
        ModValue::List(ListPayload::Wrapped { inner, .. }) => {
            if let ModValue::Number(v) = inner.value {
                inner.value = ModValue::Number(scale_number(&inner.name, &inner.kind, v, scale, round_to_nearest, hp));
            }
        }
        ModValue::List(ListPayload::Custom(t)) => {
            if let Some(Lit::Table(sub)) = t.map.get_mut("mod") {
                let name = sub.get("name").and_then(Lit::as_str).unwrap_or("").to_string();
                let kind = ModKind::parse(sub.get("type").and_then(Lit::as_str).unwrap_or(""));
                if let Some(v) = sub.get("value").and_then(Lit::as_f64) {
                    sub.set("value", Lit::Num(scale_number(&name, &kind, v, scale, round_to_nearest, hp)));
                }
            } else if let Some(key) = t.get("keyOfScaledMod").and_then(Lit::as_str).map(str::to_string) {
                if let Some(v) = t.get(&key).and_then(Lit::as_f64) {
                    let scaled = if t.get("key").and_then(Lit::as_str) == Some("level") {
                        libm::floor(v * scale)
                    } else {
                        round::round(v * scale, 2)
                    };
                    t.set(&key, Lit::Num(scaled));
                }
            }
        }
        _ => {}
    }
    out
}

// -------------------------------------------------------------------- read trace (CAP-09 §6.2)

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

#[cfg(test)]
mod trace_tests {
    use super::*;

    /// Deterministic xorshift for the soundness sweep.
    // @spec CAP-09#6.2
    fn next(s: &mut u64) -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    }

    // @spec CAP-09#6.2
    #[test]
    fn cow_clone_is_isolated() {
        let mut a = ModDB::new();
        a.add_mod(Mod::num("Life", ModKind::Base, 10.0));
        a.add_mod(Mod::num("Mana", ModKind::Base, 5.0));
        let mut b = a.clone();
        b.add_mod(Mod::num("Life", ModKind::Base, 7.0));
        b.replace_mod(Mod::num("Mana", ModKind::Base, 9.0));
        let q = QueryConfig::new();
        assert_eq!(a.sum(ModKind::Base, &q, &["Life"]), 10.0);
        assert_eq!(a.sum(ModKind::Base, &q, &["Mana"]), 5.0);
        assert_eq!(b.sum(ModKind::Base, &q, &["Life"]), 17.0);
        assert_eq!(b.sum(ModKind::Base, &q, &["Mana"]), 9.0);
        assert_eq!((a.len(), b.len()), (2, 3));
    }

    // @spec CAP-09#6.2
    #[test]
    fn replace_bucket_rebuilds_one_stat() {
        let mut a = ModDB::new();
        a.add_list([Mod::num("Life", ModKind::Base, 1.0), Mod::num("Life", ModKind::Inc, 2.0), Mod::num("Mana", ModKind::Base, 3.0)]);
        let base = a.clone();
        let mut bucket = a.bucket_slice("Life").to_vec();
        bucket.insert(1, Mod::num("Life", ModKind::Base, 4.0));
        a.replace_bucket("Life", bucket);
        let mut fresh = ModDB::new();
        fresh.add_list([Mod::num("Life", ModKind::Base, 1.0), Mod::num("Life", ModKind::Base, 4.0), Mod::num("Life", ModKind::Inc, 2.0), Mod::num("Mana", ModKind::Base, 3.0)]);
        assert_eq!(a.mods("Life"), fresh.mods("Life"));
        assert_eq!(a.len(), 4);
        assert_eq!(base.len(), 3);
        assert_eq!(base.mods("Life").len(), 2);
        a.replace_bucket("Mana", Vec::new());
        assert_eq!((a.len(), a.mods("Mana").len()), (3, 0));
        assert!(a.names().all(|n| n != "Mana"));
    }

    // @spec CAP-09#6.2
    #[test]
    fn trace_records_kinds_flags_and_raw_reads() {
        let mut db = ModDB::new();
        db.set_traced(true);
        db.add_mod(Mod::num("Damage", ModKind::Inc, 10.0));
        let ((), t) = ReadTrace::scope(|| {
            let q = QueryConfig::new().with_flags(ModFlags::ATTACK | ModFlags::HIT).with_keywords(KeywordFlags::FIRE);
            db.sum(ModKind::Inc, &q, &["Damage"]);
            db.more(&QueryConfig::new(), &["Damage"]);
            let _ = db.mods("Raw");
        });
        let e = t.stats["Damage"];
        assert_eq!(e.kinds_mask, kind_bit(&ModKind::Inc) | kind_bit(&ModKind::More));
        assert_eq!(e.flags_union, (ModFlags::ATTACK | ModFlags::HIT).0);
        assert_eq!(e.kw_union, KeywordFlags::FIRE.0);
        assert!(!e.any_flags && !t.queried_all);
        assert!(t.stats["Raw"].any_flags && t.stats["Raw"].kinds_mask == ALL_KINDS);
        // queried-kind / flag subset mods can affect; others cannot
        assert!(t.mod_can_affect(&Mod::num("Damage", ModKind::Inc, 1.0).with_flags(ModFlags::ATTACK)));
        assert!(!t.mod_can_affect(&Mod::num("Damage", ModKind::Inc, 1.0).with_flags(ModFlags::SPELL)));
        assert!(!t.mod_can_affect(&Mod::num("Damage", ModKind::Base, 1.0)));
        assert!(!t.mod_can_affect(&Mod::num("Life", ModKind::Base, 1.0)));
        let ((), all) = ReadTrace::scope(|| {
            let _ = db.len();
        });
        assert!(all.queried_all && all.mod_can_affect(&Mod::num("Anything", ModKind::Base, 1.0)));
        // nested scopes: the outer trace is a superset; recording stops after the scope
        let ((_, inner), outer) = ReadTrace::scope(|| ReadTrace::scope(|| db.flag(&QueryConfig::new(), &["F"])));
        assert!(inner.stats.contains_key("F") && outer.stats.contains_key("F"));
        assert!(!ReadTrace::is_recording());
    }

    /// Zero false negatives: whenever a recorded query matches a mod (kind + `base_match`),
    /// `mod_can_affect` is `true` — over random flags, keyword flags (any / MATCH_ALL) and kinds.
    // @spec CAP-09#6.2
    #[test]
    fn mod_can_affect_has_no_false_negatives() {
        let kinds = [ModKind::Base, ModKind::Inc, ModKind::More, ModKind::Override, ModKind::Flag, ModKind::List, ModKind::Max];
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut skipped = 0usize;
        for _ in 0..400 {
            let mut empty = ModDB::new();
            empty.set_traced(true);
            let mut queries = Vec::new();
            let ((), trace) = ReadTrace::scope(|| {
                for _ in 0..(1 + next(&mut seed) % 4) {
                    let flags = ModFlags(next(&mut seed) & 0x3F);
                    let kw = KeywordFlags(next(&mut seed) & 0x3F);
                    let k = kinds[(next(&mut seed) % kinds.len() as u64) as usize].clone();
                    let q = QueryConfig::new().with_flags(flags).with_keywords(kw);
                    match k {
                        ModKind::More => {
                            empty.more(&q, &["S"]);
                        }
                        ModKind::Flag => {
                            empty.flag(&q, &["S"]);
                        }
                        ModKind::Override => {
                            empty.override_val(&q, &["S"]);
                        }
                        ModKind::List => {
                            empty.list(&q, &["S"]);
                        }
                        ModKind::Max => {
                            empty.max_val(&q, &["S"]);
                        }
                        ref other => {
                            empty.sum(other.clone(), &q, &["S"]);
                        }
                    }
                    queries.push((k, flags, kw));
                }
            });
            for _ in 0..50 {
                let mut m = Mod::num("S", kinds[(next(&mut seed) % kinds.len() as u64) as usize].clone(), 1.0);
                m.flags = ModFlags(next(&mut seed) & next(&mut seed) & 0x3F);
                let mut kw = next(&mut seed) & next(&mut seed) & 0x3F;
                if next(&mut seed) % 3 == 0 {
                    kw |= KeywordFlags::MATCH_ALL.0;
                }
                m.keyword_flags = KeywordFlags(kw);
                let cfg_match = |(k, f, w): &(ModKind, ModFlags, KeywordFlags)| *k == m.kind && base_match(&m, &QueryConfig::new().with_flags(*f).with_keywords(*w));
                let matched = queries.iter().any(cfg_match);
                let can = trace.mod_can_affect(&m);
                assert!(!matched || can, "false negative: {m:?} vs {queries:?}");
                skipped += usize::from(!can);
            }
        }
        assert!(skipped > 0, "the sweep must exercise the inert branch");
    }

    /// Only traced layers are recorded: whole-layer and raw reads of an untraced scratch DB or of
    /// an untraced child never set `queried_all`, while a query through a child whose parent is
    /// traced records the stat; `Clone` keeps the mark.
    // @spec CAP-09#6.2
    #[test]
    fn only_traced_layers_are_recorded() {
        let mut parent = ModDB::new();
        parent.set_traced(true);
        parent.add_mod(Mod::num("Damage", ModKind::Inc, 10.0));
        assert!(parent.is_traced() && !ModDB::new().is_traced() && !ModDB::with_parent(&parent).is_traced());
        let ((), t) = ReadTrace::scope(|| {
            let mut scratch = ModDB::new();
            scratch.add_mod(Mod::num("Life", ModKind::Base, 1.0));
            assert_eq!(scratch.names().count(), 1);
            assert_eq!((scratch.len(), scratch.is_empty()), (1, false));
            let _ = scratch.mods("Life");
            scratch.replace_mod(Mod::num("Life", ModKind::Base, 2.0));
            scratch.sum(ModKind::Base, &QueryConfig::new(), &["Life"]);
            let mut child = ModDB::with_parent(&parent);
            child.add_mod(Mod::num("Mana", ModKind::Base, 3.0));
            assert_eq!(child.names().count(), 1);
            let _ = (child.len(), child.mods("Mana"));
            assert_eq!(child.sum(ModKind::Inc, &QueryConfig::new(), &["Damage"]), 10.0);
        });
        assert!(!t.queried_all, "untraced whole-layer reads must not set queried_all");
        assert!(t.stats.contains_key("Damage"), "a query through a traced parent records");
        assert!(!t.stats.contains_key("Life") && !t.stats.contains_key("Mana"));
        let copy = parent.clone();
        let ((), t) = ReadTrace::scope(|| {
            let _ = copy.names().count();
        });
        assert!(copy.is_traced() && t.queried_all);
    }

    /// An inert mod (by the trace) leaves every recorded query bit-identical.
    // @spec CAP-09#6.2
    #[test]
    fn inert_mod_leaves_queries_identical() {
        let mut db = ModDB::new();
        db.set_traced(true);
        db.add_list([Mod::num("Damage", ModKind::Inc, 10.0).with_flags(ModFlags::SPELL), Mod::num("Damage", ModKind::More, 20.0)]);
        let run = |db: &ModDB<'_>| {
            let q = QueryConfig::new().with_flags(ModFlags::SPELL | ModFlags::HIT);
            (db.sum(ModKind::Inc, &q, &["Damage"]), db.more(&q, &["Damage"]))
        };
        let (base, trace) = ReadTrace::scope(|| run(&db));
        let inert = Mod::num("Damage", ModKind::Inc, 50.0).with_flags(ModFlags::ATTACK);
        assert!(!trace.mod_can_affect(&inert));
        let mut edited = db.clone();
        edited.add_mod(inert);
        assert_eq!(run(&edited), base);
        let live = Mod::num("Damage", ModKind::Inc, 50.0).with_flags(ModFlags::HIT);
        assert!(trace.mod_can_affect(&live));
    }
}
