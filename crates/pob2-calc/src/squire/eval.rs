//! Pass 2 of the Squire: attributes, Life and defences, and the damage of its attacks.
//!
//! Every read of the player, the enemy and the minion goes through their `ModDB`, so that a
//! `ReadTrace` has what the result depends on.

use pob2_mods::round::round0;
use pob2_mods::{ActorCtx, KeywordFlags, ModDB, ModFlags, ModKind, QueryConfig};

use super::values::{self, attack, debuff, support};
use super::{SquireSetup, SquireSlotStats, SquireSocketedGem};
use crate::minions::{round_to, MinionSetup};
use crate::perform::{Env, Output};

/// Evaluate the Squire of `setup`: its attributes, Life, defences and damage.
pub fn evaluate_squire(env: &Env<'_>, setup: &MinionSetup) -> Output {
    let mut out = Output::default();
    let (Some(squire), Some(minion)) = (setup.squire.as_ref(), env.minion.as_ref()) else {
        return out;
    };
    let eval = Eval::new(env, &minion.db, squire);
    let attributes = eval.attributes();
    let [str, dex, int] = attributes;
    out.set("Str", str);
    out.set("Dex", dex);
    out.set("Int", int);
    // PoE2 1.0.1: the Squire needs the attributes of its gems itself.
    let unmet = squire.socketed_gems.iter().filter(|g| !g.is_support && (g.req_str > str || g.req_dex > dex || g.req_int > int)).count();
    out.set("SquireUnmetGemReqs", unmet as f64);
    eval.defences(setup.actor.level, str, &mut out);
    eval.offence(attributes, &mut out);
    out
}

struct Eval<'a> {
    env: &'a Env<'a>,
    db: &'a ModDB<'a>,
    squire: &'a SquireSetup,
    /// Lowercased names of the socketed gems.
    gem_names: Vec<String>,
    /// The Squire, without and with its attack.
    own: QueryConfig<'a>,
    own_attack: QueryConfig<'a>,
    /// The enemy, without and with an attack that hits it.
    enemy: QueryConfig<'a>,
    enemy_hit: QueryConfig<'a>,
    is_boss: bool,
}

/// Damage per type.
struct ByType {
    phys: f64,
    fire: f64,
    cold: f64,
    lightning: f64,
    chaos: f64,
}

/// What the enemy takes of each type, after its resistances and debuffs.
struct EnemyTaken {
    by_type: ByType,
    parried: bool,
    /// `More` of a Parry debuff the enemy's modifiers do not hold yet.
    parry: f64,
}

/// Increased damage.
struct Increased {
    factor: f64,
    /// Factor of a type over [`Self::factor`], from increases to that type only.
    fire: f64,
    cold: f64,
    lightning: f64,
}

struct Speed {
    weapon_aps: f64,
    /// Attack speed multiplier.
    mult: f64,
    aps: f64,
}

struct Crit {
    /// 0 to 1, after luck.
    chance: f64,
    multiplier: f64,
}

/// Average of a damage range.
fn midpoint((lo, hi): (f64, f64)) -> f64 {
    0.5 * (lo + hi)
}

impl<'a> Eval<'a> {
    fn new(env: &'a Env<'a>, db: &'a ModDB<'a>, squire: &'a SquireSetup) -> Self {
        let actors = ActorCtx { enemy: Some(&env.enemy), parent: Some(&env.player), player: Some(&env.player), ..Default::default() };
        let own = QueryConfig { actors, ..QueryConfig::new() };
        let own_attack = QueryConfig {
            flags: ModFlags::ATTACK | ModFlags::MELEE | ModFlags::HIT | ModFlags::STAFF,
            keyword_flags: KeywordFlags::ATTACK | KeywordFlags::HIT | KeywordFlags::PHYSICAL,
            ..own
        };
        let enemy_hit = QueryConfig {
            flags: ModFlags::ATTACK | ModFlags::MELEE | ModFlags::HIT,
            keyword_flags: KeywordFlags::ATTACK | KeywordFlags::HIT,
            ..own
        };
        Self {
            env,
            db,
            squire,
            gem_names: squire.socketed_gems.iter().map(|g| g.name.to_ascii_lowercase()).collect(),
            own,
            own_attack,
            enemy: own,
            enemy_hit,
            is_boss: env.enemy.flag(&own, &["Condition:Unique"]),
        }
    }

