// node --test: CAP-13 M4 SDK surface against the m4 mock — advertised export formats (PoB2 XML, share code, GGG JSON),
// export round-trip (export → summary → load → summary → drop → leaf comparison) for the committed build and for an
// edit-session revision, lossy round-trip detection, corpus fixtures (GET /fixtures), clipboard item swaps, and the
// in-memory WASM transport seam, over HTTP and WebSocket.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Pob2Client, compareSummaries, exportPayload, loadMemberFor, ROUND_TRIP_IGNORE, makeEdit } from '../src/index.js';
import { startMockServer, DEFAULT_HANDLERS, M4_EXPORT_FORMATS, M4_FIXTURES, M4_CLIPBOARD_ITEMS, stripClipboardAnnotations } from './mock-server.js';

/** Start an m4 mock (plus `opts`), connect a client on `transport`, load a build; `fn(c, build, srv)` runs, then cleanup. */
// @spec CAP-11#7.1, CAP-11#7.2
async function withM4(transport, opts, fn) {
  const srv = await startMockServer({ m4: true, ...opts });
  const c = new Pob2Client({ url: srv.url, token: srv.token, transport });
  try {
    await c.connect();
    const build = (await c.load({ xml: '<PathOfBuilding2/>' })).build_id;
    return await fn(c, build, srv);
  } finally { c.close(); await srv.close(); }
}

/** Methods the mock received, in order. */
// @spec CAP-11#7.2
function methods(srv) { return srv.state.calls.map((x) => x.method); }

// @spec CAP-13#6.2, CAP-13#10.4
test('compareSummaries: exact leaf identity (Object.is), missing paths, ignore list, no arithmetic', () => {
  const a = { build_id: 'b1', snapshot_id: 's1', player: { Life: 1503, FullDotDPS: null, ChaosResist: -12, x: 0 }, fullDPS: [{ dps: 1.5 }], build: { name: 'a', level: 97 }, list: [] };
  const b = { build_id: 'b2', snapshot_id: 's9', player: { Life: 1503, FullDotDPS: null, ChaosResist: -12, x: -0 }, fullDPS: [{ dps: 1.5 }, { dps: 2 }], build: { name: 'b', level: 97 }, list: [] };
  const r = compareSummaries(a, b);
  assert.equal(r.ok, false);
  const by = Object.fromEntries(r.rows.map((x) => [x.path, x]));
  assert.ok(!('build_id' in by) && !('snapshot_id' in by) && !('build.name' in by), 'identity paths ignored');
  assert.equal(by['player.Life'].match, true);
  assert.equal(by['player.FullDotDPS'].match, true, 'null = null');
  assert.equal(by['player.x'].match, false, '0 vs -0 is not identical (no numeric tolerance)');
  assert.equal(by['fullDPS.1.dps'].missing, 'original');
  assert.equal(by['fullDPS.1.dps'].reimported, 2);
  assert.equal(by.list.match, true, 'empty containers compare as leaves');
  assert.equal(r.total, r.rows.length);
  assert.equal(r.matched, r.rows.filter((x) => x.match).length);
  assert.equal(compareSummaries(a, structuredClone(a)).ok, true);
  assert.equal(compareSummaries({ p: 1 }, { p: 2 }, { ignore: ['p'] }).ok, true, 'custom ignore');
  assert.ok(ROUND_TRIP_IGNORE.includes('snapshot_id') && Object.isFrozen(ROUND_TRIP_IGNORE));
});

// @spec CAP-13#6.7, CAP-11#7.2
test('exportPayload / loadMemberFor: payload by format, JSON objects stringified, load member per format', () => {
  assert.equal(exportPayload({ format: 'xml', xml: '<x/>' }), '<x/>');
  assert.equal(exportPayload({ format: 'code', code: 'abc' }), 'abc');
  assert.equal(exportPayload({ format: 'json', json: { a: 1 } }), '{"a":1}');
  assert.equal(exportPayload({ format: 'build', build: 'B' }), 'B');
  assert.equal(exportPayload(null), '');
  assert.equal(exportPayload({}), '');
  assert.equal(loadMemberFor('xml'), 'xml');
  assert.equal(loadMemberFor('code'), 'code');
  assert.equal(loadMemberFor('json'), 'json');
  assert.equal(loadMemberFor('build'), 'json', '.build loads as json unless load_formats lists build');
  assert.equal(loadMemberFor('build', ['xml', 'code', 'json', 'build']), 'build');
});

