//! Skill resolution for one env (docs/specs/CAP-06): socket groups (BuildDoc, item-granted
//! skills from CAP-05, weapon-set binding) → active skills with effective gem levels and
//! qualities, support eligibility (`canGrantedEffectSupportActiveSkill`, CAP-06 §6.3) and
//! precedence (`addBestSupport`, §6.4), stat set selection, skill types / flags / query config,
//! and a per-skill ModDB layered over the player ModDB (`buildActiveSkillModList`), plus base
//! costs, cast / attack time, crit chance, cooldown, duration and base reservation.
//!
//! Everything is data-driven from the [`SkillCatalog`]; the only skill named in code is the
//! oracle's default `MeleeUnarmedPlayer` main skill (§6.1).

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_model::{BuildDoc, GroupOrigin};
use pob2_mods::lit::{Lit, LitTable};
use pob2_mods::round::{floor_to, round, round0};
use pob2_mods::{GemInfo, KeywordFlags, ListPayload, Mod, ModDB, ModFlags, ModKind, ModValue, QueryConfig, Tag, TagKind};

use crate::constants::GameData;
use crate::equipment::EquipmentState;
use crate::gem::{
    build_instance_stats, does_type_expression_match, gem_is_type, gem_stat_requirement, granted_skill_level, translate_stats, validate_gem_level, Attributes, GemData, GrantedEffect, InstanceInput,
    LevelRow, MergeOptions, SkillCatalog, StatMapEntry, StatMapItem, StatTable,
};
use crate::phase1::doc_weapon_set;
use crate::CAP06;

/// Default main skill when no group yields one (`env.data.skills.MeleeUnarmedPlayer`, §6.1).
pub const DEFAULT_SKILL_ID: &str = "MeleeUnarmedPlayer";

/// Shared read-only inputs of skill resolution.
#[derive(Debug, Clone, Copy)]
pub struct SkillContext<'a> {
    pub catalog: &'a SkillCatalog,
    pub game: &'a GameData,
}

/// Per-evaluation options.
#[derive(Debug, Clone, Default)]
pub struct SkillOptions {
    /// Env weapon set; `None` = the BuildDoc's (`useSecondWeaponSet`).
    pub weapon_set: Option<u8>,
    /// 1-based main socket group; `None` = the BuildDoc's.
    pub main_socket_group: Option<u32>,
    /// `env.useAltGemQualityStats`.
    pub include_alt_quality: bool,
    /// Evaluate player triggers (§6.8); default off like the oracle.
    pub player_triggers: bool,
    /// 1-based main active skill of the main group (`mainActiveSkill`); `None` = the BuildDoc's.
    pub main_active_skill: Option<u32>,
    /// `configInput.enemyDistance or configPlaceholder.enemyDistance` (`skillCfg.skillDist` in
    /// effective mode, read by `DistanceRamp` tags).
    pub enemy_distance: Option<f64>,
}

// ---------------------------------------------------------------------------
// Weapon sets
// ---------------------------------------------------------------------------

/// Weapon-set binding of a socket group (`set1` / `set2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeaponSetBinding {
    Both,
    Set1,
    Set2,
}

impl WeaponSetBinding {
    /// From the group flags (`set1 ~= false and set2 ~= false` = both).
    // @spec CAP-06#6.1, CAP-06#4.2
    pub fn from_flags(set1: bool, set2: bool) -> WeaponSetBinding {
        match (set1, set2) {
            (true, true) | (false, false) => WeaponSetBinding::Both,
            (false, true) => WeaponSetBinding::Set2,
            (true, false) => WeaponSetBinding::Set1,
        }
    }

    /// `GetSocketGroupWeaponSet`: the set a group evaluates in (`both` → the item set's).
    // @spec CAP-06#6.1
    pub fn using_set(self, item_set_second: bool) -> u8 {
        match self {
            WeaponSetBinding::Both => {
                if item_set_second {
                    2
                } else {
                    1
                }
            }
            WeaponSetBinding::Set1 => 1,
            WeaponSetBinding::Set2 => 2,
        }
    }
}

/// `itemsTab.slots[slot].weaponSet`: 1 for `Weapon 1|2`, 2 for their ` Swap` slots.
// @spec CAP-06#6.1, CAP-05#6.1
pub fn slot_weapon_set(slot: &str) -> Option<u8> {
    if !slot.starts_with("Weapon") {
        return None;
    }
    Some(if slot.ends_with(" Swap") { 2 } else { 1 })
}

// ---------------------------------------------------------------------------
// Eligibility and precedence
// ---------------------------------------------------------------------------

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
fn gem_property(v: &ModValue, m: &Mod) -> Option<GemProperty> {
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

// ---------------------------------------------------------------------------
// Group plans
// ---------------------------------------------------------------------------

/// One gem of a planned group.
#[derive(Debug, Clone)]
struct GemPlan<'c> {
    name_spec: String,
    gem: Option<&'c GemData>,
    effects: Vec<&'c GrantedEffect>,
    level: u32,
    quality: f64,
    enabled: bool,
    enable_global: [bool; 2],
    corrupted: bool,
    corrupt_level: Option<i32>,
    count: u32,
    from_item: bool,
    source_level: Option<u32>,
    /// `gemInstance.statSet[grantedEffectId]` (`<StatSetIndex grantedEffect index>` children).
    stat_sets: BTreeMap<String, usize>,
    skill_part: Option<u32>,
    stage_count: Option<u32>,
    minion: Option<String>,
    /// `skillMinionSkill` (1-based minion skill index).
    minion_skill: Option<u32>,
}

impl<'c> GemPlan<'c> {
    /// `gemData.grantedEffect` (the gem's primary effect, before the display reordering of
    /// `grantedEffectList`), else the first resolved effect.
    // @spec CAP-06#4.2, CAP-06#6.1
    fn primary(&self, cat: &'c SkillCatalog) -> Option<&'c GrantedEffect> {
        self.gem.and_then(|g| cat.effect(&g.granted_effect_id)).or_else(|| self.effects.first().copied())
    }
}

/// What a crossbow bolt skill takes from its parent ammo skill (`calcCrossbowAmmoStats`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CrossbowAmmo {
    /// Mods `ReplaceMod`-ed into the bolt skill's list: the ammo skill's own
    /// `CrossbowBoltCount` / `ReloadSpeed` mods (name, type, value, source only), or the
    /// fallback `CrossbowBoltCount BASE 1` when no ammo skill shares the gem.
    pub mods: Vec<Mod>,
    /// The ammo skill's `grantedEffectLevel.cost` the bolt skill inherits (`None` = fallback,
    /// the bolt skill keeps its own cost).
    pub cost: Option<BTreeMap<String, f64>>,
    /// `false` for the fallback, whose bolt count is clamped to at least one.
    pub from_ammo: bool,
}

/// `calcCrossbowAmmoStats` inputs for `skills[i]`: the first `CrossbowAmmoSkill` in the active
/// skill list from the same gem (`skillCfg.skillGem` equality, so two gem-less skills match),
/// else the fallback single base bolt sourced to the skill's name.
// @spec CAP-08#6.3, CAP-06#4.2
pub fn crossbow_ammo_for(cat: &SkillCatalog, skills: &[ActiveSkill<'_>], i: usize) -> Option<CrossbowAmmo> {
    let s = &skills[i];
    if !s.has_type(cat, "CrossbowSkill") || s.has_type(cat, "Grenade") || s.has_type(cat, "CrossbowAmmoSkill") {
        return None;
    }
    let gem = s.gem.map(|g| g.id.as_str());
    match skills.iter().find(|a| a.has_type(cat, "CrossbowAmmoSkill") && a.gem.map(|g| g.id.as_str()) == gem) {
        Some(a) => {
            let mods = ["CrossbowBoltCount", "ReloadSpeed"]
                .iter()
                .flat_map(|n| a.skill_mod_db.mods(n).iter())
                .map(|m| Mod { flags: ModFlags::NONE, keyword_flags: KeywordFlags::NONE, tags: Vec::new(), ..m.clone() })
                .collect();
            Some(CrossbowAmmo { mods, cost: Some(a.level_row.as_ref().map(|r| r.cost.clone()).unwrap_or_default()), from_ammo: true })
        }
        None => {
            let mut m = Mod::num("CrossbowBoltCount", ModKind::Base, 1.0);
            m.source_label = Some(s.effect.name.clone());
            Some(CrossbowAmmo { mods: vec![m], cost: None, from_ammo: false })
        }
    }
}

/// One planned socket group.
#[derive(Debug, Clone)]
struct GroupPlan<'c> {
    index: usize,
    enabled: bool,
    include_full_dps: bool,
    slot: Option<String>,
    source_item: Option<String>,
    /// The BuildDoc group is an innate item-skill group bound to `source_item`
    /// ([`pob2_model::SocketGroup::innate`]).
    innate: bool,
    binding: WeaponSetBinding,
    /// `socketGroup.groupCount` (overrides per-gem counts in `getActiveSkillCount`).
    group_count: Option<u32>,
    gems: Vec<GemPlan<'c>>,
}

/// Per-effect stat set choice of a PoB gem (`gemInstance.statSet[grantedEffectId]`): the
/// `<StatSetIndex grantedEffect="…" index="…"/>` children kept in the BuildDoc passthrough at
/// `Skills/SkillSet[set]/Skill[group]/Gem[gem]`. The `statSetIndex` attribute itself is not read
/// by `calcs.initEnv` (only these per-effect entries are).
// @spec CAP-06#4.2, CAP-06#6.5
fn gem_stat_sets(doc: &BuildDoc, set_pos: usize, gi: usize, k: usize) -> BTreeMap<String, usize> {
    let path = format!("Skills/SkillSet[{set_pos}]/Skill[{}]/Gem[{}]", gi + 1, k + 1);
    doc.passthrough
        .children_of(&path)
        .filter(|e| e.name == "StatSetIndex")
        .filter_map(|e| Some((e.attr("grantedEffect")?.to_string(), e.attr("index")?.trim().parse::<f64>().ok()? as usize)))
        .collect()
}

/// Number from a gem's remaining XML attributes.
// @spec CAP-06#4.2, CAP-06#6.5
fn xml_num(g: &pob2_model::GemInstance, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| g.xml_extra.get(*k)).and_then(|v| v.parse::<f64>().ok())
}

/// Resolve a BuildDoc gem against the catalog (resolved key, variant, game id, effect, name).
// @spec CAP-06#4.2, CAP-06#8
fn resolve_gem<'c>(cat: &'c SkillCatalog, g: &pob2_model::GemInstance) -> (Option<&'c GemData>, Vec<&'c GrantedEffect>) {
    let gem = g
        .resolved_gem
        .as_deref()
        .and_then(|k| cat.gem(k))
        .or_else(|| g.variant_id.as_deref().and_then(|v| cat.gem_by_variant(v)))
        .or_else(|| g.gem_id.as_deref().and_then(|v| cat.gem_by_game_id(v)))
        .or_else(|| g.skill_id.as_deref().and_then(|v| cat.gem_for_effect(v)))
        .or_else(|| cat.gem_by_name(&g.name_spec));
    match gem {
        Some(gd) => {
            let effects: Vec<&GrantedEffect> = gd.granted_effect_list().into_iter().filter_map(|id| cat.effect(id)).collect();
            (Some(gd), effects)
        }
        None => (None, g.skill_id.as_deref().and_then(|id| cat.effect(id)).into_iter().collect()),
    }
}

/// BuildDoc groups → plans, then CAP-05 item-granted skills merged into matching groups (or
/// appended as new groups bound to their slot).
// @spec CAP-06#6.1, CAP-06#4.2, CAP-06#8
fn plan_groups<'c>(cat: &'c SkillCatalog, doc: &BuildDoc, eq: &EquipmentState, diags: &mut Vec<Diagnostic>) -> Vec<GroupPlan<'c>> {
    let mut out = Vec::new();
    let set_pos = doc.active_skill_set().and_then(|a| doc.skill_sets.iter().position(|s| std::ptr::eq(s, a))).map_or(1, |p| p + 1);
    for (gi, g) in doc.groups().iter().enumerate() {
        let mut gems = Vec::new();
        for (k, gm) in g.gems.iter().enumerate() {
            let (gem, effects) = resolve_gem(cat, gm);
            if gem.is_none() && effects.is_empty() {
                diags.push(
                    Diagnostic::error("skill.unknown_gem", CAP06, &gm.name_spec, format!("gem {:?} resolves to no gem or granted effect in the pack", gm.name_spec))
                        .at(format!("groups[{}].gems[{}]", gi + 1, k + 1)),
                );
            }
            gems.push(GemPlan {
                name_spec: gm.name_spec.clone(),
                gem,
                effects,
                level: gm.level,
                quality: gm.quality as f64,
                enabled: gm.enabled,
                enable_global: [gm.enable_global1, gm.enable_global2],
                corrupted: gm.corrupted,
                corrupt_level: gm.corrupt_level,
                count: gm.count.max(1),
                from_item: false,
                source_level: None,
                stat_sets: gem_stat_sets(doc, set_pos, gi, k),
                skill_part: xml_num(gm, &["skillPart"]).map(|v| v as u32),
                stage_count: xml_num(gm, &["skillStageCount"]).map(|v| v as u32),
                minion: gm.skill_minion.clone(),
                minion_skill: xml_num(gm, &["skillMinionSkill"]).map(|v| v as u32),
            });
        }
        let item_slot = match &g.origin {
            GroupOrigin::Item { slot } => Some(slot.clone()),
            GroupOrigin::Gem => g.innate_slot.clone(),
        };
        out.push(GroupPlan {
            index: gi + 1,
            enabled: g.enabled,
            include_full_dps: g.include_in_full_dps,
            slot: g.slot.clone().or_else(|| item_slot.clone()),
            innate: g.innate().is_some(),
            source_item: item_slot,
            binding: WeaponSetBinding::from_flags(g.set1, g.set2),
            group_count: g.group_count,
            gems,
        });
    }
    let mut merged: BTreeSet<usize> = BTreeSet::new();
    for (slot, gs) in &eq.granted_skills {
        let Some(effect) = cat.effect(&gs.skill_id) else { continue };
        let level = gs.level.max(1.0) as u32;
        let first_is = |p: &GroupPlan<'_>| p.gems.first().is_some_and(|f| f.primary(cat).is_some_and(|e| e.id == gs.skill_id));
        let exact = out.iter().position(|p| !merged.contains(&p.index) && first_is(p) && p.slot.as_deref() == Some(slot.as_str()));
        let legacy = || out.iter().position(|p| !merged.contains(&p.index) && first_is(p) && p.source_item.is_none() && p.gems[0].level == level);
        // Innate slot group whose item now grants a different skill: re-bind its active gem to the
        // new skill and keep the player's supports (ineligible ones report `skill.support_ineligible`).
        let rebind = || out.iter().position(|p| !merged.contains(&p.index) && p.innate && p.source_item.as_deref() == Some(slot.as_str()) && !p.gems.is_empty());
        let idx = match exact.or_else(legacy).or_else(rebind) {
            Some(i) => {
                if !first_is(&out[i]) {
                    let p = &mut out[i];
                    diags.push(
                        Diagnostic::info("skill.innate_rebound", CAP06, slot.as_str(), format!("{slot} now grants {}; group {} re-bound from {} with its {} support(s) kept", effect.name, p.index, p.gems[0].name_spec, p.gems.len() - 1))
                            .at(format!("groups[{}]", p.index)),
                    );
                    p.gems[0] = granted_gem(cat, effect, level);
                }
                i
            }
            None => {
                out.push(GroupPlan {
                    index: out.len() + 1,
                    enabled: true,
                    include_full_dps: false,
                    slot: Some(slot.clone()),
                    source_item: Some(slot.clone()),
                    innate: false,
                    binding: WeaponSetBinding::Both,
                    group_count: None,
                    gems: vec![granted_gem(cat, effect, level)],
                });
                out.len() - 1
            }
        };
        let p = &mut out[idx];
        merged.insert(p.index);
        p.slot = Some(slot.clone());
        p.source_item = Some(slot.clone());
        if let Some(ws) = slot_weapon_set(slot) {
            p.binding = if ws == 2 { WeaponSetBinding::Set2 } else { WeaponSetBinding::Set1 };
        }
        let f = &mut p.gems[0];
        f.from_item = true;
        f.source_level = Some(level);
        f.level = level;
        f.quality = 0.0;
        f.enabled = true;
        f.count = 1;
        f.corrupted = false;
        f.corrupt_level = Some(0);
        f.enable_global = [true, true];
    }
    // Innate slot groups whose slot no longer grants any skill (item swapped for one without an
    // innate skill, or removed) are disabled for this evaluation only: the BuildDoc group and its
    // supports are untouched, so swapping back or undoing restores them.
    for p in out.iter_mut().filter(|p| p.innate && p.enabled && !merged.contains(&p.index)) {
        let Some(slot) = p.source_item.as_deref() else { continue };
        if eq.granted_skills.iter().any(|(s, _)| s == slot) {
            continue;
        }
        p.enabled = false;
        diags.push(
            Diagnostic::info("skill.innate_unbound", CAP06, slot, format!("{slot} grants no skill; innate group {} is disabled (supports kept)", p.index))
                .at(format!("groups[{}]", p.index)),
        );
    }
    out
}

