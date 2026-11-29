// pob2 UI · Phase 10 Realism, Encyclopedia, Build Authoring, Combo/APL & Optimizer pure helpers (zero DOM access).

import { makeEdit } from '../../sdk/ts/src/index.js';
import { fmtNum, panelState } from './format.js';
import { bindValue, sessionReadParams } from './calcs.js';
import { RED_FLAG_LABELS, advertisedExportFormats, parseClipboardItem, redFlagView } from './sweeps.js';

// ---------------------------------------------------------------------------
// Phase 10 · pure helpers (PoE2 Realism, Encyclopedia, Build Authoring, Combo/APL & Optimizer; zero game math)
// ---------------------------------------------------------------------------

export const REALISM_SCENARIOS_UI = Object.freeze([
  ['single-boss', 'Single Boss'],
  ['boss-adds', 'Boss + Adds'],
  ['pack-clear', 'Pack Clear'],
]);
export const REALISM_SLAM_INTERVALS = Object.freeze([4, 6]);
export const REALISM_RED_FLAG_LABELS = Object.freeze({
  resource_deficit: 'resource deficit',
  oneshot_vulnerable: 'one-shot vulnerable',
  es_recharge_interrupted: 'ES recharge interrupted',
  dot_collapse: 'DoT collapse',
});
export const ENCYCLOPEDIA_STATUS_FILTERS = Object.freeze([
  ['', 'all'],
  ['live', 'live'],
  ['redesigned', 'redesigned'],
  ['1.0', '1.0'],
  ['poe1-only', 'poe1-only'],
]);
export const ENCYCLOPEDIA_CATEGORIES = Object.freeze(['', 'defences', 'ailments', 'resources', 'items', 'skills', 'damage', 'mechanics']);
export const AUTHORING_SLOTS = Object.freeze([
  'Weapon 1', 'Weapon 2', 'Helmet', 'Body Armour', 'Gloves', 'Boots', 'Belt', 'Amulet', 'Ring 1', 'Ring 2', 'Flask 1', 'Flask 2', 'Charm 1',
]);
export const OPTIMIZER_STATS = Object.freeze(['CombinedDPS', 'FullDPS', 'TotalEHP', 'Life', 'EnergyShield']);

/** Wire params for `client.realism(...)` from panel controls and active build / edit session. */
// @spec CAP-13#5, CAP-08#6.11
export function realismParams(ctl, build, sess) {
  const scenario = REALISM_SCENARIOS_UI.some(([k]) => k === ctl?.scenario) ? ctl.scenario : 'single-boss';
  const slam = REALISM_SLAM_INTERVALS.includes(ctl?.slam_interval) ? ctl.slam_interval : 4;
  return { ...sessionReadParams(build, sess), scenario, slam_interval: slam };
}

/** Format a single Realism engine field verbatim with `bindValue` (zero arithmetic). */
// @spec CAP-13#6.2, CAP-08#6.11
function bindRealism(field, v, prec = 2) {
  return bindValue(field, v === undefined ? null : v, prec);
}

/**
 * Presentation model for the 4-Profile Survival Matrix (CAP-08 §6.11).
 * Every displayed number is an SDK response leaf bound verbatim via `bindValue`.
 */
