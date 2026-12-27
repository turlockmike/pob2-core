//! Skill buffs, debuffs, curses and exposure (docs/specs/CAP-08 §6.1 stages 7–12, CAP-06 §4.3):
//! the `GlobalEffect` split of `buildActiveSkillModList` and the buff section of PoE2
//! `calcs.perform` — Buff / Aura effects on the player, Debuff / AuraDebuff and Curse effects
//! on the enemy (curse limit and priority slots), and the exposure step that turns the strongest
//! `<Element>Exposure` into an enemy resistance.
//!
//! [`split_global_effects`] moves every `GlobalEffect`-tagged mod out of a skill ModDB into the
//! skill's buff list exactly like PoB (the skill itself never sees them). [`collect_effects`]
//! evaluates the buff lists of a skill set into [`SkillEffects`], which `perform` applies after
//! charges. Minion, party, guard, warcry and link buffs are outside the player / enemy surface
//! and are reported as `calc.unsupported_hook` when present.

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_mods::{Mod, ModDB, ModFlags, ModKind, ModValue, QueryConfig, TagKind};

use crate::gem::SkillCatalog;
use crate::offence::Off;
use crate::perform::{merge_buff, same_params, Env};
use crate::skills::{ActiveSkill, SkillSet};
use crate::CAP08;

/// One buff of a skill (`activeSkill.buffList` entry).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SkillBuff {
    /// `effectType` (`Buff`, `Aura`, `Debuff`, `AuraDebuff`, `Curse`, …).
    pub kind: String,
    /// `effectName` or the active effect's name.
    pub name: String,
    pub mods: Vec<Mod>,
    /// The buff's mods come from the active effect itself (`activeSkillBuff`).
    pub active_skill_buff: bool,
    pub apply_not_player: bool,
    /// `buff.applyMinions` (`applyMinions` tag or `skillData.buffMinions`).
    pub apply_minions: bool,
    /// `buff.applyAllies` (`skillData.buffAllies` of the active effect).
    pub apply_allies: bool,
    pub allow_totem: bool,
    pub cond: Option<String>,
    pub enemy_cond: Option<String>,
    pub stack_var: Option<String>,
    pub stack_limit: Option<f64>,
    pub stack_limit_var: Option<String>,
}

/// Player / enemy effects of a skill set, applied by `perform` after charges.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SkillEffects {
    pub player_mods: Vec<Mod>,
    pub enemy_mods: Vec<Mod>,
    pub player_conditions: Vec<String>,
    pub enemy_conditions: Vec<String>,
    /// `(name, value)` multipliers added to the player (`BuffOnSelf`, `CurseOnEnemy`).
    pub player_multipliers: Vec<(String, f64)>,
    /// Exposure facts of every skill for the exposure step after defence.
    pub exposure: Vec<ExposureSkill>,
    /// `max(skillModList:GetMultiplier("FrostBombExposureCap"))` over the skill list.
    pub frost_bomb_exposure_cap: f64,
    /// Buffs / auras whose recipients include the main skill's minion (`minionBuffs`), with
    /// their skill-side scaling; the minion's own effect-on-self scaling is applied on the
    /// minion (CAP-07 §6.3 step 6).
    pub minion_buffs: Vec<MinionBuff>,
    /// Deferred `Condition:CanWither` / `WitherEffect` facts evaluated in Pass 2 (`apply_effects`)
    /// so player-layer wither passives do not invalidate Pass 1.
    pub has_player_skill: bool,
    pub has_minion_skill: bool,
    pub own_wither_player: bool,
    pub own_wither_minion: bool,
    pub diagnostics: Vec<Diagnostic>,
}

/// One player buff / aura that also applies to `env.minion` (CAP-07 §6.3 step 6).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MinionBuff {
    /// `Buff` or `Aura`.
    pub kind: String,
    pub name: String,
    /// Unscaled buff mods (plus `ExtraAuraEffect` payloads for auras).
    pub mods: Vec<Mod>,
    /// Skill-side INC (`BuffEffect`, plus `AuraEffect` for auras).
    pub skill_inc: f64,
    /// Skill-side MORE × `Magnitude`.
    pub skill_more: f64,
    /// A `BuffAppliesToAllies` grant: skipped for `HiddenMonster` minions.
    pub allies_only_grant: bool,
}

impl MinionBuff {
    /// The minion-side effect-on-self stat names (`BuffEffectOnSelf`, plus `AuraEffectOnSelf`
    /// for auras).
    pub fn on_self_names(&self) -> &'static [&'static str] {
        if self.kind == "Aura" {
            &["BuffEffectOnSelf", "AuraEffectOnSelf"]
        } else {
            &["BuffEffectOnSelf"]
        }
    }
}

/// Exposure facts of one active skill (`getSkillExposureEffect` inputs), per element (Fire,
/// Cold, Lightning).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExposureSkill {
    /// `grantedEffect.modSource` of every effect of the skill (active + supports).
    pub sources: Vec<String>,
    /// The skill can apply this exposure (`<Element>ExposureChance` BASE or `InflictExposure`).
    pub can_apply: [bool; 3],
    /// `skillModList:Sum("INC", { source = "Skill" }, "<Element>ExposureEffect")`.
    pub effect: [f64; 3],
}

/// The elements exposure applies to, in PoB order.
pub const EXPOSURE_ELEMENTS: [&str; 3] = ["Fire", "Cold", "Lightning"];

/// Exposure facts of a skill set (after the GlobalEffect split).
pub fn exposure_facts(env: &Env<'_>, set: &SkillSet<'_>) -> (Vec<ExposureSkill>, f64) {
    let mut out = Vec::new();
    let mut cap: f64 = 0.0;
    let skill_src = QueryConfig::new().with_source("Skill");
    for s in &set.skills {
        cap = f64::max(cap, s.skill_mod_db.get_multiplier("FrostBombExposureCap", &QueryConfig::new()));
        let mut e = ExposureSkill { sources: vec![format!("Skill:{}", s.effect.id)], ..Default::default() };
        e.sources.extend(s.supports.iter().map(|sp| format!("Skill:{}", sp.effect_id)));
        // `source = "Skill"` only matches skill-sourced mods (never Pass-1 tree/item mods on
        // `env.player`), so query the skill's own layer to keep `<Elem>ExposureEffect` out of
        // Pass 1's ReadTrace.
        let own_skill_db = s.skill_mod_db.clone_with_parent(None);
        for (i, el) in EXPOSURE_ELEMENTS.iter().enumerate() {
            e.can_apply[i] = s.cfg.with(|q| {
                let mut q = *q;
                q.actors = Off::actors(env);
                s.skill_mod_db.has_mod(ModKind::Base, &q, &[&format!("{el}ExposureChance")]) || s.skill_mod_db.has_mod(ModKind::Flag, &q, &["InflictExposure"])
            });
            e.effect[i] = own_skill_db.sum(ModKind::Inc, &skill_src, &[&format!("{el}ExposureEffect")]);
        }
        out.push(e);
    }
    (out, cap)
}

