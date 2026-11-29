//! CAP-08 §6.10 — PoE2 Combo / Action Priority List (APL) engine (Phase 10, opt-in).
//!
//! Static PoB2 evaluation stays the default and is never changed by this module: every number
//! here is read from CAP-09 overlays over a [`BaseSnapshot`] (`whatif` / [`overlay_full_dps`]),
//! and the combo layer only decides *when* each timed state is up.
//!
//! Pipeline:
//! 1. **Inventory**: every enabled active gem of the (optionally edited) BuildDoc, its skill
//!    types, stats and weapon-set binding, plus its cadence (cast rate, cooldown, uses, duration)
//!    read from the group's own main-skill evaluation (`set_main` overlay).
//! 2. **Auto-Combo graph**: roles (producers such as exposure, curses, offerings, armour break,
//!    gas clouds, infusions, charges, seals, combo builders, weapon-set debuff setups; consumers
//!    such as persistent minions / totems, detonators and spenders). Each producer's effect on
//!    every Full DPS actor row and best-ailment row is *measured* by disabling it (overlay
//!    `set_gem enabled=false`), so edges carry real DPS, never a heuristic.
//! 3. **States**: a timed producer (non-persistent, with a duration) is one bit of a combat-state
//!    mask; each mask's continuous DPS is one memoized overlay evaluation (all `2^n` masks for
//!    `n <= MAX_EXACT_STATES`, evaluated in parallel with fixed-order merge).
//! 4. **APL**: a structured rule list or the text DSL (`cast "Frost Bomb" if exposure.remaining
//!    < 1.0`), or the synthesized default (refresh producers just in time, then payoff skills).
//! 5. **Timeline**: an event-driven, zero-RNG walk over the fight window (default 30 s) with
//!    player action time, cooldown uses, weapon swaps, delayed / consumed states and counters,
//!    while persistent minions keep 100% uptime. Outputs: Sustained Rotation DPS, Burst Window
//!    DPS, per-skill uptime / action-time share and direct vs enabled DPS attribution.
//!
//! Formula helpers (`docs/POE2-BEYOND-POB-AUDIT.md` §2) are pure functions: cooldown-limited
//! rate, Crossbow reload / ammo switch, channel release stage, Unleash seals, combo spenders.

#![allow(clippy::result_large_err)]

mod apl;
mod graph;
mod inventory;
#[cfg(test)]
mod tests;
mod timeline;

pub use apl::{apl_to_text, default_apl, parse_apl, slug};
pub use graph::{combo_whatif, evaluate_combo, evaluate_combo_with};
pub(crate) use inventory::gem_effect;

use std::collections::BTreeMap;

use pob2_data::Diagnostic;
use serde::{Deserialize, Serialize};

/// Capability id of combo diagnostics.
pub const CAP08: &str = "CAP-08";
/// Default fight window (s).
pub const DEFAULT_WINDOW_S: f64 = 30.0;
/// Default burst window (s).
pub const DEFAULT_BURST_S: f64 = 6.0;
/// PoE2 weapon-set swap time (s): swapping is instant (audit §2.4).
pub const WEAPON_SWAP_S: f64 = 0.0;
/// Crossbow ammo-type switch time (s) (audit §2.4).
pub const AMMO_SWITCH_S: f64 = 0.30;
/// Timed states evaluated exactly (all `2^n` masks); more states use additive single-off deltas.
pub const MAX_EXACT_STATES: usize = 6;
/// Longest accepted window (s).
pub const MAX_WINDOW_S: f64 = 3600.0;
/// Hard cap on timeline steps (a malformed APL can never spin forever).
const MAX_STEPS: usize = 200_000;
/// Events kept in the returned timeline.
const MAX_EVENTS: usize = 400;
/// Smallest action time (s) of a cast with no cast time (keeps the walk advancing).
const MIN_ACTION_S: f64 = 0.001;
const EPS: f64 = 1e-9;
/// Step past a threshold-crossing time so a strict comparison (`remaining < c`) flips.
const THRESHOLD_S: f64 = 1e-6;

// ---------------------------------------------------------------------------------------------
// Formula helpers (audit §2)
// ---------------------------------------------------------------------------------------------

/// Sustained use rate of a skill with `uses` stored cooldown uses recovering in parallel (PoB's
/// `Speed`): `min(R_cast, uses / CD)`; no cooldown = `R_cast`.
// @spec CAP-08#6.10
pub fn sustained_rate(cast_rate: f64, cooldown: f64, uses: f64) -> f64 {
    if cooldown > 0.0 {
        cast_rate.min(uses.max(1.0) / cooldown)
    } else {
        cast_rate
    }
}

