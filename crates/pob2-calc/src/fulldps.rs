//! Full DPS (docs/specs/CAP-08 §6.6, §6.8, §10.4, §10.6): the native port of
//! `calcs.calcFullDPS` (`Modules/Calcs.lua`) and `calcs.getActiveSkillCount`
//! (`Modules/CalcDefence.lua`).
//!
//! PoB walks the initial env's active skill list (socket-group order, other-set groups swapped
//! in from the paired env), and for every skill whose group is in Full DPS and that
//! `getActiveSkillCount` reports enabled it runs `calcs.perform` with that skill as the main
//! skill, in an env of the group's own weapon set. Each pass yields actors (the minion, its
//! Infernal Legion derived actor, the player skill) whose harvested outputs merge into the
//! totals (`mergeFullDPSPass`): hit DPS × count adds, ailment DPS takes the best single source,
//! Impale (× count) and Decay add, `TotalDot × dotScale` adds to Full DoT, the cull multiplier
//! takes the maximum above 1. The totals then add the best ailments, Decay and Full DoT under
//! `DotDpsCap`, Impale, and culling.
//!
//! Each pass is an independent call ([`crate::phase2::evaluate_build_phase2`]) over read-only shared state, so
//! passes may run on several threads (`std::thread::scope`); they always merge in active-skill
//! list order, which makes the result bit-identical for any thread count (§6.8).

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_mods::{ModKind, ModParser, QueryConfig};
use pob2_tree::EffectiveTree;

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::gem::SkillCatalog;
use crate::perform::{evaluate_env, init_env};
use crate::phase1::{BuildOptions, TreeData};
use crate::phase2::{eval_weapon_set, run_pass1, run_pass1_shared, run_pass2_with_pass1, run_phase2, skill_options, Pass2Skills, Phase2Evaluation, Phase2Options, SharedPass1};
use crate::snapshot::TreeEdit;
use crate::skills::{main_group_weapon_set, resolve_skills, ActiveSkill, SkillContext, SkillOptions, SkillSet};
use crate::equipment::EquipmentState;
use crate::tree::TreeInput;
use crate::CAP08;

/// `data.misc.DotDpsCap` (2^31 / 60, rounded down): the ceiling of the combined DoT DPS; used
/// when the pack's misc table lacks the key.
pub const DOT_DPS_CAP: f64 = 35_791_394.0;

/// `harvestFields`: the outputs captured from every actor of a pass.
pub const HARVEST_FIELDS: [&str; 11] = ["TotalDPS", "BleedDPS", "CorruptingBloodDPS", "IgniteDPS", "BurningGroundDPS", "PoisonDPS", "CausticGroundDPS", "ImpaleDPS", "DecayDPS", "TotalDot", "CullMultiplier"];

/// The non-stacking ailments, in the order `calcFullDPS` re-adds their best values.
pub const BEST_AILMENTS: [&str; 6] = ["BleedDPS", "CorruptingBloodDPS", "IgniteDPS", "BurningGroundDPS", "PoisonDPS", "CausticGroundDPS"];

/// Which socket groups take part in Full DPS.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FullDpsSelection {
    /// The BuildDoc's own `includeInFullDPS` flags.
    #[default]
    Saved,
    /// Every enabled group with an active skill.
    All,
    /// These 1-based socket groups.
    Groups(Vec<u32>),
    /// No group: Full DPS is 0.
    None,
}

/// Inputs of one Full DPS evaluation.
#[derive(Debug, Clone)]
pub struct FullDpsOptions {
    /// Weapon set, config overrides (incl. the `enemyIsBoss` preset) and buff mode of the
    /// initial env; every pass still evaluates in its group's own weapon set.
    pub build: BuildOptions,
    pub selection: FullDpsSelection,
    /// Worker threads for the independent passes (`0` and `1` = sequential).
    pub threads: usize,
}

impl Default for FullDpsOptions {
    fn default() -> Self {
        FullDpsOptions { build: BuildOptions::default(), selection: FullDpsSelection::Saved, threads: 1 }
    }
}

/// One `SkillDPS` row: an actor of a pass with `TotalDPS > 0`.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillDpsRow {
    /// 1-based socket group of the pass.
    pub group: u32,
    pub name: String,
    /// `TotalDPS` of one instance.
    pub dps: f64,
    pub count: f64,
    /// `sourceName` (the name ailment maxima remember).
    pub source: String,
    pub skill_part: Option<String>,
    pub is_minion: bool,
    /// The Infernal Legion derived actor.
    pub is_derived: bool,
}

/// The best single source of a non-stacking ailment.
#[derive(Debug, Clone, PartialEq)]
pub struct BestAilment {
    pub dps: f64,
    pub source: String,
}

/// Every output of one Full DPS evaluation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FullDpsResult {
    /// `FullDPS` (`fullDPS.combinedDPS`).
    pub full_dps: f64,
    /// `FullDotDPS` (`fullDPS.TotalDotDPS`).
    pub full_dot_dps: f64,
    /// `min(Σ best ailments + Decay + Full DoT, DotDpsCap)`.
    pub total_dot_dps: f64,
    /// `fullDPS.dotDPS` ("Full DoT DPS"): Σ `TotalDot × dotScale` before the cap.
    pub dot_dps: f64,
    /// Highest `CullMultiplier` above 1 (`0` when none).
    pub cull_multiplier: f64,
    /// Per-actor rows in pass order.
    pub skills: Vec<SkillDpsRow>,
    /// Best value per non-stacking ailment output key (`IgniteDPS`, …), only when positive.
    pub best_ailments: BTreeMap<String, BestAilment>,
    pub impale_dps: f64,
    pub decay_dps: f64,
    pub diagnostics: Vec<Diagnostic>,
}

