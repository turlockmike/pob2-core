//! PoE2 0.5.5 native modifier-parser extensions (Phase 10 Track C, CAP-03 §6.2).
//!
//! These general, data-driven pattern rules run as an opt-in fallback (`ModParser::with_poe2_extensions`)
//! ONLY when PoB2's extracted `parser-rules.json` leaves a line unparsed or partial. Static PoB2
//! parity mode (`poe2_extensions = false`, the default) is 100% unchanged, preserving exact
//! `ModCache.lua` and Phase 0..8 oracle parity.

use crate::flags::{KeywordFlags, ModFlags};
use crate::model::{Mod, ModKind, Tag, TagKind};

/// Try to parse a PoE2 0.5.5 modifier line that PoB2's base rule tables left unparsed or partial.
/// Returns `Some(mods)` only on an exact full-line match; never emits partial remainders.
// @spec CAP-03#6.2, CAP-03#7
pub fn try_parse(line: &str) -> Option<Vec<Mod>> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let s = lower.as_str();

    parse_overflow(s)
        .or_else(|| parse_slow_and_debuff(s))
        .or_else(|| parse_meta_remnant_glory_banner(s))
        .or_else(|| parse_archon_and_infusion(s))
        .or_else(|| parse_charges_combo_parry_recoup(s))
        .or_else(|| parse_unique_and_rune_combat(s))
        .or_else(|| crate::poe2_ext_tree::try_parse(s))
        .or_else(|| crate::poe2_ext_items::try_parse(s))
}

// ----------------------------------------------------------------------------- parsing primitives

/// Parse a leading number (`+15`, `-20`, `3.5`, `50`) and return `(value, remainder)`.
// @spec CAP-03#6.2
pub(crate) fn take_num(s: &str) -> Option<(f64, &str)> {
    let b = s.as_bytes();
    if b.is_empty() {
        return None;
    }
    let mut i = 0;
    if matches!(b[i], b'+' | b'-') {
        i += 1;
    }
    let d_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == d_start || (i == d_start + 1 && b[d_start] == b'.') {
        return None;
    }
    let n: f64 = s[..i].parse().ok()?;
    Some((n, &s[i..]))
}

/// Parse a leading percentage (`15%`, `+20%`, `3.5%`) and return `(value, remainder)`.
// @spec CAP-03#6.2
pub(crate) fn take_pct(s: &str) -> Option<(f64, &str)> {
    let (n, rest) = take_num(s)?;
    let rest = rest.strip_prefix('%')?;
    Some((n, rest))
}

/// Parse a leading polarity word (`increased` / `reduced` or `more` / `less` or `faster` / `slower`),
/// returning `(sign, remainder)`.
// @spec CAP-03#6.2
pub(crate) fn take_inc_red(s: &str) -> Option<(f64, &str)> {
    if let Some(r) = s.strip_prefix("increased") {
        Some((1.0, r))
    } else if let Some(r) = s.strip_prefix("reduced") {
        Some((-1.0, r))
    } else {
        None
    }
}

/// Parse leading `more` (`+1.0`) or `less` (`-1.0`).
// @spec CAP-03#6.2
pub(crate) fn take_more_less(s: &str) -> Option<(f64, &str)> {
    if let Some(r) = s.strip_prefix("more") {
        Some((1.0, r))
    } else if let Some(r) = s.strip_prefix("less") {
        Some((-1.0, r))
    } else {
        None
    }
}

/// Canonical resource pool name (`life` -> `Life`, `mana` -> `Mana`, `energy shield` -> `EnergyShield`,
/// `runic ward` / `ward` -> `Ward`).
// @spec CAP-03#6.2
pub(crate) fn take_pool(s: &str) -> Option<(&'static str, &str)> {
    for (pat, canon) in [
        ("energy shield", "EnergyShield"),
        ("runic ward", "Ward"),
        ("ward", "Ward"),
        ("life", "Life"),
        ("mana", "Mana"),
    ] {
        if let Some(rest) = s.strip_prefix(pat) {
            if rest.is_empty() || !rest.as_bytes()[0].is_ascii_alphabetic() {
                return Some((canon, rest));
            }
        }
    }
    None
}

/// Canonical charge name (`endurance` / `frenzy` / `power`).
// @spec CAP-03#6.2
pub(crate) fn take_charge(s: &str) -> Option<(&'static str, &str)> {
    for (pat, canon) in [("endurance", "Endurance"), ("frenzy", "Frenzy"), ("power", "Power")] {
        if let Some(rest) = s.strip_prefix(pat) {
            if rest.is_empty() || !rest.as_bytes()[0].is_ascii_alphabetic() {
                return Some((canon, rest));
            }
        }
    }
    None
}

/// Canonical damage type name (`physical` / `fire` / `cold` / `lightning` / `chaos`).
// @spec CAP-03#6.2
pub(crate) fn take_dmg_type(s: &str) -> Option<(&'static str, &str)> {
    for (pat, canon) in [
        ("physical", "Physical"),
        ("lightning", "Lightning"),
        ("fire", "Fire"),
        ("cold", "Cold"),
        ("chaos", "Chaos"),
    ] {
        if let Some(rest) = s.strip_prefix(pat) {
            if rest.is_empty() || !rest.as_bytes()[0].is_ascii_alphabetic() {
                return Some((canon, rest));
            }
        }
    }
    None
}

