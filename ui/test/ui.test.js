// node --test: UI pure helpers (from the built bundle) + static checks on ui/dist.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as app from '../dist/app.js';
import { runChecks } from '../check.mjs';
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
