//! CAP-08 player offence for one active skill (docs/specs/CAP-08 §6.3, §6.9): a port of the PoE2
//! `calcs.offence` hit path — base damage (weapon or skill level row plus added damage scaled by
//! `AddedDamage`), the skill-then-global conversion table with whole-percent destinations and
//! gained-as-extra, per-type INC / MORE, crit chance (permyriad rounding) and multiplier,
//! accuracy vs enemy evasion, attack / cast rate with action speed, repeats and the
//! tick-rounded cooldown, enemy resistance / penetration / armour / DamageTaken, culling,
//! dual-wield hand passes and their combination, and the DoT / combined DPS roll-up. Ailments
//! live in [`crate::ailments`].
//!
//! Every number comes from the skill ModDB (CAP-06) layered over the player ModDB, the enemy
//! ModDB and the Data Pack; no skill or build is named. Skill-specific Lua hooks
//! (`preDamageFunc`, …) run only when registered natively in [`crate::hooks`]; an unregistered
//! hook, or one of the rarely used mechanics listed in [`UNMODELLED_FLAGS`], leaves a
//! `calc.unsupported_hook` warning on the result.

use std::collections::{BTreeMap, BTreeSet};

use pob2_data::Diagnostic;
use pob2_mods::round::{floor_to, round, round0};
use pob2_mods::{ActorCtx, GemInfo, KeywordFlags, Mod, ModFlags, ModKind, ModValue, QueryConfig};

use crate::config::ConfigContext;
use crate::gem::SkillCatalog;
use crate::perform::{Env, Output};
use crate::skills::{ActiveSkill, SkillCfg};
use crate::CAP08;

/// Damage types in conversion order (`dmgTypeList`).
pub const DMG_TYPES: [&str; 5] = ["Physical", "Lightning", "Cold", "Fire", "Chaos"];

/// `isElemental[type]`.
// @spec CAP-08#6.3
pub fn is_elemental(t: &str) -> bool {
    matches!(t, "Lightning" | "Cold" | "Fire")
}

/// Skill-mod flags whose CalcOffence branch is PoE1-legacy/party-only and not applicable in PoE2 0.5.5
/// (0 PoE2-active flags remain unmodelled; every active PoE2 flag is natively ported).
pub const UNMODELLED_FLAGS: &[&str] = &[
    "CritChanceIncreasedBySpellSuppressChance",
    "HasTrauma",
    "MainHandCritIsEqualToPartyMember",
];

/// Lua `a or b` on an optional output value.
// @spec CAP-08#5
fn or0(v: Option<f64>) -> f64 {
    v.unwrap_or(0.0)
}

/// `calcs.hitChance(evasion, accuracy)`: `clamp(round(acc × 1.25 / (acc + eva × 0.3) × 100), 5, 100)`,
/// 5 when accuracy < 0.
// @spec CAP-08#6.3, CAP-08#6.9
pub fn hit_chance(evasion: f64, accuracy: f64) -> f64 {
    if accuracy < 0.0 {
        return 5.0;
    }
    let raw = (accuracy * 1.25) / (accuracy + evasion * 0.3) * 100.0;
    round0(raw).clamp(5.0, 100.0).max(5.0)
}

/// `calcs.armourReductionF(armour, raw)` (negative armour mirrored).
// @spec CAP-08#6.3
pub fn armour_reduction_f(armour: f64, raw: f64, ratio: f64) -> f64 {
    if armour == 0.0 && raw == 0.0 {
        0.0
    } else if armour < 0.0 {
        let a = -armour;
        -(a / (a + raw * ratio) * 100.0)
    } else {
        armour / (armour + raw * ratio) * 100.0
    }
}

/// `calcHitResist(resist, minPen, pen, cannotElePenIgnore, ignoreNonNegativeEleRes)`.
// @spec CAP-08#6.3
pub fn calc_hit_resist(resist: f64, min_pen: f64, pen: f64, cannot_pen: bool, ignore_non_negative: bool) -> f64 {
    if !cannot_pen && ignore_non_negative && resist >= 0.0 {
        return 0.0;
    }
    if cannot_pen {
        resist
    } else if resist > min_pen {
        f64::max(resist - pen, min_pen)
    } else {
        resist
    }
}

/// `processDamageConversion`: per destination share (0..1) and the total percent, scaled to
/// 100 % when over.
// @spec CAP-08#6.3
pub fn scale_conversion(raw: [f64; 5]) -> ([f64; 5], f64) {
    let mut conv = [0.0; 5];
    let mut total = 0.0;
    for (i, c) in raw.iter().enumerate() {
        let c = c.max(0.0);
        conv[i] = c / 100.0;
        total += c;
    }
    if total > 100.0 {
        let factor = 100.0 / total;
        for v in conv.iter_mut() {
            *v *= factor;
        }
        total = 100.0;
    }
    (conv, total)
}

/// Conversion table of a skill: `table[from][to]` shares and `mult[from]` unconverted share.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ConversionTable {
    pub conv: [[f64; 5]; 5],
    pub mult: [f64; 5],
}

/// The conversion step of `calcs.offence`: skill conversion first, then global conversion of the
/// unconverted part and of every skill-converted destination, with each final destination
/// stored as a whole percent. `skill[from]` / `global[from]` are raw BASE sums per destination.
// @spec CAP-08#6.3
pub fn conversion_table(skill: &[[f64; 5]; 5], global: &[[f64; 5]; 5]) -> ConversionTable {
    let mut t = ConversionTable::default();
    for (from, row) in skill.iter().enumerate() {
        let (c, total) = scale_conversion(*row);
        t.conv[from] = c;
        t.mult[from] = 1.0 - f64::min(total / 100.0, 1.0);
    }
    let globals: Vec<([f64; 5], f64)> = (0..5).map(|i| scale_conversion(global[i])).collect();
    for from in 0..5 {
        // tempConversions[type] = (is_self, base_or_mult, conv)
        let mut temp: Vec<(usize, f64, [f64; 5])> = Vec::new();
        if t.mult[from] > 0.0 {
            let (gc, gt) = globals[from];
            if gt > 0.0 {
                let u = t.mult[from];
                let mut conv = [0.0; 5];
                for (k, v) in gc.iter().enumerate() {
                    conv[k] = u * v;
                }
                temp.push((from, u * (1.0 - gt / 100.0), conv));
            }
        }
        for (to, &(gc, gt)) in globals.iter().enumerate() {
            let amount = t.conv[from][to];
            if amount > 0.0 && gt > 0.0 {
                let mut conv = [0.0; 5];
                for (k, v) in gc.iter().enumerate() {
                    conv[k] = amount * v;
                }
                temp.push((to, amount * (1.0 - gt / 100.0), conv));
            }
        }
        for (ty, base, conv) in temp {
            if ty == from {
                t.mult[from] = base;
            } else {
                t.conv[from][ty] = base;
            }
            for (k, v) in conv.iter().enumerate() {
                t.conv[from][k] += v;
            }
        }
        let mut total = 0.0;
        for to in 0..5 {
            let c = round0(t.conv[from][to] * 100.0);
            t.conv[from][to] = c / 100.0;
            total += c;
        }
        t.mult[from] = 1.0 - f64::min(total / 100.0, 1.0);
    }
    t
}

/// `calcSkillCooldown`: `(base + added) / CooldownRecovery mod`, tick-rounded unless the skill
/// stores extra uses. Returns `(cooldown, added)`.
// @spec CAP-08#6.3, CAP-06#6.7, CAP-08#6.9
pub fn skill_cooldown(override_cd: Option<f64>, base: Option<f64>, added: f64, recovery_mod: f64, stores_uses: bool, tick_rate: f64) -> f64 {
    let cd_base = base.unwrap_or(0.0) + added;
    let cd = override_cd.unwrap_or(cd_base / f64::max(0.0, recovery_mod));
    if stores_uses {
        cd
    } else {
        libm::ceil(cd * tick_rate) / tick_rate
    }
}

/// `calcAreaMod`-free owned query cfg: a [`SkillCfg`] whose flags / conditions offence edits.
pub type OCfg = SkillCfg;

/// Bind `$q` to the [`QueryConfig`] of a [`SkillCfg`] with the given actors.
macro_rules! bind_q {
    ($q:ident = $cfg:expr, $actors:expr) => {
        let __c: &SkillCfg = $cfg;
        let __tags: Vec<&str> = __c.gem_tags.iter().map(String::as_str).collect();
        let __bf: Vec<&str> = __c.base_flags.iter().map(String::as_str).collect();
        let __gem = __c.gem_name.as_deref().map(|n| GemInfo { name: n, tags: &__tags, corrupted: __c.gem_corrupted, base_flags: Some(&__bf) });
        let mut $q = QueryConfig::new().with_flags(__c.flags).with_keywords(__c.keyword_flags);
        $q.skill_name = Some(&__c.skill_name);
        $q.summon_skill_name = __c.summon_skill_name.as_deref();
        $q.skill_id = Some(&__c.skill_id);
        $q.skill_types = &__c.skill_types;
        $q.skill_gem = __gem.as_ref();
        $q.base_flags = &__bf;
        $q.skill_part = __c.skill_part;
        $q.slot_name = __c.slot_name.as_deref();
        $q.skill_cond = Some(&__c.skill_cond);
        $q.skill_dist = __c.skill_dist;
        $q.gem_game_ids = __c.gem_game_ids.as_deref();
        $q.actors = $actors;
        #[allow(unused_mut)]
        let mut $q = $q;
    };
}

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

    /// `data.misc[key]`.
    // @spec CAP-08#6.9
    pub fn misc(&self, key: &str) -> f64 {
        self.env.game.misc(key)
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
        let max_resist = if self.eflag(None, &["DoNotChangeMaxResFromConfig"]) {
            enemy_max
        } else {
            let input = self.config.number(&format!("enemy{t}Resist")).unwrap_or(enemy_max);
            f64::min(f64::max(input, enemy_max), self.misc("MaxResistCap"))
        };
        let names: Vec<String> = if is_elemental(t) { vec![format!("{t}Resist"), "ElementalResist".into()] } else { vec![format!("{t}Resist")] };
        let n: Vec<&str> = names.iter().map(String::as_str).collect();
        let resist = match self.eoverride(cfg, &[&format!("{t}Resist")]) {
            Some(r) => r,
            None => {
                if self.env.player.flag(&self.env.q(), &[&format!("Enemy{t}ResistEqualToYours")]) {
                    self.env.output.num(&format!("{t}Resist"))
                } else {
                    self.esum(ModKind::Base, cfg, &n) * f64::max(self.ecalc_mod(cfg, &n), 0.0)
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
            Some(v) => self.o[0].set(stat, v),
            None => self.o[0].remove(stat),
        }
    }
}

/// Weapon data table of a slot (`actor.weaponData1|2`) as a `source` map. An actor without
/// items (a minion) reads its own weapon tables ([`crate::perform::ActorWeapons`]).
// @spec CAP-08#6.3, CAP-05#6.2, CAP-07#4.3
fn weapon_source(env: &Env<'_>, slot: &str, class_id: Option<u32>) -> Option<BTreeMap<String, f64>> {
    if let Some(aw) = &env.actor_weapons {
        return if slot == "Weapon 1" { aw.data1.clone() } else { None };
    }
    let item = env.item(slot);
    match item.and_then(|s| s.item.weapon_data.as_ref()) {
        Some(w) => {
            let mut m: BTreeMap<String, f64> = w.damage.clone();
            m.insert("AttackRate".into(), w.attack_rate);
            m.insert("CritChance".into(), w.crit_chance);
            m.insert("AttackSpeedInc".into(), w.attack_speed_inc);
            m.insert("Range".into(), w.range);
            Some(m)
        }
        None if slot == "Weapon 1" => {
            let u = env.game.combat.unarmed.get(&class_id.unwrap_or(0).to_string()).copied().unwrap_or_default();
            let mut m = BTreeMap::new();
            m.insert("AttackRate".into(), u.attack_rate);
            m.insert("CritChance".into(), u.crit_chance);
            m.insert("PhysicalMin".into(), u.physical_min);
            m.insert("PhysicalMax".into(), u.physical_max);
            Some(m)
        }
        None => None,
    }
}

/// `-- set flask scaling` of `calcs.offence`: `LifeFlaskRecovery` (largest Life flask total)
/// and `<Life|Mana>Flask<1|2>MaxCharges` from the item multipliers of the active flasks; a key
/// PoB leaves nil (no such flask) stays absent.
// @spec CAP-05#6.5, CAP-08#6.3
fn flask_scaling(off: &mut Off<'_, '_>) {
    for k in ["LifeFlaskRecovery", "LifeFlask1MaxCharges", "LifeFlask2MaxCharges", "ManaFlask1MaxCharges", "ManaFlask2MaxCharges"] {
        if let Some(v) = off.env.equipment.multipliers.get(k) {
            off.o[0].set(k, *v);
        }
    }
}

/// `SpiritReservedMod` of a reserving skill (`HasReservation`, not `ReservationBecomesCost`):
/// `mod(SpiritReserved, Reserved) × floor(mod(ReservationMultiplier), 4) / max(0,
/// mod(SpiritReservationEfficiency, ReservationEfficiency))`, 0 unless both the multiplier and
/// the reserved mod are positive; `CurseEffectMod = mod(CurseEffect)` of a curse skill.
// @spec CAP-06#6.6, CAP-06#6.8, CAP-08#6.3
fn reserved_and_curse_mods(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if off.has_type("HasReservation") && !off.has_type("ReservationBecomesCost") {
        let mult = off.calc_mod(scfg, &["ReservationMultiplier"]);
        let reserved = off.calc_mod(scfg, &["SpiritReserved", "Reserved"]);
        let mut v = 0.0;
        if mult > 0.0 && reserved > 0.0 {
            let eff = f64::max(0.0, off.calc_mod(scfg, &["SpiritReservationEfficiency", "ReservationEfficiency"]));
            v = reserved * pob2_mods::round::floor_to(mult, 4) / eff;
        }
        off.o[0].set("SpiritReservedMod", v);
    }
    if off.has_type("AppliesCurse") {
        let v = off.calc_mod(scfg, &["CurseEffect"]);
        off.o[0].set("CurseEffectMod", v);
    }
}

/// Port of `calcs.offence(env, env.player, mainSkill)` for one active skill.
// @spec CAP-08#6.3, CAP-08#6.1, CAP-08#6.9, CAP-08#5, CAP-08#8
pub fn offence<'a>(env: &Env<'a>, config: &ConfigContext, cat: &SkillCatalog, skill: &mut ActiveSkill<'a>, class_id: Option<u32>) -> OffenceResult {
    offence_on(env, config, cat, skill, class_id, Output::default())
}

/// `calcs.offence` run on an actor `output` table that already holds `prior` (not cleared
/// first), as `calcFullDPS` does for a minion's Infernal Legion derived actor: the top-level
/// fields PoB2 only computes when absent (`if not output.CritEffect`) keep their prior values.
// @spec CAP-08#6.3, CAP-07#4.4
pub fn offence_on<'a>(env: &Env<'a>, config: &ConfigContext, cat: &SkillCatalog, skill: &mut ActiveSkill<'a>, class_id: Option<u32>, prior: Output) -> OffenceResult {
    let flags = skill.skill_flags.clone();
    let data = skill.skill_data.clone();
    let mut off = Off {
        env,
        config,
        cat,
        skill,
        flags,
        data,
        o: [prior, Output::default(), Output::default()],
        passes: Vec::new(),
        conv: ConversionTable::default(),
        gain: [[0.0; 5]; 5],
        can_deal: [true; 5],
        is_attack: false,
        quantity: 1.0,
        debuff_duration_mult: 1.0,
        diags: Vec::new(),
    };
    if off.sd_true("showAverage") {
        off.flags.insert("showAverage".into());
    } else {
        off.flags.insert("notAverage".into());
    }
    if off.flag("disable") || off.skill.disabled.is_some() {
        off.o[0].set("CombinedDPS", 0.0);
        return finish(off);
    }
    run(&mut off, class_id);
    finish(off)
}

/// Package the offence state.
// @spec CAP-08#5
fn finish(off: Off<'_, '_>) -> OffenceResult {
    let [output, mh, oh] = off.o;
    let has_mh = off.passes.iter().any(|p| p.idx == 1);
    let has_oh = off.passes.iter().any(|p| p.idx == 2);
    OffenceResult { output, main_hand: has_mh.then_some(mh), off_hand: has_oh.then_some(oh), skill_flags: off.flags, diagnostics: off.diags }
}

