//! Spirit / Mana / Life reservation of the player (docs/specs/CAP-06 §6.6, CAP-08 §6.2 stage
//! 15): PoB2's `calcs.doActorLifeManaSpiritReservation`.
//!
//! Each skill's own reservation (flat and percent per pool, with multiplier, INC / MORE,
//! efficiency, counts and forced values) is computed by [`crate::skills::reservation_with`]
//! when the skill is resolved. This module selects the skills that reserve in the evaluated
//! env (`activeSkill.actor == actor or reservesInAllWeaponSets`), keeps them as owned
//! [`ReservationEntry`] rows (the per-group breakdown), and turns them into the pool outputs:
//! `reserved = Σ flat + ceil(pool × Σ percent / 100)`, `<Pool>Reserved = min(reserved, pool)`,
//! `<Pool>Unreserved = pool − reserved`, the reserved / unreserved percentages, cancellable /
//! uncancellable reservation and the `Low<Pool>` conditions. Reserving more than the pool is
//! evaluated anyway (like the oracle) and reported as `skill.over_reserved`.

use pob2_data::Diagnostic;
use pob2_mods::ModKind;

use crate::gem::SkillCatalog;
use crate::perform::Env;
use crate::skills::{ActiveSkill, Reservation, SkillSet};
use crate::CAP06;

/// The reservation pools in PoB's output order.
pub const POOLS: [&str; 3] = ["Life", "Mana", "Spirit"];

/// One reserving skill of the env (a `breakdown.<Pool>Reserved.reservations` row source).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReservationEntry {
    /// 1-based socket group (0 for skills outside any group).
    pub group: usize,
    /// Granted effect id of the active skill.
    pub skill_id: String,
    /// Display name (`Spectre: <name>` / `Companion: <name>` for minion skills).
    pub name: String,
    pub reservation: Reservation,
    /// Set for a skill that creates Remnants.
    pub remnant: Option<crate::resources::RemnantSkill>,
}

/// Per-group sum of reserved flat amounts and percents of one pool.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GroupReservation {
    pub group: usize,
    pub flat: f64,
    pub percent: f64,
}

/// `activeSkill.actor == actor or skillData.reservesInAllWeaponSets`: a skill of the evaluated
/// env reserves unless it was swapped in from the paired other-set env
/// ([`SkillSet::with_paired_env`]), whose actor is not this player. Without a paired env every
/// skill of the list (including bare default attacks of the other set) belongs to this actor.
pub fn reserves_in_env(set: &SkillSet<'_>, s: &ActiveSkill<'_>) -> bool {
    s.in_env_set || !set.has_paired_env() || s.skill_data.get("reservesInAllWeaponSets").is_some_and(|v| *v != 0.0)
}

/// The reserving skills of a skill set, in skill-list order.
pub fn reservation_entries(cat: &SkillCatalog, set: &SkillSet<'_>) -> Vec<ReservationEntry> {
    set.skills
        .iter()
        .filter(|s| s.reservation.applies && reserves_in_env(set, s))
        .map(|s| ReservationEntry { group: s.group, skill_id: s.effect.id.clone(), name: s.display_name.clone(), reservation: s.reservation, remnant: crate::resources::RemnantSkill::of(cat, s) })
        .collect()
}

/// Per-group totals of one pool (groups in first-seen order; groups reserving nothing omitted).
pub fn group_breakdown(entries: &[ReservationEntry], pool: &str) -> Vec<GroupReservation> {
    let mut out: Vec<GroupReservation> = Vec::new();
    for e in entries {
        let p = e.reservation.pool(pool);
        if p.flat == 0.0 && p.percent == 0.0 {
            continue;
        }
        match out.iter_mut().find(|g| g.group == e.group) {
            Some(g) => {
                g.flat += p.flat;
                g.percent += p.percent;
            }
            None => out.push(GroupReservation { group: e.group, flat: p.flat, percent: p.percent }),
        }
    }
    out
}

/// Total reserved amount of a pool of size `max`: `Σ flat + ceil(max × (base% + Σ percent) / 100)`.
pub fn reserved_total(entries: &[ReservationEntry], pool: &str, max: f64, base_percent: f64) -> f64 {
    let flat: f64 = entries.iter().map(|e| e.reservation.pool(pool).flat).sum();
    let percent: f64 = base_percent + entries.iter().map(|e| e.reservation.pool(pool).percent).sum::<f64>();
    flat + libm::ceil(max * percent / 100.0)
}

struct PoolResKeys {
    pool: &'static str,
    low_pct: &'static str,
    extra: &'static str,
    reserved: &'static str,
    unreserved: &'static str,
    uncancellable: &'static str,
    cancellable: &'static str,
    reserved_pct: &'static str,
    unreserved_pct: &'static str,
    low_cond: &'static str,
}

const POOL_RES_KEYS: [PoolResKeys; 3] = [
    PoolResKeys { pool: "Life", low_pct: "LowLifePercentage", extra: "ExtraLifeReserved", reserved: "LifeReserved", unreserved: "LifeUnreserved", uncancellable: "LifeUncancellableReservation", cancellable: "LifeCancellableReservation", reserved_pct: "LifeReservedPercent", unreserved_pct: "LifeUnreservedPercent", low_cond: "LowLife" },
    PoolResKeys { pool: "Mana", low_pct: "LowManaPercentage", extra: "ExtraManaReserved", reserved: "ManaReserved", unreserved: "ManaUnreserved", uncancellable: "ManaUncancellableReservation", cancellable: "ManaCancellableReservation", reserved_pct: "ManaReservedPercent", unreserved_pct: "ManaUnreservedPercent", low_cond: "LowMana" },
    PoolResKeys { pool: "Spirit", low_pct: "LowSpiritPercentage", extra: "ExtraSpiritReserved", reserved: "SpiritReserved", unreserved: "SpiritUnreserved", uncancellable: "SpiritUncancellableReservation", cancellable: "SpiritCancellableReservation", reserved_pct: "SpiritReservedPercent", unreserved_pct: "SpiritUnreservedPercent", low_cond: "LowSpirit" },
];

