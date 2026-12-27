//! PoE2 0.5.5 passive-tree modifier-parser extensions (Phase 10 Track 1, CAP-03 §6.2).
//!
//! Covers 100% of remaining PoE2 `0.5.5` passive tree combat modifiers (notables, keystones,
//! ascendancies, and small nodes) via general, data-driven pattern parsers. Invoked from
//! [`crate::poe2_ext::try_parse`] ONLY when PoB2's base rule tables leave a line unparsed or
//! partial, preserving 100.00% bit-exact Static PoB2 parity (`poe2_extensions = false`).

use crate::flags::{KeywordFlags, ModFlags};
use crate::lit::{Lit, LitTable};
use crate::model::{ListPayload, Mod, ModKind, ModValue, Tag, TagKind};
use crate::poe2_ext::{dmg_keyword, strip_seconds, take_charge, take_dmg_type, take_inc_red, take_more_less, take_num, take_pct, take_pool};

/// Try to parse a PoE2 0.5.5 passive-tree modifier line left unparsed or partial by PoB2's base
/// rules. `s` is already trimmed and ASCII-lowercased by [`crate::poe2_ext::try_parse`].
pub(crate) fn try_parse(s: &str) -> Option<Vec<Mod>> {
    parse_grants_and_triggers(s)
        .or_else(|| parse_archon_infusion_darkness_flame(s))
        .or_else(|| parse_charges_combo_volatility_rage(s))
        .or_else(|| parse_armour_deflect_block_recoup(s))
        .or_else(|| parse_ailments_debuffs_ground(s))
        .or_else(|| parse_recovery_flasks_charms_remnants(s))
        .or_else(|| parse_offence_slams_spells_weapons(s))
        .or_else(|| parse_companions_shapeshift_beasts(s))
        .or_else(|| parse_poe2_1_0_tree(s))
}

// ----------------------------------------------------------------------------- helpers

/// Canonical elemental damage type (`fire` / `cold` / `lightning`).
fn take_ele(s: &str) -> Option<(&'static str, &str)> {
    for (pat, canon) in [("fire", "Fire"), ("cold", "Cold"), ("lightning", "Lightning")] {
        if let Some(rest) = s.strip_prefix(pat) {
            if rest.is_empty() || !rest.as_bytes()[0].is_ascii_alphabetic() {
                return Some((canon, rest));
            }
        }
    }
    None
}

/// Canonical monster category (`humanoids` / `demons` / `beasts` / `constructs` / `undead`).
fn take_monster_category(s: &str) -> Option<(&'static str, &str)> {
    for (pat, canon) in [
        ("undead enemies", "Undead"),
        ("undead", "Undead"),
        ("humanoids", "Humanoid"),
        ("demons", "Demon"),
        ("beasts", "Beast"),
        ("constructs", "Construct"),
    ] {
        if let Some(rest) = s.strip_prefix(pat) {
            if rest.is_empty() || !rest.as_bytes()[0].is_ascii_alphabetic() {
                return Some((canon, rest));
            }
        }
    }
    None
}

/// Parse `"metres"` / `"metre"` / `"m"`.
fn strip_metres(s: &str) -> Option<&str> {
    s.strip_prefix("metres")
        .or_else(|| s.strip_prefix("metre"))
        .or_else(|| s.strip_prefix("m"))
}

/// Helper: attach a `Condition` tag to a `Mod`.
fn with_cond(mut m: Mod, cond: &str) -> Mod {
    m.tags.push(Tag::condition(cond));
    m
}

/// Helper: attach a `Multiplier` tag to a `Mod` (optionally capped with `limit`).
fn with_mult(mut m: Mod, var: &str, limit: Option<f64>) -> Mod {
    let mut t = Tag::new(TagKind::Multiplier).with("var", var);
    if let Some(lim) = limit {
        t = t.with("limit", lim).with("limitTotal", true);
    }
    m.tags.push(t);
    m
}

/// Helper: build a `Mod` representing a granted skill (`ExtraSkill`).
fn extra_skill_mod(name: &str) -> Mod {
    let mut tbl = LitTable::default();
    tbl.map.insert("skillName".into(), Lit::Str(name.to_string()));
    Mod::new("ExtraSkill", ModKind::List, ModValue::List(ListPayload::Custom(tbl)))
}

// ----------------------------------------------------------------------------- 1. Grants & Triggers

/// Granted skills/buffs, trigger-on-event passives, Elemental Surge, and Meta/Invocation Energy.
fn parse_grants_and_triggers(s: &str) -> Option<Vec<Mod>> {
    // PoB2 #1804: Baryanic Leylines (Disciple of Varashta)
    if let Some(r) = s.strip_prefix("non-unique time-lost jewels have ") {
        if let Some((n, r)) = take_pct(r) {
            if r == " increased radius" {
                return Some(vec![Mod::num("NonUniqueTimeLostJewelRadius", ModKind::Inc, n)]);
            }
        }
    }
    // "Grants Skill: [Level <N>] <Name>"
    if let Some(rest) = s.strip_prefix("grants skill: ") {
        let rest = rest.trim();
        let (level, name) = if let Some(after_lvl) = rest.strip_prefix("level ") {
            if let Some((lvl, tail)) = take_num(after_lvl) {
                (Some(lvl), tail.trim())
            } else {
                (None, rest)
            }
        } else {
            (None, rest)
        };
        if !name.is_empty() {
            if name == "enduring legacy" {
                let mut tbl = LitTable::default();
                tbl.map.insert("skillId".into(), Lit::Str("EnduringLegacyReservationPlayer".into()));
                tbl.map.insert("name".into(), Lit::Str("Enduring Legacy".into()));
                tbl.map.insert("level".into(), Lit::Num(level.unwrap_or(1.0)));
                return Some(vec![
                    Mod::new("ExtraSkill", ModKind::List, ModValue::List(ListPayload::Custom(tbl))),
                    Mod::flag("EnduringLegacy"),
                ]);
            }
            if name == "holyflame link" {
                let mut tbl = LitTable::default();
                tbl.map.insert("skillId".into(), Lit::Str("HolyflameLinkPlayer".into()));
                tbl.map.insert("name".into(), Lit::Str("Holyflame Link".into()));
                tbl.map.insert("level".into(), Lit::Num(level.unwrap_or(1.0)));
                return Some(vec![Mod::new("ExtraSkill", ModKind::List, ModValue::List(ListPayload::Custom(tbl)))]);
            }
            if name == "transience" {
                let mut tbl = LitTable::default();
                tbl.map.insert("skillId".into(), Lit::Str("TransiencePlayer".into()));
                tbl.map.insert("name".into(), Lit::Str("Transience".into()));
                tbl.map.insert("level".into(), Lit::Num(level.unwrap_or(1.0)));
                return Some(vec![Mod::new("ExtraSkill", ModKind::List, ModValue::List(ListPayload::Custom(tbl)))]);
            }
            return Some(vec![extra_skill_mod(rest)]);
        }
    }
    // "Grants Sands of Time" / "Grants Thaumaturgical Dynamism"
    if s == "grants sands of time" {
        return Some(vec![Mod::flag("GrantsSandsOfTime")]);
    }
    if s == "grants thaumaturgical dynamism" {
        return Some(vec![Mod::flag("GrantsThaumaturgicalDynamism")]);
    }
    // "Trigger Elemental Expression on Melee Critical Hit"
    if s == "trigger elemental expression on melee critical hit" {
        return Some(vec![Mod::flag("TriggerElementalExpressionOnMeleeCrit")]);
    }
    // "Trigger Elemental Storm on Critical Hit with Spells"
    if s == "trigger elemental storm on critical hit with spells" {
        return Some(vec![Mod::flag("TriggerElementalStormOnSpellCrit")]);
    }
    // "Damaging Spells consume a Power Charge if able to trigger Abyssal Apparition"
    if s == "damaging spells consume a power charge if able to trigger abyssal apparition" {
        return Some(vec![Mod::flag("ConsumePowerChargeToTriggerAbyssalApparition")]);
    }
    // "When you Consume a Charge, Trigger Elemental Surge to gain <N> <Elem> Surges"
    if let Some(r) = s.strip_prefix("when you consume a charge, trigger elemental surge to gain ") {
        let (n, r) = take_num(r)?;
        let r = r.strip_prefix(' ')?;
        let (ele, r) = take_ele(r)?;
        if r == " surges" || r == " surge" {
            return Some(vec![Mod::num(&format!("ElementalSurge{ele}Count"), ModKind::Base, n)]);
        }
    }
    // "Gain <N> fewer <Elem> Surge from Triggering Elemental Surge"
    if let Some(r) = s.strip_prefix("gain ") {
        if let Some((n, r)) = take_num(r) {
            if let Some(r) = r.strip_prefix(" fewer ") {
                if let Some((ele, r)) = take_ele(r) {
                    if r == " surge from triggering elemental surge" || r == " surges from triggering elemental surge" {
                        return Some(vec![Mod::num(&format!("ElementalSurge{ele}Count"), ModKind::Base, -n)]);
                    }
                }
            }
        }
    }
    // Meta / Invocation / Trigger Energy
    if let Some(r) = s.strip_prefix("meta skills gain ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        if let Some((sign, r)) = take_inc_red(r) {
            if r == " energy if you've dealt a critical hit recently" {
                return Some(vec![with_cond(Mod::num("MetaEnergyGain", ModKind::Inc, sign * n), "CritRecently")]);
            }
        }
        if let Some((sign, r)) = take_more_less(r) {
            if r == " energy" {
                return Some(vec![Mod::num("MetaEnergyGain", ModKind::More, sign * n)]);
            }
        }
    }
    if s == "invocation skills cannot gain energy while triggering spells" {
        return Some(vec![Mod::flag("InvocationCannotGainEnergyWhileTriggering")]);
    }
    if let Some(r) = s.strip_prefix("invocation skills instead trigger spells every ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![Mod::num("InvocationTriggerInterval", ModKind::Override, secs)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("invoked spells consume ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_more_less(r)?;
        if r == " energy" {
            return Some(vec![Mod::num("InvokedSpellEnergyCost", ModKind::More, sign * n)]);
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if r == " chance for trigger skills to refund half of energy spent" {
            return Some(vec![Mod::num("TriggerSkillHalfEnergyRefundChance", ModKind::Base, n)]);
        }
    }
    None
}

// ----------------------------------------------------------------------------- 2. Archon, Infusions, Darkness & Infernal Flame

/// Archon Buffs, Elemental Infusions, Embrace the Darkness, and Pyromantic Pact / Infernal Flame.
fn parse_archon_infusion_darkness_flame(s: &str) -> Option<Vec<Mod>> {
    // Elemental Infusion Remnants conversions & limits
    if let Some(r) = s.strip_prefix("create ") {
        if let Some((to_ele, r)) = take_ele(r) {
            if let Some(r) = r.strip_prefix(" infusion remnants instead of ") {
                if let Some((from_ele, r)) = take_ele(r) {
                    if r.is_empty() {
                        return Some(vec![Mod::flag(&format!("{from_ele}InfusionRemnantsBecome{to_ele}"))]);
                    }
                }
            }
        }
    }
    if let Some((n, r)) = take_num(s) {
        if let Some(r) = r.strip_prefix(" to maximum ") {
            if let Some((ele, r)) = take_ele(r) {
                if r == " infusions" || r == " infusion" {
                    return Some(vec![Mod::num(&format!("Max{ele}Infusions"), ModKind::Base, n)]);
                }
            }
        }
    }
    if s == "when collecting an elemental infusion, gain another different elemental infusion" {
        return Some(vec![Mod::flag("GainDifferentElementalInfusionOnCollect")]);
    }
    // Archon Buff triggers, immunities, ES recharge, and expiry rules
    if s == "elemental archon does not expire while on high infernal flame" {
        return Some(vec![Mod::flag("ElementalArchonNoExpireOnHighInfernalFlame")]);
    }
    if s == "lose elemental archon on reaching maximum infernal flame" {
        return Some(vec![Mod::flag("LoseElementalArchonAtMaxInfernalFlame")]);
    }
    if let Some(r) = s.strip_prefix("gain elemental archon after spending ") {
        let (n, r) = take_pct(r)?;
        if r == " of your maximum mana" {
            return Some(vec![Mod::num("ElementalArchonManaSpendTriggerPercent", ModKind::Base, n)]);
        }
    }
    if s == "gain elemental archon when you cast a spell while on high infernal flame" {
        return Some(vec![Mod::flag("GainElementalArchonOnHighInfernalFlameCast")]);
    }
    if s == "gain elemental archon when your energy shield recharge begins" {
        return Some(vec![Mod::flag("GainElementalArchonOnESRechargeStart")]);
    }
    if let Some(r) = s.strip_prefix("grant elemental archon to your minions for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " when they revive" {
                return Some(vec![Mod::num("MinionElementalArchonOnReviveDuration", ModKind::Base, secs)]);
            }
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if r == " chance to gain archon of undeath when you use a command skill" {
            return Some(vec![Mod::num("ArchonOfUndeathOnCommandChance", ModKind::Base, n)]);
        }
        if r == " faster start of energy shield recharge while affected by an archon buff" {
            return Some(vec![with_cond(Mod::num("EnergyShieldRechargeFaster", ModKind::Inc, n), "ArchonBuff")]);
        }
    }
    if let Some(r) = s.strip_prefix("immune to ") {
        if let Some(ail) = r.strip_suffix(" while affected by an archon buff") {
            let mut mods = Vec::new();
            for part in ail.split(" and ") {
                let flag = match part.trim() {
                    "bleeding" => "BleedImmune",
                    "freeze" => "FreezeImmune",
                    "chill" => "ChillImmune",
                    "shock" => "ShockImmune",
                    "ignite" => "IgniteImmune",
                    "poison" => "PoisonImmune",
                    _ => return None,
                };
                mods.push(with_cond(Mod::flag(flag), "ArchonBuff"));
            }
            if !mods.is_empty() {
                return Some(mods);
            }
        }
    }
    // Embrace the Darkness
    if s == "damage taken is reserved from darkness before being taken from life or energy shield" {
        return Some(vec![Mod::flag("DarknessAbsorbsDamage")]);
    }
    if let Some(r) = s.strip_prefix("darkness reservation lasts for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![Mod::num("DarknessReservationDuration", ModKind::Base, secs)]);
            }
        }
    }
    // Pyromantic Pact / Infernal Flame
    if s == "gain infernal flame instead of spending mana for skill costs" {
        return Some(vec![Mod::flag("InfernalFlameReplacesManaCost")]);
    }
    if s == "lose all infernal flame on reaching maximum infernal flame" {
        return Some(vec![Mod::flag("LoseAllInfernalFlameAtMax")]);
    }
    if s == "maximum mana is replaced by twice as much maximum infernal flame" {
        return Some(vec![Mod::flag("InfernalFlameReplacesMaxMana"), Mod::num("InfernalFlameMaxMultiplier", ModKind::Base, 2.0)]);
    }
    if s == "take maximum life and energy shield as fire damage when infernal flame reaches maximum" {
        return Some(vec![Mod::flag("SelfFireDamageOnMaxInfernalFlame")]);
    }
    if let Some((n, r)) = take_pct(s) {
        if let Some(r) = r.strip_prefix(" of infernal flame lost per second if none was gained in the past ") {
            let (secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if r.is_empty() {
                    return Some(vec![
                        Mod::num("InfernalFlameLossPercentPerSecond", ModKind::Base, n),
                        Mod::num("InfernalFlameLossDelay", ModKind::Base, secs),
                    ]);
                }
            }
        }
    }
    None
}