impl FullDpsResult {
    /// `true` when this Full DPS evaluation produced any row (matching PoB `Calcs.lua`
    /// `#fullDPS.skills > 0`: actor rows, best ailments, impale, decay, DoT or culling).
    pub fn has_rows(&self) -> bool {
        !self.skills.is_empty() || !self.best_ailments.is_empty() || self.impale_dps > 0.0 || self.decay_dps > 0.0 || self.dot_dps > 0.0 || self.cull_multiplier > 0.0
    }
}

/// One actor of a pass (`pass.actors[i]`): its captured outputs and merge parameters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PassActor {
    pub group: u32,
    pub name: String,
    pub source: String,
    pub count: f64,
    /// `dotScale`; `None` = its `TotalDot` is not part of Full DoT (the IL actor).
    pub dot_scale: Option<f64>,
    pub skill_part: Option<String>,
    pub is_minion: bool,
    pub is_derived: bool,
    /// `captureFields(output)`: the [`HARVEST_FIELDS`] the actor produced.
    pub out: BTreeMap<String, f64>,
}

impl PassActor {
    /// `captureFields`: the harvested outputs read through `get`.
    pub fn capture(get: impl Fn(&str) -> Option<f64>) -> BTreeMap<String, f64> {
        HARVEST_FIELDS.iter().filter_map(|k| get(k).map(|v| (k.to_string(), v))).collect()
    }
}

/// The actors of one calc pass.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pass {
    pub actors: Vec<PassActor>,
}

/// The running `fullDPS` table of `calcFullDPS`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FullDpsTotals {
    pub combined_dps: f64,
    pub skills: Vec<SkillDpsRow>,
    /// Best value and `sourceName` per [`BEST_AILMENTS`] key.
    pub best: BTreeMap<String, BestAilment>,
    pub impale_dps: f64,
    pub decay_dps: f64,
    pub dot_dps: f64,
    pub culling_multi: f64,
}

impl FullDpsTotals {
    /// `mergeFullDPSPass`: per actor, `TotalDPS > 0` emits a row and adds `TotalDPS × count`;
    /// the ailments keep the strictly larger value (and its source); positive `ImpaleDPS × count`
    /// and `DecayDPS` add; a `CullMultiplier` above 1 and above the current one replaces it;
    /// positive `TotalDot × dotScale` adds to Full DoT.
    pub fn merge_pass(&mut self, pass: &Pass) {
        for a in &pass.actors {
            let get = |k: &str| a.out.get(k).copied();
            if let Some(dps) = get("TotalDPS").filter(|v| *v > 0.0) {
                self.skills.push(SkillDpsRow { group: a.group, name: a.name.clone(), dps, count: a.count, source: a.source.clone(), skill_part: a.skill_part.clone(), is_minion: a.is_minion, is_derived: a.is_derived });
                self.combined_dps += dps * a.count;
            }
            for key in BEST_AILMENTS {
                if let Some(v) = get(key) {
                    let cur = self.best.get(key).map_or(0.0, |b| b.dps);
                    if v > cur {
                        self.best.insert(key.to_string(), BestAilment { dps: v, source: a.source.clone() });
                    }
                }
            }
            if let Some(v) = get("ImpaleDPS").filter(|v| *v > 0.0) {
                self.impale_dps += v * a.count;
            }
            if let Some(v) = get("DecayDPS").filter(|v| *v > 0.0) {
                self.decay_dps += v;
            }
            if let Some(v) = get("CullMultiplier").filter(|v| *v > 1.0 && *v > self.culling_multi) {
                self.culling_multi = v;
            }
            if let (Some(v), Some(scale)) = (get("TotalDot").filter(|v| *v > 0.0), a.dot_scale) {
                self.dot_dps += v * scale;
            }
        }
    }

    /// The tail of `calcFullDPS`: `TotalDotDPS = Σ best ailments (Bleed, Corrupting Blood,
    /// Ignite, Burning Ground, Poison, Caustic Ground) + Decay + Full DoT`, capped at `dot_cap`
    /// (`calc.dot_cap_reached` info when it binds); `combined += Impale`, `combined +=
    /// TotalDotDPS`, then culling `combined += combined × (cullMulti − 1)`.
    pub fn finish(self, dot_cap: f64) -> FullDpsResult {
        let mut diagnostics = Vec::new();
        let mut total_dot = 0.0;
        for key in BEST_AILMENTS {
            if let Some(b) = self.best.get(key).filter(|b| b.dps > 0.0) {
                total_dot += b.dps;
            }
        }
        let mut combined = self.combined_dps;
        if self.impale_dps > 0.0 {
            combined += self.impale_dps;
        }
        if self.decay_dps > 0.0 {
            total_dot += self.decay_dps;
        }
        if self.dot_dps > 0.0 {
            total_dot += self.dot_dps;
        }
        if total_dot > dot_cap {
            diagnostics.push(Diagnostic::info("calc.dot_cap_reached", CAP08, "FullDPS", "Full DPS TotalDotDPS reached DotDpsCap").with_data(serde_json::json!({"uncapped": total_dot, "cap": dot_cap})));
        }
        let total_dot = f64::min(total_dot, dot_cap);
        combined += total_dot;
        if self.culling_multi > 0.0 {
            combined += combined * (self.culling_multi - 1.0);
        }
        let best_ailments = self.best.into_iter().filter(|(_, b)| b.dps > 0.0).collect();
        FullDpsResult {
            full_dps: combined,
            full_dot_dps: total_dot,
            total_dot_dps: total_dot,
            dot_dps: self.dot_dps,
            cull_multiplier: self.culling_multi,
            skills: self.skills,
            best_ailments,
            impale_dps: self.impale_dps,
            decay_dps: self.decay_dps,
            diagnostics,
        }
    }
}

