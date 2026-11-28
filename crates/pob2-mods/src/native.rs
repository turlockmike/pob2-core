//! Native Rust handlers for the PoB2 function rules `gen/extract_rules.lua` could not compile to
//! templates (CAP-03 §6.2). Each handler reproduces the Lua function body for its pattern.

use crate::lit::{Lit, LitTable};
use crate::rules::{ListId, RuleSet};
use crate::template::lua_tonumber;

/// `specialModList` pattern of the `+N to Level of all X Skills` family (ModParser.lua
/// "Skill modifiers"): the result depends on `gemIdLookup` membership and a `%w+` word split,
/// neither of which is a capture transform.
pub const GEM_PROPERTY_ALL: &str = "^([%+%-]%d+)%%? to (%a+) of all ?([%a%-' ]*) skills? ?w?i?t?h? ?a?n? ?(%a+) ?r?e?q?u?i?r?e?m?e?n?t?$";

/// Evaluate an unported rule natively; `None` when no handler exists.
// @spec CAP-03#6.2
pub fn handle(list: ListId, pattern: &str, caps: &[Lit], rules: &RuleSet) -> Option<Lit> {
    match (list, pattern) {
        (ListId::Special, GEM_PROPERTY_ALL) => Some(gem_property_all(caps, rules)),
        _ => None,
    }
}

/// String capture `i` (1-based); missing / non-string captures read as `""`.
// @spec CAP-03#6.2
fn cap_str(caps: &[Lit], i: usize) -> &str {
    caps.get(i - 1).and_then(Lit::as_str).unwrap_or("")
}

/// ModParser `mod(name, type, value)` without tags (`modLib.createMod`).
// @spec CAP-03#4.1, CAP-03#6.2
fn create_mod(name: &str, kind: &str, value: Lit) -> Lit {
    let mut t = LitTable::new();
    t.set("name", Lit::Str(name.into()));
    t.set("type", Lit::Str(kind.into()));
    t.set("value", value);
    t.set("flags", Lit::Num(0.0));
    t.set("keywordFlags", Lit::Num(0.0));
    Lit::Table(t)
}

/// `function(num, _, property, type, gemReq)` of [`GEM_PROPERTY_ALL`]:
/// a `GemProperty` LIST keyed by a whole gem name (`keyword = type`, `key = "level"`), a single
/// keyword, or a keyword list, with optional `gemRequirements = { req<Attr> = 1 }`.
// @spec CAP-03#6.2, CAP-03#7
fn gem_property_all(caps: &[Lit], rules: &RuleSet) -> Lit {
    // parseMod calls special functions with `tonumber(cap1)` first
    let num = caps.first().and_then(Lit::as_str).and_then(lua_tonumber).map_or(Lit::Nil, Lit::Num);
    let property = cap_str(caps, 2);
    let mut ty = cap_str(caps, 3);
    if ty.is_empty() {
        ty = "all";
    }
    let gem_req_type = match cap_str(caps, 4) {
        "intelligence" => Some("reqInt"),
        "dexterity" => Some("reqDex"),
        "strength" => Some("reqStr"),
        _ => None,
    };
    let gem_requirements = gem_req_type.map_or(Lit::Nil, |k| LitTable::new().with(k, 1.0).into());
    let mut v = LitTable::new();
    if rules.is_gem_name(ty) || rules.is_gem_name(&format!("load {ty}")) || rules.is_gem_name(&format!("{ty} minion")) {
        v.set("keyword", Lit::Str(ty.into()));
        v.set("key", Lit::Str("level".into()));
    } else {
        // `for tag in type:gmatch("%w+")`
        let words: Vec<Lit> = ty.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(|w| Lit::Str(w.into())).collect();
        if words.len() == 1 {
            v.set("keyword", words[0].clone());
        } else {
            v.set("keywordList", Lit::Table(LitTable { seq: words, map: Default::default() }));
        }
        v.set("key", Lit::Str(property.into()));
    }
    v.set("value", num);
    v.set("keyOfScaledMod", Lit::Str("value".into()));
    v.set("gemRequirements", gem_requirements);
    Lit::Table(LitTable { seq: vec![create_mod("GemProperty", "LIST", Lit::Table(v))], map: Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // @spec CAP-03#6.2
    fn rules() -> RuleSet {
        let doc = json!({
            "schema": "pob2-mods-rules/1",
            "lists": {"specialModList": [{"p": GEM_PROPERTY_ALL, "unported": "string form not a capture transform"}]},
            "gemIdLookup": ["raise zombie", "load crossbow", "skeletal warrior minion"]
        });
        RuleSet::from_json(doc.to_string().as_bytes()).unwrap()
    }

    // @spec CAP-03#6.2
    fn caps(xs: &[&str]) -> Vec<Lit> {
        xs.iter().map(|s| Lit::Str((*s).into())).collect()
    }

    // @spec CAP-03#6.2, CAP-03#7
    #[test]
    fn gem_level_rule_reproduces_the_lua_function() {
        let rs = rules();
        let run = |c: &[&str]| handle(ListId::Special, GEM_PROPERTY_ALL, &caps(c), &rs).unwrap().to_json();
        // single keyword (ModCache: "+1 to Level of all Chaos Skills")
        assert_eq!(
            run(&["+1", "level", "chaos", ""]),
            json!([{"name": "GemProperty", "type": "LIST", "flags": 0, "keywordFlags": 0,
                    "value": {"keyword": "chaos", "key": "level", "value": 1, "keyOfScaledMod": "value"}}])
        );
        // keyword list (two words) and the gem-requirement suffix
        let v = run(&["+2", "level", "chaos spell", "intelligence"]);
        assert_eq!(v[0]["value"]["keywordList"], json!(["chaos", "spell"]));
        assert_eq!(v[0]["value"]["gemRequirements"], json!({"reqInt": 1}));
        assert_eq!(v[0]["value"]["value"], json!(2));
        // whole gem names (direct, "load <x>", "<x> minion") keep the full type and force key=level
        let g = run(&["+3", "quality", "raise zombie", ""]);
        assert_eq!(g[0]["value"]["keyword"], json!("raise zombie"));
        assert_eq!(g[0]["value"]["key"], json!("level"));
        assert_eq!(run(&["+1", "level", "crossbow", ""])[0]["value"]["keyword"], json!("crossbow"));
        assert_eq!(run(&["+1", "level", "skeletal warrior", ""])[0]["value"]["keyword"], json!("skeletal warrior"));
        // empty type means "all"; `%w+` splits on '-' and '\''
        assert_eq!(run(&["-1", "level", "", ""])[0]["value"]["keyword"], json!("all"));
        assert_eq!(run(&["+1", "level", "non-curse", "dexterity"])[0]["value"]["keywordList"], json!(["non", "curse"]));
        // other rules have no native handler
        assert!(handle(ListId::ModTag, GEM_PROPERTY_ALL, &[], &rs).is_none());
        assert!(handle(ListId::Special, "^nope$", &[], &rs).is_none());
    }
}
