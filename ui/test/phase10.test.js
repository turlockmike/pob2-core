// node --test: Phase 10 Track D (CAP-13 §5/§6.7) on the built bundle —
// 1. 4-Profile Survival Matrix, TimeToOOM / SustainableDPS / 0.5.5 Remnants, HitGeometry / Flammability / Light Stun & Realism Red Flags
// 2. PoE2 Encyclopedia search, status/category filters, topic details & PoE1 Trap checker ([PoE2 0.5.5] citations)
// 3. Interactive Build Authoring over CAP-11 Edit Sessions (items, gems/supports, custom mods, config, undo/redo/commit, .build / code export)
// 4. Combo / APL & 5-Link / K-Point Respec Optimizer (capability-gated, producer→consumer graph, attribution, apply to session)
// 5. CAP-13 zero-game-math static scan over all Phase 10 UI code.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as app from '../dist/app.js';
import { Pob2Client } from '../dist/sdk.js';
import { startMockServer, M4_CLIPBOARD_ITEMS } from '../../sdk/ts/test/mock-server.js';

const dist = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'dist');

/** Start a Phase 10 mock, connect a client on `transport`, load a build, run `fn(client, build, srv)`, then cleanup. */
// @spec CAP-13#5, CAP-11#7.2
async function withP10(transport, opts, fn) {
  const srv = await startMockServer({ phase10: true, ...opts });
  const client = new Pob2Client({ url: srv.url, token: srv.token, transport });
  try {
    await client.connect();
    const build = (await client.load({ xml: '<PathOfBuilding2/>' })).build_id;
    return await fn(client, build, srv);
  } finally { client.close(); await srv.close(); }
}

/** Built app.js source without comment lines. */
// @spec CAP-13#6.2, CAP-13#10.2
function codeOnly() {
  return fs.readFileSync(path.join(dist, 'app.js'), 'utf8').split('\n').filter((l) => !/^\s*(\/\/|\*|\/\*\*)/.test(l)).join('\n');
}

/** Phase 10 sections of the built app.js (pure helpers + views). */
// @spec CAP-13#6.2, CAP-13#6.7
function phase10Code() {
  const src = fs.readFileSync(path.join(dist, 'app.js'), 'utf8');
  return src.split('// Phase 10 · ').slice(1).map((seg) => seg.split('\n// ----')[1] ?? seg).join('\n');
}

// ---- Capability gating -------------------------------------------------------------------------------

// @spec CAP-13#6.7
test('Phase 10 capability gating: realism, encyclopedia, authoring, and combo/optimize degrade cleanly when absent', () => {
  const pRealism = app.PANELS.find((p) => p.id === 'realism');
  const pEnc = app.PANELS.find((p) => p.id === 'encyclopedia');
  const pAuth = app.PANELS.find((p) => p.id === 'authoring');
  const pCombo = app.PANELS.find((p) => p.id === 'combo');
  assert.ok(pRealism && pEnc && pAuth && pCombo, 'all 4 Phase 10 panels registered');

  const m4Caps = { features: ['edit_session', 'export'], methods: ['summary', ...app.SESSION_METHODS, 'export'] };
  assert.deepEqual(app.panelState(pRealism, m4Caps), { state: 'unavailable', method: 'realism' });
  assert.deepEqual(app.panelState(pEnc, m4Caps), { state: 'unavailable', method: 'encyclopedia' });
  assert.deepEqual(app.panelState(pAuth, m4Caps), { state: 'ready' });
  assert.deepEqual(app.panelState(pCombo, m4Caps), { state: 'unavailable', method: 'combo' });
  assert.equal(app.unavailableLabel(app.panelState(pCombo, m4Caps)), 'unavailable(combo)');

  // Partial Phase 10 advertisement: optimize without combo still unlocks the Combo/Optimizer panel
  const optOnly = { features: [], methods: ['optimize'] };
  assert.deepEqual(app.panelState(pCombo, optOnly), { state: 'ready' });
  assert.deepEqual(app.comboMethodState(optOnly), { state: 'unavailable', method: 'combo' });
  assert.deepEqual(app.optimizeMethodState(optOnly), { state: 'ready' });

  const fullP10 = { features: ['edit_session', 'export'], methods: ['realism', 'encyclopedia', 'combo', 'optimize', ...app.SESSION_METHODS] };
  assert.equal(app.panelState(pRealism, fullP10).state, 'ready');
  assert.equal(app.panelState(pEnc, fullP10).state, 'ready');
  assert.equal(app.panelState(pAuth, fullP10).state, 'ready');
  assert.equal(app.panelState(pCombo, fullP10).state, 'ready');
});

