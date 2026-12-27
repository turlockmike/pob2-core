//! The Squire's equipment: item texts and `squire-gear/1` snapshots read into [`SquireSlotStats`].

use std::borrow::Cow;

use pob2_model::{BuildDoc, Item, ModSection};
use pob2_mods::lit::Lit;
use pob2_mods::round::round0;
use pob2_mods::{KeywordFlags, ListPayload, Mod, ModFlags, ModKind, ModParser, ModValue, TagKind};

use crate::constants::GameData;
use crate::item::ResolvedItem;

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
    pub inc_fire_damage_pct: f64,
    pub inc_cold_damage_pct: f64,
    pub inc_light_damage_pct: f64,
    pub inc_attack_speed_pct: f64,
    pub inc_speed_per_corrupted_item_pct: f64,
    pub inc_crit_chance_pct: f64,
    /// Additive base Crit Damage Bonus (`+X% to Critical Damage Bonus`, e.g. local weapon base).
    pub crit_multi_add_pct: f64,
    /// Increased Crit Damage Bonus (`X% increased Critical Damage Bonus`, e.g. Gloves Essence of Hysteria).
    pub crit_multi_inc_pct: f64,
    /// Optional weapon base crit override (e.g. `Legacy of Northpaw` -> 7%).
    pub override_weapon_base_crit: Option<f64>,
    // Resistances
    pub fire_res: f64,
    pub cold_res: f64,
    pub lightning_res: f64,
    pub chaos_res: f64,
    // Skill levels & special unique/item mechanics
    pub melee_skill_levels: i32,
    pub lucky_crit_vs_parried: bool,
    pub can_cull: bool,
    pub crit_can_cull: bool,
    pub corrupted: bool,
    /// Number of socketed `Rune`-kind augments on this slot (for `Emergent Possibility`).
    pub socketed_rune_count: u32,
    pub gain_as_extra_rand_per_rune_pct: f64,
    pub iron_will: bool,
    pub no_str_life: bool,
    pub spell_dmg_applies_to_attacks: bool,
    pub pillar_str_pct_per_str: f64,
    pub fire_per_str_min: f64,
    pub fire_per_str_max: f64,
    pub fire_per_str_step: f64,
    pub light_per_int_min: f64,
    pub light_per_int_max: f64,
    pub light_per_int_step: f64,
    pub inc_as_per_dex_pct: f64,
    pub inc_as_per_dex_step: f64,
    pub phys_per_rage_min: f64,
    pub phys_per_rage_max: f64,
    pub has_soul_eater: bool,
    pub has_rage_on_hit: bool,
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
    pub(super) fn all_slots(&self) -> Vec<&SquireSlotStats> {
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

    /// Sum of one stat over every slot.
    pub(super) fn sum(&self, stat: fn(&SquireSlotStats) -> f64) -> f64 {
        self.all_slots().iter().map(|s| stat(s)).sum()
    }

    pub(super) fn non_weapon_slots(&self) -> [&SquireSlotStats; 4] {
        [&self.body, &self.helmet, &self.gloves, &self.boots]
    }

    /// `+Level of all Melee Skills` for the Squire's own attacks. The player's does not count.
    pub(super) fn melee_skill_levels(&self) -> i32 {
        self.weapon.melee_skill_levels + self.weapon2.as_ref().map_or(0, |w| w.melee_skill_levels) + self.gloves.melee_skill_levels
    }

    pub(super) fn has_iron_will(&self) -> bool {
        self.all_slots().iter().any(|s| s.iron_will)
    }

    pub(super) fn has_no_str_life(&self) -> bool {
        self.all_slots().iter().any(|s| s.no_str_life || s.iron_will)
    }

    pub(super) fn has_spell_dmg_applies_to_attacks(&self) -> bool {
        self.all_slots().iter().any(|s| s.spell_dmg_applies_to_attacks)
    }

    pub(super) fn has_lucky_crit_vs_parried(&self) -> bool {
        self.all_slots().iter().any(|s| s.lucky_crit_vs_parried)
    }

    pub(super) fn pillar_pct_per_str(&self) -> f64 {
        self.sum(|s| s.pillar_str_pct_per_str)
    }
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

/// Pre-computed tooltip header values present in `item.raw` (e.g. `squire-gear/1` formatted items
/// or header-only synthetic XML items).
#[derive(Debug, Default)]
struct TooltipHeaders {
    phys: Option<(f64, f64)>,
    ele_combined: Option<(f64, f64)>,
    fire: Option<(f64, f64)>,
    cold: Option<(f64, f64)>,
    lightning: Option<(f64, f64)>,
    chaos: Option<(f64, f64)>,
    aps: Option<f64>,
    crit_chance: Option<f64>,
    armour: Option<f64>,
    evasion: Option<f64>,
    es: Option<f64>,
    runic_ward: Option<f64>,
    has_weapon_headers: bool,
    has_armour_headers: bool,
}

impl TooltipHeaders {
    fn parse(raw: Option<&str>) -> Self {
        let mut h = Self::default();
        let Some(raw) = raw else { return h };
        let add_pair = |slot: &mut Option<(f64, f64)>, v: &str, flag: &mut bool| {
            if let Some((lo, hi)) = parse_range_pair(v) {
                let (p0, p1) = slot.unwrap_or((0.0, 0.0));
                *slot = Some((p0 + lo, p1 + hi));
                *flag = true;
            }
        };
        for ln in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if ln.starts_with("Implicits:") {
                break;
            }
            let Some((k, v)) = ln.split_once(':') else { continue };
            match k.trim() {
                "Physical Damage" => if let Some(r) = parse_range_pair(v) { h.phys = Some(r); h.has_weapon_headers = true; },
                "Elemental Damage" => {
                    let (lo, hi) = v.split(',').filter_map(parse_range_pair).fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
                    if hi > 0.0 { h.ele_combined = Some((lo, hi)); h.has_weapon_headers = true; }
                }
                "Fire Damage" => add_pair(&mut h.fire, v, &mut h.has_weapon_headers),
                "Cold Damage" => add_pair(&mut h.cold, v, &mut h.has_weapon_headers),
                "Lightning Damage" => add_pair(&mut h.lightning, v, &mut h.has_weapon_headers),
                "Chaos Damage" => if let Some(r) = parse_range_pair(v) { h.chaos = Some(r); h.has_weapon_headers = true; },
                "Critical Hit Chance" | "Critical Strike Chance" => if let Some((cc, _)) = take_first_num(v) { h.crit_chance = Some(cc); h.has_weapon_headers = true; },
                "Attacks per Second" => if let Some((aps, _)) = take_first_num(v) { h.aps = Some(aps); h.has_weapon_headers = true; },
                "Armour" => if let Some((n, _)) = take_first_num(v) { h.armour = Some(n); h.has_armour_headers = true; },
                "Evasion Rating" | "Evasion" => if let Some((n, _)) = take_first_num(v) { h.evasion = Some(n); h.has_armour_headers = true; },
                "Energy Shield" => if let Some((n, _)) = take_first_num(v) { h.es = Some(n); h.has_armour_headers = true; },
                "Runic Ward" => if let Some((n, _)) = take_first_num(v) { h.runic_ward = Some(n); h.has_armour_headers = true; },
                _ => {}
            }
        }
        h
    }

    fn apply_weapon_overrides(&self, out: &mut SquireSlotStats) {
        if !self.has_weapon_headers {
            return;
        }
        if let Some((lo, hi)) = self.phys { (out.phys_min, out.phys_max) = (lo, hi); }
        if let Some((lo, hi)) = self.fire { (out.fire_min, out.fire_max) = (lo, hi); }
        if let Some((lo, hi)) = self.cold { (out.cold_min, out.cold_max) = (lo, hi); }
        if let Some((lo, hi)) = self.lightning { (out.lightning_min, out.lightning_max) = (lo, hi); }
        // Preserve per-element ranges when `resolve_item` already parsed explicit elemental lines.
        if let Some((lo, hi)) = self.ele_combined.filter(|_| out.fire_max + out.cold_max + out.lightning_max == 0.0) {
            (out.fire_min, out.fire_max) = (lo, hi);
        }
        if let Some((lo, hi)) = self.chaos { (out.chaos_min, out.chaos_max) = (lo, hi); }
        if let Some(aps) = self.aps { out.aps = aps; }
        if let Some(cc) = self.crit_chance { out.crit_chance = cc; out.has_crit_chance = true; }
    }

    fn apply_armour_overrides(&self, is_weapon: bool, out: &mut SquireSlotStats) {
        if !is_weapon && self.has_armour_headers {
            out.armour = self.armour.unwrap_or(0.0);
            out.evasion = self.evasion.unwrap_or(0.0);
            out.es = self.es.unwrap_or(0.0);
            out.runic_ward = self.runic_ward.unwrap_or(0.0);
        } else if let Some(w) = self.runic_ward {
            out.runic_ward = w;
        }
    }
}

