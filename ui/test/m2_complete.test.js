// node --test: CAP-13 §6.7 M2 completion on the built bundle — Full DPS rows and group toggles, EHP & max-hit card,
// provenance breakdown drill-down, edit sessions with canvas click allocate/deallocate, export, feature gating.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as app from '../dist/app.js';
import { Pob2Client } from '../dist/sdk.js';
import { startMockServer, M2_GROUPS, M1_SUMMARY, PHASE0_METHODS, M1_METHODS, M2_METHODS, M2_FULL_METHODS } from '../../sdk/ts/test/mock-server.js';

const dist = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'dist');

/** Start an m2full mock (or `opts`), connect a client and load a build; `fn(client, build, srv)` runs, then the server closes. */
// @spec CAP-13#5, CAP-11#7.2
async function withServer(opts, fn) {
  const srv = await startMockServer(opts);
  try {
    const client = new Pob2Client({ url: srv.url, token: srv.token });
    await client.connect();
    const build = (await client.load({ xml: '<PathOfBuilding2/>' })).build_id;
    return await fn(client, build, srv);
  } finally { await srv.close(); }
}

/** Every binding `{field, raw, text, title}` is the SDK field at `field` verbatim, formatted only by fmtNum. */
// @spec CAP-13#6.2, CAP-13#10.2
function assertBound(obj, b, prec) {
  assert.ok(Object.is(app.getPath(obj, b.field), b.raw), `${b.field} bound verbatim`);
  assert.equal(b.text, app.fmtNum(b.raw, prec), `${b.field} formatted by fmtNum only`);
  assert.equal(b.title, typeof b.raw === 'number' ? app.fullNum(b.raw) : '');
}

/** App source without comment lines (for the static zero-game-math scans). */
// @spec CAP-13#6.2, CAP-13#10.2
function codeOnly() {
  return fs.readFileSync(path.join(dist, 'app.js'), 'utf8').split('\n').filter((l) => !/^\s*(\/\/|\*|\/\*\*)/.test(l)).join('\n');
}

// ---- Full DPS ---------------------------------------------------------------

// @spec CAP-13#5, CAP-13#6.2, CAP-13#10.2, CAP-11#6.4
test('Full DPS panel: totals and every summary.fullDPS row are SDK fields verbatim via fmtNum (zero game math)', async () => {
  await withServer({ m2full: true }, async (client, b) => {
    const s = await client.summary(b);
    const fd = app.fullDpsView(s);
    assert.deepEqual(fd.totals.map((t) => t.field), ['player.FullDPS', 'player.FullDotDPS']);
    for (const t of fd.totals) assertBound(s, t, 1);
    assert.equal(fd.totals[1].text, '—', 'FullDotDPS null shows a dash, never 0');
    assert.equal(fd.rows.length, s.fullDPS.length);
    fd.rows.forEach((r, i) => {
      assert.equal(r.name, s.fullDPS[i].name);
      assert.equal(r.source, s.fullDPS[i].source);
      assertBound(s, r.dps, 1);
      assertBound(s, r.count, 2);
    });
    assert.deepEqual(fd.rows.map((r) => [r.name, r.dps.text, r.count.text]), [['Ignite', '812.0', '1'], ['Frost Bomb', '2414.2', '1'], ['Contagion', '2475.7', '1']]);
    assert.equal(fd.totals[0].text, app.fmtNum(s.player.FullDPS, 1), 'the total is the engine FullDPS, not a client-side row sum');
    assert.equal(fd.hasPart, false);
    assert.deepEqual(app.fullDpsView(undefined), { totals: [], rows: [], hasPart: false });
    assert.equal(app.fullDpsView({ fullDPS: [{ name: 'X', part: 'p', dps: null }] }).rows[0].dps.text, '—');
    assert.equal(app.fullDpsView({ fullDPS: [{ name: 'X', part: 'p' }] }).hasPart, true);
  });
});

