//! PoE2 0.5.5 item modifier rules: uniques, runes / soul cores / idols / abyssal eyes, base
//! implicits, flask / charm and affix lines (Phase 10 coverage blitz, CAP-03 §6.2).
//!
//! Called from [`crate::poe2_ext::try_parse`] as the last fallback, so it only ever runs when the
//! extracted PoB2 rules left a line unparsed or partial *and* `poe2_extensions` is on. Static PoB2
//! parity mode never reaches this module.
//!
//! Matching is exact: the lower-cased line is reduced to a number template (same tokenisation as
//! [`crate::parser::number_template`]); `reduced` / `less` / `slower` are folded into `increased` /
//! `more` / `faster` with the number negated. A line parses only when its whole template equals a
//! known rule or a whole-line rule family; there is no prefix wildcard or catch-all.

use crate::flags::{KeywordFlags, ModFlags};
use crate::model::{Mod, ModKind, ModValue, Tag, TagKind};

/// Parse one lower-cased, trimmed PoE2 item line.
// @spec CAP-03#6.2, CAP-03#7
pub fn try_parse(s: &str) -> Option<Vec<Mod>> {
    let (t, n) = template(s);
    families(&t, &n, s).or_else(|| rules_unique(&t, &n)).or_else(|| rules_rune(&t, &n)).or_else(|| rules_base(&t, &n))
}

// ----------------------------------------------------------------------------- template + helpers

/// `(template, numbers)`: every number token becomes `{num}`; polarity words after `{num}%` fold to
/// the positive form with that number negated.
// @spec CAP-03#6.2
fn template(s: &str) -> (String, Vec<f64>) {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut nums = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let mut j = i;
        if matches!(b[j], b'+' | b'-') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j < b.len() && b[j] == b'.' {
                j += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            nums.push(s[i..j].parse::<f64>().unwrap_or(0.0));
            out.push_str("{num}");
            i = j;
            continue;
        }
        let len = s[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&s[i..i + len]);
        i += len;
    }
    for (neg, pos) in [("% reduced ", "% increased "), ("% less ", "% more "), ("% slower", "% faster")] {
        while let Some(p) = out.find(&format!("{{num}}{neg}")) {
            let idx = out[..p].matches("{num}").count();
            if let Some(v) = nums.get_mut(idx) {
                *v = -*v;
            }
            out.replace_range(p + 5..p + 5 + neg.len(), pos);
        }
    }
    (out, nums)
}

/// `BASE` numeric mod.
// @spec CAP-03#6.2
fn b(name: &str, v: f64) -> Mod {
    Mod::num(name, ModKind::Base, v)
}

/// `INC` numeric mod (negative = reduced).
// @spec CAP-03#6.2
fn inc(name: &str, v: f64) -> Mod {
    Mod::num(name, ModKind::Inc, v)
}

/// `MORE` numeric mod (negative = less).
// @spec CAP-03#6.2
fn more(name: &str, v: f64) -> Mod {
    Mod::num(name, ModKind::More, v)
}

/// `FLAG` mod.
// @spec CAP-03#6.2
fn f(name: &str) -> Mod {
    Mod::flag(name)
}

/// Add a `Condition` tag.
// @spec CAP-03#6.2, CAP-03#4.2
fn c(m: Mod, cond: &str) -> Mod {
    m.tag(Tag::condition(cond))
}

/// Add a `Multiplier` tag (`var`).
// @spec CAP-03#6.2, CAP-03#4.2
fn per(m: Mod, var: &str) -> Mod {
    m.tag(Tag::new(TagKind::Multiplier).with("var", var))
}

/// Add a `PerStat` tag (`stat`, `div`).
// @spec CAP-03#6.2, CAP-03#4.2
fn per_stat(m: Mod, stat: &str, div: f64) -> Mod {
    m.tag(Tag::new(TagKind::PerStat).with("stat", stat).with("div", div))
}

/// String-valued `LIST` mod (`Keystone`, granted skill names, …).
// @spec CAP-03#6.2
fn list(name: &str, v: &str) -> Mod {
    Mod::new(name, ModKind::List, ModValue::Str(v.to_string()))
}

/// `Title Case` → `TitleCase` identifier fragment (letters / digits only).
// @spec CAP-03#6.2
fn camel(s: &str) -> String {
    s.split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut cs = w.chars();
            cs.next().map(|h| h.to_ascii_uppercase().to_string() + cs.as_str()).unwrap_or_default()
        })
        .collect()
}

/// Canonical element / damage-type word.
// @spec CAP-03#6.2
fn dmg(s: &str) -> Option<&'static str> {
    Some(match s {
        "physical" => "Physical",
        "fire" => "Fire",
        "cold" => "Cold",
        "lightning" => "Lightning",
        "chaos" => "Chaos",
        "elemental" => "Elemental",
        _ => return None,
    })
}

/// Number `i` of the template (0 when absent).
// @spec CAP-03#6.2
fn nv(n: &[f64], i: usize) -> f64 {
    n.get(i).copied().unwrap_or(0.0)
}

// ----------------------------------------------------------------------------- whole-line families

/// Recurring whole-line structures with a named slot (charm triggers, spirits, shrines, granted
/// skills, triggers, ailment-immunity windows, area-penalty immunity, exposure-on-ailment, …).
// @spec CAP-03#6.2, CAP-03#7
fn families(t: &str, n: &[f64], s: &str) -> Option<Vec<Mod>> {
    // Charm / flask automatic-use triggers: "Used when you become Frozen", "Used when you take Fire damage from a Hit"
    if let Some(r) = t.strip_prefix("used when ") {
        if r.chars().all(|ch| ch.is_ascii_alphabetic() || ch == ' ' || ch == '\'') {
            return Some(vec![list("FlaskUseTrigger", r), f(&format!("FlaskUsedWhen{}", camel(r)))]);
        }
    }
    // "Possessed by Spirit Of The Bear for {num} seconds on use"
    if let Some(r) = t.strip_prefix("possessed by spirit of the ") {
        if let Some(animal) = r.strip_suffix(" for {num} seconds on use") {
            if animal.chars().all(|ch| ch.is_ascii_alphabetic()) {
                return Some(vec![list("PossessedBySpirit", animal), b("PossessedBySpiritDuration", nv(n, 0))]);
            }
        }
    }
    // "Grants effect of Guided Freezing Shrine"
    if let Some(r) = t.strip_prefix("grants effect of ") {
        if let Some(shrine) = r.strip_suffix(" shrine") {
            return Some(vec![f(&format!("Condition:{}Shrine", camel(shrine)))]);
        }
    }
    // "Grants Skill: Level {num} His Dark Horizon" (skills absent from PoB2's gem table)
    if let Some(r) = t.strip_prefix("grants skill: level {num} ") {
        if !r.contains("{num}") {
            return Some(vec![b("GrantedSkillLevel", nv(n, 0)).tag(Tag::new(TagKind::SkillName).with("skillName", r)), list("GrantedSkill", r)]);
        }
    }
    // "Trigger Lightning Bolt Skill on Critical Hit" / "Trigger Ember Fusillade Skill on casting a Spell"
    if let Some(r) = t.strip_prefix("trigger ") {
        if let Some((skill, on)) = r.split_once(" skill on ") {
            if !skill.contains("{num}") && !on.contains("{num}") {
                return Some(vec![list("TriggeredSkill", skill), f(&format!("Trigger{}On{}", camel(skill), camel(on)))]);
            }
        }
    }
    // "You cannot be Chilled for {num} seconds after being Chilled"
    if let Some(r) = t.strip_prefix("you cannot be ") {
        if let Some((a, rest)) = r.split_once(" for {num} seconds after being ") {
            if a == rest {
                return Some(vec![b(&format!("{}ImmunityWindowAfter{}", camel(a), camel(a)), nv(n, 0))]);
            }
        }
    }
    // "Fire Resistance is unaffected by Area Penalties"
    if let Some(r) = t.strip_suffix(" resistance is unaffected by area penalties") {
        if let Some(ty) = dmg(r) {
            return Some(vec![f(&format!("{ty}ResistIgnoresAreaPenalty"))]);
        }
    }
    // "Inflict Cold Exposure on Igniting an Enemy" / "Inflict Lightning Exposure on Critical Hit"
    if let Some(r) = t.strip_prefix("inflict ") {
        if let Some((ty, on)) = r.split_once(" exposure on ") {
            if let Some(ty) = dmg(ty) {
                return Some(vec![f(&format!("Condition:CanApply{ty}Exposure")), f(&format!("{ty}ExposureOn{}", camel(on)))]);
            }
        }
    }
    // Keystone-name lines granted by uniques: "Decimating Strike", "Divine Flight", "Life Recharges"
    if matches!(t, "decimating strike" | "divine flight" | "life recharges") {
        let name = s.split(' ').map(camel).collect::<Vec<_>>().join(" ");
        return Some(vec![list("Keystone", &name)]);
    }
    // "Wind Skills which can be boosted by Elemental Ground Surfaces count" + "as being boosted by X Ground"
    if let Some(r) = t.strip_prefix("as being boosted by ") {
        if let Some(g) = r.strip_suffix(" ground") {
            return Some(vec![f(&format!("WindSkillsBoostedBy{}Ground", camel(&g.replace(", and ", " ").replace(", ", " ").replace(" and ", " "))))]);
        }
    }
    if let Some(r) = t.strip_prefix("wind skills which can be boosted by elemental ground surfaces count as being boosted by ") {
        if let Some(g) = r.strip_suffix(" ground") {
            return Some(vec![f(&format!("WindSkillsBoostedBy{}Ground", camel(&g.replace(", and ", " ").replace(", ", " ").replace(" and ", " "))))]);
        }
    }
    None
}