// @spec CAP-13#5, CAP-13#6.2, CAP-08#6.11
export function realismSurvivalView(res) {
  const sv = res?.survival ?? {};
  const rf = sv.red_flash_slam ?? {};
  const ps = sv.pack_swarm ?? {};
  const sd = sv.sustained_dot ?? {};
  const pb = sv.pinnacle_boss_cycle ?? {};
  const dmgTypes = ['physical', 'fire', 'cold', 'lightning', 'chaos'];
  const dotChannels = [
    ['ele_ground', 'Ele Ground (1x)'],
    ['non_poison_chaos', 'Non-Poison Chaos (2x ES)'],
    ['poison', 'Poison (100% ES Bypass)'],
    ['bleed_standard', 'Bleed Standard (1x)'],
    ['bleed_aggravated', 'Bleed Aggravated (2x)'],
  ];
  const hasWard = typeof ps.ward_recovery_per_sec === 'number' && ps.ward_recovery_per_sec > 0;
  const oneShotRisk = typeof rf.one_shot_risk === 'number'
    ? rf.one_shot_risk > 0
    : Boolean(rf.one_shot_risk) && rf.one_shot_risk !== 0;
  const rollerCoasterRisk = typeof ps.swarm_roller_coaster_risk === 'number'
    ? ps.swarm_roller_coaster_risk >= 1.0
    : ps.swarm_roller_coaster_risk === true;
  return {
    redFlashSlam: {
      oneShotRisk,
      oneShotRiskProb: bindRealism('survival.red_flash_slam.one_shot_risk', typeof rf.one_shot_risk === 'number' ? rf.one_shot_risk : null, 2),
      weakestType: String(rf.weakest_type ?? ''),
      weakestGuaranteed: bindRealism('survival.red_flash_slam.weakest_guaranteed_max_hit', rf.weakest_guaranteed_max_hit, 1),
      benchmarkSlam: bindRealism('survival.red_flash_slam.benchmark_slam_raw', rf.benchmark_slam_raw, 1),
      margin: bindRealism('survival.red_flash_slam.red_flash_margin', rf.red_flash_margin, 2),
      types: dmgTypes.map((t) => ({
        type: t,
        weakest: String(rf.weakest_type ?? '').toLowerCase() === t,
        guaranteed: bindRealism(`survival.red_flash_slam.guaranteed_max_hit.${t}`, rf.guaranteed_max_hit?.[t], 1),
        deflected: bindRealism(`survival.red_flash_slam.deflected_max_hit.${t}`, rf.deflected_max_hit?.[t], 1),
      })),
    },
    packSwarm: {
      esRechargeActive: ps.es_recharge_active_in_swarm === true,
      esStatus: ps.es_recharge_active_in_swarm === true
        ? { text: 'ES Recharge Active', kind: 'ok' }
        : { text: 'ES Recharge Interrupted', kind: 'warn' },
      wardBadge: hasWard
        ? { text: 'Runic Ward Active', kind: 'ok' }
        : { text: 'No Runic Ward', kind: 'info' },
      rollerCoasterRisk,
      rollerCoasterRatio: bindRealism('survival.pack_swarm.swarm_roller_coaster_risk', typeof ps.swarm_roller_coaster_risk === 'number' ? ps.swarm_roller_coaster_risk : null, 2),
      landedHitsPerSec: bindRealism('survival.pack_swarm.landed_hits_per_sec', ps.landed_hits_per_sec, 2),
      dtDamagingHit: bindRealism('survival.pack_swarm.dt_damaging_hit_s', ps.dt_damaging_hit_s, 2),
      esRechargeEffective: bindRealism('survival.pack_swarm.es_recharge_effective_per_sec', ps.es_recharge_effective_per_sec, 1),
      wardRecovery: bindRealism('survival.pack_swarm.ward_recovery_per_sec', ps.ward_recovery_per_sec, 1),
      incomingDps: bindRealism('survival.pack_swarm.swarm_incoming_dps', ps.swarm_incoming_dps, 1),
      activeRecovery: bindRealism('survival.pack_swarm.swarm_active_recovery', ps.swarm_active_recovery, 1),
      netSustain: bindRealism('survival.pack_swarm.swarm_net_sustain', ps.swarm_net_sustain, 1),
      timeToDie: bindRealism('survival.pack_swarm.swarm_time_to_die_s', ps.swarm_time_to_die_s, 2),
      spike1s: bindRealism('survival.pack_swarm.spike_1s_damage', ps.spike_1s_damage, 1),
    },
    sustainedDot: {
      weakestChannel: String(sd.weakest_channel ?? ''),
      weakestTimeToDie: bindRealism('survival.sustained_dot.weakest_time_to_die_s', sd.weakest_time_to_die_s, 2),
      channels: dotChannels.map(([key, label]) => {
        const ch = sd[key] ?? {};
        return {
          key, label, weakest: String(sd.weakest_channel ?? '') === key,
          effectivePool: bindRealism(`survival.sustained_dot.${key}.effective_pool`, ch.effective_pool, 1),
          activeRecovery: bindRealism(`survival.sustained_dot.${key}.active_recovery_per_sec`, ch.active_recovery_per_sec, 1),
          takenMultiplier: bindRealism(`survival.sustained_dot.${key}.taken_multiplier`, ch.taken_multiplier, 2),
          maxSurvivableRaw: bindRealism(`survival.sustained_dot.${key}.max_survivable_raw_dps`, ch.max_survivable_raw_dps, 1),
          benchmarkTaken: bindRealism(`survival.sustained_dot.${key}.benchmark_taken_dps`, ch.benchmark_taken_dps, 1),
          timeToDie: bindRealism(`survival.sustained_dot.${key}.time_to_die_s`, ch.time_to_die_s, 2),
        };
      }),
    },
    pinnacleBossCycle: {
      stable: pb.boss_cycle_stable === true,
      esInterrupted: pb.es_recharge_interrupted_by_boss === true,
      slamInterval: bindRealism('survival.pinnacle_boss_cycle.slam_interval_s', pb.slam_interval_s, 1),
      slamRaw: bindRealism('survival.pinnacle_boss_cycle.slam_raw_damage', pb.slam_raw_damage, 1),
      recoveryTime: bindRealism('survival.pinnacle_boss_cycle.slam_recovery_time_s', pb.slam_recovery_time_s, 2),
      survivableSlams: bindRealism('survival.pinnacle_boss_cycle.survivable_slams_in_row', pb.survivable_slams_in_row, 0),
      lifeBeforeSlam2: bindRealism('survival.pinnacle_boss_cycle.life_before_slam2_pct', pb.life_before_slam2_pct, 1),
      esBeforeSlam2: bindRealism('survival.pinnacle_boss_cycle.es_before_slam2_pct', pb.es_before_slam2_pct, 1),
      wardBeforeSlam2: bindRealism('survival.pinnacle_boss_cycle.ward_before_slam2_pct', pb.ward_before_slam2_pct, 1),
    },
  };
}

