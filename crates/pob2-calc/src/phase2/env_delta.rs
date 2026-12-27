//! What a stage wrote to an [`Env`], captured once and replayed on overlays that are inert to it.

use super::*;

/// Cached side effects of [`non_damaging_ailments`] on `env.enemy` and `env.output` for reuse
/// when an overlay does not affect `ailments_read`.
#[derive(Debug, Clone, Default)]
pub(crate) struct CachedAilments {
    pub enemy_mods: Vec<Mod>,
    pub enemy_conds: Vec<(String, bool)>,
    pub enemy_mults: Vec<(String, f64)>,
    pub enemy_stats: Vec<(String, f64)>,
    pub output_vals: Vec<(String, f64)>,
}

impl CachedAilments {
    /// Capture the delta written to `enemy` and `output` by running `f`.
    pub(super) fn capture(enemy: &mut ModDB<'static>, output: &mut Output, f: impl FnOnce(&mut ModDB<'static>, &mut Output)) -> Self {
        let (mod_counts, conds_before, mults_before, stats_before, out_before) = ReadTrace::isolated(|| {
            let mod_counts: BTreeMap<String, usize> = enemy.names().map(|n| (n.to_string(), enemy.mods(n).len())).collect();
            let conds_before: BTreeMap<String, bool> = enemy.conditions.iter().map(|(k, &v)| (k.to_string(), v)).collect();
            let mults_before: BTreeMap<String, f64> = enemy.multipliers.iter().map(|(k, &v)| (k.to_string(), v)).collect();
            let stats_before: BTreeMap<String, f64> = enemy.stats.iter().map(|(k, &v)| (k.to_string(), v)).collect();
            let out_before: BTreeMap<String, f64> = output.iter().map(|(k, v)| (k.to_string(), v)).collect();
            (mod_counts, conds_before, mults_before, stats_before, out_before)
        });

        f(enemy, output);

        ReadTrace::isolated(|| {
            let mut enemy_mods = Vec::new();
            for name in enemy.names() {
                let prev = mod_counts.get(name).copied().unwrap_or(0);
                let slice = enemy.mods(name);
                if slice.len() > prev {
                    enemy_mods.extend(slice[prev..].iter().cloned());
                }
            }
            let enemy_conds = enemy
                .conditions
                .iter()
                .filter(|&(k, &v)| conds_before.get(k).copied() != Some(v))
                .map(|(k, &v)| (k.to_string(), v))
                .collect();
            let enemy_mults = enemy
                .multipliers
                .iter()
                .filter(|&(k, &v)| mults_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits()))
                .map(|(k, &v)| (k.to_string(), v))
                .collect();
            let enemy_stats = enemy
                .stats
                .iter()
                .filter(|&(k, &v)| stats_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits()))
                .map(|(k, &v)| (k.to_string(), v))
                .collect();
            let output_vals = output
                .iter()
                .filter(|&(k, v)| out_before.get(k).map(|x| x.to_bits()) != Some(v.to_bits()))
                .map(|(k, v)| (k.to_string(), v))
                .collect();
            Self { enemy_mods, enemy_conds, enemy_mults, enemy_stats, output_vals }
        })
    }

    /// `true` when `non_damaging_ailments` wrote nothing to `enemy` or `output`.
    pub(crate) fn is_empty(&self) -> bool {
        self.enemy_mods.is_empty()
            && self.enemy_conds.is_empty()
            && self.enemy_mults.is_empty()
            && self.enemy_stats.is_empty()
            && self.output_vals.is_empty()
    }

    /// Replay the captured [`non_damaging_ailments`] writes onto `enemy` and `output`.
    pub(crate) fn apply(&self, enemy: &mut ModDB<'static>, output: &mut Output) {
        if !self.enemy_mods.is_empty() {
            enemy.add_list(self.enemy_mods.iter().cloned());
        }
        for (k, v) in &self.enemy_conds {
            enemy.set_condition(k, *v);
        }
        for (k, v) in &self.enemy_mults {
            enemy.set_multiplier(k, *v);
        }
        for (k, v) in &self.enemy_stats {
            enemy.set_stat(k, *v);
        }
        for (k, v) in &self.output_vals {
            output.set_str(k, *v);
        }
    }
}

