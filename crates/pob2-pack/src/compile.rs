//! Raw IR → validated, normalised [`PackContents`] + coverage report (CAP-01 §5 steps 2–4).

use crate::ir::{self, arr, b, f, nums, numbered_lines, obj, s, strs, true_keys, RawIr};
use pob2_data::model::*;
use pob2_data::{fold_key, strip_markup, Diagnostic, Interner, PackContents, Sym, Value};
use serde_json::{json, Map, Value as J};
use std::collections::{BTreeMap, BTreeSet};

const CAP: &str = "CAP-01";

pub struct Ctx {
    pub i: Interner,
    pub diags: Vec<Diagnostic>,
    pub markup_stripped: u64,
    pub unresolved: Vec<J>,
    pub excluded: Vec<J>,
}

impl Ctx {
    // @spec CAP-01#5.3
    fn new() -> Self {
        Ctx { i: Interner::new(), diags: Vec::new(), markup_stripped: 0, unresolved: Vec::new(), excluded: Vec::new() }
    }
    // @spec CAP-01#5.3
    fn sym(&mut self, s: &str) -> Sym {
        self.i.intern(s)
    }
    // @spec CAP-01#5.3
    fn osym(&mut self, s: Option<&str>) -> Option<Sym> {
        s.map(|s| self.i.intern(s))
    }
    /// Display text: GGG markup stripped (CAP-01 §5.3), counted for the coverage report.
    // @spec CAP-01#5.3
    fn text(&mut self, s: &str) -> Sym {
        let t = strip_markup(s);
        if t != s {
            self.markup_stripped += 1;
        }
        self.i.intern(&t)
    }
    // @spec CAP-01#5.3
    fn texts(&mut self, v: &[&str]) -> Vec<Sym> {
        v.iter().map(|s| self.text(s)).collect()
    }
    // @spec CAP-01#5.3
    fn syms(&mut self, v: &[&str]) -> Vec<Sym> {
        v.iter().map(|s| self.sym(s)).collect()
    }
    // @spec CAP-01#5.3
    fn val(&mut self, v: &J) -> Value {
        Value::from_json(v, &mut self.i)
    }
    // @spec CAP-01#5.3
    fn oval(&mut self, v: Option<&J>) -> Value {
        v.map(|v| self.val(v)).unwrap_or(Value::Null)
    }
    /// Remaining (untyped) fields of an object, so nothing is dropped.
    // @spec CAP-01#5.3
    fn extra(&mut self, v: &J, typed: &[&str]) -> Value {
        let Some(m) = v.as_object() else { return Value::Null };
        let rest: Vec<(&String, &J)> = m.iter().filter(|(k, _)| !typed.contains(&k.as_str())).collect();
        if rest.is_empty() {
            return Value::Null;
        }
        Value::Obj(rest.into_iter().map(|(k, x)| (self.i.intern(k), Value::from_json(x, &mut self.i))).collect())
    }
    // @spec CAP-01#5.2, CAP-01#6
    fn unresolved(&mut self, domain: &str, from: &str, field: &str, target: &str) {
        self.unresolved.push(json!({"domain": domain, "from": from, "field": field, "ref": target}));
    }
    // @spec CAP-01#5.2, CAP-01#10
    fn schema_violation(&mut self, subject: String, msg: String) {
        self.diags.push(Diagnostic::error("data.schema_violation", CAP, subject, msg));
    }
}

/// Result of a compile.
pub struct Output {
    pub contents: PackContents,
    pub meta: pob2_data::HeaderMeta,
    /// Coverage report (sorted keys) without `pack_hash`.
    pub coverage: J,
    pub diagnostics: Vec<Diagnostic>,
}

