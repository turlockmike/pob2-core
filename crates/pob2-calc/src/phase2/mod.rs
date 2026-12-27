//! The end-to-end Phase 2 pipeline (CAP-08 §5, §6.3, §6.4): BuildDoc → CAP-10 config (preset /
//! overrides) → CAP-04 effective tree → CAP-05 equipment → CAP-06 skills → player pools,
//! defences and skill exposure → offence and ailments of the chosen main socket group, in pure
//! Rust with no oracle data.
//!
//! PoB builds the active skill list before `calcs.perform` and reads main-skill facts (attack /
//! spell / hit / …) and exposure sources while setting combat conditions. Skill ModDBs here are
//! layered over a borrowed player ModDB, so the pipeline runs in two passes: a first env yields
//! the skill set whose facts feed the second env's `perform`; the skills are then resolved again
//! over the final player ModDB and the main skill runs through [`crate::offence::offence`].

mod env_delta;
mod fulldps_analysis;
mod fulldps_pass;
mod minion_buffs;
mod offdef_analysis;
mod pass1;
mod pass2;
mod replay;
mod traced;

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pob2_data::{Diagnostic, Pack};
use pob2_model::BuildDoc;
use pob2_mods::{ActorCtx, Mod, ModDB, ModKind, ModParser, QueryConfig, ReadTrace, Tag, TagKind};
use pob2_tree::{EffectiveTree, TreeItems, TreeOptions};

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::equipment::{equipment_state, EquipmentOptions, EquipmentState};
use crate::gem::{GrantedEffect, SkillCatalog, StatMapEntry, StatMapItem};
use crate::minions::{build_cached_minion_base, build_minion_setup, create_minion_main_skill, create_minion_skills, create_minion_skills_for, create_minion_sweep_skills, install_fast_minion, install_fast_minion_ex, minion_offence, minion_offence_fulldps_sweep, minion_offence_fulldps_sweep_cached, minion_offence_main_sweep, probe_minion_inner_off_trace, probe_minion_off_reads_pools, CachedMinionBase, MinionEvaluation, MinionSetup};
use crate::offence::{gem_level_quality, offence, offence_on_ex, OffenceResult};
use crate::buffs::{collect_effects_ex, exposure_facts, split_global_effects, MinionSkillBuffs, SkillBuff, SkillEffects, SwapParryInfo};
use crate::perform::{attribs_bonuses, attribs_bonuses_scoped, attribs_bonuses_traced, buff_radii, init_env, init_env_cached, init_env_cached_ex, misc_buffs_wither, perform, perform_after_requirements, perform_after_requirements_player1_no_wither, perform_after_requirements_player2_no_wither, perform_before_attribs, perform_before_attribs_core1, perform_before_attribs_core1_post_minion, perform_before_attribs_core1_pre_minion, perform_before_attribs_core2, perform_before_attribs_enemy, perform_before_attribs_enemy_player, perform_before_attribs_flasks, perform_before_attribs_tail, perform_defence_core_plan, perform_defence_tail, perform_plan, perform_pre_defence, requirements, Env, InitEnvCache, MainSkillFacts, OffDefPlan, Output, PerformOptions, PlainJewelInitCache, SkillTypeCounts};
use crate::phase1::{tree_input, BuildOptions, TreeData};
use crate::reservation::{over_reserved_diagnostics, reservation_entries, ReservationEntry};
use crate::snapshot::TreeEdit;
use crate::skills::{main_group_weapon_set, resolve_skills, resolve_skills_scoped, resolve_skills_scoped_with_bounds, resolve_skills_sweep, ActiveSkill, CachedActiveSkill, GemRequirementRow, GrantedAttrBounds, SkillContext, SkillOptions, SkillScope, SkillSet};
use crate::tree::TreeInput;

pub(crate) use env_delta::*;
pub(crate) use fulldps_analysis::*;
pub(crate) use fulldps_pass::*;
pub use minion_buffs::*;
pub(crate) use offdef_analysis::*;
pub(crate) use pass1::*;
pub(crate) use pass2::*;
pub(crate) use replay::*;

