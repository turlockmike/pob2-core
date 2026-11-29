// node --test: CAP-13 §6.7 M4 on the built bundle — corpus browser (manifest merge, archetype / phase / gate filters,
// phase-gate status from a ParityReport, one-click load), export & round-trip view (advertised formats incl. GGG JSON,
// round trip of the committed build and of a session revision, lossy mismatch rows), PoE2 Ctrl+C / Ctrl+Alt+C clipboard
// item paste in the swap tester (slot hint, candidate split, instant Scorecard / Red Flag preview, Apply to Session),
// transport / WASM readiness, and a zero-game-math scan of the M4 code.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as app from '../dist/app.js';
import { Pob2Client } from '../dist/sdk.js';
import { startMockServer, M4_FIXTURES, M4_MANIFEST, M4_REPORT, M4_CLIPBOARD_ITEMS, M4_EXPORT_FORMATS, M3_SAMPLE_ITEMS } from '../../sdk/ts/test/mock-server.js';

const dist = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'dist');

/** Start a mock (m4 by default), connect a client on `transport`, load a build; `fn(client, build, srv)` runs, then cleanup. */
// @spec CAP-13#5, CAP-11#7.2
async function withMock(transport, opts, fn) {
  const srv = await startMockServer({ m4: true, ...opts });
  const client = new Pob2Client({ url: srv.url, token: srv.token, transport });
  try {
    await client.connect();
    const build = (await client.load({ xml: '<PathOfBuilding2/>' })).build_id;
    return await fn(client, build, srv);
  } finally { client.close(); await srv.close(); }
}

/** App source without comment lines. */
// @spec CAP-13#6.2, CAP-13#10.2
function codeOnly() {
  return fs.readFileSync(path.join(dist, 'app.js'), 'utf8').split('\n').filter((l) => !/^\s*(\/\/|\*|\/\*\*)/.test(l)).join('\n');
}

/** The M4 sections of the built app.js (pure helpers + views). */
// @spec CAP-13#6.7
function m4Code() {
  return fs.readFileSync(path.join(dist, 'app.js'), 'utf8').split('// M4 · ').slice(1).map((x) => x.split('\n// ----')[1] ?? x).join('\n');
}

// ---- Corpus browser ---------------------------------------------------------------------------------

// @spec CAP-13#5, CAP-12#6.1
test('corpus: manifest validation and merge with /fixtures by id (tags, gating phase, expected facts; manifest-only not loadable)', () => {
  assert.equal(app.validateManifest(M4_MANIFEST).ok, true);
  assert.equal(app.validateManifest({ ...M4_MANIFEST, schema: 'pob2-corpus/1.2' }).ok, true, 'minor bumps accepted');
  assert.deepEqual(app.validateManifest({ schema: 'pob2-corpus/2', entries: [] }).errors.map((e) => e.path), ['$.schema']);
  assert.deepEqual(app.validateManifest({ schema: 'pob2-corpus/1' }).errors.map((e) => e.path), ['$.entries']);
  assert.equal(app.validateManifest([]).ok, false);

  const served = M4_FIXTURES.slice(0, 2).map(({ content, ...e }) => e);
  const manifest = { ...M4_MANIFEST, entries: [...M4_MANIFEST.entries, { id: 'manifest_only', gating_phase: 7, archetype_tags: ['totem'] }] };
  const rows = app.mergeCorpus(served, manifest);
  assert.deepEqual(rows.map((r) => r.id), ['moonlaif', 'phase2_attack', 'phase2_dot', 'manifest_only'], 'server order, then manifest-only');
  assert.deepEqual(rows.map((r) => r.loadable), [true, true, false, false]);
  assert.equal(rows[0].label, 'moonlaif (Witch/Lich 97)', 'server label wins');
  assert.equal(rows[0].format, 'json', 'server load member wins over manifest ggg_json');
  assert.equal(rows[0].gating_phase, 0);
  assert.deepEqual(rows[0].archetype_tags, ['minion', 'spectre', 'infernal_legion']);
  assert.equal(rows[0].expected.socket_groups, 10);
  assert.equal(rows[0].entry.id, 'moonlaif', 'the served entry is kept for loadFixture');
  assert.equal(rows[3].entry, null);
  // Without a manifest: server fields only, extra fields (if the server adds them) kept.
  const bare = app.mergeCorpus([{ id: 'x', label: 'X', format: 'xml', gating_phase: 3, archetype_tags: ['dot'] }], null);
  assert.equal(bare[0].gating_phase, 3);
  assert.deepEqual(bare[0].archetype_tags, ['dot']);
  assert.deepEqual(app.mergeCorpus(null, null), []);
  assert.deepEqual(app.corpusArchetypes(rows), ['attack', 'crit', 'dot', 'infernal_legion', 'minion', 'spectre', 'spell', 'totem']);
});

