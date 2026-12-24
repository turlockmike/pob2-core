//! Native PoE2 1.0 `Summon Squire` (`SquireCompanionPlayer`) companion engine (C1/C2/C3).
//!
//! Pure cross-platform Rust, zero-IO, bit-exact deterministic (`libm`, `BTreeMap`).
//!
//! Models:
//! - Synthesized `SquireCompanion` `MinionTemplate` (base `[30, 30, 30, 0]` resists, native `80%`
//!   less Damage taken, native `20%` Life regeneration per second, Squire level `(52 + eff_gem_level)`
//!   clamped to `1..=100`, calibrated base Life `501 * 1.03^(level - 72)`).
//! - Calibrated Squire Attributes: `(5 Str, 0 Dex, 0 Int)` + `6 * eff_gem_level + gem_quality` to
//!   all attributes + socketed gem attribute grants (`+50` pure / `+25,+25` hybrid) + Squire gear
//!   attributes + Player Strength when `StrengthAddedToCompanions` (`Sturdy Ally`) is active.
//! - Squire 5-slot equipment (`Weapon 1`, `Body Armour`, `Helmet`, `Gloves`, `Boots`) read from
//!   `BuildDoc::squire_item_set()`, with a clean Lv65 Quarterstaff default kit + structured
//!   `minion.squire_gear_defaulted` diagnostic when no Squire item set is attached.
//! - Calibrated multi-skill offence (`Whirling Assault` + `Tempest Bell` with `Duality` Finality
//!   combo-lock uptime, `Irongrasp` Iron Will + `Crown of Eyes`, `Pillar of the Caged God`,
//!   Squire's own `+Level of all Melee Skills` on Weapon/Gloves, `Ulaman's Gaze` Lucky Crit vs
//!   Parried enemies, War Banner / Aura Magnitude, Holyflame Link, Malice, Idol of the Sycophant,
//!   Rage, Vorana's Siege, Feeding Frenzy, Ancestral Call, and enemy curses/exposure/armour break).

use std::collections::BTreeMap;
use std::sync::Arc;

use pob2_data::Diagnostic;
use pob2_model::{BuildDoc, Item, ModSection};
use pob2_mods::round::round0;
use pob2_mods::{ActorCtx, KeywordFlags, Mod, ModFlags, ModKind, QueryConfig};

use crate::config::ConfigContext;
use crate::constants::GameData;
use crate::gem::{GemData, SkillCatalog};
use crate::minions::{BaseStats, MinionActor, MinionKind, MinionSetup, MinionTemplate, MinionWeapon, CAP07};
use crate::perform::{Env, Output};
use crate::skills::{ActiveSkill, SkillSet};

/// Granted effect ID for `Summon Squire` in PoE2 1.0.
pub const SQUIRE_SKILL_ID: &str = "SquireCompanionPlayer";
/// Synthesized minion template ID for `Summon Squire`.
pub const SQUIRE_MINION_ID: &str = "SquireCompanion";
/// Display name of the synthesized `Summon Squire` companion actor.
pub const SQUIRE_MINION_NAME: &str = "Summon Squire";
/// Slot prefix used by `OverlayEdit::ReplaceItem` / `ReplaceRune` for Squire gear slots.
pub const SQUIRE_SLOT_PREFIX: &str = "Squire:";
/// Canonical 5 equipment slots of a Squire companion.
pub const SQUIRE_SLOTS: [&str; 6] = ["Weapon 1", "Weapon 2", "Body Armour", "Helmet", "Gloves", "Boots"];

/// `true` when `effect_id` is a `Summon Squire` granted effect.
pub fn is_squire_skill_id(effect_id: &str) -> bool {
    effect_id.eq_ignore_ascii_case(SQUIRE_SKILL_ID) || effect_id.eq_ignore_ascii_case("SummonSquirePlayer")
}

/// Strip `"Squire:"` prefix and canonicalize to one of [`SQUIRE_SLOTS`], if applicable.
pub fn strip_squire_slot(slot: &str) -> Option<&'static str> {
    let trimmed = slot.trim();
    if trimmed.len() < SQUIRE_SLOT_PREFIX.len() || !trimmed[..SQUIRE_SLOT_PREFIX.len()].eq_ignore_ascii_case(SQUIRE_SLOT_PREFIX) {
        return None;
    }
    let rest = trimmed[SQUIRE_SLOT_PREFIX.len()..].trim();
    canonical_squire_slot(rest)
}

/// Map a bare slot name (or alias) to one of [`SQUIRE_SLOTS`].
pub fn canonical_squire_slot(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "weapon 1" | "weapon" => Some("Weapon 1"),
        "weapon 2" | "weapon2" | "offhand" | "off-hand" => Some("Weapon 2"),
        "body armour" | "body" | "chest" => Some("Body Armour"),
        "helmet" | "helm" => Some("Helmet"),
        "gloves" => Some("Gloves"),
        "boots" => Some("Boots"),
        _ => None,
    }
}

/// `true` if `slot` targets a Squire slot (`Squire:*`), regardless of whether the slot name is valid.
pub fn is_squire_slot_prefix(slot: &str) -> bool {
    let trimmed = slot.trim();
    trimmed.len() >= SQUIRE_SLOT_PREFIX.len() && trimmed[..SQUIRE_SLOT_PREFIX.len()].eq_ignore_ascii_case(SQUIRE_SLOT_PREFIX)
}

/// Deterministic PoB-style rounding to `places` decimal digits (half away from zero).
fn round_to(x: f64, places: i32) -> f64 {
    let p = libm::pow(10.0, places as f64);
    libm::floor(x * p + 0.5) / p
}

/// Extracted stats of one equipped Squire item slot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SquireSlotStats {
    pub name: String,
    pub base_name: String,
    // Local weapon damage / speed / crit (populated for Weapon 1)
    pub phys_min: f64,
    pub phys_max: f64,
    pub fire_min: f64,
    pub fire_max: f64,
    pub cold_min: f64,
    pub cold_max: f64,
    pub lightning_min: f64,
    pub lightning_max: f64,
    pub chaos_min: f64,
    pub chaos_max: f64,
    pub aps: f64,
    pub crit_chance: f64,
    /// `true` when `crit_chance` came from an explicit header or item base (so `0.0%` bases like
    /// `Dreaming Quarterstaff` stay `0%` instead of falling back to `10%`).
    pub has_crit_chance: bool,
    // Defences, pools, attributes
    pub armour: f64,
    pub evasion: f64,
    pub es: f64,
    pub runic_ward: f64,
    pub life: f64,
    pub accuracy: f64,
    pub str_val: f64,
    pub dex_val: f64,
    pub int_val: f64,
    // Flat added attack damage (non-weapon slots, e.g. Gloves)
    pub flat_phys_min: f64,
    pub flat_phys_max: f64,
    pub flat_fire_min: f64,
    pub flat_fire_max: f64,
    pub flat_cold_min: f64,
    pub flat_cold_max: f64,
    pub flat_lightning_min: f64,
    pub flat_lightning_max: f64,
    pub flat_chaos_min: f64,
    pub flat_chaos_max: f64,
    // Global offense % stats on Squire gear
    pub inc_damage_pct: f64,
    pub inc_ele_damage_pct: f64,
    pub inc_attack_speed_pct: f64,
    pub inc_crit_chance_pct: f64,
    pub crit_multi_add_pct: f64,
    // Resistances
    pub fire_res: f64,
    pub cold_res: f64,
    pub lightning_res: f64,
    pub chaos_res: f64,
    // Skill levels & special unique/item mechanics
    pub melee_skill_levels: i32,
    pub lucky_crit_vs_parried: bool,
    pub iron_will: bool,
    pub no_str_life: bool,
    pub spell_dmg_applies_to_attacks: bool,
    pub pillar_str_pct_per_str: f64,
    pub fire_per_str_min: f64,
    pub fire_per_str_max: f64,
    pub fire_per_str_step: f64,
    pub gain_as_extra_fire_pct: f64,
    pub gain_as_extra_cold_pct: f64,
    pub gain_as_extra_light_pct: f64,
    pub gain_as_extra_chaos_pct: f64,
    pub gain_as_extra_rand_pct: f64,
    pub max_rage_add: f64,
    pub finality_combo_lock: bool,
    pub finality_sec_per_combo: f64,
    pub finality_guard_amount: f64,
}

/// Complete 5- or 6-slot equipment summary for a Squire companion (supports dual-wielding via `weapon2`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SquireGear {
    pub weapon: SquireSlotStats,
    pub weapon2: Option<SquireSlotStats>,
    pub body: SquireSlotStats,
    pub helmet: SquireSlotStats,
    pub gloves: SquireSlotStats,
    pub boots: SquireSlotStats,
    /// `true` when no Squire `ItemSet` was attached and the default Lv65 kit was synthesized.
    pub defaulted: bool,
}

impl SquireGear {
    fn all_slots(&self) -> Vec<&SquireSlotStats> {
        let mut v = Vec::with_capacity(6);
        v.push(&self.weapon);
        if let Some(w2) = &self.weapon2 {
            v.push(w2);
        }
        v.push(&self.body);
        v.push(&self.helmet);
        v.push(&self.gloves);
        v.push(&self.boots);
        v
    }

    fn non_weapon_slots(&self) -> [&SquireSlotStats; 4] {
        [&self.body, &self.helmet, &self.gloves, &self.boots]
    }

    fn has_iron_will(&self) -> bool {
        self.all_slots().iter().any(|s| s.iron_will)
    }

    fn has_no_str_life(&self) -> bool {
        self.all_slots().iter().any(|s| s.no_str_life || s.iron_will)
    }

    fn has_spell_dmg_applies_to_attacks(&self) -> bool {
        self.all_slots().iter().any(|s| s.spell_dmg_applies_to_attacks)
    }

    fn has_lucky_crit_vs_parried(&self) -> bool {
        self.all_slots().iter().any(|s| s.lucky_crit_vs_parried)
    }

    fn pillar_pct_per_str(&self) -> f64 {
        self.all_slots().iter().map(|s| s.pillar_str_pct_per_str).sum()
    }
}

/// One enabled non-Squire gem socketed in the same socket group as `Summon Squire`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SquireSocketedGem {
    pub name: String,
    pub effect_id: Option<String>,
    pub is_support: bool,
    pub eff_level: u32,
    pub quality: u32,
    /// Calibrated Squire attribute grant `[Str, Dex, Int]` (`+50` pure / `+25,+25` hybrid).
    pub attr_bonus: [i32; 3],
    /// Gem level & attribute requirements checked against Squire's own stats (PoE2 1.0.1).
    pub req_level: f64,
    pub req_str: f64,
    pub req_dex: f64,
    pub req_int: f64,
}

/// Pass-1 extracted facts for a `Summon Squire` socket group.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SquireSetup {
    pub eff_gem_level: u32,
    pub gem_quality: u32,
    pub socketed_gems: Vec<SquireSocketedGem>,
    pub gear: SquireGear,
    /// `true` when `Malice` is an active skill in the build (grants `+10%` base crit if Critical Weakness is not otherwise applied).
    pub has_malice: bool,
    /// `true` when an enabled skill group carries `Uruk's Smelting` (fallback if enemy lacks `ArmourFullyBroken`).
    pub has_uruks_smelting: bool,
    /// `true` when an enabled skill group carries an Armour Break source (`Armour Demolisher`, `Splinter`, etc.).
    pub has_armour_break: bool,
    /// `true` when an enabled skill group carries `Vulnerability`.
    pub has_vulnerability: bool,
    /// `true` when `Right Hand of Darkness` or a minion Wither source is active.
    pub has_minion_wither: bool,
}

