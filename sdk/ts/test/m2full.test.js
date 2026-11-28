// node --test suite for the CAP-13 M2-complete SDK surface: set_fulldps, allocate/deallocate, breakdown(_tree),
// export and edit sessions (CAP-11 §5.3, §7.2) over HTTP and WebSocket against the mock loopback server.
import { test, describe, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { Pob2Client, Pob2Error, makeEdit } from '../src/index.js';
import { startMockServer, M2_FULL_METHODS, M2_FULL_FEATURES, M2_FULL_DELTA_STATS, M2_FULL_HANDLERS } from './mock-server.js';

// @spec CAP-11#5.5
const deferred = () => { let resolve; const promise = new Promise((r) => { resolve = r; }); return { promise, resolve }; };
// @spec CAP-11#5.5
const tick = (ms = 5) => new Promise((r) => setTimeout(r, ms));
// @spec CAP-11#5.3
const callsOf = (srv, method) => srv.state.calls.filter((c) => c.method === method);
// @spec CAP-11#5.3
const lastParams = (srv, method) => callsOf(srv, method).at(-1)?.params;

for (const transport of ['http', 'ws']) {
  describe(`M2 complete over ${transport}`, () => {
    let srv; let c; let build;
    before(async () => {
      srv = await startMockServer({ m2full: true });
      c = new Pob2Client({ url: srv.url, token: srv.token, transport });
      build = (await c.load({ xml: '<PathOfBuilding2/>', name: 'moonlaif' })).build_id;
    });
    after(async () => { c.close(); await srv.close(); });

    // @spec CAP-11#5.2, CAP-11#5.3, CAP-13#6.7
    test('capabilities advertise breakdown, edit_session and export with every M2 method', () => {
      for (const f of ['breakdown', 'edit_session', 'export']) assert.equal(c.hasFeature(f), true, f);
      assert.deepEqual(c.caps.features, M2_FULL_FEATURES);
      for (const m of M2_FULL_METHODS) assert.equal(c.supports(m), true, m);
    });

    // @spec CAP-11#7.2, CAP-11#6.4
    test('setFullDps: index list, "all", "none" and the params-object form; publishes a new Snapshot', async () => {
      const s0 = c.latestSnapshot(build);
      const r = await c.setFullDps([4, 8], build);
      assert.deepEqual(lastParams(srv, 'set_fulldps'), { groups: [4, 8], build });
      assert.deepEqual(r.groups.filter((g) => g.includeInFullDPS).map((g) => g.index), [4, 8]);
      assert.notEqual(r.snapshot_id, s0);
      assert.equal(c.latestSnapshot(build), r.snapshot_id, 'a mutation response is authoritative');
      assert.deepEqual((await c.setFullDps('all', build)).groups.filter((g) => g.includeInFullDPS).length, 5);
      assert.deepEqual((await c.setFullDps('none')).groups.filter((g) => g.includeInFullDPS), []);
      assert.deepEqual(lastParams(srv, 'set_fulldps'), { groups: 'none' }, 'no build ⇒ the last build');
      await c.setFullDps({ groups: [1, 4, 8], build });
      assert.deepEqual(lastParams(srv, 'set_fulldps'), { groups: [1, 4, 8], build });
      await c.setFulldps({ groups: [1, 4, 8], build });
      assert.deepEqual(lastParams(srv, 'set_fulldps'), { groups: [1, 4, 8], build }, 'older spelling still sends set_fulldps');
      const sum = await c.summary(build);
      assert.deepEqual(sum.fullDPS.map((x) => x.source), ['Raise Spectre (Infernal Legion)', 'Frost Bomb', 'Contagion']);
    });

    // @spec CAP-11#7.2, CAP-11#9
    test('setFullDps rejects bad groups locally with bad_args; nothing is sent', async () => {
      const before = srv.state.calls.length;
      for (const g of [undefined, null, 'some', [0], [1.5], ['4']]) {
        await assert.rejects(c.setFullDps(g, build), (e) => e instanceof Pob2Error && e.code === 'bad_args' && e.method === 'set_fulldps', JSON.stringify(g));
      }
      assert.equal(srv.state.calls.length, before);
    });

    // @spec CAP-11#7.2
    test('allocate / deallocate: id list or single id, build as string or params; info comes back on a new Snapshot', async () => {
      const a = await c.allocate([13, 14], build);
      assert.deepEqual(lastParams(srv, 'allocate'), { build, ids: [13, 14] });
      assert.equal(a.allocatedNodes, 130);
      assert.equal(c.latestSnapshot(build), a.snapshot_id);
      const d = await c.deallocate(14, { build });
      assert.deepEqual(lastParams(srv, 'deallocate'), { build, ids: [14] });
      assert.equal(d.allocatedNodes, 129);
      await c.deallocate({ ids: [13], build });
      assert.deepEqual(lastParams(srv, 'deallocate'), { ids: [13], build }, 'params-object form');
      const before = srv.state.calls.length;
      await assert.rejects(c.allocate([], build), { code: 'bad_args' });
      await assert.rejects(c.allocate(['x'], build), { code: 'bad_args' });
      await assert.rejects(c.deallocate(-1, build), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, before);
      await assert.rejects(c.allocate([424242], build), (e) => e.code === 'bad_args' && e.data.diagnostic === 'tree.unknown_node', 'server-side errors surface verbatim');
    });

    // @spec CAP-11#5.3, CAP-08#4
    test('breakdownTree: stat + actor/build params; stable node ids, values, buckets, rows and source refs', async () => {
      const r = await c.breakdownTree('Life', { build });
      assert.deepEqual(lastParams(srv, 'breakdown_tree'), { build, stat: 'Life' });
      assert.equal(r.stat, 'Life');
      assert.equal(r.actor, 'player');
      assert.equal(r.root.node_id, 'player.Life');
      assert.equal(r.root.value, (await c.summary(build)).player.Life, 'root value is the summary value');
      assert.deepEqual(r.root.buckets, { base: 1336, inc: 12.5, more: 1, override: null });
      assert.deepEqual(r.root.children.map((n) => n.node_id), ['player.Life/base', 'player.Life/inc']);
      const kinds = r.root.children.flatMap((n) => n.children.map((k) => [k.source.kind, k.source.ref]));
      assert.deepEqual(kinds, [['item', 'Helmet'], ['tree_node', 12], ['tree_node', 10], ['gem', { group: 1, index: 1 }], ['config', 'usePowerCharges']]);
      const m = await c.breakdownTree('Life', { actor: 'minion', build });
      assert.deepEqual(lastParams(srv, 'breakdown_tree'), { actor: 'minion', build, stat: 'Life' });
      assert.equal(m.root.value, 4012.5);
      await c.breakdownTree('Life', build);
      assert.deepEqual(lastParams(srv, 'breakdown_tree'), { build, stat: 'Life' }, 'a string second argument is the build');
      await c.breakdownTree({ stat: 'Spirit', build });
      assert.deepEqual(lastParams(srv, 'breakdown_tree'), { stat: 'Spirit', build }, 'params-object form');
      await assert.rejects(c.breakdownTree('NoSuchStat', { build }), (e) => e.code === 'bad_args' && e.data.diagnostic === 'sweep.unknown_stat');
    });

    // @spec CAP-11#7.2, CAP-11#5.3
    test('breakdown (flat) returns formula inputs and buckets; empty stat is rejected locally', async () => {
      const r = await c.breakdown('Life', { build });
      assert.deepEqual(lastParams(srv, 'breakdown'), { build, stat: 'Life' });
      assert.equal(r.formula, 'life.total');
      assert.deepEqual(r.inputs.map((i) => i.name), ['base', 'inc', 'more']);
      assert.equal(r.children, undefined);
      const before = srv.state.calls.length;
      await assert.rejects(c.breakdown(''), { code: 'bad_args' });
      await assert.rejects(c.breakdownTree(undefined), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, before);
    });

    // @spec CAP-11#7.2, CAP-13#6.4
    test('exportBuild: XML and share code of the committed build; format validated locally', async () => {
      const x = await c.exportBuild({ build });
      assert.deepEqual(lastParams(srv, 'export'), { build });
      assert.match(x.xml, /^<PathOfBuilding2>/);
      const code = await c.exportBuild({ format: 'code', build });
      assert.deepEqual(lastParams(srv, 'export'), { format: 'code', build });
      assert.equal(Buffer.from(code.code, 'base64url').toString('utf8'), (await c.exportBuild({ format: 'xml', build })).xml, 'share code encodes the same XML');
      const before = srv.state.calls.length;
      await assert.rejects(c.exportBuild({ format: 'json', build }), { code: 'bad_args' });
      await assert.rejects(c.exportBuild({ revision: 2 }), { code: 'bad_args' }, 'a revision needs a session');
      assert.equal(srv.state.calls.length, before);
      assert.match((await c.export({ build })).xml, /<Spec/, 'raw export() still works');
    });

    // @spec CAP-11#5.3, CAP-11#5.5, CAP-13#6.4
    test('edit session: open, apply, undo, redo, diff, commit; revisions keep their Snapshots', async () => {
      const committed = c.latestSnapshot(build);
      const o = await c.sessionOpen(build);
      assert.deepEqual(lastParams(srv, 'session_open'), { build });
      assert.equal(o.revision, 0);
      assert.equal(c.latestRevision(o.session), 0);
      const a1 = await c.sessionApply(o.session, 0, [makeEdit('add_nodes', { ids: [13], mode: 0 })]);
      assert.deepEqual(lastParams(srv, 'session_apply'), { session: o.session, base_revision: 0, edits: [{ kind: 'add_nodes', ids: [13], mode: 0 }] });
      assert.equal(a1.revision, 1);
      assert.deepEqual(Object.keys(a1.summary_delta.delta), M2_FULL_DELTA_STATS);
      assert.equal(a1.summary_delta.delta.Life, 12);
      const a2 = await c.sessionApply(o.session, null, [makeEdit('set_fulldps', { groups: [4] })]);
      assert.equal(lastParams(srv, 'session_apply').base_revision, 1, 'null base ⇒ latestRevision');
      assert.equal(c.latestRevision(o.session), 2);
      const st = await c.treeState(build, { session: o.session, revision: 1 });
      assert.equal(st.nodes.find((n) => n.id === 13).allocated, true, 'reads run on the named revision');
      const g = await c.groups({ build, session: o.session });
      assert.deepEqual(g.groups.filter((x) => x.includeInFullDPS).map((x) => x.index), [4]);
      assert.equal(c.latestSnapshot(build), committed, 'session results never move the committed Snapshot');

      const u = await c.sessionUndo(o.session);
      assert.deepEqual([u.revision, u.snapshot_id], [1, a1.snapshot_id], 'undo is a pointer move to the kept revision');
      assert.equal(c.latestRevision(o.session), 1);
      const r = await c.sessionRedo(o.session);
      assert.deepEqual([r.revision, r.snapshot_id], [2, a2.snapshot_id]);

      const d = await c.sessionDiff(o.session, 0, 2);
      assert.deepEqual(lastParams(srv, 'session_diff'), { session: o.session, from: 0, to: 2 });
      assert.deepEqual(d.edits.map((e) => e.kind), ['add_nodes', 'set_fulldps']);
      assert.deepEqual(d.build_diff, ['passives.hashes', 'skills.fullDPS']);
      assert.equal(d.output_deltas.Life.delta, 12);
      await c.sessionDiff({ session: o.session, from: 2, to: 0 });
      assert.deepEqual(lastParams(srv, 'session_diff'), { session: o.session, from: 2, to: 0 }, 'params-object form');

      const x = await c.exportBuild({ session: o.session, revision: 1 });
      assert.match(x.xml, /nodes="[^"]*\b13\b/, 'export works from any revision without committing');
      assert.equal(c.latestSnapshot(build), committed);

      const cm = await c.sessionCommit(o.session);
      assert.deepEqual(lastParams(srv, 'session_commit'), { session: o.session });
      assert.notEqual(cm.snapshot_id, committed);
      assert.equal(c.latestSnapshot(build), cm.snapshot_id, 'commit publishes the revision as the build Snapshot');
      const sum = await c.summary(build);
      assert.equal(sum.snapshot_id, cm.snapshot_id);
      assert.deepEqual(sum.fullDPS.map((row) => row.source), ['Frost Bomb']);
    });

    // @spec CAP-11#5.3, CAP-11#9, CAP-13#6.4
    test('stale base_revision ⇒ conflict; apply after undo discards the redo tail', async () => {
      const o = await c.sessionOpen(build);
      await c.sessionApply(o.session, 0, [makeEdit('add_nodes', { ids: [13] })]);
      await assert.rejects(c.sessionApply(o.session, 0, [makeEdit('add_nodes', { ids: [14] })]),
        (e) => e.code === 'conflict' && e.data.base_revision === 0 && e.data.current_revision === 1 && e.method === 'session_apply');
      await c.sessionUndo(o.session);
      const n = await c.sessionApply(o.session, 0, [makeEdit('set_main', { group: 4 })]);
      assert.equal(n.revision, 2);
      await assert.rejects(c.sessionRedo(o.session), (e) => e.code === 'conflict' && /redo/.test(e.message));
      const d = await c.sessionDiff(o.session, 0, 2);
      assert.deepEqual(d.edits.map((e) => e.kind), ['set_main']);
      await assert.rejects(c.sessionDiff(o.session, 0, 1), { code: 'not_found' }, 'the discarded revision is gone');
    });

    // @spec CAP-11#5.3, CAP-11#9
    test('session arguments are validated locally; nothing is sent', async () => {
      const before = srv.state.calls.length;
      await assert.rejects(c.sessionApply('', 0, [makeEdit('add_nodes', { ids: [13] })]), { code: 'bad_args' });
      await assert.rejects(c.sessionApply('never-seen', null, [makeEdit('add_nodes', { ids: [13] })]), (e) => e.code === 'bad_args' && e.data.base_revision === null);
      await assert.rejects(c.sessionApply('x1', -1, [makeEdit('add_nodes', { ids: [13] })]), { code: 'bad_args' });
      await assert.rejects(c.sessionApply('x1', 0, []), { code: 'bad_args' });
      await assert.rejects(c.sessionApply('x1', 0, ['add_nodes']), { code: 'bad_args' });
      await assert.rejects(c.sessionUndo(undefined), { code: 'bad_args' });
      await assert.rejects(c.sessionRedo(''), { code: 'bad_args' });
      await assert.rejects(c.sessionCommit(null), { code: 'bad_args' });
      await assert.rejects(c.sessionDiff('x1', 0, 'two'), { code: 'bad_args' });
      assert.equal(srv.state.calls.length, before);
      assert.throws(() => makeEdit(''), { code: 'bad_args' });
      assert.deepEqual(makeEdit('remove_nodes', { ids: [1] }), { kind: 'remove_nodes', ids: [1] });
    });
  });
}

