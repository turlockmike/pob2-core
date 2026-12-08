//! Phase 12 Step 0 — Empirical hot-path micro-profiler for `pob2-calc` (`--release`).
//!
//! Run uninstrumented timings:
//!   cargo run --release -p pob2-calc --example phase12_profile
//! Run with exact `ModDB` call/lookup/clone counters:
//!   cargo run --release -p pob2-calc --example phase12_profile --features profile-counters

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use pob2_calc::buffs::{collect_effects, exposure_facts, split_global_effects};
use pob2_calc::config::ConfigContext;
use pob2_calc::constants::GameData;
use pob2_calc::defence::{defence, life_mana_spirit};
use pob2_calc::ehp::build_defence_estimations;
use pob2_calc::equipment::{equipment_state, equipment_state_parsed, parse_build_items, EquipmentOptions};
use pob2_calc::fulldps::{evaluate_full_dps, FullDpsOptions, FullDpsSelection};
use pob2_calc::gem::SkillCatalog;
use pob2_calc::minions::{create_minion_skills, minion_offence};
use pob2_calc::offence::offence;
use pob2_calc::overlay::{whatif, Engine, OverlayEdit, WhatifOptions};
use pob2_calc::perform::{
    attribs_conditions, charges, init_env, merge_keystones, misc_buffs, perform, requirements,
    PerformOptions,
};
use pob2_calc::phase1::{tree_input, BuildOptions, TreeData};
use pob2_calc::phase2::{
    evaluate_build_phase2, main_skill_facts, minion_setups, non_damaging_ailments,
    skill_exposure_sources, skill_type_counts, Phase2Options,
};
use pob2_calc::reservation::reservation_entries;
use pob2_calc::skills::{
    main_group_weapon_set, resolve_skills, resolve_skills_scoped, SkillContext, SkillOptions,
    SkillScope,
};
use pob2_calc::snapshot::{BaseSnapshot, DeltaRequest, TreeEdit};
use pob2_calc::sweep::{
    item_sweep, node_power, select_candidates, ItemCandidate, SweepSpec, UpgradeSpec,
};
use pob2_data::Pack;
use pob2_model::{import, BuildDoc, ImportOptions};
use pob2_mods::ModParser;
use pob2_tree::{Allocation, EffectiveTree, TreeItems, TreeOptions};

const WARMUP: usize = 10;
const ITERS: usize = 200;

struct Stats {
    mean_us: f64,
    median_us: f64,
    p95_us: f64,
}