/// Active gem of an item-granted skill (`activeGemInstance` of CalcSetup's granted-skill update).
// @spec CAP-06#8
fn granted_gem<'c>(cat: &'c SkillCatalog, effect: &'c GrantedEffect, level: u32) -> GemPlan<'c> {
    GemPlan {
        name_spec: effect.name.clone(),
        gem: cat.gem_for_effect(&effect.id),
        effects: vec![effect],
        level,
        quality: 0.0,
        enabled: true,
        enable_global: [true, true],
        corrupted: false,
        corrupt_level: Some(0),
        count: 1,
        from_item: true,
        source_level: Some(level),
        stat_sets: BTreeMap::new(),
        skill_part: None,
        stage_count: None,
        minion: None,
        minion_skill: None,
    }
}

// ---------------------------------------------------------------------------
// Active skills
// ---------------------------------------------------------------------------

/// Owned query configuration of a skill (`activeSkill.skillCfg`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SkillCfg {
    pub flags: ModFlags,
    pub keyword_flags: KeywordFlags,
    /// `grantedEffect.name` without `Vaal `.
    pub skill_name: String,
    /// `summonSkillName`: the summoning skill's name for a minion's skill.
    pub summon_skill_name: Option<String>,
    pub skill_id: String,
    pub skill_types: Vec<u32>,
    pub gem_name: Option<String>,
    pub gem_tags: Vec<String>,
    pub gem_corrupted: bool,
    pub base_flags: Vec<String>,
    pub skill_part: Option<f64>,
    pub slot_name: Option<String>,
    pub skill_cond: BTreeMap<String, bool>,
    /// `skillDist` (`env.mode_effective and effectiveRange`).
    pub skill_dist: Option<f64>,
    /// `calcLib.getGameIdFromGemName` lookups for `includeTransfigured` `SkillName` tags
    /// ([`SkillCatalog::gem_game_ids`]).
    pub gem_game_ids: Option<std::sync::Arc<BTreeMap<String, String>>>,
}

impl SkillCfg {
    /// Run `f` with the borrowed [`QueryConfig`] view of this cfg.
    // @spec CAP-06#4.3, CAP-03#5
    pub fn with<R>(&self, f: impl FnOnce(&QueryConfig<'_>) -> R) -> R {
        let tags: Vec<&str> = self.gem_tags.iter().map(String::as_str).collect();
        let bf: Vec<&str> = self.base_flags.iter().map(String::as_str).collect();
        let gem = self.gem_name.as_deref().map(|n| GemInfo { name: n, tags: &tags, corrupted: self.gem_corrupted, base_flags: Some(&bf) });
        let mut q = QueryConfig::new().with_flags(self.flags).with_keywords(self.keyword_flags);
        q.skill_name = Some(&self.skill_name);
        q.summon_skill_name = self.summon_skill_name.as_deref();
        q.skill_id = Some(&self.skill_id);
        q.skill_types = &self.skill_types;
        q.skill_gem = gem.as_ref();
        q.base_flags = &bf;
        q.skill_part = self.skill_part;
        q.slot_name = self.slot_name.as_deref();
        q.skill_cond = Some(&self.skill_cond);
        q.skill_dist = self.skill_dist;
        q.gem_game_ids = self.gem_game_ids.as_deref();
        f(&q)
    }
}

/// One resource cost of a skill (§6.7).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SkillCost {
    /// `data.costs` resource (`Mana`, `Life`, `ManaPerMinute`, …).
    pub resource: String,
    /// `round(levelCost / Divisor, 2) + <Res>CostBase`.
    pub base: f64,
    /// `floor(base × costMult + <Res>CostNoMult)`.
    pub final_base: f64,
    /// After INC / MORE / efficiency and flat `Cost` (`output.<Res>Cost`).
    pub total: f64,
}

/// Reservation of one pool by one skill (§6.6) with its breakdown factors.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PoolReservation {
    /// Reserved flat amount (`values.reservedFlat`).
    pub flat: f64,
    /// Reserved percent of the pool (`values.reservedPercent`).
    pub percent: f64,
    /// `values.baseFlat` / `values.basePercent` before multipliers.
    pub base_flat: f64,
    pub base_percent: f64,
    /// `<Pool>Reserved` + `Reserved` INC and MORE.
    pub inc: f64,
    pub more: f64,
    /// `max(<Pool>ReservationEfficiency + ReservationEfficiency INC, -100)` and its MORE.
    pub efficiency: f64,
    pub efficiency_more: f64,
    /// Active skill count applied by `MultipleReservation` / Ancestral Bond totems.
    pub count: Option<f64>,
}

/// Spirit / Mana / Life reservation of a skill.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Reservation {
    pub spirit: PoolReservation,
    pub mana: PoolReservation,
    pub life: PoolReservation,
    /// The skill takes part in the reservation loop (`HasReservation` / autoexertion without
    /// `ReservationBecomesCost`, or a totem with Ancestral Bond).
    pub applies: bool,
    /// `floor(More(ReservationMultiplier), 4)`.
    pub multiplier: f64,
    /// `HasUncancellableReservation`: percent reservations count as uncancellable.
    pub uncancellable: bool,
}

impl Reservation {
    /// The pool by name (`Spirit`, `Mana`, `Life`).
    // @spec CAP-06#6.6
    pub fn pool(&self, name: &str) -> &PoolReservation {
        match name {
            "Mana" => &self.mana,
            "Life" => &self.life,
            _ => &self.spirit,
        }
    }
}

/// A resolved active skill (CAP-06 §4.3), with its skill ModDB over the player ModDB.
#[derive(Debug, Clone)]
pub struct ActiveSkill<'a> {
    /// 1-based socket group, gem position and position in the gem's granted-effect list.
    pub group: usize,
    pub gem_index: usize,
    pub effect_index: usize,
    pub effect: &'a GrantedEffect,
    pub gem: Option<&'a GemData>,
    pub name_spec: String,
    pub display_name: String,
    pub authored_level: u32,
    /// Effective level (authored + `GemProperty` + `SupportedGemProperty`, corrupted).
    pub level: u32,
    pub quality: f64,
    pub corrupted: bool,
    pub from_item: bool,
    pub slot: Option<String>,
    pub binding: WeaponSetBinding,
    /// `group.usingSkillSet`.
    pub using_set: u8,
    /// Bound to the env's weapon set (else the oracle evaluates it in a paired env).
    pub in_env_set: bool,
    pub include_full_dps: bool,
    pub stat_set_index: usize,
    pub skill_part: Option<u32>,
    pub stage_count: Option<u32>,
    /// `calcs.getActiveSkillCount` (group count, else the source gem's count).
    pub active_count: f64,
    pub minion: Option<String>,
    /// `skillMinionSkill`: 1-based index of the minion's main skill (`None` = 1).
    pub minion_skill_index: Option<u32>,
    pub minion_list: Vec<String>,
    pub skill_types: BTreeSet<u32>,
    pub minion_skill_types: Option<BTreeSet<u32>>,
    pub skill_flags: BTreeSet<String>,
    pub weapon1_flags: ModFlags,
    pub weapon2_flags: ModFlags,
    pub cfg: SkillCfg,
    /// `activeSkill.supportList`: the group's non-superseded supports handed to the skill
    /// (minion skills re-run eligibility over it, CAP-07 §6.5).
    pub support_list: Vec<SupportInstance>,
    /// Applied (eligible, non-superseded) supports in application order.
    pub supports: Vec<SupportInstance>,
    /// Group supports that lost precedence (§6.4).
    pub superseded: Vec<SupportInstance>,
    /// Group supports that cannot support this skill.
    pub rejected: Vec<(SupportInstance, IneligibleReason)>,
    pub disabled: Option<String>,
    pub skill_mod_db: ModDB<'a>,
    /// `activeSkill.extraSkillModList`: the `ExtraSkillMod` payloads added to the skill ModDB
    /// (CAP-07 §6.3 step 1 copies them onto the skill's minion).
    pub extra_skill_mod_list: Vec<Mod>,
    /// Instance stats of the selected stat set.
    pub instance_stats: StatTable,
    /// `activeSkill.skillData` (numeric entries).
    pub skill_data: BTreeMap<String, f64>,
    /// `activeSkill.skillData` string entries (`pseudoHitAilment = "Ignite"`).
    pub skill_data_str: BTreeMap<String, String>,
    /// `activeEffect.grantedEffectLevel` (level row merged with the stat set level fields).
    pub level_row: Option<LevelRow>,
    pub cast_time: Option<f64>,
    pub attack_time: Option<f64>,
    pub crit_chance: Option<f64>,
    pub base_multiplier: Option<f64>,
    pub damage_effectiveness: Option<f64>,
    pub cooldown: Option<f64>,
    pub stored_uses: Option<f64>,
    pub duration: Option<f64>,
    pub costs: Vec<SkillCost>,
    pub reservation: Reservation,
    /// Hook ids the skill carries (preDamageFunc, stat-map closures).
    pub hooks: Vec<String>,
    /// `false` when an `error` diagnostic applies to this skill.
    pub trusted: bool,
    /// Parent-ammo facts of a crossbow bolt skill (`calcCrossbowAmmoStats`), filled by
    /// [`resolve_skills`] for `CrossbowSkill` skills that are neither grenades nor ammo skills.
    pub crossbow_ammo: Option<CrossbowAmmo>,
    /// Source label (`modSource` or `"Tree:<id>"`) for generated `EnemyExplode` skills
    /// (`activeSkill.activeEffect.srcInstance.explodeSource`).
    pub explode_source: Option<String>,
}

impl ActiveSkill<'_> {
    /// `skillTypes[SkillType.<name>]`.
    // @spec CAP-06#4.3
    pub fn has_type(&self, cat: &SkillCatalog, name: &str) -> bool {
        cat.skill_types.has(&self.skill_types, name)
    }

    /// `skillFlags[name]`.
    // @spec CAP-06#4.3
    pub fn flag(&self, name: &str) -> bool {
        self.skill_flags.contains(name)
    }

    /// Applied support effect ids.
    // @spec CAP-06#4.3
    pub fn support_ids(&self) -> Vec<&str> {
        self.supports.iter().map(|s| s.effect_id.as_str()).collect()
    }

    /// Cost of one resource, if the skill has it.
    // @spec CAP-06#6.7
    pub fn cost(&self, resource: &str) -> Option<&SkillCost> {
        self.costs.iter().find(|c| c.resource == resource)
    }
}

/// Gem requirement row (`env.requirementsTableGems`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GemRequirementRow {
    pub group: usize,
    pub gem_index: usize,
    pub name: String,
    pub level_requirement: f64,
    pub str: f64,
    pub dex: f64,
    pub int: f64,
    /// `gemData.tags.melee` (Jarngreipr's `StrengthSatisfiesMeleeWeaponsAndSkills`).
    pub melee: bool,
    /// The `source = "Support Gems"` row (5 per socketed red / green / blue support gem of
    /// the enabled groups): never scaled by `GlobalGemAttributeRequirements`.
    pub support_gems: bool,
}

/// CAP-06 `SkillSet` of one env.
#[derive(Debug, Clone)]
pub struct SkillSet<'a> {
    pub skills: Vec<ActiveSkill<'a>>,
    /// Index into `skills` of the main skill.
    pub main_skill: Option<usize>,
    pub weapon_set: u8,
    pub main_socket_group: usize,
    /// Groups counted against `SkillSlots`.
    pub group_count: u32,
    /// Enabled groups bound to the other weapon set (paired env, §6.1).
    pub other_set_groups: Vec<usize>,
    pub requirements: Vec<GemRequirementRow>,
    pub diagnostics: Vec<Diagnostic>,
    /// Positions, in the full skill list order, of the skills a [`SkillScope::MainAnd`]
    /// resolution did not build (ascending; empty for [`SkillScope::All`]). Each omitted skill
    /// provably holds no own-layer mod named in the scope's list, and every player mod so named
    /// is untagged, so a query of those names through its ModDB equals `0.0 +` the player's.
    pub omitted: Vec<usize>,
}

