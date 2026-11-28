//! Phase 2 wire types (CAP-11 §6.4 offence summary, §7.2 `set_main` / `evaluate` /
//! `config_schema` / `config_get`). Field names match `sdk/ts/src/index.d.ts` (`PlayerSummary`,
//! `EvaluateParams`, `SetMainResult`, `ConfigOption`, `ConfigSchemaResult`, `ConfigValue`,
//! `ConfigGetResult`) and the M2 mock server (`sdk/ts/test/mock-server.js` `M2_HANDLERS`).

use std::collections::BTreeMap;

use crate::phase1::SummaryParams;
use crate::protocol::ErrorObject;
use crate::results::{schema_tag, Identity};
use pob2_data::Diagnostic;
use pob2_model::BuildDoc;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Offence and ailment `player` keys of a Phase 2 summary (CAP-11 §6.4 offence keys plus the
/// main skill's ailment outputs, as `PlayerSummary` in the TS SDK). Keys the engine does not
/// produce for the main skill are omitted, exactly as PoB leaves them unset.
pub const SUMMARY_OFFENCE_KEYS: [&str; 18] = [
    "AverageHit",
    "AverageDamage",
    "Speed",
    "CritChance",
    "CritMultiplier",
    "HitChance",
    "TotalDPS",
    "TotalDotDPS",
    "CombinedDPS",
    "IgniteDPS",
    "BleedDPS",
    "PoisonDPS",
    "IgniteChance",
    "BleedChance",
    "PoisonChance",
    "ChillEffect",
    "ShockEffect",
    "FreezeChance",
];

/// CAP-10 §6.7 named context presets (`ConfigOverrides::preset`), as advertised by `config_schema`.
pub const CONTEXT_PRESETS: [&str; 4] = ["mapping", "boss", "pinnacle", "uber"];

/// Typed view of the offence / ailment members of `summary.player` (the wire keeps one ordered
/// map; [`SummaryPlayer::from_map`] reads it). Every other key lands in `other`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "PascalCase")]
pub struct SummaryPlayer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_hit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_damage: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crit_chance: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crit_multiplier: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_chance: Option<f64>,
    #[serde(rename = "TotalDPS", default, skip_serializing_if = "Option::is_none")]
    pub total_dps: Option<f64>,
    #[serde(rename = "TotalDotDPS", default, skip_serializing_if = "Option::is_none")]
    pub total_dot_dps: Option<f64>,
    #[serde(rename = "CombinedDPS", default, skip_serializing_if = "Option::is_none")]
    pub combined_dps: Option<f64>,
    #[serde(rename = "IgniteDPS", default, skip_serializing_if = "Option::is_none")]
    pub ignite_dps: Option<f64>,
    #[serde(rename = "BleedDPS", default, skip_serializing_if = "Option::is_none")]
    pub bleed_dps: Option<f64>,
    #[serde(rename = "PoisonDPS", default, skip_serializing_if = "Option::is_none")]
    pub poison_dps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignite_chance: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bleed_chance: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poison_chance: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chill_effect: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shock_effect: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_chance: Option<f64>,
    /// Every non-offence key (pools, defences, attributes, …); `null` = non-finite.
    #[serde(flatten)]
    pub other: BTreeMap<String, Option<f64>>,
}

impl SummaryPlayer {
    /// Typed view of a `summary.player` map.
    // @spec CAP-11#6.4
    pub fn from_map(player: &BTreeMap<String, Option<f64>>) -> SummaryPlayer {
        serde_json::to_value(player).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
    }
}

/// A socket-group reference: 1-based index, or a gem / label substring (v0 `set_main`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum GroupRef {
    Index(u64),
    Text(String),
}

impl GroupRef {
    /// A JSON group selector (`5`, `"5"`, `"Frost Bomb"`); `bad_args` for anything else.
    // @spec CAP-11#6.2, CAP-11#7.2, CAP-11#9
    pub fn from_value(v: &Value) -> Result<GroupRef, ErrorObject> {
        match v {
            Value::Number(n) => n.as_u64().map(GroupRef::Index).ok_or_else(|| ErrorObject::bad_args(format!("group must be a 1-based index or a gem/label substring, got {n}"))),
            Value::String(s) if !s.trim().is_empty() => Ok(GroupRef::Text(s.trim().to_owned())),
            other => Err(ErrorObject::bad_args(format!("group must be a 1-based index or a gem/label substring, got {other}"))),
        }
    }