// ---- Panel 1: PoE2 Realism (CAP-08 §6.11) ------------------------------------------------------------

for (const transport of ['http', 'ws']) {
  // @spec CAP-13#5, CAP-13#6.2, CAP-08#6.11
  test(`realism panel: 4-profile survival, OOM/remnants, HitGeometry & red flags bind SDK values verbatim (${transport})`, async () => {
    await withP10(transport, {}, async (client, build) => {
      // Single Boss, 4s slam
      const pBoss = app.realismParams({ scenario: 'single-boss', slam_interval: 4 }, build, null);
      assert.deepEqual(pBoss, { build, scenario: 'single-boss', slam_interval: 4 });
      const rBoss = await client.realism(pBoss);
      const svBoss = app.realismSurvivalView(rBoss);
      assert.equal(svBoss.redFlashSlam.oneShotRisk, true);
      assert.equal(svBoss.redFlashSlam.weakestType, 'chaos');
      assert.equal(svBoss.redFlashSlam.types.length, 5);
      for (const row of svBoss.redFlashSlam.types) {
        assert.ok(Object.is(app.getPath(rBoss, row.guaranteed.field), row.guaranteed.raw), `${row.type} guaranteed verbatim`);
        assert.ok(Object.is(app.getPath(rBoss, row.deflected.field), row.deflected.raw), `${row.type} deflected verbatim`);
      }
      assert.equal(svBoss.packSwarm.esRechargeActive, true);
      assert.equal(svBoss.packSwarm.esStatus.text, 'ES Recharge Active');
      assert.equal(svBoss.packSwarm.wardBadge.text, 'Runic Ward Active');
      assert.equal(svBoss.sustainedDot.channels.length, 5, 'Ele Ground, Non-Poison Chaos, Poison, Bleed Std & Aggravated');
      assert.equal(svBoss.sustainedDot.weakestChannel, 'bleed_aggravated');
      assert.equal(svBoss.pinnacleBossCycle.stable, false);

      const rsBoss = app.realismResourcesView(rBoss);
      assert.equal(rsBoss.oomBadge.kind, 'warn');
      assert.ok(Object.is(app.getPath(rBoss, rsBoss.sustainableDps.field), rsBoss.sustainableDps.raw));
      assert.equal(rsBoss.remnants.manaActive, true);
      assert.equal(rsBoss.remnants.wardActive, true);

      const gmBoss = app.realismGeometryView(rBoss);
      assert.ok(Object.is(app.getPath(rBoss, gmBoss.hitsSingleBoss.field), gmBoss.hitsSingleBoss.raw));
      assert.ok(Object.is(app.getPath(rBoss, gmBoss.flammability.steadyState.field), gmBoss.flammability.steadyState.raw));
      assert.ok(Object.is(app.getPath(rBoss, gmBoss.lightStun.effectiveChance.field), gmBoss.lightStun.effectiveChance.raw));

      const flagsBoss = app.realismRedFlagsView(rBoss);
      assert.ok(flagsBoss.some((f) => f.code === 'oneshot_vulnerable' && f.label === 'one-shot vulnerable'));
      assert.ok(flagsBoss.some((f) => f.code === 'resource_deficit' && f.label === 'resource deficit'));

      // Pack Clear, 6s slam -> ES Recharge Interrupted, Runic Ward Active, 2-Slam Stable, no OOM
      const rPack = await client.realism(app.realismParams({ scenario: 'pack-clear', slam_interval: 6 }, build, null));
      const svPack = app.realismSurvivalView(rPack);
      assert.equal(svPack.packSwarm.esRechargeActive, false);
      assert.equal(svPack.packSwarm.esStatus.text, 'ES Recharge Interrupted');
      assert.equal(svPack.packSwarm.wardBadge.text, 'Runic Ward Active');
      assert.equal(svPack.packSwarm.rollerCoasterRisk, true);
      assert.equal(svPack.pinnacleBossCycle.stable, true);
      const rsPack = app.realismResourcesView(rPack);
      assert.equal(rsPack.oomBadge.text, 'Sustainable (no OOM)');
      assert.equal(rsPack.oomBadge.kind, 'ok');
      assert.ok(app.realismRedFlagsView(rPack).some((f) => f.code === 'es_recharge_interrupted'));

      // Local bad_args validation
      await assert.rejects(() => client.realism({ build, scenario: 'bogus' }), (e) => e.code === 'bad_args');
      await assert.rejects(() => client.realism({ build, slam_interval: 0 }), (e) => e.code === 'bad_args');
    });
  });
}

