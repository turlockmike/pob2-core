//! ModDB query engine tests (CAP-03 §5): Sum/More/Flag/Override/List/Max/Tabulate/val, PoB2
//! `More` layer rounding and `highPrecisionMods` flooring, `ScaleAddMod` rounding, every
//! `EvalMod` tag predicate/scaler, source-prefix filtering and a seeded property test against a
//! reference model.

use std::collections::BTreeMap;

use pob2_mods::round;
use pob2_mods::{
    source_prefix, ActorCtx, GemInfo, HighPrecisionMods, ItemInfo, KeywordFlags, ListPayload, Lit, LitTable, Mod, ModDB, ModFlags,
    ModKind, ModValue, QueryConfig, ReadTrace, Source, SourceId, SourceTable, StatGroup, Tag, TagKind,
};

// ------------------------------------------------------------------ helpers

/// Numeric mod.
// @spec CAP-03#4.1
fn n(name: &str, kind: ModKind, v: f64) -> Mod {
    Mod::num(name, kind, v)
}

/// Root DB holding `mods` in order.
// @spec CAP-03#5
fn db_of(mods: Vec<Mod>) -> ModDB<'static> {
    let mut db = ModDB::new();
    db.add_list(mods);
    db
}

/// Empty query config.
// @spec CAP-03#5
fn cfg() -> QueryConfig<'static> {
    QueryConfig::new()
}

/// Lua array table of `items`.
// @spec CAP-03#4.2
fn arr(items: &[Lit]) -> Lit {
    Lit::Table(LitTable { seq: items.to_vec(), map: BTreeMap::new() })
}

/// Lua array of strings.
// @spec CAP-03#4.2
fn strs(items: &[&str]) -> Lit {
    arr(&items.iter().map(|s| Lit::Str((*s).to_string())).collect::<Vec<_>>())
}

/// `Damage INC 10` carrying `tag`, summed under `cfg` on `db` (10 when the tag passes).
// @spec CAP-03#4.2
fn passes(db: &ModDB<'_>, tag: Tag, cfg: &QueryConfig<'_>) -> bool {
    let probe = db_overlay_sum(db, n("Probe", ModKind::Inc, 10.0).tag(tag), cfg);
    assert!(probe == 0.0 || probe == 10.0, "unscaled probe expected, got {probe}");
    probe == 10.0
}

/// Sum of `m` evaluated with `db` as the queried store (via a one-mod overlay).
// @spec CAP-03#4.2, CAP-03#5
fn db_overlay_sum(db: &ModDB<'_>, m: Mod, cfg: &QueryConfig<'_>) -> f64 {
    let kind = m.kind.clone();
    let name = m.name.clone();
    let mut top = ModDB::with_parent(db);
    top.add_mod(m);
    top.sum(kind, cfg, &[name.as_str()])
}

/// Evaluated numeric value of `m` on `db` (`None` when a predicate fails).
// @spec CAP-03#4.2
fn eval_num(db: &ModDB<'_>, m: &Mod, cfg: &QueryConfig<'_>) -> Option<f64> {
    db.eval_mod(m, cfg).and_then(|v| v.as_f64())
}

// ------------------------------------------------------------------ Sum / layering

// @spec CAP-03#5
#[test]
fn sum_adds_matching_kind_over_own_layer_and_parent_chain() {
    let root = db_of(vec![
        n("Life", ModKind::Base, 100.0),
        n("Life", ModKind::Inc, 10.0),
        n("Life", ModKind::Base, 50.0).with_flags(ModFlags::ATTACK),
        n("Mana", ModKind::Base, 7.0),
        Mod::new("Life", ModKind::Other("CHANCE".into()), ModValue::Number(99.0)),
    ]);
    let mut child = ModDB::with_parent(&root);
    child.add_mod(n("Life", ModKind::Base, 5.0));
    child.add_mod(n("Life", ModKind::Inc, 20.0));
    assert_eq!(child.sum(ModKind::Base, &cfg(), &["Life"]), 105.0);
    assert_eq!(child.sum(ModKind::Inc, &cfg(), &["Life"]), 30.0);
    let atk = cfg().with_flags(ModFlags::ATTACK | ModFlags::HIT);
    assert_eq!(child.sum(ModKind::Base, &atk, &["Life"]), 155.0);
    assert_eq!(child.sum(ModKind::Base, &cfg(), &["Life", "Mana"]), 112.0);
    assert_eq!(child.sum(ModKind::Base, &cfg(), &["Nothing"]), 0.0);
    assert_eq!(child.sum(ModKind::Other("CHANCE".into()), &cfg(), &["Life"]), 99.0);
    assert_eq!(root.sum(ModKind::Base, &cfg(), &["Life"]), 100.0, "overlay never mutates the parent");
    assert_eq!((child.len(), root.len(), child.is_empty()), (2, 5, false));
    assert!(child.parent().is_some() && root.parent().is_none());
    assert_eq!(root.names().collect::<Vec<_>>(), vec!["Life", "Mana"]);
    assert_eq!(root.mods("Life").len(), 4);
    assert!(ModDB::default().is_empty());
}

// @spec CAP-03#4.1, CAP-03#5
#[test]
fn mod_flags_need_superset_and_keywords_match_any_or_all() {
    let db = db_of(vec![
        n("Damage", ModKind::Inc, 1.0).with_flags(ModFlags::SPELL | ModFlags::AREA),
        n("Damage", ModKind::Inc, 2.0).with_keywords(KeywordFlags::FIRE | KeywordFlags::COLD),
        n("Damage", ModKind::Inc, 4.0).with_keywords(KeywordFlags::FIRE | KeywordFlags::SPELL | KeywordFlags::MATCH_ALL),
        n("Damage", ModKind::Inc, 8.0),
    ]);
    let q = |f: ModFlags, k: KeywordFlags| db.sum(ModKind::Inc, &cfg().with_flags(f).with_keywords(k), &["Damage"]);
    assert_eq!(q(ModFlags::NONE, KeywordFlags::NONE), 8.0);
    assert_eq!(q(ModFlags::SPELL, KeywordFlags::NONE), 8.0, "SPELL alone is not ⊇ SPELL|AREA");
    assert_eq!(q(ModFlags::SPELL | ModFlags::AREA | ModFlags::HIT, KeywordFlags::NONE), 9.0);
    assert_eq!(q(ModFlags::NONE, KeywordFlags::COLD), 10.0);
    assert_eq!(q(ModFlags::NONE, KeywordFlags::FIRE), 10.0, "MatchAll needs FIRE and SPELL");
    assert_eq!(q(ModFlags::NONE, KeywordFlags::FIRE | KeywordFlags::SPELL), 14.0);
    assert!(db.has_mod(ModKind::Inc, &cfg(), &["Damage"]));
    assert!(!db.has_mod(ModKind::More, &cfg(), &["Damage"]));
}

// ------------------------------------------------------------------ More rounding

// @spec CAP-03#5, CAP-03#2.1
#[test]
fn more_rounds_each_layer_to_two_decimals_and_multiplies_parent() {
    let root = db_of(vec![n("Damage", ModKind::More, 33.0), n("Damage", ModKind::More, 33.0)]);
    assert_eq!(root.more(&cfg(), &["Damage"]), 1.77, "1.33 * 1.33 = 1.7689 rounds to 1.77");
    let mut child = ModDB::with_parent(&root);
    child.add_mod(n("Damage", ModKind::More, 15.0));
    let got = child.more(&cfg(), &["Damage"]);
    assert_eq!(got, 1.15 * 1.77);
    assert_ne!(got, 1.15 * 1.33 * 1.33, "rounding happens per layer, not on the whole product");
    let mut grandchild = ModDB::with_parent(&child);
    grandchild.add_mod(n("Damage", ModKind::More, 0.5));
    assert_eq!(grandchild.more(&cfg(), &["Damage"]), 1.0 * (1.15 * 1.77), "round(1.005, 2) == 1 (binary64)");
    assert_eq!(ModDB::new().more(&cfg(), &["Damage"]), 1.0);
}

// @spec CAP-03#5
#[test]
fn more_multi_name_rounds_per_name_within_a_layer() {
    let db = db_of(vec![
        n("Damage", ModKind::More, 33.0),
        n("Damage", ModKind::More, 33.0),
        n("FireDamage", ModKind::More, 33.0),
        n("FireDamage", ModKind::More, 33.0),
    ]);
    assert_eq!(db.more(&cfg(), &["Damage", "FireDamage"]), 1.77 * 1.77);
    assert_eq!(db.more(&cfg(), &["Damage", "Missing", "FireDamage"]), 1.77 * 1.77);
}

// @spec CAP-03#5
#[test]
fn negative_more_is_less_with_the_same_rounding() {
    let less = db_of(vec![n("Damage", ModKind::More, -10.0), n("Damage", ModKind::More, -10.0)]);
    assert_eq!(less.more(&cfg(), &["Damage"]), 0.81);
    let less33 = db_of(vec![n("Damage", ModKind::More, -33.0), n("Damage", ModKind::More, -33.0)]);
    assert_eq!(less33.more(&cfg(), &["Damage"]), 0.45, "0.4489 rounds to 0.45");
    let mixed = db_of(vec![n("Damage", ModKind::More, 50.0), n("Damage", ModKind::More, -50.0)]);
    assert_eq!(mixed.more(&cfg(), &["Damage"]), 0.75);
    let zero = db_of(vec![n("Damage", ModKind::More, -100.0), n("Damage", ModKind::More, 40.0)]);
    assert_eq!(zero.more(&cfg(), &["Damage"]), 0.0);
}

