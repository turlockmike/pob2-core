//! Jewels and passive-granting items (CAP-04 §6.4, §6.5, §6.6).
//!
//! Item lines are parsed with the CAP-03 parser; the tree reads the records PoB2's `Item.lua`
//! builds `jewelData` from (`JewelData`, `JewelFunc`, `FromNothingKeystones`, `GrantedPassive`,
//! `AlternateClassStart`). PoB2 stores radius functions as Lua closures; [`RadiusFunc`] is the
//! native implementation of each closure family, selected by the matched rule.

use pob2_data::Pack;
use pob2_mods::lit::{Lit, LitTable};
use pob2_mods::{ListPayload, Mod, ModFlags, ModKind, ModParser, ModValue, Tag, TagKind};
use pob2_model::{Item, Rarity};

use crate::graph::TreeGraph;

/// Radius function kind (CAP-04 §6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuncType {
    Other,
    Self_,
    SelfUnalloc,
    Threshold,
}

impl FuncType {
    // @spec CAP-04#6.5
    pub fn parse(s: &str) -> FuncType {
        match s {
            "Self" => FuncType::Self_,
            "SelfUnalloc" => FuncType::SelfUnalloc,
            "Threshold" => FuncType::Threshold,
            _ => FuncType::Other,
        }
    }
}

/// Native implementation of one PoB2 jewel closure.
#[derive(Debug, Clone, PartialEq)]
pub enum RadiusFunc {
    /// `getSimpleConv(srcList, dst, type, remove, factor)`.
    SimpleConv { src: Vec<&'static str>, dst: &'static str, kind: ModKind, remove: bool, factor: Option<f64> },
    /// `N% increased Effect of Small Passive Skills in Radius`.
    SmallEffect(f64),
    /// `N% increased Effect of Notable Passive Skills in Radius`.
    NotableEffect(f64),
    /// `N% increased Effect of non-Keystone Passive Skills in Radius`.
    NonKeystoneEffect(f64),
    /// `<Type> Passive Skills in Radius also grant <mod>` (`conquered` variant also matches attributes).
    AlsoGrant { passive_type: String, text: String, conquered: bool },
    NotableGrantNothing,
    AllocatedSmallGrantNothing,
    /// `Notable Passive Skills in Radius are Transformed to instead grant: …` (the `NodeModifier` mods).
    NotableInstead(Vec<Mod>),
    /// `getPerStat(dst, modType, flags, stat, factor)`.
    PerStat { dst: &'static str, kind: ModKind, flags: ModFlags, stat: &'static str, factor: f64 },
    /// `Grants all bonuses of Unallocated Small Passive Skills in Radius`.
    GrantUnallocatedSmall,
    /// No native implementation; reported as `tree.jewel_func_unmodelled`.
    Unmodelled,
}

/// One `JewelFunc` record of a jewel.
#[derive(Debug, Clone, PartialEq)]
pub struct JewelFunc {
    pub ftype: FuncType,
    pub rule: String,
    pub func: RadiusFunc,
}

/// Conqueror of a timeless jewel (`jewelData.conqueredBy`).
#[derive(Debug, Clone, PartialEq)]
pub struct Conqueror {
    /// Seed (`conqueredBy.id`).
    pub seed: f64,
    /// Conqueror id within its type (`conqueror.id`).
    pub id: u32,
    /// `kalguur` / `abyss` / ...
    pub ctype: String,
}

/// Passive named by a `GrantedPassive` record.
#[derive(Debug, Clone, PartialEq)]
pub enum GrantedRef {
    Name(String),
    SinisterSockets(u32),
}