/// Per-evaluation inputs of the Phase 2 pipeline.
#[derive(Debug, Clone, Default)]
pub struct Phase2Options {
    /// Weapon set, config overrides (incl. the `enemyIsBoss` preset) and buff mode.
    pub build: BuildOptions,
    /// 1-based main socket group; `None` = the BuildDoc's.
    pub main_socket_group: Option<u32>,
    /// 1-based active skill of the main group; `None` = the BuildDoc's.
    pub main_active_skill: Option<u32>,
}

/// Resolved facts of the main skill (CAP-06 §4.3) for callers and parity checks.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MainSkillSummary {
    pub group: usize,
    pub effect_id: String,
    pub level: u32,
    pub quality: f64,
    /// Applied supports (effect ids) in application order.
    pub supports: Vec<String>,
    pub skill_flags: BTreeSet<String>,
}

/// Every output of one Phase 2 evaluation.
#[derive(Debug, Clone)]
pub struct Phase2Evaluation {
    pub config: ConfigContext,
    /// Player outputs after `perform` (pools, defences, resistances).
    pub player: Output,
    /// Offence + ailment outputs of the main skill (`env.player.output` offence keys).
    pub offence: OffenceResult,
    pub main_skill: Option<MainSkillSummary>,
    /// Reserving skills of the env (per-group Spirit / Mana / Life reservation breakdown).
    pub reservations: Vec<ReservationEntry>,
    /// The main skill's minion (`env.minion`, `output.Minion`) when the main skill summons one
    /// (CAP-07).
    pub minion: Option<MinionEvaluation>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Phase2Evaluation {
    /// `env.player.output[key]`: the offence value, else the player (perform) value — PoB
    /// writes both stages into one output table.
    pub fn output(&self, key: &str) -> Option<f64> {
        self.offence.output.get(key).or_else(|| self.player.get(key))
    }

    /// The unsupported-hook diagnostics that bear on this evaluation: every
    /// `calc.unsupported_hook` (build-wide and main-skill offence) plus the
    /// `skill.unsupported_hook`s of the main skill itself. Hooks of other socket groups' skills
    /// stay in [`Self::diagnostics`] under their own `group N <effect>` subject but are not
    /// attributed to the main skill.
    pub fn unsupported_hooks(&self) -> Vec<Diagnostic> {
        self.diagnostics.iter().filter(|d| is_hook_of(d, self.main_skill.as_ref())).cloned().collect()
    }
}

/// `true` when `d` is an unsupported-hook diagnostic attributable to `main` (see
/// [`Phase2Evaluation::unsupported_hooks`]).
pub fn is_hook_of(d: &Diagnostic, main: Option<&MainSkillSummary>) -> bool {
    match d.code.as_str() {
        "calc.unsupported_hook" => true,
        "skill.unsupported_hook" => main.is_some_and(|m| {
            let data = d.data.as_ref();
            let group = data.and_then(|v| v.get("group")).and_then(serde_json::Value::as_u64);
            let skill = data.and_then(|v| v.get("skill")).and_then(serde_json::Value::as_str);
            group == Some(m.group as u64) && skill == Some(m.effect_id.as_str())
        }),
        _ => false,
    }
}

/// `actor.mainSkill.skillFlags` / `skillTypes` facts PoB reads in `calcs.perform` (§6.1).
pub fn main_skill_facts(cat: &SkillCatalog, s: &ActiveSkill<'_>) -> MainSkillFacts {
    let t = |n: &str| s.has_type(cat, n);
    let f = |n: &str| s.flag(n);
    MainSkillFacts {
        attack: f("attack"),
        spell: f("spell"),
        hit: f("hit"),
        fake_hit: f("fakeHit"),
        minion: f("minion"),
        duration: f("duration"),
        totem: f("totem"),
        trap: f("trap"),
        mine: f("mine"),
        triggered: f("triggered"),
        movement: t("Movement"),
        channel: t("Channel"),
        vaal: t("Vaal"),
        bear: t("Bear"),
        wolf: t("Wolf"),
        wyvern: t("Wyvern"),
    }
}

/// Motes of Virtuous Barrier per attribute (Str, Dex, Int): 3 each, plus 2 per socketed skill gem
/// that requires only that attribute and 1 per gem that requires it with another.
fn virtuous_motes(set: &SkillSet<'_>) -> [f64; 3] {
    let mut motes = [3.0; 3];
    let mut seen = BTreeSet::new();
    for s in set.skills.iter().filter(|s| !s.from_item && !s.effect.from_tree) {
        let Some(gem) = s.gem.filter(|_| seen.insert((s.group, s.gem_index))) else { continue };
        let needs = [gem.req_str, gem.req_dex, gem.req_int].map(|r| r > 0.0);
        let value = if needs.iter().filter(|n| **n).count() == 1 { 2.0 } else { 1.0 };
        for (mote, _) in motes.iter_mut().zip(needs).filter(|(_, n)| *n) {
            *mote += value;
        }
    }
    motes
}

/// `hasActiveSkillExposureSource` over the skill list, per element (Fire, Cold, Lightning).
pub fn skill_exposure_sources(env: &Env<'_>, set: &SkillSet<'_>) -> [bool; 3] {
    let mut out = [false; 3];
    for (i, e) in ["Fire", "Cold", "Lightning"].iter().enumerate() {
        let name = format!("{e}ExposureChance");
        out[i] = set.skills.iter().any(|s| {
            s.cfg.with(|q| {
                let mut q = *q;
                q.actors = crate::offence::Off::actors(env);
                s.skill_mod_db.has_mod(ModKind::Base, &q, &[&name]) || s.skill_mod_db.has_mod(ModKind::Flag, &q, &["InflictExposure"])
            })
        });
    }
    out
}

/// End of `calcs.initEnv`: how many support gems of each colour the enabled groups hold (the
/// "Support Gems" requirement row is 5 per gem), which colour has the majority ("Blue: Chill" of
/// Crystallised Immunity) and which are the most numerous, ties included (Gem Studded).
pub(crate) fn set_support_gem_colours(player: &mut ModDB<'_>, requirements: &[GemRequirementRow]) {
    let Some(row) = requirements.iter().find(|r| r.support_gems) else { return };
    let counts = [("Red", row.str / 5.0), ("Green", row.dex / 5.0), ("Blue", row.int / 5.0)];
    let most = counts.iter().map(|c| c.1).fold(0.0, f64::max);
    let alone = counts.iter().filter(|c| c.1 == most).count() == 1;
    for (colour, n) in counts {
        player.set_multiplier(&format!("{colour}SupportGems"), n);
        let leads = most > 0.0 && n == most;
        player.set_condition(&format!("MostNumerous{colour}SocketedSupports"), leads);
        player.set_condition(&format!("Majority{colour}SocketedSupports"), leads && alone);
    }
}

/// The skill loop's distinct granted-effect counts over the skill list (`activeSkillList`,
/// incl. other-set skills of a paired env), each counted once per granted effect id. Undead
/// minions are the skills whose client type list holds `CreatesUndeadMinion`.
pub fn skill_type_counts(cat: &SkillCatalog, set: &SkillSet<'_>) -> SkillTypeCounts {
    let distinct = |types: &[&str]| set.skills.iter().filter(|s| types.iter().all(|t| s.has_type(cat, t))).map(|s| s.effect.id.as_str()).collect::<BTreeSet<_>>().len() as f64;
    let undead_minion_count: f64 = set
        .skills
        .iter()
        .filter(|s| s.effect_index == 1 && s.has_type(cat, "CreatesUndeadMinion"))
        .map(|s| s.active_count.max(1.0))
        .sum();
    SkillTypeCounts {
        persistent_minion_types: distinct(&["Minion", "Persistent"]),
        persistent_undead_minion_types: distinct(&["Minion", "Persistent", "CreatesUndeadMinion"]),
        undead_minion_count,
        ammo_types: distinct(&["CrossbowAmmoSkill"]),
        grenade_types: distinct(&["Grenade"]),
        heralds: set.skills.iter().filter(|s| s.has_type(cat, "Herald")).map(|s| s.display_name.as_str()).collect::<BTreeSet<_>>().len() as f64,
        have_companion: set.skills.iter().any(|s| s.has_type(cat, "CreatesCompanion")),
        motes: virtuous_motes(set),
    }
}

/// The non-damaging ailment step of `calcs.perform` (before offence): `Maximum<Ailment>` from the
/// ailment data plus the skills' `<Ailment>Max`, `Current<Ailment>` from configured / player
/// sources floored to the ailment precision, and the enemy mods of the current Chill / Shock
/// (`ActionSpeed` / `DamageTaken` while Chilled / Shocked) and their effect multipliers.
pub fn non_damaging_ailments(game: &GameData, player: &ModDB<'_>, enemy: &mut ModDB<'static>, output: &mut Output, set: &SkillSet<'_>) {
    // `modDB` queries see the enemy actor (`ActorCondition enemy …` tags, e.g. the base
    // `ShockBase` / `ChillBase` that apply while the enemy is Shocked / Chilled).
    fn pq<'q>(player: &'q ModDB<'q>, enemy: &'q ModDB<'q>) -> QueryConfig<'q> {
        QueryConfig { actors: ActorCtx { enemy: Some(enemy), player: Some(player), ..Default::default() }, ..QueryConfig::new() }
    }
    let main = set.main();
    for (ailment, cond) in [("Chill", "Chilled"), ("Shock", "Shocked")] {
        let data = game.combat.non_damaging.get(ailment).cloned().unwrap_or_default();
        let eq = QueryConfig::new();
        if enemy.flag(&eq, &[&format!("Condition:Already{cond}")]) {
            continue;
        }
        let (bn, on, mn) = (format!("{ailment}Base"), format!("{ailment}Override"), format!("{ailment}Minimum"));
        let rows: Vec<(String, f64, Option<String>)> = player.tabulate(Some(ModKind::Base), &pq(player, enemy), &[&bn, &on, &mn]).into_iter().map(|r| (r.modifier.name.clone(), r.value.as_f64().unwrap_or(0.0), r.modifier.source_label.clone())).collect();
        let (mut over, mut minimum) = (0.0f64, 0.0);
        for (name, value, source) in rows {
            let mut effect = value;
            if name == on {
                let mut m = Mod::flag(&format!("Condition:{cond}"));
                m.source_label = source;
                enemy.add_mod(m);
            }
            if name == bn || name == mn {
                if let Some(ms) = main {
                    let (em, sm) = (format!("Enemy{ailment}Magnitude"), format!("Self{ailment}Magnitude"));
                    let skill_mod = ms.cfg.with(|q| {
                        let n = [em.as_str(), "AilmentMagnitude"];
                        (1.0 + ms.skill_mod_db.sum(ModKind::Inc, q, &n) / 100.0) * ms.skill_mod_db.more(q, &n)
                    });
                    let n = [sm.as_str(), "AilmentMagnitude"];
                    effect *= skill_mod * (1.0 + enemy.sum(ModKind::Inc, &eq, &n) / 100.0) * enemy.more(&eq, &n);
                }
                if name == mn {
                    minimum += effect;
                }
            }
            over = f64::max(f64::max(over, effect), minimum);
        }
        let mx = format!("{ailment}Max");
        let max = match player.override_val(&pq(player, enemy), &[&mx]).and_then(|v| v.as_f64()) {
            Some(m) => m,
            None => {
                // Full skill list order; an omitted skill (scoped pass 2) has no own `<Ailment>Max`
                // mod and the player's are untagged, so its layered sum is `0.0 + player`.
                let p = || player.sum(ModKind::Base, &QueryConfig::new(), &[&mx]);
                let mut built = set.skills.iter();
                (0..set.skills.len() + set.omitted.len())
                    .map(|pos| match set.omitted.binary_search(&pos) {
                        Ok(_) => {
                            let p = p();
                            data.max + (0.0 + p) - p
                        }
                        Err(_) => built.next().map_or(0.0, |s| data.max + s.skill_mod_db.sum(ModKind::Base, &QueryConfig::new(), &[&mx]) - p()),
                    })
                    .fold(0.0, f64::max)
            }
        };
        output.set(format!("Maximum{ailment}"), max);
        let p10 = libm::pow(10.0, data.precision);
        let val = enemy.sum(ModKind::Base, &eq, &[&format!("{ailment}Val")]);
        let current = libm::floor(f64::min(f64::max(over, val), max) * p10) / p10;
        output.set(format!("Current{ailment}"), current);
        let tag = Tag::condition(cond);
        let can_stack = player.flag(&pq(player, enemy), &[&format!("{ailment}CanStack")]);
        if ailment == "Chill" {
            if !can_stack {
                // A Unique's lower Slowing Potency shrinks the slow, not the Chill's magnitude.
                let potency = (1.0 + enemy.sum(ModKind::Inc, &eq, &["SlowEffectOnSelf"]) / 100.0) * enemy.more(&eq, &["SlowEffectOnSelf"]);
                let mut m = Mod::num("ActionSpeed", ModKind::Inc, -current * potency).tag(tag.clone());
                m.source_label = Some("Chill".into());
                enemy.add_mod(m);
            }
            if player.flag(&pq(player, enemy), &["ChillEffectIncDamageTaken"]) {
                let mut m = Mod::num("DamageTaken", ModKind::Inc, current).tag(tag.clone());
                m.source_label = Some("Asphyxia's Wrath".into());
                enemy.add_mod(m);
            }
        } else {
            let mut m = Mod::num("DamageTaken", ModKind::Inc, current).tag(tag.clone());
            if can_stack {
                let limit = player.override_val(&pq(player, enemy), &["ShockStacksMax"]).and_then(|v| v.as_f64()).unwrap_or_else(|| player.sum(ModKind::Base, &pq(player, enemy), &["ShockStacksMax"]));
                m = m.tag(Tag::new(TagKind::Multiplier).with("var", "ShockStacks").with("limit", limit));
                let stacks = f64::min(enemy.sum(ModKind::Base, &eq, &["Multiplier:ShockStacks"]), limit);
                output.set("ShockStackCount", stacks);
                output.set("CurrentShock", current * stacks);
            }
            m.source_label = Some("Shock".into());
            enemy.add_mod(m);
        }
        let mut already = Mod::flag(&format!("Condition:Already{cond}")).tag(tag);
        already.source_label = Some(String::new());
        enemy.add_mod(already);
    }
    let eq = QueryConfig::new();
    // `doActorMisc(env.enemy)`: anything that slows the enemy makes it Slowed.
    if !enemy.flag(&eq, &["UnaffectedBySlows"]) && !enemy.flag(&eq, &["Condition:Slowed"]) {
        let slowed = enemy.tabulate(Some(ModKind::Inc), &eq, &["ActionSpeed", "MovementSpeed", "TemporalChainsActionSpeed"]).iter().any(|r| r.value.as_f64().is_some_and(|v| v < 0.0));
        if slowed {
            enemy.add_mod(Mod::flag("Condition:Slowed"));
        }
    }
    for (k, cur) in [("Multiplier:ChillEffect", "CurrentChill"), ("Multiplier:ShockEffect", "CurrentShock")] {
        let have = enemy.sum(ModKind::Base, &eq, &[k]);
        if have < output.num(cur) {
            enemy.add_mod(Mod::num(k, ModKind::Base, output.num(cur) - have));
        }
    }
}

/// Skill options of an evaluation.
pub(crate) fn skill_options(opts: &Phase2Options, weapon_set: u8, config: &ConfigContext) -> SkillOptions {
    let enemy_distance = config.input.get("enemyDistance").or_else(|| config.placeholder.get("enemyDistance")).and_then(crate::config::as_num);
    SkillOptions { weapon_set: Some(weapon_set), main_socket_group: opts.main_socket_group, main_active_skill: opts.main_active_skill, enemy_distance, ..Default::default() }
}

/// Effective tree and CAP-04 tree input of one weapon set. With `edit`, the built tree is
/// replaced by its what-if copy ([`TreeEdit::apply`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_tree(pack: &Pack, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, config: &ConfigContext, weapon_set: u8, edit: Option<&TreeEdit>) -> (EffectiveTree, TreeInput) {
    let items = TreeItems::from_doc(pack, &tree.ctx.graph, parser, doc);
    let tree_opts = TreeOptions { weapon_set, ignore_jewel_limits: config.flag("ignoreJewelLimits") };
    let mut effective = EffectiveTree::build(&tree.ctx, parser, pob2_tree::Allocation::from_doc(doc), &items, tree_opts);
    if let Some(e) = edit {
        effective = e.apply(parser, &effective);
    }
    let tinput = tree_input(&effective, Arc::clone(&tree.catalog));
    (effective, tinput)
}

