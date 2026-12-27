//! Skill resolution for one env (docs/specs/CAP-06): socket groups (BuildDoc, item-granted
//! skills from CAP-05, weapon-set binding) → active skills with effective gem levels and
//! qualities, support eligibility (`canGrantedEffectSupportActiveSkill`, CAP-06 §6.3) and
//! precedence (`addBestSupport`, §6.4), stat set selection, skill types / flags / query config,
//! and a per-skill ModDB layered over the player ModDB (`buildActiveSkillModList`), plus base
//! costs, cast / attack time, crit chance, cooldown, duration and base reservation.
//!
//! Everything is data-driven from the [`SkillCatalog`]; the only skill named in code is the
//! oracle's default `MeleeUnarmedPlayer` main skill (§6.1).

mod active;
mod groups;
mod resolve;
mod stat_map;
mod supports;
mod weapon_sets;

pub use active::{build_minion_skill, MinionSkillCtx};
pub use resolve::{resolve_skills, resolve_skills_scoped, SkillScope};
pub(crate) use resolve::{build_gem_list, resolve_skills_scoped_with_bounds, resolve_skills_sweep, GrantedAttrBounds};
pub use stat_map::{
    blasphemy_instances, crossbow_ammo_for, reservation, reservation_with, reserve, skill_costs,
    CrossbowAmmo, PoolReservation, Reservation, SkillCost,
};
pub(crate) use stat_map::payload_str;
pub use supports::{
    add_best_support, apply_gem_mods, can_support, gem_property_list, support_passes, Eligibility,
    GemProperty, IneligibleReason, SupportInstance, SupportTarget,
};
pub(crate) use supports::gem_property;
pub use weapon_sets::{main_group_weapon_set, slot_weapon_set, WeaponSetBinding};

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_mods::{GemInfo, KeywordFlags, Mod, ModDB, ModFlags, QueryConfig};

use crate::constants::GameData;
use crate::gem::{GemData, GrantedEffect, LevelRow, SkillCatalog, StatTable};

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
    pub fn with<R>(&self, f: impl FnOnce(&QueryConfig<'_>) -> R) -> R {
        let mut tbuf = [""; 24];
        let tvec: Vec<&str>;
        let tags: &[&str] = if self.gem_tags.len() <= tbuf.len() {
            for (i, s) in self.gem_tags.iter().enumerate() {
                tbuf[i] = s.as_str();
            }
            &tbuf[..self.gem_tags.len()]
        } else {
            tvec = self.gem_tags.iter().map(String::as_str).collect();
            &tvec
        };
        let mut bbuf = [""; 24];
        let bvec: Vec<&str>;
        let bf: &[&str] = if self.base_flags.len() <= bbuf.len() {
            for (i, s) in self.base_flags.iter().enumerate() {
                bbuf[i] = s.as_str();
            }
            &bbuf[..self.base_flags.len()]
        } else {
            bvec = self.base_flags.iter().map(String::as_str).collect();
            &bvec
        };
        let gem = self.gem_name.as_deref().map(|n| GemInfo { name: n, tags, corrupted: self.gem_corrupted, base_flags: Some(bf) });
        let mut q = QueryConfig::new().with_flags(self.flags).with_keywords(self.keyword_flags);
        q.skill_name = Some(&self.skill_name);
        q.summon_skill_name = self.summon_skill_name.as_deref();
        q.skill_id = Some(&self.skill_id);
        q.skill_types = &self.skill_types;
        q.skill_gem = gem.as_ref();
        q.base_flags = bf;
        q.skill_part = self.skill_part;
        q.slot_name = self.slot_name.as_deref();
        q.skill_cond = Some(&self.skill_cond);
        q.skill_dist = self.skill_dist;
        q.gem_game_ids = self.gem_game_ids.as_deref();
        f(&q)
    }
}

/// `skill_data_str` key: the only ailment a `fakeHit` skill inflicts.
pub const FAKE_HIT_AILMENT: &str = "fakeHitAilment";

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
    /// `activeSkill.skillData` string entries, plus [`FAKE_HIT_AILMENT`].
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