for (const transport of ['http', 'ws']) {
  // @spec CAP-13#6.7, CAP-11#5.2, CAP-11#7.2
  test(`exportFormats: advertised export_formats gate exportBuild; GGG JSON export (${transport})`, async () => {
    await withM4(transport, {}, async (c, build, srv) => {
      assert.deepEqual(c.exportFormats(), M4_EXPORT_FORMATS);
      const r = await c.exportBuild({ format: 'json', build });
      assert.equal(r.format, 'json');
      assert.equal(JSON.parse(r.json).character.class, 'Witch');
      const before = srv.state.calls.length;
      await assert.rejects(c.exportBuild({ format: 'build', build }), (e) => e.code === 'bad_args' && e.data.formats.join() === 'xml,code,json');
      assert.equal(srv.state.calls.length, before, 'unadvertised format rejected locally');
    });
    // Without export_formats: xml + code only (the Phase 6 server).
    const srv = await startMockServer({ m3: true });
    const c = new Pob2Client({ url: srv.url, token: srv.token, transport });
    try {
      await c.connect();
      assert.deepEqual(c.exportFormats(), ['xml', 'code']);
      assert.deepEqual(c.loadFormats(), ['xml', 'code', 'json']);
      await assert.rejects(c.exportBuild({ format: 'json' }), { code: 'bad_args' });
      await assert.rejects(c.load({ build: 'x' }), { code: 'bad_args' });
    } finally { c.close(); await srv.close(); }
  });

  // @spec CAP-13#6.7, CAP-13#10.4, CAP-11#7.2
  test(`roundTrip: committed build in every advertised format reproduces the summary; temp build dropped (${transport})`, async () => {
    await withM4(transport, {}, async (c, build, srv) => {
      for (const format of M4_EXPORT_FORMATS) {
        const r = await c.roundTrip({ format, build });
        assert.equal(r.format, format);
        assert.equal(r.member, loadMemberFor(format));
        assert.equal(r.ok, true, `${format} round trip matches`);
        assert.equal(r.comparison.matched, r.comparison.total);
        assert.ok(r.comparison.total > 20, 'compares every summary leaf');
        assert.equal(r.original.build_id, build, 'original summary names the source build');
        assert.notEqual(r.reimported.build_id, build);
        assert.equal(r.reimported.build_id, r.loaded.build_id);
        assert.ok(!srv.state.builds.has(r.loaded.build_id), 'temporary build dropped');
        assert.equal(r.text, exportPayload(r.export));
      }
      // Every summary in the round trip names its build explicitly (never the server's "last build").
      for (const call of srv.state.calls.filter((x) => x.method === 'summary')) assert.ok(call.params.build || call.params.session, JSON.stringify(call.params));
      const seq = methods(srv).filter((m) => ['export', 'summary', 'load', 'drop'].includes(m)).slice(-5);
      assert.deepEqual(seq, ['export', 'summary', 'load', 'summary', 'drop']);
    });
  });

  // @spec CAP-13#6.4, CAP-13#10.4
  test(`roundTrip: an edit-session revision (incl. a pasted clipboard item) round-trips without committing; keep leaves the build (${transport})`, async () => {
    await withM4(transport, {}, async (c, build, srv) => {
      const s = await c.sessionOpen(build);
      const r1 = await c.sessionApply(s.session, 0, [makeEdit('replace_item', { slot: 'Helmet', item: M4_CLIPBOARD_ITEMS[0] })]);
      assert.equal(r1.revision, 1);
      const rt = await c.roundTrip({ format: 'code', build, session: s.session, revision: 1, keep: true });
      assert.equal(rt.ok, true);
      assert.deepEqual(srv.state.calls.filter((x) => x.method === 'summary')[0].params, { session: s.session, revision: 1 });
      assert.equal(rt.original.revision, 1);
      assert.ok(srv.state.builds.has(rt.loaded.build_id), 'keep: true leaves the re-imported build');
      assert.equal(rt.kept, true);
      // The committed build is untouched: its summary differs from revision 1.
      const committed = await c.summary(build);
      assert.notEqual(committed.player.Life, rt.original.player.Life);
      assert.equal(methods(srv).includes('session_commit'), false);
    });
  });

  // @spec CAP-13#10.4
  test(`roundTrip: a lossy re-import is reported leaf by leaf with both raw values (${transport})`, async () => {
    await withM4(transport, { lossy: ['code'] }, async (c, build) => {
      const s = await c.sessionOpen(build);
      await c.sessionApply(s.session, 0, [makeEdit('replace_item', { slot: 'Helmet', item: M4_CLIPBOARD_ITEMS[0] })]);
      const ok = await c.roundTrip({ format: 'xml', build, session: s.session });
      assert.equal(ok.ok, true, 'xml is not lossy');
      const bad = await c.roundTrip({ format: 'code', build, session: s.session });
      assert.equal(bad.ok, false);
      const life = bad.comparison.rows.find((x) => x.path === 'player.Life');
      assert.equal(life.match, false);
      assert.equal(life.original, bad.original.player.Life);
      assert.equal(life.reimported, bad.reimported.player.Life);
    });
  });

  // @spec CAP-13#5, CAP-12#6.1
  test(`fixtures / fixtureText: corpus index with extra fields kept, raw text, null without a corpus (${transport})`, async () => {
    const extra = M4_FIXTURES.map((f, i) => (i === 0 ? { ...f, gating_phase: 0, archetype_tags: ['minion'] } : f));
    await withM4(transport, { fixtures: extra }, async (c) => {
      const f = await c.fixtures();
      assert.deepEqual(f.entries.map((e) => e.id), M4_FIXTURES.map((e) => e.id));
      assert.equal(f.entries[0].gating_phase, 0);
      assert.deepEqual(f.entries[0].archetype_tags, ['minion']);
      assert.ok(!('content' in f.entries[0]));
      assert.equal(await c.fixtureText('phase2_attack'), M4_FIXTURES[1].content);
      assert.equal(await c.fixtureText('nope'), null);
      await assert.rejects(c.fixtureText(''), { code: 'bad_args' });
    });
    await withM4(transport, {}, async (c) => { assert.equal(await c.fixtures(), null); });
  });

  // @spec CAP-13#5, CAP-02#7
  test(`clipboard items: Ctrl+C and Ctrl+Alt+C texts are sent verbatim to replace_item and preview real deltas (${transport})`, async () => {
    await withM4(transport, {}, async (c, build, srv) => {
      for (const [i, slot] of [[0, 'Helmet'], [1, 'Ring 1']]) {
        const r = await c.hoverDelta([makeEdit('replace_item', { slot, item: M4_CLIPBOARD_ITEMS[i] })], { coalesce: 'swap', build });
        const sent = srv.state.calls.filter((x) => x.method === 'hover_delta').at(-1).params;
        assert.equal(sent.edits[0].item, M4_CLIPBOARD_ITEMS[i], 'raw clipboard text, unchanged');
        assert.ok(r.delta.Life > 0, `item ${i} adds Life`);
        assert.ok(r.scorecard && Array.isArray(r.red_flags));
      }
    });
    assert.equal(stripClipboardAnnotations('{ Prefix }\n+12% to Fire Resistance (implicit)'), '+12% to Fire Resistance');
  });
}

