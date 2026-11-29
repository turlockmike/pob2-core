//! Umbrella PoE2-Native Realism Layer entry point (`CAP-08 §6.11`, Phase 10).
//!
//! Combines the 4-Profile Survival Matrix ([`crate::survival`]), Sustained Resource Economy &
//! Verified `0.5.5` Remnants ([`crate::resources`]), and Hit Geometry & True Ailment Buildup
//! ([`crate::geometry`]) into a single `< 1 ms` deterministic [`RealismReport`], keeping all
//! Static PoB2 parity outputs completely untouched.

use pob2_data::{Pack, Severity};
use pob2_model::BuildDoc;
use pob2_mods::ModParser;
use serde::{Deserialize, Serialize};

use crate::constants::GameData;
use crate::gem::SkillCatalog;
use crate::geometry::{
    evaluate_geometry_and_ailments, GeometryAilmentsReport, HitGeometry, TargetScenario,
};
use crate::overlay::RedFlag;
use crate::phase1::TreeData;
use crate::phase2::{evaluate_build_phase2, Phase2Evaluation, Phase2Options};
use crate::resources::{
    evaluate_resource_economy, ResourceEconomyReport, ResourceInputs, ResourceScenario,
};
use crate::survival::{
    evaluate_survival_matrix, SurvivalConfig, SurvivalInputs, SurvivalMatrix,
};

/// Options controlling one PoE2-Native Realism Layer evaluation.
#[derive(Debug, Clone, Default)]
pub struct RealismOptions {
    /// Underlying Phase 2 evaluation options (main socket group, preset, config overrides).
    pub phase2: Phase2Options,
    /// Combat target topology (`SingleBoss`, `BossPlusAdds`, `PackClear`).
    pub scenario: TargetScenario,
    /// Configurable parameters for the 4-Profile Survival Matrix (e.g. `slam_interval_s`).
    pub survival: SurvivalConfig,
    /// Optional explicit HitGeometry override (defaults to auto-detected from skill/supports).
    pub geometry_override: Option<HitGeometry>,
}

/// Complete Phase 10 PoE2-Native Realism Layer output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RealismReport {
    pub survival: SurvivalMatrix,
    pub resources: ResourceEconomyReport,
    pub geometry: GeometryAilmentsReport,
    /// Realism-layer Red Flags (`resource_deficit`, `oneshot_vulnerable`, `dot_collapse`, etc.).
    pub red_flags: Vec<RedFlag>,
}

