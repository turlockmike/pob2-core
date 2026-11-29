//! Breakdown mode (CAP-08 §4 Breakdown, §6.7 Provenance; CAP-11 §5.3 `breakdown_tree`): the
//! formula tree of one output key with its CAP-03 `Tabulate` rows per multiplier bucket and the
//! provenance of every row.
//!
//! A breakdown runs the ordinary Phase 2 pipeline with a capturing [`Phase2Probe`] that reads
//! the final player / enemy / minion state; [`crate::evaluate_build_phase2`] passes no probe, so
//! the normal path neither allocates breakdown rows nor resolves source labels
//! ([`rows_built`] counts every row this module builds, per thread).
//!
//! Each root carries a formula id and its named inputs; [`BreakdownNode::reconstruct`]
//! re-evaluates the formula from those inputs alone, so a caller can check that the breakdown
//! explains the engine value. Children are one node per query (`label` = the query name, e.g.
//! `Life`, `LifeConvert`, `IgniteDamage`) whose buckets are the engine's `Sum` / `More` /
//! `Override` values and whose rows are the tabulated mods; their children aggregate the rows
//! per bucket and source.
//!
//! `source.kind` / `source.ref` resolve the engine's source labels against the BuildDoc and the
//! tree graph: `Tree:<id>` → `tree_node` (node id), `Item:<id>:<name>` → `item` (the slot of
//! the active item set or `Jewel <node>`; a socketed rune's line → `rune`), `Rune:<slot>` →
//! `rune` (character rune slot), `Skill:<effect>` → `gem` (`{group, index}`; a `GlobalEffect`
//! row → `buff`), `Custom:` / `Config` / `EnemyConfig` / `Boss` / `Quest:` → `config`, `Base` →
//! `base` (class), attribute / conversion labels → `derived`. Node ids are stable paths
//! (`player.Life/Life/base/node:33141`).

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_mods::round::{round0, trunc};
use pob2_mods::{Mod, ModDB, ModKind, ModParser, QueryConfig, TagKind};
use pob2_tree::TreeGraph;
use serde_json::{json, Value};

use crate::ailments::dot_cfg_of;
use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::defence::{defence_resources, ARMOUR_SLOTS, RESIST_TYPES};
use crate::fulldps::{evaluate_full_dps, FullDpsOptions, FullDpsResult, FullDpsSelection};
use crate::gem::SkillCatalog;
use crate::minions::{relayer_mod_db, with_minion_env};
use crate::offence::{OCfg, Off};
use crate::perform::Env;
use crate::phase1::TreeData;
use crate::phase2::{run_phase2, Phase2Evaluation, Phase2Options, Phase2Probe};
use crate::skills::{ActiveSkill, SkillSet};
use crate::CAP08;

thread_local! {
    /// Breakdown rows built on this thread (CAP-08 §10.8 zero-allocation check).
    static ROWS_BUILT: Cell<u64> = const { Cell::new(0) };
}

/// Breakdown rows built on the current thread since the last [`reset_rows_built`].
// @spec CAP-08#6.7, CAP-08#10.8
pub fn rows_built() -> u64 {
    ROWS_BUILT.with(Cell::get)
}

/// Reset the current thread's [`rows_built`] counter.
// @spec CAP-08#6.7, CAP-08#10.8
pub fn reset_rows_built() {
    ROWS_BUILT.with(|c| c.set(0));
}

// ---- Domain types (1:1 with `pob2_sdk::phase5`) ------------------------------------------------

/// Where a breakdown entry comes from (SDK `BreakdownSourceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BreakdownSourceKind {
    TreeNode,
    Item,
    Rune,
    Gem,
    Config,
    Base,
    Buff,
    Derived,
}

impl BreakdownSourceKind {
    /// Wire tag (`tree_node`, `item`, …).
    // @spec CAP-11#5.3
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TreeNode => "tree_node",
            Self::Item => "item",
            Self::Rune => "rune",
            Self::Gem => "gem",
            Self::Config => "config",
            Self::Base => "base",
            Self::Buff => "buff",
            Self::Derived => "derived",
        }
    }
}

/// Breakdown provenance (SDK `BreakdownSource`): `ref_id` is a tree node id (number), an
/// `inspect` slot (string), a `groups` gem (`{group, index}`) or a config var (string).
#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownSource {
    pub kind: BreakdownSourceKind,
    pub ref_id: Option<Value>,
    pub label: Option<String>,
}

/// One contributing mod row (SDK `BreakdownRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownRow {
    pub value: Option<f64>,
    /// Mod text (`"25 INC EnergyShield"`).
    pub mod_text: Option<Value>,
    /// `BASE`, `INC`, `MORE`, `OVERRIDE`, `FLAG`.
    pub mod_type: Option<String>,
    pub source: Option<BreakdownSource>,
    /// The engine's source label verbatim (`Tree:116`).
    pub label: Option<String>,
}

/// One multiplier bucket: the engine value, or the rows contributing to it (SDK `BucketValue`).
#[derive(Debug, Clone, PartialEq)]
pub enum BucketValue {
    Value(f64),
    Rows(Vec<BreakdownRow>),
}

/// CAP-08 multiplier buckets (SDK `BreakdownBuckets`); `Some(None)` is an explicit `null`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BreakdownBuckets {
    pub base: Option<Option<BucketValue>>,
    pub inc: Option<Option<BucketValue>>,
    pub more: Option<Option<BucketValue>>,
    pub override_val: Option<Option<BucketValue>>,
    pub flags: Option<Value>,
}

impl BreakdownBuckets {
    /// The numeric value of a bucket (`None` = absent, `null` or rows).
    // @spec CAP-08#4
    fn num(b: &Option<Option<BucketValue>>) -> Option<f64> {
        match b {
            Some(Some(BucketValue::Value(v))) => Some(*v),
            _ => None,
        }
    }

    /// `base` as a number.
    // @spec CAP-08#4
    pub fn base_value(&self) -> Option<f64> {
        Self::num(&self.base)
    }

    /// `inc` as a number.
    // @spec CAP-08#4
    pub fn inc_value(&self) -> Option<f64> {
        Self::num(&self.inc)
    }

    /// `more` as a number.
    // @spec CAP-08#4
    pub fn more_value(&self) -> Option<f64> {
        Self::num(&self.more)
    }

    /// `override` as a number.
    // @spec CAP-08#4
    pub fn override_value(&self) -> Option<f64> {
        Self::num(&self.override_val)
    }
}

/// One named formula input (SDK `BreakdownInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownInput {
    pub name: String,
    pub value: Option<f64>,
}

