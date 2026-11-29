// pob2 UI · M1 summary/items & M2 preset evaluation, skills, config, breakdown, history & export views.

import { makeEdit } from '../../sdk/ts/src/index.js';
import { PANELS, fmtNum, panelState, rowIsUntrustworthy, unavailableLabel, untrustworthySubjects } from './format.js';
import { parseStatusClass } from './tree.js';
import { BREAKDOWN_ACTORS, BREAKDOWN_STATS, EXPORT_FORMATS, PRESET_BAR, SUMMARY_CARDS, breakdownFlat, breakdownView, canRedo, canUndo, configRows, diffView, errorDiagnostics, exportFileName, fullDpsRoute, fullDpsView, historyRows, infernalLegionBinding, inspectSections, isCurrentResult, itemLines, methodState, minionHeader, minionTitle, parseStatChoice, presetCompare, presetSummary, runExport, runesFor, sessionReadParams, skillGroupRows, summaryBindings } from './calcs.js';
import { exportFormatOptions } from './sweeps.js';
import { S, UI, badge, bdState, cell, closeSession, committedSnapshot, copyText, currentSnapshot, deltaList, diagTable, downloadText, focusSource, guarded, h, isFocused, kvTable, onLost, openSessionFor, ownSnapshot, record, refreshTab, section, sessionCommitFor, sessionDiffFor, sessionEdit, sessionPart, sessionStep, tabDiags, toggleFullDps, trustBadge, uiDiag, unavailableChip, wsBadge } from './render_core.js';

// ---------------------------------------------------------------------------
// M1 views: pools & defences summary, items & runes
// ---------------------------------------------------------------------------

// @spec CAP-13#5, CAP-11#6.4
async function loadSummary(tab) {
  try {
    const r = await S.client.summary(sessionReadParams(tab.build_id, tab.session));
    tab.summary = r;
    delete tab.errors.summary;
    record(tab, 'summary', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      tab.errors.summary = e;
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:summary`, e?.message ?? String(e));
    }
  } finally {
    tab.summaryLoading = false;
    UI.render();
  }
}

// @spec CAP-13#6.5
function unparsedBadge(n) {
  if (typeof n !== 'number') return null;
  return n > 0 ? badge(`${n} unparsed line${n > 1 ? 's' : ''}`, 'warn') : badge('0 unparsed lines', 'ok');
}

/** One stat card: a `<th>label</th><td>fmtNum(field)</td>` row per binding (values verbatim). */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.5
function statCard(title, rows, untrusted, nonFinite) {
  if (!rows.length) return null;
  return h('section', { class: `card stat-card${untrusted ? ' untrusted' : ''}` }, h('h2', null, title),
    h('table', { class: 'kv stats' }, h('tbody', null, rows.map((b) => h('tr', { 'data-field': b.field },
      h('th', null, b.label),
      h('td', { class: 'num', title: b.title || null }, b.text, b.unit && typeof b.raw === 'number' ? h('span', { class: 'unit' }, b.unit) : null,
        b.raw === null ? [' ', badge('output.non_finite', 'warn')] : null,
        nonFinite.has(b.field) || nonFinite.has(b.field.split('.')[1]) ? [' ', badge('non-finite', 'warn')] : null))))));
}

/** Minion / Spectre section: verbatim header (name, type, level) over the minion stat cards; null without a minion. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7
function minionSection(s, minionCards) {
  const hd = minionHeader(s);
  if (!hd) return null;
  return section(`Minion / Spectre — ${minionTitle(hd)}`,
    h('div', { class: 'row minion-head' },
      hd.name ? h('strong', { 'data-field': 'minion.MinionName' }, hd.name) : null,
      hd.type ? [' ', h('code', { 'data-field': hd.typeField }, hd.type)] : null,
      hd.level ? [' ', badge('level', 'info'), ' ', h('span', { class: 'num', 'data-field': hd.level.field, title: hd.level.title || null }, hd.level.text)] : null),
    minionCards.length ? h('div', { class: 'stat-grid' }, minionCards) : h('p', { class: 'muted' }, 'The engine reported no minion stats.'));
}

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.5, CAP-13#10.2
export function viewSummary() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('DPS & defence summary', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  if (tab.summary === undefined && !tab.summaryLoading && !tab.errors.summary && S.conn === 'ready') {
    tab.summaryLoading = true;
    queueMicrotask(() => loadSummary(tab));
  }
  const preset = tab.preset ?? 'saved';
  const shown = presetSummary(tab.summary, tab.evals?.by, preset, currentSnapshot(tab));
  const s = shown ?? (preset === 'saved' ? undefined : tab.summary);
  const showingPreset = !!shown && preset !== 'saved';
  const evalKey = `${currentSnapshot(tab)}|${preset}`;
  if (preset !== 'saved' && !shown && tab.summary && tab.evalTried !== evalKey && S.conn === 'ready' && S.client?.supports('evaluate')) {
    tab.evalTried = evalKey; // once per (snapshot, preset): a failing evaluate never loops
    queueMicrotask(async () => { await loadEvaluation(tab, preset); UI.render(); });
  }
  const refresh = h('button', { disabled: S.conn !== 'ready' || tab.summaryLoading, onclick: () => { tab.summaryLoading = true; tab.evals = null; loadSummary(tab); UI.render(); } }, 'Refresh');
  if (!s) {
    return [section(`DPS & defence summary — ${tab.label}`, tab.errors.summary
      ? h('p', null, badge(`rpc.${tab.errors.summary.code ?? 'error'}`, 'bad'), ' ', tab.errors.summary.message, ' ', refresh)
      : h('p', { class: 'muted' }, S.conn === 'ready' ? 'Loading summary…' : `Not loaded (${S.conn}).`))];
  }
  const errs = errorDiagnostics(s);
  const nonFinite = new Set((s.diagnostics ?? []).filter((d) => d.code === 'output.non_finite').map((d) => String(d.subject)));
  const head = section(`DPS & defence summary — ${tab.label}`,
    h('div', { class: 'row' }, errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : badge('no error diagnostics', 'ok'),
      unparsedBadge(s.unparsed_count), s.config?.preset ? badge(`preset ${s.config.preset}`, 'info') : badge('saved config', 'info'),
      showingPreset ? badge('evaluate (per query, not committed)', 'info') : preset !== 'saved' ? badge(`showing saved: ${preset} not evaluated`, 'warn') : null,
      s.config?.context_hash ? h('code', null, `context_hash ${s.config.context_hash}`) : null,
      tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)} (not committed)`, 'warn') : null,
      Array.isArray(s.unsupported_hooks) && s.unsupported_hooks.length ? badge(`${s.unsupported_hooks.length} unsupported hooks`, 'warn') : null, refresh),
    s.build ? kvTable(s.build, ['class', 'ascendancy', 'level', 'treeVersion', 'mainSkill', 'mainSocketGroup', 'allocatedNodes']) : null,
    h('p', { class: 'muted' }, 'Engine values verbatim; floats rounded half-even for display, hover a value for all 17 significant digits.'));
  const bindings = summaryBindings(s);
  const cards = (actor) => SUMMARY_CARDS.filter((card) => card.actor === actor)
    .map((card) => statCard(card.title, bindings.filter((b) => b.card === card.title), errs.length > 0, nonFinite)).filter(Boolean);
  const out = [head, presetBar(tab), h('div', { class: 'stat-grid' }, cards('player'))];
  const minion = minionSection(s, cards('minion'));
  if (minion) out.push(minion);
  const il = infernalLegionBinding(s);
  if (il) {
    out.push(section('Infernal Legion', h('div', { class: 'row', 'data-field': il.field },
      badge(il.label, 'info'), ' ', h('span', { class: 'num big', title: il.title || null }, il.text),
      ' ', h('span', { class: 'muted' }, 'engine value; reported separately from minion Combined DPS'))));
  }
  if (Array.isArray(s.unsupported_hooks) && s.unsupported_hooks.length) {
    out.push(section(`Unsupported hooks (${s.unsupported_hooks.length})`, diagTable(s.unsupported_hooks, false)));
  }
  const fd = fullDpsSection(s);
  if (fd) out.splice(3, 0, fd);
  return out;
}

