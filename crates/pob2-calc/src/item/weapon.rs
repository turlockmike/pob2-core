//! `calcLocal` consumption, mod scaling, local weapon/armour/flask/charm stat resolution, and per-slot item building.

use std::borrow::Cow;
use std::collections::BTreeMap;

use pob2_mods::lit::Lit;
use pob2_mods::round::{round, round0};
use pob2_mods::{KeywordFlags, ListPayload, Mod, ModDB, ModFlags, ModKind, ModValue, Tag, TagKind};

use super::{
    ArmourData, CharmData, FlaskData, ParsedItem, ResolvedItem,
    WeaponData, DMG_LOCAL, DMG_MAX, DMG_MIN, DMG_TYPES,
};

/// `calcLocal` match rule: name, type, exact flags, no keyword flags, no tag but `InSlot`.
// @spec CAP-05#6.2, CAP-03#6.4
fn is_local_match(m: &Mod, name: &str, kind: &ModKind, flags: u64) -> bool {
    m.name == name
        && m.kind == *kind
        && m.flags.0 == flags
        && m.keyword_flags.0 == 0
        && m.tags.first().is_none_or(|t| t.kind == Some(TagKind::InSlot))
}

/// `calcLocal(modList, name, type, flags)` for BASE / INC: sum and remove.
// @spec CAP-05#6.2
pub fn calc_local(list: &mut Vec<Mod>, name: &str, kind: ModKind, flags: u64) -> f64 {
    let mut result = 0.0;
    list.retain(|m| {
        if is_local_match(m, name, &kind, flags) {
            result += m.number().unwrap_or(0.0);
            false
        } else {
            true
        }
    });
    result
}

/// `calcLocal(…, "MORE", …)`: product of `(100 + v) / 100`, removed.
// @spec CAP-05#6.2
pub fn calc_local_more(list: &mut Vec<Mod>, name: &str, flags: u64) -> f64 {
    let mut result = 1.0;
    list.retain(|m| {
        if is_local_match(m, name, &ModKind::More, flags) {
            result *= (100.0 + m.number().unwrap_or(0.0)) / 100.0;
            false
        } else {
            true
        }
    });
    result
}

/// `calcLocal(…, "FLAG", …)`: any truthy flag, removed.
// @spec CAP-05#6.2
pub fn calc_local_flag(list: &mut Vec<Mod>, name: &str) -> bool {
    let mut result = false;
    list.retain(|m| {
        if is_local_match(m, name, &ModKind::Flag, 0) {
            result = result || m.value.truthy();
            false
        } else {
            true
        }
    });
    result
}

/// `calcLocal(…, "FLAG", …)` read on a throw-away copy of `list`: any truthy matching flag.
// @spec CAP-05#6.2
pub fn has_local_flag(list: &[Mod], name: &str) -> bool {
    list.iter().any(|m| is_local_match(m, name, &ModKind::Flag, 0) && m.value.truthy())
}

/// `ScaleAddMod(mod, scale)` result for one mod (PoB2 scaled-insertion rounding).
// @spec CAP-05#6.3, CAP-03#5
pub fn scale_mod(m: &Mod, scale: f64) -> Mod {
    scale_mods(std::slice::from_ref(m), scale).pop().unwrap_or_else(|| m.clone())
}

/// `ScaleAddList(list, scale)` into a fresh list: one `ModDB::scaled_insert` for the whole list,
/// read back in the input order (scaling never renames a mod, so the `n`-th mod named `x` in
/// the input is the `n`-th entry of the DB's `x` bucket).
// @spec CAP-05#6.3, CAP-05#6.1.6, CAP-03#5
pub fn scale_mods(list: &[Mod], scale: f64) -> Vec<Mod> {
    if list.is_empty() {
        return Vec::new();
    }
    let mut db = ModDB::new();
    db.scaled_insert(list, scale, None);
    let mut cursor: BTreeMap<&str, usize> = BTreeMap::new();
    list.iter()
        .map(|m| {
            let i = cursor.entry(m.name.as_str()).or_insert(0);
            let out = db.mods(&m.name).get(*i).cloned().unwrap_or_else(|| m.clone());
            *i += 1;
            out
        })
        .collect()
}