    /// A gem whose name starts with `prefix` (so any tier of a support) is socketed.
    fn socketed(&self, prefix: &str) -> bool {
        self.gem_names.iter().any(|n| n.starts_with(prefix))
    }

    fn attack_gem(&self, name: &str) -> Option<&'a SquireSocketedGem> {
        self.squire.socketed_gems.iter().find(|g| !g.is_support && g.name.eq_ignore_ascii_case(name))
    }

    /// The minion's `Damage` modifiers have one of these sources.
    fn damage_has_source(&self, needles: &[&str]) -> bool {
        needles.iter().any(|n| self.db.mods("Damage").iter().any(|m| m.source_label.as_deref().is_some_and(|s| s.contains(n))))
    }

    fn own_base(&self, stats: &[&str]) -> f64 {
        self.db.sum(ModKind::Base, &self.own, stats)
    }

    fn attack_base(&self, stat: &str) -> f64 {
        self.db.sum(ModKind::Base, &self.own_attack, &[stat])
    }

    fn attack_inc(&self, stat: &str) -> f64 {
        self.db.sum(ModKind::Inc, &self.own_attack, &[stat])
    }

    fn attack_more(&self, stat: &str) -> f64 {
        self.db.more(&self.own_attack, &[stat])
    }

    fn player_attribute(&self, name: &str) -> f64 {
        let stat = self.env.player.get_stat(name, &self.env.q());
        if stat > 0.0 {
            stat
        } else {
            self.env.output.get(name).unwrap_or_else(|| self.env.val(name))
        }
    }

    /// `[Str, Dex, Int]` of the Squire.
    fn attributes(&self) -> [f64; 3] {
        let env = self.env;
        let gear = &self.squire.gear;
        let from_level = (values::ATTRIBUTES_PER_GEM_LEVEL * self.squire.eff_gem_level + self.squire.gem_quality) as f64;
        let socketed = |i: usize| self.squire.socketed_gems.iter().fold(0.0, |sum, g| sum + g.attr_bonus[i] as f64);

        let to_companions = env.flag(&["StrengthAddedToCompanions"]);
        let all_str = env.flag(&["StrengthAddedToMinions"]) || to_companions;
        let half_str = env.flag(&["HalfStrengthAddedToMinions"]);
        let player_str = if all_str {
            round0(self.player_attribute("Str"))
        } else if half_str {
            round0(self.player_attribute("Str") * 0.5)
        } else {
            0.0
        };
        let all_dex = env.flag(&["DexterityAddedToCompanions"]) || env.flag(&["DexterityAddedToMinions"]);
        let player_dex = if all_dex { round0(self.player_attribute("Dex")) } else { 0.0 };

        let [base_str, base_dex, base_int] = values::BASE_ATTRIBUTES;
        [
            base_str + from_level + socketed(0) + gear.sum(|s| s.str_val) + player_str,
            base_dex + from_level + socketed(1) + gear.sum(|s| s.dex_val) + player_dex,
            base_int + from_level + socketed(2) + gear.sum(|s| s.int_val),
        ]
    }

    /// Life, regeneration, defences, resistances and EHP.
    fn defences(&self, level: f64, str: f64, out: &mut Output) {
        let (env, db, gear) = (self.env, self.db, &self.squire.gear);
        let str_life = if gear.has_no_str_life() { 0.0 } else { values::LIFE_PER_STR * str };
        let life_inc = db.sum(ModKind::Inc, &self.own, &["Life"]);
        let life_more = db.more(&self.own, &["Life"]);
        let life = round0((values::base_life(level) + gear.sum(|s| s.life) + str_life) * (1.0 + life_inc / 100.0).max(0.0) * life_more);
        out.set("Life", life);
        out.set("LifeInc", life_inc);
        out.set("LifeMore", life_more);
        out.set("LifeNetScaling", (1.0 + life_inc / 100.0) * life_more);

        let regen_pct = self.own_base(&["LifeRegenPercent"]);
        let regen_flat = self.own_base(&["LifeRegen"]);
        let ally_regen_pct = env.sum(ModKind::Base, &["AllyLifeRegenFromPlayerLifePercent"]);
        let ally_regen = if ally_regen_pct > 0.0 {
            env.player.get_stat("Life", &env.q()).max(env.output.num("Life")) * ally_regen_pct / 100.0
        } else {
            0.0
        };
        let recovery_inc = db.sum(ModKind::Inc, &self.own, &["LifeRecoveryRate"]);
        let recovery = (1.0 + recovery_inc / 100.0).max(0.1) * db.more(&self.own, &["LifeRecoveryRate"]);
        let regen = round_to((life * (regen_pct / 100.0) + regen_flat + ally_regen) * recovery, 1);
        out.set("LifeRegen", regen);
        out.set("LifeRegenRecovery", regen);

        let es = round0(gear.sum(|s| s.es) + self.own_base(&["EnergyShield"]));
        let armour = round0(gear.sum(|s| s.armour));
        let ward = round0(gear.sum(|s| s.runic_ward));
        let guard = if gear.weapon.finality_combo_lock { round0(gear.weapon.finality_guard_amount) } else { 0.0 };
        out.set("EnergyShield", es);
        out.set("Armour", armour);
        out.set("Evasion", round0(gear.sum(|s| s.evasion)));

        // The minion's modifiers already hold its native resistances.
        let resist = |types: &[&str], max_types: &[&str], of_gear: fn(&SquireSlotStats) -> f64| {
            let max = (75.0 + self.own_base(max_types)).min(90.0);
            (self.own_base(types) + gear.sum(of_gear)).min(max)
        };
        let fire = resist(&["FireResist", "ElementalResist"], &["FireResistMax", "ElementalResistMax"], |s| s.fire_res);
        let cold = resist(&["ColdResist", "ElementalResist"], &["ColdResistMax", "ElementalResistMax"], |s| s.cold_res);
        let lightning = resist(&["LightningResist", "ElementalResist"], &["LightningResistMax", "ElementalResistMax"], |s| s.lightning_res);
        let chaos = resist(&["ChaosResist"], &["ChaosResistMax"], |s| s.chaos_res);
        out.set("FireResist", fire);
        out.set("ColdResist", cold);
        out.set("LightningResist", lightning);
        out.set("ChaosResist", chaos);

        let taken_more = db.more(&self.own, &["DamageTaken"]);
        let taken_inc = (1.0 + db.sum(ModKind::Inc, &self.own, &["DamageTaken"]) / 100.0).max(0.1);
        let taken = (taken_more * taken_inc).max(0.005);
        let pool = life + es + ward + guard * values::GUARD_UPTIME;
        let ehp = |through: f64| round0(pool / (through * taken).max(0.005));
        let ehp_resist = |res: f64| ehp((1.0 - res / 100.0).max(0.10));
        let armour_reduction = if armour > 0.0 { armour / (armour + values::ARMOUR_REFERENCE) } else { 0.0 };
        let elemental = ehp_resist(fire).min(ehp_resist(cold)).min(ehp_resist(lightning));
        out.set("TotalEHP", ehp(1.0 - armour_reduction).min(elemental).min(ehp_resist(chaos)));
        out.set("WorstEleEHP", elemental);
    }

    fn offence(&self, [str, dex, _]: [f64; 3], out: &mut Output) {
        let base = self.base_damage(str);
        let increased = self.increased(str);
        let hit = self.with_gains(&base);
        let taken = self.enemy_taken();
        let armament = if self.socketed("elemental armament ii") {
            support::ELEMENTAL_ARMAMENT_2
        } else if self.socketed("elemental armament") {
            support::ELEMENTAL_ARMAMENT
        } else {
            1.0
        };
        let to = &taken.by_type;
        // One hit of 100% weapon damage, ahead of increases, more and critical hits.
        let mitigated = (hit.phys * to.phys
            + (hit.fire * to.fire * increased.fire + hit.cold * to.cold * increased.cold + hit.lightning * to.lightning * increased.lightning) * armament
            + hit.chaos * to.chaos)
            * taken.parry;

        let more = self.more_damage();
        let speed = self.speed(dex);
        let crit = self.crit(taken.parried);
        let crit_factor = 1.0 + crit.chance * (crit.multiplier - 1.0);
        let cull = self.cull(&crit, &speed);
        let scaled = |mult: f64| mitigated * mult * increased.factor * more * crit_factor;

        let attack_dps = self.attack_dps(&speed, &scaled);
        let bell = self.attack_gem_or_id("Tempest Bell", "TempestBellPlayer").map(|gem| {
            let avg_taken = (to.fire + to.cold + to.lightning) / 3.0;
            let as_elemental = hit.phys * attack::BELL_PHYS_AS_ELEMENTAL * avg_taken * taken.parry;
            let mult = attack::tempest_bell(self.gem_level(gem), gem.quality);
            (mitigated + as_elemental) * mult * increased.factor * more * crit_factor * attack::BELL_SHOCKWAVES_PER_S
        });
        let (one_bell, two_bells) = match bell {
            Some(dps) => {
                let (first, second) = self.bell_uptimes();
                (attack_dps + dps * first, attack_dps + dps * (first + second))
            }
            None => (attack_dps, attack_dps),
        };
        let (attack_dps, one_bell, two_bells) = (attack_dps * cull, one_bell * cull, two_bells * cull);

        out.set("Speed", speed.aps);
        out.set("AverageHit", mitigated * increased.factor * more * crit_factor);
        out.set("CritChance", crit.chance * 100.0);
        out.set("CritMultiplier", crit.multiplier);
        out.set("CullMultiplier", cull);
        out.set("HitChance", 100.0);
        // Without a bell this is the attack's damage.
        out.set("TotalDPS", one_bell);
        out.set("TotalDotDPS", 0.0);
        out.set("CombinedDPS", one_bell);
        out.set("WhirlingAssaultDPS", attack_dps);
        out.set("TempestBell1DPS", one_bell);
        out.set("TempestBell2DPS", two_bells);
    }

    /// Flat damage of the weapons (averaged over both hands), the other gear and the minion's own
    /// modifiers.
    fn base_damage(&self, str: f64) -> ByType {
        let gear = &self.squire.gear;
        let weapons = |f: fn(&SquireSlotStats) -> (f64, f64)| {
            let main = midpoint(f(&gear.weapon));
            gear.weapon2.as_ref().map_or(main, |w| 0.5 * (main + midpoint(f(w))))
        };
        let others = |f: fn(&SquireSlotStats) -> (f64, f64)| gear.non_weapon_slots().iter().map(|s| midpoint(f(s))).sum::<f64>();
        let added = |min: &str, max: &str| midpoint((self.attack_base(min), self.attack_base(max)));
        // Brutus' Lead Sprinkler, once for each hand.
        let per_str = gear
            .all_slots()
            .iter()
            .filter(|s| s.fire_per_str_max > 0.0 && s.fire_per_str_step > 0.0)
            .map(|s| libm::floor(str / s.fire_per_str_step) * midpoint((s.fire_per_str_min, s.fire_per_str_max)))
            .sum::<f64>();
        ByType {
            phys: (weapons(|s| (s.phys_min, s.phys_max)) + others(|s| (s.flat_phys_min, s.flat_phys_max)) + added("PhysicalMin", "PhysicalMax"))
                * if self.socketed("heft") { support::HEFT_PHYS } else { 1.0 },
            fire: weapons(|s| (s.fire_min, s.fire_max)) + others(|s| (s.flat_fire_min, s.flat_fire_max)) + per_str + added("FireMin", "FireMax"),
            cold: weapons(|s| (s.cold_min, s.cold_max)) + others(|s| (s.flat_cold_min, s.flat_cold_max)) + added("ColdMin", "ColdMax"),
            lightning: weapons(|s| (s.lightning_min, s.lightning_max))
                + others(|s| (s.flat_lightning_min, s.flat_lightning_max))
                + added("LightningMin", "LightningMax"),
            chaos: weapons(|s| (s.chaos_min, s.chaos_max)) + others(|s| (s.flat_chaos_min, s.flat_chaos_max)) + added("ChaosMin", "ChaosMax"),
        }
    }

    fn increased(&self, str: f64) -> Increased {
        let gear = &self.squire.gear;
        // Iron Will gives Spell Damage, which counts with Crown of Eyes.
        let iron_will = if gear.has_iron_will() && gear.has_spell_dmg_applies_to_attacks() { libm::floor(str / 2.0) } else { 0.0 };
        let total = self.attack_inc("Damage") + iron_will + gear.pillar_pct_per_str() * str + gear.sum(|s| s.inc_damage_pct);
        let factor = (1.0 + total / 100.0).max(0.0);
        let elemental = gear.sum(|s| s.inc_ele_damage_pct);
        let ratio = |of_type: f64| {
            let extra = elemental + of_type;
            if extra != 0.0 && factor > 0.0 {
                (1.0 + (total + extra) / 100.0).max(0.0) / factor
            } else {
                1.0
            }
        };
        Increased {
            factor,
            fire: ratio(gear.sum(|s| s.inc_fire_damage_pct)),
            cold: ratio(gear.sum(|s| s.inc_cold_damage_pct)),
            lightning: ratio(gear.sum(|s| s.inc_light_damage_pct)),
        }
    }

    /// `base` with every "gain as extra" added.
    fn with_gains(&self, base: &ByType) -> ByType {
        let gear = &self.squire.gear;
        let gem = |name: &str, pct: f64| if self.socketed(name) { pct } else { 0.0 };
        let phys_as = |to: &str| self.attack_base(&format!("PhysicalDamageGainAs{to}")) / 100.0;
        let as_chaos = |from: &str, name: &str| (self.attack_base(&format!("{from}DamageGainAsChaos")) + gem(name, support::GAIN_AS_CHAOS_PCT)) / 100.0;
        let all_as = |to: &str, of_gear: fn(&SquireSlotStats) -> f64, more: f64| (self.attack_base(&format!("DamageGainAs{to}")) + gear.sum(of_gear) + more) / 100.0;
        let per_rune = gear.sum(|s| s.gain_as_extra_rand_per_rune_pct) * gear.sum(|s| s.socketed_rune_count as f64);

        // All damage but Chaos.
        let all = base.phys + (base.fire + base.cold + base.lightning);
        let random = (base.phys * phys_as("Random") + all * all_as("Random", |s| s.gain_as_extra_rand_pct, per_rune)) / 3.0;
        ByType {
            phys: base.phys,
            fire: base.fire
                + base.phys * phys_as("Fire")
                + all * all_as("Fire", |s| s.gain_as_extra_fire_pct, gem("fire attunement", support::FIRE_ATTUNEMENT_PCT))
                + random,
            cold: base.cold + base.phys * phys_as("Cold") + all * all_as("Cold", |s| s.gain_as_extra_cold_pct, 0.0) + random,
            lightning: base.lightning + base.phys * phys_as("Lightning") + all * all_as("Lightning", |s| s.gain_as_extra_light_pct, 0.0) + random,
            chaos: base.chaos
                + base.phys * as_chaos("Physical", "uul-netol's embrace")
                + base.fire * as_chaos("Fire", "xoph's pyre")
                + base.cold * as_chaos("Cold", "tul's stillness")
                + base.lightning * as_chaos("Lightning", "esh's radiance")
                + all * all_as("Chaos", |s| s.gain_as_extra_chaos_pct, 0.0),
        }
    }

    /// Enemy resistances and damage taken, with the build's debuffs the enemy does not have yet.
    fn enemy_taken(&self) -> EnemyTaken {
        let (env, enemy, debuffs) = (self.env, &self.env.enemy, &self.squire.debuffs);
        let taken = |stat: &str| {
            let inc = (1.0 + enemy.sum(ModKind::Inc, &self.enemy_hit, &["DamageTaken", stat]) / 100.0).max(0.0);
            inc * enemy.more(&self.enemy_hit, &["DamageTaken", stat]).max(0.0)
        };
        let resist = |stats: &[&str]| enemy.sum(ModKind::Base, &self.enemy_hit, stats).min(75.0);
        let invert = self.socketed("rakiata's flow");
        let elemental = |stat: &str| {
            let res = resist(&[stat, "ElementalResist"]);
            (1.0 - if invert { -res } else { res } / 100.0).max(0.0)
        };

        let mut phys = taken("PhysicalDamageTaken");
        let broken = enemy.flag(&self.enemy, &["Condition:ArmourFullyBroken"]) || enemy.get_condition("ArmourFullyBroken", &self.enemy);
        if !broken {
            if debuffs.uruks_smelting && self.is_boss {
                phys *= debuff::URUKS_SMELTING;
            } else if debuffs.armour_break {
                phys *= debuff::ARMOUR_BREAK;
            } else if debuffs.vulnerability && self.is_boss {
                phys *= debuff::VULNERABILITY;
            }
        }
        let mut chaos = (1.0 - resist(&["ChaosResist"]) / 100.0).max(0.0) * taken("ChaosDamageTaken");
        let withered = enemy.sum(ModKind::Inc, &self.enemy_hit, &["ChaosDamageTaken"]) > 0.0
            || enemy.sum(ModKind::Base, &self.enemy, &["Multiplier:WitheredStack"]) > 0.0;
        if !withered && debuffs.minion_wither {
            chaos *= if self.is_boss { debuff::WITHER_BOSS } else { debuff::WITHER };
        }

        // `ParryActive` in the configuration does not put a debuff on the enemy by itself.
        let has_debuff = enemy.get_condition("AffectedByParryDebuff", &self.enemy)
            || enemy.mods("DamageTaken").iter().any(|m| m.source_label.as_deref().is_some_and(|s| s == "Greentusk" || s.contains("Parry")));
        let parried = has_debuff
            || enemy.flag(&self.enemy, &["Condition:Parried"])
            || enemy.get_condition("Parried", &self.enemy)
            || env.flag(&["Condition:EnemyParried", "Condition:ParryActive"])
            || env.player.get_condition("ParryActive", &env.q())
            || env.player.get_condition("EnemyParried", &env.q());
        let parry = if parried && !has_debuff { 1.0 + debuff::PARRIED * env.calc_mod(&["ParryDebuffMagnitude"]) } else { 1.0 };

        EnemyTaken {
            by_type: ByType {
                phys,
                fire: elemental("FireResist") * taken("FireDamageTaken"),
                cold: elemental("ColdResist") * taken("ColdDamageTaken"),
                lightning: elemental("LightningResist") * taken("LightningDamageTaken"),
                chaos,
            },
            parried,
            parry,
        }
    }

    /// More damage of the minion's modifiers, the skills in use, Rage and socketed supports. A
    /// support whose effect is among the minion's modifiers is not counted again.
    fn more_damage(&self) -> f64 {
        let mut more = self.attack_more("Damage");
        let attacks = self.squire.socketed_gems.iter().filter(|g| !g.is_support).count();
        if attacks >= 1 {
            more *= 1.0 + values::MORE_PER_SKILL * (attacks.min(values::MORE_PER_SKILL_LIMIT) as f64);
        }
        if self.socketed("feeding frenzy") && !self.damage_has_source(&["FeedingFrenzy", "Feeding Frenzy"]) {
            let two = self.gem_names.iter().any(|n| n == "feeding frenzy ii");
            more *= if two { support::FEEDING_FRENZY_2 } else { support::FEEDING_FRENZY };
        }
        let counted_rage = self.damage_has_source(&["Rage"]);
        let extra_rage = self.squire.gear.sum(|s| s.max_rage_add);
        let rage = 1.0 + (values::MAX_RAGE + extra_rage) / 100.0;
        if !counted_rage && (self.socketed("rage") || self.env.sum(ModKind::Base, &["CompanionRageOnHit"]) > 0.0) {
            more *= rage;
        } else if counted_rage && extra_rage > 0.0 {
            more *= rage / (1.0 + values::MAX_RAGE / 100.0);
        }
        if self.socketed("vorana's siege") && self.is_boss && !self.damage_has_source(&["Vorana"]) {
            more *= support::VORANAS_SIEGE;
        }
        if self.socketed("close combat") && !self.damage_has_source(&["CloseCombat", "Close Combat"]) {
            more *= if self.socketed("close combat ii") { support::CLOSE_COMBAT_2 } else { support::CLOSE_COMBAT };
        }
        if self.socketed("concentrated area") && !self.damage_has_source(&["ConcentratedArea", "Concentrated Area"]) {
            more *= support::CONCENTRATED_AREA;
        }
        if self.socketed("momentum") && !self.damage_has_source(&["Momentum"]) {
            more *= support::MOMENTUM;
        }
        more
    }

    fn speed(&self, dex: f64) -> Speed {
        let gear = &self.squire.gear;
        let mut more = self.attack_more("Speed");
        if self.socketed("rapid attacks ii") {
            more *= support::RAPID_ATTACKS_2;
        } else if self.socketed("rapid attacks") {
            more *= support::RAPID_ATTACKS;
        }
        let corrupted = gear.all_slots().iter().filter(|s| s.corrupted).count() as f64;
        let of_gear: f64 = gear.non_weapon_slots().iter().map(|s| s.inc_attack_speed_pct + s.inc_speed_per_corrupted_item_pct * corrupted).sum();
        // Pillar of the Caged God.
        let of_dex = if gear.pillar_pct_per_str() > 0.0 { dex / 10.0 } else { 0.0 };
        let inc = self.attack_inc("Speed") + of_gear + of_dex;

        let main = if gear.weapon.aps > 0.0 { gear.weapon.aps } else { 1.40 };
        let weapon_aps = gear.weapon2.as_ref().map_or(main, |w| 0.5 * (main + if w.aps > 0.0 { w.aps } else { main }));
        let mult = (1.0 + inc / 100.0).max(0.1) * more;
        Speed { weapon_aps, mult, aps: weapon_aps * mult }
    }

    /// Base critical hit chance of the weapons, in percent.
    fn weapon_crit(&self) -> f64 {
        let gear = &self.squire.gear;
        let of = |w: &SquireSlotStats, unknown: f64| {
            if w.has_crit_chance {
                w.crit_chance.max(0.0)
            } else if w.crit_chance > 0.0 {
                w.crit_chance
            } else {
                unknown
            }
        };
        let main = of(&gear.weapon, 10.0);
        gear.all_slots()
            .iter()
            .find_map(|s| s.override_weapon_base_crit)
            .unwrap_or_else(|| gear.weapon2.as_ref().map_or(main, |w| 0.5 * (main + of(w, main))))
    }

    fn crit(&self, parried: bool) -> Crit {
        let (enemy, gear) = (&self.env.enemy, &self.squire.gear);
        let supercritical = self.socketed("supercritical");
        let on_enemy = enemy.sum(ModKind::Base, &self.enemy_hit, &["SelfCritChance"]);
        let total_on_enemy = enemy.sum(ModKind::Base, &self.enemy_hit, &["SelfTotalCritChance"]);
        let malice = if self.squire.debuffs.malice && on_enemy <= 0.0 && total_on_enemy <= 0.0 { debuff::MALICE_CRIT } else { 0.0 };
        let base = self.weapon_crit() + self.attack_base("CritChance") + on_enemy + malice;
        let inc = self.attack_inc("CritChance") + gear.non_weapon_slots().iter().map(|s| s.inc_crit_chance_pct).sum::<f64>();
        let mut more = self.attack_more("CritChance");
        if supercritical {
            more *= support::SUPERCRITICAL_CHANCE;
        }
        let once = ((base / 100.0) * (1.0 + inc / 100.0).max(0.0) * more + total_on_enemy / 100.0).clamp(0.0, 1.0);
        let lucky = (gear.has_lucky_crit_vs_parried() && parried) || self.db.flag(&self.own_attack, &["CritChanceLucky"]);
        let chance = if lucky { 1.0 - (1.0 - once) * (1.0 - once) } else { once };

        let base_bonus = self.attack_base("CritMultiplier").max(100.0) + gear.sum(|s| s.crit_multi_add_pct);
        let support_inc = if supercritical { support::SUPERCRITICAL_BONUS_PCT } else { 0.0 };
        let bonus_inc = (1.0 + (self.attack_inc("CritMultiplier") + gear.sum(|s| s.crit_multi_inc_pct) + support_inc) / 100.0).max(0.0);
        let bonus_more = self.attack_more("CritMultiplier").max(0.0);
        Crit { chance, multiplier: (1.0 + (base_bonus / 100.0) * bonus_inc * bonus_more).max(1.0) }
    }

    /// Damage multiplier of Culling Strike.
    fn cull(&self, crit: &Crit, speed: &Speed) -> f64 {
        let slots = self.squire.gear.all_slots();
        let threshold = if self.is_boss { values::CULL_BOSS } else { values::CULL };
        let always = slots.iter().any(|s| s.can_cull) || self.db.flag(&self.own_attack, &["CanCull"]);
        let on_crit = slots.iter().any(|s| s.crit_can_cull) || self.db.flag(&self.own_attack, &["CritCanCull"]);
        let always = if always { threshold } else { 0.0 };
        let on_crit = if on_crit && crit.chance > 0.0 {
            threshold * (1.0 - libm::pow(1.0 - crit.chance, speed.aps.max(1.0)))
        } else {
            0.0
        };
        100.0 / (100.0 - always.max(on_crit).clamp(0.0, 99.0))
    }

    /// Level of a socketed attack. The Squire's own weapons and gloves add to it, the player's not.
    fn gem_level(&self, gem: &SquireSocketedGem) -> i32 {
        let gear = &self.squire.gear;
        gem.eff_level as i32 + gear.weapon.melee_skill_levels + gear.weapon2.as_ref().map_or(0, |w| w.melee_skill_levels) + gear.gloves.melee_skill_levels
    }

    fn attack_gem_or_id(&self, name: &str, id: &str) -> Option<&'a SquireSocketedGem> {
        self.squire.socketed_gems.iter().find(|g| !g.is_support && (g.name.eq_ignore_ascii_case(name) || g.effect_id.as_deref() == Some(id)))
    }

    /// Damage per second of the attack the Squire uses: the first known one that is socketed, else
    /// plain weapon hits if no bell is socketed. `scaled` is the damage of a hit of some multiplier.
    fn attack_dps(&self, speed: &Speed, scaled: &dyn Fn(f64) -> f64) -> f64 {
        let ancestral = if self.socketed("ancestral call") && !self.damage_has_source(&["AncestralCall", "Ancestral Call"]) {
            support::ANCESTRAL_CALL
        } else {
            1.0
        };
        if let Some(gem) = self.attack_gem_or_id("Whirling Assault", "WhirlingAssaultPlayer") {
            // Added attack time counts into the weapon's, so attack speed applies to both.
            let time = 1.0 / speed.weapon_aps.max(0.3) + attack::WHIRLING_ASSAULT_ADDED_TIME;
            let hits = attack::WHIRLING_ASSAULT_HITS * speed.mult / time;
            return scaled(attack::whirling_assault(self.gem_level(gem))) * hits * ancestral;
        }
        if let Some(gem) = self.attack_gem("Eviscerate") {
            return scaled(attack::per_level(attack::EVISCERATE, self.gem_level(gem))) * (speed.aps * attack::EVISCERATE_SPEED) * ancestral;
        }
        let (sunder, forge) = (self.attack_gem("Sunder"), self.attack_gem("Molten Forge"));
        if sunder.is_some() || forge.is_some() {
            let mut total = 0.0;
            if let Some(gem) = sunder {
                total += scaled(attack::per_level(attack::SUNDER, self.gem_level(gem))) * (speed.aps * attack::SUNDER_SPEED) * ancestral;
            }
            if let Some(gem) = forge {
                let hits = if sunder.is_some() { attack::MOLTEN_FORGE_HITS_WITH_SUNDER } else { attack::MOLTEN_FORGE_HITS };
                total += scaled(attack::per_level(attack::MOLTEN_FORGE, self.gem_level(gem))) * hits;
            }
            return total;
        }
        if self.attack_gem_or_id("Tempest Bell", "TempestBellPlayer").is_some() {
            return 0.0;
        }
        scaled(1.0) * speed.aps * ancestral
    }

    /// Uptime of the first bell, and what a second one adds. Finality stops the combo that a bell
    /// costs.
    fn bell_uptimes(&self) -> (f64, f64) {
        let weapon = &self.squire.gear.weapon;
        if !weapon.finality_combo_lock {
            return (1.0, 1.0);
        }
        let locked = weapon.finality_sec_per_combo.max(0.1) * attack::BELL_COMBO;
        (round_to(attack::BELL_ACTIVE_S / (attack::BELL_ACTIVE_S + locked), 3), attack::SECOND_BELL_UPTIME)
    }
}