// @spec CAP-13#5, CAP-13#6.2, CAP-08#6.11
test('realism views handle exact Rust wire shapes (numeric probabilities/ratios, CI nulls, tagged shotgun_mode, poise cycles)', () => {
  const rustWire = {
    scenario: 'single-boss',
    slam_interval_s: 4,
    survival: {
      red_flash_slam: {
        guaranteed_max_hit: { physical: 2400, fire: 6000, cold: 6000, lightning: 6000, chaos: null },
        deflected_max_hit: { physical: 4000, fire: 10000, cold: 10000, lightning: 10000, chaos: null },
        weakest_type: 'Physical',
        weakest_guaranteed_max_hit: 2400,
        benchmark_slam_raw: 3000,
        red_flash_margin: 0.8,
        one_shot_risk: 0.25,
      },
      pack_swarm: {
        landed_hits_per_sec: 12.0,
        dt_damaging_hit_s: null,
        es_recharge_active_in_swarm: true,
        es_recharge_effective_per_sec: 450,
        ward_recovery_per_sec: 0,
        swarm_incoming_dps: 600,
        swarm_active_recovery: 450,
        swarm_net_sustain: -150,
        swarm_time_to_die_s: 16,
        spike_1s_damage: 3200,
        swarm_roller_coaster_risk: 1.15,
      },
      sustained_dot: {
        ele_ground: { effective_pool: 5200, active_recovery_per_sec: 200, taken_multiplier: 0.25, max_survivable_raw_dps: 800, benchmark_raw_dps: 1000, benchmark_taken_dps: 250, time_to_die_s: 104 },
        non_poison_chaos: { effective_pool: null, active_recovery_per_sec: 200, taken_multiplier: 0, max_survivable_raw_dps: null, benchmark_raw_dps: 500, benchmark_taken_dps: 0, time_to_die_s: null },
        poison: { effective_pool: null, active_recovery_per_sec: 200, taken_multiplier: 0, max_survivable_raw_dps: null, benchmark_raw_dps: 500, benchmark_taken_dps: 0, time_to_die_s: null },
        bleed_standard: { effective_pool: null, active_recovery_per_sec: 200, taken_multiplier: 0, max_survivable_raw_dps: null, benchmark_raw_dps: 500, benchmark_taken_dps: 0, time_to_die_s: null },
        bleed_aggravated: { effective_pool: null, active_recovery_per_sec: 200, taken_multiplier: 0, max_survivable_raw_dps: null, benchmark_raw_dps: 500, benchmark_taken_dps: 0, time_to_die_s: null },
        weakest_channel: 'ele_ground',
        weakest_time_to_die_s: 104,
      },
      pinnacle_boss_cycle: {
        slam_interval_s: 4, slam_raw_damage: 3000, boss_cycle_stable: false, slam_recovery_time_s: 5.5,
        survivable_slams_in_row: 1, life_before_slam2_pct: 100, es_before_slam2_pct: 40, ward_before_slam2_pct: 0,
        es_recharge_interrupted_by_boss: true,
      },
    },
    geometry: {
      scenario: { kind: 'single_boss', boss_radius_m: 1.2, arena_wall_factor: 0.25, boss_has_es: false, boss_es_pool: 0, kills_per_sec: 0 },
      geometry: { shotgun_mode: { mode: 'aoe_overlap', radius_m: 2.4 }, proj_count: 5, split_count: 0, fork_count: 1, chain_count: 2, aoe_radius_m: 2.4, flame_wall_pass_through: false, bell_echo_active: false },
      hits_per_use_single_boss: 2.1, hits_per_use_pack_clear: 6.0, hits_per_use_scenario: 2.1,
      base_combined_dps: 100000, single_boss_dps: 210000, pack_clear_dps: 600000, scenario_dps: 210000,
      flammability: { per_hit_flammability_pct: 20, rolling_window_s: 8, hits_in_window: 10, steady_state_flammability_pct: 100, expected_hits_to_ignite: 3.1, time_to_ignite_s: 1.2, fight_window_ignite_uptime: 0.9, nonhit_ignite_time_s: null },
      light_stun: { raw_chance_pct: 18, effective_chance_pct: 18, melee_bonus_applied: true, physical_bonus_applied: true, duration_ms: 500 },
      freeze_cycle: { per_hit_buildup_pct: 25, base_duration_s: 4, escalation_window_s: 14, first_proc_hits: 4, first_proc_time_s: 1.0, repeat_cycle_time_s: 15.0, steady_state_uptime: 0.21 },
      electrocute_cycle: { per_hit_buildup_pct: 0, base_duration_s: 5, escalation_window_s: 15, first_proc_hits: null, first_proc_time_s: null, repeat_cycle_time_s: null, steady_state_uptime: 0 },
      pin_cycle: { per_hit_buildup_pct: 10, base_duration_s: 3, escalation_window_s: 13, first_proc_hits: 10, first_proc_time_s: 2.5, repeat_cycle_time_s: 16.0, steady_state_uptime: 0.16 },
      heavy_stun_cycle: { per_hit_buildup_pct: 20, base_duration_s: 3, escalation_window_s: 16.5, first_proc_hits: 5, first_proc_time_s: 1.25, repeat_cycle_time_s: 17.5, steady_state_uptime: 0.15 },
      applied_chill_slow_pct: 22, shock_magnitude_pct: 20, shock_steady_uptime: 0.95, poison_time_to_max_stacks_s: null, bleed_time_to_strip_es_s: null,
    },
  };
  const sv = app.realismSurvivalView(rustWire);
  assert.equal(sv.redFlashSlam.oneShotRisk, true, 'numeric one_shot_risk > 0 flags risk');
  assert.equal(sv.redFlashSlam.oneShotRiskProb.raw, 0.25);
  assert.equal(sv.redFlashSlam.types.find((t) => t.type === 'chaos').guaranteed.raw, null);
  assert.equal(sv.packSwarm.rollerCoasterRisk, true, 'numeric swarm_roller_coaster_risk >= 1.0 flags risk');
  assert.equal(sv.packSwarm.rollerCoasterRatio.raw, 1.15);
  assert.equal(sv.packSwarm.dtDamagingHit.raw, null);
  assert.equal(sv.sustainedDot.channels.find((c) => c.key === 'poison').effectivePool.raw, null);

  // Zero numeric risk must NOT flag
  const safeWire = structuredClone(rustWire);
  safeWire.survival.red_flash_slam.one_shot_risk = 0.0;
  safeWire.survival.pack_swarm.swarm_roller_coaster_risk = 0.42;
  const svSafe = app.realismSurvivalView(safeWire);
  assert.equal(svSafe.redFlashSlam.oneShotRisk, false);
  assert.equal(svSafe.packSwarm.rollerCoasterRisk, false);

  const gm = app.realismGeometryView(rustWire);
  assert.equal(gm.shotgunMode, 'aoe_overlap', 'tagged ShotgunMode enum never renders [object Object]');
  assert.equal(gm.scenario, 'single_boss');
  assert.equal(gm.poiseCycles.length, 4);
  assert.equal(gm.poiseCycles[0].key, 'freeze_cycle');
  assert.equal(gm.poiseCycles[0].perHit.raw, 25);
  assert.equal(gm.poiseCycles[0].firstProcTime.raw, 1.0);
  assert.equal(gm.poiseCycles[3].key, 'heavy_stun_cycle');
  assert.equal(gm.poiseCycles[3].uptime.raw, 0.15);
});