/// One entry of the initial env's active skill list, reduced to what a pass needs.
#[derive(Debug, Clone, PartialEq)]
pub struct FullDpsSkill {
    /// 1-based socket group.
    pub group: u32,
    /// 1-based position among the group's active skills (`mainActiveSkill`).
    pub active_skill: u32,
    /// `group.usingSkillSet`.
    pub using_set: u8,
    pub effect_id: String,
    pub effect_name: String,
    /// `calcs.getActiveSkillDisplayName`.
    pub display_name: String,
    /// `group.includeInFullDPS`.
    pub include: bool,
    /// `calcs.getActiveSkillCount` → count.
    pub count: f64,
    /// `calcs.getActiveSkillCount` → enabled.
    pub enabled: bool,
}

fn auto_swarm_count(effect_id: &str, active_count: f64, db: &pob2_mods::ModDB<'_>) -> Option<f64> {
    if active_count > 1.0 {
        return None;
    }
    let limit_stat = match effect_id {
        "RavenousSwarmPlayer" => "ActiveRavenousSwarmLimit",
        "RagingSpiritsPlayer" => "ActiveRagingSpiritLimit",
        _ => return None,
    };
    let q = QueryConfig::new();
    let base = db.sum(ModKind::Base, &q, &[limit_stat]);
    let base = if base <= 1.0 && effect_id == "RagingSpiritsPlayer" {
        // PoE2 1.0 Raging Spirits base limit is 10 (+ any "+N to Maximum number of Summoned Raging Spirits" / Temp Minion bonuses).
        10.0 + db.sum(ModKind::Base, &q, &["ActiveTemporaryMinionLimit"])
    } else {
        base
    };
    if base <= 1.0 {
        return None;
    }
    let inc = db.sum(ModKind::Inc, &q, &[limit_stat]);
    let more = db.more(&q, &[limit_stat]) * db.more(&q, &["ActiveMinionLimit"]);
    let lim = libm::floor(base * (1.0 + inc / 100.0) * more);
    (lim > 1.0).then_some(lim)
}

/// `calcs.getActiveSkillCount(activeSkill)`: the group's `groupCount` (enabled), else the source
/// gem's `count` — for a Vaal gem enabled by `enableGlobal1` / `enableGlobal2` per granted
/// effect — else `1, true`.
pub fn active_skill_count(doc: &BuildDoc, s: &ActiveSkill<'_>) -> (f64, bool) {
    let Some(g) = s.group.checked_sub(1).and_then(|i| doc.groups().get(i)) else { return (s.active_count, true) };
    if g.group_count.is_some() {
        return (s.active_count, true);
    }
    // Persistent flat-Spirit auto-summon skills (e.g. Ravenous Swarm, 30 Spirit for 3–7 swarms)
    // always maintain their full swarm limit in combat; when a build leaves the gem at default
    // `count=1` (as GGG imports do), scale to `ActiveRavenousSwarmLimit` while respecting any
    // explicit `count > 1` or `groupCount` override.
    if let Some(lim) = auto_swarm_count(&s.effect.id, s.active_count, &s.skill_mod_db) {
        return (lim, true);
    }
    let vaal = s.gem.is_some_and(|gem| gem.tags.iter().any(|t| t == "vaal"));
    let gem = s.gem_index.checked_sub(1).and_then(|i| g.gems.get(i));
    match (vaal, gem) {
        (true, Some(gp)) if s.effect_index == 1 => (s.active_count, gp.enable_global1),
        (true, Some(gp)) if s.effect_index == 2 => (s.active_count, gp.enable_global2),
        _ => (s.active_count, true),
    }
}

/// The initial env's active skill list (`fullEnv.player.activeSkillList`): the skills resolved
/// in the env of the main group's weapon set (or the forced one), every enabled other-set group
/// replaced by its skills from the paired env, exactly as [`crate::phase2::evaluate_build_phase2`]'s pass 1.
#[allow(clippy::too_many_arguments)]
pub fn full_dps_skill_list(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, build: &BuildOptions) -> Vec<FullDpsSkill> {
    full_dps_skill_list_edited(pack, game, parser, tree, cat, doc, build, None)
}