// @spec CAP-03#5
#[test]
fn high_precision_more_floors_and_precision_sticks_across_names() {
    let v = 33.33333;
    let db = db_of(vec![n("SupportManaMultiplier", ModKind::More, v), n("Damage", ModKind::More, v), n("CritChance", ModKind::More, v)]);
    assert_eq!(db.more(&cfg(), &["SupportManaMultiplier"]), 1.3333, "floored to 4 decimals");
    assert_eq!(db.more(&cfg(), &["Damage"]), 1.33);
    assert_eq!(db.more(&cfg(), &["CritChance"]), 1.33, "CritChance is high precision for BASE only");
    let m = 1.0 + v / 100.0;
    assert_eq!(db.more(&cfg(), &["SupportManaMultiplier", "Damage"]), round::floor_to(1.3333 * m, 4));
    assert_eq!(db.more(&cfg(), &["Damage", "SupportManaMultiplier"]), round::floor_to(1.33 * m, 4));

    let mut plain = db_of(vec![n("SupportManaMultiplier", ModKind::More, v)]);
    plain.high_precision_mods = std::sync::Arc::new(HighPrecisionMods::empty()).into();
    assert_eq!(plain.more(&cfg(), &["SupportManaMultiplier"]), 1.33);
    let mut custom = db_of(vec![n("Damage", ModKind::More, v)]);
    custom.high_precision_mods = std::sync::Arc::new(HighPrecisionMods::from_pairs([("Damage", "MORE", 3)], 1)).into();
    assert_eq!(custom.more(&cfg(), &["Damage"]), 1.333);
    let child = ModDB::with_parent(&custom);
    assert_eq!(child.high_precision_mods.get("Damage", &ModKind::More), Some(3), "overlays share the table");

    let hp = HighPrecisionMods::pob2_default();
    assert_eq!(hp.get("CritChance", &ModKind::Base), Some(2));
    assert_eq!(hp.get("ReservationMultiplier", &ModKind::More), Some(4));
    assert_eq!(hp.get("CritChance", &ModKind::More), None);
    assert_eq!(hp.default_precision, 1);
    let mut hp2 = HighPrecisionMods::empty();
    hp2.insert("X", ModKind::Base, 1);
    hp2.insert("X", ModKind::Base, 3);
    assert_eq!(hp2.get("X", &ModKind::Base), Some(3));
}

// ------------------------------------------------------------------ Flag / Override / List / Max

// @spec CAP-03#5
#[test]
fn flag_is_any_truthy_flag_own_layer_then_parent() {
    let root = db_of(vec![Mod::flag("Onslaught")]);
    let mut child = ModDB::with_parent(&root);
    child.add_mod(Mod::new("CannotLeech", ModKind::Flag, ModValue::Bool(false)));
    child.add_mod(Mod::flag("Fortified").tag(Tag::condition("Fortify")));
    assert!(child.flag(&cfg(), &["Onslaught"]));
    assert!(!child.flag(&cfg(), &["CannotLeech"]));
    assert!(!child.flag(&cfg(), &["Fortified"]));
    child.set_condition("Fortify", true);
    assert!(child.flag(&cfg(), &["Fortified"]));
    assert!(child.flag(&cfg(), &["Nope", "Onslaught"]));
    assert!(!root.flag(&cfg(), &["Fortified"]));
    let zero = db_of(vec![Mod::new("Z", ModKind::Flag, ModValue::Number(0.0))]);
    assert!(zero.flag(&cfg(), &["Z"]), "Lua: 0 is truthy");
}

// @spec CAP-03#5
#[test]
fn override_takes_first_match_child_before_parent() {
    let root = db_of(vec![n("FireResist", ModKind::Override, 75.0)]);
    let mut child = ModDB::with_parent(&root);
    assert_eq!(child.override_val(&cfg(), &["FireResist"]), Some(ModValue::Number(75.0)));
    child.add_mod(n("FireResist", ModKind::Override, 30.0).tag(Tag::condition("Never")));
    child.add_mod(n("FireResist", ModKind::Override, 0.0));
    child.add_mod(n("FireResist", ModKind::Override, 50.0));
    assert_eq!(child.override_val(&cfg(), &["FireResist"]), Some(ModValue::Number(0.0)), "0 is truthy, first wins");
    child.set_condition("Never", true);
    assert_eq!(child.override_val(&cfg(), &["FireResist"]), Some(ModValue::Number(30.0)));
    assert_eq!(child.override_val(&cfg(), &["ColdResist"]), None);
    let falsy = db_of(vec![Mod::new("X", ModKind::Override, ModValue::Bool(false)), n("X", ModKind::Override, 2.0)]);
    assert_eq!(falsy.override_val(&cfg(), &["X"]), Some(ModValue::Number(2.0)));
}

// @spec CAP-03#5
#[test]
fn list_keeps_insertion_order_child_first_and_skips_falsy() {
    let s = |x: &str| ModValue::Str(x.to_string());
    let root = db_of(vec![Mod::new("GrantedPassive", ModKind::List, s("root-a"))]);
    let mut child = ModDB::with_parent(&root);
    child.add_mod(Mod::new("GrantedPassive", ModKind::List, s("b")));
    child.add_mod(Mod::new("GrantedPassive", ModKind::List, ModValue::Bool(false)));
    child.add_mod(Mod::new("GrantedPassive", ModKind::List, s("gated")).tag(Tag::condition("Gate")));
    child.add_mod(Mod::new("GrantedPassive", ModKind::List, s("c")));
    child.add_mod(Mod::new("Other", ModKind::List, s("d")));
    assert_eq!(child.list(&cfg(), &["GrantedPassive"]), vec![s("b"), s("c"), s("root-a")]);
    assert_eq!(child.list(&cfg(), &["Other", "GrantedPassive"]), vec![s("d"), s("b"), s("c"), s("root-a")]);
    child.set_condition("Gate", true);
    assert_eq!(child.list(&cfg(), &["GrantedPassive"]), vec![s("b"), s("gated"), s("c"), s("root-a")]);
}

// @spec CAP-03#5
#[test]
fn max_returns_largest_positive_or_none() {
    let root = db_of(vec![n("CharmLimit", ModKind::Max, 5.0), n("CharmLimit", ModKind::Max, 12.0)]);
    let mut child = ModDB::with_parent(&root);
    child.add_mod(n("CharmLimit", ModKind::Max, 7.0));
    assert_eq!(child.max_val(&cfg(), &["CharmLimit"]), Some(12.0));
    child.add_mod(n("CharmLimit", ModKind::Max, 20.0).tag(Tag::condition("Big")));
    assert_eq!(child.max_val(&cfg(), &["CharmLimit"]), Some(12.0));
    child.set_condition("Big", true);
    assert_eq!(child.max_val(&cfg(), &["CharmLimit"]), Some(20.0));
    let neg = db_of(vec![n("M", ModKind::Max, -3.0), n("M", ModKind::Max, 0.0)]);
    assert_eq!(neg.max_val(&cfg(), &["M"]), None, "PoB only keeps values > 0");
    assert_eq!(ModDB::new().max_val(&cfg(), &["M"]), None);
}

// ------------------------------------------------------------------ Tabulate / val

// @spec CAP-03#5, CAP-03#4.3
#[test]
fn tabulate_returns_value_mod_and_source_rows() {
    let mut st = SourceTable::new();
    let tree = st.intern(Source::Tree { node: 7 });
    let item = st.intern(Source::Item { slot: "Helmet".into(), item_id: 1, section: 0, line: 2 });
    let mut root = db_of(vec![n("Life", ModKind::Inc, 8.0).with_source(tree)]);
    root.set_multiplier("Stacks", 3.0);
    let mut child = ModDB::with_parent(&root);
    child.add_mod(n("Life", ModKind::Inc, 10.0).with_source(item));
    child.add_mod(n("Life", ModKind::Inc, 0.0).with_source(item));
    child.add_mod(n("Life", ModKind::Override, 0.0).with_source(item));
    child.add_mod(n("Life", ModKind::Base, 4.0).tag(Tag::new(TagKind::Multiplier).with("var", "Stacks")));
    let inc = child.tabulate(Some(ModKind::Inc), &cfg(), &["Life"]);
    let vals: Vec<(f64, SourceId)> = inc.iter().map(|r| (r.value.as_f64().unwrap(), r.source)).collect();
    assert_eq!(vals, vec![(10.0, item), (8.0, tree)], "zero INC dropped; child rows before parent rows");
    assert!(std::ptr::eq(inc[1].modifier, &root.mods("Life")[0]), "rows borrow the stored mod");
    assert_eq!(st.get(inc[0].source).unwrap().label(), "Item:1:Helmet:0:2");
    let all = child.tabulate(None, &cfg(), &["Life"]);
    let kinds: Vec<(&str, f64)> = all.iter().map(|r| (r.modifier.kind.as_str(), r.value.as_f64().unwrap())).collect();
    assert_eq!(kinds, vec![("INC", 10.0), ("OVERRIDE", 0.0), ("BASE", 12.0), ("INC", 8.0)]);
}