// @spec CAP-13#6.5
function lineList(lines) {
  if (!lines.length) return h('p', { class: 'muted' }, 'none');
  return h('ul', { class: 'lines' }, lines.map((l) => h('li', { class: `line ps-${l.parse_status || 'none'}` },
    l.parse_status ? badge(l.parse_status, parseStatusClass(l.parse_status)) : null, ' ', l.text,
    l.kind ? h('span', { class: 'muted' }, ` (${l.kind})`) : null)));
}

// @spec CAP-13#5, CAP-13#6.5
export function itemCard(item, ins, subjects) {
  const lines = itemLines(item);
  const local = lines.filter((l) => l.scope === 'local');
  const global = lines.filter((l) => l.scope !== 'local');
  const bad = rowIsUntrustworthy(item, subjects);
  const runes = runesFor(item, ins);
  return h('section', { class: `card item${bad ? ' untrusted' : ''}${isFocused(S.tabs[S.active], 'items', item.slot) ? ' focused' : ''}`, 'data-slot': String(item.slot ?? '') },
    h('h2', null, String(item.slot ?? '?'), ' ', item.status ? cell(item.status, 'status') : null, ' ', wsBadge(item.weapon_set),
      typeof item.active === 'boolean' ? badge(item.active ? 'active' : 'inactive', item.active ? 'ok' : 'info') : null,
      bad ? [' ', badge('untrustworthy', 'bad')] : null),
    h('p', null, h('strong', null, String(item.name ?? '')), item.base && item.base !== item.name ? h('span', { class: 'muted' }, ` · ${item.base}`) : null),
    h('div', { class: 'split' }, h('div', null, h('h3', null, `Local (${local.length})`), lineList(local)),
      h('div', null, h('h3', null, `Global (${global.length})`), lineList(global))),
    item.computed && typeof item.computed === 'object' ? [h('h3', null, 'Computed local values (engine)'), kvTable(item.computed)] : null,
    runes.length ? [h('h3', null, 'Runes & augments'), h('ul', { class: 'lines' }, runes.map((r) => h('li', null,
      r.status ? cell(r.status, 'status') : null, ' ', String(r.name ?? ''), r.index !== undefined ? h('span', { class: 'muted' }, ` #${r.index}`) : null,
      itemLines(r).length ? lineList(itemLines(r)) : null)))] : null);
}