/// Tree-relevant facts of one item.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemFacts {
    pub item_id: u32,
    /// Item-set slot name or `Jewel <node>` for socketed jewels.
    pub slot: String,
    pub title: Option<String>,
    pub base_name: String,
    pub rarity: Rarity,
    pub corrupted: bool,
    pub is_jewel: bool,
    /// Base `subType` (`Timeless`, `Charm`, ...).
    pub sub_type: Option<String>,
    pub limit: Option<u32>,
    /// 0-based `data.jewelRadius` index.
    pub radius: Option<usize>,
    pub funcs: Vec<JewelFunc>,
    pub conquered_by: Option<Conqueror>,
    pub intuitive_leap_like: bool,
    /// Lower-cased keystone names (`fromNothingKeystones`).
    pub from_nothing: Vec<String>,
    pub alternate_class_start: Option<String>,
    pub granted: Vec<GrantedRef>,
    /// `corrupted<Rarity>JewelIncEffect` jewel data (`(rarity, percent)`).
    pub corrupted_inc_effect: Vec<(String, f64)>,
    /// Every fully parsed mod of the item.
    pub mods: Vec<Mod>,
}

impl ItemFacts {
    /// `Limited to` key: `Historic` for timeless jewels, else the item title.
    // @spec CAP-04#6.5
    pub fn limit_key(&self) -> String {
        if self.sub_type.as_deref() == Some("Timeless") {
            "Historic".to_string()
        } else {
            self.title.clone().unwrap_or_else(|| self.base_name.clone())
        }
    }

    /// Timeless / Time-Lost jewels use the per-node-type cached radius path in `buildModListForNode`.
    // @spec CAP-04#6.5, CAP-04#6.6
    pub fn is_timeless_like(&self) -> bool {
        self.base_name.contains("Time-Lost") || self.base_name.contains("Timeless Jewel")
    }
}

/// `true` when an item line applies for the item's active variant (`{variant:a,b}` prefixes).
// @spec CAP-04#6.4
fn variant_active(item: &Item, prefixes: &[String]) -> bool {
    let Some(active) = item.xml_extra.get("variant") else { return true };
    for p in prefixes {
        if let Some(list) = p.strip_prefix("variant:") {
            return list.split(',').any(|v| v.trim() == active.trim());
        }
    }
    true
}

/// Lit table field as string.
// @spec CAP-04#6.5
fn lit_str<'a>(t: &'a LitTable, k: &str) -> Option<&'a str> {
    t.get(k).and_then(Lit::as_str)
}

