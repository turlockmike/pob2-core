//! Unit tests for armour reduction, pool draining, Runic Ward multi-hit persistence, and iteration caps.

use super::*;

/// A pool context with only life (and optional ES / MoM).
// @spec CAP-08#6.5
fn ctx(life: f64, es: f64) -> PoolCtx {
    PoolCtx { life, life_recoverable: life, es_recovery_cap: es, ward_applies: true, ..Default::default() }
}

// @spec CAP-08#6.5, CAP-12#8
#[test]
fn runic_ward_persists_through_accelerated_multi_hit_passes() {
    // 1000 Life + 600 Ward: Ward absorbs damage once Life is down to 1.
    let warded = PoolCtx { ward: 600.0, ..ctx(1000.0, 0.0) };
    // An accelerated pass (cycles 8, 500 damage per merged hit): 1000 -> 500 -> 1 (Ward 599)
    // -> Ward 99 -> dead on the 4th. PoB2's breaking Ward (zeroed when cycles > 1) dies on
    // the 2nd, which is what `oracle_bug.runic_ward_multihit` registers.
    let mut din = DamageIn { damage: [500.0, 0.0, 0.0, 0.0, 0.0], cycles: 8.0, cycles_ran: true, ..DamageIn::new([0.0; 5]) };
    let n = number_of_hits_to_die(&warded, &mut din, 8.0, 1e8, 50, &mut HitsTracking::default());
    assert_eq!(n, 4.0);
    let bare = ctx(1000.0, 0.0);
    let mut din = DamageIn { damage: [500.0, 0.0, 0.0, 0.0, 0.0], cycles: 8.0, cycles_ran: true, ..DamageIn::new([0.0; 5]) };
    assert_eq!(number_of_hits_to_die(&bare, &mut din, 8.0, 1e8, 50, &mut HitsTracking::default()), 2.0);
    // Top level (cycles 1, with the accelerated sub-pass): 999 Life + 600 Ward + the last
    // point of Life = 1600 effective pool at 100 per hit.
    let n = number_of_hits_to_die(&warded, &mut DamageIn::new([100.0, 0.0, 0.0, 0.0, 0.0]), 8.0, 1e8, 50, &mut HitsTracking::default());
    assert!((n - 16.0).abs() < 1e-9, "{n}");
    let n = number_of_hits_to_die(&bare, &mut DamageIn::new([100.0, 0.0, 0.0, 0.0, 0.0]), 8.0, 1e8, 50, &mut HitsTracking::default());
    assert!((n - 10.0).abs() < 1e-9, "{n}");
}

// @spec CAP-08#6.5
#[test]
fn armour_reduction_matches_pob() {
    assert_eq!(armour_reduction_f(0.0, 0.0, 10.0), 0.0);
    assert_eq!(armour_reduction(1000.0, 100.0, 10.0), 50.0);
    assert!(armour_reduction_f(-1000.0, 100.0, 10.0) < 0.0);
    assert_eq!(life_hit_pool_with_loss_prevention(1000.0, 1000.0, 0.0, 0.0), 1000.0);
    assert_eq!(life_hit_pool_with_loss_prevention(1000.0, 1000.0, 50.0, 0.0), 2000.0);
}

// @spec CAP-08#6.5
#[test]
fn pools_drain_es_before_life_and_chaos_doubles_es_damage() {
    let c = ctx(1000.0, 500.0);
    let p = reduce_pools_by_damage(&c, None, &[Some(700.0), None, None, None, None]);
    assert_eq!(p.energy_shield, 0.0);
    assert_eq!(p.life, 800.0);
    assert_eq!(p.overkill, 0.0);
    let p = reduce_pools_by_damage(&c, None, &[None, None, None, None, Some(200.0)]);
    assert_eq!(p.energy_shield, 100.0);
    assert_eq!(p.life, 1000.0);
    let p = reduce_pools_by_damage(&c, None, &[Some(2000.0), None, None, None, None]);
    assert_eq!(p.life, 0.0);
    assert_eq!(p.overkill, 500.0);
}

// @spec CAP-08#6.5
#[test]
fn number_of_hits_counts_overkill_fraction() {
    let c = ctx(1000.0, 0.0);
    let mut t = HitsTracking::default();
    let n = number_of_hits_to_die(&c, &mut DamageIn::new([300.0, 0.0, 0.0, 0.0, 0.0]), 8.0, 1e8, 50, &mut t);
    assert!((n - 1000.0 / 300.0).abs() < 1e-9, "{n}");
    assert!(!t.iteration_limit_hit);
    let n = number_of_hits_to_die(&c, &mut DamageIn::new([0.0; 5]), 8.0, 1e8, 50, &mut t);
    assert_eq!(n, f64::INFINITY);
}

// @spec CAP-08#6.5, CAP-08#8
#[test]
fn iteration_cap_is_reported() {
    let c = ctx(1e7, 0.0);
    let mut t = HitsTracking::default();
    // One damage per hit against 10M life with a single iteration allowed.
    let n = number_of_hits_to_die(&c, &mut DamageIn::new([1.0, 0.0, 0.0, 0.0, 0.0]), 8.0, 1e12, 1, &mut t);
    assert!(t.iteration_limit_hit);
    assert!(n >= 1.0);
}