/** Presentation model for TimeToOOM, SustainableDPS, and PoE2 0.5.5 Remnants (zero game math). */
// @spec CAP-13#5, CAP-13#6.2, CAP-08#6.11
export function realismResourcesView(res) {
  const r = res?.resources ?? {};
  const rem = r.remnants ?? {};
  const noFlask = bindRealism('resources.time_to_oom_no_flask_s', r.time_to_oom_no_flask_s, 2);
  const withFlask = bindRealism('resources.time_to_oom_with_boss_flasks_s', r.time_to_oom_with_boss_flasks_s, 2);
  const oomBadge = r.unusable_skill === true
    ? { text: 'Skill unusable (cost > pool)', kind: 'bad' }
    : r.time_to_oom_no_flask_s === null || r.time_to_oom_no_flask_s === undefined
      ? { text: 'Sustainable (no OOM)', kind: 'ok' }
      : { text: `OOM in ${noFlask.text}s (no flask)`, kind: 'warn' };
  return {
    unusableSkill: r.unusable_skill === true,
    oomBadge,
    timeToOomNoFlask: noFlask,
    timeToOomWithFlasks: withFlask,
    peakDps: bindRealism('resources.peak_dps', r.peak_dps, 1),
    sustainableDps: bindRealism('resources.sustainable_dps', r.sustainable_dps, 1),
    manaDutyCycle: bindRealism('resources.mana_duty_cycle', r.mana_duty_cycle, 2),
    lifeDutyCycle: bindRealism('resources.life_duty_cycle', r.life_duty_cycle, 2),
    manaCost: bindRealism('resources.mana_cost_per_sec', r.mana_cost_per_sec, 2),
    manaRecovery: bindRealism('resources.mana_recovery_per_sec', r.mana_recovery_per_sec, 2),
    netManaRate: bindRealism('resources.net_mana_rate', r.net_mana_rate, 2),
    lifeCost: bindRealism('resources.life_cost_per_sec', r.life_cost_per_sec, 2),
    lifeRecovery: bindRealism('resources.life_recovery_per_sec', r.life_recovery_per_sec, 2),
    netLifeRate: bindRealism('resources.net_life_rate', r.net_life_rate, 2),
    manaFlaskSustained: bindRealism('resources.mana_flask_sustained_per_sec', r.mana_flask_sustained_per_sec, 1),
    lifeFlaskSustained: bindRealism('resources.life_flask_sustained_per_sec', r.life_flask_sustained_per_sec, 1),
    bossManaReserve: bindRealism('resources.boss_mana_flask_reserve', r.boss_mana_flask_reserve, 1),
    bossLifeReserve: bindRealism('resources.boss_life_flask_reserve', r.boss_life_flask_reserve, 1),
    remnants: {
      pickupEfficiency: bindRealism('resources.remnants.pickup_efficiency', rem.pickup_efficiency, 2),
      potencyMultiplier: bindRealism('resources.remnants.potency_multiplier', rem.potency_multiplier, 2),
      manaActive: rem.mana_remnants_active === true,
      manaGlobes: bindRealism('resources.remnants.mana_remnants_globes_per_sec', rem.mana_remnants_globes_per_sec, 2),
      manaRecovery: bindRealism('resources.remnants.mana_remnants_recovery_per_sec', rem.mana_remnants_recovery_per_sec, 1),
      lifeActive: rem.life_remnants_active === true,
      lifeGlobes: bindRealism('resources.remnants.life_remnants_globes_per_sec', rem.life_remnants_globes_per_sec, 2),
      lifeRecovery: bindRealism('resources.remnants.life_remnants_recovery_per_sec', rem.life_remnants_recovery_per_sec, 1),
      wardActive: rem.kalguur_ward_remnants_active === true,
      wardGlobes: bindRealism('resources.remnants.kalguur_globes_per_sec', rem.kalguur_globes_per_sec, 2),
      wardRecovery: bindRealism('resources.remnants.kalguur_ward_recovery_per_sec', rem.kalguur_ward_recovery_per_sec, 1),
      meditateActive: rem.meditate_es_overflow_active === true,
      manaOverflow: bindRealism('resources.remnants.mana_overflow_cap', rem.mana_overflow_cap, 1),
      lifeOverflow: bindRealism('resources.remnants.life_overflow_cap', rem.life_overflow_cap, 1),
      wardOverflow: bindRealism('resources.remnants.ward_overflow_cap', rem.ward_overflow_cap, 1),
      esOverflow: bindRealism('resources.remnants.es_overflow_cap', rem.es_overflow_cap, 1),
    },
  };
}

