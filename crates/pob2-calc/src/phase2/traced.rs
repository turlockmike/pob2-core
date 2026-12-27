//! One `perform` run with the reads of every stage kept apart, and the dataflow over them.
//!
//! A sweep may skip a stage only when nothing it still computes depends on that stage.
//! [`TracedPerform::run`] runs the stages one by one and records what each of them read and
//! wrote. Working backwards from the reads of a result, [`TracedPerform::close`] then adds the
//! reads of every stage whose writes the result could have seen, until nothing changes. The
//! stages that were never added ([`Stages`]) are the ones an [`OffDefPlan`] skips; the closed
//! trace tells which overlays can change the result at all.
//!
//! Both sweep analyses build on this: [`super::run_pass2_offdef_traced`] for the main
//! skill, [`super::analyze_fulldps_group`] for Full DPS.

use super::*;

/// A stage of `perform` that a sweep can leave out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// Life, defence conversions, Armour / Evasion / Energy Shield and their recovery.
    DefenceCore,
    Resistances,
    BlockChance,
    EvadeDeflect,
    RecoveryExtra,
    MovementSpeed,
    AlliesTaken,
    Poe2Outputs,
    BuffRadii,
    Requirements,
    Mana,
    Spirit,
    Str,
    Dex,
    Int,
    /// Everything derived from the attributes together: lowest, total, comparisons, and the
    /// Devotion and Tribute totals written with them.
    AttributeMeta,
}

impl Stage {
    const COUNT: usize = 16;
    pub(super) const ALL: [Self; Self::COUNT] = [
        Self::DefenceCore,
        Self::Resistances,
        Self::BlockChance,
        Self::EvadeDeflect,
        Self::RecoveryExtra,
        Self::MovementSpeed,
        Self::AlliesTaken,
        Self::Poe2Outputs,
        Self::BuffRadii,
        Self::Requirements,
        Self::Mana,
        Self::Spirit,
        Self::Str,
        Self::Dex,
        Self::Int,
        Self::AttributeMeta,
    ];
    /// The stages that run ahead of `perform_after_requirements`.
    pub(super) const BEFORE_REQUIREMENTS: [Self; 6] = [Self::BuffRadii, Self::Requirements, Self::Str, Self::Dex, Self::Int, Self::AttributeMeta];
    /// The stages of the player's own defences.
    const DEFENCE: [Self; 9] = [
        Self::DefenceCore,
        Self::Resistances,
        Self::BlockChance,
        Self::EvadeDeflect,
        Self::RecoveryExtra,
        Self::MovementSpeed,
        Self::AlliesTaken,
        Self::Mana,
        Self::Spirit,
    ];
}

/// A set of [`Stage`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Stages([bool; Stage::COUNT]);

impl Stages {
    pub(super) fn has(&self, b: Stage) -> bool {
        self.0[b as usize]
    }

    pub(super) fn insert(&mut self, b: Stage) {
        self.0[b as usize] = true;
    }

    /// The stages of `self` plus those of `among` that `other` has.
    pub(super) fn with(mut self, other: &Self, among: &[Stage]) -> Self {
        for &b in among {
            if other.has(b) {
                self.insert(b);
            }
        }
        self
    }

    /// No stage of the player's defences is in the set.
    pub(super) fn no_defence(&self) -> bool {
        !Stage::DEFENCE.iter().any(|&b| self.has(b))
    }
}

/// Reads the ModDB traces cannot see: the offence stage takes these straight from the output table.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct UntracedReads {
    pub resistances: bool,
    pub mana: bool,
}

