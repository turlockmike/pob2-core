//! CAP-09 stat selectors, PoB `offence/defence` composite calculation, 5-Dimension [`Scorecard`]
//! and [`RedFlag`] constraint gates.

use pob2_data::{Diagnostic, Severity};

use crate::fulldps::{FullDpsResult, BEST_AILMENTS};
use crate::phase2::Phase2Evaluation;
use crate::CAP09;

// ---- Stat selectors ---------------------------------------------------------------------------

/// Suffix of Infernal Legion Full DPS rows.
pub const IL_SUFFIX: &str = "(Infernal Legion)";

/// CAP-09 §13.1 default what-if stats (oracle `DEFAULT_STATS`).
pub const DEFAULT_STATS: [&str; 10] = ["CombinedDPS", "Minion.CombinedDPS", "FullDPS", "IL", "TotalEHP", "Life", "EnergyShield", "Spirit", "Mana", "AllDPS"];

/// Player output keys always accepted as selectors (oracle `core.PLAYER_STATS`).
const PLAYER_STATS: [&str; 38] = [
    "TotalEHP", "Life", "LifeUnreserved", "Mana", "ManaUnreserved", "EnergyShield", "Armour", "Evasion", "Spirit", "PhysicalDamageReduction", "PhysicalMaximumHitTaken", "FireMaximumHitTaken", "ColdMaximumHitTaken",
    "LightningMaximumHitTaken", "ChaosMaximumHitTaken", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "BlockChance", "SpellBlockChance", "LifeRegenRecovery", "EnergyShieldRegenRecovery", "ManaRegenRecovery",
    "EffectiveMovementSpeedMod", "AverageHit", "Speed", "CritChance", "CritMultiplier", "HitChance", "TotalDPS", "TotalDotDPS", "CombinedDPS", "FullDPS", "FullDotDPS", "Str", "Dex", "Int",
];

/// Minion output keys always accepted after `Minion.` (oracle `core.MINION_STATS`).
const MINION_STATS: [&str; 17] = ["Life", "EnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "Speed", "AverageHit", "TotalDPS", "TotalDotDPS", "CombinedDPS", "CritChance", "CritMultiplier", "HitChance", "LifeRegenRecovery"];

/// Player keys only `calcs.buildDefenceEstimations` (EHP) writes or rewrites.
const EHP_KEYS: [&str; 6] = ["TotalEHP", "SecondMinimalMaximumHitTaken", "NetLifeRegen", "NetManaRegen", "NetEnergyShieldRegen", "TotalNetRegen"];

/// A CAP-09 §4 stat selector.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum StatSelector {
    /// A CAP-08 player output key (`CombinedDPS`, `FullDPS`, `TotalEHP`, …).
    Key(String),
    /// `Minion.<key>`.
    Minion(String),
    /// Σ `dps` of the Full DPS "Best <Ailment> DPS" rows whose source ends in `(Infernal Legion)`.
    Il,
    /// Player `CombinedDPS` + `Minion.CombinedDPS` (finite-or-0; present if either is).
    AllDps,
    /// The composite `offence/defence` pair (`CalcsTab:CalculateCombinedOffDefStat`).
    OffenceDefence,
}

/// The outputs a selector reads: main evaluation and / or Full DPS.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatSource<'a> {
    pub eval: Option<&'a Phase2Evaluation>,
    pub fulldps: Option<&'a FullDpsResult>,
    /// PoB `usedFullDPS`: `FullDPS` / `FullDotDPS` are outputs only when the base Full DPS had
    /// skills (Calcs.lua:100).
    pub used_full_dps: bool,
}

/// Finite value or `None`.
// @spec CAP-09#4
fn finite(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite())
}

impl StatSelector {
    /// Parse a selector (`IL`, `AllDPS`, `offence/defence`, `Minion.<key>`, else a key).
    // @spec CAP-09#4
    pub fn parse(s: &str) -> StatSelector {
        match s {
            "IL" => StatSelector::Il,
            "AllDPS" => StatSelector::AllDps,
            "offence/defence" => StatSelector::OffenceDefence,
            _ => match s.strip_prefix("Minion.") {
                Some(k) => StatSelector::Minion(k.to_string()),
                None => StatSelector::Key(s.to_string()),
            },
        }
    }

    /// The selector's wire name.
    // @spec CAP-09#4
    pub fn name(&self) -> String {
        match self {
            StatSelector::Key(k) => k.clone(),
            StatSelector::Minion(k) => format!("Minion.{k}"),
            StatSelector::Il => "IL".into(),
            StatSelector::AllDps => "AllDPS".into(),
            StatSelector::OffenceDefence => "offence/defence".into(),
        }
    }