// @spec CAP-03#5
#[test]
fn val_is_base_times_inc_times_more_and_zero_without_base() {
    let db = db_of(vec![n("Life", ModKind::Base, 100.0), n("Life", ModKind::Inc, 50.0), n("Life", ModKind::More, 20.0)]);
    assert_eq!(db.val(&cfg(), "Life"), 100.0 * (1.5 * 1.2), "calcLib.val operation order");
    assert_eq!(db.mod_mult(&cfg(), &["Life"]), 1.5 * 1.2);
    let no_base = db_of(vec![n("Armour", ModKind::Inc, 300.0), n("Armour", ModKind::More, 50.0)]);
    assert_eq!(no_base.val(&cfg(), "Armour"), 0.0);
    assert_eq!(no_base.mod_mult(&cfg(), &["Armour"]), 4.0 * 1.5);
    let neg = db_of(vec![n("Mana", ModKind::Base, 931.0), n("Mana", ModKind::Inc, -2.0)]);
    assert_eq!(neg.val(&cfg(), "Mana"), 931.0 * ((1.0 + -2.0 / 100.0) * 1.0));
}

// ------------------------------------------------------------------ scaled insertion

// @spec CAP-03#5
#[test]
fn scaled_insert_truncates_after_two_decimal_round() {
    let mut db = ModDB::new();
    db.scaled_insert(&[n("Life", ModKind::Base, 100.0), n("Mana", ModKind::Base, 15.0), n("ES", ModKind::Base, -15.0)], 0.29, None);
    assert_eq!(100.0 * 0.29, 28.999999999999996);
    assert_eq!(db.mods("Life")[0].number(), Some(29.0), "round(v*s, 2) before truncation");
    assert_eq!(db.mods("Mana")[0].number(), Some(4.0), "4.35 truncates");
    assert_eq!(db.mods("ES")[0].number(), Some(-4.0), "truncation is toward zero");
    let mut half = ModDB::new();
    half.scaled_insert(&[n("Mana", ModKind::Base, 15.0)], 0.5, None);
    assert_eq!(half.mods("Mana")[0].number(), Some(7.0));
    let mut near = ModDB::new();
    near.scaled_insert_with(&[n("Mana", ModKind::Base, 15.0), n("ES", ModKind::Base, -15.0)], 0.5, true, None);
    assert_eq!(near.mods("Mana")[0].number(), Some(8.0));
    assert_eq!(near.mods("ES")[0].number(), Some(-8.0), "roundSymmetric: half away from zero");
}

// @spec CAP-03#5
#[test]
fn scaled_insert_high_precision_default_precision_unscalable_and_unit_scale() {
    let mut db = ModDB::new();
    db.scaled_insert(
        &[
            n("CritChance", ModKind::Base, 5.0),
            n("Damage", ModKind::Inc, 2.5),
            n("LifeRegen", ModKind::Base, 10.0),
            n("Spirit", ModKind::Base, 30.0).tag(Tag::new(TagKind::GlobalEffect).with("unscalable", true)),
        ],
        0.333,
        None,
    );
    assert_eq!(db.mods("CritChance")[0].number(), Some(round::floor_to(5.0 * 0.333, 2)));
    assert_eq!(db.mods("CritChance")[0].number(), Some(1.66));
    assert_eq!(db.mods("Damage")[0].number(), Some(0.8), "non-integer: defaultHighPrecision 1 decimal, floored");
    assert_eq!(db.mods("LifeRegen")[0].number(), Some(3.3));
    assert_eq!(db.mods("Spirit")[0].number(), Some(30.0), "unscalable mods are inserted unchanged");
    let mut unit = ModDB::new();
    unit.scaled_insert(&[n("Damage", ModKind::Inc, 2.5)], 1.0, None);
    assert_eq!(unit.mods("Damage")[0].number(), Some(2.5));
    let mut doubled = ModDB::new();
    doubled.scaled_insert(&[n("Damage", ModKind::Inc, 2.5)], 2.0, None);
    assert_eq!(doubled.mods("Damage")[0].number(), Some(5.0));
}

// @spec CAP-03#5, CAP-03#4.3
#[test]
fn scaled_insert_scales_payloads_and_overrides_source() {
    let wrapped = Mod::new(
        "MinionModifier",
        ModKind::List,
        ModValue::List(ListPayload::Wrapped { inner: Box::new(n("Life", ModKind::Inc, 15.0)), fields: BTreeMap::new() }),
    );
    let level = Mod::new(
        "ExtraSkill",
        ModKind::List,
        ModValue::List(ListPayload::Custom(LitTable::new().with("key", "level").with("keyOfScaledMod", "value").with("value", 3.0))),
    );
    let other = Mod::new(
        "ExtraSkillStat",
        ModKind::List,
        ModValue::List(ListPayload::Custom(LitTable::new().with("key", "x").with("keyOfScaledMod", "value").with("value", 3.0))),
    );
    let raw_mod = LitTable::new().with("name", "Life").with("type", "INC").with("value", 15.0);
    let raw = Mod::new("Raw", ModKind::List, ModValue::List(ListPayload::Custom(LitTable::new().with("mod", raw_mod))));
    let mut st = SourceTable::new();
    let jewel = st.intern(Source::Jewel { node: 1, item_id: 2 });
    let mut db = ModDB::new();
    db.scaled_insert(&[wrapped, level, other, raw], 1.5, Some(jewel));
    let w = &db.mods("MinionModifier")[0];
    assert_eq!(w.inner().unwrap().number(), Some(22.0), "22.5 truncates");
    assert_eq!((w.source, w.inner().unwrap().source), (jewel, jewel), "setSource reaches the wrapped mod");
    let custom_value = |name: &str| match &db.mods(name)[0].value {
        ModValue::List(ListPayload::Custom(t)) => t.get("value").and_then(Lit::as_f64),
        _ => None,
    };
    assert_eq!(custom_value("ExtraSkill"), Some(4.0), "+level payloads floor");
    assert_eq!(custom_value("ExtraSkillStat"), Some(4.5), "other keyed payloads round to 2 decimals");
    match &db.mods("Raw")[0].value {
        ModValue::List(ListPayload::Custom(t)) => {
            assert_eq!(t.get("mod").and_then(|m| m.get("value")).and_then(Lit::as_f64), Some(22.0));
        }
        v => panic!("unexpected {v:?}"),
    }
    let mut unit = ModDB::new();
    unit.scaled_insert(&[n("Life", ModKind::Base, 1.0)], 1.0, Some(jewel));
    assert_eq!(unit.mods("Life")[0].source, jewel);
}

// ------------------------------------------------------------------ tag predicates

// @spec CAP-03#4.2
#[test]
fn condition_tag_reads_conditions_flags_overrides_skill_cond_and_parent() {
    let low = || Tag::condition("LowLife");
    let not_low = || Tag::condition("LowLife").with("neg", true);
    let any = || Tag::new(TagKind::Condition).with("varList", strs(&["Moving", "Fortified"]));
    let mut db = ModDB::new();
    assert!(!passes(&db, low(), &cfg()));
    assert!(passes(&db, not_low(), &cfg()));
    assert!(!passes(&db, any(), &cfg()));
    db.set_condition("LowLife", true);
    assert!(passes(&db, low(), &cfg()) && !passes(&db, not_low(), &cfg()));
    db.add_mod(Mod::flag("Condition:Moving"));
    assert!(passes(&db, any(), &cfg()), "Condition:<var> FLAG mods count");
    assert!(db.get_condition("Moving", &cfg()));

    let forced: BTreeMap<String, bool> = [("LowLife".to_string(), false)].into();
    let c = QueryConfig { override_cond: Some(&forced), ..cfg() };
    assert!(!passes(&db, low(), &c), "cfg.overrideCond beats conditions");
    let skill: BTreeMap<String, bool> = [("Fortified".to_string(), true)].into();
    let empty = ModDB::new();
    assert!(passes(&empty, any(), &QueryConfig { skill_cond: Some(&skill), ..cfg() }));

    let mut root = ModDB::new();
    root.set_condition("LowLife", true);
    let child = ModDB::with_parent(&root);
    assert!(passes(&child, low(), &cfg()), "parent conditions are inherited");
    assert!(!passes(&child, Tag::condition("Unset"), &cfg()));
    assert!(!passes(&empty, Tag::new(TagKind::Condition), &cfg()), "a condition without var never holds");
}

// @spec CAP-03#4.2
#[test]
fn condition_neg_respects_varunastra_added_markers() {
    let mut db = ModDB::new();
    db.set_condition("UsingSword", true);
    let not_sword = || Tag::condition("UsingSword").with("neg", true);
    assert!(!passes(&db, not_sword(), &cfg()));
    let added: BTreeMap<String, bool> = [("AddedUsingSword".to_string(), true)].into();
    let c = QueryConfig { actors: ActorCtx { all_one_h_added: Some(&added), ..ActorCtx::default() }, ..cfg() };
    assert!(passes(&db, not_sword(), &c), "a condition Varunastra added does not fail a negated tag");
    let real: BTreeMap<String, bool> = [("AddedUsingSword".to_string(), false)].into();
    let c2 = QueryConfig { actors: ActorCtx { all_one_h_added: Some(&real), ..ActorCtx::default() }, ..cfg() };
    assert!(!passes(&ModDB::new(), not_sword(), &c2));
    let list = Tag::new(TagKind::Condition).with("varList", strs(&["UsingSword", "UsingAxe"])).with("neg", true);
    assert!(!passes(&ModDB::new(), list, &c2));
    assert!(passes(&db, Tag::condition("UsingSword"), &c), "non-negated tags ignore the markers");
}