/// `calcs.doActorLifeManaSpiritReservation(actor)` over `env.skill_reservations`: reserved /
/// unreserved pools, percentages, cancellable / uncancellable reservation and `Low<Pool>`.
pub fn apply_reservation(env: &mut Env<'_>) {
    apply_reservation_pools(env, [true, true, true]);
}

/// [`apply_reservation`] restricted to the pools marked `true` in `[Life, Mana, Spirit]`.
pub(crate) fn apply_reservation_pools(env: &mut Env<'_>, pools: [bool; 3]) {
    let extra_life = if pools[0] { env.sum(ModKind::Base, &["ExtraLifeReserved"]) } else { 0.0 };
    for (pi, k) in POOL_RES_KEYS.iter().enumerate() {
        if !pools[pi] {
            continue;
        }
        let max = env.output.num(k.pool);
        let low = env.sum(ModKind::Base, &[k.low_pct]);
        let base_percent = if pi == 0 { extra_life } else { 0.0 };
        let reserved = reserved_total(&env.skill_reservations, k.pool, max, base_percent);
        let uncancellable = env.sum(ModKind::Base, &[k.extra]) + env.skill_reservations.iter().filter(|e| e.reservation.uncancellable).map(|e| e.reservation.pool(k.pool).percent).sum::<f64>();
        env.out(k.reserved, f64::min(reserved, max));
        env.out(k.unreserved, max - reserved);
        env.out(k.uncancellable, f64::min(uncancellable, 0.0));
        env.out(k.cancellable, 100.0 - uncancellable);
        if max > 0.0 {
            env.out(k.reserved_pct, f64::min(reserved / max * 100.0, 100.0));
            env.out(k.unreserved_pct, (max - reserved) / max * 100.0);
            let threshold = if low > 0.0 { low } else { env.game.misc("LowPoolThreshold") };
            // With Chaos Inoculation reserving the single point of Life never makes you Low Life.
            let ci_life = pi == 0 && max == 1.0 && env.output.num("ChaosInoculation") != 0.0;
            if !ci_life && (max - reserved) / max <= threshold {
                env.player.set_condition(k.low_cond, true);
            }
        }
    }
}

/// `skill.over_reserved` (warning) for every pool whose reservation exceeds it, listing the
/// reserving groups; the evaluation continues with the negative unreserved value.
pub fn over_reserved_diagnostics(output: &crate::perform::Output, entries: &[ReservationEntry]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for pool in POOLS {
        let unreserved = output.num(&format!("{pool}Unreserved"));
        if unreserved < 0.0 {
            let groups: Vec<serde_json::Value> = group_breakdown(entries, pool).iter().map(|g| serde_json::json!({"group": g.group, "flat": g.flat, "percent": g.percent})).collect();
            out.push(
                Diagnostic::warning("skill.over_reserved", CAP06, pool, format!("{pool} reservation exceeds the pool by {}", -unreserved))
                    .with_data(serde_json::json!({"pool": pool, "max": output.num(pool), "unreserved": unreserved, "groups": groups})),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::PoolReservation;

    /// Entry reserving `flat` / `percent` of Spirit (or Mana) in `group`.
    fn entry(group: usize, spirit: (f64, f64), mana: (f64, f64)) -> ReservationEntry {
        let p = |(flat, percent): (f64, f64)| PoolReservation { flat, percent, ..Default::default() };
        ReservationEntry { group, skill_id: format!("S{group}"), name: format!("S{group}"), reservation: Reservation { spirit: p(spirit), mana: p(mana), applies: true, multiplier: 1.0, ..Default::default() }, remnant: None }
    }

    #[test]
    fn totals_ceil_the_percent_part_and_group_by_socket_group() {
        let e = vec![entry(3, (12.0, 0.0), (0.0, 0.0)), entry(4, (54.0, 0.0), (0.0, 25.0)), entry(4, (35.0, 0.0), (0.0, 0.5)), entry(9, (74.0, 0.0), (0.0, 0.0))];
        assert_eq!(reserved_total(&e, "Spirit", 451.0, 0.0), 175.0);
        // ceil(912 × 25.5 / 100) = ceil(232.56) = 233.
        assert_eq!(reserved_total(&e, "Mana", 912.0, 0.0), 233.0);
        assert_eq!(reserved_total(&e, "Life", 1000.0, 10.0), 100.0);
        let g = group_breakdown(&e, "Spirit");
        assert_eq!(g.iter().map(|x| (x.group, x.flat)).collect::<Vec<_>>(), vec![(3, 12.0), (4, 89.0), (9, 74.0)]);
        assert_eq!(group_breakdown(&e, "Mana").len(), 1);
        assert!(group_breakdown(&e, "Life").is_empty());
    }

    #[test]
    fn over_reservation_is_reported_per_pool() {
        let mut o = crate::perform::Output::default();
        o.set("Spirit", 100.0);
        o.set("SpiritUnreserved", -20.0);
        o.set("ManaUnreserved", 5.0);
        o.set("LifeUnreserved", 0.0);
        let d = over_reserved_diagnostics(&o, &[entry(2, (120.0, 0.0), (0.0, 0.0))]);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].code.as_str(), d[0].subject.as_str()), ("skill.over_reserved", "Spirit"));
        assert_eq!(d[0].data.as_ref().and_then(|v| v["groups"][0]["group"].as_u64()), Some(2));
    }
}
