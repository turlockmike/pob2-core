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

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use serde::{Deserialize, Serialize};

use crate::fulldps::FullDpsResult;
use crate::gem::{GemData, GrantedEffect, SkillCatalog};
use crate::overlay::{overlay_doc, overlay_full_dps, overlay_main_eval, Engine, OverlayEdit, StatSelector, StatSource};
use crate::snapshot::BaseSnapshot;
use crate::sweep::{clock_elapsed_ms, clock_start, par_run, SweepControl};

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

// ---------------------------------------------------------------------------------------------
// APL DSL
// ---------------------------------------------------------------------------------------------

/// Condition expression.
#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Num(f64),
    Var(Vec<String>),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cmp(Box<Expr>, CmpOp, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CmpOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Str(String),
    Op(String),
    LParen,
    RParen,
    Dot,
}

/// Tokenize one DSL line.
// @spec CAP-08#6.10
fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '#' {
            break;
        } else if ch == '"' {
            let start = i + 1;
            i += 1;
            while i < c.len() && c[i] != '"' {
                i += 1;
            }
            if i >= c.len() {
                return Err("unterminated string".into());
            }
            out.push(Tok::Str(c[start..i].iter().collect()));
            i += 1;
        } else if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) || (ch == '-' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit() || *d == '.') && !matches!(out.last(), Some(Tok::Num(_) | Tok::Ident(_) | Tok::RParen))) {
            let start = i;
            i += 1;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            let s: String = c[start..i].iter().collect();
            out.push(Tok::Num(s.parse().map_err(|_| format!("bad number {s}"))?));
        } else if ch.is_alphabetic() || ch == '_' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(c[start..i].iter().collect::<String>().to_lowercase()));
        } else if ch == '(' {
            out.push(Tok::LParen);
            i += 1;
        } else if ch == ')' {
            out.push(Tok::RParen);
            i += 1;
        } else if ch == '.' {
            out.push(Tok::Dot);
            i += 1;
        } else if "<>=!&|".contains(ch) {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            let op = match two.as_str() {
                "<=" | ">=" | "==" | "!=" | "&&" | "||" => {
                    i += 2;
                    two
                }
                _ => {
                    i += 1;
                    ch.to_string()
                }
            };
            out.push(Tok::Op(op));
        } else {
            return Err(format!("unexpected character '{ch}'"));
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    // @spec CAP-08#6.10
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    // @spec CAP-08#6.10
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }
    // @spec CAP-08#6.10
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(s)) if s == w)
    }
    // @spec CAP-08#6.10
    fn expr(&mut self) -> Result<Expr, String> {
        let mut l = self.and()?;
        while self.is_word("or") || matches!(self.peek(), Some(Tok::Op(o)) if o == "||") {
            self.next();
            l = Expr::Or(Box::new(l), Box::new(self.and()?));
        }
        Ok(l)
    }
    // @spec CAP-08#6.10
    fn and(&mut self) -> Result<Expr, String> {
        let mut l = self.not()?;
        while self.is_word("and") || matches!(self.peek(), Some(Tok::Op(o)) if o == "&&") {
            self.next();
            l = Expr::And(Box::new(l), Box::new(self.not()?));
        }
        Ok(l)
    }
    // @spec CAP-08#6.10
    fn not(&mut self) -> Result<Expr, String> {
        if self.is_word("not") || matches!(self.peek(), Some(Tok::Op(o)) if o == "!") {
            self.next();
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.cmp()
    }
    // @spec CAP-08#6.10
    fn cmp(&mut self) -> Result<Expr, String> {
        let l = self.atom()?;
        let op = match self.peek() {
            Some(Tok::Op(o)) => match o.as_str() {
                "<" => Some(CmpOp::Lt),
                "<=" => Some(CmpOp::Le),
                ">" => Some(CmpOp::Gt),
                ">=" => Some(CmpOp::Ge),
                "==" | "=" => Some(CmpOp::Eq),
                "!=" => Some(CmpOp::Ne),
                _ => None,
            },
            _ => None,
        };
        match op {
            Some(op) => {
                self.next();
                Ok(Expr::Cmp(Box::new(l), op, Box::new(self.atom()?)))
            }
            None => Ok(l),
        }
    }
    // @spec CAP-08#6.10
    fn atom(&mut self) -> Result<Expr, String> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Expr::Num(n)),
            Some(Tok::Ident(s)) if s == "true" => Ok(Expr::Num(1.0)),
            Some(Tok::Ident(s)) if s == "false" => Ok(Expr::Num(0.0)),
            Some(Tok::Ident(s)) => {
                let mut path = vec![s];
                while matches!(self.peek(), Some(Tok::Dot)) {
                    self.next();
                    match self.next() {
                        Some(Tok::Ident(p)) => path.push(p),
                        t => return Err(format!("expected a name after '.', got {t:?}")),
                    }
                }
                Ok(Expr::Var(path))
            }
            Some(Tok::Str(s)) => Ok(Expr::Var(vec![slug(&s)])),
            Some(Tok::LParen) => {
                let e = self.expr()?;
                match self.next() {
                    Some(Tok::RParen) => Ok(e),
                    t => Err(format!("expected ')', got {t:?}")),
                }
            }
            t => Err(format!("expected a value, got {t:?}")),
        }
    }
}

/// Parse a condition expression.
// @spec CAP-08#6.10
fn parse_cond(src: &str) -> Result<Expr, String> {
    let mut p = Parser { toks: lex(src)?, pos: 0 };
    let e = p.expr()?;
    if p.pos < p.toks.len() {
        return Err(format!("unexpected {:?}", p.toks[p.pos]));
    }
    Ok(e)
}

/// Parse the APL text DSL, one rule per line (`#` comments, blank lines ignored):
///
/// ```text
/// cast "Frost Bomb" if exposure.remaining < 1.0
/// cast "Armour Breaker" gain broken_armour 1
/// cast "Consume" spend broken_armour all if broken_armour >= 1
/// swap 2 if not elemental_weakness.active
/// wait 0.25
/// ```
///
/// Conditions: `and` / `or` / `not` (or `&&` `||` `!`), parentheses, `< <= > >= == !=`, numbers
/// and variables: `<state>.remaining|active|duration`, `<skill>.cooldown|charges|remaining|
/// active|casts`, rule-local `cooldown.remaining|charges`, `weapon_set`, `time`, and counters
/// (`combo`, `charges`, `infusions`, `seals`, `broken_armour`, or `<counter>.stacks`).
// @spec CAP-08#6.10
pub fn parse_apl(text: &str) -> Result<Vec<AplRule>, Diagnostic> {
    let mut rules = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let bad = |m: String| Diagnostic::error("combo.apl_parse", CAP08, format!("line {}", n + 1), format!("APL line {}: {m}: {line}", n + 1));
        let (head, cond) = match find_if(line) {
            Some(i) => (line[..i].trim(), Some(line[i + 2..].trim().to_string())),
            None => (line, None),
        };
        if let Some(c) = &cond {
            parse_cond(c).map_err(bad)?;
        }
        let toks = lex(head).map_err(bad)?;
        let mut it = toks.into_iter().peekable();
        let verb = match it.next() {
            Some(Tok::Ident(v)) => v,
            t => return Err(bad(format!("expected cast / swap / wait, got {t:?}"))),
        };
        let action = match verb.as_str() {
            "cast" | "use" => match it.next() {
                Some(Tok::Str(s)) => AplAction::Cast(s),
                Some(Tok::Ident(s)) => AplAction::Cast(s),
                t => return Err(bad(format!("cast needs a skill name, got {t:?}"))),
            },
            "swap" => match it.next() {
                Some(Tok::Num(n)) if n == 1.0 || n == 2.0 => AplAction::Swap(n as u8),
                t => return Err(bad(format!("swap needs 1 or 2, got {t:?}"))),
            },
            "wait" => match it.next() {
                Some(Tok::Num(n)) if n > 0.0 => AplAction::Wait(n),
                t => return Err(bad(format!("wait needs seconds > 0, got {t:?}"))),
            },
            v => return Err(bad(format!("unknown action {v}"))),
        };
        let mut gain = BTreeMap::new();
        let mut spend = BTreeMap::new();
        while let Some(t) = it.next() {
            let kw = match t {
                Tok::Ident(k) if k == "gain" || k == "spend" => k,
                t => return Err(bad(format!("unexpected {t:?}"))),
            };
            let counter = match it.next() {
                Some(Tok::Ident(c)) => c,
                t => return Err(bad(format!("{kw} needs a counter name, got {t:?}"))),
            };
            let amount = match it.next() {
                Some(Tok::Num(v)) if v > 0.0 => v,
                Some(Tok::Ident(a)) if a == "all" && kw == "spend" => -1.0,
                t => return Err(bad(format!("{kw} {counter} needs an amount, got {t:?}"))),
            };
            if kw == "gain" {
                gain.insert(counter, amount);
            } else {
                spend.insert(counter, amount);
            }
        }
        rules.push(AplRule { action, cond, gain, spend });
    }
    Ok(rules)
}