// @spec CAP-11#5.4, CAP-13#6.6
test('wasm transport seam: a {call(req)} engine handle serves the handshake, load and info in-memory', async () => {
  const state = { builds: new Map(), nextBuild: 1, nextSnap: 1, calls: [], last: null };
  const ctx = { state, transport: 'wasm', notify: () => {}, opts: { features: ['export'] } };
  const engine = {
    call(req) {
      const one = (m) => {
        state.calls.push(m.method);
        const out = DEFAULT_HANDLERS[m.method]?.(m.params ?? {}, ctx) ?? { error: { code: 'no_method', message: m.method } };
        return out.error ? { id: m.id, error: out.error } : { id: m.id, result: { schema: 'pob2/1', ...out } };
      };
      const msg = typeof req === 'string' ? JSON.parse(req) : req;
      return Array.isArray(msg) ? msg.map(one) : one(msg);
    },
  };
  const c = new Pob2Client({ transport: 'wasm', wasm: engine });
  const caps = await c.connect();
  assert.equal(caps.transport, 'wasm');
  assert.equal(c.transport, 'wasm');
  const b = await c.load({ xml: '<PathOfBuilding2/>' });
  assert.equal((await c.info(b.build_id)).level, 97);
  assert.deepEqual(c.exportFormats(), ['xml', 'code']);
  assert.deepEqual(state.calls.slice(0, 3), ['capabilities', 'load', 'info']);
  assert.throws(() => new Pob2Client({ transport: 'wasm' }), { code: 'bad_args' });
});