    /// Resolve against the active skill set of `doc`: an index (number or all-digit string) must
    /// name an existing group; text matches the first group whose label or any gem name contains
    /// it, case-insensitively. `not_found` otherwise.
    // @spec CAP-11#6.2, CAP-11#7.2, CAP-11#9
    pub fn resolve(&self, doc: &BuildDoc) -> Result<u32, ErrorObject> {
        let groups = doc.groups();
        let index = match self {
            GroupRef::Index(i) => Some(*i),
            GroupRef::Text(s) if s.chars().all(|c| c.is_ascii_digit()) => s.parse().ok(),
            GroupRef::Text(_) => None,
        };
        let missing = |what: String| ErrorObject::not_found(format!("no socket group {what}")).with_data(json!({ "group": what, "groups": groups.len() }));
        if let Some(i) = index {
            return (1..=groups.len() as u64).contains(&i).then_some(i as u32).ok_or_else(|| missing(i.to_string()));
        }
        let q = match self {
            GroupRef::Text(s) => s.to_lowercase(),
            GroupRef::Index(i) => return Err(missing(i.to_string())),
        };
        groups
            .iter()
            .position(|g| g.label.to_lowercase().contains(&q) || g.gems.iter().any(|x| x.name_spec.to_lowercase().contains(&q)))
            .map(|i| i as u32 + 1)
            .ok_or_else(|| missing(format!("{q:?}")))
    }
}

/// `set_main`: the main socket group of `build` (default: the most recent build).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetMainParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    pub group: GroupRef,
}

/// `set_main` result: v0 `{mainSocketGroup}` plus the new Snapshot identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetMainResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    #[serde(rename = "mainSocketGroup")]
    pub main_socket_group: u32,
    #[serde(rename = "mainSkill", default, skip_serializing_if = "Option::is_none")]
    pub main_skill: Option<String>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `evaluate`: summary params plus per-query `overrides` (var → value, `null` resets to the
/// schema default). Never mutates the build (CAP-10 §6.7).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EvaluateParams {
    #[serde(flatten)]
    pub summary: SummaryParams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<BTreeMap<String, Value>>,
}

impl EvaluateParams {
    /// The equivalent `summary` params: `overrides` layered over `config` (overrides win).
    // @spec CAP-11#7.2, CAP-10#6.7
    pub fn summary_params(&self) -> SummaryParams {
        let mut p = self.summary.clone();
        if let Some(ov) = &self.overrides {
            let mut c = p.config.take().unwrap_or_default();
            c.extend(ov.iter().map(|(k, v)| (k.clone(), v.clone())));
            p.config = Some(c);
        }
        p
    }
}

/// `config_schema`: optional filters (case-insensitive `section` equality, `keyword` substring
/// of var / label / section).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigSchemaParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
}

impl ConfigSchemaParams {
    /// True when an option with these facts passes the filters.
    // @spec CAP-11#6.2, CAP-10#5
    pub fn matches(&self, var: &str, label: Option<&str>, section: Option<&str>) -> bool {
        let sec_ok = self.section.as_deref().is_none_or(|s| section.is_some_and(|x| x.eq_ignore_ascii_case(s)));
        let kw_ok = self.keyword.as_deref().is_none_or(|k| {
            let k = k.to_lowercase();
            [Some(var), label, section].into_iter().flatten().any(|t| t.to_lowercase().contains(&k))
        });
        sec_ok && kw_ok
    }
}

/// One `list` choice of a config option.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigListItem {
    pub val: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// One visibility gate of a config option (`ifSkill`, `ifCond`, …; CAP-10 §4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigGate {
    pub kind: String,
    pub operand: Value,
}

/// One CAP-10 `ConfigOption` as listed by `config_schema`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigOptionInfo {
    pub var: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// `check`, `count`, `countAllowZero`, `integer`, `float`, `list`, `text` (open set).
    #[serde(rename = "type")]
    pub option_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Schema default; `null` when the option has none.
    #[serde(default)]
    pub default: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<Vec<ConfigListItem>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gates: Vec<ConfigGate>,
    /// Generated from the quest-reward table (CAP-10 §6.6).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub generated: bool,
}

/// `config_schema` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigSchemaResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    pub options: Vec<ConfigOptionInfo>,
    #[serde(default)]
    pub presets: Vec<String>,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// `config_get`: the build plus optional per-query `preset` / `config` (the values shown are