/// One breakdown tree entry with a stable `node_id` (SDK `BreakdownTreeNode`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BreakdownNode {
    pub node_id: String,
    pub label: String,
    pub value: Option<f64>,
    /// Output key (root) or query name (child) this entry evaluates.
    pub key: Option<String>,
    /// Formula id (`pool`, `defence`, `attribute`, `resist`, `hit_dps`, `combined_dps`,
    /// `ailment_dps`, `full_dps`, `output`, `sum`, `source`).
    pub formula: Option<String>,
    pub inputs: Option<Vec<BreakdownInput>>,
    pub buckets: Option<BreakdownBuckets>,
    pub rows: Option<Vec<BreakdownRow>>,
    pub source: Option<BreakdownSource>,
    pub children: Option<Vec<BreakdownNode>>,
}

impl BreakdownNode {
    /// Direct child by label.
    // @spec CAP-08#4
    pub fn child(&self, label: &str) -> Option<&BreakdownNode> {
        self.children.as_deref().unwrap_or_default().iter().find(|c| c.label == label)
    }

    /// Named input value.
    // @spec CAP-08#4
    pub fn input(&self, name: &str) -> Option<f64> {
        self.inputs.as_deref().unwrap_or_default().iter().find(|i| i.name == name).and_then(|i| i.value)
    }

    /// Visit this node and every descendant depth-first, parents before children.
    // @spec CAP-08#4
    pub fn walk<'n>(&'n self, f: &mut dyn FnMut(&'n BreakdownNode)) {
        f(self);
        for c in self.children.as_deref().unwrap_or_default() {
            c.walk(f);
        }
    }

    /// Re-evaluate this node's formula from its named inputs alone (CAP-08 §10.7): the value
    /// the engine produced when the breakdown explains it. `None` for formulas that only
    /// restate an output (`output`, `sum`, `source`) or when an input is missing.
    // @spec CAP-08#6.7, CAP-08#10.7
    pub fn reconstruct(&self) -> Option<f64> {
        let i = |n: &str| self.input(n);
        let ov = i("override");
        match self.formula.as_deref()? {
            "pool" => {
                if i("chaos_inoculation") == Some(1.0) {
                    return Some(1.0);
                }
                if let Some(o) = ov {
                    return Some(o);
                }
                let (base, conv, extra, inc, more, total) = (i("base")?, i("conv")?, i("extra")?, i("inc")?, i("more")?, i("total")?);
                Some(f64::max(round0((base * (1.0 - conv / 100.0) + extra) * (1.0 + inc / 100.0) * more + total), 1.0))
            }
            "defence" => {
                if i("cannot_have") == Some(1.0) {
                    return Some(0.0);
                }
                if let Some(o) = ov {
                    return Some(o);
                }
                let inc = 1.0 + i("inc")? / 100.0 + i("inc_extra")? / 100.0;
                let v = i("slot_total")? + (i("global_base")? * inc * i("more")? + i("total_base")?);
                Some(f64::max(round0(v), 0.0))
            }
            "attribute" => {
                let base = i("base")?;
                if base == 0.0 {
                    return Some(0.0);
                }
                Some(f64::max(round0(base * ((1.0 + i("inc")? / 100.0) * i("more")?)), 0.0))
            }
            "resist" => {
                let total = trunc(match ov {
                    Some(o) => o,
                    None => i("base")? * f64::max((1.0 + i("inc")? / 100.0) * i("more")?, 0.0),
                });
                Some(f64::max(f64::min(total, i("max")?), i("floor")?))
            }
            "hit_dps" => Some(i("AverageDamage")? * i("Speed")? * i("DpsMultiplier")? * i("QuantityMultiplier")?),
            "combined_dps" => {
                let base = if i("showAverage") == Some(1.0) { i("AverageDamage")? } else { i("TotalDPS")? + i("TotalDotDPS")? };
                Some(base * f64::max(1.0, i("CullMultiplier")?) * i("ReservationDpsMultiplier")?)
            }
            "ailment_dps" => {
                let d = i("duration")?;
                (d != 0.0).then(|| i("damage").map(|x| x / d)).flatten()
            }
            "full_dps" => {
                let combined = i("skills")? + i("impale")? + i("total_dot_dps")?;
                let cull = i("cull_multiplier")?;
                Some(if cull > 1.0 { combined + combined * (cull - 1.0) } else { combined })
            }
            _ => None,
        }
    }
}

/// The result of one breakdown: the root (or `None` with `calc.output_unavailable` when the
/// key was not produced for the actor / skill) plus the evaluation's diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownEval {
    /// Requested key as given (`Life`, `Minion.Life`, `IL`, …).
    pub stat: String,
    /// `player`, `minion` or `il`.
    pub actor: String,
    /// The engine value of the key.
    pub value: Option<f64>,
    pub root: Option<BreakdownNode>,
    pub diagnostics: Vec<Diagnostic>,
}

// ---- Plans -----------------------------------------------------------------------------------

/// Which actor a key belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Actor {
    Player,
    Minion,
    Il,
}

impl Actor {
    // @spec CAP-11#5.3
    fn as_str(self) -> &'static str {
        match self {
            Actor::Player => "player",
            Actor::Minion => "minion",
            Actor::Il => "il",
        }
    }
}