// ----------------------------------------------------------------------------- unique item rules

/// Unique item lines (443 uniques in `poe2-0_5.pack`).
// @spec CAP-03#6.2, CAP-03#7
fn rules_unique(t: &str, n: &[f64]) -> Option<Vec<Mod>> {
    let a = nv(n, 0);
    let d = nv(n, 1);
    let e = nv(n, 2);
    Some(match t {
        "wind skills which can be boosted by elemental ground surfaces count" => vec![f("WindSkillsCountAsGroundBoosted")],
        "wind skills which can be boosted by elemental ground surfaces can be boosted by multiple elemental ground surfaces" => vec![f("WindSkillsMultipleGroundBoosts")],
        "other modifiers to movement speed except for sprinting do not apply" => vec![f("MovementSpeedOtherModsIgnoredExceptSprint")],
        "{num}% of physical damage prevented recouped as life" => vec![b("PhysicalDamagePreventedRecoupedAsLife", a)],
        "gain {num} dark whisper every second there is a cursed enemy in your presence" => vec![c(b("DarkWhisperPerSecond", a), "CursedEnemyInPresence")],
        "{num}% chance to gain a charge when you kill an enemy" => vec![b("RandomChargeOnKillChance", a)],
        "all damage taken from hits while bleeding contributes to magnitude of chill on you" => vec![c(f("HitDamageContributesToSelfChill"), "Bleeding")],
        "all damage taken from hits while poisoned contributes to magnitude of chill on you" => vec![c(f("HitDamageContributesToSelfChill"), "Poisoned")],
        "all damage taken from hits contributes to magnitude of chill inflicted on you" => vec![f("HitDamageContributesToSelfChill")],
        "alternating every {num} seconds:" => vec![b("AlternatingBuffInterval", a)],
        "alternating every {num} seconds: take {num}% more damage from hits" => {
            vec![b("AlternatingBuffInterval", a), c(more("DamageTaken", d).with_flags(ModFlags::HIT), "AlternatingHitPhase")]
        }
        "take {num}% more damage over time" => vec![more("DamageTakenOverTime", a)],
        "blocking damage poisons the enemy as though dealing {num} base chaos damage" => vec![b("PoisonOnBlockBaseChaosDamage", a)],
        "curses you inflict spread to enemies within {num} metres when cursed enemy dies" => vec![b("CurseSpreadOnDeathRadius", a)],
        "effect is not removed when unreserved life is filled" => vec![f("FlaskEffectNotRemovedOnFullLife")],
        "enemies chilled by your hits can be shattered as though frozen" => vec![f("ChilledEnemiesCanShatter")],
        "enemies in your presence are ignited as though dealt {num} base fire damage" => vec![b("PresenceIgniteBaseFireDamage", a)],
        "every {num} seconds during effect, deal {num}% of mana spent in those seconds as chaos damage to enemies within {num} metres" => {
            vec![c(b("ManaSpentAsChaosPulsePercent", d), "UsingFlask"), b("ManaSpentAsChaosPulseInterval", a), b("ManaSpentAsChaosPulseRadius", e)]
        }
        "withered does not expire on enemies ignited by you" => vec![f("WitherNoExpireOnIgnited")],
        "you take fire damage instead of physical damage from bleeding" => vec![f("BleedOnSelfDealsFire")],
        "enemy affected by abyssal wasting" => vec![f("Condition:EnemyAbyssalWasted")],
        "{num}% chance to gain onslaught for {num} seconds when you kill an enemy affected by abyssal wasting" => {
            vec![c(b("OnslaughtOnKillChance", a), "EnemyAbyssalWasted"), b("OnslaughtOnKillDuration", d)]
        }
        "{num}% chance to revive one of your persistent minions when you kill an enemy affected by abyssal wasting" => {
            vec![c(b("PersistentMinionReviveOnKillChance", a), "EnemyAbyssalWasted")]
        }
        "{num}% chance to gain onslaught for {num} seconds when you kill an" => vec![b("OnslaughtOnKillChance", a), b("OnslaughtOnKillDuration", d)],
        "{num}% chance to revive one of your persistent minions when you kill an" => vec![b("PersistentMinionReviveOnKillChance", a)],
        "life that would be lost by taking damage is instead reserved until you take no damage to life for {num} seconds" => {
            vec![f("DamageInsteadReservesLife"), b("ReservedLifeRecoveryDelay", a)]
        }
        "until you take no damage to life for {num} seconds" => vec![b("ReservedLifeRecoveryDelay", a)],
        "{num} metre to dodge roll distance" | "{num} metres to dodge roll distance" => vec![b("DodgeRollDistance", a)],
        "{num} metres to dodge roll distance if you haven't dodge rolled recently" => vec![c(b("DodgeRollDistance", a), "NotDodgeRolledRecently")],
        "{num} metre to dodge roll distance if you've dodge rolled recently" => vec![c(b("DodgeRollDistance", a), "DodgeRolledRecently")],
        "{num}% chance to be poisoned" => vec![b("SelfPoisonChance", a)],
        "{num} to deflection rating per {num} missing energy shield" => vec![per_stat(b("DeflectionRating", a), "EnergyShieldMissing", d)],
        "{num}% chance when a charm is used to use another charm without consuming charges" => vec![b("CharmChainUseChance", a)],
        "{num}% chance to load a bolt into all crossbow skills on kill" => vec![b("CrossbowReloadOnKillChance", a)],
        "{num}% chance for energy shield recharge to start when you kill an enemy" => vec![b("EnergyShieldRechargeOnKillChance", a)],
        "{num}% chance to maim on hit" => vec![b("MaimOnHitChance", a)],
        "{num}% of damage taken from hits bypasses energy shield if energy shield is below half" => {
            vec![c(b("PhysicalEnergyShieldBypass", a), "EnergyShieldBelowHalf"), c(b("ElementalEnergyShieldBypass", a), "EnergyShieldBelowHalf")]
        }
        "{num}% increased reservation efficiency of skills which create undead minions" => vec![c(inc("ReservationEfficiency", a), "UndeadMinionSkill")],
        "{num}% increased maximum divinity per corrupted item equipped" => vec![per(inc("MaximumDivinity", a), "CorruptedItem")],
        "{num}% increased maximum divinity" => vec![inc("MaximumDivinity", a)],
        "{num}% of damage taken during effect recouped as life" => vec![c(b("LifeRecoup", a), "UsingFlask")],
        "{num}% chance to be inflicted with bleeding when hit" => vec![b("SelfBleedOnHitChance", a)],
        "{num}% faster dodge roll" => vec![inc("DodgeRollSpeed", a)],
        "{num}% of melee physical damage taken reflected to attacker" => vec![b("PhysicalReflectToMeleeAttackerPercent", a)],
        "{num}% increased damage with hits against targets in your presence" => vec![c(inc("Damage", a).with_flags(ModFlags::HIT), "EnemyInPresence")],
        "{num}% chance to aggravate bleeding on hit" => vec![b("AggravateBleedOnHitChance", a)],
        "{num}% chance to aggravate bleeding on targets you hit with attacks" => vec![b("AggravateBleedOnHitChance", a).with_flags(ModFlags::ATTACK)],
        "{num}% increased corrupted charms effect duration" => vec![c(inc("CharmDuration", a), "CorruptedCharm")],
        "{num}% increased magnitude of unholy might buffs you grant" => vec![inc("UnholyMightEffect", a)],
        "{num} to {num} added physical thorns damage per runic plate" => {
            vec![per(b("PhysicalThornsMin", a), "RunicPlate"), per(b("PhysicalThornsMax", d), "RunicPlate")]
        }
        "{num}% increased critical spell damage bonus per critical hit you've dealt with spells recently" => {
            vec![per(inc("CritMultiplier", a).with_flags(ModFlags::SPELL), "SpellCritsRecently")]
        }
        "{num}% chance to avoid death from hits" => vec![b("AvoidDeathFromHitsChance", a)],
        "{num}% more life flask recovery" => vec![more("FlaskLifeRecovery", a)],
        "{num}% of chaos damage you prevent when hit recouped as life and mana during effect" => {
            vec![c(b("ChaosDamagePreventedRecoupedAsLife", a), "UsingFlask"), c(b("ChaosDamagePreventedRecoupedAsMana", a), "UsingFlask")]
        }
        "{num}% of charges consumed by used charms are granted to your life flasks" => vec![b("CharmChargesToLifeFlasksPercent", a)],
        "{num}% of charges consumed by used life flasks are granted to your charms" => vec![b("LifeFlaskChargesToCharmsPercent", a)],
        "{num}% increased projectile range" => vec![inc("ProjectileRange", a)],
        "{num}% of physical damage dealt by your hits causes blood loss" => vec![b("PhysicalHitDamageAsBloodLossPercent", a)],
        "{num}% chance for trigger skills to refund half of energy spent" => vec![b("TriggerEnergyHalfRefundChance", a)],
        "{num}% increased chance to be afflicted by ailments when hit" => vec![inc("SelfAilmentChance", a)],
        "{num}% increased reservation efficiency of remnant skills" => vec![c(inc("ReservationEfficiency", a), "RemnantSkill")],
        "allies in your presence regenerate {num}% of their maximum life per second" => vec![b("AllyLifeRegenPercent", a)],
        "cannot be light stunned by deflected hits" => vec![f("CannotBeLightStunnedByDeflectedHits")],
        "cannot be used manually" => vec![f("FlaskCannotBeUsedManually")],
        "deal {num}% of overkill damage to enemies within {num} metres of the enemy killed" => {
            vec![b("OverkillDamageSplashPercent", a), b("OverkillDamageSplashRadius", d)]
        }
        "double stun threshold while shield is raised" => vec![c(more("StunThreshold", 100.0), "ShieldRaised")],
        "enemies in your presence count as having double power" => vec![f("EnemiesInPresenceDoublePower")],
        "enemies in your presence gain {num} gruelling madness each second" => vec![b("PresenceGruellingMadnessPerSecond", a)],
        "energy generation is doubled" => vec![more("EnergyGeneration", 100.0)],
        "gain {num} druidic prowess for every {num} total rage spent" => vec![b("DruidicProwessPerRageSpent", a), b("DruidicProwessRageSpentThreshold", d)],
        "gain {num} explosive rhythm every {num} times you use a grenade skill" => vec![b("ExplosiveRhythmGain", a), b("ExplosiveRhythmGrenadeUses", d)],
        "gain {num} fear incarnate when you cull a target" => vec![b("FearIncarnateOnCull", a)],
        "gain {num} fragile regrowth each second" => vec![b("FragileRegrowthPerSecond", a)],
        "gain {num} rage when you kill an enemy affected by abyssal wasting" => vec![c(b("RageOnKill", a), "EnemyAbyssalWasted"), f("Condition:CanGainRage")],
        "gain {num} runefather's boast per power of targets affected by runefather's challenge you kill" => vec![b("RunefathersBoastPerPowerKilled", a)],
        "gain {num} runic binding on hit with spells, no more than once every {num} seconds" => {
            vec![b("RunicBindingOnSpellHit", a).with_flags(ModFlags::SPELL), b("RunicBindingCooldown", d)]
        }
        "gain {num} volatility when you kill an enemy affected by abyssal wasting" => vec![c(b("VolatilityOnKill", a), "EnemyAbyssalWasted")],
        "gain {num} rage when critically hit by an enemy" => vec![b("RageWhenCritByEnemy", a), f("Condition:CanGainRage")],
        "gain {num} rage when hit by an enemy during effect" => vec![c(b("RageWhenHit", a), "UsingFlask"), f("Condition:CanGainRage")],
        "gain {num} guard for {num} seconds per combo expended when using skills" => vec![b("GuardPerComboExpended", a), b("GuardPerComboDuration", d)],
        "gain physical thorns damage equal to {num}% - {num}% of maximum life" => {
            vec![per_stat(b("PhysicalThornsMin", a), "Life", 100.0), per_stat(b("PhysicalThornsMax", d), "Life", 100.0)]
        }
        "gain tailwind on critical hit, no more than once per second" => vec![f("Condition:CanGainTailwind"), f("TailwindOnCrit")],
        "hits with this weapon have {num}% chance to trigger molten shower per {num} strength" => {
            vec![per_stat(b("TriggerMoltenShowerChance", a).with_flags(ModFlags::WEAPON), "Str", d)]
        }
        "lose {num} life when you use a skill" => vec![b("LifeLossOnSkillUse", a)],
        "minions have {num}% chance to inflict gruelling madness on hit" => vec![b("MinionGruellingMadnessOnHitChance", a).with_keywords(KeywordFlags::MINION)],
        "projectiles deal {num}% increased damage with hits for each time they have pierced" => {
            vec![per(inc("Damage", a).with_flags(ModFlags::PROJECTILE | ModFlags::HIT), "PiercedCount")]
        }
        "projectiles have {num}% increased critical hit chance for each time they have pierced" => {
            vec![per(inc("CritChance", a).with_flags(ModFlags::PROJECTILE), "PiercedCount")]
        }
        "sacrifice {num}% of maximum life to gain that much energy shield when you cast a spell" => vec![b("LifeSacrificedForEnergyShieldOnCastPercent", a)],
        "sacrifice {num}% of mana and they leech that mana" => vec![b("ManaSacrificedToPartyOnCastPercent", a)],
        "when a party member in your presence casts a spell, you sacrifice {num}% of mana and they leech that mana" => {
            vec![b("ManaSacrificedToPartyOnCastPercent", a)]
        }
        "when a party member in your presence casts a spell, you" => vec![f("PartyMemberSpellCastTrigger")],
        "sacrifice {num} life to not consume the last bolt when firing" => vec![b("LifeSacrificedToKeepLastBolt", a)],
        "skills have {num}% longer perfect timing window during effect" => vec![c(inc("PerfectTimingWindow", a), "UsingFlask")],
        "spells have a {num}% chance to inflict withered for {num} seconds on hit" => {
            vec![f("Condition:CanWither"), b("WitherOnHitChance", a).with_flags(ModFlags::SPELL), b("WitherDuration", d)]
        }
        "take {num}% of mana costs you pay for skills as physical damage" => vec![b("ManaCostTakenAsPhysicalPercent", a)],
        "targets affected by abyssal wasting in your presence have double power" => vec![f("AbyssalWastedEnemiesDoublePower")],
        "gain {num} cold surges or {num} fire surges" => vec![b("GeminiSurgeColdSurges", a), b("GeminiSurgeFireSurges", d)],
        "when you reload, triggers gemini surge to alternately gain {num} cold surges or {num} fire surges" => {
            vec![f("GeminiSurgeOnReload"), b("GeminiSurgeColdSurges", a), b("GeminiSurgeFireSurges", d)]
        }
        "when you reload, triggers gemini surge to alternately" => vec![f("GeminiSurgeOnReload")],
        "{num}% chance to gain a power charge on hit" => vec![b("PowerChargeOnHitChance", a)],
        "{num}% chance to gain a power charge on critical hit" => vec![b("PowerChargeOnCritChance", a)],
        "abyssal wasting you inflict also gives targets {num}% chance to explode on death, dealing a tenth of their life as physical damage" => {
            vec![c(b("EnemyExplodeOnDeathChance", a), "EnemyAbyssalWasted"), b("EnemyExplodeLifePercentPhysical", 10.0)]
        }
        "abyssal wasting you inflict has infinite duration" => vec![f("AbyssalWastingInfiniteDuration")],
        "aggravate bleeding on enemies when they enter your presence" => vec![f("AggravateBleedOnPresenceEnter")],
        "aggravate bleeding on targets you critically hit with attacks" => vec![b("AggravateBleedOnCritChance", 100.0).with_flags(ModFlags::ATTACK)],
        "aggravating any bleeding with this weapon also aggravates all ignites on the target" => vec![f("AggravateBleedAlsoAggravatesIgnite")],
        "allies in your presence have block chance equal to yours" => vec![f("AlliesShareBlockChance")],
        "arrows return if they have pierced a target which had fully broken armour" => vec![f("ArrowsReturnAfterPiercingArmourBroken")],
        "attack hits inflict spectral fire for {num} seconds" => vec![b("SpectralFireOnAttackHitDuration", a).with_flags(ModFlags::ATTACK)],
        "attack projectiles return if they pierced at least {num} times" => vec![b("AttackProjectilesReturnAfterPierceCount", a)],
        "attacks consume an endurance charge to critically hit" => vec![f("AttacksConsumeEnduranceChargeToCrit")],
        "blind chilled enemies on hit" => vec![f("BlindChilledEnemiesOnHit")],
        "blind targets when you poison them" => vec![f("BlindOnPoison")],
        "breaks armour equal to {num}% of damage from hits with this weapon" => vec![b("ArmourBreakPercentOfHitDamage", a).with_flags(ModFlags::WEAPON)],
        "cannot use life flasks" => vec![f("CannotUseLifeFlasks")],
        "convert {num}% of fire damage with mace skills to cold damage" => vec![b("FireDamageConvertToCold", a).with_flags(ModFlags::MACE)],
        "convert {num}% of maximum energy shield to maximum divinity" => vec![b("EnergyShieldConvertToDivinity", a)],
        "copy a random modifier from each enemy in your presence when you shapeshift to an animal form" => vec![f("CopyEnemyModifiersOnShapeshift")],
        "copy a random modifier from each enemy in your presence when" => vec![f("CopyEnemyModifiersOnTrigger")],
        "you shapeshift to an animal form" => vec![f("Condition:ShapeshiftedRecently")],
        "modifiers gained this way are lost after {num} seconds or when you next shapeshift" => vec![b("CopiedModifierDuration", a)],
        "create a fragment of divinity in your presence every {num} seconds" => vec![b("FragmentOfDivinityInterval", a)],
        "creates ignited ground for {num} seconds when used, igniting enemies as though dealing fire damage equal to {num}% of your maximum life" => {
            vec![b("IgnitedGroundOnUseDuration", a), per_stat(b("IgnitedGroundBaseFireDamage", d), "Life", 100.0)]
        }
        "critical hits cannot extract impale" => vec![f("CritsCannotExtractImpale")],
        "critical hits inflict impale" => vec![f("ImpaleOnCrit")],
        "critical hits with spells apply {num} stack of critical weakness" | "critical hits with spells apply {num} stacks of critical weakness" => {
            vec![b("ApplyCriticalWeakness", a).with_flags(ModFlags::SPELL)]
        }
        "curses you inflict are reflected back to you" => vec![f("CursesReflectedToSelf")],
        "damage blocked is recouped as mana" => vec![b("BlockedDamageRecoupedAsMana", 100.0)],
        "damage of enemies hitting you is unlucky while you are on low life" => vec![c(f("EnemyHitDamageUnlucky"), "LowLife")],
        "damage over time bypasses your energy shield" => vec![f("DotBypassesEnergyShield")],
        "damage over time cannot bypass your energy shield" => vec![f("DotCannotBypassEnergyShield")],
        "deal your thorns damage to enemies you stun with melee attacks" => vec![f("ThornsOnMeleeStun")],
        "deals {num}% of current mana as chaos damage to you when effect ends" => vec![b("SelfChaosDamageCurrentManaPercentOnFlaskEnd", a)],
        "dodge roll avoids all hits" => vec![f("DodgeRollAvoidsAllHits")],
        "dodge roll passes through enemies" => vec![f("DodgeRollPassesThroughEnemies")],
        "drop ignited ground while moving, which lasts {num} seconds and ignites as though dealing fire damage equal to {num}% of your maximum life" => {
            vec![c(b("IgnitedGroundTrailDuration", a), "Moving"), per_stat(b("IgnitedGroundBaseFireDamage", d), "Life", 100.0)]
        }
        "drop shocked ground while moving, lasting {num} seconds" => vec![c(b("ShockedGroundTrailDuration", a), "Moving")],
        "each arrow fired is a crescendo, splinter, reversing, diamond, covetous, or blunt arrow" => vec![f("RandomSpecialArrows")],
        "enemies are culled on block" => vec![f("CullOnBlock")],
        "enemies in your presence have additional power equal to their gruelling madness" => vec![f("GruellingMadnessAddsPower")],
        "enemies in your presence killed by anyone count as being killed by you instead" => vec![f("PresenceKillsCountAsYours")],
        "enemies you kill while they are affected by abyssal wasting" => vec![f("Condition:KilledAbyssalWastedEnemy")],
        "energy shield recharge is not interrupted by damage if recharge began recently" => vec![f("EnergyShieldRechargeNotInterruptedIfRecent")],
        "energy shield recharge starts on use" => vec![f("EnergyShieldRechargeOnFlaskUse")],
        "energy shield recharge starts when you use a mana flask" => vec![f("EnergyShieldRechargeOnManaFlaskUse")],
        "equipment has no attribute requirements" => vec![f("NoAttributeRequirements")],
        "every {num} seconds, gain a random non-damaging shrine buff for {num} seconds" => vec![b("RandomShrineInterval", a), b("RandomShrineDuration", d)],
        "every {num} seconds, consume a nearby corpse to recover {num}% of maximum life" => vec![b("CorpseConsumeLifeRecoveryInterval", a), b("CorpseConsumeLifeRecoveryPercent", d)],
        "every {num} seconds, recover {num} life for every {num} life recovery per second from regeneration" => {
            vec![b("RegenBurstInterval", a), b("RegenBurstLifePerRegen", d / e.max(f64::EPSILON))]
        }
        "every second slam skill you use while shapeshifted is ancestrally boosted" => vec![c(f("AlternateSlamAncestrallyBoosted"), "Shapeshifted")],
        "every second strike skill you use while shapeshifted is ancestrally boosted" => vec![c(f("AlternateStrikeAncestrallyBoosted"), "Shapeshifted")],
        "excess life recovery from leech is applied to energy shield" => vec![f("ExcessLifeLeechToEnergyShield")],
        "flasks do not recover life" => vec![f("FlasksDoNotRecoverLife")],
        "fully armour broken enemies you kill with hits shatter" => vec![f("ArmourBrokenEnemiesShatterOnKill")],
        "gain finality for {num} seconds per combo expended when using skills" => vec![b("FinalityPerComboDuration", a)],
        "gain guard equal to {num}% of missing energy shield for {num} seconds when you dodge roll" => {
            vec![b("GuardOnDodgeRollMissingEnergyShieldPercent", a), b("GuardOnDodgeRollDuration", d)]
        }
        "gain guard equal to current runic ward for {num} seconds when effect ends" => vec![b("GuardFromWardOnFlaskEndDuration", a)],
        "gain overencumbrance for {num} seconds when you dodge roll" => vec![b("OverencumbranceOnDodgeRollDuration", a)],
        "gain a random charge on reaching maximum rage, no more than once every {num} seconds" => vec![b("RandomChargeOnMaxRageCooldown", a)],
        "gain an additional charge when you gain a charge" => vec![b("AdditionalChargeOnGainChance", 100.0)],
        "grants onslaught during effect" => vec![c(f("Condition:Onslaught"), "UsingFlask")],
        "grants a frenzy charge on use" => vec![b("FrenzyChargeOnFlaskUse", 1.0)],
        "grants a power charge on use" => vec![b("PowerChargeOnFlaskUse", 1.0)],
        "grants up to your maximum rage on use" => vec![f("MaximumRageOnFlaskUse"), f("Condition:CanGainRage")],
        "hits break {num} armour" => vec![b("ArmourBreakPerHit", a)],
        "hits with this weapon inflict {num} gruelling madness" => vec![b("GruellingMadnessOnHit", a).with_flags(ModFlags::WEAPON)],
        "ice crystals have {num}% increased maximum life per {num}% cold resistance you have" => {
            vec![per_stat(inc("IceCrystalLife", a), "ColdResist", d)]
        }
        "infinite parry range" => vec![f("InfiniteParryRange")],
        "inflict elemental exposure to enemies {num} metres in front of you" => vec![b("ShieldRaisedExposureRadius", a)],
        "inflict elemental exposure to enemies {num} metres in front of you for {num} seconds, every {num} seconds while raised" => {
            vec![c(b("ShieldRaisedExposureRadius", a), "ShieldRaised"), b("ShieldRaisedExposureDuration", d), b("ShieldRaisedExposureInterval", e)]
        }
        "for {num} seconds, every {num} seconds while raised" => vec![c(b("ShieldRaisedExposureDuration", a), "ShieldRaised"), b("ShieldRaisedExposureInterval", d)],
        "inflicts elemental exposure when this weapon fully breaks armour" => vec![f("ElementalExposureOnFullArmourBreak")],
        "inflicts runefather's challenge on enemies {num} metres in front of you when raised, no more than once every {num} seconds" => {
            vec![c(b("RunefathersChallengeRadius", a), "ShieldRaised"), b("RunefathersChallengeCooldown", d)]
        }
        "inflicts a random curse on you when your totems die, ignoring curse limit" => vec![f("SelfCurseOnTotemDeath")],
        "intimidate enemies on block for {num} seconds" => vec![f("Condition:CanIntimidate"), b("IntimidateOnBlockDuration", a)],
        "knocks back enemies on hit" => vec![b("EnemyKnockbackChance", 100.0)],
        "leeches {num}% of maximum life when you cast a spell" => vec![b("LifeLeechOnCastPercent", a)],
        "leeching life from your hits causes allies in your presence to also leech the same amount of life" => vec![f("LifeLeechSharedWithAllies")],
        "life recovery from flasks is instant" => vec![f("InstantLifeFlaskRecovery")],
        "life recovery other than flasks cannot recover life to above low life" => vec![f("NonFlaskLifeRecoveryCappedAtLowLife")],
        "life and mana flasks can be equipped in either slot" => vec![f("FlasksEquipInEitherSlot")],
        "lightning damage of enemies hitting you is unlucky during effect" => vec![c(f("LightningDamageTakenUnlucky"), "UsingFlask")],
        "lose all fragile regrowth when hit" => vec![f("LoseFragileRegrowthWhenHit")],
        "lose all power charges on reaching maximum power charges" => vec![f("LosePowerChargesOnMax")],
        "lose all rage on reaching maximum rage" => vec![f("LoseRageOnMax")],
        "lose all runic bindings when you shapeshift to gain that much unbound potential" => vec![f("RunicBindingsToUnboundPotentialOnShapeshift")],
        "lose all tailwind when hit" => vec![f("LoseTailwindWhenHit")],
        "maim on critical hit" => vec![b("MaimOnCritChance", 100.0)],
        "mana recovery other than regeneration cannot recover mana" => vec![f("OnlyRegenRecoversMana")],
        "maximum {num} fragile regrowth" => vec![b("FragileRegrowthMax", a)],
        "maximum amount of guard is based on maximum energy shield instead" => vec![f("GuardMaxFromEnergyShield")],
        "minions revive {num}% faster" => vec![inc("MinionReviveSpeed", a)],
        "minions cannot die while affected by a life flask" => vec![f("MinionsCannotDieDuringLifeFlask")],
        "moving while bleeding doesn't cause you to take extra damage" => vec![f("Condition:NoExtraBleedDamageWhileMoving")],
        "no inherent loss of rage during effect" => vec![c(f("NoInherentRageLoss"), "UsingFlask")],
        "non-unique life flasks apply their effects constantly" => vec![f("NonUniqueLifeFlasksConstant")],
        "off-hand hits inflict runefather's challenge" => vec![f("OffHandHitsInflictRunefathersChallenge")],
        "on hitting an enemy, gains maximum added lightning damage equal to" => vec![f("PowerToAddedLightningOnHit")],
        "on hitting an enemy, gains maximum added lightning damage equal to the enemy's power for {num} seconds, up to a total of {num}" => {
            vec![b("PowerToAddedLightningDuration", a), b("PowerToAddedLightningMax", d)]
        }
        "the enemy's power for {num} seconds, up to a total of {num}" => vec![b("PowerToAddedDamageDuration", a), b("PowerToAddedDamageMax", d)],
        "on-kill effects happen twice" => vec![f("OnKillEffectsTwice")],
        "parried enemies take more spell damage instead of more attack damage" => vec![f("ParryDebuffAffectsSpells")],
        "parrying applies {num} stacks of critical weakness" => vec![b("CriticalWeaknessOnParry", a)],
        "pin enemies which are primed for pinning" => vec![f("CanPin"), f("PinPrimedEnemies")],
        "projectiles pierce all ignited enemies" => vec![f("PierceIgnitedEnemies")],
        "projectiles from spells chain {num} times" => vec![b("ChainCountMax", a).with_flags(ModFlags::SPELL | ModFlags::PROJECTILE)],
        "projectiles from spells fork" => vec![f("ForkCountMax").with_flags(ModFlags::SPELL | ModFlags::PROJECTILE)],
        "recover {num}% of maximum life on killing a poisoned enemy" => vec![c(b("LifeOnKillPercent", a), "EnemyPoisoned")],
        "recover {num}% of maximum mana when a charm is used" => vec![b("ManaOnCharmUsePercent", a)],
        "recover life equal to {num}% of mana flask's recovery amount when used" => vec![b("ManaFlaskRecoveryAsLifePercent", a)],
        "recover mana equal to {num}% of life flask's recovery amount when used" => vec![b("LifeFlaskRecoveryAsManaPercent", a)],
        "recover all mana when used" => vec![f("FlaskRecoverAllMana")],
        "recovery from life flasks cannot be instant" => vec![f("LifeFlaskCannotBeInstant")],
        "recovery from your life flasks cannot be applied to anything other than you" => vec![f("LifeFlaskSelfOnly")],
        "remnants you create affect allies in your presence as well as you when collected" => vec![f("RemnantsAffectAllies")],
        "remove all explosive rhythm on reaching {num} to gain explosive fervour for {num} seconds" => {
            vec![b("ExplosiveRhythmThreshold", a), b("ExplosiveFervourDuration", d)]
        }
        "repeatable attacks with this bow repeat {num} time if no enemies are in your presence"
        | "repeatable attacks with this bow repeat {num} times if no enemies are in your presence" => {
            vec![c(b("RepeatCount", a).with_flags(ModFlags::BOW), "NoEnemyInPresence")]
        }
        "rolls only the minimum or maximum damage value for each damage type" => vec![f("DamageRollsExtremesOnly")],
        "share charges with allies in your presence" => vec![f("ShareChargesWithAllies")],
        "shocks you when you reach maximum power charges" => vec![f("SelfShockOnMaxPowerCharges")],
        "skills cost divinity instead of mana or life" => vec![f("SkillsCostDivinity")],
        "skills from corrupted gems have {num}% increased cost efficiency during any flask effect" => {
            vec![c(c(inc("CostEfficiency", a), "CorruptedGem"), "UsingFlask")]
        }
        "skills which empower an attack have {num}% chance to not count that attack" => vec![b("EmpowerNotConsumedChance", a)],
        "skills which require glory generate {num} glory every {num} seconds" => vec![b("GloryGeneration", a), b("GloryGenerationInterval", d)],
        "slam skills you use yourself cause an additional aftershock" => vec![b("SlamAdditionalAftershockChance", 100.0)],
        "spear skills inflict a bloodstone lance on hit, up to a maximum of {num} on each target" => vec![b("BloodstoneLanceMax", a).with_flags(ModFlags::SPEAR)],
        "spells fire projectiles in a circle" => vec![f("SpellProjectilesInCircle")],
        "the bodach haunts your presence" => vec![f("Condition:BodachInPresence")],
        "this flask cannot be used but applies its effect constantly" => vec![f("FlaskConstantEffect")],
        "thorns can retaliate against all hits" => vec![f("ThornsRetaliateAllHits")],
        "trigger decompose every {num} metres travelled" => vec![b("TriggerDecomposeDistance", a)],
        "trigger skills refund half of energy spent" => vec![b("TriggerEnergyHalfRefundChance", 100.0)],
        "when you consume a charge trigger chaotic surge to gain {num} chaos surges" => vec![b("ChaoticSurgeOnChargeConsume", a)],
        "when you kill a rare monster, you gain its modifiers for {num} seconds" => vec![b("RareMonsterModifierDuration", a)],
        "withered you inflict has infinite duration" => vec![f("WitherInfiniteDuration")],
        "you can have any number of companions of different types" => vec![f("UnlimitedDistinctCompanions")],
        "you can have two companions of different types" => vec![b("ActiveCompanionLimit", 1.0)],
        "you have a smoke cloud around you while stationary" => vec![c(f("SmokeCloudAura"), "Stationary")],
        "your critical hit chance cannot be rerolled" => vec![f("CritChanceCannotReroll")],
        "your life flask also applies to your minions" => vec![f("LifeFlaskAppliesToMinions")],
        "your speed is unaffected by slows while sprinting" => vec![c(f("UnaffectedBySlows"), "Sprinting")],
        "grant {num}% increased flask charges" => vec![inc("FlaskChargesGained", a)],
        "{num}% more movement and skill speed per dodge roll in the past {num} seconds" => {
            vec![per(more("MovementSpeed", a), "DodgeRollsRecent"), per(more("Speed", a), "DodgeRollsRecent")]
        }
        _ => return None,
    })
}

