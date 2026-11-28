// node --test: UI pure helpers (from the built bundle) + static checks on ui/dist.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as app from '../dist/app.js';
import { Pob2Client } from '../dist/sdk.js';
import { runChecks } from '../check.mjs';
import { startMockServer, M1_LAYOUT, PHASE0_METHODS } from '../../sdk/ts/test/mock-server.js';
const dist = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'dist');
// @spec CAP-13#6.1, CAP-13#10.1
test('static checks pass on dist', () => assert.equal(runChecks(dist), true));
// @spec CAP-13#6.2, CAP-13#10.2
test('fmtNum: integers as given, floats half-even, null → —', () => {
  assert.equal(app.fmtNum(128), '128');
  assert.equal(app.fmtNum(0.125), '0.12');
  assert.equal(app.fmtNum(0.135), '0.14');
  assert.equal(app.fmtNum(575.60316666667, 1), '575.6');
  assert.equal(app.fmtNum(9.995), '10.00');
  assert.equal(app.fmtNum(-0.001), '0.00');
  assert.equal(app.fmtNum(null), '—');
  assert.equal(app.fmtNum(NaN), '—');
  assert.equal(app.fmtNum(1e-9), '0.00');
});
// @spec CAP-13#6.6
test('parseFragment strips the token and keeps other params', () => {
  const f = app.parseFragment('#token=abc&panel=parity');
  assert.equal(f.token, 'abc');
  assert.equal(f.rest, 'panel=parity');
});
// @spec CAP-13#5
test('sniffFormat', () => {
  assert.equal(app.sniffFormat('  <PathOfBuilding2>'), 'xml');
  assert.equal(app.sniffFormat('{"character":{}}'), 'json');
  assert.equal(app.sniffFormat('eNrtXQ'), 'code');
});
// @spec CAP-13#6.5
test('diagnostic filters and untrustworthy subjects', () => {
  const d = [{ code: 'import.unknown_base', severity: 'error', cap: 'CAP-02', subject: 'item:Weapon 1', message: 'x' },
    { code: 'tree.unknown_node', severity: 'warning', cap: 'CAP-04', subject: 'node:9', message: 'y' }];
  assert.equal(app.filterDiagnostics(d, { severities: new Set(['error']) }).length, 1);
  assert.equal(app.filterDiagnostics(d, { code: 'tree' }).length, 1);
  assert.equal(app.filterDiagnostics(d, { cap: 'CAP-02' }).length, 1);
  const s = app.untrustworthySubjects(d);
  assert.equal(app.rowIsUntrustworthy({ slot: 'Weapon 1' }, s), true);
  assert.equal(app.rowIsUntrustworthy({ slot: 'Helmet' }, s), false);
});
// @spec CAP-13#6.7, CAP-13#7
test('panelState gates Phase 1+ panels on capabilities.features', () => {
  const tree = app.PANELS.find((p) => p.id === 'tree');
  assert.deepEqual(app.panelState(tree, { features: [] }), { state: 'unavailable', feature: 'tree_layout' });
  assert.deepEqual(app.panelState(tree, { features: ['tree_layout'] }), { state: 'ready' });
});
// @spec CAP-13#5, CAP-12#12
test('flattenParity + filters', () => {
  const rows = app.flattenParity({ entries: [{ corpus_id: 'moonlaif', variant: 'saved', query: 'summary', metrics: [
    { path: 'player.Life', class: 'exact', verdict: 'pass' }, { path: 'minion.CombinedDPS', class: 'float', verdict: 'fail' }] }] });
  assert.equal(rows.length, 2);
  assert.equal(app.filterParityRows(rows, { verdict: 'fail' })[0].path, 'minion.CombinedDPS');
  assert.equal(app.filterParityRows(rows, { path: 'life' }).length, 1);
});

// ---- M1: panel gating ------------------------------------------------------