/// `true` when `m` has no conditional/per-stat tags beyond slot/hand tags (`InSlot`, `SlotNumber`,
/// `MainHandAttack`, `OffHandAttack`).
fn is_unconditional_squire_mod(m: &Mod) -> bool {
    m.tags.iter().all(|t| {
        matches!(t.kind, Some(TagKind::InSlot) | Some(TagKind::SlotNumber))
            || (t.kind == Some(TagKind::Condition) && matches!(t.str("var"), Some("MainHandAttack" | "OffHandAttack")))
    })
}

/// Extract standard global Squire modifiers from a player-pipeline [`ResolvedItem`]'s parsed mods.
fn apply_resolved_squire_mods(
    resolved: &ResolvedItem,
    is_weapon: bool,
    is_gloves: bool,
    has_header_ward: bool,
    out: &mut SquireSlotStats,
) {
    let atk_mask = ModFlags::ATTACK | ModFlags::MELEE | ModFlags::WEAPON | ModFlags::HIT;
    for m in &resolved.mods {
        let is_non_attack_scope = m.flags.contains(ModFlags::SPELL)
            || m.flags.contains(ModFlags::CAST)
            || m.flags.contains(ModFlags::DOT)
            || m.keyword_flags.contains(KeywordFlags::SPELL)
            || m.keyword_flags.contains(KeywordFlags::MINION);

        // Special tagged / keystone / gem-level mods first.
        if m.name == "CritChanceLucky" && m.kind == ModKind::Flag && m.value.truthy() {
            let parried_or_uncond = is_unconditional_squire_mod(m)
                || m.tags.iter().all(|t| {
                    t.kind == Some(TagKind::Condition) && matches!(t.str("var"), Some("EnemyParried" | "MainHandAttack" | "OffHandAttack"))
                });
            if parried_or_uncond {
                out.lucky_crit_vs_parried = true;
            }
            continue;
        }
        if m.name == "CanCull" && m.kind == ModKind::Flag && m.value.truthy() {
            out.can_cull = true;
            continue;
        }
        if m.name == "CritCanCull" && m.kind == ModKind::Flag && m.value.truthy() {
            out.crit_can_cull = true;
            continue;
        }
        if m.name == "Speed" && m.kind == ModKind::Inc && !is_non_attack_scope {
            if let Some(mult_tag) = m.tags.iter().find(|t| t.kind == Some(TagKind::Multiplier)) {
                if mult_tag.str("var") == Some("CorruptedItem") && (m.flags.0 == 0 || m.flags.contains(ModFlags::ATTACK)) {
                    if let Some(val) = m.number() {
                        out.inc_speed_per_corrupted_item_pct += val;
                    }
                    continue;
                }
            }
        }
        if m.name == "GemProperty" && m.kind == ModKind::List {
            if (is_weapon || is_gloves) && is_unconditional_squire_mod(m) {
                if let Some(prop) = crate::skills::gem_property(&m.value, m) {
                    if prop.key == "level"
                        && prop.requirements.is_empty()
                        && prop.keywords.len() == 1
                        && matches!(prop.keywords[0].to_ascii_lowercase().as_str(), "melee" | "attack")
                    {
                        out.melee_skill_levels += round0(prop.value) as i32;
                    }
                }
            }
            continue;
        }
        if m.name == "Keystone" && m.kind == ModKind::List {
            let is_iw = match &m.value {
                ModValue::Str(s) => s.eq_ignore_ascii_case("Iron Will"),
                ModValue::List(ListPayload::Custom(t)) => t
                    .get("name")
                    .or_else(|| t.get("keystone"))
                    .and_then(Lit::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("Iron Will")),
                _ => false,
            };
            if is_iw {
                out.iron_will = true;
                out.no_str_life = true;
            }
            continue;
        }
        if let Some(per) = m.tags.iter().find(|t| t.kind == Some(TagKind::PerStat)) {
            let div = per.num("div").unwrap_or(1.0);
            if div > 0.0 && !is_non_attack_scope {
                if let Some(val) = m.number() {
                    match (per.str("stat"), m.name.as_str(), &m.kind) {
                        (Some("Str"), "Damage", ModKind::Inc) if (m.flags.0 & !atk_mask.0) == 0 => {
                            out.pillar_str_pct_per_str += val / div;
                        }
                        (Some("Str"), "FireMin", ModKind::Base) => {
                            out.fire_per_str_min += val;
                            out.fire_per_str_step = div;
                        }
                        (Some("Str"), "FireMax", ModKind::Base) => {
                            out.fire_per_str_max += val;
                            out.fire_per_str_step = div;
                        }
                        (Some("Int"), "LightningMin", ModKind::Base) => {
                            out.light_per_int_min += val;
                            out.light_per_int_step = div;
                        }
                        (Some("Int"), "LightningMax", ModKind::Base) => {
                            out.light_per_int_max += val;
                            out.light_per_int_step = div;
                        }
                        (Some("Dex"), "Speed", ModKind::Inc) if m.flags.0 == 0 || m.flags.contains(ModFlags::ATTACK) => {
                            out.inc_as_per_dex_pct += val;
                            out.inc_as_per_dex_step = div;
                        }
                        _ => {}
                    }
                }
            }
            continue;
        }
        if let Some(mult) = m.tags.iter().find(|t| t.kind == Some(TagKind::Multiplier)) {
            if !is_non_attack_scope && matches!(mult.str("var"), Some("Rage" | "RageEffect")) {
                let div = mult.num("div").unwrap_or(1.0);
                if div > 0.0 {
                    if let Some(val) = m.number() {
                        match (m.name.as_str(), &m.kind) {
                            ("PhysicalMin", ModKind::Base) => out.phys_per_rage_min += val / div,
                            ("PhysicalMax", ModKind::Base) => out.phys_per_rage_max += val / div,
                            _ => {}
                        }
                    }
                }
            }
            continue;
        }
        if m.name == "EatSoulOnOpenWeaknessHit" || m.name == "Condition:CanHaveSoulEater" {
            out.has_soul_eater = true;
            continue;
        }
        if (m.name == "Condition:CanGainRage" && m.value.truthy())
            || (matches!(m.name.as_str(), "RageOnHit" | "RageOnMeleeHit" | "GainRageOnMeleeHit" | "MeleeHitRage")
                && m.number().unwrap_or(1.0) > 0.0)
        {
            out.has_rage_on_hit = true;
            continue;
        }

        if !is_unconditional_squire_mod(m) {
            continue;
        }

        if m.kind == ModKind::Flag && m.value.truthy() {
            match m.name.as_str() {
                "IronWill" => {
                    out.iron_will = true;
                    out.no_str_life = true;
                }
                "NoStrBonusToLife" | "NoStrengthAttributeBonuses" => {
                    out.no_str_life = true;
                }
                "SpellDamageAppliesToAttacks" => {
                    out.spell_dmg_applies_to_attacks = true;
                }
                _ => {}
            }
            continue;
        }

        let Some(val) = m.number() else { continue };
        match m.kind {
            ModKind::Base => match m.name.as_str() {
                "Str" => out.str_val += val,
                "Dex" => out.dex_val += val,
                "Int" => out.int_val += val,
                "Life" => out.life += val,
                "Accuracy" => out.accuracy += val,
                "Ward" if !has_header_ward && resolved.armour_data.is_none() => out.runic_ward += val,
                "MaximumRage" => out.max_rage_add += val,
                "FireResist" => out.fire_res += val,
                "ColdResist" => out.cold_res += val,
                "LightningResist" => out.lightning_res += val,
                "ChaosResist" => out.chaos_res += val,
                "ElementalResist" => {
                    out.fire_res += val;
                    out.cold_res += val;
                    out.lightning_res += val;
                }
                "CritMultiplier" if !is_non_attack_scope => out.crit_multi_add_pct += val,
                "PhysicalMin" if !is_non_attack_scope => out.flat_phys_min += val,
                "PhysicalMax" if !is_non_attack_scope => out.flat_phys_max += val,
                "FireMin" if !is_non_attack_scope => out.flat_fire_min += val,
                "FireMax" if !is_non_attack_scope => out.flat_fire_max += val,
                "ColdMin" if !is_non_attack_scope => out.flat_cold_min += val,
                "ColdMax" if !is_non_attack_scope => out.flat_cold_max += val,
                "LightningMin" if !is_non_attack_scope => out.flat_lightning_min += val,
                "LightningMax" if !is_non_attack_scope => out.flat_lightning_max += val,
                "ChaosMin" if !is_non_attack_scope => out.flat_chaos_min += val,
                "ChaosMax" if !is_non_attack_scope => out.flat_chaos_max += val,
                "DamageGainAsFire" if !is_non_attack_scope => out.gain_as_extra_fire_pct += val,
                "DamageGainAsCold" if !is_non_attack_scope => out.gain_as_extra_cold_pct += val,
                "DamageGainAsLightning" if !is_non_attack_scope => out.gain_as_extra_light_pct += val,
                "DamageGainAsChaos" if !is_non_attack_scope => out.gain_as_extra_chaos_pct += val,
                "DamageGainAsRandom" | "DamageGainAsRandomElement" if !is_non_attack_scope => out.gain_as_extra_rand_pct += val,
                "DamageGainAsRandomElementPerSocketable" if !is_non_attack_scope => out.gain_as_extra_rand_per_rune_pct += val,
                "DamageGainAsElemental" if !is_non_attack_scope => {
                    out.gain_as_extra_fire_pct += val;
                    out.gain_as_extra_cold_pct += val;
                    out.gain_as_extra_light_pct += val;
                }
                "FinalityPerComboDuration" => {
                    out.finality_combo_lock = true;
                    if val > 0.0 {
                        out.finality_sec_per_combo = val;
                    }
                }
                "GuardPerComboExpended" => {
                    out.finality_guard_amount = out.finality_guard_amount.max(val);
                }
                _ => {}
            },
            ModKind::Inc if !is_non_attack_scope => match m.name.as_str() {
                "Damage" | "PhysicalDamage" if (m.flags.0 & !atk_mask.0) == 0 => out.inc_damage_pct += val,
                "ElementalDamage" if (m.flags.0 & !atk_mask.0) == 0 => out.inc_ele_damage_pct += val,
                "FireDamage" if (m.flags.0 & !atk_mask.0) == 0 => out.inc_fire_damage_pct += val,
                "ColdDamage" if (m.flags.0 & !atk_mask.0) == 0 => out.inc_cold_damage_pct += val,
                "LightningDamage" if (m.flags.0 & !atk_mask.0) == 0 => out.inc_light_damage_pct += val,
                "Speed" if m.flags.0 == 0 || m.flags.contains(ModFlags::ATTACK) => out.inc_attack_speed_pct += val,
                "CritChance" => out.inc_crit_chance_pct += val,
                "CritMultiplier" => out.crit_multi_inc_pct += val,
                _ => {}
            },
            ModKind::Override if !is_non_attack_scope && m.name.as_str() == "WeaponBaseCritChance" => {
                out.override_weapon_base_crit = Some(val);
            }
            _ => {}
        }
    }
}

