//! Sustained Resource Economy & Verified PoE2 `0.5.5` Remnants (`CAP-08 §6.11`, Phase 10).
//!
//! Reconciles active skill `ManaPerSecondCost` / `LifePerSecondCost` against total combat recovery
//! (regen, leech, recoup, boss vs. pack flask charges, and verified `0.5.5` Remnant skills):
//! - **Mana Remnants** (`281` Mana + `2`/qual, `2.0 s` crit ICD / `25%` on kill, `2.0x` Overflow)
//! - **Life Remnants** (`410` Life, `3.0 s` hit ICD / `25%` on kill, `1.5x` Overflow)
//! - **Remnants of Kalguur** (`205` Runic Ward, stun cadence / `25%` on kill, `2.0x` Overflow)
//! - **Meditate** (ES Overflow up to `2.0x` max ES)
//! - *(0.5.5 accuracy: `Grim Feast` is strictly a Minion Revival skill and contributes `0` ES!)*
//!
//! Emits `net_mana_rate`, `time_to_oom_no_flask_s`, `time_to_oom_with_boss_flasks_s`,
//! `sustainable_dps`, and the `resource_deficit` Red Flag.

use pob2_data::Severity;
use pob2_model::BuildDoc;
use serde::{Deserialize, Serialize};

use crate::constants::GameData;
use crate::overlay::RedFlag;
use crate::phase2::Phase2Evaluation;

/// Scenario kill/combat context consumed by resource economy & remnant generation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResourceScenario {
    /// Kills per second (`0.0` on SingleBoss, `~0.5` on BossPlusAdds, `~4.0` on PackClear).
    pub kills_per_sec: f64,
    /// Passive flask charges gained per second (e.g. from passives/affixes/charms).
    pub passive_flask_charges_per_sec: f64,
    /// Optional explicit remnant pickup efficiency override `(0.0..=1.0)`.
    pub pickup_efficiency_override: Option<f64>,
    /// True when evaluating incoming damage recoup contribution (e.g. boss chip / pack swarm).
    pub incoming_damage_dps: f64,
}

impl Default for ResourceScenario {
    // @spec CAP-08#6.11
    fn default() -> Self {
        Self {
            kills_per_sec: 0.0,
            passive_flask_charges_per_sec: 0.0,
            pickup_efficiency_override: None,
            incoming_damage_dps: 0.0,
        }
    }
}

/// Detected or configured `0.5.5` Remnant & Overflow sources on the build.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RemnantSources {
    pub mana_remnants: bool,
    pub mana_remnants_quality: f64,
    pub life_remnants: bool,
    pub life_remnants_quality: f64,
    pub remnants_of_kalguur: bool,
    pub meditate_es_overflow: bool,
    /// Bonus remnant potency fraction (e.g. `0.20`..`0.40` from Remnant Potency I/II/III).
    pub potency_bonus: f64,
    /// True when Harmonic Remnants / Magnetic Remnants improve pickup range & cadence.
    pub enhanced_pickup: bool,
    /// "Remnants you create have N% increased effect" (fraction; Phase 11 `RemnantEffect`).
    #[serde(default)]
    pub effect_inc: f64,
    /// "N% chance to create an additional Remnant" (Phase 11 `AdditionalRemnantChance`).
    #[serde(default)]
    pub additional_chance: f64,
    /// "Can Overflow maximum <Pool> up to N%" caps (Life, Mana, EnergyShield, Ward).
    #[serde(default)]
    pub overflow_cap_pct: [Option<f64>; 4],
}