/// How one key is explained.
#[derive(Debug, Clone, PartialEq)]
enum Plan {
    /// `Life` / `Mana` / `Spirit` (`calcs.doActorLifeManaSpirit`).
    Pool(&'static str),
    /// Index into [`defence_resources`] (Armour 0, Evasion 1, ES 2, Ward 5).
    Defence(usize),
    Attribute(&'static str),
    Resist(&'static str),
    HitDps,
    CombinedDps,
    /// Damaging ailment and its damage type.
    Ailment(&'static str, &'static str),
    /// Infernal Legion's ignite on the main skill's minion.
    Il,
    FullDps,
    Ehp,
    MaxHit(&'static str),
    Generic,
}

/// The actor, bare output key and plan of a request.
// @spec CAP-08#5, CAP-11#5.3
fn plan_of(stat: &str, actor: Option<&str>) -> (Actor, String, Plan) {
    let (actor, key) = match stat.strip_prefix("Minion.") {
        Some(k) => (Actor::Minion, k.to_string()),
        None if stat == "IL" || actor == Some("il") => (Actor::Il, "IgniteDPS".to_string()),
        None if actor == Some("minion") => (Actor::Minion, stat.to_string()),
        None => (Actor::Player, stat.to_string()),
    };
    if actor == Actor::Il {
        return (actor, key, Plan::Il);
    }
    let pick = |list: &[&'static str], k: &str| list.iter().copied().find(|x| *x == k);
    let plan = if let Some(p) = pick(&["Life", "Mana", "Spirit"], &key) {
        Plan::Pool(p)
    } else if let Some(i) = ["Armour", "Evasion", "EnergyShield"].iter().position(|x| *x == key) {
        Plan::Defence(i)
    } else if key == "Ward" {
        Plan::Defence(5)
    } else if actor == Actor::Minion {
        Plan::Generic
    } else if let Some(a) = pick(&["Str", "Dex", "Int"], &key) {
        Plan::Attribute(a)
    } else if let Some(e) = RESIST_TYPES.iter().copied().find(|e| key == format!("{e}Resist")) {
        Plan::Resist(e)
    } else if let Some((a, t)) = [("Ignite", "Fire"), ("Bleed", "Physical"), ("Poison", "Chaos")].into_iter().find(|(a, _)| key == format!("{a}DPS")) {
        Plan::Ailment(a, t)
    } else if let Some(t) = DMG_TYPES.iter().copied().find(|t| key == format!("{t}MaximumHitTaken")) {
        Plan::MaxHit(t)
    } else {
        match key.as_str() {
            "TotalDPS" => Plan::HitDps,
            "CombinedDPS" => Plan::CombinedDps,
            "FullDPS" => Plan::FullDps,
            "TotalEHP" => Plan::Ehp,
            _ => Plan::Generic,
        }
    };
    (actor, key, plan)
}

/// Damage types in `dmgTypeList` order.
const DMG_TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];

/// `true` for Lightning / Cold / Fire.
// @spec CAP-08#6.3
fn is_elemental(t: &str) -> bool {
    matches!(t, "Lightning" | "Cold" | "Fire")
}

// ---- Entry point -----------------------------------------------------------------------------

/// The breakdown of `stat` for `actor` (`player` default, `minion`; `Minion.<key>` and `IL`
/// select the actor themselves) on one Phase 2 evaluation of `doc` with `opts` (main socket
/// group, config, preset). `FullDPS` runs [`evaluate_full_dps`] over the saved selection.
// @spec CAP-08#4, CAP-08#5, CAP-08#6.7, CAP-11#5.3
#[allow(clippy::too_many_arguments)]
pub fn breakdown(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, stat: &str, actor: Option<&str>) -> BreakdownEval {
    let (actor, key, plan) = plan_of(stat, actor);
    let root_id = format!("{}.{}", actor.as_str(), if actor == Actor::Il { "IL" } else { key.as_str() });
    let mut res = Resolver::new(doc, &tree.ctx.graph, game, parser);
    if plan == Plan::FullDps {
        let r = evaluate_full_dps(pack, game, parser, tree, cat, doc, &FullDpsOptions { build: opts.build.clone(), selection: FullDpsSelection::Saved, threads: 1 });
        let root = full_dps_node(&mut res, doc, &root_id, &r);
        return BreakdownEval { stat: stat.to_string(), actor: actor.as_str().to_string(), value: Some(r.full_dps), root: Some(root), diagnostics: r.diagnostics };
    }
    let mut cap = Capture { res, actor, plan: plan.clone(), key: key.clone(), root_id: root_id.clone(), out: None };
    let eval = run_phase2(pack, game, parser, tree, cat, doc, opts, Some(&mut cap), None);
    let value = match actor {
        Actor::Player => eval.output(&key),
        Actor::Minion => eval.minion.as_ref().and_then(|m| m.output.get(&key)),
        Actor::Il => eval.minion.as_ref().and_then(|m| m.derived.first()).and_then(|d| d.outputs.get("IgniteDPS")),
    };
    let mut diagnostics = eval.diagnostics.clone();
    let Some(v) = value else {
        diagnostics.push(Diagnostic::warning("calc.output_unavailable", CAP08, stat, format!("{stat} is not produced for the {} actor of this evaluation", actor.as_str())));
        return BreakdownEval { stat: stat.to_string(), actor: actor.as_str().to_string(), value: None, root: None, diagnostics };
    };
    let captured = cap.out.take().unwrap_or_default();
    let root = finish_root(&root_id, &key, &plan, actor, v, captured, &eval);
    BreakdownEval { stat: stat.to_string(), actor: actor.as_str().to_string(), value: Some(v), root: Some(root), diagnostics }
}

/// What the probe captured for the root: formula, inputs and query children.
#[derive(Debug, Default)]
struct Captured {
    formula: &'static str,
    inputs: Vec<BreakdownInput>,
    children: Vec<BreakdownNode>,
}

/// Input helper.
// @spec CAP-08#4
fn inp(name: &str, value: f64) -> BreakdownInput {
    BreakdownInput { name: name.to_string(), value: Some(value) }
}

/// The root node: captured children and probe inputs plus the post-evaluation inputs read from
/// the engine outputs (offence and estimation keys are not in the probe's env).
// @spec CAP-08#4, CAP-08#6.7
fn finish_root(root_id: &str, key: &str, plan: &Plan, actor: Actor, value: f64, mut c: Captured, eval: &Phase2Evaluation) -> BreakdownNode {
    let out = |k: &str| -> Option<f64> {
        match actor {
            Actor::Player => eval.output(k),
            Actor::Minion => eval.minion.as_ref().and_then(|m| m.output.get(k)),
            Actor::Il => eval.minion.as_ref().and_then(|m| m.derived.first()).and_then(|d| d.outputs.get(k)),
        }
    };
    let push = |c: &mut Captured, name: &str, v: Option<f64>| {
        if let Some(v) = v {
            c.inputs.push(inp(name, v));
        }
    };
    match plan {
        Plan::HitDps => {
            c.formula = "hit_dps";
            push(&mut c, "AverageDamage", out("AverageDamage"));
            push(&mut c, "Speed", out("HitSpeed").or(out("Speed")));
            c.inputs.push(inp("DpsMultiplier", out("DpsMultiplier").unwrap_or(1.0)));
            c.inputs.push(inp("QuantityMultiplier", out("QuantityMultiplier").unwrap_or(1.0)));
        }
        Plan::CombinedDps => {
            c.formula = "combined_dps";
            for k in ["TotalDPS", "AverageDamage", "TotalDotDPS"] {
                push(&mut c, k, out(k));
            }
            c.inputs.push(inp("CullMultiplier", out("CullMultiplier").unwrap_or(1.0)));
            c.inputs.push(inp("ReservationDpsMultiplier", out("ReservationDpsMultiplier").unwrap_or(1.0)));
        }
        Plan::Ailment(a, _) => {
            c.formula = "ailment_dps";
            push(&mut c, "damage", out(&format!("{a}Damage")));
            push(&mut c, "duration", out(&format!("{a}Duration")));
            push(&mut c, "eff_mult", out(&format!("{a}EffMult")));
        }
        Plan::Il => {
            c.formula = "ailment_dps";
            push(&mut c, "damage", out("IgniteDamage"));
            push(&mut c, "duration", out("IgniteDuration"));
            push(&mut c, "eff_mult", out("IgniteEffMult"));
        }
        Plan::Ehp => {
            c.formula = "output";
            for k in ["TotalEHP", "EHPSurvivalTime", "TotalNumberOfHits", "NumberOfDamagingHits", "SecondMinimalMaximumHitTaken", "PhysicalTotalHitPool", "ChaosTotalHitPool", "Life", "EnergyShield", "Mana", "Ward"] {
                push(&mut c, k, out(k));
            }
        }
        Plan::MaxHit(t) => {
            c.formula = "output";
            for k in [format!("{t}MaximumHitTaken"), format!("{t}TotalHitPool"), format!("{t}TakenHitMult"), format!("{t}TakenHit"), format!("{t}DamageReduction"), format!("{t}Resist")] {
                push(&mut c, &k, out(&k));
            }
        }
        Plan::Generic => {
            c.formula = "output";
            push(&mut c, key, Some(value));
        }
        _ => {}
    }
    if c.formula.is_empty() {
        c.formula = "output";
    }
    let buckets = match plan {
        Plan::Pool(_) | Plan::Attribute(_) | Plan::Resist(_) => c.children.first().and_then(|n| n.buckets.clone()),
        _ => None,
    };
    BreakdownNode {
        node_id: root_id.to_string(),
        label: if actor == Actor::Il { "IL".to_string() } else { key.to_string() },
        value: Some(value),
        key: Some(key.to_string()),
        formula: Some(c.formula.to_string()),
        inputs: Some(c.inputs),
        buckets,
        rows: None,
        source: Some(BreakdownSource { kind: BreakdownSourceKind::Derived, ref_id: Some(Value::String(key.to_string())), label: Some(key.to_string()) }),
        children: Some(c.children),
    }
}

// ---- The capturing probe ---------------------------------------------------------------------

/// The breakdown-mode [`Phase2Probe`]: builds the plan's query nodes from the final state.
struct Capture<'d> {
    res: Resolver<'d>,
    /// The actor whose state the plan reads: the player hook only captures for the player, the
    /// minion hook only for the minion / Infernal Legion (a minion main group runs both hooks).
    actor: Actor,
    plan: Plan,
    key: String,
    root_id: String,
    out: Option<Captured>,
}

impl Phase2Probe for Capture<'_> {
    // @spec CAP-08#6.7
    fn player(&mut self, env: &Env<'_>, set: &SkillSet<'_>, _config: &ConfigContext) {
        self.res.index_skills(set);
        if self.actor != Actor::Player {
            return;
        }
        let id = self.root_id.clone();
        let main = set.main();
        let res = &mut self.res;
        self.out = match &self.plan {
            Plan::Pool(p) => Some(pool_capture(res, env, p, &id)),
            Plan::Defence(i) => Some(defence_capture(res, env, *i, &id)),
            Plan::Attribute(a) => Some(attribute_capture(res, env, a, &id)),
            Plan::Resist(e) => Some(resist_capture(res, env, e, &id)),
            Plan::HitDps | Plan::CombinedDps => main.map(|s| hit_capture(res, env, s, &id)),
            Plan::Ailment(a, t) => main.map(|s| ailment_capture(res, env, s, &pass_cfg(s), a, t, &id)),
            Plan::Ehp => {
                let mut children = vec![pool_node(res, env, "Life", &format!("{id}/Life"))];
                children.extend(defence_capture(res, env, 2, &format!("{id}/EnergyShield")).children);
                Some(Captured { formula: "output", inputs: Vec::new(), children })
            }
            Plan::MaxHit(t) => {
                let children = if RESIST_TYPES.contains(t) { resist_capture(res, env, t, &id).children } else { Vec::new() };
                Some(Captured { formula: "output", inputs: Vec::new(), children })
            }
            Plan::Generic => Some(generic_capture(res, env, &self.key, &id)),
            Plan::Il | Plan::FullDps => None,
        };
    }

    // @spec CAP-08#6.7, CAP-07#4.4
    fn minion(&mut self, env: &mut Env<'_>, skills: &[ActiveSkill<'_>]) {
        if self.actor == Actor::Player {
            return;
        }
        let id = self.root_id.clone();
        let key = self.key.clone();
        let res = &mut self.res;
        self.out = match &self.plan {
            Plan::Il => {
                let Some(il) = skills.iter().find(|s| s.effect.id == crate::infernal_legion::SKILL_ID) else { return };
                with_minion_env(env, |m| {
                    let mut skill = il.clone();
                    skill.skill_mod_db = relayer_mod_db(&il.skill_mod_db, &m.player);
                    let menv: &Env<'_> = m;
                    ailment_capture(res, menv, &skill, &pass_cfg(&skill), "Ignite", "Fire", &id)
                })
            }
            Plan::Pool(p) => with_minion_env(env, |m| pool_capture(res, m, p, &id)),
            Plan::Defence(i) => with_minion_env(env, |m| defence_capture(res, m, *i, &id)),
            Plan::Generic => with_minion_env(env, |m| generic_capture(res, m, &key, &id)),
            _ => return,
        };
    }
}

/// The hit pass cfg of a skill: the skill cfg for a non-attack; the main-hand cfg (skill cfg +
/// `MainHandAttack` + weapon 1 flags) for an attack.
// @spec CAP-08#6.3
fn pass_cfg(s: &ActiveSkill<'_>) -> OCfg {
    let mut cfg = s.cfg.clone();
    if s.skill_flags.contains("attack") {
        cfg.skill_cond.insert("MainHandAttack".into(), true);
        cfg.flags |= s.weapon1_flags;
    }
    cfg
}

/// A query over a skill DB with the actor-side actors of `env`.
// @spec CAP-08#6.7, CAP-03#5
fn skill_query(res: &mut Resolver<'_>, env: &Env<'_>, db: &ModDB<'_>, cfg: &OCfg, label: &str, names: &[&str], parent: &str) -> BreakdownNode {
    cfg.with(|q| {
        let mut q = *q;
        q.actors = Off::actors(env);
        query_node(res, db, &q, label, names, parent)
    })
}

/// A query over the enemy DB with the enemy-side actors of `env`.
// @spec CAP-08#6.7, CAP-03#5
fn enemy_query(res: &mut Resolver<'_>, env: &Env<'_>, cfg: &OCfg, label: &str, names: &[&str], parent: &str) -> BreakdownNode {
    cfg.with(|q| {
        let mut q = *q;
        q.actors = Off::enemy_actors(env);
        query_node(res, &env.enemy, &q, label, names, parent)
    })
}

/// One query node: `Sum(BASE)`, `Sum(INC)`, `More`, `Override` as buckets, the tabulated rows,
/// and per-bucket source children.
// @spec CAP-08#4, CAP-08#6.7, CAP-03#5
fn query_node(res: &mut Resolver<'_>, db: &ModDB<'_>, q: &QueryConfig<'_>, label: &str, names: &[&str], parent: &str) -> BreakdownNode {
    let node_id = format!("{parent}/{label}");
    let base = db.sum(ModKind::Base, q, names);
    let inc = db.sum(ModKind::Inc, q, names);
    let more = db.more(q, names);
    let ov = db.override_val(q, names).and_then(|v| v.as_f64());
    let flag = db.flag(q, names);
    let mut rows = Vec::new();
    let mut children: Vec<BreakdownNode> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for t in db.tabulate(None, q, names) {
        let kind = kind_str(&t.modifier.kind);
        let row = res.row(t.modifier, t.value.as_f64(), kind);
        if let (Some(v), Some(src)) = (row.value, &row.source) {
            let bucket = kind.to_lowercase();
            let cid = format!("{node_id}/{bucket}/{}", src_key(src));
            match index.get(&cid) {
                Some(&i) => {
                    let c = &mut children[i];
                    c.value = Some(if kind == "MORE" { (1.0 + c.value.unwrap_or(0.0) / 100.0) * (1.0 + v / 100.0) * 100.0 - 100.0 } else { c.value.unwrap_or(0.0) + v });
                }
                None => {
                    index.insert(cid.clone(), children.len());
                    children.push(BreakdownNode {
                        node_id: cid,
                        label: src.label.clone().unwrap_or_default(),
                        value: Some(v),
                        key: Some(bucket.clone()),
                        formula: Some("source".into()),
                        source: Some(src.clone()),
                        children: Some(Vec::new()),
                        ..Default::default()
                    });
                }
            }
        }
        rows.push(row);
    }
    BreakdownNode {
        node_id,
        label: label.to_string(),
        value: Some(ov.unwrap_or(base)),
        key: Some(label.to_string()),
        formula: Some("sum".into()),
        inputs: Some(names.iter().map(|n| BreakdownInput { name: (*n).to_string(), value: None }).collect()),
        buckets: Some(BreakdownBuckets {
            base: Some(Some(BucketValue::Value(base))),
            inc: Some(Some(BucketValue::Value(inc))),
            more: Some(Some(BucketValue::Value(more))),
            override_val: Some(ov.map(BucketValue::Value)),
            flags: Some(Value::Bool(flag)),
        }),
        rows: Some(rows),
        source: None,
        children: Some(children),
    }
}

/// Mod type string.
// @spec CAP-03#4.1
fn kind_str(k: &ModKind) -> &str {
    match k {
        ModKind::Base => "BASE",
        ModKind::Inc => "INC",
        ModKind::More => "MORE",
        ModKind::Override => "OVERRIDE",
        ModKind::Flag => "FLAG",
        ModKind::List => "LIST",
        ModKind::Max => "MAX",
        ModKind::Other(s) => s,
    }
}

/// Stable node-id fragment of a source (`node:116`, `item:Helmet`, `gem:4:2`, `config:Custom`).
// @spec CAP-11#5.3
fn src_key(s: &BreakdownSource) -> String {
    let kind = match s.kind {
        BreakdownSourceKind::TreeNode => "node",
        k => k.as_str(),
    };
    match &s.ref_id {
        Some(Value::Number(n)) => format!("{kind}:{n}"),
        Some(Value::String(r)) if s.kind == BreakdownSourceKind::Rune => format!("{kind}:{r}:{}", s.label.as_deref().unwrap_or("")),
        Some(Value::String(r)) => format!("{kind}:{r}"),
        Some(Value::Object(o)) => format!("{kind}:{}:{}", o.get("group").map_or(String::new(), Value::to_string), o.get("index").map_or(String::new(), Value::to_string)),
        _ => format!("{kind}:{}", s.label.as_deref().unwrap_or("")),
    }
}

/// `calcs.doActorLifeManaSpirit` for one pool: queries `<Pool>`, `Extra<Pool>`, `<Pool>Total`,
/// `<Pool>Convert` (the oracle's query labels) and the formula inputs.
// @spec CAP-08#6.2, CAP-08#6.7
fn pool_capture(res: &mut Resolver<'_>, env: &Env<'_>, p: &str, id: &str) -> Captured {
    let q = env.q();
    let (extra, total) = (format!("Extra{p}"), format!("{p}Total"));
    let conv: Vec<String> = ["EnergyShield", "Armour", "Evasion"].iter().map(|t| format!("{p}ConvertTo{t}")).collect();
    let conv_names: Vec<&str> = conv.iter().map(String::as_str).collect();
    let children = vec![
        query_node(res, &env.player, &q, p, &[p], id),
        query_node(res, &env.player, &q, &extra, &[&extra], id),
        query_node(res, &env.player, &q, &total, &[&total], id),
        query_node(res, &env.player, &q, &format!("{p}Convert"), &conv_names, id),
    ];
    let mut inputs = vec![
        inp("base", env.sum(ModKind::Base, &[p])),
        inp("conv", f64::min(env.sum(ModKind::Base, &conv_names), 100.0)),
        inp("extra", env.sum(ModKind::Base, &[&extra])),
        inp("inc", env.sum(ModKind::Inc, &[p])),
        inp("more", env.more(&[p])),
        inp("total", env.sum(ModKind::Base, &[&total])),
    ];
    if let Some(o) = env.override_num(&[p]) {
        inputs.push(inp("override", o));
    }
    if p == "Life" && env.flag(&["ChaosInoculation"]) {
        inputs.push(inp("chaos_inoculation", 1.0));
    }
    Captured { formula: "pool", inputs, children }
}

/// A pool as a standalone node (EHP children).
// @spec CAP-08#6.2, CAP-08#6.7
fn pool_node(res: &mut Resolver<'_>, env: &Env<'_>, p: &str, id: &str) -> BreakdownNode {
    let c = pool_capture(res, env, p, id);
    let mut n = BreakdownNode {
        node_id: id.to_string(),
        label: p.to_string(),
        value: env.output.get(p),
        key: Some(p.to_string()),
        formula: Some(c.formula.into()),
        inputs: Some(c.inputs),
        buckets: c.children.first().and_then(|x| x.buckets.clone()),
        children: Some(c.children),
        ..Default::default()
    };
    n.source = Some(BreakdownSource { kind: BreakdownSourceKind::Derived, ref_id: Some(Value::String(p.into())), label: Some(p.into()) });
    n
}

/// Armour / Evasion / ES / Ward from the defence conversion table: per-slot contributions
/// (`slot:<Slot>`), the global base and the `<Name>Total` base, with one query node per mod name.
// @spec CAP-08#6.5, CAP-08#6.7
fn defence_capture(res: &mut Resolver<'_>, env: &Env<'_>, idx: usize, id: &str) -> Captured {
    let table = defence_resources(env, env.flag(&["DoubleBodyArmourDefence"]), env.flag(&["EnergyShieldToWard"]));
    let r = &table[idx];
    let mut inputs = Vec::new();
    let mut slot_total = 0.0;
    for (si, slot) in ARMOUR_SLOTS.iter().enumerate() {
        let q = env.q().with_slot(slot);
        let inc = 1.0 + env.player.sum(ModKind::Inc, &q, r.mods) / 100.0 + r.inc_extra.map_or(0.0, |x| env.player.sum(ModKind::Inc, &q, &[x]) / 100.0);
        let more = env.player.more(&q, r.mods);
        let v = r.base_per_slot[si] * inc * more;
        slot_total += v;
        if r.base_per_slot[si] != 0.0 {
            inputs.push(inp(&format!("slot:{slot}"), v));
        }
    }
    inputs.push(inp("slot_total", slot_total));
    inputs.push(inp("global_base", r.global_base));
    inputs.push(inp("inc", env.sum(ModKind::Inc, r.mods)));
    inputs.push(inp("inc_extra", r.inc_extra.map_or(0.0, |x| env.sum(ModKind::Inc, &[x]))));
    inputs.push(inp("more", env.more(r.mods)));
    inputs.push(inp("total_base", r.total_base));
    if r.name == "EnergyShield" {
        if let Some(o) = env.override_num(&["EnergyShield"]) {
            inputs.push(inp("override", o));
        }
        if env.flag(&["CannotHaveES"]) {
            inputs.push(inp("cannot_have", 1.0));
        }
    }
    let q = env.q();
    let mut children: Vec<BreakdownNode> = r.mods.iter().map(|m| query_node(res, &env.player, &q, m, &[m], id)).collect();
    if let Some(x) = r.inc_extra {
        children.push(query_node(res, &env.player, &q, &format!("{x}Extra"), &[x], id));
    }
    children.push(query_node(res, &env.player, &q, r.total, &[r.total], id));
    Captured { formula: "defence", inputs, children }
}

/// `Str` / `Dex` / `Int`: `max(round(calcLib.val), 0)`.
// @spec CAP-08#6.2, CAP-08#6.7
fn attribute_capture(res: &mut Resolver<'_>, env: &Env<'_>, a: &str, id: &str) -> Captured {
    let q = env.q();
    let children = vec![query_node(res, &env.player, &q, a, &[a], id)];
    let inputs = vec![inp("base", env.sum(ModKind::Base, &[a])), inp("inc", env.sum(ModKind::Inc, &[a])), inp("more", env.more(&[a]))];
    Captured { formula: "attribute", inputs, children }
}

/// `<Elem>Resist`: `trunc(Σ BASE × max(calcLib.mod, 0))` clamped to `[ResistFloor, max]`.
// @spec CAP-08#6.5, CAP-08#6.7
fn resist_capture(res: &mut Resolver<'_>, env: &Env<'_>, e: &str, id: &str) -> Captured {
    let (rk, mk) = (format!("{e}Resist"), format!("{e}ResistMax"));
    let mut rn: Vec<&str> = vec![&rk];
    let mut mn: Vec<&str> = vec![&mk];
    if is_elemental(e) {
        rn.push("ElementalResist");
        mn.push("ElementalResistMax");
    }
    let cap = env.game.misc("MaxResistCap");
    let block_bonus = if env.flag(&["MaxBlockChanceModsApplyMaxResist"]) && env.override_num(&["BlockChanceMax"]).is_none() { env.sum(ModKind::Base, &["BlockChanceMax"]) } else { 0.0 };
    let max = trunc(env.override_num(&[&mk]).unwrap_or_else(|| f64::min(cap, env.sum(ModKind::Base, &mn) + block_bonus)));
    let mut inputs = vec![
        inp("base", env.sum(ModKind::Base, &rn)),
        inp("inc", env.sum(ModKind::Inc, &rn)),
        inp("more", env.more(&rn)),
        inp("max", max),
        inp("floor", trunc(env.game.misc("ResistFloor"))),
    ];
    if let Some(o) = env.override_num(&[&rk]) {
        inputs.push(inp("override", o));
    }
    let q = env.q();
    let children = vec![query_node(res, &env.player, &q, &rk, &rn, id), query_node(res, &env.player, &q, &mk, &mn, id)];
    Captured { formula: "resist", inputs, children }
}

/// Hit DPS of the main skill: per-type damage, `Speed`, `CritChance`, `CritMultiplier` and
/// `DPS` over the pass cfg (the oracle's `hit_dps` queries).
// @spec CAP-08#6.3, CAP-08#6.7
fn hit_capture(res: &mut Resolver<'_>, env: &Env<'_>, s: &ActiveSkill<'_>, id: &str) -> Captured {
    let cfg = pass_cfg(s);
    let mut children = Vec::new();
    for t in DMG_TYPES {
        let dn = format!("{t}Damage");
        let mut names = vec!["Damage", dn.as_str()];
        if is_elemental(t) {
            names.push("ElementalDamage");
        }
        children.push(skill_query(res, env, &s.skill_mod_db, &cfg, &dn, &names, id));
    }
    for n in ["Speed", "CritChance", "CritMultiplier", "DPS"] {
        children.push(skill_query(res, env, &s.skill_mod_db, &cfg, n, &[n], id));
    }
    let mut inputs = Vec::new();
    if s.skill_data.get("showAverage").is_some_and(|v| *v != 0.0) {
        inputs.push(inp("showAverage", 1.0));
    }
    Captured { formula: "hit_dps", inputs, children }
}

/// A damaging ailment's DoT queries: `<Ailment>Damage`, `AilmentMagnitude`, `AilmentEffect` over
/// the ailment DoT cfg and `Enemy<Type>DotTaken` on the enemy.
// @spec CAP-08#6.4, CAP-08#6.7
fn ailment_capture(res: &mut Resolver<'_>, env: &Env<'_>, s: &ActiveSkill<'_>, pass: &OCfg, a: &str, t: &str, id: &str) -> Captured {
    let dot = dot_cfg_of(&s.cfg, pass, a, t);
    let td = format!("{t}Damage");
    let mut names = vec!["Damage", td.as_str()];
    if is_elemental(t) {
        names.push("ElementalDamage");
    }
    let mut children = vec![skill_query(res, env, &s.skill_mod_db, &dot, &format!("{a}Damage"), &names, id)];
    for n in ["AilmentMagnitude", "AilmentEffect"] {
        children.push(skill_query(res, env, &s.skill_mod_db, &dot, n, &[n], id));
    }
    let (a1, a2) = (format!("{t}DamageTaken"), format!("{t}DamageTakenOverTime"));
    let mut taken = vec!["DamageTaken", "DamageTakenOverTime", a1.as_str(), a2.as_str()];
    if is_elemental(t) {
        taken.push("ElementalDamageTaken");
    }
    children.push(enemy_query(res, env, &dot, &format!("Enemy{t}DotTaken"), &taken, id));
    Captured { formula: "ailment_dps", inputs: Vec::new(), children }
}

/// Any other output key: its value plus the player / minion DB rows of a mod of the same name.
// @spec CAP-08#6.7
fn generic_capture(res: &mut Resolver<'_>, env: &Env<'_>, key: &str, id: &str) -> Captured {
    let q = env.q();
    let node = query_node(res, &env.player, &q, key, &[key], id);
    let children = if node.rows.as_ref().is_some_and(|r| !r.is_empty()) { vec![node] } else { Vec::new() };
    Captured { formula: "output", inputs: Vec::new(), children }
}

/// `FullDPS`: one child per pass actor (`TotalDPS × count`) and per best ailment, with the
/// `calcFullDPS` roll-up as inputs.
// @spec CAP-08#6.6, CAP-08#6.7
fn full_dps_node(res: &mut Resolver<'_>, doc: &BuildDoc, id: &str, r: &FullDpsResult) -> BreakdownNode {
    let groups = doc.active_skill_set().map(|s| s.groups.as_slice()).unwrap_or_default();
    let mut children = Vec::new();
    let mut skills = 0.0;
    for (i, row) in r.skills.iter().enumerate() {
        skills += row.dps * row.count;
        let gem = groups.get((row.group as usize).wrapping_sub(1)).and_then(|g| g.gems.iter().position(|x| !x.support && (row.name.contains(&x.name_spec) || x.name_spec == row.name)));
        let source = match (row.is_derived || row.is_minion, gem) {
            (false, Some(gi)) => BreakdownSource { kind: BreakdownSourceKind::Gem, ref_id: Some(json!({"group": row.group, "index": gi + 1})), label: Some(row.name.clone()) },
            _ => BreakdownSource { kind: BreakdownSourceKind::Derived, ref_id: Some(Value::String(row.source.clone())), label: Some(row.source.clone()) },
        };
        children.push(BreakdownNode {
            node_id: format!("{id}/skill:{i}:{}", row.group),
            label: row.name.clone(),
            value: Some(row.dps * row.count),
            key: Some("TotalDPS".into()),
            formula: Some("source".into()),
            inputs: Some(vec![inp("dps", row.dps), inp("count", row.count), inp("group", row.group as f64)]),
            source: Some(source),
            children: Some(Vec::new()),
            ..Default::default()
        });
    }
    for (k, b) in &r.best_ailments {
        children.push(BreakdownNode {
            node_id: format!("{id}/best:{k}"),
            label: b.source.clone(),
            value: Some(b.dps),
            key: Some(k.clone()),
            formula: Some("source".into()),
            source: Some(BreakdownSource { kind: BreakdownSourceKind::Derived, ref_id: Some(Value::String(b.source.clone())), label: Some(b.source.clone()) }),
            children: Some(Vec::new()),
            ..Default::default()
        });
    }
    let _ = res;
    BreakdownNode {
        node_id: id.to_string(),
        label: "FullDPS".into(),
        value: Some(r.full_dps),
        key: Some("FullDPS".into()),
        formula: Some("full_dps".into()),
        inputs: Some(vec![
            inp("skills", skills),
            inp("impale", r.impale_dps),
            inp("total_dot_dps", r.total_dot_dps),
            inp("cull_multiplier", r.cull_multiplier),
            inp("FullDotDPS", r.full_dot_dps),
            inp("decay", r.decay_dps),
        ]),
        source: Some(BreakdownSource { kind: BreakdownSourceKind::Derived, ref_id: Some(Value::String("FullDPS".into())), label: Some("FullDPS".into()) }),
        children: Some(children),
        ..Default::default()
    }
}

// ---- Source resolution -----------------------------------------------------------------------

/// Rune facts of one item: per socket, the `(name, kind)` pairs of the rune's parsed lines, and
/// the pairs of the item's own (non-rune) lines.
#[derive(Debug, Default)]
struct RuneFacts {
    sockets: Vec<(String, BTreeSet<(String, String)>)>,
    own: BTreeSet<(String, String)>,
}

/// Resolves engine source labels to `{kind, ref, label}` against the BuildDoc, the tree graph
/// and the evaluation's skill set.
struct Resolver<'d> {
    doc: &'d BuildDoc,
    graph: &'d TreeGraph,
    game: &'d GameData,
    parser: &'d ModParser,
    /// Effect id → (group, gem index, name); main group first.
    gems: BTreeMap<String, (usize, usize, String)>,
    /// Item id → slot (active item set, then `Jewel <node>`).
    slots: BTreeMap<u32, String>,
    runes: BTreeMap<u32, RuneFacts>,
}

