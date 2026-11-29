//! CAP-07 §10 / CAP-08 §10.2 Phase 4 parity (`exact` for ids and equal values, rel 1e-9 for
//! floats) against all three Phase 4 oracle files:
//!
//! 1. `fixtures/adversarial/phase4_templates.oracle.json` — the CAP-07 §10.4 template sweep:
//!    every `Data/Minions.lua` and `Data/Spectres.lua` template at minion levels
//!    {1, 40, 65, 80, 90}, the 20 Beast companions at {65, 80} and every minion template at the
//!    exhausted level table (fallback to level 1). Each evaluation runs the sweep host through the
//!    full pipeline exactly as the oracle does (the host group's template swapped through the
//!    spectre / beast list or the host skill's `minionList`, the level through
//!    `minionLevelTable[host gem level]`) and compares the level tables, the base-stat ModDB rows
//!    of `initMinionModDB`, the derived base stats, the template weapon, the minion skill list
//!    and main skill, and the minion's pipeline outputs.
//! 2. `fixtures/snapshots/moonlaif.phase4.oracle.json` — moonlaif's six minion groups × 4 presets.
//! 3. `fixtures/adversarial/phase4_adversarial.oracle.json` — every Phase 4 adversarial build,
//!    variant and evaluated group.
//!
//! Tests 2 and 3 compare, per evaluation: the actor (type, kind, level, count, main skill, skill
//! list, hidden damage fixup, life table value, template weapon), every requested minion output
//! (`named`) and every output PoB did not produce (`absent`), the minion ModDB queries
//! (`BASE` / `INC` / `MORE` sums of the CAP-07 query stats, `queries.Life` among them), the
//! Infernal Legion derived actors (`IL_KEYS` and absences), the player outputs that depend on
//! minion groups (reservation, `TotalSpectreLife` / `TotalCompanionLife`, ally damage
//! mitigation, minion limits), the summoning skill's reservation inputs and the totem record
//! (`totemLevel`, every `Totem*` output). Only Phase 5 keys are out of scope: Full DPS
//! (`FullDPS`, `FullDotDPS`, CAP-08 §6.6) and EHP (`TotalEHP`, CAP-08 §6.5 Phase 5 gate).
mod common;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use common::*;
use pob2_calc::constants::GameData;
use pob2_calc::minions::MinionEvaluation;
use pob2_calc::{evaluate_build_phase2, Phase2Evaluation, Phase2Options, SkillCatalog};
use pob2_model::{import, BuildDoc, ConfigValue, ImportOptions};
use pob2_mods::ModKind;
use serde_json::Value as J;

/// Keys of the Phase 5 gate (Full DPS roll-up, EHP): never compared in Phase 4.
const PHASE5_KEYS: [&str; 3] = ["TotalEHP", "FullDPS", "FullDotDPS"];
/// Probe-derived minion keys (`Sum("INC", "Life")`, `More("Life")`, their product): PoB's
/// output never holds them; they are compared against `queries.Life`.
const PROBE_KEYS: [&str; 3] = ["LifeInc", "LifeMore", "LifeNetScaling"];

// @spec CAP-06#4.1
fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

/// rel 1e-9 (abs 1e-9 near zero); equal values (ids, integers) compare exactly through it.
// @spec CAP-07#10.2, CAP-08#10.2, README#5.5
fn close(got: f64, want: f64) -> bool {
    got == want || (got - want).abs() <= 1e-9 * f64::max(1.0, want.abs())
}

/// Mismatch collector with a comparison count.
#[derive(Default)]
struct Diff {
    out: Vec<String>,
    compared: usize,
}

impl Diff {
    /// One numeric comparison (`want` from the oracle, `got` from the engine).
    // @spec CAP-07#10.2, CAP-08#10.2
    fn num(&mut self, ctx: &str, k: &str, got: Option<f64>, want: f64) {
        self.compared += 1;
        match got {
            Some(g) if close(g, want) => {}
            g => self.out.push(format!("{ctx}: {k}: got {g:?}, oracle {want}")),
        }
    }