// @spec CAP-13#5, CAP-13#6.4, CAP-13#6.7, CAP-11#7.2, CAP-11#5.3
test('Full DPS group toggles: selection is set membership; routed as a set_fulldps session edit, else set_fulldps', async () => {
  const rows = app.skillGroupRows(M2_GROUPS);
  assert.deepEqual(app.fullDpsSelection(rows, 6, true), [1, 4, 6, 8]);
  assert.deepEqual(app.fullDpsSelection(rows, 4, false), [1, 8]);
  assert.deepEqual(app.fullDpsSelection(rows, 1, true), [1, 4, 8], 'already on stays on');
  assert.deepEqual(app.fullDpsSelection(null, 1, true), []);

  await withServer({ m2full: true }, async (client, b) => {
    assert.deepEqual(app.fullDpsRoute(client.caps), { via: 'session' });
    const r = await app.sendFullDps(client, b, null, app.fullDpsSelection(rows, 4, false));
    assert.equal(r.via, 'session');
    assert.equal(r.session.revision, 1, 'session opened on demand, edit applied as revision 1');
    assert.deepEqual(r.session.history.at(-1).edits, [{ kind: 'set_fulldps', groups: [1, 8] }]);
    const sg = await client.groups(app.sessionReadParams(b, r.session));
    assert.deepEqual(app.skillGroupRows(sg.groups).filter((g) => g.fullDPS).map((g) => g.index), [1, 8], 'session revision has the new selection');
    const committed = await client.groups(b);
    assert.deepEqual(app.skillGroupRows(committed.groups).filter((g) => g.fullDPS).map((g) => g.index), [1, 4, 8], 'committed build untouched until Commit');
    const ss = await client.summary(app.sessionReadParams(b, r.session));
    assert.ok(!app.fullDpsView(ss).rows.some((x) => x.name === 'Frost Bomb'), 'Full DPS rows follow the session revision');
    const again = await app.sendFullDps(client, b, r.session, [1, 4, 6, 8]);
    assert.equal(again.session, r.session, 'an open session is reused');
    assert.equal(r.session.revision, 2);
  });

  await withServer({ m2full: true, features: ['tree_layout', 'breakdown', 'export'] }, async (client, b) => {
    assert.deepEqual(app.fullDpsRoute(client.caps), { via: 'set_fulldps' });
    const r = await app.sendFullDps(client, b, null, [6]);
    assert.equal(r.via, 'set_fulldps');
    assert.equal(r.session, null);
    assert.deepEqual(app.skillGroupRows((await client.groups(b)).groups).filter((g) => g.fullDPS).map((g) => g.index), [6], 'direct set_fulldps publishes on the build');
  });

  await withServer({ m2: true }, async (client, b) => {
    assert.deepEqual(app.fullDpsRoute(client.caps), { via: null, state: 'unavailable', method: 'set_fulldps' });
    await assert.rejects(app.sendFullDps(client, b, null, [1]), (e) => e.code === 'unsupported' && /unavailable\(set_fulldps\)/.test(e.message));
  });
});

// ---- EHP & max hit -------------------------------------------------------------

// @spec CAP-13#5, CAP-13#6.2, CAP-13#10.2, CAP-11#6.4
test('EHP & max-hit card binds TotalEHP, the five max hits, PDR and movement speed verbatim via fmtNum', async () => {
  const ehp = app.ehpBindings(M1_SUMMARY);
  assert.deepEqual(ehp.map((x) => x.field.slice(7)), app.EHP_KEYS, 'fixed order, every key present');
  for (const x of ehp) assertBound(M1_SUMMARY, x, x.prec);
  const by = Object.fromEntries(ehp.map((x) => [x.field, x]));
  assert.equal(by['player.TotalEHP'].text, '18234.57');
  assert.equal(by['player.FireMaximumHitTaken'].text, '21544', 'integers as given');
  assert.equal(by['player.ColdMaximumHitTaken'].text, '21544.12', 'half-even: 21544.125 → 21544.12');
  assert.equal(by['player.ChaosMaximumHitTaken'].text, '4210.33');
  assert.equal(by['player.PhysicalDamageReduction'].text, '5.12', 'half-even: 5.125 → 5.12');
  assert.equal(by['player.PhysicalDamageReduction'].unit, '%');
  assert.equal(by['player.EffectiveMovementSpeedMod'].text, '1.10');
  assert.equal(by['player.ChaosMaximumHitTaken'].title, (4210.333333333333).toPrecision(17));
  const all = app.summaryBindings(M1_SUMMARY);
  for (const k of app.EHP_KEYS) assert.equal(all.filter((x) => x.field === `player.${k}`).length, 1, `${k} rendered exactly once`);
  assert.deepEqual(app.ehpBindings({ player: { TotalEHP: null } }).map((x) => x.text), ['—']);
  assert.deepEqual(app.ehpBindings(undefined), []);
  await withServer({ m2full: true }, async (client, b) => {
    const s = await client.summary(b);
    for (const x of app.ehpBindings(s)) assertBound(s, x, x.prec);
  });
});

