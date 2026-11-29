//! Chains and Area of Effect (CAP-08 §6.3): `output.ChainMax` / `Chain` / `ChainRemaining` and
//! `output.AreaOfEffectMod` / `AreaOfEffectRadius` (`CalcOffence.lua` skill-type stats and
//! `calcAreaOfEffect`), which the engine did not compute before Phase 11.
//!
//! PoE2 0.5.5 — Arc: "An arc of Lightning stretches from the caster to a targeted enemy and
//! Chains on to additional nearby enemies. Each time the main beam Chains it also releases
//! smaller Arcs which Chain to other nearby enemies. Deals more damage for each remaining Chain."
//! Its `PerStat ChainRemaining` MORE multiplier and the Lightning-Infused `ChainCountMax` mods
//! read these outputs, so they were silently zero.
//!
//! Area of Effect: "Area of Effect" modifiers scale the area; the radius scales with its square
//! root, `radius = floor(base × floor(100 × √areaMod) × radiusMod / 100)`, base = skill radius +
//! `radiusExtra` + Σ BASE AreaOfEffect, in tenths of a metre.

use pob2_mods::round::round_symmetric;
use pob2_mods::ModKind;

use crate::offence::{OCfg, Off};

/// `output.ChainMax / Chain / ChainRemaining` of a chaining skill (projectiles or `chaining`
/// base flag); `ChainRemaining` is also published as an actor stat for `PerStat` tags.
// @spec CAP-08#6.3
pub fn chains(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if !off.flag("chaining") || off.flag_q(scfg, &["CannotChain", "NoAdditionalChains"]) {
        return;
    }
    let beam = !off.flag("projectile");
    let names: &[&str] = if beam { &["ChainCountMax", "BeamChainCountMax"] } else { &["ChainCountMax"] };
    let mut max = (off.sum(ModKind::Base, scfg, names) + off.sum(ModKind::Base, scfg, &["ChainChance"]) / 100.0) * off.more(scfg, names);
    if off.flag_q(scfg, &["AdditionalProjectilesAddChainsInstead"]) {
        let proj = off.sum(ModKind::Base, scfg, &["ProjectileCount"]) + 2.0 * off.sum(ModKind::Base, scfg, &["TwoAdditionalProjectilesChance"]) / 100.0 + off.sum(ModKind::Base, scfg, &["SurpassingProjectileChance"]) / 100.0;
        max += (proj - 1.0) * off.more(scfg, &["ProjectileCount"]);
    }
    let chain = max.min(off.sum(ModKind::Base, scfg, &["ChainCount"]));
    let (max, chain, remaining) = chain_counts(max, chain);
    off.o[0].set("ChainMax", max);
    off.o[0].set("Chain", chain);
    off.o[0].set("ChainRemaining", remaining);
    off.o[0].set("TerrainChain", off.sum(ModKind::Base, scfg, &["TerrainChainChance"]).min(100.0));
    off.skill.skill_mod_db.set_stat("ChainRemaining", remaining);
    off.skill.skill_mod_db.set_stat("ChainMax", max);
}

/// `(ChainMax, Chain, ChainRemaining = max(0, ChainMax − Chain))`.
// @spec CAP-08#6.3
pub fn chain_counts(max: f64, chain: f64) -> (f64, f64, f64) {
    (max, chain, (max - chain).max(0.0))
}

/// `calcAreaMod`: client integer rounding of `inc × more` as an area multiplier.
// @spec CAP-08#6.3
pub fn area_mod(inc: f64, more: f64) -> f64 {
    let base = round_symmetric(inc * 100.0);
    let fin = round_symmetric(more.max(0.0) * 100.0);
    let pct = base * fin / 100.0;
    let pct = if pct >= 0.0 { pct.floor() } else { pct.ceil() };
    pct.max(0.0) / 100.0
}

/// `calcRadius`: radius (tenths of a metre) from the base radius, area multiplier and final
/// radius multiplier.
// @spec CAP-08#6.3
pub fn radius(base: f64, area_mod: f64, radius_mod: f64) -> f64 {
    let pct = (100.0 * area_mod.sqrt()).floor();
    let pct = (pct * radius_mod).floor();
    (base * pct / 100.0).floor()
}

/// `calcAreaOfEffect` (primary radius): `output.AreaOfEffectMod`, and for skills with a base
/// radius `output.AreaOfEffectRadius` / `AreaOfEffectRadiusMetres` (also published as actor
/// stats). Secondary radii keep their skill data only.
// @spec CAP-08#6.3, CAP-08#6.11
pub fn area_of_effect(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let names = ["AreaOfEffect", "AreaOfEffectPrimary"];
    let inc = 1.0 + off.sum(ModKind::Inc, scfg, &names) / 100.0;
    let more = off.more(scfg, &names);
    let amod = area_mod(inc, more);
    off.o[0].set("AreaOfEffectMod", amod);
    let Some(base_radius) = off.sd("radius") else { return };
    let base = base_radius + off.sd("radiusExtra").unwrap_or(0.0) + off.sum(ModKind::Base, scfg, &["AreaOfEffect"]);
    let r = radius(base, amod, off.calc_mod(scfg, &["AreaOfEffectRadius"]));
    off.o[0].set("AreaOfEffectRadius", r);
    off.o[0].set("AreaOfEffectRadiusMetres", r / 10.0);
    off.skill.skill_mod_db.set_stat("AreaOfEffectRadius", r);
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#6.3
    #[test]
    fn radius_scales_with_the_square_root_of_area() {
        assert_eq!(area_mod(1.0, 1.0), 1.0);
        assert_eq!(area_mod(1.5, 1.2), 1.8);
        assert_eq!(radius(24.0, 1.0, 1.0), 24.0);
        // +100% area → ×√2 radius: floor(24 × 141 / 100) = 33.
        assert_eq!(radius(24.0, 2.0, 1.0), 33.0);
        // +300% area doubles the radius.
        assert_eq!(radius(24.0, 4.0, 1.0), 48.0);
        assert_eq!(area_mod(0.2, 0.0), 0.0);
    }

    // @spec CAP-08#6.3
    #[test]
    fn remaining_chains_never_go_negative() {
        assert_eq!(chain_counts(10.0, 0.0), (10.0, 0.0, 10.0));
        assert_eq!(chain_counts(10.0, 4.0).2, 6.0);
        assert_eq!(chain_counts(2.0, 5.0).2, 0.0);
    }
}
