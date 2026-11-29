//! Phase 10 Track A integration tests (`CAP-08 §6.11`):
//! 4-Profile Survival Matrix, Resource Economy & Verified 0.5.5 Remnants, and HitGeometry /
//! Cumulative Ailments across `moonlaif` and all 8 Phase 7 PoE2 0.5 archetypes.

use std::fs;
use std::path::PathBuf;

use pob2_calc::{
    evaluate_realism, evaluate_realism_from_eval, evaluate_resource_economy,
    evaluate_survival_matrix, BuildOptions, GameData, HitGeometry, Phase2Options, RealismOptions,
    RealismReport, RemnantSources, ResourceInputs, ResourceScenario, ShotgunMode, SkillCatalog,
    SurvivalConfig, SurvivalInputs, SurvivalMatrix, TargetScenario, TreeData,
};
use pob2_data::{Pack, Severity};
use pob2_mods::ModParser;

// @spec CAP-08#6.11
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// @spec CAP-08#6.11
fn load_engine_assets() -> (Pack, GameData, ModParser, TreeData, SkillCatalog) {
    let root = repo_root();
    let pack = Pack::open(root.join("packs/poe2-0_5.pack")).expect("open poe2-0_5.pack");
    let parser = if pack.has_embedded_rules() {
        ModParser::from_rules_bytes(pack.embedded_parser_rules().unwrap().unwrap()).unwrap()
    } else {
        let pb = fs::read(root.join("packs/parser-rules.json")).expect("parser-rules.json");
        ModParser::from_rules_bytes(&pb).expect("parse parser-rules.json")
    };
    let game = if pack.has_embedded_rules() {
        GameData::from_pack(&pack)
            .unwrap()
            .with_config_rules_bytes(pack.embedded_config_rules().unwrap().unwrap())
            .unwrap()
    } else {
        let cb = fs::read(root.join("packs/config-rules.json")).expect("config-rules.json");
        GameData::from_pack(&pack)
            .unwrap()
            .with_config_rules_bytes(&cb)
            .unwrap()
    };
    let tree = TreeData::new(&pack, "0_5", &parser).expect("TreeData 0_5");
    let catalog = SkillCatalog::from_pack(&pack).expect("SkillCatalog");
    (pack, game, parser, tree, catalog)
}

// @spec CAP-08#6.11
fn load_doc(pack: &Pack, rel: &str) -> pob2_model::BuildDoc {
    let path = repo_root().join(rel);
    let txt = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    pob2_model::import(&txt, Some(pack), &Default::default())
        .unwrap_or_else(|e| panic!("import {rel}: {e}"))
}