/// Effective tree, CAP-04 tree input and CAP-05 equipment of one weapon set.
/// With `edit`, the built tree is replaced by its what-if copy ([`TreeEdit::apply`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_inputs(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, doc: &BuildDoc, config: &ConfigContext, weapon_set: u8, edit: Option<&TreeEdit>) -> (EffectiveTree, TreeInput, EquipmentState) {
    let (effective, tinput) = set_tree(pack, parser, tree, doc, config, weapon_set, edit);
    let equipment = equipment_state(game, parser, doc, &tinput, config, &EquipmentOptions { weapon_set, ..Default::default() });
    (effective, tinput, equipment)
}

/// The weapon set an evaluation runs in: the forced one, else the main socket group's
/// (`env.weaponSet = override.weaponSet or GetSocketGroupWeaponSet(mainSocketGroup)`).
pub(crate) fn eval_weapon_set(doc: &BuildDoc, opts: &Phase2Options) -> u8 {
    opts.build.weapon_set.unwrap_or_else(|| main_group_weapon_set(doc, opts.main_socket_group)).clamp(1, 2)
}

/// One-call end-to-end Phase 2 evaluation of a BuildDoc: config, effective tree, equipment,
/// skills, player pipeline and the main skill's offence / ailments.
///
/// The env evaluates in the main socket group's weapon set unless the options force one
/// (`env.weaponSet = override.weaponSet or GetSocketGroupWeaponSet(mainSocketGroup)`). When an
/// enabled group is bound to the other set, PoB builds that set's env (`initEnv` with the other
/// weapon set and that group as main skill) and swaps every other-set group's skills into this
/// env's skill list: their buffs, debuffs and curses are computed over the other set's player
/// and applied here, while their reservation counts only with `reservesInAllWeaponSets`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_build_phase2(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options) -> Phase2Evaluation {
    run_phase2(pack, game, parser, tree, cat, doc, opts, None, None)
}