/// Byte offset of the ` if ` keyword outside quotes.
// @spec CAP-08#6.10
fn find_if(line: &str) -> Option<usize> {
    let b = line.as_bytes();
    let mut quoted = false;
    for i in 0..b.len() {
        if b[i] == b'"' {
            quoted = !quoted;
        }
        if !quoted && i > 0 && b[i - 1].is_ascii_whitespace() && line[i..].starts_with("if") && b.get(i + 2).is_some_and(|c| c.is_ascii_whitespace()) {
            return Some(i);
        }
    }
    None
}

/// The APL rules in DSL form (round-trips through [`parse_apl`]).
// @spec CAP-08#6.10
pub fn apl_to_text(rules: &[AplRule]) -> String {
    let mut out = String::new();
    for r in rules {
        match &r.action {
            AplAction::Cast(s) => out.push_str(&format!("cast \"{s}\"")),
            AplAction::Swap(n) => out.push_str(&format!("swap {n}")),
            AplAction::Wait(s) => out.push_str(&format!("wait {}", fmt_num(*s))),
        }
        for (c, v) in &r.gain {
            out.push_str(&format!(" gain {c} {}", fmt_num(*v)));
        }
        for (c, v) in &r.spend {
            out.push_str(&format!(" spend {c} {}", if *v < 0.0 { "all".to_string() } else { fmt_num(*v) }));
        }
        if let Some(c) = &r.cond {
            out.push_str(&format!(" if {c}"));
        }
        out.push('\n');
    }
    out
}

/// Compact number formatting for the DSL (`1`, `0.25`, `1.142`).
// @spec CAP-08#6.10
fn fmt_num(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.to_string()
    }
}

/// `Frost Bomb` → `frost_bomb`.
// @spec CAP-08#6.10
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    let mut gap = false;
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() {
            if gap && !s.is_empty() {
                s.push('_');
            }
            s.extend(ch.to_lowercase());
            gap = false;
        } else if ch != '\'' {
            gap = true;
        }
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Inventory
// ---------------------------------------------------------------------------------------------

/// The catalog gem and granted effect of a socketed gem.
// @spec CAP-08#6.10, CAP-06#4.1
pub(crate) fn gem_effect<'c>(cat: &'c SkillCatalog, g: &pob2_model::GemInstance) -> (Option<&'c GemData>, Option<&'c GrantedEffect>) {
    let gem = g.resolved_gem.as_deref().and_then(|k| cat.gem(k)).or_else(|| g.gem_id.as_deref().and_then(|k| cat.gem_by_game_id(k))).or_else(|| cat.gem_for_display_name(&g.name_spec));
    let eff = g.skill_id.as_deref().and_then(|id| cat.effect(id)).or_else(|| gem.and_then(|x| cat.effect(&x.granted_effect_id)));
    (gem, eff)
}

/// Every stat name of an effect (constant stats and level stats of all stat sets), lower-case.
// @spec CAP-08#6.10
fn stat_names(e: &GrantedEffect) -> Vec<String> {
    e.stat_sets.iter().flat_map(|s| s.constant_stats.iter().map(|c| c.0.to_lowercase()).chain(s.stats.iter().map(|x| x.to_lowercase()))).collect()
}

/// A constant stat (first stat set that has it) or the stat's value at `level`.
// @spec CAP-08#6.10
fn effect_stat(e: &GrantedEffect, level: u32, name: &str) -> Option<f64> {
    for s in &e.stat_sets {
        if let Some(c) = s.constant_stats.iter().find(|c| c.0 == name) {
            return Some(c.1);
        }
        if let Some(i) = s.stats.iter().position(|x| x == name) {
            let lv = s.levels.get(&level).or_else(|| s.levels.values().next_back());
            if let Some(v) = lv.and_then(|l| l.values.get(&(i + 1))) {
                return Some(*v);
            }
        }
    }
    None
}

/// Skill type names of an effect.
// @spec CAP-08#6.10
fn type_names(cat: &SkillCatalog, e: &GrantedEffect) -> BTreeSet<String> {
    e.skill_types.iter().filter_map(|t| cat.skill_types.name(*t)).map(str::to_string).collect()
}

/// Inventory entry before cadence is read.
#[derive(Debug, Clone)]
struct Raw {
    skill: ComboSkill,
    /// Main active skill of its group (its cadence comes from the group's evaluation).
    main_of_group: bool,
    cat_cast_time: f64,
    cat_uses: f64,
    /// Kind of the timed state (`exposure`, `curse`, ...).
    state_kind: Option<String>,
    /// Exposure: detonation time after support increases (s).
    detonation: f64,
    secondary_duration: f64,
    base_duration: f64,
    curse_delay: f64,
    counters_gain: BTreeMap<String, f64>,
    counters_spend: BTreeMap<String, f64>,
}

