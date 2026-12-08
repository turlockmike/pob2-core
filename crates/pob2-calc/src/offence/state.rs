//! Offence evaluation state (`Pass`, `OffenceResult`, `Off`) and query helpers.

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_mods::{ActorCtx, Mod, ModKind, QueryConfig};

use super::damage::ConversionTable;
use super::{is_elemental, or0, OCfg};
use crate::config::ConfigContext;
use crate::gem::SkillCatalog;
use crate::perform::{Env, Output};
use crate::skills::ActiveSkill;
use crate::stat_keys::{dmg_type_index, with_concat, DMG_RESIST};
use crate::CAP08;

const ENEMY_CONFIG_RESIST: [&str; 5] = [
    "enemyPhysicalResist",
    "enemyLightningResist",
    "enemyColdResist",
    "enemyFireResist",
    "enemyChaosResist",
];
const ENEMY_RESIST_NAMES: [&[&str]; 5] = [
    &["PhysicalResist"],
    &["LightningResist", "ElementalResist"],
    &["ColdResist", "ElementalResist"],
    &["FireResist", "ElementalResist"],
    &["ChaosResist"],
];
const ENEMY_RESIST_EQ_YOURS: [&str; 5] = [
    "EnemyPhysicalResistEqualToYours",
    "EnemyLightningResistEqualToYours",
    "EnemyColdResistEqualToYours",
    "EnemyFireResistEqualToYours",
    "EnemyChaosResistEqualToYours",
];

/// One damage pass (`passList` entry): Main Hand / Off Hand weapon or the skill itself.
#[derive(Debug, Clone)]
pub struct Pass {
    pub label: &'static str,
    /// Output slot: 0 = global (`Skill`), 1 = `MainHand`, 2 = `OffHand`.
    pub idx: usize,
    pub cfg: OCfg,
    /// `source` table: weapon data or skill data.
    pub source: BTreeMap<String, f64>,
}

/// Result of [`offence`].
#[derive(Debug, Clone, Default)]
pub struct OffenceResult {
    /// Main skill outputs (`env.player.output` offence keys).
    pub output: Output,
    pub main_hand: Option<Output>,
    pub off_hand: Option<Output>,
    /// Final skill flags (`skillFlags`).
    pub skill_flags: BTreeSet<String>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Offence state of one evaluation (the locals of `calcs.offence`).
pub struct Off<'r, 'a> {
    pub env: &'r Env<'a>,
    pub config: &'r ConfigContext,
    pub cat: &'r SkillCatalog,
    pub skill: &'r mut ActiveSkill<'a>,
    pub flags: BTreeSet<String>,
    pub data: BTreeMap<String, f64>,
    /// 0 = global output, 1 = MainHand, 2 = OffHand.
    pub o: [Output; 3],
    pub passes: Vec<Pass>,
    pub conv: ConversionTable,
    pub gain: [[f64; 5]; 5],
    pub can_deal: [bool; 5],
    pub is_attack: bool,
    pub quantity: f64,
    pub debuff_duration_mult: f64,
    pub diags: Vec<Diagnostic>,
    /// When `true`, omits display-only outputs (`AilmentThreshold`, `GloryRequired`, `MetaEnergy*`)
    /// that do not feed DPS (`offence_defence` sweeps).
    pub skip_display: bool,
}

impl<'r, 'a> Off<'r, 'a> {
    /// Actors of an actor-side query (skill or actor DB). In a minion env `getActor("player")`
    /// resolves through `actor.parent` (the player ModDB), as in [`Env::q`].
    // @spec CAP-08#4, CAP-07#6.7
    pub fn actors(env: &'r Env<'a>) -> ActorCtx<'r> {
        let player: &'r pob2_mods::ModDB<'static> = env.parent.unwrap_or(&env.player);
        ActorCtx { enemy: Some(&env.enemy), player: Some(player), parent: env.parent.map(|p| p as &pob2_mods::ModDB<'_>), ..Default::default() }
    }

    /// Actors of an enemy-DB query: the enemy's `enemy` and `player` are the player
    /// (`env.enemy.enemy = env.player`), also while a minion's offence runs.
    // @spec CAP-08#4, CAP-07#6.7
    pub fn enemy_actors(env: &'r Env<'a>) -> ActorCtx<'r> {
        let player: &'r pob2_mods::ModDB<'static> = env.parent.unwrap_or(&env.player);
        ActorCtx { enemy: Some(player), player: Some(player), ..Default::default() }
    }

    /// `skillTypes[SkillType.<name>]`.
    // @spec CAP-06#4.3
    pub fn has_type(&self, name: &str) -> bool {
        self.cat.skill_types.has(&self.skill.skill_types, name)
    }

    /// `skillFlags[name]`.
    // @spec CAP-06#4.3
    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }

    /// `skillData[key]`.
    // @spec CAP-06#6.5
    pub fn sd(&self, key: &str) -> Option<f64> {
        self.data.get(key).copied().filter(|v| !v.is_nan())
    }

    /// `skillData[key]` as a Lua truth value (absent / false / 0-flag → false).
    // @spec CAP-06#6.5
    pub fn sd_true(&self, key: &str) -> bool {
        self.data.get(key).is_some_and(|v| *v != 0.0)
    }

    /// Skill cfg (`activeSkill.skillCfg`).
    // @spec CAP-06#4.3
    pub fn skill_cfg(&self) -> OCfg {
        self.skill.cfg.clone()
    }

    /// `skillModList:Sum(kind, cfg, names…)`.
    // @spec CAP-03#5
    pub fn sum(&self, kind: ModKind, cfg: &OCfg, names: &[&str]) -> f64 {
        bind_q!(q = cfg, Self::actors(self.env));
        self.skill.skill_mod_db.sum(kind, &q, names)
    }

    /// `skillModList:More(cfg, names…)`.
    // @spec CAP-03#5
    pub fn more(&self, cfg: &OCfg, names: &[&str]) -> f64 {
        bind_q!(q = cfg, Self::actors(self.env));
        self.skill.skill_mod_db.more(&q, names)
    }

    /// `skillModList:Flag(cfg, names…)`.
    // @spec CAP-03#5
    pub fn flag_q(&self, cfg: &OCfg, names: &[&str]) -> bool {
        bind_q!(q = cfg, Self::actors(self.env));
        self.skill.skill_mod_db.flag(&q, names)
    }

    /// `skillModList:Override(cfg, names…)` as a number.
    // @spec CAP-03#5
    pub fn override_q(&self, cfg: &OCfg, names: &[&str]) -> Option<f64> {
        bind_q!(q = cfg, Self::actors(self.env));
        self.skill.skill_mod_db.override_val(&q, names).and_then(|v| v.as_f64())
    }

    /// `skillModList:Max(cfg, names…)`.
    // @spec CAP-03#5
    pub fn max_q(&self, cfg: &OCfg, names: &[&str]) -> Option<f64> {
        bind_q!(q = cfg, Self::actors(self.env));
        self.skill.skill_mod_db.max_val(&q, names)
    }

    /// `calcLib.mod(skillModList, cfg, names…)`.
    // @spec CAP-03#5
    pub fn calc_mod(&self, cfg: &OCfg, names: &[&str]) -> f64 {
        (1.0 + self.sum(ModKind::Inc, cfg, names) / 100.0) * self.more(cfg, names)
    }

    /// A query with no cfg (`nil`): skill DB with actors only.
    // @spec CAP-03#5
    pub fn sum_nil(&self, kind: ModKind, names: &[&str]) -> f64 {
        let q = QueryConfig { actors: Self::actors(self.env), ..QueryConfig::new() };
        self.skill.skill_mod_db.sum(kind, &q, names)
    }

    /// `skillModList:Flag(nil, names…)`.
    // @spec CAP-03#5
    pub fn flag_nil(&self, names: &[&str]) -> bool {
        let q = QueryConfig { actors: Self::actors(self.env), ..QueryConfig::new() };
        self.skill.skill_mod_db.flag(&q, names)
    }

    /// `skillModList:More("MORE", cfg, names…)`: PoB passes the string `"MORE"` as cfg, so the
    /// query runs with an empty cfg (no flags, keywords or skill facts).
    // @spec CAP-03#5, CAP-08#6.3
    pub fn more_quirk(&self, names: &[&str]) -> f64 {
        let q = QueryConfig { actors: Self::actors(self.env), ..QueryConfig::new() };
        self.skill.skill_mod_db.more(&q, names)
    }

    /// `skillModList:Override(nil, names…)`.
    // @spec CAP-03#5
    pub fn override_nil(&self, names: &[&str]) -> Option<f64> {
        let q = QueryConfig { actors: Self::actors(self.env), ..QueryConfig::new() };
        self.skill.skill_mod_db.override_val(&q, names).and_then(|v| v.as_f64())
    }

    /// `enemyDB:Sum(kind, cfg, names…)` (`cfg = None` → `nil`).
    // @spec CAP-03#5
    pub fn esum(&self, kind: ModKind, cfg: Option<&OCfg>, names: &[&str]) -> f64 {
        match cfg {
            Some(c) => {
                bind_q!(q = c, Self::enemy_actors(self.env));
                self.env.enemy.sum(kind, &q, names)
            }
            None => self.env.enemy.sum(kind, &QueryConfig { actors: Self::enemy_actors(self.env), ..QueryConfig::new() }, names),
        }
    }