impl<'a> SkillSet<'a> {
    /// The main skill.
    // @spec CAP-06#6.1
    pub fn main(&self) -> Option<&ActiveSkill<'a>> {
        self.main_skill.and_then(|i| self.skills.get(i))
    }

    /// Active skills of a 1-based group, in creation order.
    // @spec CAP-06#4.3
    pub fn group(&self, group: usize) -> Vec<&ActiveSkill<'a>> {
        self.skills.iter().filter(|s| s.group == group).collect()
    }

    /// Diagnostics with this code.
    // @spec CAP-06#8
    pub fn diagnostics_with(&self, code: &str) -> Vec<&Diagnostic> {
        self.diagnostics.iter().filter(|d| d.code == code).collect()
    }

    /// `true` when the env has a paired other-weapon-set env (`env.weaponSetEnvs`): some
    /// enabled group bound to the other set is more than a bare default attack.
    // @spec CAP-06#6.1
    pub fn has_paired_env(&self) -> bool {
        !self.other_set_groups.is_empty()
    }

    /// `replaceWeaponSetActiveSkills(env, weaponSetEnv, otherSet)`: every group of this set
    /// bound to `other.weapon_set` is replaced, at its first position, by that group's skills
    /// built in the paired env `other` (their skill ModDBs keep the other set's player as
    /// parent). Replaced skills are marked `in_env_set = false` — their actor is the paired
    /// env's player, so they buff / debuff here but reserve only with
    /// `reservesInAllWeaponSets`.
    // @spec CAP-06#6.1, CAP-06#6.6, CAP-08#6.1
    pub fn with_paired_env<'b>(self, other: SkillSet<'b>) -> SkillSet<'b>
    where
        'a: 'b,
    {
        let other_set = other.weapon_set;
        let mut replacements: BTreeMap<usize, Vec<ActiveSkill<'b>>> = BTreeMap::new();
        for mut s in other.skills {
            if s.using_set == other_set && s.group > 0 {
                s.in_env_set = false;
                replacements.entry(s.group).or_default().push(s);
            }
        }
        let SkillSet { skills: own, main_skill: main, weapon_set, main_socket_group, group_count, other_set_groups, requirements, diagnostics, omitted } = self;
        debug_assert!(omitted.is_empty(), "with_paired_env on a scoped skill set");
        let mut skills: Vec<ActiveSkill<'b>> = Vec::with_capacity(own.len());
        let mut main_skill = None;
        for (i, s) in own.into_iter().enumerate() {
            if s.group > 0 && s.using_set == other_set && replacements.contains_key(&s.group) {
                if let Some(r) = replacements.remove(&s.group) {
                    skills.extend(r);
                }
                continue;
            }
            if main == Some(i) {
                main_skill = Some(skills.len());
            }
            skills.push(s);
        }
        SkillSet { skills, main_skill, weapon_set, main_socket_group, group_count, other_set_groups, requirements, diagnostics, omitted }
    }
}

/// `env.weaponSet = override.weaponSet or GetSocketGroupWeaponSet(mainSocketGroup)`: the set
/// the main socket group is bound to (a group bound to both sets, or a generated group past
/// the BuildDoc's list, evaluates in the item set's own weapon set).
// @spec CAP-06#6.1, CAP-05#6.1
pub fn main_group_weapon_set(doc: &BuildDoc, main_socket_group: Option<u32>) -> u8 {
    let groups = doc.groups();
    let idx = main_socket_group.unwrap_or(doc.selection.main_socket_group).max(1) as usize;
    match groups.get(idx - 1).map(|g| WeaponSetBinding::from_flags(g.set1, g.set2)) {
        Some(WeaponSetBinding::Set1) => 1,
        Some(WeaponSetBinding::Set2) => 2,
        _ => doc_weapon_set(doc),
    }
}

/// An active skill between creation and mod-list build.
struct Draft<'a> {
    group: usize,
    gem_index: usize,
    effect_index: usize,
    effect: &'a GrantedEffect,
    gem: Option<&'a GemData>,
    name_spec: String,
    authored_level: u32,
    level: i64,
    quality: f64,
    corrupted: bool,
    corrupt_level: Option<i32>,
    from_item: bool,
    slot: Option<String>,
    binding: WeaponSetBinding,
    using_set: u8,
    include_full_dps: bool,
    stat_set_index: Option<usize>,
    skill_part: Option<u32>,
    stage_count: Option<u32>,
    minion: Option<String>,
    /// `skillMinionSkill` of the source gem.
    minion_skill: Option<u32>,
    /// `calcs.getActiveSkillCount`: group count, else the source gem's count.
    active_count: f64,
    gem_properties: Vec<GemProperty>,
    supports: Vec<SupportInstance>,
    superseded: Vec<SupportInstance>,
}

/// Env facts used while building skills.
struct EnvFacts<'e> {
    env_set: u8,
    weapon1: Option<String>,
    weapon2: Option<String>,
    weapon1_attack_rate: Option<f64>,
    weapon2_is_shield: bool,
    mode: [bool; 3],
    doc: &'e BuildDoc,
    opts: &'e SkillOptions,
}

/// Source-labelled numeric mod.
// @spec CAP-06#6.5
fn smod(name: &str, kind: ModKind, v: f64, source: &str) -> Mod {
    let mut m = Mod::num(name, kind, v);
    m.source_label = Some(source.to_string());
    m
}

/// `mergeSkillInstanceMods`: all stat sets (supports) or the selected one plus the global
/// effects of the others (active effect), with `baseMods`. Returns unmapped stats and hooks.
// @spec CAP-06#6.5
#[allow(clippy::too_many_arguments)]
fn merge_instance_mods(cat: &SkillCatalog, db: &mut ModDB<'_>, eff: &GrantedEffect, inp: InstanceInput, selected_set: Option<usize>, extra: &[(String, f64)], unmapped: &mut Vec<String>, hooks: &mut Vec<String>) {
    let not_minion_eligible = eff.support || cat.skill_types.has(&eff.skill_types, "Buff");
    let mut selected = BTreeSet::new();
    let primary: Vec<usize> = match selected_set {
        Some(i) if i < eff.stat_sets.len() => vec![i],
        Some(_) => Vec::new(),
        None => (0..eff.stat_sets.len()).collect(),
    };
    let stats_of = |set_idx: usize| {
        let mut st = build_instance_stats(cat, eff, &eff.stat_sets[set_idx], inp);
        for (k, v) in extra {
            st.add(k, *v);
        }
        st
    };
    for &i in &primary {
        let set = &eff.stat_sets[i];
        let st = stats_of(i);
        let tr = translate_stats(cat, set, &st, db, MergeOptions { only_globals: false, not_minion_eligible, all_sets: &eff.stat_sets }, &mut selected);
        unmapped.extend(tr.unmapped);
        hooks.extend(tr.hooks);
        db.add_list(relabel_global_stat_map(tr.mods, &eff.id));
        db.add_list(set.base_mods.iter().cloned());
    }
    if let Some(sel) = selected_set {
        for (j, set) in eff.stat_sets.iter().enumerate() {
            if j == sel {
                continue;
            }
            let st = stats_of(j);
            let tr = translate_stats(cat, set, &st, db, MergeOptions { only_globals: true, not_minion_eligible, all_sets: &eff.stat_sets }, &mut selected);
            hooks.extend(tr.hooks);
            db.add_list(relabel_global_stat_map(tr.mods, &eff.id));
            db.add_list(set.base_mods.iter().filter(|m| crate::gem::is_global_mod(m)).cloned());
        }
    }
}

/// Global `SkillStatMap` mods are sourced `Skill:<grantedEffect.id>` of the merging effect
/// (`mergeStatSet` adds every translated mod with the effect's source), on the outer mod and
/// on a wrapped `{ mod = … }` payload.
// @spec CAP-06#6.5
fn relabel_global_stat_map(mods: Vec<Mod>, effect_id: &str) -> Vec<Mod> {
    const GLOBAL: &str = "Skill:SkillStatMap";
    let src = format!("Skill:{effect_id}");
    mods.into_iter()
        .map(|mut m| {
            if m.source_label.as_deref() == Some(GLOBAL) {
                m.source_label = Some(src.clone());
            }
            if let ModValue::List(ListPayload::Wrapped { inner, .. }) = &mut m.value {
                if inner.source_label.as_deref() == Some(GLOBAL) {
                    inner.source_label = Some(src.clone());
                }
            }
            m
        })
        .collect()
}

/// `getWeaponFlags`: weapon mod flags (or `None` with the type info when the skill's weapon
/// types exclude the weapon).
// @spec CAP-06#4.3, CAP-05#6.1
fn weapon_flags(cat: &SkillCatalog, game: &GameData, wtype: Option<&str>, tables: &[&Vec<String>]) -> (Option<ModFlags>, bool) {
    let Some(t) = wtype else { return (None, false) };
    let Some(info) = game.weapon_types.get(t) else { return (None, false) };
    for types in tables {
        if !types.iter().any(|x| x == t) {
            return (None, true);
        }
    }
    let mut flags = ModFlags(cat.mod_flag_bits.get(&info.flag).copied().unwrap_or(0));
    if t != "None" {
        flags = flags | ModFlags::WEAPON | if info.one_hand { ModFlags::WEAPON_1H } else { ModFlags::WEAPON_2H } | if info.melee { ModFlags::WEAPON_MELEE } else { ModFlags::WEAPON_RANGED };
    }
    (Some(flags), true)
}