/// [`full_dps_skill_list`] over the what-if tree of `edit`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn full_dps_skill_list_edited(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, build: &BuildOptions, edit: Option<&TreeEdit>) -> Vec<FullDpsSkill> {
    let skip_legacy_quests = crate::phase1::doc_has_tree_quest_nodes(&tree.ctx.graph, doc);
    let config = ConfigContext::resolve_ex(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &build.overrides, doc.character.level, skip_legacy_quests);
    let weapon_set = skill_list_weapon_set(doc, build);
    let (_effective, tinput, equipment) = crate::phase2::set_inputs_for(pack, game, parser, tree, doc, &config, weapon_set, edit, build.perform.rules);
    let other_set: OnceCell<(EffectiveTree, TreeInput, EquipmentState)> = OnceCell::new();
    let other = || {
        let (_, t, e) = other_set.get_or_init(|| crate::phase2::set_inputs_for(pack, game, parser, tree, doc, &config, 3 - weapon_set, edit, build.perform.rules));
        (t, e)
    };
    full_dps_skill_list_inputs(game, cat, doc, build, &config, weapon_set, &tinput, &equipment, &other).0
}

/// Weapon set of the Full DPS initial env: the forced one, else the main group's.
pub(crate) fn skill_list_weapon_set(doc: &BuildDoc, build: &BuildOptions) -> u8 {
    build.weapon_set.unwrap_or_else(|| main_group_weapon_set(doc, None)).clamp(1, 2)
}

/// [`full_dps_skill_list`] over given weapon-set inputs (`other` yields the other set's, called
/// only for a paired env); also returns whether the env had a paired other-set env.
#[allow(clippy::too_many_arguments)]
pub(crate) fn full_dps_skill_list_inputs<'o>(game: &GameData, cat: &SkillCatalog, doc: &BuildDoc, build: &BuildOptions, config: &ConfigContext, weapon_set: u8, tinput: &TreeInput, equipment: &EquipmentState, other: &dyn Fn() -> (&'o TreeInput, &'o EquipmentState)) -> (Vec<FullDpsSkill>, bool) {
    let cx = SkillContext { catalog: cat, game };
    let sopts = skill_options(&Phase2Options { build: build.clone(), main_socket_group: None, main_active_skill: None }, weapon_set, config);
    let env0 = evaluate_env(game, doc, tinput, config, equipment, &build.perform);
    let set0 = resolve_skills(&cx, doc, equipment, &env0.player, &sopts);
    let other_set = 3 - weapon_set;
    let has_paired_env = set0.has_paired_env();
    let paired = has_paired_env.then(other);
    let env_o = paired.map(|(t, e)| init_env(game, doc, t, config, e, &build.perform));
    let set = match (paired, &env_o) {
        (Some((_, eq_o)), Some(eo)) => {
            let so = SkillOptions { weapon_set: Some(other_set), main_socket_group: set0.other_set_groups.first().map(|g| *g as u32), main_active_skill: None, ..sopts.clone() };
            let set_o = resolve_skills(&cx, doc, eq_o, &eo.player, &so);
            set0.with_paired_env(set_o)
        }
        _ => set0,
    };
    (full_dps_skills_of(doc, &set), has_paired_env)
}

/// The Full DPS skill list of a resolved (paired-env merged) skill set.
pub(crate) fn full_dps_skills_of(doc: &BuildDoc, set: &SkillSet<'_>) -> Vec<FullDpsSkill> {
    let demon_magus_groups: std::collections::BTreeSet<usize> = set
        .skills
        .iter()
        .filter(|s| s.group > 0 && s.effect.id == "DemonMagusPlayer")
        .map(|s| s.group)
        .collect();
    let squire_groups: std::collections::BTreeSet<usize> = set
        .skills
        .iter()
        .filter(|s| s.group > 0 && crate::squire::is_squire_skill_id(&s.effect.id))
        .map(|s| s.group)
        .collect();
    let mut position: BTreeMap<usize, u32> = BTreeMap::new();
    set.skills
        .iter()
        .filter(|s| s.group > 0)
        .map(|s| {
            let pos = position.entry(s.group).or_insert(0);
            *pos += 1;
            let (count, mut enabled) = active_skill_count(doc, s);
            // Spells socketed inside Summon Demon Magus are cast by the minion, not separately by the player.
            if s.effect.id != "DemonMagusPlayer" && demon_magus_groups.contains(&s.group) {
                enabled = false;
            }
            // Attack skills socketed inside Summon Squire belong to the companion, not player FullDPS.
            if !crate::squire::is_squire_skill_id(&s.effect.id) && squire_groups.contains(&s.group) {
                enabled = false;
            }
            FullDpsSkill {
                group: s.group as u32,
                active_skill: *pos,
                using_set: s.using_set,
                effect_id: s.effect.id.clone(),
                effect_name: s.effect.name.clone(),
                display_name: s.display_name.clone(),
                include: s.include_full_dps,
                count,
                enabled,
            }
        })
        .collect()
}

