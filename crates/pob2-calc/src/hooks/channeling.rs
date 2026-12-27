//! Channelled skills' `preDamageFunc` hooks (CAP-08 §6.3): stage-scaled hit / channel time.

use pob2_mods::{Mod, ModKind};

use crate::gem::{build_instance_stats, InstanceInput};
use crate::offence::Off;

/// PoE2 0.5.5: "Channel to conjure a swarm of bone spikes in the air, then release to fire them
/// at enemies and explode. Shrapnel Impales enemies Hit, causing subsequent Attack Hits against
/// those targets to deal extra damage. Consumes your Power Charges to cause much larger explosions."
///
/// `BonestormPlayer.preDamageFunc`: with `stage = Σ BASE Multiplier:BonestormStage`,
/// `skillData.hitTimeMultiplier = skillData.channelTimeMultiplier = ceil(stage /
/// output.ProjectileCount)` and `skillData.dpsMultiplier = stage`. (Lua's `/ … or 1` binds to
/// the quotient, which is never nil, so the fallback is dead; a missing count reads as 1.)
pub fn bonestorm_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:BonestormStage"]);
    let proj = off.o[0].get("ProjectileCount").unwrap_or(1.0);
    let mult = libm::ceil(stage / proj);
    off.data.insert("hitTimeMultiplier".into(), mult);
    off.data.insert("channelTimeMultiplier".into(), mult);
    off.data.insert("dpsMultiplier".into(), stage);
}

/// Detonating Arrow's Fire gain per stage at 0.5.5 (`detonating_arrow_all_damage_%_to_gain_as_fire_per_stage`).
/// Not a hook: the gem's stat map turns it into `DamageGainAsFire BASE` per
/// `Multiplier:DetonatingArrowStage`, i.e. +480% at 4 stages (`tests/phase11_mechanics.rs` pins it).
pub const DETONATING_ARROW_FIRE_GAIN_PER_STAGE: f64 = 120.0;

/// PoE2 0.5.5: "Channel to charge up before firing off a burning arrow. At maximum stages, the
/// arrow will create a Detonating explosion at the end of its flight."
///
/// `DetonatingArrowPlayer.preDamageFunc`: `hitTimeMultiplier = channelTimeMultiplier =
/// Σ BASE Multiplier:DetonatingArrowStage` (Fire gain: [`DETONATING_ARROW_FIRE_GAIN_PER_STAGE`]).
pub fn detonating_arrow_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = if off.skill.stat_set_index <= 1 {
        off.sum(ModKind::Base, &scfg, &["Multiplier:DetonatingArrowStage"])
    } else {
        // The explosion only occurs at full charge and has no stage cap of its own.
        let input = InstanceInput { level: off.skill.level, quality: off.skill.quality, actor_level: None, include_alt_quality: false };
        let max = off.skill.effect.stat_sets.first().map_or(0.0, |arrow| build_instance_stats(off.cat, off.skill.effect, arrow, input).get("detonating_arrow_max_number_of_stages").unwrap_or(0.0));
        off.new_mod(Mod::num("Multiplier:DetonatingArrowStage", ModKind::Base, max), "Detonating Arrow");
        max
    };
    off.data.insert("hitTimeMultiplier".into(), stage);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

/// PoE2 0.5.5: "Channel to build destructive energy around you. Releasing the energy causes a
/// devastating explosion that is larger and more intense the longer you Channel for."
///
/// `FlameblastPlayer.preDamageFunc`: `channelTimeMultiplier = Σ BASE Multiplier:FlameblastStage`.
pub fn flameblast_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:FlameblastStage"]);
    off.data.insert("hitTimeMultiplier".into(), stage);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

