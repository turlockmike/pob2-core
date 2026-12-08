//! CAP-08 Phase 1 pipeline: environment setup and the player stages of `calcs.perform` that
//! precede `calcs.defence` (docs/specs/CAP-08 §6.1 stages 1, 3–6, 13, 15; §6.2).
//!
//! [`init_env`] is the player/enemy part of PoB2 `calcs.initEnv`: class base attributes, the
//! common `calcs.initModDB` mods, per-level Life / Mana / Accuracy, resistance penalty, config
//! mods, the item ModDB merge (from a CAP-05 [`EquipmentState`]), item-granted passives, the
//! allocated tree mods (keystones as `Keystone` markers) and the quiver / amulet bonus-effect
//! re-scaling. [`perform`] runs keystone merges, slot bonus effects, flask and charm buffs
//! (`CharmLimit`, `EmptyCharms`), attributes and their bonuses, requirements, charges, the misc
//! buffs that touch Phase 1 outputs, and then [`crate::defence::defence`]. Skills are CAP-06:
//! the only skill input is the optional [`MainSkillFacts`] that drives PoB's combat conditions.
//! Every rounding happens at the same point and with the same primitive as in PoB2.


mod buffs;
mod enemy;
mod init;
mod pools;

pub use buffs::{charges, curse_limits, merge_keystones, misc_buffs};
pub(crate) use buffs::{merge_buff, misc_buffs_non_wither, misc_buffs_wither, payload_mod, same_params};
pub(crate) use enemy::enemy_modifier_mods;
pub use init::{init_env, init_mod_db, init_mod_db_for};
pub(crate) use init::{build_init_env_cache, build_plain_jewel_init_cache, init_env_cached, init_env_cached_ex, lua_coerce, lua_num, sourced, InitEnvCache, PlainJewelInitCache};
pub use pools::{actor_weapon_conditions, attribs_conditions, calculate_attributes, requirements};
pub(crate) use pools::{attribs_bonuses, attribs_bonuses_scoped, attribs_bonuses_traced, attribs_conditions_pre, buff_radii};

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use pob2_mods::{ActorCtx, Mod, ModDB, ModKind, QueryConfig};

use buffs::{extra_auras, flask_outputs, merge_charms, merge_flasks};
use enemy::{apply_enemy_modifiers, slot_bonus_effects};

use crate::config::ConfigContext;
use crate::constants::{GameData, RulesVersion};
use crate::equipment::{EquipmentState, EquippedSlot};
use crate::tree::{NodeInput, TreeInput};
use crate::CAP08;

/// Buff mode (`calcsInput.misc_buffMode`; the main env always uses `Effective`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuffMode {
    Unbuffed,
    Buffed,
    Combat,
    #[default]
    Effective,
}

impl BuffMode {
    /// `(mode_buffs, mode_combat, mode_effective)`.
    // @spec CAP-08#4
    pub fn flags(self) -> (bool, bool, bool) {
        match self {
            BuffMode::Unbuffed => (false, false, false),
            BuffMode::Buffed => (true, false, false),
            BuffMode::Combat => (true, true, false),
            BuffMode::Effective => (true, true, true),
        }
    }
}

/// Main-skill facts from CAP-06 that PoB reads while setting combat conditions
/// (`actor.mainSkill.skillFlags` / `skillTypes`). `None` in [`PerformOptions`] = no main skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MainSkillFacts {
    pub attack: bool,
    pub spell: bool,
    pub hit: bool,
    pub minion: bool,
    pub duration: bool,
    pub totem: bool,
    pub trap: bool,
    pub mine: bool,
    pub triggered: bool,
    pub movement: bool,
    pub channel: bool,
    pub vaal: bool,
    pub bear: bool,
    pub wolf: bool,
    pub wyvern: bool,
}

/// Evaluation options of the Phase 1 pipeline.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PerformOptions {
    pub buff_mode: BuffMode,
    pub main_skill: Option<MainSkillFacts>,
    /// `hasActiveSkillExposureSource` per element (Fire, Cold, Lightning): an active skill can
    /// apply that exposure (CAP-06 skill set; all false without skills).
    pub skill_exposure: [bool; 3],
    /// Distinct skill-type counts of the skill list (`None` = no skill set, Phase 1).
    pub skill_type_counts: Option<SkillTypeCounts>,
    /// Ruleset override (`None` = inferred from pack `game_version`).
    pub rules: Option<RulesVersion>,
}

/// Distinct granted-effect counts over `env.player.activeSkillList` that `calcs.perform` stores
/// as player multipliers in its skill loop (CAP-08 §6.1): `PersistentMinionTypes` (skills with
/// `SkillType.Minion` and `SkillType.Persistent`, e.g. read by Muster), `AmmoTypes`
/// (`CrossbowAmmoSkill`) and `GrenadeTypes` (`Grenade`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SkillTypeCounts {
    pub persistent_minion_types: f64,
    pub undead_minion_types: f64,
    pub ammo_types: f64,
    pub grenade_types: f64,
}

/// Deterministic FxHash over UTF-8 bytes for `Output` open-addressed lookup.
// @spec CAP-08#5
#[inline]
fn fx_hash_output(s: &str) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let bytes = s.as_bytes();
    let mut hash = 0u64;
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        let word = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut word = 0u64;
        for (i, &b) in rem.iter().enumerate() {
            word |= (b as u64) << (i * 8);
        }
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
    }
    hash ^ (bytes.len() as u64)
}

#[derive(Clone)]
struct OutputInner {
    entries: Vec<Option<(u64, Cow<'static, str>, f64)>>,
    len: usize,
}

impl OutputInner {
    // @spec CAP-08#5
    fn with_capacity(cap: usize) -> Self {
        let cap = cap.next_power_of_two().max(64);
        Self { entries: vec![None; cap], len: 0 }
    }