/// Parse an item's lines and extract its tree-relevant records.
// @spec CAP-04#6.4, CAP-04#6.5, CAP-04#6.6
pub fn item_facts(pack: &Pack, graph: &TreeGraph, parser: &ModParser, item: &Item, slot: &str) -> ItemFacts {
    let text: Vec<&str> = item.mods.iter().filter(|m| !m.bonded && variant_active(item, &m.prefixes)).map(|m| m.text.as_str()).collect();
    let mut mods = Vec::new();
    for r in parser.parse_text(&text.join("\n")) {
        if r.raw.is_some() && r.extra.is_none() {
            mods.extend(r.mods.iter().cloned());
        }
    }
    let base = pack.base(&item.base_name);
    let is_jewel = base.is_none_or(|b| pack.str(b.item_type) == "Jewel");
    let sub_type = base.and_then(|b| pack.opt_str(b.sub_type)).map(str::to_string);
    let mut f = ItemFacts {
        item_id: item.id,
        slot: slot.to_string(),
        title: item.title.clone(),
        base_name: item.base_name.clone(),
        rarity: item.rarity,
        corrupted: item.flags.corrupted,
        is_jewel,
        sub_type,
        limit: item.limit,
        radius: None,
        funcs: Vec::new(),
        conquered_by: None,
        intuitive_leap_like: false,
        from_nothing: Vec::new(),
        alternate_class_start: None,
        granted: Vec::new(),
        corrupted_inc_effect: Vec::new(),
        mods: Vec::new(),
    };
    let label = item.radius.as_deref().map(|r| r.trim().to_string());
    let variable = label.as_deref().is_some_and(|l| l.starts_with("Variable"));
    if let Some(l) = &label {
        if !variable {
            f.radius = graph.radius_index(l);
        }
    }
    let mut radius_override = None;
    let mut time_lost_override = None;
    for m in &mods {
        match (&m.value, m.name.as_str()) {
            (ModValue::List(ListPayload::JewelFunc { func_type, rule, caps }), _) => {
                f.funcs.push(JewelFunc { ftype: FuncType::parse(func_type), rule: rule.clone(), func: native_func(rule, caps) });
            }
            (ModValue::List(ListPayload::Custom(t)), "JewelData") => {
                let key = lit_str(t, "key").unwrap_or("");
                let val = t.get("value");
                match key {
                    "conqueredBy" => {
                        if let Some(Lit::Table(c)) = val {
                            let conq = c.get("conqueror").and_then(Lit::as_table);
                            f.conquered_by = Some(Conqueror {
                                seed: c.get("id").and_then(Lit::as_f64).unwrap_or(0.0),
                                id: conq.and_then(|q| q.get("id")).and_then(Lit::as_f64).unwrap_or(0.0) as u32,
                                ctype: conq.and_then(|q| lit_str(q, "type")).unwrap_or("").to_string(),
                            });
                        }
                    }
                    "intuitiveLeapLike" => f.intuitive_leap_like = val.is_some_and(Lit::truthy),
                    "radiusIndex" => radius_override = val.and_then(Lit::as_f64),
                    "timeLostJewelRadiusOverride" => time_lost_override = val.and_then(Lit::as_f64),
                    k if k.starts_with("corrupted") && k.ends_with("JewelIncEffect") => {
                        let rarity = k.trim_start_matches("corrupted").trim_end_matches("JewelIncEffect").to_string();
                        f.corrupted_inc_effect.push((rarity, val.and_then(Lit::as_f64).unwrap_or(0.0)));
                    }
                    _ => {}
                }
            }
            (ModValue::List(ListPayload::Custom(t)), "FromNothingKeystones") => {
                if let Some(k) = lit_str(t, "key") {
                    f.from_nothing.push(k.to_lowercase());
                }
            }
            (ModValue::Str(s), "GrantedPassive") => f.granted.push(GrantedRef::Name(s.clone())),
            (ModValue::List(ListPayload::Custom(t)), "GrantedPassive") => {
                if lit_str(t, "type") == Some("SinisterJewelSockets") {
                    f.granted.push(GrantedRef::SinisterSockets(t.get("count").and_then(Lit::as_f64).unwrap_or(0.0) as u32));
                }
            }
            (ModValue::Str(s), "AlternateClassStart") => f.alternate_class_start = Some(s.clone()),
            _ => {}
        }
    }
    if variable {
        f.radius = radius_override.map(|r| (r as usize).saturating_sub(1));
    }
    if let Some(r) = time_lost_override {
        f.radius = Some((r as usize).saturating_sub(1));
    }
    f.mods = mods;
    f
}

/// Attribute stat id of a passive-tree attribute word.
// @spec CAP-04#6.5
fn attr_stat(word: &str) -> Option<&'static str> {
    match word {
        "strength" => Some("Str"),
        "dexterity" => Some("Dex"),
        "intelligence" => Some("Int"),
        _ => None,
    }
}

/// Wrapper mod `{ mod = inner }`.
// @spec CAP-04#6.5
fn wrapped(name: &str, inner: Mod) -> Mod {
    Mod::new(name, ModKind::List, ModValue::List(ListPayload::Wrapped { inner: Box::new(inner), fields: Default::default() }))
}

