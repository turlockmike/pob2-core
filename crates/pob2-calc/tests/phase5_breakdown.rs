//! CAP-08 Phase 5: breakdown mode (§4 Breakdown, §6.7 Provenance) against the PoB2 oracle.
//!
//! 1. Every oracle `breakdowns` entry of moonlaif (`Life`, `Spirit`, `EnergyShield`, group 5
//!    Frost Bomb `TotalDPS`, group 4 Infernal Legion `IgniteDPS`) and of
//!    `p5_06_breakdowns_multi_source` (`Life`, `Spirit`, `EnergyShield`, `CombinedDPS`,
//!    `IgniteDPS`), every variant: the engine value equals the oracle output, each oracle query
//!    has a child whose `BASE` / `INC` / `MORE` buckets equal the oracle sums, the tabulated rows
//!    sum (BASE / INC) and multiply (MORE) to those buckets with the oracle's per-bucket row
//!    counts, the pool formula inputs equal the oracle's, and `BreakdownNode::reconstruct()`
//!    re-derives the engine value from the root inputs alone (CAP-08 §10.7).
//! 2. Every `source.ref` resolves (CAP-11 §15.7): tree nodes exist in the tree graph, items are
//!    slots of the active item set (or `Jewel <node>` sockets), gems / buffs address a gem of
//!    the active skill set, runes a rune-carrying slot; node ids are unique and two runs give
//!    identical trees.
//! 3. Minion `Minion.Life` (PlagueBringer, group 4), `IL`, `FullDPS` over groups {4, 8},
//!    `TotalEHP`, and an unknown key (`calc.output_unavailable`).
//! 4. Breakdown off (CAP-08 §10.8): `evaluate_build_phase2` builds no breakdown row and
//!    allocates less than the breakdown-on evaluation (counted, not timed).
//!
//! Only expected values come from the oracle; every compared number is computed by the engine.
mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock};

use common::*;
use pob2_calc::breakdown::{breakdown, reset_rows_built, rows_built, BreakdownEval, BreakdownNode, BreakdownRow, BreakdownSource, BreakdownSourceKind, BucketValue};
use pob2_calc::{evaluate_build_phase2, BuildOptions, Phase2Options, SkillCatalog};
use pob2_data::Severity;
use pob2_model::{import, BuildDoc, ConfigValue, ImportOptions};
use serde_json::Value as J;

/// moonlaif oracle constants (saved config): PlagueBringer minion Life (group 4), its Infernal
/// Legion ignite, Full DPS over groups {4, 8} (PlagueBringer, BogCorpse and that ignite, which PoB2
/// itself leaves out) and TotalEHP.
const MOONLAIF_MINION_LIFE: f64 = 78256.0;
const MOONLAIF_IL_IGNITE: f64 = 2834.9685;
const MOONLAIF_FULL_DPS_4_8: f64 = 55954.62781288975 + 21443.156692062144 + MOONLAIF_IL_IGNITE;
const MOONLAIF_TOTAL_EHP: f64 = 29212.54634060557;

/// Serialises the tests of this binary (they share the warm fixtures the §10.8 check counts on).
static SERIAL: Mutex<()> = Mutex::new(());

fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

/// moonlaif's Phase 5 oracle (parsed once).
fn moonlaif_oracle() -> &'static J {
    static M: OnceLock<J> = OnceLock::new();
    M.get_or_init(|| json("fixtures/snapshots/moonlaif.phase5.oracle.json"))
}

/// The Phase 5 adversarial oracle (parsed once).
fn adversarial5() -> &'static J {
    static A: OnceLock<J> = OnceLock::new();
    A.get_or_init(|| json("fixtures/adversarial/phase5_adversarial.oracle.json"))
}

/// `p5_06_breakdowns_multi_source`'s oracle record.
fn p5_06() -> &'static J {
    &adversarial5()["builds"]["p5_06_breakdowns_multi_source"]
}

