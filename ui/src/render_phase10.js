// pob2 UI · Phase 10 PoE2 Realism, Encyclopedia, Build Authoring & Combo/APL/Optimizer views.

import { exportPayload } from '../../sdk/ts/src/index.js';
import { PANELS, fmtNum, panelState, unavailableLabel } from './format.js';
import { canRedo, canUndo, editSessionState, exportFileName, exportParams, historyRows, isCurrentResult, sessionReadParams } from './calcs.js';
import { parseClipboardItem, redFlagClass } from './sweeps.js';
import { AUTHORING_SLOTS, ENCYCLOPEDIA_CATEGORIES, ENCYCLOPEDIA_STATUS_FILTERS, OPTIMIZER_STATS, REALISM_SCENARIOS_UI, REALISM_SLAM_INTERVALS, authoringExportFormats, buildAuthoringEdit, comboMethodState, comboView, encyclopediaHitsView, encyclopediaQueryParams, optimizeMethodState, optimizerView, realismGeometryView, realismParams, realismRedFlagsView, realismResourcesView, realismSurvivalView, trapCheckView } from './phase10.js';
import { S, UI, badge, bdState, copyText, currentSnapshot, deltaList, downloadText, guarded, h, onLost, record, section, sessionCommitFor, sessionEdit, sessionStep, uiDiag } from './render_core.js';
import { itemCard } from './render_panels.js';
import { redFlagBadges } from './render_sweeps.js';

// ---------------------------------------------------------------------------
// Phase 10 · PoE2 Realism, Encyclopedia, Build Authoring, Combo / APL & Optimizer views (SDK calls only)
// ---------------------------------------------------------------------------

/** Bind a single number cell with full 17-digit tooltip. */
// @spec CAP-13#6.2
function p10NumCell(b, unit = '') {
  return h('td', { class: 'num', 'data-field': b.field, title: b.title || null }, b.text, unit && b.text !== '—' ? h('span', { class: 'unit' }, unit) : null);
}

/** Bind a single metric row (`label`, bound value, optional unit). */
// @spec CAP-13#6.2
function p10MetricRow(label, b, unit = '') {
  return h('tr', null, h('th', null, label), p10NumCell(b, unit));
}

// @spec CAP-13#5, CAP-08#6.11
function realismVS(tab) {
  if (!tab.realism) tab.realism = { scenario: 'single-boss', slam_interval: 4, result: undefined, tried: '', loading: false, error: null };
  return tab.realism;
}

