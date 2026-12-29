//! PoE2 item modifier rules: uniques, runes / soul cores / idols / abyssal eyes, base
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
pub fn try_parse(s: &str) -> Option<Vec<Mod>> {
    // Legacy `DNT-UNUSED` (do-not-translate) unique affixes carry ordinary mod text after the tag.
    if let Some(rest) = s.strip_prefix("dnt-unused ") {
        return try_parse(rest);
    }
    let (t, n) = template(s);
    families(&t, &n, s).or_else(|| rules_unique(&t, &n)).or_else(|| rules_rune(&t, &n)).or_else(|| rules_base(&t, &n))
}

// ----------------------------------------------------------------------------- template + helpers

/// `(template, numbers)`: every number token becomes `{num}`; polarity words after `{num}%` fold to
/// the positive form with that number negated.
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
fn b(name: &str, v: f64) -> Mod {
    Mod::num(name, ModKind::Base, v)
}

/// `INC` numeric mod (negative = reduced).
fn inc(name: &str, v: f64) -> Mod {
    Mod::num(name, ModKind::Inc, v)
}

/// `MORE` numeric mod (negative = less).
fn more(name: &str, v: f64) -> Mod {
    Mod::num(name, ModKind::More, v)
}

/// `FLAG` mod.
fn f(name: &str) -> Mod {
    Mod::flag(name)
}

/// Add a `Condition` tag.
fn c(m: Mod, cond: &str) -> Mod {
    m.tag(Tag::condition(cond))
}

/// Add a `Multiplier` tag (`var`).
fn per(m: Mod, var: &str) -> Mod {
    m.tag(Tag::new(TagKind::Multiplier).with("var", var))
}

/// Add a `PerStat` tag (`stat`, `div`).
fn per_stat(m: Mod, stat: &str, div: f64) -> Mod {
    m.tag(Tag::new(TagKind::PerStat).with("stat", stat).with("div", div))
}

/// String-valued `LIST` mod (`Keystone`, granted skill names, …).
fn list(name: &str, v: &str) -> Mod {
    Mod::new(name, ModKind::List, ModValue::Str(v.to_string()))
}

/// `Title Case` → `TitleCase` identifier fragment (letters / digits only).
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
fn nv(n: &[f64], i: usize) -> f64 {
    n.get(i).copied().unwrap_or(0.0)
}

// ----------------------------------------------------------------------------- whole-line families

/// Recurring whole-line structures with a named slot (charm triggers, spirits, shrines, granted
/// skills, triggers, ailment-immunity windows, area-penalty immunity, exposure-on-ailment, …).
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

/// Unique item lines (every unique in the pack).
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
        "{num}% reduced reservation efficiency of skills which create undead minions" => vec![c(inc("ReservationEfficiency", -a), "UndeadMinionSkill")],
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
        "cannot use body armour" | "can't use body armour" | "cannot use chest armour" | "can't use chest armour" => {
            vec![f("CanNotUseBody").tag(Tag::new(TagKind::DisablesItem).with("slotName", "Body Armour"))]
        }
        "cannot use other rings" | "can't use other rings" => vec![f("CanNotUseOtherRings")],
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
        "equipment has no attribute requirements" => vec![Mod::num("GlobalItemAttributeRequirements", ModKind::More, -100.0)],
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
        "maximum amount of guard is based on maximum energy shield instead" => vec![f("GuardMaximumBasedOnEnergyShield")],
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
        // Greentusk (PoE2 1.0 Sanctuary Sword)
        "engage applies parried on hit while in off-hand" => vec![f("EngageAppliesParryOnHit")],
        "hits do not remove the parried debuff while in your main hand" => vec![f("ParryNotConsumedOnHit")],
        "all hits count as consuming the parried debuff while in your main hand" => vec![f("HitsCountAsConsumingParry")],
        "parried lasts for an additional {num} second" | "parried lasts for an additional {num} seconds" => vec![b("ParriedDuration", a)],
        // The Fallen Formation (PoE2 1.0 Lamellar Mail) & Legacy of The Fallen Formation
        "allies in your presence regenerate life equal to {num}% of your maximum life per second" => vec![b("AllyLifeRegenFromPlayerLifePercent", a)],
        "allies in your presence regenerate mana equal to {num}% of your maximum mana per second" => vec![b("AllyManaRegenFromPlayerManaPercent", a)],
        "allies in your presence gain {num}% of the total armour on your equipped armour items" => vec![b("AllyArmourFromPlayerArmourPercent", a)],
        "allies in your presence gain {num}% of the total evasion on your equipped armour items" => vec![b("AllyEvasionFromPlayerEvasionPercent", a)],
        "allies in your presence gain added attack damage equal to {num}% of your main hand weapon's damage" => vec![b("AllyAddedAttackDamageFromMainHandPercent", a)],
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
        "slam skills you use yourself cause an additional aftershock" => vec![b("AftershockChance", 100.0)],
        "spear skills inflict a bloodstone lance on hit, up to a maximum of {num} on each target" => vec![b("BloodstoneLanceMax", a).with_flags(ModFlags::SPEAR)],
        "spells fire projectiles in a circle" => vec![f("SpellProjectilesInCircle")],
        "the bodach haunts your presence" => vec![f("Condition:BodachInPresence")],
        "this flask cannot be used but applies its effect constantly" => vec![f("FlaskConstantEffect")],
        "thorns can retaliate against all hits" => vec![f("ThornsRetaliateAllHits")],
        "trigger decompose every {num} metres travelled" => vec![b("TriggerDecomposeDistance", a)],
        "trigger skills refund half of energy spent" => vec![b("TriggerEnergyHalfRefundChance", 100.0)],
        "when you consume a charge trigger chaotic surge to gain {num} chaos surges" => vec![b("ChaoticSurgeOnChargeConsume", a)],
        "when you kill a rare monster, you gain its modifiers for {num} seconds" => vec![b("RareMonsterModifierDuration", a)],
        "on killing a rare monster, a random linked minion gains its modifiers for {num} seconds" => vec![b("LinkedMinionRareMonsterModifierDuration", a)],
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
        "{num}% chance to block per undead minion" => vec![per(b("BlockChance", a), "UndeadMinion")],
        "{num} to armour per undead minion" => vec![per(b("Armour", a), "UndeadMinion")],
        "{num}% of chaos damage from hits taken as damage of a random element" => vec![b("ChaosDamageTakenAsRandomElement", a)],
        "{num}% to maximum block chance if you've blocked with a raised shield recently" => vec![c(b("BlockChanceMax", a), "BlockedWithRaisedShieldRecently")],
        "destroys all augment sockets on the item to create a jewel socket" => vec![f("CreatesJewelSocketFromAugmentSockets")],
        _ => return None,
    })
}

// ----------------------------------------------------------------------------- base / affix rules

/// Base item implicits, flask / charm mods and affix lines.
fn rules_base(t: &str, n: &[f64]) -> Option<Vec<Mod>> {
    let a = nv(n, 0);
    let d = nv(n, 1);
    Some(match t {
        // base implicits
        "breaks {num} armour on critical hit" => vec![b("ArmourBreakOnCrit", a)],
        "every {num} seconds, gain a verisium infusion" => vec![b("VerisiumInfusionInterval", a)],
        "unblockable" => vec![f("CannotBeBlocked")],
        "bolts pierce {num} additional target" | "bolts pierce {num} additional targets" => vec![b("PierceCount", a).with_flags(ModFlags::PROJECTILE)],
        "ambushing hits with this weapon inflict corrupted blood on hit equal to {num}% of damage dealt" => vec![b("AmbushingCorruptedBloodPercent", a)],
        // PoE2 1.0.1 Bat Idol, Sanguar/Bloodbound Essences & Komaki Sceptre Bloodmark
        "drop blood ground while moving, dealing {num}% of your maximum life per second as physical damage" => vec![b("BloodGroundWhileMovingLifePercent", a)],
        "regenerate {num}% of maximum life per second while sprinting" => vec![c(b("LifeRegenPercent", a), "Sprinting")],
        "minions leech {num}% of physical attack damage as life" => vec![Mod::new(
            "MinionModifier",
            ModKind::List,
            ModValue::List(crate::ListPayload::Wrapped {
                inner: Box::new(b("PhysicalDamageLifeLeech", a).with_flags(ModFlags::ATTACK)),
                fields: Default::default(),
            }),
        )],
        "minions leeching life from their hits also causes you to leech {num}% of that much life" => vec![b("MinionLifeLeechSharedWithParentPercent", a)],
        "empowered spells inflict corrupted blood on hit equal to {num}% of damage dealt"
        | "empowered spells inflict corrupted blood onhit equal to {num}% of damage dealt" => vec![b("EmpoweredSpellCorruptedBloodPercent", a)],
        "critical hits with this weapon inflicts corrupted blood on hit equal to {num}% of damage dealt"
        | "critical hits with this weapon inflict corrupted blood on hit equal to {num}% of damage dealt"
        | "critical hits with this weapon inflicts corrupted blood onhit equal to {num}% of damage dealt"
        | "critical hits with this weapon inflict corrupted blood onhit equal to {num}% of damage dealt" => vec![b("WeaponCritCorruptedBloodPercent", a)],
        "allies in your presence regenerate {num} rage per second if you have gained rage recently"
        | "allies in your presence regenerate {num} rage per second if you've gained rage recently" => vec![c(b("AllyRageRegen", a), "GainedRageRecently")],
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
        // Unified with `poe2_ext_tree.rs` (`MaxPuppetMasterStacks`); Puppet Master's base per-stack
        // buff/cap/duration is not yet defined in `packs/poe2-1_0.pack` (leave calc wiring for exact pack verification).
        "{num} maximum stacks of puppet master" => vec![b("MaxPuppetMasterStacks", a)],
        "{num} to maximum number of spectral spirits" => vec![b("ActiveSpectralSpiritLimit", a)],
        "{num}% chance for mace slam skills you use yourself to cause an additional aftershock" => vec![b("AftershockChance", a).with_flags(ModFlags::MACE)],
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
        // PoE2 1.0.0 item / unique / jewel / shield / trap affixes
        "you cannot deal damage over time" | "cannot deal damage over time" => vec![f("DealNoDamageOverTime")],
        "hits inflict critical weakness" | "inflict critical weakness on hit" => vec![f("ApplyCriticalWeakness")],
        "{num}% to total critical hit chance" => vec![b("TotalCritChance", a)],
        "{num}% of armour applies to elemental damage from hits" => vec![b("ArmourAppliesToElementalDamageTaken", a)],
        "{num}% of evasion rating is gained as nightguard" => vec![b("EvasionGainAsNightguardPercent", a)],
        "{num} to maximum nightguard" => vec![b("Nightguard", a)],
        "{num}% increased nightguard" => vec![inc("Nightguard", a)],
        "{num}% increased trap damage" => vec![inc("Damage", a).with_keywords(KeywordFlags::TRAP)],
        "{num}% increased trap throwing speed" => vec![inc("TrapThrowingSpeed", a)],
        "{num} to maximum traps" | "{num} to maximum number of traps" => vec![b("ActiveTrapLimit", a)],
        "{num}% increased damage with swords" => vec![inc("Damage", a).with_flags(ModFlags::SWORD)],
        "{num}% increased damage with daggers" => vec![inc("Damage", a).with_flags(ModFlags::DAGGER)],
        _ => return rules_exclusive(t, n),
    })
}