/// The GlobalEffect tag of a mod, if any.
fn global_tag(m: &Mod) -> Option<&pob2_mods::Tag> {
    m.tags.iter().find(|t| t.kind == Some(TagKind::GlobalEffect))
}

/// Separate global effect modifiers from a skill ModDB (end of `buildActiveSkillModList`):
/// every `GlobalEffect` mod leaves the skill DB; mods whose `modCond` fails are dropped, the
/// rest are grouped by `(effectType, effectName)` with equal-param BASE / INC values summed.
pub fn split_global_effects<'a>(skill: &mut ActiveSkill<'a>) -> Vec<SkillBuff> {
    // A minion skill's layer is parentless (built over the minion's still-empty ModDB).
    let mut db = match skill.skill_mod_db.parent() {
        Some(parent) => ModDB::with_parent(parent),
        None => ModDB::new(),
    };
    db.conditions = skill.skill_mod_db.conditions.clone();
    db.multipliers = skill.skill_mod_db.multipliers.clone();
    db.stats = skill.skill_mod_db.stats.clone();
    db.high_precision_mods = skill.skill_mod_db.high_precision_mods.clone();
    let names: Vec<String> = skill.skill_mod_db.names().map(str::to_string).collect();
    let mod_source = format!("Skill:{}", skill.effect.id);
    let mut buffs: Vec<SkillBuff> = Vec::new();
    for name in names {
        for m in skill.skill_mod_db.mods(&name) {
            let Some(tag) = global_tag(m) else {
                db.add_mod(m.clone());
                continue;
            };
            if let Some(mc) = tag.str("modCond") {
                let ok = skill.cfg.with(|q| skill.skill_mod_db.get_condition(mc, q));
                if !ok {
                    continue;
                }
            }
            let Some(kind) = tag.str("effectType").map(str::to_string) else {
                db.add_mod(m.clone());
                continue;
            };
            let bname = tag.str("effectName").map(str::to_string).unwrap_or_else(|| skill.effect.name.clone());
            let idx = match buffs.iter().position(|b| b.kind == kind && b.name == bname) {
                Some(i) => i,
                None => {
                    let mut b = SkillBuff {
                        kind,
                        name: bname,
                        allow_totem: tag.flag("allowTotemBuff"),
                        cond: tag.str("effectCond").map(str::to_string),
                        enemy_cond: tag.str("effectEnemyCond").map(str::to_string),
                        stack_var: tag.str("effectStackVar").map(str::to_string),
                        stack_limit: tag.num("effectStackLimit"),
                        stack_limit_var: tag.str("effectStackLimitVar").map(str::to_string),
                        apply_not_player: tag.flag("applyNotPlayer"),
                        apply_minions: tag.flag("applyMinions"),
                        ..Default::default()
                    };
                    if m.source_label.as_deref() == Some(mod_source.as_str()) {
                        b.active_skill_buff = true;
                        b.apply_not_player = b.apply_not_player || skill.skill_data.get("buffNotPlayer").is_some_and(|v| *v != 0.0);
                        b.apply_minions = b.apply_minions || skill.skill_data.get("buffMinions").is_some_and(|v| *v != 0.0);
                        b.apply_allies = skill.skill_data.get("buffAllies").is_some_and(|v| *v != 0.0);
                        b.allow_totem = skill.skill_data.get("allowTotemBuff").is_some_and(|v| *v != 0.0);
                    }
                    buffs.push(b);
                    buffs.len() - 1
                }
            };
            let list = &mut buffs[idx].mods;
            match list.iter_mut().find(|d| same_params(m, d) && matches!(d.kind, ModKind::Base | ModKind::Inc)) {
                Some(d) => {
                    if let (Some(a), Some(b)) = (d.number(), m.number()) {
                        d.value = ModValue::Number(a + b);
                    }
                }
                None => list.push(m.clone()),
            }
        }
    }
    skill.skill_mod_db = db;
    buffs
}

/// `ScaleAddList(mods, scale, roundToNearest)` into a fresh list.
fn scaled(mods: &[Mod], scale: f64, round_to_nearest: bool) -> Vec<Mod> {
    let mut db = ModDB::new();
    db.scaled_insert_with(mods, scale, round_to_nearest, None);
    let names: Vec<String> = db.names().map(str::to_string).collect();
    let mut out = Vec::new();
    for n in names {
        out.extend(db.mods(&n).iter().cloned());
    }
    out
}

/// One curse candidate (`curses` entry).
#[derive(Debug, Clone)]
struct Curse {
    name: String,
    priority: f64,
    is_mark: bool,
    ignore_limit: bool,
    mods: Vec<Mod>,
}

/// `determineCursePriority(curseName, activeSkill)`.
fn curse_priority(env: &Env<'_>, cat: &SkillCatalog, name: &str, s: &ActiveSkill<'_>) -> f64 {
    let p = |k: &str| env.game.combat.curse_priority.get(k).copied().unwrap_or(0.0);
    let socket = if s.gem.is_some_and(|g| g.name == name) { s.gem_index.clamp(1, 8) as f64 } else { 1.0 };
    let slot = s.slot.as_deref().map(|x| x.replace(" (Swap)", "")).unwrap_or_default();
    let mut slot_p = p(&slot);
    let source = s.from_item;
    let source_p = if s.has_type(cat, "Aura") {
        p("CurseFromAura")
    } else if source {
        p("CurseFromEquipment")
    } else {
        0.0
    };
    if source && (slot_p == p("Ring 2") || slot_p == p("Ring 3")) {
        slot_p = p("Ring 1");
    }
    p(name) + socket * p("SocketPriorityBase") + slot_p + source_p
}

/// `skill.curse_dropped` (info) for every limited curse / mark whose name holds no slot after
/// the priority fill (`EnemyCurseLimit` hexes, `EnemyMarkLimit` marks).
fn dropped_curses(curses: &[Curse], slots: &[Curse], curse_limit: f64, mark_limit: f64) -> Vec<Diagnostic> {
    let mut out: Vec<Diagnostic> = Vec::new();
    for c in curses.iter().filter(|c| !c.ignore_limit) {
        if slots.iter().any(|x| x.name == c.name) || out.iter().any(|d| d.subject == c.name) {
            continue;
        }
        let (kind, limit) = if c.is_mark { ("mark", mark_limit) } else { ("curse", curse_limit) };
        out.push(Diagnostic::info("skill.curse_dropped", crate::CAP06, &c.name, format!("{kind} not applied: the enemy {kind} limit ({limit}) is filled by higher-priority {kind}s")).with_data(serde_json::json!({"mark": c.is_mark, "limit": limit, "priority": c.priority})));
    }
    out
}