// @spec CAP-03#4.2
#[test]
fn actor_condition_tag_targets_other_actor_or_cfg_actor() {
    let mut enemy = ModDB::new();
    enemy.set_condition("Shocked", true);
    let shocked = || Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "Shocked");
    let me = ModDB::new();
    assert!(!passes(&me, shocked(), &cfg()), "missing actor never matches");
    let with_enemy = QueryConfig { actors: ActorCtx { enemy: Some(&enemy), ..ActorCtx::default() }, ..cfg() };
    assert!(passes(&me, shocked(), &with_enemy));
    assert!(!passes(&me, shocked().with("neg", true), &with_enemy));
    let list = Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("varList", strs(&["Frozen", "Shocked"]));
    assert!(passes(&me, list, &with_enemy));
    let mut own = ModDB::new();
    own.set_condition("Leeching", true);
    assert!(passes(&own, Tag::new(TagKind::ActorCondition).with("var", "Leeching"), &cfg()));
    let is_parent = Tag::new(TagKind::ActorCondition).with("actor", "parent");
    assert!(passes(&me, is_parent.clone(), &QueryConfig { actor: Some("parent"), ..cfg() }));
    assert!(!passes(&me, is_parent, &QueryConfig { actor: Some("enemy"), ..cfg() }));
    assert!(ActorCtx::default().get("player").is_none() && ActorCtx::default().get("x").is_none());
}

// @spec CAP-03#4.2
#[test]
fn stat_threshold_tag_compares_actor_stats() {
    let mut root = ModDB::new();
    root.set_stat("Life", 1000.0);
    root.set_stat("Mana", 500.0);
    let db = ModDB::with_parent(&root);
    let st = |stat: &str| Tag::new(TagKind::StatThreshold).with("stat", stat);
    assert!(passes(&db, st("Life").with("threshold", 1000.0), &cfg()));
    assert!(!passes(&db, st("Life").with("threshold", 1001.0), &cfg()));
    assert!(passes(&db, st("Life").with("threshold", 1000.0).with("upper", true), &cfg()));
    assert!(!passes(&db, st("Life").with("threshold", 999.0).with("upper", true), &cfg()));
    assert!(passes(&db, st("Life").with("thresholdStat", "Mana"), &cfg()));
    assert!(passes(&db, st("Life").with("threshold", 2000.0).with("thresholdPercent", 50.0), &cfg()));
    assert!(!passes(&db, st("Life").with("threshold", 2000.0).with("thresholdPercent", 51.0), &cfg()));
    let list = Tag::new(TagKind::StatThreshold).with("statList", strs(&["Life", "Mana"])).with("threshold", 1500.0);
    assert!(passes(&db, list, &cfg()));
    let skill_stats: BTreeMap<String, f64> = [("Range".to_string(), 30.0), ("Life".to_string(), 1.0)].into();
    let c = QueryConfig { skill_stats: Some(&skill_stats), ..cfg() };
    assert!(passes(&db, st("Range").with("threshold", 30.0), &c), "cfg.skillStats fallback");
    assert_eq!(db.get_stat("Life", &c), 1000.0, "actor output wins over skillStats");
    assert_eq!(db.get_stat("Unknown", &c), 0.0);
}

// @spec CAP-03#4.2
#[test]
fn per_stat_tag_scales_by_floored_ratio_with_limits() {
    let mut db = ModDB::new();
    db.set_stat("Str", 125.0);
    db.set_stat("Tiny", 0.3);
    db.set_multiplier("D", 25.0);
    let life = |tag: Tag| eval_num(&db, &n("Life", ModKind::Base, 1.0).tag(tag), &cfg());
    let per = || Tag::new(TagKind::PerStat).with("stat", "Str");
    assert_eq!(life(per().with("div", 10.0)), Some(12.0));
    assert_eq!(life(per().with("div", 10.0).with("limit", 5.0)), Some(5.0));
    assert_eq!(life(per().with("div", 10.0).with("base", 3.0)), Some(15.0));
    assert_eq!(life(per().with("divVar", "D")), Some(5.0));
    let two = eval_num(&db, &n("Life", ModKind::Base, 2.0).tag(per().with("div", 10.0).with("limit", 20.0).with("limitTotal", true)), &cfg());
    assert_eq!(two, Some(20.0), "limitTotal caps the scaled value, not the multiplier");
    assert_eq!(life(Tag::new(TagKind::PerStat).with("stat", "Tiny").with("div", 0.1)), Some(3.0), "+0.0001 epsilon before floor");
    assert_eq!(life(Tag::new(TagKind::PerStat).with("statList", strs(&["Str", "Str"])).with("div", 50.0)), Some(5.0));
    let mut enemy = ModDB::new();
    enemy.set_stat("Str", 50.0);
    let c = QueryConfig { actors: ActorCtx { enemy: Some(&enemy), ..ActorCtx::default() }, ..cfg() };
    let enemy_tag = per().with("div", 10.0).with("actor", "enemy");
    assert_eq!(eval_num(&db, &n("Life", ModKind::Base, 1.0).tag(enemy_tag.clone()), &c), Some(5.0));
    assert_eq!(life(enemy_tag), Some(12.0), "a missing PerStat actor falls back to self");
}

// @spec CAP-03#4.2
#[test]
fn percent_stat_tag_takes_ceiled_percentage() {
    let mut db = ModDB::new();
    db.set_stat("Life", 1234.0);
    db.set_multiplier("P", 50.0);
    let es = |tag: Tag| eval_num(&db, &n("EnergyShield", ModKind::Base, 1.0).tag(tag), &cfg());
    let pct = || Tag::new(TagKind::PercentStat).with("stat", "Life");
    assert_eq!(es(pct().with("percent", 10.0)), Some(124.0), "ceil(123.4)");
    assert_eq!(es(pct().with("percent", 10.0).with("floor", true)), Some(123.0));
    assert_eq!(es(pct().with("percent", 10.0).with("limit", 100.0)), Some(100.0));
    assert_eq!(es(pct().with("percent", 10.0).with("limit", 100.0).with("limitTotal", true)), Some(100.0));
    assert_eq!(es(pct().with("percentVar", "P")), Some(617.0));
    assert_eq!(es(pct().with("percent", 10.0).with("base", 0.5)), Some(124.0));
}

// @spec CAP-03#4.2
#[test]
fn multiplier_tag_scales_by_multiplier_with_div_limits_base_and_invert() {
    let mut db = ModDB::new();
    db.set_multiplier("Charge", 3.0);
    db.set_multiplier("Five", 5.0);
    db.set_multiplier("Four", 4.0);
    db.set_multiplier("Cap", 2.0);
    let v = |val: f64, tag: Tag| eval_num(&db, &n("Damage", ModKind::Inc, val).tag(tag), &cfg());
    let mult = |var: &str| Tag::new(TagKind::Multiplier).with("var", var);
    assert_eq!(v(5.0, mult("Charge")), Some(15.0));
    assert_eq!(v(5.0, Tag::new(TagKind::Multiplier).with("varList", strs(&["Charge", "Five"]))), Some(40.0));
    assert_eq!(v(5.0, mult("Five").with("div", 2.0)), Some(10.0));
    assert_eq!(v(5.0, mult("Five").with("limit", 1.0)), Some(5.0));
    assert_eq!(v(5.0, mult("Five").with("limitVar", "Cap")), Some(10.0));
    assert_eq!(v(5.0, mult("Five").with("limit", 12.0).with("limitTotal", true)), Some(12.0));
    assert_eq!(v(-5.0, mult("Five").with("limit", -12.0).with("limitNegTotal", true)), Some(-12.0));
    assert_eq!(v(5.0, mult("Five").with("base", 1.0)), Some(26.0));
    assert_eq!(v(20.0, mult("Four").with("invert", true)), Some(5.0));
    assert_eq!(v(20.0, mult("Missing").with("invert", true)), Some(0.0), "invert skips a zero multiplier");
    assert_eq!(v(5.0, mult("Charge").with("actor", "enemy")), None, "a missing actor fails the mod");
    assert_eq!(v(5.0, mult("Charge").with("limitActor", "parent").with("limit", 9.0)), None);
    let mut enemy = ModDB::new();
    enemy.set_multiplier("Curses", 2.0);
    let c = QueryConfig { actors: ActorCtx { enemy: Some(&enemy), ..ActorCtx::default() }, ..cfg() };
    let curse = n("Damage", ModKind::Inc, 5.0).tag(mult("Curses").with("actor", "enemy"));
    assert_eq!(eval_num(&db, &curse, &c), Some(10.0));
}

