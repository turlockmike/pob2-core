//! Offence-side modifier conversions (Battlemage, Spiritual Aid, Crown of Eyes, Far Shot, Point Blank, Transfigurations, etc.).

use std::sync::OnceLock;

use pob2_mods::{KeywordFlags, Mod, ModFlags, ModKind, ModValue, QueryConfig, ReadTrace, StatGroup};

use super::Off;
use crate::stat_keys::{DMG_MAX, DMG_MIN};

fn converted_mod_tags(m: &Mod, mult: f64) -> Vec<pob2_mods::Tag> {
    m.tags
        .iter()
        .map(|t| match (t.flag("limitTotal"), t.num("limit")) {
            (true, Some(l)) => t.clone().with("limit", l * mult),
            _ => t.clone(),
        })
        .collect()
}

/// Pre-hashed stat group covering all 29 conversion flags checked by [`apply_offence_conversions`].
fn offence_conv_group() -> &'static StatGroup {
    static GROUP: OnceLock<StatGroup> = OnceLock::new();
    GROUP.get_or_init(|| {
        StatGroup::from_names([
            "Battlemage",
            "SkillDamageIncreasedPerRedSupport",
            "SkillSpeedIncreasedPerGreenSupport",
            "SkillCritChanceIncreasedPerBlueSupport",
            "MinionDamageAppliesToPlayer",
            "MinionAttackSpeedAppliesToPlayer",
            "SpellDamageAppliesToAttacks",
            "CastSpeedAppliesToProjectileSpeed",
            "CritChanceIncreasedByOvercappedLightningRes",
            "FarShot",
            "PointBlank",
            "TransfigurationOfBody",
            "TransfigurationOfMind",
            "TransfigurationOfSoul",
            "GainMainHandDmgFromParent",
            "CompanionDamageAppliesToPlayer",
            "ThornsDamageApplyToAttackDamage",
            "CastSpeedAppliesToAttacks",
            "WarcryDamageAppliesToSkill",
            "PinBuildupInsteadOfHeavyStunBuildup",
            "FreezeBuildupInsteadOfStunBuildup",
            "ClawDamageAppliesToUnarmed",
            "ClawAttackSpeedAppliesToUnarmed",
            "ClawCritChanceAppliesToUnarmed",
            "CritChanceIncreasedByUncappedLightningRes",
            "CritChanceIncreasedByLightningRes",
            "LightRadiusAppliesToAccuracy",
            "LightRadiusAppliesToAreaOfEffect",
            "LightRadiusAppliesToDamage",
            "LightRadiusAppliesToIgniteMagnitude",
            "CastSpeedAppliesToTrapThrowingSpeed",
            "SupportedByMomentum",
        ])
    })
}