// @spec CAP-13#6.7, CAP-12#12
test('corpus: phase-gate status counts ParityReport verdicts per corpus id; filters by archetype, phase, text and gate', () => {
  const rows = app.mergeCorpus(M4_FIXTURES.map(({ content, ...e }) => e), M4_MANIFEST);
  const ml = app.corpusGateStatus(M4_REPORT, 'moonlaif');
  assert.deepEqual(ml, { state: 'pass', pass: 2, fail: 0, total: 2, phase: 6, failing: [] });
  const dot = app.corpusGateStatus(M4_REPORT, 'phase2_dot');
  assert.deepEqual(dot, { state: 'fail', pass: 1, fail: 1, total: 2, phase: 6, failing: ['player.TotalDotDPS'] });
  assert.equal(app.corpusGateStatus(M4_REPORT, 'phase2_attack').state, 'not_in_report');
  assert.equal(app.corpusGateStatus(null, 'moonlaif').state, 'no_report');
  assert.deepEqual(app.gateBadge(ml), { text: 'gate pass · 2/2 metrics', kind: 'ok' });
  assert.deepEqual(app.gateBadge(dot), { text: 'gate FAIL · 1 of 2 metrics', kind: 'bad' });
  assert.equal(app.gateBadge({ state: 'no_report' }).kind, 'info');

  const ids = (f) => app.filterCorpus(rows, f, M4_REPORT).map((r) => r.id);
  assert.deepEqual(ids({}), ['moonlaif', 'phase2_attack', 'phase2_dot']);
  assert.deepEqual(ids({ tag: 'dot' }), ['phase2_dot']);
  assert.deepEqual(ids({ phase: '2' }), ['phase2_attack', 'phase2_dot']);
  assert.deepEqual(ids({ phase: 0 }), ['moonlaif']);
  assert.deepEqual(ids({ text: 'TITAN' }), ['phase2_attack'], 'label substring, case-insensitive');
  assert.deepEqual(ids({ gate: 'fail' }), ['phase2_dot']);
  assert.deepEqual(ids({ gate: 'not_in_report' }), ['phase2_attack']);
  assert.deepEqual(ids({ tag: 'minion', gate: 'pass' }), ['moonlaif']);
});

for (const transport of ['http', 'ws']) {
  // @spec CAP-13#5, CAP-12#6.1
  test(`corpus: /fixtures through the SDK feeds the browser; one-click load of a corpus build (${transport})`, async () => {
    await withMock(transport, { fixtures: M4_FIXTURES }, async (client, _b, srv) => {
      const f = await client.fixtures();
      const rows = app.mergeCorpus(f.entries, M4_MANIFEST);
      assert.deepEqual(rows.map((r) => [r.id, r.loadable]), [['moonlaif', true], ['phase2_attack', true], ['phase2_dot', true]]);
      const pick = rows.find((r) => r.id === 'phase2_attack');
      const text = await client.fixtureText(pick.entry.id);
      assert.equal(text, M4_FIXTURES[1].content);
      const r = await client.load({ [pick.entry.format]: text, name: pick.label });
      assert.equal(srv.state.calls.filter((x) => x.method === 'load').at(-1).params.xml, M4_FIXTURES[1].content);
      assert.equal(r.name, pick.label);
    });
  });
}

// ---- Export & round-trip ------------------------------------------------------------------------------

// @spec CAP-13#6.7, CAP-11#5.2
test('export formats: GGG JSON / .build only when advertised; params, file names and payload text per format', () => {
  const m3 = { features: ['export'] };
  const m4 = { features: ['export'], export_formats: M4_EXPORT_FORMATS };
  assert.deepEqual(app.advertisedExportFormats(m3), ['xml', 'code']);
  assert.deepEqual(app.advertisedExportFormats({ features: [] }), []);
  assert.deepEqual(app.advertisedExportFormats(m4), ['xml', 'code', 'json']);
  assert.deepEqual(app.exportFormatOptions(m3).map((o) => [o.format, o.available]), [['xml', true], ['code', true], ['json', false], ['build', false]]);
  assert.deepEqual(app.exportFormatOptions(m4).map((o) => [o.format, o.available]), [['xml', true], ['code', true], ['json', true], ['build', false]]);
  assert.deepEqual(app.exportFormatOptions({ export_formats: ['xml', 'pob2_future'] }).at(-1), { format: 'pob2_future', label: 'pob2_future', available: true });
  assert.deepEqual(app.exportParams('json', 'b1', { id: 'x1' }, 3), { format: 'json', build: 'b1', session: 'x1', revision: 3 });
  assert.deepEqual(app.exportParams('bogus', 'b1'), { format: 'xml', build: 'b1' });
  assert.equal(app.exportFileName('moonlaif', 'json', null), 'moonlaif.json');
  assert.equal(app.exportFileName('moonlaif', 'build', 2), 'moonlaif-r2.build');
  assert.equal(app.exportText({ format: 'json', json: { character: {} } }), '{"character":{}}');
});

