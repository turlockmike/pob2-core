// Node.js conformance & byte-identity suite for pob2-wasm (CAP-11 §5.4, §5.5, §15).
// Loads the compiled wasm32-unknown-unknown binary via @pob2/sdk/wasm, runs the CAP-11 §15
// scripted session through Pob2Client({ transport: 'wasm', wasm }), replays the identical RPC
// sequence against native `./target/release/pob2 serve --stdio --workers 1`, and asserts
// 100% byte-identical JSON outputs (minus timing fields) on every single call.

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { Pob2Client, Pob2Error, compareSummaries } from '../src/index.js';
import { createWasmEngine } from '../src/wasm.js';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '../../..');

const TIMING_KEYS = new Set(['ms', 'wall_ms', 'load_ms', 'boot_ms', 'cold_ms', 'timeline_ms']);

// @spec CAP-11#5.4, CAP-11#10.1
function resolveWasmPath() {
  const candidates = [
    path.join(ROOT, 'target-wasm/wasm32-unknown-unknown/release/pob2_wasm.wasm'),
    path.join(ROOT, 'target/wasm32-unknown-unknown/release/pob2_wasm.wasm'),
  ];
  for (const p of candidates) {
    if (fs.existsSync(p)) return p;
  }
  throw new Error(`pob2_wasm.wasm not found; checked: ${candidates.join(', ')}`);
}

// @spec CAP-11#5.5, CAP-11#15
function stripTiming(value) {
  if (Array.isArray(value)) return value.map(stripTiming);
  if (value !== null && typeof value === 'object') {
    const out = {};
    for (const [k, v] of Object.entries(value)) {
      if (TIMING_KEYS.has(k)) continue;
      out[k] = stripTiming(v);
    }
    return out;
  }
  return value;
}

// @spec CAP-11#5.5, CAP-11#15
function canonicalJson(value) {
  return JSON.stringify(stripTiming(value));
}

// @spec CAP-11#5.5, CAP-11#15
function assertByteIdentical(label, wasmValue, nativeValue) {
  const a = canonicalJson(wasmValue);
  const b = canonicalJson(nativeValue);
  if (a !== b) {
    // Provide a readable first-difference diagnostic before failing strictly.
    let diffAt = 0;
    while (diffAt < a.length && diffAt < b.length && a[diffAt] === b[diffAt]) diffAt++;
    const ctxA = a.slice(Math.max(0, diffAt - 40), diffAt + 120);
    const ctxB = b.slice(Math.max(0, diffAt - 40), diffAt + 120);
    assert.fail(`${label}: JSON mismatch at byte ${diffAt}\n  wasm:   ${ctxA}\n  native: ${ctxB}`);
  }
}

/** Persistent JSON-lines stdio driver for native `./target/release/pob2 serve --stdio`. */
// @spec CAP-11#7.1, CAP-11#15
function startNativeServer(packPath) {
  const bin = path.join(ROOT, 'target/release/pob2');
  const child = spawn(bin, ['--pack', packPath, 'serve', '--stdio', '--workers', '1'], {
    cwd: ROOT,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  const rl = readline.createInterface({ input: child.stdout });
  let nextId = 1;
  const pending = new Map();
  let readyResolve;
  let readyReject;
  const ready = new Promise((res, rej) => { readyResolve = res; readyReject = rej; });
  let stderrBuf = '';
  child.stderr.on('data', (chunk) => { stderrBuf += chunk.toString('utf8'); });
  child.on('exit', (code, signal) => {
    const err = new Error(`native pob2 exited (code=${code}, signal=${signal}): ${stderrBuf}`);
    readyReject(err);
    for (const p of pending.values()) p.reject(err);
    pending.clear();
  });

  rl.on('line', (line) => {
    if (!line.trim()) return;
    let msg;
    try { msg = JSON.parse(line); } catch { return; }
    if (msg.ready === true || msg.result?.ready === true) {
      readyResolve(msg.result ?? msg);
      return;
    }
    const waiter = pending.get(msg.id);
    if (waiter) {
      pending.delete(msg.id);
      if (msg.error) waiter.reject(new Error(`native ${msg.error.code}: ${msg.error.message}`));
      else waiter.resolve(msg.result);
    }
  });

  // @spec CAP-11#7.1
  function call(method, params = {}) {
    const id = nextId++;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      child.stdin.write(JSON.stringify({ id, method, params }) + '\n');
    });
  }

  // @spec CAP-11#7.1
  async function close() {
    try { await call('shutdown', {}); } catch { /* ignore */ }
    rl.close();
    child.stdin.end();
    child.kill();
  }

  return { ready, call, close };
}

