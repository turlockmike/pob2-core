//! Keystones, flasks, charms, charges, curses, misc buffs, extra auras, and rage.

use std::collections::BTreeMap;

use pob2_data::Diagnostic;
use pob2_mods::{ListPayload, Lit, Mod, ModFlags, ModKind, ModValue, QueryConfig};

use super::init::{lua_coerce, mult, sourced};
use super::Env;
use crate::CAP08;

/// `mergeKeystones(env)`: add the mods of every newly listed keystone once.
pub fn merge_keystones(env: &mut Env<'_>) {
    let rows: Vec<(String, Option<String>)> = env
        .player
        .tabulate(Some(ModKind::List), &env.q(), &["Keystone"])
        .into_iter()
        .filter_map(|r| match &r.value {
            ModValue::Str(s) => Some((s.clone(), r.modifier.source_label.clone())),
            _ => None,
        })
        .collect();
    for (name, source) in rows {
        if env.keystones_added.contains(&name) {
            continue;
        }
        let Some(mods) = env.tree.keystone_mods(&name) else { continue };
        env.keystones_added.insert(name);
        let re_source = source.as_deref().filter(|s| !s.to_lowercase().contains("tree"));
        for m in mods {
            let m = match re_source {
                Some(s) => sourced(m, s),
                None => m,
            };
            env.player.add_mod(lua_coerce(m));
        }
    }
}

/// Same mod parameters (`modLib.compareModParams`): name, type, flags, keyword flags, tags.
pub(crate) fn same_params(a: &Mod, b: &Mod) -> bool {
    a.name == b.name && a.kind == b.kind && a.flags == b.flags && a.keyword_flags == b.keyword_flags && a.tags == b.tags
}

/// `mergeBuff(src, destTable, destKey)`: non-LIST mods with equal params keep the larger value.
pub(crate) fn merge_buff(dest: &mut Vec<Mod>, src: Vec<Mod>) {
    for m in src {
        if m.kind != ModKind::List {
            if let Some(d) = dest.iter_mut().find(|d| same_params(&m, d)) {
                if let (Some(dv), Some(mv)) = (d.number(), m.number()) {
                    if mv > dv {
                        *d = m;
                    }
                }
                continue;
            }
        }
        dest.push(m);
    }
}

/// Insertion-ordered keyed buff lists (PoB's `flaskBuffs[key]` tables).
#[derive(Default)]
pub(super) struct BuffTable {
    keys: Vec<String>,
    lists: BTreeMap<String, Vec<Mod>>,
}

impl BuffTable {
    /// `mergeBuff(src, self, key)`.
    pub(super) fn merge(&mut self, key: &str, src: Vec<Mod>) {
        if !self.lists.contains_key(key) {
            self.keys.push(key.to_string());
        }
        merge_buff(self.lists.entry(key.to_string()).or_default(), src);
    }

    /// Every buff list in first-insertion order.
    pub(super) fn into_mods(mut self) -> Vec<Mod> {
        let mut out = Vec::new();
        for k in &self.keys {
            out.extend(self.lists.remove(k).unwrap_or_default());
        }
        out
    }
}

/// `modLib.formatModParams` stand-in used as a buff key for non-unique flasks / charms.
pub(super) fn params_key(mods: &[Mod]) -> String {
    let mut key = String::new();
    for m in mods {
        key.push_str(&format!("{}|{}|{}|{}|{:?}&", m.name, m.kind.as_str(), m.flags.0, m.keyword_flags.0, m.tags));
    }
    key
}

/// Scaled copy of a list (`ModList:ScaleAddList` into a fresh list).
pub(super) fn scaled(mods: &[Mod], scale: f64) -> Vec<Mod> {
    if scale == 1.0 {
        mods.to_vec()
    } else {
        crate::item::scale_mods(mods, scale)
    }
}

/// The flask outputs `calcs.perform` writes before merging flasks: `FlaskEffect` (player
/// `FlaskEffect` INC) and the charge generation per second, `FlaskChargeGen` = BASE
/// `FlaskChargesGenerated`, plus the Life / Mana / Utility specific BASE for each flask type.
pub(super) fn flask_outputs(env: &mut Env<'_>) {
    let q_player = QueryConfig { actor: Some("player"), ..env.q() };
    let effect_inc = env.player.sum(ModKind::Inc, &q_player, &["FlaskEffect"]);
    let gen = env.sum(ModKind::Base, &["FlaskChargesGenerated"]);
    let per_type: [(&str, f64); 3] = [
        ("LifeFlaskChargeGen", gen + env.sum(ModKind::Base, &["LifeFlaskChargesGenerated"])),
        ("ManaFlaskChargeGen", gen + env.sum(ModKind::Base, &["ManaFlaskChargesGenerated"])),
        ("UtilityFlaskChargeGen", gen + env.sum(ModKind::Base, &["UtilityFlaskChargesGenerated"])),
    ];
    env.out("FlaskEffect", effect_inc);
    env.out("FlaskChargeGen", gen);
    for (k, v) in per_type {
        env.out(k, v);
    }
}