    /// One oracle JSON scalar: numbers through [`Diff::num`], booleans as 0 / 1.
    // @spec CAP-07#10.2
    fn json(&mut self, ctx: &str, k: &str, got: Option<f64>, want: &J) {
        match want {
            J::Number(n) => self.num(ctx, k, got, n.as_f64().unwrap_or(f64::NAN)),
            J::Bool(b) => self.num(ctx, k, got, f64::from(u8::from(*b))),
            _ => {}
        }
    }

    /// An exact equality of ids / strings / counts.
    // @spec CAP-07#10.1
    fn eq<T: PartialEq + std::fmt::Debug>(&mut self, ctx: &str, k: &str, got: T, want: T) {
        self.compared += 1;
        if got != want {
            self.out.push(format!("{ctx}: {k}: got {got:?}, oracle {want:?}"));
        }
    }

    /// A key PoB did not produce must be absent from the engine's output too.
    // @spec CAP-07#10.1, CAP-08#10.2
    fn absent(&mut self, ctx: &str, k: &str, got: Option<f64>) {
        self.compared += 1;
        if let Some(g) = got {
            self.out.push(format!("{ctx}: {k}: got {g}, oracle absent"));
        }
    }
}

/// Config overrides and weapon set of a variant, with the boss preset of `preset`.
// @spec CAP-10#6.4, CAP-10#6.7
fn options(variant: &J, group: u32) -> Phase2Options {
    let mut build = variant_options(variant);
    if let Some(p) = variant.get("preset").and_then(J::as_str) {
        let v = match p { "mapping" => "None", "boss" => "Boss", "pinnacle" => "Pinnacle", "uber" => "Uber", o => panic!("preset {o}") };
        build.overrides = build.overrides.set("enemyIsBoss", ConfigValue::String(v.to_string()));
    }
    Phase2Options { build, main_socket_group: Some(group), main_active_skill: None }
}

/// The BuildDoc of an oracle `input` (PoB XML or GGG JSON).
// @spec CAP-12#4, CAP-02#4
fn load_doc(input: &J) -> BuildDoc {
    let rel = input["path"].as_str().expect("input path");
    import(&String::from_utf8(bytes(rel)).expect("utf8"), Some(pack()), &ImportOptions::default()).expect("build imports")
}

/// `Sum` / `More` of one minion ModDB stat with `cfg = nil` (the probe's `minion_queries`):
/// the store's actor still resolves `actor = "parent"` / `"enemy"` tags.
// @spec CAP-07#6.3, CAP-03#5
fn query(m: &MinionEvaluation, kind: &str, stat: &str) -> f64 {
    match kind {
        "BASE" => m.query(ModKind::Base, stat),
        "INC" => m.query(ModKind::Inc, stat),
        _ => m.query(ModKind::More, stat),
    }
}