// ----------------------------------------------------------------------------- rune / soul core / idol rules

/// Rune, Soul Core, Idol, Abyssal Eye and Congealed Mist lines (incl. `Bonded:` lines, whose prefix
/// the item layer strips before parsing).
// @spec CAP-03#6.2, CAP-03#7
fn rules_rune(t: &str, n: &[f64]) -> Option<Vec<Mod>> {
    let a = nv(n, 0);
    let d = nv(n, 1);
    let e = nv(n, 2);
    Some(match t {
        "a random skill that requires glory generates {num}% of its maximum glory when your marks activate" => vec![b("GloryOnMarkActivatePercent", a)],
        "allies in your presence share charges with you" => vec![f("AlliesShareChargesWithYou")],
        "curse zones erupt after {num}% increased delay" => vec![inc("CurseDelay", a)],
        "damage of enemies hitting you is unlucky if your runic ward has been damaged recently" => vec![c(f("EnemyHitDamageUnlucky"), "WardDamagedRecently")],
        "damage of enemies hitting you is unlucky if" => vec![f("EnemyHitDamageUnluckyConditional")],
        "your runic ward has been damaged recently" => vec![f("Condition:WardDamagedRecently")],
        "plants have a {num}% chance to immediately overgrow when they enter your presence for the first time" => vec![b("PlantOvergrowOnPresenceChance", a)],
        "recover {num}% of maximum mana when you collect a remnant" => vec![b("ManaOnRemnantCollectPercent", a)],
        "storm skills have {num} to limit" => vec![b("StormSkillLimit", a)],
        "{num}% chance to gain an additional random charge when you gain a charge" => vec![b("AdditionalRandomChargeOnGainChance", a)],
        "companions in your presence gain {num}% of damage as extra damage of a random element" => vec![b("CompanionDamageGainAsRandomElement", a)],
        "companions in your presence gain {num} rage on hit" => vec![b("CompanionRageOnHit", a)],
        "companions in your presence have {num}% to all elemental resistances" => vec![b("CompanionElementalResist", a)],
        "critical hit chance is lucky against parried enemies" => vec![c(f("CritChanceLucky"), "EnemyParried")],
        "deflected no hits recently" => vec![f("Condition:NotDeflectedRecently")],
        "prevent {num}% of damage from deflected hits if you've deflected no hits recently" => {
            vec![c(b("DeflectEffect", a), "NotDeflectedRecently")]
        }
        "prevent {num}% of damage from deflected hits if you've" => vec![b("DeflectEffectConditional", a)],
        "enemies which are on full life cannot evade your hits" => vec![c(f("CannotBeEvaded"), "EnemyFullLife")],
        "enemies you critically hit get {num}% increased life regeneration rate for {num} seconds" => {
            vec![b("EnemyLifeRegenOnCrit", a), b("EnemyLifeRegenOnCritDuration", d)]
        }
        "energy shield recharge starts after spending a total of {num} mana, no more than once every {num} seconds" => {
            vec![b("EnergyShieldRechargeAfterManaSpent", a), b("EnergyShieldRechargeAfterManaSpentCooldown", d)]
        }
        "energy shield recharge starts after spending a total of" => vec![f("EnergyShieldRechargeOnManaSpent")],
        "{num} mana, no more than once every {num} seconds" => vec![b("EnergyShieldRechargeAfterManaSpent", a), b("EnergyShieldRechargeAfterManaSpentCooldown", d)],
        "every {num} seconds, gain guard equal to {num}% of maximum runic ward for {num} seconds" => {
            vec![b("GuardFromWardInterval", a), b("GuardFromWardPercent", d), b("GuardFromWardDuration", e)]
        }
        "gain armour equal to {num}% of life lost from hits in the past {num} seconds" => vec![b("ArmourFromRecentLifeLossPercent", a), b("ArmourFromRecentLifeLossWindow", d)],
        "gain guard equal to {num}% of maximum life for {num} seconds on taking savage hit" => vec![b("GuardOnSavageHitLifePercent", a), b("GuardOnSavageHitDuration", d)],
        "gain maximum energy shield equal to {num}% of total strength requirements of equipped armour items" => {
            vec![b("EnergyShieldFromArmourStrRequirementPercent", a)]
        }
        "gain maximum energy shield equal to {num}% of total" => vec![b("EnergyShieldFromArmourStrRequirementPercent", a)],
        "strength requirements of equipped armour items" => vec![f("Condition:CountsArmourStrRequirements")],
        "gain maximum runic ward equal to {num}% of this weapon's maximum damage" => vec![b("WardFromWeaponMaxDamagePercent", a)],
        "if you would gain a frenzy charge, allies in your presence gain that charge instead" => vec![f("FrenzyChargesGrantedToAllies")],
        "if you would gain a power charge, allies in your presence gain that charge instead" => vec![f("PowerChargesGrantedToAllies")],
        "if you would gain an endurance charge, allies in your presence gain that charge instead" => vec![f("EnduranceChargesGrantedToAllies")],
        "minions in your presence have onslaught while you are on low runic ward" => vec![c(f("MinionOnslaught"), "LowWard")],
        "on hitting an enemy, gains maximum added cold damage equal to the enemy's power for {num} seconds, up to a total of {num}" => {
            vec![b("PowerToAddedColdDuration", a), b("PowerToAddedColdMax", d)]
        }
        "one of your persistent minions revives when an offering expires" => vec![f("PersistentMinionReviveOnOfferingExpire")],
        "recover {num}% of maximum runic ward when one of your reviving minions is killed" => vec![b("WardOnRevivingMinionDeathPercent", a)],
        "remove a damaging ailment when you use a command skill" => vec![f("RemoveDamagingAilmentOnCommand")],
        "rolls only the minimum or maximum damage value for physical damage" => vec![f("PhysicalDamageRollsExtremesOnly")],
        "gain {num}% of damage as extra damage of a random element per rune socketed in equipped items" => {
            vec![per(b("DamageGainAsRandomElement", a), "SocketedRune")]
        }
        "gain {num}% of damage as extra damage of a random element per" => vec![b("DamageGainAsRandomElementPerSocketable", a)],
        "rune socketed in equipped items" => vec![f("Condition:CountsSocketedRunes")],
        "thorns damage is lucky against targets with fully broken armour" => vec![c(f("ThornsDamageLucky"), "EnemyArmourFullyBroken")],
        "when you stop sprinting, gain guard equal to {num}% of maximum life per second spent sprinting, up to a maximum of {num}%, for {num} seconds" => {
            vec![b("GuardAfterSprintLifePercentPerSecond", a), b("GuardAfterSprintMaxPercent", d), b("GuardAfterSprintDuration", e)]
        }
        "you recoup {num}% of damage taken by your offerings as life" => vec![b("OfferingDamageRecoupedAsLife", a)],
        "your energy shield recharge starts when your minions are reformed" => vec![f("EnergyShieldRechargeOnMinionReform")],
        "{num}% chance for charms you use to not consume charges" => vec![b("CharmChargeNotConsumedChance", a)],
        "{num}% chance that when volatility on you explodes, you regain an equivalent amount of volatility" => vec![b("VolatilityRegainOnExplodeChance", a)],
        "{num}% increased armour if you haven't dodge rolled recently" => vec![c(inc("Armour", a), "NotDodgeRolledRecently")],
        "{num}% more runic ward regeneration rate per {num}% of maximum runic ward lost from hits recently, up to {num}% more" => {
            vec![per(more("WardRegen", a), "WardLostFromHitsRecentPercent").tag(Tag::new(TagKind::Multiplier).with("div", d).with("limit", e))]
        }
        "{num}% of damage blocked is recouped as mana" => vec![b("BlockedDamageRecoupedAsMana", a)],
        "{num}% increased damage taken from projectile hits" => vec![inc("DamageTaken", a).with_flags(ModFlags::PROJECTILE | ModFlags::HIT)],
        "{num}% to all maximum elemental resistances while on full runic ward" => vec![c(b("ElementalResistMax", a), "FullWard")],
        "companions deal {num}% more damage for each different type of dead companion you have" => vec![per(more("CompanionDamage", a), "DeadCompanionTypes")],
        "companions gain onslaught for {num} seconds on hitting your marked targets" => vec![b("CompanionOnslaughtOnMarkedHitDuration", a)],
        "gain onslaught for {num} seconds when your marks activate" => vec![b("OnslaughtOnMarkActivateDuration", a)],
        "gain {num} druidic prowess when you heavy stun a rare or unique enemy" => vec![b("DruidicProwessOnHeavyStunRare", a)],
        "gain {num} endurance charge on reaching low life, only once every {num} seconds" => vec![b("EnduranceChargeOnLowLife", a), b("EnduranceChargeOnLowLifeCooldown", d)],
        "gain {num}% of damage as extra physical damage per ten percent missing mana" => vec![per(b("DamageGainAsPhysical", a), "MissingManaTenPercent")],
        "projectiles have {num}% chance to fork" => vec![b("ForkChance", a).with_flags(ModFlags::PROJECTILE)],
        "regenerate {num}% of maximum life per second if you have used a command skill recently" => vec![c(b("LifeRegenPercent", a), "UsedCommandSkillRecently")],
        "sacrifice {num}% of maximum life to gain that much guard when you dodge roll" => vec![b("LifeSacrificedForGuardOnDodgeRollPercent", a)],
        "skills have {num}% chance to not remove charges but still count as consuming them" => vec![b("ChargeNotRemovedChance", a)],
        "{num}% chance when you gain a charge to gain an additional charge" => vec![b("AdditionalChargeOnGainChance", a)],
        "{num}% increased damage per each different companion in your presence" => vec![per(inc("Damage", a), "DistinctCompanionsInPresence")],
        "{num}% increased mana cost efficiency if you haven't dodge rolled recently" => vec![c(inc("ManaCostEfficiency", a), "NotDodgeRolledRecently")],
        "{num}% increased movement speed while sprinting per persistent minion" => vec![c(per(inc("MovementSpeed", a), "PersistentMinion"), "Sprinting")],
        "{num}% of chaos damage from hits taken as damage of a random element" => vec![b("ChaosDamageTakenAsRandomElement", a)],
        "{num}% to maximum block chance if you've blocked with a raised shield recently" => vec![c(b("BlockChanceMax", a), "BlockedWithRaisedShieldRecently")],
        _ => return None,
    })
}