/// The BuildDoc as Full DPS sees it: for `All` / `Groups` the `includeInFullDPS` flags of the
/// active skill set are rewritten to the selection (the env then matches a build saved with
/// those groups ticked).
pub(crate) fn selected_doc(doc: &BuildDoc, selection: &FullDpsSelection) -> Option<BuildDoc> {
    let pick: Box<dyn Fn(u32) -> bool> = match selection {
        FullDpsSelection::Saved | FullDpsSelection::None => return None,
        FullDpsSelection::All => Box::new(|_| true),
        FullDpsSelection::Groups(list) => {
            let list = list.clone();
            Box::new(move |g| list.contains(&g))
        }
    };
    let mut doc = doc.clone();
    let active = doc.selection.active_skill_set;
    let idx = doc.skill_sets.iter().position(|s| s.id == active).or(if doc.skill_sets.is_empty() { None } else { Some(0) });
    if let Some(set) = idx.and_then(|i| doc.skill_sets.get_mut(i)) {
        for (i, g) in set.groups.iter_mut().enumerate() {
            g.include_in_full_dps = pick(i as u32 + 1);
        }
    }
    Some(doc)
}

/// Whether `s` takes part under `selection` (`socketGroup.includeInFullDPS` and enabled).
pub(crate) fn selected(s: &FullDpsSkill, selection: &FullDpsSelection) -> bool {
    s.enabled
        && match selection {
            FullDpsSelection::Saved => s.include,
            FullDpsSelection::All => true,
            FullDpsSelection::Groups(list) => list.contains(&s.group),
            FullDpsSelection::None => false,
        }
}

/// The actors of one pass (`calcFullDPS`'s per-skill body after `calcs.perform`): the minion
/// (count = skill count, `dotScale 1`), its Infernal Legion derived actor (count 1, no
/// `dotScale`), and the player skill (count = skill count, or 1 for Absolution's spell hit when
/// `Condition:AbsolutionSkillDamageCountedOnce`; `dotScale` = count when `DotCanStack`, else 1).
pub fn pass_actors(cat: &SkillCatalog, skill: &FullDpsSkill, eval: &Phase2Evaluation) -> Pass {
    let mut actors = Vec::new();
    let name = skill.display_name.clone();
    let mut count = skill.count;
    let mut minion_contributed = false;
    let mut minion_skill_name = None;
    if let Some(m) = &eval.minion {
        let out = PassActor::capture(|k| m.get(k));
        minion_contributed = out.get("TotalDPS").is_some_and(|v| *v > 0.0);
        minion_skill_name = m.main_skill_id.as_deref().and_then(|id| cat.effect(id)).map(|e| e.name.clone());
        let skill_part = Some(match &minion_skill_name {
            Some(part) => format!("{}: {part}", m.actor.template.name),
            None => m.actor.template.name.clone(),
        });
        actors.push(PassActor { group: skill.group, name: name.clone(), source: name.clone(), count, dot_scale: Some(1.0), skill_part, is_minion: true, is_derived: false, out });
        if skill.effect_name == "Absolution" && m.parent_db.flag(&QueryConfig::new(), &["Condition:AbsolutionSkillDamageCountedOnce"]) {
            count = 1.0;
        }
        if let Some(il) = m.derived.first().filter(|d| d.outputs.iter().next().is_some()) {
            let il_name = format!("{name} (Infernal Legion)");
            actors.push(PassActor { group: skill.group, name: il_name.clone(), source: il_name, count: 1.0, dot_scale: None, skill_part: None, is_minion: true, is_derived: true, out: PassActor::capture(|k| il.outputs.get(k)) });
        }
    }
    let dot_can_stack = eval.offence.skill_flags.contains("DotCanStack");
    let skill_part = if minion_contributed { None } else { minion_skill_name };
    actors.push(PassActor {
        group: skill.group,
        name: name.clone(),
        source: name,
        count,
        dot_scale: Some(if dot_can_stack { count } else { 1.0 }),
        skill_part,
        is_minion: false,
        is_derived: false,
        out: PassActor::capture(|k| eval.output(k)),
    });
    Pass { actors }
}

/// Build a [`Pass`] directly from lightweight sweep outputs (player offence output + `dot_can_stack`,
/// optional minion `(main_output, derived_il_output)`, plus precomputed metadata), bit-identical
/// to [`pass_actors`] with zero `MinionEvaluation` / `ModDB` clones.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pass_from_sweep_outputs(
    skill: &FullDpsSkill,
    minion_skill_part: Option<&str>,
    minion_skill_name: Option<&str>,
    absolution_counted_once: bool,
    player_out: &crate::perform::Output,
    dot_can_stack: bool,
    minion_out: Option<(&crate::perform::Output, Option<&crate::perform::Output>)>,
) -> Pass {
    let mut actors = Vec::with_capacity(3);
    let name = skill.display_name.clone();
    let mut count = skill.count;
    let mut minion_contributed = false;
    if let Some((m_out, il_out)) = minion_out {
        let out = PassActor::capture(|k| m_out.get(k));
        minion_contributed = out.get("TotalDPS").is_some_and(|v| *v > 0.0);
        actors.push(PassActor {
            group: skill.group,
            name: name.clone(),
            source: name.clone(),
            count,
            dot_scale: Some(1.0),
            skill_part: minion_skill_part.map(str::to_string),
            is_minion: true,
            is_derived: false,
            out,
        });
        if skill.effect_name == "Absolution" && absolution_counted_once {
            count = 1.0;
        }
        if let Some(il) = il_out.filter(|d| d.iter().next().is_some()) {
            let il_name = format!("{name} (Infernal Legion)");
            actors.push(PassActor {
                group: skill.group,
                name: il_name.clone(),
                source: il_name,
                count: 1.0,
                dot_scale: None,
                skill_part: None,
                is_minion: true,
                is_derived: true,
                out: PassActor::capture(|k| il.get(k)),
            });
        }
    }
    let skill_part = if minion_contributed { None } else { minion_skill_name.map(str::to_string) };
    actors.push(PassActor {
        group: skill.group,
        name: name.clone(),
        source: name,
        count,
        dot_scale: Some(if dot_can_stack { count } else { 1.0 }),
        skill_part,
        is_minion: false,
        is_derived: false,
        out: PassActor::capture(|k| player_out.get(k)),
    });
    Pass { actors }
}