// @spec CAP-01#5, CAP-01#7, CAP-01#10
pub fn compile(ir: &RawIr) -> Output {
    let mut cx = Ctx::new();
    let mut counts = Map::new();

    // -- duplicate keys (source-level key scans; Lua keeps the later definition) --------
    let mut dup_report = Vec::new();
    let mut dup_counts: BTreeMap<String, u64> = BTreeMap::new();
    for scan in arr(&ir.manifest, "key_scans") {
        let file = s(scan, "file").unwrap_or("?");
        let domain = s(scan, "domain").unwrap_or("?");
        let defs = scan.get("definitions").and_then(J::as_u64).unwrap_or(0);
        let uniq = scan.get("unique").and_then(J::as_u64).unwrap_or(0);
        let mut per_key: BTreeMap<&str, u64> = BTreeMap::new();
        for d in strs(scan, "duplicates") {
            *per_key.entry(d).or_insert(0) += 1;
        }
        for (key, extra_defs) in per_key {
            *dup_counts.entry(domain.to_owned()).or_insert(0) += extra_defs;
            cx.diags.push(
                Diagnostic::warning(
                    "data.duplicate_key",
                    CAP,
                    format!("{domain}:{key}"),
                    format!(
                        "{key} is defined {} times in {file}; the later definition wins (Lua table semantics, as in PoB), so {file} yields {uniq} unique of {defs} definitions",
                        extra_defs + 1
                    ),
                )
                .at(file.to_owned())
                .with_data(json!({"file": file, "definitions": defs, "unique": uniq, "key": key, "extra_definitions": extra_defs})),
            );
            dup_report.push(json!({"domain": domain, "file": file, "key": key, "extra_definitions": extra_defs}));
        }
    }

    // -- globals -------------------------------------------------------------------------
    let globals = cx.val(ir.data("globals"));

    // -- emotions (needed for recipe validation) -------------------------------------------
    let mut emotions = Vec::new();
    if let Some(m) = obj(ir.data("emotions"), "emotions") {
        for (id, e) in m {
            let Some(name) = s(e, "name") else {
                cx.schema_violation(format!("emotions:{id}"), "emotion without name".into());
                continue;
            };
            emotions.push(Emotion {
                id: cx.sym(id),
                name: cx.sym(name),
                tier: f(e, "tierLevel").unwrap_or(0.0),
                radius_jewel: b(e, "radiusJewel"),
                mods: cx.oval(e.get("mods")),
            });
        }
    }
    let emotion_words: BTreeSet<String> =
        emotions.iter().filter_map(|e| cx.i.get(e.name).rsplit(' ').next().map(str::to_owned)).collect();

    // -- trees -----------------------------------------------------------------------------
    let constants_data = ir.data("constants");
    let jewel_radii = constants_data.get("data_lua").and_then(|d| d.get("jewelRadii"));
    let trees_data = ir.data("trees");
    let versions: Vec<String> = strs(trees_data, "versions").into_iter().map(str::to_owned).collect();
    let latest = s(trees_data, "latest").map(str::to_owned).unwrap_or_else(|| versions.last().cloned().unwrap_or_default());
    let mut trees = Vec::new();
    let mut tree_counts = Map::new();
    for v in &versions {
        let Some(t) = trees_data.get("trees").and_then(|x| x.get(v)) else {
            cx.schema_violation(format!("trees:{v}"), "tree version listed but missing".into());
            continue;
        };
        let (tree, c) = compile_tree(&mut cx, v, t, jewel_radii, &emotion_words);
        trees.push(tree);
        tree_counts.insert(v.clone(), c);
    }
    counts.insert("trees".into(), J::Object(tree_counts));
    let latest_sym = cx.sym(&latest);

    // -- bases -----------------------------------------------------------------------------
    let bases_data = ir.data("bases");
    let load_order: Vec<&str> = strs(bases_data, "load_order");
    let mut bases: BTreeMap<String, Base> = BTreeMap::new();
    let mut base_file_counts = Map::new();
    if let Some(files) = obj(bases_data, "files") {
        // PoB loads base files in `itemTypes` order; a later file overwrites an equal name.
        let mut order: Vec<&String> = files.keys().collect();
        order.sort_by_key(|k| (load_order.iter().position(|x| x == k).unwrap_or(usize::MAX), k.as_str()));
        for stem in order {
            let file = &files[stem.as_str()];
            let n = obj(file, "bases").map(|m| m.len()).unwrap_or(0);
            base_file_counts.insert(stem.clone(), json!(n));
            if !b(file, "loaded_by_pob") {
                if n > 0 {
                    cx.excluded.push(json!({"domain": "bases", "file": stem, "entries": n, "reason": "not loaded by PoB2 (Modules/Data.lua itemTypes)"}));
                    cx.diags.push(Diagnostic::info("data.excluded_poe1", CAP, format!("bases:{stem}"), format!("Data/Bases/{stem}.lua ({n} bases) is not loaded by PoB2 and is excluded from the pack")).with_data(json!({"entries": n})));
                }
                continue;
            }
            for (name, base) in obj(file, "bases").into_iter().flatten() {
                let Some(item_type) = s(base, "type") else {
                    cx.schema_violation(format!("bases:{name}"), "base without type".into());
                    continue;
                };
                if bases.contains_key(name) {
                    cx.diags.push(Diagnostic::warning("data.duplicate_key", CAP, format!("bases:{name}"), format!("base {name} is defined in more than one file; the later file in load order ({stem}) wins")));
                }
                let entry = Base {
                    name: cx.sym(name),
                    file: cx.sym(stem),
                    item_type: cx.sym(item_type),
                    sub_type: cx.osym(s(base, "subType")),
                    tags: { let t = true_keys(base, "tags"); cx.syms(&t) },
                    implicit: s(base, "implicit").map(|x| cx.text(x)),
                    quality: f(base, "quality"),
                    socket_limit: f(base, "socketLimit"),
                    spirit: f(base, "spirit"),
                    charm_limit: f(base, "charmLimit"),
                    hidden: b(base, "hidden"),
                    extra: cx.extra(base, &["type", "subType", "tags", "implicit", "quality", "socketLimit", "spirit", "charmLimit", "hidden"]),
                };
                bases.insert(name.clone(), entry);
            }
        }
    }
    let bases: Vec<Base> = bases.into_values().collect();
    counts.insert("bases".into(), json!({"total": bases.len(), "by_file": base_file_counts}));
    let base_names: BTreeSet<String> = bases.iter().map(|x| cx.i.get(x.name).to_owned()).collect();
    let base_types: BTreeSet<String> = bases.iter().map(|x| fold_key(cx.i.get(x.item_type))).collect();

    // -- uniques ---------------------------------------------------------------------------
    let mut uniques = Vec::new();
    let mut unique_file_counts = Map::new();
    let mut unique_unresolved = 0u64;
    if let Some(files) = obj(ir.data("uniques"), "files") {
        for (stem, file) in files {
            let items = arr(file, "items");
            unique_file_counts.insert(stem.clone(), json!(items.len()));
            if !b(file, "loaded_by_pob") {
                if !items.is_empty() {
                    cx.excluded.push(json!({"domain": "uniques", "file": stem, "entries": items.len(), "reason": "not loaded by PoB2"}));
                    cx.diags.push(Diagnostic::info("data.excluded_poe1", CAP, format!("uniques:{stem}"), format!("uniques file {stem} is not loaded by PoB2 and is excluded")));
                }
                continue;
            }
            for (ordinal, text) in items.iter().enumerate() {
                let Some(text) = text.as_str() else {
                    cx.schema_violation(format!("uniques:{stem}[{ordinal}]"), "unique entry is not text".into());
                    continue;
                };
                match parse_unique(&mut cx, stem, ordinal as u32, text, &base_names) {
                    Some(u) => {
                        if !u.base_resolved {
                            unique_unresolved += 1;
                        }
                        uniques.push(u);
                    }
                    None => cx.schema_violation(format!("uniques:{stem}[{ordinal}]"), "unique text has fewer than two lines".into()),
                }
            }
        }
    }
    uniques.sort_by(|a, b| {
        (cx.i.get(a.name), cx.i.get(a.file), a.ordinal).cmp(&(cx.i.get(b.name), cx.i.get(b.file), b.ordinal))
    });
    counts.insert("uniques".into(), json!({"total": uniques.len(), "by_file": unique_file_counts, "unresolved_base": unique_unresolved}));

    // -- affixes ---------------------------------------------------------------------------
    let mods_data = ir.data("mods");
    let mut affixes = Vec::new();
    let mut pool_counts = Map::new();
    for (pool, m) in obj(mods_data, "pools").into_iter().flatten() {
        let m = m.as_object().cloned().unwrap_or_default();
        pool_counts.insert(pool.clone(), json!(m.len()));
        for (id, a) in &m {
            let lines = numbered_lines(a);
            let consumed: Vec<String> = (1..=lines.len()).map(|i| i.to_string()).collect();
            let mut typed: Vec<&str> = vec!["type", "affix", "group", "level", "statOrder", "modTags", "weightKey", "weightVal"];
            typed.extend(consumed.iter().map(String::as_str));
            affixes.push(Affix {
                id: cx.sym(id),
                pool: cx.sym(pool),
                kind: cx.osym(s(a, "type")),
                affix: cx.osym(s(a, "affix")),
                group: cx.osym(s(a, "group")),
                level: f(a, "level"),
                lines: cx.texts(&lines),
                stat_order: nums(a, "statOrder"),
                mod_tags: { let t = strs(a, "modTags"); cx.syms(&t) },
                weight_keys: { let t = strs(a, "weightKey"); cx.syms(&t) },
                weight_vals: nums(a, "weightVal"),
                extra: cx.extra(a, &typed),
            });
        }
    }
    affixes.sort_by(|a, b| (cx.i.get(a.id), cx.i.get(a.pool)).cmp(&(cx.i.get(b.id), cx.i.get(b.pool))));
    counts.insert("affixes".into(), json!({"total": affixes.len(), "by_pool": pool_counts}));
    let items_extra = ItemsExtraSection {
        essences: cx.oval(mods_data.get("essences")),
        verisium_crafts: cx.oval(mods_data.get("verisium_crafts")),
        rune_influences: cx.oval(ir.data("runes").get("rune_influences")),
    };

    // -- runes -----------------------------------------------------------------------------
    // Slot categories PoB2 maps item types onto (Data.lua / ItemTools) plus every base type.
    const GROUP_CATEGORIES: [&str; 6] = ["weapon", "armour", "caster", "martial weapon wand or staff", "buckler", "quarterstaff"];
    let mut runes = Vec::new();
    let mut rune_types: BTreeMap<String, u64> = BTreeMap::new();
    let mut rune_slots: BTreeMap<String, u64> = BTreeMap::new();
    let rune_map = obj(ir.data("runes"), "runes").cloned().unwrap_or_default();
    for (name, slots) in &rune_map {
        for (slot, e) in slots.as_object().into_iter().flatten() {
            let Some(kind) = s(e, "type") else {
                cx.schema_violation(format!("runes:{name}@{slot}"), "rune entry without type".into());
                continue;
            };
            if !GROUP_CATEGORIES.contains(&slot.as_str()) && !base_types.contains(slot.as_str()) {
                cx.unresolved("runes", &format!("{name}@{slot}"), "slot", slot);
                cx.diags.push(Diagnostic::warning("data.unresolved_ref", CAP, format!("runes:{name}@{slot}"), format!("rune slot category '{slot}' matches no item type")));
            }
            *rune_types.entry(kind.to_owned()).or_insert(0) += 1;
            *rune_slots.entry(slot.clone()).or_insert(0) += 1;
            let lines = numbered_lines(e);
            let consumed: Vec<String> = (1..=lines.len()).map(|i| i.to_string()).collect();
            let mut typed: Vec<&str> = vec!["type", "levelReq", "localMod", "statOrder", "limit", "limitId", "bonded"];
            typed.extend(consumed.iter().map(String::as_str));
            let bonded = e.get("bonded");
            let bonded_lines = bonded.map(numbered_lines).unwrap_or_default();
            let bonded_extra = bonded.map(|bv| {
                let consumed: Vec<String> = (1..=bonded_lines.len()).map(|i| i.to_string()).collect();
                let t: Vec<&str> = consumed.iter().map(String::as_str).collect();
                cx.extra(bv, &t)
            });
            let mut extra = cx.extra(e, &typed);
            if let Some(bx) = bonded_extra.filter(|x| !x.is_null()) {
                let k = cx.sym("bonded");
                match &mut extra {
                    Value::Obj(o) => {
                        o.push((k, bx));
                    }
                    _ => extra = Value::Obj(vec![(k, bx)]),
                }
            }
            runes.push(RuneEntry {
                name: cx.sym(name),
                slot: cx.sym(slot),
                kind: cx.sym(kind),
                level_req: f(e, "levelReq").unwrap_or(0.0),
                local_mod: b(e, "localMod"),
                lines: cx.texts(&lines),
                bonded_lines: cx.texts(&bonded_lines),
                stat_order: nums(e, "statOrder"),
                limit: f(e, "limit"),
                limit_id: cx.osym(s(e, "limitId")),
                extra,
            });
        }
    }
    runes.sort_by(|a, b| (cx.i.get(a.name), cx.i.get(a.slot)).cmp(&(cx.i.get(b.name), cx.i.get(b.slot))));
    counts.insert("runes".into(), json!({"names": rune_map.len(), "entries": runes.len(), "by_type": rune_types, "by_slot": rune_slots}));
    emotions.sort_by(|a, b| cx.i.get(a.id).cmp(cx.i.get(b.id)));
    counts.insert("emotions".into(), json!(emotions.len()));

    // -- skills ------------------------------------------------------------------------------
    let skills_data = ir.data("skills");
    let skill_map = obj(skills_data, "skills").cloned().unwrap_or_default();
    let skill_file = obj(skills_data, "skill_file").cloned().unwrap_or_default();
    let mut hooks_by_owner: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for d in ir.domains.values() {
        for h in &d.hooks {
            hooks_by_owner.entry(h.owner.clone()).or_default().push(h.hook_id.clone());
        }
    }
    let monsters_data = ir.data("monsters");
    let minion_ids: BTreeSet<&str> = obj(monsters_data, "minions").map(|m| m.keys().map(String::as_str).collect()).unwrap_or_default();
    let spectre_ids: BTreeSet<&str> = obj(monsters_data, "spectres").map(|m| m.keys().map(String::as_str).collect()).unwrap_or_default();
    let mut skills = Vec::new();
    let mut details = Vec::new();
    let mut skill_unresolved = 0u64;
    for (id, sk) in &skill_map {
        let Some(name) = s(sk, "name") else {
            cx.schema_violation(format!("skills:{id}"), "skill without name".into());
            continue;
        };
        let minion_list = strs(sk, "minionList");
        let missing: Vec<&str> = minion_list.iter().copied().filter(|m| !minion_ids.contains(m) && !spectre_ids.contains(m)).collect();
        for m in &missing {
            skill_unresolved += 1;
            cx.unresolved("skills", id, "minionList", m);
        }
        if !missing.is_empty() {
            cx.diags.push(Diagnostic::warning("data.unresolved_ref", CAP, format!("skills:{id}"), format!("minionList references {} unknown minion(s)", missing.len())).with_data(json!({"missing": missing})));
        }
        let mut skill_types: Vec<u32> = true_keys(sk, "skillTypes").iter().filter_map(|k| k.parse().ok()).collect();
        skill_types.sort_unstable();
        let hooks = hooks_by_owner.get(&format!("skills.{id}")).cloned().unwrap_or_default();
        skills.push(Skill {
            id: cx.sym(id),
            name: cx.sym(name),
            file: cx.osym(skill_file.get(id).and_then(J::as_str)),
            support: b(sk, "support"),
            hidden: b(sk, "hidden"),
            color: f(sk, "color"),
            cast_time: f(sk, "castTime"),
            skill_types,
            minion_list: cx.syms(&minion_list),
            hooks: hooks.iter().map(|h| cx.i.intern(h)).collect(),
            level_count: sk.get("levels").map(|l| l.as_object().map(|o| o.len()).or(l.as_array().map(Vec::len)).unwrap_or(0)).unwrap_or(0) as u32,
            stat_set_count: arr(sk, "statSets").len() as u32,
        });
        details.push(cx.val(sk));
    }
    let skill_details = SkillDetailsSection { details, stat_map: cx.oval(skills_data.get("stat_map")) };
    counts.insert(
        "skills".into(),
        json!({"granted_effects": skills.len(), "supports": skills.iter().filter(|x| x.support).count(), "stat_map_entries": obj(skills_data, "stat_map").map(|m| m.len()).unwrap_or(0), "unresolved_minion_refs": skill_unresolved}),
    );

    // -- gems --------------------------------------------------------------------------------
    let gem_map = obj(ir.data("gems"), "gems").cloned().unwrap_or_default();
    let mut gems = Vec::new();
    let mut gem_unresolved = 0u64;
    for (id, g) in &gem_map {
        let (Some(name), Some(ge)) = (s(g, "name"), s(g, "grantedEffectId")) else {
            cx.schema_violation(format!("gems:{id}"), "gem without name or grantedEffectId".into());
            continue;
        };
        let granted = skill_map.get(ge);
        if granted.is_none() {
            gem_unresolved += 1;
            cx.unresolved("gems", id, "grantedEffectId", ge);
            cx.diags.push(Diagnostic::error("data.unresolved_ref", CAP, format!("gems:{id}"), format!("granted effect {ge} does not exist")));
        }
        let mut additional = Vec::new();
        for k in 1..=9 {
            if let Some(a) = s(g, &format!("additionalGrantedEffectId{k}")) {
                if !skill_map.contains_key(a) {
                    gem_unresolved += 1;
                    cx.unresolved("gems", id, &format!("additionalGrantedEffectId{k}"), a);
                    cx.diags.push(Diagnostic::warning("data.unresolved_ref", CAP, format!("gems:{id}"), format!("additional granted effect {a} does not exist in the skill data")));
                }
                additional.push(cx.sym(a));
            }
        }
        let mut stat_sets = Vec::new();
        for k in 1..=9 {
            if let Some(a) = s(g, &format!("additionalStatSet{k}")) {
                stat_sets.push(cx.sym(a));
            }
        }
        let typed_keys: Vec<String> = ["name", "baseTypeName", "gameId", "variantId", "grantedEffectId", "tags", "gemType", "tagString", "gemFamily", "reqStr", "reqDex", "reqInt", "Tier", "naturalMaxLevel"]
            .iter()
            .map(|x| x.to_string())
            .chain((1..=9).map(|k| format!("additionalGrantedEffectId{k}")))
            .chain((1..=9).map(|k| format!("additionalStatSet{k}")))
            .collect();
        let typed: Vec<&str> = typed_keys.iter().map(String::as_str).collect();
        let family: Vec<&str> = match g.get("gemFamily") {
            Some(J::String(x)) => vec![x.as_str()],
            Some(J::Array(a)) => a.iter().filter_map(J::as_str).collect(),
            _ => vec![],
        };
        gems.push(Gem {
            id: cx.sym(id),
            name: cx.sym(name),
            base_type_name: cx.osym(s(g, "baseTypeName")),
            game_id: { let x = s(g, "gameId").unwrap_or(id); cx.sym(x) },
            variant_id: { let x = s(g, "variantId").unwrap_or(id); cx.sym(x) },
            granted_effect_id: cx.sym(ge),
            additional_granted_effects: additional,
            additional_stat_sets: stat_sets,
            support: granted.map(|x| b(x, "support")).unwrap_or(false),
            tags: { let t = true_keys(g, "tags"); cx.syms(&t) },
            gem_type: cx.osym(s(g, "gemType")),
            tag_string: cx.osym(s(g, "tagString")),
            gem_family: cx.syms(&family),
            req_str: f(g, "reqStr").unwrap_or(0.0),
            req_dex: f(g, "reqDex").unwrap_or(0.0),
            req_int: f(g, "reqInt").unwrap_or(0.0),
            tier: f(g, "Tier").unwrap_or(0.0),
            natural_max_level: f(g, "naturalMaxLevel").unwrap_or(0.0),
            extra: cx.extra(g, &typed),
        });
    }
    let gem_defs = arr(&ir.manifest, "key_scans").iter().find(|k| s(k, "domain") == Some("gems")).and_then(|k| k.get("definitions")).and_then(J::as_u64).unwrap_or(gems.len() as u64);
    counts.insert(
        "gems".into(),
        json!({"definitions": gem_defs, "unique": gems.len(), "duplicate_keys": dup_counts.get("gems").copied().unwrap_or(0), "supports": gems.iter().filter(|g| g.support).count(), "unresolved_refs": gem_unresolved}),
    );

    // -- monsters ----------------------------------------------------------------------------
    let mut minions = Vec::new();
    let mut spectres = Vec::new();
    let mut monster_unresolved = 0u64;
    for (kind, key, out) in [(MonsterKind::Minion, "minions", &mut minions), (MonsterKind::Spectre, "spectres", &mut spectres)] {
        for (id, m) in obj(monsters_data, key).into_iter().flatten() {
            let Some(name) = s(m, "name") else {
                cx.schema_violation(format!("{key}:{id}"), "monster without name".into());
                continue;
            };
            let skill_list = strs(m, "skillList");
            let missing: Vec<&str> = skill_list.iter().copied().filter(|x| !skill_map.contains_key(*x)).collect();
            for x in &missing {
                monster_unresolved += 1;
                cx.unresolved(key, id, "skillList", x);
            }
            if !missing.is_empty() {
                cx.diags.push(
                    Diagnostic::warning("data.unresolved_ref", CAP, format!("{key}:{id}"), format!("skillList references {} skill(s) absent from PoB2's skill data (PoB2 reports the same gap in dev mode)", missing.len()))
                        .with_data(json!({"missing": missing})),
                );
            }
            out.push(Monster {
                id: cx.sym(id),
                kind,
                name: cx.sym(name),
                life: f(m, "life").unwrap_or(0.0),
                damage: f(m, "damage").unwrap_or(0.0),
                spectre_reservation: f(m, "spectreReservation"),
                companion_reservation: f(m, "companionReservation"),
                monster_category: cx.osym(s(m, "monsterCategory")),
                monster_tags: { let t = strs(m, "monsterTags"); cx.syms(&t) },
                skill_list: cx.syms(&skill_list),
                stats: cx.extra(m, &["name", "life", "damage", "spectreReservation", "companionReservation", "monsterCategory", "monsterTags", "skillList"]),
            });
        }
    }
    let spectre_defs = arr(&ir.manifest, "key_scans").iter().find(|k| s(k, "domain") == Some("spectres")).and_then(|k| k.get("definitions")).and_then(J::as_u64).unwrap_or(spectres.len() as u64);
    counts.insert("minions".into(), json!(minions.len()));
    counts.insert(
        "spectres".into(),
        json!({"definitions": spectre_defs, "unique": spectres.len(), "duplicate_keys": dup_counts.get("spectres").copied().unwrap_or(0), "unresolved_skill_refs": monster_unresolved}),
    );
    let world = WorldSection {
        bosses: cx.oval(monsters_data.get("bosses")),
        boss_skills: cx.oval(monsters_data.get("boss_skills")),
        world_areas: cx.oval(monsters_data.get("world_areas")),
        legion: cx.val(ir.data("legion")),
    };
    counts.insert("bosses".into(), json!(obj(monsters_data, "bosses").map(|m| m.len()).unwrap_or(0)));
    counts.insert("world_areas".into(), json!(obj(monsters_data, "world_areas").map(|m| m.len()).unwrap_or(0)));

    // -- constants ---------------------------------------------------------------------------
    let constants = cx.val(constants_data);

    // -- config ------------------------------------------------------------------------------
    let config_data = ir.data("config");
    let mut options = Vec::new();
    for (index, o) in arr(config_data, "options").iter().enumerate() {
        let apply_hook = o.get("apply").and_then(|a| a.get("$hook")).and_then(J::as_str).map(|h| cx.i.intern(h));
        options.push(ConfigOption {
            index: index as u32,
            var: cx.osym(s(o, "var")),
            label: s(o, "label").map(|x| cx.text(x)),
            kind: cx.osym(s(o, "type")),
            section: cx.osym(s(o, "section")),
            generated: b(o, "$generated"),
            apply_hook,
            extra: cx.extra(o, &["var", "label", "type", "section", "$generated", "apply"]),
        });
    }
    let static_opts = options.iter().filter(|o| o.var.is_some() && !o.generated).count();
    let generated_opts = options.iter().filter(|o| o.var.is_some() && o.generated).count();
    counts.insert(
        "config".into(),
        json!({"entries": options.len(), "static_options": static_opts, "generated_quest_options": generated_opts, "sections": options.iter().filter(|o| o.section.is_some()).count(), "quest_rewards": arr(config_data, "quest_rewards").len()}),
    );
    let config = ConfigSection { options, quest_rewards: cx.oval(config_data.get("quest_rewards")) };

    // -- ModCache baseline ---------------------------------------------------------------------
    let mut cache_lines = Vec::new();
    for l in arr(ir.data("modcache"), "lines") {
        let Some(line) = s(l, "line") else {
            cx.schema_violation("modcache".into(), "ModCache entry without line".into());
            continue;
        };
        cache_lines.push(ModCacheLine { line: cx.sym(line), parsed: b(l, "parsed"), mods: cx.oval(l.get("mods")), extra: cx.oval(l.get("extra")) });
    }
    let unparsed = cache_lines.iter().filter(|l| !l.parsed).count();
    counts.insert("modcache".into(), json!({"lines": cache_lines.len(), "parsed": cache_lines.len() - unparsed, "unparsed": unparsed}));
    cx.diags.push(
        Diagnostic::info("data.parse_unparsed", CAP, "modcache", format!("PoB2 ModCache baseline: {unparsed} of {} lines are unparsed by the oracle; the Rust parser (CAP-03) is not part of Phase 0, so static lines are stored as text", cache_lines.len()))
            .with_data(json!({"lines": cache_lines.len(), "unparsed": unparsed})),
    );

    // -- hooks ---------------------------------------------------------------------------------
    let mut hooks = Vec::new();
    let mut by_kind: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for d in ir.domains.values() {
        for h in &d.hooks {
            by_kind.entry((h.domain.clone(), h.kind.clone())).or_default().push(h.hook_id.clone());
            hooks.push(Hook {
                id: cx.sym(&h.hook_id),
                owner: cx.sym(&h.owner),
                kind: cx.sym(&h.kind),
                source_file: cx.sym(&h.source_file),
                line: h.line,
                implemented: false,
            });
        }
    }
    hooks.sort_by(|a, b| cx.i.get(a.id).cmp(cx.i.get(b.id)));
    let mut hook_kind_counts = Map::new();
    for ((domain, kind), ids) in &by_kind {
        hook_kind_counts.insert(format!("{domain}:{kind}"), json!(ids.len()));
        cx.diags.push(
            Diagnostic::warning("data.hook_unimplemented", CAP, format!("{domain}:{kind}"), format!("{} behavior hook(s) of kind {kind} have no native implementation yet", ids.len()))
                .with_data(json!({"count": ids.len(), "hook_ids": ids})),
        );
    }
    counts.insert("hooks".into(), json!({"total": hooks.len(), "implemented": 0, "by_kind": hook_kind_counts}));

    // -- PoE1 leftovers --------------------------------------------------------------------------
    for (table, v) in ir.data("poe1_leftovers").as_object().into_iter().flatten() {
        let n = v.as_object().map(|m| m.len()).or(v.as_array().map(Vec::len)).unwrap_or(0);
        cx.excluded.push(json!({"domain": "poe1_leftovers", "table": table, "entries": n, "reason": "PoE1-shaped data unused by PoE2 (CAP-01 §7)"}));
        cx.diags.push(Diagnostic::info("data.excluded_poe1", CAP, format!("poe1_leftovers:{table}"), format!("{table} ({n} entries) is PoE1-shaped and excluded from the pack")));
    }

    // -- indexes ---------------------------------------------------------------------------------
    let indexes = build_indexes(&mut cx, &trees, &gems, &uniques, &spectres, &minions, &config.options);

    counts.insert("duplicate_keys".into(), json!(dup_counts));
    counts.insert("markup_stripped_lines".into(), json!(cx.markup_stripped));

    let manifest = &ir.manifest;
    let meta = pob2_data::HeaderMeta {
        game_version: latest.replace('_', "."),
        fork_commit: ir.manifest_str("fork_commit"),
        exporter_version: ir.manifest_str("exporter_version"),
        ir_schema: ir::IR_SCHEMA as u32,
        tree_versions: versions.clone(),
        latest_tree_version: latest.clone(),
    };

    // Stable diagnostic order: code, subject, location, message.
    cx.diags.sort_by(|a, b| (&a.code, &a.subject, &a.location, &a.message).cmp(&(&b.code, &b.subject, &b.location, &b.message)));
    let (e, w, n) = pob2_data::severity_counts(&cx.diags);
    let mut diag_codes: BTreeMap<&str, u64> = BTreeMap::new();
    for d in &cx.diags {
        *diag_codes.entry(d.code.as_str()).or_insert(0) += 1;
    }
    let hooks_json: Vec<J> = hooks
        .iter()
        .map(|h| json!({"hook_id": cx.i.get(h.id), "owner": cx.i.get(h.owner), "kind": cx.i.get(h.kind), "source_file": cx.i.get(h.source_file), "line": h.line, "implemented": h.implemented}))
        .collect();
    let coverage = json!({
        "schema": "pob2-coverage/1",
        "game_version": meta.game_version,
        "fork_commit": meta.fork_commit,
        "exporter_version": meta.exporter_version,
        "compiler_version": pob2_data::format::COMPILER_VERSION,
        "pack_schema": pob2_data::PACK_SCHEMA_VERSION,
        "ir_schema": ir::IR_SCHEMA,
        "tree_versions": versions,
        "latest_tree_version": latest,
        "exporter_warnings": manifest.get("warnings").cloned().unwrap_or(J::Null),
        "encoder_stats": manifest.get("encoder_stats").cloned().unwrap_or(J::Null),
        "counts": counts,
        "parse": {
            "modcache_lines": cache_lines.len(),
            "oracle_unparsed": unparsed,
            "rust_parser": "not_implemented (CAP-03, Phase 1)",
        },
        "duplicate_keys": dup_report,
        "unresolved": cx.unresolved,
        "excluded": cx.excluded,
        "hooks": hooks_json,
        "diagnostic_counts": {"error": e, "warning": w, "info": n, "by_code": diag_codes},
        "diagnostics": cx.diags,
    });

    let contents = PackContents {
        symbols: Default::default(),
        trees: TreesSection { trees, latest: Some(latest_sym) },
        items: ItemsSection { bases, uniques, affixes, runes, emotions },
        items_extra,
        skills: SkillsSection { gems, skills, globals },
        skill_details,
        monsters: MonstersSection { minions, spectres },
        world,
        constants,
        config,
        modcache: ModCacheSection { lines: cache_lines },
        hooks: HooksSection { hooks },
        indexes,
        coverage_json: serde_json::to_string(&coverage).unwrap_or_default(),
    };
    let diagnostics = cx.diags.clone();
    let mut contents = contents;
    contents.symbols = cx.i.finish();
    Output { contents, meta, coverage, diagnostics }
}