// @spec CAP-11#5.4, CAP-11#5.5, CAP-11#10.1
test('WASM transport validation, capabilities handshake, batching and error handling', async () => {
  assert.throws(
    () => new Pob2Client({ transport: 'wasm' }),
    (err) => err instanceof Pob2Error && err.code === 'bad_args',
  );

  const wasmBytes = fs.readFileSync(resolveWasmPath());
  const packBytes = fs.readFileSync(path.join(ROOT, 'packs/poe2-0_5.pack'));
  const packSchema = new DataView(packBytes.buffer, packBytes.byteOffset, packBytes.byteLength).getUint32(8, true);
  const wasmOpts = packSchema >= 2
    ? { wasm: wasmBytes, pack: packBytes }
    : {
        wasm: wasmBytes,
        pack: packBytes,
        parserRules: fs.readFileSync(path.join(ROOT, 'packs/parser-rules.json')),
        configRules: fs.readFileSync(path.join(ROOT, 'packs/config-rules.json')),
      };

  const wasm = await createWasmEngine(wasmOpts);
  const client = new Pob2Client({ transport: 'wasm', wasm });
  const caps = await client.connect();

  assert.equal(client.connected, true);
  assert.equal(caps.protocol, 'pob2-rpc/1');
  assert.deepEqual(caps.schemas, ['pob2/1']);
  assert.equal(caps.transport, 'wasm');
  assert.equal(caps.platform.arch, 'wasm32');
  assert.equal(caps.pack_hash, wasm.packHash);
  for (const feature of ['tree_layout', 'breakdown', 'edit_session', 'export', 'hover_delta', 'heatmap', 'nodepower', 'upgrade', 'combo', 'optimize']) {
    assert.equal(client.hasFeature(feature), true, `missing feature ${feature}`);
  }
  assert.equal(client.hasFeature('subscribe'), false);
  assert.deepEqual(caps.export_formats, ['xml', 'code', 'build']);
  assert.deepEqual(caps.load_formats, ['xml', 'code', 'json', 'build']);
  assert.deepEqual(client.exportFormats(), ['xml', 'code', 'build']);
  assert.deepEqual(client.loadFormats(), ['xml', 'code', 'json', 'build']);

  await assert.rejects(
    () => client.subscribe('b1'),
    (err) => err instanceof Pob2Error && err.code === 'unsupported',
  );

  const batchOut = await client.batch([
    { method: 'ping', params: {} },
    { method: 'schema', params: { type: 'SummaryResult' } },
  ]);
  assert.equal(batchOut.length, 2);
  assert.equal(batchOut[0].result.pong, true);
  assert.equal(batchOut[0].result.workers, 1);
  assert.equal(typeof batchOut[1].result.json_schema, 'object');

  wasm.dispose();
  await assert.rejects(() => client.ping(), (err) => err instanceof Pob2Error && err.code === 'transport');
});