impl RemnantSources {
    /// Inspect enabled socket groups (and ascendancy) on a [`BuildDoc`] to detect `0.5.5` Remnants.
    // @spec CAP-08#6.11
    pub fn detect(doc: &BuildDoc) -> Self {
        let mut out = Self::default();
        if doc
            .character
            .ascendancy
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case("Blood Mage"))
        {
            out.life_remnants = true;
        }
        for grp in doc.groups().iter().filter(|g| g.enabled) {
            for gem in grp.gems.iter().filter(|g| g.enabled) {
                let name = gem.name_spec.to_ascii_lowercase();
                let sid = gem.skill_id.as_deref().unwrap_or("").to_ascii_lowercase();
                if name.contains("mana remnants") || sid.contains("manaremnant") {
                    out.mana_remnants = true;
                    out.mana_remnants_quality = out.mana_remnants_quality.max(f64::from(gem.quality));
                }
                if name.contains("life remnants") || sid.contains("liferemnant") {
                    out.life_remnants = true;
                    out.life_remnants_quality = out.life_remnants_quality.max(f64::from(gem.quality));
                }
                if name.contains("remnants of kalguur") || sid.contains("kalguur") {
                    out.remnants_of_kalguur = true;
                }
                if name.contains("meditate") || sid.contains("meditate") {
                    out.meditate_es_overflow = true;
                }
                if name.contains("remnant potency iii") {
                    out.potency_bonus = out.potency_bonus.max(0.40);
                } else if name.contains("remnant potency ii") {
                    out.potency_bonus = out.potency_bonus.max(0.30);
                } else if name.contains("remnant potency") {
                    out.potency_bonus = out.potency_bonus.max(0.20);
                }
                if name.contains("harmonic remnants") || name.contains("magnetic remnants") {
                    out.enhanced_pickup = true;
                }
            }
        }
        out
    }
}

/// Complete inputs to the deterministic sustained resource economy model.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceInputs {
    pub mana_max: f64,
    pub mana_unreserved: f64,
    pub life_max: f64,
    pub life_unreserved: f64,
    pub es_max: f64,
    pub ward_max: f64,
    pub mana_cost_per_use: f64,
    pub life_cost_per_use: f64,
    pub mana_cost_per_sec: f64,
    pub life_cost_per_sec: f64,
    pub mana_regen: f64,
    pub mana_leech: f64,
    pub mana_recoup_frac: f64,
    pub life_regen: f64,
    pub life_leech: f64,
    pub life_recoup_frac: f64,
    pub ward_regen: f64,
    pub hit_rate: f64,
    pub crit_chance_frac: f64,
    pub ele_ailment_active_prob: f64,
    pub stun_rate_per_sec: f64,
    pub is_melee: bool,
    pub peak_dps: f64,
    /// Total finite burst Mana available from equipped Mana Flask charges on a boss.
    pub boss_mana_flask_reserve: f64,
    /// Mana recovered per single Mana Flask use.
    pub mana_flask_per_use: f64,
    /// Charges consumed per Mana Flask use (`0` if no Mana Flask equipped).
    pub mana_flask_charges_used: f64,
    /// Total finite burst Life available from equipped Life Flask charges on a boss.
    pub boss_life_flask_reserve: f64,
    pub life_flask_per_use: f64,
    pub life_flask_charges_used: f64,
    pub remnants: RemnantSources,
}