/// The minion actor and `output.Minion` of one evaluation against the oracle's minion record.
// @spec CAP-07#4.3, CAP-07#6.1, CAP-07#6.2, CAP-07#6.3, CAP-07#10.1, CAP-07#10.2
fn minion_diff(d: &mut Diff, ctx: &str, m: Option<&MinionEvaluation>, want: &J) {
    let Some(m) = m else {
        d.out.push(format!("{ctx}: no minion actor, oracle has {:?}", want["type"].as_str()));
        return;
    };
    let ctx = &format!("{ctx} minion");
    d.eq(ctx, "type", m.actor.template.id.as_str(), want["type"].as_str().unwrap_or_default());
    let kind = match m.actor.kind {
        pob2_calc::minions::MinionKind::Minion => "minion",
        pob2_calc::minions::MinionKind::Spectre => "spectre",
        pob2_calc::minions::MinionKind::Companion => "companion",
        pob2_calc::minions::MinionKind::Totem => "totem",
    };
    d.eq(ctx, "kind", kind, want["kind"].as_str().unwrap_or_default());
    d.json(ctx, "level", Some(m.actor.level), &want["level"]);
    d.json(ctx, "count", Some(m.actor.count), &want["count"]);
    d.json(ctx, "hiddenDamageFixup", Some(m.actor.base.hidden_damage_fixup), &want["hiddenDamageFixup"]);
    d.eq(ctx, "main_skill_id", m.main_skill_id.as_deref(), want["main_skill_id"].as_str());
    let skills: Vec<&str> = want["skills"].as_array().into_iter().flatten().filter_map(|s| s["id"].as_str()).collect();
    d.eq(ctx, "skills", m.actor.skill_list.iter().map(String::as_str).collect::<Vec<_>>(), skills);
    let w = &want["weaponData1"];
    let wd = m.actor.weapon.source();
    for k in ["AttackRate", "CritChance", "PhysicalMin", "PhysicalMax"] {
        if let Some(v) = w.get(k) {
            d.json(ctx, &format!("weaponData1.{k}"), wd.get(k).copied(), v);
        }
    }
    if let Some(r) = w.get("range") {
        d.json(ctx, "weaponData1.range", m.actor.weapon.range, r);
    }
    if let Some(t) = w["type"].as_str() {
        d.eq(ctx, "weaponData1.type", m.actor.weapon.weapon_type.as_str(), t);
    }
    // Requested outputs, and every requested key PoB did not produce.
    for (k, v) in want["named"].as_object().into_iter().flatten() {
        if !PHASE5_KEYS.contains(&k.as_str()) {
            d.json(ctx, k, m.get(k), v);
        }
    }
    for k in want["absent"].as_array().into_iter().flatten().filter_map(J::as_str) {
        if !PROBE_KEYS.contains(&k) && !PHASE5_KEYS.contains(&k) {
            d.absent(ctx, k, m.get(k));
        }
    }
    // ModDB queries (cfg = nil): `queries.Life.{INC,MORE}` are the probe keys' ground truth.
    let ql = &want["queries"]["Life"];
    d.json(ctx, "LifeInc", m.get("LifeInc"), &ql["INC"]);
    d.json(ctx, "LifeMore", m.get("LifeMore"), &ql["MORE"]);
    if let (Some(i), Some(mo)) = (ql["INC"].as_f64(), ql["MORE"].as_f64()) {
        d.num(ctx, "LifeNetScaling", m.get("LifeNetScaling"), (1.0 + i / 100.0) * mo);
    }
    for (stat, q) in want["queries"].as_object().into_iter().flatten() {
        if stat == "flags" {
            continue;
        }
        for kind in ["BASE", "INC", "MORE"] {
            if let Some(v) = q.get(kind) {
                d.json(ctx, &format!("query {stat}.{kind}"), Some(query(m, kind, stat)), v);
            }
        }
    }
}

/// Infernal Legion derived actors (CAP-07 §4.4, §6.5): ids, counts, `IL_KEYS` and absences.
// @spec CAP-07#4.4, CAP-07#6.5, CAP-07#10.3
fn derived_diff(d: &mut Diff, ctx: &str, m: Option<&MinionEvaluation>, want: &J) {
    let actors = want["actors"].as_array().cloned().unwrap_or_default();
    let got = m.map(|m| m.derived.as_slice()).unwrap_or_default();
    d.eq(ctx, "derived actor count", got.len(), actors.len());
    for (a, w) in got.iter().zip(&actors) {
        let ctx = &format!("{ctx} {}", a.id);
        d.eq(ctx, "id", a.id.as_str(), w["id"].as_str().unwrap_or_default());
        d.eq(ctx, "skill", a.skill_id.as_str(), w["skill"].as_str().unwrap_or_default());
        d.json(ctx, "count", Some(a.count), &w["count"]);
        d.json(ctx, "owner_group", Some(a.owner_group as f64), &w["owner_group"]);
        d.json(ctx, "IL_IgniteDPS", a.outputs.get("IgniteDPS"), &w["IL_IgniteDPS"]);
        for (k, v) in w["named"].as_object().into_iter().flatten() {
            d.json(ctx, k, a.outputs.get(k), v);
        }
        for k in w["absent"].as_array().into_iter().flatten().filter_map(J::as_str) {
            d.absent(ctx, k, a.outputs.get(k));
        }
    }
}