impl UntracedReads {
    /// What the offence of `main` reads from `env.output`.
    pub(super) fn of_offence(env: &Env<'_>, cat: &SkillCatalog, main: Option<&ActiveSkill<'_>>) -> Self {
        const FROM_RESISTANCES: [&str; 8] = [
            "CritChanceIncreasedByOvercappedLightningRes",
            "CritChanceIncreasedByUncappedLightningRes",
            "CritChanceIncreasedByLightningRes",
            "EnemyPhysicalResistEqualToYours",
            "EnemyLightningResistEqualToYours",
            "EnemyColdResistEqualToYours",
            "EnemyFireResistEqualToYours",
            "EnemyChaosResistEqualToYours",
        ];
        Self {
            resistances: env.flag(&FROM_RESISTANCES) || main.is_some_and(|s| s.effect.id == "ElementalSiphon"),
            mana: main.is_some_and(|s| cat.skill_types.has(&s.skill_types, "ReservationBecomesCost")),
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.resistances |= other.resistances;
        self.mana |= other.mana;
    }
}

const ATTRIBUTE_META_STATS: [&str; 4] = ["LowestAttribute", "TotalAttr", "Devotion", "Tribute"];
const ATTRIBUTE_META_CONDITIONS: [&str; 12] = [
    "TwoHighestAttributesEqual",
    "DexHigherThanInt",
    "StrHigherThanInt",
    "IntHigherThanDex",
    "StrHigherThanDex",
    "IntHigherThanStr",
    "DexHigherThanStr",
    "StrHighestAttribute",
    "IntHighestAttribute",
    "DexHighestAttribute",
    "IntSingleHighestAttribute",
    "DexSingleHighestAttribute",
];

/// `trace` read something the attribute-meta stage writes.
fn reads_attribute_meta(trace: &ReadTrace) -> bool {
    trace.queried_all
        || ATTRIBUTE_META_STATS.iter().any(|s| trace.actor_stats.contains(*s))
        || ATTRIBUTE_META_CONDITIONS.iter().any(|c| trace.actor_conditions.contains(*c))
}

/// `trace` read a condition that `perform`'s pool stages set.
pub(super) fn reads_pool_conditions(trace: &ReadTrace) -> bool {
    ["LowLife", "FullLife", "LowEnergyShield", "FullEnergyShield", "LowMana", "LowSpirit"].iter().any(|c| trace.actor_conditions.contains(*c))
}

/// Reads of a stage: the player's own, and with the minion's added.
#[derive(Default)]
pub(super) struct StageReads {
    pub player: ReadTrace,
    pub with_minion: ReadTrace,
}

impl StageReads {
    fn add_player(&mut self, t: &ReadTrace) {
        self.player.merge(t);
        self.with_minion.merge(t);
    }
}

/// Facts about the repeated life / mana / spirit passes of the defence stage, used to prove that
/// the passes besides the last one change nothing.
#[derive(Default)]
struct PoolPasses {
    /// Writes of the first pass, per pool (life, mana, spirit).
    first_writes: [PlayerWrites; 3],
    /// Reads of the last pass, per pool.
    last_reads: [ReadTrace; 3],
    prelude_read: ReadTrace,
    resist_to_defence_writes: PlayerWrites,
    primary_defences_writes: PlayerWrites,
}

/// `Only this pool` switches of [`crate::defence::life_mana_spirit_pools`], with the stage that
/// pool belongs to.
const POOLS: [([bool; 3], Stage); 3] = [([true, false, false], Stage::DefenceCore), ([false, true, false], Stage::Mana), ([false, false, true], Stage::Spirit)];

/// Reads, writes and recorded state of one full `perform` run.
#[derive(Default)]
pub(super) struct TracedPerform {
    pub performed: Performed,
    pub minion_base: Option<CachedMinionBase>,
    /// `init_env` and everything ahead of the attributes, without the flasks.
    pub before_attributes: StageReads,
    /// `perform_after_requirements`, Wither included.
    pub after_requirements: StageReads,
    /// Player part of [`Self::after_requirements`] without Wither.
    pub after_requirements_no_wither: ReadTrace,
    pub flasks: ReadTrace,
    flask_delta: EnvDelta,
    pub wither: ReadTrace,
    pub exposure: ReadTrace,
    pub action_speed: ReadTrace,
    pub arcane_surge: ReadTrace,
    pub minion_attributes: ReadTrace,
    pub minion_defence: ReadTrace,
    /// Actor stats written by the defence prelude.
    pub prelude_stats: Vec<String>,
    reads: [ReadTrace; Stage::COUNT],
    writes: [PlayerWrites; Stage::COUNT],
    pool_passes: PoolPasses,
    any_resist_to_defence: bool,
    mana_converts: bool,
    mana_regen_feeds_recovery: bool,
}

impl TracedPerform {
    /// Run every stage of `perform` on a freshly initialised `env` (`init_read`: the reads made
    /// while building it). `minions` also runs the stages of the main skill's minion.
    pub(super) fn run(env: &mut Env<'_>, init_read: ReadTrace, minions: bool) -> Self {
        let mut reads: [ReadTrace; Stage::COUNT] = Default::default();
        let mut writes: [PlayerWrites; Stage::COUNT] = Default::default();
        let mut add = |b: Stage, r: &ReadTrace, w: PlayerWrites| {
            reads[b as usize].merge(r);
            writes[b as usize].extend(w);
        };
        let minion_stage = |env: &mut Env<'_>, stage: &dyn Fn(&mut Env<'_>)| {
            if minions {
                ReadTrace::scope(|| stage(env)).1
            } else {
                ReadTrace::default()
            }
        };