/** Presentation model for HitGeometry, Flammability, Light Stun & Poise Escalation (zero game math). */
// @spec CAP-13#5, CAP-13#6.2, CAP-08#6.11
export function realismGeometryView(res) {
  const g = res?.geometry ?? {};
  const desc = g.geometry ?? {};
  const fl = g.flammability ?? {};
  const ls = g.light_stun ?? {};
  const shotgunMode = typeof desc.shotgun_mode === 'object' && desc.shotgun_mode
    ? String(desc.shotgun_mode.mode ?? JSON.stringify(desc.shotgun_mode))
    : String(desc.shotgun_mode ?? '');
  const poiseCycles = [
    ['freeze_cycle', 'Freeze'],
    ['electrocute_cycle', 'Electrocute'],
    ['pin_cycle', 'Pin'],
    ['heavy_stun_cycle', 'Heavy Stun'],
  ].map(([key, label]) => {
    const cyc = g[key] ?? {};
    return {
      key,
      label,
      perHit: bindRealism(`geometry.${key}.per_hit_buildup_pct`, cyc.per_hit_buildup_pct, 1),
      firstProcHits: bindRealism(`geometry.${key}.first_proc_hits`, cyc.first_proc_hits, 0),
      firstProcTime: bindRealism(`geometry.${key}.first_proc_time_s`, cyc.first_proc_time_s, 2),
      repeatCycleTime: bindRealism(`geometry.${key}.repeat_cycle_time_s`, cyc.repeat_cycle_time_s, 2),
      uptime: bindRealism(`geometry.${key}.steady_state_uptime`, cyc.steady_state_uptime, 2),
    };
  });
  return {
    scenario: typeof g.scenario === 'object' && g.scenario ? String(g.scenario.kind ?? res?.scenario ?? '') : String(g.scenario ?? res?.scenario ?? ''),
    shotgunMode,
    projCount: bindRealism('geometry.geometry.proj_count', desc.proj_count, 0),
    splitCount: bindRealism('geometry.geometry.split_count', desc.split_count, 0),
    forkCount: bindRealism('geometry.geometry.fork_count', desc.fork_count, 0),
    chainCount: bindRealism('geometry.geometry.chain_count', desc.chain_count, 0),
    aoeRadius: bindRealism('geometry.geometry.aoe_radius_m', desc.aoe_radius_m, 2),
    flameWallPassThrough: desc.flame_wall_pass_through === true,
    bellEchoActive: desc.bell_echo_active === true,
    hitsSingleBoss: bindRealism('geometry.hits_per_use_single_boss', g.hits_per_use_single_boss, 2),
    hitsPackClear: bindRealism('geometry.hits_per_use_pack_clear', g.hits_per_use_pack_clear, 2),
    hitsScenario: bindRealism('geometry.hits_per_use_scenario', g.hits_per_use_scenario, 2),
    baseCombinedDps: bindRealism('geometry.base_combined_dps', g.base_combined_dps, 1),
    singleBossDps: bindRealism('geometry.single_boss_dps', g.single_boss_dps, 1),
    packClearDps: bindRealism('geometry.pack_clear_dps', g.pack_clear_dps, 1),
    scenarioDps: bindRealism('geometry.scenario_dps', g.scenario_dps, 1),
    flammability: {
      perHit: bindRealism('geometry.flammability.per_hit_flammability_pct', fl.per_hit_flammability_pct, 2),
      window: bindRealism('geometry.flammability.rolling_window_s', fl.rolling_window_s, 1),
      hitsInWindow: bindRealism('geometry.flammability.hits_in_window', fl.hits_in_window, 1),
      steadyState: bindRealism('geometry.flammability.steady_state_flammability_pct', fl.steady_state_flammability_pct, 2),
      expectedHits: bindRealism('geometry.flammability.expected_hits_to_ignite', fl.expected_hits_to_ignite, 2),
      timeToIgnite: bindRealism('geometry.flammability.time_to_ignite_s', fl.time_to_ignite_s, 2),
      uptime: bindRealism('geometry.flammability.fight_window_ignite_uptime', fl.fight_window_ignite_uptime, 2),
      nonhitTime: bindRealism('geometry.flammability.nonhit_ignite_time_s', fl.nonhit_ignite_time_s, 2),
    },
    lightStun: {
      rawChance: bindRealism('geometry.light_stun.raw_chance_pct', ls.raw_chance_pct, 2),
      effectiveChance: bindRealism('geometry.light_stun.effective_chance_pct', ls.effective_chance_pct, 2),
      meleeBonus: ls.melee_bonus_applied === true,
      physicalBonus: ls.physical_bonus_applied === true,
      durationMs: bindRealism('geometry.light_stun.duration_ms', ls.duration_ms, 0),
    },
    poiseCycles,
    chillSlow: bindRealism('geometry.applied_chill_slow_pct', g.applied_chill_slow_pct, 1),
    shockMag: bindRealism('geometry.shock_magnitude_pct', g.shock_magnitude_pct, 1),
    shockUptime: bindRealism('geometry.shock_steady_uptime', g.shock_steady_uptime, 2),
    poisonTimeToMax: bindRealism('geometry.poison_time_to_max_stacks_s', g.poison_time_to_max_stacks_s, 2),
    bleedStripEs: bindRealism('geometry.bleed_time_to_strip_es_s', g.bleed_time_to_strip_es_s, 2),
  };
}