// ---------------------------------------------------------------------------------------------
// Trees
// ---------------------------------------------------------------------------------------------

// @spec CAP-01#5.3, CAP-01#7
fn compile_tree(cx: &mut Ctx, version: &str, t: &J, jewel_radii: Option<&J>, emotion_words: &BTreeSet<String>) -> (Tree, J) {
    let subject = |x: &str| format!("tree:{version}:{x}");
    // constants
    let c = t.get("constants").cloned().unwrap_or(J::Null);
    let orbit_radii = nums(&c, "orbitRadii");
    let orbit_angles: Vec<Vec<f64>> = arr(&c, "orbitAnglesByOrbit").iter().map(|a| a.as_array().map(|x| x.iter().filter_map(J::as_f64).collect()).unwrap_or_default()).collect();
    let constants = TreeConstants {
        skills_per_orbit: nums(&c, "skillsPerOrbit").into_iter().map(|x| x as u32).collect(),
        pss_centre_inner_radius: f(&c, "PSSCentreInnerRadius").unwrap_or(0.0),
        extra: cx.extra(&c, &["orbitRadii", "orbitAnglesByOrbit", "skillsPerOrbit", "PSSCentreInnerRadius"]),
        orbit_radii: orbit_radii.clone(),
        orbit_angles: orbit_angles.clone(),
    };

    // groups
    let mut groups = Vec::new();
    let mut group_pos: BTreeMap<u32, (f64, f64)> = BTreeMap::new();
    for (id, g) in obj(t, "groups").into_iter().flatten() {
        let Ok(gid) = id.parse::<u32>() else {
            cx.schema_violation(subject(&format!("group {id}")), "non-numeric group id".into());
            continue;
        };
        let (x, y) = (f(g, "x").unwrap_or(0.0), f(g, "y").unwrap_or(0.0));
        group_pos.insert(gid, (x, y));
        groups.push(Group {
            id: gid,
            x,
            y,
            orbits: nums(g, "orbits").into_iter().map(|o| o as u32).collect(),
            nodes: nums(g, "nodes").into_iter().map(|o| o as u32).collect(),
            extra: cx.extra(g, &["x", "y", "orbits", "nodes"]),
        });
    }
    groups.sort_by_key(|g| g.id);

    // nodes
    let node_map = obj(t, "nodes").cloned().unwrap_or_default();
    let mut nodes = Vec::new();
    let mut unresolved_recipes = 0u64;
    for (key, n) in &node_map {
        let hash = n.get("skill").and_then(J::as_u64).map(|h| h as u32);
        let Some(hash) = hash.filter(|h| key.parse::<u32>().ok() == Some(*h)) else {
            cx.schema_violation(subject(key), "node key does not match its skill hash".into());
            continue;
        };
        let classes_start = strs(n, "classesStart");
        let mut flags = 0u32;
        for (k, bit) in [
            ("isNotable", node_flags::NOTABLE),
            ("isKeystone", node_flags::KEYSTONE),
            ("isJewelSocket", node_flags::JEWEL_SOCKET),
            ("isAttribute", node_flags::ATTRIBUTE),
            ("isAscendancyStart", node_flags::ASCENDANCY_START),
            ("isMultipleChoice", node_flags::MULTIPLE_CHOICE),
            ("isMultipleChoiceOption", node_flags::MULTIPLE_CHOICE_OPTION),
            ("isSwitchable", node_flags::SWITCHABLE),
            ("isFreeAllocate", node_flags::FREE_ALLOCATE),
            ("isOnlyImage", node_flags::ONLY_IMAGE),
            ("noRadius", node_flags::NO_RADIUS),
            ("sinister", node_flags::SINISTER),
            ("applyToArmour", node_flags::APPLY_TO_ARMOUR),
            ("containJewelSocket", node_flags::CONTAIN_JEWEL_SOCKET),
        ] {
            if b(n, k) {
                flags |= bit;
            }
        }
        if !classes_start.is_empty() {
            flags |= node_flags::CLASS_START;
        }
        let kind = if flags & node_flags::CLASS_START != 0 {
            NodeKind::ClassStart
        } else if flags & node_flags::ONLY_IMAGE != 0 {
            NodeKind::OnlyImage
        } else if flags & node_flags::ASCENDANCY_START != 0 {
            NodeKind::AscendancyStart
        } else if flags & node_flags::JEWEL_SOCKET != 0 {
            NodeKind::JewelSocket
        } else if flags & node_flags::KEYSTONE != 0 {
            NodeKind::Keystone
        } else if flags & node_flags::NOTABLE != 0 {
            NodeKind::Notable
        } else if flags & node_flags::ATTRIBUTE != 0 {
            NodeKind::Attribute
        } else {
            NodeKind::Normal
        };
        let group = n.get("group").and_then(J::as_u64).map(|g| g as u32);
        let orbit = f(n, "orbit").unwrap_or(0.0) as u32;
        let orbit_index = f(n, "orbitIndex").unwrap_or(0.0) as u32;
        // PassiveTree.lua ProcessNode (scaleImage = 1). libm keeps sin/cos portable (README §5.4).
        let (mut x, mut y, mut angle) = (0.0, 0.0, 0.0);
        match group.and_then(|g| group_pos.get(&g).copied()) {
            Some((gx, gy)) => {
                let a = orbit_angles.get(orbit as usize).and_then(|o| o.get(orbit_index as usize)).copied();
                let r = orbit_radii.get(orbit as usize).copied();
                match (a, r) {
                    (Some(a), Some(r)) => {
                        angle = a;
                        x = gx + libm::sin(a) * r;
                        y = gy - libm::cos(a) * r;
                    }
                    _ => {
                        x = gx;
                        y = gy;
                        cx.diags.push(Diagnostic::warning("data.unresolved_ref", CAP, subject(key), format!("orbit {orbit} / index {orbit_index} is outside the tree's orbit tables; node placed at its group centre")));
                    }
                }
            }
            None => {
                if let Some(g) = group {
                    cx.unresolved(&format!("trees:{version}"), key, "group", &g.to_string());
                    cx.diags.push(Diagnostic::warning("data.unresolved_ref", CAP, subject(key), format!("group {g} does not exist")));
                }
            }
        }
        let recipe = strs(n, "recipe");
        for r in &recipe {
            if !emotion_words.contains(*r) {
                unresolved_recipes += 1;
                cx.unresolved(&format!("trees:{version}"), key, "recipe", r);
                cx.diags.push(Diagnostic::warning("data.unresolved_ref", CAP, subject(key), format!("recipe ingredient '{r}' matches no Liquid Emotion")));
            }
        }
        let mut options = Vec::new();
        match n.get("options") {
            Some(J::Array(a)) => {
                for o in a {
                    options.push(node_option(cx, None, o));
                }
            }
            Some(J::Object(m)) => {
                for (class, o) in m {
                    options.push(node_option(cx, Some(class), o));
                }
            }
            _ => {}
        }
        let connections = arr(n, "connections")
            .iter()
            .filter_map(|c| Some(Connection { id: c.get("id")?.as_u64()? as u32, orbit: c.get("orbit").and_then(J::as_i64).unwrap_or(0) as i32 }))
            .collect();
        let flavour: Vec<&str> = match n.get("flavourText") {
            Some(J::String(x)) => vec![x.as_str()],
            Some(J::Array(a)) => a.iter().filter_map(J::as_str).collect(),
            _ => vec![],
        };
        let stats = strs(n, "stats");
        nodes.push(Node {
            hash,
            name: { let x = s(n, "name").unwrap_or(""); cx.text(x) },
            kind,
            flags,
            stats: cx.texts(&stats),
            ascendancy: cx.osym(s(n, "ascendancyName")),
            group,
            orbit,
            orbit_index,
            x,
            y,
            angle,
            icon: cx.osym(s(n, "icon")),
            string_id: cx.osym(s(n, "stringId")),
            recipe: cx.syms(&recipe),
            classes_start: cx.syms(&classes_start),
            options,
            connections,
            flavour_text: cx.texts(&flavour),
            extra: cx.extra(
                n,
                &[
                    "skill", "name", "stats", "ascendancyName", "group", "orbit", "orbitIndex", "icon", "stringId", "recipe", "classesStart", "options", "connections", "flavourText", "isNotable", "isKeystone",
                    "isJewelSocket", "isAttribute", "isAscendancyStart", "isMultipleChoice", "isMultipleChoiceOption", "isSwitchable", "isFreeAllocate", "isOnlyImage", "noRadius", "sinister", "applyToArmour",
                    "containJewelSocket",
                ],
            ),
        });
    }
    nodes.sort_by_key(|n| n.hash);
    let find = |nodes: &[Node], h: u32| nodes.binary_search_by_key(&h, |n| n.hash).ok();

    // edges (PassiveTree.lua: missing target, OnlyImage and self links skipped; links across
    // ascendancies or touching a class start are graph-only, not drawn)
    let mut edges: Vec<Edge> = Vec::new();
    let mut seen: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut missing_targets: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for n in &nodes {
        for c in &n.connections {
            let Some(oi) = find(&nodes, c.id) else {
                missing_targets.entry(c.id).or_default().push(n.hash);
                continue;
            };
            let o = &nodes[oi];
            if n.kind == NodeKind::OnlyImage || o.kind == NodeKind::OnlyImage || n.hash == o.hash {
                continue;
            }
            let key = (n.hash.min(o.hash), n.hash.max(o.hash));
            if !seen.insert(key) {
                continue;
            }
            let hidden = n.ascendancy != o.ascendancy || !n.classes_start.is_empty() || !o.classes_start.is_empty();
            let mut kind = if hidden { EdgeKind::Hidden } else { EdgeKind::Line };
            let mut arc = None;
            if !hidden && c.orbit != 0 {
                if let Some(&r) = orbit_radii.get(c.orbit.unsigned_abs() as usize) {
                    arc = arc_for(n, o, r, c.orbit);
                    if arc.is_some() {
                        kind = EdgeKind::Arc;
                    }
                }
            }
            edges.push(Edge { a: n.hash, b: o.hash, orbit: c.orbit, kind, arc });
        }
    }
    edges.sort_by_key(|e| (e.a.min(e.b), e.a.max(e.b)));
    for (target, from) in &missing_targets {
        for f in from {
            cx.unresolved(&format!("trees:{version}"), &f.to_string(), "connections", &target.to_string());
        }
        cx.diags.push(
            Diagnostic::warning("data.unresolved_ref", CAP, subject(&target.to_string()), format!("node {target} is referenced by {} connection(s) but does not exist in tree {version}", from.len()))
                .with_data(json!({"referenced_by": from})),
        );
    }

    // jewel slots
    let jewel_slots: Vec<u32> = nums(t, "jewelSlots").into_iter().map(|x| x as u32).collect();
    let mut missing_slots = Vec::new();
    for (i, s) in jewel_slots.iter().enumerate() {
        if find(&nodes, *s).is_none() {
            missing_slots.push(json!({"index": i, "node": s}));
            cx.unresolved(&format!("trees:{version}"), &format!("jewelSlots[{i}]"), "jewelSlots", &s.to_string());
        }
    }
    if !missing_slots.is_empty() {
        cx.diags.push(
            Diagnostic::warning("data.unresolved_ref", CAP, subject("jewelSlots"), format!("{} of {} jewel slots name nodes absent from tree {version}; GGG jewels at those indexes report import.unknown_jewel_socket", missing_slots.len(), jewel_slots.len()))
                .with_data(json!({"missing": missing_slots})),
        );
    }

    // classes
    let mut classes = Vec::new();
    let mut asc_total = 0;
    for (ci, cl) in arr(t, "classes").iter().enumerate() {
        let Some(name) = s(cl, "name") else {
            cx.schema_violation(subject(&format!("classes[{ci}]")), "class without name".into());
            continue;
        };
        let ascendancies: Vec<Ascendancy> = arr(cl, "ascendancies")
            .iter()
            .enumerate()
            .map(|(ai, a)| Ascendancy {
                index: ai as u32 + 1,
                id: { let x = s(a, "id").or(s(a, "name")).unwrap_or(""); cx.sym(x) },
                name: { let x = s(a, "name").or(s(a, "id")).unwrap_or(""); cx.sym(x) },
                internal_id: cx.osym(s(a, "internalId")),
                extra: cx.extra(a, &["id", "name", "internalId"]),
            })
            .collect();
        asc_total += ascendancies.len();
        let start_node = nodes.iter().find(|n| n.classes_start.iter().any(|&c| cx.i.get(c) == name)).map(|n| n.hash);
        classes.push(Class {
            index: ci as u32,
            name: cx.sym(name),
            integer_id: f(cl, "integerId").unwrap_or(ci as f64) as u32,
            base_str: f(cl, "base_str").unwrap_or(0.0),
            base_dex: f(cl, "base_dex").unwrap_or(0.0),
            base_int: f(cl, "base_int").unwrap_or(0.0),
            ascendancies,
            start_node,
            extra: cx.extra(cl, &["name", "integerId", "base_str", "base_dex", "base_int", "ascendancies"]),
        });
    }

    // jewel radii: newest data.jewelRadii entry <= version
    let mut radii = Vec::new();
    if let Some(m) = jewel_radii.and_then(J::as_object) {
        if let Some((_, list)) = m.iter().filter(|(k, _)| k.as_str() <= version).max_by(|a, b| a.0.cmp(b.0)) {
            for r in list.as_array().into_iter().flatten() {
                radii.push(JewelRadius {
                    label: { let x = s(r, "label").unwrap_or(""); cx.sym(x) },
                    inner: f(r, "inner").unwrap_or(0.0),
                    outer: f(r, "outer").unwrap_or(0.0),
                    extra: cx.extra(r, &["label", "inner", "outer"]),
                });
            }
        }
    }

    let bounds = Bounds { min_x: f(t, "min_x").unwrap_or(0.0), min_y: f(t, "min_y").unwrap_or(0.0), max_x: f(t, "max_x").unwrap_or(0.0), max_y: f(t, "max_y").unwrap_or(0.0) };
    let count_kind = |k: NodeKind| nodes.iter().filter(|n| n.kind == k).count();
    let counts = json!({
        "nodes": nodes.len(),
        "groups": groups.len(),
        "edges": edges.len(),
        "edges_line": edges.iter().filter(|e| e.kind == EdgeKind::Line).count(),
        "edges_arc": edges.iter().filter(|e| e.kind == EdgeKind::Arc).count(),
        "edges_hidden": edges.iter().filter(|e| e.kind == EdgeKind::Hidden).count(),
        "jewel_slots": jewel_slots.len(),
        "jewel_slots_unresolved": missing_slots.len(),
        "classes": classes.len(),
        "ascendancies": asc_total,
        "notables": nodes.iter().filter(|n| n.has(node_flags::NOTABLE)).count(),
        "keystones": count_kind(NodeKind::Keystone),
        "jewel_socket_nodes": nodes.iter().filter(|n| n.has(node_flags::JEWEL_SOCKET)).count(),
        "attribute_nodes": nodes.iter().filter(|n| n.has(node_flags::ATTRIBUTE)).count(),
        "ascendancy_nodes": nodes.iter().filter(|n| n.ascendancy.is_some()).count(),
        "notables_with_recipe": nodes.iter().filter(|n| !n.recipe.is_empty()).count(),
        "unresolved_connection_targets": missing_targets.len(),
        "unresolved_recipe_ingredients": unresolved_recipes,
        "radii": radii.len(),
    });
    let tree = Tree {
        version: cx.sym(version),
        nodes,
        groups,
        edges,
        jewel_slots,
        classes,
        radii,
        constants,
        bounds,
        extra: cx.extra(t, &["classes", "constants", "groups", "jewelSlots", "nodes", "min_x", "min_y", "max_x", "max_y"]),
    };
    (tree, counts)
}

