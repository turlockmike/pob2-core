// pob2 Reference & Testing UI — CAP-13 M0 shell + M1 views. Built only on @pob2/sdk (./sdk.js); zero game
// math: every number shown is an SDK response field, formatted for display only (CAP-13 §6.2).
// Views (CAP-13 §5/§6.7): M0 import & fixtures, info & inspect, diagnostics, parity diff, about & self-test;
// M1 passive tree canvas, pools/defences summary, items & runes inspector; M2 part 1 offence & ailment cards,
// per-query combat preset bar (evaluate), skills & socket groups with main-group selector (set_main), config
// inspector (config_schema / config_get); M2 completion: Full DPS rows and group toggles (set_fulldps as a session
// edit), EHP & max-hit card, provenance breakdown drill-down (breakdown_tree), edit-session history with canvas click
// allocate/deallocate, undo/redo/diff/commit, and XML / share-code export; M3 live what-if, Node Power heatmap and
// swap tester; M4 corpus browser (archetype / phase-gate filters, one-click load), export round-trip check (export →
// load → compare summaries via the SDK; GGG JSON / .build when advertised), PoE2 Ctrl+C / Ctrl+Alt+C clipboard item
// paste with slot detection in the swap tester, and transport / WASM readiness in the connection bar;
// unavailable(…) cards for everything the server does not advertise.

import { KNOWN_FEATURES, Pob2Client, SDK_PROTOCOL, SDK_SCHEMA, SDK_VERSION, reportVerdict } from '../../sdk/ts/src/index.js';
import { PANELS, SEVERITIES, coverageCount, entryRef, exactNum, filterDiagnostics, filterParityRows, flattenParity, groupByCode, panelState, parseFragment, unavailableLabel, untrustworthySubjects } from './format.js';
import { makeLayoutStore } from './tree.js';
import { breakdownView, historyShortcut, isCurrentResult, parseStatChoice } from './calcs.js';
import { launchTransport } from './sweeps.js';
import { S, UI, allDiags, badge, bdState, cell, closeTab, connect, currentSnapshot, diagTable, guarded, h, kvTable, loadBuild, loadFixture, num, onLost, openTab, packMismatch, readFile, refreshServerBuilds, refreshTab, rowsTable, runSelftest, section, sessionStep, setParityReport, tabDiags, tabLabel, trustBadge, uiDiag } from './render_core.js';
import { hideTip, viewTree } from './render_tree.js';
import { viewBreakdown, viewConfig, viewExport, viewHistory, viewItems, viewSkills, viewSummary } from './render_panels.js';
import { currentTransportStatus, elsewhereSection, transportBar, viewCorpus, viewHeatmap, viewUpgrade, wasmEngine } from './render_sweeps.js';
import { viewAuthoring, viewCombo, viewEncyclopedia, viewRealism } from './render_phase10.js';

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