/// Classify every enabled active gem of `doc`.
// @spec CAP-08#6.10, CAP-06#6.1
fn inventory(cat: &SkillCatalog, doc: &BuildDoc) -> Vec<Raw> {
    let mut out = Vec::new();
    for (gi, grp) in doc.groups().iter().enumerate() {
        if !grp.enabled {
            continue;
        }
        let group = gi as u32 + 1;
        let weapon_set = match (grp.set1, grp.set2) {
            (true, false) => Some(1),
            (false, true) => Some(2),
            _ => None,
        };
        let support_stats: Vec<(String, f64)> = grp
            .gems
            .iter()
            .filter(|g| g.enabled)
            .filter_map(|g| gem_effect(cat, g).1.filter(|e| e.support).map(|e| (e, g.level)))
            .flat_map(|(e, _)| e.stat_sets.iter().take(1).flat_map(|s| s.constant_stats.iter().map(|(k, v)| (k.to_lowercase(), *v))).collect::<Vec<_>>())
            .collect();
        let support_sum = |pred: &dyn Fn(&str) -> bool| support_stats.iter().filter(|(k, _)| pred(k)).map(|(_, v)| v).sum::<f64>();
        let support_final = |pred: &dyn Fn(&str) -> bool| support_stats.iter().filter(|(k, _)| pred(k)).fold(1.0, |a, (_, v)| a * (1.0 + v / 100.0));
        let has_seal_support = support_stats.iter().any(|(k, _)| k.contains("seal"));
        let actives: Vec<(usize, &pob2_model::GemInstance, &GrantedEffect)> = grp.gems.iter().enumerate().filter(|(_, g)| g.enabled).filter_map(|(i, g)| gem_effect(cat, g).1.filter(|e| !e.support).map(|e| (i, g, e))).collect();
        let aura_curses = actives.iter().any(|(_, _, e)| stat_names(e).iter().any(|s| s == "curse_apply_as_aura"));
        for (n, (i, g, e)) in actives.iter().enumerate() {
            let types = type_names(cat, e);
            let stats = stat_names(e);
            let has = |s: &str| stats.iter().any(|x| x.contains(s));
            let ty = |t: &str| types.contains(t);
            let name = if g.name_spec.is_empty() { e.name.clone() } else { g.name_spec.clone() };
            let lname = name.to_lowercase();
            let mut roles: Vec<&str> = Vec::new();
            let minion_like = ty("CreatesMinion") || ty("Minion");
            let persistent_type = ty("Persistent");
            let mut persistent = false;
            if persistent_type && minion_like {
                roles.push("persistent_minion");
                persistent = true;
            }
            if ty("SummonsTotem") || (ty("Totem") && e.skill_totem_id.is_some()) {
                roles.push("totem");
                persistent = true;
            }
            if persistent_type && (ty("Aura") || ty("IsBlasphemy")) {
                roles.push("persistent_aura");
                persistent = true;
            }
            let mut state_kind = None;
            if ty("AppliesCurse") {
                roles.push("curse");
                if aura_curses {
                    persistent = true;
                }
                state_kind = Some("curse");
            }
            if ty("Mark") {
                roles.push("mark");
                state_kind = Some("mark");
            }
            if has("exposure") {
                roles.push("exposure");
                state_kind = Some("exposure");
            }
            if ty("Offering") {
                roles.push("offering");
                state_kind = Some("offering");
            }
            if ty("Buff") && ty("Duration") && !persistent && state_kind.is_none() {
                roles.push("buff");
                state_kind = Some("buff");
            }
            if (has("armour_break") || has("break_armour") || has("broken_armour")) && !has("consume") {
                roles.push("armour_break");
            }
            if has("consume") && (has("broken") || has("armour")) {
                roles.push("armour_consume");
            }
            if lname.contains("gas") || has("gas_cloud") {
                roles.push("gas_cloud");
            }
            if lname.contains("detonat") || has("detonate_") {
                roles.push("detonator");
            }
            if lname.contains("flame wall") || has("flame_wall") || has("firewall") {
                roles.push("flame_wall");
                state_kind = state_kind.or(Some("flame_wall"));
            }
            if lname.contains("tempest bell") || has("tempest_bell") {
                roles.push("tempest_bell");
                state_kind = state_kind.or(Some("tempest_bell"));
            }
            if ty("GeneratesInfusion") {
                roles.push("infusion");
            }
            if types.iter().any(|t| t.contains("ConsumesInfusion") || t.contains("InfusionConsumer")) {
                roles.push("infusion_spender");
            }
            if (has("charge") && (has("gain") || has("generate") || has("grant"))) && !has("consume") {
                roles.push("charge_generator");
            }
            if has("charge") && (has("consume") || has("spend")) {
                roles.push("charge_spender");
            }
            if has_seal_support || has("seal") {
                roles.push("seal");
            }
            if has("combo") {
                roles.push(if has("consume") || has("spend") || has("finisher") { "combo_spender" } else { "combo_builder" });
            }
            if ty("Damage") || (ty("Attack") && !minion_like) {
                roles.push("damage");
            }
            if weapon_set.is_some() && state_kind.is_some() {
                roles.push("weapon_set_debuff");
            }
            if persistent {
                state_kind = state_kind.filter(|k| *k == "curse");
            }
            let level = g.level.max(1);
            let detonation = effect_stat(e, level, "base_skill_detonation_time").map_or(0.0, |v| v / 1000.0) * (1.0 + support_sum(&|k| k == "skill_detonation_time_+%") / 100.0);
            let secondary_duration = effect_stat(e, level, "base_secondary_skill_effect_duration").map_or(0.0, |v| v / 1000.0);
            let base_duration = effect_stat(e, level, "base_skill_effect_duration").map_or(0.0, |v| v / 1000.0);
            let curse_delay = effect_stat(e, level, "curse_delay_duration_ms").map_or(0.0, |v| v / 1000.0) * support_final(&|k| k.ends_with("curse_delay_+%_final"));
            let cat_uses = e.level(level).or_else(|| e.levels.values().next_back()).and_then(|l| l.values.get("storedUses").copied()).unwrap_or(1.0);
            let mut counters_gain = BTreeMap::new();
            let mut counters_spend = BTreeMap::new();
            for r in &roles {
                match *r {
                    "infusion" => {
                        counters_gain.insert("infusions".to_string(), 1.0);
                    }
                    "infusion_spender" => {
                        counters_spend.insert("infusions".to_string(), 1.0);
                    }
                    "armour_break" => {
                        counters_gain.insert("broken_armour".to_string(), 1.0);
                    }
                    "armour_consume" => {
                        counters_spend.insert("broken_armour".to_string(), -1.0);
                    }
                    "gas_cloud" => {
                        counters_gain.insert("gas_clouds".to_string(), 1.0);
                    }
                    "detonator" if !roles.contains(&"gas_cloud") => {
                        counters_spend.insert("gas_clouds".to_string(), -1.0);
                    }
                    "charge_generator" => {
                        counters_gain.insert("charges".to_string(), 1.0);
                    }
                    "charge_spender" => {
                        counters_spend.insert("charges".to_string(), -1.0);
                    }
                    "combo_builder" => {
                        counters_gain.insert("combo".to_string(), 1.0);
                    }
                    "combo_spender" => {
                        counters_spend.insert("combo".to_string(), -1.0);
                    }
                    _ => {}
                }
            }
            out.push(Raw {
                skill: ComboSkill {
                    group,
                    index: *i as u32 + 1,
                    name: name.clone(),
                    slug: slug(&name),
                    effect_id: e.id.clone(),
                    roles: roles.iter().map(|r| r.to_string()).collect(),
                    persistent,
                    weapon_set,
                    ..Default::default()
                },
                main_of_group: n + 1 == grp.main_active_skill.max(1) as usize,
                cat_cast_time: e.cast_time.unwrap_or(0.0),
                cat_uses,
                state_kind: state_kind.map(str::to_string),
                detonation,
                secondary_duration,
                base_duration,
                curse_delay,
                counters_gain,
                counters_spend,
            });
        }
    }
    out
}

/// Cadence outputs read from each group's main-skill evaluation.
const CADENCE_KEYS: &[&str] = &["CastRate", "Speed", "Cooldown", "Duration", "DurationMod", "TotalDPS", "ChannelTime", "EffectiveReloadTime", "TotalFiringTime", "EffectiveBoltCount"];

// ---------------------------------------------------------------------------------------------
// Memoized states
// ---------------------------------------------------------------------------------------------

/// One memoized combat state: continuous DPS and its per-consumer split.
#[derive(Debug, Clone, Default, PartialEq)]
struct StateEval {
    full_dps: f64,
    il: f64,
    /// Σ `dps × count` of the Full DPS rows per consumer node id (`g<group>` / `ailment:<src>`).
    consumers: BTreeMap<String, f64>,
    /// Rows of player payoff skills (removed from the continuous DPS; they deal damage per use).
    player_rows: f64,
}

/// Split a Full DPS result per consumer.
// @spec CAP-08#6.10, CAP-08#6.6
fn state_eval(f: &FullDpsResult, payoff_groups: &BTreeSet<u32>) -> StateEval {
    let mut s = StateEval { full_dps: f.full_dps, ..Default::default() };
    let src = StatSource { eval: None, fulldps: Some(f), used_full_dps: f.has_rows() };
    s.il = StatSelector::Il.read_stat(&src).ok().flatten().unwrap_or(0.0);
    let mut by_source: BTreeMap<&str, u32> = BTreeMap::new();
    for r in &f.skills {
        let v = r.dps * r.count;
        if payoff_groups.contains(&r.group) && !r.is_minion {
            s.player_rows += v;
        }
        *s.consumers.entry(format!("g{}", r.group)).or_insert(0.0) += v;
        by_source.entry(r.source.as_str()).or_insert(r.group);
    }
    for (k, b) in &f.best_ailments {
        if b.dps > 0.0 {
            let base = b.source.trim_end_matches(crate::overlay::IL_SUFFIX).trim();
            let id = match by_source.get(base).or_else(|| by_source.get(b.source.as_str())) {
                Some(g) => format!("g{g}"),
                None => format!("ailment:{}", b.source),
            };
            let _ = k;
            *s.consumers.entry(id).or_insert(0.0) += b.dps;
        }
    }
    s
}

impl StateEval {
    // @spec CAP-08#6.10
    fn continuous(&self) -> f64 {
        self.full_dps - self.player_rows
    }
}

// ---------------------------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------------------------

/// Evaluate the combo engine over `snap` (which must carry Full DPS).
// @spec CAP-08#6.10
pub fn evaluate_combo(eng: &Engine<'_>, snap: &BaseSnapshot, opts: &ComboOptions) -> Result<ComboResult, Diagnostic> {
    evaluate_combo_with(eng, snap, &[], opts, &SweepControl::default())
}

/// Combo-aware what-if: the combo result without and with `edits` (every state evaluation of
/// the "after" side carries the overlay).
// @spec CAP-08#6.10, CAP-09#4
pub fn combo_whatif(eng: &Engine<'_>, snap: &BaseSnapshot, edits: &[OverlayEdit], opts: &ComboOptions) -> Result<ComboWhatif, Diagnostic> {
    let before = evaluate_combo(eng, snap, opts)?;
    let after = evaluate_combo_with(eng, snap, edits, opts, &SweepControl::default())?;
    Ok(ComboWhatif { delta_sustained: after.sustained_dps - before.sustained_dps, delta_burst: after.burst_dps - before.burst_dps, delta_static: after.static_full_dps - before.static_full_dps, before, after })
}

