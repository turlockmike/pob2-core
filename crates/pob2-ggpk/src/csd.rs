//! Slice #2: Pure-Rust `.csd` (`Data/StatDescriptions/*.csd`) UTF-16LE/UTF-8 parser & stat renderer.

use crate::bundle::BundleIndex;
use crate::diff::strip_ggg_markup;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitBound {
    Any,
    Eq(i64),
    NotEq(i64),
    Range { min: Option<i64>, max: Option<i64> },
}

impl LimitBound {
    pub fn matches(&self, val: i64) -> bool {
        match *self {
            LimitBound::Any => true,
            LimitBound::Eq(x) => val == x,
            LimitBound::NotEq(x) => val != x,
            LimitBound::Range { min, max } => {
                min.is_none_or(|lo| val >= lo) && max.is_none_or(|hi| val <= hi)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct DescRule {
    pub limits: Vec<LimitBound>,
    pub text: String,
    pub handlers: Vec<(String, usize)>,
}

#[derive(Debug, Clone)]
pub struct StatDescriptor {
    pub order: usize,
    pub name: Option<String>,
    pub stats: Vec<String>,
    pub rules: Vec<DescRule>,
}

#[derive(Debug, Default)]
pub struct CsdDatabase {
    pub descriptors: Vec<StatDescriptor>,
    pub by_stat: HashMap<String, usize>,
    pub no_description: BTreeSet<String>,
    pub files_loaded: usize,
}

/// Decode UTF-16LE (with optional `FF FE` BOM) or UTF-8 bytes into a `String`.
pub fn decode_csd_text(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let mut units = Vec::with_capacity((bytes.len() - 2) / 2);
        for chunk in bytes[2..].chunks_exact(2) {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        return String::from_utf16_lossy(&units);
    }
    if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn parse_limit_token(tok: &str) -> Option<LimitBound> {
    if tok == "#" {
        return Some(LimitBound::Any);
    }
    if let Some(rest) = tok.strip_prefix('!') {
        return rest.parse::<i64>().ok().map(LimitBound::NotEq);
    }
    if let Some((a, b)) = tok.split_once('|') {
        let min = if a == "#" { None } else { Some(a.parse::<i64>().ok()?) };
        let max = if b == "#" { None } else { Some(b.parse::<i64>().ok()?) };
        return Some(LimitBound::Range { min, max });
    }
    tok.parse::<i64>().ok().map(LimitBound::Eq)
}

fn parse_rule_line(line: &str) -> Option<DescRule> {
    if line.contains("table_only") {
        return None;
    }
    let first_q = line.find('"')?;
    // Find closing unescaped quote
    let rest = &line[first_q + 1..];
    let mut end_q = None;
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            end_q = Some(i);
            break;
        }
        i += 1;
    }
    let end_q = end_q?;
    let prefix = line[..first_q].trim();
    let raw_text = &rest[..end_q];
    let suffix = rest[end_q + 1..].trim();

    let mut limits = Vec::new();
    for tok in prefix.split_whitespace() {
        if let Some(lb) = parse_limit_token(tok) {
            limits.push(lb);
        } else {
            // Optional qualifier token such as `gem_quality` right before the quoted string
            break;
        }
    }
    if limits.is_empty() {
        return None;
    }

    let mut handlers = Vec::new();
    let toks: Vec<&str> = suffix.split_whitespace().collect();
    let mut ti = 0;
    while ti < toks.len() {
        let k = toks[ti];
        if k == "canonical_line" {
            ti += 1;
        } else if ti + 1 < toks.len() {
            if let Ok(idx) = toks[ti + 1].parse::<usize>() {
                handlers.push((k.to_string(), idx));
            }
            ti += 2;
        } else {
            ti += 1;
        }
    }

    Some(DescRule {
        limits,
        text: raw_text.to_string(),
        handlers,
    })
}

impl CsdDatabase {
    /// Load a `.csd` file (and all transitive `include "..."` directives) from a `BundleIndex`.
    pub fn load_from_bundle(
        idx: &BundleIndex,
        file_name: &str,
        codec_hist: &mut BTreeMap<String, usize>,
    ) -> Result<Self, String> {
        let mut db = CsdDatabase::default();
        let mut visited = BTreeSet::new();
        db.load_recursive(idx, file_name, &mut visited, codec_hist)?;
        Ok(db)
    }

    fn load_recursive(
        &mut self,
        idx: &BundleIndex,
        file_name: &str,
        visited: &mut BTreeSet<String>,
        codec_hist: &mut BTreeMap<String, usize>,
    ) -> Result<(), String> {
        let norm = file_name.replace('\\', "/").to_ascii_lowercase();
        let vpath = if norm.starts_with("data/statdescriptions/") {
            norm
        } else {
            format!("data/statdescriptions/{norm}")
        };
        if !visited.insert(vpath.clone()) {
            return Ok(());
        }
        let raw = idx.extract(&vpath, codec_hist)?;
        let text = decode_csd_text(&raw);
        self.files_loaded += 1;
        // Process `include` directives BEFORE local definitions so overrides in the including file win!
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if let Some(rest) = line.strip_prefix("include ") {
                let inc = rest.trim().trim_matches('"');
                if !inc.is_empty() {
                    self.load_recursive(idx, inc, visited, codec_hist)?;
                }
            }
        }
        self.parse_text(&text);
        Ok(())
    }

    /// Parse one `.csd` document into this database; returns any `include` targets found.
    pub fn parse_text(&mut self, text: &str) -> Vec<String> {
        let mut includes = Vec::new();
        let mut cur_desc: Option<usize> = None;
        let mut awaiting_stats = false;
        let mut in_default_lang = true;

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            if let Some(rest) = line.strip_prefix("include ") {
                let inc = rest.trim().trim_matches('"').to_string();
                if !inc.is_empty() {
                    includes.push(inc);
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("no_description ") {
                if let Some(stat) = rest.split_whitespace().next() {
                    self.no_description.insert(stat.to_string());
                }
                cur_desc = None;
                awaiting_stats = false;
                continue;
            }
            if line == "description"
                || line.starts_with("description ")
                || line == "handed_description"
                || line.starts_with("handed_description ")
            {
                let name = line.split_whitespace().nth(1).map(str::to_string);
                let idx = self.descriptors.len();
                self.descriptors.push(StatDescriptor {
                    order: idx + 1,
                    name,
                    stats: Vec::new(),
                    rules: Vec::new(),
                });
                cur_desc = Some(idx);
                awaiting_stats = true;
                in_default_lang = true;
                continue;
            }
            if let Some(didx) = cur_desc {
                if awaiting_stats {
                    let mut parts = line.split_whitespace();
                    if let Some(first) = parts.next() {
                        if first.parse::<usize>().is_ok() {
                            let stats: Vec<String> = parts.map(str::to_string).collect();
                            for s in &stats {
                                self.by_stat.insert(s.clone(), didx);
                            }
                            self.descriptors[didx].stats = stats;
                            awaiting_stats = false;
                            continue;
                        }
                    }
                    continue;
                }
                if line.starts_with("lang ") {
                    in_default_lang = false;
                    continue;
                }
                if in_default_lang {
                    if let Some(rule) = parse_rule_line(line) {
                        self.descriptors[didx].rules.push(rule);
                    }
                }
            }
        }
        includes
    }

    /// Render a map of `stat_id -> (min, max)` into human-readable English lines (matching PoB2 `statdesc.lua`).
    pub fn describe_stats(&self, stats: &BTreeMap<String, (i64, i64)>) -> Vec<String> {
        self.describe_stats_ordered(stats).into_iter().map(|(_, line)| line).collect()
    }

    /// [`Self::describe_stats`] with each line's sort position: the descriptor's order, plus 0.1
    /// for every further line of a multi-line description (PoB2's `statOrder`).
    pub fn describe_stats_ordered(&self, stats: &BTreeMap<String, (i64, i64)>) -> Vec<(f64, String)> {
        let mut active_descs: BTreeSet<usize> = BTreeSet::new();
        for (sid, &(mn, mx)) in stats {
            if mn == 0 && mx == 0 {
                continue;
            }
            if let Some(&didx) = self.by_stat.get(sid) {
                active_descs.insert(didx);
            }
        }
        let mut out = Vec::new();
        for didx in active_descs {
            let desc = &self.descriptors[didx];
            if desc.stats.is_empty() {
                continue;
            }
            let raw_vals: Vec<(i64, i64)> = desc
                .stats
                .iter()
                .map(|s| stats.get(s).copied().unwrap_or((0, 0)))
                .collect();

            let matched = match_rule(&desc.rules, &raw_vals).or_else(|| {
                let adapted: Vec<(i64, i64)> = raw_vals
                    .iter()
                    .map(|&(mn, mx)| {
                        if mn == 0 && mx > 0 {
                            (1, mx)
                        } else if mn < 0 && mx == 0 {
                            (mn, -1)
                        } else {
                            (mn, mx)
                        }
                    })
                    .collect();
                match_rule(&desc.rules, &adapted)
            });

            if let Some(rule) = matched {
                let rendered = render_rule(rule, &raw_vals);
                for (n, line) in rendered.split("\\n").enumerate() {
                    let clean = strip_ggg_markup(line)
                        .trim()
                        .trim_start_matches('\u{2022}')
                        .trim()
                        .to_string();
                    if !clean.is_empty() {
                        out.push((desc.order as f64 + n as f64 / 10.0, clean));
                    }
                }
            }
        }
        out
    }

    /// Render a list of `(stat_id, min, max)` mod tuples (e.g. from `Mods.datc64`) into
    /// canonical English PoE2 mod text lines using this `.csd` database.
    pub fn describe_mod_stats(&self, stat_pairs: &[(String, i64, i64)]) -> Vec<String> {
        let mut smap: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for (sid, mn, mx) in stat_pairs {
            if *mn == 0 && *mx == 0 {
                continue;
            }
            smap.entry(sid.clone())
                .and_modify(|e| {
                    e.0 += *mn;
                    e.1 += *mx;
                })
                .or_insert((*mn, *mx));
        }
        self.describe_stats(&smap)
    }

    /// Return every stat ID in this `.csd` database whose integer value selects a discrete
    /// named modifier/entity rather than a plain scalar quantity.
    ///
    /// A stat is identity-selecting when its descriptor either:
    /// 1. Uses a non-arithmetic lookup/index/hash handler (e.g. `mages_legacy_index`,
    ///    `lesser_affinity`, `medium_affinity`, `greater_affinity`, `passive_hash`,
    ///    `passive_keystone_index`, `specific_skill`, `display_indexable_support`), OR
    /// 2. Dispatches across `>= 2` distinct `LimitBound::Eq(k)` rules at that stat's slot
    ///    without interpolating `{pos}` as a raw number (e.g. `local_jewel_variable_ring_radius_value`
    ///    mapping `1..8` to ring sizes, or `local_unique_jewel_alternate_tree_keystone` mapping
    ///    `1..3` to Timeless Jewel leaders).
    ///
    /// When a `Mods.datc64` row binds such a stat to a rollable interval `lo < hi`, a Divine Orb
    /// randomizes the stat's integer value and therefore **rerolls which modifier/effect the item
    /// grants**, not just a scalar magnitude.
    pub fn identity_selecting_stats(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for desc in &self.descriptors {
            if desc.stats.is_empty() {
                continue;
            }
            // 1. Lookup / enum / hash formatter handlers.
            for rule in &desc.rules {
                for (handler, arg_1based) in &rule.handlers {
                    if is_arithmetic_csd_handler(handler) {
                        continue;
                    }
                    if let Some(pos) = arg_1based.checked_sub(1) {
                        if let Some(sid) = desc.stats.get(pos) {
                            out.entry(sid.clone())
                                .or_insert_with(|| format!("handler:{handler}"));
                        }
                    }
                }
            }
            // 2. Discrete multi-label `LimitBound::Eq(k)` dispatch (e.g. Ring radius 1..8, Timeless leader 1..3).
            for (pos, sid) in desc.stats.iter().enumerate() {
                if out.contains_key(sid) {
                    continue;
                }
                let mut eq_texts: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
                let mut prints_pos_numerically = false;
                let ph_indexed = format!("{{{pos}");
                for rule in &desc.rules {
                    let uses_pos_ph = rule.text.contains(&ph_indexed)
                        || (pos == 0 && rule.text.contains("{}"));
                    if let Some(LimitBound::Eq(k)) = rule.limits.get(pos) {
                        if uses_pos_ph {
                            prints_pos_numerically = true;
                        }
                        eq_texts.entry(*k).or_default().insert(rule.text.clone());
                    }
                }
                if !prints_pos_numerically && eq_texts.len() >= 2 {
                    let distinct_texts: BTreeSet<&str> = eq_texts
                        .values()
                        .flat_map(|s| s.iter().map(String::as_str))
                        .collect();
                    if distinct_texts.len() >= 2 {
                        out.insert(sid.clone(), format!("discrete_enum({})", eq_texts.len()));
                    }
                }
            }
        }
        out
    }
}

/// True for CSD formatting handlers that only scale, shift, or negate a numeric value.
pub fn is_arithmetic_csd_handler(handler: &str) -> bool {
    matches!(
        handler,
        "negate"
            | "negate_and_double"
            | "double"
            | "add_one"
            | "subtract_one"
            | "plus_two_hundred"
            | "invert_chance"
            | "canonical_stat"
            | "times_one_point_five"
            | "times_twenty"
            | "30%_of_value"
            | "60%_of_value"
            | "one_hundred_divide_by_value"
            | "multiplicative_damage_modifier"
            | "multiplicative_permyriad_damage_modifier"
            | "deciseconds_to_seconds"
    ) || handler.starts_with("divide_by_")
        || handler.starts_with("multiply_by_")
        || handler.starts_with("milliseconds_to_seconds")
        || handler.starts_with("per_minute_to_per_second")
}

/// Render passive/weapon skill point grant lines from `PassiveSkills.datc64` columns
/// (`PassivePointsGranted` and `WeaponPointsGranted`).
pub fn describe_passive_points(passive_points_granted: i32, weapon_points_granted: i32) -> Vec<String> {
    let mut out = Vec::new();
    if passive_points_granted > 0 {
        out.push(format!("Grants {passive_points_granted} Passive Skill Point"));
    }
    if weapon_points_granted > 0 {
        out.push(format!(
            "{weapon_points_granted} Passive Skill Points become Weapon Set Skill Points"
        ));
    }
    out
}

fn match_rule<'a>(rules: &'a [DescRule], vals: &[(i64, i64)]) -> Option<&'a DescRule> {
    rules.iter().find(|r| {
        r.limits.len() == vals.len()
            && r.limits
                .iter()
                .zip(vals.iter())
                .all(|(lb, &(mn, _mx))| lb.matches(mn))
    })
}

fn round_dp(v: f64, dp: i32) -> f64 {
    let m = 10f64.powi(dp);
    (v * m).round() / m
}

fn format_num(v: f64, is_float: bool) -> String {
    if !is_float || (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn render_rule(rule: &DescRule, raw_vals: &[(i64, i64)]) -> String {
    let mut vals: Vec<(f64, f64, bool)> = raw_vals
        .iter()
        .map(|&(mn, mx)| (mn as f64, mx as f64, false))
        .collect();

    for (k, idx1) in &rule.handlers {
        let i = idx1.saturating_sub(1);
        if i >= vals.len() {
            continue;
        }
        let (mut mn, mut mx, mut flt) = vals[i];
        match k.as_str() {
            "negate" => (mn, mx) = (-mx, -mn),
            "invert_chance" => (mn, mx) = (100.0 - mx, 100.0 - mn),
            "negate_and_double" => (mn, mx) = (-2.0 * mx, -2.0 * mn),
            "divide_by_two_0dp" => (mn, mx) = ((mn / 2.0).round(), (mx / 2.0).round()),
            "divide_by_three" => {
                (mn, mx, flt) = (mn / 3.0, mx / 3.0, true);
            }
            "divide_by_four" => {
                (mn, mx, flt) = (mn / 4.0, mx / 4.0, true);
            }
            "divide_by_five" => {
                (mn, mx, flt) = (mn / 5.0, mx / 5.0, true);
            }
            "divide_by_six" => {
                (mn, mx, flt) = (mn / 6.0, mx / 6.0, true);
            }
            "divide_by_ten_0dp" => (mn, mx) = ((mn / 10.0).round(), (mx / 10.0).round()),
            "divide_by_ten_1dp" | "divide_by_ten_1dp_if_required" => {
                (mn, mx, flt) = (round_dp(mn / 10.0, 1), round_dp(mx / 10.0, 1), true);
            }
            "divide_by_twelve" => {
                (mn, mx, flt) = (mn / 12.0, mx / 12.0, true);
            }
            "divide_by_fifteen_0dp" => (mn, mx) = ((mn / 15.0).round(), (mx / 15.0).round()),
            "divide_by_twenty" => {
                (mn, mx, flt) = (mn / 20.0, mx / 20.0, true);
            }
            "divide_by_twenty_then_double_0dp" => {
                (mn, mx) = ((mn / 20.0).round() * 2.0, (mx / 20.0).round() * 2.0);
            }
            "divide_by_fifty" => {
                (mn, mx, flt) = (mn / 50.0, mx / 50.0, true);
            }
            "divide_by_one_hundred" => {
                (mn, mx, flt) = (mn / 100.0, mx / 100.0, true);
            }
            "divide_by_one_hundred_0dp" => {
                (mn, mx, flt) = ((mn / 100.0).round(), (mx / 100.0).round(), true);
            }
            "divide_by_one_hundred_1dp" => {
                (mn, mx, flt) = (round_dp(mn / 100.0, 1), round_dp(mx / 100.0, 1), true);
            }
            "divide_by_one_hundred_2dp" | "divide_by_one_hundred_2dp_if_required" => {
                (mn, mx, flt) = (round_dp(mn / 100.0, 2), round_dp(mx / 100.0, 2), true);
            }
            "divide_by_one_hundred_and_negate" => {
                (mn, mx, flt) = (-mx / 100.0, -mn / 100.0, true);
            }
            "divide_by_one_thousand" => {
                (mn, mx, flt) = (mn / 1000.0, mx / 1000.0, true);
            }
            "divide_by_ten_thousand_1dp" => {
                (mn, mx, flt) = (round_dp(mn / 10000.0, 1), round_dp(mx / 10000.0, 1), true);
            }
            "per_minute_to_per_second" => {
                (mn, mx, flt) = (mn / 60.0, mx / 60.0, true);
            }
            "per_minute_to_per_second_0dp" => {
                (mn, mx) = ((mn / 60.0).round(), (mx / 60.0).round());
            }
            "per_minute_to_per_second_1dp" => {
                (mn, mx, flt) = (round_dp(mn / 60.0, 1), round_dp(mx / 60.0, 1), true);
            }
            "per_minute_to_per_second_2dp" | "per_minute_to_per_second_2dp_if_required" => {
                (mn, mx, flt) = (round_dp(mn / 60.0, 2), round_dp(mx / 60.0, 2), true);
            }
            "milliseconds_to_seconds" => {
                (mn, mx, flt) = (mn / 1000.0, mx / 1000.0, true);
            }
            "milliseconds_to_seconds_halved" => {
                (mn, mx, flt) = (mn / 2000.0, mx / 2000.0, true);
            }
            "milliseconds_to_seconds_0dp" => {
                (mn, mx) = ((mn / 1000.0).round(), (mx / 1000.0).round());
            }
            "milliseconds_to_seconds_1dp" => {
                (mn, mx, flt) = (round_dp(mn / 1000.0, 1), round_dp(mx / 1000.0, 1), true);
            }
            "milliseconds_to_seconds_2dp" | "milliseconds_to_seconds_2dp_if_required" => {
                (mn, mx, flt) = (round_dp(mn / 1000.0, 2), round_dp(mx / 1000.0, 2), true);
            }
            "deciseconds_to_seconds" => {
                (mn, mx, flt) = (round_dp(mn / 10.0, 2), round_dp(mx / 10.0, 2), true);
            }
            "30%_of_value" => (mn, mx) = (mn * 0.3, mx * 0.3),
            "60%_of_value" => (mn, mx) = (mn * 0.6, mx * 0.6),
            "one_hundred_divide_by_value" if mn.abs() > 1e-9 && mx.abs() > 1e-9 => {
                (mn, mx, flt) = (round_dp(100.0 / mn, 2), round_dp(100.0 / mx, 2), true);
            }
            "multiplicative_damage_modifier" => (mn, mx) = (100.0 + mn, 100.0 + mx),
            "multiplicative_permyriad_damage_modifier" => {
                (mn, mx, flt) = (100.0 + mn / 100.0, 100.0 + mx / 100.0, true);
            }
            "times_one_point_five" => (mn, mx) = (mn * 1.5, mx * 1.5),
            "double" => (mn, mx) = (mn * 2.0, mx * 2.0),
            "multiply_by_four" => (mn, mx) = (mn * 4.0, mx * 4.0),
            "multiply_by_four_and_negate" => (mn, mx) = (-mx * 4.0, -mn * 4.0),
            "multiply_by_ten" => (mn, mx) = (mn * 10.0, mx * 10.0),
            "times_twenty" => (mn, mx) = (mn * 20.0, mx * 20.0),
            "multiply_by_one_hundred" => (mn, mx) = (mn * 100.0, mx * 100.0),
            "plus_two_hundred" => (mn, mx) = (mn + 200.0, mx + 200.0),
            _ => {}
        }
        vals[i] = (mn, mx, flt);
    }

    // Substitute placeholders: `{0}`, `{}`, `{0:+d}`, `{0:d}`, `{1}`, etc., and unescape `%%` -> `%`
    let mut out = String::with_capacity(rule.text.len());
    let chars: Vec<char> = rule.text.chars().collect();
    let mut ci = 0;
    while ci < chars.len() {
        if chars[ci] == '{' {
            if let Some(end) = chars[ci + 1..].iter().position(|&c| c == '}') {
                let inner: String = chars[ci + 1..ci + 1 + end].iter().collect();
                let (idx_str, fmt) = inner.split_once(':').unwrap_or((inner.as_str(), ""));
                let vidx = if idx_str.is_empty() {
                    0
                } else {
                    idx_str.parse::<usize>().unwrap_or(0)
                };
                if let Some(&(mn, mx, flt)) = vals.get(vidx) {
                    let plus = fmt.contains('+');
                    // `{0:-d}` also asks for the sign outside a rolled range.
                    let signed = plus || fmt.contains('-');
                    let s = if (mn - mx).abs() < 1e-9 {
                        let num = format_num(mn, flt);
                        if plus && mn >= 0.0 && !num.starts_with('+') {
                            format!("+{num}")
                        } else {
                            num
                        }
                    } else if signed {
                        if mx < 0.0 {
                            format!("-({}-{})", format_num(-mn, flt), format_num(-mx, flt))
                        } else {
                            format!("+({}-{})", format_num(mn, flt), format_num(mx, flt))
                        }
                    } else {
                        format!("({}-{})", format_num(mn, flt), format_num(mx, flt))
                    };
                    out.push_str(&s);
                    ci += end + 2;
                    continue;
                }
            }
        }
        out.push(chars[ci]);
        ci += 1;
    }
    out.replace("%%", "%")
}

#[derive(Debug, Clone, Serialize)]
pub struct CsdPassiveParityReport {
    pub files_loaded: usize,
    pub descriptors_loaded: usize,
    pub stats_indexed: usize,
    pub pack_nodes_checked: usize,
    pub exact_node_stat_matches: usize,
    pub total_pack_lines: usize,
    pub exact_line_matches: usize,
    pub sample_mismatches: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_utf16le_csd_and_renders_handlers() {
        let sample = "\
include \"Data/StatDescriptions/stat_descriptions.csd\"
no_description hidden_internal_stat
description
\t1 base_maximum_life
\t1
\t\t# \"{0:+d} to maximum [Life]\"
description
\t1 base_life_regeneration_rate_per_minute
\t1
\t\t1|# \"Regenerate {0} Life per second\" per_minute_to_per_second_1dp 1
description
\t1 attack_speed_+%
\t2
\t\t1|# \"{0}%% increased Attack Speed\"
\t\t#|-1 \"{0}%% reduced Attack Speed\" negate 1
";
        let mut utf16 = vec![0xFFu8, 0xFE];
        for u in sample.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        let decoded = decode_csd_text(&utf16);
        let mut db = CsdDatabase::default();
        let incs = db.parse_text(&decoded);
        assert_eq!(incs, vec!["Data/StatDescriptions/stat_descriptions.csd"]);
        assert!(db.no_description.contains("hidden_internal_stat"));

        let mut stats = BTreeMap::new();
        stats.insert("base_maximum_life".into(), (42, 42));
        stats.insert("base_life_regeneration_rate_per_minute".into(), (150, 150));
        stats.insert("attack_speed_+%".into(), (-8, -8));
        let lines = db.describe_stats(&stats);
        assert_eq!(
            lines,
            vec![
                "+42 to maximum Life",
                "Regenerate 2.5 Life per second",
                "8% reduced Attack Speed",
            ]
        );
    }

    #[test]
    fn negative_ranges_keep_their_sign_outside_the_brackets() {
        let mut db = CsdDatabase::default();
        db.parse_text(
            "description\n\t1 a\n\t1\n\t\t# \"applies {0:-d}%% to Resistance\"\n\
             description\n\t1 b\n\t1\n\t\t# \"line one {0}\\nline two\"\n",
        );
        let stats = BTreeMap::from([("a".to_string(), (-15, -10)), ("b".to_string(), (3, 3))]);
        assert_eq!(
            db.describe_stats_ordered(&stats).iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>(),
            ["applies -(15-10)% to Resistance", "line one 3", "line two"]
        );
        let orders: Vec<f64> = db.describe_stats_ordered(&stats).iter().map(|(o, _)| *o).collect();
        assert!((orders[2] - orders[1] - 0.1).abs() < 1e-9, "{orders:?}");
        assert!(orders[1] - orders[0] >= 1.0, "{orders:?}");
    }

    #[test]
    fn csd_strips_bullets_renders_mod_ranges_and_passive_points() {
        let sample = "\
description
\t1 keystone_multiline
\t1
\t\t# \"Storm Spells:\\n\u{2022} deal {0}%% more damage\\n\u{2022}cost 50%% less\"
description
\t2 local_minimum_added_physical_damage local_maximum_added_physical_damage
\t1
\t\t# # \"Adds {0} to {1} Physical Damage\"
description
\t1 base_maximum_life
\t1
\t\t# \"{0:+d} to maximum Life\"
";
        let mut db = CsdDatabase::default();
        db.parse_text(sample);

        let lines = db.describe_mod_stats(&[
            ("keystone_multiline".into(), 50, 50),
            ("local_minimum_added_physical_damage".into(), 10, 14),
            ("local_maximum_added_physical_damage".into(), 22, 30),
            ("base_maximum_life".into(), 60, 80),
        ]);
        assert_eq!(
            lines,
            vec![
                "Storm Spells:",
                "deal 50% more damage",
                "cost 50% less",
                "Adds (10-14) to (22-30) Physical Damage",
                "+(60-80) to maximum Life",
            ]
        );
        assert_eq!(
            describe_passive_points(4, 100),
            vec![
                "Grants 4 Passive Skill Point",
                "100 Passive Skill Points become Weapon Set Skill Points",
            ]
        );
    }

    #[test]
    fn identity_selecting_stats_distinguishes_lookup_and_discrete_enums_from_scalars() {
        let sample = "\
description
\t1 local_unique_mages_legacy_1
\t1
\t\t# \"Legacy of {0}\" mages_legacy_index 1
description
\t2 unique_jewel_specific_skill_level_+_level unique_jewel_specific_skill_level_+_skill
\t1
\t\t1|# # \"+{0} to Level of all {1} Skills\" specific_skill 2
description
\t1 local_jewel_variable_ring_radius_value
\t2
\t\t1 \"Only affects Passives in Very Small Ring\"
\t\t2 \"Only affects Passives in Small Ring\"
description
\t1 attack_speed_+%
\t2
\t\t1|# \"{0}%% increased Attack Speed\"
\t\t#|-1 \"{0}%% reduced Attack Speed\" negate 1
description
\t1 skill_duration_sec
\t2
\t\t1 \"Lasts {0} second\"
\t\t2|# \"Lasts {0} seconds\"
";
        let mut db = CsdDatabase::default();
        db.parse_text(sample);
        let ids = db.identity_selecting_stats();
        assert_eq!(ids.get("local_unique_mages_legacy_1").map(String::as_str), Some("handler:mages_legacy_index"));
        assert_eq!(ids.get("unique_jewel_specific_skill_level_+_skill").map(String::as_str), Some("handler:specific_skill"));
        assert!(!ids.contains_key("unique_jewel_specific_skill_level_+_level"));
        assert_eq!(ids.get("local_jewel_variable_ring_radius_value").map(String::as_str), Some("discrete_enum(2)"));
        assert!(!ids.contains_key("attack_speed_+%"));
        assert!(!ids.contains_key("skill_duration_sec"));
    }
}