/// Keyword flag corresponding to a canonical damage type.
// @spec CAP-03#6.2
pub(crate) fn dmg_keyword(ty: &str) -> KeywordFlags {
    match ty {
        "Physical" => KeywordFlags::PHYSICAL,
        "Fire" => KeywordFlags::FIRE,
        "Cold" => KeywordFlags::COLD,
        "Lightning" => KeywordFlags::LIGHTNING,
        "Chaos" => KeywordFlags::CHAOS,
        _ => KeywordFlags(0),
    }
}

/// Strip `"second"` or `"seconds"`.
// @spec CAP-03#6.2
pub(crate) fn strip_seconds(s: &str) -> Option<&str> {
    s.strip_prefix("seconds").or_else(|| s.strip_prefix("second"))
}

// ----------------------------------------------------------------------------- 1. Overflow rules

/// Overflow modifier lines (needed by Mana Remnants, Life Remnants, Remnants of Kalguur,
/// Meditate, unique flasks, armours, and belts).
// @spec CAP-03#6.2, CAP-03#7
fn parse_overflow(s: &str) -> Option<Vec<Mod>> {
    // "Can Overflow maximum <Pool> up to <N>%"
    if let Some(r) = s.strip_prefix("can overflow ") {
        let r = r.strip_prefix("maximum ").unwrap_or(r);
        let (pool, r) = take_pool(r)?;
        if let Some(r) = r.strip_prefix(" up to ") {
            let (pct, rem) = take_pct(r)?;
            if rem.is_empty() {
                return Some(vec![
                    Mod::flag(&format!("CanOverflow{pool}")),
                    Mod::num(&format!("{pool}OverflowCap"), ModKind::Base, pct),
                ]);
            }
        }
        if r.is_empty() {
            return Some(vec![Mod::flag(&format!("CanOverflow{pool}"))]);
        }
    }

    // "<Pool> Leech can Overflow [maximum] <Pool>"
    if let Some((src_pool, r)) = take_pool(s) {
        if let Some(r) = r.strip_prefix(" leech can overflow ") {
            let r = r.strip_prefix("maximum ").unwrap_or(r);
            let (dst_pool, rem) = take_pool(r)?;
            if rem.is_empty() && src_pool == dst_pool {
                return Some(vec![
                    Mod::flag(&format!("{src_pool}LeechCanOverflow{dst_pool}")),
                    Mod::flag(&format!("CanOverflow{dst_pool}")),
                ]);
            }
        }
        // "<Pool> recovery can Overflow [maximum] <Pool> [during effect]"
        if let Some(r) = r.strip_prefix(" recovery ") {
            let (source_tag, r) = if let Some(rest) = r.strip_prefix("from flasks ") {
                ("Flask", rest)
            } else if let Some(rest) = r.strip_prefix("from regeneration ") {
                ("Regen", rest)
            } else if let Some(rest) = r.strip_prefix("from remnants ") {
                ("Remnant", rest)
            } else if let Some(rest) = r.strip_prefix("from leech ") {
                ("Leech", rest)
            } else {
                ("Recovery", r)
            };
            let r = r.strip_prefix("can overflow ").or_else(|| r.strip_prefix("overflows "))?;
            let r = r.strip_prefix("maximum ").unwrap_or(r);
            let (dst_pool, rem) = take_pool(r)?;
            let during_flask = rem == " during effect";
            if (rem.is_empty() || during_flask) && src_pool == dst_pool {
                let mut m1 = Mod::flag(&format!("{src_pool}{source_tag}CanOverflow{dst_pool}"));
                let mut m2 = Mod::flag(&format!("CanOverflow{dst_pool}"));
                if during_flask {
                    let t = Tag::condition("UsingFlask");
                    m1.tags.push(t.clone());
                    m2.tags.push(t);
                }
                return Some(vec![m1, m2]);
            }
        }
    }
    None
}

// ----------------------------------------------------------------------------- 2. Slow & Debuff

/// Slowing potency, enemy slow magnitude, and self curse duration lines.
// @spec CAP-03#6.2
fn parse_slow_and_debuff(s: &str) -> Option<Vec<Mod>> {
    // "<N>% reduced/increased Slowing Potency of Debuffs on You"
    if let Some((n, r)) = take_pct(s) {
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                if r == " slowing potency of debuffs on you" {
                    return Some(vec![Mod::num("SlowPotencyOnSelf", ModKind::Inc, sign * n)]);
                }
                if r == " duration of curses on you" {
                    return Some(vec![Mod::num("SelfCurseDuration", ModKind::Inc, sign * n)]);
                }
            }
        }
    }
    // "Debuffs you inflict have <N>% increased/reduced Slow Magnitude"
    if let Some(r) = s.strip_prefix("debuffs you inflict have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " slow magnitude" {
            return Some(vec![Mod::num("EnemySlowMagnitude", ModKind::Inc, sign * n)]);
        }
    }
    None
}

// ----------------------------------------------------------------------------- 3. Meta, Remnants, Glory, Banners, Seals, Invocations