// @spec CAP-08#6.11
#[test]
fn moonlaif_and_all_8_archetypes_evaluate_4_profile_survival_deterministically() {
    let (pack, game, parser, tree, catalog) = load_engine_assets();
    let builds = [
        ("moonlaif", "fixtures/moonlaif.char.json"),
        ("01_warrior_melee_2h", "fixtures/archetypes/01_warrior_melee_2h.xml"),
        ("02_sorceress_spell_crit", "fixtures/archetypes/02_sorceress_spell_crit.xml"),
        ("03_pathfinder_ailments", "fixtures/archetypes/03_pathfinder_ailments.xml"),
        ("04_titan_tri_defence_block_deflect", "fixtures/archetypes/04_titan_tri_defence_block_deflect.xml"),
        ("05_stormweaver_weapon_sets", "fixtures/archetypes/05_stormweaver_weapon_sets.xml"),
        ("06_lich_minion_spectre", "fixtures/archetypes/06_lich_minion_spectre.xml"),
        ("07_titan_runic_ward_impale", "fixtures/archetypes/07_titan_runic_ward_impale.xml"),
        ("08_deadeye_bow_crit_conversion", "fixtures/archetypes/08_deadeye_bow_crit_conversion.xml"),
    ];

    let mut es_recharge_interrupted_seen = false;
    let mut runic_ward_persisted_seen = false;

    for (name, rel) in builds {
        let doc = load_doc(&pack, rel);
        let opts = RealismOptions {
            phase2: Phase2Options {
                build: BuildOptions::default(),
                main_socket_group: if name == "moonlaif" { Some(5) } else { None },
                main_active_skill: None,
            },
            scenario: TargetScenario::single_boss(),
            survival: SurvivalConfig {
                slam_interval_s: 4.0,
                ..Default::default()
            },
            geometry_override: None,
        };
        let (e2, r1) = evaluate_realism(&pack, &game, &parser, &tree, &catalog, &doc, &opts);
        let r2 = evaluate_realism_from_eval(&e2, &doc, &game, &opts);
        // Strictly deterministic (C2)
        assert_eq!(r1, r2, "{name}: realism must be bit-identical across runs");

        // RedFlashSlam: guaranteed <= deflected across every damage type
        let rf = &r1.survival.red_flash_slam;
        let g_phys = rf.guaranteed_max_hit.physical.expect("finite phys max hit");
        let d_phys = rf.deflected_max_hit.physical.expect("finite deflected phys max hit");
        assert!(g_phys > 0.0, "{name}: positive phys max hit");
        assert!(g_phys <= d_phys + 1e-6, "{name}: guaranteed <= deflected");
        assert!((0.0..=1.0).contains(&rf.one_shot_risk), "{name}: valid one_shot_risk");

        // PackSwarm: ES recharge interrupted on ES builds vs uninterruptible Runic Ward on 07
        if name == "moonlaif" || name == "02_sorceress_spell_crit" {
            assert!(
                !r1.survival.pack_swarm.es_recharge_active_in_swarm,
                "{name}: ES recharge must drop to 0 under 12 hits/s PackSwarm"
            );
            assert_eq!(r1.survival.pack_swarm.es_recharge_effective_per_sec, 0.0);
            es_recharge_interrupted_seen = true;
        }
        if name == "07_titan_runic_ward_impale" {
            assert!(
                r1.survival.pack_swarm.ward_recovery_per_sec > 0.0,
                "07_titan_runic_ward_impale: Runic Ward continuous 5%/s regen must persist in PackSwarm"
            );
            runic_ward_persisted_seen = true;
        }

        // SustainedDoT: Poison bypasses ES, Chaos deals 2x ES (on ES builds without CI)
        if name == "moonlaif" {
            assert!(
                r1.survival.sustained_dot.non_poison_chaos.effective_pool.unwrap()
                    < r1.survival.sustained_dot.ele_ground.effective_pool.unwrap(),
                "moonlaif: Chaos 2x ES shrinks pool vs Ele Ground"
            );
            assert!(
                r1.survival.sustained_dot.poison.effective_pool.unwrap()
                    < r1.survival.sustained_dot.non_poison_chaos.effective_pool.unwrap(),
                "moonlaif: Poison 100% ES bypass shrinks pool vs Non-Poison Chaos"
            );
        }
    }
    assert!(es_recharge_interrupted_seen);
    assert!(runic_ward_persisted_seen);
}

// @spec CAP-08#6.11
#[test]
fn red_flash_slam_ignores_evasion_and_block_on_tri_defence_titan_and_deadeye() {
    let (pack, game, parser, tree, catalog) = load_engine_assets();

    let titan = load_doc(&pack, "fixtures/archetypes/04_titan_tri_defence_block_deflect.xml");
    let opts = RealismOptions::default();
    let (e2, rep) = evaluate_realism(&pack, &game, &parser, &tree, &catalog, &titan, &opts);
    // Titan has >30% block and >0 deflect; RedFlashSlam MUST NOT average Block or Deflect into guaranteed max hit
    assert!(e2.output("EffectiveBlockChance").unwrap_or(0.0) > 10.0);
    assert!(
        rep.survival.red_flash_slam.deflected_max_hit.physical.unwrap()
            > rep.survival.red_flash_slam.guaranteed_max_hit.physical.unwrap() * 1.4,
        "DeflectedMaxHit must exceed GuaranteedMaxHit via dual-bound solver"
    );

    // Deadeye has high Evasion, which does NOT boost RedFlashSlam GuaranteedMaxHit
    let deadeye = load_doc(&pack, "fixtures/archetypes/08_deadeye_bow_crit_conversion.xml");
    let (e2_d, rep_d) = evaluate_realism(&pack, &game, &parser, &tree, &catalog, &deadeye, &opts);
    assert!(e2_d.output("Evasion").unwrap_or(0.0) > 500.0);
    // Undeflected phys max hit on a low-armour pure-evasion Deadeye stays near raw Life
    let life_d = e2_d.output("Life").unwrap_or(0.0);
    let phys_d = rep_d.survival.red_flash_slam.guaranteed_max_hit.physical.unwrap();
    assert!(
        phys_d < life_d * 2.0,
        "RedFlashSlam must force Evasion=0% (got {phys_d} vs life {life_d})"
    );
}