/// [`evaluate_combo`] over the overlay `base` (combo-aware what-ifs) with sweep control.
// @spec CAP-08#6.10
pub fn evaluate_combo_with(eng: &Engine<'_>, snap: &BaseSnapshot, base: &[OverlayEdit], opts: &ComboOptions, ctl: &SweepControl<'_>) -> Result<ComboResult, Diagnostic> {
    if snap.fulldps.is_none() {
        return Err(Diagnostic::error("combo.needs_fulldps", CAP08, "combo", "combo evaluation needs a snapshot built with Full DPS"));
    }
    if !(opts.window > 0.0 && opts.window <= MAX_WINDOW_S) {
        return Err(Diagnostic::error("combo.bad_window", CAP08, "window", format!("window must be in (0, {MAX_WINDOW_S}] s, got {}", opts.window)));
    }
    if opts.burst_window.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return Err(Diagnostic::error("combo.bad_window", CAP08, "burst_window", format!("burst_window must be > 0 s, got {}", opts.burst_window)));
    }
    let t_cold = clock_start();
    let mut diagnostics = Vec::new();
    let doc = overlay_doc(eng, snap, base)?;
    let mut raws = inventory(eng.cat, &doc);
    let with_base = |extra: Vec<OverlayEdit>| -> Vec<OverlayEdit> { base.iter().cloned().chain(extra).collect() };

    // 1. Cadence per group (its main active skill), in parallel, fixed order.
    let groups: Vec<u32> = raws.iter().filter(|r| r.main_of_group && !r.skill.persistent).map(|r| r.skill.group).collect::<BTreeSet<_>>().into_iter().collect();
    let cad: Vec<Option<Result<BTreeMap<String, f64>, Diagnostic>>> = par_run(groups.len(), opts.threads, ctl, |i| {
        overlay_main_eval(eng, snap, &with_base(vec![OverlayEdit::SetMain { group: groups[i] }])).map(|e| CADENCE_KEYS.iter().filter_map(|k| e.output(k).map(|v| (k.to_string(), v))).collect())
    });
    let mut evaluations = groups.len() as u32;
    let mut cadence: BTreeMap<u32, BTreeMap<String, f64>> = BTreeMap::new();
    for (g, r) in groups.iter().zip(cad) {
        match r {
            Some(Ok(m)) => {
                cadence.insert(*g, m);
            }
            Some(Err(d)) => return Err(d),
            None => return Err(cancelled()),
        }
    }
    for r in raws.iter_mut() {
        let out = if r.main_of_group { cadence.get(&r.skill.group) } else { None };
        let get = |k: &str| out.and_then(|m| m.get(k)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
        let cast_rate = get("CastRate");
        let speed = get("Speed");
        let cooldown = get("Cooldown");
        r.skill.cooldown = cooldown;
        let reload = get("EffectiveReloadTime");
        let firing = get("TotalFiringTime");
        let channel = get("ChannelTime");
        let mut action = if reload > 0.0 && firing > 0.0 {
            // One Crossbow cycle: fire the clip, reload, optional 300 ms ammo switch.
            firing + reload + if opts.ammo_switch { AMMO_SWITCH_S } else { 0.0 }
        } else if channel > 0.0 {
            channel
        } else if cast_rate > 0.0 {
            1.0 / cast_rate
        } else if speed > 0.0 && cooldown <= 0.0 {
            1.0 / speed
        } else {
            r.cat_cast_time
        };
        if r.skill.persistent {
            action = 0.0;
        }
        r.skill.action_time = action;
        let rate = if cast_rate > 0.0 { cast_rate } else if action > 0.0 { 1.0 / action } else { 0.0 };
        r.skill.uses = if cooldown > 0.0 && speed > 0.0 && speed < rate - 1e-9 { (speed * cooldown).round().max(1.0) as u32 } else { r.cat_uses.max(1.0) as u32 };
        let total = get("TotalDPS");
        if r.skill.roles.iter().any(|x| x == "damage") && !r.skill.persistent && total > 0.0 {
            let per_s = if reload > 0.0 && firing > 0.0 { 1.0 / (firing + reload) } else if speed > 0.0 { speed } else { rate };
            r.skill.damage_per_use = if per_s > 0.0 { total / per_s } else { 0.0 };
        }
        let dmod = match get("DurationMod") {
            v if v > 0.0 => v,
            _ => 1.0,
        };
        let duration = match r.state_kind.as_deref() {
            Some("exposure") if r.detonation > 0.0 || r.secondary_duration > 0.0 => r.detonation + r.secondary_duration * dmod,
            Some(_) => match get("Duration") {
                v if v > 0.0 => v,
                _ => r.base_duration.max(r.secondary_duration) * dmod,
            },
            None => 0.0,
        };
        r.base_duration = duration;
    }

    // 2. States: timed (mask bits) and persistent producers.
    let mut states: Vec<ComboState> = Vec::new();
    let mut used_ids: BTreeSet<String> = BTreeSet::new();
    for r in raws.iter_mut() {
        let Some(kind) = r.state_kind.clone() else { continue };
        let timed = !r.skill.persistent;
        if timed && r.base_duration <= 0.0 {
            diagnostics.push(Diagnostic::info("combo.no_duration", CAP08, r.skill.name.clone(), format!("{} has no duration; treated as a payoff skill", r.skill.name)));
            continue;
        }
        let mut id = if kind == "exposure" { "exposure".to_string() } else { r.skill.slug.clone() };
        let mut n = 2;
        while used_ids.contains(&id) {
            id = format!("{}_{n}", if kind == "exposure" { "exposure" } else { &r.skill.slug });
            n += 1;
        }
        used_ids.insert(id.clone());
        r.skill.state = Some(id.clone());
        states.push(ComboState {
            id,
            kind,
            group: r.skill.group,
            index: r.skill.index,
            producer: r.skill.name.clone(),
            duration: if timed { r.base_duration } else { 0.0 },
            delay: if timed { r.curse_delay } else { 0.0 },
            persistent: !timed,
            bit: None,
            ..Default::default()
        });
    }
    let mut timed: Vec<usize> = states.iter().enumerate().filter(|(_, s)| !s.persistent).map(|(i, _)| i).collect();
    if timed.len() > 63 {
        diagnostics.push(Diagnostic::warning("combo.state_bitmask_cap", CAP08, "states", format!("{} timed states capped to 63 bitmask slots", timed.len())));
        timed.truncate(63);
    }
    for (b, &i) in timed.iter().enumerate() {
        states[i].bit = Some(b as u32);
    }
    let n = timed.len();
    let exact = n <= MAX_EXACT_STATES;
    if !exact {
        diagnostics.push(Diagnostic::warning("combo.state_additive", CAP08, "states", format!("{n} timed states > {MAX_EXACT_STATES}: combined states use additive single-off deltas")));
    }
    let payoff_groups: BTreeSet<u32> = raws.iter().filter(|r| !r.skill.persistent && r.skill.damage_per_use > 0.0).map(|r| r.skill.group).collect();
    let full = 1u64.checked_shl(n as u32).map_or(u64::MAX, |v| v - 1);
    // Masks to evaluate: all (exact) or all-on + single-off; plus persistent producers off.
    let masks: Vec<u64> = if exact { (0..=full).rev().collect() } else { std::iter::once(full).chain((0..n).map(|b| full & !(1u64 << b))).collect() };
    let persist: Vec<usize> = states.iter().enumerate().filter(|(_, s)| s.persistent).map(|(i, _)| i).collect();
    let jobs: Vec<Vec<OverlayEdit>> = masks
        .iter()
        .map(|m| with_base(timed.iter().enumerate().filter(|(b, _)| m & (1u64 << b) == 0).map(|(_, &i)| disable(&states[i])).collect()))
        .chain(persist.iter().map(|&i| with_base(vec![disable(&states[i])])))
        .collect();
    let evals: Vec<Option<Result<Option<FullDpsResult>, Diagnostic>>> = par_run(jobs.len(), opts.threads, ctl, |i| overlay_full_dps(eng, snap, &jobs[i]));
    evaluations += jobs.len() as u32;
    let mut results: Vec<StateEval> = Vec::with_capacity(jobs.len());
    for r in evals {
        match r {
            Some(Ok(Some(f))) => results.push(state_eval(&f, &payoff_groups)),
            Some(Ok(None)) => return Err(Diagnostic::error("combo.needs_fulldps", CAP08, "combo", "combo evaluation needs a snapshot built with Full DPS")),
            Some(Err(d)) => return Err(d),
            None => return Err(cancelled()),
        }
    }
    let persist_evals: Vec<StateEval> = results.split_off(masks.len());
    let mut memo: BTreeMap<u64, StateEval> = masks.iter().copied().zip(results).collect();
    let all_on = memo.get(&full).cloned().unwrap_or_default();
    if !exact {
        // Additive model: D(S) = max(0, D(all) - Σ_{k ∉ S} Δ_k).
        let deltas: Vec<f64> = (0..n).map(|b| all_on.continuous() - memo.get(&(full & !(1u64 << b))).map_or(0.0, StateEval::continuous)).collect();
        let lookup = move |m: u64| (all_on.continuous() - (0..n).filter(|b| m & (1u64 << b) == 0).map(|b| deltas[b]).sum::<f64>()).max(0.0);
        let _ = &lookup;
        memo.retain(|k, _| *k == full || (full & !k).count_ones() == 1);
        // Materialize lazily in the timeline via `continuous_of`.
        return finish(eng, opts, raws, states, memo, persist_evals, persist, Some(Box::new(lookup)), n, evaluations, t_cold, diagnostics, doc.groups().len());
    }
    finish(eng, opts, raws, states, memo, persist_evals, persist, None, n, evaluations, t_cold, diagnostics, doc.groups().len())
}