/// Fallback matcher for Squire-specific unique mechanics whose wording is not parsed by `pob2-mods`.
fn apply_squire_special_line(raw_line: &str, out: &mut SquireSlotStats) -> bool {
    let clean = strip_line_prefixes(raw_line).trim();
    if clean.is_empty() {
        return false;
    }
    let lower = clean.to_ascii_lowercase();
    if lower.starts_with("bonded:") {
        return true;
    }
    if lower == "iron will" {
        out.iron_will = true;
        out.no_str_life = true;
        return true;
    }
    if lower.contains("strength provides no bonus to maximum life") {
        out.no_str_life = true;
        return true;
    }
    if lower.contains("increases and reductions to spell damage also apply to attacks") {
        out.spell_dmg_applies_to_attacks = true;
        return true;
    }
    if lower.contains("critical hit chance is lucky against parried enemies") {
        out.lucky_crit_vs_parried = true;
        return true;
    }
    if lower == "culling strike" {
        out.can_cull = true;
        return true;
    }
    if lower.contains("critical strikes have culling strike") || lower.contains("critical hits have culling strike") {
        out.crit_can_cull = true;
        return true;
    }
    if lower.contains("increased weapon damage per") && lower.contains("strength") {
        if let Some((pct, rest)) = take_first_num(&lower) {
            if let Some((per, _)) = take_first_num(rest) {
                if per > 0.0 {
                    out.pillar_str_pct_per_str += pct / per;
                    return true;
                }
            }
        }
        out.pillar_str_pct_per_str += 2.0;
        return true;
    }
    // Brutus' Lead Sprinkler: "5 to 10 Added Attack Fire Damage per 25 Strength"
    if lower.contains("fire damage") && lower.contains("per ") && lower.contains("strength") {
        let trimmed = lower.strip_prefix("adds ").unwrap_or(&lower);
        if let Some((lo, r1)) = take_first_num(trimmed) {
            if let Some(r2) = r1.trim_start().strip_prefix("to ") {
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
                    return true;
                }
            }
        }
    }
    // Gain % of Damage as Extra Fire/Cold/Lightning/Chaos/All/Random Element
    if lower.starts_with("gain ") && lower.contains("% of damage as extra ") {
        if let Some((pct, rest)) = take_first_num(&lower) {
            if rest.contains("as extra fire") {
                out.gain_as_extra_fire_pct += pct;
                return true;
            }
            if rest.contains("as extra cold") {
                out.gain_as_extra_cold_pct += pct;
                return true;
            }
            if rest.contains("as extra lightning") {
                out.gain_as_extra_light_pct += pct;
                return true;
            }
            if rest.contains("as extra chaos") {
                out.gain_as_extra_chaos_pct += pct;
                return true;
            }
            if rest.contains("of all elements") || rest.contains("of each element") {
                out.gain_as_extra_fire_pct += pct;
                out.gain_as_extra_cold_pct += pct;
                out.gain_as_extra_light_pct += pct;
                return true;
            }
            if rest.contains("random element") {
                out.gain_as_extra_rand_pct += pct;
                return true;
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
        return true;
    }
    if lower.starts_with("gain ") && lower.contains(" guard for ") && lower.contains("per combo") {
        if let Some((amt, _)) = take_first_num(&lower) {
            out.finality_guard_amount = out.finality_guard_amount.max(amt);
        }
        return true;
    }
    // Abyssus: "Every Rage also grants 1 to 4 Added Physical Damage to Melee Attacks"
    if lower.contains("every rage") && lower.contains("physical damage") {
        if let Some((lo, rest)) = take_first_num(&lower) {
            if let Some((hi, _)) = take_first_num(rest) {
                out.phys_per_rage_min += lo;
                out.phys_per_rage_max += hi;
                return true;
            }
        }
    }
    // The Master's Reach: "Eat a Soul when you Hit an enemy with an Open Weakness"
    if lower.contains("eat a soul when you hit") {
        out.has_soul_eater = true;
        return true;
    }
    // Squire Gloves/Boots Rage on Hit rune ("Gain 1 Rage on Melee Hit" / "Gain 1 Rage on Hit")
    if lower.contains("rage on melee hit") || lower.contains("rage on hit") {
        out.has_rage_on_hit = true;
        return true;
    }
    false
}

/// Lightweight text fallback used only when `game` or `parser` is `None` (packless unit tests
/// or unknown item bases).
fn apply_squire_fallback_line(raw_line: &str, is_weapon: bool, is_gloves: bool, has_weapon_headers: bool, out: &mut SquireSlotStats) {
    if apply_squire_special_line(raw_line, out) {
        return;
    }
    let clean = strip_line_prefixes(raw_line).trim();
    if clean.is_empty() {
        return;
    }
    let lower = clean.to_ascii_lowercase();

    if let Some((lo, hi, elem, to_attacks)) = parse_adds_damage(&lower) {
        let local_wep = is_weapon && !to_attacks;
        if local_wep && has_weapon_headers {
            return;
        }
        let (a, b) = match (local_wep, elem) {
            (true, "phys") => (&mut out.phys_min, &mut out.phys_max),
            (true, "fire") => (&mut out.fire_min, &mut out.fire_max),
            (true, "cold") => (&mut out.cold_min, &mut out.cold_max),
            (true, "lightning") => (&mut out.lightning_min, &mut out.lightning_max),
            (true, "chaos") => (&mut out.chaos_min, &mut out.chaos_max),
            (false, "phys") => (&mut out.flat_phys_min, &mut out.flat_phys_max),
            (false, "fire") => (&mut out.flat_fire_min, &mut out.flat_fire_max),
            (false, "cold") => (&mut out.flat_cold_min, &mut out.flat_cold_max),
            (false, "lightning") => (&mut out.flat_lightning_min, &mut out.flat_lightning_max),
            (false, "chaos") => (&mut out.flat_chaos_min, &mut out.flat_chaos_max),
            _ => return,
        };
        *a += lo;
        *b += hi;
        return;
    }

    let Some((val, rest_raw)) = take_first_num(&lower) else { return };
    let rest = rest_raw.trim();
    match rest {
        "to maximum rage" => out.max_rage_add += val,
        "to strength" => out.str_val += val,
        "to dexterity" => out.dex_val += val,
        "to intelligence" => out.int_val += val,
        "to all attributes" => { out.str_val += val; out.dex_val += val; out.int_val += val; }
        "to strength and dexterity" => { out.str_val += val; out.dex_val += val; }
        "to strength and intelligence" => { out.str_val += val; out.int_val += val; }
        "to dexterity and intelligence" => { out.dex_val += val; out.int_val += val; }
        "to maximum life" => out.life += val,
        "to maximum energy shield" => out.es = out.es.max(val),
        "to armour" => out.armour = out.armour.max(val),
        "to evasion rating" => out.evasion = out.evasion.max(val),
        "to maximum runic ward" | "to runic ward" => out.runic_ward = out.runic_ward.max(val),
        "to accuracy rating" => out.accuracy += val,
        "to level of all melee skills" | "to level of all attack skills" if is_weapon || is_gloves => {
            out.melee_skill_levels += round0(val) as i32;
        }
        _ => if let Some(pct_tail) = rest.strip_prefix('%').map(str::trim) {
            match pct_tail {
                "to fire resistance" => out.fire_res += val,
                "to cold resistance" => out.cold_res += val,
                "to lightning resistance" => out.lightning_res += val,
                "to chaos resistance" => out.chaos_res += val,
                "to all elemental resistances" => { out.fire_res += val; out.cold_res += val; out.lightning_res += val; }
                "to fire and cold resistances" => { out.fire_res += val; out.cold_res += val; }
                "to fire and lightning resistances" => { out.fire_res += val; out.lightning_res += val; }
                "to cold and lightning resistances" => { out.cold_res += val; out.lightning_res += val; }
                "increased attack speed" if !is_weapon => out.inc_attack_speed_pct += val,
                "reduced attack speed" if !is_weapon => out.inc_attack_speed_pct -= val,
                "increased critical hit chance" | "increased critical strike chance" if !is_weapon => out.inc_crit_chance_pct += val,
                "reduced critical hit chance" | "reduced critical strike chance" if !is_weapon => out.inc_crit_chance_pct -= val,
                "to critical damage bonus" | "to critical strike multiplier" => out.crit_multi_add_pct += val,
                "increased critical damage bonus" => out.crit_multi_inc_pct += val,
                "increased physical damage" if !is_weapon => out.inc_damage_pct += val,
                "increased damage" | "increased attack damage" | "increased melee damage" => out.inc_damage_pct += val,
                "increased elemental damage with attacks" | "increased elemental damage" => out.inc_ele_damage_pct += val,
                _ => {}
            }
        },
    }
}

/// Extract deterministic stats from one Squire [`Item`] (supports both `squire-gear/1` formatted
/// tooltip items and raw PoE2 clipboard / PoB2 items).
///
/// When `game` and `parser` are supplied (the normal calculation pipeline), local weapon/armour/rune
/// math and standard item modifiers delegate to the shared player [`crate::item::parse_item`] /
/// [`ResolvedItem`] pipeline so there is zero duplicated weapon, armour, quality, or rune arithmetic.
pub fn parse_squire_item(game: Option<&GameData>, parser: Option<&ModParser>, slot: &str, item: &Item) -> SquireSlotStats {
    let is_weapon = slot == "Weapon 1" || slot == "Weapon 2";
    let is_gloves = slot == "Gloves";
    let mut out = SquireSlotStats {
        name: item.display_name(),
        base_name: item.base_name.clone(),
        corrupted: item.flags.corrupted,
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

    let headers = TooltipHeaders::parse(item.raw.as_deref());
    let has_rune_section = item.mods.iter().any(|m| m.section == ModSection::Rune);

    // Primary path: delegate weapon/armour/rune local math & global mod parsing to the shared
    // player `crate::item::parse_item` + `ParsedItem::resolve` pipeline.
    if let (Some(game), Some(parser)) = (game, parser) {
        // Count socketed `Rune`-kind augments (used by `Emergent Possibility`) across both
        // standard items and `squire-gear/1` snapshots before any baked-rune stripping.
        let sock_cap = (item.rune_sockets as usize).max(item.runes.len());
        out.socketed_rune_count = item
            .runes
            .iter()
            .take(sock_cap)
            .filter(|r| {
                let rn = r.name.trim();
                !rn.is_empty()
                    && rn != "None"
                    && game
                        .rune(rn)
                        .is_some_and(|entries| entries.values().any(|e| e.kind.eq_ignore_ascii_case("Rune")))
            })
            .count() as u32;

        // `squire-gear/1` JSON items tagged with `squireGearBakedRunes="true"` already baked their
        // socketed rune bonuses into explicit lines & tooltip headers; strip `runes` ONLY on that
        // untouched snapshot (`item.raw.is_some() && !has_rune_section`) so `parse_item` never
        // double-counts them, while edited items (`ReplaceRune` clears `raw`) and all standard
        // PoB2 / Trade2 clipboard items resolve all socketed `Rune:` lines natively.
        let baked_squire_runes = item.raw.is_some()
            && !has_rune_section
            && item.xml_extra.get("squireGearBakedRunes").map(String::as_str) == Some("true");
        let item_for_resolve: Cow<'_, Item> = if baked_squire_runes && !item.runes.is_empty() {
            let mut stripped = item.clone();
            stripped.runes.clear();
            stripped.rune_sockets = 0;
            Cow::Owned(stripped)
        } else {
            Cow::Borrowed(item)
        };

        if let Ok(parsed) = crate::item::parse_item(game, parser, &item_for_resolve, 100) {
            let slot_num = match slot {
                "Weapon 1" => Some(1),
                "Weapon 2" => Some(2),
                _ => None,
            };
            // Squire gear never receives player's Wisdom of the Maji `Bonded:` lines.
            let resolved = parsed.resolve(slot_num, false);

            if is_weapon {
                if let Some(wd) = &resolved.weapon_data {
                    out.phys_min = wd.get("PhysicalMin").unwrap_or(0.0);
                    out.phys_max = wd.get("PhysicalMax").unwrap_or(0.0);
                    out.fire_min = wd.get("FireMin").unwrap_or(0.0);
                    out.fire_max = wd.get("FireMax").unwrap_or(0.0);
                    out.cold_min = wd.get("ColdMin").unwrap_or(0.0);
                    out.cold_max = wd.get("ColdMax").unwrap_or(0.0);
                    out.lightning_min = wd.get("LightningMin").unwrap_or(0.0);
                    out.lightning_max = wd.get("LightningMax").unwrap_or(0.0);
                    out.chaos_min = wd.get("ChaosMin").unwrap_or(0.0);
                    out.chaos_max = wd.get("ChaosMax").unwrap_or(0.0);
                    out.aps = wd.attack_rate;
                    out.crit_chance = wd.crit_chance;
                    out.has_crit_chance = true;
                }
                headers.apply_weapon_overrides(&mut out);
            } else if let Some(ad) = &resolved.armour_data {
                out.armour = ad.armour;
                out.evasion = ad.evasion;
                out.es = ad.energy_shield;
                out.runic_ward = ad.ward;
            }
            headers.apply_armour_overrides(is_weapon, &mut out);

            apply_resolved_squire_mods(&resolved, is_weapon, is_gloves, headers.runic_ward.is_some(), &mut out);

            // Clean fallback for any Squire-specific unique line not parsed by `pob2-mods`,
            // or Rage-scaled Abyssus lines if parsed to an unrecognized tag form.
            for line in &parsed.lines {
                if !line.applied || (out.phys_per_rage_max == 0.0 && line.text().to_ascii_lowercase().contains("every rage")) {
                    apply_squire_special_line(line.text(), &mut out);
                }
            }

            if title_l == "pillar of the caged god" && out.pillar_str_pct_per_str > 2.0 {
                out.pillar_str_pct_per_str = 2.0;
            }
            if out.finality_combo_lock && out.finality_sec_per_combo <= 0.0 {
                out.finality_sec_per_combo = 0.5;
            }
            return out;
        }
    }

    // Lightweight fallback path when `game` or `parser` is `None` (packless unit tests) or the
    // item base is unknown to the pack.
    headers.apply_weapon_overrides(&mut out);
    headers.apply_armour_overrides(is_weapon, &mut out);
    for m in &item.mods {
        if item.raw.is_none() && m.section == ModSection::Rune {
            continue;
        }
        apply_squire_fallback_line(&m.text, is_weapon, is_gloves, headers.has_weapon_headers, &mut out);
    }
    if title_l == "pillar of the caged god" && out.pillar_str_pct_per_str > 2.0 {
        out.pillar_str_pct_per_str = 2.0;
    }
    if out.finality_combo_lock && out.finality_sec_per_combo <= 0.0 {
        out.finality_sec_per_combo = 0.5;
    }
    out
}

/// Resolve all Squire slots from `doc.squire_item_set()`, or synthesize [`default_squire_gear`].
pub fn extract_squire_gear(game: &GameData, parser: Option<&ModParser>, doc: Option<&BuildDoc>) -> SquireGear {
    let Some(doc) = doc else {
        return default_squire_gear();
    };
    let Some(set) = doc.squire_item_set() else {
        return default_squire_gear();
    };
    let slot_stats = |slot_name: &str| -> Option<SquireSlotStats> {
        let id = set.slot(slot_name).filter(|&id| id != 0)?;
        let item = doc.items.get(&id)?;
        Some(parse_squire_item(Some(game), parser, slot_name, item))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_squire_items_extracts_unique_and_rare_stats_without_double_counting() {
        let duality = pob2_model::itemtext::parse(
            1,
            "Rarity: UNIQUE\nDuality\nRunemastered Warding Quarterstaff\nQuality: 20\nRunic Ward: 49\nPhysical Damage: 387-639\nElemental Damage: 12-24\nCritical Hit Chance: 10%\nAttacks per Second: 1.58\nSockets: S S S\nRune: Greater Iron Rune\nRune: Greater Iron Rune\nRune: Greater Iron Rune\nImplicits: 0\n+49 to maximum Runic Ward\n+20% to Critical Damage Bonus\n10% increased Weapon Damage per 5 Strength\nGain Finality for 0.5 seconds per Combo expended when using Skills\nGain 752 Guard for 0.5 seconds per Combo expended when using Skills",
        );
        let w = parse_squire_item(None, None, "Weapon 1", &duality);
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
        let g = parse_squire_item(None, None, "Gloves", &gloves);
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
        let b = parse_squire_item(None, None, "Weapon 2", &brutus);
        assert_eq!(b.str_val, 25.0);
        assert_eq!((b.fire_per_str_min, b.fire_per_str_max, b.fire_per_str_step), (6.0, 12.0, 25.0));
        assert_eq!((b.gain_as_extra_fire_pct, b.gain_as_extra_cold_pct, b.gain_as_extra_light_pct), (5.0, 5.0, 5.0));
        assert_eq!(super::super::canonical_squire_slot("Weapon 2"), Some("Weapon 2"));
    }

    #[test]
    fn parse_squire_weapon_respects_zero_crit_attack_skills_single_ele_and_wed() {
        // Dreaming Quarterstaff (0% base crit) + single-element Fire Damage header + Perfect Essence of Battle (+3 Attack Skills) + WED
        let dreaming = pob2_model::itemtext::parse(
            4,
            "Rarity: RARE\nViper Pole\nDreaming Quarterstaff\nQuality: 20\nPhysical Damage: 319-446\nFire Damage: 84-122\nCold Damage: 10-20\nLightning Damage: 5-150\nCritical Hit Chance: 0%\nAttacks per Second: 1.40\nImplicits: 0\n+3 to Level of all Attack Skills\n55% increased Elemental Damage with Attacks\nGain 20% of Damage as Extra Damage of a random Element",
        );
        let d = parse_squire_item(None, None, "Weapon 1", &dreaming);
        assert!(d.has_crit_chance);
        assert_eq!(d.crit_chance, 0.0);
        assert_eq!((d.fire_min, d.fire_max), (84.0, 122.0));
        assert_eq!((d.cold_min, d.cold_max), (10.0, 20.0));
        assert_eq!((d.lightning_min, d.lightning_max), (5.0, 150.0));
        assert_eq!(d.melee_skill_levels, 3);
        assert_eq!(d.inc_ele_damage_pct, 55.0);
        assert_eq!(d.gain_as_extra_rand_pct, 20.0);
    }

    #[test]
    fn parse_squire_abyssus_masters_reach_and_glove_rage_on_hit() {
        let abyssus = pob2_model::itemtext::parse(
            5,
            "Rarity: UNIQUE\nAbyssus\nEzomyte Burgonet\nImplicits: 0\n+40% to Critical Damage Bonus\nEvery Rage also grants 1 to 4 Added Physical Damage to Melee Attacks\n+4 to maximum Rage",
        );
        let a = parse_squire_item(None, None, "Helmet", &abyssus);
        assert_eq!((a.phys_per_rage_min, a.phys_per_rage_max), (1.0, 4.0));
        assert_eq!(a.max_rage_add, 4.0);
        assert_eq!(a.crit_multi_add_pct, 40.0);

        let reach = pob2_model::itemtext::parse(
            6,
            "Rarity: UNIQUE\nThe Master's Reach\nTethering Bands\nImplicits: 0\nEat a Soul when you Hit an enemy with an Open Weakness",
        );
        let r = parse_squire_item(None, None, "Gloves", &reach);
        assert!(r.has_soul_eater);

        let rage_gloves = pob2_model::itemtext::parse(
            7,
            "Rarity: RARE\nRage Palm\nBound Cuffs\nImplicits: 0\nGain 1 Rage on Melee Hit\n+2 to Level of all Melee Skills",
        );
        let g = parse_squire_item(None, None, "Gloves", &rage_gloves);
        assert!(g.has_rage_on_hit);
        assert_eq!(g.melee_skill_levels, 2);
    }
}