// ---- Panel 2: PoE2 Encyclopedia ----------------------------------------------------------------------

// @spec CAP-13#5, CAP-11#7.2
test('encyclopedia panel: search, status/category filters, topic details & PoE1 trap checker with [PoE2 0.5.5] citations', async () => {
  assert.deepEqual(app.encyclopediaQueryParams({}), { status: 'live' });
  assert.deepEqual(app.encyclopediaQueryParams({ query: 'ward', status: 'live', category: 'defences' }), { query: 'ward', status: 'live', category: 'defences' });
  assert.equal(app.encyclopediaStatusBadge('PoE1Only').kind, 'bad');
  assert.equal(app.encyclopediaStatusBadge('Coming1_0').text, '1.0');

  await withP10('http', {}, async (client) => {
    const res = await client.encyclopedia(app.encyclopediaQueryParams({ query: 'ward' }));
    const hv = app.encyclopediaHitsView(res);
    assert.equal(hv.patch, '0.5.5');
    assert.ok(hv.rows.some((r) => r.id === 'runic_ward' && r.badge.text === 'Live'));
    assert.ok(hv.rows[0].citations.some((c) => c.includes('[PoE2 0.5.5]')));

    const poe1 = app.encyclopediaHitsView(await client.encyclopedia(app.encyclopediaQueryParams({ status: 'poe1-only' })));
    assert.ok(poe1.rows.length >= 1 && poe1.rows.every((r) => r.status === 'PoE1Only'));

    const topic = await client.encyclopedia({ topic: 'poison_es_bypass' });
    assert.match(topic.entry.poe2_formula, /NonPoisonChaosESMult = 2\.0/);

    const trapRes = await client.checkTrap('Cap 100% Spell Suppression and all chaos damage bypasses Energy Shield');
    const tv = app.trapCheckView(trapRes);
    assert.equal(tv.ok, false);
    assert.ok(tv.traps.length >= 2, 'flags both Spell Suppression and Chaos ES bypass traps');
    assert.ok(tv.traps.every((t) => t.citations.some((c) => c.includes('[PoE2 0.5.5]'))));

    const clean = app.trapCheckView(await client.checkTrap('Use Runic Ward and Flammability stacks'));
    assert.equal(clean.ok, true);
  });
});