/// Captured delta written to `env.player`, `env.enemy`, and `env.output` by a deterministic
/// `perform` sub-stage, replayed in O(writes) when the overlay is inert to that stage's trace.
#[derive(Debug, Clone, Default)]
pub(crate) struct EnvDelta {
    pub player_mods: Vec<Mod>,
    pub player_conds: Vec<(String, bool)>,
    pub player_mults: Vec<(String, f64)>,
    pub player_stats: Vec<(String, f64)>,
    pub enemy_mods: Vec<Mod>,
    pub enemy_conds: Vec<(String, bool)>,
    pub enemy_mults: Vec<(String, f64)>,
    pub enemy_stats: Vec<(String, f64)>,
    pub output_vals: Vec<(String, f64)>,
}

/// Snapshot of `ModDB` + `Output` state taken immediately before a stage to compute [`EnvDelta`].
pub(super) struct EnvSnap {
    p_mods: BTreeMap<String, usize>,
    p_conds: BTreeMap<String, bool>,
    p_mults: BTreeMap<String, f64>,
    p_stats: BTreeMap<String, f64>,
    e_mods: BTreeMap<String, usize>,
    e_conds: BTreeMap<String, bool>,
    e_mults: BTreeMap<String, f64>,
    e_stats: BTreeMap<String, f64>,
    out: BTreeMap<String, f64>,
}

impl EnvDelta {
    /// Snapshot `env` before running a sub-stage (tracing temporarily disabled so `names()` never
    /// sets `ReadTrace::queried_all`).
    pub(super) fn snap(env: &mut Env<'_>) -> EnvSnap {
        let pt = env.player.is_traced();
        let et = env.enemy.is_traced();
        env.player.set_traced(false);
        env.enemy.set_traced(false);
        let s = EnvSnap {
            p_mods: env.player.names().map(|n| (n.to_string(), env.player.mods(n).len())).collect(),
            p_conds: env.player.conditions.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            p_mults: env.player.multipliers.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            p_stats: env.player.stats.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            e_mods: env.enemy.names().map(|n| (n.to_string(), env.enemy.mods(n).len())).collect(),
            e_conds: env.enemy.conditions.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            e_mults: env.enemy.multipliers.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            e_stats: env.enemy.stats.iter().map(|(k, &v)| (k.to_string(), v)).collect(),
            out: env.output.iter().map(|(k, v)| (k.to_string(), v)).collect(),
        };
        env.player.set_traced(pt);
        env.enemy.set_traced(et);
        s
    }