/// Player outputs that depend on minion groups (`PLAYER_KEYS` minus the Phase 5 keys), the
/// summoning skill's reservation inputs and the totem record.
// @spec CAP-07#4.1, CAP-07#6.4, CAP-06#6.6, CAP-08#6.6, CAP-08#10.2
fn player_diff(d: &mut Diff, ctx: &str, r: &Phase2Evaluation, e: &J) {
    let pctx = &format!("{ctx} player");
    for (k, v) in e["player"].as_object().into_iter().flatten() {
        if !PHASE5_KEYS.contains(&k.as_str()) {
            d.json(pctx, k, r.output(k), v);
        }
    }
    for k in e["player_absent"].as_array().into_iter().flatten().filter_map(J::as_str) {
        d.absent(pctx, k, r.output(k));
    }
    // Reservation inputs of the summoning skill (spectreReservation flat, companionReservation %).
    let res = &e["reservation"];
    if let Some(m) = r.minion.as_ref() {
        let t = &m.actor.template;
        d.eq(ctx, "spectreReservation", t.spectre_reservation, res["spectreReservation"].as_f64());
        d.eq(ctx, "companionReservation", t.companion_reservation, res["companionReservation"].as_f64());
    }
    // Totem main skill: `totemLevel` and every `Totem*` / `ActiveTotemLimit` output.
    if let Some(t) = e.get("totem").filter(|t| t.is_object()) {
        let tctx = &format!("{ctx} totem");
        d.json(tctx, "totemLevel", r.output("TotemLevel"), &t["totemLevel"]);
        for (k, v) in t["output"].as_object().into_iter().flatten() {
            d.json(tctx, k, r.output(k), v);
        }
    }
}

/// Every evaluated group of every variant of one Phase 4 oracle build.
// @spec CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-08#10.2
fn build_diff(d: &mut Diff, label: &str, b: &J) -> usize {
    let doc = load_doc(&b["input"]);
    let mut evals = 0;
    for vid in b["variant_order"].as_array().into_iter().flatten().filter_map(J::as_str) {
        let v = &b["variants"][vid];
        for g in v["evaluated_groups"].as_array().into_iter().flatten().filter_map(J::as_u64) {
            let e = &v["evaluations"][g.to_string()];
            let ctx = format!("{label}/{vid}/g{g}");
            let r = evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), &doc, &options(&v["variant"], g as u32));
            evals += 1;
            match e.get("minion").filter(|m| m.is_object()) {
                Some(m) => minion_diff(d, &ctx, r.minion.as_ref(), m),
                None => {
                    if let Some(m) = &r.minion {
                        d.out.push(format!("{ctx}: engine built minion {} but the oracle has none", m.actor.template.id));
                    }
                }
            }
            derived_diff(d, &ctx, r.minion.as_ref(), &e["derived_actors"]);
            player_diff(d, &ctx, &r, e);
            let errs: Vec<_> = r.diagnostics.iter().filter(|x| x.code.starts_with("minion.") && x.is_error()).map(|x| x.code.clone()).collect();
            d.eq(&ctx, "minion error diagnostics", errs, Vec::<String>::new());
        }
    }
    evals
}

/// Mismatches grouped by key with a few examples (the failure message of a parity test).
// @spec CAP-12#6.3
fn report(d: &Diff) -> String {
    let mut by_key: BTreeMap<String, Vec<&String>> = BTreeMap::new();
    for m in &d.out {
        let key = m.split(": ").nth(1).unwrap_or("?").to_string();
        by_key.entry(key).or_default().push(m);
    }
    let mut s = format!("{} mismatches of {} comparisons over {} keys:\n", d.out.len(), d.compared, by_key.len());
    let mut keys: Vec<_> = by_key.into_iter().collect();
    keys.sort_by_key(|b| std::cmp::Reverse(b.1.len()));
    for (k, v) in keys {
        s.push_str(&format!("  [{}] {k}\n", v.len()));
        for x in v.iter().take(3) {
            s.push_str(&format!("      {x}\n"));
        }
    }
    s
}