/// Numeric value of a `SkillData` / `ExtraSkillStat` payload field.
// @spec CAP-06#6.5
fn payload_num(v: &ModValue, field: &str) -> Option<f64> {
    let ModValue::List(ListPayload::Custom(t)) = v else { return None };
    match t.get(field)? {
        Lit::Num(n) => Some(*n),
        Lit::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// String value of a `SkillData` payload field (`skill("pseudoHitAilment", "Ignite")`).
// @spec CAP-06#6.5
pub(crate) fn payload_str(v: &ModValue, field: &str) -> Option<String> {
    let ModValue::List(ListPayload::Custom(t)) = v else { return None };
    t.get(field).and_then(Lit::as_str).map(str::to_string)
}

/// String key of a `SkillData` / `ExtraSkillStat` payload.
// @spec CAP-06#6.5
fn payload_key(v: &ModValue) -> Option<String> {
    let ModValue::List(ListPayload::Custom(t)) = v else { return None };
    t.get("key").and_then(Lit::as_str).map(str::to_string)
}

/// The summoning side of a minion's skill (`calcs.createActiveSkill(activeEffect,
/// summonSkill.supportList, env, minion, nil, summonSkill)`, CAP-07 §6.5).
#[derive(Clone, Copy)]
pub struct MinionSkillCtx<'s> {
    /// `summonSkill.skillTypes` (after its supports' `addSkillTypes`) and `minionSkillTypes`:
    /// support eligibility reads these instead of the minion skill's own types.
    pub summon_types: &'s BTreeSet<u32>,
    pub summon_minion_types: Option<&'s BTreeSet<u32>>,
    /// `skillCfg.summonSkillName`.
    pub summon_skill_name: &'s str,
    /// `activeEffect.actorLevel` (the minion's level).
    pub actor_level: f64,
    /// `minionData.damage` / `minionData.name` (the `AddedDamage` multiplier of non-spectres).
    pub template_damage: f64,
    pub template_name: &'s str,
    /// `minion.weaponData1.type` / its attack rate (`weaponData2` is empty for minions).
    pub weapon1: Option<&'s str>,
    pub weapon1_attack_rate: Option<f64>,
    /// The player's ModDB (`env.modDB:List(skillCfg, "SkillData")`).
    pub player: &'s ModDB<'s>,
    /// `summonSkill.skillData.minionDamageEffectiveness`.
    pub minion_damage_effectiveness: f64,
}

/// The skill ModDB layer: over `parent`, or a parentless list (a minion skill is built over the
/// minion's still-empty ModDB, CAP-07 §6.5).
// @spec CAP-06#4.3, CAP-07#6.5
fn skill_layer<'a>(parent: Option<&'a ModDB<'a>>) -> ModDB<'a> {
    match parent {
        Some(p) => ModDB::with_parent(p),
        None => ModDB::new(),
    }
}

/// Build one active skill: types, eligibility, flags, cfg, skill ModDB, skill data, costs.
/// `minion` builds a minion's skill (summoning-skill types for support eligibility, no trigger
/// supports, weapon types ignored, no support `addFlags`).
// @spec CAP-06#4.3, CAP-06#6.3, CAP-06#6.5, CAP-06#6.6, CAP-06#6.7, CAP-06#6.8, CAP-06#8, CAP-07#6.5
fn build_skill<'a>(cx: &SkillContext<'a>, d: Draft<'a>, player: Option<&'a ModDB<'a>>, env: &EnvFacts<'_>, inherited_level: Option<u32>, msk: Option<&MinionSkillCtx<'_>>, diags: &mut Vec<Diagnostic>) -> ActiveSkill<'a> {
    let cat = cx.catalog;
    let eff = d.effect;
    let subject = format!("group {} {}", d.group, eff.id);
    let has = |types: &BTreeSet<u32>, n: &str| cat.skill_types.has(types, n);
    let mut trusted = true;

    // Stat set (§6.5): invalid indexes fall back to 1.
    let n_sets = eff.stat_sets.len();
    let mut ss = d.stat_set_index.unwrap_or(1);
    if n_sets > 0 && (ss == 0 || ss > n_sets) {
        diags.push(Diagnostic::warning("skill.invalid_stat_set", CAP06, &subject, format!("stat set {ss} of {} does not exist ({n_sets} sets); using 1", eff.id)));
        ss = 1;
    }
    let stat_set = eff.stat_sets.get(ss.saturating_sub(1));
    let mut flags: BTreeSet<String> = stat_set.map(|s| s.base_flags.iter().cloned().collect()).unwrap_or_default();
    if has(&eff.skill_types, "Attack") || has(&eff.skill_types, "Damage") || has(&eff.skill_types, "Projectile") {
        flags.insert("hit".into());
    }

    // Eligibility passes (§6.3) over the group's support list.
    let sup_effects: Vec<(&GrantedEffect, bool)> = d.supports.iter().filter_map(|s| cat.effect(&s.effect_id).map(|e| (e, s.from_item))).collect();
    let sup_insts: Vec<&SupportInstance> = d.supports.iter().filter(|s| cat.effect(&s.effect_id).is_some()).collect();
    let target = SupportTarget {
        effect: eff,
        has_gem: d.gem.is_some(),
        source_from_item: d.from_item,
        skill_types: &eff.skill_types,
        minion_skill_types: eff.minion_skill_types.as_ref(),
        summon: msk.map(|m| (m.summon_types, m.summon_minion_types)),
        actor_is_player: msk.is_none(),
    };
    let el = support_passes(cat, &sup_effects, &target);
    let skill_types = el.skill_types.clone();
    let applied: Vec<SupportInstance> = el.applied.iter().map(|&i| sup_insts[i].clone()).collect();
    let rejected: Vec<(SupportInstance, IneligibleReason)> = el.rejected.iter().map(|&(i, r)| (sup_insts[i].clone(), r)).collect();
    for (s, r) in &rejected {
        diags.push(
            Diagnostic::info("skill.support_ineligible", CAP06, &subject, format!("{} cannot support {} (step {}: {})", s.effect_id, eff.id, r.step(), r.code()))
                .with_data(serde_json::json!({"support": s.effect_id, "reason": r.code(), "step": r.step()})),
        );
    }
    // `addFlags and not summonSkill`.
    for &i in el.applied.iter().filter(|_| msk.is_none()) {
        for f in &sup_effects[i].0.add_flags {
            flags.insert(f.clone());
        }
    }

    // Mode flags.
    for (on, name) in env.mode.iter().zip(["buffs", "combat", "effective"]) {
        if *on {
            flags.insert(name.to_string());
        }
    }
    let mut disabled: Option<String> = None;
    if (has(&skill_types, "RequiresShield") || flags.contains("shieldAttack")) && msk.is_none() && !env.weapon2_is_shield {
        disabled = Some("This skill requires a Shield".into());
    }

    // Weapon flags.
    let mut tables: Vec<&Vec<String>> = Vec::new();
    if !eff.weapon_types.is_empty() {
        tables.push(&eff.weapon_types);
    }
    for &i in &el.applied {
        if !sup_effects[i].0.weapon_types.is_empty() {
            tables.push(&sup_effects[i].0.weapon_types);
        }
    }
    let (mut w1f, mut w2f) = (ModFlags::NONE, ModFlags::NONE);
    let attack = flags.contains("attack") || flags.contains("dotFromAttack");
    let (mut f1, info1) = weapon_flags(cat, cx.game, env.weapon1.as_deref(), &tables);
    // "Minion skills seem to ignore weapon types": the `None` weapon's flags and info.
    let mut w1_type = env.weapon1.as_deref();
    if f1.is_none() && msk.is_some() {
        f1 = cx.game.weapon_types.get("None").map(|i| ModFlags(cat.mod_flag_bits.get(&i.flag).copied().unwrap_or(0)));
        w1_type = Some("None");
    }
    let main_hand_only = has(&skill_types, "MainHandOnly") || flags.contains("forceMainHand");
    match f1 {
        Some(f) => {
            if attack {
                w1f = if flags.contains("unarmed") { ModFlags::UNARMED } else { f };
                flags.insert("weapon1Attack".into());
                let melee_weapon = w1_type.and_then(|t| cx.game.weapon_types.get(t)).is_some_and(|i| i.melee);
                if melee_weapon && flags.contains("melee") {
                    flags.remove("projectile");
                } else if !melee_weapon && flags.contains("projectile") {
                    flags.remove("melee");
                }
            }
        }
        None => {
            if (has(&skill_types, "DualWieldOnly") || main_hand_only || info1) && msk.is_none() {
                disabled.get_or_insert_with(|| "Main Hand weapon is not usable with this skill".into());
            }
        }
    }
    if !main_hand_only {
        let (f2, info2) = weapon_flags(cat, cx.game, env.weapon2.as_deref(), &tables);
        match f2 {
            Some(f) => {
                if has(&skill_types, "DualWieldRequiresDifferentTypes") && env.weapon1 == env.weapon2 {
                    disabled.get_or_insert_with(|| "Weapon Types Need to be Different".into());
                } else if attack {
                    w2f = if flags.contains("unarmed") { ModFlags::UNARMED } else { f };
                    flags.insert("weapon2Attack".into());
                }
            }
            None => {
                if (has(&skill_types, "DualWieldOnly") || info2) && msk.is_none() {
                    disabled.get_or_insert_with(|| "Off Hand weapon is not usable with this skill".into());
                }
            }
        }
    }
    if flags.contains("attack") && flags.contains("weapon1Attack") && flags.contains("weapon2Attack") {
        flags.insert("bothWeaponAttack".into());
    }

    // Stat-map skill flags (`statMap[stat].skillFlag` with a non-zero value).
    let inp0 = InstanceInput { level: d.level.max(0) as u32, quality: d.quality, actor_level: None, include_alt_quality: env.opts.include_alt_quality };
    if let Some(set) = stat_set {
        for (stat, v) in &build_instance_stats(cat, eff, set, inp0).entries {
            if *v != 0.0 {
                if let Some(f) = cat.global_stat_map.get(stat).and_then(|m| m.skill_flag.clone()) {
                    flags.insert(f);
                }
            }
        }
    }

    // Mod flags and keyword flags.
    let mut mf = ModFlags::NONE;
    if flags.contains("hit") {
        mf |= ModFlags::HIT;
    }
    if flags.contains("attack") || flags.contains("nonWeaponAttack") {
        mf |= ModFlags::ATTACK;
    } else if flags.contains("thorns") {
        mf |= ModFlags::THORNS;
    } else {
        mf |= ModFlags::CAST;
        if flags.contains("spell") {
            mf |= ModFlags::SPELL;
        }
    }
    if flags.contains("melee") {
        mf |= ModFlags::MELEE;
    } else if flags.contains("projectile") {
        mf |= ModFlags::PROJECTILE;
        flags.insert("chaining".into());
    }
    if flags.contains("area") {
        mf |= ModFlags::AREA;
    }
    let mut kf = KeywordFlags::NONE;
    if flags.contains("hit") {
        kf |= KeywordFlags::HIT;
    }
    for (ty, k) in [
        ("Aura", KeywordFlags::AURA),
        ("AppliesCurse", KeywordFlags::CURSE),
        ("Warcry", KeywordFlags::WARCRY),
        ("Movement", KeywordFlags::MOVEMENT),
        ("Vaal", KeywordFlags::VAAL),
        ("Lightning", KeywordFlags::LIGHTNING),
        ("Cold", KeywordFlags::COLD),
        ("Fire", KeywordFlags::FIRE),
        ("Chaos", KeywordFlags::CHAOS),
        ("Physical", KeywordFlags::PHYSICAL),
    ] {
        if has(&skill_types, ty) {
            kf |= k;
        }
    }
    if flags.contains("weapon1Attack") && w1f.intersects(ModFlags::BOW) {
        kf |= KeywordFlags::BOW;
    }
    if flags.contains("brand") {
        kf |= KeywordFlags::BRAND;
    }
    if flags.contains("arrow") {
        kf |= KeywordFlags::ARROW;
    }
    if flags.contains("totem") {
        kf |= KeywordFlags::TOTEM;
    } else if flags.contains("trap") {
        kf |= KeywordFlags::TRAP;
    } else if flags.contains("mine") {
        kf |= KeywordFlags::MINE;
    } else if !has(&skill_types, "Triggered") {
        flags.insert("selfCast".into());
    }
    if has(&skill_types, "Attack") {
        kf |= KeywordFlags::ATTACK;
    }
    if has(&skill_types, "Spell") && !flags.contains("cast") {
        kf |= KeywordFlags::SPELL;
    }

    let mut cfg = SkillCfg {
        flags: mf | w1f,
        keyword_flags: kf,
        skill_name: eff.name.strip_prefix("Vaal ").unwrap_or(&eff.name).to_string(),
        summon_skill_name: msk.map(|m| m.summon_skill_name.to_string()),
        skill_id: eff.id.clone(),
        skill_types: skill_types.iter().copied().collect(),
        gem_name: d.gem.map(|g| g.name.clone()),
        gem_tags: d.gem.map(|g| g.tags.clone()).unwrap_or_default(),
        gem_corrupted: d.corrupted,
        base_flags: eff.stat_sets.first().map(|s| s.base_flags.clone()).unwrap_or_default(),
        skill_part: d.skill_part.map(f64::from),
        slot_name: d.slot.as_deref().map(|s| s.trim_end_matches(" Swap").to_string()),
        skill_cond: BTreeMap::new(),
        skill_dist: if env.mode[2] { env.opts.enemy_distance } else { None },
        gem_game_ids: Some(cx.catalog.gem_game_ids.clone()),
    };

    let mut db = skill_layer(player);
    // A minion's template damage multiplier scales added damage of non-spectre minion skills.
    if let Some(m) = msk.filter(|m| m.template_damage != 1.0) {
        let names = LitTable { seq: vec![Lit::from("Spectre"), Lit::from("Companion")], map: BTreeMap::new() };
        let tag = Tag::new(TagKind::SkillName).with("skillNameList", names).with("partialMatch", true).with("summonSkill", true).with("neg", true);
        db.add_mod(smod("AddedDamage", ModKind::More, (m.template_damage - 1.0) * 100.0, &format!("{} Damage Multiplier", m.template_name)).with_flags(ModFlags::ATTACK).tag(tag));
    }
    if cfg.with(|q| db.flag(q, &["DisableSkill"]) && !db.flag(q, &["EnableSkill"])) {
        disabled.get_or_insert_with(|| "Skills of this type are disabled".into());
    }
    let mut skill_data: BTreeMap<String, f64> = BTreeMap::new();
    let mut skill_data_str: BTreeMap<String, String> = BTreeMap::new();
    let mut extra_skill_mod_list: Vec<Mod> = Vec::new();
    let mut unmapped = Vec::new();
    let mut hooks: Vec<String> = eff.hooks.clone();
    let mut level = d.level;
    let mut quality = d.quality;
    if let Some(l) = inherited_level {
        level = l as i64;
        skill_data.insert("inheritsGemLevel".into(), 1.0);
    }

    let mut triggered_by: Option<String> = None;
    if disabled.is_none() {
        // Support mods (all their stat sets) and level-row extras.
        for s in &applied {
            let Some(se) = cat.effect(&s.effect_id) else { continue };
            let src = format!("Skill:{}", se.id);
            merge_instance_mods(cat, &mut db, se, InstanceInput { level: s.level, quality: s.quality, actor_level: None, include_alt_quality: env.opts.include_alt_quality }, None, &[], &mut unmapped, &mut hooks);
            hooks.extend(se.hooks.iter().cloned());
            if let Some(row) = se.level(s.level) {
                if let Some(v) = row.get("manaMultiplier") {
                    db.add_mod(smod("SupportManaMultiplier", ModKind::More, v, &src));
                }
                if let Some(v) = row.get("reservationMultiplier") {
                    db.add_mod(smod("ReservationMultiplier", ModKind::More, v, &src));
                }
                if let Some(v) = row.get("manaReservationPercent") {
                    skill_data.insert("manaReservationPercent".into(), v);
                }
                if let Some(v) = row.get("spiritReservationFlat") {
                    db.add_mod(smod("ExtraSpirit", ModKind::Base, v, &src));
                }
                if let Some(v) = row.get("cooldown") {
                    db.add_mod(smod("CooldownRecovery", ModKind::Base, v, &src));
                }
                if let Some(v) = row.get("PvPDamageMultiplier") {
                    db.add_mod(smod("PvpDamageMultiplier", ModKind::More, v, &src));
                }
                if let Some(v) = row.get("storedUses") {
                    skill_data.insert("storedUses".into(), v);
                }
            }
            if se.is_trigger && disabled.is_none() {
                if triggered_by.is_some() {
                    disabled = Some("This skill is supported by more than one trigger".into());
                } else {
                    triggered_by = Some(se.id.clone());
                }
            }
            if !se.hidden {
                db.add_mod(smod("Multiplier:SupportCount", ModKind::Base, 1.0, "Support Count"));
            }
        }

        // Gem level / quality / corruption mods.
        let gem_max_level = inherited_level.map(i64::from).unwrap_or(d.authored_level as i64);
        db.add_mod(smod("GemLevel", ModKind::Base, gem_max_level as f64, if inherited_level.is_some() { "Inherited Max Level" } else { "Max Level" }));
        db.add_mod(smod("GemQuality", ModKind::Base, d.quality - d.gem_properties.iter().filter(|p| p.key == "quality").map(|p| p.value).sum::<f64>(), "Gem Quality"));
        if d.corrupted && !d.from_item && !eff.from_item && !eff.from_tree {
            db.add_mod(smod("GemCorruptionLevel", ModKind::Base, d.corrupt_level.unwrap_or(0) as f64, "Corruption"));
            cfg.skill_cond.insert("GemCorrupted".into(), true);
        }

        // `SupportedGemProperty` from the supports applied to this gem (and the actor).
        if let Some(gem) = d.gem.filter(|g| !g.has_tag("support")) {
            let mut tmp = skill_layer(player);
            let mut sc = 0.0;
            for s in &applied {
                if let Some(se) = cat.effect(&s.effect_id) {
                    let (mut u, mut h) = (Vec::new(), Vec::new());
                    merge_instance_mods(cat, &mut tmp, se, InstanceInput { level: s.level, quality: s.quality, actor_level: None, include_alt_quality: env.opts.include_alt_quality }, None, &[], &mut u, &mut h);
                    if !se.hidden {
                        sc += 1.0;
                    }
                }
            }
            tmp.add_mod(smod("Multiplier:SupportCount", ModKind::Base, sc, "Support Count"));
            let tags: Vec<&str> = gem.tags.iter().map(String::as_str).collect();
            let gi = GemInfo { name: &gem.name, tags: &tags, corrupted: d.corrupted, base_flags: None };
            let mut q = QueryConfig::new();
            q.skill_name = Some(&gem.name);
            q.gem_game_ids = Some(&cat.gem_game_ids);
            q.skill_gem = Some(&gi);
            q.slot_name = cfg.slot_name.as_deref();
            let props: Vec<GemProperty> = tmp.tabulate(Some(ModKind::List), &q, &["SupportedGemProperty"]).iter().filter_map(|r| gem_property(&r.value, r.modifier)).collect();
            for p in props.iter().filter(|p| p.keywords.first().map(String::as_str) == Some("grants_active_skill")) {
                match p.key.as_str() {
                    "level" => level += p.value as i64,
                    "quality" => quality += p.value,
                    _ => {}
                }
                let mut m = smod(&format!("GemSupport{}", upper_first(&p.key)), ModKind::Base, p.value, p.source.as_deref().unwrap_or(""));
                if let Some(t) = p.tag.clone().filter(|t| t.kind == Some(pob2_mods::TagKind::GemTag)) {
                    m = m.tag(t);
                }
                db.add_mod(m);
            }
        }
        for p in &d.gem_properties {
            let mut m = smod(&format!("GemGlobal{}", upper_first(&p.key)), ModKind::Base, p.value, p.source.as_deref().unwrap_or(""));
            if let Some(t) = p.tag.clone() {
                m = m.tag(t);
            }
            db.add_mod(m);
        }
    }

    // Effective level against the levels table (§6.2): `calcs.mergeSkillInstanceMods` runs
    // `calcLib.validateGemLevel(activeEffect)` before any level row, minion level or totem level
    // is read, so a level past the table evaluates at the clamped level (as for supports).
    let raw_level = level.max(0) as u32;
    let level_u = validate_gem_level(eff, raw_level, d.gem.map(|g| g.natural_max_level));
    if eff.level(level_u).is_none() {
        trusted = false;
        diags.push(
            Diagnostic::error("skill.level_out_of_table", CAP06, &subject, format!("{} has no level {level_u} row ({} rows defined); skill is untrustworthy", eff.id, eff.levels.len()))
                .with_data(serde_json::json!({"level": level_u, "levels": eff.levels.len()})),
        );
    } else if level_u != raw_level {
        diags.push(
            Diagnostic::info("skill.level_out_of_table", CAP06, &subject, format!("level {raw_level} has no row; the oracle evaluates level {level_u} (validateGemLevel)"))
                .with_data(serde_json::json!({"level": raw_level, "evaluated_level": level_u, "levels": eff.levels.len()})),
        );
    }

    let inp = InstanceInput { level: level_u, quality, actor_level: msk.map(|m| m.actor_level), include_alt_quality: env.opts.include_alt_quality };
    let mut instance_stats = StatTable::default();
    let mut level_row: Option<LevelRow> = None;
    if disabled.is_none() {
        let extra: Vec<(String, f64)> = cfg.with(|q| db.list(q, &["ExtraSkillStat"])).iter().filter_map(|v| Some((payload_key(v)?, payload_num(v, "value")?))).collect();
        if let Some(set) = stat_set {
            instance_stats = build_instance_stats(cat, eff, set, inp);
        }
        merge_instance_mods(cat, &mut db, eff, inp, stat_set.map(|_| ss - 1), &extra, &mut unmapped, &mut hooks);
    }
    let mut row = eff.level(level_u).cloned();
    if let (Some(r), Some(set)) = (row.as_mut(), stat_set) {
        if let Some(sl) = set.levels.get(&level_u) {
            for (k, v) in &sl.extra {
                r.values.insert(k.clone(), *v);
            }
        }
    }
    if let Some(r) = &row {
        let src = format!("Skill:{}", eff.id);
        skill_data.extend(r.get("critChance").map(|v| ("CritChance".to_string(), v)));
        for key in ["attackTime", "attackSpeedMultiplier", "cooldown", "storedUses", "soulPreventionDuration"] {
            if let Some(v) = r.get(key) {
                skill_data.insert(key.to_string(), v);
            }
        }
        if disabled.is_none() {
            if let Some(v) = r.get("reservationMultiplier") {
                db.add_mod(smod("ReservationMultiplier", ModKind::More, v, &src));
            }
            if let Some(v) = r.get("damageMultiplier") {
                db.add_mod(smod("Damage", ModKind::More, v, &src).with_flags(ModFlags::ATTACK));
            }
            if let Some(v) = r.get("PvPDamageMultiplier") {
                db.add_mod(smod("PvpDamageMultiplier", ModKind::More, v, &src));
            }
        }
        level_row = Some(r.clone());
    }

    if disabled.is_none() {
        // ExtraSkillMod.
        let extra_mods: Vec<Mod> = cfg.with(|q| db.list(q, &["ExtraSkillMod"])).into_iter().filter_map(|v| if let ModValue::List(ListPayload::Wrapped { inner, .. }) = v { Some(*inner) } else { None }).collect();
        extra_skill_mod_list.clone_from(&extra_mods);
        db.add_list(extra_mods);
        // Stages (`Multiplier:<Name>MaxStages`).
        let key: String = eff.name.split_whitespace().collect();
        let limit = cfg.with(|q| db.sum(ModKind::Base, q, &[&format!("Multiplier:{key}MaxStages")]));
        if limit > 0.0 {
            flags.insert("multiStage".into());
            let min_stage = cfg.with(|q| db.sum(ModKind::Base, q, &[&format!("Multiplier:{key}MinimumStage")]));
            let count = (d.stage_count.unwrap_or(1) as f64).max(1.0 + min_stage);
            if count > 0.0 {
                db.add_mod(smod(&format!("Multiplier:{key}Stage"), ModKind::Base, limit.min(count), "Base"));
                db.add_mod(smod(&format!("Multiplier:{key}StageAfterFirst"), ModKind::Base, (limit - 1.0).min(count - 1.0), "Base"));
            }
        }
        // SkillData (a minion skill's parent is empty: the player's `env.modDB` list first).
        let mut values = Vec::new();
        if let Some(m) = msk {
            values = cfg.with(|q| m.player.list(q, &["SkillData"]));
        }
        values.extend(cfg.with(|q| db.list(q, &["SkillData"])));
        for v in values {
            if let (Some(k), Some(n)) = (payload_key(&v), payload_num(&v, "value")) {
                skill_data.insert(k, n);
            } else if let (Some(k), Some(t)) = (payload_key(&v), payload_str(&v, "value")) {
                skill_data_str.insert(k, t);
            }
        }
    } else {
        flags.clear();
        flags.insert("disable".into());
    }

    // Minion selection (CAP-07 builds the actor).
    let listed = eff.minion_list_present || !eff.minion_list.is_empty();
    let mut minion_list: Vec<String> = if eff.name.starts_with("Spectre") && listed {
        env.doc.spectres.clone()
    } else if eff.name.starts_with("Companion") && listed {
        env.doc.beasts.clone()
    } else {
        eff.minion_list.clone()
    };
    minion_list.dedup();
    let minion = d.minion.clone().filter(|m| minion_list.contains(m)).or_else(|| minion_list.first().cloned());
    if minion.is_some() {
        flags.insert("haveMinion".into());
    }
    let display_name = match (eff.name.split_once(':'), minion.as_deref().and_then(|m| cat.monsters.get(m))) {
        (Some((prefix @ ("Spectre" | "Companion"), _)), Some(info)) => format!("{prefix}: {}", info.name),
        _ => eff.name.clone(),
    };

    // Hooks (§4.1, §8).
    hooks.sort();
    hooks.dedup();
    for h in &hooks {
        if !cat.hook_implemented(h) {
            diags.push(Diagnostic::warning("skill.unsupported_hook", CAP06, &subject, format!("behavior hook {h} is not implemented natively")).with_data(serde_json::json!({"hook": h, "group": d.group, "skill": eff.id})));
        }
    }
    unmapped.sort();
    unmapped.dedup();
    if !unmapped.is_empty() {
        diags.push(Diagnostic::info("skill.unmapped_stat", CAP06, &subject, format!("{} stat id(s) have no stat map entry (ignored, as in PoB2)", unmapped.len())).with_data(serde_json::json!({"stats": unmapped})));
    }
    if msk.is_none() && !env.opts.player_triggers && (has(&skill_types, "Triggered") || triggered_by.is_some()) {
        diags.push(Diagnostic::warning("skill.trigger_unmodelled", CAP06, &subject, "player trigger rates are not modelled (oracle parity: player triggers off)"));
    }

    let using_set = d.using_set;
    let mut skill = ActiveSkill {
        group: d.group,
        gem_index: d.gem_index,
        effect_index: d.effect_index,
        effect: eff,
        gem: d.gem,
        name_spec: d.name_spec,
        display_name,
        authored_level: d.authored_level,
        level: level_u,
        quality,
        corrupted: d.corrupted,
        from_item: d.from_item,
        slot: d.slot,
        binding: d.binding,
        using_set,
        in_env_set: using_set == env.env_set,
        include_full_dps: d.include_full_dps,
        stat_set_index: ss,
        skill_part: d.skill_part,
        stage_count: d.stage_count,
        active_count: d.active_count,
        minion,
        minion_skill_index: d.minion_skill,
        minion_list,
        skill_types,
        minion_skill_types: eff.minion_skill_types.clone(),
        skill_flags: flags,
        weapon1_flags: w1f,
        weapon2_flags: w2f,
        cfg,
        support_list: d.supports.clone(),
        supports: applied,
        superseded: d.superseded,
        rejected,
        disabled,
        skill_mod_db: db,
        extra_skill_mod_list,
        instance_stats,
        skill_data,
        skill_data_str,
        level_row,
        cast_time: eff.cast_time,
        attack_time: None,
        crit_chance: None,
        base_multiplier: None,
        damage_effectiveness: None,
        cooldown: None,
        stored_uses: None,
        duration: None,
        costs: Vec::new(),
        reservation: Reservation::default(),
        hooks,
        trusted,
        crossbow_ammo: None,
        explode_source: None,
    };
    if let Some(m) = msk {
        // `createMinionSkills`: minion flags and the summoning skill's damage effectiveness.
        for f in ["minion", "minionSkill", "haveMinion"] {
            skill.skill_flags.insert(f.into());
        }
        skill.skill_data.insert("damageEffectiveness".into(), 1.0 + m.minion_damage_effectiveness / 100.0);
    }
    let sd = |k: &str| skill.skill_data.get(k).copied();
    skill.attack_time = sd("attackTime").map(|t| t / 1000.0).or_else(|| if skill.flag("attack") { env.weapon1_attack_rate.map(|r| 1.0 / r) } else { None });
    skill.crit_chance = sd("CritChance");
    skill.base_multiplier = sd("baseMultiplier").or_else(|| skill.level_row.as_ref().and_then(|r| r.get("baseMultiplier")));
    skill.damage_effectiveness = sd("damageEffectiveness").or_else(|| skill.level_row.as_ref().and_then(|r| r.get("damageEffectiveness")));
    skill.cooldown = sd("cooldown");
    skill.stored_uses = sd("storedUses");
    skill.duration = sd("duration");
    if skill.disabled.is_none() {
        skill.costs = skill_costs(cat, &skill);
    }
    // `doActorLifeManaSpiritReservation` has no disable check: a disabled skill (e.g. a Herald
    // whose weapon restriction fails) still reserves its level-row base through the player-only
    // skill ModDB PoB leaves it with (no support or own-stat mods).
    skill.reservation = reservation(cat, &skill);
    skill
}

/// One minion skill of `createMinionSkills` (CAP-07 §6.5): level 1 or the highest level row
/// whose `levelRequirement` the minion meets, quality 0, the summoning skill's support list
/// (eligibility against the summoning skill's types, minus trigger and gem-only supports),
/// built over an empty parent — PoB builds it before the minion's ModDB is filled; offence
/// re-layers its mods over the final minion ModDB.
// @spec CAP-07#6.5, CAP-07#6.1, CAP-06#6.3, CAP-06#6.5
pub fn build_minion_skill<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, opts: &SkillOptions, summoner: &ActiveSkill<'_>, effect: &'a GrantedEffect, ctx: &MinionSkillCtx<'_>, diags: &mut Vec<Diagnostic>) -> ActiveSkill<'a> {
    let level = crate::minions::minion_skill_level(effect, ctx.actor_level);
    let d = Draft {
        group: summoner.group,
        gem_index: summoner.gem_index,
        effect_index: summoner.effect_index,
        effect,
        gem: None,
        name_spec: effect.name.clone(),
        authored_level: level,
        level: level as i64,
        quality: 0.0,
        corrupted: false,
        corrupt_level: None,
        from_item: false,
        slot: None,
        binding: summoner.binding,
        using_set: summoner.using_set,
        include_full_dps: false,
        stat_set_index: Some(1),
        skill_part: None,
        stage_count: None,
        minion: None,
        minion_skill: None,
        active_count: 1.0,
        gem_properties: Vec::new(),
        supports: summoner.support_list.clone(),
        superseded: Vec::new(),
    };
    let cond = |c: &str| ctx.player.conditions.get(c).copied().unwrap_or(false);
    let env = EnvFacts {
        env_set: summoner.using_set,
        weapon1: ctx.weapon1.map(str::to_string),
        weapon2: None,
        weapon1_attack_rate: ctx.weapon1_attack_rate,
        weapon2_is_shield: false,
        mode: [cond("Buffed"), cond("Combat"), cond("Effective")],
        doc,
        opts,
    };
    build_skill(cx, d, None, &env, None, Some(ctx), diags)
}

/// Upper-case the first letter (`key:gsub("^%l", string.upper)`).
// @spec CAP-06#6.2
fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Per-resource costs (§6.7): `base = round(levelCost / Divisor, 2) + <Res>CostBase`,
/// `final = floor(base × floor(More(SupportManaMultiplier), 4) + <Res>CostNoMult)`, then the
/// generic INC / MORE / efficiency rounding of `CalcOffence` and flat `Cost` / `<Res>Cost`.
// @spec CAP-06#6.7, CAP-06#5
pub fn skill_costs(cat: &SkillCatalog, s: &ActiveSkill<'_>) -> Vec<SkillCost> {
    let db = &s.skill_mod_db;
    s.cfg.with(|q| {
        if db.flag(q, &["HasNoCost"]) {
            return Vec::new();
        }
        let mult = floor_to(db.more(q, &["SupportManaMultiplier"]), 4);
        let mut out = Vec::new();
        for c in &cat.costs {
            let res = c.resource.as_str();
            let upfront = !res.ends_with("PerMinute");
            let percent = res.contains("Percent");
            let kind = ["Mana", "Life", "ES", "Ward", "Soul", "Rage"].into_iter().find(|k| res.starts_with(k)).unwrap_or(res);
            let level_cost = db.override_val(q, &[&format!("Base{res}CostOverride")]).and_then(|v| v.as_f64()).or_else(|| s.level_row.as_ref().and_then(|r| r.cost.get(res).copied()));
            let mut base = round(level_cost.map(|v| v / c.divisor).unwrap_or(0.0), 2);
            let no_mult = db.sum(ModKind::Base, q, &[&format!("{res}CostNoMult")]);
            let mut total_flat = 0.0;
            if upfront {
                base += db.sum(ModKind::Base, q, &[&format!("{res}CostBase")]);
                total_flat = db.sum(ModKind::Base, q, &[&format!("{res}Cost"), "Cost"]);
                if res == "Mana" && cat.skill_types.has(&s.skill_types, "ReservationBecomesCost") {
                    base += s.skill_data.get("manaReservationFlat").copied().or_else(|| s.level_row.as_ref().and_then(|r| r.get("manaReservationFlat"))).unwrap_or(0.0);
                }
            }
            let final_base = libm::floor(base * mult + no_mult);
            if base <= 0.0 && total_flat <= 0.0 && no_mult <= 0.0 && final_base <= 0.0 {
                continue;
            }
            let unaffected = kind == "Soul";
            let eff = cost_efficiency(db, q, kind);
            let mut total;
            if !unaffected {
                let more_type = db.more(q, &[&format!("{kind}Cost")]);
                let more_cost = db.more(q, &["Cost"]);
                let inc = db.sum(ModKind::Inc, q, &[&format!("{kind}Cost"), "Cost"]);
                total = final_base;
                total = if inc < 0.0 { (libm::ceil((1.0 + inc / 100.0) * total)).max(0.0) } else { (libm::floor((1.0 + inc / 100.0) * total)).max(0.0) };
                total = if more_type < 1.0 { libm::ceil(more_type * total).max(0.0) } else { libm::floor(more_type * total).max(0.0) };
                total = if more_cost < 1.0 { libm::ceil(more_cost * total).max(0.0) } else { libm::floor(more_cost * total).max(0.0) };
                total = (total / eff).max(0.0);
            } else {
                let more_type = db.more(q, &[&format!("{kind}Cost")]);
                let inc = db.sum(ModKind::Inc, q, &[&format!("{kind}Cost")]);
                total = libm::floor(base + no_mult);
                total = ((1.0 + inc / 100.0) * total).max(0.0);
                total = (more_type * total).max(0.0);
                total = (total / eff).max(0.0);
            }
            if upfront && !percent {
                total = round0(total);
            }
            total = (total + total_flat).max(0.0);
            out.push(SkillCost { resource: res.to_string(), base, final_base, total });
        }
        out
    })
}

/// `calcLib.mod(skillModList, cfg, "<Kind>CostEfficiency", "CostEfficiency")`.
// @spec CAP-06#6.7
fn cost_efficiency(db: &ModDB<'_>, q: &QueryConfig<'_>, kind: &str) -> f64 {
    let names = [format!("{kind}CostEfficiency"), "CostEfficiency".to_string()];
    let n: Vec<&str> = names.iter().map(String::as_str).collect();
    (1.0 + db.sum(ModKind::Inc, q, &n) / 100.0) * db.more(q, &n)
}

/// One pool of `doActorLifeManaSpiritReservation` (§6.6):
/// `max(round(base × mult × (100 + INC)/100 × MORE / (1 + eff/100) / effMore, dec), 0)`,
/// zero when `MORE ≤ 0` or `INC ≤ −100`.
// @spec CAP-06#6.6
pub fn reserve(base: f64, mult: f64, inc: f64, more: f64, efficiency: f64, efficiency_more: f64, decimals: u32) -> f64 {
    let b = base * mult;
    if more > 0.0 && inc > -100.0 && b != 0.0 {
        round(b * (100.0 + inc) / 100.0 * more / (1.0 + efficiency.max(-100.0) / 100.0) / efficiency_more, decimals).max(0.0)
    } else {
        0.0
    }
}

/// Base reservation of a skill (§6.6): Spirit / Mana / Life flat and percent from the level row,
/// skill data, `ExtraSpirit`, spectre / companion minion reservation, cost-as-reservation,
/// `BloodMagicReserved`, `LifeReservePercentPerSpirit` and forced values. Blasphemy's
/// per-curse reservation needs the whole skill set and is added by [`reservation_with`].
// @spec CAP-06#6.6, CAP-06#5
pub fn reservation(cat: &SkillCatalog, s: &ActiveSkill<'_>) -> Reservation {
    reservation_with(cat, s, 0.0)
}

/// `doActorLifeManaSpiritReservation` for one skill. `blasphemy_instances` is the number of
/// skills the Blasphemy skill's own support effect supports (`supportEffect.isSupporting`);
/// each adds `blasphemyReservationFlat<Pool>` to the pool's flat base. Mines multiply by
/// `activeMineCount`, `MultipleReservation` (and totems with Ancestral Bond) multiply flat by
/// `max(activeSkillCount − MinionFreeSpiritCount, 0)`, Blood Sacrament by stages + 1.
// @spec CAP-06#6.6, CAP-06#5
pub fn reservation_with(cat: &SkillCatalog, s: &ActiveSkill<'_>, blasphemy_instances: f64) -> Reservation {
    let has = |n: &str| cat.skill_types.has(&s.skill_types, n);
    let db = &s.skill_mod_db;
    let totem_ab = has("SummonsTotem") && db.flag(&QueryConfig::new(), &["AncestralBond"]);
    if !(((has("HasReservation") || s.skill_data.contains_key("SupportedByAutoexertion")) && !has("ReservationBecomesCost")) || totem_ab) {
        return Reservation::default();
    }
    let row = s.level_row.clone().unwrap_or_default();
    let get = |k: &str| s.skill_data.get(k).copied().or_else(|| row.get(k)).unwrap_or(0.0);
    s.cfg.with(|q| {
        let mult = floor_to(db.more(q, &["ReservationMultiplier"]), 4);
        let mut spirit_flat = get("spiritReservationFlat");
        let mut spirit_pct = get("spiritReservationPercent");
        if let Some(info) = s.minion.as_deref().and_then(|m| cat.monsters.get(m)) {
            if s.cfg.skill_name.starts_with("Spectre:") {
                spirit_flat = info.spectre_reservation.unwrap_or(spirit_flat);
            } else if s.cfg.skill_name.starts_with("Companion:") {
                spirit_pct = info.companion_reservation.unwrap_or(spirit_pct);
            }
        }
        spirit_flat += db.sum(ModKind::Base, q, &["ExtraSpirit"]);
        if db.flag(q, &["ManaCostGainAsReservation"]) && !row.cost.is_empty() {
            spirit_flat = db.sum(ModKind::Base, q, &["ManaCostBase"]) + row.cost.get("Mana").copied().unwrap_or(0.0);
        }
        let mut mana = (get("manaReservationFlat"), get("manaReservationPercent"));
        let mut life = (get("lifeReservationFlat"), get("lifeReservationPercent"));
        if db.flag(q, &["LifeCostGainAsReservation"]) && !row.cost.is_empty() {
            life.0 = db.sum(ModKind::Base, q, &["LifeCostBase"]) + row.cost.get("Life").copied().unwrap_or(0.0);
        }
        if has("IsBlasphemy") && blasphemy_instances > 0.0 {
            spirit_flat += s.skill_data.get("blasphemyReservationFlatSpirit").copied().unwrap_or(0.0) * blasphemy_instances;
            mana.0 += s.skill_data.get("blasphemyReservationFlatMana").copied().unwrap_or(0.0) * blasphemy_instances;
            life.0 += s.skill_data.get("blasphemyReservationFlatLife").copied().unwrap_or(0.0) * blasphemy_instances;
        }
        let mut forced: BTreeMap<String, f64> = ["Spirit", "Mana", "Life"]
            .iter()
            .flat_map(|p| [format!("{p}ReservationFlatForced"), format!("{p}ReservationPercentForced")])
            .filter_map(|k| s.skill_data.get(&k).map(|v| (k, *v)))
            .collect();
        if db.flag(q, &["BloodMagicReserved"]) {
            life = (life.0 + mana.0, life.1 + mana.1);
            mana = (0.0, 0.0);
            for kind in ["Flat", "Percent"] {
                match forced.remove(&format!("ManaReservation{kind}Forced")) {
                    Some(v) => forced.insert(format!("LifeReservation{kind}Forced"), v),
                    None => forced.remove(&format!("LifeReservation{kind}Forced")),
                };
            }
        }
        let per_spirit = db.sum(ModKind::Base, q, &["LifeReservePercentPerSpirit"]);
        if per_spirit > 0.0 {
            life.1 += spirit_flat * per_spirit + spirit_pct * per_spirit;
            spirit_flat = 0.0;
            spirit_pct = 0.0;
        }
        let mines = s.skill_data.get("activeMineCount").copied();
        let blood_sacrament = (s.cfg.skill_name == "Blood Sacrament").then(|| s.stage_count.map(f64::from)).flatten();
        let pool = |name: &str, base: (f64, f64)| {
            let names = [format!("{name}Reserved"), "Reserved".to_string()];
            let n: Vec<&str> = names.iter().map(String::as_str).collect();
            let en = [format!("{name}ReservationEfficiency"), "ReservationEfficiency".to_string()];
            let e: Vec<&str> = en.iter().map(String::as_str).collect();
            let more = db.more(q, &n);
            let inc = db.sum(ModKind::Inc, q, &n);
            let eff = db.sum(ModKind::Inc, q, &e).max(-100.0);
            let eff_more = db.more(q, &e);
            let mut flat = forced.get(&format!("{name}ReservationFlatForced")).copied().unwrap_or_else(|| reserve(base.0, mult, inc, more, eff, eff_more, 0));
            let mut percent = forced.get(&format!("{name}ReservationPercentForced")).copied().unwrap_or_else(|| reserve(base.1, mult, inc, more, eff, eff_more, 2));
            if let Some(m) = mines {
                flat *= m;
                percent *= m;
            }
            let mut count = None;
            if has("MultipleReservation") || totem_ab {
                let free = db.sum(ModKind::Base, q, &["MinionFreeSpiritCount"]);
                count = Some(s.active_count);
                flat *= (s.active_count - free).max(0.0);
            }
            if let Some(stages) = blood_sacrament {
                flat *= stages + 1.0;
                percent *= stages + 1.0;
            }
            PoolReservation { flat, percent, base_flat: base.0, base_percent: base.1, inc, more, efficiency: eff, efficiency_more: eff_more, count }
        };
        Reservation {
            spirit: pool("Spirit", (spirit_flat, spirit_pct)),
            mana: pool("Mana", mana),
            life: pool("Life", life),
            applies: true,
            multiplier: mult,
            uncancellable: db.flag(q, &["HasUncancellableReservation"]),
        }
    })
}

/// `supportEffect.isSupporting` count of a Blasphemy skill: skills of its group whose applied
/// supports include the support instance of the Blasphemy skill's own gem.
// @spec CAP-06#6.6, CAP-06#6.8
pub fn blasphemy_instances(skills: &[ActiveSkill<'_>], i: usize) -> f64 {
    let b = &skills[i];
    skills.iter().enumerate().filter(|(j, t)| *j != i && t.group == b.group && t.supports.iter().any(|sp| sp.group == b.group && sp.gem_index == b.gem_index && !sp.superseded)).count() as f64
}

// ---------------------------------------------------------------------------
// resolve_skills
// ---------------------------------------------------------------------------

/// Which socket groups' active skills [`resolve_skills_scoped`] builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillScope<'n> {
    /// Every group (PoB's active skill list).
    #[default]
    All,
    /// The main socket group plus every group whose skills could hold an own-layer mod named in
    /// the list; the other groups' skills are not built ([`SkillSet::omitted`]). Group planning,
    /// requirement rows and the group-level diagnostics are unchanged; only the per-skill build
    /// diagnostics of omitted skills are absent. Falls back to [`SkillScope::All`] whenever the
    /// omission cannot be proven exact (`scoped_groups`).
    MainAnd(&'n [&'n str]),
}