// @spec CAP-13#5, CAP-13#6.5
export function viewItems() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Items & runes', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const ins = tab.inspect;
  if (!ins) return [section('Items & runes', h('p', { class: 'muted' }, tab.errors.inspect ? `inspect failed: ${tab.errors.inspect.message}` : 'Not loaded.'))];
  const subjects = untrustworthySubjects(tabDiags(tab));
  const { equipment, flasks, charms } = inspectSections(ins);
  const grid = (list) => (list.length ? h('div', { class: 'item-grid' }, list.map((it) => itemCard(it, ins, subjects))) : h('p', { class: 'muted' }, 'none'));
  return [
    section(`Items & runes — ${tab.label}`, h('div', { class: 'row' }, trustBadge(tab), badge('parsed', 'ok'), badge('partial', 'warn'), badge('unparsed', 'bad'),
      h('button', { disabled: S.conn !== 'ready', onclick: () => guarded(`refresh ${tab.label}`, () => refreshTab(tab)) }, 'Refresh'))),
    section(`Equipment (${equipment.length})`, grid(equipment)),
    section(`Flasks (${flasks.length})`, grid(flasks)),
    section(`Charms (${charms.length})`, grid(charms)),
  ];
}

// ---------------------------------------------------------------------------
// M2 · preset evaluation, main group, config (SDK calls; every number is an SDK field)
// ---------------------------------------------------------------------------