/// The BuildDoc of an oracle `input` (PoB XML or GGG JSON).
fn load_doc(input: &J) -> BuildDoc {
    let rel = input["path"].as_str().expect("input path");
    import(&String::from_utf8(bytes(rel)).expect("utf8"), Some(pack()), &ImportOptions::default()).expect("build imports")
}

/// moonlaif's BuildDoc (imported once).
fn moonlaif_doc() -> &'static BuildDoc {
    static D: OnceLock<BuildDoc> = OnceLock::new();
    D.get_or_init(|| load_doc(&moonlaif_oracle()["input"]))
}

/// Build options of a variant: its config / custom mods / weapon set plus the boss preset.
fn build_options(variant: &J) -> BuildOptions {
    let mut build = variant_options(variant);
    if let Some(p) = variant.get("preset").and_then(J::as_str) {
        let v = match p {
            "mapping" => "None",
            "boss" => "Boss",
            "pinnacle" => "Pinnacle",
            "uber" => "Uber",
            o => panic!("preset {o}"),
        };
        build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(v.to_string()));
    }
    build
}

/// Phase 2 options with main socket group `group` and the variant's build options.
fn options(variant: &J, group: u32) -> Phase2Options {
    Phase2Options { build: build_options(variant), main_socket_group: Some(group), main_active_skill: None }
}

/// Breakdown of `stat` on `doc` with `opts`.
fn run(doc: &BuildDoc, opts: &Phase2Options, stat: &str, actor: Option<&str>) -> BreakdownEval {
    breakdown(pack(), game(), parser(), tree_data(), catalog(), doc, opts, stat, actor)
}

/// rel `tol` (abs `tol` near zero).
fn close(got: f64, want: f64, tol: f64) -> bool {
    got == want || (got - want).abs() <= tol * f64::max(1.0, want.abs())
}

/// Mismatch collector with a compared-value count.
#[derive(Default)]
struct Diff {
    compared: usize,
    out: Vec<String>,
}

impl Diff {
    /// One number at rel `tol`.
    fn num(&mut self, ctx: &str, what: &str, got: Option<f64>, want: Option<f64>, tol: f64) {
        self.compared += 1;
        match (got, want) {
            (Some(g), Some(w)) if close(g, w, tol) => {}
            _ => self.out.push(format!("{ctx}: {what}: got {got:?}, oracle {want:?}")),
        }
    }

    /// One condition.
    fn check(&mut self, ok: bool, msg: impl FnOnce() -> String) {
        self.compared += 1;
        if !ok {
            self.out.push(msg());
        }
    }
}

/// The breakdown request of an oracle entry: `IL` for an Infernal Legion ignite, else its stat.
fn entry_stat(entry: &J) -> &str {
    if entry["kind"].as_str().is_some_and(|k| k.starts_with("il_")) {
        "IL"
    } else {
        entry["stat"].as_str().expect("breakdown stat")
    }
}

/// The rows of one bucket (`BASE` / `INC` / `MORE`) of a query node.
fn bucket_rows<'n>(node: &'n BreakdownNode, kind: &str) -> Vec<&'n BreakdownRow> {
    node.rows.as_deref().unwrap_or_default().iter().filter(|r| r.mod_type.as_deref() == Some(kind)).collect()
}

