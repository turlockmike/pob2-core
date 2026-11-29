//! Support eligibility (`can_support`, `support_passes`), precedence (`add_best_support`), and gem property mods.

use std::collections::BTreeSet;

use pob2_mods::lit::Lit;
use pob2_mods::{ListPayload, Mod, ModDB, ModKind, ModValue, QueryConfig, Tag};

use crate::gem::{does_type_expression_match, gem_is_type, GemData, GrantedEffect, SkillCatalog};

/// Why a support cannot support an active skill (the failing step of CAP-06 §6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IneligibleReason {
    /// Step 1: the active effect has `cannotBeSupported`.
    CannotBeSupported,
    /// Step 2: `supportGemsOnly` support on an active skill without a gem.
    SupportGemsOnly,
    /// Step 3: item-granted support on an item-granted active skill.
    ItemSupportOnItemSkill,
    /// Step 5: `excludeSkillTypes` matches.
    ExcludedType,
    /// Step 6: trigger support on a non-player actor.
    TriggerOnNonPlayer,
    /// Step 7: `requireSkillTypes` does not match.
    RequiredTypeMissing,
}

impl IneligibleReason {
    /// Stable reason code (diagnostic `data.reason`).
    // @spec CAP-06#6.3, CAP-06#8
    pub fn code(self) -> &'static str {
        match self {
            IneligibleReason::CannotBeSupported => "cannot_be_supported",
            IneligibleReason::SupportGemsOnly => "support_gems_only",
            IneligibleReason::ItemSupportOnItemSkill => "item_support_on_item_skill",
            IneligibleReason::ExcludedType => "excluded_skill_type",
            IneligibleReason::TriggerOnNonPlayer => "trigger_on_non_player",
            IneligibleReason::RequiredTypeMissing => "required_skill_type_missing",
        }
    }

    /// Step number of §6.3 that rejected the pair.
    // @spec CAP-06#6.3
    pub fn step(self) -> u8 {
        match self {
            IneligibleReason::CannotBeSupported => 1,
            IneligibleReason::SupportGemsOnly => 2,
            IneligibleReason::ItemSupportOnItemSkill => 3,
            IneligibleReason::ExcludedType => 5,
            IneligibleReason::TriggerOnNonPlayer => 6,
            IneligibleReason::RequiredTypeMissing => 7,
        }
    }
}

/// What eligibility reads about an active skill.
#[derive(Debug, Clone, Copy)]
pub struct SupportTarget<'s> {
    pub effect: &'s GrantedEffect,
    /// The active effect has gem data.
    pub has_gem: bool,
    /// The active skill's source instance is item-granted.
    pub source_from_item: bool,
    /// Current skill types (after applied `addSkillTypes`).
    pub skill_types: &'s BTreeSet<u32>,
    pub minion_skill_types: Option<&'s BTreeSet<u32>>,
    /// `summonSkill` types and minion types when the skill is a minion's.
    pub summon: Option<(&'s BTreeSet<u32>, Option<&'s BTreeSet<u32>>)>,
    /// The owning actor is the player (`actor.enemy.player == actor`).
    pub actor_is_player: bool,
}

/// `calcLib.canGrantedEffectSupportActiveSkill` in its exact step order (§6.3).
// @spec CAP-06#6.3, CAP-06#6.3.1, CAP-06#6.3.2, CAP-06#6.3.3, CAP-06#6.3.4, CAP-06#6.3.5, CAP-06#6.3.6, CAP-06#6.3.7, CAP-06#5
pub fn can_support(cat: &SkillCatalog, support: &GrantedEffect, support_from_item: bool, t: &SupportTarget<'_>) -> Result<(), IneligibleReason> {
    if t.effect.cannot_be_supported {
        return Err(IneligibleReason::CannotBeSupported);
    }
    if support.support_gems_only && !t.has_gem {
        return Err(IneligibleReason::SupportGemsOnly);
    }
    if (support.from_item || support_from_item) && support.support && (t.effect.from_item || t.source_from_item) {
        return Err(IneligibleReason::ItemSupportOnItemSkill);
    }
    let (types, minion) = match t.summon {
        Some((st, sm)) => (st, sm),
        None => (t.skill_types, t.minion_skill_types),
    };
    let minion = if support.ignore_minion_types { None } else { minion };
    let ops = &cat.skill_types;
    if !support.exclude_skill_types.is_empty() && does_type_expression_match(&support.exclude_skill_types, types, None, ops) {
        return Err(IneligibleReason::ExcludedType);
    }
    if support.is_trigger && !t.actor_is_player {
        return Err(IneligibleReason::TriggerOnNonPlayer);
    }
    if support.require_skill_types.is_empty() || does_type_expression_match(&support.require_skill_types, types, minion, ops) {
        Ok(())
    } else {
        Err(IneligibleReason::RequiredTypeMissing)
    }
}