/// `mergeFlasks(env.flasks, false, true)` for the player (minion sharing is CAP-07).
pub(super) fn merge_flasks(env: &mut Env<'_>) {
    let q_player = QueryConfig { actor: Some("player"), ..env.q() };
    let effect_inc = env.player.sum(ModKind::Inc, &q_player, &["FlaskEffect"]);
    let effect_inc_magic = env.player.sum(ModKind::Inc, &q_player, &["MagicUtilityFlaskEffect"]);
    let no_life_outside_leech = env.flag(&["CannotRecoverLifeOutsideLeech"]);
    let mut buffs = BuffTable::default();
    let mut conds: Vec<String> = Vec::new();
    let flasks = env.flasks.clone();
    for f in &flasks {
        let it = &f.item;
        let base_flask = f.parsed.base.flask.as_ref();
        conds.push("UsingFlask".into());
        conds.push(format!("Using{}", it.base_name.split_whitespace().collect::<String>()));
        if base_flask.is_some_and(|b| b.life.is_some()) && !no_life_outside_leech {
            conds.push("UsingLifeFlask".into());
        }
        if base_flask.is_some_and(|b| b.mana.is_some()) {
            conds.push("UsingManaFlask".into());
        }
        let fd_inc = it.flask_data.as_ref().map_or(0.0, |d| d.effect_inc);
        let mut inc = effect_inc + fd_inc;
        if it.rarity == pob2_model::Rarity::Magic && !base_flask.is_some_and(|b| b.life.is_some() || b.mana.is_some()) {
            inc += effect_inc_magic;
        }
        let effect = 1.0 + inc / 100.0;
        if !it.buff_mods.is_empty() {
            let src = scaled(&it.buff_mods, effect);
            buffs.merge(&it.base_name, src);
        }
        if !it.mods.is_empty() {
            let src = scaled(&it.mods, effect);
            let key = if it.rarity.is_unique() { it.title.clone().unwrap_or_default() } else { params_key(&it.mods) };
            buffs.merge(&key, src);
        }
    }
    if !env.flag(&["FlasksDoNotApplyToPlayer"]) {
        for c in conds {
            env.player.set_condition(&c, true);
        }
        env.player.add_list(buffs.into_mods());
    }
}

/// `mergeCharms(env.charms)` with `CharmLimit = min(Override or (base_free + Σ BASE), max_charms)`.
/// In PoE2 1.0.0 every character gets 1 free baseline charm slot without a belt (cap 6);
/// in 0.5.5 `base_free = 0` (cap 3).
pub(super) fn merge_charms(env: &mut Env<'_>) {
    let q_player = QueryConfig { actor: Some("player"), ..env.q() };
    let effect_inc = env.player.sum(ModKind::Inc, &q_player, &["CharmEffect"]);
    let effect_inc_magic = env.player.sum(ModKind::Inc, &q_player, &["MagicCharmEffect"]);
    let max_charms = if env.rules.is_1_0() { 6.0 } else { 3.0 };
    let base_free = if env.rules.is_1_0() { 1.0 } else { 0.0 };
    let mut limit = f64::min(
        env.override_num(&["CharmLimit"])
            .unwrap_or_else(|| base_free + env.sum(ModKind::Base, &["CharmLimit"])),
        max_charms,
    );
    env.out("CharmEffect", effect_inc);
    env.out("CharmLimit", limit);
    let mut buffs = BuffTable::default();
    let mut conds: Vec<String> = Vec::new();
    let charms = env.charms.clone();
    for (i, c) in charms.iter().enumerate() {
        if limit <= 0.0 {
            for skipped in &charms[i..] {
                env.diagnostics.push(Diagnostic::info("calc.charm_over_limit", CAP08, &skipped.slot, "active charm beyond CharmLimit; not applied"));
            }
            break;
        }
        limit -= 1.0;
        let it = &c.item;
        conds.push("UsingCharm".into());
        conds.push(format!("Using{}", it.base_name.split_whitespace().collect::<String>()));
        let mut inc = effect_inc + it.charm_data.as_ref().map_or(0.0, |d| d.effect_inc);
        if it.rarity == pob2_model::Rarity::Magic {
            inc += effect_inc_magic;
        }
        let effect = 1.0 + inc / 100.0;
        if !it.buff_mods.is_empty() {
            let src = scaled(&it.buff_mods, effect);
            buffs.merge(&it.base_name, src);
        }
        if !it.mods.is_empty() {
            let src = scaled(&it.mods, effect);
            let key = if it.rarity.is_unique() { it.title.clone().unwrap_or_default() } else { params_key(&it.mods) };
            buffs.merge(&key, src);
        }
    }
    env.out("EmptyCharms", limit);
    for c in conds {
        env.player.set_condition(&c, true);
    }
    env.player.add_list(buffs.into_mods());
}