/// Owned skill-side query helpers over the env's actors.
struct SkillQ<'s, 'e> {
    s: &'s ActiveSkill<'s>,
    env: &'e Env<'e>,
}

impl SkillQ<'_, '_> {
    /// `skillModList:Sum(kind, skillCfg, names…)`.
    fn sum(&self, kind: ModKind, names: &[&str]) -> f64 {
        self.s.cfg.with(|q| {
            let mut q = *q;
            q.actors = Off::actors(self.env);
            self.s.skill_mod_db.sum(kind, &q, names)
        })
    }

    /// `skillModList:More(skillCfg, names…)`.
    fn more(&self, names: &[&str]) -> f64 {
        self.s.cfg.with(|q| {
            let mut q = *q;
            q.actors = Off::actors(self.env);
            self.s.skill_mod_db.more(&q, names)
        })
    }

    /// `calcLib.mod(skillModList, skillCfg, names…)`.
    fn calc_mod(&self, names: &[&str]) -> f64 {
        (1.0 + self.sum(ModKind::Inc, names) / 100.0) * self.more(names)
    }

    /// `skillModList:GetCondition(var, skillCfg)`.
    fn cond(&self, var: &str) -> bool {
        self.s.cfg.with(|q| {
            let mut q = *q;
            q.actors = Off::actors(self.env);
            self.s.skill_mod_db.get_condition(var, &q)
        })
    }

    /// `skillModList:Flag(nil, name)`.
    fn flag_nil(&self, name: &str) -> bool {
        self.s.skill_mod_db.flag(&QueryConfig { actors: Off::actors(self.env), ..QueryConfig::new() }, &[name])
    }

    /// `skillData[key]` truth.
    fn data(&self, key: &str) -> bool {
        self.s.skill_data.get(key).is_some_and(|v| *v != 0.0)
    }
}

/// `ExtraAuraEffect` / `ExtraAuraDebuffEffect` list payloads of the player, merged by params.
fn extra_aura_mods(env: &Env<'_>, s: &ActiveSkill<'_>, name: &str) -> Vec<Mod> {
    let mut out: Vec<Mod> = Vec::new();
    let vals = s.cfg.with(|q| {
        let mut q = *q;
        q.actors = Off::actors(env);
        env.player.list(&q, &[name])
    });
    for v in vals {
        if let ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. }) = v {
            let m = (*inner).clone();
            match out.iter_mut().find(|d| same_params(d, &m)) {
                Some(d) => {
                    if let (Some(a), Some(b)) = (d.number(), m.number()) {
                        d.value = ModValue::Number(a + b);
                    }
                }
                None => out.push(m),
            }
        }
    }
    out
}

/// `mergeBuff(src, buffs, name)` into an insertion-ordered player buff table; `notBuff` sticks.
fn merge_player_buff(table: &mut BTreeMap<String, (usize, Vec<Mod>, bool)>, order: &mut usize, name: &str, src: Vec<Mod>, not_buff: bool) {
    *order += 1;
    let e = table.entry(name.to_string()).or_insert((*order, Vec::new(), false));
    merge_buff(&mut e.1, src);
    e.2 |= not_buff;
}

/// One summoning skill's minion skills (`activeSkill.minion.activeSkillList`, in skill-list
/// order) with their buff lists (`buffs[i]` belongs to `skills[i]`).
#[derive(Debug, Clone, Default)]
pub struct MinionSkillBuffs<'a> {
    pub skills: Vec<ActiveSkill<'a>>,
    pub buffs: Vec<Vec<SkillBuff>>,
}

/// The `Curse` buffs of a summoning skill's minion skills (`minionCurses` of `calcs.perform`):
/// a minion skill with `skillData.enable` (the `raiseSpectreEnableCurses` /
/// `summonCompanionEnableCurses` config grants) curses the enemy in effective mode unless the
/// enemy is Hexproof (marks ignore Hexproof). The effect scales by the minion skill's
/// `CurseEffect`, the enemy's `CurseEffectOnSelf` and the skill's `Magnitude`; the curse holds
/// no mark flag and never ignores the curse limit.
fn minion_curses(env: &Env<'_>, cat: &SkillCatalog, minion: &MinionSkillBuffs<'_>, enemy_q: &QueryConfig<'_>) -> Vec<Curse> {
    let mut out = Vec::new();
    for (s, buffs) in minion.skills.iter().zip(&minion.buffs) {
        let sq = SkillQ { s, env };
        for b in buffs.iter().filter(|b| b.kind == "Curse") {
            let hexproof_ok = !env.enemy.flag(enemy_q, &["Hexproof"]) || s.has_type(cat, "Mark");
            if !(env.mode_effective && sq.data("enable") && hexproof_ok) {
                continue;
            }
            let inc = sq.sum(ModKind::Inc, &["CurseEffect"]) + env.enemy.sum(ModKind::Inc, enemy_q, &["CurseEffectOnSelf"]);
            let more = sq.more(&["CurseEffect"]) * env.enemy.more(enemy_q, &["CurseEffectOnSelf"]) * sq.calc_mod(&["Magnitude"]);
            out.push(Curse { name: b.name.clone(), priority: curse_priority(env, cat, &b.name, s), is_mark: false, ignore_limit: false, mods: scaled(&b.mods, (1.0 + inc / 100.0) * more, false) });
        }
    }
    out
}

/// Swap weapon-set Parry facts for PoE2 1.0 `Greentusk` + `Engage` when `Greentusk` is
/// equipped in the inactive weapon set (potentially with swap-set passive tree `ParryDebuffMagnitude`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SwapParryInfo {
    pub engage_applies_parry: bool,
    pub parry_debuff_magnitude: f64,
}