// ---- Panel 3: Build Authoring (CAP-11 Edit Sessions) -------------------------------------------------

// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
test('authoring panel: pure edit builders, config parsing & advertised quick-export formats', () => {
  const itemEdit = app.buildAuthoringEdit('item', { slot: 'Boots', slotManual: false, item: M4_CLIPBOARD_ITEMS[0] });
  assert.deepEqual(itemEdit, { kind: 'replace_item', slot: 'Helmet', item: M4_CLIPBOARD_ITEMS[0] }, 'clipboard slot auto-detected');
  const manualEdit = app.buildAuthoringEdit('item', { slot: 'Boots', slotManual: true, item: M4_CLIPBOARD_ITEMS[0] });
  assert.equal(manualEdit.slot, 'Boots', 'manual slot override respected');
  assert.deepEqual(app.buildAuthoringEdit('add_support', { group: 1, gem: 'Elemental Focus' }), { kind: 'add_support', group: 1, gem: 'Elemental Focus' });
  assert.deepEqual(app.buildAuthoringEdit('set_gem', { group: 1, gem: 'Spark', level: '21', quality: '20', enabled: true }), { kind: 'set_gem', group: 1, gem: 'Spark', level: 21, quality: 20, enabled: true });
  assert.deepEqual(app.buildAuthoringEdit('set_main', { group: 2 }), { kind: 'set_main', group: 2 });
  assert.deepEqual(app.buildAuthoringEdit('custom_mod', { text: '+50 to maximum Life' }), { kind: 'add_custom_mod', text: '+50 to maximum Life' });
  assert.deepEqual(app.buildAuthoringEdit('config', { key: 'enemyIsBoss', value: 'true' }), { kind: 'set_config', enemyIsBoss: true });
  assert.equal(app.parseAuthoringConfigValue('42.5'), 42.5);
  assert.equal(app.parseAuthoringConfigValue('false'), false);
  assert.deepEqual(app.authoringExportFormats({ features: ['export'], export_formats: ['xml', 'code', 'json', 'build'] }), ['build', 'code', 'xml']);
  assert.deepEqual(app.authoringExportFormats({ features: ['export'] }), ['code', 'xml']);
});