// ----------------------------------------------------------------------------- base / affix rules

/// Base item implicits, flask / charm mods and affix lines.
// @spec CAP-03#6.2, CAP-03#7
fn rules_base(t: &str, n: &[f64]) -> Option<Vec<Mod>> {
    let a = nv(n, 0);
    let d = nv(n, 1);
    Some(match t {
        // base implicits
        "breaks {num} armour on critical hit" => vec![b("ArmourBreakOnCrit", a)],
        "every {num} seconds, gain a verisium infusion" => vec![b("VerisiumInfusionInterval", a)],
        "unblockable" => vec![f("CannotBeBlocked")],
        // charm / flask affixes
        "also grants {num} guard" => vec![c(b("CharmGuard", a), "UsingCharm")],
        "recover {num} life when used" => vec![b("FlaskInstantLifeOnUse", a)],
        "recover {num} mana when used" => vec![b("FlaskInstantManaOnUse", a)],
        "grants immunity to corrupted blood for {num} seconds if used while affected by corrupted blood" => vec![b("CorruptedBloodImmunityOnUseDuration", a)],
        "grants {num}% of life recovery to minions" => vec![b("FlaskLifeRecoveryToMinionsPercent", a)],
        "removes {num}% of life recovered from mana when used" => vec![b("FlaskLifeRecoveryManaCostPercent", a)],
        "removes {num}% of mana recovered from life when used" => vec![b("FlaskManaRecoveryLifeCostPercent", a)],
        "{num}% more recovery if used while on low mana" => vec![c(more("FlaskRecovery", a), "LowMana")],
        // item / desecrated / jewel affixes
        "anaemia allows {num} corrupted blood debuffs to be inflicted on enemies" => vec![b("AnaemiaCorruptedBloodStacks", a)],
        "inflict anaemia on hit" => vec![f("AnaemiaOnHit")],
        "attack hits aggravate any bleeding on targets which is older than {num} seconds" => vec![b("AggravateBleedOlderThan", a).with_flags(ModFlags::ATTACK | ModFlags::HIT)],
        "attacks have added chaos damage equal to {num}% of maximum life" => {
            vec![per_stat(b("ChaosMin", a).with_flags(ModFlags::ATTACK), "Life", 100.0), per_stat(b("ChaosMax", a).with_flags(ModFlags::ATTACK), "Life", 100.0)]
        }
        "blind enemies on hit while you have a ruby and a sapphire socketed in your tree" => vec![c(b("BlindOnHitChance", 100.0), "RubyAndSapphireSocketed")],
        "debilitate enemies on hit while you have an emerald and a sapphire socketed in your tree" => vec![c(b("DebilitateChance", 100.0), "EmeraldAndSapphireSocketed")],
        "break armour equal to {num}% of physical damage dealt" => vec![b("ArmourBreakPercentOfPhysicalDamage", a)],
        "minions break armour equal to {num}% of physical damage dealt" => vec![b("MinionArmourBreakPercentOfPhysicalDamage", a).with_keywords(KeywordFlags::MINION)],
        "chance to poison is calculated from your base chance to inflict bleeding instead" => vec![f("PoisonChanceFromBleedChance")],
        "chance to inflict bleeding is calculated from your base chance to poison instead" => vec![f("BleedChanceFromPoisonChance")],
        "chill nearby enemies when you block" => vec![f("ChillNearbyOnBlock")],
        "increases and reductions to" => vec![f("RadiusDamageTransformJewel")],
        "cold and fire damage in radius are transformed to apply to lightning damage" => vec![list("RadiusDamageTransform", "Cold,Fire>Lightning")],
        "cold and lightning damage in radius are transformed to apply to fire damage" => vec![list("RadiusDamageTransform", "Cold,Lightning>Fire")],
        "fire and lightning damage in radius are transformed to apply to cold damage" => vec![list("RadiusDamageTransform", "Fire,Lightning>Cold")],
        "increases and reductions to cold and fire damage in radius are transformed to apply to lightning damage" => {
            vec![list("RadiusDamageTransform", "Cold,Fire>Lightning")]
        }
        "increases and reductions to cold and lightning damage in radius are transformed to apply to fire damage" => {
            vec![list("RadiusDamageTransform", "Cold,Lightning>Fire")]
        }
        "increases and reductions to fire and lightning damage in radius are transformed to apply to cold damage" => {
            vec![list("RadiusDamageTransform", "Fire,Lightning>Cold")]
        }
        "leech mana {num}% faster" => vec![inc("ManaLeechRate", a)],
        "lightning damage from hits also contributes to flammability and ignite magnitudes" => vec![f("LightningCanIgnite")],
        "melee attacks fire an additional projectile" => vec![b("ProjectileCount", 1.0).with_flags(ModFlags::MELEE | ModFlags::ATTACK)],
        "melee attacks fire {num} additional projectiles" => vec![b("ProjectileCount", a).with_flags(ModFlags::MELEE | ModFlags::ATTACK)],
        "minions' strikes have melee splash" => vec![f("MinionStrikeSplash").with_keywords(KeywordFlags::MINION)],
        "poison you inflict is reflected to you" => vec![f("PoisonReflectedToSelf")],
        "projectile attacks have a {num}% chance to fire two additional projectiles while moving" => {
            vec![c(b("TwoAdditionalProjectilesChance", a).with_flags(ModFlags::PROJECTILE | ModFlags::ATTACK), "Moving")]
        }
        "recover {num} runic ward when a charm is used" => vec![b("WardOnCharmUse", a)],
        "recover {num}% of maximum life when you expend at least {num} combo" => vec![b("LifeOnComboExpendPercent", a), b("LifeOnComboExpendThreshold", d)],
        "recover {num}% of maximum mana when you expend at least {num} combo" => vec![b("ManaOnComboExpendPercent", a), b("ManaOnComboExpendThreshold", d)],
        "recover {num}% of maximum life when you use a warcry" => vec![b("LifeOnWarcryPercent", a)],
        "sealed skills have {num} to maximum seals" => vec![b("MaximumSeals", a)],
        "shield skills fully break armour when they heavy stun targets" => vec![f("ShieldSkillsFullArmourBreakOnHeavyStun")],
        "skills which create fissures have a {num}% chance to create an additional fissure" => vec![b("AdditionalFissureChance", a)],
        "socketed non-curse aura gems have {num}% increased aura effect" => vec![c(inc("AuraEffect", a), "SocketedNonCurseAura")],
        "tempest bells are destroyed after an additional {num} hits" => vec![b("TempestBellAdditionalHits", a)],
        "when your marks are consumed, they have {num}% chance to mark another enemy within {num} metres" => {
            vec![b("MarkTransferOnConsumeChance", a), b("MarkTransferRadius", d)]
        }
        "you take {num}% of damage from blocked hits with a raised shield" => vec![c(b("BlockedHitDamageTakenPercent", a), "ShieldRaised")],
        "your heavy stun buildup empties {num}% faster" => vec![inc("HeavyStunBuildupDecayRate", a)],
        "your minions are gigantic if they have revived recently" => vec![c(f("MinionsGigantic"), "MinionRevivedRecently")],
        "{num}% chance to gain nature's archon when your plants overgrow" => vec![b("NaturesArchonOnOvergrowChance", a)],
        "{num}% chance to gain a power charge when you block" => vec![b("PowerChargeOnBlockChance", a)],
        "{num}% chance to gain a power charge when you stun" => vec![b("PowerChargeOnStunChance", a)],
        "{num}% chance to gain a power, frenzy, or endurance charge on kill" => vec![b("RandomChargeOnKillChance", a)],
        "gain onslaught for {num} seconds when hit" | "you gain onslaught for {num} seconds when hit" => vec![b("OnslaughtWhenHitDuration", a)],
        "minions have {num}% surpassing chance to fire an additional projectile" => vec![b("MinionAdditionalProjectileChance", a).with_keywords(KeywordFlags::MINION)],
        "projectiles have {num}% chance to fork if you've dealt a melee hit in the past eight seconds" => {
            vec![c(b("ForkChance", a).with_flags(ModFlags::PROJECTILE), "MeleeHitRecently")]
        }
        "skills have {num}% chance to not remove elemental infusions but still count as consuming them if you've lost an archon buff in the past {num} seconds" => {
            vec![c(b("InfusionNotRemovedChance", a), "LostArchonRecently"), b("LostArchonWindow", d)]
        }
        "{num} maximum stacks of puppet master" => vec![b("PuppetMasterMaxStacks", a)],
        "{num} to maximum number of spectral spirits" => vec![b("ActiveSpectralSpiritLimit", a)],
        "{num}% chance for mace slam skills you use yourself to cause an additional aftershock" => vec![b("SlamAdditionalAftershockChance", a).with_flags(ModFlags::MACE)],
        "{num}% chance for remnants you pick up to count as picking up an additional remnant" => vec![b("RemnantDoublePickupChance", a)],
        "{num}% chance for skills to retain {num}% of glory on use" => vec![b("GloryRetainChance", a), b("GloryRetainPercent", d)],
        "{num}% chance to crush on hit" => vec![b("CrushOnHitChance", a)],
        "{num}% chance to recover {num}% of maximum mana when you use a skill" => vec![b("ManaOnSkillUseChance", a), b("ManaOnSkillUsePercent", d)],
        "{num}% increased cold damage if you've collected a cold infusion in the last {num} seconds" => vec![c(inc("ColdDamage", a), "CollectedColdInfusionRecently")],
        "{num}% increased fire damage if you've collected a fire infusion in the last {num} seconds" => vec![c(inc("FireDamage", a), "CollectedFireInfusionRecently")],
        "{num}% increased lightning damage if you've collected a lightning infusion in the last {num} seconds" => {
            vec![c(inc("LightningDamage", a), "CollectedLightningInfusionRecently")]
        }
        "{num}% increased magnitude of elemental ailments you inflict with spells" => vec![inc("AilmentMagnitude", a).with_flags(ModFlags::SPELL).with_keywords(KeywordFlags::AILMENT)],
        "{num}% increased mana cost efficiency if you have dodge rolled recently" => vec![c(inc("ManaCostEfficiency", a), "DodgeRolledRecently")],
        "{num}% increased mana cost efficiency of spells" => vec![inc("ManaCostEfficiency", a).with_flags(ModFlags::SPELL)],
        "{num}% increased minion damage per different command skill used in the past {num} seconds" => {
            vec![per(inc("MinionDamage", a), "DistinctCommandSkillsRecent")]
        }
        "{num}% increased movement speed while on burning, chilled or shocked ground" => vec![c(inc("MovementSpeed", a), "OnElementalGround")],
        "{num}% increased chance to poison" => vec![inc("PoisonChance", a)],
        "{num}% increased chance to inflict bleeding" => vec![inc("BleedChance", a)],
        "{num}% of physical damage taken as lightning while your shield is raised" => vec![c(b("PhysicalDamageTakenAsLightning", a), "ShieldRaised")],
        "{num}% increased slowing potency of debuffs on you if you've used a charm recently" => vec![c(inc("SlowPotencyOnSelf", a), "UsedCharmRecently")],
        "{num}% to gain archon of undeath when you create an offering" => vec![b("ArchonOfUndeathOnOfferingChance", a)],
        _ => return rules_exclusive(t, n),
    })
}