// @spec CAP-08#10.2
fn measure<T>(iters: usize, mut f: impl FnMut() -> T) -> (Stats, T) {
    for _ in 0..WARMUP.min(iters.max(1)) {
        std::hint::black_box(f());
    }
    let mut samples = Vec::with_capacity(iters);
    let mut last = None;
    for _ in 0..iters {
        let t0 = Instant::now();
        let out = f();
        let dt = t0.elapsed().as_secs_f64() * 1e6;
        std::hint::black_box(&out);
        samples.push(dt);
        last = Some(out);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let mean_us = samples.iter().sum::<f64>() / samples.len() as f64;
    let median_us = samples[samples.len() / 2];
    let p95_us = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
    (Stats { mean_us, median_us, p95_us }, last.expect("iters >= 1"))
}

// @spec CAP-08#10.2
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// @spec CAP-08#10.2
fn load_doc(rel: &str, pack: &Pack) -> BuildDoc {
    let raw = std::fs::read_to_string(repo().join(rel)).expect("read fixture");
    import(&raw, Some(pack), &ImportOptions::default()).expect("import fixture")
}

#[cfg(feature = "profile-counters")]
// @spec CAP-03#5
fn print_counters(label: &str, c: pob2_mods::ProfileCounters) {
    let total_q = c.sum + c.more + c.flag + c.override_val + c.list + c.tabulate + c.has_mod;
    let hit_pct = if c.bucket_lookups > 0 {
        100.0 * c.bucket_hits as f64 / c.bucket_lookups as f64
    } else {
        0.0
    };
    println!(
        "  [COUNTERS] {label:<28} queries={total_q:>7} (sum={} more={} flag={} ovr={} list={} tab={} has={}) | buckets={} (hit={:.1}% miss={}) mods_scanned={} | add_mod={} new={} clone={}",
        c.sum,
        c.more,
        c.flag,
        c.override_val,
        c.list,
        c.tabulate,
        c.has_mod,
        c.bucket_lookups,
        hit_pct,
        c.bucket_misses,
        c.mods_scanned,
        c.add_mod,
        c.moddb_new,
        c.moddb_clones
    );
}

// @spec CAP-08#10.2
#[allow(clippy::too_many_arguments)]
fn profile_build(
    name: &str,
    rel: &str,
    fulldps_sel: FullDpsSelection,
    pack: &Pack,
    game: &GameData,
    parser: &ModParser,
    tree: &TreeData,
    cat: &SkillCatalog,
) {
    let doc = load_doc(rel, pack);
    let opts = Phase2Options::default();
    let ws = main_group_weapon_set(&doc, opts.main_socket_group).clamp(1, 2);
    let cx = SkillContext { catalog: cat, game };

    println!("\n======================================================================");
    println!("BUILD: {name} ({rel}) | ws={ws} | groups={} | fulldps={fulldps_sel:?}", doc.groups().len());
    println!("======================================================================");

    let (st_cfg, config) = measure(ITERS, || {
        ConfigContext::resolve(
            &game.config,
            parser,
            doc.active_config_set(),
            &doc.config.quest_stats,
            &opts.build.overrides,
            doc.character.level,
        )
    });

    let (st_tree_items, items) = measure(ITERS, || TreeItems::from_doc(pack, &tree.ctx.graph, parser, &doc));
    let alloc = Allocation::from_doc(&doc);
    let tree_opts = TreeOptions { weapon_set: ws, ignore_jewel_limits: config.flag("ignoreJewelLimits"), ..Default::default() };
    let (st_tree, tinput) = measure(ITERS, || {
        let eff = EffectiveTree::build(&tree.ctx, parser, alloc.clone(), &items, tree_opts.clone());
        tree_input(&eff, Arc::clone(&tree.catalog))
    });

    let (st_eq_fresh, equipment) = measure(ITERS, || {
        equipment_state(game, parser, &doc, &tinput, &config, &EquipmentOptions { weapon_set: ws, ..Default::default() })
    });
    let parsed_items = parse_build_items(game, parser, &doc);
    let (st_eq_cached, _) = measure(ITERS, || {
        equipment_state_parsed(
            game,
            parser,
            &doc,
            &parsed_items,
            &tinput,
            &config,
            &EquipmentOptions { weapon_set: ws, ..Default::default() },
        )
    });

    // Pass 1 setup so Pass 2 measures the exact populated perform() path
    let sopts = SkillOptions {
        weapon_set: Some(ws),
        main_socket_group: opts.main_socket_group,
        main_active_skill: opts.main_active_skill,
        ..Default::default()
    };
    let mut env0 = init_env(game, &doc, &tinput, &config, &equipment, &PerformOptions::default());
    perform(&mut env0);
    let mut set0 = resolve_skills(&cx, &doc, &equipment, &env0.player, &sopts);
    let buffs: Vec<_> = set0.skills.iter_mut().map(split_global_effects).collect();
    let mut popts = PerformOptions {
        main_skill: set0.main().map(|s| main_skill_facts(cat, s)),
        skill_exposure: skill_exposure_sources(&env0, &set0),
        skill_type_counts: Some(skill_type_counts(cat, &set0)),
        ..Default::default()
    };
    let mut mdiag = Vec::new();
    let (msetups, main_minion) = minion_setups(pack, game, cat, &env0, &set0, &mut mdiag);
    let mut effects = collect_effects(&env0, cat, &set0, &buffs, &[]);
    (effects.exposure, effects.frost_bomb_exposure_cap) = exposure_facts(&env0, &set0);
    let reservations = reservation_entries(cat, &set0);
    let gem_reqs = set0.requirements.clone();
    let _ = &mut popts;

    let (st_init_env, _) = measure(ITERS, || init_env(game, &doc, &tinput, &config, &equipment, &popts));

    // Perform sub-stage timings (measured over a fresh initialized env each iter)
    let (st_perform_total, env_done) = measure(ITERS, || {
        let mut env = init_env(game, &doc, &tinput, &config, &equipment, &popts);
        env.skill_effects = Some(effects.clone());
        env.skill_reservations = reservations.clone();
        env.skill_requirements = gem_reqs.clone();
        env.minion_setups = msetups.clone();
        env.main_minion = main_minion;
        perform(&mut env);
        env
    });

    let (st_perf_pools_sub, _) = measure(ITERS, || {
        let mut env = init_env(game, &doc, &tinput, &config, &equipment, &popts);
        let t0 = Instant::now();
        merge_keystones(&mut env);
        attribs_conditions(&mut env);
        requirements(&mut env);
        let dt_attr = t0.elapsed();
        let t1 = Instant::now();
        charges(&mut env);
        misc_buffs(&mut env);
        let dt_buff = t1.elapsed();
        let t2 = Instant::now();
        life_mana_spirit(&mut env);
        defence(&mut env);
        let dt_def = t2.elapsed();
        (dt_attr, dt_buff, dt_def)
    });
    let _ = st_perf_pools_sub;

    // Fine-grained perform sub-stage breakdown (200 warm runs)
    let mut perf_attr_us = Vec::with_capacity(ITERS);
    let mut perf_buff_us = Vec::with_capacity(ITERS);
    let mut perf_def_us = Vec::with_capacity(ITERS);
    let mut perf_only_us = Vec::with_capacity(ITERS);
    let mut perf_no_minions_us = Vec::with_capacity(ITERS);
    for iter in 0..(WARMUP + ITERS) {
        let mut env = init_env(game, &doc, &tinput, &config, &equipment, &popts);
        env.skill_effects = Some(effects.clone());
        env.skill_reservations = reservations.clone();
        env.skill_requirements = gem_reqs.clone();
        env.minion_setups = msetups.clone();
        env.main_minion = main_minion;
        let t0 = Instant::now();
        perform(&mut env);
        let dt = t0.elapsed().as_secs_f64() * 1e6;

        let mut env_nm = init_env(game, &doc, &tinput, &config, &equipment, &popts);
        env_nm.skill_effects = Some(effects.clone());
        env_nm.skill_reservations = reservations.clone();
        env_nm.skill_requirements = gem_reqs.clone();
        let t_nm = Instant::now();
        perform(&mut env_nm);
        let dt_nm = t_nm.elapsed().as_secs_f64() * 1e6;
        if iter >= WARMUP {
            perf_only_us.push(dt);
            perf_no_minions_us.push(dt_nm);
        }

        let mut env_s = init_env(game, &doc, &tinput, &config, &equipment, &popts);
        let ta = Instant::now();
        merge_keystones(&mut env_s);
        attribs_conditions(&mut env_s);
        requirements(&mut env_s);
        let da = ta.elapsed().as_secs_f64() * 1e6;
        let tb = Instant::now();
        charges(&mut env_s);
        misc_buffs(&mut env_s);
        let db = tb.elapsed().as_secs_f64() * 1e6;
        let tc = Instant::now();
        life_mana_spirit(&mut env_s);
        defence(&mut env_s);
        let dc = tc.elapsed().as_secs_f64() * 1e6;
        if iter >= WARMUP {
            perf_attr_us.push(da);
            perf_buff_us.push(db);
            perf_def_us.push(dc);
        }
    }
    let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let med = |v: &mut [f64]| {
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 2]
    };

    let (st_ehp, _) = measure(ITERS, || {
        let mut env_e = init_env(game, &doc, &tinput, &config, &equipment, &popts);
        env_e.skill_effects = Some(effects.clone());
        env_e.skill_reservations = reservations.clone();
        env_e.skill_requirements = gem_reqs.clone();
        env_e.minion_setups = msetups.clone();
        env_e.main_minion = main_minion;
        perform(&mut env_e);
        let t0 = Instant::now();
        let r = build_defence_estimations(&mut env_e, &config);
        (t0.elapsed().as_secs_f64() * 1e6, r)
    });
    let _ = st_ehp;
    let mut ehp_only_us = Vec::with_capacity(ITERS);
    for iter in 0..(WARMUP + ITERS) {
        let mut env_e = init_env(game, &doc, &tinput, &config, &equipment, &popts);
        env_e.skill_effects = Some(effects.clone());
        env_e.skill_reservations = reservations.clone();
        env_e.skill_requirements = gem_reqs.clone();
        env_e.minion_setups = msetups.clone();
        env_e.main_minion = main_minion;
        perform(&mut env_e);
        let t0 = Instant::now();
        std::hint::black_box(build_defence_estimations(&mut env_e, &config));
        if iter >= WARMUP {
            ehp_only_us.push(t0.elapsed().as_secs_f64() * 1e6);
        }
    }

    let (st_skills_all, set_done) = measure(ITERS, || resolve_skills(&cx, &doc, &equipment, &env_done.player, &sopts));
    let (st_skills_scoped, _) = measure(ITERS, || {
        resolve_skills_scoped(&cx, &doc, &equipment, &env_done.player, &sopts, SkillScope::MainAnd(&["ChillMax", "ShockMax"]))
    });

    let class_id = game.class_base(&tinput.tree_version, &doc.character.class).map(|c| c.id);
    let mut env_off = init_env(game, &doc, &tinput, &config, &equipment, &popts);
    env_off.skill_effects = Some(effects.clone());
    env_off.skill_reservations = reservations.clone();
    env_off.skill_requirements = gem_reqs.clone();
    env_off.minion_setups = msetups.clone();
    env_off.main_minion = main_minion;
    perform(&mut env_off);
    let mut set_off = resolve_skills(&cx, &doc, &equipment, &env_off.player, &sopts);
    for s in set_off.skills.iter_mut() {
        split_global_effects(s);
    }
    non_damaging_ailments(game, &env_off.player, &mut env_off.enemy, &mut env_off.output, &set_off);

    let (st_effects, _) = measure(ITERS, || {
        let mut e = collect_effects(&env0, cat, &set0, &buffs, &[]);
        (e.exposure, e.frost_bomb_exposure_cap) = exposure_facts(&env0, &set0);
        let r = reservation_entries(cat, &set0);
        (e, r)
    });
    let (st_nda, _) = measure(ITERS, || {
        let mut enemy_tmp = env_off.enemy.clone();
        let mut out_tmp = env_off.output.clone();
        non_damaging_ailments(game, &env_off.player, &mut enemy_tmp, &mut out_tmp, &set_off);
        (enemy_tmp, out_tmp)
    });

    let (st_offence, _) = measure(ITERS, || {
        if let Some(mi) = set_off.main_skill {
            let mut s = set_off.skills[mi].clone();
            std::hint::black_box(offence(&env_off, &config, cat, &mut s, class_id));
        }
    });

    let (st_minions_setup, _) = measure(ITERS, || {
        let mut d = Vec::new();
        minion_setups(pack, game, cat, &env0, &set0, &mut d)
    });
    let mut minion_off_us = Vec::with_capacity(ITERS);
    if env_off.minion.is_some() {
        if let Some(mi) = set_off.main_skill {
            for iter in 0..(WARMUP + ITERS) {
                let mut env_m = init_env(game, &doc, &tinput, &config, &equipment, &popts);
                env_m.skill_effects = Some(effects.clone());
                env_m.skill_reservations = reservations.clone();
                env_m.skill_requirements = gem_reqs.clone();
                env_m.minion_setups = msetups.clone();
                env_m.main_minion = main_minion;
                perform(&mut env_m);
                let set_m = resolve_skills(&cx, &doc, &equipment, &env_m.player, &sopts);
                let mut d = Vec::new();
                let t0 = Instant::now();
                let ms = create_minion_skills(&cx, &doc, &sopts, &env_m, &set_m.skills[mi], &mut d);
                drop(set_m);
                let mo = minion_offence(&mut env_m, &config, cat, &ms);
                std::hint::black_box(mo);
                if iter >= WARMUP {
                    minion_off_us.push(t0.elapsed().as_secs_f64() * 1e6);
                }
            }
        }
    }

    let (st_p2_ehp, eval_ehp) = measure(ITERS, || evaluate_build_phase2(pack, game, parser, tree, cat, &doc, &opts));
    let opts_no_ehp = Phase2Options { build: BuildOptions { skip_ehp: true, ..opts.build.clone() }, ..opts.clone() };
    let (st_p2_no_ehp, _) = measure(ITERS, || evaluate_build_phase2(pack, game, parser, tree, cat, &doc, &opts_no_ehp));

    let fd_opts = FullDpsOptions { build: opts.build.clone(), selection: fulldps_sel.clone(), threads: 1 };
    let (st_fulldps_1t, fd_res) = measure(50, || evaluate_full_dps(pack, game, parser, tree, cat, &doc, &fd_opts));
    let n_cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let fd_opts_par = FullDpsOptions { threads: n_cores, ..fd_opts.clone() };
    let (st_fulldps_par, _) = measure(50, || evaluate_full_dps(pack, game, parser, tree, cat, &doc, &fd_opts_par));

    println!("| Stage | Mean (us) | Median (us) | p95 (us) | % of Phase2(EHP) |");
    println!("|---|---:|---:|---:|---:|");
    let denom = st_p2_ehp.mean_us;
    let row = |lbl: &str, m: f64, md: f64, p95: f64| {
        println!("| {lbl:<32} | {m:9.1} | {md:11.1} | {p95:8.1} | {:15.1}% |", 100.0 * m / denom);
    };
    row("ConfigContext::resolve", st_cfg.mean_us, st_cfg.median_us, st_cfg.p95_us);
    row("TreeItems::from_doc", st_tree_items.mean_us, st_tree_items.median_us, st_tree_items.p95_us);
    row("EffectiveTree + tree_input", st_tree.mean_us, st_tree.median_us, st_tree.p95_us);
    row("equipment_state (fresh)", st_eq_fresh.mean_us, st_eq_fresh.median_us, st_eq_fresh.p95_us);
    row("equipment_state_parsed (cached)", st_eq_cached.mean_us, st_eq_cached.median_us, st_eq_cached.p95_us);
    row("init_env", st_init_env.mean_us, st_init_env.median_us, st_init_env.p95_us);
    let po_mean = avg(&perf_only_us);
    let po_med = med(&mut perf_only_us);
    row("perform() total", po_mean, po_med, perf_only_us[perf_only_us.len() * 95 / 100]);
    row("  perform() w/o minions", avg(&perf_no_minions_us), med(&mut perf_no_minions_us), perf_no_minions_us[perf_no_minions_us.len() * 95 / 100]);
    row("  perform/attribs+reqs", avg(&perf_attr_us), med(&mut perf_attr_us), perf_attr_us[perf_attr_us.len() * 95 / 100]);
    row("  perform/charges+misc_buffs", avg(&perf_buff_us), med(&mut perf_buff_us), perf_buff_us[perf_buff_us.len() * 95 / 100]);
    row("  perform/defence+pools", avg(&perf_def_us), med(&mut perf_def_us), perf_def_us[perf_def_us.len() * 95 / 100]);
    row("init_env + perform()", st_perform_total.mean_us, st_perform_total.median_us, st_perform_total.p95_us);
    row("resolve_skills (All)", st_skills_all.mean_us, st_skills_all.median_us, st_skills_all.p95_us);
    row("resolve_skills_scoped (Needed)", st_skills_scoped.mean_us, st_skills_scoped.median_us, st_skills_scoped.p95_us);
    row("collect_effects + exposure + res", st_effects.mean_us, st_effects.median_us, st_effects.p95_us);
    row("non_damaging_ailments", st_nda.mean_us, st_nda.median_us, st_nda.p95_us);
    row("offence (main skill)", st_offence.mean_us, st_offence.median_us, st_offence.p95_us);
    row("ehp (build_defence_estimations)", avg(&ehp_only_us), med(&mut ehp_only_us), ehp_only_us[ehp_only_us.len() * 95 / 100]);
    row("minions: minion_setups", st_minions_setup.mean_us, st_minions_setup.median_us, st_minions_setup.p95_us);
    if !minion_off_us.is_empty() {
        row("minions: skills + minion_offence", avg(&minion_off_us), med(&mut minion_off_us), minion_off_us[minion_off_us.len() * 95 / 100]);
    }
    row("evaluate_build_phase2 (skip_ehp)", st_p2_no_ehp.mean_us, st_p2_no_ehp.median_us, st_p2_no_ehp.p95_us);
    row("evaluate_build_phase2 (full)", st_p2_ehp.mean_us, st_p2_ehp.median_us, st_p2_ehp.p95_us);
    row("evaluate_full_dps (1 thread)", st_fulldps_1t.mean_us, st_fulldps_1t.median_us, st_fulldps_1t.p95_us);
    row("evaluate_full_dps (all cores)", st_fulldps_par.mean_us, st_fulldps_par.median_us, st_fulldps_par.p95_us);

    println!(
        "  Outputs: CombinedDPS={:.1}, MinionCombinedDPS={:.1}, FullDPS={:.1} ({} skill rows), TotalEHP={:.1} | has_paired_env={} | minion_setups={}",
        eval_ehp.output("CombinedDPS").unwrap_or(0.0),
        eval_ehp.minion.as_ref().and_then(|m| m.output.get("CombinedDPS")).unwrap_or(0.0),
        fd_res.full_dps,
        fd_res.skills.len(),
        eval_ehp.output("TotalEHP").unwrap_or(0.0),
        set0.has_paired_env(),
        msetups.len(),
    );
    let player_buckets = env_done.player.names().count();
    let player_mods = env_done.player.len();
    let enemy_buckets = env_done.enemy.names().count();
    let enemy_mods = env_done.enemy.len();
    let main_skill_buckets = set_done.main().map_or(0, |s| s.skill_mod_db.names().count());
    let main_skill_mods = set_done.main().map_or(0, |s| s.skill_mod_db.len());
    println!(
        "  ModDB sizes: player=({player_buckets} buckets, {player_mods} mods), enemy=({enemy_buckets} buckets, {enemy_mods} mods), main_skill=({main_skill_buckets} buckets, {main_skill_mods} mods)"
    );

    // Per-group FullDPS pass breakdown (on builds with FullDPS groups)
    let snap = BaseSnapshot::build(pack, game, parser, tree, cat, &doc, &opts, fulldps_sel);
    if let Some(f) = &snap.fulldps {
        println!(
            "  FullDPS snapshot: {} passes | skills_read={} stats | main_read={} stats | main_no_ehp_read={} stats | pass1_read={} stats",
            f.passes.len(),
            f.skills_read.stats.len(),
            snap.main_read.stats.len(),
            snap.main_no_ehp_read.stats.len(),
            snap.main_pass1.read.stats.len()
        );
        for (pi, p) in f.passes.iter().enumerate() {
            let pop = Phase2Options {
                build: BuildOptions { skip_ehp: true, weapon_set: Some(p.skill.using_set), ..opts.build.clone() },
                main_socket_group: Some(p.skill.group),
                main_active_skill: Some(p.skill.active_skill),
            };
            let (st_g, _) = measure(30, || evaluate_build_phase2(pack, game, parser, tree, cat, &f.doc, &pop));
            println!(
                "    Pass {pi}: group={} ({:<28}) ws={} mean={:7.1}us median={:7.1}us | read_stats={} pass1_read={}",
                p.skill.group,
                p.skill.display_name,
                p.skill.using_set,
                st_g.mean_us,
                st_g.median_us,
                p.read.stats.len(),
                p.pass1.read.stats.len()
            );
        }
    }

    #[cfg(feature = "profile-counters")]
    {
        pob2_mods::reset_profile_counters();
        let mut env_c = init_env(game, &doc, &tinput, &config, &equipment, &popts);
        print_counters("init_env", pob2_mods::snapshot_profile_counters());

        env_c.skill_effects = Some(effects.clone());
        env_c.skill_reservations = reservations.clone();
        env_c.skill_requirements = gem_reqs.clone();
        env_c.minion_setups = msetups.clone();
        env_c.main_minion = main_minion;
        pob2_mods::reset_profile_counters();
        perform(&mut env_c);
        print_counters("perform()", pob2_mods::snapshot_profile_counters());

        pob2_mods::reset_profile_counters();
        let _ = build_defence_estimations(&mut env_c, &config);
        print_counters("ehp()", pob2_mods::snapshot_profile_counters());

        if let Some(mi) = set_off.main_skill {
            let mut s = set_off.skills[mi].clone();
            pob2_mods::reset_profile_counters();
            let _ = offence(&env_off, &config, cat, &mut s, class_id);
            print_counters("offence()", pob2_mods::snapshot_profile_counters());
        }

        pob2_mods::reset_profile_counters();
        let _ = evaluate_build_phase2(pack, game, parser, tree, cat, &doc, &opts);
        print_counters("evaluate_build_phase2(full)", pob2_mods::snapshot_profile_counters());

        pob2_mods::reset_profile_counters();
        let _ = evaluate_full_dps(pack, game, parser, tree, cat, &doc, &fd_opts);
        print_counters("evaluate_full_dps(1t)", pob2_mods::snapshot_profile_counters());
    }
}