impl ResourceInputs {
    /// Extract resource economy inputs from a [`Phase2Evaluation`], [`BuildDoc`], and [`GameData`].
    // @spec CAP-08#6.11
    pub fn from_eval(eval: &Phase2Evaluation, doc: &BuildDoc, game: &GameData) -> Self {
        let g = |k: &str| eval.output(k).unwrap_or(0.0);
        let mana_max = g("Mana").max(0.0);
        let mana_unreserved = g("ManaUnreserved").max(0.0);
        let life_max = g("Life").max(0.0);
        let life_unreserved = eval.output("LifeUnreserved").unwrap_or(life_max).max(0.0);
        let es_max = g("EnergyShield").max(0.0);
        let ward_max = g("Ward").max(0.0);

        let speed = g("Speed").max(0.0);
        let hit_chance = eval.output("HitChance").map_or(1.0, |h| (h / 100.0).clamp(0.0, 1.0));
        let hit_rate = eval.output("HitSpeed").unwrap_or(speed) * hit_chance;
        let crit_chance_frac = (g("CritChance") / 100.0).clamp(0.0, 1.0);

        let mana_cost_per_use = g("ManaCost").max(0.0);
        let life_cost_per_use = g("LifeCost").max(0.0);
        let mana_cost_per_sec = eval
            .output("ManaPerSecondCost")
            .filter(|v| *v > 0.0)
            .unwrap_or(mana_cost_per_use * speed)
            .max(0.0);
        let life_cost_per_sec = eval
            .output("LifePerSecondCost")
            .filter(|v| *v > 0.0)
            .unwrap_or(life_cost_per_use * speed)
            .max(0.0);

        let mana_regen = eval
            .output("NetManaRegen")
            .or_else(|| eval.output("ManaRegenRecovery"))
            .unwrap_or(0.0)
            .max(0.0);
        let mana_leech = g("ManaLeechGainRate").max(0.0);
        let life_regen = eval
            .output("NetLifeRegen")
            .or_else(|| eval.output("LifeRegenRecovery"))
            .unwrap_or(0.0)
            .max(0.0);
        let life_leech = g("LifeLeechGainRate").max(0.0);
        let ward_regen = eval
            .output("NetWardRegen")
            .or_else(|| eval.output("WardRegenRecovery"))
            .filter(|v| *v > 0.0)
            .unwrap_or(ward_max * 0.05)
            .max(0.0);

        let is_melee = eval
            .main_skill
            .as_ref()
            .is_some_and(|m| m.skill_flags.contains("melee"));

        // Detect elemental ailment presence (Fire / Cold / Lightning hit or shock/chill/ignite chance)
        let has_ele_ailment = g("IgniteChance") > 0.0
            || g("ShockChance") > 0.0
            || g("ChillChanceOnHit") > 0.0
            || g("FreezeBuildupAvg") > 0.0
            || g("FireAverage") > 0.0
            || g("ColdAverage") > 0.0
            || g("LightningAverage") > 0.0;
        let ele_ailment_active_prob = if has_ele_ailment { 1.0 } else { 0.0 };

        // Estimate boss stun rate from HeavyStunBuildupAvg if available
        let heavy_stun_buildup = g("HeavyStunBuildupAvg").max(0.0);
        let stun_rate_per_sec = if heavy_stun_buildup > 0.0 && hit_rate > 0.0 {
            let hits_to_stun = (100.0 / heavy_stun_buildup).ceil().max(1.0);
            hit_rate / hits_to_stun
        } else {
            0.0
        };

        // Inspect equipped PoE2 Flask 1 / Flask 2 reserves from GameData base definitions
        let mut boss_mana_flask_reserve = 0.0;
        let mut mana_flask_per_use = 0.0;
        let mut mana_flask_charges_used = 0.0;
        let mut boss_life_flask_reserve = 0.0;
        let mut life_flask_per_use = 0.0;
        let mut life_flask_charges_used = 0.0;
        if let Some(set) = doc.active_item_set() {
            for slot in &set.slots {
                if !slot.name.starts_with("Flask") {
                    continue;
                }
                let Some(item) = doc.items.get(&slot.item_id) else {
                    continue;
                };
                let Some(base) = game.base(&item.base_name) else { continue };
                let Some(fl) = &base.flask else { continue };
                let c_used = fl.charges_used.max(1.0);
                let uses = (fl.charges_max / c_used).floor().max(0.0);
                if let Some(m) = fl.mana.filter(|&v| v > 0.0) {
                    mana_flask_per_use += m;
                    mana_flask_charges_used = c_used;
                    boss_mana_flask_reserve += uses * m;
                }
                if let Some(l) = fl.life.filter(|&v| v > 0.0) {
                    life_flask_per_use += l;
                    life_flask_charges_used = c_used;
                    boss_life_flask_reserve += uses * l;
                }
            }
        }

        let peak_dps = g("CombinedDPS")
            .max(eval.minion.as_ref().and_then(|m| m.get("CombinedDPS")).unwrap_or(0.0))
            .max(0.0);

        Self {
            mana_max,
            mana_unreserved,
            life_max,
            life_unreserved,
            es_max,
            ward_max,
            mana_cost_per_use,
            life_cost_per_use,
            mana_cost_per_sec,
            life_cost_per_sec,
            mana_regen,
            mana_leech,
            mana_recoup_frac: 0.0,
            life_regen,
            life_leech,
            life_recoup_frac: 0.0,
            ward_regen,
            hit_rate,
            crit_chance_frac,
            ele_ailment_active_prob,
            stun_rate_per_sec,
            is_melee,
            peak_dps,
            boss_mana_flask_reserve,
            mana_flask_per_use,
            mana_flask_charges_used,
            boss_life_flask_reserve,
            life_flask_per_use,
            life_flask_charges_used,
            remnants: {
                let mut r = RemnantSources::detect(doc);
                r.effect_inc = eval.output("RemnantEffectMod").map_or(0.0, |m| m - 1.0);
                r.additional_chance = g("AdditionalRemnantChance");
                for (i, pool) in crate::mechanics::poe2_stats::OVERFLOW_POOLS.iter().enumerate() {
                    r.overflow_cap_pct[i] = eval.output(&format!("{pool}OverflowCap"));
                }
                r
            },
        }
    }
}