impl<'d> Resolver<'d> {
    // @spec CAP-11#5.3, CAP-05#4.4
    fn new(doc: &'d BuildDoc, graph: &'d TreeGraph, game: &'d GameData, parser: &'d ModParser) -> Self {
        let mut slots = BTreeMap::new();
        if let Some(set) = doc.active_item_set() {
            for s in set.slots.iter().filter(|s| s.item_id != 0) {
                slots.entry(s.item_id).or_insert_with(|| s.name.clone());
            }
        }
        for (node, id) in &doc.passives.jewel_sockets {
            if *id != 0 {
                slots.entry(*id).or_insert_with(|| format!("Jewel {node}"));
            }
        }
        Resolver { doc, graph, game, parser, gems: BTreeMap::new(), slots, runes: BTreeMap::new() }
    }

    /// Index the skill set's gems: main group first so shared supports resolve to it.
    // @spec CAP-06#4.3, CAP-11#5.3
    fn index_skills(&mut self, set: &SkillSet<'_>) {
        let main_group = set.main().map(|s| s.group);
        let mut order: Vec<&ActiveSkill<'_>> = set.skills.iter().filter(|s| Some(s.group) == main_group).collect();
        order.extend(set.skills.iter().filter(|s| Some(s.group) != main_group));
        for s in order {
            if s.group > 0 && s.gem_index > 0 {
                self.gems.entry(s.effect.id.clone()).or_insert_with(|| (s.group, s.gem_index, s.display_name.clone()));
            }
            for sp in &s.supports {
                if sp.group > 0 && sp.gem_index > 0 {
                    self.gems.entry(sp.effect_id.clone()).or_insert_with(|| (sp.group, sp.gem_index, sp.name.clone()));
                }
            }
        }
    }