/// Bit-exact equality check between two [`Pass`] values (comparing every actor field and every
/// `f64` via `to_bits`).
pub(crate) fn passes_bit_exact(a: &Pass, b: &Pass) -> bool {
    if a.actors.len() != b.actors.len() {
        return false;
    }
    a.actors.iter().zip(&b.actors).all(|(x, y)| {
        x.group == y.group
            && x.name == y.name
            && x.source == y.source
            && x.count.to_bits() == y.count.to_bits()
            && x.dot_scale.map(f64::to_bits) == y.dot_scale.map(f64::to_bits)
            && x.skill_part == y.skill_part
            && x.is_minion == y.is_minion
            && x.is_derived == y.is_derived
            && x.out.len() == y.out.len()
            && x.out.iter().all(|(k, v)| y.out.get(k).map(|u| u.to_bits()) == Some(v.to_bits()))
    })
}

/// Phase 2 options of the Full DPS pass of `skill`: its group / active skill as the main skill,
/// in its group's weapon set, without EHP.
pub(crate) fn pass_options(build: &BuildOptions, skill: &FullDpsSkill) -> Phase2Options {
    Phase2Options { build: BuildOptions { skip_ehp: true, weapon_set: Some(skill.using_set), ..build.clone() }, main_socket_group: Some(skill.group), main_active_skill: Some(skill.active_skill) }
}

/// The pass of `skill` from its evaluation: actors plus the evaluation's diagnostics (and
/// `calc.output_unavailable` when the listed skill did not resolve as the main skill).
pub(crate) fn finish_pass(cat: &SkillCatalog, skill: &FullDpsSkill, eval: &Phase2Evaluation) -> (Pass, Vec<Diagnostic>) {
    let mut diagnostics = eval.diagnostics.clone();
    if eval.main_skill.as_ref().is_none_or(|m| m.effect_id != skill.effect_id) {
        diagnostics.push(Diagnostic::warning("calc.output_unavailable", CAP08, format!("group {} {}", skill.group, skill.effect_id), "Full DPS pass did not resolve the listed skill as its main skill").with_data(serde_json::json!({"group": skill.group, "active_skill": skill.active_skill, "resolved": eval.main_skill.as_ref().map(|m| m.effect_id.clone())})));
    }
    (pass_actors(cat, skill, eval), diagnostics)
}

/// One Full DPS pass: `skill` as the main skill of its group, in its group's weapon set.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_pass(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, build: &BuildOptions, skill: &FullDpsSkill, edit: Option<&TreeEdit>) -> (Pass, Vec<Diagnostic>) {
    let eval = run_phase2(pack, game, parser, tree, cat, doc, &pass_options(build, skill), None, edit);
    finish_pass(cat, skill, &eval)
}