/// The body of `calcs.offence` after the disabled check.
// @spec CAP-08#6.3, CAP-08#6.9
fn run(off: &mut Off<'_, '_>, class_id: Option<u32>) {
    let env = off.env;
    let scfg = off.skill_cfg();
    let abp = {
        let base = off.sum(ModKind::Base, &scfg, &["ArmourBreakPerHit"]);
        if base != 0.0 {
            base * off.calc_mod(&scfg, &["ArmourBreakPerHit"])
        } else {
            0.0
        }
    };
    off.o[0].set("ArmourBreakPerHit", abp);
    for h in off.skill.hooks.clone() {
        if matches!(crate::hooks::kind(&h), "initialFunc" | "preSkillTypeFunc" | "preDamageFunc" | "preDotFunc") && !off.cat.hook_implemented(&h) {
            off.unsupported(&h, "skill-specific Lua hook is not ported; outputs that depend on it may differ");
        }
    }
    let triggered = off.sd_true("triggered");
    off.skill.cfg.skill_cond.insert("SkillIsTriggered".into(), triggered);
    if triggered {
        off.flags.insert("triggered".into());
    }
    let focused = off.sd_true("chanceToTriggerOnFocus");
    off.skill.cfg.skill_cond.insert("SkillIsFocused".into(), focused);
    if focused {
        off.flags.insert("focused".into());
    }
    let scfg = off.skill_cfg();
    // SkillData updates.
    {
        bind_q!(q = &scfg, Off::actors(env));
        for v in off.skill.skill_mod_db.list(&q, &["SkillData"]) {
            if let ModValue::List(pob2_mods::ListPayload::Custom(t)) = &v {
                let key = t.get("key").and_then(|k| k.as_str()).map(str::to_string);
                let val = match t.get("value") {
                    Some(pob2_mods::lit::Lit::Num(n)) => Some(*n),
                    Some(pob2_mods::lit::Lit::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
                    _ => None,
                };
                if let (Some(k), Some(n)) = (key.clone(), val) {
                    let merge_max = t.get("merge").and_then(|m| m.as_str()) == Some("MAX");
                    let cur = off.data.get(&k).copied();
                    off.data.insert(k, if merge_max { f64::max(n, cur.unwrap_or(0.0)) } else { n });
                } else if let (Some(k), Some(text)) = (key, crate::skills::payload_str(&v, "value")) {
                    off.skill.skill_data_str.insert(k, text);
                }
            }
        }
    }
    for f in UNMODELLED_FLAGS {
        if off.flag_nil(&[f]) {
            off.unsupported(f, "CalcOffence branch for this modifier is not ported");
        }
    }
    apply_offence_conversions(off);
    projectile_speed_to_damage(off);
    off.o[0].set("ActiveTrapLimit", off.sum(ModKind::Base, &scfg, &["ActiveTrapLimit"]));
    off.o[0].set("ActiveMineLimit", off.sum(ModKind::Base, &scfg, &["ActiveMineLimit"]));
    flask_scaling(off);
    reserved_and_curse_mods(off, &scfg);

    repeats(off, &scfg);
    if off.flag("bothWeaponAttack") && off.sd_true("doubleHitsWhenDualWielding") {
        off.new_mod(Mod::num("DPS", ModKind::More, 100.0), "Hits with both weapons");
    }
    crossbow_ammo_stats(off);
    if off.has_type("Grenade") {
        off.unsupported("Grenade", "grenade detonation model is not ported");
    }
    seals(off, &scfg);
    random_gains(off, &scfg);
    off.is_attack = off.flag("attack");

    // Skill duration and cooldown.
    if env.mode_effective {
        let m = off.ecalc_mod(Some(&scfg), &["BuffExpireFaster"]);
        off.debuff_duration_mult = 1.0 / f64::max(off.misc("BuffExpirationSlowCap"), m);
    }
    minion_and_totem_stats(off, &scfg);
    durations(off, &scfg);
    cooldown(off, &scfg);
    costs(off, &scfg);
    projectile_count(off, &scfg);
    crate::mechanics::chains_and_area::chains(off, &scfg);
    crate::mechanics::chains_and_area::area_of_effect(off, &scfg);
    crate::mechanics::poe2_stats::slam_aftershocks(off, &scfg);
    crate::mechanics::skill_pre_damage(off, &scfg);
    run_hooks(off, "preDamageFunc");
    corpse_explosion(off);

    // Damage-type availability.
    for (i, t) in DMG_TYPES.iter().enumerate() {
        off.can_deal[i] = !off.flag_q(&scfg, &[&format!("DealNo{t}"), "DealNoDamage"]);
    }
    // Conversion.
    let mut skill_conv = [[0.0; 5]; 5];
    let mut global_conv = [[0.0; 5]; 5];
    for (f, from) in DMG_TYPES.iter().enumerate() {
        for (t, to) in DMG_TYPES.iter().enumerate() {
            skill_conv[f][t] = off.sum(ModKind::Base, &scfg, &[&format!("SkillDamageConvertTo{to}"), &format!("Skill{from}DamageConvertTo{to}")]);
            let mut names = vec![format!("DamageConvertTo{to}"), format!("{from}DamageConvertTo{to}")];
            if is_elemental(from) {
                names.push(format!("ElementalDamageConvertTo{to}"));
            }
            if *from != "Chaos" {
                names.push(format!("NonChaosDamageConvertTo{to}"));
            }
            let n: Vec<&str> = names.iter().map(String::as_str).collect();
            global_conv[f][t] = off.sum(ModKind::Base, &scfg, &n);
        }
    }
    off.conv = conversion_table(&skill_conv, &global_conv);

    // Passes.
    let is_attack = off.is_attack;
    if is_attack {
        let crit_override = off.override_q(&scfg, &["WeaponBaseCritChance"]);
        for (flag, slot, idx, label, cond) in [("weapon1Attack", "Weapon 1", 1usize, "Main Hand", "MainHandAttack"), ("weapon2Attack", "Weapon 2", 2usize, "Off Hand", "OffHandAttack")] {
            if !off.flag(flag) {
                continue;
            }
            let mut source = weapon_source(env, slot, class_id).unwrap_or_default();
            if off.flag("unarmed") {
                let u = env.game.combat.unarmed.get(&class_id.unwrap_or(0).to_string()).copied().unwrap_or_default();
                source = BTreeMap::from([("AttackRate".into(), u.attack_rate), ("CritChance".into(), u.crit_chance), ("PhysicalMin".into(), u.physical_min), ("PhysicalMax".into(), u.physical_max)]);
            }
            let has_type = match &env.actor_weapons {
                Some(aw) => slot == "Weapon 1" && aw.data1.is_some(),
                None => env.item(slot).and_then(|s| s.item.weapon_data.as_ref()).is_some(),
            };
            if let (Some(c), true) = (crit_override, has_type) {
                source.insert("CritChance".into(), c);
            }
            if let Some(c) = off.sd("CritChance") {
                source.insert("CritChance".into(), c);
            }
            if idx == 2 {
                for t in ["Physical", "Fire", "Cold"] {
                    if let (Some(mn), Some(mx)) = (off.sd(&format!("setOffHand{t}Min")), off.sd(&format!("setOffHand{t}Max"))) {
                        source.insert(format!("{t}Min"), mn);
                        source.insert(format!("{t}Max"), mx);
                    }
                }
                if let Some(at) = off.sd("attackTime") {
                    source.insert("AttackRate".into(), 1000.0 / at);
                }
            }
            let mut cfg = scfg.clone();
            cfg.skill_cond.insert(cond.into(), true);
            let wf = if idx == 1 { off.skill.weapon1_flags } else { off.skill.weapon2_flags };
            cfg.flags = (cfg.flags & ModFlags(!ModFlags::WEAPON_MASK.0 & !ModFlags::WEAPON.0 & !ModFlags::UNARMED.0)) | base_mod_flags(off) | wf;
            off.passes.push(Pass { label, idx, cfg, source });
        }
    } else {
        let source = off.data.clone();
        off.passes.push(Pass { label: "Skill", idx: 0, cfg: scfg.clone(), source });
    }

    hit_and_speed(off);
    damage(off);
    crate::ailments::ailments(off);
    dot_and_combined(off);
}

/// The "cost per second for skills that don't already have one" pass of `calcs.offence`: for
/// every upfront resource with a positive `<Res>Cost` (and no `<Res>PerSecondHasCost` unless
/// Eldritch Battery converts it) on a skill with `Speed > 0` or a cooldown, adds
/// `<Res>Cost × useSpeed` to `<Res>PerSecondCost` (Mana → ES under `EnergyShieldProtectsMana`),
/// where `useSpeed` is the trap/mine, totem, full-unleash, crossbow-reload or plain
/// `(Speed or 1/Cooldown) / Repeats` rate.
// @spec CAP-06#6.7, CAP-08#6.3
pub(crate) fn cost_per_second(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let eb = off.pflag(None, &["EnergyShieldProtectsMana"]);
    for &(res, _, upfront, ..) in COST_ORDER.iter() {
        let o = &off.o[0];
        let cost = o.num(&format!("{res}Cost"));
        let speed = o.num("Speed");
        let cooldown = o.get("Cooldown");
        let has_per_second = o.num(&format!("{res}PerSecondHasCost")) != 0.0;
        if !(upfront && o.num(&format!("{res}HasCost")) != 0.0 && cost > 0.0 && (speed > 0.0 || cooldown.is_some())) {
            continue;
        }
        if has_per_second && !(eb && off.sum(ModKind::Base, scfg, &["ManaCostAsEnergyShieldCost"]) != 0.0) {
            continue;
        }
        let used = if eb && res == "Mana" { "ES" } else { res };
        let repeats = o.get("Repeats").unwrap_or(1.0);
        let cd_pos = cooldown.filter(|c| *c > 0.0);
        let use_speed = if off.flag("trap") || off.flag("mine") {
            let pre = o.get("TrapThrowingSpeed").or(o.get("MineLayingSpeed")).unwrap_or(0.0);
            match o.get("TrapCooldown").or(cooldown) {
                Some(c) if c > 0.0 => 1.0 / c,
                _ => pre,
            }
        } else if off.flag("totem") {
            let tps = o.num("TotemPlacementSpeed");
            (match cd_pos {
                Some(c) => {
                    if tps > 0.0 {
                        tps
                    } else {
                        1.0 / c
                    }
                }
                None => tps,
            }) / repeats
        } else if off.flag_nil(&["HasSeals"]) && off.flag_nil(&["DamageSeal"]) && off.flag_nil(&["UseMaxUnleash"]) {
            off.sd("hitTimeOverride").unwrap_or(0.0) / repeats
        } else if o.get("EffectiveReloadTime").is_some() {
            match o.get("EffectiveBoltCount") {
                None => 0.0,
                Some(_) => 1.0 / (o.num("TotalFiringTime") + o.num("EffectiveReloadTime")),
            }
        } else {
            (match cd_pos {
                Some(c) => {
                    if speed > 0.0 {
                        speed
                    } else {
                        1.0 / c
                    }
                }
                None => speed,
            }) / repeats
        };
        let key = format!("{used}PerSecondCost");
        let v = off.o[0].num(&key) + cost * use_speed;
        off.o[0].set(&format!("{used}PerSecondHasCost"), 1.0);
        off.o[0].set(&key, v);
    }
}

/// `output.ProjectileCount` of a projectile skill: 1 under `NoAdditionalProjectiles`, else
/// `(Σ BASE ProjectileCount + 2 × TwoAdditionalProjectilesChance/100 +
/// SurpassingProjectileChance/100) × MORE ProjectileCount`.
// @spec CAP-08#6.3
fn projectile_count(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if !off.flag("projectile") {
        return;
    }
    let n = if off.flag_q(scfg, &["NoAdditionalProjectiles"]) {
        1.0
    } else {
        let base = off.sum(ModKind::Base, scfg, &["ProjectileCount"]) + 2.0 * off.sum(ModKind::Base, scfg, &["TwoAdditionalProjectilesChance"]) / 100.0 + off.sum(ModKind::Base, scfg, &["SurpassingProjectileChance"]) / 100.0;
        base * off.more(scfg, &["ProjectileCount"])
    };
    off.o[0].set("ProjectileCount", n);
}

/// `runSkillFunc(kind)`: run the skill's natively registered hooks of that kind
/// ([`crate::hooks`]); unported ones were reported at the top of [`run`].
// @spec CAP-06#4.1, CAP-08#6.3
fn run_hooks(off: &mut Off<'_, '_>, kind: &str) {
    for h in off.skill.hooks.clone() {
        if crate::hooks::kind(&h) == kind {
            if let Some(f) = crate::hooks::native(&h) {
                f(off);
            }
        }
    }
}

/// `skillData.channelTimeMultiplier`: `ChannelTime = max(mult / rate, minChannelTime)` with
/// `rate = Speed` (or `1 / channelTimeOverride`), and `ChannelSpeed = Speed`.
// @spec CAP-08#6.3
fn channel_time(off: &mut Off<'_, '_>, p: usize, speed: f64) {
    let Some(mult) = off.sd("channelTimeMultiplier") else { return };
    let min_time = off.sd("minChannelTime").unwrap_or(0.0);
    let rate = match off.sd("channelTimeOverride") {
        Some(o) => 1.0 / o,
        None => speed,
    };
    off.o[p].set("ChannelTime", f64::max(mult / rate, min_time));
    off.o[p].set("ChannelSpeed", speed);
}

/// Crossbow calculations of `calcs.offence` (`calcCrossbowAmmoStats` +
/// `calcCrossbowReloadTime`): `ReplaceMod` the parent ammo skill's bolt-count / reload mods
/// into the bolt skill, inherit the ammo skill's base cost, and set `skillData.boltCount` /
/// `skillData.reloadTime` (weapon 1 `ReloadTime` / `calcLib.mod(ReloadSpeed, Speed)`).
// @spec CAP-08#6.3
fn crossbow_ammo_stats(off: &mut Off<'_, '_>) {
    let Some(ammo) = off.skill.crossbow_ammo.clone() else { return };
    for m in ammo.mods {
        off.skill.skill_mod_db.replace_mod(m);
    }
    if let (Some(cost), Some(row)) = (ammo.cost, off.skill.level_row.as_mut()) {
        row.cost = cost;
    }
    let scfg = off.skill_cfg();
    let bolts = off.sum(ModKind::Base, &scfg, &["CrossbowBoltCount"]);
    off.data.insert("boltCount".into(), if ammo.from_ammo { bolts } else { f64::max(bolts, 1.0) });
    let base_reload = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()).and_then(|w| w.reload_time);
    match base_reload {
        Some(r) => {
            let reload = r / off.calc_mod(&scfg, &["ReloadSpeed", "Speed"]);
            off.data.insert("reloadTime".into(), reload);
        }
        None => {
            off.data.remove("reloadTime");
        }
    }
}

/// Crossbow reload adjustment of one pass's speed (after the server-tick clamp): firing rate,
/// effective bolt count, firing / reload times and the reload-averaged `Speed`; also the
/// `Multiplier:BoltsReloadedPast{Six,Eight}Seconds` the Fresh Clip mods read.
// @spec CAP-08#6.3
fn crossbow_reload_speed(off: &mut Off<'_, '_>, p: usize, speed: f64) -> f64 {
    let reload = match off.sd("reloadTime") {
        Some(r) if r > 0.0 => r,
        _ => return speed,
    };
    let scfg = off.skill_cfg();
    let bolts = off.sd("boltCount").unwrap_or(0.0);
    let not_consume = off.sum(ModKind::Base, &scfg, &["ChanceToNotConsumeAmmo"]);
    let instant = f64::min(off.sum(ModKind::Base, &scfg, &["InstantReloadChance"]), 100.0);
    let effective_bolts = if not_consume > 0.0 {
        if not_consume < 100.0 {
            bolts / (1.0 - not_consume / 100.0)
        } else {
            f64::INFINITY
        }
    } else {
        bolts
    };
    let firing_time = 1.0 / speed * if not_consume >= 100.0 { 0.0 } else { effective_bolts };
    let effective_reload = reload * (1.0 - instant / 100.0);
    let o = &mut off.o[p];
    o.set("FiringRate", speed);
    o.set("BoltCount", bolts);
    o.set("EffectiveBoltCount", effective_bolts);
    o.set("ChanceToNotConsumeAmmo", not_consume);
    o.set("ChanceToReloadInstantly", instant);
    o.set("TotalFiringTime", firing_time);
    o.set("ReloadRate", 1.0 / reload);
    o.set("ReloadTime", reload);
    o.set("EffectiveReloadTime", effective_reload);
    let out = if not_consume >= 100.0 { speed } else { 1.0 / ((firing_time + effective_reload) / effective_bolts) };
    let name = off.skill.effect.name.clone();
    for (stat, secs) in [("Multiplier:BoltsReloadedPastSixSeconds", 6.0), ("Multiplier:BoltsReloadedPastEightSeconds", 8.0)] {
        let mut q = QueryConfig::new();
        q.source = Some("Config");
        q.actors = Off::actors(off.env);
        let configured = off.skill.skill_mod_db.override_val(&q, &[stat]).and_then(|v| v.as_f64());
        let v = configured.unwrap_or(if not_consume > 100.0 { 0.0 } else { bolts * secs / (firing_time + effective_reload) });
        if v > 0.0 {
            let mut m = Mod::num(stat, ModKind::Base, v);
            m.source_label = Some(name.clone());
            off.skill.skill_mod_db.replace_mod(m);
        }
    }
    out
}

/// One entry of the `costs` table of `calcs.offence`.
#[derive(Debug, Clone, Default)]
struct CostVal {
    kind: &'static str,
    upfront: bool,
    percent: bool,
    unaffected: bool,
    base: f64,
    /// `baseCostRaw` (only Mana keeps it).
    raw: Option<f64>,
    total: f64,
    no_mult: f64,
    final_base: f64,
}

/// `costs.order` with `(resource, type, upfront, percent, unaffectedByGenericCostMults)`.
const COST_ORDER: [(&str, &str, bool, bool, bool); 16] = [
    ("Mana", "Mana", true, false, false),
    ("Life", "Life", true, false, false),
    ("ES", "ES", true, false, false),
    ("Ward", "Ward", true, false, false),
    ("Soul", "Soul", true, false, true),
    ("Rage", "Rage", true, false, false),
    ("ManaPercent", "Mana", true, true, false),
    ("LifePercent", "Life", true, true, false),
    ("WardPercent", "Ward", true, true, false),
    ("ManaPerMinute", "Mana", false, false, false),
    ("LifePerMinute", "Life", false, false, false),
    ("WardPerMinute", "Ward", false, false, false),
    ("ManaPercentPerMinute", "Mana", false, true, false),
    ("LifePercentPerMinute", "Life", false, true, false),
    ("ESPerMinute", "ES", false, false, false),
    ("ESPercentPerMinute", "ES", false, true, false),
];