    /// One breakdown row from a tabulated mod.
    // @spec CAP-08#6.7, CAP-03#5
    fn row(&mut self, m: &Mod, value: Option<f64>, kind: &str) -> BreakdownRow {
        ROWS_BUILT.with(|c| c.set(c.get() + 1));
        let label = m.source_label.clone();
        let source = self.resolve(m, label.as_deref().unwrap_or(""));
        let text = match value {
            Some(v) => format!("{} {kind} {}", crate::perform::lua_num(v), m.name),
            None => format!("{kind} {}", m.name),
        };
        BreakdownRow { value, mod_text: Some(Value::String(text)), mod_type: Some(kind.to_string()), source: Some(source), label }
    }

    /// Source of one mod from its label.
    // @spec CAP-11#5.3, CAP-08#6.7
    fn resolve(&mut self, m: &Mod, label: &str) -> BreakdownSource {
        use BreakdownSourceKind as K;
        let src = |kind: K, r: Value, l: String| BreakdownSource { kind, ref_id: Some(r), label: Some(l) };
        let (head, rest) = match label.split_once(':') {
            Some((h, r)) => (h, Some(r)),
            None => (label, None),
        };
        match (head, rest) {
            ("Tree", Some(id)) => match id.trim().parse::<u32>().ok().and_then(|n| self.tree_node(n)) {
                Some((hash, name)) => src(K::TreeNode, json!(hash), name),
                None => src(K::Derived, Value::String(label.into()), label.into()),
            },
            ("Item", Some(r)) => {
                let (id, name) = r.split_once(':').unwrap_or((r, ""));
                let Ok(id) = id.parse::<u32>() else { return src(K::Derived, Value::String(label.into()), label.into()) };
                let slot = self.slots.get(&id).cloned();
                if let (Some(s), Some(rune)) = (&slot, self.rune_of(id, m)) {
                    return src(K::Rune, Value::String(s.clone()), rune);
                }
                BreakdownSource { kind: K::Item, ref_id: Some(slot.map_or(Value::Null, Value::String)), label: Some(name.to_string()) }
            }
            ("Rune", Some(slot)) => {
                let rune = self.doc.active_item_set().and_then(|s| s.rune_slots.iter().find(|r| r.slot == slot)).map_or_else(|| slot.to_string(), |r| r.rune.clone());
                src(K::Rune, Value::String(slot.into()), rune)
            }
            ("Skill", Some(eff)) => {
                let buff = m.tags.iter().any(|t| t.kind == Some(TagKind::GlobalEffect));
                let kind = if buff { K::Buff } else { K::Gem };
                match self.gems.get(eff) {
                    Some((g, i, name)) => src(kind, json!({"group": g, "index": i}), name.clone()),
                    None => BreakdownSource { kind, ref_id: Some(Value::Null), label: Some(eff.to_string()) },
                }
            }
            ("Custom", Some(title)) => src(K::Config, Value::String("customMods".into()), title.to_string()),
            ("Quest", Some(_)) => src(K::Config, Value::String("questRewards".into()), label.to_string()),
            ("Config" | "EnemyConfig" | "Boss", None) => src(K::Config, Value::String(label.into()), label.into()),
            ("Base", None) => src(K::Base, Value::String(self.doc.character.class.clone()), label.into()),
            ("Strength" | "Dexterity" | "Intelligence", None) => src(K::Derived, Value::String(label[..3].to_string()), label.into()),
            ("Many Sources", Some(r)) => match bonus_slot(r) {
                Some(slot) => src(K::Item, Value::String(slot), label.into()),
                None => src(K::Derived, Value::String(label.into()), label.into()),
            },
            _ => match self.item_titled(label) {
                Some(slot) => src(K::Item, Value::String(slot), label.into()),
                None => src(K::Derived, Value::String(label.into()), label.into()),
            },
        }
    }