/** Evaluate `preset` for the tab without mutating the build (CAP-10 §6.7); stale answers are dropped. */
// @spec CAP-13#5, CAP-13#6.3, CAP-10#6.7, CAP-11#7.2
async function loadEvaluation(tab, preset) {
  if (preset === 'saved' || !S.client?.supports('evaluate')) return;
  const snap = currentSnapshot(tab);
  try {
    const r = await S.client.evaluate({ preset, ...sessionPart(tab) }, tab.build_id);
    if (!isCurrentResult(r, currentSnapshot(tab))) {
      uiDiag('ui.stale_view', 'info', `${tab.label}:evaluate`, `dropped ${preset} evaluation for superseded snapshot ${r.snapshot_id}`);
      return;
    }
    if (!tab.evals || tab.evals.snapshot !== (r.snapshot_id ?? snap)) tab.evals = { snapshot: r.snapshot_id ?? snap, by: {} };
    tab.evals.by[preset] = r;
    record(tab, `evaluate:${preset}`, r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:evaluate ${preset}`, e?.message ?? String(e), e?.data);
    }
  }
}

/** Select a preset in the bar; evaluates it once per Snapshot. */
// @spec CAP-13#5, CAP-10#6.7
async function selectPreset(tab, preset) {
  tab.preset = preset;
  const have = presetSummary(tab.summary, tab.evals?.by, preset, currentSnapshot(tab));
  if (!have && preset !== 'saved') {
    S.busy = `evaluate ${preset}`; UI.render();
    await loadEvaluation(tab, preset);
    S.busy = '';
  }
  UI.render();
}

/** Evaluate every preset for the side-by-side comparison. */
// @spec CAP-13#5, CAP-10#6.7
async function compareAllPresets(tab) {
  S.busy = 'evaluate presets'; UI.render();
  for (const [id] of PRESET_BAR) {
    if (id !== 'saved' && !presetSummary(tab.summary, tab.evals?.by, id, currentSnapshot(tab))) await loadEvaluation(tab, id);
  }
  S.busy = ''; UI.render();
}

/** Make `index` the main socket group (a `set_main` session edit when a session is open, else `set_main`); then re-read. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
async function chooseMainGroup(tab, index) {
  if (tab.session) { await sessionEdit(tab, [makeEdit('set_main', { group: index })], `set_main ${index}`); return; }
  await guarded(`set_main ${index}`, async () => {
    const r = await S.client.setMain(index, tab.build_id);
    ownSnapshot(r);
    record(tab, 'set_main', r);
    await refreshTab(tab);
    tab.summaryLoading = false;
  });
}

/** Load the ConfigSchema (once per connection) and the tab's current config values. */
// @spec CAP-13#5, CAP-11#7.2
async function loadConfig(tab) {
  try {
    const [schema, cur] = await Promise.all([S.configSchema ? Promise.resolve(S.configSchema) : S.client.configSchema(), S.client.configGet(tab.build_id)]);
    S.configSchema = schema;
    tab.configCur = cur;
    delete tab.errors.config;
    record(tab, 'config_get', cur);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      tab.errors.config = e;
      uiDiag(`rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:config`, e?.message ?? String(e));
    }
  } finally {
    tab.configLoading = false;
    UI.render();
  }
}

/** Preset bar + side-by-side comparison for the summary panel. */
// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-10#6.7
function presetBar(tab) {
  const ev = methodState(S.caps, 'evaluate');
  const ready = S.conn === 'ready' && ev.state === 'ready';
  const snap = currentSnapshot(tab);
  const buttons = PRESET_BAR.map(([id, label]) => h('button', {
    class: `preset ${tab.preset === id ? 'active' : ''}`, 'data-preset': id,
    disabled: id !== 'saved' && !ready, 'aria-pressed': tab.preset === id ? 'true' : 'false',
    title: id === 'saved' ? 'the build’s own config (summary)' : `evaluate with preset "${id}" (per query, nothing committed)`,
    onclick: () => selectPreset(tab, id),
  }, label));
  const results = Object.fromEntries(PRESET_BAR.map(([id]) => [id, presetSummary(tab.summary, tab.evals?.by, id, snap)]).filter(([, r]) => r));
  const cmp = presetCompare(results);
  const table = cmp.presets.length > 1 ? h('table', { class: 'grid compare' },
    h('thead', null, h('tr', null, h('th', null, 'field'), cmp.presets.map((id) => h('th', null, PRESET_BAR.find(([p]) => p === id)[1])))),
    h('tbody', null, cmp.rows.map((r) => h('tr', { 'data-field': r.field }, h('th', null, r.label),
      r.cells.map((c) => h('td', { class: 'num', title: c.title || null, 'data-preset': c.preset }, c.text,
        r.unit && typeof c.raw === 'number' ? h('span', { class: 'unit' }, r.unit) : null)))))) : null;
  return section('Combat preset (per query)',
    h('div', { class: 'row preset-bar' }, buttons, unavailableChip(ev),
      h('button', { disabled: !ready, onclick: () => compareAllPresets(tab) }, 'Compare all presets')),
    h('p', { class: 'muted' }, ready
      ? 'Mapping / Boss / Pinnacle / Uber call evaluate with that preset: the engine answers for this query only and the build is not changed. Values are engine values; no differences are computed here.'
      : 'Per-query presets need the "evaluate" method; only the saved config is shown.'),
    table);
}

// @spec CAP-13#5, CAP-13#6.5
function gemChip(g, focused) {
  return h('span', { class: `gem ${g.support ? 'support' : 'active'}${focused ? ' focused' : ''}` }, g.name,
    g.level !== undefined ? h('span', { class: 'muted' }, ` L${fmtNum(g.level)}`) : null,
    g.quality !== undefined ? h('span', { class: 'muted' }, ` Q${fmtNum(g.quality)}`) : null,
    g.support ? [' ', badge('support', 'info')] : null,
    g.status && g.status !== 'resolved' ? [' ', cell(g.status, 'status')] : null);
}

// @spec CAP-13#5, CAP-13#6.5, CAP-13#6.7, CAP-11#7.2
export function viewSkills() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Skills & socket groups', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const groups = tab.groups?.groups;
  if (!Array.isArray(groups)) {
    return [section('Skills & socket groups', h('p', { class: 'muted' }, tab.errors.groups ? `groups failed: ${tab.errors.groups.message}` : 'Not loaded.'))];
  }
  const sm = methodState(S.caps, 'set_main');
  const canSet = (sm.state === 'ready' || !!tab.session) && S.conn === 'ready';
  const fdr = fullDpsRoute(S.caps);
  const canFd = !!fdr.via && S.conn === 'ready';
  const diags = [...tabDiags(tab), ...(Array.isArray(tab.summary?.unsupported_hooks) ? tab.summary.unsupported_hooks : [])];
  const rows = skillGroupRows(groups, tab.inspect, diags);
  const subjects = untrustworthySubjects(tabDiags(tab));
  const head = section(`Skills & socket groups — ${tab.label}`,
    h('div', { class: 'row' }, trustBadge(tab), badge(`${rows.length} groups`, 'info'), unavailableChip(sm), fdr.via ? null : unavailableChip(fdr),
      tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : null,
      h('button', { disabled: S.conn !== 'ready', onclick: () => guarded(`refresh ${tab.label}`, () => refreshTab(tab)) }, 'Refresh')),
    h('p', { class: 'muted' }, canSet
      ? 'Set main calls set_main, which publishes a new Snapshot of the server build; every panel then re-reads it.'
      : 'Main-group selection needs the "set_main" method in capabilities.methods; groups are shown read-only.'),
    h('p', { class: 'muted' }, fdr.via === 'session' ? 'Full DPS checkboxes apply set_fulldps as an edit-session edit (commit in Edit history).'
      : fdr.via === 'set_fulldps' ? 'Full DPS checkboxes call set_fulldps, which publishes a new Snapshot of the server build.'
        : `Full DPS selection is ${unavailableLabel(fdr)}; the checkboxes are read-only.`));
  const cards = rows.map((r) => h('section', { class: `card group${r.main ? ' main' : ''}${r.enabled ? '' : ' disabled'}${rowIsUntrustworthy(r, subjects) ? ' untrusted' : ''}${isFocused(tab, 'skills', r.index) ? ' focused' : ''}`, 'data-group': String(r.index) },
    h('h2', null, `#${r.index} ${r.label}`, ' ',
      badge(r.enabled ? 'enabled' : 'disabled', r.enabled ? 'ok' : 'info'),
      r.main ? [' ', badge('main', 'ok')] : null,
      r.fullDPS ? [' ', badge('Full DPS', 'info')] : null,
      r.weaponSet ? [' ', wsBadge(r.weaponSet)] : null,
      r.hooks.length ? [' ', badge(`${r.hooks.length} unsupported hook${r.hooks.length > 1 ? 's' : ''}`, 'warn')] : null),
    h('p', { class: 'muted' }, r.slot ? `slot ${r.slot}` : 'no slot'),
    h('div', { class: 'gems' }, r.gems.length ? r.gems.map((g, i) => gemChip(g, isFocused(tab, 'skills', r.index, i + 1))) : h('span', { class: 'muted' }, 'no gems')),
    r.hooks.length ? h('ul', { class: 'lines' }, r.hooks.map((d) => h('li', { class: 'line ps-partial' }, badge(d.code, 'warn'), ' ', d.message))) : null,
    h('div', { class: 'row' }, h('button', {
      disabled: !canSet || r.main, title: canSet ? `set_main ${r.index}` : unavailableLabel(sm),
      onclick: () => chooseMainGroup(tab, r.index),
    }, r.main ? 'Main group' : 'Set main'),
    h('label', { class: 'fulldps-toggle', title: canFd ? `set_fulldps (${fdr.via})` : unavailableLabel(fdr) },
      h('input', { type: 'checkbox', checked: r.fullDPS, disabled: !canFd, 'data-fulldps': String(r.index),
        onchange: (ev) => toggleFullDps(tab, rows, r.index, ev.target.checked) }), ' Full DPS'))));
  return [head, h('div', { class: 'group-grid' }, cards)];
}

