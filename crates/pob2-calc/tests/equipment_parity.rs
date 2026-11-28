//! CAP-05 equipment parity: every equipped slot of moonlaif and of the adversarial builds
//! (both weapon sets, flasks, charms, jewels) against the PoB2 oracle's item probe — armour
//! data (Armour / Evasion / ES / Ward with bases, shield block), weapon data (min / max per
//! type, attack rate, crit, DPS), sceptre Spirit, belt charm slots, runes, attribute / level
//! requirements, per-slot requirement outputs, flask / charm numbers, and the warnings.

mod common;

use common::*;
use pob2_calc::equipment::EquipmentState;
use pob2_calc::item::{resolve_item, ResolvedItem};
use pob2_calc::equipment::{equipment_state, equipment_state_parsed, parse_build_items, replace_item, replace_rune, slot_num, EquipContext, ParsedItemTable};
use serde_json::Value as J;

/// `|a − b| ≤ 1e-9 · max(1, |b|)` (README §5.5 `float`); integers compare exactly under it.
// @spec README#5.5
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * f64::max(1.0, b.abs())
}

/// Record a mismatch of one numeric field. A field PoB leaves `nil` (always read as `or 0`)
/// is equivalent to a 0 in the engine's struct, in both directions.
// @spec CAP-05#10.1
fn cmp(fails: &mut Vec<String>, what: &str, got: Option<f64>, want: Option<f64>) {
    match (got, want) {
        (Some(g), Some(w)) if close(g, w) => {}
        (None, None) => {}
        (None, Some(0.0)) => {}
        (Some(0.0), None) => {}
        _ => fails.push(format!("{what}: got {got:?}, oracle {want:?}")),
    }
}

/// The engine's view of an oracle slot: the env slot when it is active, else the item resolved
/// for that slot directly (inactive weapon set, as the oracle still lists it).
// @spec CAP-05#5, CAP-05#6.1
fn resolved_for(case: &Case, eq: &EquipmentState, slot: &str) -> Option<ResolvedItem> {
    let env_slot = if eq.weapon_set == 2 { slot.replace(" Swap", "") } else { slot.to_string() };
    let active = eq.items.iter().chain(&eq.flasks).chain(&eq.charms).find(|s| s.source_slot == slot || (s.slot == env_slot && s.source_slot == slot));
    if let Some(s) = active {
        return Some(s.item.clone());
    }
    let set = case.doc.active_item_set()?;
    let id = set.slots.iter().find(|s| s.name == slot).map(|s| s.item_id).or_else(|| slot.strip_prefix("Jewel ").and_then(|n| n.parse().ok()).and_then(|n: u32| case.doc.passives.jewel_sockets.get(&n).copied()))?;
    let item = case.doc.items.get(&id)?;
    resolve_item(game(), parser(), item, slot_num(slot), eq.can_use_bonded, case.doc.character.level).ok()
}