// @spec CAP-01#5.3
fn node_option(cx: &mut Ctx, class: Option<&str>, o: &J) -> NodeOption {
    let stats = strs(o, "stats");
    NodeOption {
        id: o.get("id").and_then(J::as_u64).unwrap_or(0) as u32,
        class_name: cx.osym(class),
        name: { let x = s(o, "name").unwrap_or(""); cx.text(x) },
        icon: cx.osym(s(o, "icon")),
        stats: cx.texts(&stats),
        extra: cx.extra(o, &["id", "name", "icon", "stats"]),
    }
}

/// Arc geometry exactly as PassiveTree.lua `BuildConnector` computes it.
// @spec CAP-01#5.3
fn arc_for(n1: &Node, n2: &Node, r: f64, orbit: i32) -> Option<Arc> {
    let (dx, dy) = (n2.x - n1.x, n2.y - n1.y);
    let dist = libm::sqrt(dx * dx + dy * dy);
    // `partial_cmp` keeps the NaN semantics of `!(dist < 2r)`: a NaN distance yields no arc.
    if dist.partial_cmp(&(r * 2.0)) != Some(std::cmp::Ordering::Less) || dist == 0.0 {
        return None;
    }
    let sign = if orbit > 0 { 1.0 } else { -1.0 };
    let perp = libm::sqrt(r * r - (dist * dist) / 4.0) * sign;
    let cx = n1.x + dx / 2.0 + perp * (dy / dist);
    let cy = n1.y + dy / 2.0 - perp * (dx / dist);
    let mut a1 = libm::atan2(n1.y - cy, n1.x - cx);
    let mut a2 = libm::atan2(n2.y - cy, n2.x - cx);
    if a1 > a2 {
        std::mem::swap(&mut a1, &mut a2);
    }
    if a2 - a1 >= std::f64::consts::PI {
        std::mem::swap(&mut a1, &mut a2);
    }
    Some(Arc { cx, cy, r, from_angle: a1, to_angle: a2 })
}