/** Realism Red Flags view reusing CAP-09 `redFlagsView` with Phase 10 labels. */
// @spec CAP-13#6.2, CAP-13#6.5, CAP-08#6.11
export function realismRedFlagsView(res) {
  return redFlagView(res?.red_flags).map((f) => ({
    ...f,
    label: REALISM_RED_FLAG_LABELS[f.code] ?? RED_FLAG_LABELS[f.code] ?? f.code,
  }));
}

/** Build params for `client.encyclopedia(...)` from the Encyclopedia panel filters. */
// @spec CAP-13#5, CAP-11#7.2
export function encyclopediaQueryParams(f = {}) {
  const p = {};
  const q = String(f.query ?? '').trim();
  const status = String(f.status ?? '').trim();
  const category = String(f.category ?? '').trim();
  if (q) p.query = q;
  if (status) p.status = status;
  if (category) p.category = category;
  if (!q && !status && !category) p.status = 'live';
  if (Number.isInteger(f.limit) && f.limit >= 0) p.limit = f.limit;
  return p;
}

/** Badge styling for PoE2 Encyclopedia entry status (`Live`, `Redesigned`, `Coming1_0`, `PoE1Only`, `Unconfirmed`). */
// @spec CAP-13#5
export function encyclopediaStatusBadge(status) {
  const s = String(status ?? '');
  if (s === 'Live') return { text: 'Live', kind: 'ok' };
  if (s === 'Redesigned') return { text: 'Redesigned', kind: 'info' };
  if (s === 'Coming1_0') return { text: '1.0', kind: 'warn' };
  if (s === 'PoE1Only') return { text: 'PoE1-Only', kind: 'bad' };
  return { text: s || 'Unconfirmed', kind: 'warn' };
}