// @spec CAP-03#4.2
#[test]
fn get_multiplier_combines_override_own_parent_and_base_mods() {
    let mut root = db_of(vec![n("Multiplier:Charge", ModKind::Base, 2.0)]);
    root.set_multiplier("Charge", 1.0);
    let mut child = ModDB::with_parent(&root);
    child.set_multiplier("Charge", 1.0);
    assert_eq!(child.get_multiplier("Charge", &cfg()), 4.0, "own 1 + parent 1 + BASE mods 2 (counted once)");
    assert_eq!(root.get_multiplier("Charge", &cfg()), 3.0);
    child.add_mod(n("Multiplier:Charge", ModKind::Override, 10.0));
    assert_eq!(child.get_multiplier("Charge", &cfg()), 10.0);
    let scaled = n("Damage", ModKind::Inc, 5.0).tag(Tag::new(TagKind::Multiplier).with("var", "Charge"));
    assert_eq!(eval_num(&child, &scaled, &cfg()), Some(50.0));
    let long = "X".repeat(200);
    assert_eq!(child.get_multiplier(&long, &cfg()), 0.0, "names longer than the stack buffer still work");
}

// @spec CAP-03#4.2
#[test]
fn multiplier_threshold_tag_gates_on_multiplier_value() {
    let mut db = ModDB::new();
    db.set_multiplier("Rage", 10.0);
    db.set_multiplier("T", 5.0);
    db.set_multiplier("Other", 4.0);
    let mt = || Tag::new(TagKind::MultiplierThreshold).with("var", "Rage");
    assert!(passes(&db, mt().with("threshold", 10.0), &cfg()));
    assert!(!passes(&db, mt().with("threshold", 11.0), &cfg()));
    assert!(!passes(&db, mt().with("threshold", 9.0).with("upper", true), &cfg()));
    assert!(passes(&db, mt().with("threshold", 10.0).with("upper", true), &cfg()));
    assert!(passes(&db, mt().with("threshold", 10.0).with("equals", true), &cfg()));
    assert!(!passes(&db, mt().with("threshold", 9.0).with("equals", true), &cfg()));
    assert!(passes(&db, mt().with("thresholdVar", "T"), &cfg()));
    let list = Tag::new(TagKind::MultiplierThreshold).with("varList", strs(&["Rage", "Other"])).with("threshold", 14.0);
    assert!(passes(&db, list, &cfg()));
    assert!(!passes(&db, mt().with("threshold", 1.0).with("actor", "enemy"), &cfg()));
    assert!(!passes(&db, mt().with("thresholdVar", "T").with("thresholdActor", "enemy"), &cfg()));
}

// @spec CAP-03#4.2
#[test]
fn distance_ramp_and_limit_tags_shape_the_value() {
    let db = ModDB::new();
    let ramp = arr(&[arr(&[Lit::Num(10.0), Lit::Num(1.0)]), arr(&[Lit::Num(30.0), Lit::Num(0.5)])]);
    let m = n("Damage", ModKind::More, 100.0).tag(Tag::new(TagKind::DistanceRamp).with("ramp", ramp));
    let at = |d: Option<f64>| eval_num(&db, &m, &QueryConfig { skill_dist: d, ..cfg() });
    assert_eq!(at(None), None, "no distance configured fails the mod");
    assert_eq!(at(Some(5.0)), Some(100.0));
    assert_eq!(at(Some(40.0)), Some(50.0));
    assert_eq!(at(Some(20.0)), Some(75.0));
    let mut lim = ModDB::new();
    lim.set_multiplier("Cap", 7.0);
    let limit = |val: f64, tag: Tag| eval_num(&lim, &n("X", ModKind::Base, val).tag(tag), &cfg());
    assert_eq!(limit(50.0, Tag::new(TagKind::Limit).with("limit", 30.0)), Some(30.0));
    assert_eq!(limit(10.0, Tag::new(TagKind::Limit).with("limit", 30.0)), Some(10.0));
    assert_eq!(limit(-50.0, Tag::new(TagKind::Limit).with("limit", 30.0).with("neg", true)), Some(-30.0));
    assert_eq!(limit(50.0, Tag::new(TagKind::Limit).with("limitVar", "Cap")), Some(7.0));
}

// @spec CAP-03#4.2
#[test]
fn skill_name_tag_matches_case_insensitive_partial_list_summon_and_transfigured() {
    let db = ModDB::new();
    let c = cfg().with_skill_name("Fireball");
    let sn = |name: &str| Tag::new(TagKind::SkillName).with("skillName", name);
    assert!(passes(&db, sn("fireball"), &c));
    assert!(!passes(&db, sn("fire"), &c));
    assert!(passes(&db, sn("FIRE").with("partialMatch", true), &c));
    assert!(passes(&db, Tag::new(TagKind::SkillName).with("skillNameList", strs(&["Spark", "Fireball"])), &c));
    assert!(passes(&db, Tag::new(TagKind::SkillName).with("skillNameList", strs(&["ball"])).with("partialMatch", true), &c));
    assert!(!passes(&db, sn("Fireball").with("neg", true), &c));
    assert!(!passes(&db, sn("Fireball"), &cfg()));
    let summon = QueryConfig { summon_skill_name: Some("Raise Zombie"), ..c };
    assert!(passes(&db, sn("raise zombie").with("summonSkill", true), &summon));
    let ids: BTreeMap<String, String> =
        [("fireball".to_string(), "Fireball".to_string()), ("fireball of x".to_string(), "Fireball".to_string())].into();
    let tc = QueryConfig { gem_game_ids: Some(&ids), ..c };
    assert!(passes(&db, sn("Fireball of X").with("includeTransfigured", true), &tc));
    assert!(passes(&db, Tag::new(TagKind::SkillName).with("skillNameList", strs(&["Fireball of X"])).with("includeTransfigured", true), &tc));
    assert!(!passes(&db, sn("Fireball of X").with("includeTransfigured", true), &c), "without gem data ids never match");
    assert!(!passes(&db, sn("Spark").with("includeTransfigured", true), &tc));
}

// @spec CAP-03#4.2
#[test]
fn skill_id_part_and_type_tags() {
    let db = ModDB::new();
    let c = QueryConfig { skill_id: Some("FireballPlayer"), skill_part: Some(2.0), skill_types: &[1, 2], ..cfg() };
    assert!(passes(&db, Tag::new(TagKind::SkillId).with("skillId", "FireballPlayer"), &c));
    assert!(!passes(&db, Tag::new(TagKind::SkillId).with("skillId", "Spark"), &c));
    assert!(!passes(&db, Tag::new(TagKind::SkillId).with("skillId", "FireballPlayer"), &cfg()));
    let part = |p: f64| Tag::new(TagKind::SkillPart).with("skillPart", p);
    assert!(passes(&db, part(2.0), &c));
    assert!(!passes(&db, part(1.0), &c));
    assert!(passes(&db, part(1.0).with("neg", true), &c));
    assert!(!passes(&db, part(2.0), &cfg()));
    assert!(passes(&db, Tag::new(TagKind::SkillPart).with("skillPartList", arr(&[Lit::Num(1.0), Lit::Num(2.0)])), &c));
    assert!(passes(&db, Tag::new(TagKind::SkillPart), &cfg()), "nil == nil in Lua");
    let ty = |t: f64| Tag::new(TagKind::SkillType).with("skillType", t);
    assert!(passes(&db, ty(2.0), &c));
    assert!(!passes(&db, ty(5.0), &c));
    assert!(passes(&db, ty(5.0).with("neg", true), &c));
    assert!(passes(&db, Tag::new(TagKind::SkillType).with("skillTypeList", arr(&[Lit::Num(5.0), Lit::Num(1.0)])), &c));
    assert!(!passes(&db, ty(1.0), &cfg()));
}

// @spec CAP-03#4.2
#[test]
fn gem_tag_and_base_flag_tags() {
    let db = ModDB::new();
    let gem = GemInfo { name: "Fireball", tags: &["fire", "spell", "projectile"], corrupted: false, base_flags: None };
    let c = QueryConfig { skill_gem: Some(&gem), base_flags: &["spell", "area"], ..cfg() };
    assert!(passes(&db, Tag::new(TagKind::GemTag).with("gemTag", "Fire"), &c));
    assert!(!passes(&db, Tag::new(TagKind::GemTag).with("gemTag", "Cold"), &c));
    assert!(passes(&db, Tag::new(TagKind::GemTag).with("gemTagList", strs(&["cold", "projectile"])), &c));
    assert!(passes(&db, Tag::new(TagKind::GemTag).with("gemTag", "cold").with("neg", true), &c));
    assert!(!passes(&db, Tag::new(TagKind::GemTag).with("gemTag", "fire"), &cfg()));
    assert!(passes(&db, Tag::new(TagKind::BaseFlag).with("baseFlag", "area"), &c));
    assert!(!passes(&db, Tag::new(TagKind::BaseFlag).with("baseFlag", "melee"), &c));
    let statset = GemInfo { base_flags: Some(&["melee"]), ..gem };
    let c2 = QueryConfig { skill_gem: Some(&statset), ..c };
    assert!(passes(&db, Tag::new(TagKind::BaseFlag).with("baseFlag", "melee"), &c2), "the gem's stat-set flags win");
    assert!(!passes(&db, Tag::new(TagKind::BaseFlag).with("baseFlag", "area"), &c2));
    assert!(passes(&db, Tag::new(TagKind::BaseFlag).with("baseFlag", "area").with("neg", true), &c2));
}