    // @spec CAP-08#5
    #[inline]
    fn get_with_hash(&self, hash: u64, key: &str) -> Option<f64> {
        let mask = self.entries.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            match &self.entries[idx] {
                Some((h, k, v)) => {
                    if *h == hash && k.as_ref() == key {
                        return Some(*v);
                    }
                }
                None => return None,
            }
            idx = (idx + 1) & mask;
        }
    }

    // @spec CAP-08#5
    fn grow(&mut self) {
        let new_cap = (self.entries.len() * 2).max(128);
        let mut new_entries: Vec<Option<(u64, Cow<'static, str>, f64)>> = vec![None; new_cap];
        let mask = new_cap - 1;
        for (h, k, v) in self.entries.drain(..).flatten() {
            let mut idx = (h as usize) & mask;
            while new_entries[idx].is_some() {
                idx = (idx + 1) & mask;
            }
            new_entries[idx] = Some((h, k, v));
        }
        self.entries = new_entries;
    }

    // @spec CAP-08#5
    #[inline]
    fn set_with_hash_cow(&mut self, hash: u64, key: Cow<'static, str>, v: f64) {
        if (self.len + 1) * 10 >= self.entries.len() * 7 {
            self.grow();
        }
        let mask = self.entries.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            match &mut self.entries[idx] {
                Some((h, k, val)) => {
                    if *h == hash && k.as_ref() == key.as_ref() {
                        *val = v;
                        return;
                    }
                }
                slot @ None => {
                    *slot = Some((hash, key, v));
                    self.len += 1;
                    return;
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    // @spec CAP-08#5
    #[inline]
    fn set_with_hash_str(&mut self, hash: u64, key: &str, v: f64) {
        if (self.len + 1) * 10 >= self.entries.len() * 7 {
            self.grow();
        }
        let mask = self.entries.len() - 1;
        let mut idx = (hash as usize) & mask;
        loop {
            match &mut self.entries[idx] {
                Some((h, k, val)) => {
                    if *h == hash && k.as_ref() == key {
                        *val = v;
                        return;
                    }
                }
                slot @ None => {
                    *slot = Some((hash, Cow::Owned(key.to_string()), v));
                    self.len += 1;
                    return;
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    // @spec CAP-08#5
    fn remove_with_hash(&mut self, hash: u64, key: &str) {
        let mask = self.entries.len() - 1;
        let mut idx = (hash as usize) & mask;
        let found = loop {
            match &self.entries[idx] {
                Some((h, k, _)) => {
                    if *h == hash && k.as_ref() == key {
                        break idx;
                    }
                }
                None => return,
            }
            idx = (idx + 1) & mask;
        };
        self.entries[found] = None;
        self.len -= 1;
        // Backward-shift subsequent entries in the probe cluster so lookups stay valid.
        let mut hole = found;
        let mut cur = (found + 1) & mask;
        while let Some((h, _, _)) = &self.entries[cur] {
            let ideal = (*h as usize) & mask;
            let dist_cur = cur.wrapping_sub(ideal) & mask;
            let dist_hole = hole.wrapping_sub(ideal) & mask;
            if dist_hole < dist_cur {
                self.entries[hole] = self.entries[cur].take();
                hole = cur;
            }
            cur = (cur + 1) & mask;
        }
    }
}

/// Player output keys (`env.player.output`, oracle names).
///
/// Backed by a copy-on-write open-addressed flat table (`O(1)` lookup, zero-alloc overwrite,
/// `Arc::clone` on `Clone`) with deterministic name-ordered [`Output::iter`].
#[derive(Clone, Default)]
pub struct Output {
    inner: Option<Arc<OutputInner>>,
}

impl std::fmt::Debug for Output {
    // @spec CAP-08#5
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl PartialEq for Output {
    // @spec CAP-08#5
    fn eq(&self, other: &Self) -> bool {
        let len_a = self.inner.as_ref().map_or(0, |i| i.len);
        let len_b = other.inner.as_ref().map_or(0, |i| i.len);
        if len_a != len_b {
            return false;
        }
        let Some(a) = &self.inner else {
            return true;
        };
        for (h, k, v) in a.entries.iter().flatten() {
            let Some(b) = &other.inner else {
                return false;
            };
            if b.get_with_hash(*h, k) != Some(*v) {
                return false;
            }
        }
        true
    }
}

impl Output {
    /// Output value, if produced.
    // @spec CAP-08#5
    #[inline]
    pub fn get(&self, key: &str) -> Option<f64> {
        let inner = self.inner.as_ref()?;
        inner.get_with_hash(fx_hash_output(key), key)
    }

    /// Output value or 0 (`output[key] or 0`).
    // @spec CAP-08#5
    #[inline]
    pub fn num(&self, key: &str) -> f64 {
        self.get(key).unwrap_or(0.0)
    }

    /// Write one output key (`&'static str` keys allocate nothing).
    // @spec CAP-08#5
    #[inline]
    pub fn set(&mut self, key: impl Into<Cow<'static, str>>, v: f64) {
        let key: Cow<'static, str> = key.into();
        let hash = fx_hash_output(&key);
        if let Some(inner) = &self.inner {
            if let Some(old) = inner.get_with_hash(hash, &key) {
                if old.to_bits() == v.to_bits() {
                    return;
                }
            }
        }
        let inner = Arc::make_mut(self.inner.get_or_insert_with(|| Arc::new(OutputInner::with_capacity(128))));
        inner.set_with_hash_cow(hash, key, v);
    }

    /// Write one output key from a borrowed non-`'static` `&str` (zero alloc on overwrite).
    // @spec CAP-08#5
    #[inline]
    pub fn set_str(&mut self, key: &str, v: f64) {
        let hash = fx_hash_output(key);
        if let Some(inner) = &self.inner {
            if let Some(old) = inner.get_with_hash(hash, key) {
                if old.to_bits() == v.to_bits() {
                    return;
                }
            }
        }
        let inner = Arc::make_mut(self.inner.get_or_insert_with(|| Arc::new(OutputInner::with_capacity(128))));
        inner.set_with_hash_str(hash, key, v);
    }

    /// Merge every entry of `other` into `self` without sorting or copying static key strings.
    // @spec CAP-08#5, CAP-09#6.2
    pub(crate) fn merge_from(&mut self, other: &Output) {
        let Some(src) = &other.inner else { return };
        if src.len == 0 {
            return;
        }
        if self.inner.as_ref().is_none_or(|i| i.len == 0) {
            self.inner = Some(Arc::clone(src));
            return;
        }
        let dst = Arc::make_mut(self.inner.as_mut().unwrap());
        for (h, k, v) in src.entries.iter().flatten() {
            dst.set_with_hash_cow(*h, k.clone(), *v);
        }
    }

    /// Delete one output key (`output[key] = nil`).
    // @spec CAP-08#5
    #[inline]
    pub fn remove(&mut self, key: &str) {
        let hash = fx_hash_output(key);
        let Some(inner) = &self.inner else {
            return;
        };
        if inner.get_with_hash(hash, key).is_none() {
            return;
        }
        Arc::make_mut(self.inner.as_mut().unwrap()).remove_with_hash(hash, key);
    }

    /// All keys in name order.
    // @spec CAP-08#5
    pub fn iter(&self) -> impl Iterator<Item = (&str, f64)> {
        let mut pairs: Vec<(&str, f64)> = match &self.inner {
            Some(inner) => inner.entries.iter().filter_map(|s| s.as_ref().map(|(_, k, v)| (k.as_ref(), *v))).collect(),
            None => Vec::new(),
        };
        pairs.sort_unstable_by(|a, b| a.0.cmp(b.0));
        pairs.into_iter()
    }
}

/// One evaluation environment (CAP-08 §4 `Env` + `ActorState` for the player and enemy).
pub struct Env<'a> {
    pub game: &'a GameData,
    pub rules: RulesVersion,
    pub tree: &'a TreeInput,
    pub equipment: &'a EquipmentState,
    pub player: ModDB<'static>,
    pub enemy: ModDB<'static>,
    pub output: Output,
    pub level: f64,
    pub enemy_level: f64,
    pub weapon_set: u8,
    pub mode_buffs: bool,
    pub mode_combat: bool,
    pub mode_effective: bool,
    /// `env.player.itemList` (non-flask, non-charm items) in slot order.
    pub item_list: Vec<&'a EquippedSlot>,
    /// `env.flasks` / `env.charms`: active entries in slot order.
    pub flasks: Vec<&'a EquippedSlot>,
    pub charms: Vec<&'a EquippedSlot>,
    /// Item-granted passive nodes (`env.grantedPassives`) not already allocated.
    pub granted: Vec<NodeInput>,
    pub keystones_added: BTreeSet<String>,
    pub main_skill: Option<MainSkillFacts>,
    pub skill_exposure: [bool; 3],
    /// Skill-list type counts of the skill loop (`PersistentMinionTypes`, …).
    pub skill_type_counts: Option<SkillTypeCounts>,
    /// CAP-06 skill buffs / debuffs / curses / exposure facts applied by [`perform`]
    /// (`None` = no skill set, Phase 1).
    pub skill_effects: Option<crate::buffs::SkillEffects>,
    /// CAP-06 reserving skills of the env (`activeSkillList` rows of
    /// `doActorLifeManaSpiritReservation`; empty = no skill set, Phase 1).
    pub skill_reservations: Vec<crate::reservation::ReservationEntry>,
    /// CAP-06 `env.requirementsTableGems` (gem and "Support Gems" rows; empty = no skill set,
    /// Phase 1).
    pub skill_requirements: Vec<crate::skills::GemRequirementRow>,
    /// `configInput.conditionLowEnergyShield`.
    pub config_low_es: bool,
    /// `configInput.conditionLowLife`.
    pub config_low_life: bool,
    /// `configInput.EHPUnluckyWorstOf` (1 when unset).
    pub unlucky_worst_of: f64,
    pub diagnostics: Vec<Diagnostic>,
    /// `actor.parent`: the parent ModDB of a minion env (`None` for the player env).
    pub parent: Option<&'a ModDB<'static>>,
    /// `actor.weaponData1/2.type` of an actor without items (minions); `None` = read the
    /// weapon slots of `item_list` (player).
    pub actor_weapons: Option<ActorWeapons>,
    /// CAP-07 summoning-skill facts of every minion group of the skill set (pass 1).
    pub minion_setups: Vec<crate::minions::MinionSetup>,
    /// Index into [`Self::minion_setups`] of the main skill's minion (`env.minion`).
    pub main_minion: Option<usize>,
    /// The main skill's minion actor while `perform` runs it (`env.minion`).
    pub minion: Option<Box<crate::minions::MinionState>>,
}

/// Weapon types of an actor whose weapons are not items (`minion.weaponData1.type`,
/// `minion.weaponData2.type`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ActorWeapons {
    /// `weaponData1.type` (`"None"` when unarmed).
    pub weapon1: String,
    /// `weaponData2.type` (`None` = the empty table PoB gives minions).
    pub weapon2: Option<String>,
    /// `weaponData1` as an offence `source` table (`AttackRate`, `CritChance`,
    /// `<Type>Min|Max`, `Range`).
    pub data1: Option<std::collections::BTreeMap<String, f64>>,
}

/// The CAP-08 Phase 1 result for the player.
#[derive(Debug, Clone)]
pub struct Phase1Result {
    pub output: Output,
    pub diagnostics: Vec<Diagnostic>,
}

impl<'a> Env<'a> {
    /// Player query config with the store's actors (PoB `cfg = nil` on `env.modDB`, whose
    /// `actor.enemy` / `actor.player` are always set).
    // @spec CAP-08#4
    pub fn q(&self) -> QueryConfig<'_> {
        // `getActor("player")` of a minion resolves through its parent (ModStore `getActor`).
        let player: &ModDB<'_> = match self.parent {
            Some(p) => p,
            None => &self.player,
        };
        QueryConfig { actors: ActorCtx { enemy: Some(&self.enemy), player: Some(player), parent: self.parent.map(|p| p as &ModDB<'_>), ..Default::default() }, ..QueryConfig::new() }
    }

    /// Enemy query config.
    // @spec CAP-08#4
    pub fn qe(&self) -> QueryConfig<'_> {
        QueryConfig { actors: ActorCtx { enemy: Some(&self.player), player: Some(&self.player), ..Default::default() }, ..QueryConfig::new() }
    }

    /// `modDB:Sum(kind, nil, names…)` on the player.
    // @spec CAP-08#4
    pub fn sum(&self, kind: ModKind, names: &[&str]) -> f64 {
        self.player.sum(kind, &self.q(), names)
    }

    /// `modDB:More(nil, names…)`.
    // @spec CAP-08#4
    pub fn more(&self, names: &[&str]) -> f64 {
        self.player.more(&self.q(), names)
    }

    /// `modDB:Flag(nil, names…)`.
    // @spec CAP-08#4
    pub fn flag(&self, names: &[&str]) -> bool {
        self.player.flag(&self.q(), names)
    }

    /// `modDB:Override(nil, names…)` as a number.
    // @spec CAP-08#4
    pub fn override_num(&self, names: &[&str]) -> Option<f64> {
        self.player.override_val(&self.q(), names).and_then(|v| v.as_f64())
    }

    /// `modDB:Max(nil, names…)`.
    // @spec CAP-08#4
    pub fn max(&self, names: &[&str]) -> Option<f64> {
        self.player.max_val(&self.q(), names)
    }

    /// `calcLib.mod(modDB, nil, names…)`.
    // @spec CAP-08#4
    pub fn calc_mod(&self, names: &[&str]) -> f64 {
        (1.0 + self.sum(ModKind::Inc, names) / 100.0) * self.more(names)
    }

    /// `calcLib.val(modDB, name)`.
    // @spec CAP-08#4
    pub fn val(&self, name: &str) -> f64 {
        self.player.val(&self.q(), name)
    }

    /// Write an output key; it also becomes the actor stat that `PerStat` / `PercentStat` /
    /// `StatThreshold` tags read (`actor.output`).
    // @spec CAP-08#4
    pub fn out(&mut self, key: impl Into<Cow<'static, str>>, v: f64) {
        let key: Cow<'static, str> = key.into();
        self.player.set_stat(&key, v);
        self.output.set(key, v);
    }

    /// [`Self::out`] for a borrowed non-`'static` `&str` key.
    // @spec CAP-08#4
    pub fn out_str(&mut self, key: &str, v: f64) {
        self.player.set_stat(key, v);
        self.output.set_str(key, v);
    }

    /// `env.player.itemList[slot]`.
    // @spec CAP-08#4
    pub fn item(&self, slot: &str) -> Option<&'a EquippedSlot> {
        self.item_list.iter().copied().find(|s| s.slot == slot)
    }

    /// `env.player.modDB:NewMod(...)` with a text source.
    // @spec CAP-08#4
    pub fn new_mod(&mut self, m: Mod, source: &str) {
        self.player.add_mod(sourced(m, source));
    }
}

/// Run the Phase 1 stages of `calcs.perform` up to and including `calcs.defence`.
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-08#6.5, CAP-08#6.8
pub fn perform(env: &mut Env<'_>) {
    perform_ex(env, false);
}

/// [`perform`] with optional `skip_minion_defence` (for sweeps whose selectors never read minion
/// armour / evasion / resists / block — minion pools such as Life/ES still run).
// @spec CAP-08#5, CAP-08#6.5, CAP-09#6.2
pub(crate) fn perform_ex(env: &mut Env<'_>, skip_minion_defence: bool) {
    let effects = perform_pre_defence(env);
    perform_defence_tail_ex(env, effects, skip_minion_defence);
}

/// Stage 1a part 1 of [`perform_before_attribs`]: initial keystone merge before `minions::perform_init`.
// @spec CAP-08#5, CAP-08#6.1, CAP-09#6.2
pub(crate) fn perform_before_attribs_core1_pre_minion(env: &mut Env<'_>) {
    merge_keystones(env);
}

/// Stage 1a part 2 of [`perform_before_attribs`]: talisman, warcry, banner after `minions::perform_init`.
// @spec CAP-08#5, CAP-08#6.1, CAP-09#6.2
pub(crate) fn perform_before_attribs_core1_post_minion(env: &mut Env<'_>) {
    if !env.equipment.talisman_mods.is_empty() {
        env.item_list.retain(|s| s.slot != "Amulet");
    }
    if env.flag(&["AlchemistsGenius"]) {
        let e = 1.0 + env.sum(ModKind::Inc, &["BuffEffectOnSelf"]) / 100.0;
        env.new_mod(Mod::num("FlaskEffect", ModKind::Inc, libm::floor(10.0 * e)), "Alchemist's Genius");
        env.new_mod(Mod::num("FlaskChargesGained", ModKind::Inc, libm::floor(20.0 * e)), "Alchemist's Genius");
    }
    if env.flag(&["Condition:BannerPlanted"]) {
        let max = env.sum(ModKind::Base, &["MaximumValour"]);
        let stacks = env.sum(ModKind::Base, &["Multiplier:ValourStacks"]);
        env.new_mod(Mod::num("Multiplier:BannerValour", ModKind::Base, f64::min(stacks, max)), "Base");
    }
    if env.flag(&["CryWolfMinimumPower"]) && env.sum(ModKind::Base, &["WarcryPower"]) < 10.0 {
        env.new_mod(Mod::num("WarcryPower", ModKind::Override, 10.0), "Minimum Warcry Power from CryWolf");
    }
    if env.flag(&["WarcryInfinitePower"]) {
        env.new_mod(Mod::num("WarcryPower", ModKind::Override, 999999.0), "Warcries have infinite power");
    }
    let warcry = env.override_num(&["WarcryPower"]).unwrap_or_else(|| env.sum(ModKind::Base, &["WarcryPower"]));
    env.out("WarcryPower", warcry);
    env.player.set_multiplier("WarcryPower", warcry);
}

/// Stage 1a of [`perform_before_attribs`]: keystones, minion init, talisman, warcry/banner.
// @spec CAP-08#5, CAP-08#6.1, CAP-09#6.2
pub(crate) fn perform_before_attribs_core1(env: &mut Env<'_>) {
    perform_before_attribs_core1_pre_minion(env);
    crate::minions::perform_init(env);
    perform_before_attribs_core1_post_minion(env);
}

/// Player-only body of [`perform_before_attribs_enemy`] (without `minions::perform_enemy_modifiers`).
// @spec CAP-08#5, CAP-08#6.1, CAP-09#6.2
pub(crate) fn perform_before_attribs_enemy_player(env: &mut Env<'_>) {
    apply_enemy_modifiers(env);
}

/// Stage 1b of [`perform_before_attribs`]: enemy modifiers (writes exclusively to `env.enemy`).
// @spec CAP-08#5, CAP-08#6.1, CAP-09#6.2
pub(crate) fn perform_before_attribs_enemy(env: &mut Env<'_>) {
    apply_enemy_modifiers(env);
    crate::minions::perform_enemy_modifiers(env);
}

/// Stage 1c of [`perform_before_attribs`]: skill type counts, minion limits, slot bonuses, conversions.
// @spec CAP-08#5, CAP-08#6.1, CAP-09#6.2
pub(crate) fn perform_before_attribs_core2(env: &mut Env<'_>) {
    // Skill loop: `env.modDB.multipliers[PersistentMinionTypes | AmmoTypes | GrenadeTypes]`.
    if let Some(c) = env.skill_type_counts {
        env.player.set_multiplier("PersistentMinionTypes", c.persistent_minion_types);
        env.player.set_multiplier("AmmoTypes", c.ammo_types);
        env.player.set_multiplier("GrenadeTypes", c.grenade_types);
        if env.rules.is_1_0() && c.undead_minion_types > 0.0 && env.sum(ModKind::Base, &["Multiplier:UndeadMinion"]) == 0.0 {
            env.player.set_multiplier("UndeadMinion", c.undead_minion_types);
        }
    }
    crate::minions::perform_minion_limits(env);

    if env.flag(&["ConvertArmourESToLife"]) {
        for slot in ["Helmet", "Gloves", "Boots", "Body Armour", "Weapon 2", "Weapon 3"] {
            let Some(s) = env.item(slot) else { continue };
            if s.item.armour_data.is_some() {
                let es = s.item.armour_value("EnergyShield", env.level);
                if es > 0.0 {
                    env.new_mod(Mod::num("Life", ModKind::Base, es), &format!("{slot} ES to Life Conversion"));
                }
            }
        }
    }
    slot_bonus_effects(env);
    if env.flag(&["ConvertBodyArmourArmourEvasionToWard"]) {
        if let Some(s) = env.item("Body Armour").filter(|s| s.item.armour_data.is_some()) {
            let ward = s.item.armour_value("Evasion", env.level) + s.item.armour_value("Armour", env.level);
            if ward > 0.0 {
                let mult = env.sum(ModKind::Base, &["BodyArmourArmourEvasionToWardPercent"]) / 100.0;
                env.new_mod(Mod::num("Ward", ModKind::Base, ward * mult), "Body Armour Armour And Evasion Rating to Ward Conversion");
            }
        }
    }
    if env.flag(&["MagebloodEquipped"]) {
        env.diagnostics.push(Diagnostic::warning("calc.unsupported_hook", CAP08, "Mageblood", "Mageblood legacy effects are not modelled"));
    }
}

/// Stage 1d of [`perform_before_attribs`]: flask outputs and active flask/charm merges.
// @spec CAP-08#5, CAP-08#6.1, CAP-09#6.2
pub(crate) fn perform_before_attribs_flasks(env: &mut Env<'_>) {
    flask_outputs(env);
    if env.mode_combat {
        merge_flasks(env);
        merge_charms(env);
    }
}

/// Stage 1e of [`perform_before_attribs`]: post-flask keystone merge and pre-attribute conditions.
// @spec CAP-08#5, CAP-08#6.1, CAP-09#6.2
pub(crate) fn perform_before_attribs_tail(env: &mut Env<'_>) {
    if env.mode_combat {
        merge_keystones(env);
    }
    attribs_conditions_pre(env);
}

/// Stage 1 of [`perform_pre_defence`]: up through weapon & combat conditions, before
/// `attribs_bonuses` / `buff_radii` / `requirements`.
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn perform_before_attribs(env: &mut Env<'_>) {
    perform_before_attribs_core1(env);
    perform_before_attribs_enemy(env);
    perform_before_attribs_core2(env);
    perform_before_attribs_flasks(env);
    perform_before_attribs_tail(env);
}

/// Stage 2a of [`perform_after_requirements`]: player effects up through `extra_auras`
/// excluding `apply_effects_wither` (separated so Fast Paths B & C can re-run wither live).
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn perform_after_requirements_player1_no_wither(env: &mut Env<'_>) -> Option<crate::buffs::SkillEffects> {
    if env.flag(&["Condition:OnConsecratedGround"]) {
        let e = 1.0 + env.sum(ModKind::Inc, &["ConsecratedGroundEffect"]) / 100.0;
        env.new_mod(Mod::num("LifeRegenPercent", ModKind::Base, 5.0 * e), "Consecrated Ground");
        env.new_mod(Mod::num("CurseEffectOnSelf", ModKind::Inc, -50.0 * e), "Consecrated Ground");
    }
    merge_keystones(env);
    crate::recovery::merge_flask_recovery(env);
    charges(env);
    let (curse_limit, mark_limit) = curse_limits(env);
    env.out("EnemyCurseLimit", curse_limit);
    env.out("EnemyMarkLimit", mark_limit);
    let effects = env.skill_effects.take();
    if let Some(fx) = &effects {
        crate::buffs::apply_effects_non_wither(env, fx);
    }
    extra_auras(env);
    effects
}

/// Stage 2a of [`perform_after_requirements`]: player effects up through `extra_auras`
/// (before `minions::perform_after_buffs`).
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn perform_after_requirements_player1(env: &mut Env<'_>) -> Option<crate::buffs::SkillEffects> {
    if env.flag(&["Condition:OnConsecratedGround"]) {
        let e = 1.0 + env.sum(ModKind::Inc, &["ConsecratedGroundEffect"]) / 100.0;
        env.new_mod(Mod::num("LifeRegenPercent", ModKind::Base, 5.0 * e), "Consecrated Ground");
        env.new_mod(Mod::num("CurseEffectOnSelf", ModKind::Inc, -50.0 * e), "Consecrated Ground");
    }
    merge_keystones(env);
    crate::recovery::merge_flask_recovery(env);
    charges(env);
    let (curse_limit, mark_limit) = curse_limits(env);
    env.out("EnemyCurseLimit", curse_limit);
    env.out("EnemyMarkLimit", mark_limit);
    let effects = env.skill_effects.take();
    if let Some(fx) = &effects {
        crate::buffs::apply_effects(env, fx);
    }
    extra_auras(env);
    effects
}

/// Stage 2b of [`perform_after_requirements`] excluding `misc_buffs_wither`.
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn perform_after_requirements_player2_no_wither(env: &mut Env<'_>) {
    merge_keystones(env);
    charges(env);
    misc_buffs_non_wither(env);
}

/// Stage 2b of [`perform_after_requirements`]: player keystones, charges, and `misc_buffs`
/// (between `minions::perform_after_buffs` and `minions::perform_after_misc`).
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn perform_after_requirements_player2(env: &mut Env<'_>) {
    merge_keystones(env);
    charges(env);
    misc_buffs(env);
}

/// Stage 2 of [`perform_pre_defence`]: after `requirements` through minion pools.
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn perform_after_requirements(env: &mut Env<'_>) -> Option<crate::buffs::SkillEffects> {
    let effects = perform_after_requirements_player1(env);
    crate::minions::perform_after_buffs(env, effects.as_ref());
    perform_after_requirements_player2(env);
    crate::minions::perform_after_misc(env);
    crate::minions::perform_pools(env);
    effects
}

/// Pre-defence stages of [`perform`]: keystones, flasks/charms, attributes, requirements,
/// charges, skill effects, auras, misc buffs, and minion pools. Returns the temporarily taken
/// `skill_effects` for [`perform_defence_tail`].
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-09#6.2
pub(crate) fn perform_pre_defence(env: &mut Env<'_>) -> Option<crate::buffs::SkillEffects> {
    perform_before_attribs(env);
    attribs_bonuses(env);
    buff_radii(env);
    crate::minions::perform_after_attribs(env);
    requirements(env);
    perform_after_requirements(env)
}

/// Defence tail of [`perform`]: pools, defences, exposure, minion defence, and PoE2 player outputs.
// @spec CAP-08#5, CAP-08#6.5, CAP-08#6.8, CAP-09#6.2
pub(crate) fn perform_defence_tail(env: &mut Env<'_>, effects: Option<crate::buffs::SkillEffects>) {
    perform_defence_tail_ex(env, effects, false);
}

/// Soundly proven skip mask for `offence_defence` sweeps (built once per [`crate::snapshot::BaseSnapshot`]
/// via backward-dataflow fixed point). `OffDefPlan::NONE` runs the full pipeline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct OffDefPlan {
    pub skip_resistances: bool,
    pub skip_block: bool,
    pub skip_evade_deflect: bool,
    pub skip_recovery_extra: bool,
    pub skip_movement_speed: bool,
    pub skip_allies_taken: bool,
    pub skip_poe2_outputs: bool,
    pub skip_buff_radii: bool,
    pub skip_requirements: bool,
    pub skip_mana_pool: bool,
    pub skip_spirit_pool: bool,
    pub skip_str_attrib: bool,
    pub skip_dex_attrib: bool,
    pub skip_int_attrib: bool,
    pub skip_attr_meta: bool,
    pub skip_offence_display: bool,
    pub skip_redundant_life_passes: bool,
    pub skip_action_speed: bool,
    pub skip_prelude_slot_outputs: bool,
    pub skip_extra_def_outputs: bool,
    pub skip_defence_core: bool,
    pub skip_arcane_surge: bool,
}

impl OffDefPlan {
    /// Full pipeline with nothing skipped.
    pub const NONE: Self = Self {
        skip_resistances: false,
        skip_block: false,
        skip_evade_deflect: false,
        skip_recovery_extra: false,
        skip_movement_speed: false,
        skip_allies_taken: false,
        skip_poe2_outputs: false,
        skip_buff_radii: false,
        skip_requirements: false,
        skip_mana_pool: false,
        skip_spirit_pool: false,
        skip_str_attrib: false,
        skip_dex_attrib: false,
        skip_int_attrib: false,
        skip_attr_meta: false,
        skip_offence_display: false,
        skip_redundant_life_passes: false,
        skip_action_speed: false,
        skip_prelude_slot_outputs: false,
        skip_extra_def_outputs: false,
        skip_defence_core: false,
        skip_arcane_surge: false,
    };

    /// `true` when no defence stage is skipped.
    // @spec CAP-09#6.2
    pub fn is_full(&self) -> bool {
        *self == Self::NONE
    }
}

/// [`perform_defence_tail`] with optional `skip_minion_defence` and [`OffDefPlan`].
// @spec CAP-08#5, CAP-08#6.5, CAP-08#6.8, CAP-09#6.2
pub(crate) fn perform_defence_tail_ex(env: &mut Env<'_>, effects: Option<crate::buffs::SkillEffects>, skip_minion_defence: bool) {
    perform_defence_tail_plan(env, effects, skip_minion_defence, &OffDefPlan::NONE);
}

/// [`perform_defence_tail`] driven by [`OffDefPlan`].
// @spec CAP-08#5, CAP-08#6.5, CAP-08#6.8, CAP-09#6.2
pub(crate) fn perform_defence_tail_plan(env: &mut Env<'_>, effects: Option<crate::buffs::SkillEffects>, skip_minion_defence: bool, plan: &OffDefPlan) {
    let pools = [true, !plan.skip_mana_pool, !plan.skip_spirit_pool];
    if !plan.skip_defence_core && !plan.skip_redundant_life_passes {
        crate::defence::life_mana_spirit_pools(env, pools);
    }
    crate::defence::defence_plan(env, plan);
    if let Some(fx) = &effects {
        crate::buffs::apply_exposure(env, &fx.exposure, fx.frost_bomb_exposure_cap);
    }
    env.skill_effects = effects;
    if skip_minion_defence {
        crate::minions::perform_defence_offence_only(env);
    } else {
        crate::minions::perform_defence(env);
    }
    if !plan.skip_poe2_outputs {
        crate::mechanics::poe2_stats::player_outputs(env);
    }
}

/// Run only the player pools + `defence_plan` core (used by `run_pass2_sweep` when
/// `before_attr_delta`, `after_req_delta`, and `exposure_delta` are replayed from cache).
// @spec CAP-08#5, CAP-08#6.5, CAP-09#6.2
pub(crate) fn perform_defence_core_plan(env: &mut Env<'_>, plan: &OffDefPlan) {
    let pools = [true, !plan.skip_mana_pool, !plan.skip_spirit_pool];
    if !plan.skip_defence_core && !plan.skip_redundant_life_passes {
        crate::defence::life_mana_spirit_pools(env, pools);
    }
    crate::defence::defence_plan(env, plan);
}

/// [`perform_ex`] driven by [`OffDefPlan`].
// @spec CAP-08#5, CAP-08#6.1, CAP-08#6.2, CAP-08#6.5, CAP-09#6.2
pub(crate) fn perform_plan(env: &mut Env<'_>, skip_minion_defence: bool, plan: &OffDefPlan) {
    if plan.is_full() {
        perform_ex(env, skip_minion_defence);
        return;
    }
    perform_before_attribs(env);
    attribs_bonuses_scoped(env, !plan.skip_str_attrib, !plan.skip_dex_attrib, !plan.skip_int_attrib, !plan.skip_attr_meta);
    if !plan.skip_buff_radii {
        buff_radii(env);
    }
    crate::minions::perform_after_attribs(env);
    if !plan.skip_requirements {
        requirements(env);
    }
    let effects = perform_after_requirements(env);
    perform_defence_tail_plan(env, effects, skip_minion_defence, plan);
}

/// `init_env` + `perform`, keeping the env: its player ModDB is the parent layer of every
/// CAP-06 skill ModDB ([`crate::skills::resolve_skills`]).
// @spec CAP-08#5, CAP-06#4.3
pub fn evaluate_env<'a>(game: &'a GameData, doc: &BuildDoc, tree: &'a TreeInput, config: &ConfigContext, equipment: &'a EquipmentState, opts: &PerformOptions) -> Env<'a> {
    let mut env = init_env(game, doc, tree, config, equipment, opts);
    perform(&mut env);
    env
}

/// One-call Phase 1 evaluation: `init_env` + `perform` for an equipment state.
// @spec CAP-08#5, CAP-08#10.1
pub fn evaluate_phase1(game: &GameData, doc: &BuildDoc, tree: &TreeInput, config: &ConfigContext, equipment: &EquipmentState, opts: &PerformOptions) -> Phase1Result {
    let mut env = init_env(game, doc, tree, config, equipment, opts);
    perform(&mut env);
    let mut diagnostics = config.diagnostics.clone();
    diagnostics.append(&mut env.diagnostics);
    Phase1Result { output: env.output, diagnostics }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::buffs::{params_key, scaled, BuffTable};
    use super::init::{cond, mult};
    use pob2_mods::Lit;

    // @spec CAP-08#4, CAP-08#5
    #[test]
    fn buff_modes_and_output_map() {
        assert_eq!(BuffMode::default().flags(), (true, true, true));
        assert_eq!(BuffMode::Unbuffed.flags(), (false, false, false));
        assert_eq!(BuffMode::Buffed.flags(), (true, false, false));
        assert_eq!(BuffMode::Combat.flags(), (true, true, false));
        let mut o = Output::default();
        o.set("Life", 10.0);
        assert_eq!(o.get("Life"), Some(10.0));
        assert_eq!(o.num("Mana"), 0.0);
        assert_eq!(o.iter().count(), 1);
        assert_eq!(lua_num(25.0), "25");
        assert_eq!(lua_num(12.5), "12.5");
    }

    // @spec CAP-05#6.5, CAP-05#6.6, CAP-08#6.1
    #[test]
    fn merge_buff_keeps_the_larger_value_and_scales() {
        let mut dest = vec![Mod::num("Armour", ModKind::Inc, 20.0)];
        merge_buff(&mut dest, vec![Mod::num("Armour", ModKind::Inc, 30.0), Mod::num("Evasion", ModKind::Inc, 5.0), Mod::num("Armour", ModKind::Inc, 10.0)]);
        assert_eq!(dest.len(), 2);
        assert_eq!(dest[0].number(), Some(30.0));
        let mut t = BuffTable::default();
        t.merge("b", vec![Mod::flag("X")]);
        t.merge("a", vec![Mod::num("Life", ModKind::Base, 1.0)]);
        t.merge("b", vec![Mod::flag("X")]);
        let all = t.into_mods();
        assert_eq!(all.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["X", "Life"]);
        assert!(same_params(&Mod::num("A", ModKind::Base, 1.0), &Mod::num("A", ModKind::Base, 2.0)));
        assert_ne!(params_key(&[Mod::num("A", ModKind::Base, 1.0)]), params_key(&[Mod::num("A", ModKind::Inc, 1.0)]));
        let s = scaled(&[Mod::num("Life", ModKind::Base, 10.0), Mod::num("Life", ModKind::Inc, 3.0), Mod::flag("F")], 1.5);
        assert_eq!(s.iter().map(|m| m.number()).collect::<Vec<_>>(), [Some(15.0), Some(4.0), None]);
        let tags = [cond("X", true), mult("Level", &[("base", Lit::Num(16.0))])];
        assert!(tags[0].flag("neg"));
        assert_eq!(tags[1].num("base"), Some(16.0));
    }

    // @spec CAP-08#6.1, CAP-08#6.5
    #[test]
    fn init_mod_db_sets_conditions_and_caps() {
        let game = crate::constants::tests_support::empty_game();
        let mut db = ModDB::new();
        init_mod_db(&mut db, &game, (true, false, true));
        assert!(db.conditions["Buffed"] && !db.conditions["Combat"] && db.conditions["Effective"]);
        assert_eq!(db.sum(ModKind::Base, &QueryConfig::new(), &["TotemFireResistMax"]), 75.0);
        db.set_condition("Maimed", true);
        assert_eq!(db.sum(ModKind::Inc, &QueryConfig::new(), &["MovementSpeed"]), -30.0);
        assert_eq!(db.sum(ModKind::Inc, &QueryConfig::new(), &["Evasion"]), -15.0);
    }

    #[test]
    fn rules_version_switches_0_5_vs_1_0_mechanics() {
        use crate::constants::RulesVersion;
        let game = crate::constants::tests_support::empty_game();
        assert_eq!(RulesVersion::parse("0.5").unwrap(), RulesVersion::V0_5);
        assert_eq!(RulesVersion::parse("1.0").unwrap(), RulesVersion::V1_0);
        assert_eq!(RulesVersion::parse("1.0.0").unwrap(), RulesVersion::V1_0);
        assert!(RulesVersion::parse("9.9").is_err());

        // ImpaleStacksMax: 5 (0.5) vs 20 (1.0)
        let db_05 = game.init_db_for((true, true, true), RulesVersion::V0_5);
        let db_10 = game.init_db_for((true, true, true), RulesVersion::V1_0);
        assert_eq!(db_05.sum(ModKind::Base, &QueryConfig::new(), &["ImpaleStacksMax"]), 5.0);
        assert_eq!(db_10.sum(ModKind::Base, &QueryConfig::new(), &["ImpaleStacksMax"]), 20.0);

        // Ailment base durations & Bleed base over a 0.5 pack
        assert_eq!(game.misc_for("IgniteDurationBase", RulesVersion::V1_0), 5.0);
        assert_eq!(game.misc_for("PoisonDurationBase", RulesVersion::V1_0), 4.0);
        assert_eq!(game.misc_for("BleedDurationBase", RulesVersion::V1_0), 8.0);
        assert_eq!(game.misc_for("BleedPercentBase", RulesVersion::V1_0), 0.30);

        // Shield base classes & Volatility removal
        for cls in ["Shield", "Tower Shield", "Targe", "Crest Shield", "Buckler"] {
            assert!(crate::item::is_shield_type(cls), "{cls}");
        }
        let mut cx = crate::config::ConfigContext::default();
        cx.input.insert(crate::mechanics::conditions::CFG_VOLATILITY.into(), pob2_model::ConfigValue::Number(12.0));
        cx.input.insert(crate::mechanics::conditions::CFG_ENEMY_ARMOUR_BROKEN.into(), pob2_model::ConfigValue::Bool(true));
        let mods_05 = crate::mechanics::config_mods_for(&cx, RulesVersion::V0_5);
        let mods_10 = crate::mechanics::config_mods_for(&cx, RulesVersion::V1_0);
        assert!(mods_05.iter().any(|m| m.name == "Multiplier:Volatility"));
        assert!(!mods_10.iter().any(|m| m.name == "Multiplier:Volatility"));
        assert!(mods_10.iter().any(|m| m.name == "EnemyModifier" && format!("{:?}", m.value).contains("PhysicalDamageTaken")));
    }
}