// @spec CAP-13#6.7, CAP-13#7
test('M1 panels gate on features and methods; unavailable names what is missing', () => {
  const [tree, summary, items] = ['tree', 'summary', 'items'].map((id) => app.PANELS.find((p) => p.id === id));
  const all = [...PHASE0_METHODS, 'summary', 'tree_layout', 'tree_state', 'node_detail'];
  assert.deepEqual(app.panelState(tree, { features: ['tree_layout'], methods: all }), { state: 'ready' });
  assert.deepEqual(app.panelState(tree, { features: ['tree_layout'], methods: ['tree_layout', 'tree_state'] }), { state: 'unavailable', method: 'node_detail' });
  assert.deepEqual(app.panelState(tree, { features: ['tree_state'], methods: all }), { state: 'unavailable', feature: 'tree_layout' });
  assert.deepEqual(app.panelState(summary, { features: [], methods: PHASE0_METHODS }), { state: 'unavailable', method: 'summary' });
  assert.deepEqual(app.panelState(summary, { features: [], methods: all }), { state: 'ready' });
  assert.deepEqual(app.panelState(summary, null), { state: 'unavailable', method: 'summary' });
  assert.deepEqual(app.panelState(items, { features: [], methods: PHASE0_METHODS }), { state: 'ready' });
  assert.equal(app.unavailableLabel({ state: 'unavailable', feature: 'tree_layout' }), 'unavailable(tree_layout)');
  assert.equal(app.unavailableLabel({ state: 'unavailable', method: 'summary' }), 'unavailable(summary)');
  assert.equal(app.unavailableLabel({ state: 'ready' }), 'ready');
});

// @spec CAP-13#6.7, CAP-13#7, CAP-11#5.2
test('panel gating against real mock capabilities (Phase 0, M1, M1 without tree_layout)', async () => {
  const states = async (opts) => {
    const srv = await startMockServer(opts);
    try {
      const caps = await new Pob2Client({ url: srv.url, token: srv.token }).connect();
      return Object.fromEntries(['tree', 'summary', 'items'].map((id) => [id, app.unavailableLabel(app.panelState(app.PANELS.find((p) => p.id === id), caps))]));
    } finally { await srv.close(); }
  };
  assert.deepEqual(await states({}), { tree: 'unavailable(tree_layout)', summary: 'unavailable(summary)', items: 'ready' });
  assert.deepEqual(await states({ m1: true }), { tree: 'ready', summary: 'ready', items: 'ready' });
  assert.deepEqual(await states({ m1: true, features: [] }), { tree: 'unavailable(tree_layout)', summary: 'ready', items: 'ready' });
});

// ---- M1: tree geometry -----------------------------------------------------

// @spec CAP-13#5
test('fitView centres and fits bounds; project/unproject round-trip', () => {
  const b = { min_x: -1000, min_y: -700, max_x: 1200, max_y: 500 };
  const v = app.fitView(b, 1164, 664, 32);
  assert.deepEqual([v.cx, v.cy, v.width, v.height], [100, -100, 1164, 664]);
  assert.equal(v.scale, 0.5);
  assert.deepEqual(app.project(v, 100, -100), { x: 582, y: 332 });
  assert.deepEqual(app.project(v, -1000, -100), { x: 32, y: 332 });
  for (const [x, y] of [[0, 0], [-1000, 500], [1234.5, -77.25]]) {
    const p = app.project(v, x, y);
    const q = app.unproject(v, p.x, p.y);
    assert.ok(Math.abs(q.x - x) < 1e-9 && Math.abs(q.y - y) < 1e-9, `${x},${y}`);
  }
  assert.equal(app.fitView({ min_x: 5, min_y: 5, max_x: 5, max_y: 5 }, 800, 600).scale, app.MAX_SCALE, 'degenerate bounds clamp');
  assert.deepEqual(app.layoutBounds(M1_LAYOUT), M1_LAYOUT.bounds);
  assert.deepEqual(app.layoutBounds({ nodes: [{ x: 1, y: 2 }, { x: -3, y: 9 }, { x: NaN, y: 0 }] }), { min_x: -3, min_y: 2, max_x: 1, max_y: 9 });
  assert.deepEqual(app.expandBounds({ min_x: 0, min_y: 0, max_x: 10, max_y: 10 }, 5), { min_x: -5, min_y: -5, max_x: 15, max_y: 15 });
});

// @spec CAP-13#5
test('zoomAt keeps the point under the cursor fixed and clamps; panBy moves by screen pixels', () => {
  const v = app.fitView({ min_x: -1000, min_y: -700, max_x: 1200, max_y: 500 }, 1164, 664, 32);
  const before = app.unproject(v, 300, 200);
  const z = app.zoomAt(v, 300, 200, 2);
  assert.equal(z.scale, 1);
  const after = app.unproject(z, 300, 200);
  assert.ok(Math.abs(after.x - before.x) < 1e-9 && Math.abs(after.y - before.y) < 1e-9);
  assert.equal(app.zoomAt(v, 0, 0, 1e9).scale, app.MAX_SCALE);
  assert.equal(app.zoomAt(v, 0, 0, 1e-9).scale, app.MIN_SCALE);
  const p = app.panBy(v, 50, -20);
  assert.deepEqual(app.project(p, 100, -100), { x: 632, y: 312 });
});