/// Evaluate the complete Phase 10 Realism Layer over an already-computed [`Phase2Evaluation`].
/// Strictly deterministic (zero RNG, `< 0.5 ms`), never mutating Static PoB2 outputs.
// @spec CAP-08#6.11
pub fn evaluate_realism_from_eval(
    eval: &Phase2Evaluation,
    doc: &BuildDoc,
    game: &GameData,
    opts: &RealismOptions,
) -> RealismReport {
    // 1. Hit Geometry & True Ailment Buildup
    let geometry = evaluate_geometry_and_ailments(
        eval,
        doc,
        game,
        opts.scenario,
        opts.geometry_override.clone(),
    );

    // 2. Resource Economy & Verified 0.5.5 Remnants
    let res_inputs = ResourceInputs::from_eval(eval, doc, game);
    let res_scenario = ResourceScenario {
        kills_per_sec: opts.scenario.kills_per_sec(),
        ..Default::default()
    };
    let (resources, mut red_flags) = evaluate_resource_economy(&res_inputs, &res_scenario);

    // 3. 4-Profile Survival Matrix (wired with pack remnant & boss flask recovery)
    let mut surv_cfg = opts.survival.clone();
    surv_cfg.enemy_level = surv_cfg.enemy_level.max(eval.config.enemy_level);
    surv_cfg.pack_remnant_recovery_per_sec = resources.remnants.life_remnants_recovery_per_sec
        + resources.remnants.kalguur_ward_recovery_per_sec;
    surv_cfg.boss_flask_recovery_per_sec = resources.life_flask_sustained_per_sec;
    let surv_inputs = SurvivalInputs::from_eval(eval, game, &surv_cfg);
    let survival = evaluate_survival_matrix(&surv_inputs, &surv_cfg);

    // 4. Survival Red Flags (`oneshot_vulnerable`, `dot_collapse`)
    if survival.red_flash_slam.red_flash_margin.is_some_and(|m| m < 1.0) {
        let sev = if survival.red_flash_slam.one_shot_risk >= 0.5 {
            Severity::Error
        } else {
            Severity::Warning
        };
        let weak_str = survival
            .red_flash_slam
            .weakest_guaranteed_max_hit
            .map_or_else(|| "inf".into(), |v| format!("{v:.0}"));
        red_flags.push(RedFlag {
            code: "oneshot_vulnerable".into(),
            severity: sev,
            message: format!(
                "Red-Flash Slam one-shot risk {:.0}% on {} (GuaranteedMaxHit {weak_str} vs benchmark {:.0})",
                survival.red_flash_slam.one_shot_risk * 100.0,
                survival.red_flash_slam.weakest_type,
                survival.red_flash_slam.benchmark_slam_raw,
            ),
            subject: Some(survival.red_flash_slam.weakest_type.clone()),
            stat: Some("RedFlashWeakestMaxHit".into()),
            value: Some(survival.red_flash_slam.weakest_guaranteed_max_hit),
            limit: Some(Some(survival.red_flash_slam.benchmark_slam_raw)),
        });
    }
    if !survival.pack_swarm.es_recharge_active_in_swarm && survival.pack_swarm.swarm_net_sustain < 0.0
        && surv_inputs.es_recharge_rate > 0.0
    {
        let dt_str = survival
            .pack_swarm
            .dt_damaging_hit_s
            .map_or_else(|| "inf".into(), |dt| format!("{dt:.2}s"));
        red_flags.push(RedFlag {
            code: "es_recharge_interrupted".into(),
            severity: Severity::Warning,
            message: format!(
                "PackSwarm suppresses ES Recharge ({:.0}/s -> 0/s; dt_hit={dt_str} < delay {:.1}s)",
                surv_inputs.es_recharge_rate,
                surv_inputs.es_recharge_delay_s,
            ),
            subject: Some("EnergyShieldRecharge".into()),
            stat: Some("SwarmNetSustain".into()),
            value: Some(Some(survival.pack_swarm.swarm_net_sustain)),
            limit: Some(Some(0.0)),
        });
    }
    if let Some(ttd) = survival.sustained_dot.weakest_time_to_die_s {
        if ttd < 3.0 {
            red_flags.push(RedFlag {
                code: "dot_collapse".into(),
                severity: Severity::Error,
                message: format!(
                    "Sustained DoT collapse on {} (TTD {:.2}s < 3.0s)",
                    survival.sustained_dot.weakest_channel, ttd
                ),
                subject: Some(survival.sustained_dot.weakest_channel.clone()),
                stat: Some("DoT_WeakestTimeToDie".into()),
                value: Some(Some(ttd)),
                limit: Some(Some(3.0)),
            });
        }
    }

    RealismReport {
        survival,
        resources,
        geometry,
        red_flags,
    }
}

/// Full one-shot entry point: runs [`evaluate_build_phase2`] and layers [`evaluate_realism_from_eval`].
// @spec CAP-08#6.11
pub fn evaluate_realism(
    pack: &Pack,
    game: &GameData,
    parser: &ModParser,
    tree: &TreeData,
    catalog: &SkillCatalog,
    doc: &BuildDoc,
    opts: &RealismOptions,
) -> (Phase2Evaluation, RealismReport) {
    let eval = evaluate_build_phase2(pack, game, parser, tree, catalog, doc, &opts.phase2);
    let realism = evaluate_realism_from_eval(&eval, doc, game, opts);
    (eval, realism)
}