/// `doActorCharges` for the player: Power, Frenzy, Endurance, alternate charges, conversions,
/// totals / removable counts and the `<Type>Charge` multipliers per-charge mods read.
pub fn charges(env: &mut Env<'_>) {
    let pos = |v: f64| f64::max(v, 0.0);
    let sum = |env: &Env<'_>, n: &str| env.sum(ModKind::Base, &[n]);
    let charge_duration = sum(env, "ChargeDuration");
    let duration = |env: &Env<'_>, dur_key: &str| libm::floor(charge_duration * env.calc_mod(&[dur_key, "ChargeDuration"]));
    let mut power_min = pos(sum(env, "PowerChargesMin"));
    let power_max = env.override_num(&["PowerChargesMax"]).unwrap_or_else(|| pos(sum(env, "PowerChargesMax")));
    let power_duration = duration(env, "PowerChargesDuration");
    let frenzy_link = env.flag(&["MaximumFrenzyChargesIsMaximumPowerCharges"]);
    let mut frenzy_min = pos(sum(env, "FrenzyChargesMin"));
    let frenzy_max = env.override_num(&["FrenzyChargesMax"]).unwrap_or_else(|| pos(if frenzy_link { power_max } else { sum(env, "FrenzyChargesMax") }));
    let frenzy_duration = duration(env, "FrenzyChargesDuration");
    let endurance_link = env.flag(&["MaximumEnduranceChargesIsMaximumFrenzyCharges"]);
    let mut endurance_min = pos(sum(env, "EnduranceChargesMin"));
    let endurance_max = pos(env.override_num(&["EnduranceChargesMax"]).unwrap_or_else(|| if endurance_link { frenzy_max } else { sum(env, "EnduranceChargesMax") }));
    let endurance_duration = duration(env, "EnduranceChargesDuration");
    let f = |env: &Env<'_>, n: &str| env.flag(&[n]);
    let brutal_min = pos(if f(env, "MinimumEnduranceChargesEqualsMinimumBrutalCharges") { if f(env, "MinimumEnduranceChargesIsMaximumEnduranceCharges") { endurance_max } else { endurance_min } } else { 0.0 });
    let brutal_max = pos(if f(env, "MaximumEnduranceChargesEqualsMaximumBrutalCharges") { endurance_max } else { 0.0 });
    let absorption_min = pos(if f(env, "MinimumPowerChargesEqualsMinimumAbsorptionCharges") { if f(env, "MinimumPowerChargesIsMaximumPowerCharges") { power_max } else { power_min } } else { 0.0 });
    let absorption_max = pos(if f(env, "MaximumPowerChargesEqualsMaximumAbsorptionCharges") { power_max } else { 0.0 });
    let affliction_min = pos(if f(env, "MinimumFrenzyChargesEqualsMinimumAfflictionCharges") { if f(env, "MinimumFrenzyChargesIsMaximumFrenzyCharges") { frenzy_max } else { frenzy_min } } else { 0.0 });
    let affliction_max = pos(if f(env, "MaximumFrenzyChargesEqualsMaximumAfflictionCharges") { frenzy_max } else { 0.0 });
    let siphoning_max = pos(sum(env, "SiphoningChargesMax"));
    let challenger_max = pos(sum(env, "ChallengerChargesMax"));
    let blitz_max = pos(sum(env, "BlitzChargesMax"));
    let inspiration_max = pos(sum(env, "InspirationChargesMax"));
    let blood_max = pos(sum(env, "BloodChargesMax"));
    let spirit_max = pos(sum(env, "SpiritChargesMax"));
    let crab_max = pos(sum(env, "CrabBarriersMax"));
    if f(env, "MinimumFrenzyChargesIsMaximumFrenzyCharges") {
        frenzy_min = frenzy_max;
    }
    if f(env, "MinimumEnduranceChargesIsMaximumEnduranceCharges") {
        endurance_min = endurance_max;
    }
    if f(env, "MinimumPowerChargesIsMaximumPowerCharges") {
        power_min = power_max;
    }
    // Active counts.
    let used = |env: &Env<'_>, cond_key: &str, count_key: &str, max: f64| if env.flag(&[cond_key]) { env.override_num(&[count_key]).unwrap_or(max) } else { 0.0 };
    let (mut power, mut absorption) = (used(env, "Condition:UsePowerCharges", "PowerCharges", power_max), 0.0);
    if f(env, "PowerChargesConvertToAbsorptionCharges") {
        absorption = f64::max(power, f64::min(absorption_max, absorption_min));
        power = 0.0;
    } else {
        power = f64::max(power, f64::min(power_max, power_min));
    }
    let removable_power = pos(power - power_min);
    let extra_consumable = if removable_power > 0.0 { sum(env, "Multiplier:ExtraConsumablePowerCharges") } else { 0.0 };
    let removable_power = removable_power + extra_consumable;
    let (mut frenzy, mut affliction) = (used(env, "Condition:UseFrenzyCharges", "FrenzyCharges", frenzy_max), 0.0);
    if f(env, "FrenzyChargesConvertToAfflictionCharges") {
        affliction = f64::max(frenzy, f64::min(affliction_max, affliction_min));
        frenzy = 0.0;
    } else {
        frenzy = f64::max(frenzy, f64::min(frenzy_max, frenzy_min));
    }
    let removable_frenzy = pos(frenzy - frenzy_min);
    let (mut endurance, mut brutal) = (used(env, "Condition:UseEnduranceCharges", "EnduranceCharges", endurance_max), 0.0);
    if f(env, "EnduranceChargesConvertToBrutalCharges") {
        brutal = f64::max(endurance, f64::min(brutal_max, brutal_min));
        endurance = 0.0;
    } else {
        endurance = f64::max(endurance, f64::min(endurance_max, endurance_min));
    }
    let removable_endurance = pos(endurance - endurance_min);
    let flagged = |env: &Env<'_>, flag: &str, kind: &str, max: f64| if env.flag(&[flag]) { env.override_num(&[kind]).unwrap_or(max) } else { 0.0 };
    let siphoning = flagged(env, "UseSiphoningCharges", "SiphoningCharges", siphoning_max);
    let challenger = flagged(env, "UseChallengerCharges", "ChallengerCharges", challenger_max);
    let blitz = flagged(env, "UseBlitzCharges", "BlitzCharges", blitz_max);
    // `if actor == env.player`: a minion env (whose parent is the player) keeps 0.
    let inspiration = if env.parent.is_none() { env.override_num(&["InspirationCharges"]).unwrap_or(inspiration_max) } else { 0.0 };
    let ghost = flagged(env, "UseGhostShrouds", "GhostShrouds", 3.0);
    let blood = f64::min(env.override_num(&["BloodCharges"]).unwrap_or(blood_max), blood_max);
    let spirit = f64::min(env.override_num(&["SpiritCharges"]).unwrap_or(0.0), spirit_max);
    let crab = f64::min(env.override_num(&["CrabBarriers"]).unwrap_or(crab_max), crab_max);
    if f(env, "HaveMaximumPowerCharges") {
        power = power_max;
    }
    if f(env, "HaveMaximumFrenzyCharges") {
        frenzy = frenzy_max;
    }
    if f(env, "HaveMaximumEnduranceCharges") {
        endurance = endurance_max;
    }
    let total = power + frenzy + endurance;
    let removable_total = removable_endurance + removable_frenzy + removable_power;
    for (k, v) in [
        ("PowerChargesMin", power_min),
        ("PowerChargesMax", power_max),
        ("PowerChargesDuration", power_duration),
        ("FrenzyChargesMin", frenzy_min),
        ("FrenzyChargesMax", frenzy_max),
        ("FrenzyChargesDuration", frenzy_duration),
        ("EnduranceChargesMin", endurance_min),
        ("EnduranceChargesMax", endurance_max),
        ("EnduranceChargesDuration", endurance_duration),
        ("SiphoningChargesMax", siphoning_max),
        ("ChallengerChargesMax", challenger_max),
        ("BlitzChargesMax", blitz_max),
        ("InspirationChargesMax", inspiration_max),
        ("CrabBarriersMax", crab_max),
        ("BrutalChargesMin", brutal_min),
        ("BrutalChargesMax", brutal_max),
        ("AbsorptionChargesMin", absorption_min),
        ("AbsorptionChargesMax", absorption_max),
        ("AfflictionChargesMin", affliction_min),
        ("AfflictionChargesMax", affliction_max),
        ("BloodChargesMax", blood_max),
        ("SpiritChargesMax", spirit_max),
        ("PowerCharges", power),
        ("FrenzyCharges", frenzy),
        ("EnduranceCharges", endurance),
        ("SiphoningCharges", siphoning),
        ("ChallengerCharges", challenger),
        ("BlitzCharges", blitz),
        ("InspirationCharges", inspiration),
        ("GhostShrouds", ghost),
        ("BrutalCharges", brutal),
        ("AbsorptionCharges", absorption),
        ("AfflictionCharges", affliction),
        ("BloodCharges", blood),
        ("SpiritCharges", spirit),
        ("CrabBarriers", crab),
        ("RemovablePowerCharges", removable_power),
        ("RemovableFrenzyCharges", removable_frenzy),
        ("RemovableEnduranceCharges", removable_endurance),
        ("TotalCharges", total),
        ("RemovableTotalCharges", removable_total),
    ] {
        env.out(k, v);
    }
    for (k, v) in [
        ("PowerCharge", power),
        ("PowerChargeMax", power_max),
        ("RemovablePowerCharge", removable_power),
        ("FrenzyCharge", frenzy),
        ("RemovableFrenzyCharge", removable_frenzy),
        ("EnduranceCharge", endurance),
        ("RemovableEnduranceCharge", removable_endurance),
        ("TotalCharges", total),
        ("RemovableTotalCharges", removable_total),
        ("SiphoningCharge", siphoning),
        ("ChallengerCharge", challenger),
        ("BlitzCharge", blitz),
        ("InspirationCharge", inspiration),
        ("GhostShroud", ghost),
        ("CrabBarrier", crab),
        ("BrutalCharge", brutal),
        ("AbsorptionCharge", absorption),
        ("AfflictionCharge", affliction),
        ("BloodCharge", blood),
        ("SpiritCharge", spirit),
    ] {
        env.player.set_multiplier(k, v);
    }
}