// @spec CAP-13#5
test('hitTest picks the node under the pointer by drawn radius, nearest wins, misses return null', () => {
  const v = app.fitView(M1_LAYOUT.bounds, 1164, 664, 32);
  const at = (id) => { const n = M1_LAYOUT.nodes.find((x) => x.id === id); return app.project(v, n.x, n.y); };
  const p12 = at(12);
  assert.equal(app.hitTest(M1_LAYOUT.nodes, v, p12.x, p12.y).id, 12);
  const r12 = app.screenRadius(M1_LAYOUT.nodes.find((x) => x.id === 12), v);
  assert.equal(r12, 20, 'notable radius 40 pack units at scale 0.5');
  assert.equal(app.hitTest(M1_LAYOUT.nodes, v, p12.x + r12 + 3, p12.y).id, 12, 'within radius + slop');
  assert.equal(app.hitTest(M1_LAYOUT.nodes, v, p12.x + r12 + 6, p12.y), null, 'outside radius + slop');
  assert.equal(app.hitTest(M1_LAYOUT.nodes, v, 2, 2), null);
  const close = [{ id: 1, type: 'normal', x: 0, y: 0 }, { id: 2, type: 'normal', x: 10, y: 0 }, { id: 3, type: 'normal' }];
  const cv = { cx: 0, cy: 0, scale: 1, width: 100, height: 100 };
  assert.equal(app.hitTest(close, cv, 58, 50).id, 2);
  assert.equal(app.hitTest(close, cv, 51, 50).id, 1);
  const tiny = { ...cv, scale: 0.001 };
  assert.equal(app.screenRadius(close[0], tiny), app.MIN_NODE_PX, 'minimum on-screen radius keeps nodes hittable');
});

// @spec CAP-13#5
test('arcSweep draws arc edges the short way from the endpoint nodes', () => {
  const e = M1_LAYOUT.edges.find((x) => x.kind === 'arc');
  const a = M1_LAYOUT.nodes.find((x) => x.id === e.a);
  const b = M1_LAYOUT.nodes.find((x) => x.id === e.b);
  const sw = app.arcSweep(e.arc, a, b);
  assert.ok(Math.abs(sw.start + Math.PI / 2) < 1e-12 && Math.abs(sw.end) < 1e-12 && sw.anticlockwise === false);
  const back = app.arcSweep(e.arc, b, a);
  assert.ok(Math.abs(back.start) < 1e-12 && Math.abs(back.end + Math.PI / 2) < 1e-12 && back.anticlockwise === true);
  const wrap = app.arcSweep({ cx: 0, cy: 0, r: 1 }, { x: -1, y: 0.01 }, { x: -1, y: -0.01 });
  assert.ok(Math.abs(wrap.end - wrap.start) < 0.1, 'crossing ±π takes the short way');
  const fb = app.arcSweep({ cx: 0, cy: 0, r: 1, from_angle: 0.5, to_angle: 1 }, null, { x: 1, y: 1 });
  assert.deepEqual([fb.start, fb.end, fb.anticlockwise], [0.5, 1, false]);
});

// @spec CAP-13#5
test('nodeKind / nodeRadius give distinct shapes and sizes per node type', () => {
  const kinds = Object.fromEntries(M1_LAYOUT.nodes.map((n) => [n.id, app.nodeKind(n)]));
  assert.deepEqual([kinds[1], kinds[10], kinds[12], kinds[14], kinds[15], kinds[20], kinds[21]],
    ['class_start', 'normal', 'notable', 'keystone', 'jewel_socket', 'ascendancy', 'ascendancy']);
  assert.equal(new Set(Object.values(kinds)).size, 6);
  const r = (type, extra = {}) => app.nodeRadius({ type, ...extra });
  assert.ok(r('normal') < r('notable') && r('notable') < r('keystone') && r('keystone') < r('class_start'));
  assert.equal(app.nodeRadius({ type: 'notable', ascendancy: 'Lich' }), app.NODE_RADIUS.notable);
  assert.equal(app.nodeKind({ type: 'mastery' }), 'normal');
});

