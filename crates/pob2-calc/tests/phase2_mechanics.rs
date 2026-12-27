//! CAP-08 / CAP-06 / CAP-10 mechanics on small hand-built PoB XML builds (real 0.5 Data Pack):
//! the natively registered Bonestorm `preDamageFunc`, unsupported-hook attribution to the main
//! skill only, crossbow ammo / reload, the Withered debuff and per-query `customMods` merging.
//! Expectations are PoB2 formulas (CalcOffence / CalcPerform / ConfigTab), not oracle captures.

mod common;

use std::sync::OnceLock;

use common::*;
use pob2_calc::config::ConfigValueIn;
use pob2_calc::{evaluate_build_phase2, BuildOptions, ConfigOverrides, Phase2Evaluation, Phase2Options, SkillCatalog};
use pob2_model::{import, BuildDoc, ConfigValue, ImportOptions};

fn catalog() -> &'static SkillCatalog {
    static C: OnceLock<SkillCatalog> = OnceLock::new();
    C.get_or_init(|| SkillCatalog::from_pack(pack()).expect("skill catalog"))
}

/// One `<Gem>` element.
fn gem(game_id: &str, skill_id: &str, name: &str, level: u32) -> String {
    format!(r#"<Gem enabled="true" enableGlobal1="true" enableGlobal2="true" count="1" gemId="{game_id}" skillId="{skill_id}" nameSpec="{name}" level="{level}" quality="0" corrupted="false" corruptLevel="0"/>"#)
}

/// One `<Skill>` socket group.
fn group(label: &str, gems: &[String]) -> String {
    format!(r#"<Skill enabled="true" label="{label}" mainActiveSkill="1" includeInFullDPS="false" set1="true" set2="true">{}</Skill>"#, gems.concat())
}

/// A minimal PoB2 XML build: class, level, socket groups, items (text, slot) and custom block.
fn build_xml(class: &str, class_id: u32, groups: &[String], items: &[(&str, &str)], custom: &str) -> String {
    let mut item_xml = String::new();
    let mut slots = String::new();
    for (i, (text, slot)) in items.iter().enumerate() {
        item_xml.push_str(&format!("<Item id=\"{}\">\n{text}\n</Item>", i + 1));
        slots.push_str(&format!(r#"<Slot name="{slot}" itemId="{}"/>"#, i + 1));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<PathOfBuilding2>
<Build level="80" className="{class}" ascendClassName="None" mainSocketGroup="1" targetVersion="0_1"/>
<Skills activeSkillSet="1" defaultGemLevel="normalMaximum" defaultGemQuality="0"><SkillSet id="1">{}</SkillSet></Skills>
<Tree activeSpec="1"><Spec treeVersion="1_0" classId="{class_id}" ascendClassId="0" nodes="" masteryEffects=""/></Tree>
<Items activeItemSet="1" useSecondWeaponSet="false">{item_xml}<ItemSet id="1" useSecondWeaponSet="false">{slots}</ItemSet></Items>
<Config activeConfigSet="1"><ConfigSet id="1" title="Default"><CustomModifierBlock enabled="true" title="Default">{custom}</CustomModifierBlock></ConfigSet></Config>
</PathOfBuilding2>"#,
        groups.concat()
    )
}

/// Import a hand-built XML.
fn doc(xml: &str) -> BuildDoc {
    import(xml, Some(pack()), &ImportOptions::default()).expect("hand-built XML imports")
}

/// Evaluate `group` of `doc` under `overrides`.
fn eval(doc: &BuildDoc, group: u32, overrides: ConfigOverrides) -> Phase2Evaluation {
    let opts = Phase2Options { build: BuildOptions { overrides, ..Default::default() }, main_socket_group: Some(group), main_active_skill: None };
    evaluate_build_phase2(pack(), game(), parser(), tree_data(), catalog(), doc, &opts)
}

/// Offence output `k` (panics with the key when absent).
fn out(e: &Phase2Evaluation, k: &str) -> f64 {
    e.output(k).unwrap_or_else(|| panic!("output {k} missing"))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * f64::max(1.0, b.abs())
}

const BONESTORM_HOOK: &str = "skills:skills.BonestormPlayer.preDamageFunc";
const TEMPER_WEAPON_HOOK: &str = "skills:skills.TemperWeaponPlayer.preDamageFunc";
const UNPORTED_HOOK: &str = "skills:test.SyntheticUnported.preDamageFunc";

/// Witch with Essence Drain (group 1), Bonestorm (group 2) and Temper Weapon (group 3).
fn witch() -> BuildDoc {
    witch_with_essence_drain_set(1)
}

/// [`witch`] with Essence Drain's `stat_set`-th stat set selected (1 = Projectile, 2 = Damage over Time).
fn witch_with_essence_drain_set(stat_set: u32) -> BuildDoc {
    let essence_drain = gem("Metadata/Items/Gems/SkillGemEssenceDrain", "EssenceDrainPlayer", "Essence Drain", 20)
        .replacen("/>", &format!(r#"><StatSetIndex grantedEffect="EssenceDrainPlayer" index="{stat_set}"/></Gem>"#), 1);
    doc(&build_xml(
        "Witch",
        1,
        &[
            group("Essence Drain", &[essence_drain]),
            group("Bonestorm", &[gem("Metadata/Items/Gem/SkillGemBonestorm", "BonestormPlayer", "Bonestorm", 20)]),
            group("Temper Weapon", &[gem("Metadata/Items/Gem/SkillGemAscendancyTemperWeapon", "TemperWeaponPlayer", "Temper Weapon", 16)]),
            group("Wither", &[gem("Metadata/Items/Gems/SkillGemWither", "WitherPlayer", "Wither", 20)]),
        ],
        &[("Rarity: NORMAL\nWooden Club", "Weapon 1")],
        "",
    ))
}

#[test]
fn bonestorm_hook_is_registered_natively() {
    assert!(pob2_calc::hooks::is_native(BONESTORM_HOOK));
    assert!(catalog().hook_implemented(BONESTORM_HOOK));
    assert!(pob2_calc::hooks::is_native(TEMPER_WEAPON_HOOK));
    assert!(catalog().hook_implemented(TEMPER_WEAPON_HOOK));
    assert!(!pob2_calc::hooks::is_native(UNPORTED_HOOK) && !catalog().hook_implemented(UNPORTED_HOOK));
    assert_eq!(pob2_calc::hooks::kind(BONESTORM_HOOK), "preDamageFunc");
    assert!(pob2_calc::hooks::native("skills:skills.BonestormPlayer.initialFunc").is_none());
}

#[test]
fn bonestorm_pre_damage_sets_stage_hit_and_channel_times() {
    let e = eval(&witch(), 2, ConfigOverrides::default());
    assert_eq!(e.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("BonestormPlayer"));
    // Stage 1 (CalcActiveSkill multiStage), one projectile: hitTimeMultiplier =
    // channelTimeMultiplier = ceil(1 / 1) = 1, dpsMultiplier = 1.
    assert_eq!(out(&e, "ProjectileCount"), 1.0);
    assert_eq!(out(&e, "DpsMultiplier"), 1.0);
    // Cast time 0.125 s ⇒ Time·1 < 0.3, so the channelRelease minimum channel time binds.
    assert!(out(&e, "Time") < 0.3);
    assert!(close(out(&e, "HitTime"), 0.3));
    assert!(close(out(&e, "HitSpeed"), 1.0 / 0.3));
    assert!(close(out(&e, "ChannelTime"), 0.3));
    assert!(close(out(&e, "ChannelSpeed"), out(&e, "Speed")));
    // DPS runs at the hit rate, not the cast rate.
    assert!(close(out(&e, "TotalDPS"), out(&e, "AverageDamage") * out(&e, "HitSpeed")));
    // A native hook reports nothing.
    assert!(e.diagnostics.iter().all(|d| !d.subject.contains(BONESTORM_HOOK) && !d.message.contains(BONESTORM_HOOK)));
}

#[test]
fn unsupported_hooks_attach_only_to_their_own_main_skill() {
    let doc = witch();
    // Inject a synthetic unregistered hook onto TemperWeaponPlayer in an isolated catalog copy so
    // the diagnostic attribution contract stays strictly tested even though all 16/16 pack hooks are native.
    let mut synthetic_cat = catalog().clone();
    synthetic_cat.effects.get_mut("TemperWeaponPlayer").expect("TemperWeaponPlayer effect").hooks.push(UNPORTED_HOOK.to_string());
    let eval_syn = |main_group: u32| {
        let opts = Phase2Options { build: BuildOptions::default(), main_socket_group: Some(main_group), main_active_skill: None };
        evaluate_build_phase2(common::pack(), common::game(), common::parser(), common::tree_data(), &synthetic_cat, &doc, &opts)
    };
    let has = |e: &Phase2Evaluation, h: &str| e.unsupported_hooks().iter().any(|d| d.data.as_ref().and_then(|v| v["hook"].as_str()) == Some(h) || d.subject.contains(h));
    // Essence Drain main: Temper Weapon's synthetic unported hook (group 3) stays a group-3 diagnostic.
    let ed = eval_syn(1);
    assert!(!has(&ed, UNPORTED_HOOK));
    let tw_diag = ed.diagnostics.iter().find(|d| d.code == "skill.unsupported_hook" && d.data.as_ref().and_then(|v| v["hook"].as_str()) == Some(UNPORTED_HOOK)).expect("group-3 hook diagnostic kept");
    assert_eq!(tw_diag.subject, "group 3 TemperWeaponPlayer");
    assert_eq!(tw_diag.data.as_ref().map(|v| (v["group"].as_u64(), v["skill"].as_str().map(str::to_string))), Some((Some(3), Some("TemperWeaponPlayer".into()))));
    // Temper Weapon main: its synthetic hook is attributed (skill + offence).
    let tw = eval_syn(3);
    assert!(has(&tw, UNPORTED_HOOK));
    assert!(tw.unsupported_hooks().iter().any(|d| d.code == "calc.unsupported_hook"));
    // Real Temper Weapon (without synthetic hook) and Bonestorm are both native: zero warnings.
    assert!(!has(&eval(&doc, 3, ConfigOverrides::default()), TEMPER_WEAPON_HOOK));
    assert!(!has(&eval(&doc, 2, ConfigOverrides::default()), BONESTORM_HOOK));
}

#[test]
fn withered_stacks_raise_enemy_damage_over_time_taken() {
    let hit = witch();
    let ten = || ConfigOverrides::default().set("multiplierWitheredStackCount", ConfigValue::Number(10.0));
    // Essence Drain's projectile hit does not change.
    let (base, withered) = (eval(&hit, 1, ConfigOverrides::default()), eval(&hit, 1, ten()));
    assert_eq!((out(&base, "ChaosEffMult"), out(&withered, "ChaosEffMult")), (1.0, 1.0));
    assert_eq!(out(&withered, "TotalDPS"), out(&base, "TotalDPS"));
    // Its second stat set, the damage over time, takes 5% more per stack, at most 10 stacks.
    let dot = witch_with_essence_drain_set(2);
    let (base, withered) = (eval(&dot, 1, ConfigOverrides::default()), eval(&dot, 1, ten()));
    assert!(close(out(&withered, "TotalDot"), 1.5 * out(&base, "TotalDot")));
    let capped = eval(&dot, 1, ConfigOverrides::default().set("multiplierWitheredStackCount", ConfigValue::Number(25.0)));
    assert_eq!(out(&capped, "TotalDot"), out(&withered, "TotalDot"), "stacks above the limit add nothing");
}

/// Mercenary with a plain Sturdy Crossbow and Shockburst Shards.
fn mercenary() -> BuildDoc {
    let bow = "Rarity: NORMAL\nSturdy Crossbow\nQuality: 0\nImplicits: 0";
    doc(&build_xml(
        "Mercenary",
        9,
        &[group("Shockburst Shards", &[gem("Metadata/Items/Gem/SkillGemGalvanicShards", "ShockburstShardsAmmoPlayer", "Shockburst Shards", 20)])],
        &[(bow, "Weapon 1")],
        "",
    ))
}

#[test]
fn crossbow_bolt_skill_reloads_from_its_ammo_skill() {
    let e = eval(&mercenary(), 1, ConfigOverrides::default());
    // Data.lua display order makes the bolt skill the gem's primary effect.
    assert_eq!(e.main_skill.as_ref().map(|m| m.effect_id.as_str()), Some("ShockburstShardsPlayer"));
    let (bolts, eff_bolts, rate) = (out(&e, "BoltCount"), out(&e, "EffectiveBoltCount"), out(&e, "FiringRate"));
    let (reload, eff_reload, firing) = (out(&e, "ReloadTime"), out(&e, "EffectiveReloadTime"), out(&e, "TotalFiringTime"));
    assert!(bolts >= 1.0 && eff_bolts == bolts);
    // Base reload 0.75 s scaled by ReloadSpeed / Speed modifiers.
    assert!(reload > 0.0 && reload <= 0.75 + 1e-12, "reload {reload}");
    assert!(close(out(&e, "ReloadRate"), 1.0 / reload));
    assert!(close(eff_reload, reload));
    assert!(close(firing, eff_bolts / rate));
    // Speed is the reload-averaged firing rate.
    assert!(close(out(&e, "Speed"), eff_bolts / (firing + eff_reload)));
    assert!(out(&e, "Speed") < rate);
}

#[test]
fn per_query_custom_mods_override_merges_with_saved_blocks() {
    let mut saved: std::collections::BTreeMap<String, ConfigValueIn> = Default::default();
    saved.insert("customMods".into(), ConfigValue::String("saved legacy".into()));
    let set = |t: &str| ConfigOverrides::default().set("customMods", ConfigValue::String(t.into()));
    // An override of the legacy var is appended even when blocks have text.
    assert_eq!(pob2_calc::config::legacy_custom_mods(&set("10% increased Damage"), &saved, true).as_deref(), Some("10% increased Damage"));
    assert_eq!(pob2_calc::config::legacy_custom_mods(&set("x"), &saved, false).as_deref(), Some("x"));
    // The saved legacy text applies only when no block has text.
    assert_eq!(pob2_calc::config::legacy_custom_mods(&ConfigOverrides::default(), &saved, true), None);
    assert_eq!(pob2_calc::config::legacy_custom_mods(&ConfigOverrides::default(), &saved, false).as_deref(), Some("saved legacy"));

    // End to end: saved block + per-query `customMods` override both apply.
    let doc = doc(&build_xml(
        "Witch",
        1,
        &[group("Essence Drain", &[gem("Metadata/Items/Gems/SkillGemEssenceDrain", "EssenceDrainPlayer", "Essence Drain", 20)])],
        &[],
        "+40 to maximum Life",
    ));
    let base = eval(&doc, 1, ConfigOverrides::default());
    let both = eval(&doc, 1, set("+60 to maximum Life"));
    let custom_life = |e: &Phase2Evaluation| e.config.player_mods.iter().filter(|m| m.name == "Life" && m.source_label.as_deref().is_some_and(|l| l.starts_with("Custom"))).filter_map(|m| m.number()).sum::<f64>();
    assert_eq!(custom_life(&base), 40.0);
    assert_eq!(custom_life(&both), 100.0);
    assert!(both.config.player_mods.iter().any(|m| m.name == "Life" && m.source_label.as_deref() == Some("Custom")));
    assert!(both.config.player_mods.iter().any(|m| m.name == "Life" && m.source_label.as_deref() == Some("Custom:Default")));
    assert!(out(&both, "Life") > out(&base, "Life"));
    // `customMods` is applied, so overriding it never raises the "not in the schema" warning;
    // a genuinely unknown var still does.
    let unknown = |e: &Phase2Evaluation, var: &str| e.config.diagnostics.iter().chain(e.diagnostics.iter()).any(|d| d.code == "config.unknown_option" && d.subject == var);
    assert!(!unknown(&both, "customMods"));
    let bogus = eval(&doc, 1, ConfigOverrides::default().set("notARealConfigVar", ConfigValue::Number(1.0)));
    assert!(unknown(&bogus, "notARealConfigVar"));
    // The `custom_mods` field still replaces every block (oracle `set_custom_mods`).
    let replaced = eval(&doc, 1, ConfigOverrides { custom_mods: Some("+60 to maximum Life".into()), ..Default::default() });
    assert_eq!(custom_life(&replaced), 60.0);
}

/// One `<Skill>` socket group with an explicit `enabled` state.
fn group_enabled(label: &str, enabled: bool, gems: &[String]) -> String {
    group(label, gems).replacen(r#"enabled="true""#, &format!(r#"enabled="{enabled}""#), 1)
}

/// Gem `game_id`'s stat requirements at `level` (`calcLib.getGemStatRequirement`).
fn gem_reqs(game_id: &str, level: u32) -> [f64; 3] {
    let g = catalog().gem_by_game_id(game_id).expect("gem");
    let e = catalog().effect(&g.granted_effect_id).expect("effect");
    let lr = e.level(level).expect("level row").level_requirement;
    let r = |m| pob2_calc::gem::gem_stat_requirement(lr, m, e.support);
    [r(g.req_str), r(g.req_dex), r(g.req_int)]
}

#[test]
fn req_attributes_include_gem_and_support_gem_rows() {
    const ED: &str = "Metadata/Items/Gems/SkillGemEssenceDrain";
    const SUPPORTS: [(&str, &str, &str); 3] = [
        ("Metadata/Items/Gems/SupportGemBrutality", "SupportBrutalityPlayer", "Brutality I"),
        ("Metadata/Items/Gems/SupportGemHeavySwing", "SupportMeleePhysicalDamagePlayer", "Heavy Swing"),
        ("Metadata/Items/Gems/SupportGemCloseCombatTwo", "SupportCloseCombatPlayerTwo", "Close Combat II"),
    ];
    let sup: Vec<String> = SUPPORTS.iter().map(|(g, s, n)| gem(g, s, n, 1)).collect();
    // Enabled support gems count 5 per colour; the disabled group's supports do not.
    let mut colour = [0.0; 3];
    for (_, sid, _) in SUPPORTS {
        let c = catalog().effect(sid).and_then(|e| e.color).expect("support colour") as usize;
        colour[c - 1] += 5.0;
    }
    let build = |level: u32| {
        doc(&build_xml(
            "Witch",
            1,
            &[
                group("Essence Drain", &[vec![gem(ED, "EssenceDrainPlayer", "Essence Drain", level)], sup.clone()].concat()),
                group_enabled("Disabled", false, &[vec![gem(ED, "EssenceDrainPlayer", "Essence Drain", 20)], sup.clone(), sup.clone()].concat()),
            ],
            &[],
            "",
        ))
    };
    for level in [1, 20] {
        let e = eval(&build(level), 1, ConfigOverrides::default());
        let g = gem_reqs(ED, level);
        for (i, k) in ["ReqStr", "ReqDex", "ReqInt"].iter().enumerate() {
            assert_eq!(e.output(k).unwrap_or(0.0), f64::max(g[i], colour[i]), "level {level} {k}");
        }
    }
    assert!(gem_reqs(ED, 20)[2] > 15.0, "level-20 Essence Drain must drive ReqInt above the support row");
}

#[test]
fn upfront_cost_per_second_is_cost_times_use_speed() {
    let e = eval(&witch(), 1, ConfigOverrides::default());
    let (cost, speed) = (out(&e, "ManaCost"), out(&e, "Speed"));
    assert!(cost > 0.0 && speed > 0.0);
    let repeats = e.output("Repeats").unwrap_or(1.0);
    assert!(close(out(&e, "ManaPerSecondCost"), cost * speed / repeats), "{} vs {}", out(&e, "ManaPerSecondCost"), cost * speed / repeats);
    assert_eq!(out(&e, "ManaPerSecondHasCost"), 1.0);
    // Without Eldritch Battery the cost stays on Mana.
    assert_eq!(e.output("ESPerSecondCost").unwrap_or(0.0), 0.0);
}