/// Overlay edit disabling a state's producer gem.
// @spec CAP-08#6.10
fn disable(s: &ComboState) -> OverlayEdit {
    OverlayEdit::SetGem { group: s.group, index: s.index, gem: None, level: None, quality: None, enabled: Some(false) }
}

// @spec CAP-08#6.10, CAP-09#5
fn cancelled() -> Diagnostic {
    Diagnostic::error("sweep.cancelled", CAP08, "combo", "combo evaluation was cancelled")
}

type Lookup = Box<dyn Fn(u64) -> f64>;

/// Graph, APL, timeline and attribution over the memoized states.
// @spec CAP-08#6.10
#[allow(clippy::too_many_arguments)]
fn finish(
    _eng: &Engine<'_>,
    opts: &ComboOptions,
    raws: Vec<Raw>,
    mut states: Vec<ComboState>,
    memo: BTreeMap<u64, StateEval>,
    persist_evals: Vec<StateEval>,
    persist: Vec<usize>,
    lookup: Option<Lookup>,
    n: usize,
    evaluations: u32,
    t_cold: Option<std::time::Instant>,
    mut diagnostics: Vec<Diagnostic>,
    _groups: usize,
) -> Result<ComboResult, Diagnostic> {
    let full: u64 = 1u64.checked_shl(n as u32).map_or(u64::MAX, |v| v - 1);
    let all_on = memo.get(&full).cloned().unwrap_or_default();
    let continuous_of = |m: u64| -> f64 {
        match memo.get(&m) {
            Some(s) => s.continuous(),
            None => lookup.as_ref().map_or(all_on.continuous(), |f| f(m)),
        }
    };
    let cold_ms = clock_elapsed_ms(t_cold);

    // Static enabled DPS per state and graph edges per consumer.
    let mut graph = ComboGraph::default();
    let mut skills: Vec<ComboSkill> = raws.iter().map(|r| r.skill.clone()).collect();
    for s in &skills {
        graph.nodes.push(ComboNode { id: format!("g{}:{}", s.group, s.index), label: s.name.clone(), kind: "skill".into(), group: Some(s.group), roles: s.roles.clone() });
    }
    for (si, st) in states.iter_mut().enumerate() {
        let off: Option<&StateEval> = match st.bit {
            Some(b) => memo.get(&(full & !(1 << b))),
            None => persist.iter().position(|&p| p == si).map(|k| &persist_evals[k]),
        };
        let Some(off) = off else { continue };
        st.enabled_dps_static = all_on.continuous() - off.continuous();
        st.enabled_il_static = all_on.il - off.il;
        let sid = format!("state:{}", st.id);
        graph.nodes.push(ComboNode { id: sid.clone(), label: format!("{} ({})", st.id, st.producer), kind: "state".into(), group: Some(st.group), roles: vec![st.kind.clone()] });
        graph.edges.push(ComboEdge { from: format!("g{}:{}", st.group, st.index), to: sid.clone(), kind: "applies".into(), dps: st.enabled_dps_static });
        let keys: BTreeSet<&String> = all_on.consumers.keys().chain(off.consumers.keys()).collect();
        for k in keys {
            let d = all_on.consumers.get(k).copied().unwrap_or(0.0) - off.consumers.get(k).copied().unwrap_or(0.0);
            if d.abs() > 1e-6 {
                if k.starts_with("ailment:") && !graph.nodes.iter().any(|x| &x.id == k) {
                    graph.nodes.push(ComboNode { id: k.clone(), label: k.trim_start_matches("ailment:").to_string(), kind: "ailment".into(), group: None, roles: vec![] });
                }
                let to = if let Some(g) = k.strip_prefix('g') { skills.iter().find(|s| format!("{}", s.group) == g).map_or(k.clone(), |s| format!("g{}:{}", s.group, s.index)) } else { k.clone() };
                graph.edges.push(ComboEdge { from: sid.clone(), to, kind: if d < 0.0 && st.kind == "curse" { "curse_slot".into() } else { "enables".into() }, dps: d });
            }
        }
        if st.kind == "curse" && st.enabled_dps_static < -1e-6 {
            diagnostics.push(
                Diagnostic::warning("combo.curse_slot_contention", CAP08, st.producer.clone(), format!("{} lowers Full DPS by {:.1}: it takes a curse slot from a stronger curse", st.producer, -st.enabled_dps_static))
                    .with_data(serde_json::json!({ "state": st.id, "dps": st.enabled_dps_static })),
            );
        }
    }
    for s in skills.iter().filter(|s| s.weapon_set.is_some() && s.state.is_some()) {
        graph.edges.push(ComboEdge { from: format!("g{}:{}", s.group, s.index), to: format!("weapon_set:{}", s.weapon_set.unwrap_or(1)), kind: "swap".into(), dps: 0.0 });
    }
    for s in skills.iter_mut() {
        s.actor_dps = all_on.consumers.get(&format!("g{}", s.group)).copied().unwrap_or(0.0);
        if s.persistent {
            s.uptime = 1.0;
        }
    }

    // APL.
    if opts.apl.is_none() {
        for st in states.iter().filter(|s| !s.persistent && s.enabled_dps_static <= 0.0) {
            diagnostics.push(Diagnostic::info("combo.apl_skipped_producer", CAP08, st.producer.clone(), format!("default APL leaves out {}: its state enables {:.1} DPS", st.producer, st.enabled_dps_static)));
        }
    }
    let (apl_source, apl) = match &opts.apl {
        Some(a) => ("custom".to_string(), a.clone()),
        None => ("auto".to_string(), default_apl(&skills, &states)),
    };
    let rules = compile_apl(&apl, &skills)?;

    // Timeline.
    let t_tl = clock_start();
    let tl = run_timeline(opts, &skills, &states, &rules, &raws, &continuous_of, n);
    let timeline_ms = clock_elapsed_ms(t_tl);
    for w in &tl.warnings {
        diagnostics.push(Diagnostic::warning("combo.apl_rule", CAP08, "apl", w.clone()));
    }

    // Attribution: uptime-weighted enabled DPS = ∫ (D(S) - D(S \ k)) dt / W over segments.
    let w = opts.window;
    for st in states.iter_mut() {
        if let Some(b) = st.bit {
            let mut on = 0.0;
            let mut gain = 0.0;
            for seg in &tl.segments {
                if seg.mask & (1 << b) != 0 {
                    on += seg.t1 - seg.t0;
                    gain += (continuous_of(seg.mask) - continuous_of(seg.mask & !(1 << b))) * (seg.t1 - seg.t0);
                }
            }
            st.uptime = on / w;
            st.enabled_dps = gain / w;
        } else {
            st.uptime = 1.0;
            st.enabled_dps = st.enabled_dps_static;
        }
    }
    for (i, s) in skills.iter_mut().enumerate() {
        s.casts = tl.casts[i];
        s.action_share = tl.action[i] / w;
        s.direct_dps = tl.direct[i] / w;
        if let Some(st) = s.state.as_ref().and_then(|id| states.iter().find(|x| &x.id == id)) {
            s.uptime = st.uptime;
            s.enabled_dps = st.enabled_dps;
            s.enabled_dps_static = st.enabled_dps_static;
        }
    }
    let total: f64 = tl.continuous_damage + tl.direct.iter().sum::<f64>();
    let (burst, start) = best_window(&tl, opts.burst_window.min(w), &continuous_of);
    Ok(ComboResult {
        window: w,
        burst_window: opts.burst_window.min(w),
        sustained_dps: total / w,
        burst_dps: burst,
        burst_start: start,
        static_full_dps: all_on.full_dps,
        continuous_dps: all_on.continuous(),
        skills,
        states,
        graph,
        apl_text: apl_to_text(&apl),
        apl_source,
        apl,
        timeline: tl.events,
        memo: ComboMemo { states: n as u32, masks: memo.len() as u32, exact: lookup.is_none(), evaluations, cold_ms, timeline_ms },
        diagnostics,
    })
}