// @spec CAP-13#5, CAP-13#7
test('nodeVisual / edgeVisual: allocation, Weapon Set I/II, source marks, filter only dims', () => {
  const ws0 = { allocated: true, weapon_set: 0, source: 'allocated' };
  const ws1 = { allocated: true, weapon_set: 1, source: 'allocated' };
  const ws2 = { allocated: true, weapon_set: 2, source: 'instilled' };
  assert.deepEqual(app.nodeVisual(undefined), { fill: 'unalloc', mark: null, dim: false, unreachable: false });
  assert.deepEqual(app.nodeVisual({ allocated: false, reachable: false }), { fill: 'unalloc', mark: null, dim: false, unreachable: true });
  assert.deepEqual(app.nodeVisual(ws0), { fill: 'alloc', mark: null, dim: false, unreachable: false });
  assert.deepEqual(app.nodeVisual(ws2, 'both'), { fill: 'ws2', mark: 'instilled', dim: false, unreachable: false });
  assert.equal(app.nodeVisual(ws2, 'I').dim, true);
  assert.equal(app.nodeVisual(ws1, 'I').dim, false);
  assert.equal(app.nodeVisual(ws1, 'II').dim, true);
  assert.equal(app.nodeVisual(ws0, 'II').dim, false, 'set-0 nodes apply to both sets');
  for (const src of ['granted', 'instilled', 'jewel', 'class_start']) assert.equal(app.nodeVisual({ ...ws0, source: src }).mark, src);
  assert.deepEqual(app.edgeVisual(ws0, ws1), { stroke: 'ws1', dim: false });
  assert.deepEqual(app.edgeVisual(ws0, ws0), { stroke: 'alloc', dim: false });
  assert.deepEqual(app.edgeVisual(ws0, { allocated: false }), { stroke: 'unalloc', dim: false });
  assert.deepEqual(app.edgeVisual(ws2, ws0, 'I'), { stroke: 'ws2', dim: true });
  assert.deepEqual(app.FILTER_MODE, { both: 0, I: 1, II: 2 });
});

// @spec CAP-13#5, CAP-13#6.3, CAP-13#7, CAP-11#5.3
test('fetchTreeData binds layout + tree_state from the SDK; layout fetched once per layout_hash', async () => {
  const srv = await startMockServer({ m1: true });
  try {
    const store = new Map();
    const fake = { get length() { return store.size; }, key: (i) => [...store.keys()][i] ?? null, getItem: (k) => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => { store.set(k, String(v)); }, removeItem: (k) => { store.delete(k); } };
    const client = new Pob2Client({ url: srv.url, token: srv.token, layoutStore: app.makeLayoutStore(fake) });
    const b = (await client.load({ xml: '<PathOfBuilding2/>' })).build_id;
    const d = await app.fetchTreeData(client, b, '0_5', 0);
    assert.equal(d.layout.layout_hash, M1_LAYOUT.layout_hash);
    assert.equal(d.index.size, M1_LAYOUT.nodes.length);
    assert.deepEqual(d.missing, [99999], 'allocated node without coordinates is listed, not drawn');
    assert.equal(d.stateIdx.get(18).weapon_set, 1);
    const ab = app.allocatedBounds(d.index, d.state);
    assert.deepEqual(ab, { min_x: -1000, min_y: -700, max_x: 1200, max_y: 500 });
    const d2 = await app.fetchTreeData(client, b, '0_5', 2);
    assert.equal(d2.mode, 2);
    assert.equal(d2.stateIdx.get(19).reachable, false);
    assert.equal(srv.state.calls.filter((c) => c.method === 'tree_layout').length, 1, 'layout cached in memory');
    assert.ok(store.has(`pob2.ui.layout.layout:${M1_LAYOUT.layout_hash}`), 'layout persisted to browser storage');
    const fresh = new Pob2Client({ url: srv.url, token: srv.token, layoutStore: app.makeLayoutStore(fake) });
    await app.fetchTreeData(fresh, b, '0_5', 0);
    assert.equal(srv.state.calls.filter((c) => c.method === 'tree_layout').length, 1, 'layout served from browser storage after reload');
  } finally { await srv.close(); }
});