// @spec CAP-13#5
function viewImport() {
  const ready = S.conn === 'ready';
  const fileInput = h('input', { type: 'file', multiple: true, accept: '.xml,.json,.txt,.pob', disabled: !ready,
    onchange: async (ev) => { for (const f of ev.target.files) await loadBuild(await readFile(f), 'auto', f.name); } });
  const drop = h('div', { class: 'dropzone', tabindex: 0 }, 'Drop PoB2 XML, GGG character JSON or share-code files here, or ', fileInput);
  drop.addEventListener('dragover', (ev) => { ev.preventDefault(); drop.classList.add('over'); });
  drop.addEventListener('dragleave', () => drop.classList.remove('over'));
  drop.addEventListener('drop', async (ev) => {
    ev.preventDefault(); drop.classList.remove('over');
    if (!ready) return;
    for (const f of ev.dataTransfer.files) await loadBuild(await readFile(f), 'auto', f.name);
  });

  const ta = h('textarea', { rows: 6, placeholder: 'Paste PoB2 XML, GGG character JSON or a share code', spellcheck: 'false' });
  const fmt = h('select', null, ['auto', 'xml', 'json', 'code'].map((f) => h('option', { value: f }, f)));
  const name = h('input', { type: 'text', placeholder: 'tab name (optional)' });
  const paste = h('div', { class: 'paste' }, ta, h('div', { class: 'row' }, 'format ', fmt, name,
    h('button', { disabled: !ready, onclick: () => { if (ta.value.trim()) loadBuild(ta.value, fmt.value, name.value.trim()); } }, 'Load')));

  const fixtures = S.fixtures
    ? (S.fixtures.length ? h('ul', { class: 'list' }, S.fixtures.map((e) => h('li', null,
      h('button', { disabled: !ready, onclick: () => loadFixture(e) }, 'Load'), ' ', e.label ?? e.id ?? e.path, e.format ? badge(e.format) : null)))
      : h('p', { class: 'muted' }, 'Corpus is empty.'))
    : h('p', { class: 'muted' }, 'No corpus served (start with `pob2 ui --corpus DIR`).');

  const builds = S.serverBuilds.length
    ? rowsTable(S.serverBuilds.map((b) => ({ build_id: b.build_id, name: b.name ?? '', snapshot_id: b.snapshot_id ?? '' })), { columns: ['build_id', 'name', 'snapshot_id'] })
    : h('p', { class: 'muted' }, 'No builds loaded on the server.');
  const openButtons = S.serverBuilds.filter((b) => !S.tabs.some((t) => t.build_id === b.build_id)).map((b) =>
    h('button', { onclick: () => guarded(`open ${b.build_id}`, async () => { const t = openTab(b.build_id, b.name ?? b.build_id); await refreshTab(t); S.panel = 'info'; }) }, `Open ${b.name ?? b.build_id}`));

  const imp = S.lastImport;
  const importDiags = imp ? section(`Import diagnostics — ${imp.name} (${imp.format})`,
    imp.diagnostics.length ? groupByCode(imp.diagnostics).map(([code, list]) => h('details', { open: true, class: 'group' },
      h('summary', null, h('code', null, code), ` × ${list.length}`),
      diagTable(list, false))) : h('p', { class: 'muted' }, 'No import diagnostics.')) : null;

  return [
    section('Import a build', drop, paste),
    section('Corpus fixtures', fixtures),
    section('Builds on the server', builds, h('div', { class: 'row' }, openButtons,
      h('button', { disabled: !ready, onclick: () => guarded('builds', async () => { await refreshServerBuilds(); }) }, 'Refresh'))),
    importDiags,
  ];
}


const INFO_KEYS = ['class', 'ascendancy', 'level', 'treeVersion', 'allocatedNodes', 'mainSocketGroup', 'mainSkill', 'source', 'load_ms', 'name', 'build_id', 'snapshot_id', 'pack_hash', 'schema'];
const META_KEYS = new Set(['schema', 'pack_hash', 'diagnostics', 'build_id', 'snapshot_id', 'session', 'revision']);

// @spec CAP-13#5, CAP-13#6.5
function viewInfo() {
  const tab = S.tabs[S.active];
  if (!tab) return [section('Info & inspect', h('p', { class: 'muted' }, 'No build open. Import one first.'))];
  const subjects = untrustworthySubjects(tabDiags(tab));
  const info = tab.info ?? {};
  const out = [section(`Build — ${tab.label}`, h('div', { class: 'row' }, trustBadge(tab),
    h('button', { disabled: S.conn !== 'ready', onclick: () => guarded(`refresh ${tab.label}`, () => refreshTab(tab)) }, 'Refresh')),
  kvTable(info, [...INFO_KEYS, ...Object.keys(info).filter((k) => !INFO_KEYS.includes(k) && k !== 'diagnostics')]))];

  const groups = tab.groups?.groups;
  out.push(section('Socket groups', Array.isArray(groups) && groups.length
    ? rowsTable(groups, { columns: ['index', 'label', 'slot', 'enabled', 'includeInFullDPS', 'main', 'gems'], subjects })
    : h('p', { class: 'muted' }, tab.errors.groups ? `groups failed: ${tab.errors.groups.message}` : 'No socket groups.')));

  const ins = tab.inspect;
  if (!ins) {
    out.push(section('Inspect', h('p', { class: 'muted' }, tab.errors.inspect ? `inspect failed: ${tab.errors.inspect.message}` : 'Not loaded.')));
  } else {
    for (const [k, v] of Object.entries(ins)) {
      if (META_KEYS.has(k)) continue;
      let body;
      if (Array.isArray(v)) body = v.length ? rowsTable(v, { subjects }) : h('p', { class: 'muted' }, 'none');
      else if (v && typeof v === 'object') body = kvTable(v);
      else body = h('p', null, cell(v, k));
      out.push(section(`Inspect · ${k}`, body));
    }
  }
  return out;
}