/// `calcs.calcFullDPS`: every selected active skill evaluated as its own pass (in parallel when
/// `opts.threads > 1`), merged strictly in active-skill list order, then the best ailments,
/// Decay, Full DoT (under `DotDpsCap`), Impale and culling. `FullDpsSelection::None` (or no
/// selected skill) yields 0 with no rows.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_full_dps(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &FullDpsOptions) -> FullDpsResult {
    let dot_cap = game.misc.get("DotDpsCap").copied().unwrap_or(DOT_DPS_CAP);
    if opts.selection == FullDpsSelection::None {
        return FullDpsTotals::default().finish(dot_cap);
    }
    let owned = selected_doc(doc, &opts.selection);
    let doc = owned.as_ref().unwrap_or(doc);

    // Config, effective tree / tree input / equipment and pass 1 are the same for every pass of
    // one weapon set (Phase 12 P1): each is built once per set, before any pass runs.
    let skip_legacy_quests = crate::phase1::doc_has_tree_quest_nodes(&tree.ctx.graph, doc);
    let config = ConfigContext::resolve_ex(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &opts.build.overrides, doc.character.level, skip_legacy_quests);
    let set_cells: [OnceCell<(EffectiveTree, TreeInput, EquipmentState)>; 2] = Default::default();
    let inputs = |ws: u8| set_cells[usize::from(ws - 1)].get_or_init(|| crate::phase2::set_inputs_for(pack, game, parser, tree, doc, &config, ws, None, opts.build.perform.rules));
    let shared_cells: [OnceCell<SharedPass1>; 2] = Default::default();
    let shared = |ws: u8| {
        shared_cells[usize::from(ws - 1)].get_or_init(|| {
            let (_, t, e) = inputs(ws);
            let other = || {
                let (_, t, e) = inputs(3 - ws);
                (t, e)
            };
            run_pass1_shared(pack, game, cat, doc, &opts.build, &config, ws, t, e, &other)
        })
    };
    let sl_ws = skill_list_weapon_set(doc, &opts.build);
    let skills: Vec<FullDpsSkill> = shared(sl_ws).skills.iter().filter(|s| selected(s, &opts.selection)).cloned().collect();
    let pass_ws = |s: &FullDpsSkill| eval_weapon_set(doc, &pass_options(&opts.build, s));
    for s in &skills {
        let ws = pass_ws(s);
        if shared(ws).base().has_paired_env {
            inputs(3 - ws);
        }
    }
    // Read-only views for the (possibly threaded) passes.
    let set_refs: [Option<&(EffectiveTree, TreeInput, EquipmentState)>; 2] = [set_cells[0].get(), set_cells[1].get()];
    let shared_refs: [Option<&SharedPass1>; 2] = [shared_cells[0].get(), shared_cells[1].get()];
    let config = &config;

    #[cfg(target_arch = "wasm32")]
    let threads = 1usize;
    #[cfg(not(target_arch = "wasm32"))]
    let threads = opts.threads.max(1).min(skills.len().max(1));
    let run = |s: &FullDpsSkill| {
        let popts = pass_options(&opts.build, s);
        let ws = pass_ws(s);
        let (effective, tinput, equipment) = set_refs[usize::from(ws - 1)].expect("pass weapon set inputs");
        let pass1 = shared_refs[usize::from(ws - 1)].and_then(|sh| sh.for_skill(s.group, s.active_skill)).unwrap_or_else(|| {
            let other = || {
                let (_, t, e) = set_refs[usize::from(2 - ws)].expect("paired weapon set inputs");
                (t, e)
            };
            run_pass1(pack, game, cat, doc, &popts, config, ws, tinput, equipment, &other)
        });
        let eval = run_pass2_with_pass1(game, cat, doc, &popts, Cow::Borrowed(config), ws, &effective.diagnostics, tinput, equipment, Cow::Owned(pass1), None, Pass2Skills::All);
        finish_pass(cat, s, &eval)
    };
    let passes: Vec<(Pass, Vec<Diagnostic>)> = if threads <= 1 {
        skills.iter().map(run).collect()
    } else {
        #[cfg(target_arch = "wasm32")]
        {
            skills.iter().map(run).collect()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut slots: Vec<Option<(Pass, Vec<Diagnostic>)>> = (0..skills.len()).map(|_| None).collect();
            std::thread::scope(|scope| {
                let workers: Vec<_> = (0..threads)
                    .map(|w| {
                        let skills = &skills;
                        let run = &run;
                        scope.spawn(move || skills.iter().enumerate().skip(w).step_by(threads).map(|(i, s)| (i, run(s))).collect::<Vec<_>>())
                    })
                    .collect();
                for w in workers {
                    for (i, r) in w.join().expect("Full DPS pass panicked") {
                        slots[i] = Some(r);
                    }
                }
            });
            slots.into_iter().map(|r| r.expect("every Full DPS pass ran")).collect()
        }
    };

    merge_passes(&passes, dot_cap)
}

/// Reference `calcs.calcFullDPS`: the skill list and every pass evaluated from scratch
/// (sequential, nothing shared between passes), over the what-if tree of `edit` when given.
/// [`evaluate_full_dps`] and the snapshot / overlay fast paths must equal it bit for bit.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn evaluate_full_dps_reference(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &FullDpsOptions, edit: Option<&TreeEdit>) -> FullDpsResult {
    let dot_cap = game.misc.get("DotDpsCap").copied().unwrap_or(DOT_DPS_CAP);
    if opts.selection == FullDpsSelection::None {
        return FullDpsTotals::default().finish(dot_cap);
    }
    let owned = selected_doc(doc, &opts.selection);
    let doc = owned.as_ref().unwrap_or(doc);
    let skills: Vec<FullDpsSkill> = full_dps_skill_list_edited(pack, game, parser, tree, cat, doc, &opts.build, edit).into_iter().filter(|s| selected(s, &opts.selection)).collect();
    let passes: Vec<(Pass, Vec<Diagnostic>)> = skills.iter().map(|s| run_pass(pack, game, parser, tree, cat, doc, &opts.build, s, edit)).collect();
    merge_passes(&passes, dot_cap)
}