    /// `true` when the selector needs the EHP stage (`buildDefenceEstimations`).
    // @spec CAP-09#5
    pub fn needs_ehp(&self) -> bool {
        match self {
            StatSelector::Key(k) => EHP_KEYS.contains(&k.as_str()) || k.ends_with("MaximumHitTaken") || k.contains("EHP"),
            _ => false,
        }
    }

    /// `true` when the selector reads the Full DPS result.
    // @spec CAP-09#5, CAP-08#6.6
    pub fn needs_fulldps(&self) -> bool {
        matches!(self, StatSelector::Il) || matches!(self, StatSelector::Key(k) if k == "FullDPS" || k == "FullDotDPS")
    }

    /// `true` when the selector reads the main evaluation.
    // @spec CAP-09#5
    pub fn needs_main(&self) -> bool {
        !self.needs_fulldps()
    }

    /// `true` when the selector is in the always-known set (oracle `known_set`).
    // @spec CAP-09#4, CAP-09#11
    pub fn is_known(&self) -> bool {
        match self {
            StatSelector::Key(k) => PLAYER_STATS.contains(&k.as_str()) || DEFAULT_STATS.contains(&k.as_str()),
            StatSelector::Minion(k) => MINION_STATS.contains(&k.as_str()),
            _ => true,
        }
    }

    /// Value of the selector in `src`: `Ok(None)` when absent (or not finite), `Err` with
    /// `sweep.unknown_stat` for a key that is neither known nor present, and
    /// `sweep.stat_needs_fulldps` for a Full DPS selector without a Full DPS result. The
    /// composite `offence/defence` has no single value (`Ok(None)`; see [`offence_defence`]).
    // @spec CAP-09#4, CAP-09#11, CAP-07#6.5
    pub fn read_stat(&self, src: &StatSource<'_>) -> Result<Option<f64>, Diagnostic> {
        let needs = || Diagnostic::error("sweep.stat_needs_fulldps", CAP09, self.name(), format!("{} needs fulldps = true", self.name()));
        let unknown = || Diagnostic::error("sweep.unknown_stat", CAP09, self.name(), format!("unknown stat selector {}", self.name()));
        let main = |k: &str| src.eval.and_then(|e| finite(e.output(k)));
        let minion = |k: &str| src.eval.and_then(|e| e.minion.as_ref()).and_then(|m| finite(m.output.get(k)));
        match self {
            StatSelector::Il => {
                // PoB's actor rows carry no `source`; only the "Best <Ailment> DPS" rows do
                // (`source = sources.<ailment>`), in BEST_AILMENTS order (Calcs.lua calcFullDPS).
                let f = src.fulldps.ok_or_else(needs)?;
                let rows: Vec<f64> = BEST_AILMENTS.iter().filter_map(|k| f.best_ailments.get(*k)).filter(|b| b.dps > 0.0 && b.source.ends_with(IL_SUFFIX)).map(|b| b.dps).collect();
                Ok((!rows.is_empty()).then(|| rows.iter().sum()))
            }
            StatSelector::AllDps => {
                let (p, m) = (main("CombinedDPS"), minion("CombinedDPS"));
                Ok((p.is_some() || m.is_some()).then(|| p.unwrap_or(0.0) + m.unwrap_or(0.0)))
            }
            StatSelector::OffenceDefence => Ok(None),
            StatSelector::Key(k) if k == "FullDPS" || k == "FullDotDPS" => {
                let f = src.fulldps.ok_or_else(needs)?;
                Ok(src.used_full_dps.then_some(if k == "FullDPS" { f.full_dps } else { f.full_dot_dps }).filter(|v| v.is_finite()))
            }
            StatSelector::Key(k) => {
                let v = main(k);
                if v.is_none() && !self.is_known() {
                    return Err(unknown());
                }
                Ok(v)
            }
            StatSelector::Minion(k) => {
                let v = minion(k);
                if v.is_none() && !self.is_known() {
                    return Err(unknown());
                }
                Ok(v)
            }
        }
    }
}

/// `CalcsTab:CalculateCombinedOffDefStat(original = after, modified = before)` →
/// `(offence, defence)` (CalcsTab.lua:717).
// @spec CAP-09#7.3
pub fn offence_defence(before: &Phase2Evaluation, after: &Phase2Evaluation) -> (f64, f64) {
    let n = |e: &Phase2Evaluation, k: &str| e.output(k).unwrap_or(0.0);
    let es = |e: &Phase2Evaluation| e.output("EnergyShieldRecoveryCap").unwrap_or_else(|| n(e, "EnergyShield"));
    let (o, m) = (after, before);
    let defence = (n(o, "LifeUnreserved") - n(m, "LifeUnreserved")) / f64::max(3000.0, n(m, "Life"))
        + (n(o, "Armour") - n(m, "Armour")) / f64::max(10000.0, n(m, "Armour"))
        + (es(o) - es(m)) / f64::max(3000.0, es(m))
        + (n(o, "Evasion") - n(m, "Evasion")) / f64::max(10000.0, n(m, "Evasion"))
        + (n(o, "LifeRegenRecovery") - n(m, "LifeRegenRecovery")) / 500.0
        + (n(o, "EnergyShieldRegenRecovery") - n(m, "EnergyShieldRegenRecovery")) / 1000.0;
    let dps = |e: &Phase2Evaluation| n(e, "CombinedDPS") + e.minion.as_ref().map_or(0.0, |x| x.output.get("CombinedDPS").unwrap_or(0.0));
    let md = dps(m);
    ((dps(o) - md) / md, defence)
}