/// One oracle query against the breakdown child of the same label: the `BASE` / `INC` / `MORE`
/// buckets equal the oracle sums, the rows sum / multiply to the buckets, and each bucket has
/// the oracle's row count.
fn query_diff(d: &mut Diff, ctx: &str, root: &BreakdownNode, q: &J) {
    let label = q["label"].as_str().expect("query label");
    let ctx = format!("{ctx}/{label}");
    let Some(node) = root.child(label) else {
        d.check(false, || format!("{ctx}: no breakdown child (children {:?})", root.children.as_deref().unwrap_or_default().iter().map(|c| &c.label).collect::<Vec<_>>()));
        return;
    };
    let b = node.buckets.as_ref().expect("query buckets");
    d.num(&ctx, "BASE", b.base_value(), q["sums"]["BASE"].as_f64(), 1e-9);
    d.num(&ctx, "INC", b.inc_value(), q["sums"]["INC"].as_f64(), 1e-9);
    d.num(&ctx, "MORE", b.more_value(), q["sums"]["MORE"].as_f64(), 1e-9);
    // Rows explain the buckets: BASE / INC add, MORE multiplies.
    let sum = |k: &str| bucket_rows(node, k).iter().filter_map(|r| r.value).sum::<f64>();
    d.num(&ctx, "Σ BASE rows", Some(sum("BASE")), b.base_value(), 1e-9);
    d.num(&ctx, "Σ INC rows", Some(sum("INC")), b.inc_value(), 1e-9);
    let product = bucket_rows(node, "MORE").iter().filter_map(|r| r.value).fold(1.0, |acc, v| acc * (1.0 + v / 100.0));
    d.num(&ctx, "Π MORE rows", Some(product), b.more_value(), 1e-2);
    for k in ["BASE", "INC", "MORE"] {
        // The oracle's rows by (source label, value), and its distinct-source count. PoB2 keeps the
        // two Life lines of one item apart, this engine adds them up.
        let mut rows: Vec<(String, Option<f64>)> = Vec::new();
        for r in q["rows"][k].as_array().into_iter().flatten() {
            let (source, value) = (r["source"].as_str().unwrap_or(""), r["value"].as_f64());
            match rows.iter_mut().find(|(s, _)| k == "BASE" && label == "Life" && s.starts_with("Item:") && s == source) {
                Some((_, sum)) => *sum = sum.zip(value).map(|(a, b)| a + b),
                None => rows.push((source.to_string(), value)),
            }
        }
        let mut want: Vec<(String, String)> = rows.into_iter().map(|(s, v)| (s, lua(v))).collect();
        let mut got: Vec<(String, String)> = bucket_rows(node, k).iter().map(|r| (r.label.clone().unwrap_or_default(), lua(r.value))).collect();
        want.sort();
        got.sort();
        d.check(got == want, || format!("{ctx}: {k} rows (source, value):\n  got    {got:?}\n  oracle {want:?}"));
        let sources: BTreeSet<&String> = got.iter().map(|(s, _)| s).collect();
        let want_sources = q["source_count"][k].as_u64().unwrap_or(0) as usize;
        d.check(sources.len() == want_sources, || format!("{ctx}: {k} distinct sources: got {}, oracle {want_sources}", sources.len()));
    }
}

/// A row value as a comparison key (12 significant digits; `nil` for a valueless row).
fn lua(v: Option<f64>) -> String {
    v.map_or_else(|| "nil".to_string(), |v| format!("{:.12e}", v))
}

/// One oracle breakdown entry against the engine breakdown.
fn entry_diff(d: &mut Diff, ctx: &str, doc: &BuildDoc, variant: &J, entry: &J) -> BreakdownEval {
    let group = entry["mainSocketGroup"].as_u64().expect("entry mainSocketGroup") as u32;
    let stat = entry_stat(entry);
    let r = run(doc, &options(variant, group), stat, None);
    let ctx = format!("{ctx} {stat} (g{group})");
    d.num(&ctx, "value", r.value, entry["output"].as_f64(), 1e-9);
    let Some(root) = r.root.as_ref() else {
        d.check(false, || format!("{ctx}: no breakdown root: {:?}", r.diagnostics));
        return r;
    };
    d.num(&ctx, "root.value", root.value, r.value, 0.0);
    // CAP-08 §10.7: the root's formula re-derives the engine output from its inputs alone.
    d.num(&ctx, &format!("reconstruct ({})", root.formula.as_deref().unwrap_or("?")), root.reconstruct(), r.value, 1e-9);
    if let Some(f) = entry["formula"].as_object() {
        for (k, want) in f.iter().filter(|(k, _)| *k != "value") {
            d.num(&ctx, &format!("formula {k}"), root.input(k), want.as_f64(), 1e-9);
        }
        d.num(&ctx, "formula value", r.value, f.get("value").and_then(J::as_f64), 0.0);
    }
    let queries = entry["queries"].as_array().expect("queries");
    d.check(!queries.is_empty(), || format!("{ctx}: oracle has no queries"));
    for q in queries {
        query_diff(d, &ctx, root, q);
    }
    r
}