/// Meta Energy, Remnants pickup/effect, Glory generation, Banners, Seals, and Invocations.
// @spec CAP-03#6.2
fn parse_meta_remnant_glory_banner(s: &str) -> Option<Vec<Mod>> {
    // "Meta Skills gain <N>% increased/reduced Energy"
    if let Some(r) = s.strip_prefix("meta skills gain ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " energy" {
            return Some(vec![Mod::num("MetaEnergyGain", ModKind::Inc, sign * n)]);
        }
    }
    // "Remnants can be collected from <N>% further away"
    if let Some(r) = s.strip_prefix("remnants can be collected from ") {
        let (n, r) = take_pct(r)?;
        if r == " further away" {
            return Some(vec![Mod::num("RemnantPickupRange", ModKind::Inc, n)]);
        }
    }
    // "Remnants you create have <N>% increased/reduced effect"
    if let Some(r) = s.strip_prefix("remnants you create have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " effect" {
            return Some(vec![Mod::num("RemnantEffect", ModKind::Inc, sign * n)]);
        }
    }
    // "<N>% increased/reduced Glory generation [for Banner Skills]"
    if let Some((n, r)) = take_pct(s) {
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                if r == " glory generation" {
                    return Some(vec![Mod::num("GloryGeneration", ModKind::Inc, sign * n)]);
                }
                if r == " glory generation for banner skills" {
                    return Some(vec![Mod::num("BannerGloryGeneration", ModKind::Inc, sign * n)]);
                }
            }
        }
    }
    // "Banners gain <N> Glory per second"
    if let Some(r) = s.strip_prefix("banners gain ") {
        let (n, r) = take_num(r)?;
        if r == " glory per second" {
            return Some(vec![Mod::num("BannerGloryPerSecond", ModKind::Base, n)]);
        }
    }
    if s == "banners always have maximum valour" {
        return Some(vec![Mod::flag("BannerAlwaysMaxValour")]);
    }
    if let Some(r) = s.strip_prefix("banner buffs linger on you for ") {
        let (n, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " after you leave the area" {
                return Some(vec![Mod::num("BannerLingerDuration", ModKind::Base, n)]);
            }
        }
    }
    if let Some(r) = s.strip_prefix("banners also grant ") {
        let (n, r) = take_pct(r)?;
        if r == " of life regenerated per second to affected targets" {
            let mut m = Mod::num("LifeRegenPercent", ModKind::Base, n);
            m.tags.push(Tag::condition("BannerActive"));
            return Some(vec![m]);
        }
    }
    // "Sealed Skills have <N>% increased/reduced Seal gain frequency"
    if let Some(r) = s.strip_prefix("sealed skills have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " seal gain frequency" {
            return Some(vec![Mod::num("SealGainFrequency", ModKind::Inc, sign * n)]);
        }
    }
    // "Invocation Spells have <N>% increased/reduced Critical Damage Bonus"
    if let Some(r) = s.strip_prefix("invocation spells have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " critical damage bonus" {
            let mut m = Mod::num("CritMultiplier", ModKind::Inc, sign * n);
            m.flags = ModFlags::SPELL;
            m.tags.push(Tag::condition("InvocationSpell"));
            return Some(vec![m]);
        }
    }
    // "Invocated Spells have <N>% chance to consume half as much Energy"
    if let Some(r) = s.strip_prefix("invocated spells have ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to consume half as much energy" {
            return Some(vec![Mod::num("InvocationHalfEnergyChance", ModKind::Base, n)]);
        }
    }
    // "Invocated skills have <N>% increased/reduced Maximum Energy"
    if let Some(r) = s.strip_prefix("invocated skills have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " maximum energy" {
            return Some(vec![Mod::num("InvocationMaxEnergy", ModKind::Inc, sign * n)]);
        }
    }
    None
}

// ----------------------------------------------------------------------------- 4. Archon & Infusions

/// Archon Buff modifiers and Elemental Infusion modifiers.
// @spec CAP-03#6.2
fn parse_archon_and_infusion(s: &str) -> Option<Vec<Mod>> {
    // "Skills have <N>% chance to not remove Elemental Infusions but still count as consuming them"
    if let Some(r) = s.strip_prefix("skills have ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to not remove elemental infusions but still count as consuming them" {
            return Some(vec![Mod::num("PreserveElementalInfusionOnConsumeChance", ModKind::Base, n)]);
        }
    }
    // "<N>% increased/reduced Archon Buff duration / effect of Archon Buffs on you / Elemental Infusion duration"
    if let Some((n, r)) = take_pct(s) {
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                if r == " archon buff duration" {
                    return Some(vec![Mod::num("ArchonBuffDuration", ModKind::Inc, sign * n)]);
                }
                if r == " effect of archon buffs on you" {
                    return Some(vec![Mod::num("ArchonBuffEffect", ModKind::Inc, sign * n)]);
                }
                if r == " elemental infusion duration" {
                    return Some(vec![Mod::num("ElementalInfusionDuration", ModKind::Inc, sign * n)]);
                }
            }
        }
        // "<N>% chance when collecting an Elemental Infusion to gain an additional Elemental Infusion of the same type"
        if r == " chance when collecting an elemental infusion to gain an additional elemental infusion of the same type" {
            return Some(vec![Mod::num("AdditionalElementalInfusionChance", ModKind::Base, n)]);
        }
    }
    // "+<N> to maximum number of Elemental Infusions"
    if let Some((n, r)) = take_num(s) {
        if r == " to maximum number of elemental infusions" {
            return Some(vec![Mod::num("MaxElementalInfusions", ModKind::Base, n)]);
        }
    }
    // "Archon recovery period expires <N>% faster/slower"
    if let Some(r) = s.strip_prefix("archon recovery period expires ") {
        let (n, r) = take_pct(r)?;
        if r == " faster" {
            return Some(vec![Mod::num("ArchonRecoveryExpiryRate", ModKind::Inc, n)]);
        }
        if r == " slower" {
            return Some(vec![Mod::num("ArchonRecoveryExpiryRate", ModKind::Inc, -n)]);
        }
    }
    if s == "archon buffs have no recovery period after you lose one" {
        return Some(vec![Mod::flag("ArchonNoRecoveryPeriod")]);
    }
    // "Archon Buffs also grant ..."
    if let Some(r) = s.strip_prefix("archon buffs also grant ") {
        let (n, r) = take_pct(r)?;
        if r == " to all elemental resistances" {
            let mut m = Mod::num("ElementalResist", ModKind::Base, n);
            m.tags.push(Tag::condition("ArchonBuff"));
            return Some(vec![m]);
        }
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                let stat = match r {
                    " critical damage bonus" => Some("CritMultiplier"),
                    " critical hit chance" => Some("CritChance"),
                    " movement speed" => Some("MovementSpeed"),
                    _ => None,
                };
                if let Some(stat) = stat {
                    let mut m = Mod::num(stat, ModKind::Inc, sign * n);
                    m.tags.push(Tag::condition("ArchonBuff"));
                    return Some(vec![m]);
                }
            }
        }
    }
    None
}