// @spec CAP-13#6.3, CAP-11#5.5
test('makeLayoutStore: JSON round trip, corrupt entries ignored, quota clears only our keys and retries', () => {
  assert.equal(app.makeLayoutStore(null), null);
  const store = new Map([['other.app', 'keep'], ['pob2.ui.layout.layout:old', '{"big":1}'], ['pob2.ui.layout.idx:x', '"bad']]);
  let failNext = false;
  const fake = { get length() { return store.size; }, key: (i) => [...store.keys()][i] ?? null, getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => { if (failNext) { failNext = false; throw new Error('QuotaExceededError'); } store.set(k, String(v)); }, removeItem: (k) => { store.delete(k); } };
  const ls = app.makeLayoutStore(fake);
  assert.equal(ls.get('idx:x'), undefined, 'corrupt JSON → miss');
  assert.equal(ls.get('nope'), undefined);
  ls.set('layout:h1', { layout_hash: 'h1', nodes: [] });
  assert.deepEqual(ls.get('layout:h1'), { layout_hash: 'h1', nodes: [] });
  failNext = true;
  ls.set('layout:h2', { layout_hash: 'h2' });
  assert.deepEqual(ls.get('layout:h2'), { layout_hash: 'h2' });
  assert.equal(store.get('other.app'), 'keep');
  assert.equal(store.has('pob2.ui.layout.layout:old'), false);
  const dead = app.makeLayoutStore({ length: 0, key: () => null, getItem: () => { throw new Error('blocked'); }, setItem: () => { throw new Error('blocked'); }, removeItem: () => {} });
  assert.equal(dead.get('a'), undefined);
  dead.set('a', 1);
});

// @spec CAP-13#5
test('search highlight: SDK search result ids, version-scoped ids, local name fallback', () => {
  assert.deepEqual([...app.searchResultIds({ results: [{ id: 12 }, { node: '0_5:14' }, { id: 'x' }] })], [12, 14]);
  assert.deepEqual([...app.searchResultIds([10, '11'])], [10, 11]);
  assert.deepEqual([...app.searchResultIds({ nodes: [{ id: 3 }] })], [3]);
  assert.equal(app.normNodeId(''), null);
  assert.deepEqual([...app.localSearch(M1_LAYOUT.nodes, 'energy')], [13]);
  assert.deepEqual([...app.localSearch(M1_LAYOUT.nodes, '  LIFE ')].sort((a, b) => a - b), [16, 21, 24]);
  assert.equal(app.localSearch(M1_LAYOUT.nodes, ' ').size, 0);
});

// @spec CAP-13#5, CAP-13#6.2
test('points bar shows tree_state.points verbatim in fixed order', () => {
  const rows = app.pointsRows({ available: 3, ws2: 2, normal: 6, ascendancy: 2, ws1: 1, secondary: 0, extra: 9 });
  assert.deepEqual(rows.map((r) => r.key), ['normal', 'ascendancy', 'secondary', 'ws1', 'ws2', 'available']);
  assert.deepEqual(rows.map((r) => r.text), ['6', '2', '0', '1', '2', '3']);
  assert.deepEqual(app.pointsRows(undefined), []);
});

// @spec CAP-13#6.5
test('parse status → inline highlight class; error diagnostics mark untrustworthy', () => {
  assert.deepEqual(['parsed', 'partial', 'unparsed', 'unknown', undefined].map(app.parseStatusClass), ['ok', 'warn', 'bad', 'info', 'info']);
  assert.equal(app.errorDiagnostics({ diagnostics: [{ severity: 'error' }, { severity: 'warning' }] }).length, 1);
  assert.deepEqual(app.errorDiagnostics({}), []);
});

// ---- M1: summary bindings (zero game math) ----------------------------------