// ---- Provenance breakdown -------------------------------------------------------

// @spec CAP-13#5, CAP-13#6.2, CAP-11#5.3
test('breakdown drill-down: tree nodes, formula inputs, BASE/INC/MORE/override buckets and rows are verbatim', async () => {
  await withServer({ m2full: true }, async (client, b) => {
    const r = await client.breakdownTree('Life', { actor: 'player', build: b });
    const v = app.breakdownView(r);
    assert.equal(v.stat, 'Life');
    assert.equal(v.actor, 'player');
    assert.ok(Object.is(v.value.raw, r.value));
    const flat = app.breakdownFlat(v.root);
    assert.deepEqual(flat.map((n) => n.node_id), ['player.Life', 'player.Life/base', 'player.Life/base/item:Helmet', 'player.Life/base/node:12',
      'player.Life/inc', 'player.Life/inc/node:10', 'player.Life/inc/gem:1:1', 'player.Life/inc/config:usePowerCharges']);
    assert.deepEqual(flat.map((n) => n.depth), [0, 1, 2, 2, 1, 2, 2, 2]);
    const raw = [];
    const walk = (n) => { raw.push(n); (n.children ?? []).forEach(walk); };
    walk(r.root);
    flat.forEach((n, i) => {
      assert.ok(Object.is(n.value.raw, raw[i].value), `${n.node_id} value verbatim`);
      assert.equal(n.value.text, app.fmtNum(raw[i].value, 2));
      assert.equal(n.label, raw[i].label);
      (raw[i].rows ?? []).forEach((row, j) => { assert.ok(Object.is(n.rows[j].raw, row.value)); assert.equal(n.rows[j].text, app.fmtNum(row.value, 2)); assert.equal(n.rows[j].mod, row.mod); });
    });
    const root = flat[0];
    assert.equal(root.formula, 'life.total');
    assert.deepEqual(root.inputs.map((x) => [x.name, x.raw, x.text]), [['base', 1336, '1336'], ['inc', 12.5, '12.50'], ['more', 1, '1']]);
    assert.deepEqual(root.buckets.map((x) => [x.bucket, x.raw, x.text]), [['BASE', 1336, '1336'], ['INC', 12.5, '12.50'], ['MORE', 1, '1'], ['override', null, '—']]);
    assert.deepEqual(root.source, { kind: 'derived', ref: 'Life', refText: 'Life', target: null });
    assert.deepEqual(flat[1].rows.map((x) => [x.mod, x.text, x.source.kind, x.source.refText]),
      [['BASE Life (level 97)', '1216', 'base', 'Witch'], ['+80 to maximum Life', '80', 'item', 'Helmet'], ['+40 to maximum Life', '40', 'tree_node', '12']]);
    assert.equal(app.breakdownNode({ node_id: 'x', value: 1, buckets: { BASE: 2, MORE: 1.5 } }).buckets.map((x) => x.bucket).join(), 'BASE,MORE', 'upper-case bucket keys accepted');
    assert.deepEqual(app.breakdownNode({ node_id: 'x', inputs: { a: 1.005 } }, 1).inputs.map((x) => [x.name, x.text]), [['a', '1.0']]);

    const m = app.parseStatChoice('Minion.Life');
    assert.deepEqual(m, { stat: 'Life', actor: 'minion' });
    const mr = await client.breakdownTree(m.stat, { actor: m.actor, build: b });
    const mv = app.breakdownView(mr);
    assert.equal(mv.root.node_id, 'minion.Life');
    assert.ok(Object.is(mv.value.raw, (await client.summary(b)).minion.Life), 'minion breakdown value is the minion summary field');
    const dps = app.breakdownView(await client.breakdownTree('CombinedDPS', { build: b }));
    assert.equal(dps.value.text, app.fmtNum(dps.value.raw, 1), 'DPS breakdowns use 1 decimal');
    await assert.rejects(client.breakdownTree('NoSuchStat', { build: b }), (e) => e.code === 'bad_args');
  });
  assert.deepEqual(app.parseStatChoice('CombinedDPS', 'minion'), { stat: 'CombinedDPS', actor: 'minion' });
  assert.deepEqual(app.parseStatChoice('Life', 'nonsense'), { stat: 'Life', actor: 'player' });
  assert.equal(app.statPrec('IgniteDPS'), 1);
  assert.equal(app.statPrec('Life'), 2);
  assert.equal(app.breakdownView(null), null);
  assert.ok(app.BREAKDOWN_STATS.includes('Minion.Life') && app.BREAKDOWN_STATS.includes('FullDPS') && app.BREAKDOWN_STATS.includes('Spirit'));
});