    /// Compute the exact delta written to `env` since `before`.
    pub(super) fn finish(env: &mut Env<'_>, before: &EnvSnap) -> Self {
        let pt = env.player.is_traced();
        let et = env.enemy.is_traced();
        env.player.set_traced(false);
        env.enemy.set_traced(false);
        let diff_mods = |db: &ModDB<'_>, prev: &BTreeMap<String, usize>| -> Vec<Mod> {
            let mut out = Vec::new();
            for name in db.names() {
                let p = prev.get(name).copied().unwrap_or(0);
                let slice = db.mods(name);
                if slice.len() > p {
                    out.extend(slice[p..].iter().cloned());
                }
            }
            out
        };
        let d = Self {
            player_mods: diff_mods(&env.player, &before.p_mods),
            player_conds: env.player.conditions.iter().filter(|&(k, &v)| before.p_conds.get(k).copied() != Some(v)).map(|(k, &v)| (k.to_string(), v)).collect(),
            player_mults: env.player.multipliers.iter().filter(|&(k, &v)| before.p_mults.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            player_stats: env.player.stats.iter().filter(|&(k, &v)| before.p_stats.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            enemy_mods: diff_mods(&env.enemy, &before.e_mods),
            enemy_conds: env.enemy.conditions.iter().filter(|&(k, &v)| before.e_conds.get(k).copied() != Some(v)).map(|(k, &v)| (k.to_string(), v)).collect(),
            enemy_mults: env.enemy.multipliers.iter().filter(|&(k, &v)| before.e_mults.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            enemy_stats: env.enemy.stats.iter().filter(|&(k, &v)| before.e_stats.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, &v)| (k.to_string(), v)).collect(),
            output_vals: env.output.iter().filter(|&(k, v)| before.out.get(k).map(|x| x.to_bits()) != Some(v.to_bits())).map(|(k, v)| (k.to_string(), v)).collect(),
        };
        env.player.set_traced(pt);
        env.enemy.set_traced(et);
        d
    }

    /// Player side of [`Self::finish`], excluding any player-bucket index
    /// ranges `(lo, hi)` in `excl_player_ranges` (used to exclude separable `wither`/`exposure`
    /// mods).
    #[allow(clippy::type_complexity)]
    pub(super) fn finish_excluding(env: &mut Env<'_>, before: &EnvSnap, excl_player_ranges: &[(&BTreeMap<String, usize>, &BTreeMap<String, usize>)]) -> Self {
        let pt = env.player.is_traced();
        env.player.set_traced(false);
        let mut player_mods = Vec::new();
        for name in env.player.names() {
            let p = before.p_mods.get(name).copied().unwrap_or(0);
            let slice = env.player.mods(name);
            for (i, m) in slice.iter().enumerate().skip(p) {
                let skip = excl_player_ranges.iter().any(|(lo, hi)| {
                    let a = lo.get(name).copied().unwrap_or(0);
                    let b = hi.get(name).copied().unwrap_or(0);
                    i >= a && i < b
                });
                if !skip {
                    player_mods.push(m.clone());
                }
            }
        }
        env.player.set_traced(pt);
        let all = Self::finish(env, before);
        Self { player_mods, player_conds: all.player_conds, player_mults: all.player_mults, player_stats: all.player_stats, ..Self::default() }
    }

    /// Snapshot current player mod-bucket lengths (untraced).
    pub(super) fn player_mod_counts(env: &mut Env<'_>) -> BTreeMap<String, usize> {
        let pt = env.player.is_traced();
        env.player.set_traced(false);
        let counts = env.player.names().map(|n| (n.to_string(), env.player.mods(n).len())).collect();
        env.player.set_traced(pt);
        counts
    }

    /// Replay only the player-side writes onto `player`.
    pub(crate) fn apply_player(&self, player: &mut ModDB<'static>) {
        if !self.player_mods.is_empty() {
            player.add_list(self.player_mods.iter().cloned());
        }
        for (k, v) in &self.player_conds {
            player.set_condition(k, *v);
        }
        for (k, v) in &self.player_mults {
            player.set_multiplier(k, *v);
        }
        for (k, v) in &self.player_stats {
            player.set_stat(k, *v);
        }
    }

    /// Replay all player, enemy, and output writes onto `env`.
    pub(crate) fn apply_env(&self, env: &mut Env<'_>) {
        self.apply_player(&mut env.player);
        if !self.enemy_mods.is_empty() {
            env.enemy.add_list(self.enemy_mods.iter().cloned());
        }
        for (k, v) in &self.enemy_conds {
            env.enemy.set_condition(k, *v);
        }
        for (k, v) in &self.enemy_mults {
            env.enemy.set_multiplier(k, *v);
        }
        for (k, v) in &self.enemy_stats {
            env.enemy.set_stat(k, *v);
        }
        for (k, v) in &self.output_vals {
            env.output.set_str(k, *v);
        }
    }

    /// `true` when `trace` observed any player or enemy mod, condition, multiplier, or stat
    /// written by this delta.
    pub(crate) fn observed_by(&self, trace: &ReadTrace) -> bool {
        if trace.queried_all {
            return true;
        }
        self.player_mods.iter().chain(&self.enemy_mods).any(|m| trace.mod_can_affect(m))
            || self.player_conds.iter().chain(&self.enemy_conds).any(|(c, _)| trace.actor_conditions.contains(c.as_str()))
            || self.player_mults.iter().chain(&self.enemy_mults).any(|(m, _)| trace.stats.contains_key(&format!("Multiplier:{m}")))
            || self.player_stats.iter().chain(&self.enemy_stats).any(|(s, _)| trace.actor_stats.contains(s.as_str()))
    }
}