    /// `enemyDB:More(cfg, names…)`.
    // @spec CAP-03#5
    pub fn emore(&self, cfg: Option<&OCfg>, names: &[&str]) -> f64 {
        match cfg {
            Some(c) => {
                bind_q!(q = c, Self::enemy_actors(self.env));
                self.env.enemy.more(&q, names)
            }
            None => self.env.enemy.more(&QueryConfig { actors: Self::enemy_actors(self.env), ..QueryConfig::new() }, names),
        }
    }

    /// `enemyDB:Flag(cfg, names…)`.
    // @spec CAP-03#5
    pub fn eflag(&self, cfg: Option<&OCfg>, names: &[&str]) -> bool {
        match cfg {
            Some(c) => {
                bind_q!(q = c, Self::enemy_actors(self.env));
                self.env.enemy.flag(&q, names)
            }
            None => self.env.enemy.flag(&QueryConfig { actors: Self::enemy_actors(self.env), ..QueryConfig::new() }, names),
        }
    }

    /// `enemyDB:Override(cfg, names…)` as a number.
    // @spec CAP-03#5
    pub fn eoverride(&self, cfg: Option<&OCfg>, names: &[&str]) -> Option<f64> {
        match cfg {
            Some(c) => {
                bind_q!(q = c, Self::enemy_actors(self.env));
                self.env.enemy.override_val(&q, names).and_then(|v| v.as_f64())
            }
            None => self.env.enemy.override_val(&QueryConfig { actors: Self::enemy_actors(self.env), ..QueryConfig::new() }, names).and_then(|v| v.as_f64()),
        }
    }

    /// `calcLib.mod(enemyDB, cfg, names…)`.
    // @spec CAP-03#5
    pub fn ecalc_mod(&self, cfg: Option<&OCfg>, names: &[&str]) -> f64 {
        (1.0 + self.esum(ModKind::Inc, cfg, names) / 100.0) * self.emore(cfg, names)
    }

    /// `calcLib.val(enemyDB, name)`.
    // @spec CAP-03#5
    pub fn eval(&self, name: &str) -> f64 {
        let base = self.esum(ModKind::Base, None, &[name]);
        if base != 0.0 {
            base * self.ecalc_mod(None, &[name])
        } else {
            0.0
        }
    }

    /// `env.modDB:Sum(kind, cfg, names…)` on the player.
    // @spec CAP-03#5
    pub fn psum(&self, kind: ModKind, cfg: Option<&OCfg>, names: &[&str]) -> f64 {
        match cfg {
            Some(c) => {
                bind_q!(q = c, Self::actors(self.env));
                self.env.player.sum(kind, &q, names)
            }
            None => self.env.player.sum(kind, &self.env.q(), names),
        }
    }

    /// `modDB:Flag(cfg, names…)` on the player.
    // @spec CAP-03#5
    pub fn pflag(&self, cfg: Option<&OCfg>, names: &[&str]) -> bool {
        match cfg {
            Some(c) => {
                bind_q!(q = c, Self::actors(self.env));
                self.env.player.flag(&q, names)
            }
            None => self.env.player.flag(&self.env.q(), names),
        }
    }

    /// `skillModList:NewMod(...)`.
    // @spec CAP-03#5
    pub fn new_mod(&mut self, m: Mod, source: &str) {
        self.skill.skill_mod_db.add_mod(crate::perform::sourced(m, source));
    }

    /// `env.configInput[var]` as a string.
    // @spec CAP-10#6.1
    pub fn config_str(&self, var: &str) -> Option<String> {
        match self.config.input.get(var) {
            Some(pob2_model::ConfigValue::String(s)) => Some(s.clone()),
            _ => None,
        }
    }

    /// `data.misc[key]` under the active [`RulesVersion`].
    // @spec CAP-08#6.9
    pub fn misc(&self, key: &str) -> f64 {
        self.env.game.misc_for(key, self.env.rules)
    }

    /// `data.gameConstants[key]`.
    // @spec CAP-08#6.4
    pub fn gc(&self, key: &str) -> f64 {
        self.env.game.game_const(key)
    }

    /// Record an unported mechanic.
    // @spec CAP-08#8
    pub fn unsupported(&mut self, what: &str, why: &str) {
        let subject = format!("{} {what}", self.skill.effect.id);
        if !self.diags.iter().any(|d| d.subject == subject) {
            self.diags.push(Diagnostic::warning("calc.unsupported_hook", CAP08, subject, why));
        }
    }