/// Read-only hooks into the final state of one Phase 2 evaluation (CAP-08 §6.7). Breakdown mode
/// ([`crate::breakdown`]) tabulates its queries here; [`evaluate_build_phase2`] passes no probe,
/// so the normal path neither allocates breakdown rows nor resolves source labels.
pub(crate) trait Phase2Probe {
    /// After the main skill's offence: the final player / enemy env and the resolved skill set.
    fn player(&mut self, env: &Env<'_>, set: &SkillSet<'_>, config: &ConfigContext);
    /// After the minion's offence (only when the main skill has a minion): the env with
    /// `env.minion` set and the minion's skills (layered over the pre-offence minion ModDB).
    fn minion(&mut self, env: &mut Env<'_>, skills: &[ActiveSkill<'_>]);
}

/// [`evaluate_build_phase2`] with an optional [`Phase2Probe`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_phase2(pack: &Pack, game: &GameData, parser: &ModParser, tree: &TreeData, cat: &SkillCatalog, doc: &BuildDoc, opts: &Phase2Options, probe: Option<&mut dyn Phase2Probe>, edit: Option<&TreeEdit>) -> Phase2Evaluation {
    let config = ConfigContext::resolve(&game.config, parser, doc.active_config_set(), &opts.build.overrides, doc.character.level);
    let weapon_set = eval_weapon_set(doc, opts);
    let (effective, tinput, equipment) = set_inputs(pack, game, parser, tree, doc, &config, weapon_set, edit);
    let other_set: OnceCell<(EffectiveTree, TreeInput, EquipmentState)> = OnceCell::new();
    let other = || {
        let (_, t, e) = other_set.get_or_init(|| set_inputs(pack, game, parser, tree, doc, &config, 3 - weapon_set, edit));
        (t, e)
    };
    let pass1 = run_pass1(pack, game, cat, doc, opts, &config, weapon_set, &tinput, &equipment, &other);
    run_pass2_with_pass1(game, cat, doc, opts, Cow::Owned(config), weapon_set, &effective.diagnostics, &tinput, &equipment, Cow::Owned(pass1), probe, Pass2Skills::All)
}