// @spec CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-07#4.4, CAP-07#6.5, CAP-07#6.7, CAP-08#10.2
#[test]
fn moonlaif_phase4_oracle_is_exact() {
    let snap = json("fixtures/snapshots/moonlaif.phase4.oracle.json");
    assert_eq!(snap["variant_order"], serde_json::json!(["saved", "mapping", "pinnacle", "uber"]));
    assert_eq!(snap["evaluated_groups"], serde_json::json!([1, 3, 4, 7, 8, 10]));
    let mut d = Diff::default();
    let evals = build_diff(&mut d, "moonlaif", &snap);
    eprintln!("moonlaif Phase 4: {evals} evaluations, {} comparisons, {} mismatches", d.compared, d.out.len());
    assert_eq!(evals, 4 * 6);
    assert!(d.out.is_empty(), "{}", report(&d));
}

// @spec CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-07#10.5, CAP-07#6.3, CAP-07#6.4, CAP-07#6.5, CAP-07#7, CAP-08#10.2
#[test]
fn phase4_adversarial_builds_are_exact() {
    let a = json("fixtures/adversarial/phase4_adversarial.oracle.json");
    let order: Vec<&str> = a["build_order"].as_array().expect("build_order").iter().filter_map(J::as_str).collect();
    assert_eq!(order.len(), 8, "p4_01..p4_08");
    let mut d = Diff::default();
    let (mut variants, mut evals) = (0, 0);
    for k in &order {
        let b = &a["builds"][*k];
        variants += b["variant_order"].as_array().map_or(0, Vec::len);
        evals += build_diff(&mut d, k, b);
    }
    eprintln!("Phase 4 adversarial: {} builds, {variants} variants, {evals} evaluations, {} comparisons, {} mismatches", order.len(), d.compared, d.out.len());
    assert_eq!((variants, evals), (53, 248));
    assert!(d.out.is_empty(), "{}", report(&d));
}

/// The sweep host's game data with `minionLevelTable[gem]` patched to `level` (`None` = the
/// exhausted table: the entry is removed, as the oracle's `nil`).
// @spec CAP-07#6.1, CAP-07#10.4
fn patched_game(gem: usize, level: Option<f64>) -> GameData {
    let mut g = game().clone();
    match level {
        Some(l) => g.minion.level_table[gem - 1] = l,
        None => g.minion.level_table.truncate(gem - 1),
    }
    g
}

/// The base-stat ModDB rows `initMinionModDB` wrote (`<stat>:<TYPE>:<source>` for sources
/// `Base` / `Hidden Level Scaling`, the probe's `base_rows`).
// @spec CAP-07#6.2, CAP-07#10.4
fn base_rows(m: &MinionEvaluation) -> BTreeMap<String, f64> {
    let stats = ["Life", "LifeConvertToEnergyShield", "Armour", "Evasion", "FireResist", "ColdResist", "LightningResist", "ChaosResist", "CritMultiplier", "ProjectileCount", "Damage"];
    // Raw rows (`db.mods[stat]`, no tag evaluation) in PoB's insertion order: the shared
    // `initModDB` base layer first, then the minion's own rows; a repeated key keeps the last.
    let mut layers = vec![&m.mod_db];
    while let Some(p) = layers.last().and_then(|l| l.parent()) {
        layers.push(p);
    }
    let mut out = BTreeMap::new();
    for db in layers.into_iter().rev() {
        for stat in stats {
            for x in db.mods(stat) {
                let src = x.source_label.as_deref().unwrap_or("");
                if src != "Base" && src != "Hidden Level Scaling" {
                    continue;
                }
                let kind = match x.kind {
                    ModKind::Base => "BASE",
                    ModKind::Inc => "INC",
                    ModKind::More => "MORE",
                    _ => continue,
                };
                if let Some(v) = x.value.as_f64() {
                    out.insert(format!("{}:{kind}:{src}", x.name), v);
                }
            }
        }
    }
    out
}

