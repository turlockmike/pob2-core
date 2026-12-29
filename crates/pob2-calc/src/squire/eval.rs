//! Pass 2 of the Squire: attributes, Life and defences, and the damage of its attacks.
//!
//! Every read of the player, the enemy and the minion goes through their `ModDB`, so that a
//! `ReadTrace` has what the result depends on.

use pob2_mods::round::round0;
use pob2_mods::{ActorCtx, KeywordFlags, ModDB, ModFlags, ModKind, QueryConfig};

use super::values::{self, attack, debuff};
use super::{SquireAttack, SquireSetup, SquireSlotStats, SquireSocketedGem};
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

/// A constant stat of a socketed gem.
fn stat(gem: &SquireSocketedGem, id: &str) -> f64 {
    gem.stats.get(id).copied().unwrap_or(0.0)
}

/// A gem the pack does not know hits like the weapon.
fn attack_of(gem: &SquireSocketedGem) -> SquireAttack {
    gem.attack.unwrap_or(SquireAttack { damage: 1.0, speed: 1.0, added_time: 0.0 })
}

impl<'a> Eval<'a> {
    fn new(env: &'a Env<'a>, db: &'a ModDB<'a>, squire: &'a SquireSetup) -> Self {
        let actors = ActorCtx { enemy: Some(&env.enemy), parent: Some(&env.player), player: Some(&env.player), ..Default::default() };
        let own = QueryConfig { actors, ..QueryConfig::new() };
        let wep_l = squire.gear.weapon.base_name.to_ascii_lowercase();
        let wep_flag = if wep_l.contains("dagger") || wep_l.contains("kris") || wep_l.contains("sai") || wep_l.contains("blade") {
            ModFlags::DAGGER
        } else if wep_l.contains("mace") || wep_l.contains("morning star") || wep_l.contains("hammer") || wep_l.contains("maul") || wep_l.contains("club") {
            ModFlags::MACE
        } else if wep_l.contains("sword") || wep_l.contains("rapier") || wep_l.contains("falchion") {
            ModFlags::SWORD
        } else if wep_l.contains("axe") || wep_l.contains("cleaver") {
            ModFlags::AXE
        } else if wep_l.contains("claw") {
            ModFlags::CLAW
        } else {
            ModFlags::STAFF
        };
        let own_attack = QueryConfig {
            flags: ModFlags::ATTACK | ModFlags::MELEE | ModFlags::HIT | wep_flag,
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

    /// Sum of a stat over the socketed supports.
    fn support_sum(&self, stat: &str) -> f64 {
        self.squire.socketed_gems.iter().filter(|g| g.is_support).filter_map(|g| g.stats.get(stat)).sum()
    }

    /// Multiplier of a `+% final` stat of the socketed supports.
    fn support_more(&self, stat: &str) -> f64 {
        self.squire.socketed_gems.iter().filter(|g| g.is_support).filter_map(|g| g.stats.get(stat)).fold(1.0, |more, v| more * (1.0 + v / 100.0))
    }

    /// The minion's `Damage` modifiers have one of these sources with a non-zero numeric value
    /// (ignoring `0.0 MORE Damage` placeholders emitted by `perform::buffs::rage` when configured
    /// `RageStack` is 0).
    fn damage_has_source(&self, needles: &[&str]) -> bool {
        needles.iter().any(|n| {
            self.db
                .mods("Damage")
                .iter()
                .any(|m| m.source_label.as_deref().is_some_and(|s| s.contains(n)) && m.number().unwrap_or(0.0).abs() > 1e-9)
        })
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
        let life = round0((values::base_life(&env.game.minion.ally_life, level) + gear.sum(|s| s.life) + str_life) * (1.0 + life_inc / 100.0).max(0.0) * life_more);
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

    fn offence(&self, [str, dex, int]: [f64; 3], out: &mut Output) {
        let base = self.base_damage(str, int);
        let increased = self.increased(str);
        let hit = self.with_gains(&base);
        let taken = self.enemy_taken();
        // More damage of the elements. Fire Attunement takes from two of them.
        let elemental = self.support_more("support_attack_skills_elemental_damage_+%_final");
        let cold_lightning = elemental * self.support_more("support_cold_and_lightning_damage_+%_final");
        let to = &taken.by_type;
        // One hit of 100% weapon damage, ahead of increases, more and critical hits.
        let mitigated = (hit.phys * to.phys
            + hit.fire * to.fire * increased.fire * elemental
            + (hit.cold * to.cold * increased.cold + hit.lightning * to.lightning * increased.lightning) * cold_lightning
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
            // An ailment on the bell adds its own element: the average of the three.
            let gained = attack::BELL_AILMENTS * stat(gem, "tempest_bell_physical_damage_%_as_elemental_per_ailment") / 100.0;
            let avg_taken = (to.fire * elemental + to.cold * cold_lightning + to.lightning * cold_lightning) / 3.0;
            let as_elemental = hit.phys * gained * avg_taken * taken.parry;
            let mult = attack_of(gem).damage * (1.0 + attack::BELL_MORE_PER_QUALITY * gem.quality as f64);
            let per_second = 1000.0 / stat(gem, values::BELL_COOLDOWN_STAT).max(1.0);
            (mitigated + as_elemental) * mult * increased.factor * more * crit_factor * per_second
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
    fn base_damage(&self, str: f64, int: f64) -> ByType {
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
        // Hand of Wisdom and Action (flat Lightning per Int).
        let per_int = gear
            .all_slots()
            .iter()
            .filter(|s| s.light_per_int_max > 0.0 && s.light_per_int_step > 0.0)
            .map(|s| libm::floor(int / s.light_per_int_step) * midpoint((s.light_per_int_min, s.light_per_int_max)))
            .sum::<f64>();
        // Abyssus (flat Phys per Rage when Squire has Rage).
        let has_rage = self.damage_has_source(&["Rage"]) || self.has_external_rage_source();
        let eff_rage = if has_rage { values::MAX_RAGE + gear.sum(|s| s.max_rage_add) } else { 0.0 };
        let per_rage_phys = if eff_rage > 0.0 {
            gear.all_slots()
                .iter()
                .filter(|s| s.phys_per_rage_max > 0.0)
                .map(|s| eff_rage * midpoint((s.phys_per_rage_min, s.phys_per_rage_max)))
                .sum::<f64>()
        } else {
            0.0
        };
        // Heft raises the maximum only.
        let heft = self.support_more("support_heft_maximum_physical_damage_+%_final") - 1.0;
        let heft = if heft == 0.0 {
            0.0
        } else {
            heft * (weapons(|s| (0.0, s.phys_max)) + others(|s| (0.0, s.flat_phys_max)) + midpoint((0.0, self.attack_base("PhysicalMax"))))
        };
        ByType {
            phys: weapons(|s| (s.phys_min, s.phys_max)) + others(|s| (s.flat_phys_min, s.flat_phys_max)) + added("PhysicalMin", "PhysicalMax") + per_rage_phys + heft,
            fire: weapons(|s| (s.fire_min, s.fire_max)) + others(|s| (s.flat_fire_min, s.flat_fire_max)) + per_str + added("FireMin", "FireMax"),
            cold: weapons(|s| (s.cold_min, s.cold_max)) + others(|s| (s.flat_cold_min, s.flat_cold_max)) + added("ColdMin", "ColdMax"),
            lightning: weapons(|s| (s.lightning_min, s.lightning_max))
                + others(|s| (s.flat_lightning_min, s.flat_lightning_max))
                + per_int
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
        let phys_as = |to: &str| self.attack_base(&format!("PhysicalDamageGainAs{to}")) / 100.0;
        let as_chaos = |from: &str| {
            let of_supports = self.support_sum(&format!("non_skill_base_{}_damage_%_to_gain_as_chaos", from.to_ascii_lowercase()));
            (self.attack_base(&format!("{from}DamageGainAsChaos")) + of_supports) / 100.0
        };
        let all_as = |to: &str, of_gear: fn(&SquireSlotStats) -> f64, more: f64| (self.attack_base(&format!("DamageGainAs{to}")) + gear.sum(of_gear) + more) / 100.0;
        let per_rune = gear.sum(|s| s.gain_as_extra_rand_per_rune_pct) * gear.sum(|s| s.socketed_rune_count as f64);

        // All damage but Chaos.
        let all = base.phys + (base.fire + base.cold + base.lightning);
        let random = (base.phys * phys_as("Random") + all * all_as("Random", |s| s.gain_as_extra_rand_pct, per_rune)) / 3.0;
        ByType {
            phys: base.phys,
            fire: base.fire
                + base.phys * phys_as("Fire")
                + all * all_as("Fire", |s| s.gain_as_extra_fire_pct, self.support_sum("non_skill_base_all_damage_%_to_gain_as_fire"))
                + random,
            cold: base.cold + base.phys * phys_as("Cold") + all * all_as("Cold", |s| s.gain_as_extra_cold_pct, 0.0) + random,
            lightning: base.lightning + base.phys * phys_as("Lightning") + all * all_as("Lightning", |s| s.gain_as_extra_light_pct, 0.0) + random,
            chaos: base.chaos
                + base.phys * as_chaos("Physical")
                + base.fire * as_chaos("Fire")
                + base.cold * as_chaos("Cold")
                + base.lightning * as_chaos("Lightning")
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
        // Doryani's Prototype ("Enemies in your Presence have Lightning Resistance equal to yours")
        // overrides the enemy's resistance with the player's uncapped resistance before Sacred Flame's
        // lowest-resistance check or Rakiata's Flow inversion.
        let ele_resist = |stat: &str, eq_flag: &str| {
            if env.flag(&[eq_flag]) || enemy.flag(&self.enemy, &[eq_flag]) {
                env.output.num(stat)
            } else {
                resist(&[stat, "ElementalResist"])
            }
        };
        let invert = self.socketed("rakiata's flow");
        let use_lowest = self.db.flag(&self.own_attack, &["ElementalDamageUsesLowestResistance"])
            || env.flag(&["ElementalDamageUsesLowestResistance"])
            || enemy.flag(&self.enemy, &["ElementalDamageUsesLowestResistance"]);
        let fire_res = ele_resist("FireResist", "EnemyFireResistEqualToYours");
        let cold_res = ele_resist("ColdResist", "EnemyColdResistEqualToYours");
        let light_res = ele_resist("LightningResist", "EnemyLightningResistEqualToYours");
        let lowest_ele = fire_res.min(cold_res).min(light_res);
        let elemental = |res: f64| {
            let eff = if use_lowest { lowest_ele } else { res };
            (1.0 - if invert { -eff } else { eff } / 100.0).max(0.0)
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
                fire: elemental(fire_res) * taken("FireDamageTaken"),
                cold: elemental(cold_res) * taken("ColdDamageTaken"),
                lightning: elemental(light_res) * taken("LightningDamageTaken"),
                chaos,
            },
            parried,
            parry,
        }
    }

    /// True when the Squire can generate/sustain Rage from supports, gear, Companion Presence
    /// (`Idol of Silk`), or Ally Presence Rage regen (`Bloodvial of Komaki` / `Warlord Berserker`,
    /// gated by `Condition:GainedRageRecently` and `!SelfAurasCannotAffectAllies`).
    fn has_external_rage_source(&self) -> bool {
        self.socketed("rage")
            || self.env.sum(ModKind::Base, &["CompanionRageOnHit"]) > 0.0
            || (!self.env.flag(&["SelfAurasCannotAffectAllies"]) && self.env.sum(ModKind::Base, &["AllyRageRegen"]) > 0.0)
            || self.squire.gear.all_slots().iter().any(|s| s.has_rage_on_hit)
    }

    /// More damage of the minion's modifiers, the skills in use, Rage and socketed supports. A
    /// support whose effect is among the minion's modifiers (Feeding Frenzy always is) is not counted
    /// again.
    fn more_damage(&self) -> f64 {
        let mut more = self.attack_more("Damage");
        let attacks = self.squire.socketed_gems.iter().filter(|g| !g.is_support).count().min(values::MORE_PER_SKILL_LIMIT);
        let per_attack = self.squire.stats.get("dynamic_minion_skills_used_in_8_seconds_damage_+%_final").copied().unwrap_or(0.0);
        more *= 1.0 + per_attack / 100.0 * attacks as f64;
        let counted_rage = self.damage_has_source(&["Rage"]);
        let extra_rage = self.squire.gear.sum(|s| s.max_rage_add);
        let rage = 1.0 + (values::MAX_RAGE + extra_rage) / 100.0;
        if !counted_rage && self.has_external_rage_source() {
            more *= rage;
        } else if counted_rage && extra_rage > 0.0 {
            more *= rage / (1.0 + values::MAX_RAGE / 100.0);
        }
        // A boss counts as isolated.
        if self.is_boss && !self.damage_has_source(&["Vorana"]) {
            more *= self.support_more("support_voranas_siege_hit_damage_+%_final_vs_isolated_enemies");
        }
        // The Squire fights next to its target.
        if !self.damage_has_source(&["CloseCombat", "Close Combat"]) {
            more *= self.support_more("support_close_combat_attack_damage_+%_final_from_distance");
        }
        if !self.damage_has_source(&["ConcentratedArea", "Concentrated Area"]) {
            more *= self.support_more("support_area_concentrate_area_damage_+%_final");
        }
        if !self.damage_has_source(&["Momentum"]) {
            more *= 1.0 + (self.support_more("support_momnetum_damage_+%_final_with_momentum") - 1.0) * values::MOMENTUM_UPTIME;
        }
        more
    }

    fn speed(&self, dex: f64) -> Speed {
        let gear = &self.squire.gear;
        let corrupted = gear.all_slots().iter().filter(|s| s.corrupted).count() as f64;
        let of_gear: f64 = gear.non_weapon_slots().iter().map(|s| s.inc_attack_speed_pct + s.inc_speed_per_corrupted_item_pct * corrupted).sum();
        // Pillar of the Caged God + Hand of Wisdom and Action (AS per Dex).
        let of_dex = if gear.pillar_pct_per_str() > 0.0 { dex / 10.0 } else { 0.0 }
            + gear
                .all_slots()
                .iter()
                .filter(|s| s.inc_as_per_dex_pct > 0.0 && s.inc_as_per_dex_step > 0.0)
                .map(|s| libm::floor(dex / s.inc_as_per_dex_step) * s.inc_as_per_dex_pct)
                .sum::<f64>();
        // The Master's Reach (Soul Eater): conservative 20 stacks x 5% Skill Speed = +100% inc speed.
        let of_soul_eater = if gear.all_slots().iter().any(|s| s.has_soul_eater) { 100.0 } else { 0.0 };
        let inc = self.attack_inc("Speed") + of_gear + of_dex + of_soul_eater + self.support_sum("attack_speed_+%");

        let main = if gear.weapon.aps > 0.0 { gear.weapon.aps } else { 1.40 };
        let weapon_aps = gear.weapon2.as_ref().map_or(main, |w| 0.5 * (main + if w.aps > 0.0 { w.aps } else { main }));
        let mult = (1.0 + inc / 100.0).max(0.1) * self.attack_more("Speed");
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
        let on_enemy = enemy.sum(ModKind::Base, &self.enemy_hit, &["SelfCritChance"]);
        let total_on_enemy = enemy.sum(ModKind::Base, &self.enemy_hit, &["SelfTotalCritChance"]);
        let malice = if self.squire.debuffs.malice && on_enemy <= 0.0 && total_on_enemy <= 0.0 { debuff::MALICE_CRIT } else { 0.0 };
        let base = self.weapon_crit() + self.attack_base("CritChance") + on_enemy + malice;
        let inc = self.attack_inc("CritChance") + gear.non_weapon_slots().iter().map(|s| s.inc_crit_chance_pct).sum::<f64>();
        let more = self.attack_more("CritChance") * self.support_more("support_critical_damage_critical_strike_chance_+%_final");
        let once = ((base / 100.0) * (1.0 + inc / 100.0).max(0.0) * more + total_on_enemy / 100.0).clamp(0.0, 1.0);
        let lucky = (gear.has_lucky_crit_vs_parried() && parried) || self.db.flag(&self.own_attack, &["CritChanceLucky"]);
        let chance = if lucky { 1.0 - (1.0 - once) * (1.0 - once) } else { once };

        let base_bonus = self.attack_base("CritMultiplier").max(100.0) + gear.sum(|s| s.crit_multi_add_pct);
        let support_inc = self.support_sum("base_critical_strike_multiplier_+");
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

    fn attack_gem_or_id(&self, name: &str, id: &str) -> Option<&'a SquireSocketedGem> {
        self.squire.socketed_gems.iter().find(|g| !g.is_support && (g.name.eq_ignore_ascii_case(name) || g.effect_id.as_deref() == Some(id)))
    }

    /// Damage per second of the attack the Squire uses: the first known one that is socketed, else
    /// plain weapon hits if no bell is socketed. `scaled` is the damage of a hit of some multiplier.
    fn attack_dps(&self, speed: &Speed, scaled: &dyn Fn(f64) -> f64) -> f64 {
        let ancestral = if self.socketed("ancestral call") && !self.damage_has_source(&["AncestralCall", "Ancestral Call"]) {
            values::ANCESTRAL_CALL
        } else {
            1.0
        };
        // Some attacks deal less damage with two weapons.
        let dual_wielding = self.squire.gear.weapon2.is_some();
        let hit = |gem: &SquireSocketedGem| {
            let dual = if dual_wielding { 1.0 + stat(gem, "active_skill_damage_+%_final_while_dual_wielding") / 100.0 } else { 1.0 };
            scaled(attack_of(gem).damage * dual)
        };
        // Added attack time counts into the weapon's, so attack speed applies to both.
        let uses_per_second = |gem: &SquireSocketedGem| {
            let a = attack_of(gem);
            speed.mult / (1.0 / (speed.weapon_aps.max(0.3) * a.speed) + a.added_time)
        };
        if let Some(gem) = self.attack_gem_or_id("Whirling Assault", "WhirlingAssaultPlayer") {
            return hit(gem) * (attack::WHIRLING_ASSAULT_HITS * uses_per_second(gem)) * ancestral;
        }
        if let Some(gem) = self.attack_gem("Eviscerate") {
            return hit(gem) * uses_per_second(gem) * ancestral;
        }
        let (sunder, forge) = (self.attack_gem("Sunder"), self.attack_gem("Molten Forge"));
        if sunder.is_some() || forge.is_some() {
            let of_sunder = sunder.map_or(0.0, |gem| hit(gem) * uses_per_second(gem) * ancestral);
            let forge_hits = if sunder.is_some() { attack::MOLTEN_FORGE_HITS_WITH_SUNDER } else { attack::MOLTEN_FORGE_HITS };
            return of_sunder + forge.map_or(0.0, |gem| hit(gem) * forge_hits);
        }
        // Generic PoE2 1.0 melee attack dispatch (e.g. 4-skill Dagger Squire: Shroud, Blade of
        // Night, Viper Strike, Viper's Bite, Shadow Extraction, or Shattering Palm): average DPS
        // across all socketed non-Bell attack skills using their exact pack multipliers & timings.
        let generic_attacks: Vec<&SquireSocketedGem> = self
            .squire
            .socketed_gems
            .iter()
            .filter(|g| !g.is_support && g.attack.is_some() && !g.name.eq_ignore_ascii_case("Tempest Bell") && g.effect_id.as_deref() != Some("TempestBellPlayer"))
            .collect();
        if !generic_attacks.is_empty() {
            let sum_dps: f64 = generic_attacks.iter().map(|gem| hit(gem) * uses_per_second(gem) * ancestral).sum();
            return sum_dps / generic_attacks.len() as f64;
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
