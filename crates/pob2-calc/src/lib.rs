//! pob2-calc — the deterministic calculation engine (docs/specs/CAP-05, CAP-10, CAP-08).
//!
//! Phase 1 scope:
//! - [`item`] / [`equipment`] (CAP-05): slot resolution for the active weapon set, PoB2-exact
//!   local item math (weapon, armour, flask, charm, Spirit, requirements), Runes / Soul Cores /
//!   Idols / Abyssal Eyes by slot category, bonded lines, item counters, special-item hooks and
//!   non-destructive hypothetical swaps.
//! - [`config`] (CAP-10): `ConfigContext` from the pack's config schema, BuildDoc inputs,
//!   placeholders and custom modifier lines;
//!   resistance penalty, boss presets and per-query overrides that never mutate the BuildDoc.
//! - [`perform`] / [`defence`] (CAP-08 stages 4, 5, 15, 18): class base stats, attributes,
//!   flasks & charms, Life / Mana / Spirit / Energy Shield pools, Armour, Evasion, block,
//!   resistances and movement speed, with PoB2's rounding at the same pipeline points.
//!
//! - [`inspect`]: item lines (local / global, parse status) and computed local values for the
//!   CAP-13 items view.
//! - [`phase1`]: the end-to-end pipeline [`evaluate_build_phase1`] (config → effective tree →
//!   equipment → pools / defences) and the CAP-04 adapter [`tree_input`].
//!
//! - [`gem`] / [`skills`] (CAP-06): gems and granted effects decoded from the pack, gem levels
//!   and requirements, support eligibility and precedence, stat sets and SkillStatMap
//!   translation, weapon-set binding and item-granted skills, and [`skills::ActiveSkill`]s with
//!   a skill ModDB layered over the player ModDB ([`resolve_skills`]).
//!
//! - [`fulldps`] (CAP-08 §6.6, §6.8): `calcs.calcFullDPS` over the selected socket groups, one
//!   [`evaluate_build_phase2`] pass per active skill (optionally threaded), merged in list order.
//!
//! Tree input arrives through the self-contained [`tree::TreeInput`]; [`phase1::tree_input`]
//! fills it from a `pob2_tree::EffectiveTree`.

#![cfg_attr(target_arch = "wasm32", forbid(unsafe_code))]

pub mod affinity;
pub mod ailments;
pub mod breakdown;
pub mod buffs;
pub mod combo;
pub mod config;
pub mod constants;
pub mod defence;
pub mod ehp;
pub mod equipment;
pub mod fulldps;
pub mod gem;
pub mod geometry;
pub mod hooks;
pub mod infernal_legion;
pub mod inspect;
pub mod item;
pub mod mechanics;
pub mod minions;
pub mod modjson;
pub mod offence;
pub mod optimize;
pub mod overlay;
pub mod perform;
pub mod phase1;
pub mod phase2;
pub mod realism;
pub mod recovery;
pub mod reservation;
pub mod resources;
pub mod skills;
pub mod snapshot;
pub mod squire;
pub(crate) mod stat_keys;
pub mod survival;
pub mod sweep;
pub mod tree;

pub use pob2_data as data;
pub use pob2_model as model;
pub use pob2_mods as mods;
pub use pob2_tree as tree_crate;

pub use config::{ConfigContext, ConfigOverrides, ConfigValueIn};
pub use constants::{ClassBase, GameData};
pub use equipment::{equipment_state, equipment_state_parsed, parse_build_items, EquipContext, EquipmentOptions, EquipmentState, ParsedItemTable};
pub use item::{ResolvedItem, WeaponData, ArmourData, FlaskData, CharmData, Requirements};
pub use perform::{evaluate_env, evaluate_phase1, init_env, perform, BuffMode, Env, MainSkillFacts, Output, PerformOptions, Phase1Result, SkillTypeCounts};
pub use fulldps::{evaluate_full_dps, BestAilment, FullDpsOptions, FullDpsResult, FullDpsSelection, SkillDpsRow};
pub use phase2::{evaluate_build_phase2, MainSkillSummary, Phase2Evaluation, Phase2Options};
pub use realism::{evaluate_realism, evaluate_realism_from_eval, RealismOptions, RealismReport};
pub use geometry::{
    effective_hits_per_use, evaluate_flammability, evaluate_geometry_and_ailments,
    evaluate_light_stun, evaluate_poise_cycle, FlammabilityReport, GeometryAilmentsReport,
    HitGeometry, LightStunReport, PoiseCycleReport, ShotgunMode, TargetScenario,
};
pub use resources::{
    evaluate_resource_economy, RemnantBreakdown, RemnantPool, RemnantSkill, RemnantSources, ResourceEconomyReport,
    ResourceInputs, ResourceScenario,
};
pub use survival::{
    deplete_hit_pools, evaluate_pack_swarm, evaluate_pinnacle_boss_cycle, evaluate_red_flash_slam,
    evaluate_survival_matrix, evaluate_sustained_dot, DotChannelReport, PackSwarmReport,
    PerTypeMaxHit, PinnacleBossCycleReport, PoolSnapshot, RedFlashSlamReport, SurvivalConfig,
    SurvivalInputs, SurvivalMatrix, SustainedDoTReport,
};
pub use combo::{combo_whatif, evaluate_combo, parse_apl, AplAction, AplRule, ComboOptions, ComboResult, ComboWhatif};
pub use optimize::{optimize_links, optimize_respec, LinkCandidate, LinkOptions, LinkResult, RespecNode, RespecOptions, RespecResult};
pub use overlay::{overlay_doc, overlay_full_dps, whatif, Engine, OverlayEdit, RedFlag, Scorecard, ScorecardEntry, ScorecardMetric, StatSelector, WhatifOptions, WhatifResult};
pub use sweep::{compute_heatmap_scale, node_power, power_report, select_candidates, upgrade_sweep, CandidateSet, HeatmapScale, SweepControl, SweepResult, SweepRow, SweepSpec, UpgradeResult, UpgradeRow};
pub use snapshot::{evaluate_build_phase2_edited, evaluate_full_dps_edited, BaseSnapshot, FastEvalResult, TreeEdit};
pub use offence::OffenceResult;
pub use phase1::{evaluate_build_phase1, passive_catalog, tree_input, BuildEvaluation, BuildOptions, TreeData};
pub use gem::{GemData, GrantedEffect, SkillCatalog};
pub use skills::{resolve_skills, ActiveSkill, SkillContext, SkillOptions, SkillSet};
pub use tree::{NodeInput, TreeInput};

/// Capability id used in diagnostics raised by the item code.
pub(crate) const CAP05: &str = "CAP-05";
/// Capability id used in diagnostics raised by the config code.
pub(crate) const CAP10: &str = "CAP-10";
/// Capability id used in diagnostics raised by the skill code.
pub(crate) const CAP06: &str = "CAP-06";
/// Capability id used in diagnostics raised by the calculation pipeline.
pub(crate) const CAP08: &str = "CAP-08";
/// Capability id used in diagnostics raised by the what-if overlay code.
pub(crate) const CAP09: &str = "CAP-09";