// ---- Scorecard & Red Flags --------------------------------------------------------------------

/// The five scorecard dimensions in engine order (`pob2_sdk::SCORECARD_DIMENSIONS`).
pub const SCORECARD_DIMENSIONS: [&str; 5] = ["damage", "ehp", "sustain", "resources", "speed"];

/// Red-Flag codes (`pob2_sdk::RED_FLAG_CODES`).
pub const RED_FLAG_CODES: [&str; 3] = ["resist_uncapped", "attribute_unmet", "spirit_over_reserved"];

/// `(dimension, label, metric stats)` of the scorecard (TS mock `M3_SCORECARD`).
const SCORECARD: [(&str, &str, &[&str]); 5] = [
    ("damage", "Damage", &["CombinedDPS", "FullDPS", "Minion.CombinedDPS"]),
    ("ehp", "EHP & weakest max hit", &["TotalEHP", "PhysicalMaximumHitTaken", "FireMaximumHitTaken", "ColdMaximumHitTaken", "LightningMaximumHitTaken", "ChaosMaximumHitTaken"]),
    ("sustain", "Net Sustain", &["NetLifeRegen", "NetEnergyShieldRegen", "NetManaRegen", "EnergyShieldRecharge"]),
    ("resources", "Spirit / Mana", &["SpiritUnreserved", "ManaUnreserved"]),
    ("speed", "Speed / Feel", &["Speed", "EffectiveMovementSpeedMod"]),
];

/// Sustain metrics written only by the EHP stage (`ehp.rs`, `buildDefenceEstimations`) and the
/// always-written recovery output each falls back to when the EHP stage did not run.
const SUSTAIN_FALLBACK: [(&str, &str); 3] = [("NetLifeRegen", "LifeRegenRecovery"), ("NetEnergyShieldRegen", "EnergyShieldRegenRecovery"), ("NetManaRegen", "ManaRegenRecovery")];

/// Sustain metric shown only when positive on either side.
const SUSTAIN_IF_POSITIVE: &str = "EnergyShieldRecharge";

/// Max-hit metrics the `ehp` dimension marks the weakest of.
const MAX_HITS: [&str; 5] = ["PhysicalMaximumHitTaken", "FireMaximumHitTaken", "ColdMaximumHitTaken", "LightningMaximumHitTaken", "ChaosMaximumHitTaken"];

/// One metric of a scorecard dimension (`pob2_sdk::ScorecardMetric`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScorecardMetric {
    pub stat: String,
    pub label: Option<String>,
    pub before: Option<f64>,
    pub after: Option<f64>,
    pub delta: Option<f64>,
    pub pct: Option<f64>,
    /// `Some(true)` on the lowest max-hit metric (after) of the `ehp` dimension.
    pub weakest: Option<bool>,
}

/// One scorecard dimension (`pob2_sdk::ScorecardEntry`); `verdict` is `better` / `worse` /
/// `same` / `mixed` over the metric deltas.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScorecardEntry {
    pub dimension: String,
    pub label: String,
    pub metrics: Vec<ScorecardMetric>,
    pub verdict: Option<String>,
}

/// 5-Dimension Scorecard (`pob2_sdk::Scorecard`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scorecard {
    pub dimensions: Vec<ScorecardEntry>,
}

/// One broken constraint (`pob2_sdk::RedFlag`; `value` / `limit` use the SDK's
/// `Option<Option<f64>>` so absent and `null` stay apart).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RedFlag {
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub subject: Option<String>,
    pub stat: Option<String>,
    pub value: Option<Option<f64>>,
    pub limit: Option<Option<f64>>,
}

/// Scorecard metric value: absent / non-finite → `None`.
// @spec CAP-09#5
fn metric_value(stat: &str, src: &StatSource<'_>) -> Option<f64> {
    let sel = StatSelector::parse(stat);
    if sel.needs_fulldps() && src.fulldps.is_none() {
        return None;
    }
    sel.read_stat(src).ok().flatten()
}