/// `output.EnemyCurseLimit` (maximum Power Charges with `CurseLimitIsMaximumPowerCharges`,
/// else Σ BASE `EnemyCurseLimit`) and `output.EnemyMarkLimit` (Σ BASE `EnemyMarkLimit`).
pub fn curse_limits(env: &Env<'_>) -> (f64, f64) {
    let curse = if env.flag(&["CurseLimitIsMaximumPowerCharges"]) { env.output.num("PowerChargesMax") } else { env.sum(ModKind::Base, &["EnemyCurseLimit"]) };
    (curse, env.sum(ModKind::Base, &["EnemyMarkLimit"]))
}

/// The `doActorMisc` buffs that change Phase 1 outputs (movement / action speed, evasion,
/// physical damage reduction): Onslaught, Adrenaline, Her Embrace, Elusive, Withered (on the
/// enemy from `WitherEffectStack`, on self from `CanBeWithered`), Blind, Chill and Freeze on
/// self, Maddening Presence.
/// Withered-enemy half of [`misc_buffs`] (`WitherEffectStack` -> `Condition:CanWither` +
/// enemy `ChaosDamageTaken` / `FireDamageTaken`), separated so Fast Paths B & C can run it live.
pub(crate) fn misc_buffs_wither(env: &mut Env<'_>) {
    if !env.mode_combat {
        return;
    }
    if let Some(effect) = env.max(&["WitherEffectStack"]) {
        env.new_mod(Mod::flag("Condition:CanWither"), "Config");
        let withered = || mult("WitheredStack", &[("limit", Lit::Num(10.0))]);
        if env.rules.is_1_0() {
            let m = sourced(Mod::num("DamageTakenOverTime", ModKind::Inc, effect).tag(withered()), "Withered");
            env.enemy.add_mod(m);
            if env.flag(&["WitheringDisintegration"]) {
                let hit_m = sourced(
                    Mod::num("ChaosDamageTaken", ModKind::Inc, effect)
                        .with_keywords(pob2_mods::KeywordFlags::HIT)
                        .tag(withered()),
                    "Withered",
                );
                env.enemy.add_mod(hit_m);
            }
        } else {
            let mut m = sourced(Mod::num("ChaosDamageTaken", ModKind::Inc, effect).tag(withered()), "Withered");
            env.enemy.add_mod(m.clone());
            if env.flag(&["WitherIncreasesFireDamageTaken"]) {
                m.name = "FireDamageTaken".into();
                env.enemy.add_mod(m);
            }
        }
    }
}

