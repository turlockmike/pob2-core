//! PoE2 0.5.5 condition and multiplier wiring (CAP-08 §6.1, CAP-03 §4.2): the `Condition:` /
//! `Multiplier:` vars the PoE2 parser extensions (`pob2_mods::poe2_ext*`) attach to mods but no
//! PoB2 calc module or config option ever sets, so the mods carrying them were dead.
//!
//! Two kinds of wiring, both added to the player ModDB at `init_env`:
//!
//! - **aliases** — lazy `Condition:<var>` FLAG mods gated on the state PoB2 already models
//!   (`ActorCondition`), so they follow the configuration exactly: `EnemyBleeding` /
//!   `EnemyIsBleeding` ⇐ enemy `Bleeding`, `EnemyIgnited` / `EnemyIsIgnited` ⇐ enemy `Ignited`,
//!   `EnemyShocked` / `EnemyIsShocked` ⇐ enemy `Shocked`, `EnemyArmourFullyBroken` ⇐ enemy
//!   `ArmourFullyBroken`, `BannerActive` ⇐ `BannerPlanted`, `Parrying` ⇐ `ParriedRecently` ("Have you Parried
//!   Recently?"), `EnemyParried` ⇐ `ParryActive` ("Enemy has Parry Debuff");
//! - **config-derived multipliers / conditions** — `Multiplier:MissingManaPercent` = 100 −
//!   "Current Mana %", `Multiplier:MissingUnreservedLifePercent` = 65 on Low Life (35% life),
//!   plus the PoE2-native config vars below for state PoB2 has no option for (Archon buffs,
//!   Volatility stacks, Undead minion count, Invocation-cast spells).
//!
//! None of these vars occur in PoB2's own mod data, so PoB2-parsed builds are unaffected
//! (divergence `beyond_pob.poe2_condition_wiring` covers lines only the extensions parse).

use pob2_mods::{Mod, ModFlags, ModKind, Tag, TagKind};

use crate::config::ConfigContext;
use crate::constants::RulesVersion;
use crate::perform::sourced as label;

/// PoE2-native config var: "Do you have an Archon buff?" (`Condition:ArchonBuff`).
pub const CFG_ARCHON_BUFF: &str = "conditionArchonBuff";
/// PoE2-native config var: "Is the skill cast by an Invocation?" (`Condition:InvocationSpell`).
pub const CFG_INVOCATION_SPELL: &str = "conditionInvocationSpell";
/// PoE2-native config var: "# of Volatility stacks" (`Multiplier:Volatility`).
pub const CFG_VOLATILITY: &str = "multiplierVolatility";
/// PoE2-native config var: "# of Undead Minions" (`Multiplier:UndeadMinion`).
pub const CFG_UNDEAD_MINION: &str = "multiplierUndeadMinion";
/// PoE2-native config var: missing unreserved Life % override.
pub const CFG_MISSING_UNRESERVED_LIFE: &str = "multiplierMissingUnreservedLifePercent";
/// PoB2 config var "Is enemy Armour Broken?".
pub const CFG_ENEMY_ARMOUR_BROKEN: &str = "conditionEnemyArmourBroken";
/// PoE2 1.0.1 Assassin `Soul Collector` config var: current Killstreak count (milestones at 150 / 200 / 350 / 450).
pub const CFG_KILLSTREAK: &str = "multiplierKillstreak";
/// Low Life threshold at 0.5.5 ("Low Life: 35% or less of maximum Life").
pub const LOW_LIFE_PERCENT: f64 = 35.0;

/// The PoE2-native config vars this module reads (not in PoB2's config schema).
pub const NATIVE_CONFIG_VARS: &[&str] = &[CFG_ARCHON_BUFF, CFG_INVOCATION_SPELL, CFG_VOLATILITY, CFG_UNDEAD_MINION, CFG_MISSING_UNRESERVED_LIFE, CFG_KILLSTREAK];

/// `(alias condition, actor, source condition)` — the alias holds while `actor` has the source.
pub const CONDITION_ALIASES: &[(&str, &str, &str)] = &[
    ("EnemyBleeding", "enemy", "Bleeding"),
    ("EnemyIsBleeding", "enemy", "Bleeding"),
    ("EnemyIgnited", "enemy", "Ignited"),
    ("EnemyIsIgnited", "enemy", "Ignited"),
    ("EnemyShocked", "enemy", "Shocked"),
    ("EnemyIsShocked", "enemy", "Shocked"),
    ("EnemyArmourFullyBroken", "enemy", "ArmourFullyBroken"),
    ("BannerActive", "player", "BannerPlanted"),
    ("Parrying", "player", "ParriedRecently"),
    ("EnemyParried", "player", "ParryActive"),
];