// @spec CAP-13#6.5
function viewDiagnostics() {
  const f = S.diagF;
  const all = allDiags();
  const caps = [...new Set(all.map((d) => d.cap))].sort();
  const shown = filterDiagnostics(all, f);
  const counts = SEVERITIES.map((s) => `${all.filter((d) => d.severity === s).length} ${s}`).join(' · ');
  const controls = h('div', { class: 'row filters' },
    SEVERITIES.map((s) => h('label', null, h('input', { type: 'checkbox', checked: f.severities.has(s),
      onchange: (ev) => { if (ev.target.checked) f.severities.add(s); else f.severities.delete(s); render(); } }), ` ${s}`)),
    h('input', { type: 'search', placeholder: 'code contains…', value: f.code, onchange: (ev) => { f.code = ev.target.value; render(); } }),
    h('select', { onchange: (ev) => { f.cap = ev.target.value; render(); } },
      h('option', { value: '' }, 'all caps'), caps.map((c) => h('option', { value: c, selected: f.cap === c }, c))),
    h('input', { type: 'search', placeholder: 'subject / message…', value: f.text, onchange: (ev) => { f.text = ev.target.value; render(); } }),
    h('select', { onchange: (ev) => { f.scope = ev.target.value; render(); } },
      h('option', { value: 'all', selected: f.scope === 'all' }, 'all tabs'), h('option', { value: 'active', selected: f.scope === 'active' }, 'active tab')));
  return [section('Diagnostics', h('p', { class: 'muted' }, `${all.length} total (${counts}); showing ${shown.length}. Verbatim from every response.`),
    controls, shown.length ? diagTable(shown) : h('p', { class: 'muted' }, 'No diagnostics match.'))];
}