/// Cross-check of the shared pass 1 (Phase 12 P1): for every selected pass, the projected
/// [`SharedPass1::for_skill`] output and its read trace against a fresh [`run_pass1`] (its
/// `Debug` rendering, which prints every `f64` exactly, and its [`pob2_mods::ReadTrace`]), plus
/// the shared skill list against [`full_dps_skill_list`]. Returns `(mismatches, projected
/// passes, fallback passes)`.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn shared_pass1_mismatches(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &FullDpsOptions) -> (Vec<String>, usize, usize) {
    let owned = selected_doc(doc, &opts.selection);
    let doc = owned.as_ref().unwrap_or(doc);
    let skip_legacy_quests = crate::phase1::doc_has_tree_quest_nodes(&tree.ctx.graph, doc);
    let config = ConfigContext::resolve_ex(&game.config, parser, doc.active_config_set(), &doc.config.quest_stats, &opts.build.overrides, doc.character.level, skip_legacy_quests);
    let sets = [crate::phase2::set_inputs_for(pack, game, parser, tree, doc, &config, 1, None, opts.build.perform.rules), crate::phase2::set_inputs_for(pack, game, parser, tree, doc, &config, 2, None, opts.build.perform.rules)];
    let mut bad = Vec::new();
    let (mut projected, mut fallback) = (0, 0);
    let shared: Vec<(SharedPass1, pob2_mods::ReadTrace)> = [1u8, 2]
        .iter()
        .map(|&ws| {
            let (_, t, e) = &sets[usize::from(ws - 1)];
            let other = || {
                let (_, t, e) = &sets[usize::from(2 - ws)];
                (t, e)
            };
            pob2_mods::ReadTrace::scope(|| run_pass1_shared(pack, game, cat, doc, &opts.build, &config, ws, t, e, &other))
        })
        .collect();
    let sl_ws = skill_list_weapon_set(doc, &opts.build);
    let list = full_dps_skill_list(pack, game, parser, tree, cat, doc, &opts.build);
    if shared[usize::from(sl_ws - 1)].0.skills != list {
        bad.push("skill list".to_string());
    }
    {
        let (_, t, e) = &sets[usize::from(sl_ws - 1)];
        let other = || {
            let (_, t, e) = &sets[usize::from(2 - sl_ws)];
            (t, e)
        };
        let (_, paired) = full_dps_skill_list_inputs(game, cat, doc, &opts.build, &config, sl_ws, t, e, &other);
        let sh = &shared[usize::from(sl_ws - 1)].0;
        if paired != sh.base().has_paired_env {
            bad.push("skill list paired env".to_string());
        }
    }
    for s in list.iter().filter(|s| selected(s, &opts.selection)) {
        let popts = pass_options(&opts.build, s);
        let ws = eval_weapon_set(doc, &popts);
        let (_, t, e) = &sets[usize::from(ws - 1)];
        let other = || {
            let (_, t, e) = &sets[usize::from(2 - ws)];
            (t, e)
        };
        let (fresh, fresh_read) = pob2_mods::ReadTrace::scope(|| run_pass1(pack, game, cat, doc, &popts, &config, ws, t, e, &other));
        let (sh, sh_read) = &shared[usize::from(ws - 1)];
        match sh.for_skill(s.group, s.active_skill) {
            Some(p) => {
                projected += 1;
                if format!("{p:?}") != format!("{fresh:?}") {
                    bad.push(format!("pass1 group {} skill {} ({})", s.group, s.active_skill, s.effect_id));
                }
                if *sh_read != fresh_read {
                    bad.push(format!("pass1 read trace group {} skill {} ({})", s.group, s.active_skill, s.effect_id));
                }
            }
            None => fallback += 1,
        }
    }
    (bad, projected, fallback)
}

/// Merge pass results strictly in active-skill list order (§6.8): totals, best ailments, Full
/// DoT under `dot_cap`, Impale, culling, and the passes' diagnostics de-duplicated in order.
pub fn merge_passes(passes: &[(Pass, Vec<Diagnostic>)], dot_cap: f64) -> FullDpsResult {
    let mut totals = FullDpsTotals::default();
    let mut diagnostics = Vec::new();
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (pass, diags) in passes {
        totals.merge_pass(pass);
        for d in diags {
            if seen.insert((d.code.clone(), d.subject.clone(), d.message.clone())) {
                diagnostics.push(d.clone());
            }
        }
    }
    let mut result = totals.finish(dot_cap);
    diagnostics.append(&mut result.diagnostics);
    result.diagnostics = diagnostics;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor(source: &str, count: f64, dot_scale: Option<f64>, out: &[(&str, f64)]) -> PassActor {
        PassActor { group: 1, name: source.into(), source: source.into(), count, dot_scale, out: out.iter().map(|(k, v)| (k.to_string(), *v)).collect(), ..Default::default() }
    }

    #[test]
    fn merge_follows_calc_full_dps() {
        let mut t = FullDpsTotals::default();
        t.merge_pass(&Pass { actors: vec![actor("A", 2.0, Some(2.0), &[("TotalDPS", 100.0), ("IgniteDPS", 50.0), ("TotalDot", 10.0), ("CullMultiplier", 1.1)])] });
        t.merge_pass(&Pass { actors: vec![actor("B", 1.0, None, &[("TotalDPS", 0.0), ("IgniteDPS", 70.0), ("TotalDot", 5.0)])] });
        let r = t.finish(DOT_DPS_CAP);
        assert_eq!(r.skills.len(), 1);
        assert_eq!(r.best_ailments["IgniteDPS"], BestAilment { dps: 70.0, source: "B".into() });
        assert_eq!(r.dot_dps, 20.0);
        assert_eq!(r.full_dot_dps, 90.0);
        assert_eq!(r.full_dps, (200.0 + 90.0) * 1.1);
    }

    #[test]
    fn ravenous_swarm_default_count_uses_active_limit_and_respects_override() {
        let mut db = pob2_mods::ModDB::new();
        db.add_mod(pob2_mods::Mod::num("ActiveRavenousSwarmLimit", ModKind::Base, 6.0));
        assert_eq!(auto_swarm_count("RavenousSwarmPlayer", 1.0, &db), Some(6.0));
        // Explicit gem count > 1 is respected.
        assert_eq!(auto_swarm_count("RavenousSwarmPlayer", 3.0, &db), None);
        // Unrelated skills are untouched.
        assert_eq!(auto_swarm_count("SummonSpectrePlayer", 1.0, &db), None);
    }
}