for (const transport of ['http', 'ws']) {
  // @spec CAP-13#6.4, CAP-13#6.7, CAP-13#10.4
  test(`round trip: committed build and session revision in every advertised format; view binds raw values verbatim (${transport})`, async () => {
    await withMock(transport, {}, async (client, build, srv) => {
      for (const format of app.advertisedExportFormats(client.caps)) {
        const rt = await app.runRoundTrip(client, format, build, null, null);
        const v = app.roundTripView(rt);
        assert.equal(v.ok, true, `${format} committed round trip`);
        assert.equal(v.mismatched.length, 0);
        assert.equal(v.matched, v.total);
        assert.equal(v.format, format);
        for (const r of v.rows) {
          // compareSummaries leaves are raw scalars; an empty object / array is the '{}' / '[]' leaf marker.
          const leaf = (v) => (v !== null && typeof v === 'object' ? JSON.stringify(v) : v ?? null);
          assert.ok(Object.is(leaf(app.getPath(rt.original, r.path)), r.rawOriginal ?? null), `${r.path} original verbatim`);
          assert.ok(Object.is(leaf(app.getPath(rt.reimported, r.path)), r.rawReimported ?? null), `${r.path} reimported verbatim`);
          if (typeof r.rawOriginal === 'number') { assert.equal(r.original.text, app.fmtNum(r.rawOriginal, 2)); assert.equal(r.original.title, app.fullNum(r.rawOriginal)); }
        }
        assert.ok(!srv.state.builds.has(rt.loaded.build_id), 'temporary build dropped');
      }
      // Session revision with a pasted clipboard item: exported and round-tripped without committing.
      const sess = await app.openEditSession(client, build);
      const edits = app.swapEdits('item', M4_CLIPBOARD_ITEMS[0], { slot: app.parseClipboardItem(M4_CLIPBOARD_ITEMS[0]).slot });
      await app.applySessionEdits(client, sess, edits);
      const rt = await app.runRoundTrip(client, 'xml', build, sess, sess.revision, { keep: true });
      assert.equal(rt.ok, true);
      assert.equal(rt.original.revision, sess.revision);
      assert.ok(srv.state.builds.has(rt.loaded.build_id), 'keep leaves the re-imported build');
      assert.equal(app.roundTripView(rt).kept, true);
      assert.equal(srv.state.calls.some((x) => x.method === 'session_commit'), false, 'never commits');
    });
  });
}

// @spec CAP-13#10.4
test('round trip: a lossy re-import lists the differing fields first with both raw values', async () => {
  await withMock('http', { lossy: ['code'] }, async (client, build) => {
    const sess = await app.openEditSession(client, build);
    await app.applySessionEdits(client, sess, app.swapEdits('item', M4_CLIPBOARD_ITEMS[0], { slot: 'Helmet' }));
    const v = app.roundTripView(await app.runRoundTrip(client, 'code', build, sess, sess.revision));
    assert.equal(v.ok, false);
    assert.ok(v.mismatched.length >= 2, 'Life and Energy Shield differ');
    assert.deepEqual(v.rows.slice(0, v.mismatched.length).map((r) => r.match), v.mismatched.map(() => false), 'mismatches first');
    const life = v.mismatched.find((r) => r.path === 'player.Life');
    assert.ok(life && life.rawOriginal !== life.rawReimported);
    assert.equal(life.original.text, app.fmtNum(life.rawOriginal, 2));
  });
  const empty = app.roundTripView(null);
  assert.deepEqual([empty.ok, empty.total, empty.rows.length], [false, 0, 0]);
});

// ---- Clipboard item paste ------------------------------------------------------------------------------