/// One sweep evaluation (template × level) against the oracle record.
// @spec CAP-07#6.1, CAP-07#6.2, CAP-07#4.3, CAP-07#10.4
fn sweep_diff(d: &mut Diff, ctx: &str, g: &GameData, r: &Phase2Evaluation, want: &J) {
    let Some(m) = r.minion.as_ref() else {
        d.out.push(format!("{ctx}: no minion actor"));
        return;
    };
    d.json(ctx, "minion_level", Some(m.actor.level), &want["minion_level"]);
    d.json(ctx, "hiddenDamageFixup", Some(m.actor.base.hidden_damage_fixup), &want["hiddenDamageFixup"]);
    let lvl = m.actor.level;
    let t = &g.minion;
    let at = |v: &[f64]| pob2_calc::constants::CombatData::at(v, lvl);
    let life_table = if m.actor.template.hostile { at(&t.monster_life) } else { at(&t.ally_life) };
    d.json(ctx, "lifeTableValue", Some(life_table), &want["lifeTableValue"]);
    for (k, got) in [("monsterAllyLifeTable", at(&t.ally_life)), ("monsterLifeTable", at(&t.monster_life)), ("monsterAllyDamageTable", at(&t.ally_damage)), ("monsterDamageTable", at(&t.monster_damage)), ("monsterArmourTable", at(&g.combat.monster_armour)), ("monsterEvasionTable", at(&g.combat.monster_evasion))] {
        d.json(ctx, &format!("tables.{k}"), Some(got), &want["tables"][k]);
    }
    // Base-stat rows: same set of rows, same values.
    let rows = base_rows(m);
    let wrows = want["base"].as_object().cloned().unwrap_or_default();
    d.eq(ctx, "base row keys", rows.keys().cloned().collect::<Vec<_>>(), wrows.keys().cloned().collect::<Vec<_>>());
    for (k, v) in &wrows {
        d.json(ctx, &format!("base {k}"), rows.get(k).copied(), v);
    }
    // Derived base stats (PoB's expressions) through the actor.
    let b = &m.actor.base;
    let dv = &want["derived"];
    for (k, got) in [("life", b.life), ("armour", b.armour), ("evasion", b.evasion), ("baseDamage", b.base_damage), ("hiddenDamageFixup", b.hidden_damage_fixup), ("physicalMin", b.physical_min), ("physicalMax", b.physical_max)] {
        d.json(ctx, &format!("derived.{k}"), Some(got), &dv[k]);
    }
    d.eq(ctx, "derived.esConvert", b.life_to_energy_shield, dv["esConvert"].as_f64());
    let res = if want["summonBeast"].as_bool() == Some(true) { m.actor.template.companion_resists } else { m.actor.template.resists };
    d.json(ctx, "derived.fireResist", Some(res[0]), &dv["fireResist"]);
    d.json(ctx, "derived.chaosResist", Some(res[3]), &dv["chaosResist"]);
    // Template weapon (when the minion does not wield the player's).
    d.eq(ctx, "template_weapon", !m.actor.weapon.from_player, want["template_weapon"].as_bool() == Some(true));
    if let Some(w) = want["weapon"].as_object() {
        let src = m.actor.weapon.source();
        for (k, v) in w {
            d.json(ctx, &format!("weapon.{k}"), src.get(k).copied(), v);
        }
    }
    let skills: Vec<&str> = want["skills"].as_array().into_iter().flatten().filter_map(J::as_str).collect();
    d.eq(ctx, "skills", m.actor.skill_list.iter().map(String::as_str).collect::<Vec<_>>(), skills);
    d.eq(ctx, "main_skill", m.main_skill_id.as_deref(), want["main_skill"].as_str());
    // Pipeline outputs of the swept minion.
    for (k, v) in want["output"].as_object().into_iter().flatten() {
        // Registered divergence `beyond_pob.infusion_and_skill_stats` (docs/divergences.json):
        // `CorpseBeetleExplode` ("Sandblast") carries `active_skill_damage_+%_final_vs_unique_enemies = 40`,
        // which PoB2 left unmapped. Against the Pinnacle Boss sweep host (`enemy.Condition:Unique`),
        // Rust's physical hit/DPS is strictly > 1.40x (and < 1.96x with boss armour penetration) of the
        // legacy oracle; pin that actively so the divergence can never silently regress or go stale.
        if m.main_skill_id.as_deref() == Some("CorpseBeetleExplode") && matches!(k.as_str(), "AverageHit" | "TotalDPS") {
            d.compared += 1;
            match (m.get(k), v.as_f64()) {
                (Some(got), Some(oracle)) if got > oracle * 1.40 && got < oracle * 1.96 => {}
                (got, oracle) => d.out.push(format!("{ctx}: output.{k} (beyond_pob.infusion_and_skill_stats): got {got:?}, expected > 1.40x oracle {oracle:?}")),
            }
            continue;
        }
        d.json(ctx, &format!("output.{k}"), m.get(k), v);
    }
    let exhausted = r.diagnostics.iter().any(|x| x.code == "minion.level_table_exhausted" && x.subject.contains(&format!("group {} ", m.group)));
    d.eq(ctx, "level_table_exhausted", exhausted, want["level_table_exhausted"].as_bool() == Some(true));
}