/// One support effect instance in a group's support list.
#[derive(Debug, Clone, PartialEq)]
pub struct SupportInstance {
    pub effect_id: String,
    pub gem_id: Option<String>,
    pub name: String,
    /// 1-based group and gem position of the source gem.
    pub group: usize,
    pub gem_index: usize,
    pub authored_level: u32,
    /// Effective level (after `GemProperty`, validated against the levels table).
    pub level: u32,
    pub quality: f64,
    /// Item-granted support (`ExtraSupport`).
    pub from_item: bool,
    pub superseded: bool,
    /// Level before the oracle's `validateGemLevel` clamp, when it clamped.
    pub level_clamped_from: Option<u32>,
}

/// `addBestSupport`: add `s` to `list` by CAP-06 §6.4 (same effect: higher level then quality
/// wins; shared `gemFamily`: the later replaces the earlier; `plusVersionOf`: the plus version
/// wins). Returns the instances that lost, marked `superseded`.
// @spec CAP-06#6.4
#[allow(clippy::needless_range_loop)]
pub fn add_best_support(cat: &SkillCatalog, list: &mut Vec<SupportInstance>, mut s: SupportInstance) -> Vec<SupportInstance> {
    let mut losers = Vec::new();
    let mut add = true;
    let new_eff = cat.effect(&s.effect_id);
    for i in 0..list.len() {
        let other_eff = cat.effect(&list[i].effect_id);
        if s.effect_id == list[i].effect_id {
            add = false;
            if s.level > list[i].level || (s.level == list[i].level && s.quality > list[i].quality) {
                let mut old = std::mem::replace(&mut list[i], s.clone());
                old.superseded = true;
                losers.push(old);
            } else {
                s.superseded = true;
                losers.push(s.clone());
            }
            break;
        }
        let (Some(ne), Some(oe)) = (new_eff, other_eff) else { continue };
        if !ne.gem_family.is_empty() && !oe.gem_family.is_empty() {
            if ne.gem_family.iter().any(|f| oe.gem_family.contains(f)) {
                add = false;
                let mut old = std::mem::replace(&mut list[i], s.clone());
                old.superseded = true;
                losers.push(old);
            }
        } else if ne.plus_version_of.as_deref() == Some(oe.id.as_str()) {
            add = false;
            let mut old = std::mem::replace(&mut list[i], s.clone());
            old.superseded = true;
            losers.push(old);
        } else if oe.plus_version_of.as_deref() == Some(ne.id.as_str()) {
            add = false;
            s.superseded = true;
            losers.push(s.clone());
        }
    }
    if add {
        list.push(s);
    }
    losers
}

/// Result of the eligibility passes of `createActiveSkill`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Eligibility {
    /// Final skill types (base ∪ applied `addSkillTypes`).
    pub skill_types: BTreeSet<u32>,
    /// Indices into the support list that apply (pass 2).
    pub applied: Vec<usize>,
    /// Indices that do not apply, with the failing step.
    pub rejected: Vec<(usize, IneligibleReason)>,
}