// @spec CAP-13#5, CAP-02#7
test('clipboard: Item Class → slot hint, rarity / name / base, advanced-copy detection, candidate split and labels', () => {
  const helm = app.parseClipboardItem(M4_CLIPBOARD_ITEMS[0]);
  assert.deepEqual({ ...helm, lines: undefined }, { clipboard: true, advanced: false, itemClass: 'Helmets', rarity: 'Rare', name: 'Gale Crown', base: 'Hubris Circlet', slot: 'Helmet', lines: undefined });
  const ring = app.parseClipboardItem(M4_CLIPBOARD_ITEMS[1].replace(/\n/g, '\r\n'));
  assert.equal(ring.advanced, true, 'Ctrl+Alt+C { … } headers');
  assert.equal(ring.slot, 'Ring 1');
  assert.equal(ring.name, 'Doom Loop');
  for (const [cls, slot] of [['Body Armours', 'Body Armour'], ['Foci', 'Weapon 2'], ['Quarterstaves', 'Weapon 1'], ['Two Hand Maces', 'Weapon 1'], ['Charms', 'Charm 1'], ['Jewels', null]]) {
    assert.equal(app.parseClipboardItem(`Item Class: ${cls}\nRarity: Magic\nThing`).slot, slot, cls);
  }
  const plain = app.parseClipboardItem(M3_SAMPLE_ITEMS[0]);
  assert.equal(plain.clipboard, false);
  assert.equal(plain.slot, null);
  // Two clipboard items pasted back to back (no blank line between them) split on "Item Class:", verbatim.
  const both = `${M4_CLIPBOARD_ITEMS[0]}\n${M4_CLIPBOARD_ITEMS[1]}\n`;
  assert.deepEqual(app.splitItemCandidates(both), M4_CLIPBOARD_ITEMS);
  assert.deepEqual(app.parseCandidates('item', both), M4_CLIPBOARD_ITEMS);
  assert.deepEqual(app.parseCandidates('item', `${M3_SAMPLE_ITEMS[0]}\n\n${M3_SAMPLE_ITEMS[1]}`), M3_SAMPLE_ITEMS.slice(0, 2), 'blank-line split kept for plain text');
  assert.equal(app.itemCandidateLabel(M4_CLIPBOARD_ITEMS[0]), 'Gale Crown', 'name line, not "Rarity: Rare"');
  assert.equal(app.itemCandidateLabel(M3_SAMPLE_ITEMS[0]), 'Gale Crown');
});

for (const transport of ['http', 'ws']) {
  // @spec CAP-13#5, CAP-13#6.3, CAP-13#6.4, CAP-09#5
  test(`clipboard: pasted item previews instantly with Scorecard + Red Flags verbatim, then applies to the session (${transport})`, async () => {
    await withMock(transport, {}, async (client, build, srv) => {
      for (const text of M4_CLIPBOARD_ITEMS) {
        const info = app.parseClipboardItem(text);
        const edits = app.swapEdits('item', app.splitItemCandidates(text)[0], { slot: info.slot });
        assert.deepEqual(edits, [{ kind: 'replace_item', slot: info.slot, item: text }], 'raw text, detected slot');
        const out = await app.previewSwap(client, { build, session: null }, edits);
        assert.equal(out.status, 'ok');
        assert.equal(srv.state.calls.filter((x) => x.method === 'hover_delta').at(-1).params.edits[0].item, text);
        assert.ok(out.result.delta.Life > 0, 'real delta from the pasted lines');
        assert.equal(out.view.scorecard.length, 5, 'five dimensions');
        for (const d of out.view.scorecard) for (const m of d.metrics) assert.ok(Object.is(app.getPath(out.result, m.delta.field) ?? null, m.delta.raw));
        assert.deepEqual(out.view.flags.map((f) => f.code), (out.result.red_flags ?? []).map((f) => f.code), 'Red Flag gate verbatim');
      }
      // Ctrl+Alt+C ring that drops Int below the requirement trips the Red Flag gate.
      const sess = await app.openEditSession(client, build);
      const s1 = await app.applySessionEdits(client, sess, app.swapEdits('item', M4_CLIPBOARD_ITEMS[1], { slot: 'Ring 1' }));
      assert.equal(s1.revision, 1);
      assert.equal(srv.state.calls.filter((x) => x.method === 'session_apply').at(-1).params.edits[0].item, M4_CLIPBOARD_ITEMS[1]);
    });
  });
}

// ---- Transport / WASM -------------------------------------------------------------------------------------