/// Every breakdown entry of every variant of one oracle build; returns the entries compared.
fn build_breakdown_diff(d: &mut Diff, label: &str, b: &J, doc: &BuildDoc) -> Vec<String> {
    let mut seen = Vec::new();
    for vid in b["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
        let v = &b["variants"][vid];
        for (id, entry) in v["evaluation"]["breakdowns"].as_object().into_iter().flatten() {
            let r = entry_diff(d, &format!("{label}/{vid}/{id}"), doc, &v["variant"], entry);
            eprintln!("{label}/{vid}/{id}: {} = {:?} (oracle {})", r.stat, r.value, entry["output"]);
            seen.push(format!("{vid}/{id}"));
        }
    }
    seen
}

#[test]
fn oracle_breakdown_buckets_and_reconstruct_match_moonlaif_and_p5_06() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut d = Diff::default();
    let moon = build_breakdown_diff(&mut d, "moonlaif", moonlaif_oracle(), moonlaif_doc());
    for id in ["Life", "Spirit", "EnergyShield", "TotalDPS_g5", "IgniteDPS_g4_IL"] {
        assert!(moon.iter().any(|s| s.ends_with(&format!("/{id}"))), "moonlaif oracle entry {id} compared: {moon:?}");
    }
    let doc = load_doc(&p5_06()["input"]);
    let multi = build_breakdown_diff(&mut d, "p5_06", p5_06(), &doc);
    for id in ["Life", "Spirit", "CombinedDPS"] {
        assert!(multi.iter().any(|s| s.ends_with(&format!("/{id}"))), "p5_06 oracle entry {id} compared: {multi:?}");
    }
    eprintln!("breakdowns: {} moonlaif + {} p5_06 entries, {} values compared, {} mismatches", moon.len(), multi.len(), d.compared, d.out.len());
    assert_eq!(moon.len(), 4 * 5, "moonlaif: 4 variants × 5 breakdowns");
    assert_eq!(multi.len(), 5 * 5, "p5_06: 5 variants × 5 breakdowns");
    assert!(d.out.is_empty(), "{} mismatches:\n{}", d.out.len(), d.out.join("\n"));
}

/// Every source (node and row) of a breakdown tree.
fn sources(root: &BreakdownNode) -> Vec<BreakdownSource> {
    let mut out = Vec::new();
    root.walk(&mut |n| {
        out.extend(n.source.iter().cloned());
        out.extend(n.rows.as_deref().unwrap_or_default().iter().filter_map(|r| r.source.clone()));
    });
    out
}

/// Why `s.ref` does not resolve against `doc` and the tree graph (`None` = it resolves).
fn ref_error(doc: &BuildDoc, s: &BreakdownSource) -> Option<String> {
    use BreakdownSourceKind as K;
    let slots: BTreeSet<String> = doc
        .active_item_set()
        .map(|set| set.slots.iter().filter(|x| x.item_id != 0).map(|x| x.name.clone()).collect())
        .unwrap_or_default();
    let jewel = |r: &str| r.strip_prefix("Jewel ").and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| doc.passives.jewel_sockets.get(&n).is_some_and(|id| *id != 0));
    let gem = |r: &J| -> bool {
        let (Some(g), Some(i)) = (r["group"].as_u64(), r["index"].as_u64()) else { return false };
        g >= 1 && i >= 1 && doc.groups().get(g as usize - 1).is_some_and(|grp| grp.gems.len() >= i as usize)
    };
    let r = s.ref_id.as_ref();
    let ok = match (s.kind, r) {
        (K::TreeNode, Some(J::Number(n))) => n.as_u64().and_then(|n| tree_data().ctx.graph.by_hash(n as u32)).is_some(),
        (K::Item, Some(J::String(slot))) => slots.contains(slot) || jewel(slot),
        (K::Rune, Some(J::String(slot))) => slots.contains(slot) || jewel(slot) || doc.active_item_set().is_some_and(|set| set.rune_slots.iter().any(|x| &x.slot == slot)),
        (K::Gem | K::Buff, Some(r @ J::Object(_))) => gem(r),
        (K::Config | K::Base | K::Derived, Some(J::String(x))) => !x.is_empty(),
        _ => false,
    };
    (!ok).then(|| format!("{:?} ref {:?} (label {:?})", s.kind, r, s.label))
}