// @spec CAP-13#6.2, CAP-13#10.2, CAP-13#10.3, CAP-11#6.4
test('summary: every displayed number is bound to one SDK field and equals fmtNum(field) (zero game math)', async () => {
  const srv = await startMockServer({ m1: true });
  try {
    const client = new Pob2Client({ url: srv.url, token: srv.token });
    await client.load({ xml: '<PathOfBuilding2/>' });
    const summary = await client.summary();
    const binds = app.summaryBindings(summary);
    assert.ok(binds.length >= 25);
    for (const b of binds) {
      assert.ok(Object.is(app.getPath(summary, b.field), b.raw), `${b.field} bound verbatim`);
      assert.equal(b.text, app.fmtNum(b.raw, b.prec), `${b.field} formatted by the §6.2 rule only`);
      if (typeof b.raw === 'number') assert.equal(b.title, app.fullNum(b.raw));
    }
    const by = Object.fromEntries(binds.map((b) => [b.field, b]));
    for (const k of ['Str', 'Dex', 'Int', 'Life', 'Mana', 'EnergyShield', 'Spirit', 'Armour', 'Evasion', 'BlockChance', 'SpellBlockChance',
      'EffectiveMovementSpeedMod', 'FireResist', 'ColdResist', 'LightningResist', 'ChaosResist']) assert.ok(by[`player.${k}`], k);
    assert.equal(by['player.Life'].text, '1503', 'integers as given');
    assert.equal(by['player.ChaosResist'].text, '-12');
    assert.equal(by['player.SpellBlockChance'].text, '12.50', 'percentages: 2 decimals');
    assert.equal(by['player.PhysicalDamageReduction'].text, '5.12', 'half-even');
    assert.equal(by['player.CombinedDPS'].text, '575.6', 'DPS: 1 decimal');
    assert.equal(by['player.EffectiveMovementSpeedMod'].text, '1.10', 'multipliers: 2 decimals');
    assert.equal(by['player.TotalEHP'].title, (18234.567891234).toPrecision(17), 'full 17-digit value on hover');
    assert.equal(by['minion.Life'].text, '4012.50');
    assert.ok(binds.every((b) => b.field.startsWith('player.') || b.field.startsWith('minion.')));
    const nulls = app.summaryBindings({ player: { Life: null, Mana: 5 } });
    assert.deepEqual(nulls.map((b) => [b.field, b.text]), [['player.Life', '—'], ['player.Mana', '5']]);
    assert.deepEqual(app.summaryBindings({}), []);
    assert.equal(app.getPath({ a: { b: 0 } }, 'a.b'), 0);
    assert.equal(app.getPath({ a: null }, 'a.b'), undefined);
  } finally { await srv.close(); }
});

// ---- M1: items & runes ------------------------------------------------------

// @spec CAP-13#5, CAP-13#6.5
test('items: local vs global lines with parse status, computed values, runes, flasks and charms', async () => {
  const srv = await startMockServer({ m1: true });
  try {
    const client = new Pob2Client({ url: srv.url, token: srv.token });
    await client.load({ xml: '<PathOfBuilding2/>' });
    const ins = await client.inspect();
    const sec = app.inspectSections(ins);
    assert.deepEqual(sec.equipment.map((i) => i.slot), ['Weapon 1', 'Weapon 2', 'Helmet', 'Gloves']);
    assert.deepEqual([sec.flasks.length, sec.charms.length], [1, 1]);
    const helmet = sec.equipment.find((i) => i.slot === 'Helmet');
    const lines = app.itemLines(helmet);
    assert.deepEqual(lines.filter((l) => l.scope === 'local').map((l) => l.text), ['+120 to maximum Energy Shield', '+15% to Fire Resistance']);
    assert.deepEqual(lines.filter((l) => l.scope !== 'local').map((l) => l.parse_status), ['parsed', 'unparsed', 'partial']);
    assert.equal(helmet.computed.EnergyShield, 245);
    assert.equal(app.runesFor(helmet, ins)[0].name, 'Greater Iron Rune');
    assert.equal(app.runesFor({ slot: 'Helmet' }, ins)[0].name, 'Greater Iron Rune', 'falls back to inspect.runes by slot');
    assert.deepEqual(app.runesFor({ slot: 'Boots' }, ins), []);
  } finally { await srv.close(); }
});

// @spec CAP-13#5, CAP-13#6.5
test('item line normalisation accepts strings, local flags and split local/global lists', () => {
  assert.deepEqual(app.normalizeLine('+5 to Strength'), { text: '+5 to Strength', scope: 'global', kind: '', parse_status: '' });
  assert.deepEqual(app.normalizeLine({ line: 'x', local: true, status: 'partial' }), { text: 'x', scope: 'local', kind: '', parse_status: 'partial' });
  const lines = app.itemLines({ local_lines: ['a'], global_lines: [{ text: 'b', parse_status: 'unparsed' }] });
  assert.deepEqual(lines.map((l) => [l.text, l.scope, l.parse_status]), [['a', 'local', ''], ['b', 'global', 'unparsed']]);
  const sec = app.inspectSections({ items: [{ slot: 'Flask 2' }, { slot: 'Charm 1' }, { slot: 'Ring 1' }] });
  assert.deepEqual([sec.equipment.length, sec.flasks.length, sec.charms.length], [1, 1, 1]);
  assert.deepEqual(app.inspectSections(null), { equipment: [], flasks: [], charms: [] });
});