    /// `calcResistForType(damageType, cfg)`: override, else Σ BASE × max(mod, 0), clamped to the
    /// config max resist (75 unless configured higher, cap 90) and the floor.
    // @spec CAP-08#6.3
    pub fn resist_for_type(&self, t: &str, cfg: Option<&OCfg>) -> f64 {
        let enemy_max = self.misc("EnemyMaxResist");
        if let Some(ti) = dmg_type_index(t) {
            let max_resist = if self.eflag(None, &["DoNotChangeMaxResFromConfig"]) {
                enemy_max
            } else {
                let input = self.config.number(ENEMY_CONFIG_RESIST[ti]).unwrap_or(enemy_max);
                f64::min(f64::max(input, enemy_max), self.misc("MaxResistCap"))
            };
            let res_key = DMG_RESIST[ti];
            let n = ENEMY_RESIST_NAMES[ti];
            let resist = match self.eoverride(cfg, &[res_key]) {
                Some(r) => r,
                None => {
                    if self.env.player.flag(&self.env.q(), &[ENEMY_RESIST_EQ_YOURS[ti]]) {
                        self.env.output.num(res_key)
                    } else {
                        self.esum(ModKind::Base, cfg, n) * f64::max(self.ecalc_mod(cfg, n), 0.0)
                    }
                }
            };
            return f64::max(f64::min(resist, max_resist), self.misc("ResistFloor"));
        }
        let max_resist = if self.eflag(None, &["DoNotChangeMaxResFromConfig"]) {
            enemy_max
        } else {
            let input = with_concat(&["enemy", t, "Resist"], |k| self.config.number(k)).unwrap_or(enemy_max);
            f64::min(f64::max(input, enemy_max), self.misc("MaxResistCap"))
        };
        let res_key = format!("{t}Resist");
        let n_arr = [res_key.as_str(), "ElementalResist"];
        let n = if is_elemental(t) { &n_arr[..] } else { &n_arr[..1] };
        let resist = match self.eoverride(cfg, &[res_key.as_str()]) {
            Some(r) => r,
            None => {
                if with_concat(&["Enemy", t, "ResistEqualToYours"], |k| self.env.player.flag(&self.env.q(), &[k])) {
                    self.env.output.num(&res_key)
                } else {
                    self.esum(ModKind::Base, cfg, n) * f64::max(self.ecalc_mod(cfg, n), 0.0)
                }
            }
        };
        f64::max(f64::min(resist, max_resist), self.misc("ResistFloor"))
    }

    /// `combineStat(stat, mode, …)` for dual-hand attacks.
    // @spec CAP-08#6.3
    pub fn combine(&mut self, stat: &str, mode: &str, chance_key: Option<&str>) {
        let both = self.flag("bothWeaponAttack");
        let mh = self.o[1].get(stat);
        let oh = self.o[2].get(stat);
        let v = if mode == "OR" || !both {
            mh.or(oh)
        } else {
            match mode {
                "ADD" => Some(or0(mh) + or0(oh)),
                "AVERAGE" => Some((or0(mh) + or0(oh)) / 2.0),
                "CRIT" => {
                    if self.sd_true("combinesHitsWhenDualWielding") {
                        Some(or0(mh) + or0(oh) - (or0(mh) * or0(oh) / 100.0))
                    } else {
                        Some((or0(mh) + or0(oh)) / 2.0)
                    }
                }
                "HARMONICMEAN" => {
                    if mh == Some(0.0) || oh == Some(0.0) {
                        Some(0.0)
                    } else {
                        Some(2.0 / ((1.0 / or0(mh)) + (1.0 / or0(oh))))
                    }
                }
                "CHANCE" => match (mh, oh) {
                    (Some(m), Some(o)) => {
                        let k = chance_key.unwrap_or("");
                        let mc = self.o[1].num(k) * self.o[1].num("HitChance");
                        let oc = self.o[2].num(k) * self.o[2].num("HitChance");
                        Some(m * (mc / (mc + oc)) + o * (oc / (mc + oc)))
                    }
                    _ => mh.or(oh),
                },
                "CHANCE_AILMENT" => match (mh, oh) {
                    (Some(m), Some(o)) => {
                        let max = f64::max(m, o);
                        let min = f64::min(m, o);
                        let stack = format!("{}Stacks", stat.replace("DPS", ""));
                        let stacks = self.o[0].get(&stack).unwrap_or(1.0);
                        let stacks_max = self.o[0].get(&format!("{stack}Max")).unwrap_or(1.0);
                        let s = f64::min(1.0, stacks / stacks_max);
                        Some(max * s + min * (1.0 - s))
                    }
                    _ => mh.or(oh),
                },
                "DPS" => {
                    let mut v = or0(mh) + or0(oh);
                    if !self.sd_true("combinesHitsWhenDualWielding") {
                        v /= 2.0;
                    }
                    Some(v)
                }
                _ => mh.or(oh),
            }
        };
        match v {
            Some(v) => self.o[0].set_str(stat, v),
            None => self.o[0].remove(stat),
        }
    }
}