/// Every node id of a tree in walk order.
fn node_ids(root: &BreakdownNode) -> Vec<String> {
    let mut ids = Vec::new();
    root.walk(&mut |n| ids.push(n.node_id.clone()));
    ids
}

#[test]
fn source_refs_resolve_and_node_ids_are_unique_and_deterministic() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let saved = &moonlaif_oracle()["variants"]["saved"]["variant"];
    let p6 = load_doc(&p5_06()["input"]);
    let p6_saved = &p5_06()["variants"]["saved"]["variant"];
    let cases: Vec<(&str, &BuildDoc, Phase2Options, &str)> = vec![
        ("moonlaif", moonlaif_doc(), options(saved, 4), "Life"),
        ("moonlaif", moonlaif_doc(), options(saved, 4), "Spirit"),
        ("moonlaif", moonlaif_doc(), options(saved, 4), "EnergyShield"),
        ("moonlaif", moonlaif_doc(), options(saved, 4), "FireResist"),
        ("moonlaif", moonlaif_doc(), options(saved, 4), "Int"),
        ("moonlaif", moonlaif_doc(), options(saved, 5), "TotalDPS"),
        ("moonlaif", moonlaif_doc(), options(saved, 4), "IL"),
        ("moonlaif", moonlaif_doc(), options(saved, 4), "Minion.Life"),
        ("p5_06", &p6, options(p6_saved, 2), "Life"),
        ("p5_06", &p6, options(p6_saved, 2), "Spirit"),
        ("p5_06", &p6, options(p6_saved, 2), "EnergyShield"),
        ("p5_06", &p6, options(p6_saved, 2), "CombinedDPS"),
        ("p5_06", &p6, options(p6_saved, 2), "IgniteDPS"),
    ];
    let mut bad = Vec::new();
    let mut kinds: BTreeSet<&'static str> = BTreeSet::new();
    let (mut refs, mut nodes) = (0usize, 0usize);
    for (label, doc, opts, stat) in &cases {
        let a = run(doc, opts, stat, None);
        let b = run(doc, opts, stat, None);
        let root = a.root.as_ref().unwrap_or_else(|| panic!("{label} {stat}: no root {:?}", a.diagnostics));
        // Determinism: two runs give the identical tree (ids, values, rows, sources).
        assert_eq!(a.root, b.root, "{label} {stat}: breakdown differs across runs");
        assert_eq!(a.value.map(f64::to_bits), b.value.map(f64::to_bits), "{label} {stat}: value differs across runs");
        let ids = node_ids(root);
        let unique: BTreeSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "{label} {stat}: duplicate node ids");
        assert!(ids.iter().all(|i| i.starts_with(&root.node_id)), "{label} {stat}: node ids are paths under {}", root.node_id);
        nodes += ids.len();
        for s in sources(root) {
            refs += 1;
            kinds.insert(s.kind.as_str());
            if let Some(e) = ref_error(doc, &s) {
                bad.push(format!("{label} {stat}: {e}"));
            }
        }
    }
    eprintln!("source refs: {} cases, {nodes} nodes, {refs} refs, kinds {kinds:?}, {} unresolved", cases.len(), bad.len());
    for k in ["tree_node", "item", "gem", "base", "derived"] {
        assert!(kinds.contains(k), "no {k} source among {kinds:?}");
    }
    assert!(bad.is_empty(), "{} unresolved refs:\n{}", bad.len(), bad.join("\n"));
}