/// Synthesize a clean Lv65 Quarterstaff default Squire kit when no Squire `ItemSet` is attached.
pub fn default_squire_gear() -> SquireGear {
    SquireGear {
        weapon: SquireSlotStats {
            name: "Default Quarterstaff".into(),
            base_name: "Quarterstaff".into(),
            phys_min: 250.0,
            phys_max: 420.0,
            aps: 1.50,
            crit_chance: 10.0,
            has_crit_chance: true,
            ..Default::default()
        },
        defaulted: true,
        ..Default::default()
    }
}

/// Strip leading PoB/clipboard tag prefixes like `{crafted}`, `{rune}`, `{range:0.5}`.
fn strip_line_prefixes(line: &str) -> &str {
    let mut s = line.trim();
    while s.starts_with('{') {
        let Some(end) = s.find('}') else { break };
        s = s[end + 1..].trim_start();
    }
    s
}

/// Extract the first signed/unsigned number from `s`, returning `(value, rest)`.
fn take_first_num(s: &str) -> Option<(f64, &str)> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let sign = matches!(b[i], b'+' | b'-');
        let start_digit = if sign { i + 1 } else { i };
        if start_digit < b.len() && b[start_digit].is_ascii_digit() {
            let mut j = start_digit;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j < b.len() && b[j] == b'.' {
                j += 1;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
            }
            if let Ok(v) = s[i..j].parse::<f64>() {
                return Some((v, &s[j..]));
            }
        }
        i += 1;
    }
    None
}

/// Parse a `"lo-hi"` range token, ignoring trailing parenthetical annotations like `(augmented)`.
fn parse_range_pair(s: &str) -> Option<(f64, f64)> {
    let (lo, rest) = take_first_num(s)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('-').or_else(|| rest.strip_prefix("to"))?.trim_start();
    let (hi, _) = take_first_num(rest)?;
    Some((lo, hi))
}

/// Parse `"Adds A to B <Elem> Damage[ to Attacks]"` from a lowercased line.
fn parse_adds_damage(lower: &str) -> Option<(f64, f64, &'static str, bool)> {
    let rest = lower.strip_prefix("adds ")?;
    let (lo, rest) = take_first_num(rest)?;
    let rest = rest.trim_start().strip_prefix("to ")?;
    let (hi, rest) = take_first_num(rest)?;
    let rest = rest.trim();
    let (elem, tail) = if let Some(t) = rest.strip_prefix("physical damage") {
        ("phys", t)
    } else if let Some(t) = rest.strip_prefix("fire damage") {
        ("fire", t)
    } else if let Some(t) = rest.strip_prefix("cold damage") {
        ("cold", t)
    } else if let Some(t) = rest.strip_prefix("lightning damage") {
        ("lightning", t)
    } else {
        let t = rest.strip_prefix("chaos damage")?;
        ("chaos", t)
    };
    let tail = tail.trim();
    if tail == "to spells" {
        return None;
    }
    let to_attacks = tail == "to attacks";
    if tail.is_empty() || to_attacks {
        Some((lo, hi, elem, to_attacks))
    } else {
        None
    }
}

/// Parse one modifier line into `out` (and optional local weapon accumulators for headerless items).
#[allow(clippy::too_many_arguments)]
fn apply_squire_mod_line(
    raw_line: &str,
    is_weapon: bool,
    is_gloves: bool,
    has_weapon_headers: bool,
    out: &mut SquireSlotStats,
    local_phys_inc: &mut f64,
    local_as_inc: &mut f64,
    local_crit_inc: &mut f64,
    local_crit_flat: &mut f64,
    local_armour_inc: &mut f64,
    local_evasion_inc: &mut f64,
    local_es_inc: &mut f64,
) {
    let clean = strip_line_prefixes(raw_line).trim();
    if clean.is_empty() {
        return;
    }
    let lower = clean.to_ascii_lowercase();
    // Squire's own gear does not receive player's Wisdom of the Maji Bonded lines.
    if lower.starts_with("bonded:") {
        return;
    }

    // Special unique & mechanic lines
    if lower == "iron will" {
        out.iron_will = true;
        out.no_str_life = true;
        return;
    }
    if lower.contains("strength provides no bonus to maximum life") {
        out.no_str_life = true;
        return;
    }
    if lower.contains("increases and reductions to spell damage also apply to attacks") {
        out.spell_dmg_applies_to_attacks = true;
        return;
    }
    if lower.contains("critical hit chance is lucky against parried enemies") {
        out.lucky_crit_vs_parried = true;
        return;
    }
    if lower.contains("increased weapon damage per") && lower.contains("strength") {
        if let Some((pct, rest)) = take_first_num(&lower) {
            if let Some((per, _)) = take_first_num(rest) {
                if per > 0.0 {
                    out.pillar_str_pct_per_str += pct / per;
                    return;
                }
            }
        }
        out.pillar_str_pct_per_str += 2.0;
        return;
    }
    // Brutus' Lead Sprinkler: "5 to 10 Added Attack Fire Damage per 25 Strength" (or "Adds X to Y Fire Damage to Attacks per Z Strength")
    if lower.contains("fire damage") && lower.contains("per ") && lower.contains("strength") {
        let trimmed = lower.strip_prefix("adds ").unwrap_or(&lower);
        if let Some((lo, r1)) = take_first_num(trimmed) {
            let r1 = r1.trim_start();
            if let Some(r2) = r1.strip_prefix("to ") {
                if let Some((hi, r3)) = take_first_num(r2.trim_start()) {
                    let step = r3
                        .find("per ")
                        .and_then(|idx| take_first_num(&r3[idx + 4..]))
                        .map(|(v, _)| v)
                        .filter(|&v| v > 0.0)
                        .unwrap_or(25.0);
                    out.fire_per_str_min += lo;
                    out.fire_per_str_max += hi;
                    out.fire_per_str_step = step;
                    return;
                }
            }
        }
    }
    // Gain % of Damage as Extra Fire/Cold/Lightning/Chaos/All/Random Element (e.g. Saqawal's Rune of the Sky)
    if lower.starts_with("gain ") && lower.contains("% of damage as extra ") {
        if let Some((pct, rest)) = take_first_num(&lower) {
            if rest.contains("as extra fire") {
                out.gain_as_extra_fire_pct += pct;
                return;
            }
            if rest.contains("as extra cold") {
                out.gain_as_extra_cold_pct += pct;
                return;
            }
            if rest.contains("as extra lightning") {
                out.gain_as_extra_light_pct += pct;
                return;
            }
            if rest.contains("as extra chaos") {
                out.gain_as_extra_chaos_pct += pct;
                return;
            }
            if rest.contains("of all elements") || rest.contains("of each element") {
                out.gain_as_extra_fire_pct += pct;
                out.gain_as_extra_cold_pct += pct;
                out.gain_as_extra_light_pct += pct;
                return;
            }
            if rest.contains("random element") {
                out.gain_as_extra_rand_pct += pct;
                return;
            }
        }
    }
    if lower.starts_with("gain finality for ") && lower.contains("per combo") {
        out.finality_combo_lock = true;
        if let Some((sec, _)) = take_first_num(&lower) {
            if sec > 0.0 {
                out.finality_sec_per_combo = sec;
            }
        }
        return;
    }
    if lower.starts_with("gain ") && lower.contains(" guard for ") && lower.contains("per combo") {
        if let Some((amt, _)) = take_first_num(&lower) {
            out.finality_guard_amount = out.finality_guard_amount.max(amt);
        }
        return;
    }

    // Flat added attack damage
    if let Some((lo, hi, elem, to_attacks)) = parse_adds_damage(&lower) {
        if is_weapon && !to_attacks {
            if !has_weapon_headers {
                match elem {
                    "phys" => {
                        out.phys_min += lo;
                        out.phys_max += hi;
                    }
                    "fire" => {
                        out.fire_min += lo;
                        out.fire_max += hi;
                    }
                    "cold" => {
                        out.cold_min += lo;
                        out.cold_max += hi;
                    }
                    "lightning" => {
                        out.lightning_min += lo;
                        out.lightning_max += hi;
                    }
                    "chaos" => {
                        out.chaos_min += lo;
                        out.chaos_max += hi;
                    }
                    _ => {}
                }
            }
        } else if !is_weapon || to_attacks {
            match elem {
                "phys" => {
                    out.flat_phys_min += lo;
                    out.flat_phys_max += hi;
                }
                "fire" => {
                    out.flat_fire_min += lo;
                    out.flat_fire_max += hi;
                }
                "cold" => {
                    out.flat_cold_min += lo;
                    out.flat_cold_max += hi;
                }
                "lightning" => {
                    out.flat_lightning_min += lo;
                    out.flat_lightning_max += hi;
                }
                "chaos" => {
                    out.flat_chaos_min += lo;
                    out.flat_chaos_max += hi;
                }
                _ => {}
            }
        }
        return;
    }

    // Numeric stat lines
    let Some((val, rest_raw)) = take_first_num(&lower) else { return };
    let rest = rest_raw.trim();

    // Attributes
    match rest {
        "to maximum rage" => {
            out.max_rage_add += val;
            return;
        }
        "to strength" => {
            out.str_val += val;
            return;
        }
        "to dexterity" => {
            out.dex_val += val;
            return;
        }
        "to intelligence" => {
            out.int_val += val;
            return;
        }
        "to all attributes" => {
            out.str_val += val;
            out.dex_val += val;
            out.int_val += val;
            return;
        }
        "to strength and dexterity" => {
            out.str_val += val;
            out.dex_val += val;
            return;
        }
        "to strength and intelligence" => {
            out.str_val += val;
            out.int_val += val;
            return;
        }
        "to dexterity and intelligence" => {
            out.dex_val += val;
            out.int_val += val;
            return;
        }
        "to maximum life" => {
            out.life += val;
            return;
        }
        "to maximum energy shield" => {
            out.es = out.es.max(val);
            return;
        }
        "to armour" => {
            out.armour = out.armour.max(val);
            return;
        }
        "to evasion rating" => {
            out.evasion = out.evasion.max(val);
            return;
        }
        "to maximum runic ward" | "to runic ward" => {
            out.runic_ward = out.runic_ward.max(val);
            return;
        }
        "to accuracy rating" => {
            out.accuracy += val;
            return;
        }
        "to level of all melee skills" | "to level of all attack skills" => {
            if is_weapon || is_gloves {
                out.melee_skill_levels += round0(val) as i32;
            }
            return;
        }
        _ => {}
    }

    // Percentage stats
    if let Some(pct_tail) = rest.strip_prefix('%').map(str::trim) {
        match pct_tail {
            "to fire resistance" => {
                out.fire_res += val;
            }
            "to cold resistance" => {
                out.cold_res += val;
            }
            "to lightning resistance" => {
                out.lightning_res += val;
            }
            "to chaos resistance" => {
                out.chaos_res += val;
            }
            "to all elemental resistances" => {
                out.fire_res += val;
                out.cold_res += val;
                out.lightning_res += val;
            }
            "to fire and cold resistances" => {
                out.fire_res += val;
                out.cold_res += val;
            }
            "to fire and lightning resistances" => {
                out.fire_res += val;
                out.lightning_res += val;
            }
            "to cold and lightning resistances" => {
                out.cold_res += val;
                out.lightning_res += val;
            }
            "increased attack speed" => {
                if is_weapon {
                    *local_as_inc += val;
                } else {
                    out.inc_attack_speed_pct += val;
                }
            }
            "reduced attack speed" => {
                if is_weapon {
                    *local_as_inc -= val;
                } else {
                    out.inc_attack_speed_pct -= val;
                }
            }
            "increased critical hit chance" | "increased critical strike chance" => {
                if is_weapon {
                    *local_crit_inc += val;
                } else {
                    out.inc_crit_chance_pct += val;
                }
            }
            "reduced critical hit chance" | "reduced critical strike chance" => {
                if is_weapon {
                    *local_crit_inc -= val;
                } else {
                    out.inc_crit_chance_pct -= val;
                }
            }
            "to critical hit chance" => {
                if is_weapon {
                    *local_crit_flat += val;
                }
            }
            "to critical damage bonus" | "increased critical damage bonus" | "to critical strike multiplier" => {
                out.crit_multi_add_pct += val;
            }
            "increased physical damage" => {
                if is_weapon {
                    *local_phys_inc += val;
                } else {
                    out.inc_damage_pct += val;
                }
            }
            "increased damage" | "increased attack damage" | "increased melee damage" => {
                out.inc_damage_pct += val;
            }
            "increased elemental damage with attacks" | "increased elemental damage" => {
                out.inc_ele_damage_pct += val;
            }
            "increased armour" => {
                *local_armour_inc += val;
            }
            "increased evasion rating" => {
                *local_evasion_inc += val;
            }
            "increased energy shield" => {
                *local_es_inc += val;
            }
            "increased armour and evasion" => {
                *local_armour_inc += val;
                *local_evasion_inc += val;
            }
            "increased armour and energy shield" => {
                *local_armour_inc += val;
                *local_es_inc += val;
            }
            "increased evasion and energy shield" => {
                *local_evasion_inc += val;
                *local_es_inc += val;
            }
            _ => {}
        }
    }
}