// @spec CAP-11#5.4, CAP-11#5.5, CAP-11#15
test('CAP-11 §15 scripted session: WASM vs native pob2 100% byte-identical JSON', async () => {
  const packPath = path.join(ROOT, 'packs/poe2-0_5.pack');
  const wasmBytes = fs.readFileSync(resolveWasmPath());
  const packBytes = fs.readFileSync(packPath);
  const packSchema = new DataView(packBytes.buffer, packBytes.byteOffset, packBytes.byteLength).getUint32(8, true);
  const wasmOpts = packSchema >= 2
    ? { wasm: wasmBytes, pack: packBytes }
    : {
        wasm: wasmBytes,
        pack: packBytes,
        parserRules: fs.readFileSync(path.join(ROOT, 'packs/parser-rules.json')),
        configRules: fs.readFileSync(path.join(ROOT, 'packs/config-rules.json')),
      };
  const moonlaifJson = fs.readFileSync(path.join(ROOT, 'fixtures/moonlaif.char.json'), 'utf8');

  const wasm = await createWasmEngine(wasmOpts);
  const client = new Pob2Client({ transport: 'wasm', wasm });
  const native = startNativeServer(packPath);

  try {
    await native.ready;

    // 1. capabilities: verify identical pack_hash, protocol, schemas, tree_versions, formats.
    const wasmCaps = await client.connect();
    const nativeCaps = await native.call('capabilities', {});
    assert.equal(wasmCaps.pack_hash, nativeCaps.pack_hash);
    assert.equal(wasmCaps.protocol, nativeCaps.protocol);
    assert.deepEqual(wasmCaps.schemas, nativeCaps.schemas);
    assert.deepEqual(wasmCaps.tree_versions, nativeCaps.tree_versions);
    assert.deepEqual(wasmCaps.export_formats, ['xml', 'code', 'build']);
    assert.deepEqual(wasmCaps.load_formats, ['xml', 'code', 'json', 'build']);
    assert.deepEqual(wasmCaps.export_formats, nativeCaps.export_formats);
    assert.deepEqual(wasmCaps.load_formats, nativeCaps.load_formats);

    // 2. load moonlaif
    const wasmLoad = await client.load({ json: moonlaifJson });
    const nativeLoad = await native.call('load', { json: moonlaifJson });
    assertByteIdentical('load', wasmLoad, nativeLoad);

    // 3. info, groups, inspect, summary, evaluate, config_schema, config_get, realism
    assertByteIdentical('info', await client.info(), await native.call('info', {}));
    assertByteIdentical('groups', await client.groups(), await native.call('groups', {}));
    assertByteIdentical('inspect', await client.inspect(), await native.call('inspect', {}));
    assertByteIdentical('summary', await client.summary(), await native.call('summary', {}));
    assertByteIdentical('evaluate(uber)', await client.evaluate({ preset: 'uber' }), await native.call('evaluate', { preset: 'uber' }));
    assertByteIdentical('config_schema', await client.configSchema({ keyword: 'boss' }), await native.call('config_schema', { keyword: 'boss' }));
    assertByteIdentical('config_get', await client.configGet(), await native.call('config_get', {}));

    // 3b. Phase 10 PoE2-Native Realism Layer (single-boss default + pack-clear custom + boss-adds)
    assert.ok(wasmCaps.methods.includes('realism'), 'WASM capabilities must advertise realism');
    assert.ok(nativeCaps.methods.includes('realism'), 'native capabilities must advertise realism');
    const wasmRealismDefault = await client.realism();
    const nativeRealismDefault = await native.call('realism', {});
    assert.equal(wasmRealismDefault.scenario, 'single-boss');
    assert.equal(wasmRealismDefault.slam_interval_s, 4.0);
    assert.ok(wasmRealismDefault.survival?.red_flash_slam?.guaranteed_max_hit?.physical > 0);
    assert.ok(Array.isArray(wasmRealismDefault.red_flags));
    assertByteIdentical('realism(default)', wasmRealismDefault, nativeRealismDefault);

    const realismPackParams = { main: 5, scenario: 'pack-clear', pack_size: 16, slam_interval: 6.0 };
    const wasmRealismPack = await client.realism(realismPackParams);
    const nativeRealismPack = await native.call('realism', realismPackParams);
    assert.equal(wasmRealismPack.scenario, 'pack-clear');
    assert.equal(wasmRealismPack.slam_interval_s, 6.0);
    assertByteIdentical('realism(pack-clear)', wasmRealismPack, nativeRealismPack);

    const realismBossAddsParams = { scenario: 'boss-adds', preset: 'uber' };
    assertByteIdentical('realism(boss-adds)', await client.realism(realismBossAddsParams), await native.call('realism', realismBossAddsParams));

    await assert.rejects(
      () => client.realism({ scenario: 'bogus' }),
      (err) => err instanceof Pob2Error && err.code === 'bad_args',
    );

    // 3c. Phase 10 Combo/APL (Auto-Combo) + Optimizer (respec K=1) byte-identity
    assert.ok(wasmCaps.methods.includes('combo') && wasmCaps.features.includes('combo'), 'WASM capabilities must advertise combo');
    assert.ok(nativeCaps.methods.includes('combo') && nativeCaps.features.includes('combo'), 'native capabilities must advertise combo');
    assert.ok(wasmCaps.methods.includes('optimize') && wasmCaps.features.includes('optimize'), 'WASM capabilities must advertise optimize');
    assert.ok(nativeCaps.methods.includes('optimize') && nativeCaps.features.includes('optimize'), 'native capabilities must advertise optimize');

    const comboParams = { main: 4, fulldps_groups: [4, 8], config: { enemyIsBoss: 'Pinnacle' } };
    const wasmCombo = await client.combo(comboParams);
    const nativeCombo = await native.call('combo', comboParams);
    assert.equal(wasmCombo.apl_source, 'auto');
    assert.ok(wasmCombo.sustained_dps > 0, 'combo sustained_dps must be positive');
    assert.ok(Array.isArray(wasmCombo.skills) && wasmCombo.skills.length > 0, 'combo skills must be populated');
    assert.ok(Array.isArray(wasmCombo.graph?.edges) && wasmCombo.graph.edges.length > 0, 'combo graph edges must be populated');
    assertByteIdentical('combo(auto)', wasmCombo, nativeCombo);

    const optRespecParams = { kind: 'respec', points: 1, stat: 'Life', main: 4, fulldps_groups: [4, 8], config: { enemyIsBoss: 'Pinnacle' } };
    const wasmOptRespec = await client.optimize(optRespecParams);
    const nativeOptRespec = await native.call('optimize', optRespecParams);
    assert.equal(wasmOptRespec.kind, 'respec');
    assert.equal(wasmOptRespec.respec?.connected, true);
    assert.equal(wasmOptRespec.respec?.points_before, wasmOptRespec.respec?.points_after);
    assertByteIdentical('optimize(respec K=1)', wasmOptRespec, nativeOptRespec);

    // 4. tree_layout & tree_state
    const wasmLayout = await client.treeLayout('0_5');
    const nativeLayout = await native.call('tree_layout', { tree_version: '0_5' });
    assertByteIdentical('tree_layout', wasmLayout, nativeLayout);

    const wasmTreeState = await client.treeState();
    const nativeTreeState = await native.call('tree_state', {});
    assertByteIdentical('tree_state', wasmTreeState, nativeTreeState);

    // Pick deterministic distance-1 unallocated nodes and an allocated node from tree_state.
    const unallocDist1 = wasmTreeState.nodes.filter((n) => !n.allocated && n.dist === 1).map((n) => n.id);
    const allocRemovable = wasmTreeState.nodes.filter((n) => n.allocated && n.source === 'allocated').map((n) => n.id);
    assert.ok(unallocDist1.length >= 3, 'need at least 3 reachable unallocated nodes');
    assert.ok(allocRemovable.length >= 1, 'need at least 1 removable allocated node');

    const n0 = unallocDist1[0];
    const n1 = unallocDist1[1];
    const n2 = unallocDist1[2];
    const a0 = allocRemovable[0];

    // 5. node_detail
    assertByteIdentical('node_detail', await client.nodeDetail(n0), await native.call('node_detail', { node: n0 }));

    // 6. hover_delta (unallocated add + allocated remove) with Scorecard + RedFlags
    const wasmHoverAdd = await client.hoverDelta(n0);
    const nativeHoverAdd = await native.call('hover_delta', { node: n0 });
    assert.equal(wasmHoverAdd.scorecard.dimensions.length, 5);
    assert.ok(Array.isArray(wasmHoverAdd.red_flags));
    assertByteIdentical('hover_delta(add)', wasmHoverAdd, nativeHoverAdd);

    const wasmHoverRem = await client.hoverDelta(a0);
    const nativeHoverRem = await native.call('hover_delta', { node: a0 });
    assertByteIdentical('hover_delta(remove)', wasmHoverRem, nativeHoverRem);

    // 7. whatif with 5-Dimension Scorecard + RedFlags
    const whatifEdits = [
      { kind: 'add_nodes', ids: [n0, n1] },
      { kind: 'add_custom_mod', line: '+100 to maximum Life' },
    ];
    const wasmWhatif = await client.whatif(whatifEdits);
    const nativeWhatif = await native.call('whatif', { edits: whatifEdits });
    assert.equal(wasmWhatif.scorecard.dimensions.length, 5);
    assert.ok(Array.isArray(wasmWhatif.red_flags));
    assertByteIdentical('whatif', wasmWhatif, nativeWhatif);

    // 8. Edit session: open -> apply (x3) -> undo (x2) -> redo (x1) -> diff -> commit
    const wasmSess = await client.sessionOpen();
    const nativeSess = await native.call('session_open', {});
    assertByteIdentical('session_open', wasmSess, nativeSess);
    const sid = wasmSess.session;

    const e1 = [{ kind: 'add_nodes', ids: [n0] }];
    const e2 = [{ kind: 'add_nodes', ids: [n1] }];
    const e3 = [{ kind: 'add_nodes', ids: [n2] }];
    assertByteIdentical('session_apply(1)', await client.sessionApply(sid, 0, e1), await native.call('session_apply', { session: sid, base_revision: 0, edits: e1 }));
    assertByteIdentical('session_apply(2)', await client.sessionApply(sid, 1, e2), await native.call('session_apply', { session: sid, base_revision: 1, edits: e2 }));
    assertByteIdentical('session_apply(3)', await client.sessionApply(sid, 2, e3), await native.call('session_apply', { session: sid, base_revision: 2, edits: e3 }));

    assertByteIdentical('session_undo(1)', await client.sessionUndo(sid), await native.call('session_undo', { session: sid }));
    assertByteIdentical('session_undo(2)', await client.sessionUndo(sid), await native.call('session_undo', { session: sid }));
    assertByteIdentical('session_redo(1)', await client.sessionRedo(sid), await native.call('session_redo', { session: sid }));

    assertByteIdentical('session_diff(0,2)', await client.sessionDiff(sid, 0, 2), await native.call('session_diff', { session: sid, from: 0, to: 2 }));
    assertByteIdentical('summary(session)', await client.summary({ session: sid }), await native.call('summary', { session: sid }));
    assertByteIdentical('session_commit', await client.sessionCommit(sid), await native.call('session_commit', { session: sid }));

    // 9. breakdown_tree Life + breakdown Life
    assertByteIdentical('breakdown_tree(Life)', await client.breakdownTree('Life'), await native.call('breakdown_tree', { stat: 'Life' }));
    assertByteIdentical('breakdown(Life)', await client.breakdown('Life'), await native.call('breakdown', { stat: 'Life' }));

    // 10. heatmap at depth 2 + nodepower + upgrade
    assertByteIdentical('heatmap(depth 2)', await client.heatmap({ stat: 'Life', max_depth: 2 }), await native.call('heatmap', { stat: 'Life', max_depth: 2 }));
    assertByteIdentical('nodepower(depth 1)', await client.nodepower({ stat: 'Life', max_depth: 1, limit: 10 }), await native.call('nodepower', { stat: 'Life', max_depth: 1, limit: 10 }));
    assertByteIdentical('upgrade(config)', await client.upgrade({ kind: 'config', var: 'enemyIsBoss', stat: 'Life' }), await native.call('upgrade', { kind: 'config', var: 'enemyIsBoss', stat: 'Life' }));

    // 11. search (nodes with build annotation + all domains)
    assertByteIdentical('search(nodes)', await client.search('Life', { limit: 10, build: 'b1' }), await native.call('search', { query: 'Life', limit: 10, build: 'b1' }));
    assertByteIdentical('search(gems)', await client.search('Fire', { in: 'gems', limit: 10 }), await native.call('search', { query: 'Fire', in: 'gems', limit: 10 }));

    // 12. export (XML, share code, and GGG .build) + real end-to-end round-trip & compareSummaries()
    assertByteIdentical('export(xml)', await client.exportBuild({ format: 'xml' }), await native.call('export', { format: 'xml' }));
    assertByteIdentical('export(code)', await client.exportBuild({ format: 'code' }), await native.call('export', { format: 'code' }));
    const wasmBuildExp = await client.exportBuild({ format: 'build' });
    const nativeBuildExp = await native.call('export', { format: 'build' });
    assertByteIdentical('export(build)', wasmBuildExp, nativeBuildExp);

    // SDK roundTrip() directly on moonlaif.char.json (GGG JSON -> XML and -> share code must match leaf-for-leaf,
    // including quest rewards such as Venom Draught ManaRegenRecovery and Qimah EffectiveMovementSpeedMod).
    const rtJsonXml = await client.roundTrip({ format: 'xml', build: 'b1' });
    assert.equal(rtJsonXml.ok, true, `moonlaif json->xml roundTrip diffs: ${JSON.stringify(rtJsonXml.comparison.rows.filter((r) => !r.match))}`);
    assert.equal(rtJsonXml.member, 'xml');
    const rtJsonCode = await client.roundTrip({ format: 'code', build: 'b1' });
    assert.equal(rtJsonCode.ok, true, `moonlaif json->code roundTrip diffs: ${JSON.stringify(rtJsonCode.comparison.rows.filter((r) => !r.match))}`);
    assert.equal(rtJsonCode.member, 'code');

    // Fixed-point XML -> XML and XML -> share code on the exported PoB2 XML.
    const xmlLoaded = await client.load({ xml: rtJsonXml.text, name: 'moonlaif_xml' });
    const rtXml = await client.roundTrip({ format: 'xml', build: xmlLoaded.build_id });
    assert.equal(rtXml.ok, true, `xml roundTrip diffs: ${JSON.stringify(rtXml.comparison.rows.filter((r) => !r.match))}`);
    assert.equal(rtXml.member, 'xml');
    const rtCode = await client.roundTrip({ format: 'code', build: xmlLoaded.build_id });
    assert.equal(rtCode.ok, true, `code roundTrip diffs: ${JSON.stringify(rtCode.comparison.rows.filter((r) => !r.match))}`);
    assert.equal(rtCode.member, 'code');
    await client.drop(xmlLoaded.build_id);

    // End-to-end `.build` export -> `load({ build })` round-trip on real Rust (both WASM & native).
    const gggBuildFixture = fs.readFileSync(path.join(ROOT, 'fixtures/ggg-build/moon_blaster.poe-ninja.build'), 'utf8');
    const wasmBuildLoaded = await client.load({ build: gggBuildFixture, name: 'moon_blaster' });
    const nativeBuildLoaded = await native.call('load', { build: gggBuildFixture, name: 'moon_blaster' });
    assert.equal(wasmBuildLoaded.source, 'build');
    assert.equal(nativeBuildLoaded.source, 'build');
    const rtBuild = await client.roundTrip({ format: 'build', build: wasmBuildLoaded.build_id });
    assert.equal(rtBuild.member, 'build');
    assert.equal(rtBuild.loaded.source, 'build');
    assert.equal(rtBuild.ok, true, `.build fixed-point diffs: ${JSON.stringify(rtBuild.comparison.rows.filter((r) => !r.match))}`);

    const nativeBuildExp2 = await native.call('export', { build: nativeBuildLoaded.build_id, format: 'build' });
    const nativeBuildReload = await native.call('load', { build: nativeBuildExp2.build, name: 'moon_blaster_rt' });
    const nativeBuildOrigSum = await native.call('summary', { build: nativeBuildLoaded.build_id });
    const nativeBuildRtSum = await native.call('summary', { build: nativeBuildReload.build_id });
    const nativeCmp = compareSummaries(nativeBuildOrigSum, nativeBuildRtSum);
    assert.equal(nativeCmp.ok, true, `native .build compareSummaries diffs: ${JSON.stringify(nativeCmp.rows.filter((r) => !r.match))}`);
    const crossCmp = compareSummaries(rtBuild.reimported, nativeBuildRtSum);
    assert.equal(crossCmp.ok, true, `WASM vs native .build compareSummaries diffs: ${JSON.stringify(crossCmp.rows.filter((r) => !r.match))}`);
    assertByteIdentical('roundTrip(build) player', rtBuild.reimported.player, nativeBuildRtSum.player);
    assertByteIdentical('roundTrip(build) fullDPS', rtBuild.reimported.fullDPS, nativeBuildRtSum.fullDPS);
  } finally {
    await native.close();
    wasm.dispose();
  }
});