/// Owned snapshot of a resolved [`ActiveSkill`] (post-`split_global_effects`), instantiated over
/// any `&ModDB` via [`ModDB::clone_with_parent`] in ~1–2 µs instead of re-running
/// `resolve_skills_sweep` / `create_minion_main_skill`.
#[derive(Debug, Clone)]
pub(crate) struct CachedActiveSkill {
    pub group: usize,
    pub gem_index: usize,
    pub effect_index: usize,
    pub effect_id: String,
    pub gem_id: Option<String>,
    pub name_spec: String,
    pub display_name: String,
    pub authored_level: u32,
    pub level: u32,
    pub quality: f64,
    pub corrupted: bool,
    pub from_item: bool,
    pub slot: Option<String>,
    pub binding: WeaponSetBinding,
    pub using_set: u8,
    pub in_env_set: bool,
    pub include_full_dps: bool,
    pub stat_set_index: usize,
    pub skill_part: Option<u32>,
    pub stage_count: Option<u32>,
    pub active_count: f64,
    pub minion: Option<String>,
    pub minion_skill_index: Option<u32>,
    pub minion_list: Vec<String>,
    pub skill_types: BTreeSet<u32>,
    pub minion_skill_types: Option<BTreeSet<u32>>,
    pub skill_flags: BTreeSet<String>,
    pub weapon1_flags: ModFlags,
    pub weapon2_flags: ModFlags,
    pub cfg: SkillCfg,
    pub support_list: Vec<SupportInstance>,
    pub supports: Vec<SupportInstance>,
    pub superseded: Vec<SupportInstance>,
    pub rejected: Vec<(SupportInstance, IneligibleReason)>,
    pub disabled: Option<String>,
    pub skill_mod_db: ModDB<'static>,
    pub extra_skill_mod_list: Vec<Mod>,
    pub instance_stats: StatTable,
    pub skill_data: BTreeMap<String, f64>,
    pub skill_data_str: BTreeMap<String, String>,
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
    pub hooks: Vec<String>,
    pub trusted: bool,
    pub crossbow_ammo: Option<CrossbowAmmo>,
    pub explode_source: Option<String>,
}

impl CachedActiveSkill {
    /// Capture an owned snapshot of `s` (detaching its `skill_mod_db` parent).
    pub(crate) fn from_active(s: &ActiveSkill<'_>) -> Self {
        let mut skill_mod_db = s.skill_mod_db.clone_with_parent(None);
        skill_mod_db.set_traced(false);
        skill_mod_db.freeze();
        Self {
            group: s.group,
            gem_index: s.gem_index,
            effect_index: s.effect_index,
            effect_id: s.effect.id.clone(),
            gem_id: s.gem.map(|g| g.id.clone()),
            name_spec: s.name_spec.clone(),
            display_name: s.display_name.clone(),
            authored_level: s.authored_level,
            level: s.level,
            quality: s.quality,
            corrupted: s.corrupted,
            from_item: s.from_item,
            slot: s.slot.clone(),
            binding: s.binding,
            using_set: s.using_set,
            in_env_set: s.in_env_set,
            include_full_dps: s.include_full_dps,
            stat_set_index: s.stat_set_index,
            skill_part: s.skill_part,
            stage_count: s.stage_count,
            active_count: s.active_count,
            minion: s.minion.clone(),
            minion_skill_index: s.minion_skill_index,
            minion_list: s.minion_list.clone(),
            skill_types: s.skill_types.clone(),
            minion_skill_types: s.minion_skill_types.clone(),
            skill_flags: s.skill_flags.clone(),
            weapon1_flags: s.weapon1_flags,
            weapon2_flags: s.weapon2_flags,
            cfg: s.cfg.clone(),
            support_list: s.support_list.clone(),
            supports: s.supports.clone(),
            superseded: s.superseded.clone(),
            rejected: s.rejected.clone(),
            disabled: s.disabled.clone(),
            skill_mod_db,
            extra_skill_mod_list: s.extra_skill_mod_list.clone(),
            instance_stats: s.instance_stats.clone(),
            skill_data: s.skill_data.clone(),
            skill_data_str: s.skill_data_str.clone(),
            level_row: s.level_row.clone(),
            cast_time: s.cast_time,
            attack_time: s.attack_time,
            crit_chance: s.crit_chance,
            base_multiplier: s.base_multiplier,
            damage_effectiveness: s.damage_effectiveness,
            cooldown: s.cooldown,
            stored_uses: s.stored_uses,
            duration: s.duration,
            costs: s.costs.clone(),
            reservation: s.reservation,
            hooks: s.hooks.clone(),
            trusted: s.trusted,
            crossbow_ammo: s.crossbow_ammo.clone(),
            explode_source: s.explode_source.clone(),
        }
    }