// ---------------------------------------------------------------------------------------------
// Uniques
// ---------------------------------------------------------------------------------------------

const UNIQUE_META_KEYS: [&str; 34] = [
    "League", "Source", "Requires Level", "LevelReq", "Variant", "Selected Variant", "Has Alt Variant", "Has Alt Variant Two", "Has Alt Variant Three", "Has Alt Variant Four",
    "Has Alt Variant Five", "Selected Alt Variant", "Selected Alt Variant Two", "Selected Alt Variant Three", "Selected Alt Variant Four", "Selected Alt Variant Five", "Radius", "Limited to",
    "Sockets", "Rune", "Item Level", "Quality", "Requires Class", "Charm Slots", "Spirit", "Unique ID", "Version", "Selected Version", "Base Variant", "Selected Base Variant",
    "Talisman Tier", "Unreleased", "Allow Duplicate Variants", "Selected Variant Group",
];
const UNIQUE_FLAG_LINES: [&str; 5] = ["Corrupted", "Twice Corrupted", "Sanctified", "Mirrored", "Unreleased"];

/// Strip leading `{variant:..}` / `{tags:..}` style prefixes from a PoB item line.
// @spec CAP-01#5.3
fn strip_brace_prefixes(line: &str) -> &str {
    let mut l = line;
    while l.starts_with('{') {
        match l.find('}') {
            Some(i) => l = &l[i + 1..],
            None => break,
        }
    }
    l
}