/// Default APL: refresh each timed producer just before its state expires (strongest measured
/// enabled DPS first; curse delay included; producers that enable nothing are left out), then
/// player payoff skills by damage per action second; persistent skills need no action.
// @spec CAP-08#6.10
pub fn default_apl(skills: &[ComboSkill], states: &[ComboState]) -> Vec<AplRule> {
    let mut prod: Vec<&ComboState> = states.iter().filter(|s| !s.persistent && s.enabled_dps_static > 0.0).collect();
    prod.sort_by(|a, b| b.enabled_dps_static.total_cmp(&a.enabled_dps_static).then(a.group.cmp(&b.group)).then(a.index.cmp(&b.index)));
    let mut rules = Vec::new();
    for st in prod {
        let Some(sk) = skills.iter().find(|s| s.group == st.group && s.index == st.index) else { continue };
        let lead = sk.action_time + st.delay;
        rules.push(AplRule { action: AplAction::Cast(sk.name.clone()), cond: Some(format!("{}.remaining <= {}", st.id, fmt_num(lead.max(0.0)))), gain: BTreeMap::new(), spend: BTreeMap::new() });
    }
    let mut pay: Vec<&ComboSkill> = skills.iter().filter(|s| !s.persistent && s.state.is_none() && s.damage_per_use > 0.0).collect();
    pay.sort_by(|a, b| {
        let r = |s: &ComboSkill| s.damage_per_use / s.action_time.max(MIN_ACTION_S);
        r(b).total_cmp(&r(a)).then(a.group.cmp(&b.group)).then(a.index.cmp(&b.index))
    });
    for s in pay {
        rules.push(AplRule { action: AplAction::Cast(s.name.clone()), cond: None, gain: BTreeMap::new(), spend: BTreeMap::new() });
    }
    rules
}

/// A rule bound to the inventory.
struct Compiled {
    action: CAction,
    cond: Option<Expr>,
    /// Numeric constants of the condition (threshold-crossing event times).
    consts: Vec<f64>,
    gain: BTreeMap<String, f64>,
    spend: BTreeMap<String, f64>,
}

enum CAction {
    Cast(usize),
    Swap(u8),
    Wait(f64),
}

/// Resolve skill names and parse conditions.
// @spec CAP-08#6.10
fn compile_apl(rules: &[AplRule], skills: &[ComboSkill]) -> Result<Vec<Compiled>, Diagnostic> {
    let mut out = Vec::new();
    for (i, r) in rules.iter().enumerate() {
        let bad = |m: String| Diagnostic::error("combo.apl_invalid", CAP08, format!("rule {}", i + 1), format!("APL rule {}: {m}", i + 1));
        let action = match &r.action {
            AplAction::Cast(name) => {
                let key = slug(name);
                let k = skills.iter().position(|s| s.slug == key || s.name.eq_ignore_ascii_case(name.trim())).ok_or_else(|| bad(format!("no enabled skill named \"{name}\"")))?;
                CAction::Cast(k)
            }
            AplAction::Swap(n) if *n == 1 || *n == 2 => CAction::Swap(*n),
            AplAction::Swap(n) => return Err(bad(format!("swap {n}: weapon set must be 1 or 2"))),
            AplAction::Wait(s) if *s > 0.0 && s.is_finite() => CAction::Wait(*s),
            AplAction::Wait(s) => return Err(bad(format!("wait {s}: seconds must be > 0"))),
        };
        let cond = match &r.cond {
            Some(c) if !c.trim().is_empty() => Some(parse_cond(c).map_err(bad)?),
            _ => None,
        };
        let mut consts = Vec::new();
        if let Some(e) = &cond {
            collect_consts(e, &mut consts);
        }
        out.push(Compiled { action, cond, consts, gain: r.gain.clone(), spend: r.spend.clone() });
    }
    Ok(out)
}

// @spec CAP-08#6.10
fn collect_consts(e: &Expr, out: &mut Vec<f64>) {
    match e {
        Expr::Num(v) => out.push(*v),
        Expr::Var(_) => {}
        Expr::Not(a) => collect_consts(a, out),
        Expr::And(a, b) | Expr::Or(a, b) | Expr::Cmp(a, _, b) => {
            collect_consts(a, out);
            collect_consts(b, out);
        }
    }
}

/// Piecewise-constant combat-state segment.
#[derive(Debug, Clone, Copy)]
struct Segment {
    t0: f64,
    t1: f64,
    mask: u64,
}

struct Timeline {
    segments: Vec<Segment>,
    /// `(t, damage)` of every payoff hit.
    hits: Vec<(f64, f64)>,
    continuous_damage: f64,
    casts: Vec<u32>,
    action: Vec<f64>,
    direct: Vec<f64>,
    events: Vec<ComboEvent>,
    warnings: Vec<String>,
}

/// Mutable walk state.
struct Walk<'a> {
    t: f64,
    ws: u8,
    /// Ready time of every stored use per skill.
    uses: Vec<Vec<f64>>,
    /// `(applies_at, expires_at)` per state (timed states indexed by state position).
    windows: Vec<(f64, f64)>,
    counters: BTreeMap<String, f64>,
    casts: Vec<u32>,
    skills: &'a [ComboSkill],
    states: &'a [ComboState],
}

impl Walk<'_> {
    // @spec CAP-08#6.10
    fn state_active(&self, i: usize, t: f64) -> bool {
        let (a, e) = self.windows[i];
        a <= t + EPS && t < e - EPS
    }
    // @spec CAP-08#6.10
    fn remaining(&self, i: usize) -> f64 {
        if self.states[i].persistent {
            return f64::INFINITY;
        }
        // Active or pending (cast, waiting out a curse delay): time until it lapses.
        (self.windows[i].1 - self.t).max(0.0)
    }
    // @spec CAP-08#6.10
    fn mask(&self, t: f64) -> u64 {
        let mut m = 0;
        for (i, s) in self.states.iter().enumerate() {
            if let Some(b) = s.bit {
                if self.state_active(i, t) {
                    m |= 1 << b;
                }
            }
        }
        m
    }
    // @spec CAP-08#6.10
    fn ready_uses(&self, k: usize) -> usize {
        self.uses[k].iter().filter(|r| **r <= self.t + EPS).count()
    }
    // @spec CAP-08#6.10
    fn cd_remaining(&self, k: usize) -> f64 {
        if self.ready_uses(k) > 0 {
            0.0
        } else {
            self.uses[k].iter().fold(f64::INFINITY, |a, r| a.min(*r)) - self.t
        }
    }
    /// Variable lookup (`None` = unknown name → 0).
    // @spec CAP-08#6.10
    fn var(&self, path: &[String], rule_skill: Option<usize>) -> f64 {
        let b = |v: bool| if v { 1.0 } else { 0.0 };
        let head = path[0].as_str();
        let field = path.get(1).map(String::as_str);
        match head {
            "time" | "t" => return self.t,
            "weapon_set" | "ws" => return f64::from(self.ws),
            "cooldown" | "cd" => {
                if let Some(k) = rule_skill {
                    return match field {
                        Some("charges") | Some("uses") => self.ready_uses(k) as f64,
                        _ => self.cd_remaining(k),
                    };
                }
                return 0.0;
            }
            _ => {}
        }
        if let Some(i) = self.states.iter().position(|s| s.id == head) {
            return match field {
                None | Some("active") | Some("up") => b(self.states[i].persistent || self.state_active(i, self.t)),
                Some("remaining") => self.remaining(i),
                Some("duration") => self.states[i].duration,
                Some("stacks") => b(self.states[i].persistent || self.state_active(i, self.t)),
                _ => 0.0,
            };
        }
        if let Some(k) = self.skills.iter().position(|s| s.slug == head) {
            let st = self.skills[k].state.as_ref().and_then(|id| self.states.iter().position(|s| &s.id == id));
            return match field {
                Some("cooldown") => self.cd_remaining(k),
                Some("charges") | Some("uses") => self.ready_uses(k) as f64,
                Some("casts") => f64::from(self.casts[k]),
                Some("remaining") => st.map_or(0.0, |i| self.remaining(i)),
                None | Some("active") => st.map_or(0.0, |i| b(self.states[i].persistent || self.state_active(i, self.t))),
                _ => 0.0,
            };
        }
        let counter = match head {
            "broken" => "broken_armour",
            "infusion" => "infusions",
            "seal" => "seals",
            other => other,
        };
        self.counters.get(counter).copied().unwrap_or(0.0)
    }
    // @spec CAP-08#6.10
    fn eval(&self, e: &Expr, rule_skill: Option<usize>) -> f64 {
        let b = |v: bool| if v { 1.0 } else { 0.0 };
        match e {
            Expr::Num(v) => *v,
            Expr::Var(p) => self.var(p, rule_skill),
            Expr::Not(a) => b(self.eval(a, rule_skill) == 0.0),
            Expr::And(x, y) => b(self.eval(x, rule_skill) != 0.0 && self.eval(y, rule_skill) != 0.0),
            Expr::Or(x, y) => b(self.eval(x, rule_skill) != 0.0 || self.eval(y, rule_skill) != 0.0),
            Expr::Cmp(x, op, y) => {
                let (l, r) = (self.eval(x, rule_skill), self.eval(y, rule_skill));
                b(match op {
                    CmpOp::Lt => l < r - EPS,
                    CmpOp::Le => l <= r + EPS,
                    CmpOp::Gt => l > r + EPS,
                    CmpOp::Ge => l >= r - EPS,
                    CmpOp::Eq => (l - r).abs() <= EPS,
                    CmpOp::Ne => (l - r).abs() > EPS,
                })
            }
        }
    }
}