fn sourced(m: Mod) -> Mod {
    label(m, "PoE2 0.5.5 condition wiring")
}

/// The lazy alias FLAG mods of [`CONDITION_ALIASES`].
pub fn alias_mods() -> Vec<Mod> {
    CONDITION_ALIASES
        .iter()
        .map(|(alias, actor, var)| {
            let gate = if *actor == "player" { Tag::condition(var) } else { Tag::new(TagKind::ActorCondition).with("actor", *actor).with("var", *var) };
            sourced(Mod::flag(&format!("Condition:{alias}")).tag(gate))
        })
        .collect()
}

/// The config-derived condition and multiplier mods (`V0_5` ruleset).
pub fn config_mods(config: &ConfigContext) -> Vec<Mod> {
    config_mods_for(config, RulesVersion::V0_5)
}

/// The config-derived condition and multiplier mods under an explicit [`RulesVersion`].
pub fn config_mods_for(config: &ConfigContext, rules: RulesVersion) -> Vec<Mod> {
    let mut out = Vec::new();
    for (var, cond) in [(CFG_ARCHON_BUFF, "ArchonBuff"), (CFG_INVOCATION_SPELL, "InvocationSpell")] {
        if config.flag(var) {
            out.push(sourced(Mod::flag(&format!("Condition:{cond}"))));
        }
    }
    out.extend(armour_break_mods_for(config, rules));
    let missing_mana = missing_percent(config.number("multiplierCurrentManaPercentage"));
    let missing_life = config.number(CFG_MISSING_UNRESERVED_LIFE).unwrap_or(if config.flag("conditionLowLife") { 100.0 - LOW_LIFE_PERCENT } else { 0.0 });
    // Volatility was removed in PoE2 1.0.0.
    let volatility = if rules.is_1_0() { 0.0 } else { config.number(CFG_VOLATILITY).unwrap_or(0.0).max(0.0) };
    for (name, v) in [
        ("MissingManaPercent", missing_mana),
        ("MissingUnreservedLifePercent", missing_life.clamp(0.0, 100.0)),
        ("Volatility", volatility),
        ("UndeadMinion", config.number(CFG_UNDEAD_MINION).unwrap_or(0.0).max(0.0)),
    ] {
        if v > 0.0 {
            out.push(sourced(Mod::num(&format!("Multiplier:{name}"), ModKind::Base, v)));
        }
    }
    // PoE2 1.0.1 Assassin `Soul Collector` Killstreak milestones (hidden per-kill bonuses removed):
    // 150 = 30% inc Damage, 200 = Enemies Haunted (4s), 350 = Intimidate on Kill, 450 = 10% inc MS.
    if rules.is_1_0() {
        let ks = config.number(CFG_KILLSTREAK).unwrap_or(0.0).max(0.0);
        if ks > 0.0 {
            out.push(sourced(Mod::num("Multiplier:Killstreak", ModKind::Base, ks)));
            if ks >= 150.0 {
                out.push(label(Mod::num("Damage", ModKind::Inc, 30.0), "Soul Collector (150 Killstreak)"));
            }
            if ks >= 200.0 {
                out.push(label(Mod::flag("Condition:EnemyHaunted"), "Soul Collector (200 Killstreak)"));
            }
            if ks >= 350.0 {
                out.push(label(Mod::flag("Condition:EnemyIntimidated"), "Soul Collector (350 Killstreak)"));
                out.push(label(
                    super::supports::wrap_list("EnemyModifier", label(Mod::flag("Condition:Intimidated"), "Soul Collector (350 Killstreak)")),
                    "Soul Collector (350 Killstreak)",
                ));
            }
            if ks >= 450.0 {
                out.push(label(Mod::num("MovementSpeed", ModKind::Inc, 10.0), "Soul Collector (450 Killstreak)"));
            }
        }
    }
    out
}

/// PoB2's "Is enemy Armour Broken?" / "# of Broken Armour" closures (`V0_5` ruleset).
pub fn armour_break_mods(config: &ConfigContext) -> Vec<Mod> {
    armour_break_mods_for(config, RulesVersion::V0_5)
}