/// Compare every oracle slot of a case; returns the mismatch list.
// @spec CAP-05#10.1, CAP-05#6.2, CAP-05#6.3, CAP-05#6.5, CAP-05#6.6
fn equipment_mismatches(case: &Case) -> (EquipmentState, Vec<String>, usize) {
    let (eq, r) = case.evaluate();
    let mut fails = Vec::new();
    let mut checked = 0;
    for s in case.probe.pointer("/items/slots").and_then(J::as_array).into_iter().flatten() {
        let slot = s["slot"].as_str().unwrap_or("?");
        let Some(it) = s.get("item").filter(|i| i.is_object()) else { continue };
        let Some(got) = resolved_for(case, &eq, slot) else {
            fails.push(format!("{}: {slot}: not resolved", case.name));
            continue;
        };
        checked += 1;
        let p = |k: &str| format!("{}: {slot}: {k}", case.name);
        if it["name"].as_str() != Some(got.name.as_str()) {
            fails.push(format!("{} name {:?} vs {:?}", p(""), got.name, it["name"]));
        }
        cmp(&mut fails, &p("spiritValue"), got.spirit_value, it["spiritValue"].as_f64());
        cmp(&mut fails, &p("charmLimit"), got.charm_limit, it["charmLimit"].as_f64());
        cmp(&mut fails, &p("quality"), got.quality, it["quality"].as_f64());
        cmp(&mut fails, &p("itemSocketCount"), Some(got.socket_count as f64), it["itemSocketCount"].as_f64());
        let runes: Vec<&str> = it["runes"].as_array().into_iter().flatten().filter_map(J::as_str).collect();
        let got_runes: Vec<&str> = got.runes.iter().take(got.socket_count).map(String::as_str).filter(|r| *r != "None" && !r.is_empty()).collect();
        if runes != got_runes {
            fails.push(format!("{} runes {got_runes:?} vs {runes:?}", p("")));
        }
        let req = &it["requirements"];
        let rq = &got.requirements;
        for (k, v) in [("str", rq.str_base), ("dex", rq.dex_base), ("int", rq.int_base), ("strMod", rq.str), ("dexMod", rq.dex), ("intMod", rq.int), ("level", rq.level), ("runeLevel", rq.rune_level)] {
            cmp(&mut fails, &p(&format!("requirements.{k}")), Some(v), req[k].as_f64());
        }
        for (attr, v) in s["requirementsOnSlot"].as_object().into_iter().flatten() {
            let env_slot = if eq.weapon_set == 2 { slot.replace(" Swap", "") } else { slot.to_string() };
            cmp(&mut fails, &p(&format!("{attr}RequirementsOn")), r.output.get(&format!("{attr}RequirementsOn{env_slot}")), v.as_f64());
        }
        match (&got.armour_data, it.get("armourData").filter(|a| a.is_object())) {
            (Some(a), Some(o)) => {
                for (k, v) in [
                    ("Armour", a.armour),
                    ("ArmourBase", a.armour_base),
                    ("Evasion", a.evasion),
                    ("EvasionBase", a.evasion_base),
                    ("EnergyShield", a.energy_shield),
                    ("EnergyShieldBase", a.energy_shield_base),
                    ("Ward", a.ward),
                    ("WardBase", a.ward_base),
                    ("EvasionPerLevel", a.evasion_per_level),
                    ("EnergyShieldPerLevel", a.energy_shield_per_level),
                    ("WardPerLevel", a.ward_per_level),
                ] {
                    cmp(&mut fails, &p(&format!("armourData.{k}")), Some(v), o[k].as_f64());
                }
                cmp(&mut fails, &p("armourData.BlockChance"), a.block_chance, o["BlockChance"].as_f64());
            }
            (None, None) => {}
            (g, o) => fails.push(format!("{} armourData presence {} vs {}", p(""), g.is_some(), o.is_some())),
        }
        match (&got.weapon_data, it.get("weaponData").filter(|w| w.is_object())) {
            (Some(w), Some(o)) => {
                cmp(&mut fails, &p("weaponData.AttackRate"), Some(w.attack_rate), o["AttackRate"].as_f64());
                cmp(&mut fails, &p("weaponData.AttackSpeedInc"), Some(w.attack_speed_inc), o["AttackSpeedInc"].as_f64());
                cmp(&mut fails, &p("weaponData.CritChance"), Some(w.crit_chance), o["CritChance"].as_f64());
                cmp(&mut fails, &p("weaponData.TotalDPS"), Some(w.total_dps), o["TotalDPS"].as_f64());
                cmp(&mut fails, &p("weaponData.range"), Some(w.range), o["range"].as_f64());
                for t in ["Physical", "Lightning", "Cold", "Fire", "Chaos"] {
                    for mm in ["Min", "Max"] {
                        let k = format!("{t}{mm}");
                        cmp(&mut fails, &p(&format!("weaponData.{k}")), w.get(&k), o[&k].as_f64());
                    }
                    cmp(&mut fails, &p(&format!("weaponData.{t}DPS")), w.dps.get(t).copied(), o[&format!("{t}DPS")].as_f64());
                }
                if o["type"].as_str() != Some(w.weapon_type.as_str()) {
                    fails.push(format!("{} weapon type {:?} vs {:?}", p(""), w.weapon_type, o["type"]));
                }
            }
            (None, None) => {}
            (g, o) => fails.push(format!("{} weaponData presence {} vs {}", p(""), g.is_some(), o.is_some())),
        }
        if let (Some(f), Some(o)) = (&got.flask_data, it.get("flaskData").filter(|f| f.is_object())) {
            for (k, v) in [
                ("duration", Some(f.duration)),
                ("instantPerc", Some(f.instant_perc)),
                ("chargesMax", Some(f.charges_max)),
                ("chargesUsed", Some(f.charges_used)),
                ("effectInc", Some(f.effect_inc)),
                ("lifeBase", f.life_base),
                ("lifeTotal", Some(f.life_total)),
                ("lifeGradual", Some(f.life_gradual)),
                ("lifeInstant", Some(f.life_instant)),
                ("manaBase", f.mana_base),
                ("manaTotal", Some(f.mana_total)),
                ("manaGradual", Some(f.mana_gradual)),
                ("manaInstant", Some(f.mana_instant)),
            ] {
                cmp(&mut fails, &p(&format!("flaskData.{k}")), v, o[k].as_f64());
            }
        }
        if let (Some(c), Some(o)) = (&got.charm_data, it.get("charmData").filter(|c| c.is_object())) {
            for (k, v) in [("duration", c.duration), ("chargesMax", c.charges_max), ("chargesUsed", c.charges_used), ("effectInc", c.effect_inc), ("gainBase", c.gain_base)] {
                cmp(&mut fails, &p(&format!("charmData.{k}")), Some(v), o[k].as_f64());
            }
        }
        let in_flasks = eq.flasks.iter().any(|f| f.source_slot == slot && f.active);
        let in_charms = eq.charms.iter().any(|c| c.source_slot == slot && c.active);
        if in_flasks != s["inEnvFlasks"].as_bool().unwrap_or(false) || in_charms != s["inEnvCharms"].as_bool().unwrap_or(false) {
            fails.push(format!("{} flask/charm activation", p("")));
        }
    }
    (eq, fails, checked)
}

