//! Exact PoE2 `0.5` pool depletion, raw hit mitigation, max-hit bisection, and log-space binomial quantile.

use serde::{Deserialize, Serialize};

use super::{finite_opt, SurvivalInputs, CHAOS, COLD, FIRE, LIGHTNING, PHYS};
use crate::ehp::armour_reduction_f;

/// Snapshot of mutable player pools during exact PoE2 `0.5` hit depletion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoolSnapshot {
    pub aegis: f64,
    pub ele_aegis: f64,
    pub guard: f64,
    pub es: f64,
    pub mana: f64,
    pub life: f64,
    pub ward: f64,
    pub overkill: f64,
}

impl PoolSnapshot {
    // @spec CAP-08#6.11
    pub fn full(inp: &SurvivalInputs) -> Self {
        Self {
            aegis: inp.shared_aegis,
            ele_aegis: inp.ele_aegis,
            guard: inp.guard_absorb,
            es: inp.es,
            mana: inp.mana_unreserved,
            life: inp.life,
            ward: inp.runic_ward,
            overkill: 0.0,
        }
    }
}

/// Exact PoE2 `0.5` pool depletion stack for one post-mitigation hit of type `dmg_idx`:
/// `Aegis/SorceryWard/Guard -> ES (Chaos 2x) -> MoM Mana -> Life to 1 -> Runic Ward -> Final 1 Life`.
// @spec CAP-08#6.11, CAP-08#6.5
pub fn deplete_hit_pools(
    mut p: PoolSnapshot,
    dmg_idx: usize,
    post_mit_damage: f64,
    inp: &SurvivalInputs,
) -> PoolSnapshot {
    if post_mit_damage <= 0.0 || (dmg_idx == CHAOS && inp.chaos_inoculation) {
        return p;
    }
    let mut rem = post_mit_damage;
    let is_ele = (1..=3).contains(&dmg_idx);

    // 1. Elemental Aegis / Sorcery Ward, Shared Aegis, Guard
    if is_ele && p.ele_aegis > 0.0 {
        let t = rem.min(p.ele_aegis);
        p.ele_aegis -= t;
        rem -= t;
    }
    if p.aegis > 0.0 && rem > 0.0 {
        let t = rem.min(p.aegis);
        p.aegis -= t;
        rem -= t;
    }
    if p.guard > 0.0 && inp.guard_rate > 0.0 && rem > 0.0 {
        let t = (rem * inp.guard_rate).min(p.guard);
        p.guard -= t;
        rem -= t;
    }

    // 2. Energy Shield (Chaos deals 2x damage to ES in PoE2 unless ChaosNotDoubleESDamage)
    if p.es > 0.0 && rem > 0.0 {
        let es_mult = if dmg_idx == CHAOS && !inp.chaos_not_double_es { 2.0 } else { 1.0 };
        let absorbed = rem.min(p.es / es_mult);
        p.es -= absorbed * es_mult;
        rem -= absorbed;
    }

    // 3. Mind over Matter (100% in PoE2 default or configured share)
    if inp.mom_share > 0.0 && p.mana > 0.0 && rem > 0.0 {
        let absorbed = (rem * inp.mom_share).min(p.mana);
        p.mana -= absorbed;
        rem -= absorbed;
    }

    // 4. Life down to 1 -> Runic Ward (0.5: below 1 Life, never breaks on hit) -> Final 1 Life
    if p.life > 0.0 && rem > 0.0 {
        let above_one = (p.life - 1.0).max(0.0);
        let t1 = rem.min(above_one);
        p.life -= t1;
        rem -= t1;

        if p.ward > 0.0 && rem > 0.0 {
            let tw = rem.min(p.ward);
            p.ward -= tw;
            rem -= tw;
        }
        if rem > 0.0 {
            let t_last = rem.min(p.life);
            p.life -= t_last;
            rem -= t_last;
        }
    }
    p.overkill += rem;
    p
}

