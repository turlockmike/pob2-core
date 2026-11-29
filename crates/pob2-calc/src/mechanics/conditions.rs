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
//!   `ArmourFullyBroken`, `BannerActive` ⇐ `BannerPlanted`, `Parrying` ⇐ `ParryActive`,
//!   `EnemyParried` ⇐ `ParriedRecently`;
//! - **config-derived multipliers / conditions** — `Multiplier:MissingManaPercent` = 100 −
//!   "Current Mana %", `Multiplier:MissingUnreservedLifePercent` = 65 on Low Life (35% life),
//!   plus the PoE2-native config vars below for state PoB2 has no option for (Archon buffs,
//!   Volatility stacks, Undead minion count, Invocation-cast spells).
//!
//! None of these vars occur in PoB2's own mod data, so PoB2-parsed builds are unaffected
//! (divergence `beyond_pob.poe2_condition_wiring` covers lines only the extensions parse).

use pob2_mods::{Mod, ModKind, Tag, TagKind};

use crate::config::ConfigContext;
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
/// Low Life threshold at 0.5.5 ("Low Life: 35% or less of maximum Life").
pub const LOW_LIFE_PERCENT: f64 = 35.0;

/// The PoE2-native config vars this module reads (not in PoB2's config schema).
pub const NATIVE_CONFIG_VARS: &[&str] = &[CFG_ARCHON_BUFF, CFG_INVOCATION_SPELL, CFG_VOLATILITY, CFG_UNDEAD_MINION, CFG_MISSING_UNRESERVED_LIFE];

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
    ("Parrying", "player", "ParryActive"),
    ("EnemyParried", "player", "ParriedRecently"),
];

// @spec CAP-08#6.1
fn sourced(m: Mod) -> Mod {
    label(m, "PoE2 0.5.5 condition wiring")
}

/// The lazy alias FLAG mods of [`CONDITION_ALIASES`].
// @spec CAP-08#6.1, CAP-03#4.2
pub fn alias_mods() -> Vec<Mod> {
    CONDITION_ALIASES
        .iter()
        .map(|(alias, actor, var)| {
            let gate = if *actor == "player" { Tag::condition(var) } else { Tag::new(TagKind::ActorCondition).with("actor", *actor).with("var", *var) };
            sourced(Mod::flag(&format!("Condition:{alias}")).tag(gate))
        })
        .collect()
}

/// The config-derived condition and multiplier mods.
// @spec CAP-08#6.1, CAP-10#6.7
pub fn config_mods(config: &ConfigContext) -> Vec<Mod> {
    let mut out = Vec::new();
    for (var, cond) in [(CFG_ARCHON_BUFF, "ArchonBuff"), (CFG_INVOCATION_SPELL, "InvocationSpell")] {
        if config.flag(var) {
            out.push(sourced(Mod::flag(&format!("Condition:{cond}"))));
        }
    }
    let missing_mana = missing_percent(config.number("multiplierCurrentManaPercentage"));
    let missing_life = config.number(CFG_MISSING_UNRESERVED_LIFE).unwrap_or(if config.flag("conditionLowLife") { 100.0 - LOW_LIFE_PERCENT } else { 0.0 });
    for (name, v) in [
        ("MissingManaPercent", missing_mana),
        ("MissingUnreservedLifePercent", missing_life.clamp(0.0, 100.0)),
        ("Volatility", config.number(CFG_VOLATILITY).unwrap_or(0.0).max(0.0)),
        ("UndeadMinion", config.number(CFG_UNDEAD_MINION).unwrap_or(0.0).max(0.0)),
    ] {
        if v > 0.0 {
            out.push(sourced(Mod::num(&format!("Multiplier:{name}"), ModKind::Base, v)));
        }
    }
    out
}

/// `100 − current %`, clamped to 0..100 (no configured value = full pool).
// @spec CAP-08#6.1
pub fn missing_percent(current: Option<f64>) -> f64 {
    (100.0 - current.unwrap_or(100.0)).clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-08#6.1
    #[test]
    fn missing_percent_reads_the_current_pool_percentage() {
        assert_eq!(missing_percent(None), 0.0);
        assert_eq!(missing_percent(Some(40.0)), 60.0);
        assert_eq!(missing_percent(Some(150.0)), 0.0);
    }

    // @spec CAP-08#6.1
    #[test]
    fn every_alias_is_a_gated_condition_flag() {
        let mods = alias_mods();
        assert_eq!(mods.len(), CONDITION_ALIASES.len());
        assert!(mods.iter().all(|m| m.name.starts_with("Condition:") && m.tags.len() == 1));
    }
}