// @spec CAP-05#10.1, CAP-05#6.1, CAP-05#6.1.1, CAP-05#6.1.2, CAP-05#6.1.3, CAP-05#6.1.4, CAP-05#6.1.5, CAP-05#6.1.6, CAP-05#6.2, CAP-05#6.3, CAP-05#6.5, CAP-05#6.6, CAP-05#5, CAP-05#4.1, CAP-05#4.2, CAP-05#4.4, CAP-05#9
#[test]
fn moonlaif_equipment_matches_oracle_for_every_slot() {
    let case = moonlaif();
    let (eq, fails, checked) = equipment_mismatches(&case);
    assert!(fails.is_empty(), "{} mismatches:\n{}", fails.len(), fails.join("\n"));
    assert_eq!(checked, 20, "15 equipment slots + 5 jewel sockets");
    // Named spot checks from the Phase 1 brief.
    let w1 = eq.item("Weapon 1").expect("sceptre");
    assert_eq!((w1.base_name.as_str(), w1.spirit_value), ("Rattling Sceptre", Some(180.0)));
    assert_eq!(w1.runes[0], "Primate Idol");
    let focus = eq.item("Weapon 2").and_then(|i| i.armour_data.as_ref()).expect("focus armour");
    assert_eq!((focus.energy_shield, focus.energy_shield_base), (433.0, 91.0));
    let body = eq.item("Body Armour").expect("body");
    assert_eq!(body.armour_data.as_ref().map(|a| a.energy_shield), Some(792.0));
    assert_eq!(body.requirements.int, 121.0);
    assert_eq!(eq.item("Belt").and_then(|b| b.charm_limit), Some(2.0));
    assert_eq!(eq.flasks.len(), 2);
    assert_eq!(eq.charms.len(), 3);
    assert!(eq.active_charms().next().is_none() && eq.active_flasks().next().is_none());
    let (_, r) = case.evaluate();
    assert_eq!(r.output.get("CharmLimit"), Some(3.0));
    assert_eq!(r.output.get("IntRequirementsOnWeapon 2"), Some(115.0));
    assert_eq!(r.output.get("IntRequirementsOnBody Armour"), Some(121.0));
}

// @spec CAP-05#10.1, CAP-05#10.3, CAP-05#4.3, CAP-05#6.1, CAP-05#6.2, CAP-05#6.3, CAP-05#6.4, CAP-05#6.5, CAP-05#6.6, CAP-05#2.1
#[test]
fn adversarial_equipment_matches_oracle_for_every_variant() {
    let mut all = Vec::new();
    let mut total = 0;
    let mut cases = 0;
    for (b, v) in adversarial_variants() {
        let case = adversarial(&b, &v);
        let (_, fails, checked) = equipment_mismatches(&case);
        total += checked;
        cases += 1;
        all.extend(fails);
    }
    assert!(all.is_empty(), "{} mismatches:\n{}", all.len(), all.join("\n"));
    assert_eq!(cases, 19, "every adversarial variant (builds 1-12)");
    assert_eq!(total, 79, "oracle item slots across all variants");
}