// @spec CAP-13#5, CAP-13#7
function viewParity() {
  const P = S.parity;
  const fileInput = h('input', { type: 'file', accept: '.json,application/json',
    onchange: async (ev) => {
      const file = ev.target.files[0];
      if (!file) return;
      let parsed;
      try { parsed = JSON.parse(await readFile(file)); } catch (e) {
        P.report = null; P.errors = [{ path: '$', message: `not JSON: ${e.message}` }]; P.source = file.name;
        uiDiag('ui.report_invalid', 'error', file.name, `parity report is not valid JSON: ${e.message}`);
        render(); return;
      }
      setParityReport(parsed, file.name);
    } });
  const out = [section('Parity report (CAP-12 pob2-parity/1)', h('div', { class: 'row' }, 'Open report JSON ', fileInput,
    P.source ? h('span', { class: 'muted' }, ` source: ${P.source}`) : null))];
  if (P.errors) {
    out.push(section('ui.report_invalid', h('p', null, badge('invalid', 'bad'), ' Report rejected; nothing rendered.'),
      rowsTable(P.errors, { columns: ['path', 'message'] })));
    return out;
  }
  const r = P.report;
  if (!r) { out.push(h('p', { class: 'muted' }, 'No report loaded. Launch with `pob2 ui --report FILE` or open one above.')); return out; }

  const verdict = reportVerdict(r.verdict);
  const vobj = typeof r.verdict === 'object' ? r.verdict : {};
  const counts = vobj.counts ?? vobj;
  const mismatch = packMismatch(r);
  out.push(section('Header & verdict',
    h('div', { class: 'row' }, badge(verdict, verdict === 'green' ? 'ok big' : 'bad big'),
      ['pass', 'fail', 'divergence', 'oracle_error'].map((k) => (counts[k] !== undefined ? h('span', { class: 'count' }, `${k}: `, num(counts[k])) : null)),
      mismatch ? badge('pack mismatch', 'warn') : null),
    Array.isArray(vobj.failing_codes) && vobj.failing_codes.length ? h('p', null, 'failing codes: ', vobj.failing_codes.map((c) => [h('code', null, c), ' '])) : null,
    kvTable(r.header)));

  if (r.worst && typeof r.worst === 'object') {
    out.push(section('Worst errors per class', rowsTable(Object.entries(r.worst).map(([cls, w]) => ({ class: cls, rel_err: w?.rel_err, path: w?.path, entry: w?.entry })), { columns: ['class', 'rel_err', 'path', 'entry'] })));
  }

  const rows = flattenParity(r);
  const f = P.f;
  const opt = (vals, cur) => [...new Set(vals)].filter((x) => x !== '').sort().map((v) => h('option', { value: v, selected: cur === v }, v));
  const sel = (key, label, vals) => h('select', { onchange: (ev) => { f[key] = ev.target.value; render(); } }, h('option', { value: '' }, label), opt(vals, f[key]));
  const shown = filterParityRows(rows, f);
  const explainState = (row) => {
    if (!row.explain) return null;
    if (mismatch) return { disabled: true, why: 'ui.report_pack_mismatch' };
    if (!S.client?.hasFeature('breakdown')) return { disabled: true, why: 'unavailable(breakdown)' };
    return { disabled: false };
  };
  out.push(section(`Metrics (${shown.length} of ${rows.length})`,
    h('div', { class: 'row filters' }, sel('verdict', 'any verdict', rows.map((x) => x.verdict)), sel('class', 'any class', rows.map((x) => x.class)),
      sel('entry', 'any entry', rows.map((x) => x.entry)),
      h('input', { type: 'search', placeholder: 'metric path contains…', value: f.path, onchange: (ev) => { f.path = ev.target.value; render(); } })),
    h('table', { class: 'grid metrics' },
      h('thead', null, h('tr', null, ['entry', 'variant', 'query', 'path', 'class', 'rust', 'oracle', 'abs_err', 'rel_err', 'verdict', 'divergence_id', 'explain'].map((c) => h('th', null, c)))),
      h('tbody', null, shown.map((row) => {
        const ex = explainState(row);
        return h('tr', { class: `v-${row.verdict}` },
          h('td', null, row.entry), h('td', null, row.variant), h('td', null, h('code', null, row.query)), h('td', null, h('code', null, row.path)),
          h('td', null, row.class), h('td', { class: 'num' }, exactNum(row.rust)), h('td', { class: 'num' }, exactNum(row.oracle)),
          h('td', { class: 'num' }, exactNum(row.abs_err)), h('td', { class: 'num' }, exactNum(row.rel_err)),
          h('td', null, badge(row.verdict, row.verdict === 'pass' ? 'ok' : row.verdict === 'divergence' ? 'warn' : 'bad')),
          h('td', null, row.divergence_id), h('td', null, ex ? h('button', { disabled: ex.disabled, title: ex.why ?? 'open breakdown_tree',
            onclick: () => explain(row) }, ex.why ?? 'Explain') : ''));
      })))));

  const lanes = Array.isArray(r.platforms) ? r.platforms : [];
  const laneRows = lanes.filter((l) => !f.lane || l.target === f.lane);
  out.push(section(`Platform lanes (${lanes.length})`,
    lanes.length ? [h('div', { class: 'row filters' }, sel('lane', 'all lanes', lanes.map((l) => l.target))),
      h('table', { class: 'grid' }, h('thead', null, h('tr', null, ['target', 'runner', 'verdict', 'output hashes', 'first_mismatch'].map((c) => h('th', null, c)))),
        h('tbody', null, laneRows.map((l) => {
          const hashes = Array.isArray(l.hashes) ? l.hashes.map((x) => [`${x.entry ?? ''} ${x.variant ?? ''} ${typeof x.query === 'string' ? x.query : JSON.stringify(x.query ?? '')}`.trim(), x.hash])
            : Object.entries(l.hashes ?? l.output_hashes ?? {});
          return h('tr', { class: l.verdict && l.verdict !== 'green' && l.verdict !== 'pass' ? 'untrusted' : null },
            h('td', null, l.target), h('td', null, l.runner_kind ?? l.runner ?? ''),
            h('td', null, l.verdict ? badge(l.verdict, l.verdict === 'green' || l.verdict === 'pass' ? 'ok' : 'bad') : ''),
            h('td', null, hashes.length ? h('details', null, h('summary', null, `${hashes.length} hashes`),
              h('table', { class: 'kv' }, h('tbody', null, hashes.map(([k, v]) => h('tr', null, h('th', null, k), h('td', null, h('code', null, v))))))) : '—'),
            h('td', null, l.first_mismatch ? [h('code', null, l.first_mismatch.path ?? ''), l.first_mismatch.values ? kvTable(l.first_mismatch.values) : null] : '—'));
        })))] : h('p', { class: 'muted' }, 'No platform lanes in this report.')));

  const code = f.code.toLowerCase();
  const diagEntries = (r.entries ?? []).map((e, i) => ({ ref: entryRef(e, i), rust: e.rust_diagnostics ?? [], oracle: e.oracle_diagnostics ?? [] }))
    .filter((x) => (!f.entry || x.ref.entry === f.entry) && (x.rust.length || x.oracle.length));
  const byCode = (list) => list.filter((d) => !code || String(d.code).toLowerCase().includes(code));
  out.push(section('Rust vs oracle diagnostics',
    h('div', { class: 'row filters' }, h('input', { type: 'search', placeholder: 'diagnostic code contains…', value: f.code, onchange: (ev) => { f.code = ev.target.value; render(); } })),
    diagEntries.length ? diagEntries.map((x) => h('details', { class: 'group' }, h('summary', null, `${x.ref.entry} ${x.ref.variant} ${x.ref.query}`),
      h('div', { class: 'split' }, h('div', null, h('h3', null, `Rust (${byCode(x.rust).length})`), diagTable(byCode(x.rust), false)),
        h('div', null, h('h3', null, `Oracle (${byCode(x.oracle).length})`), diagTable(byCode(x.oracle), false)))))
      : h('p', { class: 'muted' }, 'No entry diagnostics.')));

  if (r.coverage && typeof r.coverage === 'object') {
    const cov = Object.entries(r.coverage).filter(([k]) => k !== 'delta').map(([k, v]) => ({ item: k, count: coverageCount(v), delta: coverageCount(r.coverage.delta?.[k]) }));
    out.push(section('Coverage', rowsTable(cov, { columns: ['item', 'count', 'delta'] })));
  }
  if (r.divergences && typeof r.divergences === 'object') {
    const used = Array.isArray(r.divergences.used) ? r.divergences.used : [];
    const stale = Array.isArray(r.divergences.stale) ? r.divergences.stale : [];
    out.push(section('Divergence registry', used.length ? rowsTable(used, { columns: ['id', 'kind', 'scope'] }) : h('p', { class: 'muted' }, 'No registered divergences used.'),
      stale.length ? h('p', null, badge(`${stale.length} stale`, 'bad'), ' ', stale.join(', ')) : null));
  }
  return out;
}