// @spec CAP-09#6.2, CAP-09#8
fn profile_sweeps_moonlaif(
    pack: &Pack,
    game: &GameData,
    parser: &ModParser,
    tree: &TreeData,
    cat: &SkillCatalog,
) {
    let doc = load_doc("fixtures/moonlaif.char.json", pack);
    let opts = Phase2Options::default();
    let eng = Engine { pack, game, parser, tree, cat };

    println!("\n======================================================================");
    println!("TOWER BASELINE SWEEPS: moonlaif (cores={})", std::thread::available_parallelism().map_or(1, |n| n.get()));
    println!("======================================================================");

    let t_snap = Instant::now();
    let snap = BaseSnapshot::build(pack, game, parser, tree, cat, &doc, &opts, FullDpsSelection::All);
    println!(
        "BaseSnapshot::build(moonlaif, FullDPS::All): {:.2} ms | FullDPS={:.1} ({} passes)",
        t_snap.elapsed().as_secs_f64() * 1e3,
        snap.fulldps.as_ref().map_or(0.0, |f| f.result.full_dps),
        snap.fulldps.as_ref().map_or(0, |f| f.passes.len()),
    );

    // Warm summary (no-edit whatif reading default stats + FullDPS)
    let (st_sum, _) = measure(200, || {
        whatif(
            &eng,
            &snap,
            &[],
            &WhatifOptions {
                stats: vec!["FullDPS".into(), "TotalEHP".into(), "Life".into(), "EnergyShield".into()],
                fulldps: true,
                scorecard: true,
                ..Default::default()
            },
        )
        .unwrap()
    });
    println!("Warm summary (empty whatif, FullDPS+scorecard): mean={:.1}us median={:.1}us", st_sum.mean_us, st_sum.median_us);

    // Find 1 inert node and 1 affecting node from depth-5 candidates
    let cands_d5 = select_candidates(
        &snap,
        &SweepSpec { stat: Some("FullDPS".into()), max_depth: Some(5), fulldps: true, ..Default::default() },
    )
    .expect("cands_d5");
    let mut inert_id = None;
    let mut active_id = None;
    for c in &cands_d5.rows {
        let ed = TreeEdit { add: vec![c.id], ..Default::default() };
        if snap.is_inert(parser, &ed, false, true) {
            if inert_id.is_none() {
                inert_id = Some(c.id);
            }
        } else if active_id.is_none() {
            active_id = Some(c.id);
        }
        if inert_id.is_some() && active_id.is_some() {
            break;
        }
    }
    if let Some(id) = inert_id {
        let (st, _) = measure(200, || {
            whatif(
                &eng,
                &snap,
                &[OverlayEdit::AddNodes { ids: vec![id], mode: 0 }],
                &WhatifOptions { stats: vec!["FullDPS".into()], fulldps: true, ..Default::default() },
            )
            .unwrap()
        });
        println!("Single-node whatif (INERT node {id}, FullDPS): mean={:.1}us median={:.1}us", st.mean_us, st.median_us);
    }
    if let Some(id) = active_id {
        let (st_dps, _) = measure(50, || {
            whatif(
                &eng,
                &snap,
                &[OverlayEdit::AddNodes { ids: vec![id], mode: 0 }],
                &WhatifOptions { stats: vec!["FullDPS".into()], fulldps: true, ..Default::default() },
            )
            .unwrap()
        });
        let (st_both, _) = measure(50, || {
            whatif(
                &eng,
                &snap,
                &[OverlayEdit::AddNodes { ids: vec![id], mode: 0 }],
                &WhatifOptions { stats: vec!["FullDPS".into(), "TotalEHP".into()], fulldps: true, ..Default::default() },
            )
            .unwrap()
        });
        println!("Single-node whatif (ACTIVE node {id}, FullDPS only): mean={:.1}us median={:.1}us", st_dps.mean_us, st_dps.median_us);
        println!("Single-node whatif (ACTIVE node {id}, FullDPS+EHP):  mean={:.1}us median={:.1}us", st_both.mean_us, st_both.median_us);
    }

    // Depth-5 node_power (FullDPS) 1t & Nt
    for threads in [1usize, 0usize] {
        let spec = SweepSpec { stat: Some("FullDPS".into()), max_depth: Some(5), fulldps: true, threads, ..Default::default() };
        let t0 = Instant::now();
        let res = node_power(pack, game, parser, tree, cat, &snap, &spec).expect("node_power d5");
        let ms = t0.elapsed().as_secs_f64() * 1e3;
        println!(
            "Depth-5 node_power (FullDPS, threads={threads}): {ms:.2} ms | candidates={} evals={} rows={}",
            res.candidates, res.evals, res.rows.len()
        );
    }

    // Full-tree node_power (FullDPS) 1t & Nt + reuse breakdown across ALL deduped keys
    let cands_all = select_candidates(
        &snap,
        &SweepSpec { stat: Some("FullDPS".into()), max_depth: None, fulldps: true, ..Default::default() },
    )
    .expect("cands_all");
    let mut key_rep: Vec<Option<usize>> = vec![None; cands_all.cache_keys.len()];
    for (row_idx, &k) in cands_all.key_of.iter().enumerate() {
        if key_rep[k].is_none() {
            key_rep[k] = Some(row_idx);
        }
    }
    let mut inert_keys = 0usize;
    let mut active_keys = 0usize;
    let mut total_passes = 0usize;
    let mut reused_passes = 0usize;
    let mut reused_pass1 = 0usize;
    let mut active_time_us = 0.0f64;
    let mut inert_time_us = 0.0f64;

    #[cfg(feature = "profile-counters")]
    pob2_mods::reset_profile_counters();

    let t_scan = Instant::now();
    for rep_opt in &key_rep {
        let Some(rep_idx) = *rep_opt else { continue };
        let rep = &cands_all.rows[rep_idx];
        let edit = if rep.alloc {
            TreeEdit { remove: vec![rep.id], ..Default::default() }
        } else {
            TreeEdit { add: vec![rep.id], ..Default::default() }
        };
        let tk = Instant::now();
        let r = snap.evaluate_tree_delta_req(
            pack,
            game,
            parser,
            tree,
            cat,
            &edit,
            DeltaRequest { need_main: false, need_ehp: false, need_fulldps: true },
        );
        let dt = tk.elapsed().as_secs_f64() * 1e6;
        total_passes += r.passes_total;
        reused_passes += r.passes_reused;
        reused_pass1 += r.pass1_reused;
        if r.passes_reused == r.passes_total {
            inert_keys += 1;
            inert_time_us += dt;
        } else {
            active_keys += 1;
            active_time_us += dt;
        }
    }
    let scan_ms = t_scan.elapsed().as_secs_f64() * 1e3;
    println!(
        "Full-tree node_power (FullDPS, 1t breakdown): {scan_ms:.2} ms | raw_candidates={} deduped_keys={} (inert={inert_keys} [{:.1}ms], active={active_keys} [{:.1}ms]) | passes_reused={reused_passes}/{total_passes} ({:.1}%) pass1_reused={reused_pass1}",
        cands_all.rows.len(),
        cands_all.cache_keys.len(),
        inert_time_us / 1e3,
        active_time_us / 1e3,
        100.0 * reused_passes as f64 / total_passes.max(1) as f64,
    );
    #[cfg(feature = "profile-counters")]
    print_counters("full_tree_sweep(FullDPS)", pob2_mods::snapshot_profile_counters());

    // Multi-thread full-tree node_power (FullDPS and offence/defence)
    for (stat, fulldps) in [("FullDPS", true), ("offence/defence", false)] {
        for threads in [1usize, 0usize] {
            let spec = SweepSpec { stat: Some(stat.into()), max_depth: None, fulldps, threads, ..Default::default() };
            let t0 = Instant::now();
            let res = node_power(pack, game, parser, tree, cat, &snap, &spec).expect("node_power full");
            let ms = t0.elapsed().as_secs_f64() * 1e3;
            println!(
                "Full-tree node_power (stat={stat:<15}, threads={threads}): {ms:7.2} ms | candidates={} evals={}",
                res.candidates, res.evals
            );
        }
    }

    // 50-item upgrade_sweep on Ring 1 (real uniques from the pack!)
    let mut ring_cands: Vec<ItemCandidate> = Vec::new();
    for u in &pack.items().uniques {
        let base_name = pack.str(u.base);
        let is_ring = pack
            .items()
            .bases
            .iter()
            .any(|b| pack.str(b.name) == base_name && pack.str(b.item_type) == "Ring");
        if !is_ring {
            continue;
        }
        let uname = pack.str(u.name);
        let mut lines = vec![
            "Rarity: UNIQUE".to_string(),
            uname.to_string(),
            base_name.to_string(),
            format!("Implicits: {}", u.implicits),
        ];
        for &ls in &u.lines {
            let s = pack.str(ls);
            if !s.starts_with('{') {
                lines.push(s.to_string());
            }
        }
        ring_cands.push(ItemCandidate {
            label: uname.to_string(),
            slot: "Ring 1".to_string(),
            raw: lines.join("\n"),
        });
        if ring_cands.len() >= 50 {
            break;
        }
    }
    let rare_rings = [
        ("Rare ES+Res Ring", "Rarity: RARE\nDoom Loop\nGold Ring\nImplicits: 1\n12% increased Rarity of Items found\n+42 to maximum Energy Shield\n+38% to Fire Resistance\n+32% to Cold Resistance\n+18 to Intelligence"),
        ("Rare Life+Spirit Ring", "Rarity: RARE\nSoul Band\nAmethyst Ring\nImplicits: 1\n+13% to Chaos Resistance\n+65 to maximum Life\n+14 to Spirit\n+40% to Lightning Resistance\n+22% to Chaos Resistance"),
        ("Rare Cast+Mana Ring", "Rarity: RARE\nStorm Coil\nSapphire Ring\nImplicits: 1\n+25% to Cold Resistance\n+95 to maximum Mana\n12% increased Cast Speed\n+35% to Fire Resistance\n+19 to Dexterity"),
        ("Rare AllRes Ring", "Rarity: RARE\nPrismatic Band\nPrismatic Ring\nImplicits: 1\n+10% to all Elemental Resistances\n+15% to all Elemental Resistances\n+50 to maximum Life\n+35 to maximum Energy Shield\n+25 to Strength"),
        ("Rare ManaRegen Ring", "Rarity: RARE\nMind Knot\nTopaz Ring\nImplicits: 1\n+28% to Lightning Resistance\n45% increased Mana Regeneration Rate\n+80 to maximum Mana\n+40 to maximum Life\n+24 to Intelligence"),
        ("Rare Phys+Life Ring", "Rarity: RARE\nViper Grip\nIron Ring\nImplicits: 1\nAdds 3 to 6 Physical Damage to Attacks\n+72 to maximum Life\n+30 to Strength\n+36% to Fire Resistance\n+31% to Cold Resistance"),
        ("Rare Fire+Life Ring", "Rarity: RARE\nEmber Turn\nRuby Ring\nImplicits: 1\n+26% to Fire Resistance\n+58 to maximum Life\n+18% increased Fire Damage\n+34% to Lightning Resistance\n+15 to all Attributes"),
        ("Rare Cold+ES Ring", "Rarity: RARE\nFrost Spiral\nSapphire Ring\nImplicits: 1\n+24% to Cold Resistance\n+48 to maximum Energy Shield\n20% increased Cold Damage\n+28% to Chaos Resistance\n+22 to Intelligence"),
        ("Rare Chaos+Life Ring", "Rarity: RARE\nBlight Circle\nAmethyst Ring\nImplicits: 1\n+11% to Chaos Resistance\n+61 to maximum Life\n+25% to Chaos Resistance\n+42% to Fire Resistance\n+17 to Dexterity"),
        ("Rare Hybrid Def Ring", "Rarity: RARE\nAegis Hold\nEmerald Ring\nImplicits: 1\n+120 to Accuracy Rating\n+55 to maximum Life\n+38 to maximum Energy Shield\n+39% to Cold Resistance\n+37% to Lightning Resistance"),
        ("Rare Spirit+ES Ring", "Rarity: RARE\nWraith Gyre\nGold Ring\nImplicits: 1\n14% increased Rarity of Items found\n+15 to Spirit\n+45 to maximum Energy Shield\n+33% to Fire Resistance\n+29% to Cold Resistance"),
    ];
    for (lbl, raw) in rare_rings {
        if ring_cands.len() >= 50 {
            break;
        }
        ring_cands.push(ItemCandidate { label: lbl.into(), slot: "Ring 1".into(), raw: raw.into() });
    }
    println!("50-item upgrade_sweep candidates prepared: {} rings", ring_cands.len());
    if let Some(first_ring) = ring_cands.first() {
        let edit = [OverlayEdit::ReplaceItem { slot: first_ring.slot.clone(), raw: first_ring.raw.clone() }];
        let (st_r_dps, _) = measure(30, || {
            whatif(&eng, &snap, &edit, &WhatifOptions { stats: vec!["FullDPS".into()], fulldps: true, ..Default::default() }).unwrap()
        });
        let (st_r_ehp, _) = measure(30, || {
            whatif(&eng, &snap, &edit, &WhatifOptions { stats: vec!["TotalEHP".into()], fulldps: false, ..Default::default() }).unwrap()
        });
        let (st_r_sc, _) = measure(30, || {
            whatif(&eng, &snap, &edit, &WhatifOptions { stats: vec!["FullDPS".into()], fulldps: true, scorecard: true, ..Default::default() }).unwrap()
        });
        println!("Single-item whatif (Ring 1, FullDPS only):     mean={:.1}us median={:.1}us", st_r_dps.mean_us, st_r_dps.median_us);
        println!("Single-item whatif (Ring 1, TotalEHP only):    mean={:.1}us median={:.1}us", st_r_ehp.mean_us, st_r_ehp.median_us);
        println!("Single-item whatif (Ring 1, FullDPS+scorecard):mean={:.1}us median={:.1}us", st_r_sc.mean_us, st_r_sc.median_us);
    }
    for (stat, scorecard) in [("FullDPS", false), ("FullDPS", true), ("TotalEHP", false)] {
        for threads in [1usize, 0usize] {
            let spec = UpgradeSpec {
                rank_stat: stat.into(),
                stats: vec![stat.into()],
                fulldps: stat == "FullDPS" || scorecard,
                scorecard,
                threads,
                ..Default::default()
            };
            #[cfg(feature = "profile-counters")]
            if threads == 1 && stat == "FullDPS" && !scorecard {
                pob2_mods::reset_profile_counters();
            }
            let t0 = Instant::now();
            let res = item_sweep(&eng, &snap, &ring_cands, &spec).expect("item_sweep");
            let ms = t0.elapsed().as_secs_f64() * 1e3;
            println!(
                "50-item upgrade_sweep (stat={stat:<8} scorecard={scorecard:<5} threads={threads}): {ms:7.2} ms | evals={} skipped={:?}",
                res.evals, res.skipped
            );
            #[cfg(feature = "profile-counters")]
            if threads == 1 && stat == "FullDPS" && !scorecard {
                print_counters("50_item_sweep(FullDPS)", pob2_mods::snapshot_profile_counters());
            }
        }
    }
}