// @spec CAP-08#6.11
#[test]
fn mana_remnants_prevent_oom_and_geometry_scales_across_scenarios_on_archetypes() {
    let (pack, game, parser, tree, catalog) = load_engine_assets();

    // 1. Mana Remnants preventing OOM on a real Sorceress caster (`02_sorceress_spell_crit`)
    let sorc = load_doc(&pack, "fixtures/archetypes/02_sorceress_spell_crit.xml");
    let (e2_s, _) = evaluate_realism(&pack, &game, &parser, &tree, &catalog, &sorc, &RealismOptions::default());
    let mut res_inp = ResourceInputs::from_eval(&e2_s, &sorc, &game);
    // Push high endgame cast drain to prove OOM Red Flag -> Remnants rescue
    res_inp.mana_cost_per_sec = res_inp.mana_regen + 220.0;
    res_inp.hit_rate = 5.0;
    res_inp.crit_chance_frac = 0.60;
    res_inp.ele_ailment_active_prob = 1.0;

    let (oom_rep, oom_flags) = evaluate_resource_economy(&res_inp, &ResourceScenario::default());
    assert!(oom_rep.time_to_oom_no_flask_s.is_some());
    assert!(oom_flags.iter().any(|f| f.code == "resource_deficit" && f.severity == Severity::Error));

    res_inp.remnants = RemnantSources {
        mana_remnants: true,
        mana_remnants_quality: 20.0,
        potency_bonus: 0.30,
        enhanced_pickup: true,
        ..Default::default()
    };
    let (saved_rep, saved_flags) = evaluate_resource_economy(
        &res_inp,
        &ResourceScenario {
            kills_per_sec: 4.0,
            ..Default::default()
        },
    );
    assert!(saved_rep.remnants.mana_remnants_recovery_per_sec > 250.0);
    assert!(saved_rep.net_mana_rate > 0.0);
    assert!(saved_rep.time_to_oom_no_flask_s.is_none());
    assert!(saved_flags.is_empty());

    // 2. HitGeometry scaling (`Multishot` + `Split` + `Chain`) across SingleBoss / BossPlusAdds / PackClear on Deadeye
    let deadeye = load_doc(&pack, "fixtures/archetypes/08_deadeye_bow_crit_conversion.xml");
    let geom = HitGeometry {
        shotgun_mode: ShotgunMode::NoPrimaryShotgun,
        proj_count: 3.0,
        split_count: 1.0,
        chain_count: 2.0,
        fork_count: 1.0,
        fork_dmg_mult: 0.70,
        terrain_ricochet_chance: 0.40,
        ..Default::default()
    };
    let (_, g_boss) = evaluate_realism(
        &pack,
        &game,
        &parser,
        &tree,
        &catalog,
        &deadeye,
        &RealismOptions {
            scenario: TargetScenario::single_boss(),
            geometry_override: Some(geom.clone()),
            ..Default::default()
        },
    );
    let (_, g_adds) = evaluate_realism(
        &pack,
        &game,
        &parser,
        &tree,
        &catalog,
        &deadeye,
        &RealismOptions {
            scenario: TargetScenario::boss_plus_adds(),
            geometry_override: Some(geom.clone()),
            ..Default::default()
        },
    );
    let (_, g_pack) = evaluate_realism(
        &pack,
        &game,
        &parser,
        &tree,
        &catalog,
        &deadeye,
        &RealismOptions {
            scenario: TargetScenario::pack_clear(12),
            geometry_override: Some(geom),
            ..Default::default()
        },
    );
    assert!(g_boss.geometry.hits_per_use_scenario < g_adds.geometry.hits_per_use_scenario);
    assert!(g_adds.geometry.hits_per_use_scenario < g_pack.geometry.hits_per_use_scenario);
    assert!(g_pack.geometry.pack_clear_dps > g_boss.geometry.single_boss_dps * 5.0);

    // 3. Cumulative Flammability & Bleed TimeToStripES on Pathfinder ailments archetype
    let pathfinder = load_doc(&pack, "fixtures/archetypes/03_pathfinder_ailments.xml");
    let (_, pf_rep) = evaluate_realism(
        &pack,
        &game,
        &parser,
        &tree,
        &catalog,
        &pathfinder,
        &RealismOptions {
            scenario: TargetScenario::SingleBoss {
                boss_radius_m: 1.2,
                arena_wall_factor: 0.25,
                boss_has_es: true,
                boss_es_pool: 10_000.0,
                kills_per_sec: 0.0,
            },
            ..Default::default()
        },
    );
    assert!(pf_rep.geometry.flammability.rolling_window_s == 8.0);
    assert!(pf_rep.geometry.flammability.time_to_ignite_s.is_some());
    assert!(pf_rep.geometry.flammability.fight_window_ignite_uptime > 0.0);
}