/// Mitigate one raw hit of type `dmg_idx` (`0..5`) against Armour + Resistance (+ optional Deflect).
/// Evasion and Block are intentionally excluded here (handled explicitly by each profile).
// @spec CAP-08#6.11, CAP-08#6.5
pub fn mitigate_hit_raw(
    dmg_idx: usize,
    raw: f64,
    inp: &SurvivalInputs,
    apply_pen: bool,
    deflected: bool,
) -> f64 {
    if raw <= 0.0 || (dmg_idx == CHAOS && inp.chaos_inoculation) {
        return 0.0;
    }
    let post_mit = match dmg_idx {
        PHYS => {
            let armour_dr = (armour_reduction_f(inp.armour, raw, 10.0) / 100.0).clamp(-1.0, 0.90);
            let total_dr = (armour_dr + inp.resists[PHYS]).clamp(-2.0, 0.90);
            raw * (1.0 - total_dr) * inp.hit_taken_mult[PHYS]
        }
        LIGHTNING | COLD | FIRE => {
            let pen = if apply_pen { inp.enemy_ele_pen } else { 0.0 };
            let eff_res = (inp.resists[dmg_idx] - pen).clamp(-2.0, 0.90);
            let after_res = raw * (1.0 - eff_res);
            let after_armour = if inp.armour_applies_to_ele_frac > 0.0 && inp.armour > 0.0 {
                let a_ele = inp.armour * inp.armour_applies_to_ele_frac;
                let dr = (armour_reduction_f(a_ele, after_res, 10.0) / 100.0).clamp(0.0, 0.90);
                after_res * (1.0 - dr)
            } else {
                after_res
            };
            after_armour * inp.hit_taken_mult[dmg_idx]
        }
        CHAOS => {
            let pen = if apply_pen { inp.enemy_chaos_pen } else { 0.0 };
            let eff_res = (inp.resists[CHAOS] - pen).clamp(-2.0, 0.90);
            raw * (1.0 - eff_res) * inp.hit_taken_mult[CHAOS]
        }
        _ => raw,
    };
    let defl_mult = if deflected { (1.0 - inp.deflect_effect).clamp(0.0, 1.0) } else { 1.0 };
    (post_mit * defl_mult).max(0.0)
}

/// Deterministic bisection solver for the exact largest raw single hit survived (`life > 0`).
/// Returns `None` when immune (e.g. Chaos Inoculation vs Chaos) or non-finite.
// @spec CAP-08#6.11
pub(super) fn solve_max_hit(dmg_idx: usize, inp: &SurvivalInputs, deflected: bool) -> Option<f64> {
    if dmg_idx == CHAOS && inp.chaos_inoculation {
        return None;
    }
    let full = PoolSnapshot::full(inp);
    if full.life <= 0.0 {
        return Some(0.0);
    }
    let survives = |raw: f64| -> bool {
        let post = mitigate_hit_raw(dmg_idx, raw, inp, true, deflected);
        let after = deplete_hit_pools(full, dmg_idx, post, inp);
        after.life > 0.0 && after.overkill <= 0.0
    };
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    while hi < 1e8 && survives(hi) {
        lo = hi;
        hi *= 2.0;
    }
    if hi >= 1e8 && survives(hi) {
        return Some(1e8);
    }
    for _ in 0..56 {
        let mid = 0.5 * (lo + hi);
        if survives(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    finite_opt(lo)
}

/// Per-damage-type dual-bound max hit for Profile 1 (`RedFlashSlam`).
/// `None` denotes immunity / infinite max hit (e.g. Chaos Inoculation vs Chaos).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PerTypeMaxHit {
    pub physical: Option<f64>,
    pub fire: Option<f64>,
    pub cold: Option<f64>,
    pub lightning: Option<f64>,
    pub chaos: Option<f64>,
}

impl PerTypeMaxHit {
    // @spec CAP-08#6.11
    pub fn weakest(&self) -> (&'static str, Option<f64>) {
        let pairs = [
            ("Physical", self.physical),
            ("Fire", self.fire),
            ("Cold", self.cold),
            ("Lightning", self.lightning),
            ("Chaos", self.chaos),
        ];
        pairs
            .into_iter()
            .min_by(|a, b| {
                a.1.unwrap_or(f64::INFINITY)
                    .total_cmp(&b.1.unwrap_or(f64::INFINITY))
            })
            .unwrap_or(("Physical", Some(0.0)))
    }
}

/// Closed-form deterministic binomial inverse CDF: smallest `k in 0..=n` with `P(X <= k) >= target_cdf`.
/// Computed in log-space so large `n` and `p >= 0.97` never underflow `q^n`.
// @spec CAP-08#6.11
pub(super) fn binomial_quantile(n: u32, p: f64, target_cdf: f64) -> u32 {
    let p = p.clamp(0.0, 1.0);
    if n == 0 || p <= 0.0 || target_cdf <= 0.0 {
        return 0;
    }
    if p >= 1.0 || target_cdf >= 1.0 {
        return n;
    }
    let q = 1.0 - p;
    let ln_p = p.ln();
    let ln_q = q.ln();
    let n_us = n as usize;
    let mut ln_fact = vec![0.0_f64; n_us + 1];
    for i in 1..=n_us {
        ln_fact[i] = ln_fact[i - 1] + (i as f64).ln();
    }
    let ln_n_fact = ln_fact[n_us];
    let mut cdf = 0.0_f64;
    for k in 0..=n_us {
        let ln_pmf = ln_n_fact - ln_fact[k] - ln_fact[n_us - k]
            + (k as f64) * ln_p
            + ((n_us - k) as f64) * ln_q;
        cdf += ln_pmf.exp();
        if cdf >= target_cdf {
            return k as u32;
        }
    }
    n
}