// @spec CAP-13#5, CAP-11#5.3
test('breakdown source.ref is clickable: tree_node → canvas node, item → slot, gem → group/gem, config → var', async () => {
  await withServer({ m2full: true }, async (client, b) => {
    const flat = app.breakdownFlat(app.breakdownView(await client.breakdownTree('Life', { build: b })).root);
    const targets = Object.fromEntries(flat.filter((n) => n.source).map((n) => [n.node_id, n.source.target]));
    assert.deepEqual(targets['player.Life/base/node:12'], { panel: 'tree', node: 12 });
    assert.deepEqual(targets['player.Life/inc/node:10'], { panel: 'tree', node: 10 });
    assert.deepEqual(targets['player.Life/base/item:Helmet'], { panel: 'items', slot: 'Helmet' });
    assert.deepEqual(targets['player.Life/inc/gem:1:1'], { panel: 'skills', group: 1, index: 1 });
    assert.deepEqual(targets['player.Life/inc/config:usePowerCharges'], { panel: 'config', var: 'usePowerCharges' });
    assert.equal(targets['player.Life'], null, 'derived sources are not links');
    assert.equal(flat.find((n) => n.node_id === 'player.Life/inc/gem:1:1').source.refText, 'group 1 · gem 1');
    const ins = await client.inspect(b);
    assert.ok(ins.items.some((it) => it.slot === targets['player.Life/base/item:Helmet'].slot), 'item target names an inspected slot');
    const gemRow = app.skillGroupRows((await client.groups(b)).groups, ins).find((g) => g.index === 1);
    assert.equal(gemRow.gems[targets['player.Life/inc/gem:1:1'].index - 1].name, 'Raise Spectre', 'gem index is 1-based within the group');
  });
  assert.deepEqual(app.sourceTarget('tree_node', '0_5:59'), { panel: 'tree', node: 59 }, 'version-scoped node ids');
  assert.deepEqual(app.sourceTarget('node', { id: 7 }), { panel: 'tree', node: 7 });
  assert.deepEqual(app.sourceTarget('rune', { slot: 'Body Armour', index: 1 }), { panel: 'items', slot: 'Body Armour' });
  assert.equal(app.sourceTarget('tree_node', null), null);
  assert.equal(app.sourceTarget('base', 'Witch'), null);
  assert.equal(app.sourceInfo(undefined), null);
  const src = codeOnly();
  assert.match(src, /function focusSource\(tab, target\)/);
  assert.match(src, /onclick: \(ev\) => \{ ev\.preventDefault\(\); ev\.stopPropagation\(\); focusSource\(tab, src\.target\); \}/, 'source chips call focusSource');
  assert.match(src, /tv\.pendingFocus = target\.node/, 'a tree target pins and focuses the canvas node');
  assert.match(src, /S\.client\.breakdownTree\(stat, \{ actor, build: tab\.build_id, \.\.\.sessionPart\(tab\) \}\)/, 'the panel calls breakdownTree(stat, {actor})');
});

// ---- Edit sessions & canvas click ----------------------------------------------------

// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3, CAP-11#7.3, CAP-09#5
test('edit session: canvas click allocate / deallocate, undo, redo, diff and commit against the m2full mock', async () => {
  await withServer({ m2full: true }, async (client, b) => {
    const committedBefore = client.latestSnapshot(b);
    const sess = await app.openEditSession(client, b);
    assert.deepEqual([sess.revision, sess.history.length, app.canUndo(sess), app.canRedo(sess)], [0, 1, false, false]);
    const read = () => app.sessionReadParams(b, sess);
    const stateOf = async () => app.indexState(await client.treeState(b, { mode: 0, session: sess.id, revision: sess.revision }));
    const detail = (id) => client.nodeDetail(id, { build: b, mode: 0, session: sess.id, revision: sess.revision });

    // click an unallocated reachable node: allocate its node_detail path
    let st = await stateOf();
    const add = app.clickEdit(14, st.get(14), await detail(14), 0);
    assert.deepEqual(add, { kind: 'add_nodes', ids: [13, 14], mode: 0 });
    const r1 = await app.applySessionEdits(client, sess, [add]);
    assert.deepEqual([sess.revision, sess.snapshot_id], [1, r1.snapshot_id]);
    st = await stateOf();
    assert.deepEqual([st.get(13).allocated, st.get(14).allocated], [true, true], 'tree_state of the new revision');
    const s1 = await client.summary(read());
    assert.deepEqual([s1.session, s1.revision, s1.snapshot_id], [sess.id, 1, sess.snapshot_id]);
    assert.equal(app.isCurrentResult(s1, sess.snapshot_id), true);
    assert.equal(client.latestSnapshot(b), committedBefore, 'session reads never move the committed Snapshot');
    const d1 = app.deltaCells(r1.summary_delta);
    assert.deepEqual(d1.map((c) => c.stat), Object.keys(r1.summary_delta.delta));
    for (const c of d1) {
      assert.ok(Object.is(c.delta.raw, r1.summary_delta.delta[c.stat]), `${c.stat} delta verbatim`);
      assert.ok(Object.is(c.pct.raw, r1.summary_delta.pct[c.stat]), `${c.stat} pct verbatim`);
      assert.equal(c.delta.text, app.fmtNum(c.delta.raw, app.statPrec(c.stat)));
    }
    assert.deepEqual(d1.find((c) => c.stat === 'Life').delta.text, '24');
    assert.deepEqual(d1.find((c) => c.stat === 'Life').pct.text, '1.60');

    // click an allocated node: deallocate it with its orphans
    const rm = app.clickEdit(13, st.get(13), await detail(13), 0);
    assert.deepEqual(rm, { kind: 'remove_nodes', ids: [13, 14] });
    await app.applySessionEdits(client, sess, [rm]);
    st = await stateOf();
    assert.deepEqual([sess.revision, st.get(13).allocated, st.get(14).allocated], [2, false, false]);
    assert.deepEqual(app.historyRows(sess).map((r) => [r.revision, r.current, r.edits]),
      [[0, false, []], [1, false, ['add_nodes ids=13,14 mode=0']], [2, true, ['remove_nodes ids=13,14']]]);

    // undo / redo move the pointer; the history list is kept
    await app.stepSession(client, sess, 'undo');
    assert.deepEqual([sess.revision, app.canUndo(sess), app.canRedo(sess)], [1, true, true]);
    st = await stateOf();
    assert.equal(st.get(14).allocated, true, 'undo restores revision 1');
    await app.stepSession(client, sess, 'redo');
    assert.deepEqual([sess.revision, app.canRedo(sess)], [2, false]);
    await app.stepSession(client, sess, 'undo');
    assert.equal(client.latestRevision(sess.id), 1, 'SDK tracks the session pointer');

    // apply after undo drops the redo tail
    await app.applySessionEdits(client, sess, [app.clickEdit(19, (await stateOf()).get(19), await detail(19), 0)]);
    assert.deepEqual(sess.history.map((x) => x.revision), [0, 1, 3]);
    assert.deepEqual([sess.revision, app.canRedo(sess)], [3, false]);

    // diff any two revisions
    const diff = await client.sessionDiff(sess.id, 0, sess.revision);
    const dv = app.diffView(diff);
    assert.deepEqual(dv.edits, ['add_nodes ids=13,14 mode=0', 'add_nodes ids=19 mode=0']);
    assert.deepEqual(dv.paths, ['passives.hashes']);
    for (const r of dv.rows) {
      const od = diff.output_deltas[r.stat];
      for (const k of ['from', 'to', 'delta']) assert.ok(Object.is(r[k].raw, od[k]), `${r.stat}.${k} verbatim`);
      assert.equal(r.pct.text, app.fmtNum(od.pct, 2));
    }
    assert.equal(dv.rows.find((r) => r.stat === 'Life').delta.text, '36');

    // commit publishes the revision; the committed tree now has the nodes
    const c = await app.commitEditSession(client, sess);
    assert.deepEqual(sess.committed, { revision: 3, snapshot_id: c.snapshot_id });
    assert.equal(client.latestSnapshot(b), c.snapshot_id, 'session_commit moves the committed Snapshot');
    assert.notEqual(c.snapshot_id, committedBefore);
    const committed = app.indexState(await client.treeState(b, { mode: 0 }));
    assert.deepEqual([13, 14, 19].map((id) => committed.get(id).allocated), [true, true, true]);
    assert.deepEqual(app.historyRows(sess).filter((r) => r.committed).map((r) => r.revision), [3]);
  });
});