/// Ported CalcOffence modifier-conversion branches (`Battlemage`, Gemling `Integrated Efficiency`
/// red/green/blue support bonuses, `MinionDamageAppliesToPlayer`, `MinionAttackSpeedAppliesToPlayer`,
/// `SpellDamageAppliesToAttacks`, `CastSpeedAppliesToProjectileSpeed`,
/// `CritChanceIncreasedByOvercappedLightningRes`, and `FarShot`; CalcOffence.lua:791–1447).
pub(super) fn apply_offence_conversions(off: &mut Off<'_, '_>) {
    if !ReadTrace::is_recording() && !off.skill.skill_mod_db.has_any_in_group(offence_conv_group()) {
        return;
    }
    let scfg = off.skill_cfg();

    // Battlemage: main-hand weapon base damage added as Spell BASE damage.
    if off.flag_nil(&["Battlemage"]) {
        if let Some(wd) = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()) {
            let mult = off.max_q(&scfg, &["MainHandWeaponDamageAppliesToSpells"]).unwrap_or(100.0) / 100.0;
            for ti in 0..5 {
                let mn = libm::floor(wd.get(DMG_MIN[ti]).unwrap_or(0.0) * mult);
                let mx = libm::floor(wd.get(DMG_MAX[ti]).unwrap_or(0.0) * mult);
                let mut m_min = Mod::num(DMG_MIN[ti], ModKind::Base, mn);
                m_min.flags = ModFlags::SPELL;
                off.new_mod(m_min, "Battlemage");
                let mut m_max = Mod::num(DMG_MAX[ti], ModKind::Base, mx);
                m_max.flags = ModFlags::SPELL;
                off.new_mod(m_max, "Battlemage");
            }
        }
    }

    // Gemling Legionnaire "Integrated Efficiency" (red / green / blue support counts).
    let has_red = off.flag_nil(&["SkillDamageIncreasedPerRedSupport"]);
    let has_green = off.flag_nil(&["SkillSpeedIncreasedPerGreenSupport"]);
    let has_blue = off.flag_nil(&["SkillCritChanceIncreasedPerBlueSupport"]);
    if has_red || has_green || has_blue {
        let (mut red, mut green, mut blue) = (0.0, 0.0, 0.0);
        for s in off.skill.supports.iter().filter(|s| !s.superseded) {
            match off.cat.effect(&s.effect_id).and_then(|e| e.color) {
                Some(1.0) => red += 1.0,
                Some(2.0) => green += 1.0,
                Some(3.0) => blue += 1.0,
                _ => {}
            }
        }
        let lookup_flag_val = |off: &Off<'_, '_>, flag: &str| -> (f64, String) {
            let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Flag), &q, &[flag])
                .first()
                .map(|r| (r.modifier.number().unwrap_or(0.0), r.modifier.source_label.clone().unwrap_or_else(|| flag.to_string())))
                .unwrap_or((0.0, flag.to_string()))
        };
        if has_red {
            let (val, src) = lookup_flag_val(off, "SkillDamageIncreasedPerRedSupport");
            off.new_mod(Mod::num("Damage", ModKind::Inc, red * val), &src);
        }
        if has_green {
            let (val, src) = lookup_flag_val(off, "SkillSpeedIncreasedPerGreenSupport");
            off.new_mod(Mod::num("Speed", ModKind::Inc, green * val), &src);
            off.new_mod(Mod::num("WarcrySpeed", ModKind::Inc, green * val), &src);
            off.new_mod(Mod::num("TotemPlacementSpeed", ModKind::Inc, green * val), &src);
        }
        if has_blue {
            let (val, src) = lookup_flag_val(off, "SkillCritChanceIncreasedPerBlueSupport");
            off.new_mod(Mod::num("CritChance", ModKind::Inc, blue * val), &src);
        }
    }

    // MinionDamageAppliesToPlayer (Spiritual Aid / Lord of Horrors).
    if off.flag_nil(&["MinionDamageAppliesToPlayer"]) || off.flag_q(&scfg, &["MinionDamageAppliesToPlayer"]) {
        let mult = off.max_q(&scfg, &["ImprovedMinionDamageAppliesToPlayer"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            bind_q!(q = &scfg, Off::actors(off.env));
            off.skill
                .skill_mod_db
                .list(&q, &["MinionModifier"])
                .into_iter()
                .filter_map(|v| match v {
                    ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. })
                        if inner.name == "Damage" && inner.kind == ModKind::Inc =>
                    {
                        Some(*inner)
                    }
                    _ => None,
                })
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("Damage", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = m.flags;
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
        }
    }

    // MinionAttackSpeedAppliesToPlayer (Spiritual Command).
    if off.flag_nil(&["MinionAttackSpeedAppliesToPlayer"]) {
        let mult = off.max_q(&scfg, &["ImprovedMinionAttackSpeedAppliesToPlayer"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            bind_q!(q = &scfg, Off::actors(off.env));
            off.skill
                .skill_mod_db
                .list(&q, &["MinionModifier"])
                .into_iter()
                .filter_map(|v| match v {
                    ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. })
                        if inner.name == "Speed"
                            && inner.kind == ModKind::Inc
                            && (inner.flags.0 == 0 || inner.flags.contains(ModFlags::ATTACK)) =>
                    {
                        Some(*inner)
                    }
                    _ => None,
                })
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("Speed", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = ModFlags::ATTACK;
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
        }
    }

    // SpellDamageAppliesToAttacks (Crown of Eyes / Wandslinger).
    if off.flag_nil(&["SpellDamageAppliesToAttacks"]) {
        let mult = off.max_q(&scfg, &["ImprovedSpellDamageAppliesToAttacks"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::SPELL, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Damage"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::SPELL))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("Damage", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = ModFlags((m.flags.0 & !ModFlags::SPELL.0) | ModFlags::ATTACK.0);
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
            if m.source_label.as_deref() == Some("Strength") {
                let mut zero = Mod::num("PhysicalDamage", ModKind::Inc, 0.0);
                zero.flags = ModFlags::MELEE;
                zero.source_label = Some("Strength".into());
                off.skill.skill_mod_db.replace_mod(zero);
            }
        }
    }

    // CastSpeedAppliesToProjectileSpeed.
    if off.flag_nil(&["CastSpeedAppliesToProjectileSpeed"]) {
        let mult = off.max_q(&scfg, &["ImprovedCastSpeedAppliesToProjectileSpeed"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::CAST, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Speed"])
                .into_iter()
                .map(|r| r.modifier.clone())
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("ProjectileSpeed", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = ModFlags(m.flags.0 & !ModFlags::CAST.0);
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
        }
    }

    // CritChanceIncreasedByOvercappedLightningRes.
    if off.flag_nil(&["CritChanceIncreasedByOvercappedLightningRes"]) {
        let overcap = off.env.output.num("LightningResistOverCap");
        let src = {
            let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
            off.env
                .player
                .tabulate(Some(ModKind::Flag), &q, &["CritChanceIncreasedByOvercappedLightningRes"])
                .first()
                .and_then(|r| r.modifier.source_label.clone())
                .unwrap_or_else(|| "CritChanceIncreasedByOvercappedLightningRes".into())
        };
        off.new_mod(Mod::num("CritChance", ModKind::Inc, overcap), &src);
    }

    // FarShot: DistanceRamp {{10, -0.2}, {25, 0}, {70, 0.6}} MORE Damage for Attack | Projectile.
    if off.flag_nil(&["FarShot"]) {
        let pt = |d: f64, f: f64| {
            pob2_mods::Lit::Table(pob2_mods::LitTable { seq: vec![pob2_mods::Lit::Num(d), pob2_mods::Lit::Num(f)], map: Default::default() })
        };
        let ramp = pob2_mods::Lit::Table(pob2_mods::LitTable { seq: vec![pt(10.0, -0.2), pt(25.0, 0.0), pt(70.0, 0.6)], map: Default::default() });
        let mut m = Mod::num("Damage", ModKind::More, 100.0);
        m.flags = ModFlags::ATTACK | ModFlags::PROJECTILE;
        m.tags.push(pob2_mods::Tag::new(pob2_mods::TagKind::DistanceRamp).with("ramp", ramp));
        off.new_mod(m, "Far Shot");
    }

    // PointBlank: DistanceRamp {{10, 1}, {35, 0}, {120, -1}} 30% MORE Damage for Attack | Projectile.
    if off.flag_nil(&["PointBlank"]) {
        let pt = |d: f64, f: f64| {
            pob2_mods::Lit::Table(pob2_mods::LitTable { seq: vec![pob2_mods::Lit::Num(d), pob2_mods::Lit::Num(f)], map: Default::default() })
        };
        let ramp = pob2_mods::Lit::Table(pob2_mods::LitTable { seq: vec![pt(10.0, 1.0), pt(35.0, 0.0), pt(120.0, -1.0)], map: Default::default() });
        let mut m = Mod::num("Damage", ModKind::More, 30.0);
        m.flags = ModFlags::ATTACK | ModFlags::PROJECTILE;
        m.tags.push(pob2_mods::Tag::new(pob2_mods::TagKind::DistanceRamp).with("ramp", ramp));
        off.new_mod(m, "Point Blank");
    }

    // Transfiguration of Body / Mind / Soul (CalcOffence.lua:747-755).
    let transfig = off.env.game.misc.get("Transfiguration").copied().unwrap_or(0.30);
    if off.flag_nil(&["TransfigurationOfBody"]) {
        let v = libm::floor(off.sum_nil(ModKind::Inc, &["Life"]) * transfig);
        let mut m = Mod::num("Damage", ModKind::Inc, v);
        m.flags = ModFlags::ATTACK;
        off.new_mod(m, "Transfiguration of Body");
    }
    if off.flag_nil(&["TransfigurationOfMind"]) {
        let v = libm::floor(off.sum_nil(ModKind::Inc, &["Mana"]) * transfig);
        off.new_mod(Mod::num("Damage", ModKind::Inc, v), "Transfiguration of Mind");
    }
    if off.flag_nil(&["TransfigurationOfSoul"]) {
        let v = libm::floor(off.sum_nil(ModKind::Inc, &["EnergyShield"]) * transfig);
        let mut m = Mod::num("Damage", ModKind::Inc, v);
        m.flags = ModFlags::SPELL;
        off.new_mod(m, "Transfiguration of Soul");
    }

    // Tactician "Watch How I Do It" (`GainMainHandDmgFromParent`, CalcOffence.lua:820-834).
    if let Some(parent) = off.env.parent {
        if off.pflag(None, &["GainMainHandDmgFromParent"]) {
            if let Some(wd) = off.env.item("Weapon 1").and_then(|s| s.item.weapon_data.as_ref()) {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                let mod_source = off
                    .env
                    .player
                    .tabulate(Some(ModKind::Flag), &q, &["GainMainHandDmgFromParent"])
                    .last()
                    .and_then(|r| r.modifier.source_label.clone())
                    .unwrap_or_default();
                let pq = QueryConfig {
                    source: if mod_source.is_empty() { None } else { Some(mod_source.as_str()) },
                    actors: Off::actors(off.env),
                    ..QueryConfig::new()
                };
                let pct = parent.sum(ModKind::Base, &pq, &["Multiplier:MainHandDamageToAllies"]);
                let atk_st = off.cat.skill_types.id("Attack");
                for ti in 0..5 {
                    for key in [DMG_MIN[ti], DMG_MAX[ti]] {
                        if let Some(base_val) = wd.get(key) {
                            let added = base_val * pct / 100.0;
                            if added != 0.0 {
                                let mut m = Mod::num(key, ModKind::Base, added);
                                if let Some(st) = atk_st {
                                    m.tags.push(pob2_mods::Tag::new(pob2_mods::TagKind::SkillType).with("skillType", st as f64));
                                }
                                off.new_mod(m, &mod_source);
                            }
                        }
                    }
                }
            }
        }
    }

    // CompanionDamageAppliesToPlayer (Inspiring Ally, CalcOffence.lua:885-895).
    if off.flag_nil(&["CompanionDamageAppliesToPlayer"]) {
        if let Some(comp_st) = off.cat.skill_types.id("CreatesCompanion") {
            let mut temp_cfg = scfg.clone();
            if !temp_cfg.skill_types.contains(&comp_st) {
                temp_cfg.skill_types.push(comp_st);
            }
            let rows: Vec<Mod> = {
                bind_q!(q = &temp_cfg, Off::actors(off.env));
                off.skill
                    .skill_mod_db
                    .tabulate(Some(ModKind::List), &q, &["MinionModifier"])
                    .into_iter()
                    .filter(|r| {
                        r.modifier.tags.iter().any(|t| {
                            t.kind == Some(pob2_mods::TagKind::SkillType)
                                && t.num("skillType").is_some_and(|id| id as u32 == comp_st)
                        })
                    })
                    .filter_map(|r| match r.value {
                        ModValue::List(pob2_mods::ListPayload::Wrapped { inner, .. })
                            if inner.name == "Damage" && inner.kind == ModKind::Inc =>
                        {
                            Some(*inner)
                        }
                        _ => None,
                    })
                    .collect()
            };
            for m in rows {
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // ThornsDamageApplyToAttackDamage (CalcOffence.lua:924-929).
    if off.flag_nil(&["ThornsDamageApplyToAttackDamage"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::THORNS, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Damage"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::THORNS))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.flags = ModFlags((m.flags.0 & !ModFlags::THORNS.0) | ModFlags::ATTACK.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }

    // CastSpeedAppliesToAttacks (CalcOffence.lua:931-943).
    if off.flag_nil(&["CastSpeedAppliesToAttacks"]) {
        let mult = off.max_q(&scfg, &["ImprovedCastSpeedAppliesToAttacks"]).unwrap_or(100.0) / 100.0;
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::CAST, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Speed"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::CAST))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for m in rows {
            let mut n = Mod::num("Speed", ModKind::Inc, m.number().unwrap_or(0.0) * mult);
            n.flags = ModFlags((m.flags.0 & !ModFlags::CAST.0) | ModFlags::ATTACK.0);
            n.keyword_flags = m.keyword_flags;
            n.source_label = m.source_label.clone();
            n.tags = converted_mod_tags(&m, mult);
            off.skill.skill_mod_db.add_mod(n);
        }
    }

    // WarcryDamageAppliesToSkill (Fortifying Cry, CalcOffence.lua:960-974).
    if off.flag_nil(&["WarcryDamageAppliesToSkill"]) {
        for kind in [ModKind::Inc, ModKind::More] {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), keyword_flags: KeywordFlags::WARCRY, ..QueryConfig::new() };
                off.skill
                    .skill_mod_db
                    .tabulate(Some(kind), &q, &["Damage"])
                    .into_iter()
                    .filter(|r| r.modifier.keyword_flags.contains(KeywordFlags::WARCRY))
                    .map(|r| r.modifier.clone())
                    .collect()
            };
            for mut m in rows {
                m.keyword_flags = KeywordFlags(m.keyword_flags.0 & !KeywordFlags::WARCRY.0);
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // PinBuildupInsteadOfHeavyStunBuildup (CalcOffence.lua:975-985).
    if off.flag_q(&scfg, &["PinBuildupInsteadOfHeavyStunBuildup"]) {
        for kind in [ModKind::Inc, ModKind::More] {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                off.skill
                    .skill_mod_db
                    .tabulate(Some(kind), &q, &["EnemyHeavyStunBuildup"])
                    .into_iter()
                    .map(|r| r.modifier.clone())
                    .collect()
            };
            for mut m in rows {
                m.name = "EnemyPinBuildup".into();
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // FreezeBuildupInsteadOfStunBuildup (Kaltenhalt, CalcOffence.lua:986-996).
    if off.flag_q(&scfg, &["FreezeBuildupInsteadOfStunBuildup"]) {
        for kind in [ModKind::Inc, ModKind::More] {
            let rows: Vec<Mod> = {
                let q = QueryConfig { actors: Off::actors(off.env), ..QueryConfig::new() };
                off.skill
                    .skill_mod_db
                    .tabulate(Some(kind), &q, &["EnemyHeavyStunBuildup"])
                    .into_iter()
                    .map(|r| r.modifier.clone())
                    .collect()
            };
            for mut m in rows {
                m.name = "EnemyFreezeBuildup".into();
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // ClawDamageAppliesToUnarmed / ClawAttackSpeedAppliesToUnarmed / ClawCritChanceAppliesToUnarmed (CalcOffence.lua:1004-1030).
    if off.flag_nil(&["ClawDamageAppliesToUnarmed"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig {
                actors: Off::actors(off.env),
                flags: ModFlags::CLAW | ModFlags::HIT,
                keyword_flags: KeywordFlags::HIT,
                ..QueryConfig::new()
            };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Damage"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::CLAW))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.flags = ModFlags((m.flags.0 & !ModFlags::CLAW.0) | ModFlags::UNARMED.0 | ModFlags::MELEE.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }
    if off.flag_nil(&["ClawAttackSpeedAppliesToUnarmed"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig {
                actors: Off::actors(off.env),
                flags: ModFlags::CLAW | ModFlags::ATTACK | ModFlags::HIT,
                ..QueryConfig::new()
            };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Speed"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::CLAW) && r.modifier.flags.contains(ModFlags::ATTACK))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.flags = ModFlags((m.flags.0 & !ModFlags::CLAW.0) | ModFlags::UNARMED.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }
    if off.flag_nil(&["ClawCritChanceAppliesToUnarmed"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig {
                actors: Off::actors(off.env),
                flags: ModFlags::CLAW | ModFlags::HIT,
                ..QueryConfig::new()
            };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["CritChance"])
                .into_iter()
                .filter(|r| r.modifier.flags.contains(ModFlags::CLAW))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.flags = ModFlags((m.flags.0 & !ModFlags::CLAW.0) | ModFlags::UNARMED.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }

    // CritChanceIncreasedByUncappedLightningRes / CritChanceIncreasedByLightningRes (CalcOffence.lua:1049-1062).
    if off.flag_nil(&["CritChanceIncreasedByUncappedLightningRes"]) {
        let v = off.env.output.num("LightningResistTotal");
        off.new_mod(Mod::num("CritChance", ModKind::Inc, v), "CritChanceIncreasedByUncappedLightningRes");
    }
    if off.flag_nil(&["CritChanceIncreasedByLightningRes"]) {
        let v = off.env.output.num("LightningResist");
        off.new_mod(Mod::num("CritChance", ModKind::Inc, v), "CritChanceIncreasedByLightningRes");
    }

    // Light Radius also applying to Accuracy, Damage, Ignite Magnitude (each in full) or to Area of
    // Effect (at a percentage of its value).
    bind_q!(sq = &scfg, Off::actors(off.env));
    let to_area = off.skill.skill_mod_db.sum(ModKind::Base, &sq, &["LightRadiusAppliesToAreaOfEffect"]);
    let applies = |flag: &str| off.skill.skill_mod_db.flag(&sq, &[flag]);
    let targets: Vec<(&str, f64, KeywordFlags)> = [
        ("Accuracy", if applies("LightRadiusAppliesToAccuracy") { 100.0 } else { 0.0 }, KeywordFlags::NONE),
        ("Damage", if applies("LightRadiusAppliesToDamage") { 100.0 } else { 0.0 }, KeywordFlags::NONE),
        ("AilmentMagnitude", if applies("LightRadiusAppliesToIgniteMagnitude") { 100.0 } else { 0.0 }, KeywordFlags::IGNITE),
        ("AreaOfEffect", to_area, KeywordFlags::NONE),
    ]
    .into_iter()
    .filter(|t| t.1 != 0.0)
    .collect();
    if !targets.is_empty() {
        let rows: Vec<Mod> = off.skill.skill_mod_db.tabulate(Some(ModKind::Inc), &sq, &["LightRadius"]).into_iter().map(|r| r.modifier.clone()).collect();
        for (stat, percent, keywords) in targets {
            for row in &rows {
                let mut m = row.clone();
                m.name = stat.into();
                m.keyword_flags = m.keyword_flags | keywords;
                if percent != 100.0 {
                    m.value = ModValue::from_lit(&pob2_mods::Lit::Num(libm::floor(m.number().unwrap_or(0.0) * percent / 100.0)));
                }
                off.skill.skill_mod_db.add_mod(m);
            }
        }
    }

    // CastSpeedAppliesToTrapThrowingSpeed (CalcOffence.lua:1098-1106).
    if off.flag_nil(&["CastSpeedAppliesToTrapThrowingSpeed"]) {
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: ModFlags::CAST, ..QueryConfig::new() };
            off.skill
                .skill_mod_db
                .tabulate(Some(ModKind::Inc), &q, &["Speed"])
                .into_iter()
                .filter(|r| r.modifier.flags.0 == 0 || r.modifier.flags.contains(ModFlags::CAST))
                .map(|r| r.modifier.clone())
                .collect()
        };
        for mut m in rows {
            m.name = "TrapThrowingSpeed".into();
            m.flags = ModFlags(m.flags.0 & !ModFlags::CAST.0 & !ModFlags::ATTACK.0);
            off.skill.skill_mod_db.add_mod(m);
        }
    }

    // SupportedByMomentum (CalcOffence.lua:1399-1411).
    if off.flag_nil(&["SupportedByMomentum"]) {
        let max_stacks = off.sum(ModKind::Base, &scfg, &["MomentumStacksMax"]);
        let extra = off.sum(ModKind::Base, &scfg, &["MomentumStacksExtra"]);
        if max_stacks > 0.0 {
            let cur = off.sum_nil(ModKind::Base, &["Multiplier:MomentumStacks"]);
            if cur == 0.0 {
                let mut m = Mod::num("Multiplier:MomentumStacks", ModKind::Base, f64::min((max_stacks + extra) / 2.0, max_stacks));
                m.tags.push(pob2_mods::Tag::condition("Combat"));
                off.new_mod(m, "Config");
            } else if cur > max_stacks {
                let mut m = Mod::num("Multiplier:MomentumStacks", ModKind::Base, max_stacks);
                m.tags.push(pob2_mods::Tag::condition("Combat"));
                m.source_label = Some("Config".into());
                off.skill.skill_mod_db.replace_mod(m);
            }
        }
    }
}

/// `ProjectileSpeedAppliesToBowDamage` / `ProjectileSpeedAppliesToProjectileDamage` (Projectile
/// Acceleration III, bow mastery): every INC `ProjectileSpeed` mod (tabulated with `{ flags = Bow }`
/// / `{ }`) is re-added as INC `Damage` with flags `Bow | Hit` / `Projectile`, keeping its raw
/// value, keyword flags and tags (CalcOffence.lua:953, 997).
pub(super) fn projectile_speed_to_damage(off: &mut Off<'_, '_>) {
    static GROUP: OnceLock<StatGroup> = OnceLock::new();
    let group = GROUP.get_or_init(|| StatGroup::from_names(["ProjectileSpeedAppliesToBowDamage", "ProjectileSpeedAppliesToProjectileDamage"]));
    if !ReadTrace::is_recording() && !off.skill.skill_mod_db.has_any_in_group(group) {
        return;
    }
    for (flag, tab_flags, new_flags) in [("ProjectileSpeedAppliesToBowDamage", ModFlags::BOW, ModFlags::BOW | ModFlags::HIT), ("ProjectileSpeedAppliesToProjectileDamage", ModFlags(0), ModFlags::PROJECTILE)] {
        if !off.flag_nil(&[flag]) {
            continue;
        }
        let rows: Vec<Mod> = {
            let q = QueryConfig { actors: Off::actors(off.env), flags: tab_flags, ..QueryConfig::new() };
            off.skill.skill_mod_db.tabulate(Some(ModKind::Inc), &q, &["ProjectileSpeed"]).into_iter().map(|r| r.modifier.clone()).collect()
        };
        for m in rows {
            let mut n = m;
            n.name = "Damage".into();
            n.flags = new_flags;
            off.skill.skill_mod_db.add_mod(n);
        }
    }
}