// @spec CAP-03#4.2
#[test]
fn slot_name_tag_and_marker_tags_ignored_by_eval() {
    let db = ModDB::new();
    let c = cfg().with_slot("Weapon 1");
    assert!(passes(&db, Tag::new(TagKind::SlotName).with("slotName", "Weapon 1"), &c));
    assert!(!passes(&db, Tag::new(TagKind::SlotName).with("slotName", "Weapon 2"), &c));
    assert!(passes(&db, Tag::new(TagKind::SlotName).with("slotName", "Weapon 2").with("neg", true), &c));
    assert!(passes(&db, Tag::new(TagKind::SlotName).with("slotNameList", strs(&["Helmet", "Weapon 1"])), &c));
    assert!(!passes(&db, Tag::new(TagKind::SlotName).with("slotName", "Weapon 1"), &cfg()));
    for marker in [TagKind::SlotNumber, TagKind::GlobalEffect, TagKind::Global, TagKind::InSlot, TagKind::DisablesItem, TagKind::Other("New".into())] {
        assert!(passes(&db, Tag::new(marker.clone()).with("num", 2.0), &cfg()), "{marker:?} is not an EvalMod predicate");
    }
    let untyped = Tag { kind: None, params: pob2_mods::TagParams::new() };
    assert!(passes(&db, untyped, &cfg()));
}

// @spec CAP-03#4.2
#[test]
fn socketed_in_tag_checks_slot_keyword_colour_and_sockets() {
    let db = ModDB::new();
    let gem = GemInfo { name: "Vaal Fireball", tags: &["fire", "spell", "grants_active_skill", "vaal"], corrupted: true, base_flags: None };
    let c = QueryConfig { slot_name: Some("Helmet"), skill_gem: Some(&gem), socket_color: Some("R"), strength_gems: Some(1.0), socket_num: Some(3.0), ..cfg() };
    let si = || Tag::new(TagKind::SocketedIn);
    assert!(!passes(&db, si(), &c), "a SocketedIn tag without parameters fails");
    assert!(passes(&db, si().with("slotName", "Helmet"), &c));
    assert!(!passes(&db, si().with("slotName", "Gloves"), &c));
    assert!(passes(&db, si().with("slotName", "Gloves").with("neg", true), &c));
    assert!(!passes(&db, si().with("slotName", "Helmet"), &cfg()));
    for kw in ["fire", "all", "corrupted", "elemental", "active skill", "vaal fireball", "fireball"] {
        assert!(passes(&db, si().with("slotName", "Helmet").with("keyword", kw), &c), "keyword {kw}");
    }
    assert!(!passes(&db, si().with("slotName", "Helmet").with("keyword", "non-vaal"), &c));
    assert!(passes(&db, si().with("socketColor", "R"), &c));
    assert!(!passes(&db, si().with("socketColor", "G"), &c));
    assert!(passes(&db, si().with("socketColor", "R").with("sockets", 2.0), &c), "1 red gem < 2");
    assert!(!passes(&db, si().with("socketColor", "R").with("sockets", 1.0), &c));
    assert!(passes(&db, si().with("socketColor", "R").with("sockets", "all"), &c), "all socketed gems are red");
    let mixed = QueryConfig { dexterity_gems: Some(1.0), ..c };
    assert!(!passes(&db, si().with("socketColor", "R").with("sockets", "all"), &mixed));
    assert!(passes(&db, si().with("slotName", "Helmet").with("sockets", arr(&[Lit::Num(1.0), Lit::Num(3.0)])), &c));
    assert!(!passes(&db, si().with("slotName", "Helmet").with("sockets", arr(&[Lit::Num(1.0)])), &c));
    assert!(!passes(&db, si().with("slotName", "Helmet").with("sockets", true), &c), "unsupported sockets value fails");
    assert!(passes(&db, si().with("slotType", "Weapon"), &cfg()));
}

// @spec CAP-03#4.2
#[test]
fn mod_flag_or_keyword_flag_and_and_monster_tag_tags() {
    let db = ModDB::new();
    let or = Tag::new(TagKind::ModFlagOr).with("modFlags", (ModFlags::ATTACK | ModFlags::SPELL).0 as f64);
    assert!(passes(&db, or.clone(), &cfg().with_flags(ModFlags::SPELL | ModFlags::HIT)));
    assert!(!passes(&db, or, &cfg().with_flags(ModFlags::HIT)));
    let and = Tag::new(TagKind::KeywordFlagAnd).with("keywordFlags", (KeywordFlags::FIRE | KeywordFlags::SPELL).0 as f64);
    assert!(!passes(&db, and.clone(), &cfg().with_keywords(KeywordFlags::FIRE)));
    assert!(passes(&db, and, &cfg().with_keywords(KeywordFlags::FIRE | KeywordFlags::SPELL | KeywordFlags::HIT)));
    let mt = || Tag::new(TagKind::MonsterTag).with("monsterTag", "skeleton");
    assert!(!passes(&db, mt(), &cfg()), "non-minion actors fail MonsterTag");
    let c = QueryConfig { actors: ActorCtx { monster_tags: Some(&["Undead", "Skeleton"]), ..ActorCtx::default() }, ..cfg() };
    assert!(passes(&db, mt(), &c));
    assert!(!passes(&db, mt().with("neg", true), &c));
    assert!(passes(&db, Tag::new(TagKind::MonsterTag).with("monsterTagList", strs(&["demon", "undead"])), &c));
    assert!(!passes(&db, Tag::new(TagKind::MonsterTag).with("monsterTag", "demon"), &c));
}

// @spec CAP-03#4.2
#[test]
fn item_condition_tag_checks_rarity_corruption_and_modifier_text() {
    let db = ModDB::new();
    let items = [
        ItemInfo { slot: "Body Armour", name: "Plain Vest", rarity: "NORMAL", item_type: "Body Armour", ..ItemInfo::default() },
        ItemInfo { slot: "Ring 1", name: "Coil", rarity: "RARE", item_type: "Ring", explicit_lines: &["+10 to maximum Life"], ..ItemInfo::default() },
        ItemInfo { slot: "Ring 2", name: "Loop", rarity: "RARE", item_type: "Ring", corrupted: true, other_lines: &["+5 to maximum Life"], ..ItemInfo::default() },
    ];
    let c = QueryConfig { actors: ActorCtx { items: Some(&items), ..ActorCtx::default() }, ..cfg() };
    let ic = |slot: &str| Tag::new(TagKind::ItemCondition).with("itemSlot", slot);
    assert!(passes(&db, ic("body armour").with("rarityCond", "NORMAL"), &c), "slot names are title-cased");
    assert!(!passes(&db, ic("body armour").with("rarityCond", "RARE"), &c));
    assert!(passes(&db, ic("ring 1").with("searchCond", "Life"), &c));
    assert!(!passes(&db, ic("ring 1").with("searchCond", "life").with("neg", true), &c));
    assert!(passes(&db, ic("ring 2").with("searchCond", "life"), &c), "implicit lines are searched");
    assert!(!passes(&db, ic("ring 2").with("searchCond", "explicit life"), &c), "explicit restricts the search");
    assert!(passes(&db, ic("ring 2").with("corruptedCond", true), &c));
    assert!(!passes(&db, ic("ring 1").with("corruptedCond", true), &c));
    assert!(passes(&db, ic("rings").with("bothSlots", true).with("rarityCond", "RARE").with("itemSlot", "ring"), &c));
    assert!(!passes(&db, ic("helmet").with("rarityCond", "RARE"), &c), "no item and not negated fails");
    assert!(passes(&db, ic("helmet").with("rarityCond", "RARE").with("neg", true), &c));
    let others = Tag::new(TagKind::ItemCondition)
        .with("itemSlot", "Ring 1")
        .with("searchCond", "life")
        .with("allSlots", true)
        .with("excludeSelf", true)
        .with("neg", true);
    assert!(!passes(&db, others, &c), "Ring 2 has a life modifier");
    let local = ItemInfo { slot: "Amulet", name: "Kalandra's Touch", rarity: "UNIQUE", ..ItemInfo::default() };
    let c2 = QueryConfig { item: Some(&local), ..c };
    assert!(passes(&db, ic("amulet").with("rarityCond", "UNIQUE"), &c2), "no mirrored slot: PoB falls back to cfg.item");
    let kal_ring = [ItemInfo { slot: "Ring 1", name: "Kalandra's Touch", rarity: "UNIQUE", ..ItemInfo::default() }, items[2]];
    let c3 = QueryConfig { actors: ActorCtx { items: Some(&kal_ring), ..ActorCtx::default() }, ..cfg() };
    assert!(passes(&db, ic("ring 1").with("corruptedCond", true), &c3), "Kalandra's Touch reads Ring 2");
}