/// The cost section of `calcs.offence`: per-resource base cost (level row / Divisor, support
/// multiplier floored to 4 places), Life / ES / Ward / Rage conversions, then INC / MORE /
/// efficiency with PoB's ceil-or-floor rounding into `<Res>Cost`, `<Res>CostRaw` and
/// `<Res>HasCost`. Each `<Res>Cost` is `actor.output[<Res>Cost]`, so it is also mirrored into
/// the skill's stat layer for the `PerStat` tags that run later in the damage pass (Atalui's
/// Bloodletting: `DamageGainAsPhysical` per 20 `LifeCost`).
// @spec CAP-06#6.7, CAP-08#6.3, CAP-08#6.9, CAP-03#4.2
fn costs(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if off.flag_q(scfg, &["HasNoCost"]) {
        return;
    }
    let mut mult = floor_to(off.more(scfg, &["SupportManaMultiplier"]), 4);
    let add_life = off.sum(ModKind::Base, scfg, &["BaseManaCostAsLifeCost"]) / 100.0;
    let add_es = off.sum(ModKind::Base, scfg, &["ManaCostAsEnergyShieldCost"]) / 100.0;
    let hybrid = f64::min(off.sum(ModKind::Base, scfg, &["HybridManaAndLifeCost_Life"]), 100.0) / 100.0;
    let ward_of_life = off.sum(ModKind::Base, scfg, &["WardCostAsPercentOfLifeCost"]) / 100.0;
    let ward_of_mana = off.sum(ModKind::Base, scfg, &["WardCostAsPercentOfManaCost"]) / 100.0;
    let mut vals: BTreeMap<&str, CostVal> = COST_ORDER
        .iter()
        .map(|&(r, kind, upfront, percent, unaffected)| (r, CostVal { kind, upfront, percent, unaffected, raw: (r == "Mana").then_some(0.0), ..Default::default() }))
        .collect();
    let reservation_cost = off.has_type("ReservationBecomesCost");
    for &(res, ..) in COST_ORDER.iter() {
        let v = vals[res].clone();
        let level_cost = off.override_q(scfg, &[&format!("Base{res}CostOverride")]).or_else(|| off.skill.level_row.as_ref().and_then(|r| r.cost.get(res).copied()));
        let divisor = off.cat.costs.iter().find(|c| c.resource == res).map(|c| c.divisor).unwrap_or(1.0);
        let mut base = round(level_cost.map(|c| c / divisor).unwrap_or(0.0), 2);
        let no_mult = off.sum(ModKind::Base, scfg, &[&format!("{res}CostNoMult")]);
        let mut correction = 0.0;
        let mut total = v.total;
        if v.upfront {
            base += off.sum(ModKind::Base, scfg, &[&format!("{res}CostBase")]);
            total = off.sum(ModKind::Base, scfg, &[&format!("{res}Cost"), "Cost"]);
            if res == "Mana" && reservation_cost && !v.percent {
                let lr = |k: &str| off.sd(k).or_else(|| off.skill.level_row.as_ref().and_then(|r| r.get(k))).unwrap_or(0.0);
                base += lr("manaReservationFlat");
                let pct = lr("manaReservationPercent");
                let pool = off.env.output.num("Mana");
                base += libm::floor(pool * pct / 100.0);
                correction = round0(pool * pct / 100.0 * mult) - libm::floor(pool * pct / 100.0 * mult);
            }
        }
        let e = vals.get_mut(res).expect("cost row");
        e.total = total;
        e.base += base;
        e.no_mult += no_mult;
        let final_raw = e.base * mult + e.no_mult + correction;
        e.final_base = libm::floor(final_raw);
        e.raw = e.raw.map(|_| e.base * mult + e.no_mult + correction);
        let e = e.clone();
        match e.kind {
            "Life" => {
                let mana = res.replacen("Life", "Mana", 1);
                let m = vals[mana.as_str()].clone();
                if off.flag_q(scfg, &["CostLifeInsteadOfMana"]) {
                    let mut life = e.clone();
                    life.base += m.base;
                    life.no_mult += m.no_mult;
                    life.final_base += m.final_base;
                    if life.upfront {
                        let mt = off.sum(ModKind::Base, scfg, &[&format!("{mana}Cost")]);
                        life.total += f64::max(0.0, mt);
                        vals.get_mut(mana.as_str()).expect("mana").total -= mt;
                    }
                    let mm = vals.get_mut(mana.as_str()).expect("mana");
                    mm.base = 0.0;
                    mm.raw = mm.raw.map(|_| 0.0);
                    mm.final_base = 0.0;
                    mm.no_mult = 0.0;
                    vals.insert(res, life);
                } else if add_life > 0.0 || hybrid > 0.0 {
                    let mut life = e.clone();
                    life.base = m.base;
                    life.final_base = round0(final_raw + round0(m.final_base * hybrid) + libm::floor(life.base * mult) * add_life);
                    if life.upfront && hybrid > 0.0 {
                        life.total += round0(f64::max(0.0, off.sum(ModKind::Base, scfg, &[&format!("{mana}Cost")])) * hybrid);
                    }
                    vals.insert(res, life);
                }
            }
            "ES" => {
                let mana = res.replacen("ES", "Mana", 1);
                if add_es > 0.0 {
                    let m = vals[mana.as_str()].clone();
                    let es = vals.get_mut(res).expect("es");
                    es.base = m.base;
                    es.final_base = round0(final_raw + round0(m.final_base * add_es));
                }
            }
            "Ward" if res == "Ward" => {
                let mut extra = 0.0;
                if ward_of_mana != 0.0 {
                    extra += round0(vals["Mana"].final_base * ward_of_mana);
                }
                if ward_of_life != 0.0 {
                    extra += round0(vals["Life"].final_base * ward_of_life);
                }
                if extra > 0.0 {
                    let w = vals.get_mut(res).expect("ward");
                    w.base += extra;
                    w.final_base += extra;
                }
            }
            "Rage" if off.flag_q(scfg, &["CostRageInsteadOfSouls"]) => {
                let soul = vals["Soul"].clone();
                let r = vals.get_mut(res).expect("rage");
                r.base = soul.base;
                r.no_mult += soul.no_mult;
                r.final_base = soul.base;
                mult = 1.0;
                let s = vals.get_mut("Soul").expect("soul");
                s.base = 0.0;
                s.no_mult = 0.0;
                s.final_base = 0.0;
            }
            _ => {}
        }
    }
    let _ = mult;
    for &(res, ..) in COST_ORDER.iter() {
        let v = vals[res].clone();
        let name = if v.upfront { res.to_string() } else { res.replace("Minute", "Second") };
        let has = v.base > 0.0 || v.total > 0.0 || v.no_mult > 0.0 || v.final_base > 0.0;
        off.o[0].set(&format!("{name}HasCost"), if has { 1.0 } else { 0.0 });
        let cost = format!("{name}Cost");
        let raw_name = format!("{cost}Raw");
        let (ke, kt) = (format!("{}CostEfficiency", v.kind), format!("{}Cost", v.kind));
        let eff = off.calc_mod(scfg, &[&ke, "CostEfficiency"]);
        if !v.unaffected {
            let mut c = v.final_base;
            let more_type = off.more(scfg, &[&kt]);
            let more_cost = off.more(scfg, &["Cost"]);
            let inc = off.sum(ModKind::Inc, scfg, &[&kt, "Cost"]);
            let mut raw = v.raw.map(|r| f64::max(0.0, f64::max(0.0, (1.0 + inc / 100.0) * r * more_type * more_cost / eff) + v.total));
            c = if inc < 0.0 { f64::max(0.0, libm::ceil((1.0 + inc / 100.0) * c)) } else { f64::max(0.0, libm::floor((1.0 + inc / 100.0) * c)) };
            c = if more_type < 1.0 { f64::max(0.0, libm::ceil(more_type * c)) } else { f64::max(0.0, libm::floor(more_type * c)) };
            c = if more_cost < 1.0 { f64::max(0.0, libm::ceil(more_cost * c)) } else { f64::max(0.0, libm::floor(more_cost * c)) };
            c = f64::max(0.0, c / eff);
            if v.upfront && !v.percent {
                c = round0(c);
            }
            c = f64::max(0.0, c + v.total);
            if v.kind == "Mana" && hybrid > 0.0 {
                c = f64::max(0.0, libm::floor((1.0 - hybrid) * c));
                raw = raw.map(|r| f64::max(0.0, (1.0 - hybrid) * r));
            }
            off.o[0].set(&cost, c);
            off.skill.skill_mod_db.set_stat(&cost, c);
            if let Some(r) = raw {
                off.o[0].set(&raw_name, r);
            }
        } else {
            let more_type = off.more(scfg, &[&kt]);
            let inc = off.sum(ModKind::Inc, scfg, &[&kt]);
            let mut c = libm::floor(v.base + v.no_mult);
            c = f64::max(0.0, (1.0 + inc / 100.0) * c);
            c = f64::max(0.0, more_type * c);
            c = f64::max(0.0, c / eff);
            if v.upfront && !v.percent {
                c = round0(c);
            }
            c = f64::max(0.0, c + v.total);
            off.o[0].set(&cost, c);
            off.skill.skill_mod_db.set_stat(&cost, c);
            if let Some(r) = v.raw {
                off.o[0].set(&raw_name, f64::max(0.0, f64::max(0.0, (1.0 + inc / 100.0) * (r + v.no_mult) * more_type / eff) + v.total));
            }
        }
    }
}

/// `GemLevel` / `GemQuality` of the main skill (`calcs.perform` after offence): the skill's
/// `GemLevel` plus support / item / corruption levels (only the base when it inherits its
/// level), and `GemQuality` plus support / global quality.
// @spec CAP-06#6.2, CAP-08#5
pub fn gem_level_quality(env: &Env<'_>, skill: &ActiveSkill<'_>) -> (f64, f64) {
    bind_q!(q = &skill.cfg, Off::actors(env));
    let s = |n: &str| skill.skill_mod_db.sum(ModKind::Base, &q, &[n]);
    let base = s("GemLevel");
    let inherits = skill.skill_data.get("inheritsGemLevel").is_some_and(|v| *v != 0.0);
    let level = f64::max(if inherits { base } else { base + s("GemSupportLevel") + s("GemGlobalLevel") + s("GemCorruptionLevel") }, 1.0);
    let quality = s("GemQuality") + s("GemSupportQuality") + s("GemGlobalQuality");
    (level, quality)
}

/// `skillModFlags` without the weapon bits (the cfg flags minus `weapon1Flags`).
// @spec CAP-06#4.3
fn base_mod_flags(off: &Off<'_, '_>) -> ModFlags {
    let f = off.skill.cfg.flags;
    ModFlags(f.0 & !(off.skill.weapon1_flags.0))
}

/// Repeats (`RepeatCount`) and the repeat damage / area multipliers of `calcs.offence`.
// @spec CAP-08#6.3
fn repeats(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let excluded = ["Instant", "Channel", "Triggered", "Retaliation", "NonRepeatable"].iter().any(|t| off.has_type(t));
    let can = !excluded && !off.flag_nil(&["CannotRepeat"]) && (off.has_type("Attack") || off.has_type("Spell"));
    let reps = 1.0 + if can { off.sum(ModKind::Base, scfg, &["RepeatCount"]) } else { 0.0 };
    off.o[0].set("Repeats", reps);
    if reps <= 1.0 {
        return;
    }
    off.o[0].set("RepeatCount", reps);
    let mode = off.config_str("repeatMode");
    if mode.as_deref() == Some("NONE") {
        return;
    }
    let avg = mode.as_deref() == Some("AVERAGE");
    let rows = |off: &Off<'_, '_>, kind: ModKind, name: &str| -> Vec<Mod> {
        bind_q!(q = scfg, Off::actors(off.env));
        off.skill
            .skill_mod_db
            .tabulate(Some(kind), &q, &[name])
            .into_iter()
            .map(|r| {
                let mut m = r.modifier.clone();
                m.value = r.value.clone();
                m
            })
            .collect()
    };
    let re = |m: &Mod, name: &str, kind: ModKind, v: f64| -> Mod {
        let mut n = m.clone();
        n.name = name.to_string();
        n.kind = kind;
        n.value = ModValue::Number(v);
        n
    };
    for m in rows(off, ModKind::Inc, "RepeatAreaOfEffect") {
        let mut v = m.number().unwrap_or(0.0);
        if avg {
            v = v * (reps - 1.0) / reps;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "AreaOfEffect", ModKind::Inc, v));
    }
    for m in rows(off, ModKind::Inc, "RepeatFinalAreaOfEffect") {
        let mut v = m.number().unwrap_or(0.0);
        if avg {
            v /= reps;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "AreaOfEffect", ModKind::Inc, v));
    }
    for m in rows(off, ModKind::Inc, "RepeatPerRepeatAreaOfEffect") {
        let mut v = m.number().unwrap_or(0.0) * (reps - 1.0);
        if avg {
            v /= 2.0;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "AreaOfEffect", ModKind::Inc, v));
    }
    for m in rows(off, ModKind::Base, "RepeatFinalDoubleDamageChance") {
        let mut v = m.number().unwrap_or(0.0);
        if avg {
            v /= reps;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "DoubleDamageChance", ModKind::Base, v));
    }
    let mut final_total = 1.0;
    let mut more_total = 0.0;
    let only_final = off.flag_nil(&["OnlyFinalRepeat"]);
    for m in rows(off, ModKind::More, "RepeatFinalDamage") {
        let mut v = m.number().unwrap_or(0.0);
        final_total *= 1.0 + v / 100.0;
        more_total += v;
        if avg && !only_final {
            v /= reps;
        }
        off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
    }
    for m in rows(off, ModKind::More, "RepeatPerRepeatDamage") {
        let mv = m.number().unwrap_or(0.0);
        let mut v = mv * (reps - 1.0);
        if avg {
            if final_total != 1.0 {
                v = ((100.0 + mv * (reps - 2.0) / 2.0) * (reps - 1.0) + (100.0 + mv * (reps - 1.0)) * final_total) / (reps + more_total / 100.0) - 100.0;
            } else {
                v /= 2.0;
            }
        }
        off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
    }
    let final_more = more_total;
    let mut last: Option<Mod> = None;
    for (n, word) in [(2.0, "One"), (3.0, "Two"), (4.0, "Three")] {
        if n > reps {
            break;
        }
        let rs = rows(off, ModKind::More, &format!("Repeat{word}Damage"));
        if avg {
            for m in rs {
                more_total += m.number().unwrap_or(0.0);
                last = Some(m);
            }
        } else if n == reps {
            for m in rs {
                let v = m.number().unwrap_or(0.0);
                off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
            }
        }
    }
    if avg {
        if let Some(m) = last {
            let v = (more_total / reps + 100.0) / (1.0 + final_more / reps / 100.0) - 100.0;
            off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
        }
    }
    if off.flag_nil(&["FinalRepeatSumsDamage"]) {
        let ms: Vec<Mod> = {
            bind_q!(q = scfg, Off::actors(off.env));
            off.skill.skill_mod_db.tabulate(Some(ModKind::Flag), &q, &["FinalRepeatSumsDamage"]).into_iter().map(|r| r.modifier.clone()).collect()
        };
        for m in ms {
            let v = (100.0 * reps + final_more) / (1.0 + final_more / 100.0) - 100.0;
            off.skill.skill_mod_db.add_mod(re(&m, "Damage", ModKind::More, v));
        }
    }
    if off.flag("trap") || off.flag("mine") {
        off.new_mod(Mod::num("DPS", ModKind::More, (reps - 1.0) * 100.0), "Repeat Count");
    }
}

/// "Handle corpse and enemy explosions" of `calcs.offence`: a skill with `explodeCorpse`
/// (Fiery Death, Detonate Dead, …) gains `<type>BonusMin/Max = monsterLife ×
/// (corpseExplosionLifeMultiplier or selfFireExplosionLifeMultiplier)`, where `monsterLife` is
/// the configured `corpseLife` else `data.monsterLifeTable[env.enemyLevel]`; the damage type is
/// `corpseExplosionDamageType` (default Physical). `skillFlags.monsterExplode` is not set by any
/// 0.5 skill and has no branch here.
// @spec CAP-08#6.3, CAP-06#6.5
fn corpse_explosion(off: &mut Off<'_, '_>) {
    let is_monster_explode = off.flag("monsterExplode");
    if !off.sd_true("explodeCorpse") && !is_monster_explode {
        return;
    }
    let corpse_life = off.sd("corpseLife");
    let level = off.env.enemy_level;
    if corpse_life.is_none() && level <= 0.0 {
        return;
    }
    let monster_life = corpse_life.unwrap_or_else(|| off.env.game.combat.monster_life.get((level as usize).wrapping_sub(1)).copied().unwrap_or(100.0));
    if is_monster_explode {
        for t in DMG_TYPES {
            let pct = off.sd(&format!("{t}EffectiveExplodePercentage")).unwrap_or(0.0);
            let base = pct * monster_life / 100.0;
            off.data.insert(format!("{t}Min"), base);
            off.data.insert(format!("{t}Max"), base);
        }
    }
    let Some(mult) = off.sd("corpseExplosionLifeMultiplier").or_else(|| off.sd("selfFireExplosionLifeMultiplier")) else {
        return;
    };
    let t = off.skill.skill_data_str.get("corpseExplosionDamageType").cloned().unwrap_or_else(|| "Physical".to_string());
    let v = monster_life * mult;
    off.data.insert(format!("{t}BonusMin"), v);
    off.data.insert(format!("{t}BonusMax"), v);
}

/// `calcLib.getConvertedModTags(mod, multiplier)`: copy tags, scaling `limitTotal` limits by `mult`.
// @spec CAP-08#6.3, CAP-03#4.2
fn converted_mod_tags(m: &Mod, mult: f64) -> Vec<pob2_mods::Tag> {
    m.tags
        .iter()
        .map(|t| match (t.flag("limitTotal"), t.num("limit")) {
            (true, Some(l)) => t.clone().with("limit", l * mult),
            _ => t.clone(),
        })
        .collect()
}