// @spec CAP-01#5.3
fn parse_unique(cx: &mut Ctx, file: &str, ordinal: u32, text: &str, base_names: &BTreeSet<String>) -> Option<Unique> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).filter(|l| !l.trim().is_empty()).collect();
    if lines.len() < 2 {
        return None;
    }
    let name = lines[0].trim();
    // Base line: the first header line that names a loaded base, possibly behind a
    // `{variant:..}` prefix (variant-dependent bases); every such line is a base line.
    let header_end = lines.iter().position(|l| l.starts_with("Implicits: ")).unwrap_or(lines.len());
    let mut base: Option<&str> = None;
    let mut base_lines: BTreeSet<usize> = BTreeSet::new();
    for (i, line) in lines.iter().enumerate().take(header_end).skip(1) {
        let stripped = strip_brace_prefixes(line).trim();
        if base_names.contains(stripped) {
            base_lines.insert(i);
            base.get_or_insert(stripped);
        }
    }
    let base_resolved = base.is_some();
    let base = base.unwrap_or_else(|| {
        base_lines.insert(1);
        lines[1].trim()
    });
    let mut variants = Vec::new();
    let mut meta = Vec::new();
    let mut mod_lines = Vec::new();
    let mut implicits = 0u32;
    let mut in_mods = false;
    for (i, line) in lines.iter().enumerate().skip(1) {
        if base_lines.contains(&i) {
            if line.trim() != base {
                meta.push((cx.sym("Base Line"), cx.sym(line.trim())));
            }
            continue;
        }
        if !in_mods {
            if let Some(n) = line.strip_prefix("Implicits: ") {
                implicits = n.trim().parse().unwrap_or(0);
                in_mods = true;
                continue;
            }
            if let Some(lvl) = line.strip_prefix("Requires Level ") {
                meta.push((cx.sym("Requires Level"), cx.sym(lvl.trim())));
                continue;
            }
            if let Some((k, v)) = line.split_once(": ") {
                if UNIQUE_META_KEYS.contains(&k) {
                    if k == "Variant" {
                        variants.push(cx.sym(v.trim()));
                    } else {
                        meta.push((cx.sym(k), cx.sym(v.trim())));
                    }
                    continue;
                }
            }
        }
        if UNIQUE_FLAG_LINES.contains(&line.trim()) {
            meta.push((cx.sym(line.trim()), cx.sym("true")));
            continue;
        }
        mod_lines.push(cx.text(line));
    }
    if !base_resolved {
        cx.unresolved("uniques", &format!("{name}#{file}:{ordinal}"), "base", base);
        cx.diags.push(Diagnostic::warning("data.unresolved_ref", CAP, format!("uniques:{name}"), format!("unique {name} names base '{base}', which is not a loaded base")).at(format!("Data/Uniques/{file}.lua[{ordinal}]")));
    }
    Some(Unique {
        name: cx.sym(name),
        base: cx.sym(base),
        base_resolved,
        file: cx.sym(file),
        ordinal,
        variants,
        meta,
        implicits,
        lines: mod_lines,
    })
}