/** Normalize an `encyclopedia` search response for rendering (verbatim fields & citations). */
// @spec CAP-13#5, CAP-11#7.2
export function encyclopediaHitsView(res) {
  const hits = Array.isArray(res?.results) ? res.results : [];
  return {
    patch: String(res?.patch ?? '0.5.5'),
    total: typeof res?.total === 'number' ? res.total : hits.length,
    rows: hits.map((e) => ({
      id: String(e?.id ?? ''),
      title: String(e?.title ?? e?.id ?? ''),
      category: String(e?.category ?? ''),
      status: String(e?.status ?? ''),
      badge: encyclopediaStatusBadge(e?.status),
      patch: String(e?.patch ?? res?.patch ?? '0.5.5'),
      matchKind: String(e?.match_kind ?? ''),
      summary: String(e?.summary ?? ''),
      engineStats: Array.isArray(e?.engine_stats) ? e.engine_stats.map(String) : [],
      citations: Array.isArray(e?.citations) ? e.citations.map(String) : [`[PoE2 ${String(e?.patch ?? res?.patch ?? '0.5.5')}]`],
    })),
  };
}

/** Normalize a `checkTrap` response for rendering (verbatim warnings, corrections, `[PoE2 0.5.5]` citations). */
// @spec CAP-13#5, CAP-11#7.2
export function trapCheckView(res) {
  const traps = Array.isArray(res?.traps) ? res.traps : [];
  return {
    ok: res?.ok === true && traps.length === 0,
    patch: String(res?.patch ?? '0.5.5'),
    query: String(res?.query ?? ''),
    traps: traps.map((t) => ({
      id: String(t?.id ?? ''),
      title: String(t?.title ?? t?.term ?? ''),
      term: String(t?.term ?? ''),
      status: String(t?.status ?? ''),
      badge: encyclopediaStatusBadge(t?.status),
      matched: String(t?.matched ?? ''),
      claim: t?.claim ? String(t.claim) : '',
      correction: String(t?.correction ?? t?.message ?? ''),
      engineStats: Array.isArray(t?.engine_stats) ? t.engine_stats.map(String) : [],
      citations: Array.isArray(t?.citations) && t.citations.length ? t.citations.map(String) : [`[PoE2 ${String(t?.patch ?? res?.patch ?? '0.5.5')}]`],
    })),
  };
}

/** Parse a config value string typed in the Build Authoring panel (`true`/`false`, finite number, or string). */
// @spec CAP-13#5
export function parseAuthoringConfigValue(raw) {
  if (typeof raw !== 'string') return raw;
  const s = raw.trim();
  if (s === 'true') return true;
  if (s === 'false') return false;
  if (/^-?\d+(?:\.\d+)?$/.test(s)) return Number(s);
  return s;
}

/**
 * Build one CAP-09 `Edit` object for the interactive Build Authoring panel.
 * Returns null when required input is empty or invalid.
 */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
export function buildAuthoringEdit(kind, input = {}) {
  if (kind === 'item') {
    const item = String(input.item ?? '').trim();
    if (!item) return null;
    const detected = parseClipboardItem(item).slot;
    const slot = String((input.slotManual ? input.slot : detected || input.slot) ?? 'Helmet').trim() || 'Helmet';
    return makeEdit('replace_item', { slot, item });
  }
  if (kind === 'add_support') {
    const gem = String(input.gem ?? '').trim();
    if (!gem) return null;
    const group = Number(input.group);
    return makeEdit('add_support', Number.isInteger(group) && group >= 1 ? { group, gem } : { gem });
  }
  if (kind === 'set_gem') {
    const group = Number(input.group);
    if (!Number.isInteger(group) || group < 1) return null;
    const fields = { group };
    if (input.index !== undefined && input.index !== '' && Number.isInteger(Number(input.index)) && Number(input.index) >= 1) fields.index = Number(input.index);
    if (typeof input.gem === 'string' && input.gem.trim()) fields.gem = input.gem.trim();
    if (input.level !== undefined && input.level !== '' && Number.isInteger(Number(input.level))) fields.level = Number(input.level);
    if (input.quality !== undefined && input.quality !== '' && Number.isInteger(Number(input.quality))) fields.quality = Number(input.quality);
    if (typeof input.enabled === 'boolean') fields.enabled = input.enabled;
    return makeEdit('set_gem', fields);
  }
  if (kind === 'set_main') {
    const group = Number(input.group);
    if (!Number.isInteger(group) || group < 1) return null;
    return makeEdit('set_main', { group });
  }
  if (kind === 'custom_mod') {
    const text = String(input.text ?? '').trim();
    if (!text) return null;
    return makeEdit('add_custom_mod', { text });
  }
  if (kind === 'config') {
    const key = String(input.key ?? '').trim();
    if (!key) return null;
    return makeEdit('set_config', { [key]: parseAuthoringConfigValue(input.value) });
  }
  return null;
}