/** Load `realism` for the active build / session revision and current scenario / slam interval. */
// @spec CAP-13#5, CAP-08#6.11
async function loadRealism(tab) {
  const rv = realismVS(tab);
  const params = realismParams(rv, tab.build_id, tab.session);
  rv.loading = true;
  rv.tried = `${currentSnapshot(tab)}|${params.scenario}|${params.slam_interval}`;
  try {
    const r = await S.client.realism(params);
    rv.result = r;
    rv.error = null;
    record(tab, 'realism', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      rv.result = null;
      rv.error = e;
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:realism`, e?.message ?? String(e), e?.data);
    }
  } finally {
    rv.loading = false;
    UI.render();
  }
}

/** Panel 1: 4-Profile Survival Matrix, TimeToOOM / Remnants, HitGeometry / Flammability / Light Stun, Red Flags. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-08#6.11
export function viewRealism() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('PoE2 Realism', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const rv = realismVS(tab);
  const ready = S.conn === 'ready';
  const key = `${currentSnapshot(tab)}|${rv.scenario}|${rv.slam_interval}`;
  const fresh = rv.result && isCurrentResult(rv.result, currentSnapshot(tab)) ? rv.result : null;
  if (!fresh && !rv.loading && rv.tried !== key && ready) {
    rv.loading = true;
    queueMicrotask(() => loadRealism(tab));
  }
  const controls = h('div', { class: 'row realism-controls' },
    h('span', { class: 'muted' }, 'Scenario:'),
    REALISM_SCENARIOS_UI.map(([id, label]) => h('button', {
      class: `preset${rv.scenario === id ? ' active' : ''}`, 'data-scenario': id,
      onclick: () => { rv.scenario = id; rv.tried = ''; UI.render(); },
    }, label)),
    h('span', { class: 'muted' }, 'Slam interval:'),
    REALISM_SLAM_INTERVALS.map((sec) => h('button', {
      class: `preset${rv.slam_interval === sec ? ' active' : ''}`, 'data-slam': String(sec),
      onclick: () => { rv.slam_interval = sec; rv.tried = ''; UI.render(); },
    }, `${sec}s`)),
    h('button', { disabled: !ready || rv.loading, onclick: () => loadRealism(tab) }, 'Refresh'),
    tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : badge('committed build', 'info'));

  const out = [section(`PoE2 Realism — ${tab.label}`, controls,
    h('p', { class: 'muted' }, 'CAP-08 §6.11 4-Profile Survival Matrix, Resource Economy & 0.5.5 Remnants, HitGeometry & Flammability. Every figure is an engine response field verbatim.'))];

  if (!fresh) {
    out.push(section('Realism evaluation', rv.error
      ? h('p', null, badge(`rpc.${rv.error.code ?? 'error'}`, 'bad'), ' ', rv.error.message)
      : h('p', { class: 'muted' }, ready ? 'Evaluating PoE2 Realism…' : `Not loaded (${S.conn}).`)));
    return out;
  }

  const sv = realismSurvivalView(fresh);
  const rs = realismResourcesView(fresh);
  const gm = realismGeometryView(fresh);
  const flags = realismRedFlagsView(fresh);

  out.push(section('Realism Red Flags', flags.length
    ? h('div', { class: 'row flags' }, flags.map((f) => h('span', { class: `badge flag ${redFlagClass(f)}`, 'data-flag': f.code, title: f.message || null },
      `${f.label}: ${f.subject} `, h('span', { class: 'num', title: f.value.title || null }, f.value.text),
      ' / ', h('span', { class: 'num', title: f.limit.title || null }, f.limit.text))))
    : h('div', { class: 'row flags' }, badge('no realism red flags', 'ok'))));

  const oneShotKind = !sv.redFlashSlam.oneShotRisk ? 'ok'
    : (sv.redFlashSlam.oneShotRiskProb.raw !== null && sv.redFlashSlam.oneShotRiskProb.raw < 1 ? 'warn' : 'bad');
  const cardSlam = h('section', { class: `card realism-card${sv.redFlashSlam.oneShotRisk ? ' untrusted' : ''}` },
    h('h2', null, '1. Red-Flash Slam ', badge(sv.redFlashSlam.oneShotRisk ? 'One-Shot Risk' : 'Survives Slam', oneShotKind)),
    h('div', { class: 'row' },
      sv.redFlashSlam.weakestType ? badge(`weakest: ${sv.redFlashSlam.weakestType}`, 'warn') : null,
      h('span', { class: 'chip' }, 'Benchmark ', h('strong', { class: 'num', title: sv.redFlashSlam.benchmarkSlam.title || null }, sv.redFlashSlam.benchmarkSlam.text)),
      h('span', { class: 'chip' }, 'Margin ', h('strong', { class: 'num', title: sv.redFlashSlam.margin.title || null }, sv.redFlashSlam.margin.text), '×')),
    h('table', { class: 'grid stats' },
      h('thead', null, h('tr', null, ['damage type', 'guaranteed max hit', 'deflected max hit'].map((c) => h('th', null, c)))),
      h('tbody', null, sv.redFlashSlam.types.map((t) => h('tr', { class: t.weakest ? 'weakest' : null },
        h('td', null, t.type, t.weakest ? [' ', badge('weakest', 'bad')] : null),
        p10NumCell(t.guaranteed), p10NumCell(t.deflected))))));

  const cardSwarm = h('section', { class: `card realism-card${sv.packSwarm.rollerCoasterRisk ? ' untrusted' : ''}` },
    h('h2', null, '2. Pack Swarm ', badge(sv.packSwarm.esStatus.text, sv.packSwarm.esStatus.kind), ' ', badge(sv.packSwarm.wardBadge.text, sv.packSwarm.wardBadge.kind)),
    h('div', { class: 'row' },
      sv.packSwarm.rollerCoasterRisk ? badge('1s Spike Roller-Coaster Risk', 'bad') : badge('1s Spike Stable', 'ok')),
    h('table', { class: 'kv stats' }, h('tbody', null,
      p10MetricRow('Landed hits / sec', sv.packSwarm.landedHitsPerSec, '/s'),
      p10MetricRow('Time between hits (dt)', sv.packSwarm.dtDamagingHit, 's'),
      p10MetricRow('ES recharge effective', sv.packSwarm.esRechargeEffective, '/s'),
      p10MetricRow('Runic Ward recovery', sv.packSwarm.wardRecovery, '/s'),
      p10MetricRow('Swarm incoming DPS', sv.packSwarm.incomingDps, '/s'),
      p10MetricRow('Swarm active recovery', sv.packSwarm.activeRecovery, '/s'),
      p10MetricRow('Swarm net sustain', sv.packSwarm.netSustain, '/s'),
      p10MetricRow('1s spike damage', sv.packSwarm.spike1s),
      p10MetricRow('Swarm time to die', sv.packSwarm.timeToDie, 's'))));

  const cardDot = h('section', { class: 'card realism-card' },
    h('h2', null, '3. Sustained DoT (4 Channels) ', sv.sustainedDot.weakestChannel ? badge(`weakest: ${sv.sustainedDot.weakestChannel}`, 'warn') : null),
    h('table', { class: 'grid stats' },
      h('thead', null, h('tr', null, ['channel', 'mult', 'pool', 'rec/s', 'taken/s', 'TTD (s)'].map((c) => h('th', null, c)))),
      h('tbody', null, sv.sustainedDot.channels.map((ch) => h('tr', { class: ch.weakest ? 'weakest' : null },
        h('td', null, ch.label), p10NumCell(ch.takenMultiplier, '×'), p10NumCell(ch.effectivePool),
        p10NumCell(ch.activeRecovery), p10NumCell(ch.benchmarkTaken), p10NumCell(ch.timeToDie, 's'))))));

  const cardBoss = h('section', { class: `card realism-card${!sv.pinnacleBossCycle.stable ? ' untrusted' : ''}` },
    h('h2', null, '4. Pinnacle Boss Cycle ', badge(sv.pinnacleBossCycle.stable ? '2-Slam Stable' : '2-Slam Unstable', sv.pinnacleBossCycle.stable ? 'ok' : 'bad')),
    h('div', { class: 'row' },
      badge(sv.pinnacleBossCycle.esInterrupted ? 'ES Interrupted by Boss' : 'ES Recharges Between Slams', sv.pinnacleBossCycle.esInterrupted ? 'warn' : 'ok')),
    h('table', { class: 'kv stats' }, h('tbody', null,
      p10MetricRow('Slam interval', sv.pinnacleBossCycle.slamInterval, 's'),
      p10MetricRow('Slam raw damage', sv.pinnacleBossCycle.slamRaw),
      p10MetricRow('Recovery time to full', sv.pinnacleBossCycle.recoveryTime, 's'),
      p10MetricRow('Survivable slams in a row', sv.pinnacleBossCycle.survivableSlams),
      p10MetricRow('Life before Slam #2', sv.pinnacleBossCycle.lifeBeforeSlam2, '%'),
      p10MetricRow('ES before Slam #2', sv.pinnacleBossCycle.esBeforeSlam2, '%'),
      p10MetricRow('Ward before Slam #2', sv.pinnacleBossCycle.wardBeforeSlam2, '%'))));

  out.push(h('div', { class: 'realism-grid' }, cardSlam, cardSwarm, cardDot, cardBoss));

  const rem = rs.remnants;
  const cardRes = section('Resource Economy — TimeToOOM, SustainableDPS & 0.5.5 Remnants',
    h('div', { class: 'row' },
      badge(rs.oomBadge.text, rs.oomBadge.kind),
      rem.manaActive ? badge('Mana Remnants', 'ok') : null,
      rem.lifeActive ? badge('Life Remnants', 'ok') : null,
      rem.wardActive ? badge('Kalguuran Ward Remnants', 'ok') : null,
      rem.meditateActive ? badge('Meditate ES Overflow', 'info') : null),
    h('div', { class: 'split' },
      h('table', { class: 'kv stats' }, h('tbody', null,
        p10MetricRow('Peak DPS', rs.peakDps),
        p10MetricRow('Sustainable DPS', rs.sustainableDps),
        p10MetricRow('Time to OOM (no flask)', rs.timeToOomNoFlask, 's'),
        p10MetricRow('Time to OOM (boss flasks)', rs.timeToOomWithFlasks, 's'),
        p10MetricRow('Mana duty cycle', rs.manaDutyCycle),
        p10MetricRow('Mana cost / recovery', rs.manaCost, '/s'),
        p10MetricRow('Mana recovery / sec', rs.manaRecovery, '/s'),
        p10MetricRow('Net Mana rate', rs.netManaRate, '/s'),
        p10MetricRow('Boss Mana flask reserve', rs.bossManaReserve))),
      h('table', { class: 'kv stats' }, h('tbody', null,
        p10MetricRow('Remnant pickup efficiency', rem.pickupEfficiency),
        p10MetricRow('Remnant potency multiplier', rem.potencyMultiplier, '×'),
        p10MetricRow('Mana Remnants recovery', rem.manaRecovery, '/s'),
        p10MetricRow('Life Remnants recovery', rem.lifeRecovery, '/s'),
        p10MetricRow('Kalguuran Ward recovery', rem.wardRecovery, '/s'),
        p10MetricRow('Mana overflow cap', rem.manaOverflow),
        p10MetricRow('Ward overflow cap', rem.wardOverflow),
        p10MetricRow('ES overflow cap', rem.esOverflow)))));

  const cardGeo = section('HitGeometry, Flammability & Light Stun / Poise',
    h('div', { class: 'row' },
      gm.shotgunMode ? badge(`shotgun: ${gm.shotgunMode}`, 'info') : null,
      gm.flameWallPassThrough ? badge('Flame Wall pass-through', 'ok') : null,
      gm.bellEchoActive ? badge('Tempest Bell echo', 'ok') : null,
      gm.lightStun.meleeBonus ? badge('Melee Stun Bonus', 'info') : null,
      gm.lightStun.physicalBonus ? badge('Physical Stun Bonus', 'info') : null),
    h('div', { class: 'split' },
      h('table', { class: 'kv stats' }, h('tbody', null,
        p10MetricRow('Hits / use (Single Boss)', gm.hitsSingleBoss),
        p10MetricRow('Hits / use (Pack Clear)', gm.hitsPackClear),
        p10MetricRow('Hits / use (Scenario)', gm.hitsScenario),
        p10MetricRow('Single Boss DPS', gm.singleBossDps),
        p10MetricRow('Pack Clear DPS', gm.packClearDps),
        p10MetricRow('Scenario DPS', gm.scenarioDps),
        p10MetricRow('Projectiles / Fork / Chain', gm.projCount),
        p10MetricRow('AoE radius', gm.aoeRadius, 'm'))),
      h('table', { class: 'kv stats' }, h('tbody', null,
        p10MetricRow('Per-hit Flammability', gm.flammability.perHit, '%'),
        p10MetricRow('Rolling window', gm.flammability.window, 's'),
        p10MetricRow('Steady Flammability', gm.flammability.steadyState, '%'),
        p10MetricRow('Time to Ignite', gm.flammability.timeToIgnite, 's'),
        p10MetricRow('Ignite uptime', gm.flammability.uptime),
        p10MetricRow('Light Stun chance (effective)', gm.lightStun.effectiveChance, '%'),
        p10MetricRow('Light Stun duration', gm.lightStun.durationMs, 'ms'),
        p10MetricRow('Applied Chill slow', gm.chillSlow, '%'),
        p10MetricRow('Shock magnitude / uptime', gm.shockMag, '%')))),
    h('table', { class: 'grid stats' },
      h('thead', null, h('tr', null, ['poise cycle', 'buildup / hit', '1st proc', 'repeat cycle', 'uptime'].map((c) => h('th', null, c)))),
      h('tbody', null, gm.poiseCycles.map((cyc) => h('tr', null,
        h('td', null, cyc.label), p10NumCell(cyc.perHit, '%'), p10NumCell(cyc.firstProcTime, 's'),
        p10NumCell(cyc.repeatCycleTime, 's'), p10NumCell(cyc.uptime))))));

  out.push(cardRes, cardGeo);
  return out;
}

// @spec CAP-13#5
function encVS() {
  if (!S.enc) S.enc = { query: '', status: '', category: '', result: null, loading: false, error: null, trapText: '', trapResult: null, trapLoading: false, topics: new Map(), openTopic: '' };
  return S.enc;
}

/** Query the offline PoE2 Encyclopedia through the SDK. */
// @spec CAP-13#5, CAP-11#7.2
async function runEncyclopediaSearch() {
  const ev = encVS();
  ev.loading = true;
  ev.error = null;
  UI.render();
  try {
    ev.result = await S.client.encyclopedia(encyclopediaQueryParams(ev));
  } catch (e) {
    if (e?.code === 'transport') onLost(e.message);
    ev.error = e;
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', 'encyclopedia', e?.message ?? String(e), e?.data);
  } finally {
    ev.loading = false;
    UI.render();
  }
}

/** Load a full Encyclopedia topic card (with `poe2_formula`, `poe1_difference`, `sources`). */
// @spec CAP-13#5, CAP-11#7.2
async function loadEncyclopediaTopic(id) {
  const ev = encVS();
  ev.openTopic = ev.openTopic === id ? '' : id;
  if (ev.openTopic && !ev.topics.has(id)) {
    try {
      const r = await S.client.encyclopedia({ topic: id });
      if (r?.entry) ev.topics.set(id, r.entry);
    } catch (e) {
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `encyclopedia:${id}`, e?.message ?? String(e));
    }
  }
  UI.render();
}

/** Run the PoE1 Trap Checker (`client.checkTrap`). */
// @spec CAP-13#5, CAP-11#7.2
async function runTrapCheck() {
  const ev = encVS();
  const text = ev.trapText.trim();
  if (!text) return;
  ev.trapLoading = true;
  UI.render();
  try {
    ev.trapResult = await S.client.checkTrap(text);
  } catch (e) {
    if (e?.code === 'transport') onLost(e.message);
    uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', 'encyclopedia:check_trap', e?.message ?? String(e), e?.data);
  } finally {
    ev.trapLoading = false;
    UI.render();
  }
}

/** Jump from an Encyclopedia engine stat chip straight to the Provenance Breakdown panel when available. */
// @spec CAP-13#5
function openEngineStat(stat) {
  const tab = S.tabs[S.active];
  if (!tab || panelState(PANELS.find((p) => p.id === 'breakdown'), S.caps).state !== 'ready') return;
  const bd = bdState(tab);
  bd.choice = stat;
  bd.tried = '';
  S.panel = 'breakdown';
  UI.render();
}

/** Panel 2: PoE2 Encyclopedia (search, status/category filter, PoE1 Trap checker, [PoE2 0.5.5] citations). */
// @spec CAP-13#5, CAP-13#6.7, CAP-11#7.2
export function viewEncyclopedia() {
  const ev = encVS();
  const ready = S.conn === 'ready';
  if (!ev.result && !ev.loading && !ev.error && ready) {
    ev.loading = true;
    queueMicrotask(() => runEncyclopediaSearch());
  }
  const bdReady = !!S.tabs[S.active] && panelState(PANELS.find((p) => p.id === 'breakdown'), S.caps).state === 'ready';
  const statChips = (stats) => stats.map((st) => (bdReady
    ? h('button', { class: 'src-link', title: `inspect ${st} in Provenance breakdown`, onclick: () => openEngineStat(st) }, st)
    : badge(st, 'info')));

  const searchBar = h('div', { class: 'row enc-controls' },
    h('input', { type: 'search', placeholder: 'Search PoE2 0.5.5 mechanics (e.g. ward, flammability, chaos, remnants)…', value: ev.query,
      oninput: (e) => { ev.query = e.target.value; },
      onkeydown: (e) => { if (e.key === 'Enter') runEncyclopediaSearch(); } }),
    h('label', null, 'category ', h('select', { onchange: (e) => { ev.category = e.target.value; runEncyclopediaSearch(); } },
      ENCYCLOPEDIA_CATEGORIES.map((c) => h('option', { value: c, selected: ev.category === c }, c || 'all')))),
    h('button', { disabled: !ready || ev.loading, onclick: () => runEncyclopediaSearch() }, ev.loading ? 'Searching…' : 'Search'));

  const statusChips = h('div', { class: 'row' },
    h('span', { class: 'muted' }, 'Status:'),
    ENCYCLOPEDIA_STATUS_FILTERS.map(([val, label]) => h('button', {
      class: `chip tag${ev.status === val ? ' active' : ''}`, 'data-status': val || 'all',
      onclick: () => { ev.status = val; runEncyclopediaSearch(); },
    }, label)));

  const trapBar = section('Check PoE1 Trap',
    h('div', { class: 'row enc-trap' },
      h('input', { type: 'text', placeholder: 'Paste a PoE1 assumption (e.g. "Cap 100% Spell Suppression" or "All chaos damage bypasses Energy Shield")…', value: ev.trapText,
        oninput: (e) => { ev.trapText = e.target.value; },
        onkeydown: (e) => { if (e.key === 'Enter') runTrapCheck(); } }),
      h('button', { disabled: !ready || ev.trapLoading || !ev.trapText.trim(), onclick: () => runTrapCheck() }, ev.trapLoading ? 'Checking…' : 'Check Trap')),
    ev.trapResult ? (() => {
      const tv = trapCheckView(ev.trapResult);
      if (tv.ok) return h('p', null, badge(`OK · No PoE1 traps detected [PoE2 ${tv.patch}]`, 'ok'));
      return h('div', { class: 'enc-traps' }, tv.traps.map((t) => h('div', { class: 'card untrusted' },
        h('div', { class: 'row' }, badge(t.badge.text, t.badge.kind), h('strong', null, t.title), badge(`matched: ${t.matched}`, 'warn')),
        t.claim ? h('p', { class: 'muted' }, 'False claim: ', h('code', null, t.claim)) : null,
        h('p', null, t.correction),
        h('div', { class: 'row' }, t.citations.map((c) => badge(c, 'info')), statChips(t.engineStats)))));
    })() : h('p', { class: 'muted' }, 'Checks claims and mechanic names against PoE2 0.5.5 rules and flags PoE1-only traps with patch-stamped citations.'));

  const hv = encyclopediaHitsView(ev.result);
  const results = section(`Mechanics entries (${hv.rows.length} of ${hv.total} · PoE2 ${hv.patch})`,
    ev.error ? h('p', null, badge(`rpc.${ev.error.code ?? 'error'}`, 'bad'), ' ', ev.error.message) : null,
    hv.rows.length ? h('div', { class: 'enc-list' }, hv.rows.map((r) => {
      const detail = ev.openTopic === r.id ? ev.topics.get(r.id) : null;
      return h('article', { class: 'card enc-entry', 'data-topic': r.id },
        h('div', { class: 'row' },
          h('strong', null, r.title),
          badge(r.badge.text, r.badge.kind),
          r.category ? badge(r.category, 'info') : null,
          badge(`[PoE2 ${r.patch}]`, 'info'),
          h('button', { class: 'src-link', onclick: () => loadEncyclopediaTopic(r.id) }, ev.openTopic === r.id ? 'Hide details' : 'Formula & PoE1 diff')),
        h('p', null, r.summary),
        h('div', { class: 'row' },
          r.citations.map((c) => h('span', { class: 'muted small' }, c)),
          statChips(r.engineStats)),
        detail ? h('div', { class: 'enc-detail' },
          detail.poe2_formula ? h('p', null, h('strong', null, 'PoE2 formula: '), h('code', null, detail.poe2_formula)) : null,
          detail.poe1_difference ? h('p', null, h('strong', null, 'vs PoE1: '), detail.poe1_difference) : null,
          Array.isArray(detail.sources) && detail.sources.length ? h('p', { class: 'muted small' }, detail.sources.map((s) => `[PoE2 ${detail.patch ?? r.patch}] ${s}`).join(' · ')) : null) : null);
    })) : h('p', { class: 'muted' }, ev.loading ? 'Loading encyclopedia…' : 'No matching mechanics entries.'));

  return [section('PoE2 Encyclopedia', searchBar, statusChips), trapBar, results];
}

// @spec CAP-13#5
function authVS(tab) {
  if (!tab.auth) {
    const main = Array.isArray(tab.groups?.groups) ? tab.groups.groups.find((g) => g.main)?.index : 1;
    tab.auth = {
      slot: 'Helmet', slotManual: false, itemText: '',
      group: main ?? 1, supportGem: '', gemName: '', gemLevel: '20', gemQuality: '20', gemEnabled: true,
      customMod: '', configKey: '', configVal: 'true',
      exportOut: null, exportCopied: false,
    };
  }
  return tab.auth;
}

/** One-click export from the Build Authoring panel (`.build`, share code, or XML) for the active session revision. */
// @spec CAP-13#5, CAP-13#6.4
async function authoringExport(tab, format) {
  const au = authVS(tab);
  await guarded(`export ${format}`, async () => {
    const p = exportParams(format, tab.build_id, tab.session, tab.session?.revision);
    const r = await S.client.exportBuild(p);
    record(tab, 'export', r);
    const text = exportPayload(r);
    const name = exportFileName(tab.label, format, tab.session?.revision ?? null);
    au.exportOut = { format, text, name, revision: tab.session?.revision ?? null };
    au.exportCopied = false;
  });
}

/** Panel 3: Interactive Build Authoring Drawer / Panel over CAP-11 Edit Sessions. */
// @spec CAP-13#5, CAP-13#6.4, CAP-13#6.7
export function viewAuthoring() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Build authoring', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const au = authVS(tab);
  const ready = S.conn === 'ready';
  const sess = tab.session;
  const committed = !!(sess?.committed && sess.committed.revision === sess.revision);
  const groups = Array.isArray(tab.groups?.groups) ? tab.groups.groups : [];
  const expFormats = authoringExportFormats(S.caps);

  const toolbar = h('div', { class: 'row authoring-bar' },
    sess ? [badge(`session ${sess.id}`, 'info'), h('span', { class: 'chip rev' }, 'revision ', h('strong', null, fmtNum(sess.revision)))]
      : badge('no active session (opens on first edit)', 'info'),
    h('button', { disabled: !ready || !canUndo(sess), title: 'Ctrl+Z', onclick: () => sessionStep(tab, 'undo') }, 'Undo'),
    h('button', { disabled: !ready || !canRedo(sess), title: 'Ctrl+Y', onclick: () => sessionStep(tab, 'redo') }, 'Redo'),
    h('button', { disabled: !ready || !sess || committed, onclick: () => sessionCommitFor(tab) }, 'Commit'),
    expFormats.map((fmt) => h('button', { disabled: !ready, 'data-export': fmt, onclick: () => authoringExport(tab, fmt) },
      fmt === 'build' ? 'Export .build' : fmt === 'code' ? 'Export share code' : 'Export XML')));

  const clipInfo = au.itemText.trim() ? parseClipboardItem(au.itemText) : null;
  const itemCard = h('section', { class: 'card authoring-card' },
    h('h2', null, 'Items (replace_item)'),
    h('div', { class: 'row' },
      h('label', null, 'Slot ', h('select', { onchange: (e) => { au.slot = e.target.value; au.slotManual = true; UI.render(); } },
        AUTHORING_SLOTS.map((sl) => h('option', { value: sl, selected: au.slot === sl }, sl)))),
      h('button', { disabled: !ready, onclick: async () => {
        try {
          const text = await navigator.clipboard.readText();
          if (text.trim()) {
            au.itemText = text;
            const det = parseClipboardItem(text).slot;
            if (det && !au.slotManual) au.slot = det;
            UI.render();
          }
        } catch (e) { uiDiag('ui.clipboard_unavailable', 'info', `${tab.label}:authoring`, `clipboard read refused (${e?.message ?? e})`); UI.render(); }
      } }, 'Paste clipboard'),
      clipInfo?.slot ? badge(`detected: ${clipInfo.slot}`, 'ok') : null),
    h('textarea', { rows: 6, spellcheck: 'false', placeholder: 'Paste PoE2 Ctrl+C / Ctrl+Alt+C item text or plain item mods…',
      oninput: (e) => { au.itemText = e.target.value; },
      onpaste: (e) => { const el = e.target; setTimeout(() => { au.itemText = el.value; const det = parseClipboardItem(el.value).slot; if (det && !au.slotManual) au.slot = det; UI.render(); }, 0); } }, au.itemText),
    h('div', { class: 'row' },
      h('button', { disabled: !ready || !au.itemText.trim(), onclick: async () => {
        const edit = buildAuthoringEdit('item', { slot: au.slot, slotManual: au.slotManual, item: au.itemText });
        if (edit) await sessionEdit(tab, [edit], `replace_item ${edit.slot}`);
      } }, 'Apply item')));

  const gemCard = h('section', { class: 'card authoring-card' },
    h('h2', null, 'Gems & Supports'),
    h('div', { class: 'row' },
      h('label', null, 'Group ', h('select', { onchange: (e) => { au.group = Number(e.target.value); UI.render(); } },
        (groups.length ? groups : [{ index: 1, label: 'Group 1' }]).map((g) => h('option', { value: String(g.index), selected: au.group === g.index }, `#${g.index} ${g.label ?? ''}`)))),
      h('button', { disabled: !ready, onclick: async () => {
        const edit = buildAuthoringEdit('set_main', { group: au.group });
        if (edit) await sessionEdit(tab, [edit], `set_main #${au.group}`);
      } }, 'Set main group')),
    h('div', { class: 'row' },
      h('input', { type: 'text', placeholder: 'Support gem name (e.g. Elemental Focus)', value: au.supportGem, oninput: (e) => { au.supportGem = e.target.value; } }),
      h('button', { disabled: !ready || !au.supportGem.trim(), onclick: async () => {
        const edit = buildAuthoringEdit('add_support', { group: au.group, gem: au.supportGem });
        if (edit) { await sessionEdit(tab, [edit], `add_support ${edit.gem}`); au.supportGem = ''; UI.render(); }
      } }, 'Add support')),
    h('div', { class: 'row' },
      h('input', { type: 'text', placeholder: 'Gem name (optional)', value: au.gemName, size: 14, oninput: (e) => { au.gemName = e.target.value; } }),
      h('label', null, 'Lvl ', h('input', { type: 'number', min: '1', max: '40', value: au.gemLevel, size: 3, oninput: (e) => { au.gemLevel = e.target.value; } })),
      h('label', null, 'Qual ', h('input', { type: 'number', min: '0', max: '30', value: au.gemQuality, size: 3, oninput: (e) => { au.gemQuality = e.target.value; } })),
      h('label', null, h('input', { type: 'checkbox', checked: au.gemEnabled, onchange: (e) => { au.gemEnabled = e.target.checked; } }), ' enabled'),
      h('button', { disabled: !ready, onclick: async () => {
        const edit = buildAuthoringEdit('set_gem', { group: au.group, gem: au.gemName, level: au.gemLevel, quality: au.gemQuality, enabled: au.gemEnabled });
        if (edit) await sessionEdit(tab, [edit], `set_gem #${au.group}`);
      } }, 'Apply gem')));

  const customCard = h('section', { class: 'card authoring-card' },
    h('h2', null, 'Custom Modifiers (add_custom_mod)'),
    h('div', { class: 'row' },
      h('input', { type: 'text', placeholder: 'e.g. +50 to maximum Life or 20% increased Spell Damage', value: au.customMod, oninput: (e) => { au.customMod = e.target.value; } }),
      h('button', { disabled: !ready || !au.customMod.trim(), onclick: async () => {
        const edit = buildAuthoringEdit('custom_mod', { text: au.customMod });
        if (edit) { await sessionEdit(tab, [edit], `add_custom_mod`); au.customMod = ''; UI.render(); }
      } }, 'Add custom mod')),
    h('p', { class: 'muted small' }, 'Applies a custom modifier line to the active edit session so DPS / EHP / Realism re-evaluate immediately.'));

  const schemaOpts = Array.isArray(S.configSchema?.options) ? S.configSchema.options : [];
  const configCard = h('section', { class: 'card authoring-card' },
    h('h2', null, 'Config Options (set_config)'),
    h('div', { class: 'row' },
      schemaOpts.length ? h('select', { onchange: (e) => { if (e.target.value) { au.configKey = e.target.value; UI.render(); } } },
        h('option', { value: '' }, 'pick schema option…'),
        schemaOpts.map((o) => h('option', { value: o.var, selected: au.configKey === o.var }, `${o.var}${o.label ? ` — ${o.label}` : ''}`))) : null,
      h('input', { type: 'text', placeholder: 'config var (e.g. enemyIsBoss)', value: au.configKey, oninput: (e) => { au.configKey = e.target.value; } }),
      h('input', { type: 'text', placeholder: 'value (true / false / number / text)', value: au.configVal, size: 14, oninput: (e) => { au.configVal = e.target.value; } }),
      h('button', { disabled: !ready || !au.configKey.trim(), onclick: async () => {
        const edit = buildAuthoringEdit('config', { key: au.configKey, value: au.configVal });
        if (edit) await sessionEdit(tab, [edit], `set_config ${au.configKey}`);
      } }, 'Apply config')));

  const expTa = au.exportOut ? h('textarea', { class: 'export-text', rows: 6, readonly: true }, au.exportOut.text) : null;
  const exportCard = au.exportOut ? section(`Exported ${au.exportOut.format} (${au.exportOut.name})`,
    h('div', { class: 'row' },
      h('button', { onclick: async () => { au.exportCopied = await copyText(au.exportOut.text, expTa); UI.render(); } }, 'Copy'),
      h('button', { onclick: () => downloadText(au.exportOut.text, au.exportOut.name, au.exportOut.format) }, `Download ${au.exportOut.name}`),
      au.exportCopied ? badge('copied', 'ok') : null,
      badge(`${au.exportOut.text.length} chars`, 'info')),
    expTa) : null;

  const recent = sess ? section(`Session history (${sess.history.length} revisions)`,
    h('table', { class: 'grid history' },
      h('thead', null, h('tr', null, ['rev', 'edits', 'summary_delta'].map((c) => h('th', null, c)))),
      h('tbody', null, historyRows(sess).map((r) => h('tr', { class: r.current ? 'current' : null },
        h('td', null, fmtNum(r.revision), r.current ? [' ', badge('current', 'ok')] : null),
        h('td', null, r.edits.length ? r.edits.map((e) => h('div', null, h('code', null, e))) : h('span', { class: 'muted' }, 'session opened')),
        h('td', null, deltaList(r.deltas))))))) : null;

  return [
    section(`Build authoring — ${tab.label}`, toolbar,
      h('p', { class: 'muted' }, 'All authoring edits run through CAP-11 edit sessions (Undo / Redo / Commit) and never mutate the committed build until Commit.')),
    h('div', { class: 'authoring-grid' }, itemCard, gemCard, customCard, configCard),
    exportCard,
    recent,
  ];
}