// @spec CAP-08#10.2
fn main() {
    let r = repo();
    let pack = Pack::open(r.join("packs/poe2-0_5.pack")).expect("open pack");
    let parser = if pack.has_embedded_rules() {
        ModParser::from_rules_bytes(pack.embedded_parser_rules().expect("embedded parser rules").expect("some")).expect("parser")
    } else {
        ModParser::from_rules_json(&std::fs::read(r.join("packs/parser-rules.json")).expect("parser rules")).expect("parser")
    };
    let game = GameData::from_pack(&pack).expect("game");
    let game = if pack.has_embedded_rules() {
        game.with_config_rules_bytes(pack.embedded_config_rules().expect("embedded config rules").expect("some"))
            .expect("config rules")
    } else {
        game.with_config_rules(&std::fs::read(r.join("packs/config-rules.json")).expect("config rules"))
            .expect("config rules")
    };
    let tree_ver = pack.str(pack.trees().last().expect("pack has tree").version);
    let tree = TreeData::new(&pack, tree_ver, &parser).expect("tree");
    let cat = SkillCatalog::from_pack(&pack).expect("skill catalog");

    profile_build("moonlaif", "fixtures/moonlaif.char.json", FullDpsSelection::All, &pack, &game, &parser, &tree, &cat);
    profile_build("adv05_dual_ws", "fixtures/adversarial/adv05_dual_weapon_sets.xml", FullDpsSelection::All, &pack, &game, &parser, &tree, &cat);
    profile_build("adv08_runes", "fixtures/adversarial/adv08_runes_soulcores_idols.xml", FullDpsSelection::All, &pack, &game, &parser, &tree, &cat);
    profile_build("arch02_spell_crit", "fixtures/archetypes/02_sorceress_spell_crit.xml", FullDpsSelection::Saved, &pack, &game, &parser, &tree, &cat);
    profile_sweeps_moonlaif(&pack, &game, &parser, &tree, &cat);
}