/// PoE2 0.5.5 — Gathering Storm: "Flip backward and Channel to charge your Quarterstaff with
/// Lightning. Releasing causes you to dash towards the target location, damaging enemies along
/// the way. …"; Perfect Strike: "Channel to charge up your weapon with Fire. Releasing with
/// Perfect Timing will create a damaging wave of intense Fire."; Snipe: "Channel to charge up
/// your bow before releasing a powerful shot. Releasing with Perfect Timing causes the arrow to
/// explode on impact and Consume Freeze on directly Hitting. Consuming Freeze enhances the
/// explosion."
///
/// Shared `preDamageFunc` of `GatheringStormPlayer`, `PerfectStrikePlayer`, and `SnipePlayer`:
/// sets `hitTimeMultiplier = channelTimeMultiplier = skillData.channelPercentOfAttackTime`.
pub fn channel_percent_of_attack_time_pre_damage(off: &mut Off<'_, '_>) {
    if let Some(pct) = off.sd("channelPercentOfAttackTime") {
        off.data.insert("hitTimeMultiplier".into(), pct);
        off.data.insert("channelTimeMultiplier".into(), pct);
    }
}

/// PoE2 0.5.5: "Gain fuel by spending Mana on any Skill, then use the accumulated fuel to conjure
/// a torrent of Fire from your hand, Igniting enemies in front of you. The flames grow stronger
/// the longer you Channel. Consumes a Fire Infusion if possible to also create Ignited Ground.
/// Cannot gain fuel while using this skill."
///
/// `IncineratePlayer.preDamageFunc`: `channelTimeMultiplier = Σ BASE Multiplier:IncinerateStage`.
/// 0.5.5 Fuel rework: the gem's `incinerate_maximum_stages` (1 → `Multiplier:IncinerateMaxStages`)
/// caps the configured stage, so a legacy multi-stage configuration no longer stretches the
/// channel past the fuel-limited single stage (`incinerate_damage_+%_final_per_stage` is 0).
/// Without a max-stage stat (pre-0.5.5 data) the configured stage applies as before.
pub fn incinerate_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:IncinerateStage"]);
    let max = off.sum(ModKind::Base, &scfg, &["Multiplier:IncinerateMaxStages"]);
    off.data.insert("channelTimeMultiplier".into(), incinerate_stage(stage, max));
}

/// The effective Incinerate stage: the configured stage capped at the gem's maximum (when set).
pub fn incinerate_stage(stage: f64, max: f64) -> f64 {
    if max > 0.0 {
        stage.min(max)
    } else {
        stage
    }
}

/// PoE2 0.5.5: "Channel to charge an unstable bolt. The bolt deals devastating damage and
/// explodes on hitting terrain, but cannot be fired at all unless fully charged. Additional
/// Projectiles are fired in a spread, unlike other Crossbow Skills."
///
/// `PlasmaBlastPlayer.preDamageFunc`: `channelTimeMultiplier = 1`.
pub fn plasma_blast_pre_damage(off: &mut Off<'_, '_>) {
    off.data.insert("channelTimeMultiplier".into(), 1.0);
}

/// PoE2 0.5.5: "Channel to charge up a heavy swing, drawing earth from the ground to enlarge your
/// mace. Release to Slam the ground, dealing damage in an area around the impact, followed by
/// Aftershocks dealing damage in a larger area. This Skill has its own Attack time, which is not
/// affected by your weapon's attack speed and cannot be modified."
///
/// `SuperchargedSlamPlayer.preDamageFunc`: `hitTimeMultiplier = channelTimeMultiplier =
/// Σ BASE Multiplier:SuperchargedSlamStage`.
pub fn supercharged_slam_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:SuperchargedSlamStage"]);
    off.data.insert("hitTimeMultiplier".into(), stage);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

/// PoE2 0.5.5: "Channel to temper your main hand Melee Martial Weapon. Each hit of the hammer
/// against the anvil Empowers subsequent Attacks to Combust when Hitting enemies."
///
/// `TemperWeaponPlayer.preDamageFunc` (Smith of Kitava):
/// `channelTimeMultiplier = Σ BASE Multiplier:TemperWeaponStage`.
pub fn temper_weapon_pre_damage(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();
    let stage = off.sum(ModKind::Base, &scfg, &["Multiplier:TemperWeaponStage"]);
    off.data.insert("channelTimeMultiplier".into(), stage);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incinerate_stage_is_capped_by_the_fuel_rework_max() {
        assert_eq!(incinerate_stage(5.0, 1.0), 1.0);
        assert_eq!(incinerate_stage(1.0, 1.0), 1.0);
        assert_eq!(incinerate_stage(5.0, 0.0), 5.0, "pre-0.5.5 data keeps the configured stage");
    }
}