    /// Lightweight [`Self::instantiate`] for `offence_on_ex(..., skip_display = true)` sweeps:
    /// omits display/diagnostic/support-list fields that `offence_on_ex` never reads when
    /// `skip_display` is `true` (retaining `supports` only for totem skills).
    pub(crate) fn instantiate_for_offence<'a>(&self, cat: &'a SkillCatalog, parent: Option<&'a ModDB<'a>>) -> Option<ActiveSkill<'a>> {
        let effect = cat.effect(&self.effect_id)?;
        let gem = match &self.gem_id {
            Some(id) => Some(cat.gem(id)?),
            None => None,
        };
        let need_supports = self.skill_flags.contains("totem");
        Some(ActiveSkill {
            group: self.group,
            gem_index: self.gem_index,
            effect_index: self.effect_index,
            effect,
            gem,
            name_spec: String::new(),
            display_name: String::new(),
            authored_level: self.authored_level,
            level: self.level,
            quality: self.quality,
            corrupted: self.corrupted,
            from_item: self.from_item,
            slot: None,
            binding: self.binding,
            using_set: self.using_set,
            in_env_set: self.in_env_set,
            include_full_dps: self.include_full_dps,
            stat_set_index: self.stat_set_index,
            skill_part: self.skill_part,
            stage_count: self.stage_count,
            active_count: self.active_count,
            minion: self.minion.clone(),
            minion_skill_index: self.minion_skill_index,
            minion_list: Vec::new(),
            skill_types: self.skill_types.clone(),
            minion_skill_types: None,
            skill_flags: self.skill_flags.clone(),
            weapon1_flags: self.weapon1_flags,
            weapon2_flags: self.weapon2_flags,
            cfg: self.cfg.clone(),
            support_list: Vec::new(),
            supports: if need_supports { self.supports.clone() } else { Vec::new() },
            superseded: Vec::new(),
            rejected: Vec::new(),
            disabled: self.disabled.clone(),
            skill_mod_db: self.skill_mod_db.clone_with_parent(parent),
            extra_skill_mod_list: Vec::new(),
            instance_stats: StatTable::default(),
            skill_data: self.skill_data.clone(),
            skill_data_str: self.skill_data_str.clone(),
            level_row: self.level_row.clone(),
            cast_time: self.cast_time,
            attack_time: self.attack_time,
            crit_chance: self.crit_chance,
            base_multiplier: self.base_multiplier,
            damage_effectiveness: self.damage_effectiveness,
            cooldown: self.cooldown,
            stored_uses: self.stored_uses,
            duration: self.duration,
            costs: Vec::new(),
            reservation: self.reservation,
            hooks: self.hooks.clone(),
            trusted: self.trusted,
            crossbow_ammo: self.crossbow_ammo.clone(),
            explode_source: self.explode_source.clone(),
        })
    }

    /// Instantiate an [`ActiveSkill`] borrowing `cat` and `parent` via COW `ModDB::clone_with_parent`.
    pub(crate) fn instantiate<'a>(&self, cat: &'a SkillCatalog, parent: Option<&'a ModDB<'a>>) -> Option<ActiveSkill<'a>> {
        let effect = cat.effect(&self.effect_id)?;
        let gem = match &self.gem_id {
            Some(id) => Some(cat.gem(id)?),
            None => None,
        };
        Some(ActiveSkill {
            group: self.group,
            gem_index: self.gem_index,
            effect_index: self.effect_index,
            effect,
            gem,
            name_spec: self.name_spec.clone(),
            display_name: self.display_name.clone(),
            authored_level: self.authored_level,
            level: self.level,
            quality: self.quality,
            corrupted: self.corrupted,
            from_item: self.from_item,
            slot: self.slot.clone(),
            binding: self.binding,
            using_set: self.using_set,
            in_env_set: self.in_env_set,
            include_full_dps: self.include_full_dps,
            stat_set_index: self.stat_set_index,
            skill_part: self.skill_part,
            stage_count: self.stage_count,
            active_count: self.active_count,
            minion: self.minion.clone(),
            minion_skill_index: self.minion_skill_index,
            minion_list: self.minion_list.clone(),
            skill_types: self.skill_types.clone(),
            minion_skill_types: self.minion_skill_types.clone(),
            skill_flags: self.skill_flags.clone(),
            weapon1_flags: self.weapon1_flags,
            weapon2_flags: self.weapon2_flags,
            cfg: self.cfg.clone(),
            support_list: self.support_list.clone(),
            supports: self.supports.clone(),
            superseded: self.superseded.clone(),
            rejected: self.rejected.clone(),
            disabled: self.disabled.clone(),
            skill_mod_db: self.skill_mod_db.clone_with_parent(parent),
            extra_skill_mod_list: self.extra_skill_mod_list.clone(),
            instance_stats: self.instance_stats.clone(),
            skill_data: self.skill_data.clone(),
            skill_data_str: self.skill_data_str.clone(),
            level_row: self.level_row.clone(),
            cast_time: self.cast_time,
            attack_time: self.attack_time,
            crit_chance: self.crit_chance,
            base_multiplier: self.base_multiplier,
            damage_effectiveness: self.damage_effectiveness,
            cooldown: self.cooldown,
            stored_uses: self.stored_uses,
            duration: self.duration,
            costs: self.costs.clone(),
            reservation: self.reservation,
            hooks: self.hooks.clone(),
            trusted: self.trusted,
            crossbow_ammo: self.crossbow_ammo.clone(),
            explode_source: self.explode_source.clone(),
        })
    }
}