// @spec CAP-13#4, CAP-13#6.6, CAP-11#5.4
test('transport status: launch param, WASM readiness (WebAssembly, engine handle, cross-origin isolation), caps facts', () => {
  assert.equal(app.launchTransport(new URLSearchParams('transport=wasm')), 'wasm');
  assert.equal(app.launchTransport(new URLSearchParams('transport=ws')), 'ws');
  assert.equal(app.launchTransport(new URLSearchParams('transport=bogus')), 'http');
  assert.equal(app.launchTransport(null), 'http');
  const caps = { transport: 'loopback-http', pack_hash: 'packmock0001', tree_versions: ['0_4', '0_5'] };
  const none = app.transportStatus(caps, 'http', { hasWasm: false });
  assert.equal(none.wasm.state, 'unavailable');
  assert.match(none.wasm.reason, /WebAssembly/);
  assert.deepEqual([none.label, none.server, none.pack_hash, none.tree_versions], ['loopback-http', 'loopback-http', 'packmock0001', ['0_4', '0_5']]);
  const noEngine = app.transportStatus(caps, 'ws', { hasWasm: true });
  assert.equal(noEngine.wasm.state, 'unavailable');
  assert.match(noEngine.wasm.reason, /--wasm/);
  assert.equal(noEngine.label, 'loopback-ws');
  const ready = app.transportStatus({ transport: 'wasm' }, 'wasm', { hasWasm: true, engine: { call() {} }, isolated: false });
  assert.equal(ready.wasm.state, 'ready');
  assert.match(ready.wasm.threads, /^single-threaded/);
  assert.equal(ready.label, 'wasm · in-page engine');
  assert.match(app.transportStatus(null, 'wasm', { hasWasm: true, engine: { call() {} }, isolated: true }).wasm.threads, /^multi-threaded/);
  assert.deepEqual(app.transportStatus(null).tree_versions, []);
});

// ---- Wiring and zero game math ------------------------------------------------------------------------------

// @spec CAP-13#6.1, CAP-13#6.7
test('M4 wiring: corpus panel, export & round-trip, clipboard paste, transport bar are in the bundle', () => {
  const src = codeOnly();
  assert.ok(app.PANELS.some((p) => p.id === 'corpus' && p.milestone === 'M4'));
  assert.equal(app.PANELS.find((p) => p.id === 'export').title, 'Export & round-trip');
  assert.match(src, /panel\.id === 'corpus' \? viewCorpus\(\)/);
  assert.match(src, /S\.client\.fixtures\(\)/);
  assert.match(src, /S\.client\.fixtureText\(/);
  assert.match(src, /client\.roundTrip\(p\)/, 'round trip goes through the SDK');
  assert.match(src, /navigator\.clipboard\.readText\(\)/, 'Paste from clipboard');
  assert.match(src, /onpaste:/, 'textarea paste triggers detection + instant preview');
  assert.match(src, /getElementById\('transport'\)\?\.replaceChildren\(\.\.\.transportBar\(\)/);
  assert.match(fs.readFileSync(path.join(dist, 'index.html'), 'utf8'), /id="transport"/);
  assert.match(src, /'platform\.feature_unavailable'/, 'single-threaded WASM info diagnostic');
});

// @spec CAP-13#6.2, CAP-13#10.2
test('zero game math: M4 code never does arithmetic on summary / comparison values and never compares them itself', () => {
  const m4 = m4Code().split('\n').filter((l) => !/^\s*(\/\/|\*|\/\*\*)/.test(l)).join('\n');
  assert.ok(m4.includes('function roundTripView') && m4.includes('function viewCorpus') && m4.includes('function transportBar'), 'M4 sections found');
  const keys = ['original', 'reimported', 'rawOriginal', 'rawReimported', 'matched', 'total', 'pass', 'fail', 'value', 'delta', 'rust', 'oracle'].join('|');
  const bad = [
    new RegExp(`\\.(${keys})\\b\\s*(?:[-+*/%]|\\*\\*)(?!=)`, 'g'),
    new RegExp(`(?:[-*/%]|[^+]\\+)\\s*[\\w$.?]*\\.(${keys})\\b`, 'g'),
    /Math\.(round|floor|ceil|trunc|max|min|abs)\(/g,
  ];
  const hits = bad.flatMap((re) => [...m4.matchAll(re)].map((m) => m[0]));
  assert.deepEqual(hits, [], `arithmetic on engine values: ${hits.join(' | ')}`);
  assert.doesNotMatch(m4, /Object\.is\(/, 'summary comparison lives in the SDK (compareSummaries), not the UI');
});