/// `resolve_skills` (CAP-06 §5): the SkillSet of one env from BuildDoc groups, CAP-05
/// equipment (granted skills, weapons) and the player ModDB (gem properties, attributes).
// @spec CAP-06#5, CAP-06#6.1, CAP-06#6.2, CAP-06#6.4, CAP-06#4.3, CAP-06#8, CAP-06#2
pub fn resolve_skills<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, eq: &EquipmentState, player: &'a ModDB<'a>, opts: &SkillOptions) -> SkillSet<'a> {
    resolve_skills_scoped(cx, doc, eq, player, opts, SkillScope::All)
}

/// `true` when `m`, or a mod it wraps (`ExtraSkillMod`-style payloads), satisfies `pred`.
// @spec CAP-09#6.2, CAP-06#6.5
fn mod_any(m: &Mod, pred: &dyn Fn(&Mod) -> bool) -> bool {
    pred(m) || matches!(&m.value, ModValue::List(ListPayload::Wrapped { inner, .. }) if mod_any(inner, pred))
}

/// `true` when a stat map entry can emit a mod satisfying `pred` (any value).
// @spec CAP-09#6.2, CAP-06#6.5
fn entry_any(e: &StatMapEntry, pred: &dyn Fn(&Mod) -> bool) -> bool {
    e.items.iter().any(|it| match it {
        StatMapItem::Mod(m) => mod_any(m, pred),
        StatMapItem::Group(g) => entry_any(g, pred),
    })
}