// @spec CAP-05#6.2, CAP-05#6.4, CAP-08#6.5
#[test]
fn adversarial_weapon_and_shield_numbers() {
    // Build 1: shield local armour and floored block.
    let (eq, _) = adversarial("adv01_warrior_armour_block", "saved").evaluate();
    let shield = eq.item("Weapon 2").and_then(|i| i.armour_data.clone()).expect("shield");
    assert_eq!((shield.armour, shield.block_chance), (81.0, Some(33.0)));
    // Build 2: bow 22-43 at 1.36 attacks per second (round(…, 2)).
    let (eq, _) = adversarial("adv02_ranger_evasion_bow", "saved").evaluate();
    let bow = eq.item("Weapon 1").and_then(|i| i.weapon_data.clone()).expect("bow");
    assert_eq!((bow.get("PhysicalMin"), bow.get("PhysicalMax"), bow.attack_rate), (Some(22.0), Some(43.0), 1.36));
    assert_eq!(eq.item("Weapon 2").map(|q| q.item_type.as_str()), Some("Quiver"));
    // Build 8: Greater Iron Rune in a club is local physical damage: 17-31.
    let (eq, r) = adversarial("adv08_runes_soulcores_idols", "ws1").evaluate();
    let club = eq.item("Weapon 1").and_then(|i| i.weapon_data.clone()).expect("club");
    assert_eq!((club.get("PhysicalMin"), club.get("PhysicalMax")), (Some(17.0), Some(31.0)));
    let warn = r.diagnostics.iter().find(|d| d.code == "item.augment_limit_exceeded").expect("augment limit warning");
    assert_eq!(warn.message, "You are exceeding augment limit with: Carved Cunning, Emergent Vigour");
    let unmet = r.diagnostics.iter().find(|d| d.code == "calc.requirement_unmet").expect("requirement warning");
    assert_eq!(unmet.subject, "Body Armour");
    // Build 11: local flat + inc physical on the club only (29-54); sceptre Spirit 150; ES 203.
    let (eq, r) = adversarial("adv11_local_global_trap", "ws2").evaluate();
    let club = eq.item("Weapon 1").and_then(|i| i.weapon_data.clone());
    assert!(club.is_none(), "set II replaces the club with the sceptre");
    assert_eq!(eq.item("Weapon 1").and_then(|i| i.spirit_value), Some(150.0));
    assert_eq!(r.output.get("EnergyShield"), Some(203.0));
    let (eq, _) = adversarial("adv11_local_global_trap", "ws1").evaluate();
    let club = eq.item("Weapon 1").and_then(|i| i.weapon_data.clone()).expect("club");
    assert_eq!((club.get("PhysicalMin"), club.get("PhysicalMax")), (Some(29.0), Some(54.0)));
}

// @spec CAP-05#10.6, CAP-05#10.5, CAP-05#4, CAP-05#5, CAP-05#2.4
#[test]
fn pre_parsed_table_and_overlays_match_on_the_spot_parsing() {
    let dbg = |st: &EquipmentState| format!("{st:?}");
    let mut cases = vec![moonlaif()];
    cases.extend(adversarial_variants().into_iter().map(|(b, v)| adversarial(&b, &v)));
    let (mut overlays, mut rune_overlays) = (0, 0);
    for c in &cases {
        let table = parse_build_items(game(), parser(), &c.doc);
        let ctx = EquipContext { game: game(), parser: parser(), doc: &c.doc, items: &table, tree: &c.tree, config: &c.config };
        let base = ctx.state(&c.eq_opts);
        // An empty table parses every item on the spot (the pre-table behaviour): same state.
        let empty = ParsedItemTable::default();
        let on_the_spot = equipment_state_parsed(game(), parser(), &c.doc, &empty, &c.tree, &c.config, &c.eq_opts);
        assert_eq!(dbg(&base), dbg(&on_the_spot), "{}: table vs on-the-spot parse", c.name);
        assert_eq!(dbg(&base), dbg(&c.equipment()), "{}: equipment_state wrapper", c.name);
        let Some(set) = c.doc.active_item_set() else { continue };
        for s in set.slots.iter().filter(|s| s.item_id != 0) {
            let item = c.doc.items[&s.item_id].clone();
            let mut o = c.eq_opts.clone();
            o.overrides.replace_item = Some((s.name.clone(), item.clone()));
            let want = equipment_state(game(), parser(), &c.doc, &c.tree, &c.config, &o);
            assert_eq!(dbg(&replace_item(&ctx, &c.eq_opts, &s.name, item.clone())), dbg(&want), "{}: replace_item {}", c.name, s.name);
            overlays += 1;
            if item.rune_sockets > 0 {
                let mut o = c.eq_opts.clone();
                o.overrides.replace_rune = Some((s.name.clone(), 0, "Iron Rune".into()));
                let want = equipment_state_parsed(game(), parser(), &c.doc, &empty, &c.tree, &c.config, &o);
                assert_eq!(dbg(&replace_rune(&ctx, &c.eq_opts, &s.name, 0, "Iron Rune")), dbg(&want), "{}: replace_rune {}", c.name, s.name);
                rune_overlays += 1;
            }
        }
        // The overlays never touch the shared table or the base state.
        assert_eq!(dbg(&ctx.state(&c.eq_opts)), dbg(&base), "{}: base state after overlays", c.name);
    }
    assert_eq!((overlays, rune_overlays), (91, 16), "item / rune overlays checked across moonlaif + 19 variants");
}
