//! GGG `quest_stats` → PoB2 native `<Config>` input/placeholder mapping (CAP-02 §6.1, CAP-10 §6.6).
//!
//! Mirrors PoB2's `ImportTabClass:ImportQuestRewardConfig` (`src/Classes/ImportTab.lua`) so a
//! BuildDoc imported from GGG Character JSON carries the exact native `quest<Description><Area><Info>`
//! `<Input>` and `configBossFaceBroken` `<Placeholder>` entries in its active `ConfigSet`. That
//! makes `GGG JSON → export(xml) → import(xml)` lossless in both Rust and upstream PoB2.

use crate::doc::ConfigValue;
use pob2_data::value::Value as PackVal;
use pob2_data::{strip_markup, Pack};
use std::collections::BTreeMap;

/// `escapeGGGString(text):lower()` trimmed, reduced to a numberless key and its value
/// (`tradeHelpers.modLineTemplate` / `modLineValue`).
// @spec CAP-10#6.6.1, CAP-02#6.1
pub fn quest_stat_key(text: &str) -> (String, f64) {
    let t = strip_markup(text).to_lowercase();
    let t = t.trim();
    let b = t.as_bytes();
    let mut key = String::new();
    let mut nums: Vec<f64> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let neg = b[i] == b'-' && i + 1 < b.len() && b[i + 1].is_ascii_digit();
        if b[i].is_ascii_digit() || neg {
            let start = i;
            if neg {
                i += 1;
            }
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            nums.push(t[start..i].trim_end_matches('.').parse().unwrap_or(0.0));
            key.push('#');
            continue;
        }
        let ch = t[i..].chars().next().unwrap_or(' ');
        key.push(ch);
        i += ch.len_utf8();
    }
    // "(%-?%d+%.?%d*) to (%-?%d+%.?%d*)" → midpoint; else the first number.
    let value = if key.contains("# to #") && nums.len() >= 2 {
        let pos = key.find("# to #").map(|p| key[..p].matches('#').count()).unwrap_or(0);
        (nums[pos] + nums[pos + 1]) / 2.0
    } else {
        nums.first().copied().unwrap_or(0.0)
    };
    (key, value)
}

/// Native PoB2 `<ConfigSet>` entries derived from GGG `passives.quest_stats`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuestMapping {
    pub inputs: BTreeMap<String, ConfigValue>,
    pub placeholders: BTreeMap<String, ConfigValue>,
}

// @spec CAP-02#6.1, CAP-10#6.6
fn pack_str<'a>(pack: &'a Pack, v: &PackVal, key: &str) -> Option<&'a str> {
    v.get(pack.symbols(), key).and_then(PackVal::as_sym).map(|s| pack.str(s))
}

// @spec CAP-02#6.1, CAP-10#6.6
fn default_list_option(pack: &Pack, var: &str) -> ConfigValue {
    let first = pack
        .config_option(var)
        .and_then(|o| o.extra.get(pack.symbols(), "list"))
        .and_then(|l| l.as_arr().first())
        .and_then(|entry| entry.get(pack.symbols(), "val"));
    match first {
        Some(PackVal::Bool(b)) => ConfigValue::Bool(*b),
        Some(v) if v.as_f64().is_some() => ConfigValue::Number(v.as_f64().unwrap_or(0.0)),
        Some(PackVal::Str(s)) => ConfigValue::String(pack.str(*s).to_owned()),
        _ => ConfigValue::String("None".into()),
    }
}

/// Map GGG `quest_stats` lines onto PoB2's native `<Config>` `Input` / `Placeholder` keys using
/// the pack's `quest_rewards` table (`ImportTab:ImportQuestRewardConfig`).
// @spec CAP-02#6.1, CAP-02#7, CAP-10#6.6, CAP-10#6.6.1, CAP-10#6.6.2, CAP-10#6.6.3, CAP-10#6.6.4
pub fn map_quest_rewards(pack: &Pack, quest_stats: &[String]) -> QuestMapping {
    let mut out = QuestMapping::default();
    if quest_stats.is_empty() {
        return out;
    }
    let mut totals: BTreeMap<String, f64> = BTreeMap::new();
    for s in quest_stats {
        let (key, value) = quest_stat_key(s);
        if key == "# broken boss faces" {
            out.placeholders.insert("configBossFaceBroken".into(), ConfigValue::Number(value));
        } else {
            *totals.entry(key).or_insert(0.0) += value;
        }
    }
    // Stats shared by 3+ quests: resolve by exact total, then zero the total.
    let mut resolved: Vec<&str> = Vec::new();
    let spirit = totals.get("+# to spirit").copied().unwrap_or(0.0);
    let taken: &[&str] = match spirit as i64 {
        30 => &["King In The Mists"],
        40 => &["Lythara"],
        60 => &["King In The Mists", "Ignagduk"],
        70 => &["King In The Mists", "Lythara"],
        100 => &["King In The Mists", "Ignagduk", "Lythara"],
        _ => &[],
    };
    if !taken.is_empty() && spirit.fract() == 0.0 {
        resolved.extend_from_slice(taken);
        totals.insert("+# to spirit".into(), 0.0);
    }

    let split = |text: &str| -> Vec<(String, f64)> { text.split(['\r', '\n']).filter(|l| !l.is_empty()).map(quest_stat_key).collect() };
    let match_quest = |lines: &[(String, f64)], totals: &mut BTreeMap<String, f64>| -> bool {
        if lines.iter().any(|(k, v)| totals.get(k).copied().unwrap_or(0.0) < *v) {
            return false;
        }
        for (k, v) in lines {
            *totals.entry(k.clone()).or_insert(0.0) -= v;
        }
        true
    };

    for q in pack.config().quest_rewards.as_arr() {
        if !q.get(pack.symbols(), "useConfig").and_then(PackVal::as_bool).unwrap_or(false) {
            continue;
        }
        let desc = pack_str(pack, q, "Description").unwrap_or("");
        let area = pack_str(pack, q, "Area").unwrap_or("");
        let info = pack_str(pack, q, "Info").unwrap_or("");
        let var = format!("quest{desc}{area}{info}");
        if let Some(stat) = pack_str(pack, q, "Stat") {
            let matches = resolved.contains(&info) || match_quest(&split(stat), &mut totals);
            out.inputs.insert(var, ConfigValue::Bool(matches));
        } else if let Some(opts) = q.get(pack.symbols(), "Options").map(PackVal::as_arr).filter(|a| !a.is_empty()) {
            let mut selected = default_list_option(pack, &var);
            for opt in opts.iter().filter_map(|v| v.as_sym().map(|s| pack.str(s))) {
                if match_quest(&split(opt), &mut totals) {
                    selected = ConfigValue::String(opt.to_owned());
                    break;
                }
            }
            out.inputs.insert(var, selected);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // @spec CAP-10#6.6.1, CAP-02#6.1
    fn quest_stat_key_normalizes_markup_and_ranges() {
        assert_eq!(quest_stat_key("+30 to [Spirit|Spirit]"), ("+# to spirit".into(), 30.0));
        assert_eq!(quest_stat_key("59 [BrokenFace|Broken Boss Faces]"), ("# broken boss faces".into(), 59.0));
        assert_eq!(quest_stat_key("Adds 2 to 4 Fire Damage"), ("adds # to # fire damage".into(), 3.0));
        assert_eq!(quest_stat_key("\t+1 Charm Slot"), ("+# charm slot".into(), 1.0));
    }
}