// @spec CAP-13#5
function comboVS(tab) {
  if (!tab.combo) {
    const main = Array.isArray(tab.groups?.groups) ? tab.groups.groups.find((g) => g.main)?.index : 1;
    tab.combo = {
      apl: '', result: undefined, tried: '', loading: false, error: null,
      optStat: 'CombinedDPS', optGroup: main ?? 1, optBudget: 3, optResult: undefined, optLoading: false, optError: null,
    };
  }
  return tab.combo;
}

/** Run Auto-Combo or custom APL evaluation through `client.combo`. */
// @spec CAP-13#5, CAP-11#7.2
async function runComboEval(tab, useApl) {
  const cv = comboVS(tab);
  cv.loading = true;
  cv.error = null;
  cv.tried = `${currentSnapshot(tab)}|${useApl ? cv.apl : 'auto'}`;
  UI.render();
  try {
    const params = { ...sessionReadParams(tab.build_id, tab.session), ...(useApl && cv.apl.trim() ? { apl: cv.apl.trim() } : {}) };
    const r = await S.client.combo(params);
    cv.result = r;
    const aplText = typeof r?.apl_text === 'string' ? r.apl_text : (typeof r?.apl === 'string' ? r.apl : '');
    if (!cv.apl && aplText) cv.apl = aplText;
    record(tab, 'combo', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      cv.error = e;
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:combo`, e?.message ?? String(e), e?.data);
    }
  } finally {
    cv.loading = false;
    UI.render();
  }
}

/** Run 5-Link support optimizer or K-Point passive respec optimizer through `client.optimize`. */
// @spec CAP-13#5, CAP-11#7.2
async function runOptimizer(tab, kind) {
  const cv = comboVS(tab);
  cv.optLoading = true;
  cv.optError = null;
  UI.render();
  try {
    const params = {
      ...sessionReadParams(tab.build_id, tab.session),
      kind,
      stat: cv.optStat,
      ...(kind === 'links' ? { group: cv.optGroup } : { points: cv.optBudget }),
    };
    const r = await S.client.optimize(params);
    cv.optResult = r;
    record(tab, 'optimize', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      cv.optError = e;
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:optimize`, e?.message ?? String(e), e?.data);
    }
  } finally {
    cv.optLoading = false;
    UI.render();
  }
}