// @spec CAP-13#5, CAP-13#6.5, CAP-13#6.7
export function viewConfig() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Config inspector', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  if (tab.configCur === undefined && !tab.configLoading && !tab.errors.config && S.conn === 'ready') {
    tab.configLoading = true;
    queueMicrotask(() => loadConfig(tab));
  }
  const refresh = h('button', { disabled: S.conn !== 'ready' || tab.configLoading, onclick: () => { tab.configLoading = true; loadConfig(tab); UI.render(); } }, 'Refresh');
  const cur = tab.configCur;
  if (!cur || !isCurrentResult(cur, committedSnapshot(tab))) {
    return [section(`Config inspector — ${tab.label}`, tab.errors.config
      ? h('p', null, badge(`rpc.${tab.errors.config.code ?? 'error'}`, 'bad'), ' ', tab.errors.config.message, ' ', refresh)
      : h('p', { class: 'muted' }, S.conn === 'ready' ? 'Loading config…' : `Not loaded (${S.conn}).`))];
  }
  const rows = configRows(S.configSchema, cur);
  const sections = [...new Set(rows.map((r) => r.section || '(no section)'))];
  const diags = Array.isArray(cur.diagnostics) ? cur.diagnostics : [];
  const out = [section(`Config inspector — ${tab.label}`,
    h('div', { class: 'row' }, errorDiagnostics(cur).length ? badge('untrustworthy', 'bad') : badge('no error diagnostics', 'ok'),
      cur.preset ? badge(`preset ${cur.preset}`, 'info') : badge('saved config', 'info'),
      cur.context_hash ? h('code', null, `context_hash ${cur.context_hash}`) : null, refresh),
    h('p', { class: 'muted' }, `${rows.length} options (${rows.filter((r) => r.status === 'input').length} set). Values, defaults, status and gate verbatim from config_get / config_schema.`),
    diags.length ? diagTable(diags, false) : null)];
  for (const sec of sections) {
    const list = rows.filter((r) => (r.section || '(no section)') === sec);
    out.push(section(`${sec} (${list.length})`, h('table', { class: 'grid config' },
      h('thead', null, h('tr', null, ['var', 'label', 'type', 'value', 'default', 'status', 'gate', 'choices'].map((c) => h('th', null, c)))),
      h('tbody', null, list.map((r) => h('tr', { 'data-var': r.var, class: `${r.known ? '' : 'untrusted'}${isFocused(tab, 'config', r.var) ? ' focused' : ''}` || null },
        h('td', null, h('code', null, r.var)), h('td', null, r.label), h('td', null, r.type),
        h('td', null, cell(r.value)), h('td', null, cell(r.default)),
        h('td', null, badge(r.status, r.status === 'input' ? 'ok' : r.status === 'unknown' ? 'warn' : 'info')),
        h('td', null, r.gate ? badge(r.gate, r.gate === 'inactive' ? 'warn' : 'ok') : ''),
        h('td', { class: 'muted' }, r.choices.join(' · '))))))));
  }
  return out;
}

// ---------------------------------------------------------------------------
// M2 completion · edit sessions, Full DPS, breakdown, export (SDK calls; every number is an SDK field)
// ---------------------------------------------------------------------------

/** Load `breakdown_tree` for the picker's stat/actor on the tab's current revision. */
// @spec CAP-13#5, CAP-11#5.3
async function loadBreakdown(tab) {
  const bd = bdState(tab);
  const { stat, actor } = parseStatChoice(bd.choice, bd.actor);
  if (!stat) return;
  bd.loading = true;
  bd.tried = `${currentSnapshot(tab)}|${stat}|${actor}`;
  try {
    const r = await S.client.breakdownTree(stat, { actor, build: tab.build_id, ...sessionPart(tab) });
    bd.result = r;
    bd.error = null;
    const v = breakdownView(r);
    if (v?.root) bd.open = new Set([v.root.node_id]);
    record(tab, 'breakdown_tree', r);
  } catch (e) {
    if (!e?.stale) {
      if (e?.code === 'transport') onLost(e.message);
      bd.result = null;
      bd.error = e;
      uiDiag(e?.diagnostic?.code ?? `rpc.${e?.code ?? 'error'}`, 'error', `${tab.label}:breakdown_tree ${stat}`, e?.message ?? String(e), e?.data);
    }
  } finally {
    bd.loading = false;
    UI.render();
  }
}

// @spec CAP-13#5
function sourceChip(tab, src) {
  if (!src) return null;
  const text = `${src.kind}${src.refText ? `: ${src.refText}` : ''}`;
  return src.target
    ? h('button', { class: 'src-link', 'data-kind': src.kind, title: `select ${src.target.panel === 'tree' ? 'the node on the canvas' : src.target.panel === 'items' ? 'the item' : src.target.panel === 'skills' ? 'the gem' : 'the config option'}`,
      onclick: (ev) => { ev.preventDefault(); ev.stopPropagation(); focusSource(tab, src.target); } }, text)
    : badge(text, 'info');
}