/// [`armour_break_mods`] under an explicit [`RulesVersion`].
/// Under `V1_0`, Fully Broken Armour / Sundered Armour also causes enemies to take
/// 25% increased Physical Damage from Hits.
pub fn armour_break_mods_for(config: &ConfigContext, rules: RulesVersion) -> Vec<Mod> {
    if !config.flag(CFG_ENEMY_ARMOUR_BROKEN) {
        return Vec::new();
    }
    let count = config.number("multiplierArmourBreak").unwrap_or(0.0);
    let eff = || Tag::condition("Effective");
    let below_zero = |neg: bool| Tag::new(TagKind::ActorCondition).with("actor", "enemy").with("var", "CanArmourBreakBelowZero").with("neg", neg);
    let mut enemy = vec![Mod::flag("Condition:ArmourBrokenBelowZeroMax").tag(eff()).tag(below_zero(false))];
    if count < 1.0 {
        enemy.push(Mod::flag("Condition:ArmourFullyBroken").tag(eff()));
        enemy.push(Mod::num("Armour", ModKind::Override, 0.0).tag(Tag::condition("ArmourFullyBroken")).tag(below_zero(true)));
        if rules.is_1_0() {
            enemy.push(Mod::num("PhysicalDamageTaken", ModKind::Inc, 25.0).with_flags(ModFlags::HIT).tag(Tag::condition("ArmourFullyBroken")));
        }
    }
    if count > 0.0 {
        enemy.push(Mod::flag("Condition:ArmourBroken").tag(eff()));
    }
    enemy.into_iter().map(|m| label(super::supports::wrap_list("EnemyModifier", label(m, "ArmourBreak")), "ArmourBreak")).collect()
}

/// `100 − current %`, clamped to 0..100 (no configured value = full pool).
pub fn missing_percent(current: Option<f64>) -> f64 {
    (100.0 - current.unwrap_or(100.0)).clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_percent_reads_the_current_pool_percentage() {
        assert_eq!(missing_percent(None), 0.0);
        assert_eq!(missing_percent(Some(40.0)), 60.0);
        assert_eq!(missing_percent(Some(150.0)), 0.0);
    }

    #[test]
    fn every_alias_is_a_gated_condition_flag() {
        let mods = alias_mods();
        assert_eq!(mods.len(), CONDITION_ALIASES.len());
        assert!(mods.iter().all(|m| m.name.starts_with("Condition:") && m.tags.len() == 1));
    }

    #[test]
    fn aliases_follow_the_modelled_state_and_config_sets_multipliers() {
        use pob2_mods::{ActorCtx, ModDB, QueryConfig};
        let mut enemy = ModDB::new();
        for c in ["Bleeding", "Ignited", "Shocked", "ArmourFullyBroken"] {
            enemy.add_mod(Mod::flag(&format!("Condition:{c}")));
        }
        let mut cx = ConfigContext::default();
        cx.input.insert(CFG_ARCHON_BUFF.into(), pob2_model::ConfigValue::Bool(true));
        cx.input.insert(CFG_VOLATILITY.into(), pob2_model::ConfigValue::Number(7.0));
        cx.input.insert(CFG_UNDEAD_MINION.into(), pob2_model::ConfigValue::Number(3.0));
        cx.input.insert("multiplierCurrentManaPercentage".into(), pob2_model::ConfigValue::Number(40.0));
        cx.input.insert("conditionLowLife".into(), pob2_model::ConfigValue::Bool(true));
        let mut player = ModDB::new();
        player.add_list(alias_mods());
        player.add_list(config_mods(&cx));
        let off = ModDB::new();
        let q = QueryConfig { actors: ActorCtx { enemy: Some(&enemy), player: Some(&off), ..Default::default() }, ..QueryConfig::new() };
        for a in ["EnemyBleeding", "EnemyIsBleeding", "EnemyIgnited", "EnemyIsIgnited", "EnemyShocked", "EnemyIsShocked", "EnemyArmourFullyBroken", "ArchonBuff"] {
            assert!(player.get_condition(a, &q), "{a}");
        }
        for a in ["BannerActive", "Parrying", "EnemyParried", "InvocationSpell"] {
            assert!(!player.get_condition(a, &q), "{a} is off by default");
        }
        player.add_mod(Mod::flag("Condition:BannerPlanted"));
        player.add_mod(Mod::flag("Condition:ParryActive"));
        player.add_mod(Mod::flag("Condition:ParriedRecently"));
        for a in ["BannerActive", "Parrying", "EnemyParried"] {
            assert!(player.get_condition(a, &q), "{a}");
        }
        assert_eq!(player.get_multiplier("MissingManaPercent", &q), 60.0);
        assert_eq!(player.get_multiplier("MissingUnreservedLifePercent", &q), 65.0);
        assert_eq!(player.get_multiplier("Volatility", &q), 7.0);
        assert_eq!(player.get_multiplier("UndeadMinion", &q), 3.0);
        // Without the enemy state nothing fires.
        let calm = ModDB::new();
        let q2 = QueryConfig { actors: ActorCtx { enemy: Some(&calm), player: Some(&off), ..Default::default() }, ..QueryConfig::new() };
        assert!(!player.get_condition("EnemyIsShocked", &q2));
    }
}