// @spec CAP-03#4.2, CAP-03#5
#[test]
fn global_limits_cap_a_layer_and_reset_per_layer() {
    let one = || Tag::new(TagKind::Multiplier).with("var", "One").with("globalLimit", 100.0).with("globalLimitKey", "K");
    let mut root = db_of(vec![n("Damage", ModKind::Inc, 60.0).tag(one())]);
    root.set_multiplier("One", 1.0);
    let mut child = ModDB::with_parent(&root);
    child.add_mod(n("Damage", ModKind::Inc, 60.0).tag(one()));
    child.add_mod(n("Damage", ModKind::Inc, 60.0).tag(one()));
    assert_eq!(child.sum(ModKind::Inc, &cfg(), &["Damage"]), 160.0, "100 (capped) in the child + 60 in the parent");
    let rows = child.tabulate(Some(ModKind::Inc), &cfg(), &["Damage"]);
    assert_eq!(rows.iter().map(|r| r.value.as_f64().unwrap()).collect::<Vec<_>>(), vec![60.0, 40.0, 60.0]);
    assert_eq!(child.eval_mod(&child.mods("Damage")[1], &cfg()), Some(ModValue::Number(60.0)), "no limits outside aggregation");
    let mut top = db_of(vec![n("Damage", ModKind::More, 80.0).tag(one()), n("Damage", ModKind::More, 80.0).tag(one())]);
    top.set_multiplier("One", 1.0);
    assert_eq!(top.more(&cfg(), &["Damage"]), round::round(1.8 * 1.2, 2));
}

// @spec CAP-03#4.2, CAP-03#7
#[test]
fn multiplier_scales_wrapped_and_table_payloads() {
    let mut db = ModDB::new();
    db.set_multiplier("Charge", 3.0);
    let wrapped = Mod::new(
        "MinionModifier",
        ModKind::List,
        ModValue::List(ListPayload::Wrapped { inner: Box::new(n("Life", ModKind::Inc, 10.0)), fields: BTreeMap::new() }),
    )
    .tag(Tag::new(TagKind::Multiplier).with("var", "Charge"));
    let table = Mod::new("ExtraSkillStat", ModKind::List, ModValue::List(ListPayload::Custom(LitTable::new().with("value", 2.0))))
        .tag(Tag::new(TagKind::Multiplier).with("var", "Charge").with("base", 1.0));
    db.add_mod(wrapped.clone());
    db.add_mod(table);
    let out = db.list(&cfg(), &["MinionModifier", "ExtraSkillStat"]);
    match &out[0] {
        ModValue::List(ListPayload::Wrapped { inner, .. }) => assert_eq!(inner.number(), Some(30.0)),
        v => panic!("unexpected {v:?}"),
    }
    match &out[1] {
        ModValue::List(ListPayload::Custom(t)) => assert_eq!(t.get("value").and_then(Lit::as_f64), Some(7.0)),
        v => panic!("unexpected {v:?}"),
    }
    assert_eq!(db.mods("MinionModifier")[0], wrapped, "the stored mod is never mutated");
    let flag = Mod::flag("F").tag(Tag::new(TagKind::Multiplier).with("var", "Charge"));
    assert_eq!(db.eval_mod(&flag, &cfg()), Some(ModValue::Bool(true)), "non-numeric values are not scaled");
}

// ------------------------------------------------------------------ source filtering

// @spec CAP-03#4.3, CAP-03#5
#[test]
fn source_prefix_filtering_matches_part_before_colon() {
    let mut st = SourceTable::new();
    let tree = st.intern(Source::Tree { node: 1 });
    let item = st.intern(Source::Item { slot: "Gloves".into(), item_id: 4, section: 0, line: 1 });
    let gem = st.intern(Source::Gem { group: 1, gem: 1, stat: "s".into() });
    let label = |m: Mod, l: &str| Mod { source_label: Some(l.to_string()), ..m };
    let db = db_of(vec![
        n("Life", ModKind::Base, 10.0).with_source(tree),
        n("Life", ModKind::Base, 20.0).with_source(item),
        n("Life", ModKind::Base, 40.0),
        label(n("Life", ModKind::Base, 80.0), "Tree:99"),
        label(n("Life", ModKind::Base, 160.0), "Config:Foo"),
        n("Life", ModKind::Base, 320.0).with_source(gem),
        label(n("Life", ModKind::Base, 640.0).with_source(item), "Tree:5"),
        n("Life", ModKind::More, 50.0).with_source(tree),
        n("Life", ModKind::More, 100.0).with_source(item),
        label(n("Life", ModKind::More, 20.0), "Config:Foo"),
        Mod::flag("Ward").with_source(item),
    ]);
    let s = |src: &'static str| cfg().with_source(src);
    assert_eq!(db.sum(ModKind::Base, &cfg(), &["Life"]), 1270.0);
    assert_eq!(db.sum(ModKind::Base, &s("Tree"), &["Life"]), 90.0);
    assert_eq!(db.sum(ModKind::Base, &s("Item"), &["Life"]), 660.0, "an env SourceId overrides the parser label");
    assert_eq!(db.sum(ModKind::Base, &s("Skill"), &["Life"]), 320.0, "gem sources use PoB's Skill: prefix");
    assert_eq!(db.sum(ModKind::Base, &s("Config"), &["Life"]), 160.0);
    assert_eq!(db.sum(ModKind::Base, &s("Config:Foo"), &["Life"]), 160.0, "Sum also accepts the whole source");
    assert_eq!(db.more(&s("Config:Foo"), &["Life"]), 1.0, "other queries match the prefix only");
    assert_eq!(db.more(&s("Tree"), &["Life"]), 1.5);
    assert_eq!(db.more(&s("Item"), &["Life"]), 2.0);
    assert!(db.flag(&s("Item"), &["Ward"]));
    assert!(!db.flag(&s("Tree"), &["Ward"]));
    assert!(db.flag(&QueryConfig { ignore_source_in_check_conditions: true, ..s("Tree") }, &["Ward"]));
    assert_eq!(db.tabulate(Some(ModKind::Base), &s("Tree"), &["Life"]).len(), 2);
    assert_eq!(source_prefix(&label(n("X", ModKind::Base, 1.0), ":abc:def")), Some("abc"));
    assert_eq!(source_prefix(&label(n("X", ModKind::Base, 1.0), "")), None);
    assert_eq!(source_prefix(&n("X", ModKind::Base, 1.0)), None);
    assert_eq!(source_prefix(&n("X", ModKind::Base, 1.0).with_source(gem)), Some("Skill"));
}

// ------------------------------------------------------------------ property / determinism

/// Deterministic xorshift64* generator.
// @spec CAP-03#11.2
struct Rng(u64);

impl Rng {
    /// Next raw value.
    // @spec CAP-03#11.2
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `0..n`.
    // @spec CAP-03#11.2
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Random untagged mod over a small stat/kind/flag space.
// @spec CAP-03#11.2
fn random_mod(r: &mut Rng) -> Mod {
    let names = ["Damage", "FireDamage", "SupportManaMultiplier"];
    let kinds = [ModKind::Base, ModKind::Inc, ModKind::More];
    let flags = [ModFlags::NONE, ModFlags::ATTACK, ModFlags::SPELL];
    let v = (r.below(2001) as f64 - 1000.0) / 7.0;
    n(names[r.below(3) as usize], kinds[r.below(3) as usize].clone(), v).with_flags(flags[r.below(3) as usize])
}

/// Reference `Sum` for one layer list: plain loop, right-nested over layers.
// @spec CAP-03#11.2
fn ref_sum(layers: &[Vec<Mod>], kind: &ModKind, f: ModFlags, names: &[&str]) -> f64 {
    let Some((own, rest)) = layers.split_first() else { return 0.0 };
    let mut s = 0.0;
    for name in names {
        for m in own.iter().filter(|m| m.name == *name && m.kind == *kind && f.contains(m.flags)) {
            s += m.number().unwrap();
        }
    }
    s + ref_sum(rest, kind, f, names)
}

/// Reference `More`: per layer per name product, round 2 (or floor 4 once SupportManaMultiplier
/// contributed), times the parent.
// @spec CAP-03#11.2
fn ref_more(layers: &[Vec<Mod>], f: ModFlags, names: &[&str]) -> f64 {
    let Some((own, rest)) = layers.split_first() else { return 1.0 };
    let mut result = 1.0;
    let mut hp = false;
    for name in names {
        let mut prod = 1.0;
        for m in own.iter().filter(|m| m.name == *name && m.kind == ModKind::More && f.contains(m.flags)) {
            prod *= 1.0 + m.number().unwrap() / 100.0;
            hp |= m.name == "SupportManaMultiplier";
        }
        result = if hp { (result * prod * 10000.0).floor() / 10000.0 } else { result * ((prod * 100.0 + 0.5).floor() / 100.0) };
    }
    result * ref_more(rest, f, names)
}

// @spec CAP-03#11.2, CAP-03#5
#[test]
fn property_sum_and_more_match_reference_model_over_random_layers() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for case in 0..300 {
        let depth = 1 + r.below(3) as usize;
        let layers: Vec<Vec<Mod>> = (0..depth).map(|_| (0..r.below(8)).map(|_| random_mod(&mut r)).collect()).collect();
        let root = db_of(layers[depth - 1].clone());
        let mid = depth >= 2;
        let mut l1 = ModDB::with_parent(&root);
        if mid {
            l1.add_list(layers[depth - 2].clone());
        }
        let mut l2 = ModDB::with_parent(&l1);
        if depth == 3 {
            l2.add_list(layers[0].clone());
        }
        let top: &ModDB<'_> = match depth {
            1 => &root,
            2 => &l1,
            _ => &l2,
        };
        for f in [ModFlags::NONE, ModFlags::ATTACK, ModFlags::ATTACK | ModFlags::SPELL] {
            let c = cfg().with_flags(f);
            for names in [&["Damage"][..], &["Damage", "FireDamage"], &["FireDamage", "SupportManaMultiplier", "Damage"]] {
                for kind in [ModKind::Base, ModKind::Inc] {
                    assert_eq!(top.sum(kind.clone(), &c, names), ref_sum(&layers, &kind, f, names), "case {case} sum");
                }
                assert_eq!(top.more(&c, names), ref_more(&layers, f, names), "case {case} more {names:?}");
            }
        }
    }
}