/** One expandable breakdown node: label, value, formula inputs, buckets, contributing rows, then children. */
// @spec CAP-13#5, CAP-13#6.2
function bdNodeView(tab, n) {
  const bd = tab.bd;
  const det = h('details', { class: 'bd-node', open: bd.open.has(n.node_id), 'data-node-id': n.node_id,
    ontoggle: () => { if (det.open) bd.open.add(n.node_id); else bd.open.delete(n.node_id); } },
  h('summary', null, h('span', { class: 'bd-label' }, n.label), ' ', h('span', { class: 'num', 'data-field': n.value.field, title: n.value.title || null }, n.value.text),
    n.source ? [' ', sourceChip(tab, n.source)] : null, ' ', h('code', { class: 'muted' }, n.node_id),
    n.children.length ? h('span', { class: 'muted' }, ` · ${n.children.length} child${n.children.length > 1 ? 'ren' : ''}`) : null),
  n.formula ? h('p', { class: 'muted' }, 'formula ', h('code', null, String(n.formula))) : null,
  n.inputs.length ? h('div', { class: 'row bd-inputs' }, 'inputs ', n.inputs.map((x) => h('span', { class: 'chip', title: x.title || null }, `${x.name} `, h('strong', { class: 'num' }, x.text)))) : null,
  n.buckets.length ? h('div', { class: 'row bd-buckets' }, n.buckets.map((x) => h('span', { class: `chip bucket b-${x.bucket.toLowerCase()}`, title: x.title || null }, `${x.bucket} `, h('strong', { class: 'num' }, x.text)))) : null,
  n.rows.length ? h('table', { class: 'grid bd-rows' }, h('thead', null, h('tr', null, ['value', 'modifier', 'source'].map((c) => h('th', null, c)))),
    h('tbody', null, n.rows.map((r) => h('tr', null, h('td', { class: 'num', title: r.title || null }, r.text), h('td', null, r.mod), h('td', null, sourceChip(tab, r.source) ?? ''))))) : null,
  n.children.map((c) => bdNodeView(tab, c)));
  return det;
}

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-11#5.3
export function viewBreakdown() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Provenance breakdown', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const bd = bdState(tab);
  const { stat, actor } = parseStatChoice(bd.choice, bd.actor);
  const key = `${currentSnapshot(tab)}|${stat}|${actor}`;
  const fresh = bd.result && isCurrentResult(bd.result, currentSnapshot(tab)) ? bd.result : null;
  if (!fresh && !bd.loading && bd.tried !== key && S.conn === 'ready') { bd.loading = true; queueMicrotask(() => loadBreakdown(tab)); }
  const choices = BREAKDOWN_STATS.includes(bd.choice) ? BREAKDOWN_STATS : [bd.choice, ...BREAKDOWN_STATS];
  const picker = h('div', { class: 'row bd-picker' },
    h('label', null, 'stat ', h('select', { onchange: (ev) => { bd.choice = ev.target.value; if (/^minion\./i.test(bd.choice)) bd.actor = 'minion'; bd.tried = ''; UI.render(); } },
      choices.map((c) => h('option', { value: c, selected: c === bd.choice }, c)))),
    h('input', { type: 'text', placeholder: 'or type a stat…', value: '', onchange: (ev) => { const v = ev.target.value.trim(); if (v) { bd.choice = v; bd.tried = ''; UI.render(); } } }),
    h('label', null, 'actor ', h('select', { disabled: /^minion\./i.test(bd.choice), onchange: (ev) => { bd.actor = ev.target.value; bd.tried = ''; UI.render(); } },
      BREAKDOWN_ACTORS.map((a) => h('option', { value: a, selected: a === actor }, a)))),
    h('button', { disabled: S.conn !== 'ready' || bd.loading, onclick: () => loadBreakdown(tab) }, 'Load'),
    tab.session ? badge(`session ${tab.session.id} · revision ${fmtNum(tab.session.revision)}`, 'info') : badge('committed build', 'info'));
  const out = [section(`Provenance breakdown — ${tab.label}`, picker,
    h('p', { class: 'muted' }, 'breakdown_tree values verbatim (floats half-even for display; hover for 17 digits). Click a source to select the passive node on the canvas, the item or the gem it references.'))];
  if (!fresh) {
    out.push(section(`${actor}.${stat}`, bd.error ? h('p', null, badge(`rpc.${bd.error.code ?? 'error'}`, 'bad'), ' ', bd.error.message)
      : h('p', { class: 'muted' }, S.conn === 'ready' ? 'Loading breakdown_tree…' : `Not loaded (${S.conn}).`)));
    return out;
  }
  const v = breakdownView(fresh);
  const errs = errorDiagnostics(fresh);
  const all = breakdownFlat(v.root);
  out.push(section(`${v.actor}.${v.stat}`,
    h('div', { class: 'row' }, h('span', { class: 'num big', 'data-field': 'value', title: v.value.title || null }, v.value.text),
      errs.length ? badge(`untrustworthy: ${errs.length} error diagnostic${errs.length > 1 ? 's' : ''}`, 'bad') : badge('no error diagnostics', 'ok'),
      h('button', { onclick: () => { bd.open = new Set(all.map((n) => n.node_id)); UI.render(); } }, 'Expand all'),
      h('button', { onclick: () => { bd.open = new Set(v.root ? [v.root.node_id] : []); UI.render(); } }, 'Collapse')),
    v.root ? h('div', { class: 'bd-tree' }, bdNodeView(tab, v.root)) : h('p', { class: 'muted' }, 'The engine returned no breakdown tree.'),
    Array.isArray(fresh.diagnostics) && fresh.diagnostics.length ? diagTable(fresh.diagnostics, false) : null));
  return out;
}