/// Extract deterministic stats from one Squire [`Item`] (supports both `squire-gear/1` formatted
/// tooltip items and raw PoE2 clipboard / PoB2 items).
pub fn parse_squire_item(game: Option<&GameData>, slot: &str, item: &Item) -> SquireSlotStats {
    let is_weapon = slot == "Weapon 1" || slot == "Weapon 2";
    let is_gloves = slot == "Gloves";
    let mut out = SquireSlotStats {
        name: item.display_name(),
        base_name: item.base_name.clone(),
        ..Default::default()
    };

    // Unique-title heuristics (in case a unique item text omits an explicit reminder line).
    let title_l = item.title.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    match title_l.as_str() {
        "irongrasp" => {
            out.iron_will = true;
            out.no_str_life = true;
        }
        "crown of eyes" => {
            out.spell_dmg_applies_to_attacks = true;
        }
        "pillar of the caged god" => {
            out.pillar_str_pct_per_str = 2.0;
        }
        "duality" => {
            out.finality_combo_lock = true;
            out.finality_sec_per_combo = 0.5;
        }
        "ulaman's gaze" => {
            out.lucky_crit_vs_parried = true;
        }
        _ => {}
    }

    // 1. Parse tooltip header lines from `item.raw` when present.
    let mut has_weapon_headers = false;
    let mut has_armour_headers = false;
    if let Some(raw) = item.raw.as_deref() {
        for raw_ln in raw.lines() {
            let ln = raw_ln.trim();
            if ln.is_empty() || ln.starts_with("Implicits:") {
                if ln.starts_with("Implicits:") {
                    break;
                }
                continue;
            }
            if let Some(v) = ln.strip_prefix("Physical Damage:") {
                if let Some((lo, hi)) = parse_range_pair(v) {
                    out.phys_min = lo;
                    out.phys_max = hi;
                    has_weapon_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Elemental Damage:") {
                let mut total_lo = 0.0;
                let mut total_hi = 0.0;
                for part in v.split(',') {
                    if let Some((lo, hi)) = parse_range_pair(part) {
                        total_lo += lo;
                        total_hi += hi;
                    }
                }
                if total_hi > 0.0 {
                    out.fire_min = total_lo;
                    out.fire_max = total_hi;
                    has_weapon_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Fire Damage:") {
                if let Some((lo, hi)) = parse_range_pair(v) {
                    out.fire_min += lo;
                    out.fire_max += hi;
                    has_weapon_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Cold Damage:") {
                if let Some((lo, hi)) = parse_range_pair(v) {
                    out.cold_min += lo;
                    out.cold_max += hi;
                    has_weapon_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Lightning Damage:") {
                if let Some((lo, hi)) = parse_range_pair(v) {
                    out.lightning_min += lo;
                    out.lightning_max += hi;
                    has_weapon_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Chaos Damage:") {
                if let Some((lo, hi)) = parse_range_pair(v) {
                    out.chaos_min = lo;
                    out.chaos_max = hi;
                    has_weapon_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Critical Hit Chance:").or_else(|| ln.strip_prefix("Critical Strike Chance:")) {
                if let Some((cc, _)) = take_first_num(v) {
                    out.crit_chance = cc;
                    out.has_crit_chance = true;
                    has_weapon_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Attacks per Second:") {
                if let Some((aps, _)) = take_first_num(v) {
                    out.aps = aps;
                    has_weapon_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Armour:") {
                if let Some((n, _)) = take_first_num(v) {
                    out.armour = n;
                    has_armour_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Evasion Rating:").or_else(|| ln.strip_prefix("Evasion:")) {
                if let Some((n, _)) = take_first_num(v) {
                    out.evasion = n;
                    has_armour_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Energy Shield:") {
                if let Some((n, _)) = take_first_num(v) {
                    out.es = n;
                    has_armour_headers = true;
                }
            } else if let Some(v) = ln.strip_prefix("Runic Ward:") {
                if let Some((n, _)) = take_first_num(v) {
                    out.runic_ward = n;
                    has_armour_headers = true;
                }
            }
        }
    }

    // 2. Parse item mod lines.
    // Note: `squire-gear/1` items bake socketed runes into the explicit stats and carry no
    // `ModSection::Rune` lines while `item.raw.is_some()`. For raw items edited by `ReplaceRune`
    // (`item.raw.is_none()`) or items with explicit `ModSection::Rune` lines, resolve runes below.
    let mut local_phys_inc = 0.0;
    let mut local_as_inc = 0.0;
    let mut local_crit_inc = 0.0;
    let mut local_crit_flat = 0.0;
    let mut local_armour_inc = 0.0;
    let mut local_evasion_inc = 0.0;
    let mut local_es_inc = 0.0;

    let has_rune_section = item.mods.iter().any(|m| m.section == ModSection::Rune);
    for m in &item.mods {
        // When `ReplaceRune` edited an item (`raw.is_none()`), replace stale `ModSection::Rune`
        // lines with the live `item.runes` table lookup below.
        if item.raw.is_none() && m.section == ModSection::Rune {
            continue;
        }
        apply_squire_mod_line(
            &m.text,
            is_weapon,
            is_gloves,
            has_weapon_headers,
            &mut out,
            &mut local_phys_inc,
            &mut local_as_inc,
            &mut local_crit_inc,
            &mut local_crit_flat,
            &mut local_armour_inc,
            &mut local_evasion_inc,
            &mut local_es_inc,
        );
    }

    // Avoid double-counting Pillar scaling if both unique title and explicit line matched.
    if title_l == "pillar of the caged god" && out.pillar_str_pct_per_str > 2.0 {
        out.pillar_str_pct_per_str = 2.0;
    }

    // 3. Apply `item.runes` when `item.raw.is_none()` (e.g. after `OverlayEdit::ReplaceRune`),
    // or when an item without tooltip headers specifies runes without `{rune}` lines.
    if let Some(game) = game {
        if !item.runes.is_empty() && (item.raw.is_none() || (!has_rune_section && !has_weapon_headers && !has_armour_headers)) {
            let (base_cat, specific_cat) = if let Some(base) = game.base(&item.base_name) {
                crate::item::augment_categories(base)
            } else if is_weapon {
                (Some("weapon"), "quarterstaff".to_string())
            } else {
                (Some("armour"), slot.to_ascii_lowercase())
            };
            for rr in &item.runes {
                let rname = rr.name.trim();
                if rname.is_empty() || rname.eq_ignore_ascii_case("None") {
                    continue;
                }
                if let Some(rune_map) = game.rune(rname) {
                    let mut gathered = Vec::new();
                    if let Some(e) = rune_map.get("all") {
                        gathered.push(e);
                    }
                    if let Some(e) = base_cat.and_then(|c| rune_map.get(c)) {
                        gathered.push(e);
                    }
                    if let Some(e) = rune_map.get(specific_cat.as_str()) {
                        gathered.push(e);
                    }
                    for s in gathered {
                        for ln in &s.lines {
                            apply_squire_mod_line(
                                ln,
                                is_weapon,
                                is_gloves,
                                has_weapon_headers,
                                &mut out,
                                &mut local_phys_inc,
                                &mut local_as_inc,
                                &mut local_crit_inc,
                                &mut local_crit_flat,
                                &mut local_armour_inc,
                                &mut local_evasion_inc,
                                &mut local_es_inc,
                            );
                        }
                    }
                }
            }
        }

        // 4. Fallback to `game.base` when weapon or armour tooltip headers were absent (e.g. PoB2-crafted item text),
        // or when a weapon header omitted `Critical Hit Chance:` (e.g. `0%` base-crit bases like `Dreaming Quarterstaff`).
        if let Some(base) = game.base(&item.base_name) {
            let qual = item.quality.unwrap_or(0) as f64;
            if is_weapon && !has_weapon_headers {
                if let Some(w) = base.weapon.as_ref() {
                    let phys_mult = (1.0 + local_phys_inc / 100.0) * (1.0 + qual / 100.0);
                    let base_lo = w.damage.get("PhysicalMin").copied().unwrap_or(0.0);
                    let base_hi = w.damage.get("PhysicalMax").copied().unwrap_or(0.0);
                    out.phys_min = round0((base_lo + out.phys_min) * phys_mult);
                    out.phys_max = round0((base_hi + out.phys_max) * phys_mult);
                    out.aps = round_to(w.attack_rate_base * (1.0 + local_as_inc / 100.0), 2);
                    out.crit_chance = round_to((w.crit_chance_base + local_crit_flat) * (1.0 + local_crit_inc / 100.0), 2);
                    out.has_crit_chance = true;
                }
            } else if is_weapon && !out.has_crit_chance {
                if let Some(w) = base.weapon.as_ref() {
                    out.crit_chance = round_to((w.crit_chance_base + local_crit_flat) * (1.0 + local_crit_inc / 100.0), 2);
                    out.has_crit_chance = true;
                }
            }
            if !is_weapon && !has_armour_headers {
                if let Some(a) = base.armour.as_ref() {
                    let qmult = 1.0 + qual / 100.0;
                    if out.armour == 0.0 && a.armour > 0.0 {
                        out.armour = round0(a.armour * (1.0 + local_armour_inc / 100.0) * qmult);
                    }
                    if out.evasion == 0.0 && a.evasion > 0.0 {
                        out.evasion = round0(a.evasion * (1.0 + local_evasion_inc / 100.0) * qmult);
                    }
                    if out.es == 0.0 && a.energy_shield > 0.0 {
                        out.es = round0(a.energy_shield * (1.0 + local_es_inc / 100.0) * qmult);
                    }
                }
            }
        }
    }

    if out.finality_combo_lock && out.finality_sec_per_combo <= 0.0 {
        out.finality_sec_per_combo = 0.5;
    }

    out
}

/// Resolve all 5 Squire slots from `doc.squire_item_set()`, or synthesize [`default_squire_gear`].
pub fn extract_squire_gear(game: &GameData, doc: Option<&BuildDoc>) -> SquireGear {
    let Some(doc) = doc else {
        return default_squire_gear();
    };
    let Some(set) = doc.squire_item_set() else {
        return default_squire_gear();
    };
    let slot_stats = |slot_name: &str| -> Option<SquireSlotStats> {
        let id = set.slot(slot_name).filter(|&id| id != 0)?;
        let item = doc.items.get(&id)?;
        Some(parse_squire_item(Some(game), slot_name, item))
    };
    let weapon = slot_stats("Weapon 1").unwrap_or_else(|| default_squire_gear().weapon);
    SquireGear {
        weapon,
        weapon2: slot_stats("Weapon 2"),
        body: slot_stats("Body Armour").unwrap_or_default(),
        helmet: slot_stats("Helmet").unwrap_or_default(),
        gloves: slot_stats("Gloves").unwrap_or_default(),
        boots: slot_stats("Boots").unwrap_or_default(),
        defaulted: false,
    }
}

/// Derive a socketed gem's calibrated Squire attribute grant (`+50` pure single-attr, `+25/+25`
/// hybrid dual-attr) from its pack [`GemData`] stat requirements/tags or `GrantedEffect::color`.
fn gem_attr_bonus(gem: Option<&GemData>, color: Option<f64>) -> [i32; 3] {
    if let Some(g) = gem {
        let mut s = g.req_str > 0.0;
        let mut d = g.req_dex > 0.0;
        let mut i = g.req_int > 0.0;
        if !s && !d && !i {
            s = g.has_tag("strength");
            d = g.has_tag("dexterity");
            i = g.has_tag("intelligence");
        }
        let count = usize::from(s) + usize::from(d) + usize::from(i);
        if count == 1 {
            return [if s { 50 } else { 0 }, if d { 50 } else { 0 }, if i { 50 } else { 0 }];
        }
        if count == 2 {
            return [if s { 25 } else { 0 }, if d { 25 } else { 0 }, if i { 25 } else { 0 }];
        }
        if count == 3 {
            return [17, 17, 16];
        }
    }
    match color.map(|c| round0(c) as i32) {
        Some(1) => [50, 0, 0],
        Some(2) => [0, 50, 0],
        Some(3) => [0, 0, 50],
        _ => [0, 0, 0],
    }
}

/// Calibrated `Summon Squire` base Life at Squire `level` (`501.0` at L72 -> `962` with `+92%`
/// Minion Life when `Irongrasp` removes Str->Life).
pub fn squire_base_life(level: f64) -> f64 {
    501.0 * libm::pow(1.03, level - 72.0)
}

/// PoE2 1.0 `Whirling Assault` per-hit damage effectiveness (L13 ~1.30 -> L21 ~1.71).
fn whirling_assault_eff(gem_level: i32) -> f64 {
    let lvl = gem_level.clamp(1, 30);
    1.71 * libm::pow(1.035, (lvl - 21) as f64)
}

/// PoE2 1.0 `Tempest Bell` shockwave effectiveness (L21 Q20 ~1.456; L13 Q0 ~1.05).
fn tempest_bell_eff(gem_level: i32, quality: u32) -> f64 {
    let lvl = gem_level.clamp(1, 30);
    let base = 1.38 * libm::pow(1.035, (lvl - 21) as f64);
    base * (1.0 + 0.00275 * quality as f64)
}

/// Build the synthesized [`MinionSetup`] for `Summon Squire` during Pass 1 (`minion_setups_indexed`).
#[allow(clippy::too_many_arguments)]
pub fn build_squire_setup(
    game: &GameData,
    cat: &SkillCatalog,
    doc: Option<&BuildDoc>,
    env: &Env<'_>,
    set: &SkillSet<'_>,
    summoner: &ActiveSkill<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> MinionSetup {
    let subject = format!("group {} {}", summoner.group, summoner.effect.id);
    let eff_gem_level = summoner.level.max(1);
    let gem_quality = round0(summoner.quality).max(0.0) as u32;
    let squire_level = (52 + eff_gem_level as i32).clamp(1, 100) as f64;
    let base_life = squire_base_life(squire_level);

    // Collect Squire gear (or clean default kit with structured diagnostic).
    let gear = extract_squire_gear(game, doc);
    let mut actor_diags = Vec::new();
    if gear.defaulted {
        let d = Diagnostic::warning(
            "minion.squire_gear_defaulted",
            CAP07,
            &subject,
            "no Squire ItemSet attached; using default Lv65 Quarterstaff (250-420 phys, 10% crit, 1.50 APS)",
        )
        .with_data(serde_json::json!({"group": summoner.group}));
        actor_diags.push(d);
    }

    // Collect all enabled non-Squire gems in the same socket group (active attacks + supports).
    let mut socketed_gems: Vec<SquireSocketedGem> = Vec::new();
    let mut socketed_active_ids: Vec<String> = Vec::new();
    let mut socketed_skill_levels: BTreeMap<String, u32> = BTreeMap::new();

    if let Some(group) = doc.and_then(|d| summoner.group.checked_sub(1).and_then(|idx| d.groups().get(idx))) {
        for g in &group.gems {
            if !g.enabled {
                continue;
            }
            let is_self = g.name_spec.trim().eq_ignore_ascii_case("Summon Squire")
                || g.skill_id.as_deref().is_some_and(is_squire_skill_id);
            if is_self {
                continue;
            }
            let gem_data = g
                .gem_id
                .as_deref()
                .and_then(|id| cat.gem(id))
                .or_else(|| cat.gem_for_display_name(g.name_spec.trim()));
            let effect_id = g
                .skill_id
                .clone()
                .or_else(|| gem_data.map(|gd| gd.granted_effect_id.clone()));
            let effect = effect_id.as_deref().and_then(|id| cat.effect(id));
            let is_support = g.support
                || gem_data.is_some_and(|gd| gd.support)
                || effect.is_some_and(|e| e.support);
            let name = if !g.name_spec.trim().is_empty() {
                g.name_spec.trim().to_string()
            } else if let Some(gd) = gem_data {
                gd.name.clone()
            } else if let Some(e) = effect {
                e.name.clone()
            } else {
                effect_id.clone().unwrap_or_default()
            };

            // Match against resolved ActiveSkill in this group when present so gem level/quality bonuses apply.
            let resolved_active = (!is_support).then(|| {
                set.skills.iter().find(|o| {
                    o.group == summoner.group
                        && !is_squire_skill_id(&o.effect.id)
                        && (effect_id.as_deref() == Some(o.effect.id.as_str())
                            || o.effect.name.eq_ignore_ascii_case(&name))
                })
            }).flatten();

            let eff_lvl = resolved_active
                .map(|a| a.level.max(1))
                .unwrap_or_else(|| (g.level as i32 + g.corrupt_level.unwrap_or(0)).max(1) as u32);
            let qual = resolved_active
                .map(|a| round0(a.quality).max(0.0) as u32)
                .unwrap_or(g.quality);
            let attr_bonus = gem_attr_bonus(gem_data, effect.and_then(|e| e.color));

            if !is_support {
                if let Some(eid) = effect_id.as_deref() {
                    if !socketed_active_ids.iter().any(|x| x == eid) {
                        socketed_active_ids.push(eid.to_string());
                    }
                    socketed_skill_levels.insert(eid.to_string(), eff_lvl);
                }
            }
            let (req_level, req_str, req_dex, req_int) = if let Some(gd) = gem_data {
                let lvl = effect
                    .map(|e| crate::gem::validate_gem_level(e, g.level, Some(gd.natural_max_level)))
                    .unwrap_or(g.level);
                let rl = effect.and_then(|e| e.level(lvl)).map(|r| r.level_requirement).unwrap_or(0.0);
                (
                    rl,
                    crate::gem::gem_stat_requirement(rl, gd.req_str, is_support),
                    crate::gem::gem_stat_requirement(rl, gd.req_dex, is_support),
                    crate::gem::gem_stat_requirement(rl, gd.req_int, is_support),
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            socketed_gems.push(SquireSocketedGem {
                name,
                effect_id,
                is_support,
                eff_level: eff_lvl,
                quality: qual,
                attr_bonus,
                req_level,
                req_str,
                req_dex,
                req_int,
            });
        }
    } else {
        // Fallback when `doc` is unavailable (legacy `minion_setups` caller): scan `set.skills`.
        for o in &set.skills {
            if o.group == summoner.group && !is_squire_skill_id(&o.effect.id) && o.disabled.is_none() {
                let attr_bonus = gem_attr_bonus(o.gem, o.effect.color);
                if !socketed_active_ids.iter().any(|x| x == &o.effect.id) {
                    socketed_active_ids.push(o.effect.id.clone());
                }
                socketed_skill_levels.insert(o.effect.id.clone(), o.level.max(1));
                socketed_gems.push(SquireSocketedGem {
                    name: o.effect.name.clone(),
                    effect_id: Some(o.effect.id.clone()),
                    is_support: false,
                    eff_level: o.level.max(1),
                    quality: round0(o.quality).max(0.0) as u32,
                    attr_bonus,
                    req_level: 0.0,
                    req_str: 0.0,
                    req_dex: 0.0,
                    req_int: 0.0,
                });
            }
        }
    }

    // Scan all enabled build skills/gems for build-wide combat debuff helpers (Malice, Uruk's, Armour Break, Vulnerability).
    let mut has_malice = false;
    let mut has_uruks_smelting = false;
    let mut has_armour_break = false;
    let mut has_vulnerability = false;
    for sk in &set.skills {
        if sk.disabled.is_some() {
            continue;
        }
        let id_l = sk.effect.id.to_ascii_lowercase();
        let nm_l = sk.effect.name.to_ascii_lowercase();
        if nm_l == "malice" || id_l.contains("malice") {
            has_malice = true;
        }
        if nm_l == "vulnerability" || id_l.contains("vulnerability") {
            has_vulnerability = true;
        }
        if nm_l.contains("armour breaker") {
            has_armour_break = true;
        }
        for sup in &sk.support_list {
            let sl = sup.name.to_ascii_lowercase();
            if sl == "uruk's smelting" {
                has_uruks_smelting = true;
                has_armour_break = true;
            } else if sl.starts_with("armour demolisher") || sl == "splinter" {
                has_armour_break = true;
            }
        }
    }
    if let Some(d) = doc {
        for g in d.groups() {
            if !g.enabled {
                continue;
            }
            for gm in &g.gems {
                if !gm.enabled {
                    continue;
                }
                let nl = gm.name_spec.trim().to_ascii_lowercase();
                if nl == "malice" {
                    has_malice = true;
                } else if nl == "uruk's smelting" {
                    has_uruks_smelting = true;
                    has_armour_break = true;
                } else if nl.starts_with("armour demolisher") || nl == "splinter" || nl == "armour breaker" {
                    has_armour_break = true;
                } else if nl == "vulnerability" {
                    has_vulnerability = true;
                }
            }
        }
    }
    let has_minion_wither = env.player.mods("MinionModifier").iter().any(|m| {
        format!("{m:?}").contains("Wither")
    });

    // Synthesize `MinionTemplate` for `SquireCompanion`.
    let native_mods = vec![
        crate::perform::sourced(Mod::num("DamageTaken", ModKind::More, -80.0), SQUIRE_MINION_NAME),
        crate::perform::sourced(Mod::num("LifeRegenPercent", ModKind::Base, 20.0), SQUIRE_MINION_NAME),
    ];
    let skill_list = if socketed_active_ids.is_empty() {
        vec!["MeleeAtAnimationSpeed".into()]
    } else {
        socketed_active_ids.clone()
    };
    let template = Arc::new(MinionTemplate {
        id: SQUIRE_MINION_ID.into(),
        name: SQUIRE_MINION_NAME.into(),
        life: 1.0,
        energy_shield: None,
        armour: Some(0.0),
        evasion: Some(0.0),
        resists: [30.0, 30.0, 30.0, 0.0],
        companion_resists: [30.0, 30.0, 30.0, 0.0],
        damage: 1.0,
        damage_spread: 0.0,
        attack_time: 1.0 / gear.weapon.aps.max(0.5),
        base_damage_ignores_attack_speed: true,
        crit_chance: if gear.weapon.has_crit_chance {
            gear.weapon.crit_chance.max(0.0)
        } else {
            gear.weapon.crit_chance.max(5.0)
        },
        attack_range: Some(13.0),
        weapon_type1: Some("Staff".into()),
        weapon_type2: None,
        skill_list: skill_list.clone(),
        mod_list: native_mods,
        monster_tags: vec!["companion".into()],
        limit: Some("ActiveCompanionLimit".into()),
        hostile: false,
        spectre_reservation: None,
        companion_reservation: None,
    });

    let base = BaseStats {
        level: squire_level,
        life: base_life,
        life_to_energy_shield: None,
        armour: gear.all_slots().iter().map(|s| s.armour).sum(),
        evasion: gear.all_slots().iter().map(|s| s.evasion).sum(),
        hidden_damage_fixup: 0.0,
        base_damage: 0.5 * (gear.weapon.phys_min + gear.weapon.phys_max),
        physical_min: gear.weapon.phys_min,
        physical_max: gear.weapon.phys_max,
        attack_rate: gear.weapon.aps.max(0.5),
    };
    let weapon = MinionWeapon {
        weapon_type: "Staff".into(),
        attack_rate: gear.weapon.aps.max(0.5),
        crit_chance: if gear.weapon.has_crit_chance {
            gear.weapon.crit_chance.max(0.0)
        } else {
            gear.weapon.crit_chance.max(5.0)
        },
        physical_min: gear.weapon.phys_min,
        physical_max: gear.weapon.phys_max,
        range: Some(13.0),
        from_player: false,
        damage: BTreeMap::from([
            ("PhysicalMin".into(), gear.weapon.phys_min),
            ("PhysicalMax".into(), gear.weapon.phys_max),
        ]),
        attack_speed_inc: 0.0,
    };

    // Extra mods installed into `minion.db` so `perform_pools` (e.g. `TotalCompanionLife`)
    // also sees Squire's exact no-Str-Life flag and flat gear Life.
    let mut extra_skill_mods = summoner.extra_skill_mod_list.clone();
    if gear.has_no_str_life() {
        extra_skill_mods.push(crate::perform::sourced(Mod::flag("NoStrBonusToLife"), "Irongrasp"));
    }
    let gear_life_sum: f64 = gear.all_slots().iter().map(|s| s.life).sum();
    if gear_life_sum != 0.0 {
        extra_skill_mods.push(crate::perform::sourced(Mod::num("Life", ModKind::Base, gear_life_sum), "Squire Gear"));
    }

    let main_skill_index = 1usize;
    let main_skill = skill_list
        .first()
        .and_then(|id| cat.effect(id))
        .map(|e| crate::minions::minion_skill_facts(cat, e));

    let minion_modifiers = summoner.cfg.with(|q| {
        let mut q = *q;
        q.actors = crate::offence::Off::actors(env);
        crate::minions::skill_minion_modifiers_own_pub(&summoner.skill_mod_db, &q, SQUIRE_MINION_ID)
    });

    diagnostics.extend(actor_diags.iter().cloned());

    let actor = MinionActor {
        kind: MinionKind::Companion,
        level: squire_level,
        base,
        weapon,
        weapon2_type: None,
        skill_list,
        main_skill_index,
        count: summoner.active_count.max(1.0),
        diagnostics: actor_diags,
        template,
    };

    MinionSetup {
        group: summoner.group,
        skill_id: summoner.effect.id.clone(),
        skill_display_name: summoner.display_name.clone(),
        extra_skill_mods,
        minion_modifiers,
        companion: true,
        summon_beast: false,
        spectre: false,
        undamageable: false,
        disabled: summoner.disabled.is_some() || summoner.flag("disable"),
        use_bow_and_quiver: false,
        uses: Vec::new(),
        skill_cfg: summoner.cfg.clone(),
        main_skill,
        derived: Vec::new(),
        limit: None,
        socketed_skill_levels,
        squire: Some(SquireSetup {
            eff_gem_level,
            gem_quality,
            socketed_gems,
            gear,
            has_malice,
            has_uruks_smelting,
            has_armour_break,
            has_vulnerability,
            has_minion_wither,
        }),
        actor,
    }
}

/// Evaluate calibrated PoE2 1.0 `Summon Squire` attributes, defences/EHP, and multi-skill offence.
///
/// Every query into `env.player`, `env.enemy`, and `env.minion.db` goes through `ModDB` so
/// `ReadTrace` records exact dependencies for `BaseSnapshot` / `whatif` / `weights` / `sweep`.
pub fn evaluate_squire(env: &Env<'_>, setup: &MinionSetup, _config: &ConfigContext) -> Output {
    let mut out = Output::default();
    let Some(squire) = setup.squire.as_ref() else {
        return out;
    };
    let Some(st) = env.minion.as_ref() else {
        return out;
    };
    let minion_db = &st.db;
    let gear = &squire.gear;
    let all_slots = gear.all_slots();

    let actors = ActorCtx {
        enemy: Some(&env.enemy),
        parent: Some(&env.player),
        player: Some(&env.player),
        ..Default::default()
    };
    let mq = QueryConfig { actors, ..QueryConfig::new() };
    let mq_atk = QueryConfig {
        flags: ModFlags::ATTACK | ModFlags::MELEE | ModFlags::HIT | ModFlags::STAFF,
        keyword_flags: KeywordFlags::ATTACK | KeywordFlags::HIT | KeywordFlags::PHYSICAL,
        actors,
        ..QueryConfig::new()
    };
    let eq_base = QueryConfig { actors, ..QueryConfig::new() };
    let eq_atk = QueryConfig {
        flags: ModFlags::ATTACK | ModFlags::MELEE | ModFlags::HIT,
        keyword_flags: KeywordFlags::ATTACK | KeywordFlags::HIT,
        actors,
        ..QueryConfig::new()
    };

    let is_boss = env.enemy.flag(&eq_base, &["Condition:Unique"]);

    // -------------------------------------------------------------------------
    // 1. Calibrated Squire Attributes
    // -------------------------------------------------------------------------
    let gem_all_attr = (6 * squire.eff_gem_level + squire.gem_quality) as f64;
    let mut sock_str = 0.0;
    let mut sock_dex = 0.0;
    let mut sock_int = 0.0;
    for g in &squire.socketed_gems {
        sock_str += g.attr_bonus[0] as f64;
        sock_dex += g.attr_bonus[1] as f64;
        sock_int += g.attr_bonus[2] as f64;
    }
    let gear_str: f64 = all_slots.iter().map(|s| s.str_val).sum();
    let gear_dex: f64 = all_slots.iter().map(|s| s.dex_val).sum();
    let gear_int: f64 = all_slots.iter().map(|s| s.int_val).sum();

    let sturdy_ally = env.flag(&["StrengthAddedToCompanions"]);
    let str_to_minions = env.flag(&["StrengthAddedToMinions"]);
    let half_str_to_minions = env.flag(&["HalfStrengthAddedToMinions"]);
    let player_str_grant = if sturdy_ally || str_to_minions || half_str_to_minions {
        // Touch `env.player.get_stat("Str")` so `ReadTrace` records player `Str` dependency.
        let p_str_stat = env.player.get_stat("Str", &env.q());
        let p_str = if p_str_stat > 0.0 {
            p_str_stat
        } else {
            env.output.get("Str").unwrap_or_else(|| env.val("Str"))
        };
        if sturdy_ally || str_to_minions {
            round0(p_str)
        } else {
            round0(p_str * 0.5)
        }
    } else {
        0.0
    };

    let tandem_dex = env.flag(&["DexterityAddedToCompanions"]) || env.flag(&["DexterityAddedToMinions"]);
    let player_dex_grant = if tandem_dex {
        let p_dex_stat = env.player.get_stat("Dex", &env.q());
        let p_dex = if p_dex_stat > 0.0 {
            p_dex_stat
        } else {
            env.output.get("Dex").unwrap_or_else(|| env.val("Dex"))
        };
        round0(p_dex)
    } else {
        0.0
    };

    let squire_str = 5.0 + gem_all_attr + sock_str + gear_str + player_str_grant;
    let squire_dex = gem_all_attr + sock_dex + gear_dex + player_dex_grant;
    let squire_int = gem_all_attr + sock_int + gear_int;

    let squire_level = setup.actor.level;

    // -------------------------------------------------------------------------
    // 2. Squire Life, Regen, Defences, Resists & EHP
    // -------------------------------------------------------------------------
    let no_str_life = gear.has_no_str_life();
    let base_life = squire_base_life(squire_level);
    let gear_life: f64 = all_slots.iter().map(|s| s.life).sum();
    let str_life = if no_str_life { 0.0 } else { 2.0 * squire_str };
    let life_inc = minion_db.sum(ModKind::Inc, &mq, &["Life"]);
    let life_more = minion_db.more(&mq, &["Life"]);
    let squire_life = round0((base_life + gear_life + str_life) * (1.0 + life_inc / 100.0).max(0.0) * life_more);

    let regen_pct = minion_db.sum(ModKind::Base, &mq, &["LifeRegenPercent"]);
    let flat_regen_minion = minion_db.sum(ModKind::Base, &mq, &["LifeRegen"]);
    let ally_life_regen_pct = env.sum(ModKind::Base, &["AllyLifeRegenFromPlayerLifePercent"]);
    let ally_flat_regen = if ally_life_regen_pct > 0.0 {
        let p_life = env.player.get_stat("Life", &env.q()).max(env.output.num("Life"));
        p_life * ally_life_regen_pct / 100.0
    } else {
        0.0
    };
    let life_recov_inc = minion_db.sum(ModKind::Inc, &mq, &["LifeRecoveryRate"]);
    let life_recov_more = minion_db.more(&mq, &["LifeRecoveryRate"]);
    let life_recov_mult = (1.0 + life_recov_inc / 100.0).max(0.1) * life_recov_more;
    let life_regen_per_s = round_to((squire_life * (regen_pct / 100.0) + flat_regen_minion + ally_flat_regen) * life_recov_mult, 1);

    let squire_es = round0(all_slots.iter().map(|s| s.es).sum::<f64>() + minion_db.sum(ModKind::Base, &mq, &["EnergyShield"]));
    let squire_armour = round0(all_slots.iter().map(|s| s.armour).sum::<f64>());
    let squire_evasion = round0(all_slots.iter().map(|s| s.evasion).sum::<f64>());
    let squire_ward = round0(all_slots.iter().map(|s| s.runic_ward).sum::<f64>());
    let squire_guard = if gear.weapon.finality_combo_lock {
        round0(gear.weapon.finality_guard_amount)
    } else {
        0.0
    };

    // Resistances (minion_db already holds base [30,30,30,0] + tree/gear MinionModifier + Companion resists + Inspiring Leader + Dread Banner)
    let max_fire = (75.0 + minion_db.sum(ModKind::Base, &mq, &["FireResistMax", "ElementalResistMax"])).min(90.0);
    let max_cold = (75.0 + minion_db.sum(ModKind::Base, &mq, &["ColdResistMax", "ElementalResistMax"])).min(90.0);
    let max_light = (75.0 + minion_db.sum(ModKind::Base, &mq, &["LightningResistMax", "ElementalResistMax"])).min(90.0);
    let max_chaos = (75.0 + minion_db.sum(ModKind::Base, &mq, &["ChaosResistMax"])).min(90.0);

    let raw_fire = minion_db.sum(ModKind::Base, &mq, &["FireResist", "ElementalResist"]) + all_slots.iter().map(|s| s.fire_res).sum::<f64>();
    let raw_cold = minion_db.sum(ModKind::Base, &mq, &["ColdResist", "ElementalResist"]) + all_slots.iter().map(|s| s.cold_res).sum::<f64>();
    let raw_light = minion_db.sum(ModKind::Base, &mq, &["LightningResist", "ElementalResist"]) + all_slots.iter().map(|s| s.lightning_res).sum::<f64>();
    let raw_chaos = minion_db.sum(ModKind::Base, &mq, &["ChaosResist"]) + all_slots.iter().map(|s| s.chaos_res).sum::<f64>();

    let cap_fire = raw_fire.min(max_fire);
    let cap_cold = raw_cold.min(max_cold);
    let cap_light = raw_light.min(max_light);
    let cap_chaos = raw_chaos.min(max_chaos);

    // Damage taken multiplier (native 80% less = 0.20x * Holyflame Link less damage taken)
    let dmg_taken_more = minion_db.more(&mq, &["DamageTaken"]);
    let dmg_taken_inc = (1.0 + minion_db.sum(ModKind::Inc, &mq, &["DamageTaken"]) / 100.0).max(0.1);
    let squire_dmg_taken_mult = (dmg_taken_more * dmg_taken_inc).max(0.005);

    let hit_pool = squire_life + squire_es + squire_ward + squire_guard * 0.65;
    let ehp_for_res = |res: f64| -> f64 {
        let res_factor = (1.0 - res / 100.0).max(0.10);
        round0(hit_pool / (res_factor * squire_dmg_taken_mult).max(0.005))
    };
    let phys_pdr = if squire_armour > 0.0 {
        squire_armour / (squire_armour + 15_000.0)
    } else {
        0.0
    };
    let ehp_phys = round0(hit_pool / ((1.0 - phys_pdr) * squire_dmg_taken_mult).max(0.005));
    let ehp_fire = ehp_for_res(cap_fire);
    let ehp_cold = ehp_for_res(cap_cold);
    let ehp_light = ehp_for_res(cap_light);
    let ehp_chaos = ehp_for_res(cap_chaos);
    let ehp_worst_ele = ehp_fire.min(ehp_cold).min(ehp_light);
    let ehp_total = ehp_phys.min(ehp_worst_ele).min(ehp_chaos);

    // -------------------------------------------------------------------------
    // 3. Squire Offence & Scaling
    // -------------------------------------------------------------------------
    let wa_gem = squire
        .socketed_gems
        .iter()
        .find(|g| !g.is_support && (g.name.eq_ignore_ascii_case("Whirling Assault") || g.effect_id.as_deref() == Some("WhirlingAssaultPlayer")));
    let tb_gem = squire
        .socketed_gems
        .iter()
        .find(|g| !g.is_support && (g.name.eq_ignore_ascii_case("Tempest Bell") || g.effect_id.as_deref() == Some("TempestBellPlayer")));
    let active_attack_count = squire.socketed_gems.iter().filter(|g| !g.is_support).count();
    let has_socketed_early = |prefix: &str| -> bool {
        squire
            .socketed_gems
            .iter()
            .any(|g| g.name.to_ascii_lowercase().starts_with(prefix))
    };

    // Squire's OWN `+Level of all Melee Skills` (Weapons & Gloves ONLY — never Player's!).
    let squire_melee_levels = gear.weapon.melee_skill_levels
        + gear.weapon2.as_ref().map_or(0, |w| w.melee_skill_levels)
        + gear.gloves.melee_skill_levels;

    // Flat damage: Squire weapon(s) + Squire non-weapon flat attack damage + Lead Sprinkler Fire/STR + minion_db buffs.
    let avg = |lo: f64, hi: f64| 0.5 * (lo + hi);
    let wep_avg = |f: fn(&SquireSlotStats) -> (f64, f64)| -> f64 {
        let (lo1, hi1) = f(&gear.weapon);
        let a1 = avg(lo1, hi1);
        match &gear.weapon2 {
            Some(w2) => {
                let (lo2, hi2) = f(w2);
                0.5 * (a1 + avg(lo2, hi2))
            }
            None => a1,
        }
    };
    let non_wep_flat = |f: fn(&SquireSlotStats) -> (f64, f64)| -> f64 {
        gear.non_weapon_slots().iter().map(|s| {
            let (lo, hi) = f(s);
            avg(lo, hi)
        }).sum()
    };
    let m_flat = |lo_k: &str, hi_k: &str| -> f64 {
        avg(
            minion_db.sum(ModKind::Base, &mq_atk, &[lo_k]),
            minion_db.sum(ModKind::Base, &mq_atk, &[hi_k]),
        )
    };
    // Brutus' Lead Sprinkler global attack fire per N Strength (stacks across both dual-wielded hands).
    let sprinkler_fire: f64 = all_slots
        .iter()
        .filter(|s| s.fire_per_str_max > 0.0 && s.fire_per_str_step > 0.0)
        .map(|s| libm::floor(squire_str / s.fire_per_str_step) * avg(s.fire_per_str_min, s.fire_per_str_max))
        .sum();

    let phys_flat = (wep_avg(|s| (s.phys_min, s.phys_max))
        + non_wep_flat(|s| (s.flat_phys_min, s.flat_phys_max))
        + m_flat("PhysicalMin", "PhysicalMax"))
        * if has_socketed_early("heft") { 1.15 } else { 1.0 };
    let fire_flat = wep_avg(|s| (s.fire_min, s.fire_max))
        + non_wep_flat(|s| (s.flat_fire_min, s.flat_fire_max))
        + sprinkler_fire
        + m_flat("FireMin", "FireMax");
    let cold_flat = wep_avg(|s| (s.cold_min, s.cold_max))
        + non_wep_flat(|s| (s.flat_cold_min, s.flat_cold_max))
        + m_flat("ColdMin", "ColdMax");
    let light_flat = wep_avg(|s| (s.lightning_min, s.lightning_max))
        + non_wep_flat(|s| (s.flat_lightning_min, s.flat_lightning_max))
        + m_flat("LightningMin", "LightningMax");
    let chaos_flat = wep_avg(|s| (s.chaos_min, s.chaos_max))
        + non_wep_flat(|s| (s.flat_chaos_min, s.flat_chaos_max))
        + m_flat("ChaosMin", "ChaosMax");

    // Additive % increased Attack Damage
    let iron_will_inc = if gear.has_iron_will() && gear.has_spell_dmg_applies_to_attacks() {
        libm::floor(squire_str / 2.0)
    } else {
        0.0
    };
    let pillar_inc = gear.pillar_pct_per_str() * squire_str;
    let squire_gear_inc: f64 = all_slots.iter().map(|s| s.inc_damage_pct).sum();
    let squire_gear_ele_inc: f64 = all_slots.iter().map(|s| s.inc_ele_damage_pct).sum();
    let minion_inc_dmg = minion_db.sum(ModKind::Inc, &mq_atk, &["Damage"]);
    let total_inc_dmg = minion_inc_dmg + iron_will_inc + pillar_inc + squire_gear_inc;
    let inc_factor = (1.0 + total_inc_dmg / 100.0).max(0.0);
    let ele_inc_ratio = if squire_gear_ele_inc != 0.0 && inc_factor > 0.0 {
        (1.0 + (total_inc_dmg + squire_gear_ele_inc) / 100.0).max(0.0) / inc_factor
    } else {
        1.0
    };

    // Extra Damage Conversions (from minion_db: Greater Rune of Leadership, Idol of the Sycophant, Chaotic/Unholy Might, etc.)
    let phys_as_fire = minion_db.sum(ModKind::Base, &mq_atk, &["PhysicalDamageGainAsFire"]) / 100.0;
    let phys_as_cold = minion_db.sum(ModKind::Base, &mq_atk, &["PhysicalDamageGainAsCold"]) / 100.0;
    let phys_as_light = minion_db.sum(ModKind::Base, &mq_atk, &["PhysicalDamageGainAsLightning"]) / 100.0;
    let phys_as_rand = minion_db.sum(ModKind::Base, &mq_atk, &["PhysicalDamageGainAsRandom"]) / 100.0;
    let phys_as_chaos = (minion_db.sum(ModKind::Base, &mq_atk, &["PhysicalDamageGainAsChaos"])
        + if has_socketed_early("uul-netol's embrace") { 40.0 } else { 0.0 })
        / 100.0;
    let fire_as_chaos = (minion_db.sum(ModKind::Base, &mq_atk, &["FireDamageGainAsChaos"])
        + if has_socketed_early("xoph's pyre") { 40.0 } else { 0.0 })
        / 100.0;
    let cold_as_chaos = (minion_db.sum(ModKind::Base, &mq_atk, &["ColdDamageGainAsChaos"])
        + if has_socketed_early("tul's stillness") { 40.0 } else { 0.0 })
        / 100.0;
    let light_as_chaos = (minion_db.sum(ModKind::Base, &mq_atk, &["LightningDamageGainAsChaos"])
        + if has_socketed_early("esh's radiance") { 40.0 } else { 0.0 })
        / 100.0;

    let all_as_fire = (minion_db.sum(ModKind::Base, &mq_atk, &["DamageGainAsFire"])
        + all_slots.iter().map(|s| s.gain_as_extra_fire_pct).sum::<f64>()
        + if has_socketed_early("fire attunement") { 25.0 } else { 0.0 })
        / 100.0;
    let all_as_cold = (minion_db.sum(ModKind::Base, &mq_atk, &["DamageGainAsCold"]) + all_slots.iter().map(|s| s.gain_as_extra_cold_pct).sum::<f64>()) / 100.0;
    let all_as_light = (minion_db.sum(ModKind::Base, &mq_atk, &["DamageGainAsLightning"]) + all_slots.iter().map(|s| s.gain_as_extra_light_pct).sum::<f64>()) / 100.0;
    let all_as_rand = (minion_db.sum(ModKind::Base, &mq_atk, &["DamageGainAsRandom"]) + all_slots.iter().map(|s| s.gain_as_extra_rand_pct).sum::<f64>()) / 100.0;
    let all_as_chaos = (minion_db.sum(ModKind::Base, &mq_atk, &["DamageGainAsChaos"]) + all_slots.iter().map(|s| s.gain_as_extra_chaos_pct).sum::<f64>()) / 100.0;

    let base_ele_flat = fire_flat + cold_flat + light_flat;
    let all_base_pe = phys_flat + base_ele_flat;
    let rand_per_ele = (phys_flat * phys_as_rand + all_base_pe * all_as_rand) / 3.0;

    let total_phys = phys_flat;
    let total_fire = fire_flat + phys_flat * phys_as_fire + all_base_pe * all_as_fire + rand_per_ele;
    let total_cold = cold_flat + phys_flat * phys_as_cold + all_base_pe * all_as_cold + rand_per_ele;
    let total_light = light_flat + phys_flat * phys_as_light + all_base_pe * all_as_light + rand_per_ele;
    let total_chaos = chaos_flat
        + phys_flat * phys_as_chaos
        + fire_flat * fire_as_chaos
        + cold_flat * cold_as_chaos
        + light_flat * light_as_chaos
        + all_base_pe * all_as_chaos;

    // Enemy Mitigation (Resistances, Curses, Exposure, Armour Break, Uruk's Smelting, Wither, Shock, Parry)
    let invert_ele_res = has_socketed_early("rakiata's flow");
    let enemy_res_mit = |elem_res: &str, is_ele: bool| -> f64 {
        let stats: &[&str] = if is_ele { &[elem_res, "ElementalResist"] } else { &[elem_res] };
        let mut res = env.enemy.sum(ModKind::Base, &eq_atk, stats).min(75.0);
        if is_ele && invert_ele_res {
            res = -res;
        }
        (1.0 - res / 100.0).max(0.0)
    };
    let enemy_taken = |type_taken: &str| -> f64 {
        let inc = (1.0 + env.enemy.sum(ModKind::Inc, &eq_atk, &["DamageTaken", type_taken]) / 100.0).max(0.0);
        let more = env.enemy.more(&eq_atk, &["DamageTaken", type_taken]).max(0.0);
        inc * more
    };

    let mut phys_taken = enemy_taken("PhysicalDamageTaken");
    // Fallback for Armour Break / Uruk's Smelting / Vulnerability when not already set on `env.enemy`
    let enemy_armour_broken = env.enemy.flag(&eq_base, &["Condition:ArmourFullyBroken"])
        || env.enemy.get_condition("ArmourFullyBroken", &eq_base);
    if !enemy_armour_broken {
        if squire.has_uruks_smelting && is_boss {
            phys_taken *= 1.45;
        } else if squire.has_armour_break {
            phys_taken *= 1.25;
        } else if squire.has_vulnerability && is_boss {
            phys_taken *= 1.12;
        }
    }

    let fire_mit = enemy_res_mit("FireResist", true) * enemy_taken("FireDamageTaken");
    let cold_mit = enemy_res_mit("ColdResist", true) * enemy_taken("ColdDamageTaken");
    let light_mit = enemy_res_mit("LightningResist", true) * enemy_taken("LightningDamageTaken");
    let mut chaos_mit = enemy_res_mit("ChaosResist", false) * enemy_taken("ChaosDamageTaken");
    let has_wither_on_enemy = env.enemy.sum(ModKind::Inc, &eq_atk, &["ChaosDamageTaken"]) > 0.0
        || env.enemy.sum(ModKind::Base, &eq_base, &["Multiplier:WitheredStack"]) > 0.0;
    if !has_wither_on_enemy && squire.has_minion_wither {
        chaos_mit *= if is_boss { 1.30 } else { 1.15 };
    }

    // Parried debuff: check if Parry is active; if `env.enemy` doesn't already carry `Parry Debuff`
    // (e.g. `ParryActive` set via config without Greentusk/Engage), apply 50% MORE scaled by `ParryDebuffMagnitude`.
    let enemy_has_parry_debuff = env.enemy.get_condition("AffectedByParryDebuff", &eq_base)
        || env.enemy.mods("DamageTaken").iter().any(|m| {
            m.source_label.as_deref().is_some_and(|s| s == "Greentusk" || s.contains("Parry"))
        });
    let parried_active = enemy_has_parry_debuff
        || env.enemy.flag(&eq_base, &["Condition:Parried"])
        || env.enemy.get_condition("Parried", &eq_base)
        || env.flag(&["Condition:EnemyParried", "Condition:ParryActive"])
        || env.player.get_condition("ParryActive", &env.q())
        || env.player.get_condition("EnemyParried", &env.q());
    let extra_parry_mult = if parried_active && !enemy_has_parry_debuff {
        let parry_mag = env.calc_mod(&["ParryDebuffMagnitude"]);
        1.0 + 0.50 * parry_mag
    } else {
        1.0
    };

    let ele_arm_mult = if has_socketed_early("elemental armament ii") {
        1.35
    } else if has_socketed_early("elemental armament") {
        1.25
    } else {
        1.0
    };
    let mit_hit = (total_phys * phys_taken
        + (total_fire * fire_mit + total_cold * cold_mit + total_light * light_mit) * ele_arm_mult * ele_inc_ratio
        + total_chaos * chaos_mit)
        * extra_parry_mult;

    // More Multipliers: start from `minion_db.more("Damage")` (already holds Gigantic Following,
    // War Banner scaled by AuraEffect + BannerAuraMagnitude, Idol of Silk Rage 30, etc.).
    let mut more_self = minion_db.more(&mq_atk, &["Damage"]);

    // Summon Squire multi-skill bonus (+20% MORE per unique active skill used in past 8s, capped at 5).
    if active_attack_count >= 1 {
        more_self *= 1.0 + 0.20 * (active_attack_count.min(5) as f64);
    }

    // Socketed Squire supports not already baked into `minion_db` (checked by source label to prevent double-counting).
    let minion_has_source = |needle: &str| -> bool {
        minion_db.mods("Damage").iter().any(|m| {
            m.source_label.as_deref().is_some_and(|s| s.contains(needle))
        })
    };
    let has_socketed = |prefix: &str| -> bool {
        squire
            .socketed_gems
            .iter()
            .any(|g| g.name.to_ascii_lowercase().starts_with(prefix))
    };

    if has_socketed("feeding frenzy") && !minion_has_source("FeedingFrenzy") && !minion_has_source("Feeding Frenzy") {
        let is_ii = squire
            .socketed_gems
            .iter()
            .any(|g| g.name.eq_ignore_ascii_case("Feeding Frenzy II"));
        more_self *= if is_ii { 1.35 } else { 1.20 };
    }
    let has_rage_in_db = minion_has_source("Rage");
    let extra_max_rage: f64 = all_slots.iter().map(|s| s.max_rage_add).sum();
    if !has_rage_in_db && (has_socketed("rage") || env.sum(ModKind::Base, &["CompanionRageOnHit"]) > 0.0) {
        more_self *= 1.0 + (30.0 + extra_max_rage) / 100.0;
    } else if has_rage_in_db && extra_max_rage > 0.0 {
        more_self *= (1.0 + (30.0 + extra_max_rage) / 100.0) / 1.30;
    }
    if has_socketed("vorana's siege") && is_boss && !minion_has_source("Vorana") {
        more_self *= 1.25;
    }
    if has_socketed("close combat ii") && !minion_has_source("CloseCombat") && !minion_has_source("Close Combat") {
        more_self *= 1.25;
    } else if has_socketed("close combat") && !minion_has_source("CloseCombat") && !minion_has_source("Close Combat") {
        more_self *= 1.20;
    }
    if has_socketed("concentrated area") && !minion_has_source("ConcentratedArea") && !minion_has_source("Concentrated Area") {
        more_self *= 1.30;
    }
    if has_socketed("momentum") && !minion_has_source("Momentum") {
        more_self *= 1.25;
    }
    let ac_mult = if has_socketed("ancestral call") && !minion_has_source("AncestralCall") && !minion_has_source("Ancestral Call") {
        1.20
    } else {
        1.0
    };

    // Attack Speed
    let minion_as_inc = minion_db.sum(ModKind::Inc, &mq_atk, &["Speed"]);
    let mut minion_as_more = minion_db.more(&mq_atk, &["Speed"]);
    if has_socketed("rapid attacks ii") {
        minion_as_more *= 1.20;
    } else if has_socketed("rapid attacks") {
        minion_as_more *= 1.15;
    }
    let gear_squire_as: f64 = gear.non_weapon_slots().iter().map(|s| s.inc_attack_speed_pct).sum();
    let pillar_as = if gear.pillar_pct_per_str() > 0.0 {
        squire_dex / 10.0
    } else {
        0.0
    };
    let total_inc_as = minion_as_inc + gear_squire_as + pillar_as;
    let mh_aps = if gear.weapon.aps > 0.0 { gear.weapon.aps } else { 1.40 };
    let weapon_aps = match &gear.weapon2 {
        Some(w2) => 0.5 * (mh_aps + if w2.aps > 0.0 { w2.aps } else { mh_aps }),
        None => mh_aps,
    };
    let eff_aps = weapon_aps * (1.0 + total_inc_as / 100.0).max(0.1) * minion_as_more;

    // Crit Chance & Lucky Crit (Ulaman's Gaze)
    let mh_crit = if gear.weapon.has_crit_chance {
        gear.weapon.crit_chance.max(0.0)
    } else if gear.weapon.crit_chance > 0.0 {
        gear.weapon.crit_chance
    } else {
        10.0
    };
    let weapon_crit = match &gear.weapon2 {
        Some(w2) => {
            let oh_crit = if w2.has_crit_chance {
                w2.crit_chance.max(0.0)
            } else if w2.crit_chance > 0.0 {
                w2.crit_chance
            } else {
                mh_crit
            };
            0.5 * (mh_crit + oh_crit)
        }
        None => mh_crit,
    };
    let enemy_base_crit = env.enemy.sum(ModKind::Base, &eq_atk, &["SelfCritChance"]);
    let enemy_total_crit = env.enemy.sum(ModKind::Base, &eq_atk, &["SelfTotalCritChance"]);
    let minion_flat_crit = minion_db.sum(ModKind::Base, &mq_atk, &["CritChance"]);
    let malice_flat_crit = if squire.has_malice && enemy_base_crit <= 0.0 && enemy_total_crit <= 0.0 {
        10.0
    } else {
        0.0
    };
    let base_crit = weapon_crit + minion_flat_crit + enemy_base_crit + malice_flat_crit;
    let gear_inc_crit: f64 = gear.non_weapon_slots().iter().map(|s| s.inc_crit_chance_pct).sum();
    let inc_crit = minion_db.sum(ModKind::Inc, &mq_atk, &["CritChance"]) + gear_inc_crit;
    let mut more_crit = minion_db.more(&mq_atk, &["CritChance"]);
    if has_socketed("supercritical") {
        more_crit *= 0.80;
    }
    let raw_crit = ((base_crit / 100.0) * (1.0 + inc_crit / 100.0).max(0.0) * more_crit + enemy_total_crit / 100.0).clamp(0.0, 1.0);
    let lucky_crit = (gear.has_lucky_crit_vs_parried() && parried_active) || minion_db.flag(&mq_atk, &["CritChanceLucky"]);
    let eff_crit = if lucky_crit {
        1.0 - (1.0 - raw_crit) * (1.0 - raw_crit)
    } else {
        raw_crit
    };

    // Crit Multiplier (PoE2 base +100% Crit Damage Bonus -> 2.0x; scales with both Base and Inc CritMultiplier)
    let base_crit_bonus = minion_db.sum(ModKind::Base, &mq_atk, &["CritMultiplier"]).max(100.0);
    let gear_crit_multi_add: f64 = all_slots.iter().map(|s| s.crit_multi_add_pct).sum();
    let supercrit_inc = if has_socketed("supercritical") { 75.0 } else { 0.0 };
    let crit_multi_inc = (1.0 + (minion_db.sum(ModKind::Inc, &mq_atk, &["CritMultiplier"]) + supercrit_inc) / 100.0).max(0.0);
    let crit_multi_more = minion_db.more(&mq_atk, &["CritMultiplier"]).max(0.0);
    let crit_multi = (1.0 + ((base_crit_bonus + gear_crit_multi_add) / 100.0) * crit_multi_inc * crit_multi_more).max(1.0);
    let crit_factor = 1.0 + eff_crit * (crit_multi - 1.0);

    // Whirling Assault / Sunder / Molten Forge / Eviscerate DPS (scales with Squire's own +Melee Skill Levels)
    let sunder_gem = squire
        .socketed_gems
        .iter()
        .find(|g| !g.is_support && g.name.eq_ignore_ascii_case("Sunder"));
    let mf_gem = squire
        .socketed_gems
        .iter()
        .find(|g| !g.is_support && g.name.eq_ignore_ascii_case("Molten Forge"));
    let evis_gem = squire
        .socketed_gems
        .iter()
        .find(|g| !g.is_support && g.name.eq_ignore_ascii_case("Eviscerate"));

    let wa_dps = if let Some(wa) = wa_gem {
        let wa_eff_lvl = wa.eff_level as i32 + squire_melee_levels;
        let wa_eff = whirling_assault_eff(wa_eff_lvl);
        let wa_hits_per_s = 6.5 / (1.0 / eff_aps.max(0.3) + 1.5);
        mit_hit * wa_eff * inc_factor * more_self * crit_factor * wa_hits_per_s * ac_mult
    } else if let Some(ev) = evis_gem {
        // PoE2 1.0 Eviscerate: 2 sweeping strikes (~1.58x each @ L20 = 3.16x combined, 1.45x AS mult)
        let lvl = (ev.eff_level as i32 + squire_melee_levels).clamp(1, 30);
        let ev_eff = 3.16 * libm::pow(1.035, (lvl - 20) as f64);
        mit_hit * ev_eff * inc_factor * more_self * crit_factor * (eff_aps * 1.45) * ac_mult
    } else if sunder_gem.is_some() || mf_gem.is_some() {
        // PoE2 1.0 Sunder (~4.75x @ L20, 0.55x AS mult) + optional Molten Forge (~2.40x slam + magma eruptions on 6s CD)
        let mut total = 0.0;
        if let Some(su) = sunder_gem {
            let lvl = (su.eff_level as i32 + squire_melee_levels).clamp(1, 30);
            let su_eff = 4.75 * libm::pow(1.035, (lvl - 20) as f64);
            let su_aps = eff_aps * 0.55;
            total += mit_hit * su_eff * inc_factor * more_self * crit_factor * su_aps * ac_mult;
        }
        if let Some(mf) = mf_gem {
            let lvl = (mf.eff_level as i32 + squire_melee_levels).clamp(1, 30);
            let mf_eff = 2.40 * libm::pow(1.035, (lvl - 20) as f64);
            let mf_hps = if sunder_gem.is_some() { 0.35 } else { 0.167 * 3.0 };
            total += mit_hit * mf_eff * inc_factor * more_self * crit_factor * mf_hps;
        }
        total
    } else if tb_gem.is_none() {
        // Generic melee attack fallback when no known melee skill is socketed.
        mit_hit * inc_factor * more_self * crit_factor * eff_aps * ac_mult
    } else {
        0.0
    };

    // Tempest Bell DPS (with Duality Finality combo-lock uptime penalty)
    let (eff_1bell_dps, eff_2bell_dps) = if let Some(tb) = tb_gem {
        let tb_eff_lvl = tb.eff_level as i32 + squire_melee_levels;
        let tb_eff = tempest_bell_eff(tb_eff_lvl, tb.quality);
        // Bell gains +60% of Physical as Extra Elemental per ailment (avg across elements).
        let avg_ele_mit = (fire_mit + cold_mit + light_mit) / 3.0;
        let bell_extra_ele = total_phys * 0.60 * avg_ele_mit * extra_parry_mult;
        let bell_mit = mit_hit + bell_extra_ele;
        let bell_raw_dps = bell_mit * tb_eff * inc_factor * more_self * crit_factor * 3.33;

        let (bell1_uptime, bell2_extra_uptime) = if gear.weapon.finality_combo_lock {
            let lock_s = gear.weapon.finality_sec_per_combo.max(0.1) * 4.0;
            let bell_active_s = 4.2;
            (round_to(bell_active_s / (bell_active_s + lock_s), 3), 0.25)
        } else {
            (1.0, 1.0)
        };
        (wa_dps + bell_raw_dps * bell1_uptime, wa_dps + bell_raw_dps * (bell1_uptime + bell2_extra_uptime))
    } else {
        (wa_dps, wa_dps)
    };

    let primary_dps = if tb_gem.is_some() { eff_1bell_dps } else { wa_dps };
    let avg_hit = mit_hit * inc_factor * more_self * crit_factor;

    // PoE2 1.0.1: Squire checks its OWN attributes (not the player's) for socketed Skill Gems.
    let unmet_squire_gems = squire
        .socketed_gems
        .iter()
        .filter(|g| !g.is_support && (g.req_str > squire_str || g.req_dex > squire_dex || g.req_int > squire_int))
        .count() as f64;

    // Populate `MinionOutputs`
    out.set("Str", squire_str);
    out.set("Dex", squire_dex);
    out.set("Int", squire_int);
    out.set("SquireUnmetGemReqs", unmet_squire_gems);
    out.set("Life", squire_life);
    out.set("LifeInc", life_inc);
    out.set("LifeMore", life_more);
    out.set("LifeNetScaling", (1.0 + life_inc / 100.0) * life_more);
    out.set("LifeRegen", life_regen_per_s);
    out.set("LifeRegenRecovery", life_regen_per_s);
    out.set("EnergyShield", squire_es);
    out.set("Armour", squire_armour);
    out.set("Evasion", squire_evasion);
    out.set("FireResist", cap_fire);
    out.set("ColdResist", cap_cold);
    out.set("LightningResist", cap_light);
    out.set("ChaosResist", cap_chaos);
    out.set("TotalEHP", ehp_total);
    out.set("WorstEleEHP", ehp_worst_ele);

    out.set("Speed", eff_aps);
    out.set("AverageHit", avg_hit);
    out.set("CritChance", eff_crit * 100.0);
    out.set("CritMultiplier", crit_multi);
    out.set("HitChance", 100.0);
    out.set("TotalDPS", primary_dps);
    out.set("TotalDotDPS", 0.0);
    out.set("CombinedDPS", primary_dps);
    out.set("WhirlingAssaultDPS", wa_dps);
    out.set("TempestBell1DPS", eff_1bell_dps);
    out.set("TempestBell2DPS", eff_2bell_dps);

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn squire_slot_prefix_and_aliases() {
        assert_eq!(strip_squire_slot("Squire:Weapon 1"), Some("Weapon 1"));
        assert_eq!(strip_squire_slot("Squire:Body Armour"), Some("Body Armour"));
        assert_eq!(strip_squire_slot("Squire:Helmet"), Some("Helmet"));
        assert_eq!(strip_squire_slot("Squire:Gloves"), Some("Gloves"));
        assert_eq!(strip_squire_slot("Squire:Boots"), Some("Boots"));
        assert_eq!(strip_squire_slot("squire:weapon"), Some("Weapon 1"));
        assert_eq!(strip_squire_slot("squire:helm"), Some("Helmet"));
        assert_eq!(strip_squire_slot("Helmet"), None);
        assert_eq!(strip_squire_slot("Squire:Ring 1"), None);
    }

    #[test]
    fn calibrated_base_life_and_skill_eff() {
        assert_eq!(round0(squire_base_life(72.0) * 1.92), 962.0);
        assert!((whirling_assault_eff(21) - 1.71).abs() < 1e-9);
        assert!((tempest_bell_eff(21, 20) - 1.38 * 1.055).abs() < 1e-9);
    }

    #[test]
    fn parse_squire_items_extracts_unique_and_rare_stats_without_double_counting() {
        let duality = pob2_model::itemtext::parse(
            1,
            "Rarity: UNIQUE\nDuality\nRunemastered Warding Quarterstaff\nQuality: 20\nRunic Ward: 49\nPhysical Damage: 387-639\nElemental Damage: 12-24\nCritical Hit Chance: 10%\nAttacks per Second: 1.58\nSockets: S S S\nRune: Greater Iron Rune\nRune: Greater Iron Rune\nRune: Greater Iron Rune\nImplicits: 0\n+49 to maximum Runic Ward\n+20% to Critical Damage Bonus\n10% increased Weapon Damage per 5 Strength\nGain Finality for 0.5 seconds per Combo expended when using Skills\nGain 752 Guard for 0.5 seconds per Combo expended when using Skills",
        );
        let w = parse_squire_item(None, "Weapon 1", &duality);
        assert_eq!((w.phys_min, w.phys_max), (387.0, 639.0));
        assert_eq!((w.fire_min, w.fire_max), (12.0, 24.0));
        assert_eq!(w.aps, 1.58);
        assert_eq!(w.crit_chance, 10.0);
        assert_eq!(w.crit_multi_add_pct, 20.0);
        assert_eq!(w.runic_ward, 49.0);
        assert_eq!(w.pillar_str_pct_per_str, 2.0);
        assert!(w.finality_combo_lock);
        assert_eq!(w.finality_sec_per_combo, 0.5);
        assert_eq!(w.finality_guard_amount, 752.0);

        let gloves = pob2_model::itemtext::parse(
            2,
            "Rarity: RARE\nIron Grips\nSectioned Bracers\nImplicits: 0\n+12 to Strength\n+5 to Dexterity\nAdds 6 to 11 Physical Damage to Attacks\nAdds 10 to 17 Fire Damage to Attacks\n12% increased Attack Speed\n22% increased Critical Hit Chance\n+13% to Cold Resistance\n+2 to Level of all Melee Skills\nCritical Hit Chance is Lucky against Parried enemies",
        );
        let g = parse_squire_item(None, "Gloves", &gloves);
        assert_eq!((g.str_val, g.dex_val), (12.0, 5.0));
        assert_eq!((g.flat_phys_min, g.flat_phys_max), (6.0, 11.0));
        assert_eq!((g.flat_fire_min, g.flat_fire_max), (10.0, 17.0));
        assert_eq!(g.inc_attack_speed_pct, 12.0);
        assert_eq!(g.inc_crit_chance_pct, 22.0);
        assert_eq!(g.cold_res, 13.0);
        assert_eq!(g.melee_skill_levels, 2);
        assert!(g.lucky_crit_vs_parried);

        // Brutus' Lead Sprinkler (Vaal 6-12 per 25 STR) + Saqawal's Rune of the Sky + Crown of Eyes Max Rage
        let brutus = pob2_model::itemtext::parse(
            3,
            "Rarity: UNIQUE\nBrutus' Lead Sprinkler\nRuneforged Morning Star\nPhysical Damage: 98-147\nCritical Hit Chance: 5%\nAttacks per Second: 1.32\nImplicits: 0\n+25 to Strength\n6 to 12 Added Attack Fire Damage per 25 Strength\nGain 5% of Damage as Extra Damage of all Elements",
        );
        let b = parse_squire_item(None, "Weapon 2", &brutus);
        assert_eq!(b.str_val, 25.0);
        assert_eq!((b.fire_per_str_min, b.fire_per_str_max, b.fire_per_str_step), (6.0, 12.0, 25.0));
        assert_eq!((b.gain_as_extra_fire_pct, b.gain_as_extra_cold_pct, b.gain_as_extra_light_pct), (5.0, 5.0, 5.0));
        assert_eq!(canonical_squire_slot("Weapon 2"), Some("Weapon 2"));
    }

    #[test]
    fn parse_squire_weapon_respects_zero_crit_attack_skills_single_ele_and_wed() {
        // Dreaming Quarterstaff (0% base crit) + single-element Fire Damage header + Perfect Essence of Battle (+3 Attack Skills) + WED
        let dreaming = pob2_model::itemtext::parse(
            4,
            "Rarity: RARE\nViper Pole\nDreaming Quarterstaff\nQuality: 20\nPhysical Damage: 319-446\nFire Damage: 84-122\nCold Damage: 10-20\nLightning Damage: 5-150\nCritical Hit Chance: 0%\nAttacks per Second: 1.40\nImplicits: 0\n+3 to Level of all Attack Skills\n55% increased Elemental Damage with Attacks\nGain 20% of Damage as Extra Damage of a random Element",
        );
        let d = parse_squire_item(None, "Weapon 1", &dreaming);
        assert!(d.has_crit_chance);
        assert_eq!(d.crit_chance, 0.0);
        assert_eq!((d.fire_min, d.fire_max), (84.0, 122.0));
        assert_eq!((d.cold_min, d.cold_max), (10.0, 20.0));
        assert_eq!((d.lightning_min, d.lightning_max), (5.0, 150.0));
        assert_eq!(d.melee_skill_levels, 3);
        assert_eq!(d.inc_ele_damage_pct, 55.0);
        assert_eq!(d.gain_as_extra_rand_pct, 20.0);
    }
}