/// Map a `jewelFuncList` rule (lower-cased PoB key) and its captures to the native closure.
// @spec CAP-04#6.5
pub fn native_func(rule: &str, caps: &[String]) -> RadiusFunc {
    let num = |i: usize| caps.get(i).and_then(|c| c.parse::<f64>().ok()).unwrap_or(0.0);
    let conv = |src: Vec<&'static str>, dst: &'static str, kind: ModKind, remove: bool, factor: Option<f64>| RadiusFunc::SimpleConv { src, dst, kind, remove, factor };
    // `<Attr> from Passives in Radius is Transformed to <Attr>`
    if let Some(rest) = rule.split_once(" from passives in radius is transformed to ") {
        if let (Some(a), Some(b)) = (attr_stat(rest.0), attr_stat(rest.1)) {
            return conv(vec![a], b, ModKind::Base, true, None);
        }
    }
    const DMG_OTHER: [&str; 5] = ["PhysicalDamage", "ColdDamage", "LightningDamage", "ChaosDamage", "ElementalDamage"];
    match rule {
        "increases and reductions to life in radius are transformed to apply to energy shield" => conv(vec!["Life"], "EnergyShield", ModKind::Inc, true, None),
        "increases and reductions to energy shield in radius are transformed to apply to armour at (%d+)%% of their value" => {
            conv(vec!["EnergyShield"], "Armour", ModKind::Inc, true, Some(num(0) / 100.0))
        }
        "increases and reductions to life in radius are transformed to apply to mana at (%d+)%% of their value" => conv(vec!["Life"], "Mana", ModKind::Inc, true, Some(num(0) / 100.0)),
        "increases and reductions to physical damage in radius are transformed to apply to cold damage" => conv(vec!["PhysicalDamage"], "ColdDamage", ModKind::Inc, true, None),
        "increases and reductions to cold damage in radius are transformed to apply to physical damage" => conv(vec!["ColdDamage"], "PhysicalDamage", ModKind::Inc, true, None),
        "increases and reductions to other damage types in radius are transformed to apply to fire damage" => conv(DMG_OTHER.to_vec(), "FireDamage", ModKind::Inc, true, None),
        "passives granting lightning resistance or all elemental resistances in radius also grant chance to block spells at (%d+)%% of its value"
        | "passives granting lightning resistance or all elemental resistances in radius also grant chance to block spell damage at (%d+)%% of its value" => {
            conv(vec!["LightningResist", "ElementalResist"], "SpellBlockChance", ModKind::Base, false, Some(num(0) / 100.0))
        }
        "passives granting cold resistance or all elemental resistances in radius also grant chance to dodge attacks at (%d+)%% of its value"
        | "passives granting cold resistance or all elemental resistances in radius also grant chance to dodge attack hits at (%d+)%% of its value" => {
            conv(vec!["ColdResist", "ElementalResist"], "AttackDodgeChance", ModKind::Base, false, Some(num(0) / 100.0))
        }
        "passives granting cold resistance or all elemental resistances in radius also grant chance to suppress spell damage at (%d+)%% of its value" => {
            conv(vec!["ColdResist", "ElementalResist"], "SpellSuppressionChance", ModKind::Base, false, Some(num(0) / 100.0))
        }
        "passives granting fire resistance or all elemental resistances in radius also grant chance to block attack damage at (%d+)%% of its value"
        | "passives granting fire resistance or all elemental resistances in radius also grant chance to block at (%d+)%% of its value" => {
            conv(vec!["FireResist", "ElementalResist"], "BlockChance", ModKind::Base, false, Some(num(0) / 100.0))
        }
        "(%d+)%% increased effect of small passive skills in radius$" => RadiusFunc::SmallEffect(num(0)),
        "(%d+)%% increased effect of notable passive skills in radius$" => RadiusFunc::NotableEffect(num(0)),
        "(%d+)%% increased effect of non%-keystone passive skills in radius" => RadiusFunc::NonKeystoneEffect(num(0)),
        "^(%w+) passive skills in radius also grant (.*)$" => {
            RadiusFunc::AlsoGrant { passive_type: caps.first().cloned().unwrap_or_default(), text: caps.get(1).cloned().unwrap_or_default(), conquered: false }
        }
        "conquered (%w+) passive skills also grant (.*)$" => {
            RadiusFunc::AlsoGrant { passive_type: caps.first().cloned().unwrap_or_default(), text: caps.get(1).cloned().unwrap_or_default(), conquered: true }
        }
        "notable passive skills in radius grant nothing" => RadiusFunc::NotableGrantNothing,
        "allocated small passive skills in radius grant nothing" => RadiusFunc::AllocatedSmallGrantNothing,
        "notable passive skills in radius are transformed to instead grant: (%d+)%% increased mana cost of skills and (%d+)%% increased spell damage" => RadiusFunc::NotableInstead(vec![
            Mod::num("ManaCost", ModKind::Inc, num(0)),
            Mod::num("Damage", ModKind::Inc, num(1)).with_flags(ModFlags::SPELL),
        ]),
        "notable passive skills in radius are transformed to instead grant: minions take (%d+)%% increased damage" => {
            RadiusFunc::NotableInstead(vec![wrapped("MinionModifier", Mod::num("DamageTaken", ModKind::Inc, num(0)))])
        }
        "notable passive skills in radius are transformed to instead grant: minions have (%d+)%% reduced movement speed" => {
            RadiusFunc::NotableInstead(vec![wrapped("MinionModifier", Mod::num("MovementSpeed", ModKind::Inc, -num(0)))])
        }
        "grants all bonuses of unallocated small passive skills in radius" => RadiusFunc::GrantUnallocatedSmall,
        _ => per_stat(rule).unwrap_or(RadiusFunc::Unmodelled),
    }
}