        let mut rec = PerformRecorder::start(env);
        let mut before_attributes = StageReads { player: init_read.clone(), with_minion: init_read };
        before_attributes.add_player(&ReadTrace::scope(|| perform_before_attribs_core1_pre_minion(env)).1);
        before_attributes.with_minion.merge(&minion_stage(env, &crate::minions::perform_init));
        before_attributes.add_player(&ReadTrace::scope(|| perform_before_attribs_core1_post_minion(env)).1);
        before_attributes.add_player(&ReadTrace::scope(|| perform_before_attribs_enemy_player(env)).1);
        before_attributes.with_minion.merge(&minion_stage(env, &crate::minions::perform_enemy_modifiers));
        before_attributes.add_player(&ReadTrace::scope(|| perform_before_attribs_core2(env)).1);
        let snap_flask = EnvDelta::snap(env);
        let ((), flasks) = ReadTrace::scope(|| perform_before_attribs_flasks(env));
        let flask_delta = EnvDelta::finish(env, &snap_flask);
        before_attributes.add_player(&ReadTrace::scope(|| perform_before_attribs_tail(env)).1);

        rec.attributes_start(env);
        let attribute_reads = attribs_bonuses_traced(env);
        for (b, r) in [Stage::Str, Stage::Dex, Stage::Int, Stage::AttributeMeta].into_iter().zip(&attribute_reads) {
            add(b, r, PlayerWrites::default());
        }
        let ((), r, w) = trace_env_block(env, buff_radii);
        add(Stage::BuffRadii, &r, w);
        let minion_attributes = minion_stage(env, &crate::minions::perform_after_attribs);
        let ((), r, w) = trace_env_block(env, requirements);
        add(Stage::Requirements, &r, w);

        rec.after_requirements_start(env);
        let mut after_requirements = StageReads::default();
        let (effects, r) = ReadTrace::scope(|| perform_after_requirements_player1_no_wither(env));
        after_requirements.add_player(&r);
        after_requirements.with_minion.merge(&minion_stage(env, &|e| crate::minions::perform_after_buffs(e, effects.as_ref())));
        after_requirements.add_player(&ReadTrace::scope(|| perform_after_requirements_player2_no_wither(env)).1);
        let after_requirements_no_wither = after_requirements.player.clone();
        rec.wither_start(env);
        let ((), wither) = ReadTrace::scope(|| {
            if let Some(fx) = &effects {
                crate::buffs::apply_effects_wither(env, fx);
            }
            misc_buffs_wither(env);
        });
        rec.wither_done(env);
        after_requirements.add_player(&wither);
        after_requirements.with_minion.merge(&minion_stage(env, &|e| {
            crate::minions::perform_after_misc(e);
            crate::minions::perform_pools(e);
        }));