// @spec CAP-13#5, CAP-13#6.4, CAP-11#5.3
test('clickEdit: granted / class-start / unreachable nodes and failed details give no edit; Ctrl+Z / Ctrl+Y shortcuts', () => {
  const d = { path: [13, 14], orphans_if_removed: [11, 12] };
  assert.equal(app.clickEdit(1, { id: 1, allocated: true, source: 'class_start' }, d), null);
  assert.equal(app.clickEdit(23, { id: 23, allocated: true, source: 'granted' }, d), null);
  assert.equal(app.clickEdit(22, { id: 22, allocated: true, source: 'instilled' }, d), null);
  assert.equal(app.clickEdit(19, { id: 19, allocated: false, reachable: false }, d), null);
  assert.equal(app.clickEdit(14, undefined, d), null);
  assert.equal(app.clickEdit(14, { allocated: false }, { error: { code: 'x' } }), null);
  assert.equal(app.clickEdit(14, { allocated: false }, undefined), null);
  assert.deepEqual(app.clickEdit(10, { allocated: true, source: 'allocated' }, d), { kind: 'remove_nodes', ids: [10, 11, 12] });
  assert.deepEqual(app.clickEdit(10, { allocated: true }, { orphans_if_removed: [10] }), { kind: 'remove_nodes', ids: [10] }, 'deduplicated');
  assert.deepEqual(app.clickEdit(14, { allocated: false, reachable: true }, d, 2), { kind: 'add_nodes', ids: [13, 14], mode: 2 });
  assert.deepEqual(app.clickEdit(30, { allocated: false }, {}, 1), { kind: 'add_nodes', ids: [30], mode: 1 });
  const k = (key, mods = {}) => app.historyShortcut({ key, ...mods });
  assert.equal(k('z', { ctrlKey: true }), 'undo');
  assert.equal(k('Z', { ctrlKey: true, shiftKey: true }), 'redo');
  assert.equal(k('y', { ctrlKey: true }), 'redo');
  assert.equal(k('z', { metaKey: true }), 'undo');
  assert.equal(k('z'), null);
  assert.equal(k('z', { ctrlKey: true, altKey: true }), null);
  assert.equal(k('x', { ctrlKey: true }), null);
  assert.equal(app.historyShortcut(null), null);
  assert.deepEqual(app.sessionReadParams('b1', null), { build: 'b1' });
  assert.deepEqual(app.sessionReadParams('b1', { id: 'x1', revision: 4 }), { build: 'b1', session: 'x1', revision: 4 });
  assert.equal(app.editSummary({ kind: 'set_fulldps', groups: [1, 8] }), 'set_fulldps groups=1,8');
  assert.equal(app.editSummary({ kind: 'set_main', group: 4 }), 'set_main group=4');
  assert.deepEqual(app.historyRows(null), []);
  assert.deepEqual(app.deltaCells({ delta: { Life: 3 }, pct: { Life: null } }).map((c) => [c.delta.text, c.pct.text]), [['3', '—']], 'pct null → —');
  const src = codeOnly();
  assert.match(src, /document\.addEventListener\('keydown', onGlobalKey\)/, 'shortcuts wired at boot');
  assert.match(src, /if \(n && !ev\.shiftKey && clickEditsOn\(tab\)\) \{ treeClickEdit\(tab, n\.id\); return; \}/, 'canvas click edits allocation');
  assert.match(src, /const edit = clickEdit\(id, st, d, tv\.data\.mode\)/);
  assert.match(src, /S\.client\.treeState\(tab\.build_id, \{ mode, \.\.\.sessionPart\(tab\) \}\)/, 'tree_state re-read on the session revision');
  assert.match(src, /S\.client\.summary\(sessionReadParams\(tab\.build_id, tab\.session\)\)/, 'summary re-read on the session revision');
});