/// `{key, value}` payloads of `<name>` LIST mods in a list (`modList:List(nil, name)`).
// @spec CAP-05#6.2
fn list_payloads<'a>(list: impl IntoIterator<Item = &'a Mod>, name: &str) -> Vec<(String, ModValue)> {
    let mut out = Vec::new();
    for m in list.into_iter().filter(|m| m.name == name && m.kind == ModKind::List && m.tags.is_empty()) {
        if let ModValue::List(ListPayload::Custom(t)) = &m.value {
            if let Some(k) = t.get("key").and_then(Lit::as_str) {
                let v = match t.get("value") {
                    Some(Lit::Num(n)) => ModValue::Number(*n),
                    Some(Lit::Bool(b)) => ModValue::Bool(*b),
                    Some(Lit::Str(s)) => ModValue::Str(s.clone()),
                    _ => ModValue::Nil,
                };
                out.push((k.to_string(), v));
            }
        }
    }
    out
}

/// Substitute `{SlotName}` / `{Hand}` / `{OtherSlotNum}` in string tag parameters.
// @spec CAP-05#6.2
fn substitute_templates(tag: &mut Tag, slot_name: &str, slot_num: Option<u32>) {
    for v in tag.params.values_mut() {
        if let Lit::Str(s) = v {
            if s.contains('{') {
                *s = s
                    .replace("{SlotName}", slot_name)
                    .replace("{Hand}", if slot_num == Some(1) { "MainHand" } else { "OffHand" })
                    .replace("{OtherSlotNum}", if slot_num == Some(1) { "2" } else { "1" });
            }
        }
    }
}

/// Every stat name `build_for_slot` reads through `calcLocal`.
// @spec CAP-05#6.2
pub(super) fn is_local_name(name: &str) -> bool {
    matches!(
        name,
        "Quality" | "Spirit" | "CharmLimit" | "Speed" | "AlternateQualityLocalAttackSpeedPer8Quality" | "WeaponRange" | "WeaponRangeMetre"
            | "AlternateQualityLocalWeaponRangePer10Quality" | "ReloadSpeed" | "LocalElementalDamage" | "PhysicalMin" | "PhysicalMax" | "LightningMin"
            | "LightningMax" | "ColdMin" | "ColdMax" | "FireMin" | "FireMax" | "ChaosMin" | "ChaosMax" | "PhysicalDamage" | "AlternateQualityWeapon"
            | "LocalPhysicalDamage" | "LocalLightningDamage" | "LocalColdDamage" | "LocalFireDamage" | "LocalChaosDamage" | "CritChance"
            | "AlternateQualityLocalCritChancePer4Quality" | "Armour" | "ArmourAndEvasion" | "Evasion" | "EvasionAndEnergyShield" | "EnergyShield"
            | "ArmourAndEnergyShield" | "Ward" | "EvasionPerLevel" | "EnergyShieldPerLevel" | "WardPerLevel" | "Defences" | "AlternateQualityArmour"
            | "BlockChance" | "Duration" | "FlaskInstantRecovery" | "FlaskRecovery" | "FlaskRecoveryRate" | "FlaskAdditionalLifeRecovery"
            | "FlaskCharges" | "FlaskChargesUsed" | "FlaskChargesGenerated" | "FlaskChargesGained" | "FlaskChargeRecovery" | "FlaskEffect"
            | "LocalEffect" | "CharmEffect"
    )
}

/// A slot's mod list split once into `calcLocal` candidates (a local stat name, no keyword
/// flags, no tag but `InSlot`, a numeric / flag type) and everything else, each mod keeping its
/// input position: every `calcLocal` read scans only the short candidate slice with the same
/// order and arithmetic as a scan of the whole list, and `into_vec` restores the input order.
/// Mods are borrowed from the parsed item until they survive into the resolved list.
#[derive(Default)]
pub(super) struct LocalSplit<'a> {
    local: Vec<(usize, Cow<'a, Mod>)>,
    global: Vec<Cow<'a, Mod>>,
    global_idx: Vec<usize>,
    next: usize,
}