        // Defence: `perform_defence_tail`, one traced stage at a time.
        let first_writes = POOLS.map(|(pool, b)| {
            let ((), r, w) = trace_env_block(env, |e| crate::defence::life_mana_spirit_pools(e, pool));
            add(b, &r, w.clone());
            w
        });
        let ((), action_speed) = ReadTrace::scope(|| {
            let asm = crate::defence::action_speed_mod(env);
            env.out("ActionSpeedMod", asm);
        });
        let ((), prelude_read, w) = trace_env_block(env, crate::defence::defence_prelude);
        let prelude_stats = w.stats.clone();
        add(Stage::DefenceCore, &prelude_read, w);
        let ((), r, w) = trace_env_block(env, crate::defence::resistances);
        add(Stage::Resistances, &r, w);
        let reserved_pools = |env: &mut Env<'_>, pool: [bool; 3]| {
            trace_env_block(env, |e| {
                crate::defence::life_mana_spirit_pools(e, pool);
                crate::reservation::apply_reservation_pools(e, pool);
            })
        };
        for (pool, b) in POOLS {
            let ((), r, w) = reserved_pools(env, pool);
            add(b, &r, w);
        }
        let ((), r, w) = trace_env_block(env, crate::defence::block);
        add(Stage::BlockChance, &r, w);
        let (any_resist_to_defence, r, resist_to_defence_writes) = trace_env_block(env, crate::defence::apply_resist_to_defence);
        add(Stage::DefenceCore, &r, resist_to_defence_writes.clone());
        let (mana_converts, r) = ReadTrace::scope(|| mana_takes_part_in_conversions(env));
        add(Stage::DefenceCore, &r, PlayerWrites::default());
        let primary_pools = if mana_converts { [true; 3] } else { [true, false, false] };
        let ((), r, primary_defences_writes) = trace_env_block(env, |e| crate::defence::primary_defences_core(e, primary_pools));
        add(Stage::DefenceCore, &r, primary_defences_writes.clone());
        if !mana_converts {
            for (pool, b) in &POOLS[1..] {
                let ((), r, w) = trace_env_block(env, |e| crate::defence::life_mana_spirit_pools(e, *pool));
                add(*b, &r, w);
            }
        }
        let ((), r, w) = trace_env_block(env, crate::defence::evade_and_deflect);
        add(Stage::EvadeDeflect, &r, w);
        let last_reads = POOLS.map(|(pool, b)| {
            let ((), r, mut w) = reserved_pools(env, pool);
            if b == Stage::Mana {
                w.stats.push("LowestOfMaximumLifeAndMaximumMana".into());
            }
            add(b, &r, w);
            r
        });
        let (mana_regen_feeds_recovery, r) = ReadTrace::scope(|| crate::recovery::mana_regen_feeds_life_or_es(env));
        add(Stage::DefenceCore, &r, PlayerWrites::default());
        let ((), arcane_surge) = ReadTrace::scope(|| crate::recovery::arcane_surge(env));
        let ((), r, w) = trace_env_block(env, crate::recovery::recovery_offdef_after_arcane_surge);
        add(Stage::DefenceCore, &r, w);
        let ((), r, w) = trace_env_block(env, |e| crate::recovery::recovery_extra_after_offdef(e, mana_regen_feeds_recovery));
        add(Stage::RecoveryExtra, &r, w);
        let ((), r, w) = trace_env_block(env, crate::defence::movement_speed);
        add(Stage::MovementSpeed, &r, w);
        let ((), r, w) = trace_env_block(env, crate::defence::allies_taken_before_you);
        add(Stage::AlliesTaken, &r, w);

        rec.exposure_start(env);
        let ((), exposure) = ReadTrace::scope(|| {
            if let Some(fx) = &effects {
                crate::buffs::apply_exposure(env, &fx.exposure, fx.frost_bomb_exposure_cap);
            }
            env.skill_effects = effects;
        });
        rec.exposure_done(env);
        let minion_defence = minion_stage(env, &crate::minions::perform_defence_offence_only);
        let minion_base = if minions { cached_minion_base_of(env) } else { None };
        let ((), r, w) = trace_env_block(env, crate::mechanics::poe2_stats::player_outputs);
        add(Stage::Poe2Outputs, &r, w);