// @spec CAP-13#4, CAP-13#6.4, CAP-11#5.3
test('stale base revision is a conflict; a conflicting apply leaves the session record unchanged', async () => {
  await withServer({ m2full: true }, async (client, b) => {
    const a = await app.openEditSession(client, b);
    await app.applySessionEdits(client, a, [{ kind: 'add_nodes', ids: [13], mode: 0 }]);
    const stale = { ...a, revision: 0, history: [...a.history] };
    await assert.rejects(app.applySessionEdits(client, stale, [{ kind: 'add_nodes', ids: [14], mode: 0 }]), (e) => e.code === 'conflict');
    assert.deepEqual([stale.revision, stale.history.length], [0, 2], 'nothing recorded on failure');
    await assert.rejects(app.stepSession(client, a, 'redo'), (e) => e.code === 'conflict');
    assert.equal(a.revision, 1);
  });
});

// ---- Export ------------------------------------------------------------------

// @spec CAP-13#5, CAP-13#6.4, CAP-11#7.2
test('export XML and share code of the committed build and of a session revision without committing', async () => {
  await withServer({ m2full: true }, async (client, b) => {
    const x = await app.runExport(client, 'xml', b, null, null);
    assert.equal(x.format, 'xml');
    assert.match(x.text, /^<PathOfBuilding2>/);
    assert.match(x.text, /nodes="1,10,11,12,15,16/);
    assert.equal(x.text, x.result.xml, 'text is the response field verbatim');
    assert.equal(x.session, null);
    const sess = await app.openEditSession(client, b);
    await app.applySessionEdits(client, sess, [{ kind: 'add_nodes', ids: [13, 14], mode: 0 }]);
    const sx = await app.runExport(client, 'xml', b, sess, sess.revision);
    assert.deepEqual([sx.session, sx.revision], [sess.id, 1]);
    assert.match(sx.text, /nodes="1,10,11,12,13,14,15/);
    const r0 = await app.runExport(client, 'xml', b, sess, 0);
    assert.equal(r0.text, x.text, 'revision 0 equals the committed build');
    const code = await app.runExport(client, 'code', b, sess, sess.revision);
    assert.equal(code.format, 'code');
    assert.equal(code.text, code.result.code);
    assert.equal(Buffer.from(code.text, 'base64url').toString('utf8'), sx.text, 'share code encodes the same revision');
    assert.match((await app.runExport(client, 'xml', b, null, null)).text, /nodes="1,10,11,12,15,16/, 'export never commits');
  });
  assert.deepEqual(app.exportParams('code', 'b1', { id: 'x1' }, 2), { format: 'code', build: 'b1', session: 'x1', revision: 2 });
  assert.deepEqual(app.exportParams('xml', 'b1', { id: 'x1' }, null), { format: 'xml', build: 'b1' }, 'null revision = committed build');
  assert.deepEqual(app.exportParams('bogus', 'b1'), { format: 'xml', build: 'b1' });
  assert.equal(app.exportText({ format: 'code', code: 'abc', xml: '<x/>' }), 'abc');
  assert.equal(app.exportText(null), '');
  assert.equal(app.exportFileName('moonlaif.xml', 'xml', null), 'moonlaif.xml');
  assert.equal(app.exportFileName('my build', 'code', 3), 'my_build-r3.txt');
  assert.equal(app.exportFileName('', 'xml', 0), 'build-r0.xml');
  const src = codeOnly();
  assert.match(src, /navigator\.clipboard\.writeText\(text\)/, 'copy button');
  assert.match(src, /URL\.createObjectURL\(new Blob\(\[text\]/, 'download button');
});

// ---- Feature gating ------------------------------------------------------------

// @spec CAP-13#6.7, CAP-13#7, CAP-11#5.3, CAP-11#7.2
test('feature gating: breakdown / edit history / export panels show unavailable(feature) until advertised', async () => {
  const panels = ['breakdown', 'history', 'export'].map((id) => app.PANELS.find((p) => p.id === id));
  assert.ok(panels.every((p) => p && !p.future && p.milestone === 'M2'), 'drawn panels, not placeholders');
  const probe = async (opts) => {
    const srv = await startMockServer(opts);
    try {
      const caps = await new Pob2Client({ url: srv.url, token: srv.token }).connect();
      return [...panels.map((p) => app.unavailableLabel(app.panelState(p, caps))), app.unavailableLabel(app.editSessionState(caps))];
    } finally { await srv.close(); }
  };
  assert.deepEqual(await probe({}), ['unavailable(breakdown)', 'unavailable(edit_session)', 'unavailable(export)', 'unavailable(edit_session)']);
  assert.deepEqual(await probe({ m2: true }), ['unavailable(breakdown)', 'unavailable(edit_session)', 'unavailable(export)', 'unavailable(edit_session)']);
  assert.deepEqual(await probe({ m2full: true }), ['ready', 'ready', 'ready', 'ready']);
  assert.deepEqual(await probe({ m2full: true, features: ['tree_layout', 'export'] }), ['unavailable(breakdown)', 'unavailable(edit_session)', 'ready', 'unavailable(edit_session)']);
  const methods = [...PHASE0_METHODS, ...M1_METHODS, ...M2_METHODS, ...M2_FULL_METHODS];
  const feats = ['tree_layout', 'breakdown', 'edit_session', 'export'];
  const without = (m) => ({ features: feats, methods: methods.filter((x) => x !== m) });
  assert.deepEqual(app.panelState(panels[0], without('breakdown_tree')), { state: 'unavailable', method: 'breakdown_tree' }, 'feature advertised, method missing');
  assert.deepEqual(app.panelState(panels[1], without('session_commit')), { state: 'unavailable', method: 'session_commit' });
  assert.deepEqual(app.panelState(panels[2], without('export')), { state: 'unavailable', method: 'export' });
  assert.deepEqual(app.editSessionState(without('session_apply')), { state: 'unavailable', method: 'session_apply' });
  assert.deepEqual(app.fullDpsRoute(without('session_apply')), { via: 'set_fulldps' }, 'falls back to set_fulldps');
  assert.deepEqual(app.SESSION_METHODS, ['session_open', 'session_apply', 'session_undo', 'session_redo', 'session_diff', 'session_commit']);
  const src = codeOnly();
  for (const v of ['viewBreakdown', 'viewHistory', 'viewExport']) assert.match(src, new RegExp(`panel\\.id === '\\w+' \\? ${v}\\(\\)`), `${v} rendered by render()`);
});

// ---- Static zero-game-math scan over the new code ----------------------------------------

// @spec CAP-13#6.2, CAP-13#10.2
test('zero game math: no arithmetic on Full DPS, EHP / max-hit, delta, pct or breakdown values in app.js', () => {
  const src = codeOnly();
  const keys = ['FullDPS', 'FullDotDPS', 'TotalEHP', ...app.EHP_KEYS, 'dps', 'count', 'delta', 'pct', 'raw', 'summary_delta', 'output_deltas', 'buckets'].join('|');
  const bad = [
    new RegExp(`\\.(${keys})\\b\\s*(?:[-+*/%]|\\*\\*)(?!=)`, 'g'),
    new RegExp(`(?:[-*/%]|[^+]\\+)\\s*[\\w$.?]*\\.(${keys})\\b`, 'g'),
    new RegExp(`\\[['"](${keys})['"]\\]\\s*[-+*/%]`, 'g'),
    /\.reduce\(\s*\([^)]*\)\s*=>[^)]*\+/g,
    /Math\.(round|floor|ceil|trunc|max|min|abs)\([^)]*\b(raw|dps|delta|pct|value|summary|player)\b/g,
  ];
  const hits = bad.flatMap((re) => [...src.matchAll(re)].map((m) => m[0]));
  assert.deepEqual(hits, [], `arithmetic on engine values: ${hits.join(' | ')}`);
  assert.match(src, /function fullDpsSection\(s\)/);
  assert.match(src, /const fd = fullDpsSection\(s\)/, 'summary renders the Full DPS section');
  assert.match(src, /'data-fulldps': String\(r\.index\)/, 'skills cards carry Full DPS checkboxes');
  assert.match(src, /title: 'EHP & max hit'/);
});