/// Apply Critical Weakness stacks from config or skill sources to `env.enemy`:
/// - 0.5: +0.5% Critical Strike Chance per stack (max 20) as `SelfCritChance` (scaled by `% inc crit`).
/// - 1.0: +1% Total Critical Hit Chance per stack (max 10) as `SelfTotalCritChance` (flat/unscaled).
fn apply_critical_weakness(env: &mut Env<'_>) {
    if !env.mode_effective {
        return;
    }
    let active = env.enemy.flag(&env.qe(), &["Condition:ApplyCriticalWeakness"]) || env.flag(&["ApplyCriticalWeakness"]);
    if !active {
        return;
    }
    let stacks = env.enemy.sum(ModKind::Base, &env.qe(), &["Multiplier:CriticalWeaknessStack"]);
    if stacks <= 0.0 {
        return;
    }
    let m = if env.rules.is_1_0() {
        sourced(Mod::num("SelfTotalCritChance", ModKind::Base, stacks.min(10.0)), "Critical Weakness")
    } else {
        sourced(Mod::num("SelfCritChance", ModKind::Base, 0.5 * stacks.min(20.0)), "Critical Weakness")
    };
    env.enemy.add_mod(m);
}

/// Non-wither body of [`misc_buffs`].
pub(crate) fn misc_buffs_non_wither(env: &mut Env<'_>) {
    if !env.mode_combat {
        return;
    }
    let buff_inc = env.sum(ModKind::Inc, &["BuffEffectOnSelf"]);
    if env.flag(&["Onslaught"]) {
        let onslaught_inc = env.sum(ModKind::Inc, &["OnslaughtEffect", "BuffEffectOnSelf"]) / 100.0;
        let effect = libm::floor(10.0 * (1.0 + onslaught_inc));
        env.new_mod(Mod::num("Speed", ModKind::Inc, 2.0 * effect).with_flags(ModFlags::ATTACK), "Onslaught");
        env.new_mod(Mod::num("Speed", ModKind::Inc, 2.0 * effect).with_flags(ModFlags::CAST), "Onslaught");
        env.new_mod(Mod::num("WarcrySpeed", ModKind::Inc, 2.0 * effect), "Onslaught");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, effect), "Onslaught");
    }
    if env.flag(&["UnholyMight"]) {
        let effect = 1.0 + buff_inc / 100.0;
        env.new_mod(Mod::num("Multiplier:UnholyMightMagnitude", ModKind::Base, 100.0), "Unholy Might");
        env.new_mod(Mod::num("DamageGainAsChaos", ModKind::Base, 0.3 * effect).tag(mult("UnholyMightMagnitude", &[])), "Unholy Might");
    }
    if env.flag(&["ChaoticMight"]) {
        let effect = libm::floor(30.0 * (1.0 + buff_inc / 100.0));
        env.new_mod(Mod::num("PhysicalDamageGainAsChaos", ModKind::Base, effect), "Chaotic Might");
    }
    if env.flag(&["Adrenaline"]) {
        let e = 1.0 + buff_inc / 100.0;
        env.new_mod(Mod::num("Damage", ModKind::Inc, libm::floor(100.0 * e)), "Adrenaline");
        env.new_mod(Mod::num("Speed", ModKind::Inc, libm::floor(25.0 * e)).with_flags(ModFlags::ATTACK), "Adrenaline");
        env.new_mod(Mod::num("Speed", ModKind::Inc, libm::floor(25.0 * e)).with_flags(ModFlags::CAST), "Adrenaline");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, libm::floor(25.0 * e)), "Adrenaline");
        env.new_mod(Mod::num("PhysicalDamageReduction", ModKind::Base, libm::floor(10.0 * e)), "Adrenaline");
    }
    if env.flag(&["HerEmbrace"]) {
        env.player.set_condition("HerEmbrace", true);
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, 20.0), "Her Embrace");
    }
    if env.flag(&["Elusive"]) {
        let q = QueryConfig { source: Some("Skill"), ..env.q() };
        let max_skill_inc = env.player.max_val(&q, &["ElusiveEffect"]).unwrap_or(0.0);
        let inc = env.sum(ModKind::Inc, &["ElusiveEffect", "BuffEffectOnSelf"]) + max_skill_inc;
        let effect = 1.0 + inc / 100.0;
        env.player.set_condition("Elusive", true);
        env.new_mod(Mod::num("AvoidAllDamageFromHitsChance", ModKind::Base, libm::floor(15.0 * effect)), "Elusive");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, libm::floor(30.0 * effect)), "Elusive");
    }
    if env.flag(&["Condition:CanBeWithered"]) {
        let effect = 5.0 * (100.0 + env.sum(ModKind::Inc, &["WitherEffectOnSelf"])) / 100.0 * env.more(&["WitherEffectOnSelf"]);
        let stat = if env.rules.is_1_0() { "DamageTakenOverTime" } else { "ChaosDamageTaken" };
        env.new_mod(Mod::num(stat, ModKind::Inc, effect).tag(mult("WitheredStack", &[("limit", Lit::Num(10.0))])), "Withered");
    }
    apply_critical_weakness(env);
    if env.flag(&["Blind"]) && !env.flag(&["CannotBeBlinded"]) && !env.flag(&["IgnoreBlindHitChance"]) {
        let mut effect = 1.0 + env.sum(ModKind::Inc, &["BlindEffect", "BuffEffectOnSelf"]) / 100.0;
        if let Some(o) = env.override_num(&["BlindEffect"]) {
            effect = f64::min(o / 100.0, effect);
        }
        let base = if env.flag(&["BlindEffectReversed"]) { 20.0 } else { -20.0 };
        env.new_mod(Mod::num("Accuracy", ModKind::More, libm::floor(base * effect)), "Blind");
        env.new_mod(Mod::num("Evasion", ModKind::More, libm::floor(base * effect)), "Blind");
    }
    if env.flag(&["Chill"]) {
        let chill = env.override_num(&["ChillVal"]).unwrap_or(30.0);
        let chill_self = if env.flag(&["Condition:ChilledSelf"]) { env.sum(ModKind::Inc, &["EnemyChillMagnitude"]) / 100.0 } else { 0.0 };
        let total = env.calc_mod(&["SelfChillEffect"]) + chill_self;
        let max = env.override_num(&["ChillMax"]).unwrap_or_else(|| env.game.game_const("ChillMaxEffect"));
        let effect = f64::min(f64::max(libm::floor(chill * total), 0.0), max);
        let sign = if env.flag(&["SelfChillEffectIsReversed"]) { 1.0 } else { -1.0 };
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, effect * sign), "Chill");
    }
    if env.flag(&["Freeze"]) {
        let effect = f64::max(libm::floor(70.0 * env.calc_mod(&["SelfChillEffect"])), 0.0);
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, -effect), "Freeze");
    }
    rage(env);
    if env.flag(&["HasMaddeningPresence"]) {
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, -10.0), "Maddening Presence");
        env.new_mod(Mod::num("Damage", ModKind::Inc, -10.0), "Maddening Presence");
    }
}