/// Event-driven deterministic walk of the APL over the window.
// @spec CAP-08#6.10
fn run_timeline(opts: &ComboOptions, skills: &[ComboSkill], states: &[ComboState], rules: &[Compiled], raws: &[Raw], continuous_of: &dyn Fn(u64) -> f64, n: usize) -> Timeline {
    let w = opts.window;
    let start_ws = 1u8;
    let mut walk = Walk {
        t: 0.0,
        ws: start_ws,
        uses: skills.iter().map(|s| vec![0.0; s.uses.max(1) as usize]).collect(),
        windows: states.iter().map(|s| if s.persistent { (0.0, f64::INFINITY) } else if opts.prebuff { (0.0, s.duration) } else { (f64::INFINITY, f64::NEG_INFINITY) }).collect(),
        counters: BTreeMap::new(),
        casts: vec![0; skills.len()],
        skills,
        states,
    };
    let _ = n;
    let mut tl = Timeline { segments: Vec::new(), hits: Vec::new(), continuous_damage: 0.0, casts: Vec::new(), action: vec![0.0; skills.len()], direct: vec![0.0; skills.len()], events: Vec::new(), warnings: Vec::new() };
    let mut warned: BTreeSet<usize> = BTreeSet::new();
    let advance = |walk: &mut Walk<'_>, tl: &mut Timeline, to: f64| {
        let to = to.min(w);
        let mut t = walk.t;
        while t < to - EPS {
            // Next state boundary inside (t, to].
            let mut next = to;
            for &(a, e) in &walk.windows {
                for x in [a, e] {
                    if x > t + EPS && x < next {
                        next = x;
                    }
                }
            }
            let mask = walk.mask(t + (next - t) * 0.5);
            let d = continuous_of(mask) * (next - t);
            tl.continuous_damage += d;
            match tl.segments.last_mut() {
                Some(s) if s.mask == mask && (s.t1 - t).abs() < EPS => s.t1 = next,
                _ => tl.segments.push(Segment { t0: t, t1: next, mask }),
            }
            t = next;
        }
        walk.t = to.max(walk.t);
    };
    let mut steps = 0;
    while walk.t < w - EPS && steps < MAX_STEPS {
        steps += 1;
        let mut acted = false;
        for (ri, r) in rules.iter().enumerate() {
            let rule_skill = match r.action {
                CAction::Cast(k) => Some(k),
                _ => None,
            };
            if let Some(c) = &r.cond {
                if walk.eval(c, rule_skill) == 0.0 {
                    continue;
                }
            }
            if !r.spend.iter().all(|(c, v)| {
                let have = walk.counters.get(c).copied().unwrap_or(0.0);
                if *v < 0.0 {
                    have >= 1.0 - EPS
                } else {
                    have >= v - EPS
                }
            }) {
                continue;
            }
            match r.action {
                CAction::Wait(s) => {
                    push_event(tl_events(&mut tl), walk.t, "wait", None, s);
                    let to = walk.t + s;
                    advance(&mut walk, &mut tl, to);
                    acted = true;
                }
                CAction::Swap(set) => {
                    if walk.ws == set {
                        continue;
                    }
                    walk.ws = set;
                    push_event(tl_events(&mut tl), walk.t, "swap", Some(format!("weapon set {set}")), WEAPON_SWAP_S);
                    let to = walk.t + WEAPON_SWAP_S;
                    advance(&mut walk, &mut tl, to);
                    acted = WEAPON_SWAP_S > 0.0;
                    if !acted {
                        // A 0 s swap changes state; re-scan the rules at the same instant.
                        acted = true;
                    }
                }
                CAction::Cast(k) => {
                    let s = &skills[k];
                    if s.persistent {
                        if warned.insert(ri) {
                            tl.warnings.push(format!("rule {}: {} is persistent (always up) and is never cast", ri + 1, s.name));
                        }
                        continue;
                    }
                    if walk.ready_uses(k) == 0 {
                        continue;
                    }
                    if let Some(set) = s.weapon_set {
                        if walk.ws != set {
                            walk.ws = set;
                            push_event(tl_events(&mut tl), walk.t, "swap", Some(format!("weapon set {set}")), WEAPON_SWAP_S);
                            let to = walk.t + WEAPON_SWAP_S;
                            advance(&mut walk, &mut tl, to);
                        }
                    }
                    // Consume the earliest ready use; it recovers one cooldown after use.
                    if s.cooldown > 0.0 {
                        let slot = walk.uses[k].iter().enumerate().filter(|(_, r)| **r <= walk.t + EPS).min_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i).unwrap_or(0);
                        walk.uses[k][slot] = walk.t + s.cooldown;
                    }
                    let dur = s.action_time.max(MIN_ACTION_S);
                    push_event(tl_events(&mut tl), walk.t, "cast", Some(s.name.clone()), dur);
                    let end = walk.t + dur;
                    advance(&mut walk, &mut tl, end);
                    let in_window = end <= w + EPS;
                    tl.action[k] += dur.min(w - (end - dur)).max(0.0);
                    walk.casts[k] += 1;
                    if in_window && s.damage_per_use > 0.0 {
                        tl.direct[k] += s.damage_per_use;
                        tl.hits.push((end, s.damage_per_use));
                    }
                    if let Some(si) = s.state.as_ref().and_then(|id| states.iter().position(|x| &x.id == id)) {
                        if !states[si].persistent {
                            let st = &states[si];
                            let applies = end + st.delay;
                            let expires = applies + st.duration;
                            let (a, e) = walk.windows[si];
                            // Refreshing before (or within the threshold step of) expiry keeps it up continuously.
                            walk.windows[si] = if a <= applies && e >= applies - 10.0 * THRESHOLD_S { (a, e.max(expires)) } else { (applies, expires) };
                        }
                    }
                    let raw = &raws[k];
                    for (c, v) in raw.counters_gain.iter().chain(r.gain.iter()) {
                        *walk.counters.entry(c.clone()).or_insert(0.0) += v;
                    }
                    for (c, v) in raw.counters_spend.iter().chain(r.spend.iter()) {
                        let e = walk.counters.entry(c.clone()).or_insert(0.0);
                        *e = if *v < 0.0 { 0.0 } else { (*e - v).max(0.0) };
                    }
                    acted = true;
                }
            }
            if acted {
                break;
            }
        }
        if !acted {
            // Idle until the next thing that can change a rule's outcome.
            let mut next = w;
            let t = walk.t;
            let mut consider = |x: f64| {
                if x > t + EPS && x < next {
                    next = x;
                }
            };
            for u in &walk.uses {
                for r in u {
                    consider(*r);
                }
            }
            for (i, &(a, e)) in walk.windows.iter().enumerate() {
                if states[i].persistent {
                    continue;
                }
                consider(a);
                consider(e);
                for r in rules {
                    for c in &r.consts {
                        for x in [e - c, a - c] {
                            consider(x);
                            consider(x + THRESHOLD_S);
                        }
                    }
                }
            }
            for r in rules {
                for c in &r.consts {
                    consider(*c);
                    consider(*c + THRESHOLD_S);
                    for u in &walk.uses {
                        for x in u {
                            consider(x - c);
                            consider(x - c + THRESHOLD_S);
                        }
                    }
                }
            }
            push_event(tl_events(&mut tl), t, "idle", None, next - t);
            advance(&mut walk, &mut tl, next);
        }
    }
    if steps >= MAX_STEPS {
        tl.warnings.push(format!("timeline stopped after {MAX_STEPS} steps"));
    }
    tl.casts = walk.casts.clone();
    tl
}

// @spec CAP-08#6.10
fn tl_events(tl: &mut Timeline) -> &mut Vec<ComboEvent> {
    &mut tl.events
}

/// Append an event (rounded to µs; consecutive idles merge; capped at [`MAX_EVENTS`]).
// @spec CAP-08#6.10
fn push_event(ev: &mut Vec<ComboEvent>, t: f64, action: &str, skill: Option<String>, duration: f64) {
    let r = |v: f64| (v * 1e6).round() / 1e6;
    if action == "idle" {
        if let Some(last) = ev.last_mut() {
            if last.action == "idle" && (last.t + last.duration - t).abs() < 1e-6 {
                last.duration = r(last.duration + duration);
                return;
            }
        }
    }
    if ev.len() < MAX_EVENTS {
        ev.push(ComboEvent { t: r(t), action: action.into(), skill, duration: r(duration) });
    }
}