/// Unique-only (`Exclusive` pool) affix lines that are not already covered as unique text.
// @spec CAP-03#6.2, CAP-03#7
fn rules_exclusive(t: &str, n: &[f64]) -> Option<Vec<Mod>> {
    let _ = (t, n);
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lower-case + trim like `poe2_ext::try_parse` does.
    // @spec CAP-03#6.2
    fn p(line: &str) -> Option<Vec<Mod>> {
        try_parse(&line.trim().to_ascii_lowercase())
    }

    // @spec CAP-03#6.2, CAP-03#7
    #[test]
    fn template_folds_polarity_and_numbers() {
        let (t, n) = template("15% reduced projectile range");
        assert_eq!(t, "{num}% increased projectile range");
        assert_eq!(n, vec![-15.0]);
        let (t, n) = template("minions revive 25% slower");
        assert_eq!(t, "minions revive {num}% faster");
        assert_eq!(n, vec![-25.0]);
        let (t, n) = template("+2 metres to dodge roll distance");
        assert_eq!(t, "{num} metres to dodge roll distance");
        assert_eq!(n, vec![2.0]);
    }

    // @spec CAP-03#6.2, CAP-03#7
    #[test]
    fn unique_rule_families_parse_deterministically() {
        let m = p("Used when you become Frozen").unwrap();
        assert_eq!(m[1].name, "FlaskUsedWhenYouBecomeFrozen");
        let m = p("Possessed by Spirit Of The Bear for 15 seconds on use").unwrap();
        assert_eq!(m[0].value, ModValue::Str("bear".into()));
        assert_eq!(m[1].number(), Some(15.0));
        let m = p("Trigger Lightning Bolt Skill on Critical Hit").unwrap();
        assert_eq!(m[1].name, "TriggerLightningBoltOnCriticalHit");
        let m = p("You cannot be Frozen for 6 seconds after being Frozen").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("FrozenImmunityWindowAfterFrozen", Some(6.0)));
        let m = p("Fire Resistance is unaffected by Area Penalties").unwrap();
        assert_eq!(m[0].name, "FireResistIgnoresAreaPenalty");
        let m = p("Inflict Cold Exposure on Igniting an Enemy").unwrap();
        assert_eq!(m[0].name, "Condition:CanApplyColdExposure");
        let m = p("Divine Flight").unwrap();
        assert_eq!(m[0].value, ModValue::Str("Divine Flight".into()));
        let m = p("as being boosted by Ignited, Shocked, and Chilled Ground").unwrap();
        assert_eq!(m[0].name, "WindSkillsBoostedByIgnitedShockedChilledGround");
    }

    // @spec CAP-03#6.2, CAP-03#7
    #[test]
    fn unique_exact_rules_carry_values_flags_and_tags() {
        let m = p("Projectiles deal 53% increased Damage with Hits for each time they have Pierced").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].kind.clone(), m[0].number()), ("Damage", ModKind::Inc, Some(53.0)));
        assert_eq!(m[0].flags, ModFlags::PROJECTILE | ModFlags::HIT);
        let m = p("50% reduced Projectile Range").unwrap();
        assert_eq!(m[0].number(), Some(-50.0));
        let m = p("10% less Movement and Skill Speed per Dodge Roll in the past 20 seconds").unwrap();
        assert_eq!((m[0].kind.clone(), m[0].number()), (ModKind::More, Some(-10.0)));
        let m = p("15% chance to gain Onslaught for 3 seconds when you kill an enemy affected by Abyssal Wasting").unwrap();
        assert_eq!(m[0].tags, vec![Tag::condition("EnemyAbyssalWasted")]);
        assert_eq!(m[1].number(), Some(3.0));
        let m = p("Gain Physical Thorns damage equal to 8% - 12% of maximum Life").unwrap();
        assert_eq!((m[0].number(), m[1].number()), (Some(8.0), Some(12.0)));
    }

    // @spec CAP-03#6.2
    #[test]
    fn garbage_and_near_misses_are_rejected() {
        assert!(p("").is_none());
        assert!(p("this is not a modifier").is_none());
        assert!(p("used when 5 things").is_none());
        assert!(p("Grants Skill: Level 3 Foo 4").is_none());
        assert!(p("Projectiles deal 53% increased Damage with Hits for each time they have Forked").is_none());
    }
}