// ---------------------------------------------------------------------------------------------
// Indexes
// ---------------------------------------------------------------------------------------------

// @spec CAP-01#5.4
fn sorted_index(cx: &Ctx, mut v: Vec<(Sym, u32)>) -> NameIndex {
    v.sort_by(|a, b| (cx.i.get(a.0), a.1).cmp(&(cx.i.get(b.0), b.1)));
    v.dedup();
    v
}

// @spec CAP-01#5.4
fn build_indexes(cx: &mut Ctx, trees: &[Tree], gems: &[Gem], uniques: &[Unique], spectres: &[Monster], minions: &[Monster], options: &[ConfigOption]) -> IndexesSection {
    let mut ix = IndexesSection::default();
    for t in trees {
        let mut v = Vec::new();
        for (i, n) in t.nodes.iter().enumerate() {
            let k = fold_key(cx.i.get(n.name));
            if !k.is_empty() {
                v.push((cx.sym(&k), i as u32));
            }
        }
        ix.trees.push(TreeIndex { node_by_name: sorted_index(cx, v) });
    }
    let (mut by_name, mut by_variant, mut by_skill, mut by_base) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (i, g) in gems.iter().enumerate() {
        let i = i as u32;
        let name = cx.i.get(g.name).to_owned();
        by_name.push((cx.sym(&fold_key(&name)), i));
        by_variant.push((g.variant_id, i));
        by_skill.push((g.granted_effect_id, i));
        // Modules/Data.lua setupGem: supports (except SupportBarrage) get a " Support" suffix.
        let mut base = name.clone();
        if g.support && cx.i.get(g.granted_effect_id) != "SupportBarrage" {
            base.push_str(" Support");
        }
        by_base.push((cx.sym(&fold_key(&base)), i));
        if let Some(btn) = g.base_type_name {
            let btn = cx.i.get(btn).to_owned();
            if btn != base {
                by_base.push((cx.sym(&fold_key(&btn)), i));
            }
        }
    }
    ix.gem_by_name = sorted_index(cx, by_name);
    ix.gem_by_variant = sorted_index(cx, by_variant);
    ix.gem_by_skill = sorted_index(cx, by_skill);
    ix.gem_by_base_name = sorted_index(cx, by_base);
    // PoB's gemForBaseName keeps one gem per key (hash-order dependent); report collisions.
    let mut last: Option<Sym> = None;
    let mut collisions: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for w in ix.gem_by_base_name.windows(2) {
        if w[0].0 == w[1].0 {
            let e = collisions.entry(cx.i.get(w[0].0).to_owned()).or_default();
            if last != Some(w[0].0) {
                e.push(cx.i.get(gems[w[0].1 as usize].id).to_owned());
            }
            e.push(cx.i.get(gems[w[1].1 as usize].id).to_owned());
            last = Some(w[0].0);
        }
    }
    for (k, ids) in collisions {
        cx.diags.push(
            Diagnostic::info("data.ambiguous_name", CAP, format!("gems:{k}"), format!("gem base name '{k}' maps to {} gems; lookups pick the first by gem id deterministically", ids.len()))
                .with_data(json!({"gems": ids})),
        );
    }
    let v: Vec<(Sym, u32)> = uniques.iter().enumerate().map(|(i, u)| { let k = fold_key(cx.i.get(u.name)); (cx.sym(&k), i as u32) }).collect();
    ix.unique_by_name = sorted_index(cx, v);
    let v: Vec<(Sym, u32)> = spectres.iter().enumerate().map(|(i, m)| { let k = fold_key(cx.i.get(m.name)); (cx.sym(&k), i as u32) }).collect();
    ix.spectre_by_name = sorted_index(cx, v);
    let v: Vec<(Sym, u32)> = minions.iter().enumerate().map(|(i, m)| { let k = fold_key(cx.i.get(m.name)); (cx.sym(&k), i as u32) }).collect();
    ix.minion_by_name = sorted_index(cx, v);
    let v: Vec<(Sym, u32)> = options.iter().enumerate().filter_map(|(i, o)| o.var.map(|v| (v, i as u32))).collect();
    ix.config_by_var = sorted_index(cx, v);
    ix
}