/// Verified `0.5.5` Remnant generation & recovery breakdown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RemnantBreakdown {
    pub pickup_efficiency: f64,
    pub potency_multiplier: f64,
    pub mana_remnants_active: bool,
    pub mana_remnants_globes_per_sec: f64,
    pub mana_remnants_recovery_per_sec: f64,
    pub life_remnants_active: bool,
    pub life_remnants_globes_per_sec: f64,
    pub life_remnants_recovery_per_sec: f64,
    pub kalguur_ward_remnants_active: bool,
    pub kalguur_globes_per_sec: f64,
    pub kalguur_ward_recovery_per_sec: f64,
    pub meditate_es_overflow_active: bool,
    pub mana_overflow_cap: f64,
    pub life_overflow_cap: f64,
    pub ward_overflow_cap: f64,
    pub es_overflow_cap: f64,
}

/// Complete sustained resource economy report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceEconomyReport {
    pub mana_cost_per_sec: f64,
    pub mana_recovery_per_sec: f64,
    pub net_mana_rate: f64,
    pub life_cost_per_sec: f64,
    pub life_recovery_per_sec: f64,
    pub net_life_rate: f64,
    pub mana_flask_sustained_per_sec: f64,
    pub life_flask_sustained_per_sec: f64,
    pub boss_mana_flask_reserve: f64,
    pub boss_life_flask_reserve: f64,
    /// Seconds until out of Mana without flask charges (`None` = sustainable indefinitely).
    pub time_to_oom_no_flask_s: Option<f64>,
    /// Seconds until out of Mana including finite boss Mana Flask reserve (`None` = sustainable).
    pub time_to_oom_with_boss_flasks_s: Option<f64>,
    /// Mana/Life duty cycles in `[0.0, 1.0]`.
    pub mana_duty_cycle: f64,
    pub life_duty_cycle: f64,
    pub peak_dps: f64,
    /// `peak_dps * min(mana_duty_cycle, life_duty_cycle)`.
    pub sustainable_dps: f64,
    /// True if single-use cost exceeds unreserved pool (`unusable_skill`).
    pub unusable_skill: bool,
    pub remnants: RemnantBreakdown,
}