/// The key a scorecard metric reads: an EHP-only `Net*Regen` stat falls back to its recovery
/// output unless both sides carry it (so `sustain` is populated with EHP on or off, and before /
/// after always read the same key); `EnergyShieldRecharge` is dropped unless > 0 on a side.
// @spec CAP-09#5
fn sustain_stat<'s>(stat: &'s str, before: &StatSource<'_>, after: &StatSource<'_>) -> Option<&'s str> {
    if stat == SUSTAIN_IF_POSITIVE {
        return [before, after].iter().any(|src| metric_value(stat, src).is_some_and(|v| v > 0.0)).then_some(stat);
    }
    match SUSTAIN_FALLBACK.iter().find(|(net, _)| *net == stat) {
        Some((net, fallback)) if metric_value(net, before).is_none() || metric_value(net, after).is_none() => Some(fallback),
        _ => Some(stat),
    }
}

/// The 5-Dimension Scorecard of `before` → `after`.
// @spec CAP-09#5
pub fn scorecard(before: &StatSource<'_>, after: &StatSource<'_>) -> Scorecard {
    let dimensions = SCORECARD
        .iter()
        .map(|(dimension, label, stats)| {
            let mut metrics: Vec<ScorecardMetric> = stats
                .iter()
                .filter_map(|s| {
                    let s = sustain_stat(s, before, after)?;
                    let (b, a) = (metric_value(s, before), metric_value(s, after));
                    let delta = b.zip(a).map(|(b, a)| a - b);
                    let pct = b.zip(a).filter(|(b, _)| *b != 0.0).map(|(b, a)| (a - b) / b.abs() * 100.0);
                    Some(ScorecardMetric { stat: s.to_string(), label: None, before: b, after: a, delta, pct, weakest: None })
                })
                .collect();
            if *dimension == "ehp" {
                let low = metrics.iter().enumerate().filter(|(_, m)| MAX_HITS.contains(&m.stat.as_str())).filter_map(|(i, m)| m.after.map(|a| (i, a))).fold(None, |acc: Option<(usize, f64)>, (i, a)| match acc {
                    Some((_, x)) if x <= a => acc,
                    _ => Some((i, a)),
                });
                if let Some((i, _)) = low {
                    metrics[i].weakest = Some(true);
                }
            }
            let up = metrics.iter().any(|m| m.delta.is_some_and(|d| d > 0.0));
            let down = metrics.iter().any(|m| m.delta.is_some_and(|d| d < 0.0));
            let verdict = match (up, down) {
                (true, true) => "mixed",
                (true, false) => "better",
                (false, true) => "worse",
                (false, false) => "same",
            };
            ScorecardEntry { dimension: dimension.to_string(), label: label.to_string(), metrics, verdict: Some(verdict.to_string()) }
        })
        .collect();
    Scorecard { dimensions }
}

/// Red Flags of an evaluation: elemental resistance below its maximum, attribute below the
/// equipped gear's / gems' requirement, Spirit over-reserved.
// @spec CAP-09#5
pub fn red_flags(after: &Phase2Evaluation) -> Vec<RedFlag> {
    let mut out = Vec::new();
    let flag = |code: &str, severity: Severity, subject: &str, stat: &str, value: f64, limit: f64, message: String| RedFlag {
        code: code.into(),
        severity,
        message,
        subject: Some(subject.into()),
        stat: Some(stat.into()),
        value: Some(Some(value)),
        limit: Some(Some(limit)),
    };
    for r in ["FireResist", "ColdResist", "LightningResist"] {
        if let Some(v) = finite(after.output(r)) {
            // The engine writes no `<E>ResistMax` output; the cap is `<E>Resist + Missing<E>Resist`
            // (CalcDefence: `Missing<E>Resist = max - final`).
            let limit = finite(after.output(&format!("{r}Max"))).or_else(|| finite(after.output(&format!("Missing{r}"))).map(|m| v + m)).unwrap_or(75.0);
            if v < limit {
                out.push(flag("resist_uncapped", Severity::Warning, r, r, v, limit, format!("{r} {v}% is below the {limit}% cap")));
            }
        }
    }
    for a in ["Str", "Dex", "Int"] {
        let need = finite(after.output(&format!("Req{a}"))).unwrap_or(0.0);
        if let Some(v) = finite(after.output(a)) {
            if v < need {
                out.push(flag("attribute_unmet", Severity::Error, a, a, v, need, format!("{a} {v} is below the {need} required by equipped gear")));
            }
        }
    }
    if let Some(sp) = finite(after.output("SpiritUnreserved")) {
        if sp < 0.0 {
            out.push(flag("spirit_over_reserved", Severity::Error, "Spirit", "SpiritUnreserved", sp, 0.0, format!("Spirit over-reserved by {}", -sp)));
        }
    }
    out
}
