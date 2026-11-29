//! ModDB query engine (`Sum`, `More`, `Flag`, `Override`, `List`, `Tabulate`, `Max`, `HasMod`,
//! `calcLib.mod`/`val`), actor state lookups (`GetCondition`, `GetMultiplier`, `GetStat`), and
//! flag/source filtering helpers.

use std::borrow::Cow;

use crate::flags::KeywordFlags;
use crate::model::{Mod, ModKind, ModValue, SourceKind};
use crate::round;

use super::trace::{kind_bit, ALL_KINDS};
use super::{ModDB, QueryConfig, TabulateRow};

/// Per-layer `globalLimits` accumulator (`globalLimitKey` → running total).
pub(super) type GlobalLimits<'m> = Vec<(&'m str, f64)>;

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

impl<'p> ModDB<'p> {
    // ---------------------------------------------------------------- queries (CAP-03 §5)

    /// `Sum(kind, cfg, stats…)`: matching values (tags evaluated) over own layer and parents.
    // @spec CAP-03#5
    pub fn sum(&self, kind: ModKind, cfg: &QueryConfig<'_>, stats: &[&str]) -> f64 {
        #[cfg(feature = "profile-counters")]
        super::profile::CNT_SUM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        #[cfg(feature = "profile-counters")]
        super::profile::CNT_MORE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        #[cfg(feature = "profile-counters")]
        super::profile::CNT_FLAG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        #[cfg(feature = "profile-counters")]
        super::profile::CNT_OVERRIDE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        #[cfg(feature = "profile-counters")]
        super::profile::CNT_LIST.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        #[cfg(feature = "profile-counters")]
        super::profile::CNT_TABULATE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        #[cfg(feature = "profile-counters")]
        super::profile::CNT_HAS_MOD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
}

/// `band(flags, mod.flags) == mod.flags and MatchKeywordFlags(keywordFlags, mod.keywordFlags)`.
// @spec CAP-03#4.1, CAP-03#5
pub(super) fn base_match(m: &Mod, cfg: &QueryConfig<'_>) -> bool {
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
pub(super) fn with_prefixed<R>(prefix: &str, var: &str, f: impl FnOnce(&str) -> R) -> R {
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