for (const transport of ['http', 'ws']) {
  // @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
  test(`authoring panel: live edit session (item, support, gem, custom mod, config), undo/redo/commit & .build/code export (${transport})`, async () => {
    await withP10(transport, {}, async (client, build) => {
      const sess = await app.openEditSession(client, build);
      const edits = [
        app.buildAuthoringEdit('item', { slot: 'Helmet', slotManual: false, item: M4_CLIPBOARD_ITEMS[0] }),
        app.buildAuthoringEdit('add_support', { group: 8, gem: 'Elemental Focus' }),
        app.buildAuthoringEdit('set_gem', { group: 8, gem: 'Spark', level: '22', quality: '20', enabled: true }),
        app.buildAuthoringEdit('custom_mod', { text: '+50 to maximum Life' }),
        app.buildAuthoringEdit('config', { key: 'enemyIsBoss', value: 'true' }),
      ];
      const r1 = await app.applySessionEdits(client, sess, edits);
      assert.equal(r1.revision, 1);
      assert.ok(r1.summary_delta.delta.Life > 0, 'item + custom mod raised Life');
      assert.ok(r1.summary_delta.delta.CombinedDPS > 0, 'support + gem level raised DPS');

      // Undo -> rev 0, Redo -> rev 1
      await app.stepSession(client, sess, 'undo');
      assert.equal(sess.revision, 0);
      await app.stepSession(client, sess, 'redo');
      assert.equal(sess.revision, 1);

      // Export `.build` and share `code` from the session revision before committing
      const bExp = await client.exportBuild(app.exportParams('build', build, sess, sess.revision));
      assert.equal(bExp.format, 'build');
      assert.match(bExp.build, /pob2-build\/1/);
      assert.match(bExp.build, /\+50 to maximum Life/);

      const cExp = await client.exportBuild(app.exportParams('code', build, sess, sess.revision));
      assert.equal(cExp.format, 'code');
      assert.ok(typeof cExp.code === 'string' && cExp.code.length > 10);

      // Commit publishes new committed Snapshot
      const committed = await app.commitEditSession(client, sess);
      assert.equal(committed.build_id, build);
      assert.ok(committed.snapshot_id);
    });
  });
}

// ---- Panel 4: Combo / APL & Optimizer ----------------------------------------------------------------