/// Best burst window: max over windows starting or ending at every segment boundary or hit.
// @spec CAP-08#6.10
fn best_window(tl: &Timeline, len: f64, continuous_of: &dyn Fn(u64) -> f64) -> (f64, f64) {
    let end = tl.segments.last().map_or(0.0, |s| s.t1);
    if len <= 0.0 || end <= 0.0 {
        return (0.0, 0.0);
    }
    let mut starts: BTreeSet<u64> = BTreeSet::new();
    let key = |t: f64| (t.clamp(0.0, (end - len).max(0.0)) * 1e6).round() as u64;
    for s in &tl.segments {
        starts.insert(key(s.t0));
        starts.insert(key(s.t1 - len));
    }
    for (t, _) in &tl.hits {
        starts.insert(key(*t));
        starts.insert(key(*t - len));
    }
    let damage = |a: f64| -> f64 {
        let b = a + len;
        let cont: f64 = tl.segments.iter().map(|s| (s.t1.min(b) - s.t0.max(a)).max(0.0) * continuous_of(s.mask)).sum();
        let hits: f64 = tl.hits.iter().filter(|(t, _)| *t >= a - EPS && *t <= b + EPS).map(|(_, d)| d).sum();
        cont + hits
    };
    let mut best = (f64::NEG_INFINITY, 0.0);
    for k in starts {
        let a = k as f64 / 1e6;
        let d = damage(a) / len;
        if d > best.0 + 1e-9 {
            best = (d, a);
        }
    }
    if best.0.is_finite() {
        best
    } else {
        (0.0, 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#6.10
    #[test]
    fn cadence_formulas_match_the_audit() {
        assert_eq!(sustained_rate(2.0, 4.0, 1.0), 0.25);
        assert_eq!(sustained_rate(0.875, 4.615, 2.0), 0.875f64.min(2.0 / 4.615));
        assert_eq!(sustained_rate(1.5, 0.0, 1.0), 1.5);
        // 5 bolts at 5/s, 1 s reload: 5 / (1 + 1) = 2.5/s; ammo switch adds 0.3 s.
        assert!((crossbow_rate(5.0, 5.0, 1.0, false) - 2.5).abs() < 1e-12);
        assert!((crossbow_rate(5.0, 5.0, 1.0, true) - 5.0 / 2.3).abs() < 1e-12);
        assert_eq!(crossbow_rate(0.0, 5.0, 1.0, false), 0.0);
        // D(s) = 100 s^1.5, 0.2 s/stage, 0.3 s recovery, no cooldown.
        let d: Vec<f64> = (1..=10).map(|s| 100.0 * (s as f64).powf(1.5)).collect();
        let (s, v) = optimal_channel_stage(&d, 0.2, 0.3, 0.0);
        let brute = (1..=10).map(|s| (s, d[s - 1] / (s as f64 * 0.2 + 0.3))).fold((0, 0.0), |a: (usize, f64), b| if b.1 > a.1 { b } else { a });
        assert_eq!((s, v), brute);
        // A long cooldown makes the max stage best.
        assert_eq!(optimal_channel_stage(&d, 0.2, 0.3, 10.0).0, 10);
        assert_eq!(unleash_time(3.0, 0.5, 0.4), 1.2000000000000002);
        assert_eq!(unleash_time(1.0, 0.5, 0.4), 0.5);
        // 3 stacks at 2 stacks/s, 0.5 s spender: 2 / (3 + 1) = 0.5/s; a 4 s cooldown caps at 0.25.
        assert_eq!(combo_spender_rate(0.0, 2.0, 3.0, 0.5), 0.5);
        assert_eq!(combo_spender_rate(4.0, 2.0, 3.0, 0.5), 0.25);
    }

    // @spec CAP-08#6.10
    #[test]
    fn apl_dsl_parses_and_round_trips() {
        let text = "# opener\ncast \"Frost Bomb\" if exposure.remaining < 1.0\ncast \"Armour Breaker\" gain broken_armour 1\ncast Consume spend broken_armour all if broken_armour >= 1 and not (weapon_set == 2)\nswap 2 if time > 3 || cooldown.charges >= 1\nwait 0.25\n";
        let rules = parse_apl(text).unwrap();
        assert_eq!(rules.len(), 5);
        assert_eq!(rules[0].action, AplAction::Cast("Frost Bomb".into()));
        assert_eq!(rules[0].cond.as_deref(), Some("exposure.remaining < 1.0"));
        assert_eq!(rules[1].gain.get("broken_armour"), Some(&1.0));
        assert_eq!(rules[2].spend.get("broken_armour"), Some(&-1.0));
        assert_eq!(rules[3].action, AplAction::Swap(2));
        assert_eq!(rules[4].action, AplAction::Wait(0.25));
        let again = parse_apl(&apl_to_text(&rules)).unwrap();
        assert_eq!(again, rules);
        // Structured JSON form is the same rule list.
        let json = serde_json::to_string(&rules).unwrap();
        let back: Vec<AplRule> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, rules);
        let j: Vec<AplRule> = serde_json::from_str(r#"[{"cast":"Frost Bomb","if":"exposure.remaining < 1"},{"wait":0.5},{"swap":2}]"#).unwrap();
        assert_eq!(j[0].action, AplAction::Cast("Frost Bomb".into()));
        assert_eq!(j[2].action, AplAction::Swap(2));
        for bad in ["fire \"x\"", "cast", "swap 3", "wait 0", "cast \"x\" if (a < 1", "cast \"x\" gain combo", "cast \"x\" if a <"] {
            let e = parse_apl(bad).unwrap_err();
            assert_eq!(e.code, "combo.apl_parse", "{bad}");
        }
        assert_eq!(slug("Brutus' Brain"), "brutus_brain");
        assert_eq!(slug("Spectre: Gargantuan Wasp"), "spectre_gargantuan_wasp");
    }

    // @spec CAP-08#6.10
    #[test]
    fn timeline_refreshes_states_and_weighs_attribution() {
        // One producer (4 s state, 1 s cast, 3 s cooldown) and a constant 100 / 300 DPS actor.
        let skills = vec![ComboSkill { group: 1, index: 1, name: "Bomb".into(), slug: "bomb".into(), action_time: 1.0, cooldown: 3.0, uses: 1, state: Some("exposure".into()), ..Default::default() }];
        let states = vec![ComboState { id: "exposure".into(), kind: "exposure".into(), group: 1, index: 1, producer: "Bomb".into(), duration: 4.0, bit: Some(0), enabled_dps_static: 200.0, ..Default::default() }];
        let raws: Vec<Raw> = skills.iter().map(|s| Raw { skill: s.clone(), main_of_group: true, cat_cast_time: 1.0, cat_uses: 1.0, state_kind: Some("exposure".into()), detonation: 0.0, secondary_duration: 0.0, base_duration: 4.0, curse_delay: 0.0, counters_gain: BTreeMap::new(), counters_spend: BTreeMap::new() }).collect();
        let cont = |m: u64| if m & 1 != 0 { 300.0 } else { 100.0 };
        let opts = ComboOptions { window: 10.0, ..Default::default() };
        let rules = compile_apl(&default_apl(&skills, &states), &skills).unwrap();
        let tl = run_timeline(&opts, &skills, &states, &rules, &raws, &cont, 1);
        // Cast at 0 (state 1..5), recast at 4 (when remaining < 1; cd ready at 3): up 1..10.
        let up: f64 = tl.segments.iter().filter(|s| s.mask & 1 != 0).map(|s| s.t1 - s.t0).sum();
        assert!((up - 9.0).abs() < 1e-9, "uptime {up}");
        assert!((tl.continuous_damage - (100.0 + 9.0 * 300.0)).abs() < 1e-6);
        assert_eq!(tl.casts[0], 3);
        // Determinism: a second walk is bit-identical.
        let tl2 = run_timeline(&opts, &skills, &states, &rules, &raws, &cont, 1);
        assert_eq!(tl.continuous_damage.to_bits(), tl2.continuous_damage.to_bits());
        let (b, _) = best_window(&tl, 3.0, &cont);
        assert!((b - 300.0).abs() < 1e-9);
        // An APL that never casts leaves the state down.
        let idle = compile_apl(&[AplRule { action: AplAction::Wait(1.0), cond: None, gain: BTreeMap::new(), spend: BTreeMap::new() }], &skills).unwrap();
        let tl3 = run_timeline(&opts, &skills, &states, &idle, &raws, &cont, 1);
        assert!((tl3.continuous_damage - 1000.0).abs() < 1e-6);
        // Counters gate spenders.
        let spend = parse_apl("cast \"Bomb\" spend combo 1\nwait 1").unwrap();
        let c = compile_apl(&spend, &skills).unwrap();
        let tl4 = run_timeline(&opts, &skills, &states, &c, &raws, &cont, 1);
        assert_eq!(tl4.casts[0], 0);
        assert!(compile_apl(&parse_apl("cast \"Nope\"").unwrap(), &skills).is_err());
    }
}
