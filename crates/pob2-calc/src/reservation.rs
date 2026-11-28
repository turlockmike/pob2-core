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
// @spec CAP-06#6.6, CAP-06#6.1
pub fn reserves_in_env(set: &SkillSet<'_>, s: &ActiveSkill<'_>) -> bool {
    s.in_env_set || !set.has_paired_env() || s.skill_data.get("reservesInAllWeaponSets").is_some_and(|v| *v != 0.0)
}

/// The reserving skills of a skill set, in skill-list order.
// @spec CAP-06#6.6
pub fn reservation_entries(_cat: &SkillCatalog, set: &SkillSet<'_>) -> Vec<ReservationEntry> {
    set.skills
        .iter()
        .filter(|s| s.reservation.applies && reserves_in_env(set, s))
        .map(|s| ReservationEntry { group: s.group, skill_id: s.effect.id.clone(), name: s.display_name.clone(), reservation: s.reservation })
        .collect()
}

/// Per-group totals of one pool (groups in first-seen order; groups reserving nothing omitted).
// @spec CAP-06#6.6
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
// @spec CAP-06#6.6, CAP-08#6.9
pub fn reserved_total(entries: &[ReservationEntry], pool: &str, max: f64, base_percent: f64) -> f64 {
    let flat: f64 = entries.iter().map(|e| e.reservation.pool(pool).flat).sum();
    let percent: f64 = base_percent + entries.iter().map(|e| e.reservation.pool(pool).percent).sum::<f64>();
    flat + libm::ceil(max * percent / 100.0)
}

/// `calcs.doActorLifeManaSpiritReservation(actor)` over `env.skill_reservations`: reserved /
/// unreserved pools, percentages, cancellable / uncancellable reservation and `Low<Pool>`.
// @spec CAP-06#6.6, CAP-08#6.2
pub fn apply_reservation(env: &mut Env<'_>) {
    let extra_life = env.sum(ModKind::Base, &["ExtraLifeReserved"]);
    for pool in POOLS {
        let max = env.output.num(pool);
        let low = env.sum(ModKind::Base, &[&format!("Low{pool}Percentage")]);
        let base_percent = if pool == "Life" { extra_life } else { 0.0 };
        let reserved = reserved_total(&env.skill_reservations, pool, max, base_percent);
        let uncancellable = env.sum(ModKind::Base, &[&format!("Extra{pool}Reserved")]) + env.skill_reservations.iter().filter(|e| e.reservation.uncancellable).map(|e| e.reservation.pool(pool).percent).sum::<f64>();
        env.out(&format!("{pool}Reserved"), f64::min(reserved, max));
        env.out(&format!("{pool}Unreserved"), max - reserved);
        env.out(&format!("{pool}UncancellableReservation"), f64::min(uncancellable, 0.0));
        env.out(&format!("{pool}CancellableReservation"), 100.0 - uncancellable);
        if max > 0.0 {
            env.out(&format!("{pool}ReservedPercent"), f64::min(reserved / max * 100.0, 100.0));
            env.out(&format!("{pool}UnreservedPercent"), (max - reserved) / max * 100.0);
            let threshold = if low > 0.0 { low } else { env.game.misc("LowPoolThreshold") };
            if (max - reserved) / max <= threshold {
                env.player.set_condition(&format!("Low{pool}"), true);
            }
        }
    }
}

/// `skill.over_reserved` (warning) for every pool whose reservation exceeds it, listing the
/// reserving groups; the evaluation continues with the negative unreserved value.
// @spec CAP-06#6.6, CAP-06#8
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
    // @spec CAP-06#6.6
    fn entry(group: usize, spirit: (f64, f64), mana: (f64, f64)) -> ReservationEntry {
        let p = |(flat, percent): (f64, f64)| PoolReservation { flat, percent, ..Default::default() };
        ReservationEntry { group, skill_id: format!("S{group}"), name: format!("S{group}"), reservation: Reservation { spirit: p(spirit), mana: p(mana), applies: true, multiplier: 1.0, ..Default::default() } }
    }

    // @spec CAP-06#6.6, CAP-08#6.9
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

    // @spec CAP-06#6.6, CAP-06#8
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