// ----------------------------------------------------------------------------- 5. Charges, Combo, Volatility, Parry, Offerings, Recoup

/// Charges, Combo, Volatility, Parry, Offerings, Armour Break Duration, and Recoup Speed lines.
// @spec CAP-03#6.2
fn parse_charges_combo_parry_recoup(s: &str) -> Option<Vec<Mod>> {
    if let Some((n, r)) = take_pct(s) {
        // "<N>% increased/reduced ..."
        if let Some(r) = r.strip_prefix(' ') {
            if let Some((sign, r)) = take_inc_red(r) {
                if r == " speed of recoup effects" {
                    return Some(vec![Mod::num("RecoupSpeed", ModKind::Inc, sign * n)]);
                }
                if r == " stun threshold while parrying" {
                    let mut m = Mod::num("StunThreshold", ModKind::Inc, sign * n);
                    m.tags.push(Tag::condition("Parrying"));
                    return Some(vec![m]);
                }
                if r == " parry hit area of effect" {
                    let mut m = Mod::num("AreaOfEffect", ModKind::Inc, sign * n);
                    m.tags.push(Tag::condition("Parrying"));
                    return Some(vec![m]);
                }
                if r == " armour break duration" {
                    return Some(vec![Mod::num("ArmourBreakDuration", ModKind::Inc, sign * n)]);
                }
                if r == " pin duration" {
                    return Some(vec![Mod::num("EnemyPinDuration", ModKind::Inc, sign * n)]);
                }
                if r == " effect of puppet master" {
                    return Some(vec![Mod::num("PuppetMasterEffect", ModKind::Inc, sign * n)]);
                }
                if r == " guard gained" {
                    return Some(vec![Mod::num("GuardGained", ModKind::Inc, sign * n)]);
                }
            }
            // "<N>% chance ..."
            if let Some(r) = r.strip_prefix("chance ") {
                if r == "to create an additional remnant" {
                    return Some(vec![Mod::num("AdditionalRemnantChance", ModKind::Base, n)]);
                }
                if r == "to not destroy corpses when consuming corpses" {
                    return Some(vec![Mod::num("ChanceToNotDestroyConsumedCorpse", ModKind::Base, n)]);
                }
                if let Some(r) = r.strip_prefix("for projectiles to pierce enemies within ") {
                    let (dist, r) = take_num(r)?;
                    if r == "m distance of you" {
                        let mut m = Mod::num("PierceChance", ModKind::Base, n);
                        m.tags.push(Tag::new(TagKind::Other("MaxDistance".into())).with("dist", dist));
                        return Some(vec![m]);
                    }
                }
                if r == "to gain volatility on kill" {
                    return Some(vec![Mod::num("VolatilityOnKillChance", ModKind::Base, n)]);
                }
                if r == "to gain volatility when you are stunned" {
                    return Some(vec![Mod::num("VolatilityOnStunnedChance", ModKind::Base, n)]);
                }
                if r == "to build an additional combo on hit" {
                    return Some(vec![Mod::num("AdditionalComboOnHitChance", ModKind::Base, n)]);
                }
                // "when you gain a/an <Charge> Charge to gain an additional <Charge> Charge"
                if let Some(r) = r.strip_prefix("when you gain an ").or_else(|| r.strip_prefix("when you gain a ")) {
                    let (ch1, r) = take_charge(r)?;
                    let r = r.strip_prefix(" charge to gain an additional ")?;
                    let (ch2, r) = take_charge(r)?;
                    if r == " charge" && ch1 == ch2 {
                        return Some(vec![Mod::num(&format!("Additional{ch1}ChargeOnGainChance"), ModKind::Base, n)]);
                    }
                }
                // "that if you would gain <Charge> Charges, you instead gain up to [your] maximum [number of] <Charge> Charges"
                if let Some(r) = r.strip_prefix("that if you would gain ") {
                    let (ch1, r) = take_charge(r)?;
                    let r = r.strip_prefix(" charges, you instead gain up to ")?;
                    let r = r.strip_prefix("your ").unwrap_or(r);
                    let r = r.strip_prefix("maximum ")?;
                    let r = r.strip_prefix("number of ").unwrap_or(r);
                    let (ch2, r) = take_charge(r)?;
                    if r == " charges" && ch1 == ch2 {
                        return Some(vec![Mod::num(&format!("GainMax{ch1}ChargesChance"), ModKind::Base, n)]);
                    }
                }
            }
            if r == "surpassing chance to gain a puppet master stack whenever you use a command skill" {
                return Some(vec![Mod::num("PuppetMasterStackOnCommandChance", ModKind::Base, n)]);
            }
        }
    }
    // "Offerings have <N>% increased/reduced Maximum Life"
    if let Some(r) = s.strip_prefix("offerings have ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_inc_red(r)?;
        if r == " maximum life" {
            return Some(vec![Mod::num("OfferingLife", ModKind::Inc, sign * n)]);
        }
    }
    // "Recover <N>% of [your] maximum <Pool> for each <Charge> Charge consumed"
    // "Recover <N>% of [your] maximum <Pool> when you consume a <Charge> Charge"
    if let Some(r) = s.strip_prefix("recover ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" of ") {
            let r = r.strip_prefix("your ").unwrap_or(r);
            if let Some(r) = r.strip_prefix("maximum ") {
                let (pool, r) = take_pool(r)?;
                if let Some(r) = r.strip_prefix(" for each ") {
                    let (ch, r) = take_charge(r)?;
                    if r == " charge consumed" {
                        return Some(vec![Mod::num(&format!("{pool}PercentRecoveredOnConsume{ch}Charge"), ModKind::Base, n)]);
                    }
                }
                if let Some(r) = r.strip_prefix(" when you consume a ") {
                    let (ch, r) = take_charge(r)?;
                    if r == " charge" {
                        return Some(vec![Mod::num(&format!("{pool}PercentRecoveredOnConsume{ch}Charge"), ModKind::Base, n)]);
                    }
                }
                if r == " when an enemy dies in your presence" {
                    return Some(vec![Mod::num(&format!("{pool}PercentOnKillInPresence"), ModKind::Base, n)]);
                }
                if r == " when one of your minions is revived" {
                    return Some(vec![Mod::num(&format!("{pool}PercentOnMinionRevived"), ModKind::Base, n)]);
                }
            }
            if r == "missing life before being hit by an enemy" {
                return Some(vec![Mod::num("MissingLifePercentRecoveredBeforeHit", ModKind::Base, n)]);
            }
        }
    }
    // "Regenerate <N>% of maximum Life over <T> second[s] when Stunned"
    if let Some(r) = s.strip_prefix("regenerate ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" of maximum life over ") {
            let (secs, r) = take_num(r)?;
            if secs > 0.0 {
                if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                    if r == " when stunned" {
                        let mut m = Mod::num("LifeRegenPercent", ModKind::Base, n / secs);
                        m.tags.push(Tag::condition("StunnedRecently"));
                        return Some(vec![m]);
                    }
                }
            }
        }
    }
    None
}