impl ActiveSkill<'_> {
    /// `skillTypes[SkillType.<name>]`.
    pub fn has_type(&self, cat: &SkillCatalog, name: &str) -> bool {
        cat.skill_types.has(&self.skill_types, name)
    }

    /// `skillFlags[name]`.
    pub fn flag(&self, name: &str) -> bool {
        self.skill_flags.contains(name)
    }

    /// Applied support effect ids.
    pub fn support_ids(&self) -> Vec<&str> {
        self.supports.iter().map(|s| s.effect_id.as_str()).collect()
    }

    /// Cost of one resource, if the skill has it.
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
#[derive(Debug, Clone, Default)]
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
    pub fn main(&self) -> Option<&ActiveSkill<'a>> {
        self.main_skill.and_then(|i| self.skills.get(i))
    }

    /// Active skills of a 1-based group, in creation order.
    pub fn group(&self, group: usize) -> Vec<&ActiveSkill<'a>> {
        self.skills.iter().filter(|s| s.group == group).collect()
    }

    /// Diagnostics with this code.
    pub fn diagnostics_with(&self, code: &str) -> Vec<&Diagnostic> {
        self.diagnostics.iter().filter(|d| d.code == code).collect()
    }

    /// `true` when the env has a paired other-weapon-set env (`env.weaponSetEnvs`): some
    /// enabled group bound to the other set is more than a bare default attack.
    pub fn has_paired_env(&self) -> bool {
        !self.other_set_groups.is_empty()
    }

    /// `replaceWeaponSetActiveSkills(env, weaponSetEnv, otherSet)`: every group of this set
    /// bound to `other.weapon_set` is replaced, at its first position, by that group's skills
    /// built in the paired env `other` (their skill ModDBs keep the other set's player as
    /// parent). Replaced skills are marked `in_env_set = false` — their actor is the paired
    /// env's player, so they buff / debuff here but reserve only with
    /// `reservesInAllWeaponSets`.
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

#[cfg(test)]
mod tests {
    use super::*;
    use super::stat_map::upper_first;
    use crate::gem::SkillTypeTable;

    /// Catalog with types Attack=1, Spell=2, Minion=6, Triggered=37, OR=73, AND=74, NOT=75.
    fn cat() -> SkillCatalog {
        SkillCatalog {
            skill_types: SkillTypeTable::from_pairs(
                [("Attack", 1), ("Spell", 2), ("Minion", 6), ("Triggered", 37), ("OR", 73), ("AND", 74), ("NOT", 75)].into_iter().map(|(a, b)| (a.to_string(), b)),
            ),
            ..Default::default()
        }
    }

