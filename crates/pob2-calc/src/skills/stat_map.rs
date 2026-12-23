//! Skill stat-map merging, payload helpers, crossbow ammo inheritance, resource costs, and reservations.

use std::collections::BTreeMap;

use pob2_mods::lit::Lit;
use pob2_mods::round::{floor_to, round, round0};
use pob2_mods::{KeywordFlags, ListPayload, Mod, ModDB, ModFlags, ModKind, ModValue, QueryConfig};

use super::ActiveSkill;
use crate::gem::{build_instance_stats, translate_stats, GrantedEffect, InstanceInput, MergeOptions, SkillCatalog, StatTable};
use crate::stat_keys::with_concat;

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
    pub fn pool(&self, name: &str) -> &PoolReservation {
        match name {
            "Mana" => &self.mana,
            "Life" => &self.life,
            _ => &self.spirit,
        }
    }
}

/// Source-labelled numeric mod.
pub(super) fn smod(name: &str, kind: ModKind, v: f64, source: &str) -> Mod {
    let mut m = Mod::num(name, kind, v);
    m.source_label = Some(source.to_string());
    m
}

/// `mergeSkillInstanceMods`: all stat sets (supports) or the selected one plus the global
/// effects of the others (active effect), with `baseMods`. Returns unmapped stats and hooks.
/// When `precomputed_selected` is provided for `selected_set`, avoids rebuilding that set's
/// [`StatTable`] a second time.
#[allow(clippy::too_many_arguments)]
pub(super) fn merge_instance_mods(
    cat: &SkillCatalog,
    db: &mut ModDB<'_>,
    eff: &GrantedEffect,
    inp: InstanceInput,
    selected_set: Option<usize>,
    precomputed_selected: Option<&StatTable>,
    extra: &[(String, f64)],
    unmapped: &mut Vec<String>,
    hooks: &mut Vec<String>,
) {
    let not_minion_eligible = eff.support || cat.skill_types.has(&eff.skill_types, "Buff");
    let mut selected = std::collections::BTreeSet::new();
    let stats_of = |set_idx: usize| {
        let mut st = build_instance_stats(cat, eff, &eff.stat_sets[set_idx], inp);
        for (k, v) in extra {
            st.add(k, *v);
        }
        st
    };
    let primary_range = match selected_set {
        Some(i) if i < eff.stat_sets.len() => i..(i + 1),
        Some(_) => 0..0,
        None => 0..eff.stat_sets.len(),
    };
    for i in primary_range {
        let set = &eff.stat_sets[i];
        let mut tr = if let (Some(sel), Some(pre)) = (selected_set, precomputed_selected) {
            if i == sel && extra.is_empty() {
                translate_stats(cat, set, pre, db, MergeOptions { only_globals: false, not_minion_eligible, all_sets: &eff.stat_sets }, &mut selected)
            } else if i == sel {
                let mut st = pre.clone();
                for (k, v) in extra {
                    st.add(k, *v);
                }
                translate_stats(cat, set, &st, db, MergeOptions { only_globals: false, not_minion_eligible, all_sets: &eff.stat_sets }, &mut selected)
            } else {
                let st = stats_of(i);
                translate_stats(cat, set, &st, db, MergeOptions { only_globals: false, not_minion_eligible, all_sets: &eff.stat_sets }, &mut selected)
            }
        } else {
            let st = stats_of(i);
            translate_stats(cat, set, &st, db, MergeOptions { only_globals: false, not_minion_eligible, all_sets: &eff.stat_sets }, &mut selected)
        };
        unmapped.extend(tr.unmapped);
        hooks.extend(tr.hooks);
        relabel_global_stat_map(&mut tr.mods, &eff.id);
        db.add_list(tr.mods);
        db.add_list(set.base_mods.iter().cloned());
    }
    if let Some(sel) = selected_set {
        for (j, set) in eff.stat_sets.iter().enumerate() {
            if j == sel {
                continue;
            }
            let st = stats_of(j);
            let mut tr = translate_stats(cat, set, &st, db, MergeOptions { only_globals: true, not_minion_eligible, all_sets: &eff.stat_sets }, &mut selected);
            hooks.extend(tr.hooks);
            relabel_global_stat_map(&mut tr.mods, &eff.id);
            db.add_list(tr.mods);
            db.add_list(set.base_mods.iter().filter(|m| crate::gem::is_global_mod(m)).cloned());
        }
    }
}