for (const transport of ['http', 'ws']) {
  // @spec CAP-13#5, CAP-13#6.2, CAP-13#6.4, CAP-11#7.2
  test(`combo & optimizer panel: auto-combo graph, custom APL attribution, 5-link & respec optimizer apply to session (${transport})`, async () => {
    await withP10(transport, {}, async (client, build) => {
      // Auto-Combo
      const autoRaw = await client.combo({ build });
      const autoView = app.comboView(autoRaw);
      assert.equal(autoView.mode, 'auto');
      assert.ok(autoView.edges.length >= 2, 'producer → consumer edges returned');
      assert.ok(autoView.attribution.length >= 2, 'per-skill attribution rows returned');
      assert.ok(Object.is(app.getPath(autoRaw, autoView.sustainedDps.field), autoView.sustainedDps.raw));
      assert.ok(Object.is(app.getPath(autoRaw, autoView.attribution[0].directDps.field), autoView.attribution[0].directDps.raw));
      assert.ok(Object.is(app.getPath(autoRaw, autoView.attribution[0].enabledDps.field), autoView.attribution[0].enabledDps.raw));

      // Custom APL
      const aplRaw = await client.combo({ build, apl: 'cast Flame Wall\ncast Spark' });
      const aplView = app.comboView(aplRaw);
      assert.equal(aplView.mode, 'apl');
      assert.ok(aplView.sustainedDps.raw > autoView.sustainedDps.raw);

      // 5-Link Optimizer
      const fiveRaw = await client.optimize({ build, kind: 'five_link', stat: 'CombinedDPS', group: 8 });
      const fiveView = app.optimizerView(fiveRaw);
      assert.equal(fiveView.kind, 'five_link');
      assert.ok(fiveView.rows.length >= 2);
      assert.ok(Object.is(app.getPath(fiveRaw, fiveView.rows[0].value.field), fiveView.rows[0].value.raw));
      assert.ok(fiveView.rows[0].edits.length >= 1);

      // K-Point Respec Optimizer + apply top recommendation to edit session
      const respecRaw = await client.optimize({ build, kind: 'respec', stat: 'TotalEHP', budget: 4 });
      const respecView = app.optimizerView(respecRaw);
      assert.equal(respecView.kind, 'respec');
      assert.equal(respecView.budget.raw, 4);
      const sess = await app.openEditSession(client, build);
      const applied = await app.applySessionEdits(client, sess, respecView.rows[0].edits);
      assert.equal(applied.revision, 1);

      // Real Rust wire shape compatibility for comboView & optimizerView
      const rustCombo = app.comboView({
        apl_source: 'auto', apl_text: 'cast "Frost Bomb"\ncast "Spark"', window: 30,
        sustained_dps: 120000, burst_dps: 180000,
        states: [{ id: 'exposure', uptime: 0.85 }],
        graph: {
          nodes: [{ id: 'skill:5:1', label: 'Frost Bomb' }, { id: 'state:exposure', label: 'Exposure' }],
          edges: [{ from: 'skill:5:1', to: 'state:exposure', kind: 'applies', dps: 52000 }],
        },
        skills: [{ name: 'Spark', roles: ['consumer'], direct_dps: 90000, enabled_dps: 1000, actor_dps: 91000, action_share: 0.72, casts: 42 }],
      });
      assert.equal(rustCombo.mode, 'auto');
      assert.equal(rustCombo.duration.raw, 30);
      assert.equal(rustCombo.edges[0].producer, 'Frost Bomb');
      assert.equal(rustCombo.edges[0].consumer, 'Exposure');
      assert.equal(rustCombo.edges[0].uptime.raw, 0.85);
      assert.equal(rustCombo.attribution[0].skill, 'Spark');
      assert.equal(rustCombo.attribution[0].directDps.raw, 90000);

      const rustLinks = app.optimizerView({
        kind: 'links', stat: 'FullDPS', before: 100000, after: 125000, delta: 25000, improved: true, evaluated: 34,
        edits: [{ kind: 'add_support', group: 4, gem: 'Concentrated Effect' }], red_flags: [],
        links: { group: 4, skill: 'Spark', slots: [2, 3, 4], original: ['A', 'B', 'C'], best: ['A', 'Concentrated Effect', 'C'], candidates: [{ name: 'Concentrated Effect', gain: 25000, current: false, lineage: false }] },
      });
      assert.equal(rustLinks.kind, 'links');
      assert.equal(rustLinks.evals.raw, 34);
      assert.equal(rustLinks.rows[0].value.raw, 25000);
      assert.equal(rustLinks.rows[0].edits.length, 1);

      const rustRespec = app.optimizerView({
        kind: 'respec', stat: 'Life', before: 3000, after: 3250, delta: 250, improved: true, evaluated: 90,
        edits: [{ kind: 'remove_nodes', ids: [11] }, { kind: 'add_nodes', ids: [13] }], red_flags: [],
        respec: { points: 2, removed: [{ id: 11, name: 'Travel', step: -10 }], added: [{ id: 13, name: 'Life Notable', step: 260 }], points_before: 95, points_after: 95, connected: true },
      });
      assert.equal(rustRespec.kind, 'respec');
      assert.equal(rustRespec.budget.raw, 2);
      assert.equal(rustRespec.rows[0].value.raw, 250);
      assert.equal(rustRespec.rows[0].pointsChanged.raw, 2);

      // Local bad_args validation
      await assert.rejects(() => client.optimize({ kind: 'respec', budget: 0 }), (e) => e.code === 'bad_args');
      await assert.rejects(() => client.optimize({ kind: 'respec', points: 0 }), (e) => e.code === 'bad_args');
    });
  });
}