/// Ported CalcOffence modifier-conversion branches (`Battlemage`, Gemling `Integrated Efficiency`
/// red/green/blue support bonuses, `MinionDamageAppliesToPlayer`, `MinionAttackSpeedAppliesToPlayer`,
/// `SpellDamageAppliesToAttacks`, `CastSpeedAppliesToProjectileSpeed`,
/// `CritChanceIncreasedByOvercappedLightningRes`, and `FarShot`; CalcOffence.lua:791–1447).
// @spec CAP-08#6.3
fn apply_offence_conversions(off: &mut Off<'_, '_>) {
    let scfg = off.skill_cfg();

    // Battlemage: main-hand weapon base damage added as Spell BASE damage.
    if off.flag_nil(&["Battlemage"]) {
        if let Some(wd) = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()) {
            let mult = off.max_q(&scfg, &["MainHandWeaponDamageAppliesToSpells"]).unwrap_or(100.0) / 100.0;
            for t in DMG_TYPES {
                let mn = libm::floor(wd.get(&format!("{t}Min")).unwrap_or(0.0) * mult);
                let mx = libm::floor(wd.get(&format!("{t}Max")).unwrap_or(0.0) * mult);
                let mut m_min = Mod::num(&format!("{t}Min"), ModKind::Base, mn);
                m_min.flags = ModFlags::SPELL;
                off.new_mod(m_min, "Battlemage");
                let mut m_max = Mod::num(&format!("{t}Max"), ModKind::Base, mx);
                m_max.flags = ModFlags::SPELL;
                off.new_mod(m_max, "Battlemage");
            }
        }
    }

    // Gemling Legionnaire "Integrated Efficiency" (red / green / blue support counts).
    let has_red = off.flag_nil(&["SkillDamageIncreasedPerRedSupport"]);
    let has_green = off.flag_nil(&["SkillSpeedIncreasedPerGreenSupport"]);
    let has_blue = off.flag_nil(&["SkillCritChanceIncreasedPerBlueSupport"]);
    if has_red || has_green || has_blue {
        let (mut red, mut green, mut blue) = (0.0, 0.0, 0.0);
        for s in off.skill.supports.iter().filter(|s| !s.superseded) {
            match off.cat.effect(&s.effect_id).and_then(|e| e.color) {
                Some(1.0) => red += 1.0,
                Some(2.0) => green += 1.0,
                Some(3.0) => blue += 1.0,
                _ => {}
            }
        }
        let lookup_flag_val = |off: &Off<'_, '_>, flag: &str| -> (f64, String) {
            let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Flag), &q, &[flag])
                .first()
                .map(|r| (r.modifier.number().unwrap_or(0.0), r.modifier.source_label.clone().unwrap_or_else(|| flag.to_string())))
                .unwrap_or((0.0, flag.to_string()))
        };
        if has_red {
            let (val, src) = lookup_flag_val(off, "SkillDamageIncreasedPerRedSupport");
            off.new_mod(Mod::num("Damage", ModKind::Inc, red * val), &src);
        }
        if has_green {
            let (val, src) = lookup_flag_val(off, "SkillSpeedIncreasedPerGreenSupport");
            off.new_mod(Mod::num("Speed", ModKind::Inc, green * val), &src);
            off.new_mod(Mod::num("WarcrySpeed", ModKind::Inc, green * val), &src);
            off.new_mod(Mod::num("TotemPlacementSpeed", ModKind::Inc, green * val), &src);
        }
        if has_blue {
            let (val, src) = lookup_flag_val(off, "SkillCritChanceIncreasedPerBlueSupport");
            off.new_mod(Mod::num("CritChance", ModKind::Inc, blue * val), &src);
        }
    }

    // MinionDamageAppliesToPlayer (Spiritual Aid / Lord of Horrors).
    if off.flag_nil(&["MinionDamageAppliesToPlayer"]) || off.flag_q(&scfg, &["MinionDamageAppliesToPlayer"]) {
        let mult = off.max_q(&scfg, &["ImprovedMinionDamageAppliesToPlayer"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            bind_q!(q = &scfg, Off::actors(off.env));
            off.skill
                .skill_mod_db
                .list(&q, &["MinionModifier"])
                .into_iter()
                .filter_map(|v| match v {
                    ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. })
                        if inner.name == "Damage" && inner.kind == ModKind::Inc =>
                    {
                        Some(*inner)
                    }
                    _ => None,
                })
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("Damage", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = m.flags;
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
        }
    }

    // MinionAttackSpeedAppliesToPlayer (Spiritual Command).
    if off.flag_nil(&["MinionAttackSpeedAppliesToPlayer"]) {
        let mult = off.max_q(&scfg, &["ImprovedMinionAttackSpeedAppliesToPlayer"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            bind_q!(q = &scfg, Off::actors(off.env));
            off.skill
                .skill_mod_db
                .list(&q, &["MinionModifier"])
                .into_iter()
                .filter_map(|v| match v {
                    ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. })
                        if inner.name == "Speed"
                            && inner.kind == ModKind::Inc
                            && (inner.flags.0 == 0 || inner.flags.contains(ModFlags::ATTACK)) =>
                    {
                        Some(*inner)
                    }
                    _ => None,
                })
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("Speed", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = ModFlags::ATTACK;
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
        }
    }

    // SpellDamageAppliesToAttacks (Crown of Eyes / Wandslinger).
    if off.flag_nil(&["SpellDamageAppliesToAttacks"]) {
        let mult = off.max_q(&scfg, &["ImprovedSpellDamageAppliesToAttacks"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::SPELL, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Damage"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::SPELL))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("Damage", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = ModFlags((m.flags.0 & !ModFlags::SPELL.0) | ModFlags::ATTACK.0);
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
            if m.source_label.as_deref() == Some("Strength") {
                let mut zero = Mod::num("PhysicalDamage", ModKind::Inc, 0.0);
                zero.flags = ModFlags::MELEE;
                zero.source_label = Some("Strength".into());
                off.skill.skill_mod_db.replace_mod(zero);
            }
        }
    }

    // CastSpeedAppliesToProjectileSpeed.
    if off.flag_nil(&["CastSpeedAppliesToProjectileSpeed"]) {
        let mult = off.max_q(&scfg, &["ImprovedCastSpeedAppliesToProjectileSpeed"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::CAST, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Speed"])
                .into_iter()
                .map(|r| r.modifier.clone())
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("ProjectileSpeed", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = ModFlags(m.flags.0 & !ModFlags::CAST.0);
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
        }
    }

    // CritChanceIncreasedByOvercappedLightningRes.
    if off.flag_nil(&["CritChanceIncreasedByOvercappedLightningRes"]) {
        let overcap = off.env.output.num("LightningResistOverCap");
        let src = {
            let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
            off.env
                .player
                .tabulate(Some(ModKind::Flag), &q, &["CritChanceIncreasedByOvercappedLightningRes"])
                .first()
                .and_then(|r| r.modifier.source_label.clone())
                .unwrap_or_else(|| "CritChanceIncreasedByOvercappedLightningRes".into())
        };
        off.new_mod(Mod::num("CritChance", ModKind::Inc, overcap), &src);
    }

    // FarShot: DistanceRamp {{10, -0.2}, {25, 0}, {70, 0.6}} MORE Damage for Attack | Projectile.
    if off.flag_nil(&["FarShot"]) {
        let pt = |d: f64, f: f64| {
            pob2_mods::Lit::Table(pob2_mods::LitTable { seq: vec![pob2_mods::Lit::Num(d), pob2_mods::Lit::Num(f)], map: Default::default() })
        };
        let ramp = pob2_mods::Lit::Table(pob2_mods::LitTable { seq: vec![pt(10.0, -0.2), pt(25.0, 0.0), pt(70.0, 0.6)], map: Default::default() });
        let mut m = Mod::num("Damage", ModKind::More, 100.0);
        m.flags = ModFlags::ATTACK | ModFlags::PROJECTILE;
        m.tags.push(pob2_mods::Tag::new(pob2_mods::TagKind::DistanceRamp).with("ramp", ramp));
        off.new_mod(m, "Far Shot");
    }

    // PointBlank: DistanceRamp {{10, 1}, {35, 0}, {120, -1}} 30% MORE Damage for Attack | Projectile.
    if off.flag_nil(&["PointBlank"]) {
        let pt = |d: f64, f: f64| {
            pob2_mods::Lit::Table(pob2_mods::LitTable { seq: vec![pob2_mods::Lit::Num(d), pob2_mods::Lit::Num(f)], map: Default::default() })
        };
        let ramp = pob2_mods::Lit::Table(pob2_mods::LitTable { seq: vec![pt(10.0, 1.0), pt(35.0, 0.0), pt(120.0, -1.0)], map: Default::default() });
        let mut m = Mod::num("Damage", ModKind::More, 30.0);
        m.flags = ModFlags::ATTACK | ModFlags::PROJECTILE;
        m.tags.push(pob2_mods::Tag::new(pob2_mods::TagKind::DistanceRamp).with("ramp", ramp));
        off.new_mod(m, "Point Blank");
    }

    // Transfiguration of Body / Mind / Soul (CalcOffence.lua:747-755).
    let transfig = off.env.game.misc.get("Transfiguration").copied().unwrap_or(0.30);
    if off.flag_nil(&["TransfigurationOfBody"]) {
        let v = libm::floor(off.sum_nil(ModKind::Inc, &["Life"]) * transfig);
        let mut m = Mod::num("Damage", ModKind::Inc, v);
        m.flags = ModFlags::ATTACK;
        off.new_mod(m, "Transfiguration of Body");
    }
    if off.flag_nil(&["TransfigurationOfMind"]) {
        let v = libm::floor(off.sum_nil(ModKind::Inc, &["Mana"]) * transfig);
        off.new_mod(Mod::num("Damage", ModKind::Inc, v), "Transfiguration of Mind");
    }
    if off.flag_nil(&["TransfigurationOfSoul"]) {
        let v = libm::floor(off.sum_nil(ModKind::Inc, &["EnergyShield"]) * transfig);
        let mut m = Mod::num("Damage", ModKind::Inc, v);
        m.flags = ModFlags::SPELL;
        off.new_mod(m, "Transfiguration of Soul");
    }

    // Tactician "Watch How I Do It" (`GainMainHandDmgFromParent`, CalcOffence.lua:820-834).
    if let Some(parent) = off.env.parent {
        if off.pflag(None, &["GainMainHandDmgFromParent"]) {
            if let Some(wd) = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()) {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                let mod_source = off
                    .env
                    .player
                    .tabulate(Some(ModKind::Flag), &q, &["GainMainHandDmgFromParent"])
                    .last()
                    .and_then(|r| r.modifier.source_label.clone())
                    .unwrap_or_default();
                let pq = QueryConfig {
                    source: if mod_source.is_empty() { None } else { Some(mod_source.as_str()) },
                    actors: Off::actors(off.env),
                    ..QueryConfig::new()
                };
                let pct = parent.sum(ModKind::Base, &pq, &["Multiplier:MainHandDamageToAllies"]);
                let atk_st = off.cat.skill_types.id("Attack");
                for t in DMG_TYPES {
                    for bound in ["Min", "Max"] {
                        let key = format!("{t}{bound}");
                        if let Some(base_val) = wd.get(&key) {
                            let added = base_val * pct / 100.0;
                            if added != 0.0 {
                                let mut m = Mod::num(&key, ModKind::Base, added);
                                if let Some(st) = atk_st {
                                    m.tags.push(pob2_mods::Tag::new(pob2_mods::TagKind::SkillType).with("skillType", st as f64));
                                }
                                off.new_mod(m, &mod_source);
                            }
                        }
                    }
                }
            }
        }
    }

    // CompanionDamageAppliesToPlayer (Inspiring Ally, CalcOffence.lua:885-895).
    if off.flag_nil(&["CompanionDamageAppliesToPlayer"]) {
        if let Some(comp_st) = off.cat.skill_types.id("CreatesCompanion") {
            let mut temp_cfg = scfg.clone();
            if !temp_cfg.skill_types.contains(&comp_st) {
                temp_cfg.skill_types.push(comp_st);
            }
            let rows: Vec<Mod> = {
                bind_q!(q = &temp_cfg, Off::actors(off.env));
                off.skill
                    .skill_mod_db
                    .tabulate(Some(ModKind::List), &q, &["MinionModifier"])
                    .into_iter()
                    .filter(|r| {
                        r.modifier.tags.iter().any(|t| {
                            t.kind == Some(pob2_mods::TagKind::SkillType)
                                && t.num("skillType").is_some_and(|id| id as u32 == comp_st)
                        })
                    })
                    .filter_map(|r| match r.value {
                        ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. })
                            if inner.name == "Damage" && inner.kind == ModKind::Inc =>
                        {
                            Some(*inner)
                        }
                        _ => None,
                    })
                    .collect()
            };
            for m in rows {
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // ThornsDamageApplyToAttackDamage (CalcOffence.lua:924-929).
    if off.flag_nil(&["ThornsDamageApplyToAttackDamage"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::THORNS, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Damage"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::THORNS))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.flags = ModFlags((m.flags.0 & !ModFlags::THORNS.0) | ModFlags::ATTACK.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }

    // CastSpeedAppliesToAttacks (CalcOffence.lua:931-943).
    if off.flag_nil(&["CastSpeedAppliesToAttacks"]) {
        let mult = off.max_q(&scfg, &["ImprovedCastSpeedAppliesToAttacks"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::CAST, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Speed"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::CAST))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("Speed", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = ModFlags((m.flags.0 & !ModFlags::CAST.0) | ModFlags::ATTACK.0);
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
        }
    }

    // WarcryDamageAppliesToSkill (Fortifying Cry, CalcOffence.lua:960-974).
    if off.flag_nil(&["WarcryDamageAppliesToSkill"]) {
        for kind in [ModKind::Inc, ModKind::More] {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), keyword_flags: KeywordFlags::WARCRY, ..QueryConfig::new() };
                off.skill
                    .skill_mod_db
                    .tabulate(Some(kind), &q, &["Damage"])
                    .into_iter()
                    .filter(|r| r.modifier.keyword_flags.contains(KeywordFlags::WARCRY))
                    .map(|r| r.modifier.clone())
                    .collect()
            };
            for mut m in rows {
                m.keyword_flags = KeywordFlags(m.keyword_flags.0 & !KeywordFlags::WARCRY.0);
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // PinBuildupInsteadOfHeavyStunBuildup (CalcOffence.lua:975-985).
    if off.flag_q(&scfg, &["PinBuildupInsteadOfHeavyStunBuildup"]) {
        for kind in [ModKind::Inc, ModKind::More] {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                off.skill
                    .skill_mod_db
                    .tabulate(Some(kind), &q, &["EnemyHeavyStunBuildup"])
                    .into_iter()
                    .map(|r| r.modifier.clone())
                    .collect()
            };
            for mut m in rows {
                m.name = "EnemyPinBuildup".into();
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // FreezeBuildupInsteadOfStunBuildup (Kaltenhalt, CalcOffence.lua:986-996).
    if off.flag_q(&scfg, &["FreezeBuildupInsteadOfStunBuildup"]) {
        for kind in [ModKind::Inc, ModKind::More] {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                off.skill
                    .skill_mod_db
                    .tabulate(Some(kind), &q, &["EnemyHeavyStunBuildup"])
                    .into_iter()
                    .map(|r| r.modifier.clone())
                    .collect()
            };
            for mut m in rows {
                m.name = "EnemyFreezeBuildup".into();
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // ClawDamageAppliesToUnarmed / ClawAttackSpeedAppliesToUnarmed / ClawCritChanceAppliesToUnarmed (CalcOffence.lua:1004-1030).
    if off.flag_nil(&["ClawDamageAppliesToUnarmed"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig {
                actors: Off::actors(off.env),
                flags: ModFlags::CLAW | ModFlags::HIT,
                keyword_flags: KeywordFlags::HIT,
                ..QueryConfig::new()
            };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Damage"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::CLAW))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.flags = ModFlags((m.flags.0 & !ModFlags::CLAW.0) | ModFlags::UNARMED.0 | ModFlags::MELEE.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }
    if off.flag_nil(&["ClawAttackSpeedAppliesToUnarmed"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig {
                actors: Off::actors(off.env),
                flags: ModFlags::CLAW | ModFlags::ATTACK | ModFlags::HIT,
                ..QueryConfig::new()
            };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Speed"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::CLAW) && r.modifier.flags.contains(ModFlags::ATTACK))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.flags = ModFlags((m.flags.0 & !ModFlags::CLAW.0) | ModFlags::UNARMED.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }
    if off.flag_nil(&["ClawCritChanceAppliesToUnarmed"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig {
                actors: Off::actors(off.env),
                flags: ModFlags::CLAW | ModFlags::HIT,
                ..QueryConfig::new()
            };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["CritChance"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::CLAW))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.flags = ModFlags((m.flags.0 & !ModFlags::CLAW.0) | ModFlags::UNARMED.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }

    // CritChanceIncreasedByUncappedLightningRes / CritChanceIncreasedByLightningRes (CalcOffence.lua:1049-1062).
    if off.flag_nil(&["CritChanceIncreasedByUncappedLightningRes"]) {
        let v = off.env.output.num("LightningResistTotal");
        off.new_mod(Mod::num("CritChance", ModKind::Inc, v), "CritChanceIncreasedByUncappedLightningRes");
    }
    if off.flag_nil(&["CritChanceIncreasedByLightningRes"]) {
        let v = off.env.output.num("LightningResist");
        off.new_mod(Mod::num("CritChance", ModKind::Inc, v), "CritChanceIncreasedByLightningRes");
    }

    // LightRadiusAppliesToAccuracy / AreaOfEffect / Damage (CalcOffence.lua:1077-1097).
    for (flag, target_stat, halve) in [
        ("LightRadiusAppliesToAccuracy", "Accuracy", false),
        ("LightRadiusAppliesToAreaOfEffect", "AreaOfEffect", true),
        ("LightRadiusAppliesToDamage", "Damage", false),
    ] {
        if off.flag_nil(&[flag]) {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                off.skill
                    .skill_mod_db
                    .tabulate(Some(ModKind::Inc), &q, &["LightRadius"])
                    .into_iter()
                    .map(|r| r.modifier.clone())
                    .collect()
            };
            for mut m in rows {
                m.name = target_stat.into();
                if halve {
                    m.value = ModValue::from_lit(&pob2_mods::Lit::Num(libm::floor(m.number().unwrap_or(0.0) / 2.0)));
                }
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // CastSpeedAppliesToTrapThrowingSpeed (CalcOffence.lua:1098-1106).
    if off.flag_nil(&["CastSpeedAppliesToTrapThrowingSpeed"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::CAST, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Speed"])
                .into_iter()
                .filter(|r| r.modifier.flags.0 == 0 || r.modifier.flags.contains(ModFlags::CAST))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.name = "TrapThrowingSpeed".into();
            m.flags = ModFlags(m.flags.0 & !ModFlags::CAST.0 & !ModFlags::ATTACK.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }

    // SupportedByMomentum (CalcOffence.lua:1399-1411).
    if off.flag_nil(&["SupportedByMomentum"]) {
        let max_stacks = off.sum(ModKind::Base, &scfg, &["MomentumStacksMax"]);
        let extra = off.sum(ModKind::Base, &scfg, &["MomentumStacksExtra"]);
        if max_stacks > 0.0 {
            let cur = off.sum_nil(ModKind::Base, &["Multiplier:MomentumStacks"]);
            if cur == 0.0 {
                let mut m = Mod::num("Multiplier:MomentumStacks", ModKind::Base, f64::min((max_stacks + extra) / 2.0, max_stacks));
                m.tags.push(pob2_mods::Tag::condition("Combat"));
                off.new_mod(m, "Config");
            } else if cur > max_stacks {
                let mut m = Mod::num("Multiplier:MomentumStacks", ModKind::Base, max_stacks);
                m.tags.push(pob2_mods::Tag::condition("Combat"));
                m.source_label = Some("Config".into());
                off.skill.skill_mod_db.replace_mod(m);
            }
        }
    }
}

/// `ProjectileSpeedAppliesToBowDamage` / `ProjectileSpeedAppliesToProjectileDamage` (Projectile
/// Acceleration III, bow mastery): every INC `ProjectileSpeed` mod (tabulated with `{ flags = Bow }`
/// / `{ }`) is re-added as INC `Damage` with flags `Bow | Hit` / `Projectile`, keeping its raw
/// value, keyword flags and tags (CalcOffence.lua:953, 997).
// @spec CAP-08#6.3
fn projectile_speed_to_damage(off: &mut Off<'_, '_>) {
    for (flag, tab_flags, new_flags) in [("ProjectileSpeedAppliesToBowDamage", ModFlags::BOW, ModFlags::BOW | ModFlags::HIT), ("ProjectileSpeedAppliesToProjectileDamage", ModFlags(0), ModFlags::PROJECTILE)] {
        if !off.flag_nil(&[flag]) {
            continue;
        }
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: tab_flags, ..QueryConfig::new() };
            off.skill.skill_mod_db.tabulate(Some(ModKind::Inc), &q, &["ProjectileSpeed"]).into_iter().map(|r| r.modifier.clone()).collect()
        };
        for m in rows {
            let mut n = m;
            n.name = "Damage".into();
            n.flags = new_flags;
            off.skill.skill_mod_db.add_mod(n);
        }
    }
}

/// `calcLib.mod(SealRepeatPenalty)` when the skill has damage seals (`HasSeals` + `DamageSeal`,
/// no `NoRepeatBonuses`), else 1: the burst-damage weight of each extra seal hit.
// @spec CAP-08#6.3
fn seal_repeat_penalty(off: &Off<'_, '_>, scfg: &OCfg) -> f64 {
    if off.flag_nil(&["HasSeals"]) && off.flag_nil(&["DamageSeal"]) && !off.flag_nil(&["NoRepeatBonuses"]) {
        off.calc_mod(scfg, &["SealRepeatPenalty"])
    } else {
        1.0
    }
}

/// The name of the gem granting `flag` (`getSkillNameFromFlag`: the first FLAG mod's
/// `Skill:<effect id>` source), else `Support`.
// @spec CAP-08#6.3
fn skill_name_from_flag(off: &Off<'_, '_>, flag: &str) -> String {
    let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
    let rows = off.skill.skill_mod_db.tabulate(Some(ModKind::Flag), &q, &[flag]);
    rows.first()
        .and_then(|r| r.modifier.source_label.as_deref())
        .and_then(|s| off.cat.effect(s.strip_prefix("Skill:").unwrap_or(s)))
        .map_or_else(|| "Support".to_string(), |e| e.name.clone())
}

/// Seals (`HasSeals`, Zarokh's Revolt / Unleash; CalcOffence.lua:1291): `SealCooldown`,
/// `SealMax`, `TimeMaxSeals`; a damage seal sets `AverageBurstHits = SealMax` and adds the
/// seal-repeat DPS MORE (or, with `UseMaxUnleash`, the max-seal crit / DPS and
/// `hitTimeOverride`); an area seal adds INC `AreaOfEffect`.
// @spec CAP-08#6.3
fn seals(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if !off.flag_nil(&["HasSeals"]) || off.flag_nil(&["NoRepeatBonuses"]) {
        return;
    }
    let cast_time = off.skill.effect.cast_time.unwrap_or(0.0);
    let total_cast_speed = 1.0 / cast_time * off.calc_mod(scfg, &["Speed"]);
    let cooldown = cast_time * off.sum(ModKind::Base, scfg, &["SealGainFrequency"]) / off.calc_mod(scfg, &["SealGainFrequency"]) / 100.0;
    let max = off.sum(ModKind::Base, scfg, &["SealCount"]);
    let time_max = cooldown * max;
    off.o[0].set("SealCooldown", cooldown);
    off.o[0].set("SealMax", max);
    off.o[0].set("TimeMaxSeals", time_max);
    let penalty = off.calc_mod(scfg, &["SealRepeatPenalty"]);
    let max_unleash = off.flag_nil(&["UseMaxUnleash"]);
    if off.flag_nil(&["DamageSeal"]) {
        off.o[0].set("AverageBurstHits", max);
    }
    if off.flag_nil(&["DamageSeal"]) && off.sd("hitTimeOverride").is_none() {
        let name = skill_name_from_flag(off, "DamageSeal");
        if max_unleash {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                off.skill.skill_mod_db.tabulate(Some(ModKind::Inc), &q, &["MaxSealCrit"]).into_iter().map(|r| r.modifier.clone()).collect()
            };
            for m in rows {
                let mut n = m;
                n.name = "CritChance".into();
                off.skill.skill_mod_db.add_mod(n);
            }
            off.new_mod(Mod::num("DPS", ModKind::More, max * penalty * 100.0), &name);
            // TODO(Phase 10 / CAP-12 oracle_bug): PoB2 `CalcOffence.lua` compares seconds
            // (`time_max`) with casts per second (`total_cast_speed * 1.1`); the PoE2-correct
            // term is seconds per cast (`1 / (total_cast_speed * 1.1)`). Kept verbatim for
            // oracle parity (no Phase 0..6 fixture sets UseMaxUnleash). Fixing it diverges from
            // PoB2 and must land with an `oracle_bug` entry in docs/divergences.json.
            off.data.insert("hitTimeOverride".into(), f64::max(time_max, total_cast_speed * 1.1));
        } else {
            off.new_mod(Mod::num("DPS", ModKind::More, round(1.0 / cooldown / (total_cast_speed * 1.1) * penalty * 100.0, 2)), &name);
        }
    }
    if off.flag_nil(&["AreaSeal"]) {
        let name = skill_name_from_flag(off, "AreaSeal");
        let area = (penalty - 1.0) * 100.0;
        if max_unleash {
            off.new_mod(Mod::num("AreaOfEffect", ModKind::Inc, max * area), &name);
            // TODO(Phase 10 / CAP-12 oracle_bug): same seconds-vs-casts/s unit mismatch as above.
            off.data.insert("hitTimeOverride".into(), f64::max(time_max, total_cast_speed * 1.1));
        } else {
            off.new_mod(Mod::num("AreaOfEffect", ModKind::Inc, round(1.0 / cooldown / total_cast_speed * area, 2)), &name);
        }
    }
}

/// `DamageGainAsRandom` / `PhysicalDamageGainAsRandom` / `PhysicalDamageConvertToRandom` /
/// `PhysicalDamageGainAsColdOrLightning` re-expressed per element (`physMode`, default AVERAGE).
// @spec CAP-08#6.3
fn random_gains(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if off.sum(ModKind::Base, scfg, &["PhysicalDamageGainAsRandom", "PhysicalDamageConvertToRandom", "PhysicalDamageGainAsColdOrLightning", "DamageGainAsRandom"]) <= 0.0 {
        return;
    }
    off.flags.insert("randomPhys".into());
    let mode = off.config_str("physMode").unwrap_or_else(|| "AVERAGE".into());
    let rows = |off: &Off<'_, '_>, name: &str| -> Vec<(Mod, f64)> {
        bind_q!(q = scfg, Off::actors(off.env));
        off.skill.skill_mod_db.tabulate(Some(ModKind::Base), &q, &[name]).into_iter().map(|r| (r.modifier.clone(), r.value.as_f64().unwrap_or(0.0))).collect()
    };
    let add = |off: &mut Off<'_, '_>, m: &Mod, name: &str, v: f64| {
        let mut n = m.clone();
        n.name = name.to_string();
        n.kind = ModKind::Base;
        n.value = ModValue::Number(v);
        off.skill.skill_mod_db.add_mod(n);
    };
    for (prefix, src, div) in [("DamageGainAs", "DamageGainAsRandom", 3.0), ("PhysicalDamageGainAs", "PhysicalDamageGainAsRandom", 3.0), ("PhysicalDamageConvertTo", "PhysicalDamageConvertToRandom", 3.0)] {
        for (m, v) in rows(off, src) {
            match mode.as_str() {
                "AVERAGE" => {
                    for e in ["Fire", "Cold", "Lightning"] {
                        add(off, &m, &format!("{prefix}{e}"), v / div);
                    }
                }
                "FIRE" => add(off, &m, &format!("{prefix}Fire"), v),
                "COLD" => add(off, &m, &format!("{prefix}Cold"), v),
                "LIGHTNING" => add(off, &m, &format!("{prefix}Lightning"), v),
                _ => {}
            }
        }
    }
    for (m, v) in rows(off, "PhysicalDamageGainAsColdOrLightning") {
        match mode.as_str() {
            "AVERAGE" | "FIRE" => {
                add(off, &m, "PhysicalDamageGainAsCold", v / 2.0);
                add(off, &m, "PhysicalDamageGainAsLightning", v / 2.0);
            }
            "COLD" => add(off, &m, "PhysicalDamageGainAsCold", v),
            "LIGHTNING" => add(off, &m, "PhysicalDamageGainAsLightning", v),
            _ => {}
        }
    }
}

/// `getTotemBaseStats(activeSkill).skillLevel`: the summoning skill's level for `SummonsTotem`
/// / innate `UsedByTotem` skills, else the level of the first (non-superseded) support that adds
/// `UsedByTotem`.
// @spec CAP-07#4.1, CAP-06#6.5
fn totem_base(off: &Off<'_, '_>) -> (Option<u32>, Option<f64>) {
    let eff = off.skill.effect;
    let types = &off.cat.skill_types;
    if off.has_type("SummonsTotem") || (off.has_type("UsedByTotem") && types.has(&eff.skill_types, "UsedByTotem")) {
        return (Some(off.skill.level), eff.skill_totem_id);
    }
    let Some(used_by_totem) = types.id("UsedByTotem") else { return (None, None) };
    for s in off.skill.supports.iter().filter(|s| !s.superseded) {
        if let Some(se) = off.cat.effect(&s.effect_id).filter(|se| se.add_skill_types.contains(&used_by_totem)) {
            return (Some(s.level), se.skill_totem_id);
        }
    }
    (None, None)
}

/// Skill type stats of minion and totem skills (CalcOffence "Calculate skill type stats"):
/// `ActiveMinionLimit` / `SummonedMinionsPerCast` of a minion skill, and the totem placement,
/// limit, `TotemsSummoned`, `TotemLife` / ES / block / armour outputs of a totem skill
/// (`skillData.totemLevel = minionLevelTable[totem base level] or 1`, `skillTotemId` from the
/// effect, its totem base or the gem colour).
// @spec CAP-07#4.1, CAP-07#6.4, CAP-08#6.3
fn minion_and_totem_stats(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if off.flag("minion") {
        let limit = off.skill.minion.as_deref().and_then(|id| off.cat.template(id)).and_then(|t| t.limit.clone());
        if let Some(limit) = limit {
            let val = |off: &Off<'_, '_>, name: &str| {
                let base = off.sum(ModKind::Base, scfg, &[name]);
                if base != 0.0 {
                    base * off.calc_mod(scfg, &[name])
                } else {
                    0.0
                }
            };
            let ov = off.env.override_num(&[&limit]);
            let v = ov.unwrap_or_else(|| val(off, &limit) + val(off, "ActiveMinionLimit"));
            off.o[0].set("ActiveMinionLimit", libm::floor(v));
        }
        let per_cast = {
            let base = off.sum(ModKind::Base, scfg, &["MinionPerCastCount"]);
            if base != 0.0 {
                libm::floor(base * off.calc_mod(scfg, &["MinionPerCastCount"]))
            } else {
                0.0
            }
        };
        off.o[0].set("SummonedMinionsPerCast", if per_cast == 0.0 { 1.0 } else { per_cast });
    }
    if !off.flag("totem") {
        return;
    }
    let (base_level, base_totem_id) = totem_base(off);
    let tables = &off.env.game.minion;
    let totem_level = base_level.and_then(|l| tables.level_for_gem(l)).unwrap_or(1.0);
    off.data.insert("totemLevel".into(), totem_level);
    let totem_id = off.skill.effect.skill_totem_id.or(base_totem_id).unwrap_or(match off.skill.effect.color {
        Some(2.0) => 2.0,
        Some(3.0) => 3.0,
        _ => 1.0,
    });
    let place = if off.flag("ballista") { "BallistaPlacementTime" } else { "TotemPlacementTime" };
    let base_speed = 1.0 / off.sum(ModKind::Base, scfg, &[place]);
    let tps = base_speed * off.calc_mod(scfg, &["TotemPlacementSpeed"]) * off.env.output.num("ActionSpeedMod");
    off.o[0].set("TotemPlacementSpeed", tps);
    off.o[0].set("TotemPlacementTime", 1.0 / tps);
    let limit = off.override_q(scfg, &["ActiveTotemLimit", "ActiveBallistaLimit"]).unwrap_or_else(|| off.sum(ModKind::Base, scfg, &["ActiveTotemLimit", "ActiveBallistaLimit"]));
    off.o[0].set("ActiveTotemLimit", limit);
    off.o[0].set("TotemsSummoned", off.env.override_num(&["TotemsSummoned"]).unwrap_or(limit));
    let life_mod = off.calc_mod(scfg, &["TotemLife"]);
    off.o[0].set("TotemLifeMod", life_mod);
    let mult = tables.totem_life_mult.get(&(totem_id as u32)).copied().unwrap_or(f64::NAN);
    let life = round0(libm::floor(crate::constants::CombatData::at(&tables.ally_life, totem_level) * mult) * life_mod);
    off.o[0].set("TotemLife", life);
    off.o[0].set("TotemLevel", totem_level);
    off.o[0].set("SkillTotemId", totem_id);
    for k in ["TotemEnergyShield", "TotemBlockChance", "TotemArmour"] {
        let v = off.sum(ModKind::Base, scfg, &[k]);
        off.o[0].set(k, v);
    }
}

/// Skill duration outputs (`Duration`, `DurationSecondary`), tick-rounded.
// @spec CAP-08#6.3, CAP-08#6.9
fn durations(off: &mut Off<'_, '_>, scfg: &OCfg) {
    let tick = off.misc("ServerTickRate");
    let mine = off.sd_true("mineDurationAppliesToSkill");
    let mut names = vec!["Duration", "PrimaryDuration", "DamagingAilmentDuration"];
    if mine {
        names.push("MineDuration");
    }
    let dm = f64::max(off.calc_mod(scfg, &names), 0.0);
    off.o[0].set("DurationMod", dm);
    let base = off.sd("duration").unwrap_or(0.0) + off.sum(ModKind::Base, scfg, &["Duration", "PrimaryDuration"]);
    if base > 0.0 {
        let mut d = base * dm;
        if off.sd_true("debuff") {
            d *= off.debuff_duration_mult;
        }
        off.o[0].set("Duration", libm::ceil(d * tick) / tick);
    }
    let base2 = off.sd("durationSecondary").unwrap_or(0.0) + off.sum(ModKind::Base, scfg, &["Duration", "SecondaryDuration"]);
    if base2 > 0.0 {
        let mut n2 = vec!["Duration", "SecondaryDuration", "DamagingAilmentDuration"];
        if mine {
            n2.push("MineDuration");
        }
        let mut d = base2 * f64::max(off.calc_mod(scfg, &n2), 0.0);
        if off.sd_true("debuffSecondary") {
            d *= off.debuff_duration_mult;
        }
        off.o[0].set("DurationSecondary", libm::ceil(d * tick) / tick);
    }
    let tdm = f64::max(off.calc_mod(scfg, &["TotemDuration"]), 0.0);
    off.o[0].set("TotemDurationMod", tdm);
    let tbase = off.sum(ModKind::Base, scfg, &["TotemDuration"]);
    off.o[0].set("TotemDuration", libm::ceil(tbase * tdm * tick) / tick);
}

/// Cooldown (`calcSkillCooldown`) for skills with a cooldown or added `CooldownRecovery`.
// @spec CAP-08#6.3, CAP-06#6.7, CAP-08#6.9
fn cooldown(off: &mut Off<'_, '_>, scfg: &OCfg) {
    if (off.flag("trap") || off.flag("mine") || off.flag("totem")) && off.sd("cooldown").is_some() {
        off.unsupported("TrapMineTotemCooldown", "trap / mine / totem throwing cooldown is not ported");
    }
    let added = off.sum(ModKind::Base, scfg, &["CooldownRecovery"]);
    if off.sd("cooldown").is_none() && added <= 0.0 {
        return;
    }
    let ov = off.override_q(scfg, &["CooldownRecovery"]);
    let temporalis = off.sum(ModKind::Base, scfg, &["CooldownRecoveryFromTemporalis"]);
    let base = off.sd("cooldown").map(|c| c + temporalis);
    let stores = off.sd("storedUses").is_some_and(|u| u > 1.0) || off.sd("VaalStoredUses").is_some_and(|u| u > 1.0) || off.sum(ModKind::Base, scfg, &["AdditionalCooldownUses"]) > 0.0;
    let rmod = off.calc_mod(scfg, &["CooldownRecovery"]);
    let mut cd = ov.unwrap_or_else(|| (base.unwrap_or(0.0) + added) / f64::max(0.0, rmod));
    if off.sd("cooldown").is_some() && temporalis != 0.0 {
        cd = f64::max(cd, 0.1);
    }
    let tick = off.misc("ServerTickRate");
    if !stores {
        cd = libm::ceil(cd * tick) / tick;
    }
    off.o[0].set("Cooldown", cd);
    off.o[0].set("EffectiveCooldown", cd);
}

/// Accuracy, hit chance, block and attack / cast rate per pass, then the hand combination.
// @spec CAP-08#6.3, CAP-08#6.9
fn hit_and_speed(off: &mut Off<'_, '_>) {
    let env = off.env;
    let is_attack = off.is_attack;
    let scfg = off.skill_cfg();
    for pi in 0..off.passes.len() {
        let pass = off.passes[pi].clone();
        let cfg = &pass.cfg;
        let p = pass.idx;
        if let Some(h) = off.sd("averageBurstHits") {
            off.o[p].set("AverageBurstHits", h);
        } else if off.o[0].num("Repeats") > 1.0 {
            let r = off.o[0].num("Repeats");
            off.o[p].set("AverageBurstHits", r);
        }
        // Accuracy.
        let base = off.sum(ModKind::Base, cfg, &["Accuracy"]);
        let base_vs = off.sum(ModKind::Base, cfg, &["Accuracy", "AccuracyVsEnemy"]);
        let inc = off.sum(ModKind::Inc, cfg, &["Accuracy"]);
        let inc_vs = off.sum(ModKind::Inc, cfg, &["Accuracy", "AccuracyVsEnemy"]);
        let more = off.more_quirk(&["Accuracy"]);
        let more_vs = off.more_quirk(&["Accuracy", "AccuracyVsEnemy"]);
        let enemy_distance = off.psum(ModKind::Base, None, &["Multiplier:enemyDistance"]) / 10.0;
        let (fs, fe) = (off.misc("AccuracyFalloffStart"), off.misc("AccuracyFalloffEnd"));
        let capped = f64::max(f64::min(enemy_distance * 10.0, fe), fs);
        let mod_value = libm::floor(off.misc("MaxAccuracyRangePenalty") * off.calc_mod(cfg, &["AccuracyPenalty"]));
        let penalty = 1.0 - ((capped - fs) / (fe - fs)) * mod_value / 100.0;
        let accuracy = f64::max(0.0, libm::floor(base * (1.0 + inc / 100.0) * more));
        off.o[p].set("Accuracy", accuracy);
        let mut acc_vs = f64::max(0.0, libm::floor(base_vs * (1.0 + inc_vs / 100.0) * more_vs));
        if !off.pflag(Some(cfg), &["NoAccuracyDistancePenalty"]) {
            acc_vs = libm::floor(acc_vs * penalty);
        }
        if !is_attack {
            off.o[p].set("AccuracyHitChance", 100.0);
        } else {
            let eva = f64::max(round0(off.eval("Evasion")), 0.0);
            let hit_mod = off.calc_mod(cfg, &["HitChance"]);
            let cannot = off.flag_q(cfg, &["CannotBeEvaded"]) || off.sd_true("cannotBeEvaded") || (env.mode_effective && off.eflag(None, &["CannotEvade"]));
            let hc = if cannot { 100.0 } else { hit_chance(eva, acc_vs) * hit_mod };
            off.o[p].set("AccuracyHitChance", hc);
        }
        let mut block = f64::max(f64::min(off.esum(ModKind::Base, Some(cfg), &["BlockChance"]), 100.0) - off.sum(ModKind::Base, cfg, &["reduceEnemyBlock"]), 0.0);
        if off.eflag(None, &["CannotBlockAttacks"]) && is_attack {
            block = 0.0;
        }
        off.o[p].set("enemyBlockChance", block);
        let hc = off.o[p].num("AccuracyHitChance") * (1.0 - block / 100.0);
        off.o[p].set("HitChance", hc);
        let cond = format!("{}AccRatingHigherThanMaxLife", pass.label.replace(' ', ""));
        let life = env.output.num("Life");
        off.skill.skill_mod_db.set_condition(&cond, accuracy > life);

        // Attack / cast rate.
        // `grantedEffect.castTime == 0`: an effect without a cast time (Lua `nil`, e.g. Infernal
        // Legion) is not 0 and falls through to `timeOverride`.
        let cast_time = off.skill.effect.cast_time.unwrap_or(0.0);
        let reps = off.o[0].get("Repeats").unwrap_or(1.0);
        if off.skill.effect.cast_time == Some(0.0) && off.sd("castTimeOverride").is_none() && !off.sd_true("triggered") {
            off.o[p].set("Time", 0.0);
            off.o[p].set("Speed", 0.0);
        } else if let Some(t) = off.sd("timeOverride") {
            off.o[p].set("Time", t);
            off.o[p].set("Speed", 1.0 / t);
        } else if off.sd_true("fixedCastTime") {
            off.o[p].set("Time", cast_time);
            off.o[p].set("Speed", 1.0 / cast_time);
        } else if off.sd("triggerTime").is_some() && off.sd_true("triggered") {
            let tt = off.sd("triggerTime").unwrap_or(0.0);
            let linked = off.sum(ModKind::Base, cfg, &["ActiveSkillsLinkedToTrigger"]);
            let inc_cd = off.sum(ModKind::Inc, cfg, &["CooldownRecovery"]);
            let t = tt / (1.0 + inc_cd / 100.0) * if linked > 0.0 { linked } else { 1.0 };
            off.o[p].set("Time", t);
            off.o[p].set("TriggerTime", t);
            off.o[p].set("Speed", 1.0 / t);
        } else if off.sd("triggerRate").is_some() && off.sd_true("triggered") {
            let r = off.sd("triggerRate").unwrap_or(0.0);
            off.o[p].set("Time", 1.0 / r);
            off.o[p].set("TriggerTime", 1.0 / r);
            off.o[p].set("Speed", r);
            off.data.insert("showAverage".into(), 0.0);
        } else {
            let base_time = if is_attack {
                let mut rate = pass.source.get("AttackRate").copied();
                if let (Some(m), Some(r)) = (off.sd("attackSpeedMultiplier"), rate) {
                    rate = Some(r * (1.0 + m / 100.0));
                    off.passes[pi].source.insert("AttackRate".into(), r * (1.0 + m / 100.0));
                }
                if off.sd_true("castTimeOverridesAttackTime") {
                    cast_time / (1.0 + pass.source.get("AttackSpeedInc").copied().unwrap_or(0.0) / 100.0)
                } else {
                    let sat = off.calc_mod(&scfg, &["SkillAttackTime"]);
                    let b = 1.0 / rate.unwrap_or(1.0) + off.sum(ModKind::Base, cfg, &["Speed"]);
                    if sat > 0.0 {
                        b * sat
                    } else {
                        b
                    }
                }
            } else {
                off.sd("castTimeOverride").or(off.skill.effect.cast_time).unwrap_or(1.0) + off.sum(ModKind::Base, cfg, &["Speed"])
            };
            let more = off.more(cfg, &["Speed"]);
            off.o[p].set("Repeats", reps);
            let inc = off.sum(ModKind::Inc, cfg, &["Speed"]);
            let mut speed = if off.flag("warcry") {
                off.unsupported("WarcryCastTime", "warcry cast time is not ported");
                0.0
            } else {
                1.0 / (base_time / round((1.0 + inc / 100.0) * more, 2) + off.sum(ModKind::Base, cfg, &["TotalAttackTime"]) + off.sum(ModKind::Base, cfg, &["TotalCastTime"]))
            };
            off.o[p].set("CastRate", speed);
            if off.flag("selfCast") {
                speed *= env.output.num("ActionSpeedMod");
                off.o[p].set("CastRate", speed);
            }
            channel_time(off, p, speed);
            if off.flag("totem") {
                let tas = 1.0 + off.psum(ModKind::Inc, None, &["TotemActionSpeed"]) / 100.0;
                off.o[p].set("TotemActionSpeed", tas);
                speed *= tas;
                off.o[p].set("CastRate", speed);
            }
            if let Some(cd) = off.o[0].get("Cooldown") {
                off.o[p].set("Cooldown", cd);
                if !off.flag_q(&scfg, &["CooldownDoesNotLimitSkillSpeed"]) {
                    speed = f64::min(speed, 1.0 / cd * reps);
                }
            }
            if (off.o[p].get("Cooldown").is_some() && off.flag("selfCast")) || off.sd("maxHitRatePerEnemy").is_some() || off.sd("hitTimeOverride").is_some() {
                off.flags.insert("notAverage".into());
                off.flags.remove("showAverage");
                off.data.insert("showAverage".into(), 0.0);
            }
            if !off.has_type("Channel") {
                speed = f64::min(speed, off.misc("ServerTickRate") * reps);
            }
            speed = crossbow_reload_speed(off, p, speed);
            off.o[p].set("Speed", speed);
            off.o[p].set("Time", if speed == 0.0 { 0.0 } else { 1.0 / speed });
        }
        // Hit rate overrides.
        let triggered_on_death = off.sd_true("triggeredOnDeath");
        if (off.sd("hitTimeOverride").is_some() && !triggered_on_death) || off.sd("maxHitRatePerEnemy").is_some() {
            let mut hto = off.sd("hitTimeOverride");
            if let Some(m) = off.sd("maxHitRatePerEnemy") {
                if hto.is_none_or(|h| h < m) {
                    hto = Some(m);
                    off.data.insert("hitTimeOverride".into(), m);
                }
            }
            let ht = hto.unwrap_or(0.0);
            off.o[p].set("HitTime", ht);
            off.o[p].set("HitSpeed", 1.0 / ht);
        } else if let (Some(mult), Some(time), false) = (off.sd("hitTimeMultiplier"), off.o[p].get("Time"), triggered_on_death) {
            let mut ht = time * mult;
            if off.flag("channelRelease") {
                if let Some(m) = off.sd("minChannelTime") {
                    ht = f64::max(ht, m);
                }
            }
            off.o[p].set("HitTime", ht);
            let hs = match off.o[p].get("Cooldown") {
                Some(cd) if off.sd_true("triggered") => 1.0 / f64::max(ht, cd),
                Some(cd) if !off.flag("channelRelease") => 1.0 / (ht + cd),
                _ => 1.0 / ht,
            };
            off.o[p].set("HitSpeed", hs);
        }
    }
    let scfg = off.skill_cfg();
    if off.config_str("repeatMode").as_deref() == Some("FINAL") || off.flag_nil(&["OnlyFinalRepeat"]) {
        let r = off.o[0].get("Repeats").unwrap_or(1.0);
        off.new_mod(Mod::num("DPS", ModKind::More, -100.0 / r), "Only Final Repeat");
    }
    if off.flag_nil(&["TriggeredBySnipe"]) {
        off.flags.insert("channelRelease".into());
    }
    if is_attack {
        off.combine("AccuracyHitChance", "AVERAGE", None);
        off.combine("HitChance", "AVERAGE", None);
        off.combine("AccuracyHitChanceUncapped", "AVERAGE", None);
        off.combine("Speed", "HARMONICMEAN", None);
        off.combine("HitSpeed", "OR", None);
        off.combine("HitTime", "OR", None);
        let s = off.o[0].num("Speed");
        off.o[0].set("Time", if s == 0.0 { 0.0 } else { 1.0 / s });
        if off.flag_nil(&["UseOffhandAttackSpeed"]) {
            let (s, t) = (off.o[2].num("Speed"), off.o[2].num("Time"));
            off.o[0].set("Speed", s);
            off.o[0].set("Time", t);
        }
        let s = off.o[0].num("Speed");
        channel_time(off, 0, s);
        let triggered_on_death = off.sd_true("triggeredOnDeath");
        if let (Some(h), false) = (off.sd("hitTimeOverride"), triggered_on_death) {
            off.o[0].set("HitTime", h);
            off.o[0].set("HitSpeed", 1.0 / h);
        } else if let (Some(t), false) = (off.sd("timeOverride"), triggered_on_death) {
            off.o[0].set("Time", t);
        } else if let (Some(mult), Some(time), false) = (off.sd("hitTimeMultiplier"), off.o[0].get("Time"), triggered_on_death) {
            let mut ht = time * mult;
            if off.flag("channelRelease") {
                if let Some(m) = off.sd("minChannelTime") {
                    ht = f64::max(ht, m);
                }
            }
            off.o[0].set("HitTime", ht);
            let hs = match off.o[0].get("Cooldown") {
                Some(cd) if off.sd_true("triggered") => 1.0 / f64::max(ht, cd),
                Some(cd) => 1.0 / (ht + cd),
                None => f64::min(1.0 / ht, off.misc("ServerTickRate")),
            };
            off.o[0].set("HitSpeed", hs);
        }
    }
    let qm = f64::max(off.sum(ModKind::Base, &scfg, &["QuantityMultiplier"]), 1.0);
    off.quantity = qm;
    if qm > 1.0 {
        off.o[0].set("QuantityMultiplier", qm);
    }
}

/// `calcDamage`: `round(summed × (1 + INC/100) × MORE × MoreMin|Max)` over `Damage`,
/// `<Type>Damage` and `ElementalDamage` for elements.
// @spec CAP-08#6.3, CAP-08#6.9
fn calc_damage(off: &Off<'_, '_>, cfg: &OCfg, p: usize, t: &str) -> (f64, f64) {
    let smin = off.o[p].num(&format!("{t}SummedMinBase"));
    let smax = off.o[p].num(&format!("{t}SummedMaxBase"));
    if smin == 0.0 && smax == 0.0 {
        return (0.0, 0.0);
    }
    let td = format!("{t}Damage");
    let names: Vec<&str> = if is_elemental(t) { vec!["Damage", &td, "ElementalDamage"] } else { vec!["Damage", &td] };
    let inc = 1.0 + off.sum(ModKind::Inc, cfg, &names) / 100.0;
    let more = off.more(cfg, &names);
    let more_min = off.more(cfg, &[&format!("Min{t}Damage")]);
    let more_max = off.more(cfg, &[&format!("Max{t}Damage")]);
    (round0(smin * inc * more * more_min), round0(smax * inc * more * more_max))
}

/// Crit, double / triple damage, culling, base / converted / gained damage, per-type hit damage
/// with enemy mitigation, averages and DPS for every pass, then the hand combination.
// @spec CAP-08#6.3, CAP-08#6.9
fn damage(off: &mut Off<'_, '_>) {
    let env = off.env;
    let scfg = off.skill_cfg();
    let is_attack = off.is_attack;
    for pi in 0..off.passes.len() {
        let pass = off.passes[pi].clone();
        let mut cfg = pass.cfg.clone();
        let p = pass.idx;
        let source = &pass.source;
        off.o[p].set("FistOfWarDamageEffect", 1.0);
        off.o[p].set("AncestralCallDamageEffect", 1.0);
        off.o[p].set("AncestralEmpowermentDamageEffect", 1.0);
        off.o[p].set("AncestralEmpowermentCombinedDamageEffect", 1.0);
        if env.mode_combat {
            let max_count = off.sum(ModKind::Base, &cfg, &["RuthlessBlowMaxCount"]);
            let chance = if max_count > 0.0 && !cfg.skill_cond.get("usedByMirage").copied().unwrap_or(false) {
                match off.config_str("ruthlessSupportMode").as_deref().unwrap_or("AVERAGE") {
                    "MAX" => {
                        off.new_mod(Mod::num("DPS", ModKind::More, -100.0 + 100.0 / max_count), "Only Ruthless Blows");
                        100.0
                    }
                    _ => round0(100.0 / max_count),
                }
            } else {
                0.0
            };
            let stun_mult = off.sum(ModKind::Base, &cfg, &["RuthlessBlowStunMultiplier"]) / 100.0;
            let eff = (chance / 100.0) * stun_mult;
            off.new_mod(Mod::num("EnemyHeavyStunBuildup", ModKind::More, eff * 100.0), "Ruthless Blows");

            // Ancestral Empowerment, Fist of War, and Ancestral Call uptime & damage effect (CalcOffence.lua:3691-3795).
            let speed_g = off.o[0].num("Speed");
            let more_boost = off.sum(ModKind::Base, &cfg, &["AncestralBoostMoreDamage"]) / 100.0;
            let max_hit_mode = off.flag_nil(&["Condition:WarcryMaxHit"]);
            let fow_cd = off.sum(ModKind::Base, &cfg, &["FistOfWarCooldown"]);
            let ac_cd = off.sum(ModKind::Base, &cfg, &["AncestralCallCooldown"]);
            let is_slam = off.has_type("Slam");
            let eligible_base = !off.has_type("Vaal") && !off.has_type("OtherThingUsesSkill");
            let has_anc_emp = off.flag_q(&cfg, &["AncestralEmpowerment"]);
            let mut max_boost_uptime = if off.flag_q(&cfg, &["MaxBoostedUptimeRatio"]) { 100.0 } else { 0.0 };

            let calc_uptime = |cd: f64| -> f64 {
                if cd > 0.0 && speed_g > 0.0 {
                    f64::min((1.0 / speed_g) / cd, 1.0) * 100.0
                } else {
                    0.0
                }
            };
            if has_anc_emp && is_slam && eligible_base {
                if fow_cd > 0.0 {
                    let combined_uptime = f64::min(50.0 + calc_uptime(fow_cd), 100.0);
                    let eff_dmg = if max_hit_mode { 1.0 + more_boost } else { 1.0 + more_boost * combined_uptime / 100.0 };
                    off.o[0].set("AncestralEmpowermentCombinedUptimeRatio", combined_uptime);
                    off.o[p].set("AncestralEmpowermentCombinedDamageEffect", eff_dmg);
                    max_boost_uptime = f64::max(max_boost_uptime, combined_uptime);
                } else {
                    let uptime = 50.0;
                    let eff_dmg = if max_hit_mode { 1.0 + more_boost } else { 1.0 + more_boost * uptime / 100.0 };
                    off.o[0].set("AncestralEmpowermentUptimeRatio", uptime);
                    off.o[p].set("AncestralEmpowermentDamageEffect", eff_dmg);
                    max_boost_uptime = f64::max(max_boost_uptime, uptime);
                }
            } else if fow_cd > 0.0 && is_slam && eligible_base {
                let uptime = calc_uptime(fow_cd);
                let eff_dmg = if max_hit_mode { 1.0 + more_boost } else { 1.0 + more_boost * uptime / 100.0 };
                off.o[0].set("FistOfWarUptimeRatio", uptime);
                off.o[p].set("FistOfWarDamageEffect", eff_dmg);
                max_boost_uptime = f64::max(max_boost_uptime, uptime);
            }
            if ac_cd > 0.0 && eligible_base && !off.has_type("Channel") {
                let uptime = calc_uptime(ac_cd);
                let eff_dmg = if max_hit_mode { 1.0 + more_boost } else { 1.0 + more_boost * uptime / 100.0 };
                off.o[0].set("AncestralCallUptimeRatio", uptime);
                off.o[p].set("AncestralCallDamageEffect", eff_dmg);
                max_boost_uptime = f64::max(max_boost_uptime, uptime);
            }
            if max_boost_uptime > 0.0 && off.o[0].get("BoostedAttackUptimeRatio").is_none() {
                off.o[0].set("BoostedAttackUptimeRatio", max_boost_uptime);
                let inc_boost = off.sum(ModKind::Inc, &cfg, &["AncestralBoostDamage"]);
                let scaled_inc = if max_hit_mode { inc_boost } else { inc_boost * max_boost_uptime / 100.0 };
                if scaled_inc != 0.0 {
                    let mut m = Mod::num("Damage", ModKind::Inc, scaled_inc);
                    m.flags = ModFlags::ATTACK;
                    off.new_mod(m, "Ancestrally Boosted Attacks");
                }
            }
        }
        // Crit chance.
        let mut inevitable_crits = false;
        let mut crit_chance;
        if off.flag_q(&cfg, &["NeverCrit"]) {
            off.o[p].set("PreEffectiveCritChance", 0.0);
            crit_chance = 0.0;
            off.o[p].set("CritMultiplier", 0.0);
            off.o[p].set("BonusCritDotMultiplier", 0.0);
            off.o[p].set("CritEffect", 1.0);
        } else if off.flag_q(&cfg, &["SpellSkillsCannotDealCriticalStrikesExceptOnFinalRepeat"]) {
            off.unsupported("SpellSkillsCannotDealCriticalStrikesExceptOnFinalRepeat", "final-repeat crit rule is not ported");
            crit_chance = 0.0;
        } else {
            let mut crit_override = off.override_q(&cfg, &["CritChance"]);
            if off.flag_q(&cfg, &["MainHandCritIsEqualToParent"]) && off.env.parent.is_some() {
                if let Some(c) = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()).and_then(|w| w.get("CritChance")) {
                    crit_override = Some(c);
                }
            }
            let mut base_crit = crit_override.or(source.get("CritChance").copied()).unwrap_or(0.0);
            if let Some(b) = off.override_q(&cfg, &["CritChanceBase"]) {
                base_crit = b;
            } else if off.flag_q(&cfg, &["BaseCritFromMainHand"]) {
                base_crit = weapon_source(env, "Weapon 1", None).and_then(|w| w.get("CritChance").copied()).unwrap_or(0.0);
            }
            if crit_override == Some(100.0) {
                off.o[p].set("PreEffectiveCritChance", 100.0);
                crit_chance = 100.0;
                off.o[p].set("PreBifurcateCritChance", 100.0);
            } else {
                let (mut base, mut inc, mut more) = (0.0, 0.0, 1.0);
                if crit_override.is_none() {
                    base = off.sum(ModKind::Base, &cfg, &["CritChance"]) + if env.mode_effective { off.esum(ModKind::Base, None, &["SelfCritChance"]) } else { 0.0 };
                    inc = off.sum(ModKind::Inc, &cfg, &["CritChance"]) + if env.mode_effective { off.esum(ModKind::Inc, None, &["SelfCritChance"]) } else { 0.0 };
                    more = off.more(&cfg, &["CritChance"]);
                }
                crit_chance = round0((base_crit + base) * (1.0 + inc / 100.0) * more * 100.0) / 100.0;
                let cap = off.override_nil(&["CritChanceCap"]).unwrap_or_else(|| off.sum(ModKind::Base, &cfg, &["CritChanceCap"]));
                crit_chance = f64::min(crit_chance, cap);
                if base_crit + base > 0.0 {
                    crit_chance = f64::max(crit_chance, 0.0);
                }
                off.o[p].set("PreEffectiveCritChance", crit_chance);
                if env.mode_effective {
                    crit_chance = crit_chance * off.o[p].num("AccuracyHitChance") / 100.0;
                }
                if env.mode_effective && off.flag_q(&cfg, &["CritChanceLucky"]) {
                    crit_chance = (1.0 - (1.0 - crit_chance / 100.0).powi(2)) * 100.0;
                }
                off.o[p].set("PreBifurcateCritChance", crit_chance);
                if env.mode_effective && off.flag_q(&cfg, &["BifurcateCrit"]) {
                    crit_chance = (1.0 - (1.0 - crit_chance / 100.0).powi(2)) * 100.0;
                }
                if env.mode_effective && off.flag_q(&cfg, &["InevitableCriticalHits"]) && crit_chance > 0.0 {
                    inevitable_crits = true;
                    let cc = crit_chance / 100.0;
                    let nc = 1.0 - cc;
                    let mut bonus_mult = cc + 0.7 * nc * cc + 0.4 * nc * nc * cc + 0.1 * nc * nc * nc * cc;
                    if off.flag_q(&cfg, &["BifurcateCrit"]) {
                        let pre = off.o[p].num("PreBifurcateCritChance");
                        bonus_mult = bonus_mult * 2.0 * pre / crit_chance;
                        off.o[p].set("CritBifurcates", pre * pre / crit_chance);
                    }
                    let less_crit_bonus = round((1.0 - bonus_mult) * -100.0, 0);
                    off.new_mod(Mod::num("CritMultiplier", ModKind::More, less_crit_bonus), "Tree:55135");
                    crit_chance = 100.0;
                }
            }
        }
        off.o[p].set("CritChance", crit_chance);
        if off.o[p].get("CritEffect").is_none() {
            let multiplier = if off.flag_q(&cfg, &["NoCritMultiplier"]) {
                1.0
            } else {
                let mut extra = off.sum(ModKind::Base, &cfg, &["CritMultiplier"]) / 100.0;
                let extra_inc = 1.0 + off.sum(ModKind::Inc, &cfg, &["CritMultiplier"]) / 100.0;
                let extra_more = off.more_quirk(&["CritMultiplier"]);
                extra = extra * extra_inc * extra_more;
                if let Some(o) = off.override_q(&scfg, &["CritMultiplier"]) {
                    extra = o / 100.0;
                }
                off.o[p].set("PreEffectiveCritMultiplier", 1.0 + extra);
                if env.mode_effective && !inevitable_crits && off.flag_q(&cfg, &["BifurcateCrit"]) {
                    let pre = off.o[p].num("PreBifurcateCritChance");
                    let bifurcate_multi_chance = (pre * pre) / 100.0;
                    let cond = if crit_chance > 0.0 { bifurcate_multi_chance / crit_chance } else { 0.0 };
                    off.o[p].set("CritBifurcates", 1.0 + cond);
                    extra += cond * extra;
                    let more_val = ((cond * 100.0) * 100.0 + 0.0001).floor() / 100.0;
                    off.new_mod(Mod::num("CritMultiplier", ModKind::More, more_val), "Bifurcated Crit Damage Bonus");
                }
                if env.mode_effective {
                    let enemy_inc = 1.0 + off.esum(ModKind::Inc, None, &["SelfCritMultiplier"]) / 100.0;
                    extra += off.esum(ModKind::Base, None, &["SelfCritMultiplier"]) / 100.0;
                    extra = round(extra * enemy_inc, 2);
                }
                1.0 + f64::max(0.0, extra)
            };
            off.o[p].set("CritMultiplier", multiplier);
            let ccp = crit_chance / 100.0;
            off.o[p].set("CritEffect", 1.0 - ccp + ccp * multiplier);
            let bcdm = (off.sum(ModKind::Base, &cfg, &["CritMultiplier"]) - 50.0) * off.sum(ModKind::Base, &cfg, &["CritMultiplierAppliesToDegen"]) / 10000.0;
            off.o[p].set("BonusCritDotMultiplier", bcdm);
        }
        // Double / triple damage.
        let tdc_crit = f64::min(off.sum(ModKind::Base, &cfg, &["TripleDamageChanceOnCrit"]), 100.0);
        off.o[p].set("TripleDamageChanceOnCrit", tdc_crit);
        // `Sum(...) or 0 + …`: Lua precedence keeps only the skill sum.
        let tdc = f64::min(off.sum(ModKind::Base, &cfg, &["TripleDamageChance"]), 100.0);
        off.o[p].set("TripleDamageChance", tdc);
        let tde = 2.0 * tdc / 100.0;
        off.o[p].set("TripleDamageEffect", tde);
        let ddc_crit = f64::min(off.sum(ModKind::Base, &cfg, &["DoubleDamageChanceOnCrit"]), 100.0);
        off.o[p].set("DoubleDamageChanceOnCrit", ddc_crit);
        let mut ddc = f64::min(off.sum(ModKind::Base, &cfg, &["DoubleDamageChance"]) + if env.mode_effective { off.esum(ModKind::Base, Some(&cfg), &["SelfDoubleDamageChance"]) } else { 0.0 } + ddc_crit * crit_chance / 100.0, 100.0);
        if tdc > 0.0 {
            ddc = f64::max(ddc - tdc * ddc / 100.0, 0.0);
        }
        off.o[p].set("DoubleDamageChance", ddc);
        let dde = ddc / 100.0;
        off.o[p].set("DoubleDamageEffect", dde);
        let scaled = 1.0 * (1.0 + dde + tde);
        off.o[p].set("ScaledDamageEffect", scaled);
        let dps_mult = off.sd("dpsMultiplier").unwrap_or(1.0) * off.calc_mod(&scfg, &["DPS"]);
        off.o[p].set("DpsMultiplier", dps_mult);
        let speed_g = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
        let hit_rate = off.o[p].num("HitChance") / 100.0 * speed_g * dps_mult;
        // Culling.
        let rarity = if off.eflag(None, &["Condition:Unique"]) {
            "Unique"
        } else if off.eflag(None, &["Condition:RareOrUnique"]) {
            "Rare"
        } else {
            "Normal"
        };
        let threshold = off.gc(&format!("CullingStrike{rarity}Threshold"));
        let mut critical_cull = off.override_q(&cfg, &["CriticalCullPercent"]).unwrap_or(if off.flag_q(&cfg, &["CritCanCull"]) { threshold } else { 0.0 });
        if critical_cull > 0.0 {
            critical_cull = f64::min(critical_cull, critical_cull * (1.0 - libm::pow(1.0 - crit_chance / 100.0, hit_rate)));
        }
        let regular_cull = off.override_q(&cfg, &["CullPercent"]).unwrap_or(if off.flag_q(&cfg, &["CanCull"]) { threshold } else { 0.0 });
        let inc_cull = 1.0 + off.sum(ModKind::Inc, &cfg, &["CullPercent"]) / 100.0;
        let cull = f64::max(critical_cull, regular_cull) * inc_cull;
        off.o[0].set("CullPercent", cull);
        off.o[0].set("CullMultiplier", 100.0 / (100.0 - cull));
        let lrp = off.esum(ModKind::Base, None, &["LifeReservationPercent"]);
        off.o[0].set("ReservationDpsMultiplier", 100.0 / (100.0 - lrp));
        // Gain table.
        let only_cold = off.flag_q(&scfg, &["DamageGainIsOnlyCold"]);
        for (f, from) in DMG_TYPES.iter().enumerate() {
            off.gain[f] = [0.0; 5];
            for (t, to) in DMG_TYPES.iter().enumerate() {
                let mut gn = vec![format!("DamageAs{to}"), format!("DamageGainAs{to}"), format!("{from}DamageAs{to}"), format!("{from}DamageGainAs{to}")];
                if is_elemental(from) {
                    gn.push(format!("ElementalDamageAs{to}"));
                    gn.push(format!("ElementalDamageGainAs{to}"));
                }
                if *from != "Chaos" {
                    gn.push(format!("NonChaosDamageAs{to}"));
                    gn.push(format!("NonChaosDamageGainAs{to}"));
                }
                let n: Vec<&str> = gn.iter().map(String::as_str).collect();
                let global = f64::max(off.sum(ModKind::Base, &scfg, &n), 0.0);
                let mut sn = vec![format!("SkillDamageGainAs{to}"), format!("Skill{from}DamageGainAs{to}")];
                if is_elemental(from) {
                    sn.push(format!("SkillElementalDamageGainAs{to}"));
                }
                if *from != "Chaos" {
                    sn.push(format!("SkillNonChaosDamageGainAs{to}"));
                }
                let n: Vec<&str> = sn.iter().map(String::as_str).collect();
                let skill = f64::max(off.sum(ModKind::Base, &scfg, &n), 0.0);
                if only_cold && *to != "Cold" {
                    off.gain[f][2] += (global + skill) / 100.0;
                } else {
                    off.gain[f][t] += (global + skill) / 100.0;
                }
            }
        }
        // Base hit damage.
        let base_mult = off.skill.level_row.as_ref().and_then(|r| r.get("baseMultiplier")).or(off.sd("baseMultiplier")).unwrap_or(1.0);
        for t in DMG_TYPES {
            let (tmin, tmax) = (format!("{t}Min"), format!("{t}Max"));
            let added_min = off.sum(ModKind::Base, &cfg, &[&tmin]) + off.esum(ModKind::Base, Some(&cfg), &[&format!("Self{tmin}")]);
            let added_max = off.sum(ModKind::Base, &cfg, &[&tmax]) + off.esum(ModKind::Base, Some(&cfg), &[&format!("Self{tmax}")]);
            let added_mult = off.calc_mod(&cfg, &[&format!("Added{t}Damage"), "AddedDamage"]);
            let g = |k: &str| source.get(k).copied().unwrap_or(0.0);
            let bmin = (g(&tmin) + g(&format!("{t}BonusMin")) + added_min * added_mult) * base_mult;
            let bmax = (g(&tmax) + g(&format!("{t}BonusMax")) + added_max * added_mult) * base_mult;
            off.o[p].set(&format!("{tmin}Base"), bmin);
            off.o[p].set(&format!("{tmax}Base"), bmax);
        }
        for (ti, t) in DMG_TYPES.iter().enumerate() {
            let (cmin, cmax) = converted(off, p, ti);
            let (gmin, gmax) = gained(off, p, ti);
            let bmin = off.o[p].num(&format!("{t}MinBase"));
            let bmax = off.o[p].num(&format!("{t}MaxBase"));
            let m = off.conv.mult[ti];
            off.o[p].set(&format!("{t}SummedMinBase"), bmin * m + cmin + gmin);
            off.o[p].set(&format!("{t}SummedMaxBase"), bmax * m + cmax + gmax);
            off.o[p].set(&format!("{t}StoredCombinedAvg"), 0.0);
        }
        // Hit damage per type.
        let (mut hit_min, mut hit_max, mut hit_avg) = (0.0, 0.0, 0.0);
        let (mut crit_min, mut crit_max, mut crit_avg) = (0.0, 0.0, 0.0);
        let hit_flag = off.flag("hit");
        for pass_n in 1..=2 {
            cfg.skill_cond.insert("CriticalStrike".into(), pass_n == 1);
            for (ti, t) in DMG_TYPES.iter().enumerate() {
                let (mut dmin, mut dmax, mut davg) = (0.0, 0.0, 0.0);
                if hit_flag && off.can_deal[ti] {
                    let (a, b) = calc_damage(off, &cfg, p, t);
                    dmin = a;
                    dmax = b;
                    let mut all = off.o[p].num("ScaledDamageEffect")
                        * off.o[p].num("FistOfWarDamageEffect")
                        * off.o[p].num("AncestralCallDamageEffect")
                        * off.o[p].num("AncestralEmpowermentDamageEffect")
                        * off.o[p].num("AncestralEmpowermentCombinedDamageEffect");
                    off.o[p].set("allMult", all);
                    if pass_n == 1 {
                        all *= off.o[p].num("CritMultiplier");
                    }
                    dmin *= all;
                    dmax *= all;
                    let lucky = if off.flag_q(&scfg, &["LuckyHits"])
                        || (pass_n == 2 && *t == "Lightning" && off.flag_q(&scfg, &["LightningNoCritLucky"]))
                        || (pass_n == 1 && off.flag_q(&scfg, &["CritLucky"]))
                        || (is_elemental(t) && off.flag_q(&scfg, &["ElementalLuckHits"]))
                    {
                        1.0
                    } else {
                        let base = f64::min(off.sum(ModKind::Base, &scfg, &[&format!("{t}LuckyHitsChance"), "LuckyHitsChance"]), 100.0) / 100.0;
                        // Phase 11: lucky spell crit damage (mechanics::poe2_stats).
                        if pass_n == 1 { f64::min(base + crate::mechanics::poe2_stats::lucky_spell_crit_chance(off, &scfg), 1.0) } else { base }
                    };
                    let not_lucky = dmin / 2.0 + dmax / 2.0;
                    let lucky_avg = dmin / 3.0 + 2.0 * dmax / 3.0;
                    davg = not_lucky * (1.0 - lucky) + lucky_avg * lucky;
                    let cc = off.o[p].num("CritChance");
                    if pass_n == 1 {
                        let v = off.o[p].num(&format!("{t}StoredCombinedAvg")) + davg * (cc / 100.0);
                        off.o[p].set(&format!("{t}StoredCombinedAvg"), v);
                        off.o[p].set(&format!("{t}StoredCritAvg"), davg);
                        off.o[p].set(&format!("{t}StoredCritMin"), dmin);
                        off.o[p].set(&format!("{t}StoredCritMax"), dmax);
                    } else {
                        let v = off.o[p].num(&format!("{t}StoredCombinedAvg")) + davg * (1.0 - cc / 100.0);
                        off.o[p].set(&format!("{t}StoredCombinedAvg"), v);
                        off.o[p].set(&format!("{t}StoredHitAvg"), davg);
                        off.o[p].set(&format!("{t}StoredHitMin"), dmin);
                        off.o[p].set(&format!("{t}StoredHitMax"), dmax);
                    }
                    if (dmin != 0.0 || dmax != 0.0) && env.mode_effective {
                        let eff = mitigation(off, &cfg, t, davg);
                        dmin *= eff;
                        dmax *= eff;
                        davg *= eff;
                        off.o[p].set(&format!("{t}EffMult"), eff);
                    }
                }
                if pass_n == 1 {
                    off.o[p].set(&format!("{t}CritAverage"), davg);
                    crit_avg += davg;
                    crit_min += dmin;
                    crit_max += dmax;
                } else {
                    off.o[p].set(&format!("{t}Min"), dmin);
                    off.o[p].set(&format!("{t}Max"), dmax);
                    off.o[p].set(&format!("{t}HitAverage"), davg);
                    hit_avg += davg;
                    hit_min += dmin;
                    hit_max += dmax;
                }
            }
        }
        if !is_attack {
            off.skill.cfg.skill_cond.insert("CriticalStrike".into(), false);
        }
        off.passes[pi].cfg = cfg.clone();
        off.o[p].set("TotalMin", hit_min);
        off.o[p].set("TotalMax", hit_max);
        let _ = crit_min + crit_max;
        let mut highest = 0usize;
        for (ti, t) in DMG_TYPES.iter().enumerate() {
            let v = off.o[p].num(&format!("{t}HitAverage"));
            if v > 0.0 {
                off.new_mod(Mod::flag(&format!("Condition:{t}HasDamage")), "Config");
                if v > off.o[p].num(&format!("{}HitAverage", DMG_TYPES[highest])) {
                    highest = ti;
                }
            }
        }
        if !off.flag_nil(&["IsHighestDamageTypeOVERRIDE"]) {
            off.new_mod(Mod::flag(&format!("Condition:{}IsHighestDamageType", DMG_TYPES[highest])), "Config");
        }
        // Gain on hit / leech outputs are not part of the parity surface; enemy regeneration rate
        // (CalcOffence.lua:4558-4561).
        off.o[p].set("EnemyLifeRegen", off.esum(ModKind::Inc, Some(&cfg), &["LifeRegen"]));
        off.o[p].set("EnemyManaRegen", off.esum(ModKind::Inc, Some(&cfg), &["ManaRegen"]));
        off.o[p].set("EnemyEnergyShieldRegen", off.esum(ModKind::Inc, Some(&cfg), &["EnergyShieldRegen"]));
        let cc = off.o[p].num("CritChance");
        let avg_hit = hit_avg * (1.0 - cc / 100.0) + crit_avg * cc / 100.0;
        off.o[p].set("AverageHit", avg_hit);
        if off.flag("monsterExplode") && off.sd_true("hitChanceIsExplodeChance") {
            let ec = off.o[0].num("ExplodeChance");
            off.o[p].set("HitChance", ec);
        }
        let avg_dmg = avg_hit * off.o[p].num("HitChance") / 100.0;
        off.o[p].set("AverageDamage", avg_dmg);
        let bursts = off.o[p].get("AverageBurstHits").unwrap_or(1.0);
        off.o[0].set("AverageBurstHits", bursts);
        let abd = avg_dmg + avg_dmg * (bursts - 1.0) * seal_repeat_penalty(off, &scfg);
        off.o[0].set("AverageBurstDamage", abd);
        let speed_g = off.o[0].get("HitSpeed").or(off.o[0].get("Speed")).unwrap_or(0.0);
        let total = avg_dmg * speed_g * off.o[p].num("DpsMultiplier") * off.quantity;
        off.o[p].set("TotalDPS", total);
    }
    if is_attack {
        for (s, m) in [
            ("PreEffectiveCritChance", "AVERAGE"),
            ("CritChance", "CRIT"),
            ("PreEffectiveCritMultiplier", "AVERAGE"),
            ("CritMultiplier", "AVERAGE"),
            ("CritBifurcates", "AVERAGE"),
            ("AverageDamage", "DPS"),
            ("DpsMultiplier", "DPS"),
            ("TotalDPS", "DPS"),
        ] {
            off.combine(s, m, None);
        }
        for t in DMG_TYPES {
            off.combine(&format!("{t}StoredCombinedAvg"), "DPS", None);
        }
        if off.has_type("CrossbowSkill") && !off.has_type("Grenade") {
            for s in ["FiringRate", "ReloadTime", "EffectiveReloadTime", "ReloadRate", "BoltCount", "EffectiveBoltCount", "TotalFiringTime", "ChanceToNotConsumeAmmo", "ChanceToReloadInstantly"] {
                off.combine(s, "AVERAGE", None);
            }
            off.data.insert("showAverage".into(), 0.0);
            off.flags.remove("showAverage");
            off.flags.insert("notAverage".into());
        }
        // AverageHit and per-type averages are per hand in PoB; expose the main hand's at top level
        // the way the oracle's sidebar reads them is not part of `output`, so leave them per hand.
    }
}

/// Inputs of the enemy stun duration (CalcOffence.lua:5867-5872): skill base duration (default
/// 0.35 s), increased / increased-on-crit / more stun duration, the capped chance to double and
/// the enemy's increased stun recovery.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StunDurationInputs {
    pub base: f64,
    pub inc_dur: f64,
    pub inc_dur_crit: f64,
    pub more_dur: f64,
    pub chance_to_double: f64,
    pub inc_recov: f64,
}

/// `output.EnemyStunDuration` (CalcOffence.lua:5873-5896): the crit-weighted average duration.
/// The `(minimum, maximum)` pair only feeds the breakdown, so only the average is returned.
// @spec CAP-08#6.4
pub fn enemy_stun_duration(i: StunDurationInputs, crit_chance: f64) -> f64 {
    let min = i.base * i.more_dur / (1.0 + i.inc_recov / 100.0);
    let mut dur = if i.inc_dur_crit != 0.0 && crit_chance != 0.0 {
        if crit_chance == 100.0 {
            min * (1.0 + (i.inc_dur + i.inc_dur_crit) / 100.0)
        } else {
            min * (1.0 + (i.inc_dur + i.inc_dur_crit * crit_chance / 100.0) / 100.0)
        }
    } else {
        min * (1.0 + i.inc_dur / 100.0)
    };
    if i.chance_to_double != 0.0 {
        dur *= 1.0 + i.chance_to_double / 100.0;
    }
    dur
}

/// Gather [`StunDurationInputs`] for pass `cfg` and set `EnemyStunDuration` on output `p`
/// (CalcOffence.lua:5867-5896).
// @spec CAP-08#6.4
pub fn set_enemy_stun_duration(off: &mut Off<'_, '_>, cfg: &OCfg, p: usize) {
    let i = StunDurationInputs {
        base: off.sd("baseStunDuration").unwrap_or(0.35),
        inc_dur: off.sum(ModKind::Inc, cfg, &["EnemyStunDuration"]),
        inc_dur_crit: off.sum(ModKind::Inc, cfg, &["EnemyStunDurationOnCrit"]),
        more_dur: off.more(cfg, &["EnemyStunDuration"]),
        chance_to_double: f64::min(off.sum(ModKind::Base, cfg, &["DoubleEnemyStunDurationChance"]) + off.esum(ModKind::Base, Some(cfg), &["SelfDoubleStunDurationChance"]), 100.0),
        inc_recov: off.esum(ModKind::Inc, None, &["StunRecovery"]),
    };
    let cc = off.o[p].num("CritChance");
    off.o[p].set("EnemyStunDuration", enemy_stun_duration(i, cc));
}

/// Damage converted into `damageType` from the other types (`calcConvertedDamage`).
// @spec CAP-08#6.3
fn converted(off: &Off<'_, '_>, p: usize, to: usize) -> (f64, f64) {
    let (mut mn, mut mx) = (0.0, 0.0);
    for (f, from) in DMG_TYPES.iter().enumerate() {
        let c = off.conv.conv[f][to];
        if c > 0.0 {
            mn += off.o[p].get(&format!("{from}MinBase")).unwrap_or(0.0) * c;
            mx += off.o[p].get(&format!("{from}MaxBase")).unwrap_or(0.0) * c;
        }
    }
    (mn, mx)
}

/// Damage gained as extra `damageType` (`calcGainedDamage`).
// @spec CAP-08#6.3
fn gained(off: &Off<'_, '_>, p: usize, to: usize) -> (f64, f64) {
    let (mut mn, mut mx) = (0.0, 0.0);
    for (f, from) in DMG_TYPES.iter().enumerate() {
        let bmin = off.o[p].num(&format!("{from}MinBase")) * off.conv.mult[f];
        let bmax = off.o[p].num(&format!("{from}MaxBase")) * off.conv.mult[f];
        let g = off.gain[f][to];
        if g > 0.0 {
            let (cmin, cmax) = converted(off, p, f);
            mn += (bmin + cmin) * g;
            mx += (bmax + cmax) * g;
        }
    }
    (mn, mx)
}

/// Enemy-side multiplier of one damage type of a hit: armour / physical damage reduction or
/// resistance after penetration, DamageTaken INC / MORE.
// @spec CAP-08#6.3
fn mitigation(off: &Off<'_, '_>, cfg: &OCfg, t: &str, avg: f64) -> f64 {
    let mut resist;
    let mut pen = 0.0;
    let mut min_pen = 0.0;
    let mut taken_inc = off.esum(ModKind::Inc, Some(cfg), &["DamageTaken", &format!("{t}DamageTaken")]);
    let taken_more = off.emore(Some(cfg), &["DamageTaken", &format!("{t}DamageTaken")]);
    if t == "Physical" {
        let mut armour_min = 0.0;
        if off.env.player.get_condition("CanArmourBreakBelowZero", &off.env.q()) {
            armour_min = -off.env.enemy.sum(ModKind::Base, &QueryConfig::new().with_source("Config"), &["Armour"]);
        }
        let mut armour = off.eoverride(None, &["Armour"]).unwrap_or_else(|| f64::max(off.eval("Armour"), armour_min));
        let chance_ignore = f64::min(off.sum(ModKind::Base, cfg, &["ChanceToIgnoreEnemyArmour"]) / 100.0, 1.0);
        let ignore = if off.flag_q(cfg, &["IgnoreEnemyArmour"]) { armour } else { off.eval("IgnoreArmour") };
        if armour > 0.0 {
            armour = f64::max(armour - ignore, 0.0);
        }
        let reduction = armour_reduction_f(armour, avg * off.more(cfg, &["CalcArmourAsThoughDealing"]), off.misc("ArmourRatio"));
        let mut chance_pdr = f64::min(off.sum(ModKind::Base, cfg, &["ChanceToIgnoreEnemyPhysicalDamageReduction"]), 100.0);
        if chance_pdr > 0.0 && chance_pdr < 100.0 {
            match off.config_str("ChanceToIgnoreEnemyPhysicalDamageReductionMode").as_deref() {
                Some("MAX") => chance_pdr = 100.0,
                Some("MIN") => chance_pdr = 0.0,
                _ => {}
            }
        }
        if off.flag_q(cfg, &["IgnoreEnemyPhysicalDamageReduction"]) || chance_pdr >= 100.0 {
            resist = 0.0;
        } else {
            resist = f64::min(
                f64::max(-off.misc("NegArmourDmgBonusCap"), off.esum(ModKind::Base, None, &["PhysicalDamageReduction"]) + off.sum(ModKind::Base, cfg, &["EnemyPhysicalDamageReduction"]) + reduction * (1.0 - chance_ignore)),
                off.misc("EnemyPhysicalDamageReductionCap"),
            );
            if resist > 0.0 {
                let partial = off.sum_nil(ModKind::Base, &["PartialIgnoreEnemyPhysicalDamageReduction"]) / 100.0;
                resist *= 1.0 - (partial + chance_pdr / 100.0);
            }
        }
    } else {
        resist = off.resist_for_type(t, Some(cfg));
        let chaos_highest = t == "Chaos" && off.flag_q(cfg, &["ChaosDamageUsesHighestResistance"]);
        let chaos_lowest = t == "Chaos" && off.flag_q(cfg, &["ChaosDamageUsesLowestResistance"]);
        if chaos_lowest || chaos_highest || (is_elemental(t) && off.flag_q(cfg, &["ElementalDamageUsesLowestResistance"])) {
            let mut element_used = t;
            if is_elemental(t) {
                taken_inc += off.esum(ModKind::Inc, Some(cfg), &["ElementalDamageTaken"]);
            }
            for ele in ["Lightning", "Cold", "Fire"] {
                if ele != t
                    && !off.flag_q(cfg, &[&format!("Ignore{ele}Resistance"), "IgnoreElementalResistances"])
                    && !off.eflag(None, &[&format!("SelfIgnore{ele}Resistance")])
                {
                    let cur = off.resist_for_type(ele, Some(cfg));
                    let replace = if chaos_highest { resist < cur } else { resist > cur };
                    if replace {
                        resist = cur;
                        element_used = ele;
                    }
                }
            }
            if is_elemental(element_used) {
                pen = off.sum(ModKind::Base, cfg, &[&format!("{element_used}Penetration"), "ElementalPenetration"]);
                min_pen = off.sum(ModKind::Base, cfg, &[&format!("{element_used}PenetrationMinimum"), "ElementalPenetrationMinimum"]);
            } else if element_used == "Chaos" {
                pen = off.sum(ModKind::Base, cfg, &["ChaosPenetration"]);
            }
        } else if is_elemental(t) {
            pen = off.sum(ModKind::Base, cfg, &[&format!("{t}Penetration"), "ElementalPenetration"]);
            min_pen = off.sum(ModKind::Base, cfg, &[&format!("{t}PenetrationMinimum"), "ElementalPenetrationMinimum"]);
            taken_inc += off.esum(ModKind::Inc, Some(cfg), &["ElementalDamageTaken"]);
        } else if t == "Chaos" {
            pen = off.sum(ModKind::Base, cfg, &["ChaosPenetration"]);
        }
    }
    if off.flag("projectile") {
        taken_inc += off.esum(ModKind::Inc, None, &["ProjectileDamageTaken"]);
    }
    if off.flag("projectile") && off.flag("attack") {
        taken_inc += off.esum(ModKind::Inc, None, &["ProjectileAttackDamageTaken"]);
    }
    if off.flag("trap") || off.flag("mine") {
        taken_inc += off.esum(ModKind::Inc, None, &["TrapMineDamageTaken"]);
    }
    let mut eff = (1.0 + taken_inc / 100.0) * taken_more;
    let mut ign = vec![format!("Ignore{t}Resistance")];
    if is_elemental(t) {
        ign.push("IgnoreElementalResistances".into());
    }
    let n: Vec<&str> = ign.iter().map(String::as_str).collect();
    let use_res = !off.flag_q(cfg, &n) && !off.eflag(None, &[&format!("SelfIgnore{t}Resistance")]);
    let cannot_pen = is_elemental(t) && off.flag_q(cfg, &["CannotElePenIgnore"]);
    let ignore_nn = is_elemental(t) && off.pflag(Some(cfg), &["IgnoreNonNegativeEleRes"]);
    let normal = calc_hit_resist(resist, min_pen, pen, cannot_pen, ignore_nn);
    // `HitsInvertEleResChance` (Rakiata's Flow): the chance-weighted mix of the normal and the
    // inverted (`-resist`) hit resistance.
    let invert = if is_elemental(t) { off.sum(ModKind::Other("CHANCE".into()), cfg, &["HitsInvertEleResChance"]).clamp(0.0, 1.0) } else { 0.0 };
    if cannot_pen || use_res {
        let effective = if invert > 0.0 { normal * (1.0 - invert) + calc_hit_resist(-resist, min_pen, pen, cannot_pen, ignore_nn) * invert } else { normal };
        eff *= 1.0 - effective / 100.0;
    }
    eff
}

/// Skill DoT components (`<Type>Dot` from skill data), `DotCanStack` totals and the combined
/// DPS roll-up (`TotalDotDPS`, `CombinedDPS`, culling and reservation multipliers).
// @spec CAP-08#6.3, CAP-08#6.4, CAP-08#6.6
fn dot_and_combined(off: &mut Off<'_, '_>) {
    let env = off.env;
    let scfg = off.skill_cfg();
    let mut dot = scfg.clone();
    dot.flags = ModFlags::DOT | scfg.flags;
    dot.keyword_flags = KeywordFlags(scfg.keyword_flags.0 & !KeywordFlags::HIT.0);
    for (flag, key) in [(ModFlags::AREA, "dotIsArea"), (ModFlags::PROJECTILE, "dotIsProjectile"), (ModFlags::SPELL, "dotIsSpell"), (ModFlags::ATTACK, "dotIsAttack"), (ModFlags::HIT, "dotIsHit")] {
        if dot.flags.contains(flag) && !off.sd_true(key) {
            dot.flags = ModFlags(dot.flags.0 & !flag.0);
        }
    }
    let mut taken = dot.clone();
    if off.sd_true("dotIsSpell") {
        taken.flags = ModFlags(taken.flags.0 & !ModFlags::SPELL.0);
    }
    let cap = off.misc("DotDpsCap");
    let mut instance = 0.0;
    for (ti, t) in DMG_TYPES.iter().enumerate() {
        let mut tcfg = dot.clone();
        tcfg.keyword_flags |= dot_keyword(t);
        let base = if off.can_deal[ti] { off.sd(&format!("{t}Dot")).unwrap_or(0.0) } else { 0.0 };
        let existing = off.o[0].get(&format!("{t}Dot")).unwrap_or(0.0);
        if base > 0.0 || existing > 0.0 {
            off.flags.insert("dot".into());
            let mut eff = 1.0;
            if env.mode_effective {
                let ele = is_elemental(t);
                let taken_inc = off.esum(ModKind::Inc, Some(&taken), &["DamageTaken", "DamageTakenOverTime", &format!("{t}DamageTaken"), &format!("{t}DamageTakenOverTime")]) + if ele { off.esum(ModKind::Inc, Some(&taken), &["ElementalDamageTaken"]) } else { 0.0 };
                let taken_more = off.emore(Some(&taken), &["DamageTaken", "DamageTakenOverTime", &format!("{t}DamageTaken"), &format!("{t}DamageTakenOverTime")]) * if ele { off.emore(Some(&taken), &["ElementalDamageTaken"]) } else { 1.0 };
                let resist = if *t == "Physical" {
                    f64::max(0.0, f64::min(off.esum(ModKind::Base, None, &["PhysicalDamageReduction"]), off.misc("EnemyPhysicalDamageReductionCap")))
                } else {
                    off.resist_for_type(t, Some(&tcfg))
                };
                eff = (1.0 - resist / 100.0) * (1.0 + taken_inc / 100.0) * taken_more;
                off.o[0].set(&format!("{t}DotEffMult"), eff);
            }
            let td = format!("{t}Damage");
            let names: Vec<&str> = if is_elemental(t) { vec!["Damage", &td, "ElementalDamage"] } else { vec!["Damage", &td] };
            let mut inc = off.sum(ModKind::Inc, &tcfg, &names);
            if off.flag_nil(&["dotIsHeraldOfAsh"]) {
                inc -= off.sum(ModKind::Inc, &scfg, &names);
            }
            let more = off.more(&tcfg, &names);
            let mult = off.override_q(&tcfg, &["DotMultiplier"]).unwrap_or_else(|| off.sum(ModKind::Base, &tcfg, &["DotMultiplier"]) + off.sum(ModKind::Base, &tcfg, &[&format!("{t}DotMultiplier")]));
            let aura = if off.has_type("Aura") && !off.has_type("RemoteMined") { off.calc_mod(&tcfg, &["AuraEffect"]) * off.calc_mod(&scfg, &["Magnitude"]) } else { 1.0 };
            let total = base * (1.0 + inc / 100.0) * more * (1.0 + mult / 100.0) * aura * eff;
            if existing == 0.0 {
                off.o[0].set(&format!("{t}Dot"), total);
                instance = f64::min(instance + total, cap);
            } else {
                instance = f64::min(instance + total + existing, cap);
            }
        }
    }
    off.o[0].set("TotalDotInstance", instance);
    if off.flag_nil(&["DotCanStack"]) {
        off.flags.insert("DotCanStack".into());
        let mut speed = off.o[0].num("Speed");
        if dot.keyword_flags.contains(KeywordFlags::MINE) {
            speed = off.o[0].num("MineLayingSpeed");
        } else if dot.keyword_flags.contains(KeywordFlags::TRAP) {
            speed = off.o[0].num("TrapThrowingSpeed");
        }
        let total = f64::min(instance * speed * off.o[0].num("Duration") * off.o[0].num("DpsMultiplier") * off.quantity, cap);
        off.o[0].set("TotalDot", total);
    } else if off.flag_nil(&["dotIsBurningGround"]) || off.flag_nil(&["dotIsCausticGround"]) || off.flag_nil(&["dotIsCorruptingBlood"]) {
        off.o[0].set("TotalDot", 0.0);
        let key = if off.flag_nil(&["dotIsBurningGround"]) {
            "BurningGroundDPS"
        } else if off.flag_nil(&["dotIsCausticGround"]) {
            "CausticGroundDPS"
        } else {
            "CorruptingBloodDPS"
        };
        if off.o[0].get(key).is_none_or(|v| v < instance) {
            let v = f64::max(off.o[0].num(key), instance);
            off.o[0].set(key, v);
        }
    } else {
        if off.flag_nil(&["DotCanStackAsTotems"]) && off.flag("totem") {
            off.flags.insert("DotCanStack".into());
        }
        off.o[0].set("TotalDot", instance);
    }
    cost_per_second(off, &scfg);
    // `pseudoHitAilment`: the notional hit only seeds its ailment (already derived above).
    if off.skill.skill_data_str.contains_key("pseudoHitAilment") {
        for k in ["AverageDamage", "AverageHit", "TotalDPS"] {
            off.o[0].set(k, 0.0);
        }
    }
    // Combined DPS.
    let show_avg = off.sd_true("showAverage");
    let base_dps = if show_avg { off.o[0].num("AverageDamage") } else { off.o[0].num("TotalDPS") };
    off.o[0].set("CombinedDPS", base_dps);
    off.o[0].set("CombinedAvg", base_dps);
    if off.flag("dot") {
        let v = base_dps + off.o[0].num("TotalDot");
        off.o[0].set("WithDotDPS", v);
    }
    for a in ["Bleed", "Poison", "Ignite"] {
        let lower = a.to_lowercase();
        if off.flag(&lower) {
            if off.flag(&format!("{lower}CanStack")) {
                if show_avg {
                    let v = off.o[0].num("CombinedDPS") + off.o[0].num(&format!("{a}Damage"));
                    off.o[0].set("CombinedAvg", v);
                } else {
                    let v = base_dps + off.o[0].num(&format!("Total{a}DPS"));
                    off.o[0].set(&format!("With{a}DPS"), v);
                }
            } else if show_avg {
                let d = off.o[0].num(&format!("{a}Damage"));
                off.o[0].set(&format!("With{a}DPS"), base_dps + d);
                let v = off.o[0].num("CombinedAvg") + d;
                off.o[0].set("CombinedAvg", v);
            } else {
                let v = base_dps + off.o[0].num(&format!("{a}DPS"));
                off.o[0].set(&format!("With{a}DPS"), v);
            }
        } else {
            off.o[0].set(&format!("With{a}DPS"), base_dps);
        }
    }
    if off.flag("impale") {
        off.unsupported("Impale", "impale DPS is not ported");
    }
    let g = |k: &str| off.o[0].get(k);
    let total_dot = or0(g("TotalDot"))
        + g("TotalPoisonDPS").or(g("PoisonDPS")).unwrap_or(0.0)
        + or0(g("CausticGroundDPS"))
        + g("TotalIgniteDPS").or(g("IgniteDPS")).unwrap_or(0.0)
        + or0(g("BurningGroundDPS"))
        + g("TotalBleedDPS").or(g("BleedDPS")).unwrap_or(0.0)
        + or0(g("CorruptingBloodDPS"))
        + or0(g("DecayDPS"));
    let capped = f64::min(total_dot, cap);
    off.o[0].set("TotalDotDPS", capped);
    if capped != total_dot {
        off.diags.push(Diagnostic::info("calc.dot_cap_reached", CAP08, off.skill.effect.id.clone(), "TotalDotDPS reached DotDpsCap"));
    }
    if !show_avg {
        let v = off.o[0].num("CombinedDPS") + capped;
        off.o[0].set("CombinedDPS", v);
    }
    let best_cull = f64::max(1.0, off.o[0].get("CullMultiplier").unwrap_or(1.0));
    let combined = off.o[0].num("CombinedDPS");
    off.o[0].set("CullingDPS", combined * (best_cull - 1.0));
    let rdm = off.o[0].get("ReservationDpsMultiplier").unwrap_or(1.0);
    off.o[0].set("ReservationDPS", combined * (rdm - 1.0));
    off.o[0].set("CombinedDPS", combined * best_cull * rdm);
}

/// `KeywordFlag[<Type>Dot]`.
// @spec CAP-08#6.4
pub fn dot_keyword(t: &str) -> KeywordFlags {
    match t {
        "Physical" => KeywordFlags::PHYSICAL_DOT,
        "Lightning" => KeywordFlags::LIGHTNING_DOT,
        "Cold" => KeywordFlags::COLD_DOT,
        "Fire" => KeywordFlags::FIRE_DOT,
        _ => KeywordFlags::CHAOS_DOT,
    }
}

/// `floor(value, 4)` used by reservation / support multipliers (re-exported for callers).
// @spec CAP-08#6.9
pub fn floor4(v: f64) -> f64 {
    floor_to(v, 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#6.4
    #[test]
    fn enemy_stun_duration_follows_crit_and_double_branches() {
        let base = StunDurationInputs { base: 0.35, inc_dur: 0.0, inc_dur_crit: 0.0, more_dur: 1.0, chance_to_double: 0.0, inc_recov: 0.0 };
        assert_eq!(enemy_stun_duration(base, 5.0), 0.35);
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} != {b}");
        // inc + recovery: 0.35 * 1.5 / 1.25 * (1 + 20%).
        close(enemy_stun_duration(StunDurationInputs { inc_dur: 20.0, more_dur: 1.5, inc_recov: 25.0, ..base }, 0.0), 0.35 * 1.5 / 1.25 * 1.2);
        // On-crit increase ignored at 0% crit, weighted at partial crit, full at 100% crit.
        let crit = StunDurationInputs { inc_dur: 10.0, inc_dur_crit: 50.0, ..base };
        close(enemy_stun_duration(crit, 0.0), 0.35 * 1.1);
        close(enemy_stun_duration(crit, 40.0), 0.35 * (1.0 + (10.0 + 50.0 * 0.4) / 100.0));
        close(enemy_stun_duration(crit, 100.0), 0.35 * 1.6);
        // Chance to double scales the average by (1 + chance).
        close(enemy_stun_duration(StunDurationInputs { chance_to_double: 30.0, ..base }, 0.0), 0.35 * 1.3);
        close(enemy_stun_duration(StunDurationInputs { chance_to_double: 100.0, ..base }, 0.0), 0.7);
    }

    // @spec CAP-08#6.3, CAP-08#6.9
    #[test]
    fn hit_chance_rounds_and_clamps() {
        assert_eq!(hit_chance(0.0, 100.0), 100.0);
        assert_eq!(hit_chance(4000.0, 1973.0), 78.0);
        assert_eq!(hit_chance(1e9, 10.0), 5.0);
        assert_eq!(hit_chance(100.0, -1.0), 5.0);
    }

    // @spec CAP-08#6.3
    #[test]
    fn armour_and_resist_helpers() {
        assert_eq!(armour_reduction_f(0.0, 0.0, 10.0), 0.0);
        assert!((armour_reduction_f(1000.0, 100.0, 10.0) - 50.0).abs() < 1e-12);
        assert!((armour_reduction_f(-1000.0, 100.0, 10.0) + 50.0).abs() < 1e-12);
        assert_eq!(calc_hit_resist(50.0, 0.0, 30.0, false, false), 20.0);
        assert_eq!(calc_hit_resist(10.0, 0.0, 30.0, false, false), 0.0);
        assert_eq!(calc_hit_resist(-10.0, 0.0, 30.0, false, false), -10.0);
        assert_eq!(calc_hit_resist(50.0, 0.0, 30.0, true, false), 50.0);
        assert_eq!(calc_hit_resist(50.0, 0.0, 30.0, false, true), 0.0);
        assert!(is_elemental("Cold") && !is_elemental("Chaos"));
        assert_eq!(dot_keyword("Fire"), KeywordFlags::FIRE_DOT);
        assert_eq!(floor4(1.23456), 1.2345);
        assert_eq!(or0(None), 0.0);
    }

    // @spec CAP-08#6.3, CAP-08#6.9, CAP-06#6.7
    #[test]
    fn conversion_scales_over_100_and_chains_globals() {
        let (c, t) = scale_conversion([0.0, 40.0, 70.0, 0.0, 0.0]);
        assert_eq!(t, 100.0);
        assert!((c[1] - 40.0 / 110.0).abs() < 1e-12 && (c[2] - 70.0 / 110.0).abs() < 1e-12);
        let mut skill = [[0.0; 5]; 5];
        let mut global = [[0.0; 5]; 5];
        skill[0][1] = 100.0; // Physical -> Lightning (skill)
        global[1][2] = 50.0; // Lightning -> Cold (global)
        let t = conversion_table(&skill, &global);
        assert_eq!(t.mult[0], 0.0);
        assert_eq!((t.conv[0][1], t.conv[0][2]), (0.5, 0.5));
        assert_eq!(t.mult[1], 0.5);
        assert_eq!(skill_cooldown(None, Some(6.0), 0.0, 1.3, false, 1.0 / 0.033), libm::ceil(6.0 / 1.3 / 0.033) * 0.033);
        assert_eq!(skill_cooldown(Some(2.0), Some(6.0), 0.0, 1.0, true, 30.0), 2.0);
    }
}