// @spec CAP-13#5
async function explain(row) {
  await guarded(`explain ${row.path}`, async () => {
    const r = await S.client.breakdownTree(row.explain);
    S.parity.explained = { row, result: r };
    const tab = S.tabs[S.active];
    if (tab && isCurrentResult(r, currentSnapshot(tab))) {
      const bd = bdState(tab);
      bd.choice = String(r?.stat ?? row.path);
      bd.actor = String(r?.actor ?? 'player');
      bd.result = r;
      bd.tried = `${currentSnapshot(tab)}|${parseStatChoice(bd.choice, bd.actor).stat}|${parseStatChoice(bd.choice, bd.actor).actor}`;
      const v = breakdownView(r);
      bd.open = new Set(v?.root ? [v.root.node_id] : []);
      S.panel = 'breakdown';
    }
    uiDiag('ui.explain', 'info', row.path, 'breakdown_tree loaded into the provenance breakdown panel', r);
  });
}

// @spec CAP-13#5
function viewAbout() {
  const caps = S.caps ?? S.rejectedCaps;
  const sdk = { version: SDK_VERSION, schema: SDK_SCHEMA, protocol: SDK_PROTOCOL, transport: S.client?.transport ?? '' };
  const out = [section('SDK (this bundle)', kvTable(sdk))];
  if (!caps) { out.push(section('Server', h('p', { class: 'muted' }, S.connDetail || 'Not connected.'))); return out; }
  out.push(section(S.conn === 'incompatible' ? 'Server (rejected: incompatible)' : 'Server capabilities', kvTable({
    version: caps.version, protocol: caps.protocol, schemas: caps.schemas, pack_hash: caps.pack_hash, tree_versions: caps.tree_versions,
    platform: caps.platform ? `${caps.platform.os} / ${caps.platform.arch}${caps.platform.target ? ` (${caps.platform.target})` : ''}` : undefined,
    transport: caps.transport, limits: caps.limits,
  })));
  const feats = [...new Set([...KNOWN_FEATURES, ...(caps.features ?? [])])];
  out.push(section('Features', rowsTable(feats.map((f) => ({ feature: f, status: (caps.features ?? []).includes(f) ? 'enabled' : 'unavailable',
    panels: PANELS.filter((p) => p.feature === f).map((p) => p.title).join(', ') })), { columns: ['feature', 'status', 'panels'] })));
  out.push(section(`Methods (${(caps.methods ?? []).length})`, h('p', { class: 'methods' }, (caps.methods ?? []).map((m) => [h('code', null, m), ' ']))));
  const st = S.selftest;
  out.push(section('Self-test', h('div', { class: 'row' }, h('button', { disabled: S.conn !== 'ready' || !S.client?.supports('selftest'), onclick: runSelftest }, 'Run selftest'),
    st ? [badge(`${st.passed} passed`, 'ok'), badge(`${st.failed} failed`, st.failed ? 'bad' : 'ok')] : null),
  st ? [st.platform ? kvTable(st.platform) : null, rowsTable((st.checks ?? []).map((c) => ({ name: c.name, status: c.ok ? 'ok' : 'error', detail: c.detail }))
    , { columns: ['name', 'status', 'detail'] })] : null));
  return out;
}