impl<'a> LocalSplit<'a> {
    /// Append a mod (classified once).
    // @spec CAP-05#6.2
    pub(super) fn push(&mut self, m: Cow<'a, Mod>) {
        let i = self.next;
        self.next += 1;
        let candidate = is_local_name(&m.name)
            && matches!(m.kind, ModKind::Base | ModKind::Inc | ModKind::More | ModKind::Flag)
            && m.keyword_flags.0 == 0
            && m.tags.first().is_none_or(|t| t.kind == Some(TagKind::InSlot));
        if candidate {
            self.local.push((i, m));
        } else {
            self.global.push(m);
            self.global_idx.push(i);
        }
    }

    /// Non-candidate mods in input order (LIST payload reads).
    // @spec CAP-05#6.2
    pub(super) fn global_mods(&self) -> impl Iterator<Item = &Mod> + '_ {
        self.global.iter().map(|m| &**m)
    }

    /// Remove every mod matching `calcLocal(name, kind, flags)`, visiting each in input order.
    // @spec CAP-05#6.2
    fn consume(&mut self, name: &str, kind: ModKind, flags: u64, mut visit: impl FnMut(&Mod)) {
        self.local.retain(|(_, m)| {
            if is_local_match(m, name, &kind, flags) {
                visit(m);
                false
            } else {
                true
            }
        });
        if !is_local_name(name) {
            // Only a name missing from `is_local_name` can sit in the non-candidate part.
            debug_assert!(false, "calcLocal stat {name:?} is missing from is_local_name");
            let mut j = 0;
            while j < self.global.len() {
                if is_local_match(&self.global[j], name, &kind, flags) {
                    visit(&self.global[j]);
                    self.global.remove(j);
                    self.global_idx.remove(j);
                } else {
                    j += 1;
                }
            }
        }
    }

    /// `calcLocal` for BASE / INC: sum and remove.
    // @spec CAP-05#6.2
    pub(super) fn calc(&mut self, name: &str, kind: ModKind, flags: u64) -> f64 {
        let mut result = 0.0;
        self.consume(name, kind, flags, |m| result += m.number().unwrap_or(0.0));
        result
    }

    /// `calcLocal(…, "MORE", …)`: product of `(100 + v) / 100`, removed.
    // @spec CAP-05#6.2
    pub(super) fn more(&mut self, name: &str, flags: u64) -> f64 {
        let mut result = 1.0;
        self.consume(name, ModKind::More, flags, |m| result *= (100.0 + m.number().unwrap_or(0.0)) / 100.0);
        result
    }

    /// The remaining mods in input order (pushed mods last, in push order).
    // @spec CAP-05#6.2
    pub(super) fn into_vec(self) -> Vec<Mod> {
        let mut out = Vec::with_capacity(self.local.len() + self.global.len());
        let mut local = self.local.into_iter().peekable();
        for (i, m) in self.global_idx.into_iter().zip(self.global) {
            while let Some((_, l)) = local.next_if(|(li, _)| *li < i) {
                out.push(l.into_owned());
            }
            out.push(m.into_owned());
        }
        out.extend(local.map(|(_, l)| l.into_owned()));
        out
    }
}

/// `BuildModListForSlotNum(baseList, slotNum)`.
// @spec CAP-05#6.2, CAP-05#6.5, CAP-05#6.6, CAP-05#4.4
#[allow(dead_code)]
pub(super) fn build_for_slot<'a>(p: &'a ParsedItem, base_list: impl Iterator<Item = &'a Mod>, slot_num: Option<u32>) -> ResolvedItem {
    build_for_slot_with_cap(p, base_list, slot_num, None)
}