/// moonlaif with groups 4 and 8 flagged for Full DPS (the GGG import flags none).
fn moonlaif_full_dps_doc() -> BuildDoc {
    let mut doc = moonlaif_doc().clone();
    let active = doc.active_skill_set().map(|s| s.id).expect("active skill set");
    let set = doc.skill_sets.iter_mut().find(|s| s.id == active).expect("skill set");
    for (i, g) in set.groups.iter_mut().enumerate() {
        g.include_in_full_dps = i == 3 || i == 7;
    }
    doc
}

#[test]
fn minion_il_full_dps_ehp_and_unknown_breakdowns() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let saved = &moonlaif_oracle()["variants"]["saved"]["variant"];
    let doc = moonlaif_doc();

    // Minion Life (PlagueBringer spectre, group 4): exact, the pool formula re-derives it.
    let m = run(doc, &options(saved, 4), "Minion.Life", None);
    assert_eq!(m.actor, "minion");
    assert_eq!(m.value, Some(MOONLAIF_MINION_LIFE), "Minion.Life {:?}", m.diagnostics);
    let root = m.root.as_ref().expect("minion root");
    assert_eq!(root.formula.as_deref(), Some("pool"));
    assert_eq!(root.reconstruct(), Some(MOONLAIF_MINION_LIFE), "minion Life reconstruct, inputs {:?}", root.inputs);
    assert!(root.child("Life").is_some_and(|c| c.base_value_nonzero()), "minion Life query has BASE rows");
    // `actor = minion` selects the same breakdown as the `Minion.` prefix.
    let m2 = run(doc, &options(saved, 4), "Life", Some("minion"));
    assert_eq!(m2.root, m.root);

    // Infernal Legion's ignite on the PlagueBringer.
    let il = run(doc, &options(saved, 4), "IL", None);
    assert_eq!(il.actor, "il");
    let v = il.value.expect("IL value");
    assert!(close(v, MOONLAIF_IL_IGNITE, 1e-9), "IL {v} want {MOONLAIF_IL_IGNITE}");
    let root = il.root.as_ref().expect("IL root");
    assert_eq!(root.formula.as_deref(), Some("ailment_dps"));
    let rec = root.reconstruct().expect("IL reconstruct");
    assert!(close(rec, v, 1e-9), "IL reconstruct {rec} vs {v}, inputs {:?}", root.inputs);
    assert!(root.child("IgniteDamage").is_some(), "IL IgniteDamage query");

    // Full DPS over groups {4, 8}: per-actor children plus the best ignite.
    let fd_doc = moonlaif_full_dps_doc();
    let fd = run(&fd_doc, &options(saved, 4), "FullDPS", None);
    let v = fd.value.expect("FullDPS value");
    assert!(close(v, MOONLAIF_FULL_DPS_4_8, 1e-9), "FullDPS {{4, 8}} {v} want {MOONLAIF_FULL_DPS_4_8}");
    let root = fd.root.as_ref().expect("FullDPS root");
    let rec = root.reconstruct().expect("FullDPS reconstruct");
    assert!(close(rec, v, 1e-9), "FullDPS reconstruct {rec} vs {v}, inputs {:?}", root.inputs);
    let kids = root.children.as_deref().unwrap_or_default();
    assert!(kids.iter().any(|c| c.key.as_deref() == Some("IgniteDPS") && c.value.is_some_and(|x| close(x, MOONLAIF_IL_IGNITE, 1e-9))), "best ignite child: {kids:?}");
    let skills: Vec<&BreakdownNode> = kids.iter().filter(|c| c.key.as_deref() == Some("TotalDPS")).collect();
    assert!(!skills.is_empty(), "skill children");
    for c in &skills {
        let g = c.input("group").expect("group input");
        assert!(g == 4.0 || g == 8.0, "only groups 4 and 8 pass: {c:?}");
    }
    let sum: f64 = kids.iter().filter_map(|c| c.value).sum();
    assert!(close(sum, v, 1e-9), "children sum {sum} vs FullDPS {v}");
    let none = run(doc, &options(saved, 4), "FullDPS", None);
    assert_eq!(none.value, Some(0.0), "the saved GGG selection is empty");

    // TotalEHP (saved = Pinnacle preset).
    let ehp = run(doc, &options(saved, 4), "TotalEHP", None);
    let v = ehp.value.expect("TotalEHP");
    assert!(close(v, MOONLAIF_TOTAL_EHP, 1e-6), "TotalEHP {v} want {MOONLAIF_TOTAL_EHP}");
    let root = ehp.root.as_ref().expect("EHP root");
    assert_eq!(root.input("TotalEHP"), Some(v));
    assert!(root.child("Life").is_some_and(|c| c.reconstruct() == c.value), "EHP Life child reconstructs");

    // An unknown key: no root, one calc.output_unavailable warning.
    let u = run(doc, &options(saved, 4), "NoSuchOutputKey", None);
    assert!(u.root.is_none() && u.value.is_none());
    let w: Vec<_> = u.diagnostics.iter().filter(|x| x.code == "calc.output_unavailable").collect();
    assert_eq!(w.len(), 1, "{:?}", u.diagnostics);
    assert_eq!(w[0].severity, Severity::Warning);
    assert_eq!(w[0].subject, "NoSuchOutputKey");
}