/// Buff section of `calcs.perform` over a skill set: Buff / Aura on the player, Debuff /
/// AuraDebuff and Curse (limit + priority slots) on the enemy. `buffs[i]` belongs to
/// `set.skills[i]`; `minions` are the minion skills of every summoning skill in skill order,
/// whose curses fill the slots after the player's (`{curses, minionCurses}`).
pub fn collect_effects(env: &Env<'_>, cat: &SkillCatalog, set: &SkillSet<'_>, buffs: &[Vec<SkillBuff>], minions: &[MinionSkillBuffs<'_>]) -> SkillEffects {
    collect_effects_ex(env, cat, set, buffs, minions, None)
}

/// [`collect_effects`] with optional swap-weapon-set Parry facts ([`SwapParryInfo`]).
pub fn collect_effects_ex(
    env: &Env<'_>,
    cat: &SkillCatalog,
    set: &SkillSet<'_>,
    buffs: &[Vec<SkillBuff>],
    minions: &[MinionSkillBuffs<'_>],
    swap_parry: Option<SwapParryInfo>,
) -> SkillEffects {
    let mut fx = SkillEffects::default();
    let mut player_buffs: BTreeMap<String, (usize, Vec<Mod>, bool)> = BTreeMap::new();
    let mut debuffs: BTreeMap<String, (usize, Vec<Mod>)> = BTreeMap::new();
    let mut curses: Vec<Curse> = Vec::new();
    let enemy_q = env.qe();
    let mut order = 0usize;

    // PoE2 1.0 Banner tracking: identify Banners permanently active via `Enduring Legacy`
    // (`SupportEnduringLegacyReservationPlayer`, or fallback when `The Fallen Formation` is
    // equipped without banners placed inside its Body Armour socket group), weapon-set gated,
    // and read `BannerExtraElementalResist` / `BannerLifeRegenPercent` (`Inspiring Leader`) once
    // so ReadTrace always tracks them.
    let mut active_banner_names: BTreeSet<&str> = BTreeSet::new();
    let el_flag_present = env.flag(&["EnduringLegacy"]);
    let mut has_el_skill_entry = false;
    let mut has_enduring_legacy = false;
    let mut any_supported_by_el = false;
    let mut el_fallback_more = 1.0_f64;
    let mut has_engage = false;
    let mut engage_own_greentusk = false;
    let mut engage_parry_mag = 1.0_f64;
    for s in &set.skills {
        if s.effect.id == "EnduringLegacyReservationPlayer" {
            has_el_skill_entry = true;
        }
        if s.disabled.is_some() || s.flag("disable") {
            continue;
        }
        if s.effect.id == "EnduringLegacyReservationPlayer" && s.in_env_set {
            has_enduring_legacy = true;
            let sq = SkillQ { s, env };
            let m = sq.more(&["EnduringLegacyAuraEffect"]);
            if m != 1.0 {
                el_fallback_more = m;
            }
        }
        if s.in_env_set && s.supports.iter().any(|sp| sp.effect_id == "SupportEnduringLegacyReservationPlayer") {
            has_enduring_legacy = true;
            any_supported_by_el = true;
        }
        if s.effect.id == "EngagePlayer" {
            has_engage = true;
            let sq = SkillQ { s, env };
            if sq.flag_nil("EngageAppliesParryOnHit") {
                engage_own_greentusk = true;
            }
            engage_parry_mag = engage_parry_mag.max(sq.calc_mod(&["ParryDebuffMagnitude"]));
        }
    }
    if !has_el_skill_entry && el_flag_present {
        has_enduring_legacy = true;
    }
    let skill_is_el_banner = |s: &ActiveSkill<'_>| -> bool {
        if !s.in_env_set || !s.has_type(cat, "Banner") || s.effect.id == "MountedChargePlayer" {
            return false;
        }
        if s.supports.iter().any(|sp| sp.effect_id == "SupportEnduringLegacyReservationPlayer") {
            return true;
        }
        !any_supported_by_el && has_enduring_legacy
    };
    let mut any_el_banner = false;
    for s in &set.skills {
        if s.disabled.is_some() || s.flag("disable") {
            continue;
        }
        if s.has_type(cat, "Banner") && s.effect.id != "MountedChargePlayer" {
            let el_auto = skill_is_el_banner(s);
            let sq = SkillQ { s, env };
            if el_auto || sq.cond("BannerPlanted") || sq.cond("BannerActive") {
                active_banner_names.insert(s.effect.name.as_str());
            }
            if el_auto {
                any_el_banner = true;
            }
        }
    }
    let active_banners = active_banner_names.len() as f64;
    if active_banners > 0.0 {
        fx.player_multipliers.push(("ActiveBanners".into(), active_banners));
        if any_el_banner {
            fx.player_conditions.push("BannerPlanted".into());
            fx.player_conditions.push("BannerActive".into());
            let mut m = Mod::flag("Condition:BannerPlanted");
            m.source_label = Some("Enduring Legacy".into());
            fx.player_mods.push(m);
        }
    }
    let banner_extra_ele_res = env.sum(ModKind::Base, &["BannerExtraElementalResist"]);
    let banner_life_regen_pct = env.sum(ModKind::Base, &["BannerLifeRegenPercent"]);
    // The buff loop has no actor check: skills swapped in from the paired other-set env
    // (`in_env_set = false`) apply their buffs here, computed over that env's player.
    for (i, s) in set.skills.iter().enumerate() {
        let sq = SkillQ { s, env };
        // Every active skill (the buff loop has no disable check): defer player-layer
        // `Condition:CanWither` / `WitherEffect` to Pass 2 (`apply_effects`) so wither passives
        // never pollute Pass 1's ReadTrace. Check only the skill's own ModDB layer here.
        let is_minion = s.minion.is_some();
        if is_minion {
            fx.has_minion_skill = true;
        } else {
            fx.has_player_skill = true;
        }
        let own_wither_mods = s.skill_mod_db.mods("Condition:CanWither");
        if !own_wither_mods.is_empty() {
            let mut own_db = ModDB::new();
            own_db.add_list(own_wither_mods.iter().cloned());
            own_db.conditions = s.skill_mod_db.conditions.clone();
            own_db.multipliers = s.skill_mod_db.multipliers.clone();
            own_db.stats = s.skill_mod_db.stats.clone();
            if own_db.flag(&QueryConfig { actors: Off::actors(env), ..QueryConfig::new() }, &["Condition:CanWither"]) {
                if is_minion {
                    fx.own_wither_minion = true;
                } else {
                    fx.own_wither_player = true;
                }
            }
        }
        if s.disabled.is_some() || s.flag("disable") {
            continue;
        }
        let totem = s.flag("totem");
        let el_auto = skill_is_el_banner(s);
        for b in buffs.get(i).into_iter().flatten() {
            if b.cond.as_deref().is_some_and(|c| {
                !(sq.cond(c) || (el_auto && matches!(c, "BannerPlanted" | "BannerActive")))
            }) {
                continue;
            }
            if b.enemy_cond.as_deref().is_some_and(|c| !env.enemy.get_condition(c, &enemy_q)) {
                continue;
            }
            let affected = format!("AffectedBy{}", b.name.replace(' ', ""));
            match b.kind.as_str() {
                "Buff" => {
                    if !env.mode_buffs || (totem && !b.allow_totem) {
                        continue;
                    }
                    let allies_grant = sq.flag_nil("BuffAppliesToAllies");
                    if b.apply_minions || b.apply_allies || allies_grant {
                        let (inc, more) = if b.active_skill_buff {
                            (sq.sum(ModKind::Inc, &["BuffEffect"]), sq.more(&["BuffEffect"]) * sq.calc_mod(&["Magnitude"]))
                        } else {
                            (env.sum(ModKind::Inc, &["BuffEffect"]), env.more(&["BuffEffect"]) * env.calc_mod(&["Magnitude"]))
                        };
                        fx.minion_buffs.push(MinionBuff { kind: "Buff".into(), name: b.name.clone(), mods: b.mods.clone(), skill_inc: inc, skill_more: more, allies_only_grant: !(b.apply_minions || b.apply_allies) });
                    }
                    if b.apply_not_player {
                        continue;
                    }
                    fx.player_conditions.push(affected);
                    let (inc, more) = if b.active_skill_buff {
                        (sq.sum(ModKind::Inc, &["BuffEffect", "BuffEffectOnSelf", "BuffEffectOnPlayer"]), sq.more(&["BuffEffect", "BuffEffectOnSelf"]) * sq.calc_mod(&["Magnitude"]))
                    } else {
                        (env.sum(ModKind::Inc, &["BuffEffect", "BuffEffectOnSelf", "BuffEffectOnPlayer"]), env.more(&["BuffEffect", "BuffEffectOnSelf"]) * env.calc_mod(&["Magnitude"]))
                    };
                    let inc = inc + sq.sum(ModKind::Inc, &[&format!("{}Effect", b.name.replace(' ', ""))]);
                    let src = scaled(&b.mods, (1.0 + inc / 100.0) * more, false);
                    merge_player_buff(&mut player_buffs, &mut order, &b.name, src, sq.data("thisIsNotABuff"));
                }
                "Aura" => {
                    if !env.mode_buffs {
                        continue;
                    }
                    let is_banner = s.has_type(cat, "Banner") && s.effect.id != "MountedChargePlayer";
                    let explicit_banner_planted = sq.cond("BannerPlanted") || sq.cond("BannerActive");
                    if is_banner && !(el_auto || explicit_banner_planted) {
                        continue;
                    }
                    let banner_ele_mod = (is_banner && banner_extra_ele_res != 0.0).then(|| {
                        let mut m = Mod::num("ElementalResist", ModKind::Base, banner_extra_ele_res);
                        m.source_label = Some("Inspiring Leader".into());
                        m
                    });
                    let banner_regen_mod = (is_banner && banner_life_regen_pct != 0.0).then(|| {
                        let mut m = Mod::num("LifeRegenPercent", ModKind::Base, banner_life_regen_pct);
                        m.source_label = Some("Inspiring Leader".into());
                        m
                    });
                    // Enduring Legacy `enduring_legacy_aura_effect_+%_final` scaling:
                    // - When a banner is socketed inside Enduring Legacy, the pack's statMap may
                    //   already apply `AuraEffect MORE` from `SupportEnduringLegacyReservationPlayer`,
                    //   or our native mapping may carry `EnduringLegacyAuraEffect`.
                    // - If the banner is ALSO planted (`explicit_banner_planted`), strongest wins:
                    //   the planted banner's full strength (without EL penalty) beats EL's penalty.
                    let el_scale_factor = if is_banner && el_auto {
                        let el_pack_more = s
                            .skill_mod_db
                            .mods("AuraEffect")
                            .iter()
                            .filter(|m| {
                                m.kind == ModKind::More
                                    && m.source_label.as_deref() == Some("Skill:SupportEnduringLegacyReservationPlayer")
                            })
                            .fold(1.0_f64, |acc, m| acc * (1.0 + m.number().unwrap_or(0.0) / 100.0));
                        let el_native_more = {
                            let own = sq.more(&["EnduringLegacyAuraEffect"]);
                            if own != 1.0 {
                                own
                            } else if el_pack_more == 1.0 {
                                el_fallback_more
                            } else {
                                1.0
                            }
                        };
                        if explicit_banner_planted {
                            // Strongest-wins: compare planted (undoing pack EL penalty) vs EL-active.
                            let planted_factor = if el_pack_more > 0.0 { 1.0 / el_pack_more } else { 1.0 };
                            planted_factor.max(el_native_more)
                        } else {
                            el_native_more
                        }
                    } else {
                        1.0
                    };
                    if !(env.flag(&["SelfAurasCannotAffectAllies"]) || env.flag(&["SelfAurasOnlyAffectYou"]) || env.flag(&["SelfAuraSkillsCannotAffectAllies"])) {
                        let inc = if is_banner {
                            sq.sum(ModKind::Inc, &["AuraEffect", "BuffEffect", "BannerAuraMagnitude"])
                        } else {
                            sq.sum(ModKind::Inc, &["AuraEffect", "BuffEffect"])
                        };
                        let more = sq.more(&["AuraEffect", "BuffEffect"]) * sq.calc_mod(&["Magnitude"]) * el_scale_factor;
                        let mut mods = b.mods.clone();
                        mods.extend(extra_aura_mods(env, s, "ExtraAuraEffect"));
                        if let Some(m) = &banner_ele_mod {
                            mods.push(m.clone());
                        }
                        if let Some(m) = &banner_regen_mod {
                            mods.push(m.clone());
                        }
                        fx.minion_buffs.push(MinionBuff { kind: "Aura".into(), name: b.name.clone(), mods, skill_inc: inc, skill_more: more, allies_only_grant: false });
                    }
                    if sq.data("auraCannotAffectSelf") {
                        continue;
                    }
                    let names = ["AuraEffect", "BuffEffect", "BuffEffectOnSelf", "AuraEffectOnSelf", "AuraBuffEffect", "SkillAuraEffectOnSelf"];
                    let banner_inc = if is_banner { sq.sum(ModKind::Inc, &["BannerAuraMagnitude"]) } else { 0.0 };
                    let mult = (1.0 + (sq.sum(ModKind::Inc, &names) + banner_inc) / 100.0) * sq.more(&names) * sq.calc_mod(&["Magnitude"]) * el_scale_factor;
                    fx.player_conditions.push("AffectedByAura".into());
                    if let Some(rest) = b.name.strip_prefix("Vaal ") {
                        fx.player_conditions.push(format!("AffectedBy{}", rest.replace(' ', "")));
                    }
                    fx.player_conditions.push(affected);
                    let mut src = scaled(&b.mods, mult, false);
                    src.extend(scaled(&extra_aura_mods(env, s, "ExtraAuraEffect"), mult, false));
                    if let Some(m) = banner_ele_mod {
                        src.extend(scaled(std::slice::from_ref(&m), mult, false));
                    }
                    if let Some(m) = banner_regen_mod {
                        src.extend(scaled(std::slice::from_ref(&m), mult, false));
                    }
                    merge_player_buff(&mut player_buffs, &mut order, &b.name, src, false);
                }
                "Debuff" | "AuraDebuff" => {
                    let stacks = match &b.stack_var {
                        Some(v) => {
                            let mut c = sq.sum(ModKind::Base, &[&format!("Multiplier:{v}")]);
                            if let Some(l) = b.stack_limit {
                                c = f64::min(c, l);
                            } else if let Some(lv) = &b.stack_limit_var {
                                c = f64::min(c, sq.sum(ModKind::Base, &[&format!("Multiplier:{lv}")]));
                            }
                            c
                        }
                        None => s.skill_data.get("stackCount").copied().unwrap_or(1.0),
                    };
                    if !env.mode_effective || stacks <= 0.0 {
                        continue;
                    }
                    fx.enemy_conditions.push(affected.clone());
                    fx.player_conditions.push(affected);
                    if b.name == "Parry Debuff" {
                        fx.enemy_conditions.push("Parried".into());
                    }
                    let (mult, extra) = if b.kind == "AuraDebuff" {
                        let extra = extra_aura_mods(env, s, "ExtraAuraDebuffEffect");
                        let n = ["AuraEffect", "BuffEffect", "DebuffEffect"];
                        let mult = if env.flag(&["SelfAurasOnlyAffectYou"]) { 0.0 } else { (1.0 + sq.sum(ModKind::Inc, &n) / 100.0) * sq.more(&n) * sq.calc_mod(&["Magnitude"]) };
                        (mult, extra)
                    } else {
                        let specific = sq.calc_mod(&[&format!("{}Magnitude", b.name.replace(' ', ""))]);
                        ((1.0 + sq.sum(ModKind::Inc, &["DebuffEffect"]) / 100.0) * sq.more(&["DebuffEffect"]) * sq.calc_mod(&["Magnitude"]) * specific, Vec::new())
                    };
                    let mut src = scaled(&b.mods, mult * stacks, false);
                    src.extend(scaled(&extra, mult * stacks, false));
                    if s.skill_data.contains_key("stackCount") || b.stack_var.is_some() {
                        let mut m = Mod::num(&format!("Multiplier:{}Stack", b.name), ModKind::Base, stacks);
                        m.source_label = Some(b.name.clone());
                        src.push(m);
                    }
                    order += 1;
                    let e = debuffs.entry(b.name.clone()).or_insert((order, Vec::new()));
                    merge_buff(&mut e.1, src);
                }
                "Curse" => {
                    let mark = s.has_type(cat, "Mark");
                    if !(s.has_type(cat, "Triggered") || s.has_type(cat, "Aura")) {
                        fx.player_conditions.push(format!("SelfCast{}", b.name.replace(' ', "")));
                    }
                    let hexproof_ok = !env.enemy.flag(&enemy_q, &["Hexproof"]) || env.flag(&["CursesIgnoreHexproof"]) || sq.data("ignoreCurseLimit") || sq.data("ignoreHexproof");
                    if !((env.mode_effective && hexproof_ok) || mark) {
                        continue;
                    }
                    let is_aura = s.has_type(cat, "Aura");
                    let mut inc = sq.sum(ModKind::Inc, &["CurseEffect"]) + env.enemy.sum(ModKind::Inc, &enemy_q, &["CurseEffectOnSelf"]);
                    if is_aura {
                        inc += sq.sum(ModKind::Inc, &["AuraEffect"]);
                    }
                    let mut more = sq.more(&["CurseEffect"]) * sq.calc_mod(&["Magnitude"]);
                    if !mark {
                        more *= env.enemy.more(&enemy_q, &["CurseEffectOnSelf"]);
                    }
                    let mult = if env.flag(&["SelfAurasOnlyAffectYou"]) && is_aura { 0.0 } else { (1.0 + inc / 100.0) * more };
                    let ignore = (s.cfg.with(|q| env.player.flag(q, &["CursesIgnoreCurseLimit"])) || sq.data("ignoreCurseLimit") || sq.flag_nil("CursesIgnoreCurseLimit")) && !mark;
                    curses.push(Curse { name: b.name.clone(), priority: curse_priority(env, cat, &b.name, s), is_mark: mark, ignore_limit: ignore, mods: scaled(&b.mods, mult, true) });
                }
                other => {
                    let subject = format!("{} {other}", s.effect.id);
                    if !fx.diagnostics.iter().any(|d| d.subject == subject) {
                        fx.diagnostics.push(Diagnostic::warning("calc.unsupported_hook", CAP08, subject, "this skill buff type is not applied (minion / party / guard / warcry / link buffs)"));
                    }
                }
            }
        }
    }

    for m in minions {
        curses.extend(minion_curses(env, cat, m, &enemy_q));
        if env.rules.is_1_0() && env.mode_effective {
            // PoE2 1.0: minion skills that apply enemy Debuffs (e.g. Vaal Guard's Oil Grenade
            // -10% Elemental Exposure) feed into the shared enemy debuff table before exposure.
            for (s, mbuffs) in m.skills.iter().zip(&m.buffs) {
                let sq = SkillQ { s, env };
                for b in mbuffs.iter().filter(|b| b.kind == "Debuff") {
                    if b.cond.as_deref().is_some_and(|c| !sq.cond(c)) {
                        continue;
                    }
                    if b.enemy_cond.as_deref().is_some_and(|c| !env.enemy.get_condition(c, &enemy_q)) {
                        continue;
                    }
                    let stacks = match &b.stack_var {
                        Some(v) => {
                            let mut c = sq.sum(ModKind::Base, &[&format!("Multiplier:{v}")]);
                            if let Some(l) = b.stack_limit {
                                c = f64::min(c, l);
                            } else if let Some(lv) = &b.stack_limit_var {
                                c = f64::min(c, sq.sum(ModKind::Base, &[&format!("Multiplier:{lv}")]));
                            }
                            c
                        }
                        None => s.skill_data.get("stackCount").copied().unwrap_or(1.0),
                    };
                    if stacks <= 0.0 {
                        continue;
                    }
                    let affected = format!("AffectedBy{}", b.name.replace(' ', ""));
                    fx.enemy_conditions.push(affected.clone());
                    fx.player_conditions.push(affected);
                    if b.name == "Parry Debuff" {
                        fx.enemy_conditions.push("Parried".into());
                    }
                    let specific = sq.calc_mod(&[&format!("{}Magnitude", b.name.replace(' ', ""))]);
                    let mult = (1.0 + sq.sum(ModKind::Inc, &["DebuffEffect"]) / 100.0) * sq.more(&["DebuffEffect"]) * sq.calc_mod(&["Magnitude"]) * specific;
                    let src = scaled(&b.mods, mult * stacks, false);
                    order += 1;
                    let e = debuffs.entry(b.name.clone()).or_insert((order, Vec::new()));
                    merge_buff(&mut e.1, src);
                }
            }
        }
    }

    // PoE2 1.0 Greentusk + Engage: "Engage applies Parried on Hit while in Off-hand".
    // Activates when `parryActive` config is enabled OR on Boss/Pinnacle/Uber presets, scaling the
    // 50% base Attack (or Spell via ParryDebuffAffectsSpells) Parry Debuff by `ParryDebuffMagnitude`
    // (including Weapon Swap passive tree nodes when Greentusk is in the swap set) and setting
    // `Condition:EnemyParried` so `Ulaman's Gaze` activates cleanly.
    if env.rules.is_1_0() && env.mode_effective && has_engage {
        let active_greentusk = env.flag(&["EngageAppliesParryOnHit"]) || engage_own_greentusk;
        let swap_greentusk = swap_parry.is_some_and(|sp| sp.engage_applies_parry);
        if active_greentusk || swap_greentusk {
            let parry_configured = env.flag(&["Condition:ParryActive"]) || env.player.get_condition("ParryActive", &env.q());
            let is_boss = env.enemy.flag(&enemy_q, &["Condition:Unique"]);
            if parry_configured || is_boss {
                let mut parry_mag = env.calc_mod(&["ParryDebuffMagnitude"]).max(engage_parry_mag);
                if let Some(sp) = swap_parry.filter(|sp| sp.engage_applies_parry) {
                    parry_mag = parry_mag.max(sp.parry_debuff_magnitude);
                }
                let debuff_mult = (1.0 + env.sum(ModKind::Inc, &["DebuffEffect"]) / 100.0) * env.more(&["DebuffEffect"]) * parry_mag;
                let flags = if env.flag(&["ParryDebuffAffectsSpells"]) { ModFlags::SPELL } else { ModFlags::ATTACK };
                let mut parry_mod = Mod::num("DamageTaken", ModKind::More, 50.0).with_flags(flags);
                parry_mod.source_label = Some("Greentusk".into());
                let src = scaled(&[parry_mod], debuff_mult, false);
                order += 1;
                let e = debuffs.entry("Parry Debuff".into()).or_insert((order, Vec::new()));
                merge_buff(&mut e.1, src);
                fx.enemy_conditions.push("AffectedByParryDebuff".into());
                fx.enemy_conditions.push("Parried".into());
                fx.player_conditions.push("AffectedByParryDebuff".into());
                fx.player_conditions.push("ParryActive".into());
                fx.player_conditions.push("EnemyParried".into());
                for cond_flag in ["Condition:ParryActive", "Condition:EnemyParried"] {
                    let mut m = Mod::flag(cond_flag);
                    m.source_label = Some("Greentusk".into());
                    fx.player_mods.push(m);
                }
            }
        }
    }

    // Curse slots.
    let (curse_limit, mark_limit) = crate::perform::curse_limits(env);
    let mut curse_slots: Vec<Option<Curse>> = vec![None; curse_limit.max(0.0) as usize];
    let mut mark_slots: Vec<Option<Curse>> = vec![None; mark_limit.max(0.0) as usize];
    for c in curses.iter().filter(|c| !c.ignore_limit) {
        let slots = if c.is_mark { &mut mark_slots } else { &mut curse_slots };
        let mut slot = None;
        for (i, cur) in slots.iter().enumerate() {
            match cur {
                None => {
                    slot = Some(i);
                    break;
                }
                Some(x) if x.name == c.name => {
                    slot = if x.priority < c.priority { Some(i) } else { None };
                    break;
                }
                Some(x) => {
                    if x.priority < c.priority {
                        slot = Some(i);
                    }
                }
            }
        }
        if let Some(i) = slot {
            slots[i] = Some(c.clone());
        }
    }
    let mut final_slots: Vec<Curse> = curse_slots.into_iter().chain(mark_slots).flatten().collect();
    fx.diagnostics.extend(dropped_curses(&curses, &final_slots, curse_limit, mark_limit));
    for c in curses.iter().filter(|c| c.ignore_limit) {
        match final_slots.iter_mut().find(|x| x.name == c.name) {
            Some(x) => {
                if x.priority < c.priority {
                    *x = c.clone();
                }
            }
            None => final_slots.push(c.clone()),
        }
    }

    // Apply buff / debuff modifiers.
    let mut pb: Vec<(usize, String, Vec<Mod>, bool)> = player_buffs.into_iter().map(|(k, (o, m, nb))| (o, k, m, nb)).collect();
    pb.sort_by_key(|x| x.0);
    let mut buff_count = 0.0;
    for (_, _, mods, not_buff) in pb {
        fx.player_mods.extend(mods);
        if !not_buff {
            buff_count += 1.0;
        }
    }
    if buff_count > 0.0 {
        fx.player_multipliers.push(("BuffOnSelf".into(), buff_count));
    }
    let mut db: Vec<(usize, Vec<Mod>)> = debuffs.into_values().collect();
    db.sort_by_key(|x| x.0);
    for (_, mods) in db {
        fx.enemy_mods.extend(mods);
    }
    fx.player_multipliers.push(("CurseOnEnemy".into(), final_slots.iter().filter(|c| !c.is_mark).count() as f64));
    for c in final_slots {
        fx.enemy_conditions.push(if c.is_mark { "Marked" } else { "Cursed" }.into());
        fx.enemy_mods.extend(c.mods);
    }
    fx
}

/// Frost Bomb's compounding exposure and the exposure step of `calcs.perform` (after defence):
/// per element the strongest `<Element>Exposure` (each source scaled by global plus that
/// source skill's exposure effect, floored, times the enemy's `ExposureEffectOnSelf`) becomes a
/// negative enemy resistance.
pub fn apply_exposure(env: &mut Env<'_>, skills: &[ExposureSkill], frost_bomb_cap: f64) {
    if frost_bomb_cap > 0.0 {
        env.new_mod(Mod::num("Multiplier:FrostBombExposureCap", ModKind::Base, frost_bomb_cap), "Frost Bomb");
        let pulses = env.player.get_multiplier("FrostBombExposurePulse", &env.q());
        // PoE2 1.0.0 upgraded Frost Bomb's initial exposure from 20% to 30% (+2%/pulse up to cap).
        let base = if env.rules.is_1_0() { 30.0 } else { 20.0 };
        let v = f64::min(base + 2.0 * pulses, frost_bomb_cap);
        for e in EXPOSURE_ELEMENTS {
            let mut m = Mod::num(&format!("{e}Exposure"), ModKind::Base, v);
            m.source_label = Some("Frost Bomb".into());
            env.enemy.add_mod(m);
        }
    }
    let skill_effect = |source: Option<&str>, i: usize| -> f64 {
        let mut effect: f64 = 0.0;
        for s in skills {
            let applies = if source == Some("Config") { s.can_apply[i] } else { source.is_some_and(|src| s.sources.iter().any(|x| x == src)) };
            if applies {
                effect = f64::max(effect, s.effect[i]);
            }
        }
        effect
    };
    for (i, e) in EXPOSURE_ELEMENTS.into_iter().enumerate() {
        let eq = env.qe();
        let rows: Vec<(f64, Option<String>)> = env.enemy.tabulate(Some(ModKind::Base), &eq, &[&format!("{e}Exposure")]).into_iter().map(|r| (r.value.as_f64().unwrap_or(0.0), r.modifier.source_label.clone())).collect();
        if rows.is_empty() {
            continue;
        }
        let hit_flag = format!("Condition:HitBy{e}Damage");
        if env.flag(&["ElementalEquilibrium"]) && env.enemy.flag(&eq, &[&hit_flag]) {
            continue;
        }
        let extra = env.sum(ModKind::Base, &["ExtraExposure", &format!("Extra{e}Exposure")]);
        let global = env.sum(ModKind::Inc, &[&format!("{e}ExposureEffect")]);
        let on_self = env.enemy.more(&eq, &["ExposureEffectOnSelf"]);
        let mut magnitude = 0.0;
        let mut source: Option<String> = None;
        for (value, src) in rows {
            let eff_val = if env.rules.is_1_0() && src.as_deref() == Some("Config") && value == 20.0 {
                30.0
            } else {
                value
            };
            let se = skill_effect(src.as_deref(), i);
            let v = libm::floor((eff_val + extra) * ((global + se) / 100.0 + 1.0) * on_self);
            if v > magnitude {
                magnitude = v;
                source = src;
            }
        }
        if magnitude > 0.0 {
            if let Some(min) = env.override_num(&["ExposureMin"]) {
                magnitude = f64::max(magnitude, min);
            }
            for c in [format!("Condition:Has{e}Exposure"), "Condition:HasExposure".to_string()] {
                let mut m = Mod::flag(&c);
                m.source_label = Some(String::new());
                env.enemy.add_mod(m);
            }
            let mut m = Mod::num(&format!("{e}Resist"), ModKind::Base, -magnitude);
            m.source_label = source;
            env.enemy.add_mod(m);
            env.new_mod(Mod::flag("Condition:AppliedExposureRecently"), "");
        }
    }
}

/// Non-wither body of [`apply_effects`]: player/enemy conditions, mods, multipliers, diagnostics.
pub(crate) fn apply_effects_non_wither(env: &mut Env<'_>, fx: &SkillEffects) {
    for c in &fx.player_conditions {
        env.player.set_condition(c, true);
    }
    for c in &fx.enemy_conditions {
        env.enemy.set_condition(c, true);
    }
    env.player.add_list(fx.player_mods.clone());
    env.enemy.add_list(fx.enemy_mods.clone());
    for (name, v) in &fx.player_multipliers {
        // `BuffOnSelf` accumulates (`(multipliers[x] or 0) + 1`); `CurseOnEnemy` / `ActiveBanners` are assigned.
        let cur = if matches!(name.as_str(), "CurseOnEnemy" | "ActiveBanners") {
            0.0
        } else {
            env.player.multipliers.get(name).copied().unwrap_or(0.0)
        };
        env.player.set_multiplier(name, cur + v);
    }
    env.diagnostics.extend(fx.diagnostics.iter().cloned());
}

/// Deferred wither-stack half of [`apply_effects`] (`Condition:CanWither` / `WitherEffect` ->
/// `WitherEffectStack`), separated so Fast Paths B & C can re-run it live in ~1 µs without
/// invalidating the rest of `perform`.
pub(crate) fn apply_effects_wither(env: &mut Env<'_>, fx: &SkillEffects) {
    if fx.has_player_skill || fx.has_minion_skill {
        let need_player_can = (fx.has_player_skill && !fx.own_wither_player) || (fx.has_minion_skill && !fx.own_wither_minion);
        let player_can = need_player_can && env.player.flag(&QueryConfig { actors: Off::actors(env), ..QueryConfig::new() }, &["Condition:CanWither"]);
        if fx.own_wither_player || (fx.has_player_skill && player_can) {
            let effect = libm::floor(5.0 * (1.0 + env.sum(ModKind::Inc, &["WitherEffect"]) / 100.0));
            env.player.add_mod(Mod::num("WitherEffectStack", ModKind::Max, effect));
            env.player.add_mod(Mod::num("WitherPlayerEffectStack", ModKind::Max, effect));
        }
        if fx.own_wither_minion || (fx.has_minion_skill && player_can) {
            env.player.add_mod(Mod::num("WitherEffectStack", ModKind::Max, 5.0));
        }
    }
}

/// Apply skill effects to the env (`Apply buff/debuff modifiers` of `calcs.perform`): player
/// and enemy mods, conditions and the `BuffOnSelf` / `CurseOnEnemy` multipliers.
pub fn apply_effects(env: &mut Env<'_>, fx: &SkillEffects) {
    for c in &fx.player_conditions {
        env.player.set_condition(c, true);
    }
    for c in &fx.enemy_conditions {
        env.enemy.set_condition(c, true);
    }
    apply_effects_wither(env, fx);
    env.player.add_list(fx.player_mods.clone());
    env.enemy.add_list(fx.enemy_mods.clone());
    for (name, v) in &fx.player_multipliers {
        // `BuffOnSelf` accumulates (`(multipliers[x] or 0) + 1`); `CurseOnEnemy` / `ActiveBanners` are assigned.
        let cur = if matches!(name.as_str(), "CurseOnEnemy" | "ActiveBanners") {
            0.0
        } else {
            env.player.multipliers.get(name).copied().unwrap_or(0.0)
        };
        env.player.set_multiplier(name, cur + v);
    }
    env.diagnostics.extend(fx.diagnostics.iter().cloned());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_lists_scale_numbers_and_round_on_request() {
        let m = Mod::num("Damage", ModKind::Inc, 15.0);
        assert_eq!(scaled(std::slice::from_ref(&m), 2.0, false)[0].number(), Some(30.0));
        assert_eq!(scaled(&[m], 0.5, true)[0].number(), Some(8.0));
        assert!(global_tag(&Mod::num("X", ModKind::Base, 1.0)).is_none());
    }
}