// @spec CAP-07#10.4, CAP-07#6.1, CAP-07#6.2, CAP-07#6.4, CAP-07#4.2, CAP-07#4.3
#[test]
fn template_sweep_matches_the_oracle() {
    let o = json("fixtures/adversarial/phase4_templates.oracle.json");
    let host_doc = load_doc(&o["host"]["input"]);
    let mut d = Diff::default();
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut cat = catalog().clone();
    for section in o["section_order"].as_array().expect("section_order").iter().filter_map(J::as_str) {
        let sec = &o["sections"][section];
        assert!(sec["errors"].as_array().is_some_and(Vec::is_empty), "{section}: oracle errors");
        let kind = sec["kind"].as_str().expect("kind");
        let host = sec["host"].as_str().expect("host");
        let host_skill = sec["host_skill"].as_str().expect("host_skill");
        let gem = sec["host_gem_level"].as_u64().expect("host gem level") as usize;
        let group = host_doc.groups().iter().position(|g| g.label == host).expect("host group") + 1;
        let levels: Vec<Option<f64>> = sec["levels"].as_array().expect("levels").iter().map(J::as_f64).collect();
        let games: Vec<GameData> = levels.iter().map(|l| patched_game(gem, *l)).collect();
        let saved_list = cat.effects[host_skill].minion_list.clone();
        let ids: Vec<&str> = sec["ids"].as_array().expect("ids").iter().filter_map(J::as_str).collect();
        for id in &ids {
            let rec = &sec["templates"][*id];
            // The template through the spectre / beast list or the host skill's minion list.
            let mut doc = host_doc.clone();
            match kind {
                "spectre" => doc.spectres = vec![id.to_string()],
                "companion" => doc.beasts = vec![id.to_string()],
                _ => cat.effects.get_mut(host_skill).expect("host effect").minion_list = vec![id.to_string()],
            }
            let set = doc.selection.active_skill_set;
            let idx = doc.skill_sets.iter().position(|s| s.id == set).unwrap_or(0);
            doc.skill_sets[idx].groups[group - 1].gems[0].skill_minion = Some(id.to_string());
            let lv = rec["levels"].as_array().expect("levels");
            assert_eq!(lv.len(), levels.len(), "{section} {id}");
            for (i, want) in lv.iter().enumerate() {
                assert!(want.get("error").is_none(), "{section} {id}: oracle error {}", want["error"]);
                let g = &games[i];
                let r = evaluate_build_phase2(pack(), g, parser(), tree_data(), &cat, &doc, &Phase2Options { main_socket_group: Some(group as u32), ..Default::default() });
                let ctx = format!("{section}/{id}@{}", want["level"]);
                sweep_diff(&mut d, &ctx, g, &r, want);
                let c = counts.entry(section.to_string()).or_default();
                c.1 += 1;
                if i == 0 {
                    c.0 += 1;
                }
            }
        }
        cat.effects.get_mut(host_skill).expect("host effect").minion_list = saved_list;
        let want = &o["counts"][section];
        assert_eq!(counts[section], (want["templates"].as_u64().unwrap() as usize, want["evaluations"].as_u64().unwrap() as usize), "{section} counts");
    }
    eprintln!("template sweep: {counts:?}, {} comparisons, {} mismatches", d.compared, d.out.len());
    assert!(d.out.is_empty(), "{}", report(&d));
}