        Self {
            performed: rec.finish(env),
            minion_base,
            before_attributes,
            after_requirements,
            after_requirements_no_wither,
            flasks,
            flask_delta,
            wither,
            exposure,
            action_speed,
            arcane_surge,
            minion_attributes,
            minion_defence,
            prelude_stats,
            reads,
            writes,
            pool_passes: PoolPasses { first_writes, last_reads, prelude_read, resist_to_defence_writes, primary_defences_writes },
            any_resist_to_defence,
            mana_converts,
            mana_regen_feeds_recovery,
        }
    }

    pub(super) fn reads_of(&self, b: Stage) -> &ReadTrace {
        &self.reads[b as usize]
    }

    /// `trace` could have seen something stage `b` writes, given that the stages of `on` run.
    fn feeds(&self, b: Stage, on: &Stages, trace: &ReadTrace, untraced: UntracedReads) -> bool {
        let reads_stat = |s: &str| trace.stats.contains_key(s);
        let reads_output = |s: &str| trace.actor_stats.contains(s);
        let meta = on.has(Stage::AttributeMeta);
        self.writes[b as usize].observed_by(trace)
            || match b {
                Stage::Resistances => untraced.resistances || (on.has(Stage::DefenceCore) && self.any_resist_to_defence),
                Stage::Mana => {
                    untraced.mana
                        || on.has(Stage::RecoveryExtra)
                        || reads_stat("Mana")
                        || (on.has(Stage::DefenceCore) && (self.mana_converts || self.mana_regen_feeds_recovery))
                }
                // The attributes also add Life, Accuracy and Mana.
                Stage::Str => meta || reads_stat("Life") || reads_output("Str"),
                Stage::Dex => meta || reads_stat("Accuracy") || reads_output("Dex"),
                Stage::Int => meta || on.has(Stage::Mana) || reads_stat("Mana") || reads_output("Int"),
                Stage::AttributeMeta => reads_attribute_meta(trace),
                _ => false,
            }
    }

    fn close_over(&self, trace: &mut ReadTrace, mut on: Stages, stages: &[Stage], feeds: impl Fn(Stage, &Stages, &ReadTrace) -> bool) -> Stages {
        loop {
            let before = on;
            for &b in stages {
                if !on.has(b) && feeds(b, &on, trace) {
                    on.insert(b);
                    trace.merge(self.reads_of(b));
                }
            }
            if on == before {
                return on;
            }
        }
    }

    /// Add to `trace` the reads of every stage it depends on, directly or through another stage.
    /// Returns those stages.
    pub(super) fn close(&self, trace: &mut ReadTrace, untraced: UntracedReads) -> Stages {
        self.close_over(trace, Stages::default(), &Stage::ALL, |b, on, t| self.feeds(b, on, t, untraced))
    }

    /// [`Self::close`] for a trace that already holds the reads of the defence core and of
    /// Strength (its Life is part of the core).
    pub(super) fn close_with_defence_core(&self, trace: &mut ReadTrace, untraced: UntracedReads) -> Stages {
        let mut on = Stages::default();
        on.insert(Stage::DefenceCore);
        on.insert(Stage::Str);
        self.close_over(trace, on, &Stage::ALL, |b, on, t| self.feeds(b, on, t, untraced))
    }

    /// Close the trace of a stage that ran no later than `perform_after_requirements`: it can
    /// only have seen the stages ahead of that, and `before` (the reads that led up to them).
    pub(super) fn close_before_requirements(&self, trace: &mut ReadTrace, before: &ReadTrace) {
        self.close_over(trace, Stages::default(), &Stage::BEFORE_REQUIREMENTS, |b, on, t| match b {
            Stage::AttributeMeta => reads_attribute_meta(t),
            Stage::Str => on.has(Stage::AttributeMeta) || t.queried_all || t.actor_stats.contains("Str"),
            Stage::Dex => on.has(Stage::AttributeMeta) || t.queried_all || t.actor_stats.contains("Dex"),
            Stage::Int => on.has(Stage::AttributeMeta) || t.queried_all || t.actor_stats.contains("Int"),
            _ => self.writes[b as usize].observed_by(t),
        });
        trace.merge(before);
    }

    /// Lead a closed trace back to `init_env`: through `after` (the closed reads of the stages
    /// after the requirements) when it saw their writes, else past them.
    pub(super) fn close_to_start(&self, trace: &mut ReadTrace, after: &ReadTrace, before: &ReadTrace) {
        if self.performed.after_requirements.observed_by(trace) {
            trace.merge(after);
        } else {
            self.close_before_requirements(trace, before);
        }
    }

    /// Merge the reads of `stages` into `trace`.
    pub(super) fn merge_stages(&self, trace: &mut ReadTrace, stages: &Stages) {
        for b in Stage::ALL {
            if stages.has(b) {
                trace.merge(self.reads_of(b));
            }
        }
    }

    /// Count the flask reads as reads of the stages ahead of the attributes.
    pub(super) fn include_flasks(&mut self) {
        self.before_attributes.add_player(&self.flasks);
    }

    /// `trace` could have seen what the flasks did.
    pub(super) fn flasks_observed_by(&self, trace: &ReadTrace) -> bool {
        self.flask_delta.observed_by(trace)
    }

    /// Add the flask reads when `trace` depends on them.
    pub(super) fn add_flasks_if_read(&self, trace: &mut ReadTrace) {
        if self.flasks_observed_by(trace) {
            trace.merge(&self.flasks);
        }
    }

    /// A stage that runs between Wither and the end of `perform` (of `stages`, plus the action
    /// speed and Arcane Surge) read what Wither wrote.
    pub(super) fn wither_read_by_defence(&self, stages: &Stages) -> bool {
        self.performed.wither_observed_by(&self.action_speed)
            || self.performed.wither_observed_by(&self.arcane_surge)
            || Stage::DEFENCE.iter().chain(&[Stage::Poe2Outputs]).any(|&b| stages.has(b) && self.performed.wither_observed_by(self.reads_of(b)))
    }

    /// The reads that make replaying Wither wrong.
    pub(super) fn wither_read(&self) -> ReadTrace {
        let mut t = self.wither.clone();
        self.close_before_requirements(&mut t, &ReadTrace::default());
        t
    }

    /// The reads that make replaying Exposure wrong.
    pub(super) fn exposure_read(&self) -> ReadTrace {
        let mut t = self.exposure.clone();
        self.close(&mut t, UntracedReads::default());
        t
    }

    /// Every life / mana / spirit pass but the last one is redundant when `needed` runs: nothing
    /// in between reads what the first pass wrote, and the last pass reads nothing written since.
    fn early_pool_passes_are_redundant(&self, needed: &Stages) -> bool {
        let p = &self.pool_passes;
        let read_early = |w: &PlayerWrites| {
            w.observed_by(&self.action_speed) || w.observed_by(&p.prelude_read) || (needed.has(Stage::Resistances) && w.observed_by(self.reads_of(Stage::Resistances)))
        };
        let changed_since = |t: &ReadTrace| {
            p.primary_defences_writes.observed_by(t)
                || p.resist_to_defence_writes.observed_by(t)
                || [Stage::BlockChance, Stage::EvadeDeflect].iter().any(|&b| needed.has(b) && self.writes[b as usize].observed_by(t))
        };
        POOLS.iter().enumerate().all(|(i, (_, b))| {
            let runs = *b == Stage::DefenceCore || needed.has(*b);
            !runs || (!read_early(&p.first_writes[i]) && !changed_since(&p.last_reads[i]))
        })
    }

    /// The plan that runs the defence core and the stages of `needed`.
    pub(super) fn plan(&self, needed: &Stages, action_speed: bool) -> OffDefPlan {
        let skip = |b| !needed.has(b);
        OffDefPlan {
            skip_resistances: skip(Stage::Resistances),
            skip_block: skip(Stage::BlockChance),
            skip_evade_deflect: skip(Stage::EvadeDeflect),
            skip_recovery_extra: skip(Stage::RecoveryExtra),
            skip_movement_speed: skip(Stage::MovementSpeed),
            skip_allies_taken: skip(Stage::AlliesTaken),
            skip_poe2_outputs: skip(Stage::Poe2Outputs),
            skip_buff_radii: skip(Stage::BuffRadii),
            skip_requirements: skip(Stage::Requirements),
            skip_mana_pool: skip(Stage::Mana),
            skip_spirit_pool: skip(Stage::Spirit),
            skip_str_attrib: false,
            skip_dex_attrib: skip(Stage::Dex),
            skip_int_attrib: skip(Stage::Int),
            skip_attr_meta: skip(Stage::AttributeMeta),
            skip_offence_display: true,
            skip_redundant_life_passes: self.early_pool_passes_are_redundant(needed),
            skip_action_speed: !action_speed,
            skip_prelude_slot_outputs: true,
            skip_extra_def_outputs: true,
            skip_defence_core: false,
            skip_arcane_surge: false,
        }
    }
}