/// Superset test: merging any instance of `eff` (any stat set, level or quality) could add a mod
/// satisfying `pred` to a skill layer — a set-specific stat map entry or base mod that emits one,
/// or a stat the effect can carry whose global `SkillStatMap` entry emits one.
// @spec CAP-09#6.2, CAP-06#6.5
fn effect_may_add(cat: &SkillCatalog, eff: &GrantedEffect, pred: &dyn Fn(&Mod) -> bool) -> bool {
    let global = |s: &String| cat.global_stat_map.get(s).is_some_and(|e| entry_any(e, pred));
    eff.quality_stats.iter().chain(&eff.alt_quality_stats).map(|(s, _)| s).any(global)
        || eff.stat_sets.iter().any(|set| {
            set.base_mods.iter().any(|m| mod_any(m, pred)) || set.stat_map.values().any(|e| entry_any(e, pred)) || set.stats.iter().chain(set.constant_stats.iter().map(|(s, _)| s)).any(global)
        })
}

/// The groups a [`SkillScope::MainAnd`] resolution builds, or `None` (build every group) when
/// omitting the rest cannot be proven exact. A group is omitted only when none of its effects
/// can add a mod named in `names` to a skill layer, directly, wrapped, or through an emitted
/// `ExtraSkillStat` whose stat maps to one ([`effect_may_add`]); and the scope is refused when any
/// player layer holds a mod so named with tags (a parent mod's tags are evaluated against the
/// skill layer), an `ExtraSkillMod` that wraps one, an `ExtraSkillStat` whose stat maps to one,
/// or an `ExtraSupport` whose effect may add one or the `CrossbowSkill` type; or when a built
/// group may yield a `CrossbowSkill` (its ammo comes from the first matching skill of the whole
/// list). The player reads are raw layer reads, so a snapshot trace covers this decision.
// @spec CAP-09#6.2, CAP-06#5, CAP-06#6.5
fn scoped_groups<'c>(cat: &SkillCatalog, player: &ModDB<'_>, groups: &[GroupPlan<'c>], main_group: usize, names: &[&str]) -> Option<BTreeSet<usize>> {
    let effects = |g: &GroupPlan<'c>| -> Vec<&'c GrantedEffect> { g.gems.iter().flat_map(|gp| gp.effects.iter().copied()).collect() };
    let all: Vec<&GrantedEffect> = groups.iter().flat_map(effects).collect();
    let named = |m: &Mod| names.contains(&m.name.as_str());
    // A stat that some map (global, or a set map of any effect here) turns into a named mod.
    let stat_adds = |k: &str| cat.global_stat_map.get(k).is_some_and(|e| entry_any(e, &named)) || all.iter().any(|e| e.stat_sets.iter().any(|s| s.stat_map.get(k).is_some_and(|x| entry_any(x, &named))));
    let extra_stat_adds = |m: &Mod| m.name == "ExtraSkillStat" && payload_key(&m.value).is_none_or(|k| stat_adds(&k));
    let target = |m: &Mod| named(m) || extra_stat_adds(m);
    let may_add = |e: &GrantedEffect| effect_may_add(cat, e, &target);
    let crossbow_type = |t: &u32| cat.skill_types.name(*t) == Some("CrossbowSkill");
    let mut layer = Some(player);
    while let Some(l) = layer {
        for n in names {
            if l.mods(n).iter().any(|m| !m.tags.is_empty()) {
                return None;
            }
        }
        if l.mods("ExtraSkillMod").iter().any(|m| mod_any(m, &target)) {
            return None;
        }
        if l.mods("ExtraSkillStat").iter().any(extra_stat_adds) {
            return None;
        }
        for m in l.mods("ExtraSupport") {
            let ModValue::List(ListPayload::Custom(t)) = &m.value else { continue };
            let Some(id) = t.get("skillId").and_then(Lit::as_str) else { continue };
            let se = cat.effect(id).filter(|e| e.support).or_else(|| cat.effect(&format!("Support{id}")));
            if se.is_some_and(|e| may_add(e) || e.add_skill_types.iter().any(crossbow_type)) {
                return None;
            }
        }
        layer = l.parent();
    }
    let keep: BTreeSet<usize> = groups.iter().filter(|g| g.index == main_group || effects(g).into_iter().any(may_add)).map(|g| g.index).collect();
    let crossbow = |e: &GrantedEffect| cat.skill_types.has(&e.skill_types, "CrossbowSkill") || e.add_skill_types.iter().any(crossbow_type);
    if groups.iter().filter(|g| keep.contains(&g.index)).flat_map(effects).any(crossbow) {
        return None;
    }
    Some(keep)
}