/** Panel 4: Combo / APL & Optimizer (gracefully capability-gated on `combo` and `optimize`). */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.4, CAP-13#6.7
export function viewCombo() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Combo / APL & Optimizer', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const cv = comboVS(tab);
  const ready = S.conn === 'ready';
  const comboSt = comboMethodState(S.caps);
  const optSt = optimizeMethodState(S.caps);
  const canApply = ready && editSessionState(S.caps).state === 'ready';
  const groups = Array.isArray(tab.groups?.groups) ? tab.groups.groups : [];
  const out = [];

  if (comboSt.state !== 'ready') {
    out.push(section('Auto-Combo & APL', badge(unavailableLabel(comboSt), 'warn'),
      h('p', { class: 'muted' }, 'Combo / APL evaluation lights up automatically when the server advertises the "combo" method.')));
  } else {
    const fresh = cv.result && isCurrentResult(cv.result, currentSnapshot(tab)) ? comboView(cv.result) : null;
    out.push(section(`Auto-Combo & APL — ${tab.label}`,
      h('div', { class: 'row' },
        h('button', { disabled: !ready || cv.loading, onclick: () => runComboEval(tab, false) }, cv.loading ? 'Evaluating…' : 'Run Auto-Combo'),
        h('button', { disabled: !ready || cv.loading || !cv.apl.trim(), onclick: () => runComboEval(tab, true) }, 'Run custom APL'),
        tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : badge('committed build', 'info')),
      h('textarea', { rows: 4, spellcheck: 'false', placeholder: 'Custom APL (one action per line, e.g. "cast Flame Wall if !buff.flame_wall")…',
        oninput: (e) => { cv.apl = e.target.value; } }, cv.apl),
      cv.error ? h('p', null, badge(`rpc.${cv.error.code ?? 'error'}`, 'bad'), ' ', cv.error.message) : null,
      fresh ? [
        h('div', { class: 'row' },
          badge(`mode: ${fresh.mode}`, 'info'),
          h('span', { class: 'chip' }, 'Sustained DPS ', h('strong', { class: 'num', title: fresh.sustainedDps.title || null }, fresh.sustainedDps.text)),
          h('span', { class: 'chip' }, 'Burst DPS ', h('strong', { class: 'num', title: fresh.burstDps.title || null }, fresh.burstDps.text)),
          h('span', { class: 'chip' }, 'Window ', h('strong', { class: 'num', title: fresh.duration.title || null }, fresh.duration.text), 's')),
        h('h3', null, 'Producer → Consumer Interaction Graph'),
        fresh.edges.length ? h('table', { class: 'grid combo-graph' },
          h('thead', null, h('tr', null, ['producer', 'consumer', 'resource', 'effect', 'uptime'].map((c) => h('th', null, c)))),
          h('tbody', null, fresh.edges.map((e) => h('tr', null,
            h('td', null, h('strong', null, e.producer)), h('td', null, h('strong', null, e.consumer)),
            h('td', null, badge(e.resource, 'info')), h('td', null, e.effect), p10NumCell(e.uptime, e.uptimeSuffix ?? '%')))))
          : h('p', { class: 'muted' }, 'No producer → consumer edges detected.'),
        h('h3', null, 'Per-Skill Combo Attribution'),
        fresh.attribution.length ? h('table', { class: 'grid combo-attr' },
          h('thead', null, h('tr', null, ['skill', 'role', 'direct DPS', 'enabled DPS', 'total contribution', 'action share', 'casts/s'].map((c) => h('th', null, c)))),
          h('tbody', null, fresh.attribution.map((a) => h('tr', null,
            h('td', null, h('strong', null, a.skill)), h('td', null, a.role ? badge(a.role, a.role === 'consumer' ? 'ok' : 'info') : '—'),
            p10NumCell(a.directDps), p10NumCell(a.enabledDps), p10NumCell(a.totalContribution), p10NumCell(a.actionShare, a.actionShareSuffix ?? '%'), p10NumCell(a.castsPerSec)))))
          : h('p', { class: 'muted' }, 'No skill attribution rows.'),
      ] : h('p', { class: 'muted' }, 'Click "Run Auto-Combo" to discover Producer → Consumer synergies, or enter a custom APL and click "Run custom APL".')));
  }

  if (optSt.state !== 'ready') {
    out.push(section('5-Link & K-Point Respec Optimizer', badge(unavailableLabel(optSt), 'warn'),
      h('p', { class: 'muted' }, 'Optimizer actions light up automatically when the server advertises the "optimize" method.')));
  } else {
    const ov = cv.optResult && isCurrentResult(cv.optResult, currentSnapshot(tab)) ? optimizerView(cv.optResult) : null;
    out.push(section('5-Link & K-Point Respec Optimizer',
      h('div', { class: 'row opt-controls' },
        h('label', null, 'stat ', h('select', { onchange: (e) => { cv.optStat = e.target.value; } },
          OPTIMIZER_STATS.map((st) => h('option', { value: st, selected: cv.optStat === st }, st)))),
        h('label', null, 'group ', h('select', { onchange: (e) => { cv.optGroup = Number(e.target.value); } },
          (groups.length ? groups : [{ index: 1, label: 'Group 1' }]).map((g) => h('option', { value: String(g.index), selected: cv.optGroup === g.index }, `#${g.index} ${g.label ?? ''}`)))),
        h('label', null, 'respec budget ', h('input', { type: 'number', min: '1', max: '20', step: '1', value: String(cv.optBudget),
          onchange: (e) => { const n = Number(e.target.value); cv.optBudget = Number.isInteger(n) && n >= 1 ? n : 3; } })),
        h('button', { disabled: !ready || cv.optLoading, onclick: () => runOptimizer(tab, 'links') }, 'Optimize 5-Link'),
        h('button', { disabled: !ready || cv.optLoading, onclick: () => runOptimizer(tab, 'respec') }, 'Optimize K-Point Respec')),
      cv.optError ? h('p', null, badge(`rpc.${cv.optError.code ?? 'error'}`, 'bad'), ' ', cv.optError.message) : null,
      ov ? [
        h('div', { class: 'row' },
          badge(`kind: ${ov.kind}`, 'info'),
          ov.stat ? badge(`stat: ${ov.stat}`, 'info') : null,
          h('span', { class: 'chip' }, 'candidates ', h('strong', { class: 'num' }, ov.candidates.text)),
          h('span', { class: 'chip' }, 'evals ', h('strong', { class: 'num' }, ov.evals.text))),
        ov.rows.length ? h('table', { class: 'grid optimizer' },
          h('thead', null, h('tr', null, ['rank', 'recommendation', 'delta', '%', 'points', 'red flags', ''].map((c) => h('th', null, c)))),
          h('tbody', null, ov.rows.map((r) => h('tr', { 'data-opt': r.id },
            p10NumCell(r.rank),
            h('td', null, h('strong', null, r.label), r.summary ? h('div', { class: 'muted small' }, r.summary) : null),
            p10NumCell(r.value), p10NumCell(r.pct, '%'), p10NumCell(r.pointsChanged),
            h('td', null, redFlagBadges(r.flags)),
            h('td', null, h('button', { disabled: !canApply || !r.edits.length, title: canApply ? 'apply edits to edit session' : unavailableLabel(editSessionState(S.caps)),
              onclick: () => sessionEdit(tab, r.edits, `optimize ${r.label}`) }, 'Apply to Session'))))))
          : h('p', { class: 'muted' }, 'No optimizer recommendations.'),
      ] : h('p', { class: 'muted' }, 'Run the 5-Link support optimizer or K-Point passive respec optimizer and apply any ranked result straight to your edit session.')));
  }

  return out;
}