/** One-click export formats offered in the Build Authoring panel (`build`, `code`, `xml`) filtered by capabilities. */
// @spec CAP-13#6.4, CAP-13#6.7
export function authoringExportFormats(caps) {
  const adv = advertisedExportFormats(caps);
  const preferred = ['build', 'code', 'xml'];
  return preferred.filter((f) => adv.includes(f));
}

/** Sub-capability gates for the Combo / APL & Optimizer panel (`combo` and `optimize` independently). */
// @spec CAP-13#6.7
export function comboMethodState(caps) { return panelState({ id: 'combo', feature: null, methods: ['combo'] }, caps); }
// @spec CAP-13#6.7
export function optimizeMethodState(caps) { return panelState({ id: 'optimize', feature: null, methods: ['optimize'] }, caps); }

/** Presentation model for `combo` results: Producer → Consumer graph & per-skill attribution verbatim (zero math). */
// @spec CAP-13#5, CAP-13#6.2
export function comboView(res) {
  if (!res || typeof res !== 'object') return null;
  const nodeLabels = new Map(
    (Array.isArray(res.graph?.nodes) ? res.graph.nodes : []).map((n) => [String(n?.id ?? ''), String(n?.label ?? n?.id ?? '')]),
  );
  const stateByNode = new Map(
    (Array.isArray(res.states) ? res.states : []).map((s, idx) => [`state:${String(s?.id ?? '')}`, { s, idx }]),
  );
  const edges = Array.isArray(res.edges)
    ? res.edges.map((e, i) => ({
      producer: String(e?.producer ?? ''),
      consumer: String(e?.consumer ?? ''),
      resource: String(e?.resource ?? ''),
      effect: String(e?.effect ?? ''),
      uptime: bindRealism(`edges.${i}.uptime_pct`, e?.uptime_pct, 1),
      uptimeSuffix: '%',
    }))
    : (Array.isArray(res.graph?.edges) ? res.graph.edges : []).map((e, i) => {
      const fromId = String(e?.from ?? '');
      const toId = String(e?.to ?? '');
      const st = stateByNode.get(toId) ?? stateByNode.get(fromId);
      return {
        producer: nodeLabels.get(fromId) ?? fromId,
        consumer: nodeLabels.get(toId) ?? toId,
        resource: String(e?.kind ?? ''),
        effect: typeof e?.dps === 'number' && Number.isFinite(e.dps) ? `${fmtNum(e.dps, 1)} DPS` : '',
        uptime: st ? bindRealism(`states.${st.idx}.uptime`, st.s?.uptime, 2) : bindRealism(`graph.edges.${i}.dps`, null, 1),
        uptimeSuffix: '',
      };
    });
  const attribution = Array.isArray(res.attribution)
    ? res.attribution.map((a, i) => ({
      skill: String(a?.skill ?? ''),
      role: String(a?.role ?? ''),
      directDps: bindRealism(`attribution.${i}.direct_dps`, a?.direct_dps, 1),
      enabledDps: bindRealism(`attribution.${i}.enabled_dps`, a?.enabled_dps, 1),
      totalContribution: bindRealism(`attribution.${i}.total_contribution_dps`, a?.total_contribution_dps, 1),
      actionShare: bindRealism(`attribution.${i}.action_share_pct`, a?.action_share_pct, 1),
      actionShareSuffix: '%',
      castsPerSec: bindRealism(`attribution.${i}.casts_per_sec`, a?.casts_per_sec, 2),
    }))
    : (Array.isArray(res.skills) ? res.skills : []).map((s, i) => ({
      skill: String(s?.name ?? ''),
      role: Array.isArray(s?.roles) ? s.roles.join(', ') : '',
      directDps: bindRealism(`skills.${i}.direct_dps`, s?.direct_dps, 1),
      enabledDps: bindRealism(`skills.${i}.enabled_dps`, s?.enabled_dps, 1),
      totalContribution: bindRealism(`skills.${i}.actor_dps`, s?.actor_dps, 1),
      actionShare: bindRealism(`skills.${i}.action_share`, s?.action_share, 2),
      actionShareSuffix: '',
      castsPerSec: bindRealism(`skills.${i}.casts`, s?.casts, 0),
    }));
  const aplText = typeof res.apl_text === 'string' ? res.apl_text : (typeof res.apl === 'string' ? res.apl : '');
  const duration = res.duration_s !== undefined
    ? bindRealism('duration_s', res.duration_s, 1)
    : bindRealism('window', res.window, 1);
  return {
    mode: String(res.mode ?? res.apl_source ?? 'auto'),
    apl: aplText,
    sustainedDps: bindRealism('sustained_dps', res.sustained_dps, 1),
    burstDps: bindRealism('burst_dps', res.burst_dps, 1),
    duration,
    edges,
    attribution,
  };
}