/// [`resolve_skills`] building only the groups `scope` selects (see [`SkillScope`]).
// @spec CAP-06#5, CAP-09#6.2
pub fn resolve_skills_scoped<'a>(cx: &SkillContext<'a>, doc: &BuildDoc, eq: &EquipmentState, player: &'a ModDB<'a>, opts: &SkillOptions, scope: SkillScope<'_>) -> SkillSet<'a> {
    let cat = cx.catalog;
    let mut diags = Vec::new();
    let env_set = opts.weapon_set.unwrap_or_else(|| doc_weapon_set(doc)).clamp(1, 2);
    let item_set_second = doc.active_item_set().is_some_and(|s| s.use_second_weapon_set);
    let char_level = doc.character.level as f64;
    let q0 = QueryConfig::new();
    let attr = |n: &str| round0(player.val(&q0, n)).max(0.0);
    let attrs = Attributes { str: attr("Str"), dex: attr("Dex"), int: attr("Int") };
    let groups = plan_groups(cat, doc, eq, &mut diags);
    let n = groups.len();
    let main_group = (opts.main_socket_group.unwrap_or(doc.selection.main_socket_group) as usize).clamp(1, n.max(1));

    let w1 = eq.item("Weapon 1");
    let weapon1 = Some(w1.and_then(|i| i.weapon_data.as_ref()).map(|w| w.weapon_type.clone()).unwrap_or_else(|| "None".to_string()));
    let weapon1_attack_rate = w1.and_then(|i| i.weapon_data.as_ref()).map(|w| w.attack_rate);
    let weapon2 = eq.item("Weapon 2").and_then(|i| i.weapon_data.as_ref()).map(|w| w.weapon_type.clone());
    let mode = [player.conditions.get("Buffed").copied().unwrap_or(false), player.conditions.get("Combat").copied().unwrap_or(false), player.conditions.get("Effective").copied().unwrap_or(false)];
    let weapon2_is_shield = eq.item("Weapon 2").is_some_and(|i| i.item_type == "Shield");
    let env = EnvFacts { env_set, weapon1, weapon2, weapon1_attack_rate, weapon2_is_shield, mode, doc, opts };

    // Skill slots and lineage counts (`UpdateGlobalGemCountAssignments`).
    let mut group_count = 0u32;
    let mut gem_counts: BTreeMap<String, (u32, bool, Vec<usize>)> = BTreeMap::new();
    for g in groups.iter().filter(|g| g.enabled) {
        let mut counted: Option<bool> = None;
        for gp in &g.gems {
            if gp.enabled && counted.is_none() {
                if let Some(e) = gp.primary(cat).filter(|e| !e.support) {
                    counted = Some(!(gp.from_item || e.from_item || e.from_tree));
                }
            }
            if let (Some(gem), true) = (gp.gem, gp.enabled) {
                let lineage = cat.effect(&gem.granted_effect_id).is_some_and(|e| e.support && e.is_lineage);
                let e = gem_counts.entry(gem.name.clone()).or_insert((0, lineage, Vec::new()));
                e.0 += 1;
                e.2.push(g.index);
            }
        }
        if counted == Some(true) {
            group_count += 1;
        }
    }
    let slots = player.sum(ModKind::Base, &q0, &["SkillSlots"]);
    if group_count as f64 > slots {
        diags.push(Diagnostic::warning("skill.skill_slots_exceeded", CAP06, "skills", format!("{group_count} gem groups exceed {slots} skill slots")));
    }
    let max_lineage = player.sum(ModKind::Base, &q0, &["MaxLineageCount"]);
    for (name, (count, lineage, gs)) in &gem_counts {
        if *lineage && *count as f64 > max_lineage {
            diags.push(
                Diagnostic::warning("skill.lineage_limit", CAP06, name, format!("lineage support {name} is socketed {count} times (limit {max_lineage})"))
                    .with_data(serde_json::json!({"count": count, "limit": max_lineage, "groups": gs})),
            );
        }
    }

    // Supports per group, then active skills.
    let mut drafts: Vec<Draft<'a>> = Vec::new();
    let mut requirements = Vec::new();
    let mut support_sockets = [0.0_f64; 3];
    for g in &groups {
        if !(g.index == main_group || g.enabled) {
            continue;
        }
        let using_set = g.binding.using_set(item_set_second);
        let slot_name = g.slot.as_deref().map(|s| s.trim_end_matches(" Swap").to_string());
        let props = gem_property_list(player, slot_name.as_deref(), "GemProperty");
        let mut gems = g.gems.clone();
        if let Some(f) = gems.first_mut() {
            if let (true, Some(sl), Some(gem), Some(e)) = (f.from_item, f.source_level, f.gem, f.primary(cat)) {
                if using_set == env_set {
                    f.level = granted_skill_level(e, gem, sl, char_level, Some(attrs));
                }
            }
        }
        let mut list: Vec<SupportInstance> = Vec::new();
        let mut superseded: Vec<SupportInstance> = Vec::new();
        if g.source_item.is_none() {
            let mut cfg = QueryConfig::new();
            cfg.slot_name = slot_name.as_deref();
            for v in player.list(&cfg, &["ExtraSupport"]) {
                let ModValue::List(ListPayload::Custom(t)) = &v else { continue };
                let Some(id) = t.get("skillId").and_then(Lit::as_str) else { continue };
                let se = cat.effect(id).filter(|e| e.support).or_else(|| cat.effect(&format!("Support{id}")));
                if let Some(se) = se {
                    let lv = t.get("level").and_then(Lit::as_f64).unwrap_or(1.0).max(1.0) as u32;
                    list.push(SupportInstance {
                        effect_id: se.id.clone(),
                        gem_id: cat.gem_for_effect(&se.id).map(|g| g.id.clone()),
                        name: se.name.clone(),
                        group: g.index,
                        gem_index: 0,
                        authored_level: lv,
                        level: lv,
                        quality: 0.0,
                        from_item: true,
                        superseded: false,
                        level_clamped_from: None,
                    });
                }
            }
        }
        for (k, gp) in gems.iter().enumerate() {
            if !gp.enabled {
                continue;
            }
            for se in gp.effects.iter().filter(|e| e.support) {
                let mut level = gp.level as i64;
                let mut quality = gp.quality;
                if let Some(gem) = gp.gem {
                    apply_gem_mods(cat, gem, false, &props, &mut level, &mut quality);
                }
                let raw = level.max(0) as u32;
                let lv = validate_gem_level(se, raw, gp.gem.map(|g| g.natural_max_level));
                let inst = SupportInstance {
                    effect_id: se.id.clone(),
                    gem_id: gp.gem.map(|g| g.id.clone()),
                    name: gp.gem.map(|g| g.name.clone()).unwrap_or_else(|| se.name.clone()),
                    group: g.index,
                    gem_index: k + 1,
                    authored_level: gp.level,
                    level: lv,
                    quality,
                    from_item: gp.from_item,
                    superseded: false,
                    level_clamped_from: (lv != raw).then_some(raw),
                };
                if lv != raw {
                    diags.push(Diagnostic::info("skill.level_out_of_table", CAP06, format!("group {} {}", g.index, se.id), format!("support level {raw} has no row; the oracle evaluates level {lv} (validateGemLevel)")));
                }
                for l in add_best_support(cat, &mut list, inst) {
                    diags.push(
                        Diagnostic::info("skill.support_superseded", CAP06, format!("group {}", g.index), format!("{} (gem {}) is superseded by a better or same-family support", l.effect_id, l.gem_index))
                            .with_data(serde_json::json!({"support": l.effect_id, "gem": l.gem_index})),
                    );
                    superseded.push(l);
                }
            }
        }
        let mut produced = false;
        for (k, gp) in gems.iter().enumerate() {
            if !gp.enabled || gp.effects.is_empty() {
                continue;
            }
            for (ei, ae) in gp.effects.iter().enumerate() {
                let global_ok = !ae.has_global_effect || gp.enable_global.get(ei).copied().unwrap_or(false);
                if ae.support || ae.hide_from_sidebar || !global_ok {
                    continue;
                }
                produced = true;
                let mut level = gp.level as i64;
                if let Some(c) = gp.corrupt_level {
                    level = (level + c as i64).max(1);
                }
                let mut quality = gp.quality;
                let gem_properties = match gp.gem {
                    Some(gem) => apply_gem_mods(cat, gem, gp.corrupted, &props, &mut level, &mut quality),
                    None => Vec::new(),
                };
                drafts.push(Draft {
                    group: g.index,
                    gem_index: k + 1,
                    effect_index: ei + 1,
                    effect: ae,
                    gem: gp.gem,
                    name_spec: gp.name_spec.clone(),
                    authored_level: gp.level,
                    level,
                    quality,
                    corrupted: gp.corrupted,
                    corrupt_level: gp.corrupt_level,
                    from_item: gp.from_item,
                    slot: g.slot.clone(),
                    binding: g.binding,
                    using_set,
                    include_full_dps: g.include_full_dps,
                    stat_set_index: gp.stat_sets.get(&ae.id).copied(),
                    skill_part: gp.skill_part,
                    stage_count: gp.stage_count,
                    minion: gp.minion.clone(),
                    minion_skill: gp.minion_skill,
                    active_count: g.group_count.unwrap_or(gp.count) as f64,
                    gem_properties,
                    supports: list.clone(),
                    superseded: superseded.clone(),
                });
            }
            if let (Some(gem), false) = (gp.gem, gp.from_item) {
                let se = gp.primary(cat);
                let support = se.is_some_and(|e| e.support);
                let lvl = se.map(|e| validate_gem_level(e, gp.level, Some(gem.natural_max_level))).unwrap_or(gp.level);
                let req = se.and_then(|e| e.level(lvl)).map(|r| r.level_requirement).unwrap_or(0.0);
                let row = GemRequirementRow {
                    group: g.index,
                    gem_index: k + 1,
                    name: gem.name.clone(),
                    level_requirement: req,
                    str: gem_stat_requirement(req, gem.req_str, support),
                    dex: gem_stat_requirement(req, gem.req_dex, support),
                    int: gem_stat_requirement(req, gem.req_int, support),
                    melee: gem.tags.iter().any(|t| t == "melee"),
                    support_gems: false,
                };
                let unmet: Vec<&str> = [("Str", row.str, attrs.str), ("Dex", row.dex, attrs.dex), ("Int", row.int, attrs.int)].iter().filter(|(_, need, have)| need > have).map(|(n, _, _)| *n).collect();
                if !unmet.is_empty() || req > char_level {
                    diags.push(
                        Diagnostic::warning("skill.gem_requirement_unmet", CAP06, &gem.name, format!("requirements not met (level {req}, Str {}, Dex {}, Int {})", row.str, row.dex, row.int))
                            .with_data(serde_json::json!({"group": g.index, "gem": k + 1, "unmet": unmet, "level": req})),
                    );
                }
                requirements.push(row);
            }
        }
        if g.enabled {
            // `gem.supportEffect`: the last support effect `processGrantedEffect` saw (granted
            // effect, then the additional ones) of each enabled gem.
            for gp in g.gems.iter().filter(|gp| gp.enabled) {
                let support = match gp.gem {
                    Some(gem) => std::iter::once(&gem.granted_effect_id).chain(gem.additional_granted_effects.iter()).filter_map(|id| cat.effect(id)).rfind(|e| e.support),
                    None => gp.effects.iter().copied().rfind(|e| e.support),
                };
                if let Some(e) = support.filter(|e| !e.hidden) {
                    match e.color {
                        Some(1.0) => support_sockets[0] += 1.0,
                        Some(2.0) => support_sockets[1] += 1.0,
                        Some(3.0) => support_sockets[2] += 1.0,
                        _ => {}
                    }
                }
            }
        }
        if !produced && g.enabled && g.gems.iter().any(|gp| gp.enabled) {
            diags.push(Diagnostic::info("skill.no_active_skill", CAP06, format!("group {}", g.index), "enabled group produces no active skill"));
        }
    }

    requirements.push(GemRequirementRow {
        name: "Support Gems".into(),
        str: support_sockets[0] * 5.0,
        dex: support_sockets[1] * 5.0,
        int: support_sockets[2] * 5.0,
        support_gems: true,
        ..Default::default()
    });

    // Main skill.
    let main_draft = {
        let in_main: Vec<usize> = drafts.iter().enumerate().filter(|(_, d)| d.group == main_group).map(|(i, _)| i).collect();
        match groups.get(main_group - 1) {
            Some(_) if !in_main.is_empty() => {
                let authored = doc.groups().get(main_group - 1).map(|g| g.main_active_skill.max(1) as usize).unwrap_or(1);
                let pick = opts.main_active_skill.map(|a| a.max(1) as usize).unwrap_or(authored).min(in_main.len());
                Some(in_main[pick - 1])
            }
            _ => None,
        }
    };

    // Build mod lists: support-granted active skills last (they inherit levels).
    let keep = match scope {
        SkillScope::All => None,
        SkillScope::MainAnd(names) => scoped_groups(cat, player, &groups, main_group, names),
    };
    let deferred = |d: &Draft<'_>| d.gem.is_some_and(|g| cat.effect(&g.granted_effect_id).is_some_and(|e| e.support));
    let order: Vec<usize> = (0..drafts.len()).filter(|&i| !deferred(&drafts[i])).chain((0..drafts.len()).filter(|&i| deferred(&drafts[i]))).collect();
    let mut built: Vec<Option<ActiveSkill<'a>>> = (0..drafts.len()).map(|_| None).collect();
    let mut slots_d: Vec<Option<Draft<'a>>> = drafts.into_iter().map(Some).collect();
    for i in order {
        if keep.as_ref().is_some_and(|k| slots_d[i].as_ref().is_some_and(|d| !k.contains(&d.group))) {
            continue;
        }
        let Some(d) = slots_d[i].take() else { continue };
        let inherited = if deferred(&d) {
            built.iter().flatten().find(|s| s.group == d.group && !s.gem.is_some_and(|g| cat.effect(&g.granted_effect_id).is_some_and(|e| e.support)) && s.supports.iter().any(|sp| sp.gem_index == d.gem_index)).map(|s| s.level)
        } else {
            None
        };
        built[i] = Some(build_skill(cx, d, Some(player), &env, inherited, None, &mut diags));
    }
    // Omitted skills keep their full-list positions; the main group is always built.
    let omitted: Vec<usize> = built.iter().enumerate().filter(|(_, b)| b.is_none()).map(|(i, _)| i).collect();
    let mut skills: Vec<ActiveSkill<'a>> = built.into_iter().flatten().collect();
    let mut main_skill = main_draft.map(|i| i - omitted.iter().take_while(|&&o| o < i).count());
    if main_skill.is_none() {
        if let Some(e) = cat.effect(DEFAULT_SKILL_ID) {
            let d = Draft {
                group: 0,
                gem_index: 0,
                effect_index: 1,
                effect: e,
                gem: None,
                name_spec: e.name.clone(),
                authored_level: 1,
                level: 1,
                quality: 0.0,
                corrupted: false,
                corrupt_level: None,
                from_item: false,
                slot: None,
                binding: WeaponSetBinding::Both,
                using_set: env_set,
                include_full_dps: false,
                stat_set_index: Some(1),
                skill_part: None,
                stage_count: None,
                minion: None,
                minion_skill: None,
                active_count: 1.0,
                gem_properties: Vec::new(),
                supports: Vec::new(),
                superseded: Vec::new(),
            };
            skills.push(build_skill(cx, d, Some(player), &env, None, None, &mut diags));
            main_skill = Some(skills.len() - 1);
        }
    }

    for i in 0..skills.len() {
        skills[i].crossbow_ammo = crossbow_ammo_for(cat, &skills, i);
        if skills[i].has_type(cat, "IsBlasphemy") {
            let n = blasphemy_instances(&skills, i);
            skills[i].reservation = reservation_with(cat, &skills[i], n);
        }
    }

    let other_set_groups = groups
        .iter()
        .filter(|g| g.enabled && g.binding.using_set(item_set_second) != env_set && (g.source_item.is_none() || g.gems.len() > 1 || g.include_full_dps))
        .map(|g| g.index)
        .collect();
    SkillSet { skills, main_skill, weapon_set: env_set, main_socket_group: main_group, group_count, other_set_groups, requirements, diagnostics: diags, omitted }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gem::SkillTypeTable;

    /// Catalog with types Attack=1, Spell=2, Minion=6, Triggered=37, OR=73, AND=74, NOT=75.
    // @spec CAP-06#6.3
    fn cat() -> SkillCatalog {
        SkillCatalog {
            skill_types: SkillTypeTable::from_pairs(
                [("Attack", 1), ("Spell", 2), ("Minion", 6), ("Triggered", 37), ("OR", 73), ("AND", 74), ("NOT", 75)].into_iter().map(|(a, b)| (a.to_string(), b)),
            ),
            ..Default::default()
        }
    }

    /// Effect with the given types.
    // @spec CAP-06#4.1
    fn eff(id: &str, types: &[u32]) -> GrantedEffect {
        GrantedEffect { id: id.into(), name: id.into(), skill_types: types.iter().copied().collect(), ..Default::default() }
    }

    // @spec CAP-06#6.3, CAP-06#6.3.1, CAP-06#6.3.2, CAP-06#6.3.3, CAP-06#6.3.4, CAP-06#6.3.5, CAP-06#6.3.6, CAP-06#6.3.7
    #[test]
    fn eligibility_steps_in_oracle_order() {
        let c = cat();
        let spell = eff("A", &[2]);
        let types = spell.skill_types.clone();
        let t = SupportTarget { effect: &spell, has_gem: true, source_from_item: false, skill_types: &types, minion_skill_types: None, summon: None, actor_is_player: true };
        let mut sup = GrantedEffect { id: "S".into(), support: true, require_skill_types: vec![2], ..Default::default() };
        assert_eq!(can_support(&c, &sup, false, &t), Ok(()));
        let mut cbs = spell.clone();
        cbs.cannot_be_supported = true;
        assert_eq!(can_support(&c, &sup, false, &SupportTarget { effect: &cbs, ..t }), Err(IneligibleReason::CannotBeSupported));
        sup.support_gems_only = true;
        assert_eq!(can_support(&c, &sup, false, &SupportTarget { has_gem: false, ..t }), Err(IneligibleReason::SupportGemsOnly));
        sup.support_gems_only = false;
        assert_eq!(can_support(&c, &sup, true, &SupportTarget { source_from_item: true, ..t }), Err(IneligibleReason::ItemSupportOnItemSkill));
        sup.exclude_skill_types = vec![2];
        assert_eq!(can_support(&c, &sup, false, &t), Err(IneligibleReason::ExcludedType));
        sup.exclude_skill_types.clear();
        sup.is_trigger = true;
        assert_eq!(can_support(&c, &sup, false, &SupportTarget { actor_is_player: false, ..t }), Err(IneligibleReason::TriggerOnNonPlayer));
        sup.is_trigger = false;
        sup.require_skill_types = vec![1];
        assert_eq!(can_support(&c, &sup, false, &t), Err(IneligibleReason::RequiredTypeMissing));
        // Step 4: minion types count for requireSkillTypes unless ignoreMinionTypes; summon types replace.
        let minion: BTreeSet<u32> = [1].into();
        assert_eq!(can_support(&c, &sup, false, &SupportTarget { minion_skill_types: Some(&minion), ..t }), Ok(()));
        sup.ignore_minion_types = true;
        assert_eq!(can_support(&c, &sup, false, &SupportTarget { minion_skill_types: Some(&minion), ..t }), Err(IneligibleReason::RequiredTypeMissing));
        let summon: BTreeSet<u32> = [1].into();
        assert_eq!(can_support(&c, &sup, false, &SupportTarget { summon: Some((&summon, None)), ..t }), Ok(()));
        assert_eq!(IneligibleReason::RequiredTypeMissing.step(), 7);
        assert_eq!(IneligibleReason::ExcludedType.code(), "excluded_skill_type");
    }

    // @spec CAP-06#6.3, CAP-06#6.4
    #[test]
    fn support_passes_add_types_before_rechecking() {
        let mut c = cat();
        let active = eff("A", &[2]);
        // S1 needs Attack (added by S2, which comes later); S2 needs Spell and adds Attack.
        let s1 = GrantedEffect { id: "S1".into(), support: true, require_skill_types: vec![1], ..Default::default() };
        let s2 = GrantedEffect { id: "S2".into(), support: true, require_skill_types: vec![2], add_skill_types: vec![1], ..Default::default() };
        let s3 = GrantedEffect { id: "S3".into(), support: true, require_skill_types: vec![6], ..Default::default() };
        c.effects.insert("S1".into(), s1.clone());
        let types = active.skill_types.clone();
        let t = SupportTarget { effect: &active, has_gem: true, source_from_item: false, skill_types: &types, minion_skill_types: None, summon: None, actor_is_player: true };
        let el = support_passes(&c, &[(&s1, false), (&s2, false), (&s3, false)], &t);
        assert_eq!(el.applied, vec![0, 1]);
        assert_eq!(el.rejected, vec![(2, IneligibleReason::RequiredTypeMissing)]);
        assert!(el.skill_types.contains(&1));
    }

    /// Support instance shorthand.
    // @spec CAP-06#6.4
    fn inst(id: &str, gem_index: usize, level: u32, quality: f64) -> SupportInstance {
        SupportInstance { effect_id: id.into(), gem_id: None, name: id.into(), group: 1, gem_index, authored_level: level, level, quality, from_item: false, superseded: false, level_clamped_from: None }
    }

    // @spec CAP-06#6.4
    #[test]
    fn precedence_same_effect_family_and_plus_version() {
        let mut c = cat();
        let mut a = eff("FamI", &[]);
        a.gem_family = vec!["Fam".into()];
        let mut b = eff("FamII", &[]);
        b.gem_family = vec!["Fam".into()];
        let plus = GrantedEffect { id: "Plus".into(), plus_version_of: Some("Base".into()), ..Default::default() };
        for e in [a, b, plus, eff("Base", &[]), eff("X", &[])] {
            c.effects.insert(e.id.clone(), e);
        }
        let mut list = Vec::new();
        assert!(add_best_support(&c, &mut list, inst("X", 1, 1, 0.0)).is_empty());
        // Same effect: higher level wins, then quality; ties keep the first.
        let l = add_best_support(&c, &mut list, inst("X", 2, 1, 10.0));
        assert_eq!((l[0].gem_index, list[0].gem_index), (1, 2));
        let l = add_best_support(&c, &mut list, inst("X", 3, 1, 10.0));
        assert_eq!((l[0].gem_index, list[0].gem_index), (3, 2));
        assert!(l[0].superseded);
        // Shared family: the later replaces the earlier.
        add_best_support(&c, &mut list, inst("FamII", 4, 1, 0.0));
        let l = add_best_support(&c, &mut list, inst("FamI", 5, 1, 0.0));
        assert_eq!(l[0].effect_id, "FamII");
        assert!(list.iter().any(|s| s.effect_id == "FamI"));
        // plusVersionOf: the plus version always wins, in either order.
        add_best_support(&c, &mut list, inst("Base", 6, 1, 0.0));
        let l = add_best_support(&c, &mut list, inst("Plus", 7, 1, 0.0));
        assert_eq!(l[0].effect_id, "Base");
        let l = add_best_support(&c, &mut list, inst("Base", 8, 5, 0.0));
        assert_eq!(l[0].effect_id, "Base");
        assert_eq!(list.iter().filter(|s| s.effect_id == "Plus").count(), 1);
    }

    // @spec CAP-06#6.1, CAP-06#4.2
    #[test]
    fn weapon_set_bindings() {
        assert_eq!(WeaponSetBinding::from_flags(true, true), WeaponSetBinding::Both);
        assert_eq!(WeaponSetBinding::from_flags(false, false), WeaponSetBinding::Both);
        assert_eq!(WeaponSetBinding::from_flags(false, true), WeaponSetBinding::Set2);
        assert_eq!(WeaponSetBinding::from_flags(true, false).using_set(true), 1);
        assert_eq!(WeaponSetBinding::Both.using_set(true), 2);
        assert_eq!(WeaponSetBinding::Both.using_set(false), 1);
        assert_eq!(slot_weapon_set("Weapon 1"), Some(1));
        assert_eq!(slot_weapon_set("Weapon 2 Swap"), Some(2));
        assert_eq!(slot_weapon_set("Helmet"), None);
    }

    // @spec CAP-06#6.6
    #[test]
    fn reservation_pool_formula() {
        assert_eq!(reserve(30.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0), 30.0);
        assert_eq!(reserve(30.0, 1.5, 0.0, 1.0, 0.0, 1.0, 0), 45.0);
        assert_eq!(reserve(30.0, 1.0, 0.0, 1.0, 50.0, 1.0, 0), 20.0);
        assert_eq!(reserve(30.0, 1.0, -100.0, 1.0, 0.0, 1.0, 0), 0.0);
        assert_eq!(reserve(30.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0), 0.0);
        assert_eq!(reserve(25.0, 1.0, 10.0, 1.0, 0.0, 1.0, 2), 27.5);
        assert_eq!(upper_first("level"), "Level");
    }
}