/// Unique-only (`Exclusive` pool) affix lines that are not already covered as unique text.
fn rules_exclusive(t: &str, n: &[f64]) -> Option<Vec<Mod>> {
    exclusive_families(t, n).or_else(|| exclusive_table(t, n))
}

/// Charge word → canonical charge name (`frenzy` / `power` / `endurance` / `spirit` / `divine` / `void`).
fn charge(s: &str) -> Option<&'static str> {
    Some(match s {
        "frenzy" => "Frenzy",
        "power" => "Power",
        "endurance" => "Endurance",
        "spirit" => "Spirit",
        "divine" => "Divine",
        "void" => "Void",
        _ => return None,
    })
}

/// Pool word → canonical pool (`life` / `mana` / `energy shield` / `runic ward`).
fn pool(s: &str) -> Option<&'static str> {
    Some(match s {
        "life" => "Life",
        "mana" => "Mana",
        "energy shield" => "EnergyShield",
        "runic ward" => "Ward",
        _ => return None,
    })
}

/// Structured legacy unique-affix families (socketed supports, granted skills, socketed levels,
/// reflect, heralds, charge procs, recovery triggers, fixed-resistance hits).
fn exclusive_families(t: &str, n: &[f64]) -> Option<Vec<Mod>> {
    let a = nv(n, 0);
    let d = nv(n, 1);
    let plain = |s: &str| !s.contains("{num}") && !s.is_empty();
    // "Socketed Gems are Supported by Level {num} Faster Attacks"
    for pre in ["socketed gems are supported by level {num} ", "socketed minion gems are supported by level {num} "] {
        if let Some(sup) = t.strip_prefix(pre) {
            if plain(sup) {
                let m = b("SocketedSupportLevel", a).tag(Tag::new(TagKind::SkillName).with("skillName", sup));
                return Some(vec![m, list("SocketedSupport", sup)]);
            }
        }
    }
    // "Grants Level {num} Envy Skill" / "Grants Summon Harbinger of Focus Skill"
    if let Some(sk) = t.strip_prefix("grants level {num} ").and_then(|r| r.strip_suffix(" skill")) {
        if plain(sk) {
            return Some(vec![b("GrantedSkillLevel", a).tag(Tag::new(TagKind::SkillName).with("skillName", sk)), list("GrantedSkill", sk)]);
        }
    }
    if let Some(sk) = t.strip_prefix("grants ").and_then(|r| r.strip_suffix(" skill")) {
        if plain(sk) && sk.starts_with("summon ") {
            return Some(vec![list("GrantedSkill", sk)]);
        }
    }
    // "{num} to Level of Socketed Curse Gems" / "{num} to Level of all Raise Zombie Gems"
    if let Some(g) = t.strip_prefix("{num} to level of socketed ").and_then(|r| r.strip_suffix(" gems")) {
        if plain(g) {
            return Some(vec![b("SocketedGemLevel", a).tag(Tag::new(TagKind::GemTag).with("keyword", g))]);
        }
    }
    if let Some(g) = t.strip_prefix("{num} to level of all ").and_then(|r| r.strip_suffix(" gems")) {
        if plain(g) {
            return Some(vec![b("GemLevel", a).tag(Tag::new(TagKind::SkillName).with("skillName", g))]);
        }
    }
    // "Reflects {num} to {num} Physical Damage to Attackers on Block" / "Reflects {num} Cold Damage to Melee Attackers"
    if let Some(r) = t.strip_prefix("reflects ") {
        let (lo_hi, r) = if let Some(r) = r.strip_prefix("{num} to {num} ") {
            ((a, d), r)
        } else {
            ((a, a), r.strip_prefix("{num} ")?)
        };
        if let Some((ty, rest)) = r.split_once(" damage to ") {
            if let Some(ty) = dmg(ty) {
                let when = match rest {
                    "melee attackers" => "Melee",
                    "attackers on block" => "Block",
                    _ => return None,
                };
                return Some(vec![b(&format!("{ty}ReflectMin{when}"), lo_hi.0), b(&format!("{ty}ReflectMax{when}"), lo_hi.1)]);
            }
        }
    }
    // "Herald of Agony has {num}% increased Buff Effect"
    if let Some(r) = t.strip_prefix("herald of ") {
        if let Some((h, stat)) = r.split_once(" has {num}% increased ") {
            let stat = match stat {
                "buff effect" => "BuffEffect",
                "mana reservation efficiency" => "ManaReservationEfficiency",
                _ => return None,
            };
            return Some(vec![inc(stat, a).tag(Tag::new(TagKind::SkillName).with("skillName", format!("herald of {h}")))]);
        }
    }
    // "Gain {num} Frenzy Charge on use"
    if let Some(ch) = t.strip_prefix("gain {num} ").and_then(|r| r.strip_suffix(" charge on use")) {
        if let Some(ch) = charge(ch) {
            return Some(vec![b(&format!("{ch}ChargeOnFlaskUse"), a)]);
        }
    }
    // "{num}% chance to gain a Frenzy Charge on Hit" / "... an Endurance Charge when you Block"
    if let Some(r) = t.strip_prefix("{num}% chance to gain a ").or_else(|| t.strip_prefix("{num}% chance to gain an ")) {
        if let Some((ch, on)) = r.split_once(" charge ") {
            if let Some(ch) = charge(ch) {
                let mut ms = vec![b(&format!("{ch}ChargeOn{}Chance", camel(on)), a)];
                if on.contains("{num}") {
                    ms.push(b(&format!("{ch}ChargeOn{}Threshold", camel(on)), d));
                }
                return Some(ms);
            }
        }
    }
    // "Gain a Frenzy Charge on Critical Hit" / "Gain an Endurance Charge when you take a Critical Hit"
    if let Some(r) = t.strip_prefix("gain a ").or_else(|| t.strip_prefix("gain an ")) {
        if let Some((ch, on)) = r.split_once(" charge ") {
            if let Some(ch) = charge(ch) {
                let mut ms = vec![f(&format!("{ch}ChargeOn{}", camel(on)))];
                if on.contains("{num}") {
                    ms.push(b(&format!("{ch}ChargeOn{}Value", camel(on)), a));
                }
                return Some(ms);
            }
        }
    }
    // "{num}% chance to grant a Power Charge to Allies in your Presence on Hit"
    if let Some(r) = t.strip_prefix("{num}% chance to grant a ") {
        if let Some((ch, rest)) = r.split_once(" charge to ") {
            if let Some(ch) = charge(ch) {
                return Some(vec![b(&format!("Grant{ch}ChargeToAllies{}Chance", camel(rest)), a)]);
            }
        }
    }
    // "Recover {num}% of maximum Life when you Ignite an Enemy" / "Recover {num} Life when your Trap is triggered by an Enemy"
    if let Some(r) = t.strip_prefix("recover {num}% of maximum ") {
        for (pw, canon) in [("energy shield", "EnergyShield"), ("runic ward", "Ward"), ("life", "Life"), ("mana", "Mana")] {
            if let Some(on) = r.strip_prefix(pw).and_then(|x| x.strip_prefix(' ')) {
                if plain(on) {
                    return Some(vec![b(&format!("{canon}Recover{}Percent", camel(on)), a)]);
                }
            }
        }
    }
    if let Some(r) = t.strip_prefix("recover {num} ") {
        if let Some((p, on)) = r.split_once(" when ") {
            if let (Some(p), true) = (pool(p), plain(on)) {
                return Some(vec![b(&format!("{p}RecoverWhen{}", camel(on)), a)]);
            }
        }
    }
    // "Hits are Resisted by {num}% Fire Resistance instead of target's value"
    if let Some(ty) = t.strip_prefix("hits are resisted by {num}% ").and_then(|r| r.strip_suffix(" resistance instead of target's value")) {
        if let Some(ty) = dmg(ty) {
            return Some(vec![b(&format!("EnemyFixed{ty}Resist"), a)]);
        }
    }
    // "Passives granting Fire Resistance or all Elemental Resistances in Radius" (+ "also grant an equal chance …")
    if let Some(ty) = t.strip_prefix("passives granting ").and_then(|r| r.strip_suffix(" resistance or all elemental resistances in radius")) {
        if let Some(ty) = dmg(ty) {
            return Some(vec![f(&format!("RadiusResistPassivesConvert{ty}"))]);
        }
    }
    if let Some(ch) = t
        .strip_prefix("also grant an equal chance to gain a ")
        .or_else(|| t.strip_prefix("also grant an equal chance to gain an "))
        .and_then(|r| r.strip_suffix(" charge on kill"))
    {
        if let Some(ch) = charge(ch) {
            return Some(vec![f(&format!("RadiusResistPassivesGrant{ch}ChargeOnKill"))]);
        }
    }
    // "With {num} total Strength and Intelligence in Radius, Prismatic Skills cannot choose Cold"
    if let Some(r) = t.strip_prefix("with {num} total ") {
        if let Some((_, ty)) = r.split_once(" in radius, prismatic skills cannot choose ") {
            if let Some(ty) = dmg(ty) {
                return Some(vec![c(f(&format!("PrismaticCannotChoose{ty}")), "RadiusAttributeThreshold"), b("RadiusAttributeThreshold", a)]);
            }
        }
    }
    None
}