pub(super) fn build_for_slot_with_cap<'a>(p: &'a ParsedItem, base_list: impl Iterator<Item = &'a Mod>, slot_num: Option<u32>, quality_cap: Option<f64>) -> ResolvedItem {
    let mut slot_name = p.primary_slot();
    if slot_num == Some(2) {
        slot_name = slot_name.replacen('1', "2", 1);
    }
    let mut list = LocalSplit::default();
    for m in base_list {
        if m.tags.iter().any(|t| matches!(t.kind, Some(TagKind::SlotNumber) | Some(TagKind::InSlot)) && t.num("num") != slot_num.map(f64::from)) {
            continue;
        }
        // Copied only when a tag parameter holds a template to substitute.
        if m.tags.iter().any(|t| t.params.values().any(|v| matches!(v, Lit::Str(s) if s.contains('{')))) {
            let mut m = m.clone();
            for t in &mut m.tags {
                substitute_templates(t, &slot_name, slot_num);
            }
            list.push(Cow::Owned(m));
        } else {
            list.push(Cow::Borrowed(m));
        }
    }
    let mut quality = p.quality;
    let crafted = list.calc("Quality", ModKind::Base, 0);
    if crafted != 0.0 {
        quality = Some(quality.unwrap_or(0.0) + crafted);
    }
    if let Some(cap) = quality_cap {
        quality = quality.map(|v| v.min(cap));
    }
    if let Some(q) = quality {
        let mut m = Mod::num(&format!("Multiplier:QualityOn{slot_name}"), ModKind::Base, q);
        m.source_label = Some("Quality".into());
        list.push(Cow::Owned(m));
    }
    let q = quality.unwrap_or(0.0);
    let base = &p.base;
    let spirit_value = base.spirit.map(|s| {
        let sb = s + list.calc("Spirit", ModKind::Base, 0);
        let si = list.calc("Spirit", ModKind::Inc, 0);
        round0(sb * (1.0 + si / 100.0))
    });
    let charm_limit = base.charm_limit.map(|c| c + list.calc("CharmLimit", ModKind::Base, 0));
    let (mut weapon_data, mut armour_data, mut flask_data, mut charm_data) = (None, None, None, None);
    let mut hand_tag: Option<&str> = None;
    if let Some(w) = &base.weapon {
        let mut wd = WeaponData { weapon_type: base.item_type.clone(), name: p.name.clone(), ..Default::default() };
        wd.attack_speed_inc = list.calc("Speed", ModKind::Inc, ModFlags::ATTACK.0) + libm::floor(q / 8.0 * list.calc("AlternateQualityLocalAttackSpeedPer8Quality", ModKind::Inc, 0));
        wd.attack_rate = round(w.attack_rate_base * (1.0 + wd.attack_speed_inc / 100.0), 2);
        wd.range_bonus = list.calc("WeaponRange", ModKind::Base, 0) + 10.0 * list.calc("WeaponRangeMetre", ModKind::Base, 0) + libm::floor(q / 10.0 * list.calc("AlternateQualityLocalWeaponRangePer10Quality", ModKind::Base, 0));
        wd.range = w.range + wd.range_bonus;
        if let Some(rt) = w.reload_time_base {
            let inc = list.calc("ReloadSpeed", ModKind::Inc, ModFlags::ATTACK.0) + wd.attack_speed_inc;
            wd.reload_speed_inc = Some(inc);
            wd.reload_time = Some(round(rt / (1.0 + inc / 100.0), 2));
        }
        let local_inc_ele = list.calc("LocalElementalDamage", ModKind::Inc, 0);
        for (ti, t) in DMG_TYPES.into_iter().enumerate() {
            let (min_key, max_key) = (DMG_MIN[ti], DMG_MAX[ti]);
            let mut min = w.damage.get(min_key).copied().unwrap_or(0.0) + list.calc(min_key, ModKind::Base, 0);
            let mut max = w.damage.get(max_key).copied().unwrap_or(0.0) + list.calc(max_key, ModKind::Base, 0);
            if t == "Physical" {
                let phys_inc = list.calc("PhysicalDamage", ModKind::Inc, 0);
                let q_scalar = if list.calc("AlternateQualityWeapon", ModKind::Base, 0) > 0.0 { 0.0 } else { q };
                min = round0(min * (1.0 + phys_inc / 100.0) * (1.0 + q_scalar / 100.0));
                max = round0(max * (1.0 + phys_inc / 100.0) * (1.0 + q_scalar / 100.0));
            } else if t != "Chaos" {
                let inc = list.calc(DMG_LOCAL[ti], ModKind::Inc, 0) + local_inc_ele;
                min = round0(min * (1.0 + inc / 100.0));
                max = round0(max * (1.0 + inc / 100.0));
            }
            if min > 0.0 && max > 0.0 {
                wd.damage.insert(min_key.to_string(), min);
                wd.damage.insert(max_key.to_string(), max);
                let dps = (min + max) / 2.0 * wd.attack_rate;
                wd.dps.insert(t.to_string(), dps);
                if t != "Physical" && t != "Chaos" {
                    wd.elemental_dps = Some(wd.elemental_dps.unwrap_or(0.0) + dps);
                }
            }
        }
        let crit_base = w.crit_chance_base + list.calc("CritChance", ModKind::Base, 0);
        let crit_inc = list.calc("CritChance", ModKind::Inc, 0) + libm::floor(q / 4.0 * list.calc("AlternateQualityLocalCritChancePer4Quality", ModKind::Inc, 0));
        wd.crit_chance = round(crit_base * (1.0 + crit_inc / 100.0), 2);
        for (k, v) in list_payloads(list.global_mods(), "WeaponData") {
            wd.extra.insert(k, v);
        }
        hand_tag = Some(if slot_num == Some(1) { "MainHandAttack" } else { "OffHandAttack" });
        wd.total_dps = DMG_TYPES.iter().map(|t| wd.dps.get(*t).copied().unwrap_or(0.0)).sum();
        weapon_data = Some(wd);
    } else if let Some(a) = &base.armour {
        let armour_base = list.calc("Armour", ModKind::Base, 0) + a.armour;
        let ae_base = list.calc("ArmourAndEvasion", ModKind::Base, 0);
        let evasion_base = list.calc("Evasion", ModKind::Base, 0) + a.evasion;
        let ees_base = list.calc("EvasionAndEnergyShield", ModKind::Base, 0);
        let es_base = list.calc("EnergyShield", ModKind::Base, 0) + a.energy_shield;
        let aes_base = list.calc("ArmourAndEnergyShield", ModKind::Base, 0);
        let ward_base = list.calc("Ward", ModKind::Base, 0) + a.ward;
        let evasion_pl = list.calc("EvasionPerLevel", ModKind::Base, 0);
        let es_pl = list.calc("EnergyShieldPerLevel", ModKind::Base, 0);
        let ward_pl = list.calc("WardPerLevel", ModKind::Base, 0);
        let armour_inc = list.calc("Armour", ModKind::Inc, 0);
        let ae_inc = list.calc("ArmourAndEvasion", ModKind::Inc, 0);
        let evasion_inc = list.calc("Evasion", ModKind::Inc, 0);
        let ees_inc = list.calc("EvasionAndEnergyShield", ModKind::Inc, 0);
        let es_inc = list.calc("EnergyShield", ModKind::Inc, 0);
        let ward_inc = list.calc("Ward", ModKind::Inc, 0);
        let aes_inc = list.calc("ArmourAndEnergyShield", ModKind::Inc, 0);
        let def_inc = list.calc("Defences", ModKind::Inc, 0);
        let q_scalar = if list.calc("AlternateQualityArmour", ModKind::Base, 0) > 0.0 { 0.0 } else { q };
        let qm = 1.0 + q_scalar / 100.0;
        let mut ad = ArmourData {
            armour_base: a.armour,
            armour: round0((armour_base + ae_base + aes_base) * (1.0 + (armour_inc + ae_inc + aes_inc + def_inc) / 100.0) * qm),
            evasion_base: a.evasion,
            evasion: round0((evasion_base + ae_base + ees_base) * (1.0 + (evasion_inc + ae_inc + ees_inc + def_inc) / 100.0) * qm),
            energy_shield_base: a.energy_shield,
            energy_shield: round0((es_base + ees_base + aes_base) * (1.0 + (es_inc + aes_inc + ees_inc + def_inc) / 100.0) * qm),
            ward_base: a.ward,
            ward: round0(ward_base * (1.0 + (ward_inc + def_inc) / 100.0) * qm),
            evasion_per_level: evasion_pl * (1.0 + (evasion_inc + ae_inc + ees_inc + def_inc) / 100.0) * qm,
            energy_shield_per_level: es_pl * (1.0 + (es_inc + aes_inc + ees_inc + def_inc) / 100.0) * qm,
            ward_per_level: ward_pl * (1.0 + (ward_inc + def_inc) / 100.0) * qm,
            block_chance: None,
        };
        if let Some(b) = a.block_chance {
            let flat = list.calc("BlockChance", ModKind::Base, 0);
            let inc = list.calc("BlockChance", ModKind::Inc, 0);
            ad.block_chance = Some(libm::floor((b + flat) * (1.0 + inc / 100.0)));
        }
        if let Some(pen) = a.movement_penalty {
            let mut m = Mod::num("MovementSpeed", ModKind::Base, -pen).tag(Tag::condition("IgnoreMovementPenalties").with("neg", true));
            m.source_label = Some(p.mod_source.clone());
            list.push(Cow::Owned(m));
        }
        for (k, v) in list_payloads(list.global_mods(), "ArmourData") {
            if let Some(n) = v.as_f64() {
                ad.set(&k, n);
            }
        }
        armour_data = Some(ad);
    } else if let Some(f) = &base.flask {
        let dur_inc = list.calc("Duration", ModKind::Inc, 0);
        let dur_more = list.more("Duration", 0);
        let mut fd = FlaskData::default();
        if f.life.is_some() || f.mana.is_some() {
            fd.instant_perc = list.calc("FlaskInstantRecovery", ModKind::Base, 0);
            let recovery_mod = 1.0 + list.calc("FlaskRecovery", ModKind::Inc, 0) / 100.0;
            let rate_mod = 1.0 + list.calc("FlaskRecoveryRate", ModKind::Inc, 0) / 100.0;
            fd.duration = round(f.duration * (1.0 + dur_inc / 100.0) / rate_mod * dur_more, 1);
            if let Some(life) = f.life {
                let lb = life * (1.0 + q / 100.0) * recovery_mod;
                fd.life_base = Some(lb);
                fd.life_instant = lb * fd.instant_perc / 100.0;
                fd.life_gradual = lb * (1.0 - fd.instant_perc / 100.0);
                fd.life_total = fd.life_instant + fd.life_gradual;
                fd.life_additional = list.calc("FlaskAdditionalLifeRecovery", ModKind::Base, 0);
                fd.life_effect_not_removed = has_local_flag(&p.base_list, "LifeFlaskEffectNotRemoved");
            }
            if let Some(mana) = f.mana {
                let mb = mana * (1.0 + q / 100.0) * recovery_mod;
                fd.mana_base = Some(mb);
                fd.mana_instant = mb * fd.instant_perc / 100.0;
                fd.mana_gradual = mb * (1.0 - fd.instant_perc / 100.0);
                fd.mana_total = fd.mana_instant + fd.mana_gradual;
                fd.mana_effect_not_removed = has_local_flag(&p.base_list, "ManaFlaskEffectNotRemoved");
            }
        }
        fd.charges_max = (f.charges_max + list.calc("FlaskCharges", ModKind::Base, 0)) * (1.0 + list.calc("FlaskCharges", ModKind::Inc, 0) / 100.0);
        fd.charges_used = libm::floor(f.charges_used * (1.0 + list.calc("FlaskChargesUsed", ModKind::Inc, 0) / 100.0));
        fd.gain_base = list.calc("FlaskChargesGenerated", ModKind::Base, 0);
        fd.gain_inc = list.calc("FlaskChargesGained", ModKind::Inc, 0);
        fd.gain_mod = 1.0 + list.calc("FlaskChargeRecovery", ModKind::Inc, 0) / 100.0;
        fd.effect_inc = list.calc("FlaskEffect", ModKind::Inc, 0) + list.calc("LocalEffect", ModKind::Inc, 0);
        flask_data = Some(fd);
    } else if let Some(c) = &base.charm {
        let dur_inc = list.calc("Duration", ModKind::Inc, 0);
        let dur_more = list.more("Duration", 0);
        let cd = CharmData {
            duration: round(c.duration * (1.0 + dur_inc / 100.0) * (1.0 + q / 100.0) * dur_more, 1),
            charges_max: (c.charges_max + list.calc("FlaskCharges", ModKind::Base, 0)) * (1.0 + list.calc("FlaskCharges", ModKind::Inc, 0) / 100.0),
            charges_used: libm::floor(c.charges_used * (1.0 + list.calc("FlaskChargesUsed", ModKind::Inc, 0) / 100.0)),
            gain_base: list.calc("FlaskChargesGenerated", ModKind::Base, 0),
            gain_inc: list.calc("FlaskChargesGained", ModKind::Inc, 0),
            gain_mod: 1.0 + list.calc("FlaskChargeRecovery", ModKind::Inc, 0) / 100.0,
            effect_inc: list.calc("CharmEffect", ModKind::Inc, 0) + list.calc("LocalEffect", ModKind::Inc, 0),
        };
        charm_data = Some(cd);
    }
    let mut list = list.into_vec();
    if let Some(hand) = hand_tag {
        for m in &mut list {
            let kw_ok = m.keyword_flags.0 == 0 || m.keyword_flags == KeywordFlags::ATTACK;
            let converts = (m.name == "Accuracy" && m.flags.0 == 0)
                || (m.name == "CritMultiplier" && m.flags.0 == 0)
                || (m.name == "ImpaleChance" && m.flags != ModFlags::SPELL)
                || ((m.name == "LifeOnHit" || m.name == "ManaOnHit") && m.flags == ModFlags::ATTACK)
                || ((m.name == "PhysicalDamageLifeLeech" || m.name == "PhysicalDamageManaLeech") && m.flags == ModFlags::ATTACK);
            let ailment = (m.name == "PoisonChance" || m.name == "BleedChance")
                && m.flags != ModFlags::SPELL
                && (m.tags.is_empty() || (m.tags.len() == 1 && m.tags[0].kind == Some(TagKind::Condition) && m.tags[0].str("var") == Some("CriticalStrike")));
            if (converts && kw_ok && m.tags.is_empty()) || ailment {
                m.tags.push(Tag::condition(hand));
            }
        }
    }
    ResolvedItem {
        id: p.id,
        name: p.name.clone(),
        title: p.title.clone(),
        base_name: p.base_name.clone(),
        item_type: base.item_type.clone(),
        sub_type: base.sub_type.clone(),
        rarity: p.rarity,
        corrupted: p.corrupted,
        quality,
        slot_num,
        template_slot: slot_name,
        runes: p.runes.clone(),
        socket_count: p.socket_count,
        jewel_socket_count: p.jewel_socket_count,
        socketed_jewel_effect_modifier: p.socketed_jewel_effect_modifier,
        limit: p.limit,
        class_restriction: p.class_restriction.clone(),
        weapon_data,
        armour_data,
        flask_data,
        charm_data,
        spirit_value,
        charm_limit,
        requirements: p.requirements.clone(),
        mods: list,
        buff_mods: p.buff_mods.clone(),
        granted_skills: p.granted_skills.clone(),
        mod_source: p.mod_source.clone(),
        diagnostics: p.diagnostics.clone(),
    }
}