/** Full DPS section of the summary: totals and rows, verbatim (no client-side sums). */
// @spec CAP-13#5, CAP-13#6.2, CAP-11#6.4
function fullDpsSection(s) {
  const fd = fullDpsView(s);
  if (!fd.rows.length && !fd.totals.length) return null;
  const cols = ['name', ...(fd.hasPart ? ['part'] : []), 'dps', 'count', 'source'];
  return section('Full DPS',
    h('div', { class: 'row' }, fd.totals.map((t) => h('span', { class: 'chip', 'data-field': t.field }, `${t.label} `,
      h('strong', { class: 'num', title: t.title || null }, t.text), t.raw === null ? [' ', badge('output.non_finite', 'warn')] : null))),
    fd.rows.length ? h('table', { class: 'grid fulldps' },
      h('thead', null, h('tr', null, cols.map((c) => h('th', null, c)))),
      h('tbody', null, fd.rows.map((r) => h('tr', null, h('td', null, r.name), fd.hasPart ? h('td', null, r.part) : null,
        h('td', { class: 'num', 'data-field': r.dps.field, title: r.dps.title || null }, r.dps.text),
        h('td', { class: 'num', 'data-field': r.count.field, title: r.count.title || null }, r.count.text),
        h('td', null, r.source))))) : h('p', { class: 'muted' }, 'No Full DPS rows (no groups selected).'),
    h('p', { class: 'muted' }, 'Choose the groups counted in Full DPS with the checkboxes in Skills & socket groups.'));
}

// @spec CAP-13#5, CAP-13#6.4, CAP-13#6.7, CAP-11#5.3
export function viewHistory() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Edit history', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const ready = S.conn === 'ready';
  const sess = tab.session;
  const exportReady = panelState(PANELS.find((p) => p.id === 'export'), S.caps).state === 'ready';
  if (!sess) {
    return [section(`Edit history — ${tab.label}`, h('p', null, 'No edit session. Every build change from this UI goes through an edit session; the server build changes only on Commit.'),
      h('div', { class: 'row' }, h('button', { disabled: !ready, onclick: () => openSessionFor(tab) }, 'Open session')),
      h('p', { class: 'muted' }, 'Clicking a node on the passive tree canvas, a Full DPS checkbox or Set main also opens one.'))];
  }
  const committed = sess.committed && sess.committed.revision === sess.revision;
  const toolbar = h('div', { class: 'row history-bar' },
    badge(`session ${sess.id}`, 'info'), h('span', { class: 'chip rev', 'data-revision': String(sess.revision) }, 'revision ', h('strong', null, fmtNum(sess.revision))),
    sess.committed ? badge(`committed revision ${fmtNum(sess.committed.revision)} → ${sess.committed.snapshot_id}`, committed ? 'ok' : 'warn') : badge('not committed', 'warn'),
    h('button', { disabled: !ready || !canUndo(sess), title: 'Ctrl+Z', onclick: () => sessionStep(tab, 'undo') }, 'Undo'),
    h('button', { disabled: !ready || !canRedo(sess), title: 'Ctrl+Y / Ctrl+Shift+Z', onclick: () => sessionStep(tab, 'redo') }, 'Redo'),
    h('button', { disabled: !ready || committed, onclick: () => sessionCommitFor(tab) }, 'Commit'),
    h('button', { disabled: !exportReady, title: exportReady ? 'export this revision' : 'unavailable(export)', onclick: () => { tab.exp = { ...(tab.exp ?? {}), source: 'current' }; S.panel = 'export'; UI.render(); } }, 'Export…'),
    h('button', { onclick: () => closeSession(tab) }, 'Close session'));
  const rows = historyRows(sess);
  const list = h('table', { class: 'grid history' },
    h('thead', null, h('tr', null, ['revision', 'edits', 'summary_delta (engine)', ''].map((c) => h('th', null, c)))),
    h('tbody', null, rows.map((r) => h('tr', { class: r.current ? 'current' : null, 'data-revision': String(r.revision) },
      h('td', null, fmtNum(r.revision), r.current ? [' ', badge('current', 'ok')] : null, r.committed ? [' ', badge('committed', 'info')] : null),
      h('td', null, r.edits.length ? h('ul', { class: 'lines' }, r.edits.map((e) => h('li', null, h('code', null, e)))) : h('span', { class: 'muted' }, r.revision === rows[0].revision ? 'session opened' : '—')),
      h('td', null, deltaList(r.deltas)),
      h('td', null, h('button', { disabled: !ready || r.revision === rows[0].revision && r.current, onclick: () => sessionDiffFor(tab, rows[0].revision, r.revision) }, `Diff ${fmtNum(rows[0].revision)}→${fmtNum(r.revision)}`))))));
  const revOpts = (cur) => rows.map((r) => h('option', { value: String(r.revision), selected: r.revision === cur }, `revision ${fmtNum(r.revision)}`));
  const df = tab.diff;
  const fromSel = h('select', null, revOpts(df?.from ?? rows[0].revision));
  const toSel = h('select', null, revOpts(df?.to ?? sess.revision));
  const out = [section(`Edit history — ${tab.label}`, toolbar,
    h('p', { class: 'muted' }, 'Undo / Redo move the session pointer (Ctrl+Z / Ctrl+Y). Applying an edit after Undo drops the redo tail. Deltas are the engine’s DeltaResult; pct null shows —.'),
    list),
  section('Diff', h('div', { class: 'row' }, 'from ', fromSel, ' to ', toSel,
    h('button', { disabled: !ready, onclick: () => sessionDiffFor(tab, Number(fromSel.value), Number(toSel.value)) }, 'Diff')),
  df ? diffSection(df) : h('p', { class: 'muted' }, 'Pick two revisions.'))];
  return out;
}

// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
function diffSection(df) {
  const v = diffView(df.result);
  return h('div', { class: 'diff' },
    h('h3', null, `revision ${fmtNum(df.from)} → ${fmtNum(df.to)}`),
    h('p', null, 'edits: ', v.edits.length ? v.edits.map((e) => [h('code', null, e), ' ']) : h('span', { class: 'muted' }, 'none')),
    h('p', null, 'build_diff: ', v.paths.length ? v.paths.map((x) => [h('code', null, x), ' ']) : h('span', { class: 'muted' }, 'none')),
    v.rows.length ? h('table', { class: 'grid diff-deltas' },
      h('thead', null, h('tr', null, ['stat', 'from', 'to', 'delta', 'pct'].map((c) => h('th', null, c)))),
      h('tbody', null, v.rows.map((r) => h('tr', { 'data-stat': r.stat }, h('th', null, r.stat),
        [r.from, r.to, r.delta, r.pct].map((c) => h('td', { class: 'num', title: c.title || null }, c.text)))))) : null);
}

/** Run an export for the Export panel; the result text is kept on the tab. */
// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
async function doExport(tab) {
  const ex = tab.exp;
  const revision = ex.source === 'committed' ? null : ex.source === 'current' ? tab.session?.revision : Number(ex.source);
  await guarded(`export ${ex.format}`, async () => {
    const r = await runExport(S.client, ex.format, tab.build_id, tab.session, revision);
    ex.out = { ...r, name: exportFileName(tab.label, r.format, r.revision), from: revision === null || revision === undefined ? 'committed build' : `session ${tab.session.id} revision ${revision}` };
    ex.copied = false;
    record(tab, 'export', r.result);
  });
}

// @spec CAP-13#5, CAP-13#6.4, CAP-13#6.7, CAP-11#7.2
export function viewExport() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Export', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const ex = tab.exp ?? (tab.exp = { format: 'xml', source: 'committed', out: null, rt: null, keep: false });
  const fmts = exportFormatOptions(S.caps);
  if (!ex.format || !fmts.some((f) => f.format === ex.format && f.available)) ex.format = 'xml';
  if (!ex.source || (ex.source !== 'committed' && !tab.session)) ex.source = 'committed';
  const ready = S.conn === 'ready';
  const sources = [['committed', 'committed build'], ...(tab.session ? [['current', `session revision ${fmtNum(tab.session.revision)} (current)`],
    ...tab.session.history.filter((x) => x.revision !== tab.session.revision).map((x) => [String(x.revision), `session revision ${fmtNum(x.revision)}`])] : [])];
  const ta = ex.out ? h('textarea', { rows: 12, readonly: true, spellcheck: 'false', class: 'export-text' }, ex.out.text) : null;
  const canRoundTrip = ready && ['load', 'summary', 'drop'].every((m) => S.client?.supports(m));
  return [section(`Export & round-trip — ${tab.label}`,
    h('div', { class: 'row' },
      h('label', null, 'format ', h('select', { onchange: (ev) => { ex.format = ev.target.value; UI.render(); } },
        fmts.map((f) => h('option', { value: f.format, selected: ex.format === f.format, disabled: !f.available }, f.available ? f.label : `${f.label} (not advertised)`)))),
      h('label', null, 'from ', h('select', { onchange: (ev) => { ex.source = ev.target.value; UI.render(); } },
        sources.map(([v, l]) => h('option', { value: v, selected: ex.source === v }, l)))),
      h('button', { disabled: !ready, onclick: () => doExport(tab) }, 'Export'),
      h('button', { disabled: !canRoundTrip, title: 'export, re-import via load as a temporary build, and compare both summaries', onclick: () => UI.doRoundTrip(tab) }, 'Round-trip check'),
      h('label', { title: 'keep the re-imported build on the server instead of dropping it' }, h('input', { type: 'checkbox', checked: !!ex.keep, onchange: (ev) => { ex.keep = ev.target.checked; } }), ' keep re-imported build')),
    h('p', { class: 'muted' }, 'Export works from the committed build or any edit-session revision without committing (CAP-13 §6.4). GGG JSON / .build appear when the server advertises them in capabilities.export_formats.')),
  UI.roundTripSection(tab),
  ex.out ? section(`${EXPORT_FORMATS.find(([f]) => f === ex.out.format)?.[1] ?? ex.out.format} — ${ex.out.from}`,
    h('div', { class: 'row' },
      h('button', { onclick: async () => { ex.copied = await copyText(ex.out.text, ta); UI.render(); } }, 'Copy'),
      h('button', { onclick: () => downloadText(ex.out.text, ex.out.name, ex.out.format) }, `Download ${ex.out.name}`),
      ex.copied ? badge('copied', 'ok') : null, badge(`${ex.out.text.length} chars`, 'info')),
    ta) : null];
}

Object.assign(UI, { loadSummary });