// @spec CAP-13#6.7
function viewUnavailable(p, st) {
  const why = st.feature
    ? `It is enabled when the server advertises the "${st.feature}" feature in capabilities.features.`
    : `It is enabled when the server lists "${st.method}" in capabilities.methods.`;
  return [h('section', { class: 'card unavailable' }, h('h2', null, p.title), h('p', null, badge(unavailableLabel(st), 'warn')),
    h('p', null, `This panel lands with ${p.milestone ?? 'a later milestone'}. ${why}`),
    p.blurb ? h('p', { class: 'muted' }, p.blurb) : null)];
}

// @spec CAP-13#6.7
function viewFuture(p) {
  return [h('section', { class: 'card' }, h('h2', null, p.title), h('p', null, badge(`feature ${p.feature} advertised`, 'ok')),
    h('p', null, `This bundle does not draw this view yet (${p.milestone}); the server is ready for it.`), h('p', { class: 'muted' }, p.blurb))];
}

// ---------------------------------------------------------------------------
// Render
// ---------------------------------------------------------------------------

/** Panels that show the active tab (kept when switching tabs). */

const TAB_PANELS = ['info', 'diagnostics', 'tree', 'summary', 'items', 'skills', 'config', 'breakdown', 'history', 'export', 'heatmap', 'upgrade', 'realism', 'authoring', 'combo'];