/// Combat misc buffs (`calcs.perform` stage 14: Onslaught, Unholy Might, Tailwind, Arcane Surge
/// setup, Wither, etc.).
pub fn misc_buffs(env: &mut Env<'_>) {
    if !env.mode_combat {
        return;
    }
    let buff_inc = env.sum(ModKind::Inc, &["BuffEffectOnSelf"]);
    if env.flag(&["Onslaught"]) {
        let onslaught_inc = env.sum(ModKind::Inc, &["OnslaughtEffect", "BuffEffectOnSelf"]) / 100.0;
        let effect = libm::floor(10.0 * (1.0 + onslaught_inc));
        env.new_mod(Mod::num("Speed", ModKind::Inc, 2.0 * effect).with_flags(ModFlags::ATTACK), "Onslaught");
        env.new_mod(Mod::num("Speed", ModKind::Inc, 2.0 * effect).with_flags(ModFlags::CAST), "Onslaught");
        env.new_mod(Mod::num("WarcrySpeed", ModKind::Inc, 2.0 * effect), "Onslaught");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, effect), "Onslaught");
    }
    if env.flag(&["UnholyMight"]) {
        let effect = 1.0 + buff_inc / 100.0;
        env.new_mod(Mod::num("Multiplier:UnholyMightMagnitude", ModKind::Base, 100.0), "Unholy Might");
        env.new_mod(Mod::num("DamageGainAsChaos", ModKind::Base, 0.3 * effect).tag(mult("UnholyMightMagnitude", &[])), "Unholy Might");
    }
    if env.flag(&["ChaoticMight"]) {
        let effect = libm::floor(30.0 * (1.0 + buff_inc / 100.0));
        env.new_mod(Mod::num("PhysicalDamageGainAsChaos", ModKind::Base, effect), "Chaotic Might");
    }
    if env.flag(&["Adrenaline"]) {
        let e = 1.0 + buff_inc / 100.0;
        env.new_mod(Mod::num("Damage", ModKind::Inc, libm::floor(100.0 * e)), "Adrenaline");
        env.new_mod(Mod::num("Speed", ModKind::Inc, libm::floor(25.0 * e)).with_flags(ModFlags::ATTACK), "Adrenaline");
        env.new_mod(Mod::num("Speed", ModKind::Inc, libm::floor(25.0 * e)).with_flags(ModFlags::CAST), "Adrenaline");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, libm::floor(25.0 * e)), "Adrenaline");
        env.new_mod(Mod::num("PhysicalDamageReduction", ModKind::Base, libm::floor(10.0 * e)), "Adrenaline");
    }
    if env.flag(&["HerEmbrace"]) {
        env.player.set_condition("HerEmbrace", true);
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, 20.0), "Her Embrace");
    }
    if env.flag(&["Elusive"]) {
        let q = QueryConfig { source: Some("Skill"), ..env.q() };
        let max_skill_inc = env.player.max_val(&q, &["ElusiveEffect"]).unwrap_or(0.0);
        let inc = env.sum(ModKind::Inc, &["ElusiveEffect", "BuffEffectOnSelf"]) + max_skill_inc;
        let effect = 1.0 + inc / 100.0;
        env.player.set_condition("Elusive", true);
        env.new_mod(Mod::num("AvoidAllDamageFromHitsChance", ModKind::Base, libm::floor(15.0 * effect)), "Elusive");
        env.new_mod(Mod::num("MovementSpeed", ModKind::Inc, libm::floor(30.0 * effect)), "Elusive");
    }
    misc_buffs_wither(env);
    if env.flag(&["Condition:CanBeWithered"]) {
        let effect = 5.0 * (100.0 + env.sum(ModKind::Inc, &["WitherEffectOnSelf"])) / 100.0 * env.more(&["WitherEffectOnSelf"]);
        let stat = if env.rules.is_1_0() { "DamageTakenOverTime" } else { "ChaosDamageTaken" };
        env.new_mod(Mod::num(stat, ModKind::Inc, effect).tag(mult("WitheredStack", &[("limit", Lit::Num(10.0))])), "Withered");
    }
    apply_critical_weakness(env);
    if env.flag(&["Blind"]) && !env.flag(&["CannotBeBlinded"]) && !env.flag(&["IgnoreBlindHitChance"]) {
        let mut effect = 1.0 + env.sum(ModKind::Inc, &["BlindEffect", "BuffEffectOnSelf"]) / 100.0;
        if let Some(o) = env.override_num(&["BlindEffect"]) {
            effect = f64::min(o / 100.0, effect);
        }
        let base = if env.flag(&["BlindEffectReversed"]) { 20.0 } else { -20.0 };
        env.new_mod(Mod::num("Accuracy", ModKind::More, libm::floor(base * effect)), "Blind");
        env.new_mod(Mod::num("Evasion", ModKind::More, libm::floor(base * effect)), "Blind");
    }
    if env.flag(&["Chill"]) {
        let chill = env.override_num(&["ChillVal"]).unwrap_or(30.0);
        let chill_self = if env.flag(&["Condition:ChilledSelf"]) { env.sum(ModKind::Inc, &["EnemyChillMagnitude"]) / 100.0 } else { 0.0 };
        let total = env.calc_mod(&["SelfChillEffect"]) + chill_self;
        let max = env.override_num(&["ChillMax"]).unwrap_or_else(|| env.game.game_const("ChillMaxEffect"));
        let effect = f64::min(f64::max(libm::floor(chill * total), 0.0), max);
        let sign = if env.flag(&["SelfChillEffectIsReversed"]) { 1.0 } else { -1.0 };
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, effect * sign), "Chill");
    }
    if env.flag(&["Freeze"]) {
        let effect = f64::max(libm::floor(70.0 * env.calc_mod(&["SelfChillEffect"])), 0.0);
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, -effect), "Freeze");
    }
    rage(env);
    if env.flag(&["HasMaddeningPresence"]) {
        env.new_mod(Mod::num("ActionSpeed", ModKind::Inc, -10.0), "Maddening Presence");
        env.new_mod(Mod::num("Damage", ModKind::Inc, -10.0), "Maddening Presence");
    }
}