/** Presentation model for `optimize` (`links` / `respec`) ranked rows verbatim (zero game math). */
// @spec CAP-13#5, CAP-13#6.2
export function optimizerView(res) {
  if (!res || typeof res !== 'object') return null;
  let rows;
  if (Array.isArray(res.rows)) {
    rows = res.rows.map((r, i) => ({
      rank: bindRealism(`rows.${i}.rank`, r?.rank ?? null, 0),
      id: String(r?.id ?? `opt-${i}`),
      label: String(r?.label ?? ''),
      summary: String(r?.summary ?? ''),
      value: bindRealism(`rows.${i}.value`, r?.value, 2),
      pct: bindRealism(`rows.${i}.pct`, r?.pct, 2),
      pointsChanged: bindRealism(`rows.${i}.points_changed`, r?.points_changed, 0),
      edits: Array.isArray(r?.edits) ? r.edits : [],
      flags: redFlagView(r?.red_flags),
    }));
  } else if (res.links || res.respec) {
    const isLinks = Boolean(res.links);
    const label = isLinks
      ? `${String(res.links.skill ?? 'Group')}: ${(Array.isArray(res.links.best) ? res.links.best : []).join(' + ') || '(no changes)'}`
      : (res.improved
        ? `Respec ${(Array.isArray(res.respec.removed) ? res.respec.removed : []).map((n) => n?.name || String(n?.id ?? '')).join(', ')} → ${(Array.isArray(res.respec.added) ? res.respec.added : []).map((n) => n?.name || String(n?.id ?? '')).join(', ')}`
        : 'Current tree is optimal for budget');
    const summary = isLinks
      ? `Group #${String(res.links.group ?? '')}${res.improved ? '' : ' (already optimal)'}`
      : (res.respec.connected ? 'connected tree' : 'disconnected');
    rows = [{
      rank: bindRealism('rank', 1, 0),
      id: isLinks ? `links-${String(res.links.group ?? 0)}` : `respec-${String(res.respec.points ?? 0)}`,
      label,
      summary,
      value: bindRealism('delta', res.delta, 2),
      pct: bindRealism('pct', null, 2),
      pointsChanged: isLinks
        ? bindRealism('links.slots.length', Array.isArray(res.links.slots) ? res.links.slots.length : null, 0)
        : bindRealism('respec.points', res.respec.points, 0),
      edits: Array.isArray(res.edits) ? res.edits : [],
      flags: redFlagView(res.red_flags),
    }];
  } else {
    rows = [];
  }
  const budget = res.budget !== undefined
    ? bindRealism('budget', res.budget, 0)
    : bindRealism('respec.points', res.respec?.points ?? null, 0);
  const candidates = res.candidates !== undefined
    ? bindRealism('candidates', res.candidates, 0)
    : bindRealism('links.candidates.length', Array.isArray(res.links?.candidates) ? res.links.candidates.length : res.evaluated, 0);
  const evals = res.evals !== undefined
    ? bindRealism('evals', res.evals, 0)
    : bindRealism('evaluated', res.evaluated, 0);
  return {
    kind: String(res.kind ?? ''),
    stat: String(res.stat ?? ''),
    budget,
    candidates,
    evals,
    rows,
  };
}