/// Crossbow sustained shots per second: `B / (B / R_fire + T_reload)`, plus the 300 ms ammo
/// switch per cycle when `ammo_switch`.
// @spec CAP-08#6.10
pub fn crossbow_rate(bolts: f64, fire_rate: f64, reload_s: f64, ammo_switch: bool) -> f64 {
    if bolts <= 0.0 || fire_rate <= 0.0 {
        return 0.0;
    }
    let cycle = bolts / fire_rate + reload_s.max(0.0) + if ammo_switch { AMMO_SWITCH_S } else { 0.0 };
    bolts / cycle
}

/// Optimal channel release stage `s* = argmax D(s) / max(s·t_stage + t_recover, CD)` over
/// `damage[s-1]` (damage when released at stage `s`). Returns `(stage, damage per second)`;
/// ties keep the lowest stage.
// @spec CAP-08#6.10
pub fn optimal_channel_stage(damage: &[f64], t_stage: f64, t_recover: f64, cooldown: f64) -> (usize, f64) {
    let mut best = (0usize, 0.0f64);
    for (i, d) in damage.iter().enumerate() {
        let s = (i + 1) as f64;
        let t = (s * t_stage + t_recover).max(cooldown);
        let v = if t > 0.0 { d / t } else { 0.0 };
        if v > best.1 + EPS || best.0 == 0 {
            best = (i + 1, v);
        }
    }
    best
}

/// Unleash: time to release a cast with `seals` seals, `max(t_cast, k · t_seal)`.
// @spec CAP-08#6.10
pub fn unleash_time(seals: f64, cast_time: f64, seal_time: f64) -> f64 {
    cast_time.max(seals.max(0.0) * seal_time)
}

/// Combo spender use rate: `min(1/CD, r_B / (C + r_B · t_spender))` with builder rate `r_B`
/// (stacks/s), stack cost `C` and spender action time.
// @spec CAP-08#6.10
pub fn combo_spender_rate(cooldown: f64, builder_rate: f64, cost: f64, spender_time: f64) -> f64 {
    let gated = if cost + builder_rate * spender_time > 0.0 { builder_rate / (cost + builder_rate * spender_time) } else { f64::INFINITY };
    if cooldown > 0.0 {
        gated.min(1.0 / cooldown)
    } else {
        gated
    }
}

// ---------------------------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------------------------

/// Combo evaluation options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComboOptions {
    /// Fight window (s), default 30.
    pub window: f64,
    /// Burst window (s), default 6.
    pub burst_window: f64,
    /// Custom APL; `None` = the synthesized default.
    pub apl: Option<Vec<AplRule>>,
    /// Start with every timed state already applied (steady state) instead of a cold pull.
    pub prebuff: bool,
    /// Add the 300 ms ammo switch to every Crossbow reload cycle.
    pub ammo_switch: bool,
    /// Worker threads for the memoized state evaluations (`0` = all cores; `wasm32` = 1).
    pub threads: usize,
}

impl Default for ComboOptions {
    // @spec CAP-08#6.10
    fn default() -> Self {
        ComboOptions { window: DEFAULT_WINDOW_S, burst_window: DEFAULT_BURST_S, apl: None, prebuff: false, ammo_switch: false, threads: 1 }
    }
}

/// One APL action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AplAction {
    /// Use a skill (by gem / skill name, case-insensitive, or its slug).
    Cast(String),
    /// Swap to weapon set 1 or 2.
    Swap(u8),
    /// Idle for a number of seconds.
    Wait(f64),
}

/// One APL rule: `action [gain c n] [spend c n|all] [if condition]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AplRule {
    #[serde(flatten)]
    pub action: AplAction,
    /// Condition in the DSL expression grammar (see [`parse_apl`]).
    #[serde(default, rename = "if", skip_serializing_if = "Option::is_none")]
    pub cond: Option<String>,
    /// Counters raised by the action (`combo`, `charges`, `infusions`, `seals`, `broken_armour`, ...).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gain: BTreeMap<String, f64>,
    /// Counters the action needs and consumes (`-1` = all stacks, at least one).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub spend: BTreeMap<String, f64>,
}