/// `value.mod` of a wrapper LIST payload plus its other named fields. Lua reads `value.mod`
/// whatever else the table holds, so a payload with positional members (Blackened Heart's
/// `{ mod = …, { type = "GlobalEffect", … } }`, kept lossless as `ListPayload::Custom`) yields
/// its inner mod exactly like a plain `Wrapped` one.
pub(crate) fn payload_mod(v: &ModValue) -> Option<(Mod, BTreeMap<String, Lit>)> {
    match v {
        ModValue::List(ListPayload::Wrapped { inner, fields }) => Some(((**inner).clone(), fields.clone())),
        ModValue::List(ListPayload::Custom(t)) => {
            let inner = t.get("mod").and_then(Mod::from_lit)?;
            let mut fields = t.map.clone();
            fields.remove("mod");
            Some((inner, fields))
        }
        _ => None,
    }
}

/// "Check for extra auras" of `calcs.perform`: every player `ExtraAura` payload that is not
/// `onlyAllies` is added scaled by `BuffEffectOnSelf` / `AuraEffectOnSelf` (counting towards
/// `BuffOnSelf` unless `notBuff`); with a totem main skill a `Totem`-renamed copy is added too
/// (except Speed / CritMultiplier / CritChance), unless self auras cannot affect allies.
pub(super) fn extra_auras(env: &mut Env<'_>) {
    let rows: Vec<(Mod, bool, bool)> = env
        .player
        .tabulate(None, &env.q(), &["ExtraAura"])
        .into_iter()
        .filter_map(|r| {
            let (mut m, fields) = payload_mod(&r.value)?;
            let truthy = |k: &str| matches!(fields.get(k), Some(l) if !matches!(l, Lit::Nil | Lit::Bool(false)));
            if m.source_label.is_none() {
                m.source_label = r.modifier.source_label.clone();
            }
            Some((m, truthy("onlyAllies"), truthy("notBuff")))
        })
        .collect();
    let self_cannot_affect_allies = env.flag(&["SelfAurasCannotAffectAllies"]);
    let totem = env.main_skill.is_some_and(|m| m.totem);
    for (m, only_allies, not_buff) in rows {
        if !only_allies {
            let names = ["BuffEffectOnSelf", "AuraEffectOnSelf"];
            let scale = (1.0 + env.sum(ModKind::Inc, &names) / 100.0) * env.more(&names);
            env.player.scaled_insert(std::slice::from_ref(&m), scale, None);
            if !not_buff {
                let cur = env.player.multipliers.get("BuffOnSelf").copied().unwrap_or(0.0);
                env.player.set_multiplier("BuffOnSelf", cur + 1.0);
            }
        }
        if !self_cannot_affect_allies && totem && !matches!(m.name.as_str(), "Speed" | "CritMultiplier" | "CritChance") {
            let mut t = m.clone();
            t.name = match m.name.strip_prefix("Condition:") {
                Some(rest) => format!("Condition:Totem{rest}"),
                None => format!("Totem{}", m.name),
            };
            env.player.add_mod(t);
        }
    }
}