    /// Effect with the given types.
    fn eff(id: &str, types: &[u32]) -> GrantedEffect {
        GrantedEffect { id: id.into(), name: id.into(), skill_types: types.iter().copied().collect(), ..Default::default() }
    }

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
    fn inst(id: &str, gem_index: usize, level: u32, quality: f64) -> SupportInstance {
        SupportInstance { effect_id: id.into(), gem_id: None, name: id.into(), group: 1, gem_index, authored_level: level, level, quality, from_item: false, superseded: false, level_clamped_from: None }
    }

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

    #[test]
    fn aura_triggered_skill_skips_trigger_unmodelled_warning() {
        use std::collections::BTreeMap;
        use std::sync::OnceLock;
        use super::active::build_skill;
        use super::groups::{Draft, EnvFacts};
        use crate::config::ConfigSchema;
        use crate::constants::{CombatData, GameData, MinionTables};
        use crate::gem::LevelRow;

        let catalog = SkillCatalog {
            skill_types: SkillTypeTable::from_pairs(
                [("Spell", 2), ("Triggered", 37), ("Aura", 38), ("OR", 73), ("AND", 74), ("NOT", 75)].into_iter().map(|(a, b)| (a.to_string(), b)),
            ),
            ..Default::default()
        };
        let game = GameData {
            pob_model: false,
            inevitable_crit_bonus_per_reroll: 0.0,
            charm_empowerments: BTreeMap::new(),
            pack_hash: String::new(),
            game_version: String::new(),
            character: BTreeMap::new(),
            game: BTreeMap::new(),
            misc: BTreeMap::new(),
            weapon_types: BTreeMap::new(),
            monster_accuracy: Vec::new(),
            bases: BTreeMap::new(),
            runes: BTreeMap::new(),
            classes: BTreeMap::new(),
            config: ConfigSchema::new(Vec::new(), Vec::new()),
            combat: CombatData::default(),
            minion: MinionTables::default(),
            init_db_cache: [const { OnceLock::new() }; 16],
        };
        let cx = SkillContext { catalog: &catalog, game: &game };
        let doc = pob2_model::BuildDoc::empty(pob2_model::SourceFormat::Xml, "1_0");
        let opts = SkillOptions::default(); // player_triggers == false
        let env = EnvFacts { env_set: 1, weapon1: None, weapon2: None, weapon1_attack_rate: None, weapon2_is_shield: false, mode: [true, true, true], doc: &doc, opts: &opts };

        let make_eff = |id: &str, types: &[u32]| {
            let mut e = eff(id, types);
            e.levels.insert(1, LevelRow::default());
            e
        };
        fn make_draft(group: usize, effect: &GrantedEffect) -> Draft<'_> {
            Draft {
                group,
                gem_index: 1,
                effect_index: 1,
                effect,
                gem: None,
                name_spec: effect.name.clone(),
                authored_level: 1,
                level: 1,
                quality: 0.0,
                corrupted: false,
                corrupt_level: None,
                from_item: false,
                slot: None,
                binding: WeaponSetBinding::Both,
                using_set: 1,
                include_full_dps: false,
                stat_set_index: None,
                skill_part: None,
                stage_count: None,
                minion: None,
                minion_skill: None,
                active_count: 1.0,
                gem_properties: Vec::new(),
                supports: Vec::new(),
                superseded: Vec::new(),
            }
        }

        let aura_curse = make_eff("TemporalChainsPlayer", &[2, 37, 38]);
        let mut aura_diags = Vec::new();
        build_skill(&cx, make_draft(9, &aura_curse), None, &env, None, None, &mut aura_diags);
        assert!(
            !aura_diags.iter().any(|d| d.code == "skill.trigger_unmodelled"),
            "Aura+Triggered (Blasphemy curse) must not emit skill.trigger_unmodelled: {aura_diags:?}"
        );

        let triggered_spell = make_eff("ChaosFrogExplosionPlayer", &[2, 37]);
        let mut trig_diags = Vec::new();
        build_skill(&cx, make_draft(2, &triggered_spell), None, &env, None, None, &mut trig_diags);
        assert!(
            trig_diags.iter().any(|d| d.code == "skill.trigger_unmodelled"),
            "Triggered non-Aura player skill must still emit skill.trigger_unmodelled: {trig_diags:?}"
        );
    }
}