// @spec CAP-08#6.11
#[test]
fn chaos_inoculation_survival_matrix_and_realism_report_serde_roundtrip() {
    let (pack, game, parser, tree, catalog) = load_engine_assets();
    let sorc = load_doc(&pack, "fixtures/archetypes/02_sorceress_spell_crit.xml");
    let (e2, rep) = evaluate_realism(&pack, &game, &parser, &tree, &catalog, &sorc, &RealismOptions::default());

    // Round-trip full RealismReport on a real build
    let rep_json = serde_json::to_string(&rep).expect("serialize RealismReport");
    let rep_back: RealismReport = serde_json::from_str(&rep_json).expect("deserialize RealismReport");
    assert_eq!(rep, rep_back);
    // Non-bleed spell build must emit None for bleed_time_to_strip_es_s
    if e2.output("BleedChance").unwrap_or(0.0) <= 0.0 {
        assert!(rep.geometry.bleed_time_to_strip_es_s.is_none());
    }

    // Chaos Inoculation + zero swarm hits + zero slam override => immune/unbounded fields serialize as null & round-trip!
    let mut ci_inp = SurvivalInputs::from_eval(&e2, &game, &SurvivalConfig::default());
    ci_inp.life = 1.0;
    ci_inp.es = 6000.0;
    ci_inp.chaos_inoculation = true;
    ci_inp.resists[4] = 1.0;
    ci_inp.dot_taken_mult[4] = 0.0;
    let ci_cfg = SurvivalConfig {
        slam_raw_override: Some(0.0),
        swarm_hits_per_sec: 0.0,
        ..Default::default()
    };
    let ci_mat = evaluate_survival_matrix(&ci_inp, &ci_cfg);
    assert!(ci_mat.red_flash_slam.guaranteed_max_hit.chaos.is_none());
    assert!(ci_mat.red_flash_slam.deflected_max_hit.chaos.is_none());
    assert!(ci_mat.red_flash_slam.red_flash_margin.is_none());
    assert!(ci_mat.pack_swarm.dt_damaging_hit_s.is_none());
    assert!(ci_mat.sustained_dot.non_poison_chaos.effective_pool.is_none());
    assert!(ci_mat.sustained_dot.poison.effective_pool.is_none());
    assert!(ci_mat.sustained_dot.bleed_standard.effective_pool.is_none());
    assert!(ci_mat.sustained_dot.bleed_aggravated.effective_pool.is_none());

    let ci_json = serde_json::to_string(&ci_mat).expect("serialize CI SurvivalMatrix");
    let ci_back: SurvivalMatrix = serde_json::from_str(&ci_json).expect("deserialize CI SurvivalMatrix");
    assert_eq!(ci_mat, ci_back);

    // Subnormal negative mana deficit must never produce Some(INFINITY)
    let mut res_inp = ResourceInputs::from_eval(&e2, &sorc, &game);
    res_inp.mana_cost_per_sec = res_inp.mana_regen + 1e-320;
    let (res_rep, _) = evaluate_resource_economy(&res_inp, &ResourceScenario::default());
    assert!(res_rep.time_to_oom_no_flask_s.is_none());
    assert!(res_rep.time_to_oom_with_boss_flasks_s.is_none());
}