/// `jewelSelfFuncs` / `jewelSelfUnallocFuncs` (`getPerStat`) by lower-cased PoB key.
// @spec CAP-04#6.5
fn per_stat(rule: &str) -> Option<RadiusFunc> {
    let p = |dst: &'static str, kind: ModKind, flags: ModFlags, stat: &'static str, factor: f64| Some(RadiusFunc::PerStat { dst, kind, flags, stat, factor });
    let none = ModFlags::NONE;
    match rule {
        "adds 1 to maximum life per 3 intelligence in radius" | "adds 1 to maximum life per 3 intelligence allocated in radius" => p("Life", ModKind::Base, none, "Int", 1.0 / 3.0),
        "1% increased evasion rating per 3 dexterity allocated in radius" => p("Evasion", ModKind::Inc, none, "Dex", 1.0 / 3.0),
        "1% increased claw physical damage per 3 dexterity allocated in radius" => p("PhysicalDamage", ModKind::Inc, ModFlags::CLAW, "Dex", 1.0 / 3.0),
        "1% increased melee physical damage while unarmed per 3 dexterity allocated in radius" => p("PhysicalDamage", ModKind::Inc, ModFlags::UNARMED, "Dex", 1.0 / 3.0),
        "3% increased totem life per 10 strength in radius" | "3% increased totem life per 10 strength allocated in radius" => p("TotemLife", ModKind::Inc, none, "Str", 3.0 / 10.0),
        "adds 1 maximum lightning damage to attacks per 1 dexterity allocated in radius" => p("LightningMax", ModKind::Base, ModFlags::ATTACK, "Dex", 1.0),
        "5% increased chaos damage per 10 intelligence from allocated passives in radius" => p("ChaosDamage", ModKind::Inc, none, "Int", 5.0 / 10.0),
        "-1 strength per 1 strength on allocated passives in radius" => p("Str", ModKind::Base, none, "Str", -1.0),
        "1% additional physical damage reduction per 10 strength on allocated passives in radius" => p("PhysicalDamageReduction", ModKind::Base, none, "Str", 1.0 / 10.0),
        "2% increased life recovery rate per 10 strength on allocated passives in radius" => p("LifeRecoveryRate", ModKind::Inc, none, "Str", 2.0 / 10.0),
        "3% increased life recovery rate per 10 strength on allocated passives in radius" => p("LifeRecoveryRate", ModKind::Inc, none, "Str", 3.0 / 10.0),
        "-1 intelligence per 1 intelligence on allocated passives in radius" => p("Int", ModKind::Base, none, "Int", -1.0),
        "0.4% of energy shield regenerated per second for every 10 intelligence on allocated passives in radius"
        | "regenerate 0.4% of energy shield per second for every 10 intelligence on allocated passives in radius" => p("EnergyShieldRegenPercent", ModKind::Base, none, "Int", 0.4 / 10.0),
        "2% increased mana recovery rate per 10 intelligence on allocated passives in radius" => p("ManaRecoveryRate", ModKind::Inc, none, "Int", 2.0 / 10.0),
        "3% increased mana recovery rate per 10 intelligence on allocated passives in radius" => p("ManaRecoveryRate", ModKind::Inc, none, "Int", 3.0 / 10.0),
        "-1 dexterity per 1 dexterity on allocated passives in radius" => p("Dex", ModKind::Base, none, "Dex", -1.0),
        "2% increased movement speed per 10 dexterity on allocated passives in radius" => p("MovementSpeed", ModKind::Inc, none, "Dex", 2.0 / 10.0),
        "3% increased movement speed per 10 dexterity on allocated passives in radius" => p("MovementSpeed", ModKind::Inc, none, "Dex", 3.0 / 10.0),
        "+5% to critical strike multiplier per 10 strength on unallocated passives in radius" => p("CritMultiplier", ModKind::Base, none, "Str", 5.0 / 10.0),
        "+7% to critical strike multiplier per 10 strength on unallocated passives in radius" => p("CritMultiplier", ModKind::Base, none, "Str", 7.0 / 10.0),
        "2% reduced life recovery rate per 10 strength on unallocated passives in radius" => p("LifeRecoveryRate", ModKind::Inc, none, "Str", -2.0 / 10.0),
        "+15 to maximum mana per 10 dexterity on unallocated passives in radius" => p("Mana", ModKind::Base, none, "Dex", 15.0 / 10.0),
        "+100 to accuracy rating per 10 intelligence on unallocated passives in radius" => p("Accuracy", ModKind::Base, none, "Int", 100.0 / 10.0),
        "+125 to accuracy rating per 10 intelligence on unallocated passives in radius" => p("Accuracy", ModKind::Base, none, "Int", 125.0 / 10.0),
        "2% reduced mana recovery rate per 10 intelligence on unallocated passives in radius" => p("ManaRecoveryRate", ModKind::Inc, none, "Int", -2.0 / 10.0),
        "+3% to damage over time multiplier per 10 intelligence on unallocated passives in radius" => p("DotMultiplier", ModKind::Base, none, "Int", 3.0 / 10.0),
        "2% reduced movement speed per 10 dexterity on unallocated passives in radius" => p("MovementSpeed", ModKind::Inc, none, "Dex", -2.0 / 10.0),
        "+125 to accuracy rating per 10 dexterity on unallocated passives in radius" => p("Accuracy", ModKind::Base, none, "Dex", 125.0 / 10.0),
        _ => None,
    }
}

/// `GlobalEffect` marker tag of the Time-Lost effect mods (`unscalable`).
// @spec CAP-04#6.5
pub fn global_effect_tag() -> Tag {
    Tag::new(TagKind::GlobalEffect).with("effectType", "Global").with("unscalable", true)
}

/// Set a mod's PoB source label (`modLib.setSource`: the mod and a wrapper's inner mod).
// @spec CAP-04#6.5
pub fn labelled(mut m: Mod, label: &str) -> Mod {
    m.source_label = Some(label.to_string());
    if let ModValue::List(ListPayload::Wrapped { inner, .. }) = &mut m.value {
        inner.source_label = Some(label.to_string());
    }
    m
}