const CONN_TEXT = {
  connecting: ['connecting…', 'info'], ready: ['connected', 'ok'], incompatible: ['ui.sdk_incompatible', 'bad'],
  unauthorized: ['unauthorized', 'bad'], lost: ['ui.connection_lost', 'bad'], offline: ['server unreachable', 'bad'],
};

// @spec CAP-13#6.7, CAP-13#7
function render() {
  if (typeof document === 'undefined') return;
  const [text, kind] = CONN_TEXT[S.conn];
  const conn = document.getElementById('conn');
  conn.className = `chip ${kind}`;
  conn.textContent = S.busy ? `${text} · ${S.busy}…` : (S.caps ? `${text} · ${S.caps.transport ?? S.client.transport}` : text);
  document.getElementById('transport')?.replaceChildren(...transportBar().filter(Boolean));

  const tabs = document.getElementById('tabs');
  tabs.replaceChildren(...S.tabs.map((t, i) => h('span', { class: `tab ${i === S.active ? 'active' : ''}` },
    h('button', { class: 'tab-label', onclick: () => { S.active = i; if (!TAB_PANELS.includes(S.panel)) S.panel = 'info'; render(); } }, tabLabel(t),
      tabDiags(t).some((d) => d.severity === 'error') ? badge('!', 'bad') : null),
    h('button', { class: 'tab-close', title: 'close tab and drop the build', onclick: () => closeTab(i) }, '×'))));

  const banner = document.getElementById('banner');
  const bannerBody = [];
  if (S.conn === 'incompatible') {
    const sv = S.rejectedCaps;
    bannerBody.push(h('strong', null, 'ui.sdk_incompatible: '), `this UI speaks ${SDK_PROTOCOL} / ${SDK_SCHEMA} (SDK ${SDK_VERSION}); the server reports ${sv?.protocol ?? '?'} / ${(sv?.schemas ?? []).join(', ') || '?'} (version ${sv?.version ?? '?'}). Nothing is evaluated.`);
  } else if (S.conn === 'lost') {
    bannerBody.push(h('strong', null, 'ui.connection_lost: '), `${S.connDetail}. Results are read-only and stale; edits are never replayed. `,
      h('button', { onclick: () => connect() }, 'Reconnect'));
  } else if (S.conn === 'unauthorized' || S.conn === 'offline') {
    bannerBody.push(h('strong', null, S.conn === 'unauthorized' ? 'rpc.unauthorized: ' : 'ui.connection_lost: '), S.connDetail, ' ', h('button', { onclick: () => connect() }, 'Retry'));
  }
  banner.hidden = !bannerBody.length;
  banner.replaceChildren(...bannerBody);

  const nav = document.getElementById('nav');
  nav.replaceChildren(...PANELS.map((p) => {
    const st = panelState(p, S.caps);
    return h('button', { class: `nav-item ${S.panel === p.id ? 'active' : ''} ${st.state}`, onclick: () => { S.panel = p.id; render(); } },
      p.title, st.state === 'unavailable' ? h('small', null, unavailableLabel(st)) : null,
      p.id === 'diagnostics' ? h('small', null, `${allDiags().length}`) : null);
  }));

  const main = document.getElementById('main');
  main.classList.toggle('stale', S.conn === 'lost');
  const panel = PANELS.find((p) => p.id === S.panel) ?? PANELS[0];
  let body;
  const pst = panelState(panel, S.caps);
  if (panel.needsServer && S.conn !== 'ready' && S.conn !== 'lost' && !(TAB_PANELS.includes(panel.id) && S.tabs.length)) {
    body = [section(panel.title, h('p', { class: 'muted' }, S.conn === 'connecting' ? 'Connecting to the pob2 server…' : `Unavailable: ${S.connDetail || S.conn}`))];
  } else if (pst.state === 'unavailable') {
    body = viewUnavailable(panel, pst);
  } else {
    body = panel.id === 'import' ? viewImport() : panel.id === 'corpus' ? viewCorpus() : panel.id === 'info' ? viewInfo() : panel.id === 'diagnostics' ? viewDiagnostics()
      : panel.id === 'parity' ? viewParity() : panel.id === 'about' ? viewAbout() : panel.id === 'tree' ? viewTree()
        : panel.id === 'summary' ? viewSummary() : panel.id === 'items' ? viewItems() : panel.id === 'skills' ? viewSkills()
          : panel.id === 'config' ? viewConfig() : panel.id === 'breakdown' ? viewBreakdown() : panel.id === 'history' ? viewHistory()
            : panel.id === 'export' ? viewExport() : panel.id === 'heatmap' ? viewHeatmap() : panel.id === 'upgrade' ? viewUpgrade()
              : panel.id === 'realism' ? viewRealism() : panel.id === 'encyclopedia' ? viewEncyclopedia()
                : panel.id === 'authoring' ? viewAuthoring() : panel.id === 'combo' ? viewCombo() : viewFuture(panel);
    const eb = TAB_PANELS.includes(panel.id) ? elsewhereSection(S.tabs[S.active]) : null;
    if (eb) body = [eb, ...body];
  }
  if (panel.id !== 'tree' && panel.id !== 'heatmap') hideTip();
  main.replaceChildren(...body.flat().filter(Boolean));
  main.setAttribute('data-panel', panel.id);
  if (S.scrollFocus) { S.scrollFocus = false; main.querySelector('.focused')?.scrollIntoView?.({ block: 'center' }); }
}