/// Mana takes part in a defence conversion or "gain as", so the pools depend on each other.
fn mana_takes_part_in_conversions(env: &Env<'_>) -> bool {
    use crate::stat_keys::{DEF_CONVERT_TO, DEF_GAIN_AS};
    const MANA: usize = 4;
    let mut active = false;
    for ti in (0..6).filter(|&ti| ti != MANA) {
        // No early exit: the trace must hold the reads of every pool.
        active |= [DEF_CONVERT_TO[MANA][ti], DEF_GAIN_AS[MANA][ti], DEF_CONVERT_TO[ti][MANA], DEF_GAIN_AS[ti][MANA]].iter().any(|k| env.sum(ModKind::Base, &[*k]) > 0.0);
    }
    active
}

/// The offence stage returned nothing but its four zero outputs: the skill deals no damage of its
/// own, so neither action speed nor any debuff was read.
pub(super) fn deals_no_damage(offence: &Output) -> bool {
    offence.get("CombinedDPS") == Some(0.0)
        && offence.get("TotalDPS") == Some(0.0)
        && offence.get("TotalDot") == Some(0.0)
        && offence.get("CullMultiplier") == Some(1.0)
        && offence.iter().count() == 4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads(stats: &[&str], outputs: &[&str]) -> ReadTrace {
        let mut t = ReadTrace::default();
        for s in stats {
            t.stats.insert((*s).to_string(), Default::default());
        }
        t.actor_stats.extend(outputs.iter().map(|s| (*s).to_string()));
        t
    }

    /// A run whose stages read one stat named after themselves and write nothing.
    fn run() -> TracedPerform {
        let mut run = TracedPerform::default();
        for s in Stage::ALL {
            run.reads[s as usize] = reads(&[&format!("{s:?} input")], &[]);
        }
        run
    }

    fn writes(stat: &str) -> PlayerWrites {
        let mut w = PlayerWrites::default();
        w.stats.push(stat.into());
        w
    }

    fn read_by(t: &ReadTrace) -> Vec<Stage> {
        Stage::ALL.into_iter().filter(|s| t.stats.contains_key(&format!("{s:?} input"))).collect()
    }

    #[test]
    fn closing_follows_writes_through_several_stages() {
        let mut run = run();
        // Recovery feeds the trace, evasion feeds recovery; the block stage feeds nobody.
        run.writes[Stage::RecoveryExtra as usize] = writes("LifeRecovery");
        run.reads[Stage::RecoveryExtra as usize].merge(&reads(&[], &["EvadeChance"]));
        run.writes[Stage::EvadeDeflect as usize] = writes("EvadeChance");
        run.writes[Stage::BlockChance as usize] = writes("BlockChance");
        let mut t = reads(&["Damage"], &["LifeRecovery"]);
        let on = run.close(&mut t, UntracedReads::default());
        // Recovery always needs the mana pool, which needs Intelligence.
        assert_eq!(read_by(&t), [Stage::EvadeDeflect, Stage::RecoveryExtra, Stage::Mana, Stage::Int]);
        assert_eq!(Stage::ALL.into_iter().filter(|&s| on.has(s)).collect::<Vec<_>>(), read_by(&t));
    }

    #[test]
    fn every_attribute_total_brings_in_all_three_attributes() {
        for stat in ["LowestAttribute", "TotalAttr", "Devotion", "Tribute"] {
            let mut t = reads(&[], &[stat]);
            run().close(&mut t, UntracedReads::default());
            assert_eq!(read_by(&t), [Stage::Str, Stage::Dex, Stage::Int, Stage::AttributeMeta], "{stat}");
            let mut t = reads(&[], &[stat]);
            run().close_before_requirements(&mut t, &ReadTrace::default());
            assert_eq!(read_by(&t), [Stage::Str, Stage::Dex, Stage::Int, Stage::AttributeMeta], "{stat} ahead of the requirements");
        }
    }

    #[test]
    fn outputs_read_outside_the_trace_force_their_stage() {
        let mut t = ReadTrace::default();
        let on = run().close(&mut t, UntracedReads { resistances: true, mana: true });
        assert!(on.has(Stage::Resistances) && on.has(Stage::Mana) && !on.no_defence());
    }

    #[test]
    fn a_whole_database_read_depends_on_every_stage() {
        let mut t = ReadTrace::default();
        t.queried_all = true;
        let on = run().close(&mut t, UntracedReads::default());
        assert!(Stage::ALL.into_iter().all(|s| on.has(s)));
    }
}