// @spec CAP-03#5, CAP-03#11.5
#[test]
fn identical_insertion_sequences_give_identical_results() {
    let mut r1 = Rng(42);
    let mut r2 = Rng(42);
    let a = db_of((0..200).map(|_| random_mod(&mut r1)).collect());
    let b = db_of((0..200).map(|_| random_mod(&mut r2)).collect());
    let names = ["Damage", "FireDamage", "SupportManaMultiplier"];
    for f in [ModFlags::NONE, ModFlags::SPELL] {
        let c = cfg().with_flags(f);
        assert_eq!(a.sum(ModKind::Inc, &c, &names).to_bits(), b.sum(ModKind::Inc, &c, &names).to_bits());
        assert_eq!(a.more(&c, &names).to_bits(), b.more(&c, &names).to_bits());
        let ta: Vec<f64> = a.tabulate(None, &c, &names).iter().map(|row| row.value.as_f64().unwrap()).collect();
        let tb: Vec<f64> = b.tabulate(None, &c, &names).iter().map(|row| row.value.as_f64().unwrap()).collect();
        assert_eq!(ta, tb);
    }
}

// @spec CAP-03#5
#[test]
fn replace_mod_overwrites_first_same_identity_mod_else_adds() {
    let src = |m: Mod, s: &str| Mod { source_label: Some(s.to_string()), ..m };
    let mut db = db_of(vec![src(n("CrossbowBoltCount", ModKind::Base, 3.0), "Ammo"), src(n("CrossbowBoltCount", ModKind::Base, 2.0), "Ammo").with_flags(ModFlags::ATTACK)]);
    // Same name / kind / flags / keywords / source: replaced in place, count unchanged.
    db.replace_mod(src(n("CrossbowBoltCount", ModKind::Base, 7.0), "Ammo"));
    assert_eq!(db.mods("CrossbowBoltCount").len(), 2);
    assert_eq!(db.sum(ModKind::Base, &cfg(), &["CrossbowBoltCount"]), 7.0);
    assert_eq!(db.sum(ModKind::Base, &cfg().with_flags(ModFlags::ATTACK), &["CrossbowBoltCount"]), 9.0);
    // A different source, kind or flag set is not the same mod: appended.
    db.replace_mod(src(n("CrossbowBoltCount", ModKind::Base, 1.0), "Other"));
    db.replace_mod(src(n("CrossbowBoltCount", ModKind::Inc, 10.0), "Ammo"));
    assert_eq!(db.mods("CrossbowBoltCount").len(), 4);
    assert_eq!(db.sum(ModKind::Base, &cfg(), &["CrossbowBoltCount"]), 8.0);
    // A mod matching only in the parent is added to the child; the parent is untouched.
    let mut child = ModDB::with_parent(&db);
    child.replace_mod(src(n("CrossbowBoltCount", ModKind::Base, 5.0), "Ammo"));
    assert_eq!(child.mods("CrossbowBoltCount").len(), 1);
    assert_eq!(db.mods("CrossbowBoltCount").len(), 4);
    assert_eq!(child.sum(ModKind::Base, &cfg(), &["CrossbowBoltCount"]), 13.0);
}

// @spec CAP-03#5, CAP-03#11.5
#[test]
fn frozen_shared_bucket_store_overlay_and_tombstones() {
    let mut base = db_of(vec![
        n("Life", ModKind::Base, 100.0),
        n("Life", ModKind::Inc, 20.0),
        n("EnergyShield", ModKind::Base, 50.0),
        n("Armour", ModKind::Base, 30.0),
    ]);
    base.freeze();
    // Cloning a frozen ModDB shares the frozen BucketMap and writes to a local overlay.
    let mut fork = base.clone();
    fork.add_mod(n("Life", ModKind::Base, 25.0));
    fork.add_mod(n("Evasion", ModKind::Base, 40.0));
    fork.replace_bucket("Armour", vec![n("Armour", ModKind::Base, 90.0)]);
    // Tombstone: empty bucket hides base bucket without mutating base.
    fork.replace_bucket("EnergyShield", Vec::new());
    // Deferred bloom + rebuild_bloom.
    fork.replace_bucket_defer_bloom("Mana", vec![n("Mana", ModKind::Base, 15.0)]);
    fork.rebuild_bloom();
    // Original frozen base is untouched.
    assert_eq!(base.sum(ModKind::Base, &cfg(), &["Life"]), 100.0);
    assert_eq!(base.sum(ModKind::Base, &cfg(), &["EnergyShield"]), 50.0);
    assert_eq!(base.sum(ModKind::Base, &cfg(), &["Armour"]), 30.0);
    assert_eq!(base.sum(ModKind::Base, &cfg(), &["Evasion"]), 0.0);
    assert_eq!(base.sum(ModKind::Base, &cfg(), &["Mana"]), 0.0);
    // Fork sees all overlay updates and tombstones identically to a fresh DB.
    assert_eq!(fork.sum(ModKind::Base, &cfg(), &["Life"]), 125.0);
    assert_eq!(fork.sum(ModKind::Inc, &cfg(), &["Life"]), 20.0);
    assert_eq!(fork.sum(ModKind::Base, &cfg(), &["EnergyShield"]), 0.0);
    assert_eq!(fork.sum(ModKind::Base, &cfg(), &["Armour"]), 90.0);
    assert_eq!(fork.sum(ModKind::Base, &cfg(), &["Evasion"]), 40.0);
    assert_eq!(fork.sum(ModKind::Base, &cfg(), &["Mana"]), 15.0);
    let fork_names: Vec<&str> = fork.names().collect();
    assert_eq!(fork_names, vec!["Armour", "Evasion", "Life", "Mana"]);
    // `replace_mod` on a shared bucket copies that bucket into the overlay without mutating base.
    let mut fork2 = base.clone();
    fork2.replace_mod(n("Life", ModKind::Base, 250.0));
    assert_eq!(fork2.sum(ModKind::Base, &cfg(), &["Life"]), 250.0);
    assert_eq!(base.sum(ModKind::Base, &cfg(), &["Life"]), 100.0);
    // `clone_with_parent` preserves frozen storage and attaches the new parent cleanly.
    let parent = db_of(vec![n("Spirit", ModKind::Base, 60.0)]);
    let child = fork.clone_with_parent(Some(&parent));
    assert_eq!(child.sum(ModKind::Base, &cfg(), &["Spirit"]), 60.0);
    assert_eq!(child.sum(ModKind::Base, &cfg(), &["Life"]), 125.0);
    assert_eq!(child.sum(ModKind::Base, &cfg(), &["EnergyShield"]), 0.0);
}

// @spec CAP-03#5, CAP-09#6.2
#[test]
fn stat_group_fast_reject_and_read_trace_helpers() {
    let group = StatGroup::from_names(["FireConvertToChaos", "ColdConvertToFire", "LightningGainAsChaos"]);
    let mut base = db_of(vec![n("Life", ModKind::Base, 50.0), n("ColdConvertToFire", ModKind::Base, 25.0)]);
    base.freeze();
    assert!(base.has_any_in_group(&group));
    // Tombstoning the only matching stat in an overlay clears `has_any_in_group`.
    let mut hidden = base.clone();
    hidden.replace_bucket("ColdConvertToFire", Vec::new());
    assert!(!hidden.has_any_in_group(&group));
    // Child layer matching parent's unhidden stat returns true; unrelated DB returns false.
    let empty_parent = ModDB::new();
    let child_hit = ModDB::with_parent(&base);
    let child_miss = ModDB::with_parent(&empty_parent);
    assert!(child_hit.has_any_in_group(&group));
    assert!(!child_miss.has_any_in_group(&group));

    // ReadTrace::scope / isolated / is_recording / record_merge / set_traced_tagged.
    assert!(!ReadTrace::is_recording());
    let mut tagged = db_of(vec![n("EnemyFireResist", ModKind::Base, -20.0)]);
    tagged.set_traced_tagged();
    let (_, tr) = ReadTrace::scope(|| {
        assert!(ReadTrace::is_recording());
        let _ = tagged.sum(ModKind::Base, &cfg(), &["EnemyFireResist"]);
        ReadTrace::isolated(|| {
            assert!(!ReadTrace::is_recording());
            let _ = base.sum(ModKind::Base, &cfg(), &["Life"]);
        });
        let mut extra = ReadTrace::default();
        extra.actor_stats.insert("Str".into());
        ReadTrace::record_merge(&extra);
    });
    assert!(!ReadTrace::is_recording());
    assert!(tr.tagged_read);
    assert!(tr.stats.contains_key("EnemyFireResist"));
    assert!(!tr.stats.contains_key("Life"), "isolated reads must not leak into outer trace");
    assert!(tr.actor_stats.contains("Str"), "record_merge must merge into active trace");
}
