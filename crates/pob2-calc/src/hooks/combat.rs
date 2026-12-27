//! Melee mobility `preDamageFunc` hooks (CAP-08 §6.3): Flicker Strike and Shield Charge.

use pob2_data::Diagnostic;
use pob2_mods::{Mod, ModFlags, ModKind};

use crate::offence::Off;

/// Gem text: "Teleport to an enemy and Strike them. Consumes Power Charges to perform
/// additional teleporting Strikes on nearby enemies."
///
/// `FlickerStrikePlayer.preDamageFunc`: `averageBurstHits = 1 + Σ BASE AdditionalFlickersPerPowerCharge`.
pub fn flicker_strike_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let strikes_per_charge = off.sum(ModKind::Base, &scfg, &["AdditionalFlickersPerPowerCharge"]);
    off.data.insert("averageBurstHits".into(), 1.0 + strikes_per_charge);
    // Only the additional strikes have more Attack Speed: average it over the whole sequence.
    if strikes_per_charge > 0.0 {
        let speed = 1.0 + off.sd("flickerMoreSpeed").unwrap_or(0.0) / 100.0;
        attack_more(off, "Speed", (1.0 + strikes_per_charge) / (1.0 + strikes_per_charge / speed), "Flicker Strike additional strikes");
    }
}

/// Gem text: "Channel to charge in the target direction. You will crash into enemies on your
/// path, stopping your charge and dealing damage to enemies in an area, and extra damage to the
/// enemies you collided with. While charging, your Shield is raised and you will Block all
/// incoming Blockable hits."
///
/// `ShieldChargePlayer.preDamageFunc`: `hitTimeMultiplier = channelTimeMultiplier = 1`
/// (the distance bonus is `beyond_pob.distance_more_damage`, see [`crate::mechanics::native_stat_mods`]).
pub fn shield_charge_pre_damage(off: &mut Off<'_, '_>) {
    off.data.insert("hitTimeMultiplier".into(), 1.0);
    off.data.insert("channelTimeMultiplier".into(), 1.0);
}

/// An Attack-only MORE modifier of total multiplier `mult`.
fn attack_more(off: &mut Off<'_, '_>, stat: &str, mult: f64, source: &str) {
    off.new_mod(Mod::num(stat, ModKind::More, (mult - 1.0) * 100.0).with_flags(ModFlags::ATTACK), source);
}

/// `EvisceratePlayer.preDamageFunc`: a normal-speed opening without a hit, then the faster
/// Strikes, each dealing more damage per previous Strike; both averaged over the sequence.
pub fn eviscerate_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let strikes = off.sum(ModKind::Base, &scfg, &["EviscerateStrikes"]);
    if strikes <= 0.0 {
        return;
    }
    off.data.insert("averageBurstHits".into(), strikes);
    let speed = 1.0 + off.sd("flickersMoreSpeed").unwrap_or(0.0) / 100.0;
    attack_more(off, "Speed", strikes / (1.0 + strikes / speed), "Eviscerate Strikes");
    let per_strike = off.sd("damagePerFlicker").unwrap_or(0.0);
    attack_more(off, "Damage", 1.0 + (strikes - 1.0) * per_strike / 200.0, "Eviscerate damage per strike");
}

/// `InfernalStepPlayer.preDamageFunc`: the first strike is at normal speed, the rest are faster.
pub fn infernal_step_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let strikes = off.sd("baseFlickers").unwrap_or(0.0) + off.sum(ModKind::Base, &scfg, &["AdditionalFlickersPerSacrificialFlame"]);
    off.data.insert("averageBurstHits".into(), strikes);
    if strikes > 1.0 {
        let speed = 1.0 + off.sd("flickerMoreSpeed").unwrap_or(0.0) / 100.0;
        attack_more(off, "Speed", strikes / (1.0 + (strikes - 1.0) / speed), "Infernal Step strikes");
    }
}

/// Seconds the Perforate drill lasts. ESTIMATE: observed in game by upstream PoB2 0.28.1; no
/// client stat carries it.
pub const PERFORATE_DRILL_SECONDS: f64 = 0.8;

/// `PerforatePlayer.preDamageFunc`: hits of one drill at its hit interval.
pub fn perforate_pre_damage(off: &mut Off<'_, '_>) {
    if let (true, Some(interval)) = (off.sd_true("perforateDrill"), off.sd("hitTimeOverride").filter(|i| *i > 0.0)) {
        let hits = libm::floor(PERFORATE_DRILL_SECONDS / interval) + 1.0;
        off.data.insert("averageBurstHits".into(), hits);
        let msg = format!("counts {hits} hits per drill, from a drill of {PERFORATE_DRILL_SECONDS} s: an estimate, the game data does not say how long it lasts");
        off.diags.push(Diagnostic::info("calc.perforate_duration_estimate", crate::CAP08, off.skill.effect.id.clone(), msg));
    }
}

/// `CyclonePlayer` / `ArcticCyclonePlayer` `preDamageFunc`: average time between Sand Disk hits
/// over the disks alive at once.
pub fn cyclone_pre_damage(off: &mut Off<'_, '_>) {
    let duration = off.o[0].num("Duration");
    if let (Some(spawn), Some(hit), true) = (off.sd("sandDiskSpawnInterval"), off.sd("sandDiskHitInterval"), duration > 0.0) {
        off.data.insert("hitTimeOverride".into(), spawn * hit / duration);
    }
}
