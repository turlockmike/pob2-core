//! Phase 10 PoE2-Native Realism Layer wire types (`CAP-08 §6.11`, `CAP-11 §7.2`).
//!
//! Opt-in `realism` RPC method returning the deterministic 4-Profile Survival Matrix,
//! Sustained Resource Economy & `0.5.5` Remnants, Hit Geometry & Cumulative Ailments,
//! and Realism Red Flags.

use crate::phase6::RedFlag;
use crate::Identity;
use pob2_data::Diagnostic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Phase 10 PoE2 Realism Layer methods advertised by engines implementing it.
pub const REALISM_METHODS: [&str; 1] = ["realism"];

/// Request params for the `realism` RPC method (`CAP-08 §6.11`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RealismParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_set: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "rulesVersion")]
    pub rules_version: Option<String>,
    /// Combat target topology: `"single-boss"` (default), `"boss-adds"`, or `"pack-clear"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    /// Pack size for `"pack-clear"` scenario (default `12`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_size: Option<u32>,
    /// Pinnacle boss Red-Flash slam interval in seconds (default `4.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slam_interval: Option<f64>,
    /// Optional explicit raw Red-Flash slam damage override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slam_raw: Option<f64>,
}

/// Result of the `realism` RPC method (`CAP-08 §6.11`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RealismResult {
    pub schema: String,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    pub scenario: String,
    pub slam_interval_s: f64,
    /// 4-Profile PoE2 Survival Matrix (`red_flash_slam`, `pack_swarm`, `sustained_dot`, `pinnacle_boss_cycle`).
    /// Unbounded / immune scalar fields (`guaranteed_max_hit.*`, `deflected_max_hit.*`,
    /// `weakest_guaranteed_max_hit`, `red_flash_margin`, `dt_damaging_hit_s`, `effective_pool`)
    /// serialize as JSON `null` (`Option<f64>`) rather than non-finite floats.
    pub survival: Value,
    /// Resource Economy & verified `0.5.5` Remnants (`net_mana_rate`, `time_to_oom_*`, `sustainable_dps`, `remnants`).
    pub resources: Value,
    /// Hit Geometry & Cumulative Ailments (`flammability`, `light_stun`, poise escalation cycles, `bleed_time_to_strip_es_s`).
    pub geometry: Value,
    /// Realism-layer Red Flags (`resource_deficit`, `oneshot_vulnerable`, `es_recharge_interrupted`, `dot_collapse`).
    #[serde(default)]
    pub red_flags: Vec<RedFlag>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}