// ----------------------------------------------------------------------------- 3. Charges, Combo, Volatility, Rage, Puppet Master, Tailwind, Jade

/// Charges, Combo, Volatility, Rage, Puppet Master, Mountain's Teachings, Tailwind, and Jade.
fn parse_charges_combo_volatility_rage(s: &str) -> Option<Vec<Mod>> {
    // Resonance: "Gain <C1> Charges instead of <C2> Charges"
    if let Some(r) = s.strip_prefix("gain ") {
        if let Some((c1, r)) = take_charge(r) {
            if let Some(r) = r.strip_prefix(" charges instead of ") {
                if let Some((c2, r)) = take_charge(r) {
                    if r == " charges" {
                        return Some(vec![Mod::flag(&format!("Gain{c1}ChargesInsteadOf{c2}"))]);
                    }
                }
            }
        }
    }
    if s == "gain a power charge when you consume an elemental infusion" {
        return Some(vec![Mod::flag("PowerChargeOnConsumeElementalInfusion")]);
    }
    if s == "gain an endurance charge when you heavy stun a rare or unique enemy" {
        return Some(vec![Mod::flag("EnduranceChargeOnHeavyStunRareOrUnique")]);
    }
    if s == "if you would gain a charge, allies in your presence gain that charge instead" {
        return Some(vec![Mod::flag("ConduitAlliesGainChargesInstead")]);
    }
    if let Some(r) = s.strip_prefix("skills have ") {
        if let Some((n, r)) = take_pct(r) {
            if r == " chance to not remove charges but still count as consuming them" {
                return Some(vec![Mod::num("PreserveChargeOnConsumeChance", ModKind::Base, n)]);
            }
        }
    }
    // "<N>% increased <Elem> Damage per <Charge> Charge consumed Recently"
    if let Some((n, r)) = take_pct(s) {
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                if let Some((ty, r)) = take_dmg_type(r.strip_prefix(' ').unwrap_or(r)) {
                    if let Some(r) = r.strip_prefix(" damage per ") {
                        if let Some((ch, r)) = take_charge(r) {
                            if r == " charge consumed recently" {
                                return Some(vec![with_mult(
                                    Mod::num(&format!("{ty}Damage"), ModKind::Inc, sign * n),
                                    &format!("{ch}ChargeConsumedRecently"),
                                    None,
                                )]);
                            }
                        }
                    }
                }
            }
        }
    }
    // "Gain <N>% of Damage as Extra <DmgType> Damage per <Charge> Charge consumed Recently"
    if let Some(r) = s.strip_prefix("gain ") {
        if let Some((n, r)) = take_pct(r) {
            if let Some(r) = r.strip_prefix(" of damage as extra ") {
                if let Some((ty, r)) = take_dmg_type(r) {
                    if let Some(r) = r.strip_prefix(" damage per ") {
                        if let Some((ch, r)) = take_charge(r) {
                            if r == " charge consumed recently" {
                                return Some(vec![with_mult(
                                    Mod::num(&format!("DamageGainAs{ty}"), ModKind::Base, n),
                                    &format!("{ch}ChargeConsumedRecently"),
                                    None,
                                )]);
                            }
                        }
                    }
                }
            }
        }
    }
    // Combo
    if s == "gain combo from all attack hits" {
        return Some(vec![Mod::flag("GainComboFromAllAttackHits")]);
    }
    if s == "skills can build and retain combo regardless of weapon set" {
        return Some(vec![Mod::flag("RetainComboAcrossWeaponSets")]);
    }
    if s == "when you gain combo, gain an additional combo" {
        return Some(vec![Mod::num("AdditionalComboOnGain", ModKind::Base, 1.0)]);
    }
    if let Some(r) = s.strip_prefix("skills lose combo ") {
        let (n, r) = take_pct(r)?;
        if r == " slower" {
            return Some(vec![Mod::num("ComboLossRate", ModKind::Inc, -n)]);
        }
        if r == " faster" {
            return Some(vec![Mod::num("ComboLossRate", ModKind::Inc, n)]);
        }
    }
    if let Some((n, r)) = take_num(s) {
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " to current energy shield recharge delay per combo expended when using skills" {
                return Some(vec![Mod::num("ESRechargeDelayPerComboExpended", ModKind::Base, n)]);
            }
        }
    }
    // Volatility
    if s == "take no damage from volatility" {
        return Some(vec![Mod::flag("NoVolatilitySelfDamage")]);
    }
    if let Some(r) = s.strip_prefix("maximum volatility is ") {
        let (n, r) = take_num(r)?;
        if r.is_empty() {
            return Some(vec![Mod::num("MaxVolatility", ModKind::Override, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("gain ") {
        if let Some((n, r)) = take_num(r) {
            if r == " volatility on inflicting an elemental ailment" {
                return Some(vec![Mod::num("VolatilityOnInflictElementalAilment", ModKind::Base, n)]);
            }
            if r == " volatility when an allied persistent reviving minion is killed" {
                return Some(vec![Mod::num("VolatilityOnPersistentMinionKilled", ModKind::Base, n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("volatile power also grants ") {
        let (n, r) = take_pct(r)?;
        if r == " increased critical hit chance per volatility exploded" {
            return Some(vec![with_mult(Mod::num("CritChance", ModKind::Inc, n), "VolatilityExploded", None)]);
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                if r == " volatility explosion delay" {
                    return Some(vec![Mod::num("VolatilityExplosionDelay", ModKind::Inc, sign * n)]);
                }
                if r == " chaos damage over time per volatility" {
                    let mut m = Mod::num("ChaosDamage", ModKind::Inc, sign * n);
                    m.flags = ModFlags::DOT;
                    return Some(vec![with_mult(m, "Volatility", None)]);
                }
            }
        }
        if r == " chance that when volatility on you explodes, you regain an equivalent amount of volatility" {
            return Some(vec![Mod::num("VolatilityRegainOnExplodeChance", ModKind::Base, n)]);
        }
    }
    // Rage
    if let Some(r) = s.strip_prefix("gain ") {
        if let Some((n, r)) = take_num(r) {
            if r == " rage when your hit ignites a target" {
                return Some(vec![Mod::num("RageOnIgniteHit", ModKind::Base, n)]);
            }
            if r == " rage when you use a life flask" {
                return Some(vec![Mod::num("RageOnUseLifeFlask", ModKind::Base, n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("every five rage also grants you ") {
        let (n, r) = take_pct(r)?;
        if r == " increased minion attack speed" {
            let mut inner = Mod::num("Speed", ModKind::Inc, n);
            inner.flags = ModFlags::ATTACK;
            inner.tags.push(Tag::new(TagKind::Multiplier).with("var", "Rage").with("div", 5.0));
            return Some(vec![Mod::new(
                "MinionModifier",
                ModKind::List,
                ModValue::List(ListPayload::Wrapped { inner: Box::new(inner), fields: Default::default() }),
            )]);
        }
    }
    if let Some(r) = s.strip_prefix("allies in your presence regenerate ") {
        if let Some((n, r)) = take_num(r) {
            if r == " rage per second if you have gained rage recently" {
                return Some(vec![with_cond(Mod::num("AllyRageRegen", ModKind::Base, n), "GainedRageRecently")]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("regenerate ") {
        if let Some((n, r)) = take_num(r) {
            if let Some(r) = r.strip_prefix(" rage per second per ") {
                if let Some((div, r)) = take_num(r) {
                    if r == " rage spent recently" && div > 0.0 {
                        let mut m = Mod::num("RageRegen", ModKind::Base, n);
                        m.tags.push(Tag::new(TagKind::Multiplier).with("var", "RageSpentRecently").with("div", div));
                        return Some(vec![m]);
                    }
                }
            }
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if r == " chance that if you would gain rage on hit, you instead gain up to your maximum rage" {
            return Some(vec![Mod::num("GainMaxRageOnHitChance", ModKind::Base, n)]);
        }
        if r == " faster start of inherent rage loss" {
            return Some(vec![Mod::num("RageLossDelay", ModKind::Inc, n)]);
        }
    }
    if let Some((n, r)) = take_num(s) {
        if let Some(r) = r.strip_prefix(" maximum rage if you've used a skill that requires glory in the past ") {
            let (_secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if r.is_empty() {
                    return Some(vec![with_cond(Mod::num("MaximumRage", ModKind::Base, n), "UsedGlorySkillRecently")]);
                }
            }
        }
        if r == " maximum stacks of puppet master" {
            return Some(vec![Mod::num("MaxPuppetMasterStacks", ModKind::Base, n)]);
        }
    }
    // Puppet Master / Mountain's Teachings / Tailwind / Jade
    if let Some((n, r)) = take_pct(s) {
        if r == " increased duration of each puppet master stack" {
            return Some(vec![Mod::num("PuppetMasterStackDuration", ModKind::Inc, n)]);
        }
        if let Some(r) = r.strip_prefix(" surpassing chance per enemy power to gain mountain's teachings on immobilising an enemy, up to a maximum of ") {
            let (cap, r) = take_num(r)?;
            if r.is_empty() {
                return Some(vec![
                    Mod::num("MountainsTeachingsOnImmobiliseChancePerPower", ModKind::Base, n),
                    Mod::num("MaxMountainsTeachings", ModKind::Base, cap),
                ]);
            }
        }
    }
    if s == "lose a mountain's teaching when you are hit, or when you use or sustain an attack that benefits from mountain's teachings" {
        return Some(vec![Mod::flag("LoseMountainsTeachingOnHitOrAttack")]);
    }
    if s == "lose all tailwind when hit" {
        return Some(vec![Mod::flag("LoseAllTailwindWhenHit")]);
    }
    if s == "gain a stack of jade every second" {
        return Some(vec![Mod::num("JadeStacksPerSecond", ModKind::Base, 1.0)]);
    }
    None
}

// ----------------------------------------------------------------------------- 4. Armour, Deflection, Block, Parry, Recoup, Stun & Survival

/// Armour defence, Armour Break, Deflected Hits, Parrying, Block, Recoup, Stun/Poise, Heartstopper,
/// Dodge Roll, Sacrifice ES, and Adaptation.
fn parse_armour_deflect_block_recoup(s: &str) -> Option<Vec<Mod>> {
    // "Defend with <N>% of Armour against ..."
    if let Some(r) = s.strip_prefix("defend with ") {
        let (n, r) = take_pct(r)?;
        if r == " of armour against critical hits" {
            return Some(vec![Mod::num("ArmourDefendAgainstCritPercent", ModKind::Base, n)]);
        }
        if r == " of armour against projectile attacks" {
            return Some(vec![Mod::num("ArmourDefendAgainstProjectileAttackPercent", ModKind::Base, n)]);
        }
        if let Some(r) = r.strip_prefix(" of armour against hits from enemies that are further than ") {
            let (dist, r) = take_num(r)?;
            if let Some(r) = strip_metres(r) {
                if r == " away" {
                    let mut m = Mod::num("ArmourDefendPercent", ModKind::Base, n);
                    m.tags.push(Tag::new(TagKind::Other("MinDistance".into())).with("dist", dist));
                    return Some(vec![m]);
                }
            }
        }
    }
    // Armour Break
    if let Some((n, r)) = take_pct(s) {
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                if r == " armour break taken" {
                    return Some(vec![Mod::num("ArmourBreakTaken", ModKind::Inc, sign * n)]);
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("break ") {
        if let Some((n, r)) = take_pct(r) {
            if r == " of armour on pinning an enemy" {
                return Some(vec![Mod::num("ArmourBreakOnPinPercent", ModKind::Base, n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("minions break armour equal to ") {
        let (n, r) = take_pct(r)?;
        if r == " of physical damage dealt" {
            return Some(vec![Mod::num("MinionArmourBreakFromPhysPercent", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("overgrown plant skills break ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " armour" {
            return Some(vec![Mod::num("OvergrownPlantArmourBreak", ModKind::Inc, sign * n)]);
        }
    }
    // Deflected Hits
    if s == "deflected hits cannot inflict bleeding on you" {
        return Some(vec![with_cond(Mod::flag("BleedImmune"), "DeflectedHit")]);
    }
    if s == "deflected hits cannot inflict maim on you" {
        return Some(vec![with_cond(Mod::flag("MaimImmune"), "DeflectedHit")]);
    }
    if let Some(r) = s.strip_prefix("prevent ") {
        let (n, r) = take_pct(r)?;
        if r == " of damage from deflected critical hits" {
            return Some(vec![Mod::num("DeflectedCritDamagePrevented", ModKind::Base, n)]);
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if r == " of damage taken from deflected hits recouped as life" {
            return Some(vec![with_cond(Mod::num("DamageTakenRecoupedAsLife", ModKind::Base, n), "DeflectedHit")]);
        }
        if r == " of physical damage prevented recouped as life" {
            return Some(vec![Mod::num("PhysicalDamagePreventedRecoupedAsLife", ModKind::Base, n)]);
        }
        if r == " of physical damage prevented recouped as energy shield per enemy power" {
            return Some(vec![with_mult(Mod::num("PhysicalDamagePreventedRecoupedAsES", ModKind::Base, n), "EnemyPower", None)]);
        }
    }
    // Righteous Bastion (Knight 1.0): "Gain Guard for 4 seconds equal to 25% of Damage Blocked"
    if let Some(r) = s.strip_prefix("gain guard for ") {
        if let Some((secs, r)) = take_num(r) {
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if let Some(r) = r.strip_prefix(" equal to ") {
                    if let Some((pct, r)) = take_pct(r) {
                        if r == " of damage blocked" {
                            return Some(vec![
                                Mod::num("GuardOnBlockDuration", ModKind::Base, secs),
                                Mod::num("GuardOnBlockPercent", ModKind::Base, pct),
                            ]);
                        }
                    }
                }
            }
        }
    }
    // Parrying & Block
    if s == "cannot be critically hit while parrying" {
        return Some(vec![with_cond(Mod::flag("CritImmune"), "Parrying")]);
    }
    if let Some(r) = s.strip_prefix("raise shield inflicts parried for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " on hit" {
                return Some(vec![Mod::num("RaiseShieldParriedDuration", ModKind::Base, secs)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("successfully parrying a melee hit grants ") {
        let (n, r) = take_pct(r)?;
        if r == " increased damage to your next ranged attack" {
            let mut m = with_cond(Mod::num("Damage", ModKind::Inc, n), "ParriedMeleeRecently");
            m.flags = ModFlags::ATTACK | ModFlags::PROJECTILE;
            return Some(vec![m]);
        }
    }
    if let Some(r) = s.strip_prefix("successfully parrying a projectile hit grants ") {
        let (n, r) = take_pct(r)?;
        if r == " increased damage to your next melee attack" {
            let mut m = with_cond(Mod::num("Damage", ModKind::Inc, n), "ParriedProjectileRecently");
            m.flags = ModFlags::MELEE;
            return Some(vec![m]);
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if r == " increased evasion rating while parrying" {
            return Some(vec![with_cond(Mod::num("Evasion", ModKind::Inc, n), "Parrying")]);
        }
        if r == " increased chance to block if you've blocked with a raised shield recently" {
            return Some(vec![with_cond(Mod::num("BlockChance", ModKind::Inc, n), "BlockedWithRaisedShieldRecently")]);
        }
        if r == " less knockback distance for blocked hits" {
            return Some(vec![Mod::num("BlockedHitKnockbackDistance", ModKind::More, -n)]);
        }
    }
    // Stun / Heavy Stun / Poise / Dodge Roll / Avoid Death / Damage Unlucky / Harmony Within
    if s == "damage of enemies hitting you is unlucky" {
        return Some(vec![Mod::flag("EnemyHitDamageUnlucky")]);
    }
    if s == "hit damage is taken from mana before life if your current mana is higher than your current life" {
        return Some(vec![Mod::flag("ManaBeforeLifeIfManaExceedsLife")]);
    }
    if s == "sacrificing energy shield does not interrupt recharge" {
        return Some(vec![Mod::flag("SacrificeESDoesNotInterruptRecharge")]);
    }
    if s == "you cannot recover energy shield from regeneration" {
        return Some(vec![Mod::flag("NoEnergyShieldRegen")]);
    }
    if s == "you cannot be electrocuted" {
        return Some(vec![Mod::flag("ElectrocuteImmune")]);
    }
    if s == "you cannot be light stunned if you've been stunned recently" {
        return Some(vec![with_cond(Mod::flag("LightStunImmune"), "StunnedRecently")]);
    }
    if s == "unaffected by chill during dodge roll" {
        return Some(vec![with_cond(Mod::flag("UnaffectedByChill"), "DodgeRolling")]);
    }
    if s == "damaging ailments cannot be inflicted on you while you already have one" {
        return Some(vec![Mod::flag("MaxOneDamagingAilmentOnSelf")]);
    }
    if let Some(r) = s.strip_prefix("your heavy stun buildup empties ") {
        let (n, r) = take_pct(r)?;
        if r == " faster" {
            return Some(vec![Mod::num("SelfHeavyStunBuildupDecayRate", ModKind::Inc, n)]);
        }
        if r == " faster if you've successfully parried recently" {
            return Some(vec![with_cond(Mod::num("SelfHeavyStunBuildupDecayRate", ModKind::Inc, n), "ParriedRecently")]);
        }
    }
    if let Some((n, r)) = take_num(s) {
        if let Some(r) = r.strip_prefix(' ').and_then(strip_metres) {
            if r == " to dodge roll distance while surrounded" {
                return Some(vec![with_cond(Mod::num("DodgeRollDistance", ModKind::Base, n), "Surrounded")]);
            }
        }
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if let Some(r) = r.strip_prefix(" after being damaged by an enemy hit, take damage equal to ") {
                if let Some((pct, r)) = take_pct(r) {
                    if r == " of that hit's damage" {
                        return Some(vec![
                            Mod::num("DelayedHitDamageDelay", ModKind::Base, n),
                            Mod::num("DelayedHitDamagePercent", ModKind::Base, pct),
                        ]);
                    }
                }
            }
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if r == " chance to avoid death from hits" {
            return Some(vec![Mod::num("AvoidDeathFromHitsChance", ModKind::Base, n)]);
        }
        if r == " to maximum resistances of each elemental damage type you have been hit with recently" {
            return Some(vec![with_cond(Mod::num("ElementalResistMax", ModKind::Base, n), "HitByMatchingElementRecently")]);
        }
        if r == " increased stun threshold during empowered attacks" {
            return Some(vec![with_cond(Mod::num("StunThreshold", ModKind::Inc, n), "EmpoweredAttack")]);
        }
    }
    // Heartstopper: "Take <N>% less/more Damage over Time if you've/haven't started taking Damage over Time in the past second"
    if let Some(r) = s.strip_prefix("take ") {
        if let Some((n, r)) = take_pct(r) {
            if let Some(r) = r.strip_prefix(' ') {
                if let Some((sign, r)) = take_more_less(r) {
                    if r == " damage over time if you've started taking damage over time in the past second" {
                        let mut m = with_cond(Mod::num("DamageTaken", ModKind::More, sign * n), "StartedTakingDoTRecently");
                        m.flags = ModFlags::DOT;
                        return Some(vec![m]);
                    }
                    if r == " damage over time if you haven't started taking damage over time in the past second" {
                        let mut m = with_cond(Mod::num("DamageTaken", ModKind::More, sign * n), "NotStartedTakingDoTRecently");
                        m.flags = ModFlags::DOT;
                        return Some(vec![m]);
                    }
                }
            }
        }
    }
    // Self-loss / Self-sacrifice / Self-ignite
    if let Some(r) = s.strip_prefix("lose ") {
        if let Some((n, r)) = take_pct(r) {
            if r == " of maximum life and energy shield when you use a chaos skill" {
                return Some(vec![Mod::num("SelfLifeAndESLossOnChaosSkillPercent", ModKind::Base, n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("sacrifice ") {
        if let Some((n, r)) = take_pct(r) {
            if r == " of maximum energy shield when you cast a spell" {
                return Some(vec![Mod::num("SacrificeESPercentOnSpellCast", ModKind::Base, n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("become ignited when you deal a critical hit, taking ") {
        let (n, r) = take_pct(r)?;
        if r == " of your maximum life and energy shield as fire damage per second" {
            return Some(vec![Mod::num("SelfIgniteOnCritLifeAndESPercent", ModKind::Base, n)]);
        }
    }
    // Adaptation (Reactive Growth / Avatar of Evolution)
    if s == "adapt to the highest elemental damage type of each hit you take" {
        return Some(vec![Mod::flag("AdaptToHighestElementalHit")]);
    }
    if s == "double adaptation effect" {
        return Some(vec![Mod::num("AdaptationEffect", ModKind::More, 100.0)]);
    }
    if let Some(r) = s.strip_prefix("adaptations have a duration of ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![Mod::num("AdaptationDuration", ModKind::Base, secs)]);
            }
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_more_less(r) {
                if r == " damage taken of each elemental damage type per matching adaptation" {
                    return Some(vec![with_mult(Mod::num("ElementalDamageTaken", ModKind::More, sign * n), "MatchingAdaptation", None)]);
                }
            }
        }
    }
    None
}

// ----------------------------------------------------------------------------- 5. Ailments, Debuffs, Concentration, Ground & Knockback

/// Maim, Hinder, Blind, Daze, Debilitate, Intimidate, Bleed Aggravation, Ignite, Shock,
/// Concentration, Curses, Ground effects, Withered, Blood Boils, and Knockback.
fn parse_ailments_debuffs_ground(s: &str) -> Option<Vec<Mod>> {
    // Maim / Hinder / Blind / Daze / Debilitate / Intimidate
    if let Some(r) = s.strip_prefix("attacks have ") {
        if let Some((n, r)) = take_pct(r) {
            if r == " chance to maim on hit" {
                let mut m = Mod::num("MaimOnHitChance", ModKind::Base, n);
                m.flags = ModFlags::ATTACK;
                return Some(vec![m]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("apply debilitate to enemies ") {
        let (dist, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_metres) {
            if r == " in front of you while your shield is raised" {
                return Some(vec![Mod::flag("Condition:CanDebilitate"), Mod::num("DebilitateShieldRange", ModKind::Base, dist)]);
            }
        }
    }
    if s == "blind enemies when they stun you" {
        return Some(vec![Mod::flag("BlindEnemiesWhenStunned")]);
    }
    if let Some(r) = s.strip_prefix("blind enemies ") {
        let (dist, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_metres) {
            if let Some(r) = r.strip_prefix(" in front of you every ") {
                let (secs, r) = take_num(r)?;
                if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                    if r == " while your shield is raised" {
                        return Some(vec![
                            Mod::flag("Condition:CanBlind"),
                            Mod::num("ShieldBlindRange", ModKind::Base, dist),
                            Mod::num("ShieldBlindInterval", ModKind::Base, secs),
                        ]);
                    }
                }
            }
        }
    }
    if s == "enemies near enemies you mark are blinded" {
        return Some(vec![Mod::flag("Condition:CanBlind"), Mod::flag("BlindEnemiesNearMarked")]);
    }
    if s == "enemies you fully armour break are maimed" {
        return Some(vec![Mod::flag("Condition:CanMaim"), Mod::flag("MaimOnFullArmourBreak")]);
    }
    if s == "enemies you fully armour break cannot regenerate life" {
        return Some(vec![Mod::flag("FullArmourBreakDisablesEnemyLifeRegen")]);
    }
    if s == "enemies you inflict bleeding on cannot regenerate life" {
        return Some(vec![Mod::flag("BleedingDisablesEnemyLifeRegen")]);
    }
    if s == "pinned enemies cannot perform actions" {
        return Some(vec![Mod::flag("PinnedEnemiesCannotAct")]);
    }
    if s == "curses you inflict have infinite duration" {
        return Some(vec![Mod::flag("InfiniteCurseDuration")]);
    }
    if s == "ignites you cause are reflected back to you" {
        return Some(vec![Mod::flag("ReflectIgnitesToSelf")]);
    }
    if let Some(r) = s.strip_prefix("enemies are intimidated for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " when you immobilise them" {
                return Some(vec![Mod::flag("Condition:CanIntimidate"), Mod::num("IntimidateOnImmobiliseDuration", ModKind::Base, secs)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("enemies are maimed for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " after becoming unpinned" {
                return Some(vec![Mod::flag("Condition:CanMaim"), Mod::num("MaimAfterUnpinnedDuration", ModKind::Base, secs)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("enemies you heavy stun while shapeshifted are intimidated for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![
                    with_cond(Mod::flag("Condition:CanIntimidate"), "Shapeshifted"),
                    Mod::num("IntimidateOnShapeshiftHeavyStunDuration", ModKind::Base, secs),
                ]);
            }
        }
    }
    // Bleeding Aggravation
    if let Some(r) = s.strip_prefix("attack hits aggravate any bleeding on targets which is older than ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![Mod::flag("CanAggravateBleed"), Mod::num("AggravateBleedMinAge", ModKind::Base, secs)]);
            }
        }
    }
    // Shock proliferation
    if let Some(r) = s.strip_prefix("shocking hits have a ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" chance to also shock enemies in a ") {
            let (rad, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_metres) {
                if r == " radius" {
                    return Some(vec![
                        Mod::num("ShockProlifChance", ModKind::Base, n),
                        Mod::num("ShockProlifRadius", ModKind::Base, rad),
                    ]);
                }
            }
        }
    }
    // Melting Flames
    if let Some(r) = s.strip_prefix("enemies ignited by you permanently take ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" increased fire damage for each second they have ever been ignited by you, up to a maximum of ") {
            let (cap, r) = take_pct(r)?;
            if r.is_empty() {
                let mut m = Mod::num("FireDamageTaken", ModKind::Inc, n);
                m.tags.push(Tag::new(TagKind::Multiplier).with("var", "SecondsEnemyIgnited").with("limit", cap).with("limitTotal", true));
                return Some(vec![m]);
            }
        }
    }
    // Ground effects & Hazards
    if let Some(r) = s.strip_prefix("debuffs inflicted by hazards have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " slow magnitude" {
            return Some(vec![Mod::num("HazardSlowMagnitude", ModKind::Inc, sign * n)]);
        }
    }
    if let Some(r) = s.strip_prefix("enemies in jagged ground you create take ") {
        let (n, r) = take_pct(r)?;
        if r == " increased damage" {
            return Some(vec![with_cond(Mod::num("EnemyDamageTaken", ModKind::Inc, n), "EnemyOnJaggedGround")]);
        }
    }
    if let Some(r) = s.strip_prefix("enemies standing on chilled ground take ") {
        let (n, r) = take_pct(r)?;
        if r == " increased fire damage" {
            return Some(vec![with_cond(Mod::num("EnemyFireDamageTaken", ModKind::Inc, n), "EnemyOnChilledGround")]);
        }
    }
    if let Some(r) = s.strip_prefix("enemies standing on ignited ground take ") {
        let (n, r) = take_pct(r)?;
        if r == " increased cold damage" {
            return Some(vec![with_cond(Mod::num("EnemyColdDamageTaken", ModKind::Inc, n), "EnemyOnIgnitedGround")]);
        }
    }
    // Withered & Concentration
    if let Some(r) = s.strip_prefix("withered also causes enemies to deal ") {
        let (n, r) = take_pct(r)?;
        if r == " reduced damage" {
            return Some(vec![Mod::num("WitheredEnemyReducedDamagePerStack", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("break enemy concentration on hit equal to ") {
        let (n, r) = take_pct(r)?;
        if r == " of damage dealt" {
            return Some(vec![Mod::num("ConcentrationBreakPercentOfDamage", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("deal up to ") {
        let (n, r) = take_pct(r)?;
        if r == " more damage to enemies based on their missing concentration" {
            return Some(vec![with_cond(Mod::num("Damage", ModKind::More, n), "EnemyMissingConcentration")]);
        }
    }
    if let Some(r) = s.strip_prefix("enemies have maximum concentration equal to ") {
        let (n, r) = take_pct(r)?;
        if r == " of their maximum life" {
            return Some(vec![Mod::num("EnemyMaxConcentrationPercentOfLife", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("enemies regain ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" of concentration every second if they haven't lost concentration in the past ") {
            let (secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if r.is_empty() {
                    return Some(vec![
                        Mod::num("EnemyConcentrationRegenPercent", ModKind::Base, n),
                        Mod::num("EnemyConcentrationRegenDelay", ModKind::Base, secs),
                    ]);
                }
            }
        }
    }
    // Leading-percentage ailment / debuff / knockback / duration lines
    if let Some((n, r)) = take_pct(s) {
        if r == " chance to hinder enemies on hit with spells" {
            let mut m = Mod::num("HinderOnHitChance", ModKind::Base, n);
            m.flags = ModFlags::SPELL;
            return Some(vec![m]);
        }
        if r == " chance for attacks to maim on hit against poisoned enemies" {
            let mut m = with_cond(Mod::num("MaimOnHitChance", ModKind::Base, n), "EnemyPoisoned");
            m.flags = ModFlags::ATTACK;
            return Some(vec![m]);
        }
        if r == " chance for bleeding to be aggravated when inflicted against enemies on jagged ground" {
            return Some(vec![with_cond(Mod::num("AggravateBleedChance", ModKind::Base, n), "EnemyOnJaggedGround")]);
        }
        if r == " chance to aggravate bleeding on targets you critically hit with attacks" {
            let mut m = with_cond(Mod::num("AggravateBleedChance", ModKind::Base, n), "CritHit");
            m.flags = ModFlags::ATTACK;
            return Some(vec![m]);
        }
        if r == " chance to aggravate bleeding on targets you hit with attacks" {
            let mut m = Mod::num("AggravateBleedChance", ModKind::Base, n);
            m.flags = ModFlags::ATTACK;
            return Some(vec![m]);
        }
        if r == " chance to aggravate bleeding on targets you hit with empowered attacks" {
            let mut m = with_cond(Mod::num("AggravateBleedChance", ModKind::Base, n), "EmpoweredAttack");
            m.flags = ModFlags::ATTACK;
            return Some(vec![m]);
        }
        if r == " chance on consuming a shock on an enemy to reapply it" {
            return Some(vec![Mod::num("ReapplyShockOnConsumeChance", ModKind::Base, n)]);
        }
        if r == " chance to daze enemies whose hits you block with a raised shield" {
            return Some(vec![Mod::num("DazeOnRaisedShieldBlockChance", ModKind::Base, n)]);
        }
        if r == " chance to knock back bleeding enemies with hits" {
            let mut m = with_cond(Mod::num("EnemyKnockbackChance", ModKind::Base, n), "EnemyBleeding");
            m.flags = ModFlags::HIT;
            return Some(vec![m]);
        }
        if r == " chance to knock enemies back with hits at close range" {
            let mut m = with_cond(Mod::num("EnemyKnockbackChance", ModKind::Base, n), "AtCloseRange");
            m.flags = ModFlags::HIT;
            return Some(vec![m]);
        }
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                let stat = match r {
                    " hinder duration" => Some("EnemyHinderDuration"),
                    " blind duration" => Some("EnemyBlindDuration"),
                    " daze duration" => Some("EnemyDazeDuration"),
                    " magnitude of daze" => Some("EnemyDazeMagnitude"),
                    " jagged ground duration" => Some("JaggedGroundDuration"),
                    _ => None,
                };
                if let Some(stat) = stat {
                    return Some(vec![Mod::num(stat, ModKind::Inc, sign * n)]);
                }
                if r == " freeze buildup with empowered attacks" {
                    let mut m = with_cond(Mod::num("EnemyFreezeBuildup", ModKind::Inc, sign * n), "EmpoweredAttack");
                    m.flags = ModFlags::ATTACK;
                    return Some(vec![m]);
                }
                if r == " elemental ailment application if you have shapeshifted to an animal form recently" {
                    return Some(vec![with_cond(Mod::num("ElementalAilmentChance", ModKind::Inc, sign * n), "ShapeshiftedRecently")]);
                }
            }
            if let Some((sign, r)) = take_more_less(r) {
                if r == " damage against enemies affected by blood boils" {
                    return Some(vec![with_cond(Mod::num("Damage", ModKind::More, sign * n), "EnemyHasBloodBoils")]);
                }
            }
        }
    }
    None
}

// ----------------------------------------------------------------------------- 6. Recovery, Flasks, Charms, Remnants & Leech

/// Recover % of pool on trigger, Flasks, Charms, Remnants, Leech speed, and Totem regen/recoup.
fn parse_recovery_flasks_charms_remnants(s: &str) -> Option<Vec<Mod>> {
    // Generic "Recover <N>% of maximum <Pool> [and <Pool2>] <trigger>"
    if let Some(r) = s.strip_prefix("recover ") {
        if let Some((n, r)) = take_pct(r) {
            if let Some(r) = r.strip_prefix(" of maximum ") {
                if let Some((pool1, r)) = take_pool(r) {
                    let (pool2, r) = if let Some(rest) = r.strip_prefix(" and ") {
                        if let Some((p2, rest2)) = take_pool(rest) {
                            (Some(p2), rest2)
                        } else {
                            (None, r)
                        }
                    } else {
                        (None, r)
                    };
                    let suffix = match r {
                        " when you collect a remnant" => Some("PercentOnCollectRemnant"),
                        " when you use a warcry" => Some("PercentOnWarcry"),
                        " on killing a poisoned enemy" => Some("PercentOnKillPoisonedEnemy"),
                        " per glory consumed" => Some("PercentPerGloryConsumed"),
                        " when you heavy stun a rare or unique enemy" => Some("PercentOnHeavyStunRareOrUnique"),
                        " when you create an offering" => Some("PercentOnCreateOffering"),
                        " when you use a mana flask" => Some("PercentOnUseManaFlask"),
                        " when a charm is used" => Some("PercentOnCharmUsed"),
                        _ => None,
                    };
                    if let Some(suf) = suffix {
                        let mut mods = vec![Mod::num(&format!("{pool1}{suf}"), ModKind::Base, n)];
                        if let Some(p2) = pool2 {
                            mods.push(Mod::num(&format!("{p2}{suf}"), ModKind::Base, n));
                        }
                        return Some(mods);
                    }
                }
            }
        }
    }
    // Flasks & Charms
    if s == "flasks do not recover life" {
        return Some(vec![Mod::flag("FlasksDoNotRecoverLife")]);
    }
    if s == "life flask effects do not queue" {
        return Some(vec![Mod::flag("LifeFlaskEffectsDoNotQueue")]);
    }
    if s == "life flasks also recover mana" {
        return Some(vec![Mod::flag("LifeFlasksAlsoRecoverMana")]);
    }
    if s == "mana flasks also recover life" {
        return Some(vec![Mod::flag("ManaFlasksAlsoRecoverLife")]);
    }
    if s == "remove a curse when you use a mana flask" {
        return Some(vec![Mod::flag("RemoveCurseOnManaFlask")]);
    }
    if s == "remove ignite when you warcry" {
        return Some(vec![Mod::flag("RemoveIgniteOnWarcry")]);
    }
    if let Some(r) = s.strip_prefix("remove a curse after channelling for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![Mod::num("RemoveCurseChannelDuration", ModKind::Base, secs)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("life flasks applied to you grant guard for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if let Some(r) = r.strip_prefix(" equal to ") {
                let (pct, r) = take_pct(r)?;
                if r == " of the life recovery per second they apply" {
                    return Some(vec![
                        Mod::num("LifeFlaskGuardDuration", ModKind::Base, secs),
                        Mod::num("LifeFlaskGuardPercentOfRegen", ModKind::Base, pct),
                    ]);
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("on hitting an enemy while a life flask is at full charges, ") {
        let (n, r) = take_pct(r)?;
        if r == " of its charges are consumed" {
            return Some(vec![Mod::num("FullLifeFlaskChargesConsumedOnHitPercent", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("gain ") {
        if let Some((n, r)) = take_num(r) {
            if let Some(r) = r.strip_prefix(" life flask charge per ") {
                let (div, r) = take_pct(r)?;
                if r == " life spent" && div > 0.0 {
                    return Some(vec![Mod::num("LifeFlaskChargesPerLifeSpentPercent", ModKind::Base, n / div)]);
                }
            }
        }
        if let Some((n, r)) = take_pct(r) {
            if let Some(r) = r.strip_prefix(" of damage as physical damage for ") {
                let (secs, r) = take_num(r)?;
                if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                    if r == " per charge consumed this way" {
                        return Some(vec![
                            with_mult(Mod::num("DamageGainAsPhysical", ModKind::Base, n), "LifeFlaskChargeConsumedOnHit", None),
                            Mod::num("SanguineTidesDuration", ModKind::Base, secs),
                        ]);
                    }
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("can instead consume ") {
        let (n, r) = take_pct(r)?;
        if r == " of maximum mana to trigger charms with insufficient charges" {
            return Some(vec![Mod::num("CharmManaTriggerCostPercent", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("charms applied to you have ") {
        let (n, r) = take_pct(r)?;
        if r == " increased effect per empty charm slot" {
            return Some(vec![with_mult(Mod::num("CharmEffect", ModKind::Inc, n), "EmptyCharmSlot", None)]);
        }
    }
    if let Some(r) = s.strip_prefix("remnants you create reappear once, ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " after being collected" {
                return Some(vec![Mod::flag("RemnantsReappearOnce"), Mod::num("RemnantReappearDelay", ModKind::Base, secs)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("leech life ") {
        let (n, r) = take_pct(r)?;
        if r == " less quickly" {
            return Some(vec![Mod::num("LifeLeechRate", ModKind::More, -n)]);
        }
        if r == " more quickly" {
            return Some(vec![Mod::num("LifeLeechRate", ModKind::More, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("recoup ") {
        let (n, r) = take_pct(r)?;
        if r == " of damage taken by your totems as life" {
            return Some(vec![Mod::num("TotemDamageTakenRecoupedAsLife", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("totems regenerate ") {
        let (n, r) = take_pct(r)?;
        if r == " of maximum life per second" {
            return Some(vec![Mod::num("TotemLifeRegenPercent", ModKind::Base, n)]);
        }
    }
    if let Some((n, r)) = take_pct(s) {
        if r == " chance when a charm is used to use another charm without consuming charges" {
            return Some(vec![Mod::num("AdditionalFreeCharmUseChance", ModKind::Base, n)]);
        }
        if r == " chance for charms you use to not consume charges" {
            return Some(vec![Mod::num("CharmNoChargeConsumeChance", ModKind::Base, n)]);
        }
        if r == " chance for remnants you create to grant their effects twice" {
            return Some(vec![Mod::num("RemnantDoubleEffectChance", ModKind::Base, n)]);
        }
        if let Some(r) = r.strip_prefix(" increased life recovery rate per ") {
            let (div, r) = take_pct(r)?;
            if r == " missing unreserved life" && div > 0.0 {
                let mut m = Mod::num("LifeRecoveryRate", ModKind::Inc, n);
                m.tags.push(Tag::new(TagKind::Multiplier).with("var", "MissingUnreservedLifePercent").with("div", div));
                return Some(vec![m]);
            }
        }
        if r == " increased effect of arcane surge on you per ten percent missing mana" {
            let mut m = Mod::num("ArcaneSurgeEffect", ModKind::Inc, n);
            m.tags.push(Tag::new(TagKind::Multiplier).with("var", "MissingManaPercent").with("div", 10.0));
            return Some(vec![m]);
        }
    }
    None
}

// ----------------------------------------------------------------------------- 7. Offence, Slams, Spells, Glory, Banners, Offerings, Totems & Keystones

/// Empowered Attacks, Slams/Aftershocks/Fissures, Echo/Cascade/Repeat Spells, Glory & Banners,
/// Offerings, Totems, Monster-Category bonuses, Movement Speed Penalty, and Ascendancy/Keystone rules.
fn parse_offence_slams_spells_weapons(s: &str) -> Option<Vec<Mod>> {
    // Empowered Attacks
    if let Some(r) = s.strip_prefix("empowered attacks gain ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" of damage as extra ") {
            if let Some((ty, r)) = take_dmg_type(r) {
                if r == " damage" {
                    let mut m = with_cond(Mod::num(&format!("DamageGainAs{ty}"), ModKind::Base, n), "EmpoweredAttack");
                    m.flags = ModFlags::ATTACK;
                    return Some(vec![m]);
                }
            }
        }
        if let Some(r) = r.strip_prefix(" of physical damage as extra ") {
            if let Some((ty, r)) = take_dmg_type(r) {
                if r == " damage" {
                    let mut m = with_cond(Mod::num(&format!("PhysicalDamageGainAs{ty}"), ModKind::Base, n), "EmpoweredAttack");
                    m.flags = ModFlags::ATTACK;
                    return Some(vec![m]);
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("empowered attacks have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " stun buildup" {
            let mut m = with_cond(Mod::num("EnemyHeavyStunBuildup", ModKind::Inc, sign * n), "EmpoweredAttack");
            m.flags = ModFlags::ATTACK;
            return Some(vec![m]);
        }
    }
    // Slams, Aftershocks, Fissures, Strikes, Projectiles, Weapons
    if let Some(r) = s.strip_prefix("every third slam skill that doesn't create fissures which you use yourself causes ") {
        let (n, r) = take_num(r)?;
        if r == " additional aftershocks ahead and to each side of the initial area" {
            return Some(vec![Mod::num("ThirdSlamAdditionalAftershocks", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("skills which create fissures have a ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to create an additional fissure" {
            return Some(vec![Mod::num("AdditionalFissureChance", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("slam skills you use yourself have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " aftershock area of effect" {
            return Some(vec![Mod::num("AftershockAreaOfEffect", ModKind::Inc, sign * n)]);
        }
    }
    if let Some(r) = s.strip_prefix("strike skills you use yourself with maces have ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to deal splash damage" {
            let mut m = Mod::num("StrikeSplashChance", ModKind::Base, n);
            m.flags = ModFlags::MACE | ModFlags::MELEE;
            return Some(vec![m]);
        }
    }
    if let Some(r) = s.strip_prefix("projectile attacks have a ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to fire two additional projectiles while moving" {
            let mut m = with_cond(Mod::num("TwoAdditionalProjectilesChance", ModKind::Base, n), "Moving");
            m.flags = ModFlags::ATTACK | ModFlags::PROJECTILE;
            return Some(vec![m]);
        }
    }
    if let Some(r) = s.strip_prefix("projectiles have ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to fork if you've dealt a melee hit in the past eight seconds" {
            let mut m = with_cond(Mod::num("ForkChance", ModKind::Base, n), "MeleeHitInPast8s");
            m.flags = ModFlags::PROJECTILE;
            return Some(vec![m]);
        }
    }
    if s == "attacks gain increased accuracy rating equal to their critical hit chance" {
        return Some(vec![Mod::flag("AccuracyIncreasedByCritChance")]);
    }
    if s == "decimating strike" {
        return Some(vec![Mod::flag("DecimatingStrike")]);
    }
    if s == "your hits are crushing blows" {
        return Some(vec![Mod::flag("CrushingBlows")]);
    }
    if s == "reveal weaknesses against rare and unique enemies" {
        return Some(vec![Mod::flag("RevealWeaknesses")]);
    }
    if let Some(r) = s.strip_prefix("warcries inflict ") {
        let (n, r) = take_num(r)?;
        if r == " critical weakness on enemies" {
            return Some(vec![Mod::num("WarcryCriticalWeaknessStacks", ModKind::Base, n)]);
        }
    }
    // Echo / Cascade / Repeat Spells
    if let Some(r) = s.strip_prefix("cascadable spells have ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to echo" {
            let mut m = Mod::num("SpellEchoChance", ModKind::Base, n);
            m.flags = ModFlags::SPELL;
            return Some(vec![m]);
        }
    }
    if let Some(r) = s.strip_prefix("repeatable spells have ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to repeat" {
            let mut m = Mod::num("SpellRepeatChance", ModKind::Base, n);
            m.flags = ModFlags::SPELL;
            return Some(vec![m]);
        }
    }
    if let Some(r) = s.strip_prefix("echoed spells have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " area of effect" {
            let mut m = with_cond(Mod::num("AreaOfEffect", ModKind::Inc, sign * n), "EchoedSpell");
            m.flags = ModFlags::SPELL;
            return Some(vec![m]);
        }
    }
    if s == "final echo of cascadable spells also cascades to either side of the targeted area along a random axis" {
        return Some(vec![Mod::flag("FinalEchoSidewaysCascade")]);
    }
    // Ancestrally Boosted triggers
    if let Some(r) = s.strip_prefix("the next attack you use within ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " after heavy stunning a rare or unique enemy is ancestrally boosted" {
                return Some(vec![Mod::flag("NextAttackAncestrallyBoostedAfterHeavyStun"), Mod::num("GuidedHandWindow", ModKind::Base, secs)]);
            }
        }
    }
    if s == "the next fire spell you cast yourself after using a warcry is ancestrally boosted" {
        return Some(vec![Mod::flag("NextFireSpellAncestrallyBoostedAfterWarcry")]);
    }
    // Glory & Banners
    if let Some(r) = s.strip_prefix("consuming glory grants you ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" increased attack damage per glory consumed for ") {
            let (_secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if let Some(r) = r.strip_prefix(", up to ") {
                    let (cap, r) = take_pct(r)?;
                    if r.is_empty() {
                        let mut m = with_mult(Mod::num("Damage", ModKind::Inc, n), "GloryConsumedRecently", Some(cap));
                        m.flags = ModFlags::ATTACK;
                        return Some(vec![m]);
                    }
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("allies in your presence have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " glory generation" {
            return Some(vec![Mod::num("AllyGloryGeneration", ModKind::Inc, sign * n)]);
        }
    }
    if let Some(r) = s.strip_prefix("body armour grants ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " glory generation" {
            return Some(vec![Mod::num("GloryGeneration", ModKind::Inc, sign * n)]);
        }
    }
    if let Some(r) = s.strip_prefix("skills gain ") {
        let (n, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(" glory every ") {
            let (secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if r == " for each rare or unique monster in your presence" && secs > 0.0 {
                    return Some(vec![with_mult(Mod::num("GloryPerSecond", ModKind::Base, n / secs), "RareOrUniqueInPresence", None)]);
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("skills have a ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to not consume glory" {
            return Some(vec![Mod::num("GloryNoConsumeChance", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("damage penetrates ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" elemental resistances for each time you've used a skill that requires glory in the past ") {
            let (_secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if r.is_empty() {
                    return Some(vec![with_mult(Mod::num("ElementalPenetration", ModKind::Base, n), "GlorySkillsUsedRecently", None)]);
                }
            }
        }
    }
    if s == "there is no limit on the number of banners you can place" {
        return Some(vec![Mod::flag("UnlimitedBanners")]);
    }
    if let Some(r) = s.strip_prefix("when a banner expires, recover ") {
        let (n, r) = take_pct(r)?;
        if r == " of the glory required for that banner" {
            return Some(vec![Mod::num("BannerGloryRefundOnExpirePercent", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("banners also grant ") {
        let (n, r) = take_pct(r)?;
        if r == " to all elemental resistances for affected targets"
            || r == " to all elemental resistances affected targets"
            || r == " to all elemental resistances to affected targets"
        {
            return Some(vec![Mod::num("BannerExtraElementalResist", ModKind::Base, n)]);
        }
        if r == " of life regenerated per second to affected targets"
            || r == " of life regenerated per second for affected targets"
            || r == " of maximum life regenerated per second to affected targets"
            || r == " of maximum life regenerated per second for affected targets"
            || r == " life regeneration per second to affected targets"
            || r == " life regeneration per second for affected targets"
            || r == " of life regenerated per second"
        {
            return Some(vec![Mod::num("BannerLifeRegenPercent", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("banner skills have ") {
        let (n, r) = take_pct(r)?;
        let (sign, r) = take_inc_red(r.trim_start())?;
        if r == " aura magnitude" || r == " aura magnitudes" {
            return Some(vec![Mod::num("BannerAuraMagnitude", ModKind::Inc, sign * n)]);
        }
    }
    if let Some((n, r)) = take_num(s) {
        if r == " to maximum number of placed banners" {
            return Some(vec![Mod::num("MaxBanners", ModKind::Base, n)]);
        }
    }
    // Totems & Offerings
    if s == "no charge requirement for placing totems" {
        return Some(vec![Mod::flag("TotemsNoChargeRequirement")]);
    }
    if s == "your totem limit is doubled" {
        return Some(vec![Mod::num("ActiveTotemLimit", ModKind::More, 100.0)]);
    }
    if let Some(r) = s.strip_prefix("totems die ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " after their life is reduced to 0" {
                return Some(vec![Mod::num("TotemLingerAfterZeroLifeDuration", ModKind::Base, secs)]);
            }
        }
    }
    if s == "totems only use skills when you fire an attack projectile" {
        return Some(vec![Mod::flag("TotemsTriggerOnPlayerAttackProjectile")]);
    }
    if s == "offerings cannot be damaged if they have been created recently" {
        return Some(vec![Mod::flag("OfferingsInvulnerableRecently")]);
    }
    if s == "your offerings can target enemies in culling range" {
        return Some(vec![Mod::flag("OfferingsCanTargetCullableEnemies")]);
    }
    // Attribute Passive Skills / Jewels / Gloves / Armour / Socket structural rules
    if let Some(r) = s.strip_prefix("attribute passive skills can instead grant ") {
        let (n, r) = take_pct(r)?;
        if r == " increased armour, evasion and energy shield" {
            return Some(vec![Mod::num("AttributeNodeGlobalDefences", ModKind::Base, n)]);
        }
        if r == " increased cost efficiency" {
            return Some(vec![Mod::num("AttributeNodeCostEfficiency", ModKind::Base, n)]);
        }
        if r == " increased damage" {
            return Some(vec![Mod::num("AttributeNodeDamage", ModKind::Base, n)]);
        }
    }
    if s == "can only use a normal body armour" {
        return Some(vec![Mod::flag("SmithMasterworkNormalBodyArmourOnly")]);
    }
    if s == "ignore attribute requirements to equip gloves" {
        return Some(vec![Mod::flag("IgnoreGloveAttributeRequirements")]);
    }
    if s == "gloves you equip have their base type transformed to fists of stone while equipped, and their explicit modifiers are transformed into more powerful related modifiers"
        || s == "gloves you equip have their base type transformed to fists of stone while equipped, and"
        || s == "their explicit modifiers are transformed into more powerful related modifiers"
    {
        return Some(vec![Mod::flag("WayOfTheStonefistGloves")]);
    }
    if s == "sinister jewel socket" {
        return Some(vec![Mod::flag("SinisterJewelSocket")]);
    }
    if let Some(r) = s.strip_prefix("non-unique time-lost jewels have ") {
        let (n, r) = take_pct(r)?;
        if r == " increased radius" {
            return Some(vec![Mod::num("TimeLostJewelRadius", ModKind::Inc, n)]);
        }
    }
    if s == "chance is doubled against undead and demons" {
        return Some(vec![with_cond(Mod::num("ExplodeChance", ModKind::More, 100.0), "EnemyUndeadOrDemon")]);
    }
    // Leading-percentage offence, monster-category, movement penalty, spirit efficiency, and jewel effect lines
    if let Some((n, r)) = take_pct(s) {
        if r == " chance for mace slam skills you use yourself to cause an additional aftershock" {
            let mut m = Mod::num("SlamAdditionalAftershockChance", ModKind::Base, n);
            m.flags = ModFlags::MACE;
            return Some(vec![m]);
        }
        if r == " chance for shapeshift slam skills you use yourself to cause an additional aftershock" {
            return Some(vec![with_cond(Mod::num("SlamAdditionalAftershockChance", ModKind::Base, n), "Shapeshifted")]);
        }
        if r == " chance for slam skills to cause an additional aftershock" {
            return Some(vec![Mod::num("SlamAdditionalAftershockChance", ModKind::Base, n)]);
        }
        if r == " chance to gain onslaught on killing blow with axes" {
            let mut m = Mod::num("OnslaughtOnKillChance", ModKind::Base, n);
            m.flags = ModFlags::AXE;
            return Some(vec![m]);
        }
        if r == " chance to revive a random permanent minion whenever you use a command skill" {
            return Some(vec![Mod::num("RevivePermanentMinionOnCommandChance", ModKind::Base, n)]);
        }
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                if r == " spirit reservation efficiency" || r == " spirit reservation efficiency of skills" {
                    return Some(vec![Mod::num("SpiritReservationEfficiency", ModKind::Inc, sign * n)]);
                }
                if r == " totem placement range" {
                    return Some(vec![Mod::num("TotemPlacementRange", ModKind::Inc, sign * n)]);
                }
                if r == " effect of bonuses gained from socketed jewel" {
                    return Some(vec![Mod::num("SocketedJewelEffect", ModKind::Inc, sign * n)]);
                }
                // "<N>% reduced/increased Movement Speed Penalty from using <Elem> Skills while moving"
                if let Some(r) = r.strip_prefix(" movement speed penalty from using ") {
                    if let Some((ele, r)) = take_ele(r) {
                        if r == " skills while moving" {
                            let mut m = Mod::num("MovementSpeedPenalty", ModKind::Inc, sign * n);
                            m.keyword_flags = dmg_keyword(ele);
                            return Some(vec![m]);
                        }
                    }
                }
                // Monster-category bonuses: against Humanoids / Demons / Beasts / Constructs / Undead Enemies
                for (prefix, stat) in [
                    (" critical hit chance against ", "CritChance"),
                    (" damage against ", "Damage"),
                    (" duration of ailments on ", "EnemyAilmentDuration"),
                    (" immobilisation buildup against ", "EnemyImmobilisationBuildup"),
                ] {
                    if let Some(rest) = r.strip_prefix(prefix) {
                        if let Some((cat, rem)) = take_monster_category(rest) {
                            if rem.is_empty() {
                                return Some(vec![with_cond(Mod::num(stat, ModKind::Inc, sign * n), &format!("EnemyIs{cat}"))]);
                            }
                        }
                    }
                }
                // Recent-action / variety / stack scaling
                if r == " cast speed for each different spell you've cast in the last eight seconds" {
                    let mut m = with_mult(Mod::num("Speed", ModKind::Inc, sign * n), "DifferentSpellsCastPast8s", None);
                    m.flags = ModFlags::CAST;
                    return Some(vec![m]);
                }
                if r == " damage for each different warcry you've used recently" {
                    return Some(vec![with_mult(Mod::num("Damage", ModKind::Inc, sign * n), "DifferentWarcriesUsedRecently", None)]);
                }
                if let Some(r) = r.strip_prefix(" area of effect for attacks per enemy you've ignited in the last ") {
                    let (_secs, r) = take_num(r)?;
                    if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                        if let Some(r) = r.strip_prefix(", up to ") {
                            let (cap, r) = take_pct(r)?;
                            if r.is_empty() {
                                let mut m = with_mult(Mod::num("AreaOfEffect", ModKind::Inc, sign * n), "EnemiesIgnitedRecently", Some(cap));
                                m.flags = ModFlags::ATTACK;
                                return Some(vec![m]);
                            }
                        }
                    }
                }
                if let Some(r) = r.strip_prefix(" attack damage for each different non-instant spell you've used in the past ") {
                    let (_secs, r) = take_num(r)?;
                    if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                        if r.is_empty() {
                            let mut m = with_mult(Mod::num("Damage", ModKind::Inc, sign * n), "DifferentSpellsUsedRecently", None);
                            m.flags = ModFlags::ATTACK;
                            return Some(vec![m]);
                        }
                    }
                }
                if let Some(r) = r.strip_prefix(" spell damage for each different non-instant attack you've used in the past ") {
                    let (_secs, r) = take_num(r)?;
                    if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                        if r.is_empty() {
                            let mut m = with_mult(Mod::num("Damage", ModKind::Inc, sign * n), "DifferentAttacksUsedRecently", None);
                            m.flags = ModFlags::SPELL;
                            return Some(vec![m]);
                        }
                    }
                }
                if let Some(r) = r.strip_prefix(" cast speed per spell echoed recently, up to ") {
                    let (cap, r) = take_pct(r)?;
                    if r.is_empty() {
                        let mut m = with_mult(Mod::num("Speed", ModKind::Inc, sign * n), "SpellsEchoedRecently", Some(cap));
                        m.flags = ModFlags::CAST;
                        return Some(vec![m]);
                    }
                }
                if r == " minion damage while you have at least two different active offerings" {
                    let inner = with_cond(Mod::num("Damage", ModKind::Inc, sign * n), "AtLeastTwoActiveOfferings");
                    return Some(vec![Mod::new(
                        "MinionModifier",
                        ModKind::List,
                        ModValue::List(ListPayload::Wrapped { inner: Box::new(inner), fields: Default::default() }),
                    )]);
                }
                if let Some(r) = r.strip_prefix(" projectile damage with spears while there are no enemies within ") {
                    let (dist, r) = take_num(r)?;
                    if let Some(r) = strip_metres(r) {
                        if r.is_empty() {
                            let mut m = with_cond(Mod::num("Damage", ModKind::Inc, sign * n), "NoEnemiesNearby");
                            m.flags = ModFlags::PROJECTILE | ModFlags::SPEAR;
                            m.tags.push(Tag::new(TagKind::Other("MinDistance".into())).with("dist", dist));
                            return Some(vec![m]);
                        }
                    }
                }
                if let Some(r) = r.strip_prefix(" skill effect duration per enemy you've frozen in the last ") {
                    let (_secs, r) = take_num(r)?;
                    if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                        if let Some(r) = r.strip_prefix(", up to ") {
                            let (cap, r) = take_pct(r)?;
                            if r.is_empty() {
                                return Some(vec![with_mult(Mod::num("Duration", ModKind::Inc, sign * n), "EnemiesFrozenRecently", Some(cap))]);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

// ----------------------------------------------------------------------------- 8. Companions, Shapeshift, Tamed Beasts, Primal Spirits & Plants

/// Companions, Tamed Beasts, Shapeshifting, Owl Feathers, Vivid Wisps, Stags, Bear Spirit, and Plants.
fn parse_companions_shapeshift_beasts(s: &str) -> Option<Vec<Mod>> {
    // Companions & Tamed Beasts
    if s == "you can have two companions of different types" {
        return Some(vec![Mod::num("MaxCompanions", ModKind::Override, 2.0)]);
    }
    if s == "can have up to one unique tamed beast summoned" {
        return Some(vec![Mod::num("MaxUniqueTamedBeasts", ModKind::Base, 1.0)]);
    }
    if s == "tame beast can capture unique beasts" {
        return Some(vec![Mod::flag("TameBeastCanCaptureUnique")]);
    }
    if s == "companions in your presence have onslaught while you are shapeshifted" {
        return Some(vec![with_cond(Mod::flag("CompanionOnslaught"), "Shapeshifted")]);
    }
    if s == "culling strike against beasts while your companion is in your presence" {
        return Some(vec![with_cond(Mod::flag("CullingStrikeVsBeasts"), "CompanionInPresence")]);
    }
    if s == "leeching life from your hits causes your companion to also leech the same amount of life" {
        return Some(vec![Mod::flag("CompanionSharesLifeLeech")]);
    }
    if s == "life recovery from your flasks also applies to your companions" {
        return Some(vec![Mod::flag("LifeFlaskAppliesToCompanions")]);
    }
    if let Some(r) = s.strip_prefix("minions revive ") {
        let (n, r) = take_pct(r)?;
        if r == " faster if all your minions are companions" {
            return Some(vec![with_cond(Mod::num("MinionReviveSpeed", ModKind::Inc, n), "AllMinionsAreCompanions")]);
        }
    }
    if let Some(r) = s.strip_prefix("unique tamed beasts have ") {
        let (n, r) = take_pct(r)?;
        if r == " increased movement speed" {
            return Some(vec![Mod::num("UniqueTamedBeastMovementSpeed", ModKind::Inc, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("unique tamed beasts are possessed by random azmeri spirits, changing every ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![Mod::flag("UniqueTamedBeastsAzmeriPossessed"), Mod::num("AzmeriSpiritRotateInterval", ModKind::Base, secs)]);
            }
        }
    }
    // Shapeshifting
    if let Some(r) = s.strip_prefix("consume all rage when shapeshifting to human form to recover ") {
        let (n, r) = take_pct(r)?;
        if r == " of maximum life per rage consumed" {
            return Some(vec![Mod::num("LifePercentRecoveredPerRageOnHumanShift", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("when you shapeshift to human form, gain ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" increased spell damage per second you were shapeshifted, up to a maximum of ") {
            let (cap, r) = take_pct(r)?;
            if let Some(r) = r.strip_prefix(", for ") {
                let (_secs, r) = take_num(r)?;
                if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                    if r.is_empty() {
                        let mut m = with_mult(Mod::num("Damage", ModKind::Inc, n), "SecondsShapeshifted", Some(cap));
                        m.flags = ModFlags::SPELL;
                        return Some(vec![m]);
                    }
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("gain arcane surge when you shapeshift to human form after being shapeshifted for at least ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![
                    with_cond(Mod::flag("Condition:ArcaneSurge"), "ShapeshiftedToHumanRecently"),
                    Mod::num("SurgingBeastMinShapeshiftDuration", ModKind::Base, secs),
                ]);
            }
        }
    }
    // Primal Spirits: Owl Feathers, Vivid Wisps, Stags, Bear Spirit
    if s == "bear spirit gains embrace of the wild" {
        return Some(vec![Mod::flag("BearSpiritEmbraceOfTheWild")]);
    }
    if s == "central projectile of owl feather-empowered skills leaves a trail of soaring ground" {
        return Some(vec![Mod::flag("OwlFeatherSoaringGround")]);
    }
    if s == "vivid stags leap towards enemies" {
        return Some(vec![Mod::flag("VividStagsLeap")]);
    }
    if s == "expend all vivid wisps to trigger vivid stampede when you attack" {
        return Some(vec![Mod::flag("TriggerVividStampedeOnAttack")]);
    }
    if s == "expend an owl feather when you dodge to trigger primal bounty" {
        return Some(vec![Mod::flag("TriggerPrimalBountyOnDodge")]);
    }
    if s == "gain a vivid wisp when vivid stampede ends" {
        return Some(vec![Mod::flag("GainVividWispOnStampedeEnd")]);
    }
    if let Some(r) = s.strip_prefix("gain owl feathers ") {
        let (n, r) = take_pct(r)?;
        if r == " faster" {
            return Some(vec![Mod::num("OwlFeatherGainSpeed", ModKind::Inc, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("gain a primal owl feather every ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if let Some(r) = r.strip_prefix(", up to a maximum of ") {
                let (cap, r) = take_num(r)?;
                if r.is_empty() {
                    return Some(vec![
                        Mod::num("OwlFeatherInterval", ModKind::Base, secs),
                        Mod::num("MaxOwlFeathers", ModKind::Base, cap),
                    ]);
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("gain a vivid wisp for every ") {
        let (dist, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_metres) {
            if let Some(r) = r.strip_prefix(" you move, up to a maximum of ") {
                let (cap, r) = take_num(r)?;
                if r.is_empty() {
                    return Some(vec![
                        Mod::num("VividWispMoveDistance", ModKind::Base, dist),
                        Mod::num("MaxVividWisps", ModKind::Base, cap),
                    ]);
                }
            }
        }
    }
    if let Some(r) = s.strip_prefix("dodging can expend up to ") {
        let (n, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(" owl feathers, granting primal bounty ") {
            let (pct, r) = take_pct(r)?;
            if r == " more empowerment effect per additional feather expended" {
                return Some(vec![
                    Mod::num("MaxOwlFeathersExpendedOnDodge", ModKind::Base, n),
                    Mod::num("PrimalBountyMoreEffectPerFeather", ModKind::Base, pct),
                ]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("stags deal ") {
        let (n, r) = take_pct(r)?;
        if r == " more damage per leap" {
            return Some(vec![with_mult(Mod::num("StagDamage", ModKind::More, n), "StagLeaps", None)]);
        }
    }
    if let Some(r) = s.strip_prefix("stags have ") {
        let (n, r) = take_pct(r)?;
        if r == " more shock magnitude per leap" {
            return Some(vec![with_mult(Mod::num("StagShockMagnitude", ModKind::More, n), "StagLeaps", None)]);
        }
    }
    // Plants
    if let Some(r) = s.strip_prefix("plants have a ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to immediately overgrow" {
            return Some(vec![Mod::num("PlantImmediateOvergrowChance", ModKind::Base, n)]);
        }
    }
    None
}

// ----------------------------------------------------------------------------- 9. PoE2 1.0.0 Tree

/// PoE2 1.0.0 keystones, ES-to-threshold conversions, Stealth/Shade, Impale, Fissure, Fragment,
/// Hazard/Trap, Ready Stance, and recent charge/flask conditional stats.
fn parse_poe2_1_0_tree(s: &str) -> Option<Vec<Mod>> {
    match s {
        "cannot deal damage over time" | "you cannot deal damage over time" | "you deal no damage over time" => {
            return Some(vec![Mod::flag("DealNoDamageOverTime")]);
        }
        "withering disintegration" => {
            return Some(vec![Mod::flag("WitheredAddsChaosHitDamageTaken")]);
        }
        "withered you inflict also increases chaos hit damage taken" => {
            return Some(vec![Mod::flag("WitheredAddsChaosHitDamageTaken")]);
        }
        "indomitable will" => {
            return Some(vec![Mod::flag("IndomitableWill")]);
        }
        "modifiers which add a percentage of maximum energy shield to your stun or ailment threshold add a percentage of maximum mana to your stun or ailment threshold instead" => {
            return Some(vec![Mod::flag("IndomitableWill")]);
        }
        "embrace the night" => {
            return Some(vec![Mod::flag("EmbraceTheNight")]);
        }
        "you have no spirit" => {
            return Some(vec![Mod::num("Spirit", ModKind::Override, 0.0)]);
        }
        "if you would lose energy shield or life from taking damage, reserve that much nightguard instead if able" => {
            return Some(vec![Mod::flag("EmbraceTheNight")]);
        }
        "inflict critical weakness on hit" | "hits inflict critical weakness" => {
            return Some(vec![Mod::flag("ApplyCriticalWeakness")]);
        }
        "dodge roll cannot avoid damage" => {
            return Some(vec![Mod::flag("DodgeRollCannotAvoidDamage")]);
        }
        "you can use grenade skills with any main hand martial weapon" => {
            return Some(vec![Mod::flag("GrenadeWithAnyMartialWeapon")]);
        }
        "you can equip a wand while wielding a bow" => {
            return Some(vec![Mod::flag("CanEquipWandWithBow")]);
        }
        "you can equip a non-unique sceptre while wielding a talisman" => {
            return Some(vec![Mod::flag("CanEquipNonUniqueSceptreWithTalisman")]);
        }
        "remove ignite on you when you use a mana flask" => {
            return Some(vec![Mod::flag("RemoveIgniteOnManaFlaskUse")]);
        }
        // PoE2 1.0.1 Oracle `Entwined Realities` (Very Large radius around allocated Keystones).
        "non-keystone passive skills in very large radius of allocated keystone passive skills can be allocated without being connected to your tree" => {
            let mut to = crate::lit::LitTable::new();
            to.seq = vec![crate::lit::Lit::Str("Notable".into()), crate::lit::Lit::Str("Normal".into())];
            let mut t = crate::lit::LitTable::new();
            t.set("from", crate::lit::Lit::Str("Keystone".into()));
            t.set("radiusIndex", crate::lit::Lit::Num(4.0));
            t.set("to", crate::lit::Lit::Table(to));
            return Some(vec![Mod::new(
                "AllocateFromNodeRadius",
                ModKind::List,
                crate::ModValue::List(crate::ListPayload::Custom(t)),
            )]);
        }
        _ => {}
    }

    // PoE2 1.0.1 Infiltrator `Target: Cadigan's Forge`: base reservation removed (support reservation still applies).
    if let Some(r) = s.strip_prefix("chosen skill has ") {
        if let Some((n, r)) = take_pct(r) {
            if matches!(
                r,
                " increased runic ward cost efficiency and no reservation"
                    | " increased runic ward cost efficiency and no base reservation"
            ) {
                return Some(vec![
                    Mod::num("WardCostEfficiency", ModKind::Inc, n),
                    Mod::flag("HasNoBaseReservation"),
                ]);
            }
        }
    }

    // PoE2 1.0.1 `Firestarter`: "Enemies Ignited by you have -15% to Fire Resistance"
    if let Some(r) = s.strip_prefix("enemies ignited by you have ") {
        if let Some((n, r)) = take_pct(r) {
            if let Some(r) = r.strip_prefix(" to ") {
                if let Some((dt, rem)) = take_dmg_type(r) {
                    if rem == " resistance" {
                        let inner = Mod::num(&format!("{dt}Resist"), ModKind::Base, n)
                            .tag(Tag::condition("Ignited"));
                        return Some(vec![Mod::new(
                            "EnemyModifier",
                            ModKind::List,
                            crate::ModValue::List(crate::ListPayload::Wrapped {
                                inner: Box::new(inner),
                                fields: std::collections::BTreeMap::new(),
                            }),
                        )]);
                    }
                }
            }
        }
    }

    // "Base Maximum Nightguard is 100" / "Nightguard Reservation lasts for 5 seconds"
    if let Some(r) = s.strip_prefix("base maximum nightguard is ") {
        if let Ok(n) = r.trim().parse::<f64>() {
            return Some(vec![Mod::num("Nightguard", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("nightguard reservation lasts for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![Mod::num("NightguardReservationDuration", ModKind::Base, secs)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("grenade skills require consuming ") {
        let (n, r) = take_num(r)?;
        if r == " mana flask charges" || r == " mana flask charge" {
            return Some(vec![Mod::num("GrenadeManaFlaskChargeCost", ModKind::Base, n)]);
        }
    }

    // "Add X% of maximum Energy Shield to your Stun|Ailment|Freeze Threshold"
    if let Some(r) = s.strip_prefix("add ") {
        if let Some((pct, r)) = take_pct(r) {
            if let Some(r) = r.strip_prefix(" of maximum energy shield to your ") {
                let stat = match r {
                    "stun threshold" => Some("StunThreshold"),
                    "ailment threshold" | "elemental ailment threshold" => Some("AilmentThreshold"),
                    "freeze threshold" => Some("FreezeThreshold"),
                    _ => None,
                };
                if let Some(stat) = stat {
                    let tag = Tag::new(TagKind::PercentStat).with("stat", "EnergyShield").with("percent", pct);
                    return Some(vec![Mod::num(stat, ModKind::Base, 1.0).tag(tag)]);
                }
            }
        }
    }

    // "You can apply +N Maximum Impales on targets"
    if let Some(r) = s.strip_prefix("you can apply ") {
        let (n, r) = take_num(r)?;
        if r == " maximum impales on targets" || r == " maximum impale on targets" {
            return Some(vec![Mod::num("ImpaleStacksMax", ModKind::Base, n)]);
        }
    }

    // "Critical Hits Break N% increased Armour"
    if let Some(r) = s.strip_prefix("critical hits break ") {
        let (n, r) = take_pct(r)?;
        if let Some((sign, r)) = take_inc_red(r.trim_start()) {
            if r == " armour" {
                return Some(vec![with_cond(Mod::num("ArmourBreakPerHit", ModKind::Inc, sign * n), "CriticalStrike")]);
            }
        }
    }

    // "Take N% less Damage from Hits while Dodge Rolling"
    if let Some(r) = s.strip_prefix("take ") {
        if let Some((n, r)) = take_pct(r) {
            if let Some((sign, r)) = take_more_less(r.trim_start()) {
                if r == " damage from hits while dodge rolling" {
                    return Some(vec![with_cond(
                        Mod::num("DamageTaken", ModKind::More, sign * n).with_keywords(KeywordFlags::HIT),
                        "DodgeRolling",
                    )]);
                }
            }
        }
    }

    // "Deal N% more Damage for S seconds when you are Hit by an Enemy when on Low Life"
    if let Some(r) = s.strip_prefix("deal ") {
        if let Some((n, r)) = take_pct(r) {
            if let Some((sign, r)) = take_more_less(r.trim_start()) {
                if let Some(r) = r.strip_prefix(" damage for ") {
                    if let Some((_secs, r)) = take_num(r) {
                        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                            if r == " when you are hit by an enemy when on low life" {
                                return Some(vec![with_cond(Mod::num("Damage", ModKind::More, sign * n), "LowLife")]);
                            }
                        }
                    }
                }
            }
        }
    }

    // "Shades have N% increased maximum Life"
    if let Some(r) = s.strip_prefix("shades have ") {
        let (n, r) = take_pct(r)?;
        if let Some((sign, r)) = take_inc_red(r.trim_start()) {
            if r == " maximum life" {
                return Some(vec![Mod::num("ShadeLife", ModKind::Inc, sign * n)]);
            }
        }
    }

    // Fragment / Fissure / Boosted / Opening Blows / Readied / Martial Weapons / Bow / Traps / Hazards
    if let Some(r) = s.strip_prefix("fragment skills ") {
        if let Some(r) = r.strip_prefix("deal ") {
            let (n, r) = take_pct(r)?;
            let (sign, r) = take_inc_red(r.trim_start())?;
            if r == " damage" {
                return Some(vec![Mod::num("FragmentSkillDamage", ModKind::Inc, sign * n)]);
            }
        }
        if let Some(r) = r.strip_prefix("have ") {
            let (n, r) = take_pct(r)?;
            let (sign, r) = take_inc_red(r.trim_start())?;
            match r {
                " freeze buildup" => return Some(vec![Mod::num("FragmentSkillFreezeBuildup", ModKind::Inc, sign * n)]),
                " area of effect" => return Some(vec![Mod::num("FragmentSkillAreaOfEffect", ModKind::Inc, sign * n)]),
                " detonation time" => return Some(vec![Mod::num("FragmentSkillDetonationTime", ModKind::Inc, sign * n)]),
                _ => {}
            }
        }
    }
    if let Some(r) = s.strip_prefix("skills which create fissures ") {
        if let Some(r) = r.strip_prefix("deal ") {
            let (n, r) = take_pct(r)?;
            let (sign, r) = take_inc_red(r.trim_start())?;
            if r == " damage" {
                return Some(vec![Mod::num("FissureSkillDamage", ModKind::Inc, sign * n)]);
            }
        }
        if let Some(r) = r.strip_prefix("have ") {
            let (n, r) = take_pct(r)?;
            let (sign, r) = take_inc_red(r.trim_start())?;
            if r == " duration" {
                return Some(vec![Mod::num("FissureSkillDuration", ModKind::Inc, sign * n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("boosted skills ") {
        if let Some(r) = r.strip_prefix("deal ") {
            let (n, r) = take_pct(r)?;
            let (sign, r) = take_inc_red(r.trim_start())?;
            if r == " damage" {
                return Some(vec![Mod::num("BoostedSkillDamage", ModKind::Inc, sign * n)]);
            }
        }
        if let Some(r) = r.strip_prefix("have a ") {
            let (n, r) = take_pct(r)?;
            if r == " chance to intimidate on hit" {
                return Some(vec![Mod::num("BoostedSkillIntimidateChance", ModKind::Base, n)]);
            }
        }
        if let Some(r) = r.strip_prefix("have ") {
            let (n, r) = take_pct(r)?;
            let (sign, r) = take_inc_red(r.trim_start())?;
            if r == " area of effect" {
                return Some(vec![Mod::num("BoostedSkillAreaOfEffect", ModKind::Inc, sign * n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("opening blows ") {
        if let Some(r) = r.strip_prefix("deal ") {
            let (n, r) = take_pct(r)?;
            let (sign, r) = take_inc_red(r.trim_start())?;
            if r == " damage" {
                return Some(vec![Mod::num("OpeningBlowDamage", ModKind::Inc, sign * n)]);
            }
        }
        if let Some(r) = r.strip_prefix("have ") {
            let (n, r) = take_pct(r)?;
            let (sign, r) = take_inc_red(r.trim_start())?;
            if r == " critical damage bonus" {
                return Some(vec![Mod::num("OpeningBlowCritMultiplier", ModKind::Inc, sign * n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("skills used while readied have ") {
        let (n, r) = take_pct(r)?;
        let (sign, r) = take_inc_red(r.trim_start())?;
        if r == " critical damage bonus" {
            return Some(vec![with_cond(Mod::num("CritMultiplier", ModKind::Inc, sign * n), "Readied")]);
        }
    }
    if let Some(r) = s.strip_prefix("martial weapons have ") {
        let (n, r) = take_pct(r)?;
        let (sign, r) = take_inc_red(r.trim_start())?;
        if r == " attribute requirements" {
            return Some(vec![Mod::num("MartialWeaponAttributeRequirements", ModKind::Inc, sign * n)]);
        }
    }
    if let Some(r) = s.strip_prefix("bow attacks have ") {
        let (n, r) = take_pct(r)?;
        if r == " surpassing chance to fire an additional projectile" {
            return Some(vec![Mod::num("BowSurpassingArrowChance", ModKind::Base, n).with_flags(ModFlags::BOW)]);
        }
    }
    if let Some(r) = s.strip_prefix("traps have ") {
        let (n, r) = take_pct(r)?;
        if r == " surpassing chance to rearm" {
            return Some(vec![Mod::num("TrapSurpassingRearmChance", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("hazards have ") {
        let (n, r) = take_pct(r)?;
        if r == " surpassing chance to rearm" {
            return Some(vec![Mod::num("HazardSurpassingRearmChance", ModKind::Base, n)]);
        }
    }
    if let Some(r) = s.strip_prefix("sand disks have ") {
        let (n, r) = take_pct(r)?;
        let (sign, r) = take_inc_red(r.trim_start())?;
        if r == " area of effect" {
            return Some(vec![Mod::num("SandDiskAreaOfEffect", ModKind::Inc, sign * n)]);
        }
    }

    // Percentage-prefixed 1.0 patterns
    if let Some((n, rest)) = take_pct(s) {
        if rest == " to critical damage bonus with traps" {
            return Some(vec![Mod::num("CritMultiplier", ModKind::Base, n).with_keywords(KeywordFlags::TRAP)]);
        }
        if rest == " of armour applies to elemental damage from hits" {
            return Some(vec![Mod::num("ArmourAppliesToElementalDamageTaken", ModKind::Base, n)]);
        }
        if rest == " of evasion rating is gained as nightguard" {
            return Some(vec![Mod::num("EvasionGainAsNightguardPercent", ModKind::Base, n)]);
        }
        if rest == " to total critical hit chance" {
            return Some(vec![Mod::num("TotalCritChance", ModKind::Base, n)]);
        }
        if rest == " chance to not destroy corpses when consuming them" {
            return Some(vec![Mod::num("CorpseNotDestroyedChance", ModKind::Base, n)]);
        }
        // PoE2 1.0.1 `Harmony of Elements`: "+1% to all Maximum Elemental Resistances"
        if rest == " to all maximum elemental resistances" {
            return Some(vec![
                Mod::num("FireResistMax", ModKind::Base, n),
                Mod::num("ColdResistMax", ModKind::Base, n),
                Mod::num("LightningResistMax", ModKind::Base, n),
            ]);
        }
        // PoE2 1.0.1 `Infinite Incantation`: "6% increased Cast Speed per Spell Echoed recently, up to 30%"
        if let Some(r) = rest.strip_prefix(" increased cast speed per spell echoed recently, up to ") {
            if let Some((cap, rem)) = take_pct(r) {
                if rem.is_empty() && n > 0.0 {
                    let limit = (cap / n).floor().max(1.0);
                    return Some(vec![with_mult(
                        Mod::num("Speed", ModKind::Inc, n).with_flags(ModFlags::CAST),
                        "SpellsEchoedRecently",
                        Some(limit),
                    )]);
                }
            }
        }
        if let Some(r) = rest.strip_prefix(" of damage is taken from mana before life if you've used a mana flask in the past ") {
            if let Some((_secs, r)) = take_num(r) {
                if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                    if r.is_empty() {
                        return Some(vec![with_cond(
                            Mod::num("DamageTakenFromManaBeforeLife", ModKind::Base, n),
                            "UsedManaFlaskRecently",
                        )]);
                    }
                }
            }
        }
        if let Some(r) = rest.strip_prefix(" surpassing chance ") {
            match r {
                "for slam skills you use yourself to cause an aftershock" => {
                    return Some(vec![Mod::num("SlamAdditionalAftershockChance", ModKind::Base, n)]);
                }
                "to extract an additional impale" => {
                    return Some(vec![Mod::num("SurpassingImpaleExtractionChance", ModKind::Base, n)]);
                }
                "to create an additional fissure" => {
                    return Some(vec![Mod::num("SurpassingAdditionalFissureChance", ModKind::Base, n)]);
                }
                "for fissures to branch an additional time" => {
                    return Some(vec![Mod::num("SurpassingFissureBranchChance", ModKind::Base, n)]);
                }
                _ => {}
            }
        }
        if let Some((sign, r)) = take_more_less(rest.trim_start()) {
            if r == " bonuses gained from equipped wand" {
                return Some(vec![Mod::num("EquippedWandEffect", ModKind::More, sign * n)]);
            }
        }
        if let Some((sign, r)) = take_inc_red(rest.trim_start()) {
            match r {
                " nightguard" => return Some(vec![Mod::num("Nightguard", ModKind::Inc, sign * n)]),
                " trap damage" => return Some(vec![Mod::num("Damage", ModKind::Inc, sign * n).with_keywords(KeywordFlags::TRAP)]),
                " trap throwing speed" => return Some(vec![Mod::num("TrapThrowingSpeed", ModKind::Inc, sign * n)]),
                " impale magnitude" => return Some(vec![Mod::num("ImpaleEffect", ModKind::Inc, sign * n)]),
                " decay inflicted" => return Some(vec![Mod::num("DecayMagnitude", ModKind::Inc, sign * n)]),
                " shade duration" => return Some(vec![Mod::num("ShadeDuration", ModKind::Inc, sign * n)]),
                " damage with shades" => return Some(vec![Mod::num("ShadeDamage", ModKind::Inc, sign * n)]),
                " damage with ambushing skills" => return Some(vec![with_cond(Mod::num("Damage", ModKind::Inc, sign * n), "Ambushing")]),
                " sand disk travel distance" => return Some(vec![Mod::num("SandDiskTravelDistance", ModKind::Inc, sign * n)]),
                " movement speed while in stealth" => return Some(vec![with_cond(Mod::num("MovementSpeed", ModKind::Inc, sign * n), "InStealth")]),
                " mana regeneration rate while in stealth" => return Some(vec![with_cond(Mod::num("ManaRegen", ModKind::Inc, sign * n), "InStealth")]),
                " movement speed penalty while readied" => return Some(vec![with_cond(Mod::num("MovementSpeedPenalty", ModKind::Inc, sign * n), "Readied")]),
                " damage while a buried blade is in your presence" => return Some(vec![with_cond(Mod::num("Damage", ModKind::Inc, sign * n), "BuriedBladeInPresence")]),
                " mana cost efficiency of skills used by totems" => return Some(vec![Mod::num("TotemManaCostEfficiency", ModKind::Inc, sign * n)]),
                // PoE2 1.0.1 `Potent Incantation`: "25% increased Mana Cost Efficiency of Spells while you are on low mana"
                " mana cost efficiency of spells while you are on low mana" => {
                    return Some(vec![with_cond(
                        Mod::num("ManaCostEfficiency", ModKind::Inc, sign * n).with_flags(ModFlags::SPELL),
                        "LowMana",
                    )]);
                }
                // PoE2 1.0.1 `Harmony of Elements`: "25% increased Exposure Effect"
                " exposure effect" => {
                    return Some(vec![
                        Mod::num("FireExposureEffect", ModKind::Inc, sign * n),
                        Mod::num("ColdExposureEffect", ModKind::Inc, sign * n),
                        Mod::num("LightningExposureEffect", ModKind::Inc, sign * n),
                    ]);
                }
                // PoE2 1.0.1 `Explosives Expert` & trap notables
                " critical damage bonus with traps" => {
                    return Some(vec![Mod::num("CritMultiplier", ModKind::Inc, sign * n).with_keywords(KeywordFlags::TRAP)]);
                }
                " trap detonation time" => return Some(vec![Mod::num("TrapDetonationTime", ModKind::Inc, sign * n)]),
                // PoE2 1.0.1 `Flamewalker` / `Frostwalker` / `Stormwalker`
                " movement speed penalty from using fire skills while moving" => {
                    return Some(vec![Mod::num("MovementSpeedPenalty", ModKind::Inc, sign * n).with_keywords(KeywordFlags::FIRE)]);
                }
                " movement speed penalty from using cold skills while moving" => {
                    return Some(vec![Mod::num("MovementSpeedPenalty", ModKind::Inc, sign * n).with_keywords(KeywordFlags::COLD)]);
                }
                " movement speed penalty from using lightning skills while moving" => {
                    return Some(vec![Mod::num("MovementSpeedPenalty", ModKind::Inc, sign * n).with_keywords(KeywordFlags::LIGHTNING)]);
                }
                " spell damage while wielding a martial weapon" => {
                    return Some(vec![with_cond(
                        Mod::num("Damage", ModKind::Inc, sign * n).with_flags(ModFlags::SPELL),
                        "WieldingMartialWeapon",
                    )]);
                }
                " damage if you have used a skill from ready stance recently" => {
                    return Some(vec![with_cond(Mod::num("Damage", ModKind::Inc, sign * n), "UsedReadyStanceSkillRecently")]);
                }
                _ => {}
            }
            // "<N>% increased <Stat> if you've consumed a <Charge> in the past <S> seconds"
            if let Some((stat_part, cond_part)) = r.split_once(" if you've consumed a ")
                .or_else(|| r.split_once(" if you've consumed an "))
            {
                if let Some((charge, rest_c)) = take_charge(cond_part) {
                    if let Some(rest_c) = rest_c.strip_prefix(" charge in the past ") {
                        if let Some((_secs, rest_c)) = take_num(rest_c) {
                            if rest_c.strip_prefix(' ').and_then(strip_seconds) == Some("") {
                                let cond = format!("Consumed{charge}ChargeRecently");
                                let m = match stat_part.trim() {
                                    "damage" => Some(Mod::num("Damage", ModKind::Inc, sign * n)),
                                    "armour" => Some(Mod::num("Armour", ModKind::Inc, sign * n)),
                                    "critical damage bonus" => Some(Mod::num("CritMultiplier", ModKind::Inc, sign * n)),
                                    _ => take_dmg_type(stat_part.trim()).and_then(|(dt, rem)| {
                                        (rem == " damage").then(|| Mod::num(&format!("{dt}Damage"), ModKind::Inc, sign * n))
                                    }),
                                };
                                if let Some(m) = m {
                                    return Some(vec![with_cond(m, &cond)]);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Number-prefixed 1.0 patterns
    if let Some((n, rest)) = take_num(s) {
        if rest == " to maximum nightguard per level" {
            return Some(vec![with_mult(Mod::num("Nightguard", ModKind::Base, n), "Level", None)]);
        }
        if rest == " to maximum nightguard" {
            return Some(vec![Mod::num("Nightguard", ModKind::Base, n)]);
        }
        if rest == " to maximum traps" || rest == " to maximum number of traps" {
            return Some(vec![Mod::num("ActiveTrapLimit", ModKind::Base, n)]);
        }
        if rest == " to buried blade limit" {
            return Some(vec![Mod::num("BuriedBladeLimit", ModKind::Base, n)]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_extension_rules_parse_representative_poe2_passives() {
        let m = try_parse("grants skill: kelari's deception").unwrap();
        assert_eq!(m[0].name, "ExtraSkill");

        let m = try_parse("defend with 200% of armour against critical hits").unwrap();
        assert_eq!(m[0].name, "ArmourDefendAgainstCritPercent");
        assert_eq!(m[0].number(), Some(200.0));

        let m = try_parse("3% increased fire damage per endurance charge consumed recently").unwrap();
        assert_eq!(m[0].name, "FireDamage");
        assert_eq!(m[0].kind, ModKind::Inc);
        assert_eq!(m[0].number(), Some(3.0));

        let m = try_parse("-20% increased spirit reservation efficiency").unwrap();
        assert_eq!(m[0].name, "SpiritReservationEfficiency");
        assert_eq!(m[0].number(), Some(-20.0));
        let m2 = try_parse("20% reduced spirit reservation efficiency of skills").unwrap();
        assert_eq!(m2[0].name, "SpiritReservationEfficiency");
        assert_eq!(m2[0].number(), Some(-20.0));
        let m3 = try_parse("5% increased spirit reservation efficiency of skills").unwrap();
        assert_eq!(m3[0].name, "SpiritReservationEfficiency");
        assert_eq!(m3[0].number(), Some(5.0));

        let m = try_parse("your totem limit is doubled").unwrap();
        assert_eq!(m[0].name, "ActiveTotemLimit");
        assert_eq!(m[0].kind, ModKind::More);
        assert_eq!(m[0].number(), Some(100.0));

        let m = try_parse("recover 2% of maximum life and mana when you use a warcry").unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].name, "LifePercentOnWarcry");
        assert_eq!(m[1].name, "ManaPercentOnWarcry");

        let m = try_parse("take 50% less damage over time if you've started taking damage over time in the past second").unwrap();
        assert_eq!(m[0].name, "DamageTaken");
        assert_eq!(m[0].kind, ModKind::More);
        assert_eq!(m[0].number(), Some(-50.0));

        let m = try_parse("dodging can expend up to 2 owl feathers, granting primal bounty 100% more empowerment effect per additional feather expended").unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].number(), Some(2.0));
        assert_eq!(m[1].number(), Some(100.0));

        let m = try_parse("non-unique time-lost jewels have 40% increased radius").unwrap();
        assert_eq!(m[0].name, "NonUniqueTimeLostJewelRadius");
        assert_eq!(m[0].kind, ModKind::Inc);
        assert_eq!(m[0].number(), Some(40.0));

        // 1.0.0 patterns
        assert_eq!(try_parse("you cannot deal damage over time").unwrap()[0].name, "DealNoDamageOverTime");
        assert_eq!(try_parse("50% of armour applies to elemental damage from hits").unwrap()[0].name, "ArmourAppliesToElementalDamageTaken");
        assert_eq!(try_parse("25% of evasion rating is gained as nightguard").unwrap()[0].name, "EvasionGainAsNightguardPercent");
        let tc = try_parse("+10% to total critical hit chance").unwrap();
        assert_eq!((tc[0].name.as_str(), tc[0].number()), ("TotalCritChance", Some(10.0)));
        assert_eq!(try_parse("20% increased trap damage").unwrap()[0].keyword_flags, KeywordFlags::TRAP);
        assert_eq!(try_parse("15% increased trap throwing speed").unwrap()[0].name, "TrapThrowingSpeed");
        assert_eq!(try_parse("+2 to maximum traps").unwrap()[0].name, "ActiveTrapLimit");

        // Real 1.0.0 skilltree-export patterns
        let sp0 = try_parse("you have no spirit").unwrap();
        assert_eq!((sp0[0].name.as_str(), sp0[0].kind.clone(), sp0[0].number()), ("Spirit", ModKind::Override, Some(0.0)));
        assert_eq!(try_parse("base maximum nightguard is 100").unwrap()[0].number(), Some(100.0));
        let ngl = try_parse("+10 to maximum nightguard per level").unwrap();
        assert_eq!((ngl[0].name.as_str(), ngl[0].number()), ("Nightguard", Some(10.0)));
        assert!(ngl[0].tags.iter().any(|t| t.kind == Some(TagKind::Multiplier) && t.str("var") == Some("Level")));
        assert_eq!(
            try_parse("if you would lose energy shield or life from taking damage, reserve that much nightguard instead if able").unwrap()[0].name,
            "EmbraceTheNight"
        );
        assert_eq!(try_parse("nightguard reservation lasts for 5 seconds").unwrap()[0].number(), Some(5.0));
        assert_eq!(
            try_parse("modifiers which add a percentage of maximum energy shield to your stun or ailment threshold add a percentage of maximum mana to your stun or ailment threshold instead").unwrap()[0].name,
            "IndomitableWill"
        );
        assert_eq!(try_parse("withered you inflict also increases chaos hit damage taken").unwrap()[0].name, "WitheredAddsChaosHitDamageTaken");
        assert_eq!(try_parse("you deal no damage over time").unwrap()[0].name, "DealNoDamageOverTime");
        let es_stun = try_parse("add 15% of maximum energy shield to your stun threshold").unwrap();
        assert_eq!((es_stun[0].name.as_str(), es_stun[0].kind.clone(), es_stun[0].number()), ("StunThreshold", ModKind::Base, Some(1.0)));

        // PoE2 1.0.1 tree patterns
        let er = try_parse("non-keystone passive skills in very large radius of allocated keystone passive skills can be allocated without being connected to your tree").unwrap();
        assert_eq!(er[0].name, "AllocateFromNodeRadius");
        let ii = try_parse("6% increased cast speed per spell echoed recently, up to 30%").unwrap();
        assert_eq!((ii[0].name.as_str(), ii[0].number(), ii[0].flags), ("Speed", Some(6.0), ModFlags::CAST));
        let pi = try_parse("25% increased mana cost efficiency of spells while you are on low mana").unwrap();
        assert_eq!((pi[0].name.as_str(), pi[0].number(), pi[0].flags), ("ManaCostEfficiency", Some(25.0), ModFlags::SPELL));
        let ask = try_parse("+2% to maximum resistances of each elemental damage type you have been hit with recently").unwrap();
        assert_eq!((ask[0].name.as_str(), ask[0].number()), ("ElementalResistMax", Some(2.0)));
        let he = try_parse("+1% to all maximum elemental resistances").unwrap();
        assert_eq!(he.len(), 3);
        let ee_exp = try_parse("25% increased exposure effect").unwrap();
        assert_eq!(ee_exp.len(), 3);
        assert_eq!(ee_exp[0].name, "FireExposureEffect");
        let ee_crit = try_parse("40% increased critical damage bonus with traps").unwrap();
        assert_eq!((ee_crit[0].name.as_str(), ee_crit[0].keyword_flags), ("CritMultiplier", KeywordFlags::TRAP));
        let ee_crit_base = try_parse("+40% to critical damage bonus with traps").unwrap();
        assert_eq!((ee_crit_base[0].name.as_str(), ee_crit_base[0].kind.clone(), ee_crit_base[0].number(), ee_crit_base[0].keyword_flags), ("CritMultiplier", ModKind::Base, Some(40.0), KeywordFlags::TRAP));
        let ee_det = try_parse("15% reduced trap detonation time").unwrap();
        assert_eq!((ee_det[0].name.as_str(), ee_det[0].number()), ("TrapDetonationTime", Some(-15.0)));
        let fw = try_parse("5% reduced movement speed penalty from using fire skills while moving").unwrap();
        assert_eq!((fw[0].name.as_str(), fw[0].number(), fw[0].keyword_flags), ("MovementSpeedPenalty", Some(-5.0), KeywordFlags::FIRE));
        let fs = try_parse("enemies ignited by you have -15% to fire resistance").unwrap();
        assert_eq!(fs[0].name, "EnemyModifier");
        let cf = try_parse("chosen skill has 100% increased runic ward cost efficiency and no reservation").unwrap();
        assert_eq!(cf.len(), 2);
        assert_eq!(cf[1].name, "HasNoBaseReservation");
        assert!(es_stun[0].tags.iter().any(|t| t.kind == Some(TagKind::PercentStat) && t.str("stat") == Some("EnergyShield") && t.num("percent") == Some(15.0)));
        assert_eq!(try_parse("add 12% of maximum energy shield to your ailment threshold").unwrap()[0].name, "AilmentThreshold");
        assert_eq!(try_parse("you can apply +2 maximum impales on targets").unwrap()[0].name, "ImpaleStacksMax");
        assert_eq!(try_parse("15% increased damage if you've consumed a frenzy charge in the past 8 seconds").unwrap()[0].name, "Damage");
        assert_eq!(try_parse("2% of damage is taken from mana before life if you've used a mana flask in the past 8 seconds").unwrap()[0].name, "DamageTakenFromManaBeforeLife");

        // PoE2 1.0 Knight mechanics: Inspiring Leader (4661), Righteous Bastion (60095), Enduring Legacy
        let il = try_parse("banners also grant +25% to all elemental resistances for affected targets").unwrap();
        assert_eq!(il.len(), 1);
        assert_eq!((il[0].name.as_str(), il[0].number()), ("BannerExtraElementalResist", Some(25.0)));

        let rb = try_parse("gain guard for 4 seconds equal to 25% of damage blocked").unwrap();
        assert_eq!((rb[0].name.as_str(), rb[0].number()), ("GuardOnBlockDuration", Some(4.0)));
        assert_eq!((rb[1].name.as_str(), rb[1].number()), ("GuardOnBlockPercent", Some(25.0)));

        let el = try_parse("grants skill: level 15 enduring legacy").unwrap();
        assert_eq!(el[0].name, "ExtraSkill");
        assert_eq!(el[1].name, "EnduringLegacy");

        let tr = try_parse("grants skill: level 19 transience").unwrap();
        assert_eq!(tr.len(), 1);
        assert_eq!(tr[0].name, "ExtraSkill");
        assert!(matches!(
            &tr[0].value,
            ModValue::List(ListPayload::Custom(t))
                if t.get("skillId").and_then(Lit::as_str) == Some("TransiencePlayer")
                    && t.get("level").and_then(Lit::as_f64) == Some(19.0)
        ));

        let bm = try_parse("banner skills have 12% increased aura magnitudes").unwrap();
        assert_eq!((bm[0].name.as_str(), bm[0].number()), ("BannerAuraMagnitude", Some(12.0)));

        assert!(try_parse("completely unrelated text 123%").is_none());
    }
}