/** Real native `encyclopedia` results (checked against the Rust handler by pob2-cli tests/encyclopedia.rs). */
// @spec CAP-11#7.2
function encycFixture(name) {
  return JSON.parse(readFileSync(new URL(`./fixtures/encyclopedia-${name}.json`, import.meta.url), 'utf8'));
}

// @spec CAP-11#7.2
test('encyclopedia: query / topic / check_trap reach the server unchanged; checkTrap returns the patch-stamped correction', async () => {
  const trap = encycFixture('check-trap');
  const topic = encycFixture('topic');
  const seen = [];
  const srv = await startMockServer({
    extraMethods: ['encyclopedia'],
    handlers: {
      encyclopedia: (p) => {
        seen.push(p);
        if (p.check_trap) return trap;
        if (p.topic === 'nope') return { error: { code: 'not_found', message: 'no encyclopedia topic named "nope"', data: { topic: 'nope', suggestions: ['deflect'] } } };
        if (p.topic) return topic;
        return { mode: 'search', patch: trap.patch, verified: trap.verified, query: p.query ?? '', results: [], total: 0, diagnostics: [] };
      },
    },
  });
  const c = new Pob2Client({ url: srv.url, token: srv.token });
  try {
    await c.connect();
    const r = await c.checkTrap('Grim Feast gives ES remnants');
    assert.equal(r.ok, false);
    assert.equal(r.traps[0].id, 'grim-feast');
    assert.equal(r.traps[0].matched, 'claim');
    assert.ok(r.traps[0].message.startsWith(`WRONG FOR PoE2 ${trap.patch}`));
    assert.ok(r.traps[0].citations.every((x) => x.startsWith(`[PoE2 ${trap.patch}] `)));
    assert.ok(r.traps[0].engine_stats.includes('Spirit'));
    assert.equal((await c.encyclopedia({ topic: 'Runic Ward' })).entry.id, 'runic-ward');
    await c.encyclopedia('energy shield', {});
    await c.encyclopedia({ status: 'PoE1Only', limit: 0 });
    await c.encyclopedia({ status: '1.0', category: 'Classes' });
    await assert.rejects(c.encyclopedia({ topic: 'nope' }), (e) => e.code === 'not_found' && e.data.suggestions[0] === 'deflect');
    assert.deepEqual(seen, [
      { check_trap: 'Grim Feast gives ES remnants' },
      { topic: 'Runic Ward' },
      { query: 'energy shield' },
      { status: 'PoE1Only', limit: 0 },
      { status: '1.0', category: 'Classes' },
      { topic: 'nope' },
    ]);
    // Client-side validation rejects before any request.
    for (const bad of [{}, { query: 'a', topic: 'b' }, { check_trap: '  ' }, { status: 'nope' }, { query: 'x', limit: -1 }, { query: 'x', limit: 1.5 }]) {
      await assert.rejects(c.encyclopedia(bad), (e) => e.code === 'bad_args' && e.method === 'encyclopedia', JSON.stringify(bad));
    }
    await assert.rejects(c.encyclopedia(''), { code: 'bad_args' });
    await assert.rejects(c.checkTrap(''), { code: 'bad_args' });
    assert.equal(seen.length, 6);
  } finally { c.close(); await srv.close(); }
});

// @spec CAP-11#7.2, CAP-13#10.4
test('encyclopedia: wasm transport passes the engine result through untouched', async () => {
  const trap = encycFixture('check-trap');
  const engine = {
    call(req) {
      const one = (m) => {
        if (m.method === 'capabilities') return { id: m.id, result: { schema: 'pob2/1', protocol: 'pob2-rpc/1', schemas: ['pob2/1'], transport: 'wasm', features: [], methods: ['capabilities', 'encyclopedia'], version: '0.1.0' } };
        if (m.method === 'encyclopedia') return { id: m.id, result: trap };
        return { id: m.id, error: { code: 'no_method', message: m.method } };
      };
      const msg = typeof req === 'string' ? JSON.parse(req) : req;
      return Array.isArray(msg) ? msg.map(one) : one(msg);
    },
  };
  const c = new Pob2Client({ transport: 'wasm', wasm: engine });
  await c.connect();
  assert.deepEqual(await c.checkTrap('Grim Feast gives ES remnants'), trap);
});