/** Ctrl+Z / Ctrl+Y (Ctrl+Shift+Z) undo / redo the active tab's edit session, outside text fields. */
// @spec CAP-13#5, CAP-13#6.4
function onGlobalKey(ev) {
  const act = historyShortcut(ev);
  if (!act) return;
  const t = ev.target;
  if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName ?? ''))) return;
  const tab = S.tabs[S.active];
  if (!tab?.session || S.conn !== 'ready') return;
  ev.preventDefault();
  sessionStep(tab, act);
}

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------

/** SDK client for `transport` (`http` / `ws` against this origin with the launch token, or `wasm` on the in-page engine). */
// @spec CAP-13#5, CAP-13#6.6, CAP-11#5.4
function makeClient(transport) {
  const c = transport === 'wasm'
    ? new Pob2Client({ transport: 'wasm', wasm: wasmEngine(), layoutStore: makeLayoutStore(S.storage) })
    : new Pob2Client({ url: location.origin, token: S.token, transport, layoutStore: makeLayoutStore(S.storage) });
  c.on('diagnostic', (d) => { if (d) { S.uiDiags.push({ ...d, origin: 'sdk' }); render(); } });
  c.on('close', () => { if (S.client === c) onLost('WebSocket closed'); });
  return c;
}

// @spec CAP-13#6.6
function main() {
  const { token, params, rest } = parseFragment(location.hash);
  // Remove the token from the address bar and history (CAP-13 §6.6); keep other fragment params.
  history.replaceState(null, '', location.pathname + location.search + (rest ? `#${rest}` : ''));
  S.launch = params;
  const want = params.get('panel');
  if (want && PANELS.some((p) => p.id === want)) { S.panel = want; S.initialPanel = want; }
  let storage = null;
  try { storage = globalThis.localStorage ?? null; } catch { storage = null; }
  S.token = token;
  S.storage = storage;
  S.transport = launchTransport(params);
  if (S.transport === 'wasm' && !wasmEngine()) {
    uiDiag('ui.feature_unavailable', 'info', 'WASM mode', `#transport=wasm requested but ${currentTransportStatus().wasm.reason}; using loopback-http`);
    S.transport = 'http';
  }
  S.client = makeClient(S.transport);
  document.addEventListener('keydown', onGlobalKey);
  render();
  connect();
}

Object.assign(UI, { makeClient, render });

if (typeof document !== 'undefined' && typeof location !== 'undefined') main();


export * from './format.js';
export * from './tree.js';
export * from './calcs.js';
export * from './sweeps.js';
export * from './phase10.js';
