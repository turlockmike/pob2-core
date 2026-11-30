//! ModDB insertion, bucket replacement, scaled insertion (`ScaleAddMod`) and actor state setters.

use crate::lit::Lit;
use crate::model::{ListPayload, Mod, ModKind, ModValue, SourceId};
use crate::round;

use super::stat_id::fx_hash_str;
use super::{HighPrecisionMods, ModDB};

impl<'p> ModDB<'p> {
    /// Replace this layer's whole bucket for `name` (insertion order = `mods` order); an empty
    /// `mods` removes the bucket. Other buckets stay shared with any CoW clone.
    // @spec CAP-09#6.2
    pub fn replace_bucket(&mut self, name: &str, mods: Vec<Mod>) {
        debug_assert!(mods.iter().all(|m| m.name == name), "replace_bucket: mod name differs from bucket");
        let h = fx_hash_str(name);
        let new_len = mods.len();
        let old = self.mods.replace(&mut self.present, name, h, mods);
        self.count = self.count - old + new_len;
    }

    /// Replace one stat bucket while deferring bloom-filter rebuild on removal; call
    /// [`Self::rebuild_bloom`] once after a batch when any call returned `true`.
    // @spec CAP-09#6.2
    pub fn replace_bucket_defer_bloom(&mut self, name: &str, mods: Vec<Mod>) -> bool {
        debug_assert!(mods.iter().all(|m| m.name == name), "replace_bucket: mod name differs from bucket");
        let h = fx_hash_str(name);
        let new_len = mods.len();
        let (old, removed) = self.mods.replace_inner(&mut self.present, name, h, mods, true);
        self.count = self.count - old + new_len;
        removed
    }

    /// Recompute the presence bloom filter after a batch of [`Self::replace_bucket_defer_bloom`].
    // @spec CAP-09#6.2
    pub fn rebuild_bloom(&mut self) {
        self.present = self.mods.rebuild_bloom();
    }

    /// `AddMod`.
    // @spec CAP-03#5
    pub fn add_mod(&mut self, m: Mod) {
        #[cfg(feature = "profile-counters")]
        super::profile::CNT_ADD_MOD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let h = fx_hash_str(&m.name);
        self.mods.add(&mut self.present, h, m);
        self.count += 1;
    }

    /// `ReplaceMod`: overwrite this layer's first mod with the same name, type, flags, keyword
    /// flags and source (`ModDB:ReplaceModInternal`), else add it. Parent layers are borrowed
    /// and never written, so a mod matching only in a parent is added to this layer.
    // @spec CAP-03#5
    pub fn replace_mod(&mut self, m: Mod) {
        self.trace_own_raw(&m.name);
        let h = fx_hash_str(&m.name);
        if !self.mods.replace_mod(&mut self.present, h, m) {
            #[cfg(feature = "profile-counters")]
            super::profile::CNT_ADD_MOD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.count += 1;
        }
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
        self.conditions.set(var, v);
    }

    /// Set a multiplier (`modDB.multipliers[var] = v`).
    // @spec CAP-03#4.2
    pub fn set_multiplier(&mut self, var: &str, v: f64) {
        self.multipliers.set(var, v);
    }

    /// Set an actor output stat.
    // @spec CAP-03#4.2
    pub fn set_stat(&mut self, stat: &str, v: f64) {
        self.stats.set(stat, v);
    }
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