/// Evaluate sustained resource economy, verified `0.5.5` Remnants, Overflow buffers, `TimeToOOM`,
/// `SustainableDPS`, and emit any `resource_deficit` Red Flags.
// @spec CAP-08#6.11
pub fn evaluate_resource_economy(
    inp: &ResourceInputs,
    scenario: &ResourceScenario,
) -> (ResourceEconomyReport, Vec<RedFlag>) {
    // 1. Remnant pickup efficiency & potency multiplier
    let base_pickup: f64 = if inp.is_melee { 0.75 } else { 0.45 };
    let pickup = scenario
        .pickup_efficiency_override
        .unwrap_or_else(|| {
            if inp.remnants.enhanced_pickup {
                (base_pickup + 0.20).min(0.95)
            } else {
                base_pickup
            }
        })
        .clamp(0.0, 1.0);
    let potency_mult = (1.0 + inp.remnants.potency_bonus.max(0.0)) * crate::mechanics::poe2_stats::remnant_mult(1.0 + inp.remnants.effect_inc, inp.remnants.additional_chance);

    // 2. Verified 0.5.5 Remnant generation rates & recovery/s
    // Mana Remnants: 281 Mana (+2/qual), 2.0s crit ICD vs ele-ailment enemy, +25% on kill, 2x overflow
    let (mana_globes, mana_rem_rec) = if inp.remnants.mana_remnants {
        let crit_rate = inp.hit_rate * inp.crit_chance_frac * inp.ele_ailment_active_prob;
        let g_boss = (1.0 / 2.0_f64).min(crit_rate);
        let g_pack = g_boss + 0.25 * scenario.kills_per_sec * inp.ele_ailment_active_prob;
        let globe_val = 281.0 + 2.0 * inp.remnants.mana_remnants_quality;
        (g_pack, g_pack * globe_val * potency_mult * pickup)
    } else {
        (0.0, 0.0)
    };

    // Life Remnants (Blood Mage): 410 Life, 3.0s hit ICD, +25% (+0.5%/qual) on kill, 1.5x overflow
    let (life_globes, life_rem_rec) = if inp.remnants.life_remnants {
        let g_boss = (1.0 / 3.0_f64).min(inp.hit_rate);
        let p_kill = (0.25 + 0.005 * inp.remnants.life_remnants_quality).min(1.0);
        let g_pack = g_boss + p_kill * scenario.kills_per_sec;
        (g_pack, g_pack * 410.0 * potency_mult * pickup)
    } else {
        (0.0, 0.0)
    };

    // Remnants of Kalguur (0.5): 205 Runic Ward, on-stun cadence + 25% on kill, 2.0x overflow
    let (kalguur_globes, kalguur_rec) = if inp.remnants.remnants_of_kalguur {
        let g_boss = inp.stun_rate_per_sec.min(1.0);
        let g_pack = g_boss + 0.25 * scenario.kills_per_sec;
        (g_pack, g_pack * 205.0 * potency_mult * pickup)
    } else {
        (0.0, 0.0)
    };

    // 3. Flask sustained recovery (kills generate ~0.5 charges/kill per monster_base_flask_charges_percent_of_monster_power=50)
    let charges_per_sec = scenario.passive_flask_charges_per_sec + 0.5 * scenario.kills_per_sec;
    let mana_flask_sus = if inp.mana_flask_charges_used > 0.0 {
        (charges_per_sec / inp.mana_flask_charges_used) * inp.mana_flask_per_use
    } else {
        0.0
    };
    let life_flask_sus = if inp.life_flask_charges_used > 0.0 {
        (charges_per_sec / inp.life_flask_charges_used) * inp.life_flask_per_use
    } else {
        0.0
    };

    // 4. Net combat recovery vs drain
    let mana_rec = inp.mana_regen
        + inp.mana_leech
        + inp.mana_recoup_frac * scenario.incoming_damage_dps
        + mana_flask_sus
        + mana_rem_rec;
    let life_rec = inp.life_regen
        + inp.life_leech
        + inp.life_recoup_frac * scenario.incoming_damage_dps
        + life_flask_sus
        + life_rem_rec;

    let net_mana = mana_rec - inp.mana_cost_per_sec;
    let net_life = life_rec - inp.life_cost_per_sec;

    // Overflow starting caps
    use crate::mechanics::poe2_stats::overflow_cap;
    let caps = inp.remnants.overflow_cap_pct;
    let mana_overflow_cap = overflow_cap(inp.mana_max, if inp.remnants.mana_remnants { 2.0 } else { 1.0 }, caps[1]);
    let life_overflow_cap = overflow_cap(inp.life_max, if inp.remnants.life_remnants { 1.5 } else { 1.0 }, caps[0]);
    let ward_overflow_cap = overflow_cap(inp.ward_max, if inp.remnants.remnants_of_kalguur { 2.0 } else { 1.0 }, caps[3]);
    let es_overflow_cap = overflow_cap(inp.es_max, if inp.remnants.meditate_es_overflow { 2.0 } else { 1.0 }, caps[2]);

    // Starting Mana pool for TimeToOOM (overflow buffer if remnant surplus in pack clear)
    let start_mana = if inp.remnants.mana_remnants && scenario.kills_per_sec > 0.0 && net_mana > 0.0 {
        (inp.mana_unreserved + net_mana * 8.0).min(mana_overflow_cap)
    } else {
        inp.mana_unreserved
    };

    // 5. Time-to-OOM (no-flask and with-boss-flasks); guard tiny negative subnormals
    let (oom_no_flask, oom_with_flask) = if inp.mana_cost_per_sec <= 1e-9 || net_mana >= -1e-9 {
        (None, None)
    } else {
        let deficit = -net_mana;
        let t_no = start_mana / deficit;
        let t_with = (start_mana + inp.boss_mana_flask_reserve) / deficit;
        (
            t_no.is_finite().then_some(t_no),
            t_with.is_finite().then_some(t_with),
        )
    };

    // 6. Duty cycles & SustainableDPS
    let unusable_mana = inp.mana_cost_per_use > inp.mana_unreserved + 1e-6 && inp.mana_cost_per_use > 0.0;
    let unusable_life = inp.life_cost_per_use >= inp.life_unreserved && inp.life_cost_per_use > 0.0;
    let unusable_skill = unusable_mana || unusable_life;

    let mana_duty = if unusable_mana {
        0.0
    } else if inp.mana_cost_per_sec <= 1e-9 {
        1.0
    } else {
        (mana_rec / inp.mana_cost_per_sec).clamp(0.0, 1.0)
    };
    let life_duty = if unusable_life {
        0.0
    } else if inp.life_cost_per_sec <= 1e-9 {
        1.0
    } else {
        (life_rec / inp.life_cost_per_sec).clamp(0.0, 1.0)
    };
    let min_duty = mana_duty.min(life_duty);
    let sustainable_dps = inp.peak_dps * min_duty;

    // 7. `resource_deficit` Red Flag gate (`POE2-BEYOND-POB-AUDIT.md §3.3`)
    let mut flags = Vec::new();
    if unusable_skill {
        flags.push(RedFlag {
            code: "resource_deficit".into(),
            severity: Severity::Error,
            message: format!(
                "Main skill cost ({:.0} Mana / {:.0} Life) exceeds unreserved pool ({:.0} Mana / {:.0} Life)",
                inp.mana_cost_per_use, inp.life_cost_per_use, inp.mana_unreserved, inp.life_unreserved
            ),
            subject: Some("unusable_skill".into()),
            stat: Some("ManaUnreserved".into()),
            value: Some(Some(inp.mana_unreserved)),
            limit: Some(Some(inp.mana_cost_per_use)),
        });
    } else if oom_no_flask.is_some_and(|t| t < 4.0) || (inp.peak_dps > 0.0 && min_duty < 0.75) {
        let t_str = oom_no_flask.map_or_else(|| "inf".into(), |t| format!("{t:.2}s"));
        flags.push(RedFlag {
            code: "resource_deficit".into(),
            severity: Severity::Error,
            message: format!(
                "Severe resource deficit: TimeToOOM={t_str} (no flask), SustainableDPS={:.0}% of PeakDPS (NetManaRate={net_mana:+.1}/s)",
                min_duty * 100.0
            ),
            subject: Some("mana".into()),
            stat: Some("TimeToOOM".into()),
            value: Some(oom_no_flask),
            limit: Some(Some(4.0)),
        });
    } else if oom_no_flask.is_some_and(|t| t < 12.0) {
        let t_no = oom_no_flask.unwrap_or(0.0);
        flags.push(RedFlag {
            code: "resource_deficit".into(),
            severity: Severity::Warning,
            message: format!(
                "Marginal Mana sustain: TimeToOOM={t_no:.2}s without flasks (NetManaRate={net_mana:+.1}/s)"
            ),
            subject: Some("mana".into()),
            stat: Some("TimeToOOM".into()),
            value: Some(Some(t_no)),
            limit: Some(Some(12.0)),
        });
    }

    let report = ResourceEconomyReport {
        mana_cost_per_sec: inp.mana_cost_per_sec,
        mana_recovery_per_sec: mana_rec,
        net_mana_rate: net_mana,
        life_cost_per_sec: inp.life_cost_per_sec,
        life_recovery_per_sec: life_rec,
        net_life_rate: net_life,
        mana_flask_sustained_per_sec: mana_flask_sus,
        life_flask_sustained_per_sec: life_flask_sus,
        boss_mana_flask_reserve: inp.boss_mana_flask_reserve,
        boss_life_flask_reserve: inp.boss_life_flask_reserve,
        time_to_oom_no_flask_s: oom_no_flask,
        time_to_oom_with_boss_flasks_s: oom_with_flask,
        mana_duty_cycle: mana_duty,
        life_duty_cycle: life_duty,
        peak_dps: inp.peak_dps,
        sustainable_dps,
        unusable_skill,
        remnants: RemnantBreakdown {
            pickup_efficiency: pickup,
            potency_multiplier: potency_mult,
            mana_remnants_active: inp.remnants.mana_remnants,
            mana_remnants_globes_per_sec: mana_globes,
            mana_remnants_recovery_per_sec: mana_rem_rec,
            life_remnants_active: inp.remnants.life_remnants,
            life_remnants_globes_per_sec: life_globes,
            life_remnants_recovery_per_sec: life_rem_rec,
            kalguur_ward_remnants_active: inp.remnants.remnants_of_kalguur,
            kalguur_globes_per_sec: kalguur_globes,
            kalguur_ward_recovery_per_sec: kalguur_rec,
            meditate_es_overflow_active: inp.remnants.meditate_es_overflow,
            mana_overflow_cap,
            life_overflow_cap,
            ward_overflow_cap,
            es_overflow_cap,
        },
    };
    (report, flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#6.11
    fn oom_caster() -> ResourceInputs {
        ResourceInputs {
            mana_max: 800.0,
            mana_unreserved: 450.0,
            life_max: 1500.0,
            life_unreserved: 1500.0,
            es_max: 2000.0,
            ward_max: 500.0,
            mana_cost_per_use: 65.0,
            life_cost_per_use: 0.0,
            mana_cost_per_sec: 320.0,
            life_cost_per_sec: 0.0,
            mana_regen: 95.0,
            mana_leech: 0.0,
            mana_recoup_frac: 0.0,
            life_regen: 100.0,
            life_leech: 0.0,
            life_recoup_frac: 0.0,
            ward_regen: 25.0,
            hit_rate: 4.0,
            crit_chance_frac: 0.50,
            ele_ailment_active_prob: 1.0,
            stun_rate_per_sec: 0.5,
            is_melee: false,
            peak_dps: 100_000.0,
            boss_mana_flask_reserve: 900.0,
            mana_flask_per_use: 300.0,
            mana_flask_charges_used: 15.0,
            boss_life_flask_reserve: 0.0,
            life_flask_per_use: 0.0,
            life_flask_charges_used: 0.0,
            remnants: RemnantSources::default(),
        }
    }

    // @spec CAP-08#6.11
    #[test]
    fn oom_caster_triggers_resource_deficit_and_mana_remnants_fix_pack_clear() {
        let mut inp = oom_caster();
        let boss = ResourceScenario::default();
        let (rep_boss, flags_boss) = evaluate_resource_economy(&inp, &boss);
        // 95 - 320 = -225/s -> TimeToOOM = 450 / 225 = 2.0s!
        assert!((rep_boss.net_mana_rate - (-225.0)).abs() < 1e-6);
        assert!((rep_boss.time_to_oom_no_flask_s.unwrap() - 2.0).abs() < 1e-6);
        assert!((rep_boss.time_to_oom_with_boss_flasks_s.unwrap() - 6.0).abs() < 1e-6);
        assert!(rep_boss.sustainable_dps < 30_000.0);
        assert_eq!(flags_boss.len(), 1);
        assert_eq!(flags_boss[0].code, "resource_deficit");
        assert_eq!(flags_boss[0].severity, Severity::Error);

        // Enable 0.5.5 Mana Remnants + Remnant Potency II (+30%) + Harmonic Remnants in PackClear (4 kills/s)
        inp.remnants.mana_remnants = true;
        inp.remnants.potency_bonus = 0.30;
        inp.remnants.enhanced_pickup = true;
        let pack = ResourceScenario {
            kills_per_sec: 4.0,
            ..Default::default()
        };
        let (rep_pack, flags_pack) = evaluate_resource_economy(&inp, &pack);
        // Boss crit ICD 0.5/s + 25% * 4 kills/s = 1.5 globes/s * 281 * 1.3 * 0.65 = 356.17/s -> positive sustain!
        assert!(rep_pack.remnants.mana_remnants_recovery_per_sec > 300.0);
        assert!(rep_pack.net_mana_rate > 0.0);
        assert!(rep_pack.time_to_oom_no_flask_s.is_none());
        assert!((rep_pack.sustainable_dps - 100_000.0).abs() < 1e-6);
        assert!(flags_pack.is_empty());
        assert_eq!(rep_pack.remnants.mana_overflow_cap, 1600.0);
    }

    // @spec CAP-08#6.11
    #[test]
    fn remnants_of_kalguur_and_meditate_compute_exact_0_5_overflow() {
        let mut inp = oom_caster();
        inp.mana_cost_per_sec = 50.0;
        inp.remnants.remnants_of_kalguur = true;
        inp.remnants.meditate_es_overflow = true;
        inp.remnants.life_remnants = true;
        let pack = ResourceScenario {
            kills_per_sec: 4.0,
            ..Default::default()
        };
        let (rep, flags) = evaluate_resource_economy(&inp, &pack);
        assert!(flags.is_empty());
        assert!(rep.remnants.kalguur_ward_recovery_per_sec > 0.0);
        assert!(rep.remnants.life_remnants_recovery_per_sec > 0.0);
        assert_eq!(rep.remnants.ward_overflow_cap, 1000.0);
        assert_eq!(rep.remnants.es_overflow_cap, 4000.0);
        assert_eq!(rep.remnants.life_overflow_cap, 2250.0);
    }
}