/// the effective ones of that query; nothing is written back).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigGetParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<BTreeMap<String, Value>>,
}

impl ConfigGetParams {
    /// The same per-query context as `summary` params.
    // @spec CAP-11#7.2, CAP-10#6.7
    pub fn summary_params(&self) -> SummaryParams {
        SummaryParams { build: self.build.clone(), preset: self.preset.clone(), config: self.config.clone(), ..Default::default() }
    }
}

/// One current config value (`config_get.values[]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigValueInfo {
    pub var: String,
    /// Effective value: input, else placeholder, else default (`null` when none).
    pub value: Value,
    #[serde(default)]
    pub default: Value,
    /// `input` | `placeholder` | `default` | `unknown` (CAP-10 §5).
    pub status: String,
    /// `active` | `inactive` for the build's skills when the option's gates can be decided
    /// (`ifSkill`); absent otherwise (CAP-10 §6.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

/// `config_get` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConfigGetResult {
    #[serde(default = "schema_tag")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_hash: Option<String>,
    #[serde(flatten)]
    pub identity: Identity,
    pub values: Vec<ConfigValueInfo>,
    #[serde(default)]
    pub preset: Option<String>,
    /// Hex `ConfigContext` hash (equal to `summary.config.context_hash` for the same query).
    pub context_hash: String,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-11#6.2, CAP-11#7.2, CAP-11#9
    #[test]
    fn group_refs_parse_and_reject() {
        assert_eq!(GroupRef::from_value(&json!(5)).unwrap(), GroupRef::Index(5));
        assert_eq!(GroupRef::from_value(&json!(" Frost ")).unwrap(), GroupRef::Text("Frost".into()));
        for bad in [json!(-1), json!(1.5), json!(""), json!(null), json!([1])] {
            assert_eq!(GroupRef::from_value(&bad).unwrap_err().code, crate::ErrorCode::BadArgs, "{bad}");
        }
        let p: SetMainParams = serde_json::from_value(json!({ "group": "5", "build": "b1" })).unwrap();
        assert_eq!(p.group, GroupRef::Text("5".into()));
    }

    // @spec CAP-11#7.2, CAP-10#6.7
    #[test]
    fn evaluate_overrides_win_over_config() {
        let p: EvaluateParams = serde_json::from_value(json!({ "preset": "uber", "main": 5, "config": { "a": 1, "b": 2 }, "overrides": { "b": 3, "c": null } })).unwrap();
        assert_eq!((p.summary.preset.as_deref(), p.summary.main.clone()), (Some("uber"), Some(json!(5))));
        let s = p.summary_params();
        let c = s.config.unwrap();
        assert_eq!((c["a"].clone(), c["b"].clone(), c["c"].clone()), (json!(1), json!(3), Value::Null));
    }

    // @spec CAP-11#6.2, CAP-10#5
    #[test]
    fn config_schema_filters() {
        let all = ConfigSchemaParams::default();
        assert!(all.matches("enemyIsBoss", None, None));
        let sec = ConfigSchemaParams { section: Some("enemy stats".into()), keyword: None };
        assert!(sec.matches("enemyIsBoss", Some("Is the enemy a Boss?"), Some("Enemy Stats")));
        assert!(!sec.matches("usePowerCharges", None, Some("When In Combat")));
        let kw = ConfigSchemaParams { section: None, keyword: Some("BOSS".into()) };
        assert!(kw.matches("x", Some("Is the enemy a Boss?"), None));
        assert!(!kw.matches("usePowerCharges", Some("Do you use Power Charges?"), Some("When In Combat")));
    }

    // @spec CAP-11#6.4
    #[test]
    fn summary_player_view_splits_offence_keys() {
        let map: BTreeMap<String, Option<f64>> = [("Life", Some(1747.0)), ("TotalDPS", Some(575.5)), ("IgniteDPS", Some(12.0)), ("FullDotDPS", None)].into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        let p = SummaryPlayer::from_map(&map);
        assert_eq!((p.total_dps, p.ignite_dps, p.combined_dps), (Some(575.5), Some(12.0), None));
        assert_eq!(p.other.get("Life"), Some(&Some(1747.0)));
        assert!(!p.other.contains_key("TotalDPS"));
        let v = serde_json::to_value(&p).unwrap();
        for k in SUMMARY_OFFENCE_KEYS.iter().filter(|k| map.contains_key(**k)) {
            assert!(v.get(*k).is_some(), "{k}");
        }
    }
}