/// `true` when a query node has a non-zero `BASE` bucket backed by rows.
trait BaseNonZero {
    fn base_value_nonzero(&self) -> bool;
}

impl BaseNonZero for BreakdownNode {
    fn base_value_nonzero(&self) -> bool {
        let b = self.buckets.as_ref().and_then(|b| b.base.clone());
        matches!(b, Some(Some(BucketValue::Value(v))) if v != 0.0) && !bucket_rows(self, "BASE").is_empty()
    }
}

/// The system allocator, counting the current thread's allocations.
struct CountingAlloc;

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

/// Count one allocation (`try_with`: the allocator also runs while a thread shuts down).
fn count_alloc() {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: every call is forwarded unchanged to `System`; the counter is a `const` thread-local
// `Cell` without a destructor, so touching it never allocates.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count_alloc();
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        count_alloc();
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        count_alloc();
        unsafe { System.realloc(p, l, n) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

/// Allocations `f` makes on this thread.
fn allocations<R>(f: impl FnOnce() -> R) -> u64 {
    let before = ALLOCS.with(Cell::get);
    std::hint::black_box(f());
    ALLOCS.with(Cell::get) - before
}

#[test]
fn breakdown_off_builds_no_rows_and_adds_no_overhead() {
    let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let saved = &moonlaif_oracle()["variants"]["saved"]["variant"];
    let doc = moonlaif_doc();
    let opts = options(saved, 4);
    // Warm the shared data.
    let _ = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), doc, &opts);
    reset_rows_built();
    let off = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), doc, &opts);
    assert_eq!(rows_built(), 0, "the breakdown-off path built breakdown rows");
    assert_eq!(off.output("Life"), Some(1837.0));
    // The on path does build rows and leaves the evaluation unchanged.
    let on = run(doc, &opts, "Life", None);
    assert!(rows_built() > 0, "the breakdown-on path builds rows");
    assert_eq!(on.value, off.output("Life"));
    reset_rows_built();

    // Overhead (CAP-08 §10.8) as work, not time: the off path (no probe) allocates the same on
    // every warm run and strictly less than the on path, whose only extra work is the probe.
    let off_run = || allocations(|| evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), doc, &opts));
    let (off_1, off_2) = (off_run(), off_run());
    assert_eq!(rows_built(), 0, "warm breakdown-off runs built rows");
    let on = allocations(|| run(doc, &opts, "Life", None));
    let rows = rows_built();
    eprintln!("warm moonlaif evaluate_build_phase2 allocations: off {off_1}, breakdown(Life) on {on} ({rows} rows)");
    assert_eq!(off_1, off_2, "breakdown-off work is deterministic");
    assert!(off_1 + rows <= on, "breakdown-off made {off_1} allocations, breakdown-on {on} for {rows} rows");
}