describe('M2 complete: gating and stale revisions', () => {
  // @spec CAP-11#5.2, CAP-11#9, CAP-13#6.7
  test('Phase 0 / M1 / M2 servers: every M2-complete method is unsupported without a request', async () => {
    for (const opts of [{}, { m1: true }, { m2: true }]) {
      const srv = await startMockServer(opts);
      try {
        const c = new Pob2Client({ url: srv.url, token: srv.token });
        await c.connect();
        const before = srv.state.calls.length;
        const byFeature = [
          [c.breakdownTree('Life', 'b1'), 'breakdown'], [c.breakdown('Life'), 'breakdown'],
          [c.exportBuild({ format: 'code' }), 'export'], [c.sessionOpen('b1'), 'edit_session'],
          [c.sessionApply('x1', 0, [makeEdit('add_nodes', { ids: [13] })]), 'edit_session'], [c.sessionUndo('x1'), 'edit_session'],
          [c.sessionRedo('x1'), 'edit_session'], [c.sessionDiff('x1', 0, 1), 'edit_session'], [c.sessionCommit('x1'), 'edit_session'],
        ];
        for (const [p, f] of byFeature) await assert.rejects(p, (e) => e.code === 'unsupported' && e.data.feature === f, f);
        for (const [p, m] of [[c.setFullDps([4]), 'set_fulldps'], [c.allocate([13]), 'allocate'], [c.deallocate([13]), 'deallocate']]) {
          await assert.rejects(p, (e) => e.code === 'unsupported' && e.data.method === m && e.data.feature === undefined, m);
        }
        assert.equal(srv.state.calls.length, before);
        for (const m of M2_FULL_METHODS) assert.equal(c.supports(m), false, m);
      } finally { await srv.close(); }
    }
  });

  // @spec CAP-11#5.2, CAP-11#9
  test('feature advertised but method missing from capabilities.methods ⇒ unsupported(method)', async () => {
    const srv = await startMockServer({ m2: true, features: ['tree_layout', 'breakdown', 'edit_session', 'export'] });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token });
      await c.connect();
      await assert.rejects(c.breakdownTree('Life'), (e) => e.code === 'unsupported' && e.data.method === 'breakdown_tree' && !e.data.feature);
      await assert.rejects(c.sessionOpen(), (e) => e.code === 'unsupported' && e.data.method === 'session_open');
      await assert.rejects(c.exportBuild(), (e) => e.code === 'unsupported' && e.data.method === 'export');
    } finally { await srv.close(); }
  });

  for (const transport of ['http', 'ws']) {
    // @spec CAP-11#5.5, CAP-11#5.3, CAP-13#4
    test(`a session read answered after a newer revision is dropped as stale; pinned revisions pass (${transport})`, async () => {
      let gate = null;
      // Answers from the revision current when the read *started*, optionally after a gate.
      const slowOf = (name) => async (p, ctx) => {
        const at = ctx.state.sessions.get(p.session).ptr;
        if (gate) await gate.promise;
        return M2_FULL_HANDLERS[name]({ ...p, revision: p.revision ?? at }, ctx);
      };
      const srv2 = await startMockServer({ m2full: true, handlers: { breakdown_tree: slowOf('breakdown_tree'), tree_state: slowOf('tree_state') } });
      try {
        const c = new Pob2Client({ url: srv2.url, token: srv2.token, transport });
        const diags = [];
        c.on('diagnostic', (d) => diags.push(d));
        const build = (await c.load({ xml: '<x/>' })).build_id;
        const committed = c.latestSnapshot(build);
        const o = await c.sessionOpen(build);
        await c.sessionApply(o.session, 0, [makeEdit('add_nodes', { ids: [13] })]);
        gate = deferred();
        const seen = srv2.state.calls.length;
        const reads = [c.breakdownTree('Life', { session: o.session }), c.treeState(build, { session: o.session })]
          .map((r) => r.then((v) => ({ ok: v }), (e) => ({ err: e })));
        for (let i = 0; i < 200 && srv2.state.calls.length < seen + 2; i++) await tick();
        await c.sessionApply(o.session, 1, [makeEdit('add_nodes', { ids: [14] })]);
        gate.resolve(); gate = null;
        for (const r of await Promise.all(reads)) assert.ok(r.err?.stale && r.err.code === 'stale', JSON.stringify(r.ok?.revision ?? r.err?.code));
        assert.equal(diags.filter((d) => d.code === 'sdk.stale_response').length, 2);
        assert.equal(diags.at(-1).data.session, o.session);
        const fresh = await c.breakdownTree('Life', { session: o.session });
        assert.equal(fresh.revision, 2);
        assert.equal(fresh.root.value, 1503 + 24, 'fresh read sees both allocations');
        const pinned = await c.treeState(build, { session: o.session, revision: 1 });
        assert.equal(pinned.revision, 1, 'an explicitly pinned revision is never dropped');
        assert.equal(c.latestSnapshot(build), committed, 'session-scoped results never supersede the committed Snapshot');
        assert.equal((await c.summary(build)).snapshot_id, committed, 'committed reads still pass');
        c.close();
      } finally { await srv2.close(); }
    });
  }

  // @spec CAP-11#5.5, CAP-11#5.3
  test('session_commit notifies snapshot_changed and is authoritative over older committed reads (WebSocket)', async () => {
    let gate = null;
    const srv = await startMockServer({
      m2full: true,
      handlers: {
        info: async (p, ctx) => { const b = ctx.state.builds.get(p.build); const at = b.snapshot_id; if (gate) await gate.promise; return { build_id: b.id, snapshot_id: at }; },
      },
    });
    try {
      const c = new Pob2Client({ url: srv.url, token: srv.token, transport: 'ws' });
      const changed = [];
      c.on('snapshot_changed', (n) => changed.push(n));
      const build = (await c.load({ xml: '<x/>' })).build_id;
      const o = await c.sessionOpen(build);
      await c.sessionApply(o.session, 0, [makeEdit('add_nodes', { ids: [13] })]);
      gate = deferred();
      const read = c.info(build).then((v) => ({ ok: v }), (e) => ({ err: e }));
      for (let i = 0; i < 200 && !callsOf(srv, 'info').length; i++) await tick();
      const cm = await c.sessionCommit(o.session);
      gate.resolve(); gate = null;
      assert.ok((await read).err?.stale, 'info started before the commit is dropped');
      for (let i = 0; i < 100 && !changed.length; i++) await tick();
      assert.deepEqual(changed, [{ build_id: build, snapshot_id: cm.snapshot_id, cause: 'session_commit' }]);
      assert.equal(c.latestSnapshot(build), cm.snapshot_id);
      c.close();
    } finally { await srv.close(); }
  });
});
