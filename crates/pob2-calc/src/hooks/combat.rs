//! Melee mobility `preDamageFunc` hooks (CAP-08 §6.3): Flicker Strike and Shield Charge.

use pob2_mods::ModKind;

use crate::offence::Off;

/// PoE2 0.5.5: "Teleport to an enemy and Strike them. Consumes Power Charges to perform
/// additional teleporting Strikes on nearby enemies."
///
/// `FlickerStrikePlayer.preDamageFunc`: `averageBurstHits = 1 + Σ BASE AdditionalFlickersPerPowerCharge`.
// @spec CAP-08#6.3, CAP-06#4.1
pub fn flicker_strike_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let strikes_per_charge = off.sum(ModKind::Base, &scfg, &["AdditionalFlickersPerPowerCharge"]);
    off.data.insert("averageBurstHits".into(), 1.0 + strikes_per_charge);
}

/// Shield Charge's distance bonus at 0.5.5 (`base_additional_damage_from_distance_+%_final`,
/// "up to 100% more damage based on distance travelled"). Not a hook: PoB2 has no stat map entry
/// for it, so [`crate::mechanics::native_stat_mods`] maps it (divergence
/// `beyond_pob.distance_more_damage`).
pub const SHIELD_CHARGE_DISTANCE_MORE: f64 = 100.0;

/// PoE2 0.5.5: "Channel to charge in the target direction. You will crash into enemies on your
/// path, stopping your charge and dealing damage to enemies in an area, and extra damage to the
/// enemies you collided with. While charging, your Shield is raised and you will Block all
/// incoming Blockable hits."
///
/// `ShieldChargePlayer.preDamageFunc`: `hitTimeMultiplier = channelTimeMultiplier = 1`
/// (distance bonus: [`SHIELD_CHARGE_DISTANCE_MORE`]).
// @spec CAP-08#6.3, CAP-06#4.1
pub fn shield_charge_pre_damage(off: &mut Off<'_, '_>) {
    off.data.insert("hitTimeMultiplier".into(), 1.0);
    off.data.insert("channelTimeMultiplier".into(), 1.0);
}