/// Global `SkillStatMap` mods are sourced `Skill:<grantedEffect.id>` of the merging effect
/// (`mergeStatSet` adds every translated mod with the effect's source), on the outer mod and
/// on a wrapped `{ mod = … }` payload.
fn relabel_global_stat_map(mods: &mut [Mod], effect_id: &str) {
    const GLOBAL: &str = "Skill:SkillStatMap";
    let mut src: Option<String> = None;
    for m in mods.iter_mut() {
        if m.source_label.as_deref() == Some(GLOBAL) {
            let s = src.get_or_insert_with(|| format!("Skill:{effect_id}"));
            m.source_label = Some(s.clone());
        }
        if let ModValue::List(ListPayload::Wrapped { inner, .. }) = &mut m.value {
            if inner.source_label.as_deref() == Some(GLOBAL) {
                let s = src.get_or_insert_with(|| format!("Skill:{effect_id}"));
                inner.source_label = Some(s.clone());
            }
        }
    }
}

/// Numeric value of a `SkillData` / `ExtraSkillStat` payload field.
pub(super) fn payload_num(v: &ModValue, field: &str) -> Option<f64> {
    let ModValue::List(ListPayload::Custom(t)) = v else { return None };
    match t.get(field)? {
        Lit::Num(n) => Some(*n),
        Lit::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// String value of a `SkillData` payload field (`skill("pseudoHitAilment", "Ignite")`).
pub(crate) fn payload_str(v: &ModValue, field: &str) -> Option<String> {
    let ModValue::List(ListPayload::Custom(t)) = v else { return None };
    t.get(field).and_then(Lit::as_str).map(str::to_string)
}

/// String key of a `SkillData` / `ExtraSkillStat` payload.
pub(super) fn payload_key(v: &ModValue) -> Option<String> {
    let ModValue::List(ListPayload::Custom(t)) = v else { return None };
    t.get("key").and_then(Lit::as_str).map(str::to_string)
}

/// The skill ModDB layer: over `parent`, or a parentless list (a minion skill is built over the
/// minion's still-empty ModDB, CAP-07 §6.5).
pub(super) fn skill_layer<'a>(parent: Option<&'a ModDB<'a>>) -> ModDB<'a> {
    match parent {
        Some(p) => ModDB::with_parent(p),
        None => ModDB::new(),
    }
}

/// Upper-case the first letter (`key:gsub("^%l", string.upper)`).
pub(super) fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Per-resource costs (§6.7): `base = round(levelCost / Divisor, 2) + <Res>CostBase`,
/// `final = floor(base × floor(More(SupportManaMultiplier), 4) + <Res>CostNoMult)`, then the
/// generic INC / MORE / efficiency rounding of `CalcOffence` and flat `Cost` / `<Res>Cost`.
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
            let level_cost = with_concat(&["Base", res, "CostOverride"], |k| db.override_val(q, &[k]))
                .and_then(|v| v.as_f64())
                .or_else(|| s.level_row.as_ref().and_then(|r| r.cost.get(res).copied()));
            let mut base = round(level_cost.map(|v| v / c.divisor).unwrap_or(0.0), 2);
            let no_mult = with_concat(&[res, "CostNoMult"], |k| db.sum(ModKind::Base, q, &[k]));
            let mut total_flat = 0.0;
            if upfront {
                base += with_concat(&[res, "CostBase"], |k| db.sum(ModKind::Base, q, &[k]));
                total_flat = with_concat(&[res, "Cost"], |k| db.sum(ModKind::Base, q, &[k, "Cost"]));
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
                let (more_type, inc) = with_concat(&[kind, "Cost"], |kc| (db.more(q, &[kc]), db.sum(ModKind::Inc, q, &[kc, "Cost"])));
                let more_cost = db.more(q, &["Cost"]);
                total = final_base;
                total = if inc < 0.0 { (libm::ceil((1.0 + inc / 100.0) * total)).max(0.0) } else { (libm::floor((1.0 + inc / 100.0) * total)).max(0.0) };
                total = if more_type < 1.0 { libm::ceil(more_type * total).max(0.0) } else { libm::floor(more_type * total).max(0.0) };
                total = if more_cost < 1.0 { libm::ceil(more_cost * total).max(0.0) } else { libm::floor(more_cost * total).max(0.0) };
                total = (total / eff).max(0.0);
            } else {
                let (more_type, inc) = with_concat(&[kind, "Cost"], |kc| (db.more(q, &[kc]), db.sum(ModKind::Inc, q, &[kc])));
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
fn cost_efficiency(db: &ModDB<'_>, q: &QueryConfig<'_>, kind: &str) -> f64 {
    with_concat(&[kind, "CostEfficiency"], |ke| {
        let n = [ke, "CostEfficiency"];
        (1.0 + db.sum(ModKind::Inc, q, &n) / 100.0) * db.more(q, &n)
    })
}

/// One pool of `doActorLifeManaSpiritReservation` (§6.6):
/// `max(round(base × mult × (100 + INC)/100 × MORE / (1 + eff/100) / effMore, dec), 0)`,
/// zero when `MORE ≤ 0` or `INC ≤ −100`.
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
pub fn reservation(cat: &SkillCatalog, s: &ActiveSkill<'_>) -> Reservation {
    reservation_with(cat, s, 0.0)
}

/// `doActorLifeManaSpiritReservation` for one skill. `blasphemy_instances` is the number of
/// skills the Blasphemy skill's own support effect supports (`supportEffect.isSupporting`);
/// each adds `blasphemyReservationFlat<Pool>` to the pool's flat base. Mines multiply by
/// `activeMineCount`, `MultipleReservation` (and totems with Ancestral Bond) multiply flat by
/// `max(activeSkillCount − MinionFreeSpiritCount, 0)`, Blood Sacrament by stages + 1.
pub fn reservation_with(cat: &SkillCatalog, s: &ActiveSkill<'_>, blasphemy_instances: f64) -> Reservation {
    reservation_with_pools(cat, s, blasphemy_instances, None)
}

/// [`reservation_with`] optionally restricted to active pools `[life, mana, spirit]` (used by
/// traced `offence_defence` Pass 1 so skipped/zero pools do not pull `ReservationEfficiency` into
/// the read trace).
pub(crate) fn reservation_with_pools(cat: &SkillCatalog, s: &ActiveSkill<'_>, blasphemy_instances: f64, active_pools: Option<[bool; 3]>) -> Reservation {
    let has = |n: &str| cat.skill_types.has(&s.skill_types, n);
    let db = &s.skill_mod_db;
    let totem_ab = has("SummonsTotem") && db.flag(&QueryConfig::new(), &["AncestralBond"]);
    if !(((has("HasReservation") || s.skill_data.contains_key("SupportedByAutoexertion")) && !has("ReservationBecomesCost")) || totem_ab) {
        return Reservation::default();
    }
    let row = s.level_row.as_ref();
    let get = |k: &str| s.skill_data.get(k).copied().or_else(|| row.and_then(|r| r.get(k))).unwrap_or(0.0);
    s.cfg.with(|q| {
        let mult = floor_to(db.more(q, &["ReservationMultiplier"]), 4);
        let no_base_res = db.flag(q, &["HasNoBaseReservation"]);
        let mut spirit_flat = get("spiritReservationFlat");
        let mut spirit_pct = get("spiritReservationPercent");
        if let Some(info) = s.minion.as_deref().and_then(|m| cat.monsters.get(m)) {
            if s.cfg.skill_name.starts_with("Spectre:") {
                spirit_flat = info.spectre_reservation.unwrap_or(spirit_flat);
            } else if s.cfg.skill_name.starts_with("Companion:") {
                spirit_pct = info.companion_reservation.unwrap_or(spirit_pct);
            }
        }
        let mut mana = (get("manaReservationFlat"), get("manaReservationPercent"));
        let mut life = (get("lifeReservationFlat"), get("lifeReservationPercent"));
        // PoE2 1.0.1 Infiltrator `Target: Cadigan's Forge`: removes ONLY the chosen skill's base
        // reservation; additional reservation & reservation multipliers from socketed support gems
        // (`ExtraSpirit`, `ReservationMultiplier`) still apply.
        if no_base_res {
            spirit_flat = 0.0;
            spirit_pct = 0.0;
            mana = (0.0, 0.0);
            life = (0.0, 0.0);
        }
        spirit_flat += db.sum(ModKind::Base, q, &["ExtraSpirit"]);
        if let Some(r) = row.filter(|r| !r.cost.is_empty()) {
            if db.flag(q, &["ManaCostGainAsReservation"]) {
                spirit_flat = db.sum(ModKind::Base, q, &["ManaCostBase"]) + r.cost.get("Mana").copied().unwrap_or(0.0);
            }
        }
        if let Some(r) = row.filter(|r| !r.cost.is_empty()) {
            if db.flag(q, &["LifeCostGainAsReservation"]) {
                life.0 = db.sum(ModKind::Base, q, &["LifeCostBase"]) + r.cost.get("Life").copied().unwrap_or(0.0);
            }
        }
        if has("IsBlasphemy") && blasphemy_instances > 0.0 {
            spirit_flat += s.skill_data.get("blasphemyReservationFlatSpirit").copied().unwrap_or(0.0) * blasphemy_instances;
            mana.0 += s.skill_data.get("blasphemyReservationFlatMana").copied().unwrap_or(0.0) * blasphemy_instances;
            life.0 += s.skill_data.get("blasphemyReservationFlatLife").copied().unwrap_or(0.0) * blasphemy_instances;
        }
        // Forced overrides indexed by [Spirit=0, Mana=1, Life=2] x (flat, percent).
        let mut forced = [
            (s.skill_data.get("SpiritReservationFlatForced").copied(), s.skill_data.get("SpiritReservationPercentForced").copied()),
            (s.skill_data.get("ManaReservationFlatForced").copied(), s.skill_data.get("ManaReservationPercentForced").copied()),
            (s.skill_data.get("LifeReservationFlatForced").copied(), s.skill_data.get("LifeReservationPercentForced").copied()),
        ];
        if db.flag(q, &["BloodMagicReserved"]) {
            life = (life.0 + mana.0, life.1 + mana.1);
            mana = (0.0, 0.0);
            forced[2] = forced[1];
            forced[1] = (None, None);
        }
        let per_spirit = db.sum(ModKind::Base, q, &["LifeReservePercentPerSpirit"]);
        if per_spirit > 0.0 {
            life.1 += spirit_flat * per_spirit + spirit_pct * per_spirit;
            spirit_flat = 0.0;
            spirit_pct = 0.0;
        }
        let mines = s.skill_data.get("activeMineCount").copied();
        let blood_sacrament = (s.cfg.skill_name == "Blood Sacrament").then(|| s.stage_count.map(f64::from)).flatten();
        let scoped = active_pools.is_some();
        let pools_mask = active_pools.unwrap_or([true, true, true]);
        let pool = |keep: bool, n: &[&str], e: &[&str], f_ov: (Option<f64>, Option<f64>), base: (f64, f64)| {
            if !keep || (scoped && base.0 == 0.0 && base.1 == 0.0 && f_ov.0.is_none() && f_ov.1.is_none()) {
                return PoolReservation::default();
            }
            let more = db.more(q, n);
            let inc = db.sum(ModKind::Inc, q, n);
            let eff = db.sum(ModKind::Inc, q, e).max(-100.0);
            let eff_more = db.more(q, e);
            let mut flat = f_ov.0.unwrap_or_else(|| reserve(base.0, mult, inc, more, eff, eff_more, 0));
            let mut percent = f_ov.1.unwrap_or_else(|| reserve(base.1, mult, inc, more, eff, eff_more, 2));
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
            spirit: pool(pools_mask[2], &["SpiritReserved", "Reserved"], &["SpiritReservationEfficiency", "ReservationEfficiency"], forced[0], (spirit_flat, spirit_pct)),
            mana: pool(pools_mask[1], &["ManaReserved", "Reserved"], &["ManaReservationEfficiency", "ReservationEfficiency"], forced[1], mana),
            life: pool(pools_mask[0], &["LifeReserved", "Reserved"], &["LifeReservationEfficiency", "ReservationEfficiency"], forced[2], life),
            applies: true,
            multiplier: mult,
            uncancellable: db.flag(q, &["HasUncancellableReservation"]),
        }
    })
}

/// `supportEffect.isSupporting` count of a Blasphemy skill: skills of its group whose applied
/// supports include the support instance of the Blasphemy skill's own gem.
pub fn blasphemy_instances(skills: &[ActiveSkill<'_>], i: usize) -> f64 {
    let b = &skills[i];
    skills.iter().enumerate().filter(|(j, t)| *j != i && t.group == b.group && t.supports.iter().any(|sp| sp.group == b.group && sp.gem_index == b.gem_index && !sp.superseded)).count() as f64
}