/// The support passes of `calcs.createActiveSkill`: pass 1 adds the types of compatible
/// supports, the repeat loop re-checks rejected ones (stopping at the first removed slot like
/// Lua's `ipairs`), pass 2 applies every support compatible with the final types.
// @spec CAP-06#6.3, CAP-06#6.4
pub fn support_passes(cat: &SkillCatalog, supports: &[(&GrantedEffect, bool)], base: &SupportTarget<'_>) -> Eligibility {
    let mut types = base.skill_types.clone();
    let check = |types: &BTreeSet<u32>, s: &GrantedEffect, from_item: bool| {
        let t = SupportTarget { skill_types: types, ..*base };
        can_support(cat, s, from_item, &t)
    };
    let mut rejected: Vec<Option<usize>> = Vec::new();
    for (i, (s, fi)) in supports.iter().enumerate() {
        if check(&types, s, *fi).is_ok() {
            types.extend(s.add_skill_types.iter().copied());
        } else {
            rejected.push(Some(i));
        }
    }
    loop {
        let mut added = false;
        let mut k = 0;
        while k < rejected.len() {
            // `ipairs` resumes past a slot it cleared itself but starts each pass at 1.
            let Some(i) = rejected[k] else { break };
            let (s, fi) = supports[i];
            if check(&types, s, fi).is_ok() {
                added = true;
                rejected[k] = None;
                types.extend(s.add_skill_types.iter().copied());
                k += 1;
                while k < rejected.len() && rejected[k].is_none() {
                    k += 1;
                }
                continue;
            }
            k += 1;
        }
        if !added {
            break;
        }
    }
    let mut out = Eligibility { skill_types: types, ..Default::default() };
    for (i, (s, fi)) in supports.iter().enumerate() {
        match check(&out.skill_types, s, *fi) {
            Ok(()) => out.applied.push(i),
            Err(r) => out.rejected.push((i, r)),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Gem properties
// ---------------------------------------------------------------------------

/// One `GemProperty` / `SupportedGemProperty` LIST value.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GemProperty {
    pub keywords: Vec<String>,
    /// `level` or `quality`.
    pub key: String,
    pub value: f64,
    /// `gemRequirements` (`reqStr` → threshold).
    pub requirements: Vec<(String, f64)>,
    /// First tag of the source mod (kept on the `GemGlobal<Key>` / `GemSupport<Key>` mod).
    pub tag: Option<Tag>,
    pub source: Option<String>,
}

/// Decode one property payload.
// @spec CAP-06#6.2
pub(super) fn gem_property(v: &ModValue, m: &Mod) -> Option<GemProperty> {
    let ModValue::List(ListPayload::Custom(t)) = v else { return None };
    let keywords = match (t.get("keywordList"), t.get("keyword")) {
        (Some(Lit::Table(l)), _) => l.seq.iter().filter_map(Lit::as_str).map(str::to_string).collect(),
        (_, Some(Lit::Str(k))) => vec![k.clone()],
        _ => Vec::new(),
    };
    let requirements = match t.get("gemRequirements") {
        Some(Lit::Table(r)) => r.map.iter().filter_map(|(k, x)| x.as_f64().map(|f| (k.clone(), f))).collect(),
        _ => Vec::new(),
    };
    Some(GemProperty {
        keywords,
        key: t.get("key").and_then(Lit::as_str).unwrap_or("").to_string(),
        value: t.get("value").and_then(Lit::as_f64).unwrap_or(0.0),
        requirements,
        tag: m.tags.first().cloned(),
        source: m.source_label.clone(),
    })
}

/// `env.modDB:Tabulate("LIST", {slotName}, "GemProperty")` for a group slot.
// @spec CAP-06#6.2
pub fn gem_property_list(db: &ModDB<'_>, slot: Option<&str>, stat: &str) -> Vec<GemProperty> {
    let mut cfg = QueryConfig::new();
    cfg.slot_name = slot;
    db.tabulate(Some(ModKind::List), &cfg, &[stat]).iter().filter_map(|r| gem_property(&r.value, r.modifier)).collect()
}

/// `applyGemMods`: matching properties add to the effect's level / quality; returns the matches.
// @spec CAP-06#6.2
pub fn apply_gem_mods(cat: &SkillCatalog, gem: &GemData, corrupted: bool, props: &[GemProperty], level: &mut i64, quality: &mut f64) -> Vec<GemProperty> {
    let mut applied = Vec::new();
    for p in props {
        let mut ok = !p.keywords.is_empty() && p.keywords.iter().all(|k| gem_is_type(cat, gem, k, corrupted, true));
        for (req, val) in &p.requirements {
            let have = match req.as_str() {
                "reqStr" => gem.req_str,
                "reqDex" => gem.req_dex,
                "reqInt" => gem.req_int,
                _ => 0.0,
            };
            ok = ok && have > *val;
        }
        if ok {
            match p.key.as_str() {
                "level" => *level += p.value as i64,
                "quality" => *quality += p.value,
                _ => {}
            }
            applied.push(p.clone());
        }
    }
    applied
}