    /// The tree node a `Tree:<id>` label names: the node of that hash, else the node carrying a
    /// choice option of that id (ascendancy / notable options are labelled by the option id), as
    /// `(node hash, name)`.
    // @spec CAP-04#4.1, CAP-11#5.3
    fn tree_node(&self, id: u32) -> Option<(u32, String)> {
        if let Some(g) = self.graph.by_hash(id) {
            return Some((g.hash, g.name.clone()));
        }
        self.graph.nodes.iter().find_map(|g| g.options.iter().find(|o| o.id == id).map(|o| (g.hash, o.name.clone())))
    }

    /// The slot of the active set's item whose title / base / display name is `label`.
    // @spec CAP-05#4.4
    fn item_titled(&self, label: &str) -> Option<String> {
        if label.is_empty() {
            return None;
        }
        self.slots.iter().find_map(|(id, slot)| {
            let it = self.doc.items.get(id)?;
            (it.title.as_deref() == Some(label) || it.base_name == label || it.display_name() == label).then(|| slot.clone())
        })
    }

    /// The rune (`<name>` of socket i) a row of item `id` comes from: its `(name, kind)` is on a
    /// socketed rune's parsed lines and on none of the item's own lines.
    // @spec CAP-05#6.5, CAP-11#5.3
    fn rune_of(&mut self, id: u32, m: &Mod) -> Option<String> {
        let (doc, game, parser) = (self.doc, self.game, self.parser);
        let facts = self.runes.entry(id).or_insert_with(|| {
            let mut f = RuneFacts::default();
            let Some(item) = doc.items.get(&id) else { return f };
            let pairs = |lines: &mut dyn Iterator<Item = &str>| -> BTreeSet<(String, String)> {
                let mut out = BTreeSet::new();
                for l in lines {
                    for x in parser.parse(l).mods.iter() {
                        out.insert((x.name.clone(), kind_str(&x.kind).to_string()));
                    }
                }
                out
            };
            f.own = pairs(&mut item.mods.iter().map(|l| l.text.as_str()));
            for r in &item.runes {
                let lines: Vec<&str> = game.rune(&r.name).into_iter().flat_map(|e| e.values()).flat_map(|e| e.lines.iter().map(String::as_str)).collect();
                f.sockets.push((r.name.clone(), pairs(&mut lines.into_iter())));
            }
            f
        });
        let key = (m.name.clone(), kind_str(&m.kind).to_string());
        if facts.own.contains(&key) {
            return None;
        }
        facts.sockets.iter().find(|(_, p)| p.contains(&key)).map(|(n, _)| n.clone())
    }
}

/// `<n>% <slot> Bonus Effect` (colour codes stripped) → `<slot>`.
// @spec CAP-05#6.4
fn bonus_slot(r: &str) -> Option<String> {
    let mut s = r.to_string();
    while let Some(p) = s.find("^x") {
        let end = (p + 8).min(s.len());
        s.replace_range(p..end, "");
    }
    let s = s.trim();
    let (_, tail) = s.split_once("% ")?;
    tail.strip_suffix(" Bonus Effect").map(str::to_string)
}