// ---- Wiring & Zero-Game-Math Audit -------------------------------------------------------------------

// @spec CAP-13#6.1, CAP-13#6.2, CAP-13#6.7, CAP-13#10.2
test('Phase 10 wiring & zero game math: all 4 panels wired in dist/app.js with zero engine arithmetic or innerHTML', () => {
  const src = codeOnly();
  assert.match(src, /panel\.id === 'realism' \? viewRealism\(\)/);
  assert.match(src, /panel\.id === 'encyclopedia' \? viewEncyclopedia\(\)/);
  assert.match(src, /panel\.id === 'authoring' \? viewAuthoring\(\)/);
  assert.match(src, /panel\.id === 'combo' \? viewCombo\(\)/);
  assert.match(src, /S\.client\.realism\(/);
  assert.match(src, /S\.client\.encyclopedia\(/);
  assert.match(src, /S\.client\.checkTrap\(/);
  assert.match(src, /S\.client\.combo\(/);
  assert.match(src, /S\.client\.optimize\(/);

  const p10 = phase10Code().split('\n').filter((l) => !/^\s*(\/\/|\*|\/\*\*)/.test(l)).join('\n');
  assert.ok(p10.includes('function viewRealism') && p10.includes('function viewEncyclopedia')
    && p10.includes('function viewAuthoring') && p10.includes('function viewCombo'), 'all 4 Phase 10 views present');
  assert.doesNotMatch(p10, /\.innerHTML\b|eval\(|new Function\(/, 'no forbidden DOM/eval APIs');

  const keys = ['raw', 'value', 'dps', 'sustainedDps', 'burstDps', 'directDps', 'enabledDps', 'margin', 'timeToDie', 'peakDps', 'sustainableDps'].join('|');
  const bad = [
    new RegExp(`\\.(${keys})\\b\\s*(?:[-+*/%]|\\*\\*)(?!=)`, 'g'),
    new RegExp(`(?:[-*/%]|[^+]\\+)\\s*[\\w$.?]*\\.(${keys})\\b`, 'g'),
    /Math\.(round|floor|ceil|trunc|max|min|abs)\(/g,
  ];
  const hits = bad.flatMap((re) => [...p10.matchAll(re)].map((m) => m[0]));
  assert.deepEqual(hits, [], `arithmetic on engine values in Phase 10 UI code: ${hits.join(' | ')}`);
});
