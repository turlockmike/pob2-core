//! `ModStore:EvalMod` tag dispatch, store-dependent tag scalers/predicates (`Multiplier`,
//! `MultiplierThreshold`, `PerStat`, `PercentStat`, `StatThreshold`, `Condition`,
//! `ActorCondition`), `globalLimit` accounting, and shared tag helpers.

use std::borrow::Cow;

use crate::flags::{KeywordFlags, ModFlags};
use crate::lit::Lit;
use crate::model::{ListPayload, Mod, ModValue, Tag, TagKind};

use super::query::{with_prefixed, GlobalLimits};
use super::tags::{tag_distance_ramp, tag_item_condition, tag_skill_name, tag_socketed_in};
use super::{ModDB, QueryConfig};

impl<'p> ModDB<'p> {
    /// `EvalMod(mod, cfg)`: the mod's value after every tag, or `None` when a predicate fails.
    // @spec CAP-03#4.2
    pub fn eval_mod(&self, m: &Mod, cfg: &QueryConfig<'_>) -> Option<ModValue> {
        self.eval_inner(m, cfg, None).map(Cow::into_owned)
    }

    /// `ModStore:EvalMod(mod, cfg, globalLimits)` with `self` as the evaluating store.
    // @spec CAP-03#4.2
    pub(super) fn eval_inner<'m>(&self, m: &'m Mod, cfg: &QueryConfig<'_>, limits: Option<&mut GlobalLimits<'m>>) -> Option<Cow<'m, ModValue>> {
        let mut value: Cow<'m, ModValue> = Cow::Borrowed(&m.value);
        let check_limits = limits.is_some();
        let mut has_global_limit = false;
        for tag in &m.tags {
            if check_limits && tag.params.len() >= 2 && tag.get("globalLimit").is_some() {
                has_global_limit = true;
            }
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
        if has_global_limit {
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
        (matched != neg).then_some(())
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

/// Array-then-hash items of a table parameter (Lua `pairs` over a list).
// @spec CAP-03#4.2
pub(super) fn list_items<'t>(tag: &'t Tag, key: &str) -> impl Iterator<Item = &'t Lit> + 't {
    let t = match tag.get(key) {
        Some(Lit::Table(t)) => Some(t),
        _ => None,
    };
    t.into_iter().flat_map(|t| t.seq.iter().chain(t.map.values()))
}

/// String items of a list parameter.
// @spec CAP-03#4.2
pub(super) fn str_items<'t>(tag: &'t Tag, key: &str) -> impl Iterator<Item = &'t str> + 't {
    list_items(tag, key).filter_map(Lit::as_str)
}

/// Apply `neg` and fail the mod when the predicate does not hold.
// @spec CAP-03#4.2
pub(super) fn negate_check(tag: &Tag, matched: bool) -> Option<()> {
    (matched != tag.flag("neg")).then_some(())
}

/// LuaJIT `math.min(a, b)`.
// @spec CAP-03#4.2
pub(super) fn lua_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// LuaJIT `math.max(a, b)`.
// @spec CAP-03#4.2
pub(super) fn lua_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// Scale a numeric value in place: a plain number, a wrapper's `value.mod.value`, or a table's
/// `value.value` (EvalMod's table branch). Other values are left unchanged.
// @spec CAP-03#4.2
pub(super) fn map_number(value: &mut Cow<'_, ModValue>, f: impl Fn(f64) -> f64) {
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