/// Single legacy unique-affix lines.
fn exclusive_table(t: &str, n: &[f64]) -> Option<Vec<Mod>> {
    let a = nv(n, 0);
    let d = nv(n, 1);
    let e = nv(n, 2);
    let hit = ModFlags::HIT;
    Some(match t {
        "adds {num} to {num} cold damage to counterattacks" => vec![c(b("ColdMin", a), "Counterattack"), c(b("ColdMax", d), "Counterattack")],
        "all attack damage chills when you stun" => vec![f("AttackDamageChillsOnStun")],
        "all damage taken from hits can ignite you" => vec![f("HitDamageCanIgniteSelf")],
        "all elemental damage from hits contributes to shock chance" => vec![f("ElementalCanShock")],
        "all damage with attacks contributes to electrocution buildup" => vec![f("AttackDamageCanElectrocute")],
        "always critical hit shocked enemies" => vec![c(f("Condition:AlwaysCrit"), "EnemyShocked")],
        "an additional curse can be applied to you" => vec![b("SelfCurseLimit", 1.0)],
        "arrows pierce all targets after chaining" => vec![f("ArrowsPierceAllAfterChain")],
        "arrows that pierce have {num}% chance to inflict bleeding" => vec![b("PiercingArrowBleedChance", a)],
        "attack damage with hits is lucky while you are surrounded" => vec![c(f("AttackDamageLucky"), "Surrounded")],
        "attacks deal no physical damage" => vec![f("DealNoPhysical").with_flags(ModFlags::ATTACK)],
        "attacks fire an additional projectile when in off hand" => vec![c(b("ProjectileCount", 1.0).with_flags(ModFlags::ATTACK), "OffHandAttack")],
        "attacks have added minimum lightning damage equal to {num}% of maximum mana" => vec![per_stat(b("LightningMin", a).with_flags(ModFlags::ATTACK), "Mana", 100.0)],
        "attacks have {num}% chance to maim on hit" => vec![b("MaimOnHitChance", a).with_flags(ModFlags::ATTACK)],
        "attacks that fire projectiles consume up to {num} additional steel shard" => vec![b("AdditionalSteelShardConsumed", a)],
        "attacks with this weapon maim on hit" => vec![b("MaimOnHitChance", 100.0).with_flags(ModFlags::WEAPON)],
        "bleeding you inflict is reflected to you" => vec![f("BleedReflectedToSelf")],
        "blight has {num}% increased hinder duration" => vec![c(inc("HinderDuration", a), "BlightSkill")],
        "break armour equal to {num}% of fire damage dealt" => vec![b("ArmourBreakPercentOfFireDamage", a)],
        "can block from all directions while shield is raised" => vec![c(f("BlockFromAllDirections"), "ShieldRaised")],
        "cannot cast spells" => vec![f("CannotCastSpells")],
        "cannot leech" => vec![f("CannotLeechLife"), f("CannotLeechMana")],
        "cannot be stunned by attacks if your other ring is an elder item" => vec![c(f("AvoidStunFromAttacks"), "OtherRingElder")],
        "cannot be stunned by spells if your other ring is a shaper item" => vec![c(f("AvoidStunFromSpells"), "OtherRingShaper")],
        "cannot be used while manifested" => vec![f("CannotUseWhileManifested")],
        "cannot gain power charges" => vec![f("CannotGainPowerCharges")],
        "chaos damage taken does not cause double loss of energy shield" => vec![f("ChaosNoDoubleEnergyShieldLoss")],
        "chaos damage taken does not cause double loss of energy shield while not on low life" => vec![c(f("ChaosNoDoubleEnergyShieldLoss"), "NotLowLife")],
        "chill attackers for {num} seconds on block" => vec![b("ChillAttackerOnBlockDuration", a)],
        "chill effect and freeze duration on you are based on {num}% of energy shield" => vec![b("SelfChillFreezeFromEnergyShieldPercent", a)],
        "chill enemy for {num} second when hit, reducing their action speed by {num}%" => vec![b("ChillAttackerWhenHitDuration", a), b("ChillAttackerWhenHitSlow", d)],
        "cold damage from hits also contributes to flammability and ignite magnitudes" => vec![f("ColdCanIgnite")],
        "cold damage from hits also contributes to poison magnitude" => vec![f("ColdCanPoison")],
        "fire damage from hits also contributes to poison magnitude" => vec![f("FireCanPoison")],
        "lightning damage from hits also contributes to poison magntiude" => vec![f("LightningCanPoison")],
        "physical damage from hits also contributes to chill magnitude" => vec![f("PhysicalCanChill")],
        "physical damage from hits also contributes to shock chance" => vec![f("PhysicalCanShock")],
        "physical damage from hits contributes to flammability and" => vec![f("PhysicalCanIgnite")],
        "ignite magnitudes, freeze buildup, and shock chance" => vec![f("PhysicalCanFreeze"), f("PhysicalCanShock")],
        "consecrated ground created by this flask has tripled radius" => vec![more("FlaskConsecratedGroundRadius", 200.0)],
        "consumes frenzy charges on use" => vec![f("FlaskConsumesFrenzyCharges")],
        "cover enemies in ash when they hit you" => vec![f("CoverInAshWhenHit")],
        "create consecrated ground when you shatter an enemy" => vec![f("ConsecratedGroundOnShatter")],
        "creates consecrated ground on critical hit" => vec![f("ConsecratedGroundOnCrit")],
        "creates a smoke cloud on rampage" => vec![f("SmokeCloudOnRampage")],
        "critical hits inflict malignant madness if the eater of worlds is dominant" => vec![c(f("MalignantMadnessOnCrit"), "EaterOfWorldsDominant")],
        "critical strikes have culling strike" => vec![f("CritCanCull")],
        "curse reflection" => vec![f("CurseReflection")],
        "curses you inflict have infinite duration" => vec![f("CurseInfiniteDuration")],
        "damage cannot bypass energy shield" => vec![f("DamageCannotBypassEnergyShield")],
        "damage of enemies hitting you is unlucky while you are on full life" => vec![c(f("EnemyHitDamageUnlucky"), "FullLife")],
        "deal double damage to enemies that are on full life" => vec![c(b("DoubleDamageChance", 100.0), "EnemyFullLife")],
        "deal your thorns damage to enemies you critically hit with melee attacks" => vec![f("ThornsOnMeleeCrit")],
        "deal {num} to {num} lightning damage to nearby enemies when you lose a power, frenzy, or endurance charge" => {
            vec![b("LightningPulseOnChargeLossMin", a), b("LightningPulseOnChargeLossMax", d)]
        }
        "deals {num} chaos damage per second to nearby enemies" => vec![b("ChaosDegenAuraPerSecond", a)],
        "dexterity and intelligence from passives in radius count towards strength melee damage bonus" => vec![f("RadiusDexIntCountAsStrForMelee")],
        "dexterity can satisfy other attribute requirements of melee weapons and melee skills" => vec![f("DexSatisfiesMeleeRequirements")],
        "eat a soul when you hit a unique enemy, no more than once every {num} seconds" => vec![f("Condition:CanHaveSoulEater"), b("EatSoulOnUniqueHitCooldown", a)],
        "eat a soul when you hit an enemy with an open weakness" => vec![f("Condition:CanHaveSoulEater"), f("EatSoulOnOpenWeaknessHit")],
        "elemental ailments other than freeze you inflict are reflected to you" => vec![f("ElementalAilmentsReflectedToSelf")],
        "elemental damage from your hits is resisted by the enemy's lowest elemental resistance"
        | "enemies in your presence resist elemental damage based on their lowest resistance" => vec![f("ElementalDamageUsesLowestResistance")],
        "enemies in your presence have lightning resistance equal to yours"
        | "nearby enemies have lightning resistance equal to yours" => vec![f("EnemyLightningResistEqualToYours")],
        "enemies in your presence have fire resistance equal to yours"
        | "nearby enemies have fire resistance equal to yours" => vec![f("EnemyFireResistEqualToYours")],
        "enemies in your presence have cold resistance equal to yours"
        | "nearby enemies have cold resistance equal to yours" => vec![f("EnemyColdResistEqualToYours")],
        "enemies killed by zombies' hits explode, dealing {num}% of their life as fire damage" => vec![b("ZombieKillExplodeLifePercent", a)],
        "enemies do not block your movement for {num} seconds on rampage" => vec![b("PhasingOnRampageDuration", a)],
        "enemies killed by your hits are destroyed" => vec![f("EnemiesDestroyedOnKill")],
        "ignited enemies killed by your hits are destroyed" => vec![c(f("EnemiesDestroyedOnKill"), "EnemyIgnited")],
        "enemies you attack reflect {num} physical damage to you" => vec![b("SelfPhysicalReflectOnAttack", a)],
        "enemies you attack have {num}% chance to reflect {num} to {num} chaos damage to you" => {
            vec![b("SelfChaosReflectOnAttackChance", a), b("SelfChaosReflectOnAttackMin", d), b("SelfChaosReflectOnAttackMax", e)]
        }
        "enemies you kill are shocked" => vec![f("ShockOnKill")],
        "enemy projectiles pierce you" => vec![f("EnemyProjectilesPierceYou")],
        "enemy hits on you roll low damage" => vec![f("EnemyHitDamageUnlucky")],
        "energy shield recharge starts when you are stunned" => vec![f("EnergyShieldRechargeOnStunned")],
        "freezes enemies that are on full life" => vec![c(f("FreezeOnHit"), "EnemyFullLife")],
        "gain immunity to physical damage for {num} seconds on rampage" => vec![b("PhysicalImmunityOnRampageDuration", a)],
        "gain physical thorns damage equal to {num}% of item armour on equipped body armour" => vec![b("PhysicalThornsFromBodyArmourPercent", a)],
        "gain a frenzy, endurance, or power charge once per second while you are stationary" => vec![c(f("RandomChargePerSecond"), "Stationary")],
        "gain {num} endurance charge every second if you've been hit recently" => vec![c(b("EnduranceChargePerSecond", a), "BeenHitRecently")],
        "gain {num} fear overwhelming when you cull a target" => vec![b("FearOverwhelmingOnCull", a)],
        "gain {num} life per bleeding enemy hit" => vec![c(b("LifeOnHit", a), "EnemyBleeding")],
        "gain {num} life per elemental ailment on enemies hit with attacks" => vec![per(b("LifeOnHit", a).with_flags(ModFlags::ATTACK), "EnemyElementalAilment")],
        "gain {num} life per elemental ailment on enemies hit with spells" => vec![per(b("LifeOnHit", a).with_flags(ModFlags::SPELL), "EnemyElementalAilment")],
        "gain {num} life when you lose an endurance charge" => vec![b("LifeOnEnduranceChargeLoss", a)],
        "gain {num}% of elemental damage as extra chaos damage per shaper item equipped" => vec![per(b("ElementalDamageGainAsChaos", a), "ShaperItem")],
        "gains no charges during effect of any overflowing chalice flask" => vec![f("NoChargesDuringOverflowingChalice")],
        "grants last breath when you use a skill during effect, for {num}% of mana cost" => vec![c(b("LastBreathManaCostPercent", a), "UsingFlask")],
        "grants malachai's endurance, frenzy and power for {num} seconds each, in sequence" => vec![b("MalachaiChargeCycleDuration", a)],
        "grants {num} life and mana per enemy hit" => vec![b("LifeOnHit", a), b("ManaOnHit", a)],
        "hits ignore enemy monster chaos resistance if all equipped items are elder items" => vec![c(f("IgnoreChaosResistance"), "AllItemsElder")],
        "hits ignore enemy monster chaos resistance if all equipped items are shaper items" => vec![c(f("IgnoreChaosResistance"), "AllItemsShaper")],
        "hits that stun inflict bleeding" => vec![f("BleedOnStun")],
        "ignore strength requirement of melee weapons and melee skills" => vec![f("IgnoreMeleeStrRequirement")],
        "immune to burning ground, shocked ground and chilled ground" => vec![f("ElementalGroundImmune")],
        "immunity to damage during effect" => vec![c(f("DamageImmune"), "UsingFlask")],
        "implicit modifier magnitudes are tripled" => vec![more("ImplicitModEffect", 200.0)],
        "increases and reductions to light radius also apply to area of effect at {num}% of their value" => vec![b("LightRadiusAppliesToAreaPercent", a)],
        "inherent bonus of dexterity grants {num} to mana per dexterity instead" => vec![b("DexInherentManaPerDex", a)],
        "inherent bonus of intelligence grants {num} to life per intelligence instead" => vec![b("IntInherentLifePerInt", a)],
        "inherent bonus of strength grants {num} to accuracy rating per strength instead" => vec![b("StrInherentAccuracyPerStr", a)],
        "insufficient mana doesn't prevent your melee attacks" => vec![f("MeleeIgnoresInsufficientMana")],
        "kill enemies that have {num}% or lower life on hit if the searing exarch is dominant" => vec![c(b("CullPercent", a), "SearingExarchDominant")],
        "kills grant an additional vaal soul if you have rampaged recently" => vec![c(b("AdditionalVaalSoulOnKill", 1.0), "RampagedRecently")],
        "knocks back enemies in an area when you use a flask" => vec![f("KnockbackOnFlaskUse")],
        "leech {num}% faster" => vec![inc("LeechRate", a)],
        "left ring slot: you and your minions take {num}% increased reflected elemental damage" => vec![c(inc("ElementalReflectedDamageTaken", a), "LeftRingSlot")],
        "right ring slot: you and your minions take {num}% increased reflected physical damage" => vec![c(inc("PhysicalReflectedDamageTaken", a), "RightRingSlot")],
        "light radius is based on energy shield instead of life" => vec![f("LightRadiusFromEnergyShield")],
        "lightning damage of enemies hitting you is lucky" => vec![f("LightningDamageTakenLucky")],
        "lose all divine charges when you gain divinity" => vec![f("LoseDivineChargesOnDivinity")],
        "lose all eaten souls when you use a flask" => vec![f("LoseEatenSoulsOnFlaskUse")],
        "lose all frenzy, endurance, and power charges when you move" => vec![f("LoseChargesOnMove")],
        "lose {num}% of your maximum energy shield when you block" => vec![b("EnergyShieldLossOnBlockPercent", a)],
        "melee critical hits poison the enemy" => vec![b("PoisonOnCritChance", 100.0).with_flags(ModFlags::MELEE)],
        "melee hits count as rampage kills" => vec![f("MeleeHitsCountAsRampageKills")],
        "melee hits have {num}% chance to fortify" => vec![b("FortifyOnMeleeHitChance", a)],
        "melee hits which stun fortify" => vec![f("FortifyOnMeleeStun")],
        "meta skills gain {num}% increased energy for each critical hit you've dealt with spells recently" => vec![per(inc("EnergyGeneration", a), "SpellCritsRecently")],
        "meta skills gain {num}% increased energy while on full mana" => vec![c(inc("EnergyGeneration", a), "FullMana")],
        "mines can be detonated an additional time" => vec![b("MineDetonationCount", 1.0)],
        "mines have {num}% increased detonation speed" => vec![inc("MineDetonationSpeed", a)],
        "minion spells triggered by this item have a {num} second cooldown with {num} uses" => vec![b("TriggeredMinionSpellCooldown", a), b("TriggeredMinionSpellUses", d)],
        "minions recover {num}% of maximum life on killing a poisoned enemy" => vec![c(b("MinionLifeOnKillPercent", a), "EnemyPoisoned")],
        "minions recover {num}% of their maximum life when they block" => vec![b("MinionLifeOnBlockPercent", a)],
        "minions are aggressive" => vec![f("MinionsAggressive")],
        "minions deal {num}% increased damage if you've hit recently" => vec![Mod::new(
            "MinionModifier",
            ModKind::List,
            ModValue::List(crate::ListPayload::Wrapped {
                inner: Box::new(inc("Damage", a)),
                fields: Default::default(),
            }),
        )],
        "minions deal {num}% increased damage per {num} of your maximum life" => vec![Mod::new(
            "MinionModifier",
            ModKind::List,
            ModValue::List(crate::ListPayload::Wrapped {
                inner: Box::new(inc("Damage", a).tag(Tag::new(TagKind::PerStat).with("stat", "Life").with("div", d).with("actor", "parent"))),
                fields: Default::default(),
            }),
        )],
        "minions have {num}% increased critical hit chance per {num} of your maximum life" => vec![Mod::new(
            "MinionModifier",
            ModKind::List,
            ModValue::List(crate::ListPayload::Wrapped {
                inner: Box::new(inc("CritChance", a).tag(Tag::new(TagKind::PerStat).with("stat", "Life").with("div", d).with("actor", "parent"))),
                fields: Default::default(),
            }),
        )],
        "{num}% increased effect of suffixes" => vec![inc("LocalSuffixEffect", a)],
        "{num}% increased effect of prefixes" => vec![inc("LocalPrefixEffect", a)],
        "{num}% to maximum quality" => vec![b("MaxQuality", a)],
        "minions deal {num}% of your life as additional cold damage with attacks" => vec![b("MinionColdDamageFromLifePercent", a)],
        "minions explode on death, dealing {num}% of their maximum" => vec![b("MinionExplodeOnDeathLifePercent", a)],
        "life as physical damage to enemies within {num} metres" => vec![b("MinionExplodeOnDeathRadius", a)],
        "minions in presence gain life when you gain life" => vec![f("MinionsShareLifeGain")],
        "minions in presence lose life when you lose life" => vec![f("MinionsShareLifeLoss")],
        "minions' hits can only kill ignited enemies" => vec![f("MinionHitsOnlyKillIgnited")],
        "monsters have {num}% more life" => vec![more("EnemyLife", a)],
        "mountain's teachings on immobilising an enemy if" => vec![f("MountainsTeachingsOnImmobilise")],
        "you have the way of the mountain ascendancy passive skill" => vec![f("Condition:HasWayOfTheMountain")],
        "movement skills deal no physical damage" => vec![c(f("DealNoPhysical"), "MovementSkill")],
        "nearby allies have {num}% increased armour, evasion and energy shield per {num} strength you have" => vec![per_stat(inc("AllyDefences", a), "Str", d)],
        "non-channelling attacks cost an additional {num}% of your maximum mana" => vec![b("NonChannelAttackManaCostPercent", a)],
        "non-channelling attacks have added lightning damage equal to {num}% of maximum mana" => {
            vec![per_stat(b("LightningMin", a).with_flags(ModFlags::ATTACK), "Mana", 100.0), per_stat(b("LightningMax", a).with_flags(ModFlags::ATTACK), "Mana", 100.0)]
        }
        "non-channelling spells have {num}% chance to cost double mana and critically hit" => vec![b("DoubleManaCritChance", a).with_flags(ModFlags::SPELL)],
        "non-instant recovery from mana flasks also applies to life" => vec![f("ManaFlaskAlsoRecoversLife")],
        "passives in radius apply to minions instead of you" => vec![f("RadiusPassivesApplyToMinions")],
        "petrified during effect" => vec![c(f("Petrified"), "UsingFlask")],
        "poison you inflict with travel skills is reflected to you if you" => vec![f("TravelPoisonReflectedToSelf")],
        "have fewer than {num} poisons on you" => vec![b("SelfPoisonThreshold", a)],
        "possessed by a random spirit for {num} seconds on use" => vec![list("PossessedBySpirit", "random"), b("PossessedBySpiritDuration", a)],
        "precision has {num}% increased mana reservation efficiency" => vec![inc("ManaReservationEfficiency", a).tag(Tag::new(TagKind::SkillName).with("skillName", "precision"))],
        "projectiles from attacks have {num}% chance to maim on hit while" => vec![b("MaimOnHitChance", a).with_flags(ModFlags::PROJECTILE | ModFlags::ATTACK)],
        "you have a bestial minion" => vec![f("Condition:HaveBestialMinion")],
        "projectiles have {num}% additional chance to chain" => vec![b("ChainChance", a).with_flags(ModFlags::PROJECTILE)],
        "properties are doubled while in a breach" => vec![c(more("LocalEffect", 100.0), "InBreach")],
        "quality does not increase damage" => vec![f("QualityDoesNotIncreaseDamage")],
        "recover {num}% of maximum life on rampage" => vec![b("LifeRecoverOnRampagePercent", a)],
        "recover {num}% of maximum life on use" => vec![b("FlaskLifeRecoverOnUsePercent", a)],
        "recover {num}% of maximum life per poison affecting enemies you kill" => vec![per(b("LifeOnKillPercent", a), "EnemyPoisonStacks")],
        "recover {num}% of maximum energy shield on kill" => vec![b("EnergyShieldOnKillPercent", a)],
        "recover {num}% of maximum runic ward on kill" => vec![b("WardOnKillPercent", a)],
        "recover {num}% of maximum runic ward on reaching maximum rage" => vec![b("WardOnMaxRagePercent", a)],
        "reduce attack, cast and movement speed {num}% every second during effect" => vec![c(b("SpeedDecayPerSecond", a), "UsingFlask")],
        "regenerate {num} life over {num} second when you cast a spell" => vec![b("LifeRegenOnCast", a), b("LifeRegenOnCastDuration", d)],
        "regenerate {num}% of maximum life per second if you've taken a savage hit in the past {num} second" => vec![c(b("LifeRegenPercent", a), "TakenSavageHitRecently")],
        "regenerate {num}% of your armour as life over {num} second when you block" => vec![b("ArmourAsLifeRegenOnBlockPercent", a), b("ArmourAsLifeRegenOnBlockDuration", d)],
        "recover energy shield equal to {num}% of armour over {num} seconds when you block"
        | "recover energy shield equal to {num}% of armour over {num} second when you block" => {
            vec![b("ArmourAsEnergyShieldOnBlockPercent", a), b("ArmourAsEnergyShieldOnBlockDuration", d)]
        }
        "remove bleeding when you use a life flask" => vec![f("RemoveBleedOnLifeFlask")],
        "removes burning when you use a flask" => vec![f("RemoveIgniteOnFlask")],
        "removes elemental ailments on rampage" => vec![f("RemoveElementalAilmentsOnRampage")],
        "removes {num}% of your maximum energy shield on use" => vec![b("FlaskEnergyShieldLossOnUsePercent", a)],
        "reveal weaknesses against rare and unique enemies" => vec![f("RevealWeaknessRareUnique")],
        "sacrifice {num}% of maximum life to gain half that much runic ward when you attack" => vec![b("LifeSacrificedForWardOnAttackPercent", a)],
        "shock reflection" => vec![f("ShockReflection")],
        "skills deal {num}% more damage for each warcry empowering them" => vec![per(more("Damage", a), "WarcryEmpowerments")],
        "socketed gems chain {num} additional times" => vec![c(b("ChainCountMax", a), "SocketedGem")],
        "socketed gems cost and reserve life instead of mana" => vec![c(f("BloodMagicReserved"), "SocketedGem"), c(f("CostLifeInsteadOfMana"), "SocketedGem")],
        "socketed gems fire projectiles in a circle" => vec![c(f("ProjectilesInCircle"), "SocketedGem")],
        "socketed projectile spells fire projectiles in a circle" => vec![c(f("ProjectilesInCircle").with_flags(ModFlags::SPELL | ModFlags::PROJECTILE), "SocketedGem")],
        "socketed gems fire an additional projectile" => vec![c(b("ProjectileCount", 1.0), "SocketedGem")],
        "socketed gems fire {num} additional projectiles" => vec![c(b("ProjectileCount", a), "SocketedGem")],
        "socketed gems have elemental equilibrium" => vec![c(f("ElementalEquilibrium"), "SocketedGem")],
        "socketed gems have secrets of suffering" => vec![c(f("SecretsOfSuffering"), "SocketedGem")],
        "socketed gems have no reservation" => vec![c(f("NoReservation"), "SocketedGem")],
        "socketed gems have {num}% chance to cause enemies to flee on hit" => vec![c(b("FleeOnHitChance", a), "SocketedGem")],
        "socketed skills summon your maximum number of totems in formation" => vec![c(f("TotemsInFormation"), "SocketedGem")],
        "spear projectile attacks consume a frenzy charge to fire {num} additional projectiles" => vec![b("FrenzyConsumeProjectileCount", a).with_flags(ModFlags::SPEAR)],
        "spell skills deal no damage" => vec![f("DealNoDamage").with_flags(ModFlags::SPELL)],
        "spreads tar when you take a critical hit" => vec![f("TarOnCritTaken")],
        "steal power, frenzy, and endurance charges on hit" => vec![b("StealChargesOnHitChance", 100.0)],
        "{num}% chance to steal power, frenzy, and endurance charges on hit" => vec![b("StealChargesOnHitChance", a)],
        "summon {num} additional skeletons with summon skeletons" => vec![b("AdditionalSkeletons", a)],
        "summoned golems regenerate {num}% of their maximum life per second" => vec![b("GolemLifeRegenPercent", a)],
        "summoned golems are aggressive" => vec![f("GolemsAggressive")],
        "summoned raging spirits refresh their duration when they kill an ignited enemy" => vec![f("RagingSpiritRefreshOnIgnitedKill")],
        "take physical damage per total unmet strength requirement when you attack" => vec![f("SelfDamageFromUnmetStrength")],
        "taunts nearby enemies on use" => vec![f("TauntOnFlaskUse")],
        "totems reflect {num}% of their maximum life as fire damage to nearby enemies when hit" => vec![b("TotemFireReflectLifePercent", a)],
        "totems cannot be stunned" => vec![f("TotemsCannotBeStunned")],
        "totems gain {num}% to all elemental resistances per summoned totem" => vec![per(b("TotemElementalResist", a), "SummonedTotem")],
        "trigger detonation on hit" => vec![list("TriggeredSkill", "detonation"), f("TriggerDetonationOnHit")],
        "trigger level {num} darktongue's kiss when you cast a curse spell" => vec![b("TriggeredSkillLevel", a), list("TriggeredSkill", "darktongue's kiss")],
        "trigger socketed minion spells on kill with this weapon" => vec![f("TriggerSocketedMinionSpellOnKill")],
        "trigger a socketed bow skill when you attack with a bow, with a {num} second cooldown" => vec![b("TriggerSocketedBowSkillCooldown", a)],
        "trigger a socketed bow skill when you cast a spell while" => vec![f("TriggerSocketedBowSkillOnCast")],
        "wielding a bow, with a {num} second cooldown" => vec![c(b("TriggerSocketedBowSkillCooldown", a), "UsingBow")],
        "triggers gas cloud on hit" => vec![list("TriggeredSkill", "gas cloud"), f("TriggerGasCloudOnHit")],
        "unaffected by ignite or shock if maximum life and maximum mana are within {num}" => vec![b("UnaffectedByIgniteShockLifeManaWithin", a)],
        "{num}% chance to trigger socketed spells when you spend at least {num} mana on an" => vec![b("TriggerSocketedSpellOnManaSpendChance", a), b("TriggerSocketedSpellManaThreshold", d)],
        "upfront cost to use or trigger a skill, with a {num} second cooldown" => vec![b("TriggerSocketedSpellCooldown", a)],
        "using a mana flask revives one of your persistent minions" => vec![f("ManaFlaskRevivesPersistentMinion")],
        "vaal skills have {num}% chance to regain consumed souls when used" => vec![b("VaalSoulRefundChance", a)],
        "virtuous" => vec![list("Keystone", "Virtuous")],
        "warcries knock back and interrupt enemies in a smaller area" => vec![f("WarcryKnockback")],
        "when you attack, take {num}% of life as physical damage for" => vec![b("SelfPhysicalOnAttackLifePercent", a)],
        "each warcry empowering the attack" => vec![f("Condition:PerWarcryEmpowering")],
        "with a murderous eye jewel socketed, melee hits have {num}% chance to fortify" => vec![c(b("FortifyOnMeleeHitChance", a), "MurderousEyeSocketed")],
        "with a searching eye jewel socketed, attacks have {num}% chance to grant onslaught on kill" => vec![c(b("OnslaughtOnKillChance", a).with_flags(ModFlags::ATTACK), "SearchingEyeSocketed")],
        "with at least {num} dexterity in radius, barrage fires an additional {num} projectiles simultaneously on the first and final attacks" => {
            vec![c(b("BarrageAdditionalProjectiles", d), "RadiusDexThreshold"), b("RadiusDexThreshold", a)]
        }
        "with at least {num} intelligence in radius, raised spectres have a {num}% chance to gain soul eater for {num} seconds on kill" => {
            vec![c(b("SpectreSoulEaterOnKillChance", d), "RadiusIntThreshold"), b("SpectreSoulEaterDuration", e)]
        }
        "with at least {num} intelligence in radius, summon skeletons can summon up to {num} skeleton mages" => vec![c(b("SkeletonMagesMax", d), "RadiusIntThreshold")],
        "with at least {num} strength in radius, combust is disabled" => vec![c(f("CombustDisabled"), "RadiusStrThreshold")],
        "with at least {num} strength in radius, ground slam" => vec![b("RadiusStrThreshold", a)],
        "has a {num}% increased angle" => vec![inc("GroundSlamAngle", a)],
        "with at least {num} strength in radius, ground slam has a {num}% chance" => vec![b("RadiusStrThreshold", a), b("GroundSlamProcChance", d)],
        "with {num} corrupted items equipped: gain soul eater for {num} seconds on vaal skill use" => vec![b("SoulEaterOnVaalUseDuration", d), b("CorruptedItemsThreshold", a)],
        "with {num} notables allocated in radius, when you kill a rare monster, you gain {num} of its modifiers for {num} seconds" => {
            vec![b("RareModifiersGained", d), b("RareModifierDuration", e), b("RadiusNotableThreshold", a)]
        }
        "writhing worms are destroyed when hit" => vec![f("WrithingWormsDestroyedWhenHit")],
        "{num} enemy writhing worms escape the flask when used" => vec![b("WrithingWormsOnFlaskUse", a)],
        "you and your totems regenerate {num}% of maximum life per second for each summoned totem" => vec![per(b("LifeRegenPercent", a), "SummonedTotem")],
        "you can only deal damage with this weapon or ignite" => vec![f("OnlyWeaponOrIgniteDamage")],
        "you cannot be killed by reflected elemental damage" => vec![f("ImmuneToReflectedElementalDeath")],
        "you cannot deal critical hits against non-shocked enemies" => vec![c(f("Condition:NeverCrit"), "EnemyNotShocked")],
        "you gain onslaught for {num} seconds on culling strike" => vec![b("OnslaughtOnCullDuration", a)],
        "you gain onslaught for {num} seconds on using a vaal skill" => vec![b("OnslaughtOnVaalSkillDuration", a)],
        "you have no mana regeneration" => vec![f("NoManaRegen")],
        "you lose all endurance charges on reaching maximum endurance charges" => vec![f("LoseEnduranceChargesOnMax")],
        "you lose all spirit charges when taking a savage hit" => vec![f("LoseSpiritChargesOnSavageHit")],
        "you take {num}% of elemental damage from blocked hits" => vec![b("BlockedElementalDamageTakenPercent", a)],
        "you take {num}% of your maximum life as chaos damage on use" => vec![b("FlaskSelfChaosLifePercent", a)],
        "your attacks do not cost mana" => vec![f("AttacksCostNoMana")],
        "your energy shield starts at zero" => vec![f("EnergyShieldStartsAtZero")],
        "your hits can only kill frozen enemies" => vec![f("HitsOnlyKillFrozen")],
        "your hits cannot stun enemies" => vec![f("CannotStun")],
        "your increases and reductions to quantity of items found also apply to damage" => vec![f("ItemQuantityAppliesToDamage")],
        "your spells have {num}% chance to shock against frozen enemies" => vec![c(b("EnemyShockChance", a).with_flags(ModFlags::SPELL), "EnemyFrozen")],
        "to grant an endurance charge when you stun an enemy" => vec![f("EnduranceChargeOnStunPowerScaled")],
        "{num}% surpassing chance per enemy power to gain" => vec![per(b("SurpassingChargeChance", a), "EnemyPower")],
        "{num} life gained on kill per frenzy charge" => vec![per(b("LifeOnKill", a), "FrenzyCharge")],
        "{num} maximum void charges" => vec![b("VoidChargesMax", a)],
        "{num} physical damage taken from hits by animals" => vec![c(b("PhysicalDamageTakenWhenHit", a), "HitByAnimal")],
        "{num} maximum rage if you've used a skill that requires glory in the past {num} seconds" => vec![c(b("MaximumRage", a), "UsedGlorySkillRecently")],
        "{num} second to summon skeleton cooldown" => vec![b("SummonSkeletonCooldown", a)],
        "{num} to level of all {num} skills" => vec![b("GemLevelBySkillTier", a), b("GemLevelSkillTier", d)],
        "{num} to strength, dexterity or intelligence" => vec![list("RandomAttributeChoice", "Str/Dex/Int"), b("RandomAttribute", a)],
        "{num} to maximum divine charges" => vec![b("DivineChargesMax", a)],
        "{num}% chance for traps to trigger an additional time" => vec![b("TrapAdditionalTriggerChance", a)],
        "{num}% chance to cause monster to flee on block" => vec![b("FleeOnBlockChance", a)],
        "{num}% chance to cause bleeding enemies to flee on hit" => vec![c(b("FleeOnHitChance", a), "EnemyBleeding")],
        "{num}% global chance to blind enemies on hit" => vec![b("BlindOnHitChance", a)],
        "{num}% additional physical damage reduction while affected by herald of purity" => vec![c(b("PhysicalDamageReduction", a), "AffectedByHeraldOfPurity")],
        "{num}% chance for energy shield recharge to start when you block" => vec![b("EnergyShieldRechargeOnBlockChance", a)],
        "{num}% chance for spell skills to fire {num} additional projectiles in a circle" => vec![b("SpellCircleProjectilesChance", a), b("SpellCircleProjectiles", d)],
        "{num}% chance that if you would gain rage on hit, you instead gain up to your maximum rage" => vec![b("MaxRageOnHitChance", a)],
        "{num}% chance to blind enemies on critical hit" => vec![b("BlindOnCritChance", a)],
        "{num}% chance to chill attackers for {num} seconds on block" => vec![b("ChillAttackerOnBlockChance", a), b("ChillAttackerOnBlockDuration", d)],
        "{num}% chance to curse you with punishment on kill" => vec![b("SelfPunishmentOnKillChance", a)],
        "{num}% chance to hinder enemies on hit with spells" => vec![b("HinderOnHitChance", a).with_flags(ModFlags::SPELL)],
        "{num}% chance to trigger socketed spells on killing a shocked enemy" => vec![b("TriggerSocketedSpellOnShockedKillChance", a)],
        "{num}% chance to be ignited" => vec![b("SelfIgniteChance", a)],
        "{num}% chance to be shocked" => vec![b("SelfShockChance", a)],
        "{num}% chance to cause enemies to flee on use" => vec![b("FleeOnFlaskUseChance", a)],
        "{num}% chance to create chilled ground when hit with an attack" => vec![b("ChilledGroundWhenHitChance", a)],
        "{num}% chance to create chilled ground when you freeze an enemy" => vec![b("ChilledGroundOnFreezeChance", a)],
        "{num}% chance to create consecrated ground when you block" => vec![b("ConsecratedGroundOnBlockChance", a)],
        "{num}% chance to create desecrated ground when you block" => vec![b("DesecratedGroundOnBlockChance", a)],
        "{num}% chance to create a smoke cloud when hit" => vec![b("SmokeCloudWhenHitChance", a)],
        "{num}% chance to gain an additional vaal soul on kill" => vec![b("AdditionalVaalSoulOnKillChance", a)],
        "{num}% chance to gain an additional vaal soul per enemy shattered" => vec![b("AdditionalVaalSoulOnShatterChance", a)],
        "{num}% chance to grant onslaught to nearby enemies on kill" => vec![b("EnemyOnslaughtOnKillChance", a)],
        "{num}% chance to grant volatility on critical hit" => vec![b("VolatilityOnCritChance", a)],
        "{num}% chance to inflict exposure on hit" => vec![b("ExposureOnHitChance", a)],
        "{num}% chance to knockback on counterattack" => vec![c(b("EnemyKnockbackChance", a), "Counterattack")],
        "{num}% chance to spread tar when hit" => vec![b("TarWhenHitChance", a)],
        "{num}% increased area of effect for unarmed attacks per {num} intelligence" => vec![per_stat(inc("AreaOfEffect", a).with_flags(ModFlags::UNARMED), "Int", d)],
        "{num}% increased armour and evasion rating if you've killed a taunted enemy recently" => {
            vec![c(inc("Armour", a), "KilledTauntedEnemyRecently"), c(inc("Evasion", a), "KilledTauntedEnemyRecently")]
        }
        "{num}% increased armour while chilled or frozen" => vec![c(inc("Armour", a), "ChilledOrFrozen")],
        "{num}% increased attack damage if your other ring is a shaper item" => vec![c(inc("Damage", a).with_flags(ModFlags::ATTACK), "OtherRingShaper")],
        "{num}% increased spell damage if your other ring is an elder item" => vec![c(inc("Damage", a).with_flags(ModFlags::SPELL), "OtherRingElder")],
        "{num}% increased attack speed per overcapped block chance" => vec![per(inc("Speed", a).with_flags(ModFlags::ATTACK), "OvercappedBlockChance")],
        "{num}% increased attack speed with maces or sceptres" => vec![inc("Speed", a).with_flags(ModFlags::ATTACK | ModFlags::MACE)],
        "{num}% increased attack and movement speed while you have a bestial minion" => {
            vec![c(inc("Speed", a).with_flags(ModFlags::ATTACK), "HaveBestialMinion"), c(inc("MovementSpeed", a), "HaveBestialMinion")]
        }
        "{num}% increased attack damage per power of target" => vec![per(inc("Damage", a).with_flags(ModFlags::ATTACK), "EnemyPower")],
        "{num}% increased attributes per allocated keystone" => vec![per(inc("Str", a), "AllocatedKeystone"), per(inc("Dex", a), "AllocatedKeystone"), per(inc("Int", a), "AllocatedKeystone")],
        "{num}% increased chaos damage while affected by herald of agony" => vec![c(inc("ChaosDamage", a), "AffectedByHeraldOfAgony")],
        "{num}% to chaos resistance while affected by herald of agony" => vec![c(b("ChaosResist", a), "AffectedByHeraldOfAgony")],
        "{num}% increased physical damage while affected by herald of purity" => vec![c(inc("PhysicalDamage", a), "AffectedByHeraldOfPurity")],
        "{num}% increased charges gained by other flasks during effect" => vec![c(inc("OtherFlaskChargesGained", a), "UsingFlask")],
        "{num}% increased cold damage while your off hand is empty" => vec![c(inc("ColdDamage", a), "OffHandEmpty")],
        "{num}% increased critical hit chance with maces or sceptres" => vec![inc("CritChance", a).with_flags(ModFlags::MACE)],
        "{num}% to critical damage bonus with maces or sceptres" => vec![b("CritMultiplier", a).with_flags(ModFlags::MACE)],
        "{num}% increased culling strike threshold if you've dealt a culling strike recently" => vec![c(inc("CullPercent", a), "CulledRecently")],
        "{num}% increased damage taken from ghosts" => vec![c(inc("DamageTaken", a), "HitByGhost")],
        "{num}% increased damage taken from melee attacks" => vec![inc("DamageTaken", a).with_flags(ModFlags::MELEE | ModFlags::ATTACK)],
        "{num}% increased damage taken from skeletons" => vec![c(inc("DamageTaken", a), "HitBySkeleton")],
        "{num}% increased damage with hits  for each level higher the enemy is than you" => vec![per(inc("Damage", a).with_flags(hit), "EnemyLevelAboveYou")],
        "{num}% increased duration of poisons you inflict when you've consumed a frenzy charge recently" => {
            vec![c(inc("EnemyPoisonDuration", a), "ConsumedFrenzyChargeRecently")]
        }
        "{num}% increased duration. {num}% to this value when used" => vec![inc("FlaskDuration", a), b("FlaskDurationDecayPerUse", d)],
        "{num}% increased fire damage per {num}% of target's armour that is broken" => vec![per(inc("FireDamage", a), "EnemyArmourBrokenPercent").tag(Tag::new(TagKind::Multiplier).with("div", d))],
        "{num}% increased global attack speed per green socket" => vec![per(inc("Speed", a).with_flags(ModFlags::ATTACK), "GreenSocket")],
        "{num}% increased global physical damage with weapons per red socket" => vec![per(inc("PhysicalDamage", a).with_flags(ModFlags::WEAPON), "RedSocket")],
        "{num}% to global critical damage bonus per green socket" => vec![per(b("CritMultiplier", a), "GreenSocket")],
        "{num}% of physical attack damage leeched as life per red socket" => vec![per(b("PhysicalDamageLifeLeech", a).with_flags(ModFlags::ATTACK), "RedSocket")],
        "{num}% of physical attack damage leeched as mana per blue socket" => vec![per(b("PhysicalDamageManaLeech", a).with_flags(ModFlags::ATTACK), "BlueSocket")],
        "{num}% increased magnitudes of non-curse auras from your skills" => vec![c(inc("AuraEffect", a), "NonCurseAura")],
        "{num}% increased melee physical damage with unarmed attacks per {num} dexterity allocated in radius" => {
            vec![per_stat(inc("PhysicalDamage", a).with_flags(ModFlags::MELEE | ModFlags::UNARMED), "RadiusDexAllocated", d)]
        }
        "{num}% increased movement skill mana cost" => vec![c(inc("ManaCost", a), "MovementSkill")],
        "{num}% increased raised zombie size" => vec![inc("ZombieSize", a)],
        "{num}% increased scorching ray beam length" => vec![inc("ScorchingRayBeamLength", a)],
        "{num}% increased strength, dexterity or intelligence" => vec![list("RandomAttributeChoice", "Str/Dex/Int"), inc("RandomAttribute", a)],
        "{num}% increased unarmed attack speed with melee skills" => vec![inc("Speed", a).with_flags(ModFlags::UNARMED | ModFlags::MELEE | ModFlags::ATTACK)],
        "{num}% more effect of curses from socketed hex skills" => vec![c(more("CurseEffect", a), "SocketedGem")],
        "{num}% of chaos damage taken bypasses energy shield" => vec![b("ChaosEnergyShieldBypass", a)],
        "{num}% of damage taken from deflected hits recouped as life" => vec![c(b("LifeRecoup", a), "DeflectedHit")],
        "{num}% of maximum energy shield taken as physical damage on minion death" => vec![b("SelfPhysicalOnMinionDeathEnergyShieldPercent", a)],
        "{num}% of volatility physical damage taken as cold damage" => vec![b("VolatilityPhysicalTakenAsCold", a)],
        "{num}% of damage taken from enemies with an open weakness recouped as life" => vec![c(b("LifeRecoup", a), "EnemyOpenWeakness")],
        "{num}% of damage taken from enemies with an open weakness recouped as life and energy shield" => {
            vec![c(b("LifeRecoup", a), "EnemyOpenWeakness"), c(b("EnergyShieldRecoup", a), "EnemyOpenWeakness")]
        }
        "{num}% increased duration of curses on you per {num} devotion" => vec![per_stat(inc("SelfCurseDuration", a), "Devotion", d)],
        "{num}% increased mana cost of raise spectre" => vec![inc("ManaCost", a).tag(Tag::new(TagKind::SkillName).with("skillName", "raise spectre"))],
        "blasphemy has no reservation" => vec![f("NoReservation").tag(Tag::new(TagKind::SkillName).with("skillName", "blasphemy"))],
        "bleeding you inflict on shocked enemies is aggravated" => vec![c(f("AggravateBleed"), "EnemyShocked")],
        "break armour equal to {num}% of physical spell damage dealt" => vec![b("ArmourBreakPercentOfPhysicalDamage", a).with_flags(ModFlags::SPELL)],
        "gain {num}% edict declaration when you disable a rare monster mod" => vec![b("EdictDeclarationOnRareModDisable", a)],
        "lightning damage from hits against bleeding enemies contributes to electrocute buildup" => vec![c(f("LightningCanElectrocute"), "EnemyBleeding")],
        "{num}% chance when hitting a rare monster to disable one of its modifiers" => vec![b("DisableRareModOnHitChance", a)],
        "also grant chance to block attack damage at {num}% of its value" => vec![b("RadiusResistPassivesGrantBlockPercent", a)],
        "{num}% increased movement speed per chest opened recently" => vec![per(inc("MovementSpeed", a), "ChestsOpenedRecently")],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lower-case + trim like `poe2_ext::try_parse` does.
    fn p(line: &str) -> Option<Vec<Mod>> {
        try_parse(&line.trim().to_ascii_lowercase())
    }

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
    }

    #[test]
    fn garbage_and_near_misses_are_rejected() {
        assert!(p("").is_none());
        assert!(p("this is not a modifier").is_none());
        assert!(p("used when 5 things").is_none());
        assert!(p("Grants Skill: Level 3 Foo 4").is_none());
        assert!(p("Projectiles deal 53% increased Damage with Hits for each time they have Forked").is_none());
    }

    #[test]
    fn rune_and_base_rules_carry_values_and_conditions() {
        let m = p("Damage of Enemies Hitting you is Unlucky if your Runic Ward has been damaged Recently").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].tags.clone()), ("EnemyHitDamageUnlucky", vec![Tag::condition("WardDamagedRecently")]));
        let m = p("Energy Shield Recharge starts after spending a total of 2000 Mana, no more than once every 2 seconds").unwrap();
        assert_eq!((m[0].number(), m[1].number()), (Some(2000.0), Some(2.0)));
        let m = p("Projectiles have 12% chance to Fork").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].flags), ("ForkChance", ModFlags::PROJECTILE));
        let m = p("Breaks 25 Armour on Critical Hit").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("ArmourBreakOnCrit", Some(25.0)));
        let m = p("Minions break Armour equal to 5% of Physical damage dealt").unwrap();
        assert_eq!(m[0].keyword_flags, KeywordFlags::MINION);
        let m = p("20% more Recovery if used while on Low Mana").unwrap();
        assert_eq!((m[0].kind.clone(), m[0].tags.clone()), (ModKind::More, vec![Tag::condition("LowMana")]));
        let m = p("Increases and Reductions to Cold and Fire Damage in Radius are Transformed to apply to Lightning Damage").unwrap();
        assert_eq!(m[0].value, ModValue::Str("Cold,Fire>Lightning".into()));
        // PoE2 1.0.1 Bat Idol, Sanguar/Bloodbound Essences, Komaki Sceptre & Verisium Weapon Implicits
        let m = p("Drop Blood Ground while moving, dealing 25% of your maximum Life per second as Physical Damage").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("BloodGroundWhileMovingLifePercent", Some(25.0)));
        let m = p("Regenerate 2% of maximum Life per second while Sprinting").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number(), m[0].tags.clone()), ("LifeRegenPercent", Some(2.0), vec![Tag::condition("Sprinting")]));
        let m = p("Minions Leech 8% of Physical Attack Damage as Life").unwrap();
        assert_eq!(m[0].name.as_str(), "MinionModifier");
        let m = p("Minions Leeching Life from their Hits also causes you to Leech 25% of that much Life").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("MinionLifeLeechSharedWithParentPercent", Some(25.0)));
        let m = p("Empowered Spells inflict Corrupted Blood on Hit equal to 25% of Damage Dealt").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("EmpoweredSpellCorruptedBloodPercent", Some(25.0)));
        let m = p("Critical Hits with this weapon inflicts Corrupted Blood on Hit equal to 24% of Damage Dealt").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("WeaponCritCorruptedBloodPercent", Some(24.0)));
        let m = p("Allies in your Presence Regenerate 3 Rage per second if you have gained Rage Recently").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number(), m[0].tags.clone()), ("AllyRageRegen", Some(3.0), vec![Tag::condition("GainedRageRecently")]));
        // Unified canonical name with `poe2_ext_tree.rs` (`MaxPuppetMasterStacks`)
        let pm_item = p("+3 maximum stacks of Puppet Master").unwrap();
        let pm_tree = crate::poe2_ext_tree::try_parse("+1 maximum stacks of puppet master").unwrap();
        assert_eq!((pm_item[0].name.as_str(), pm_item[0].kind.clone(), pm_item[0].number()), ("MaxPuppetMasterStacks", ModKind::Base, Some(3.0)));
        assert_eq!(pm_item[0].name, pm_tree[0].name);
        let m = p("Bolts Pierce 1 additional target").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("PierceCount", Some(1.0)));
        let m = p("Ambushing Hits with this Weapon inflict Corrupted Blood on Hit equal to 30% of Damage dealt").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("AmbushingCorruptedBloodPercent", Some(30.0)));
    }

    #[test]
    fn exclusive_families_and_table_parse_structured_mods() {
        let m = p("Socketed Gems are Supported by Level 10 Faster Attacks").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("SocketedSupportLevel", Some(10.0)));
        assert_eq!(m[1].value, ModValue::Str("faster attacks".into()));
        let m = p("Grants Level 15 Envy Skill").unwrap();
        assert_eq!(m[1].value, ModValue::Str("envy".into()));
        let m = p("Reflects 4 to 8 Physical Damage to Attackers on Block").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number(), m[1].number()), ("PhysicalReflectMinBlock", Some(4.0), Some(8.0)));
        let m = p("Gain 1 Frenzy Charge on use").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("FrenzyChargeOnFlaskUse", Some(1.0)));
        let m = p("25% chance to gain an Endurance Charge when you Block").unwrap();
        assert_eq!(m[0].name, "EnduranceChargeOnWhenYouBlockChance");
        let m = p("Recover 3% of maximum Life when you Ignite an Enemy").unwrap();
        assert_eq!(m[0].name, "LifeRecoverWhenYouIgniteAnEnemyPercent");
        let m = p("Hits are Resisted by 20% Fire Resistance instead of target's value").unwrap();
        assert_eq!((m[0].name.as_str(), m[0].number()), ("EnemyFixedFireResist", Some(20.0)));
        let m = p("Monsters have 10% less Life").unwrap();
        assert_eq!((m[0].kind.clone(), m[0].number()), (ModKind::More, Some(-10.0)));
        let m = p("DNT-UNUSED Blasphemy has no Reservation").unwrap();
        assert_eq!(m[0].name, "NoReservation");
        let m = p("Always Critical Hit Shocked Enemies").unwrap();
        assert_eq!(m[0].tags, vec![Tag::condition("EnemyShocked")]);
    }

    #[test]
    fn exclusive_near_misses_are_rejected() {
        assert!(p("Socketed Gems are Supported by Level 10").is_none());
        assert!(p("Gain 1 Banana Charge on use").is_none());
        assert!(p("Reflects 10 Fire Damage to Ranged Attackers").is_none());
        assert!(p("Hits are Resisted by 20% Banana Resistance instead of target's value").is_none());
        let m = p("DNT-UNUSED nonsense words");
        assert!(m.is_none());
    }

    #[test]
    fn poe2_1_0_item_rules_parse_cleanly() {
        assert_eq!(p("You cannot deal Damage Over Time").unwrap()[0].name, "DealNoDamageOverTime");
        let tc = p("+5% to Total Critical Hit Chance").unwrap();
        assert_eq!((tc[0].name.as_str(), tc[0].number()), ("TotalCritChance", Some(5.0)));
        assert_eq!(p("30% increased Trap Damage").unwrap()[0].keyword_flags, KeywordFlags::TRAP);
        assert_eq!(p("15% increased Trap Throwing Speed").unwrap()[0].name, "TrapThrowingSpeed");
        assert_eq!(p("+2 to maximum Traps").unwrap()[0].name, "ActiveTrapLimit");
        assert_eq!(p("25% increased Damage with Swords").unwrap()[0].flags, ModFlags::SWORD);
        assert_eq!(p("25% increased Damage with Daggers").unwrap()[0].flags, ModFlags::DAGGER);
        let bm_blk = p("+1% Chance to Block per Undead Minion").unwrap();
        assert_eq!((bm_blk[0].name.as_str(), bm_blk[0].number()), ("BlockChance", Some(1.0)));
        assert_eq!(bm_blk[0].tags, vec![Tag::new(TagKind::Multiplier).with("var", "UndeadMinion")]);
        let bm_arm = p("+50 to Armour per Undead Minion").unwrap();
        assert_eq!((bm_arm[0].name.as_str(), bm_arm[0].number()), ("Armour", Some(50.0)));
        assert_eq!(bm_arm[0].tags, vec![Tag::new(TagKind::Multiplier).with("var", "UndeadMinion")]);

        // Greentusk (PoE2 1.0)
        assert_eq!(p("Engage applies Parried on Hit while in Off-hand").unwrap()[0].name, "EngageAppliesParryOnHit");
        assert_eq!(p("Hits do not remove the Parried Debuff while in your Main Hand").unwrap()[0].name, "ParryNotConsumedOnHit");
        assert_eq!(p("All Hits count as Consuming the Parried Debuff while in your Main Hand").unwrap()[0].name, "HitsCountAsConsumingParry");
        assert_eq!(p("Parried lasts for an additional +1 second").unwrap()[0].number(), Some(1.0));
        assert_eq!(p("Parried lasts for an additional +2 seconds").unwrap()[0].number(), Some(2.0));

        // The Fallen Formation & Legacy of The Fallen Formation (PoE2 1.0)
        let ff_life = p("Allies in your Presence Regenerate Life equal to 3% of your maximum Life per second").unwrap();
        assert_eq!((ff_life[0].name.as_str(), ff_life[0].number()), ("AllyLifeRegenFromPlayerLifePercent", Some(3.0)));
        let ff_mana = p("Allies in your Presence Regenerate Mana equal to 2% of your maximum Mana per second").unwrap();
        assert_eq!((ff_mana[0].name.as_str(), ff_mana[0].number()), ("AllyManaRegenFromPlayerManaPercent", Some(2.0)));
        let ff_arm = p("Allies in your Presence gain 25% of the total Armour on your equipped Armour Items").unwrap();
        assert_eq!((ff_arm[0].name.as_str(), ff_arm[0].number()), ("AllyArmourFromPlayerArmourPercent", Some(25.0)));
        let ff_ev = p("Allies in your Presence gain 25% of the total Evasion on your equipped Armour Items").unwrap();
        assert_eq!((ff_ev[0].name.as_str(), ff_ev[0].number()), ("AllyEvasionFromPlayerEvasionPercent", Some(25.0)));

        // Vaal-mutated Rathpith Globe, Aegis Aurora, Sacred Flame (PoE2 1.0.1 Squire meta)
        let rg_dmg = p("Minions deal 7% increased Damage per 100 of your maximum Life").unwrap();
        assert_eq!(rg_dmg[0].name, "MinionModifier");
        let rg_crit = p("Minions have 2% increased Critical Hit Chance per 100 of your maximum Life").unwrap();
        assert_eq!(rg_crit[0].name, "MinionModifier");
        let aegis = p("Recover Energy Shield equal to 2% of Armour over 4 seconds when you Block").unwrap();
        assert_eq!((aegis[0].name.as_str(), aegis[0].number()), ("ArmourAsEnergyShieldOnBlockPercent", Some(2.0)));
        assert_eq!((aegis[1].name.as_str(), aegis[1].number()), ("ArmourAsEnergyShieldOnBlockDuration", Some(4.0)));
        assert_eq!(p("Enemies in your Presence Resist Elemental Damage based on their Lowest Resistance").unwrap()[0].name, "ElementalDamageUsesLowestResistance");
        assert_eq!(p("Enemies in your Presence have Lightning Resistance equal to yours").unwrap()[0].name, "EnemyLightningResistEqualToYours");
    }
}