// ----------------------------------------------------------------------------- 6. Unique & Rune Combat Lines

/// High-frequency unique item and rune/soul core/idol combat lines.
// @spec CAP-03#6.2, CAP-03#7
fn parse_unique_and_rune_combat(s: &str) -> Option<Vec<Mod>> {
    // "Take <N>% less/more Damage from Hits"
    if let Some(r) = s.strip_prefix("take ") {
        let (n, r) = take_pct(r)?;
        let r = r.strip_prefix(' ')?;
        let (sign, r) = take_more_less(r)?;
        if r == " damage from hits" {
            let mut m = Mod::num("DamageTaken", ModKind::More, sign * n);
            m.flags = ModFlags::HIT;
            return Some(vec![m]);
        }
    }
    // "<DmgType> Skills Chain +<N> times"
    if let Some((ty, r)) = take_dmg_type(s) {
        if let Some(r) = r.strip_prefix(" skills chain ") {
            let (n, r) = take_num(r)?;
            if r == " times" || r == " time" {
                let mut m = Mod::num("ChainCountMax", ModKind::Base, n);
                m.keyword_flags = dmg_keyword(ty);
                return Some(vec![m]);
            }
        }
        // "<DmgType> Damage of Enemies Hitting you is Unlucky"
        if r == " damage of enemies hitting you is unlucky" {
            return Some(vec![Mod::flag(&format!("{ty}DamageTakenUnlucky"))]);
        }
    }
    if s == "strikes deal splash damage" {
        let mut m = Mod::flag("StrikeSplash");
        m.flags = ModFlags::MELEE;
        return Some(vec![m]);
    }
    // "Gain Arcane Surge when a Minion Dies"
    if s == "gain arcane surge when a minion dies" {
        let mut m = Mod::flag("Condition:ArcaneSurge");
        m.tags.push(Tag::condition("MinionDiedRecently"));
        return Some(vec![m]);
    }
    // "Gain Onslaught for <T> seconds when a Minion Dies"
    if let Some(r) = s.strip_prefix("gain onslaught for ") {
        let (_secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r == " when a minion dies" {
                let mut m = Mod::flag("Condition:Onslaught");
                m.tags.push(Tag::condition("MinionDiedRecently"));
                return Some(vec![m]);
            }
        }
    }
    // "Gain <N>% of Damage as <Type> Damage per Undead Minion"
    if let Some(r) = s.strip_prefix("gain ") {
        if let Some((n, r)) = take_pct(r) {
            if let Some(r) = r.strip_prefix(" of damage as ") {
                if let Some((ty, r)) = take_dmg_type(r) {
                    if r == " damage per undead minion" {
                        let mut m = Mod::num(&format!("DamageGainAs{ty}"), ModKind::Base, n);
                        m.tags.push(Tag::new(TagKind::Multiplier).with("var", "UndeadMinion"));
                        return Some(vec![m]);
                    }
                }
            }
        }
    }
    // "Projectiles have <N>% chance for an additional Projectile when Forking"
    if let Some(r) = s.strip_prefix("projectiles have ") {
        let (n, r) = take_pct(r)?;
        if r == " chance for an additional projectile when forking" {
            return Some(vec![Mod::num("AdditionalForkProjectileChance", ModKind::Base, n)]);
        }
    }
    // "Ignites you inflict spread to other Enemies that stay within <R> metres for <T> second[s]"
    if let Some(r) = s.strip_prefix("ignites you inflict spread to other enemies that stay within ") {
        let (radius, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(" metres for ") {
            let (_secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if r.is_empty() {
                    return Some(vec![Mod::num("IgniteProlifRadius", ModKind::Base, radius)]);
                }
            }
        }
    }
    // "Increases Movement Speed by <A>%, plus <B>% per <C> Evasion Rating, up to a maximum of <D>%"
    if let Some(r) = s.strip_prefix("increases movement speed by ") {
        let (base_ms, r) = take_pct(r)?;
        let r = r.strip_prefix(", plus ")?;
        let (per_ms, r) = take_pct(r)?;
        let r = r.strip_prefix(" per ")?;
        let (div, r) = take_num(r)?;
        let r = r.strip_prefix(" evasion rating, up to a maximum of ")?;
        let (cap_ms, r) = take_pct(r)?;
        if r.is_empty() && div > 0.0 {
            let extra_cap = (cap_ms - base_ms).max(0.0);
            let mut scaled = Mod::num("MovementSpeed", ModKind::Inc, per_ms);
            scaled.tags.push(
                Tag::new(TagKind::PerStat)
                    .with("stat", "Evasion")
                    .with("div", div)
                    .with("limit", extra_cap)
                    .with("limitTotal", true),
            );
            return Some(vec![Mod::num("MovementSpeed", ModKind::Inc, base_ms), scaled]);
        }
    }
    // "Using a Mana Flask grants Guard equal to <N>% of Flask's recovery amount for <T> seconds"
    if let Some(r) = s.strip_prefix("using a mana flask grants guard equal to ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" of flask's recovery amount for ") {
            let (secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if r.is_empty() {
                    return Some(vec![
                        Mod::num("ManaFlaskGuardPercent", ModKind::Base, n),
                        Mod::num("ManaFlaskGuardDuration", ModKind::Base, secs),
                    ]);
                }
            }
        }
    }
    // "Excess Life Recovery added as Guard for <T> seconds"
    if let Some(r) = s.strip_prefix("excess life recovery added as guard for ") {
        let (secs, r) = take_num(r)?;
        if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
            if r.is_empty() {
                return Some(vec![Mod::num("ExcessLifeRecoveryAsGuardDuration", ModKind::Base, secs)]);
            }
        }
    }
    // "Attacks with this Weapon have <N>% chance to inflict Exposure"
    if let Some(r) = s.strip_prefix("attacks with this weapon have ") {
        let (n, r) = take_pct(r)?;
        if r == " chance to inflict exposure" {
            let mut m = Mod::num("ExposureOnHitChance", ModKind::Base, n);
            m.flags = ModFlags::ATTACK;
            return Some(vec![m]);
        }
    }
    // "Attacks Break Armour equal to <N>% of maximum Runic Ward"
    if let Some(r) = s.strip_prefix("attacks break armour equal to ") {
        let (n, r) = take_pct(r)?;
        if r == " of maximum runic ward" {
            let mut m = Mod::num("ArmourBreakFromWardPercent", ModKind::Base, n);
            m.flags = ModFlags::ATTACK;
            return Some(vec![m]);
        }
    }
    // "Attacks spend <N>% of your maximum Runic Ward if possible to gain that much added Physical damage"
    if let Some(r) = s.strip_prefix("attacks spend ") {
        let (n, r) = take_pct(r)?;
        if r == " of your maximum runic ward if possible to gain that much added physical damage" {
            let mut m = Mod::num("WardSpentForAddedPhysPercent", ModKind::Base, n);
            m.flags = ModFlags::ATTACK;
            return Some(vec![m]);
        }
    }
    // "Companions in your Presence have <N>% to <DmgType> Resistance"
    if let Some(r) = s.strip_prefix("companions in your presence have ") {
        let (n, r) = take_pct(r)?;
        if let Some(r) = r.strip_prefix(" to ") {
            if let Some((ty, r)) = take_dmg_type(r) {
                if r == " resistance" {
                    return Some(vec![Mod::num(&format!("Companion{ty}Resist"), ModKind::Base, n)]);
                }
            }
        }
    }
    // Leading-percentage unique & rune lines
    if let Some((n, r)) = take_pct(s) {
        if r == " of your base life regeneration is granted to allies in your presence" {
            return Some(vec![Mod::num("BaseLifeRegenGrantedToAlliesPercent", ModKind::Base, n)]);
        }
        if r == " chance for spell damage with critical hits to be lucky" {
            let mut m = Mod::num("LuckySpellCritDamageChance", ModKind::Base, n);
            m.flags = ModFlags::SPELL;
            return Some(vec![m]);
        }
        if r == " chance to deal your thorns damage to enemies you hit with melee attacks" {
            let mut m = Mod::num("ThornsOnMeleeHitChance", ModKind::Base, n);
            m.flags = ModFlags::MELEE;
            return Some(vec![m]);
        }
        if r == " chance for slam skills you use yourself to cause an additional aftershock" {
            return Some(vec![Mod::num("SlamAdditionalAftershockChance", ModKind::Base, n)]);
        }
        if r == " chance for damage of enemies hitting you to be unlucky" {
            return Some(vec![Mod::num("EnemyHitDamageUnluckyChance", ModKind::Base, n)]);
        }
        // "<N>% chance to Intimidate Enemies for <T> seconds on Hit"
        if let Some(r) = r.strip_prefix(" chance to intimidate enemies for ") {
            let (_secs, r) = take_num(r)?;
            if let Some(r) = r.strip_prefix(' ').and_then(strip_seconds) {
                if r == " on hit" {
                    return Some(vec![
                        Mod::flag("Condition:CanIntimidate"),
                        Mod::num("IntimidateOnHitChance", ModKind::Base, n),
                    ]);
                }
            }
        }
        // "+<N>% to <E1> and <E2> Resistances per Equipped Item with a <E3> Resistance Modifier"
        if let Some(r) = r.strip_prefix(" to ") {
            if let Some((e1, r)) = take_dmg_type(r) {
                if let Some(r) = r.strip_prefix(" and ") {
                    if let Some((e2, r)) = take_dmg_type(r) {
                        if let Some(r) = r.strip_prefix(" resistances per equipped item with a ") {
                            if let Some((e3, r)) = take_dmg_type(r) {
                                if r == " resistance modifier" {
                                    let tag = Tag::new(TagKind::Multiplier).with("var", format!("EquippedItemWith{e3}Resist"));
                                    let mut m1 = Mod::num(&format!("{e1}Resist"), ModKind::Base, n);
                                    m1.tags.push(tag.clone());
                                    let mut m2 = Mod::num(&format!("{e2}Resist"), ModKind::Base, n);
                                    m2.tags.push(tag);
                                    return Some(vec![m1, m2]);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-03#6.2, CAP-03#7
    #[test]
    fn overflow_rules_cover_all_poe2_pools_and_sources() {
        let m = try_parse("Can Overflow maximum Mana up to 200%").expect("mana overflow cap");
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].name, "CanOverflowMana");
        assert_eq!(m[0].kind, ModKind::Flag);
        assert_eq!(m[1].name, "ManaOverflowCap");
        assert_eq!(m[1].number(), Some(200.0));

        let m = try_parse("Can Overflow maximum Energy Shield up to 150%").expect("es overflow cap");
        assert_eq!(m[1].name, "EnergyShieldOverflowCap");
        assert_eq!(m[1].number(), Some(150.0));

        let m = try_parse("Can Overflow maximum Runic Ward up to 200%").expect("ward overflow cap");
        assert_eq!(m[1].name, "WardOverflowCap");
        assert_eq!(m[1].number(), Some(200.0));

        let m = try_parse("Life Leech can Overflow Maximum Life").expect("life leech overflow");
        assert_eq!(m[0].name, "LifeLeechCanOverflowLife");
        assert_eq!(m[1].name, "CanOverflowLife");

        let m = try_parse("Life Recovery from Flasks can Overflow Maximum Life").expect("life flask overflow");
        assert_eq!(m[0].name, "LifeFlaskCanOverflowLife");

        let m = try_parse("Mana Recovery from Flasks can Overflow maximum Mana during Effect").expect("mana flask overflow");
        assert_eq!(m[0].name, "ManaFlaskCanOverflowMana");
        assert_eq!(m[0].tags, vec![Tag::condition("UsingFlask")]);

        let m = try_parse("Mana Recovery from Regeneration Overflows maximum Mana").expect("mana regen overflow");
        assert_eq!(m[0].name, "ManaRegenCanOverflowMana");

        let m = try_parse("Runic Ward recovery can Overflow maximum Runic Ward").expect("ward overflow");
        assert_eq!(m[0].name, "WardRecoveryCanOverflowWard");
        assert_eq!(m[1].name, "CanOverflowWard");

        // Mismatched source/destination pool rejected
        assert!(try_parse("Life Recovery from Flasks can Overflow maximum Mana").is_none());
    }

    // @spec CAP-03#6.2
    #[test]
    fn passive_and_unique_top_combat_lines_parse_deterministically() {
        let m = try_parse("5% reduced Slowing Potency of Debuffs on You").unwrap();
        assert_eq!(m[0].name, "SlowPotencyOnSelf");
        assert_eq!(m[0].kind, ModKind::Inc);
        assert_eq!(m[0].number(), Some(-5.0));

        let m = try_parse("Debuffs you inflict have 16% increased Slow Magnitude").unwrap();
        assert_eq!(m[0].name, "EnemySlowMagnitude");
        assert_eq!(m[0].number(), Some(16.0));

        let m = try_parse("Meta Skills gain 15% increased Energy").unwrap();
        assert_eq!(m[0].name, "MetaEnergyGain");
        assert_eq!(m[0].number(), Some(15.0));

        let m = try_parse("Remnants can be collected from 50% further away").unwrap();
        assert_eq!(m[0].name, "RemnantPickupRange");
        assert_eq!(m[0].number(), Some(50.0));

        let m = try_parse("15% increased Glory generation").unwrap();
        assert_eq!(m[0].name, "GloryGeneration");
        assert_eq!(m[0].number(), Some(15.0));

        let m = try_parse("20% increased Glory generation for Banner Skills").unwrap();
        assert_eq!(m[0].name, "BannerGloryGeneration");
        assert_eq!(m[0].number(), Some(20.0));

        let m = try_parse("15% increased Archon Buff duration").unwrap();
        assert_eq!(m[0].name, "ArchonBuffDuration");
        assert_eq!(m[0].number(), Some(15.0));

        let m = try_parse("Archon recovery period expires 30% slower").unwrap();
        assert_eq!(m[0].name, "ArchonRecoveryExpiryRate");
        assert_eq!(m[0].number(), Some(-30.0));

        let m = try_parse("20% increased speed of Recoup Effects").unwrap();
        assert_eq!(m[0].name, "RecoupSpeed");
        assert_eq!(m[0].number(), Some(20.0));

        let m = try_parse("15% chance when you gain a Frenzy Charge to gain an additional Frenzy Charge").unwrap();
        assert_eq!(m[0].name, "AdditionalFrenzyChargeOnGainChance");
        assert_eq!(m[0].number(), Some(15.0));

        let m = try_parse("50% chance when you gain an Endurance Charge to gain an additional Endurance Charge").unwrap();
        assert_eq!(m[0].name, "AdditionalEnduranceChargeOnGainChance");
        assert_eq!(m[0].number(), Some(50.0));

        let m = try_parse("15% increased Pin duration").unwrap();
        assert_eq!(m[0].name, "EnemyPinDuration");
        assert_eq!(m[0].number(), Some(15.0));

        let m = try_parse("10% chance to create an additional Remnant").unwrap();
        assert_eq!(m[0].name, "AdditionalRemnantChance");
        assert_eq!(m[0].number(), Some(10.0));

        let m = try_parse("15% increased Effect of Puppet Master").unwrap();
        assert_eq!(m[0].name, "PuppetMasterEffect");
        assert_eq!(m[0].number(), Some(15.0));

        let m = try_parse("15% chance to not destroy Corpses when Consuming Corpses").unwrap();
        assert_eq!(m[0].name, "ChanceToNotDestroyConsumedCorpse");
        assert_eq!(m[0].number(), Some(15.0));

        let m = try_parse("Skills have 5% chance to not remove Elemental Infusions but still count as consuming them").unwrap();
        assert_eq!(m[0].name, "PreserveElementalInfusionOnConsumeChance");
        assert_eq!(m[0].number(), Some(5.0));

        let m = try_parse("25% chance for Projectiles to Pierce Enemies within 3m distance of you").unwrap();
        assert_eq!(m[0].name, "PierceChance");
        assert_eq!(m[0].number(), Some(25.0));
        assert_eq!(m[0].tags[0].num("dist"), Some(3.0));

        let m = try_parse("2% chance that if you would gain Power Charges, you instead gain up to your maximum number of Power Charges").unwrap();
        assert_eq!(m[0].name, "GainMaxPowerChargesChance");
        assert_eq!(m[0].number(), Some(2.0));

        let m = try_parse("Take 30% less Damage from Hits").unwrap();
        assert_eq!(m[0].name, "DamageTaken");
        assert_eq!(m[0].kind, ModKind::More);
        assert_eq!(m[0].number(), Some(-30.0));
        assert_eq!(m[0].flags, ModFlags::HIT);

        let m = try_parse("Lightning Skills Chain +1 times").unwrap();
        assert_eq!(m[0].name, "ChainCountMax");
        assert_eq!(m[0].number(), Some(1.0));
        assert_eq!(m[0].keyword_flags, KeywordFlags::LIGHTNING);

        let m = try_parse("Increases Movement Speed by 25%, plus 1% per 500 Evasion Rating, up to a maximum of 75%").unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].name, "MovementSpeed");
        assert_eq!(m[0].number(), Some(25.0));
        assert_eq!(m[1].tags[0].num("div"), Some(500.0));
        assert_eq!(m[1].tags[0].num("limit"), Some(50.0));

        let m = try_parse("+8% to Cold and Lightning Resistances per Equipped Item with a Fire Resistance Modifier").unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].name, "ColdResist");
        assert_eq!(m[1].name, "LightningResist");

        // Unrelated text does not match
        assert!(try_parse("Corrupting will always result in change").is_none());
        assert!(try_parse("Random unrecognised text 42%").is_none());
    }
}