/// One skill of the inventory with its cadence, roles and timeline results.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ComboSkill {
    /// 1-based socket group.
    pub group: u32,
    /// 1-based gem index in the group.
    pub index: u32,
    pub name: String,
    pub slug: String,
    pub effect_id: String,
    /// Role slugs (`persistent_minion`, `curse`, `exposure`, `offering`, `damage`, ...).
    pub roles: Vec<String>,
    /// Independent actor or aura with 100% uptime that needs no player action.
    pub persistent: bool,
    /// Weapon-set binding (`None` = both sets).
    pub weapon_set: Option<u8>,
    /// Player action time per use (s).
    pub action_time: f64,
    /// Cooldown (s), 0 = none.
    pub cooldown: f64,
    /// Stored cooldown uses.
    pub uses: u32,
    /// Timed state this skill applies.
    pub state: Option<String>,
    /// Damage per use of a player payoff skill (`TotalDPS / Speed`, all states on).
    pub damage_per_use: f64,
    /// Casts in the window.
    pub casts: u32,
    /// Uptime of the skill's state (or 1 for persistent skills; 0 = no state).
    pub uptime: f64,
    /// Share of the window spent performing this skill.
    pub action_share: f64,
    /// Own damage dealt / window (player payoff skills).
    pub direct_dps: f64,
    /// DPS this skill enables in other actors over the window (uptime-weighted).
    pub enabled_dps: f64,
    /// DPS it enables with its state permanently up (static all-on minus off).
    pub enabled_dps_static: f64,
    /// Own continuous Full DPS rows (persistent minions / totems, all states on).
    pub actor_dps: f64,
}

/// A timed or persistent state (debuff / buff) a producer applies.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ComboState {
    pub id: String,
    pub kind: String,
    /// Producer `(group, index)`.
    pub group: u32,
    pub index: u32,
    pub producer: String,
    /// Duration after it applies (s); 0 for persistent states.
    pub duration: f64,
    /// Delay between the end of the cast and the state applying (curse delay).
    pub delay: f64,
    pub persistent: bool,
    /// Bit in the combat-state mask (timed states only).
    pub bit: Option<u32>,
    pub uptime: f64,
    /// Continuous DPS with the state up minus without (others up).
    pub enabled_dps_static: f64,
    /// Uptime-weighted enabled DPS over the window.
    pub enabled_dps: f64,
    /// Part of `enabled_dps_static` carried by Infernal Legion ignites (`IL` selector).
    pub enabled_il_static: f64,
}

/// Graph node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComboNode {
    pub id: String,
    pub label: String,
    /// `skill`, `state` or `ailment`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    pub roles: Vec<String>,
}

/// Graph edge: `applies` (producer → state), `enables` (state → consumer, measured DPS),
/// `curse_slot` (negative measured contention), `swap` (weapon-set setup).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComboEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    /// Measured Full DPS change of the consumer when the state is removed (positive = enabled).
    pub dps: f64,
}

/// Inspectable producer → consumer graph.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ComboGraph {
    pub nodes: Vec<ComboNode>,
    pub edges: Vec<ComboEdge>,
}

/// One timeline event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComboEvent {
    pub t: f64,
    /// `cast`, `swap`, `wait` or `idle`.
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    pub duration: f64,
}

/// Memoization facts.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ComboMemo {
    /// Timed states (mask bits).
    pub states: u32,
    /// Masks evaluated through overlays.
    pub masks: u32,
    /// `false` when more than [`MAX_EXACT_STATES`] states used additive deltas.
    pub exact: bool,
    /// Overlay evaluations (cadence + masks + persistent producers).
    pub evaluations: u32,
    /// Wall time of the overlay evaluations (ms; 0 on wasm32).
    pub cold_ms: f64,
    /// Wall time of the timeline walk over the memoized states (ms; 0 on wasm32).
    pub timeline_ms: f64,
}

/// Combo result.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ComboResult {
    pub window: f64,
    pub burst_window: f64,
    /// Total damage over the window / window.
    pub sustained_dps: f64,
    /// Best `burst_window`-long damage / burst window.
    pub burst_dps: f64,
    pub burst_start: f64,
    /// Static PoB2 Full DPS (all states on, the parity value).
    pub static_full_dps: f64,
    /// Continuous DPS with every state up (Full DPS minus player payoff rows).
    pub continuous_dps: f64,
    pub skills: Vec<ComboSkill>,
    pub states: Vec<ComboState>,
    pub graph: ComboGraph,
    /// `auto` or `custom`.
    pub apl_source: String,
    pub apl: Vec<AplRule>,
    /// The APL in DSL form.
    pub apl_text: String,
    pub timeline: Vec<ComboEvent>,
    pub memo: ComboMemo,
    pub diagnostics: Vec<Diagnostic>,
}

/// Combo-aware what-if: the combo result before and after an overlay.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ComboWhatif {
    pub before: ComboResult,
    pub after: ComboResult,
    pub delta_sustained: f64,
    pub delta_burst: f64,
    pub delta_static: f64,
}