/// The Rage part of `doActorMisc`: `MinimumRage` raises the raw Rage multiplier; with
/// `Condition:CanGainRage` or `RageRegen` the configured Rage stacks (clamped to
/// `[MinimumRage, MaximumRage]`) give `RageEffect` (floored) as MORE attack (or spell) Damage.
pub(super) fn rage(env: &mut Env<'_>) {
    let min_rage = env.sum(ModKind::Base, &["MinimumRage"]);
    if min_rage > env.player.multipliers.get("Rage").copied().unwrap_or(0.0) {
        env.player.set_multiplier("Rage", min_rage);
    }
    if !(env.flag(&["Condition:CanGainRage"]) || env.sum(ModKind::Base, &["RageRegen"]) > 0.0) {
        return;
    }
    let max_stacks = env.sum(ModKind::Base, &["MaximumRage"]) * env.calc_mod(&["MaximumRage"]);
    let min_stacks = f64::min(min_rage, max_stacks);
    let configured_stacks = env.sum(ModKind::Base, &["Multiplier:RageStack"]);
    let has_configured = env.flag(&["Condition:HasConfiguredRage"]) || configured_stacks > 0.0;
    // In PoE2 1.0, an actor with `Condition:CanGainRage` (e.g. Rage I/II/III support) defaults
    // to sustained max Rage unless the user explicitly configured a Rage stack count (including 0).
    let config = if env.rules.is_1_0() && !has_configured { max_stacks } else { configured_stacks };
    let stacks = f64::max(f64::min(config, max_stacks), if min_stacks > 0.0 { min_stacks } else { 0.0 });
    let effect = env.override_num(&["RageEffect"]).unwrap_or_else(|| libm::floor(stacks * env.calc_mod(&["RageEffect"])));
    env.out("RageEffect", effect);
    env.new_mod(Mod::num("Multiplier:RageEffect", ModKind::Base, effect), "Base");
    env.out("Rage", stacks);
    env.out("MaximumRage", max_stacks);
    env.new_mod(Mod::num("Multiplier:Rage", ModKind::Base, stacks), "Base");
    let flags = if env.flag(&["Condition:RageSpellDamage"]) { ModFlags::SPELL } else { ModFlags::ATTACK };
    env.new_mod(Mod::num("Damage", ModKind::More, effect).with_flags(flags), "Rage");
    if stacks == max_stacks {
        env.new_mod(Mod::flag("Condition:HaveMaximumRage"), "");
    }
    let (base_delay, base_loss) = if env.rules.is_1_0() { (4.0, 5.0) } else { (2.0, 10.0) };
    env.out("InherentRageLossDelay", base_delay + env.sum(ModKind::Base, &["InherentRageLossDelay"]));
    let loss = if env.flag(&["InherentRageLossIsPrevented"]) { 0.0 } else { base_loss * (1.0 + env.sum(ModKind::Inc, &["InherentRageLoss"]) / 100.0) };
    env.out("InherentRageLoss", loss);
}
