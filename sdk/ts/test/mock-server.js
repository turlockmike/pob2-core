// Tiny zero-dependency mock of the pob2 loopback HTTP + WebSocket server (CAP-11 §7.1) for SDK/UI tests.
// Usage: const srv = await startMockServer({ features: [], handlers: {...} }); ... await srv.close();
// Run standalone (serves ui/dist for manual/headless checks): node test/mock-server.js [--static DIR] [--port N] [--m1] [--m2] [--m2full] [--m3] [--m4]

import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';

export const PHASE0_METHODS = ['capabilities', 'hello', 'ping', 'load', 'info', 'inspect', 'groups', 'builds', 'drop', 'selftest', 'cancel'];

export const MOCK_DIAGNOSTICS = [
  { code: 'tree.unknown_node', severity: 'warning', cap: 'CAP-04', subject: 'node:99999', message: 'node 99999 is not in tree 0_5', location: 'passives.hashes[3]' },
  { code: 'import.unknown_base', severity: 'error', cap: 'CAP-02', subject: 'item:Weapon 1', message: 'unknown base "Mystery Sceptre"', location: 'items[0]' },
  { code: 'parse.unparsed_line', severity: 'info', cap: 'CAP-03', subject: 'item:Helmet', message: 'line not parsed: "+1 to nothing"' },
];

// @spec CAP-11#7.1
function frame(text) {
  const payload = Buffer.from(text, 'utf8');
  const n = payload.length;
  let head;
  if (n < 126) head = Buffer.from([0x81, n]);
  else if (n < 65536) { head = Buffer.alloc(4); head[0] = 0x81; head[1] = 126; head.writeUInt16BE(n, 2); }
  else { head = Buffer.alloc(10); head[0] = 0x81; head[1] = 127; head.writeBigUInt64BE(BigInt(n), 2); }
  return Buffer.concat([head, payload]);
}

/** Parse complete client frames from `buf`; returns {frames:[{op, data}], rest}. */
// @spec CAP-11#7.1
function parseFrames(buf) {
  const frames = [];
  let off = 0;
  while (buf.length - off >= 2) {
    const b0 = buf[off]; const b1 = buf[off + 1];
    let len = b1 & 0x7f; let p = off + 2;
    if (len === 126) { if (buf.length - p < 2) break; len = buf.readUInt16BE(p); p += 2; }
    else if (len === 127) { if (buf.length - p < 8) break; len = Number(buf.readBigUInt64BE(p)); p += 8; }
    const masked = (b1 & 0x80) !== 0;
    const maskLen = masked ? 4 : 0;
    if (buf.length - p < maskLen + len) break;
    const mask = masked ? buf.subarray(p, p + 4) : null;
    p += maskLen;
    const data = Buffer.from(buf.subarray(p, p + len));
    if (mask) for (let i = 0; i < data.length; i++) data[i] ^= mask[i & 3];
    frames.push({ op: b0 & 0x0f, fin: (b0 & 0x80) !== 0, data });
    off = p + len;
  }
  return { frames, rest: buf.subarray(off) };
}

// @spec CAP-11#7.2
function defaultState() {
  return { builds: new Map(), nextBuild: 1, nextSnap: 1, calls: [] };
}

// @spec CAP-11#7.2
function buildInfo(b) {
  return {
    build_id: b.id, snapshot_id: b.snapshot_id, name: b.name, class: 'Witch', ascendancy: 'Lich', level: 97,
    treeVersion: '0_5', allocatedNodes: 128, mainSocketGroup: b.main ?? 8, source: b.source, load_ms: 12.5,
  };
}

/** Default Phase 0 method implementations; `ctx` = {state, transport, notify}. */
export const DEFAULT_HANDLERS = {
  capabilities: (_p, ctx) => ({
    protocol: 'pob2-rpc/1', schemas: ['pob2/1'], methods: [...PHASE0_METHODS, ...(ctx.opts.extraMethods ?? [])],
    features: ctx.opts.features ?? [], version: '0.0.0-mock', pack_hash: ctx.opts.packHash ?? 'packmock0001',
    tree_versions: ['0_4', '0_5'], platform: { os: 'linux', arch: 'x86_64', target: 'x86_64-unknown-linux-gnu' },
    transport: ctx.transport, limits: { max_request_bytes: 67108864, max_batch: 64 },
    ...(ctx.opts.capabilities ?? {}),
  }),
  hello: (p, ctx) => DEFAULT_HANDLERS.capabilities(p, ctx),
  ping: () => ({ pong: true, version: '0.0.0-mock', boot_ms: 3, workers: 4 }),
  load: (p, ctx) => {
    const src = ['xml', 'code', 'json'].find((k) => typeof p[k] === 'string');
    if (!src) return { error: { code: 'bad_args', message: 'load needs xml, code or json' } };
    const b = { id: `b${ctx.state.nextBuild++}`, snapshot_id: `s${ctx.state.nextSnap++}`, name: p.name ?? `build-${src}`, source: src };
    ctx.state.builds.set(b.id, b);
    ctx.state.last = b.id;
    return { ...buildInfo(b), diagnostics: MOCK_DIAGNOSTICS };
  },
  info: (p, ctx) => withBuild(p, ctx, (b) => buildInfo(b)),
  inspect: (p, ctx) => withBuild(p, ctx, (b) => ({
    build_id: b.id, snapshot_id: b.snapshot_id,
    items: [
      { slot: 'Weapon 1', name: 'Mystery Sceptre', base: 'Mystery Sceptre', status: 'unresolved' },
      { slot: 'Helmet', name: 'Doom Crown', base: 'Hubris Circlet', status: 'resolved' },
    ],
    runes: [{ slot: 'Helmet', index: 0, name: 'Greater Iron Rune', status: 'resolved' }],
    gems: [{ group: 8, id: 'Metadata/Items/Gems/SkillGemInfernalLegionSupportThree', name: 'Infernal Legion', status: 'resolved' }],
    tree: { version: '0_5', allocated: 128, ws1: 4, ws2: 3, unknown: [99999] },
    config: [{ var: 'enemyIsBoss', value: 'Pinnacle', status: 'resolved' }],
    diagnostics: [MOCK_DIAGNOSTICS[1]],
  })),
  groups: (p, ctx) => withBuild(p, ctx, (b) => ({
    build_id: b.id, snapshot_id: b.snapshot_id,
    groups: [
      { index: 1, label: 'Raise Spectre', slot: 'Body Armour', enabled: true, includeInFullDPS: true, gems: ['Raise Spectre', 'Infernal Legion'], main: false },
      { index: 8, label: 'Contagion', slot: 'Gloves', enabled: true, includeInFullDPS: true, gems: ['Contagion'], main: true },
    ],
  })),
  builds: (_p, ctx) => ({ builds: [...ctx.state.builds.values()].map((b) => ({ build_id: b.id, snapshot_id: b.snapshot_id, name: b.name })) }),
  drop: (p, ctx) => {
    if (!ctx.state.builds.delete(p.build)) return { error: { code: 'not_found', message: `no build ${p.build}` } };
    return { dropped: p.build };
  },
  selftest: () => ({
    passed: 2, failed: 0, platform: { os: 'linux', arch: 'x86_64', target: 'x86_64-unknown-linux-gnu' },
    checks: [{ name: 'format sniffing', ok: true, detail: 'xml/json/code' }, { name: 'loopback round trip', ok: true }],
  }),
  cancel: () => ({ ok: true }),
};

// @spec CAP-11#7.2, CAP-11#9
function withBuild(p, ctx, fn) {
  const id = p.build ?? ctx.state.last;
  const b = ctx.state.builds.get(id);
  if (!b) return id ? { error: { code: 'not_found', message: `no build ${id}` } } : { error: { code: 'no_build', message: 'no build loaded' } };
  return fn(b);
}

// ---- Phase 1 / CAP-13 M1 fixtures (opt in with startMockServer({ m1: true })) -------------------

/** Methods and features a Phase 1 server adds (CAP-11 §5.3, §6.4). */
export const M1_METHODS = ['summary', 'tree_layout', 'tree_state', 'node_detail'];
export const M1_FEATURES = ['tree_layout'];

const Q = Math.PI / 2;

/** A 20-node tree in pack units: every node type, line and arc edges, an ascendancy and a jewel socket. */
export const M1_LAYOUT = {
  tree_version: '0_5', layout_hash: 'layout-0_5-packmock0001',
  bounds: { min_x: -1000, min_y: -700, max_x: 1200, max_y: 500 },
  nodes: [
    { id: 1, name: 'Witch', type: 'class_start', x: 0, y: 0, group: 1, orbit: 0, orbit_index: 0, class_start: 'Witch', icon_key: 'start', is_jewel_socket: false, is_attribute: false },
    { id: 10, name: 'Intelligence', type: 'normal', x: 200, y: 0, group: 1, orbit: 1, orbit_index: 0, icon_key: 'int', is_jewel_socket: false, is_attribute: true },
    { id: 11, name: 'Spell Damage', type: 'normal', x: 400, y: 0, group: 1, orbit: 2, orbit_index: 0, icon_key: 'spell', is_jewel_socket: false, is_attribute: false },
    { id: 12, name: 'Arcane Focus', type: 'notable', x: 600, y: 0, group: 2, orbit: 2, orbit_index: 0, icon_key: 'arcane', is_jewel_socket: false, is_attribute: false },
    { id: 13, name: 'Energy Shield', type: 'normal', x: 800, y: 200, group: 2, orbit: 2, orbit_index: 4, icon_key: 'es', is_jewel_socket: false, is_attribute: false },
    { id: 14, name: 'Eldritch Battery', type: 'keystone', x: 800, y: 500, group: 3, orbit: 0, orbit_index: 0, icon_key: 'eb', is_jewel_socket: false, is_attribute: false },
    { id: 15, name: 'Jewel Socket', type: 'jewel_socket', x: 0, y: 400, group: 4, orbit: 0, orbit_index: 0, icon_key: 'jewel', is_jewel_socket: true, is_attribute: false },
    { id: 16, name: 'Minion Life', type: 'normal', x: -200, y: 0, group: 1, orbit: 1, orbit_index: 8, icon_key: 'minion', is_jewel_socket: false, is_attribute: false },
    { id: 17, name: 'Lord of the Dead', type: 'notable', x: -400, y: 0, group: 1, orbit: 2, orbit_index: 8, icon_key: 'minion', is_jewel_socket: false, is_attribute: false },
    { id: 18, name: 'Cast Speed', type: 'normal', x: 0, y: -300, group: 5, orbit: 0, orbit_index: 0, icon_key: 'cast', is_jewel_socket: false, is_attribute: false },
    { id: 19, name: 'Attack Speed', type: 'normal', x: 0, y: -500, group: 5, orbit: 1, orbit_index: 0, icon_key: 'attack', is_jewel_socket: false, is_attribute: false },
    { id: 20, name: 'Lich', type: 'normal', x: -900, y: -600, group: 9, orbit: 0, orbit_index: 0, ascendancy: 'Lich', icon_key: 'asc', is_jewel_socket: false, is_attribute: false },
    { id: 21, name: 'Eternal Life', type: 'notable', x: -1000, y: -700, group: 9, orbit: 1, orbit_index: 0, ascendancy: 'Lich', icon_key: 'asc', is_jewel_socket: false, is_attribute: false },
    { id: 22, name: 'Instilled Mana', type: 'notable', x: 1200, y: 0, group: 6, orbit: 0, orbit_index: 0, icon_key: 'mana', is_jewel_socket: false, is_attribute: false },
    { id: 23, name: 'Mind over Matter', type: 'keystone', x: -800, y: 400, group: 7, orbit: 0, orbit_index: 0, icon_key: 'mom', is_jewel_socket: false, is_attribute: false },
    { id: 24, name: 'Jewel Radius Life', type: 'normal', x: 100, y: 500, group: 4, orbit: 1, orbit_index: 3, icon_key: 'life', is_jewel_socket: false, is_attribute: false },
  ],
  edges: [
    { a: 1, b: 10, kind: 'line' }, { a: 10, b: 11, kind: 'line' }, { a: 11, b: 12, kind: 'line' },
    { a: 12, b: 13, kind: 'arc', arc: { cx: 600, cy: 200, r: 200, from_angle: -Q, to_angle: 0 } },
    { a: 13, b: 14, kind: 'line' }, { a: 1, b: 15, kind: 'line' }, { a: 1, b: 16, kind: 'line' }, { a: 16, b: 17, kind: 'line' },
    { a: 1, b: 18, kind: 'line' }, { a: 18, b: 19, kind: 'line' }, { a: 20, b: 21, kind: 'line' }, { a: 15, b: 24, kind: 'line' },
  ],
  groups: [{ id: 1, x: 0, y: 0, orbits: [0, 1, 2] }, { id: 2, x: 600, y: 200, orbits: [2] }],
  ascendancies: [{ name: 'Lich', origin_offset: { x: -900, y: -600 }, bounds: { min_x: -1000, min_y: -700, max_x: -900, max_y: -600 } }],
  classes: [{ name: 'Witch', start_node: 1 }],
};

// @spec CAP-11#5.3
function m1TreeNodes(mode) {
  const n = (id, allocated, weapon_set, source, extra = {}) => ({ id, allocated, weapon_set, source, reachable: true, dist: allocated ? 0 : null, path_cost: allocated ? 0 : null, ...extra });
  return [
    n(1, true, 0, 'class_start'), n(10, true, 0, 'allocated', { attribute_choice: 'Int' }), n(11, true, 0, 'allocated'), n(12, true, 0, 'allocated'),
    n(13, false, 0, null, { dist: 1, path_cost: 1 }), n(14, false, 0, null, { dist: 2, path_cost: 2 }),
    n(15, true, 0, 'allocated'), n(16, true, 2, 'allocated'), n(17, true, 2, 'allocated'), n(18, true, 1, 'allocated'),
    n(19, false, 0, null, mode === 2 ? { reachable: false, dist: null, path_cost: null } : { dist: 1, path_cost: 1 }),
    n(20, true, 0, 'allocated'), n(21, true, 0, 'allocated'), n(22, true, 0, 'instilled'), n(23, true, 0, 'granted'), n(24, true, 0, 'jewel'),
    n(99999, true, 0, 'allocated', { reachable: false }),
  ].map((x) => { if (x.source === null) delete x.source; return x; });
}

const M1_NODE_STATS = {
  12: { stats: [
    { line: '24% increased Spell Damage', parse_status: 'parsed', mods: [{ name: 'Damage', type: 'INC', value: 24, flags: 'Spell' }] },
    { line: '+10 to Intelligence', parse_status: 'parsed', mods: [{ name: 'Int', type: 'BASE', value: 10 }] },
    { line: 'Gain 5% of Damage as Extra Fire Damage while on Low Mana', parse_status: 'partial', mods: [{ name: 'DamageGainAsFire', type: 'BASE', value: 5 }] },
  ] },
  14: { stats: [
    { line: 'Energy Shield protects Mana instead of Life', parse_status: 'parsed', mods: [{ name: 'EnergyShieldProtectsMana', type: 'FLAG', value: true }] },
    { line: 'Your Arcane Whispers echo twice', parse_status: 'unparsed', mods: [] },
  ] },
};

// @spec CAP-11#5.3
function m1NodeDetail(id, mode) {
  const node = M1_LAYOUT.nodes.find((x) => x.id === id);
  if (!node) return null;
  const st = M1_NODE_STATS[id] ?? { stats: [{ line: `+5 to ${node.name}`, parse_status: 'parsed', mods: [{ name: node.name, type: 'BASE', value: 5 }] }] };
  const paths = { 13: [13], 14: [13, 14], 19: mode === 2 ? [] : [19] };
  const orphans = { 10: [11, 12], 11: [12], 1: [], 16: [17], 18: [], 15: [24] };
  const path = paths[id] ?? [];
  return {
    id, name: node.name, type: node.type, stats: st.stats,
    effective_stats: st.stats.map((s) => s.line), path, path_cost: id in paths ? (path.length || null) : 0,
    orphans_if_removed: orphans[id] ?? [],
  };
}

/** CAP-11 §6.4 summary values for the mock build (not game-accurate; shapes and number kinds only). */
export const M1_SUMMARY = {
  player: {
    TotalEHP: 18234.567891234, Life: 1503, LifeUnreserved: 1503, Mana: 2211, ManaUnreserved: 1011, EnergyShield: 4021, Armour: 312,
    Evasion: 1207, Spirit: 245, PhysicalDamageReduction: 5.125, FireResist: 75, ColdResist: 75, LightningResist: 75, ChaosResist: -12,
    BlockChance: 0, SpellBlockChance: 12.5, EffectiveMovementSpeedMod: 1.1, Str: 67, Dex: 89, Int: 412,
    PhysicalMaximumHitTaken: 6012.5, FireMaximumHitTaken: 21544, ColdMaximumHitTaken: 21544.125, LightningMaximumHitTaken: 20981.75, ChaosMaximumHitTaken: 4210.333333333333,
    TotalDPS: 575.60316666667, TotalDotDPS: 0, CombinedDPS: 575.60316666667, FullDPS: 12345.678, FullDotDPS: null,
  },
  minion: { type: 'RaisedSkeletonWarriors', Life: 4012.5, EnergyShield: 0, Armour: 1450, Evasion: 300, FireResist: 30, ColdResist: 30, LightningResist: 30, ChaosResist: 0, CombinedDPS: 1234.25 },
  fullDPS: [
    { name: 'Frost Bomb', part: '', dps: 575.60316666667, count: 1, source: 'Frost Bomb' },
    { name: 'Ignite', part: '', dps: 812.05, count: 1, source: 'Raise Spectre (Infernal Legion)' },
  ],
  infernalLegionIgniteDPS: 812.05,
  unparsed_count: 3,
  unsupported_hooks: [],
  config: { preset: 'mapping', context_hash: 'ctx01', overrides: {} },
};

/** Phase 1 method implementations; `startMockServer({ m1: true })` layers them over the Phase 0 set. */
export const M1_HANDLERS = {
  tree_layout: (p) => (p.tree_version === '0_5' ? M1_LAYOUT : { error: { code: 'not_found', message: `no tree ${p.tree_version}` } }),
  tree_state: (p, ctx) => withBuild(p, ctx, (b) => ({
    build_id: b.id, snapshot_id: b.snapshot_id, nodes: m1TreeNodes(p.mode ?? 0),
    points: { normal: 6, ascendancy: 2, secondary: 0, ws1: 1, ws2: 2, available: 3 },
    jewels: [{ socket: 15, item: 'Grand Spectrum' }],
    diagnostics: [
      { code: 'tree.unknown_node', severity: 'warning', cap: 'CAP-04', subject: 'node:99999', message: 'node 99999 is not in tree 0_5' },
      { code: 'tree.weapon_set_imbalance', severity: 'warning', cap: 'CAP-04', subject: 'tree', message: 'Weapon Set I has 1 point, Weapon Set II has 2' },
    ],
  })),
  node_detail: (p, ctx) => withBuild(p, ctx, (b) => {
    const d = m1NodeDetail(Number(p.node), p.mode ?? 0);
    if (!d) return { error: { code: 'not_found', message: `no node ${p.node}`, data: { diagnostic: 'tree.unknown_node' } } };
    return { build_id: b.id, snapshot_id: b.snapshot_id, ...d };
  }),
  summary: (p, ctx) => withBuild(p, ctx, (b) => ({
    build: { ...buildInfo(b), mainSkill: 'Frost Bomb' }, build_id: b.id, snapshot_id: b.snapshot_id, ...structuredClone(M1_SUMMARY),
    diagnostics: [{ code: 'parse.unparsed_line', severity: 'warning', cap: 'CAP-03', subject: 'node:14', message: 'line not parsed: "Your Arcane Whispers echo twice"' }],
  })),
  inspect: (p, ctx) => withBuild(p, ctx, (b) => ({
    build_id: b.id, snapshot_id: b.snapshot_id,
    items: [
      { slot: 'Weapon 1', name: 'Mystery Sceptre', base: 'Mystery Sceptre', status: 'unresolved', weapon_set: 1, lines: [{ text: 'Grants Skill: Purity of Fire', scope: 'global', kind: 'implicit', parse_status: 'unparsed' }] },
      { slot: 'Weapon 2', name: 'Rattling Sceptre', base: 'Rattling Sceptre', status: 'resolved', weapon_set: 2,
        lines: [{ text: '+40 to maximum Spirit', scope: 'local', kind: 'explicit', parse_status: 'parsed' }, { text: '18% increased Spirit', scope: 'local', kind: 'explicit', parse_status: 'parsed' }],
        computed: { Spirit: 118 } },
      { slot: 'Helmet', name: 'Doom Crown', base: 'Hubris Circlet', status: 'resolved',
        lines: [
          { text: '+120 to maximum Energy Shield', scope: 'local', kind: 'explicit', parse_status: 'parsed' },
          { text: '+15% to Fire Resistance', scope: 'local', kind: 'rune', parse_status: 'parsed' },
          { text: '+80 to maximum Life', scope: 'global', kind: 'explicit', parse_status: 'parsed' },
          { text: '+1 to nothing', scope: 'global', kind: 'explicit', parse_status: 'unparsed' },
          { text: '10% increased effect of Arcane Surge', scope: 'global', kind: 'explicit', parse_status: 'partial' },
        ],
        computed: { EnergyShield: 245, Armour: 0, Evasion: 0 },
        runes: [{ index: 0, name: 'Greater Iron Rune', status: 'resolved', lines: [{ text: '+15% to Fire Resistance', scope: 'global', parse_status: 'parsed' }] }] },
      { slot: 'Gloves', name: 'Grip', base: 'Gauze Wraps', status: 'resolved', lines: [{ text: '+25 to Evasion Rating', scope: 'local', parse_status: 'parsed' }], computed: { Evasion: 61.5 } },
    ],
    flasks: [{ slot: 'Flask 1', name: 'Ultimate Mana Flask', base: 'Ultimate Mana Flask', status: 'resolved', active: true, lines: [{ text: '50% increased Amount Recovered', scope: 'local', parse_status: 'parsed' }] }],
    charms: [{ slot: 'Charm 1', name: 'Thawing Charm', base: 'Thawing Charm', status: 'resolved', active: false, lines: [{ text: 'Used when you become Frozen', scope: 'local', parse_status: 'parsed' }] }],
    runes: [{ slot: 'Helmet', index: 0, name: 'Greater Iron Rune', status: 'resolved' }],
    gems: [{ group: 8, id: 'Metadata/Items/Gems/SkillGemInfernalLegionSupportThree', name: 'Infernal Legion', status: 'resolved' }],
    tree: { version: '0_5', allocated: 128, ws1: 4, ws2: 3, unknown: [99999] },
    config: [{ var: 'enemyIsBoss', value: 'Pinnacle', status: 'resolved' }],
    diagnostics: [MOCK_DIAGNOSTICS[1], { code: 'parse.unparsed_line', severity: 'info', cap: 'CAP-03', subject: 'item:Helmet', message: 'line not parsed: "+1 to nothing"' }],
  })),
};

// ---- Phase 2 / CAP-13 M2 fixtures (opt in with startMockServer({ m2: true }); implies m1) ---------

/** Methods a Phase 2 server adds for offence, main group and config (CAP-11 §7.2). No new feature. */
export const M2_METHODS = ['set_main', 'evaluate', 'config_schema', 'config_get'];

/** CAP-10 §6.7 named context presets the mock accepts in `summary` / `evaluate`. */
export const M2_PRESETS = ['mapping', 'boss', 'pinnacle', 'uber'];

/** Socket groups of the M2 mock build (CAP-11 §6.2 shape; gem details come from `inspect.gems`). */
export const M2_GROUPS = [
  { index: 1, label: 'Raise Spectre', slot: 'Body Armour', enabled: true, includeInFullDPS: true, gems: ['Raise Spectre', 'Infernal Legion'] },
  { index: 4, label: 'Frost Bomb', slot: 'Weapon 1', enabled: true, includeInFullDPS: true, gems: ['Frost Bomb', 'Concentrated Effect', 'Controlled Destruction'] },
  { index: 6, label: 'Rolling Slam', slot: 'Weapon 2', enabled: true, includeInFullDPS: false, gems: ['Rolling Slam', 'Bleed I', 'Heavy Swing'] },
  { index: 8, label: 'Contagion', slot: 'Gloves', enabled: true, includeInFullDPS: true, gems: ['Contagion', 'Withering Touch'] },
  { index: 9, label: 'Arcane Surge', slot: 'Boots', enabled: false, includeInFullDPS: false, gems: ['Arcane Surge'] },
];

/** `inspect.gems` for the M2 build: level / quality / support per gem, joined to groups by `group`. */
export const M2_GEMS = [
  { group: 1, id: 'Metadata/Items/Gems/SkillGemRaiseSpectre', name: 'Raise Spectre', level: 20, quality: 20, support: false, status: 'resolved' },
  { group: 1, id: 'Metadata/Items/Gems/SkillGemInfernalLegionSupportThree', name: 'Infernal Legion', level: 3, quality: 0, support: true, status: 'resolved' },
  { group: 4, id: 'Metadata/Items/Gems/SkillGemFrostBomb', name: 'Frost Bomb', level: 21, quality: 20, support: false, status: 'resolved' },
  { group: 4, id: 'Metadata/Items/Gems/SupportGemConcentratedEffect', name: 'Concentrated Effect', level: 1, quality: 0, support: true, status: 'resolved' },
  { group: 4, id: 'Metadata/Items/Gems/SupportGemControlledDestruction', name: 'Controlled Destruction', level: 1, quality: 0, support: true, status: 'resolved' },
  { group: 6, id: 'Metadata/Items/Gems/SkillGemRollingSlam', name: 'Rolling Slam', level: 19, quality: 13, support: false, status: 'resolved' },
  { group: 6, id: 'Metadata/Items/Gems/SupportGemBleedOne', name: 'Bleed I', level: 1, quality: 0, support: true, status: 'resolved' },
  { group: 6, id: 'Metadata/Items/Gems/SupportGemHeavySwing', name: 'Heavy Swing', level: 1, quality: 0, support: true, status: 'unresolved' },
  { group: 8, id: 'Metadata/Items/Gems/SkillGemContagion', name: 'Contagion', level: 20, quality: 20, support: false, status: 'resolved' },
  { group: 8, id: 'Metadata/Items/Gems/SupportGemWitheringTouch', name: 'Withering Touch', level: 1, quality: 0, support: true, status: 'resolved' },
  { group: 9, id: 'Metadata/Items/Gems/SkillGemArcaneSurge', name: 'Arcane Surge', level: 12, quality: 0, support: false, status: 'resolved' },
];

/**
 * Player offence per main group under the saved config (CAP-11 §6.4 keys plus ailment DPS). Not
 * game-accurate: realistic shapes for a cold spell hit (Frost Bomb), an attack with bleed (Rolling
 * Slam) and a chaos DoT with poison/ignite (Contagion).
 */
export const M2_OFFENCE = {
  1: { AverageHit: 0, Speed: 0, CritChance: 0, CritMultiplier: 0, HitChance: 0, TotalDPS: 0, TotalDotDPS: 0, CombinedDPS: 0 },
  4: { AverageHit: 1834.7712345678901, Speed: 1.3157894736842106, CritChance: 14.25, CritMultiplier: 2.95, HitChance: 100,
    TotalDPS: 2414.1726770630133, TotalDotDPS: 0, CombinedDPS: 2414.1726770630133 },
  6: { AverageHit: 912.33333333333337, Speed: 1.6625, CritChance: 8.5, CritMultiplier: 2.5, HitChance: 92.47,
    TotalDPS: 1402.5841234, TotalDotDPS: 0, CombinedDPS: 1715.0841234, BleedDPS: 312.5 },
  8: { AverageHit: 0, Speed: 1.25, CritChance: 0, CritMultiplier: 0, HitChance: 100,
    TotalDPS: 0, TotalDotDPS: 1543.2109876543, CombinedDPS: 2475.6609876543, IgniteDPS: 812.05, PoisonDPS: 120.4 },
  9: { AverageHit: 0, Speed: 0, CritChance: 0, CritMultiplier: 0, HitChance: 0, TotalDPS: 0, TotalDotDPS: 0, CombinedDPS: 0 },
};

/** Mock-side preset scaling of DPS/EHP fields (fixture variety only; the UI never scales anything). */
const M2_PRESET_SCALE = { saved: 1, mapping: 1.3125, boss: 1.125, pinnacle: 1, uber: 0.71875 };
const M2_SCALED = ['AverageHit', 'TotalDPS', 'TotalDotDPS', 'CombinedDPS', 'IgniteDPS', 'BleedDPS', 'PoisonDPS', 'FullDPS'];

/** ConfigSchema options (CAP-10 §5 `ConfigOption` subset). */
export const M2_CONFIG_SCHEMA = {
  options: [
    { var: 'enemyIsBoss', section: 'Enemy Stats', type: 'list', label: 'Is the enemy a Boss?', default: 'Pinnacle',
      list: [{ val: 'None', label: 'No' }, { val: 'Boss', label: 'Standard Boss' }, { val: 'Pinnacle', label: 'Pinnacle Boss' }, { val: 'Uber', label: 'Uber Pinnacle Boss' }] },
    { var: 'resistancePenalty', section: 'General', type: 'list', label: 'Resistance penalty', default: -60,
      list: [{ val: 0, label: 'None' }, { val: -30, label: 'Act 5 (-30%)' }, { val: -60, label: 'Endgame (-60%)' }] },
    { var: 'enemyLevel', section: 'Enemy Stats', type: 'count', label: 'Enemy level', default: null },
    { var: 'usePowerCharges', section: 'When In Combat', type: 'check', label: 'Do you use Power Charges?', default: false },
    { var: 'conditionEnemyIgnited', section: 'When In Combat', type: 'check', label: 'Is the enemy Ignited?', default: false, gates: [{ kind: 'ifEnemyCond', operand: 'Ignited' }] },
    { var: 'multiplierNearbyEnemies', section: 'When In Combat', type: 'count', label: '# of nearby enemies', default: 0 },
    { var: 'demonFormStacks', section: 'Skill Options', type: 'count', label: 'Demon Form stacks', default: 0, gates: [{ kind: 'ifSkill', operand: 'Demon Form' }] },
  ],
  presets: M2_PRESETS,
};

/** Saved config input of every M2 mock build. */
const M2_CONFIG_INPUT = { enemyIsBoss: 'Pinnacle', usePowerCharges: true, conditionEnemyIgnited: true, demonFormStacks: 3, legacyMysteryToggle: true };

// @spec CAP-11#6.4, CAP-10#6.7
function m2Summary(b, preset, overrides) {
  const main = b.main ?? 8;
  const scale = M2_PRESET_SCALE[preset ?? 'saved'];
  const base = structuredClone(M1_SUMMARY);
  const offence = { ...M2_OFFENCE[main] };
  for (const k of M2_SCALED) if (typeof offence[k] === 'number' && offence[k] !== 0) offence[k] *= scale;
  const player = { ...base.player, ...offence, FullDPS: base.player.FullDPS * scale, TotalEHP: base.player.TotalEHP / scale };
  const group = M2_GROUPS.find((g) => g.index === main);
  return {
    ...base,
    build: { ...buildInfo(b), mainSkill: group?.label ?? '' },
    build_id: b.id, snapshot_id: b.snapshot_id,
    player,
    unsupported_hooks: [{ code: 'skill.unsupported_hook', severity: 'warning', cap: 'CAP-06', subject: 'group:6', message: 'hook "RollingSlamAftershock" has no native implementation' }],
    config: { preset: preset ?? null, context_hash: `ctx-${preset ?? 'saved'}-${main}`, overrides: overrides ?? {} },
    diagnostics: [{ code: 'parse.unparsed_line', severity: 'warning', cap: 'CAP-03', subject: 'node:14', message: 'line not parsed: "Your Arcane Whispers echo twice"' }],
  };
}

// @spec CAP-10#6.7, CAP-11#9
function presetError(preset) {
  if (preset === undefined || preset === null || M2_PRESETS.includes(preset)) return null;
  return { error: { code: 'bad_args', message: `unknown preset ${JSON.stringify(preset)}`, data: { diagnostic: 'config.preset_unknown', presets: M2_PRESETS } } };
}

/** Phase 2 method implementations; `startMockServer({ m2: true })` layers them over Phase 0 + M1. */
export const M2_HANDLERS = {
  groups: (p, ctx) => withBuild(p, ctx, (b) => ({
    build_id: b.id, snapshot_id: b.snapshot_id,
    groups: M2_GROUPS.map((g) => ({ ...g, gems: [...g.gems], main: g.index === (b.main ?? 8) })),
  })),
  summary: (p, ctx) => withBuild(p, ctx, (b) => presetError(p.preset) ?? m2Summary(b, p.preset, {})),
  evaluate: (p, ctx) => withBuild(p, ctx, (b) => presetError(p.preset) ?? m2Summary(b, p.preset, p.overrides ?? p.config ?? {})),
  set_main: (p, ctx) => withBuild(p, ctx, (b) => {
    const want = p.group;
    const q = String(want ?? '').toLowerCase();
    const g = typeof want === 'number' || /^\d+$/.test(q)
      ? M2_GROUPS.find((x) => x.index === Number(want))
      : M2_GROUPS.find((x) => q && (x.label.toLowerCase().includes(q) || x.gems.some((n) => n.toLowerCase().includes(q))));
    if (!g) return { error: { code: 'not_found', message: `no socket group ${JSON.stringify(want)}` } };
    b.main = g.index;
    b.snapshot_id = `s${ctx.state.nextSnap++}`;
    publish(ctx, { build_id: b.id, snapshot_id: b.snapshot_id, cause: 'set_main' });
    return { build_id: b.id, snapshot_id: b.snapshot_id, mainSocketGroup: g.index };
  }),
  config_schema: () => structuredClone(M2_CONFIG_SCHEMA),
  config_get: (p, ctx) => withBuild(p, ctx, (b) => {
    const known = new Map(M2_CONFIG_SCHEMA.options.map((o) => [o.var, o]));
    const vars = [...new Set([...M2_CONFIG_SCHEMA.options.map((o) => o.var), ...Object.keys(M2_CONFIG_INPUT)])];
    const values = vars.map((v) => {
      const o = known.get(v);
      const set = v in M2_CONFIG_INPUT;
      return { var: v, value: set ? M2_CONFIG_INPUT[v] : o.default, default: o ? o.default : null,
        status: !o ? 'unknown' : set ? 'input' : 'default', gate: v === 'demonFormStacks' ? 'inactive' : 'active', section: o?.section ?? '' };
    });
    return {
      build_id: b.id, snapshot_id: b.snapshot_id, values, preset: null, context_hash: `ctx-saved-${b.main ?? 8}`,
      diagnostics: [
        { code: 'config.inactive_option', severity: 'info', cap: 'CAP-10', subject: 'config:demonFormStacks', message: 'demonFormStacks is set but its gate ifSkill "Demon Form" is false for this build' },
        { code: 'config.unknown_option', severity: 'warning', cap: 'CAP-10', subject: 'config:legacyMysteryToggle', message: 'legacyMysteryToggle is not a known config option; kept for export' },
      ],
    };
  }),
  inspect: (p, ctx) => {
    const r = M1_HANDLERS.inspect(p, ctx);
    return r.error ? r : { ...r, gems: structuredClone(M2_GEMS) };
  },
};

// ---- CAP-13 M2 completion fixtures (opt in with startMockServer({ m2full: true }); implies m2) -------

/** Methods an M2-complete server adds: Full DPS, allocation, breakdowns, export, edit sessions (CAP-11 §5.3, §7.2). */
export const M2_FULL_METHODS = ['set_fulldps', 'allocate', 'deallocate', 'breakdown', 'breakdown_tree', 'export',
  'session_open', 'session_apply', 'session_undo', 'session_redo', 'session_diff', 'session_commit'];
/** Features an M2-complete server advertises (CAP-11 §5.2). */
export const M2_FULL_FEATURES = ['tree_layout', 'breakdown', 'edit_session', 'export'];
/** Default stats of `session_apply.summary_delta` / `session_diff.output_deltas` in the mock. */
export const M2_FULL_DELTA_STATS = ['CombinedDPS', 'FullDPS', 'TotalEHP', 'Life'];

const BASE_ALLOCATED = new Set(m1TreeNodes(0).filter((n) => n.allocated).map((n) => n.id));
const DEFAULT_FULLDPS = M2_GROUPS.filter((g) => g.includeInFullDPS).map((g) => g.index);

// @spec CAP-11#5.3, CAP-13#6.4
function buildDoc(b) {
  return { alloc: new Map(b.alloc ?? []), fulldps: new Set(b.fulldps ?? DEFAULT_FULLDPS), main: b.main ?? 8, m3: !!b.m3, p10: !!b.p10, ext: structuredClone(b.ext ?? emptyExt()) };
}

// @spec CAP-11#5.3, CAP-13#6.4
function cloneDoc(d) { return { alloc: new Map(d.alloc), fulldps: new Set(d.fulldps), main: d.main, m3: !!d.m3, p10: !!d.p10, ext: structuredClone(d.ext ?? emptyExt()) }; }

// @spec CAP-11#5.3
function isAlloc(doc, id) { return doc.alloc.has(id) ? doc.alloc.get(id) : BASE_ALLOCATED.has(id); }

// @spec CAP-11#5.3
function allocatedIds(doc) {
  return [...new Set([...BASE_ALLOCATED, ...doc.alloc.keys()])].filter((id) => isAlloc(doc, id)).sort((a, b) => a - b);
}

/** Resolve `{build?, session?, revision?}` → `{b, doc, ident}` or `{error}` (reads run on the named revision, CAP-11 §7.3). */
// @spec CAP-11#7.3, CAP-11#5.3, CAP-11#9
function target(p, ctx) {
  if (p.session !== undefined && p.session !== null) {
    const s = ctx.state.sessions?.get(p.session);
    if (!s) return { error: { code: 'not_found', message: `no session ${p.session}` } };
    const want = p.revision ?? s.ptr;
    const r = s.revs.find((x) => x.revision === want);
    if (!r) return { error: { code: 'not_found', message: `session ${s.id} has no revision ${want}`, data: { diagnostic: 'session.history_evicted' } } };
    const b = ctx.state.builds.get(s.build);
    return { b, doc: r.doc, ident: { build_id: b.id, snapshot_id: r.snapshot_id, session: s.id, revision: r.revision } };
  }
  const id = p.build ?? ctx.state.last;
  const b = ctx.state.builds.get(id);
  if (!b) return id ? { error: { code: 'not_found', message: `no build ${id}` } } : { error: { code: 'no_build', message: 'no build loaded' } };
  return { b, doc: buildDoc(b), ident: { build_id: b.id, snapshot_id: b.snapshot_id } };
}

/** Mock Full DPS rows for the selected groups (fixture values; the mock plays the engine). */
// @spec CAP-11#6.4
function m2FullDpsRows(doc) {
  const rows = [];
  for (const g of M2_GROUPS) {
    if (!doc.fulldps.has(g.index)) continue;
    const dps = M2_OFFENCE[g.index]?.CombinedDPS ?? 0;
    if (dps) rows.push({ name: g.label, part: '', dps, count: 1, source: g.label });
    if (g.index === 1) rows.push({ name: 'Ignite', part: '', dps: 812.05, count: 1, source: 'Raise Spectre (Infernal Legion)' });
  }
  return rows;
}

// @spec CAP-11#6.4, CAP-13#6.4
function m2FullSummary(t, preset, overrides) {
  const s = m2Summary({ ...t.b, main: t.doc.main }, preset, overrides);
  const rows = m2FullDpsRows(t.doc);
  const added = allocatedIds(t.doc).length - BASE_ALLOCATED.size;
  s.player.Life = 1503 + 12 * added;
  s.player.FullDPS = rows.reduce((a, r) => a + r.dps, 0);
  s.fullDPS = rows;
  if (rows.some((r) => / \(Infernal Legion\)$/.test(r.source))) s.infernalLegionIgniteDPS = 812.05; else delete s.infernalLegionIgniteDPS;
  s.build.allocatedNodes = 128 + added;
  if (t.doc.m3) applyM3Gains(s, t.doc);
  return { ...s, ...t.ident };
}

// @spec CAP-11#5.3, CAP-09#5
function m2Delta(before, after) {
  const delta = {}; const pct = {};
  for (const k of M2_FULL_DELTA_STATS) {
    const a = before.player[k]; const z = after.player[k];
    delta[k] = typeof a === 'number' && typeof z === 'number' ? z - a : null;
    pct[k] = typeof a === 'number' && typeof z === 'number' && a !== 0 ? ((z - a) / a) * 100 : null;
  }
  return { delta, pct };
}

/** Apply CAP-09 edits to a doc; returns an error object or null. */
// @spec CAP-11#5.3, CAP-09#5, CAP-11#9
function applyEdits(doc, edits) {
  for (const e of edits) {
    if (e?.kind === 'add_nodes' || e?.kind === 'remove_nodes') {
      for (const id of e.ids ?? []) {
        if (!M1_LAYOUT.nodes.some((n) => n.id === Number(id))) return { error: { code: 'bad_args', message: `node ${id} is not in tree 0_5`, data: { diagnostic: 'tree.unknown_node' } } };
        doc.alloc.set(Number(id), e.kind === 'add_nodes');
      }
    } else if (e?.kind === 'set_fulldps') {
      doc.fulldps = new Set(e.groups === 'all' ? M2_GROUPS.map((g) => g.index) : e.groups === 'none' ? [] : e.groups);
    } else if (e?.kind === 'set_main') {
      doc.main = Number(e.group);
    } else if (doc.m3 && M3_EDIT_KINDS.includes(e?.kind)) {
      const bad = applyM3Edit(doc, e);
      if (bad) return bad;
    } else if (doc.p10 && PHASE10_EDIT_KINDS.includes(e?.kind)) {
      const bad = applyPhase10Edit(doc, e);
      if (bad) return bad;
    } else if (e?.kind !== 'set_attribute_choice') {
      return { error: { code: 'bad_args', message: `unknown edit ${JSON.stringify(e?.kind)}`, data: { diagnostic: 'session.unknown_edit' } } };
    }
  }
  return null;
}

/** BuildDoc paths an edit changes (session_diff.build_diff). */
// @spec CAP-11#5.3
function editPaths(e) {
  return { add_nodes: 'passives.hashes', remove_nodes: 'passives.hashes', set_fulldps: 'skills.fullDPS', set_main: 'skills.mainSocketGroup', set_attribute_choice: 'passives.attributeChoices',
    replace_item: 'items', replace_rune: 'items.runes', grant_passive: 'passives.granted', add_support: 'skills.gems', set_gem: 'skills.gems', add_custom_mod: 'config.customMods', set_config: 'config' }[e.kind] ?? `edit.${e.kind}`;
}

/** The mock CAP-08 breakdown tree for `stat` of `actor` (fixture shape; values are not game math). */
// @spec CAP-11#5.3, CAP-08#4
function m2BreakdownTree(stat, actor, summary) {
  const value = summary?.[actor]?.[stat];
  if (stat === 'Life' && actor === 'player') {
    return {
      node_id: 'player.Life', label: 'Life', key: 'Life', value, formula: 'life.total',
      inputs: [{ name: 'base', value: 1336 }, { name: 'inc', value: 12.5 }, { name: 'more', value: 1 }],
      buckets: { base: 1336, inc: 12.5, more: 1, override: null }, source: { kind: 'derived', ref: 'Life' },
      children: [
        { node_id: 'player.Life/base', label: 'Base Life', value: 1336, key: 'Life', formula: 'sum.base',
          rows: [
            { value: 1216, mod: 'BASE Life (level 97)', source: { kind: 'base', ref: 'Witch' } },
            { value: 80, mod: '+80 to maximum Life', source: { kind: 'item', ref: 'Helmet' } },
            { value: 40, mod: '+40 to maximum Life', source: { kind: 'tree_node', ref: 12 } },
          ],
          children: [
            { node_id: 'player.Life/base/item:Helmet', label: 'Doom Crown', value: 80, source: { kind: 'item', ref: 'Helmet' }, children: [] },
            { node_id: 'player.Life/base/node:12', label: 'Arcane Focus', value: 40, source: { kind: 'tree_node', ref: 12 }, children: [] },
          ] },
        { node_id: 'player.Life/inc', label: 'Increased Life', value: 12.5, key: 'Life', formula: 'sum.inc',
          rows: [
            { value: 8, mod: '8% increased maximum Life', source: { kind: 'tree_node', ref: 10 } },
            { value: 4.5, mod: '4.5% increased maximum Life', source: { kind: 'gem', ref: { group: 1, index: 1 } } },
          ],
          children: [
            { node_id: 'player.Life/inc/node:10', label: 'Intelligence', value: 8, source: { kind: 'tree_node', ref: 10 }, children: [] },
            { node_id: 'player.Life/inc/gem:1:1', label: 'Infernal Legion', value: 4.5, source: { kind: 'gem', ref: { group: 1, index: 1 } }, children: [] },
            { node_id: 'player.Life/inc/config:usePowerCharges', label: 'Power Charges (config)', value: 0, source: { kind: 'config', ref: 'usePowerCharges' }, children: [] },
          ] },
      ],
    };
  }
  if (value === undefined) return null;
  return { node_id: `${actor}.${stat}`, label: stat, key: stat, value, formula: 'output', source: { kind: 'derived', ref: stat },
    inputs: [{ name: stat, value }], children: [] };
}

/** M2-complete method implementations; `startMockServer({ m2full: true })` layers them over Phase 0 + M1 + M2. */
export const M2_FULL_HANDLERS = {
  groups: (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    return { ...t.ident, groups: M2_GROUPS.map((g) => ({ ...g, gems: [...g.gems], includeInFullDPS: t.doc.fulldps.has(g.index), main: g.index === t.doc.main })) };
  },
  summary: (p, ctx) => { const t = target(p, ctx); return t.error ? t : presetError(p.preset) ?? m2FullSummary(t, p.preset, {}); },
  evaluate: (p, ctx) => { const t = target(p, ctx); return t.error ? t : presetError(p.preset) ?? m2FullSummary(t, p.preset, p.overrides ?? p.config ?? {}); },
  tree_state: (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    const r = M1_HANDLERS.tree_state({ ...p, build: t.b.id, session: undefined }, ctx);
    r.nodes = r.nodes.map((n) => {
      if (!t.doc.alloc.has(n.id)) return n;
      if (t.doc.alloc.get(n.id)) return { ...n, allocated: true, weapon_set: 0, source: n.source ?? 'allocated', reachable: true, dist: 0, path_cost: 0 };
      const { source: _s, attribute_choice: _a, ...rest } = n;
      return { ...rest, allocated: false, weapon_set: 0, reachable: true, dist: 1, path_cost: 1 };
    });
    return { ...r, ...t.ident };
  },
  node_detail: (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    const d = m1NodeDetail(Number(p.node), p.mode ?? 0);
    if (!d) return { error: { code: 'not_found', message: `no node ${p.node}`, data: { diagnostic: 'tree.unknown_node' } } };
    const path = d.path.filter((id) => !isAlloc(t.doc, id));
    const extra = d.id === 13 && isAlloc(t.doc, 14) ? [14] : [];
    return { ...t.ident, ...d, path, path_cost: isAlloc(t.doc, d.id) ? 0 : path.length || d.path_cost,
      orphans_if_removed: [...d.orphans_if_removed, ...extra].filter((id) => isAlloc(t.doc, id)) };
  },
  set_fulldps: (p, ctx) => withBuild(p, ctx, (b) => {
    const g = p.groups;
    if (!(g === 'all' || g === 'none' || (Array.isArray(g) && g.every((x) => Number.isInteger(x) && x >= 1)))) {
      return { error: { code: 'bad_args', message: 'groups must be indices, "all" or "none"' } };
    }
    b.fulldps = g === 'all' ? M2_GROUPS.map((x) => x.index) : g === 'none' ? [] : [...g];
    b.snapshot_id = `s${ctx.state.nextSnap++}`;
    publish(ctx, { build_id: b.id, snapshot_id: b.snapshot_id, cause: 'set_fulldps' });
    return M2_FULL_HANDLERS.groups({ build: b.id }, ctx);
  }),
  allocate: (p, ctx) => m2Alloc(p, ctx, true),
  deallocate: (p, ctx) => m2Alloc(p, ctx, false),
  breakdown_tree: (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    if (typeof p.stat !== 'string' || !p.stat) return { error: { code: 'bad_args', message: 'breakdown_tree needs stat' } };
    const actor = p.actor ?? 'player';
    const root = m2BreakdownTree(p.stat, actor, m2FullSummary(t));
    if (!root) return { error: { code: 'bad_args', message: `unknown stat ${p.stat} for ${actor}`, data: { diagnostic: 'sweep.unknown_stat' } } };
    return { ...t.ident, stat: p.stat, actor, value: root.value, root };
  },
  breakdown: (p, ctx) => {
    const r = M2_FULL_HANDLERS.breakdown_tree(p, ctx);
    if (r.error) return r;
    const { children: _c, node_id: _n, label: _l, ...flat } = r.root;
    return { ...flat, build_id: r.build_id, snapshot_id: r.snapshot_id, ...(r.session ? { session: r.session, revision: r.revision } : {}), stat: r.stat, actor: r.actor };
  },
  export: (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    const format = p.format ?? 'xml';
    if (format !== 'xml' && format !== 'code') return { error: { code: 'bad_args', message: `unknown export format ${format}` } };
    const xml = `<PathOfBuilding2>\n<Build className="Witch" ascendClassName="Lich" level="97" mainSocketGroup="${t.doc.main}"/>\n` +
      `<Tree activeSpec="1"><Spec treeVersion="0_5" nodes="${allocatedIds(t.doc).join(',')}"/></Tree>\n` +
      `<Skills fullDPS="${[...t.doc.fulldps].sort((a, b) => a - b).join(',')}"/>\n</PathOfBuilding2>\n`;
    return { ...t.ident, format, ...(format === 'xml' ? { xml } : { code: Buffer.from(xml, 'utf8').toString('base64url') }) };
  },
  session_open: (p, ctx) => withBuild(p, ctx, (b) => {
    if (!ctx.state.sessions) { ctx.state.sessions = new Map(); ctx.state.nextSession = 1; }
    const id = `x${ctx.state.nextSession++}`;
    const s = { id, build: b.id, ptr: 0, last: 0, revs: [{ revision: 0, snapshot_id: b.snapshot_id, doc: buildDoc(b), edits: [] }] };
    ctx.state.sessions.set(id, s);
    return { build_id: b.id, session: id, revision: 0, snapshot_id: b.snapshot_id };
  }),
  session_apply: (p, ctx) => withSession(p, ctx, (s) => {
    if (p.base_revision !== s.ptr) {
      return { error: { code: 'conflict', message: `base_revision ${p.base_revision} is not the current revision ${s.ptr}`, data: { session: s.id, base_revision: p.base_revision, current_revision: s.ptr } } };
    }
    if (!Array.isArray(p.edits) || !p.edits.length) return { error: { code: 'bad_args', message: 'session_apply needs edits' } };
    const at = s.revs.findIndex((r) => r.revision === s.ptr);
    const cur = s.revs[at];
    const doc = cloneDoc(cur.doc);
    const bad = applyEdits(doc, p.edits);
    if (bad) return bad;
    s.revs.splice(at + 1); // applying after an undo discards the redo tail
    const revision = ++s.last;
    const r = { revision, snapshot_id: `${s.id}r${revision}`, doc, edits: structuredClone(p.edits) };
    s.revs.push(r);
    s.ptr = revision;
    const b = ctx.state.builds.get(s.build);
    const delta = m2Delta(m2FullSummary({ b, doc: cur.doc, ident: {} }), m2FullSummary({ b, doc, ident: {} }));
    return { build_id: b.id, session: s.id, revision, snapshot_id: r.snapshot_id, summary_delta: delta, diagnostics: [] };
  }),
  session_undo: (p, ctx) => withSession(p, ctx, (s) => m2Move(s, ctx, -1)),
  session_redo: (p, ctx) => withSession(p, ctx, (s) => m2Move(s, ctx, 1)),
  session_diff: (p, ctx) => withSession(p, ctx, (s) => {
    const i = s.revs.findIndex((r) => r.revision === p.from);
    const j = s.revs.findIndex((r) => r.revision === p.to);
    if (i < 0 || j < 0) return { error: { code: 'not_found', message: `no revision ${i < 0 ? p.from : p.to} in session ${s.id}` } };
    const span = i <= j ? s.revs.slice(i + 1, j + 1) : s.revs.slice(j + 1, i + 1).reverse();
    const edits = span.flatMap((r) => r.edits);
    const b = ctx.state.builds.get(s.build);
    const before = m2FullSummary({ b, doc: s.revs[i].doc, ident: {} });
    const after = m2FullSummary({ b, doc: s.revs[j].doc, ident: {} });
    const d = m2Delta(before, after);
    const output_deltas = Object.fromEntries(M2_FULL_DELTA_STATS.map((k) => [k, { from: before.player[k], to: after.player[k], delta: d.delta[k], pct: d.pct[k] }]));
    return { session: s.id, from: p.from, to: p.to, edits, build_diff: [...new Set(edits.map(editPaths))].sort(), output_deltas };
  }),
  session_commit: (p, ctx) => withSession(p, ctx, (s) => {
    const b = ctx.state.builds.get(s.build);
    const r = s.revs.find((x) => x.revision === s.ptr);
    b.alloc = [...r.doc.alloc]; b.fulldps = [...r.doc.fulldps]; b.main = r.doc.main; b.ext = structuredClone(r.doc.ext);
    b.snapshot_id = `s${ctx.state.nextSnap++}`;
    publish(ctx, { build_id: b.id, snapshot_id: b.snapshot_id, cause: 'session_commit' });
    return { build_id: b.id, snapshot_id: b.snapshot_id, session: s.id, revision: s.ptr };
  }),
};

// @spec CAP-11#5.3, CAP-11#9
function withSession(p, ctx, fn) {
  const s = ctx.state.sessions?.get(p.session);
  return s ? fn(s) : { error: { code: 'not_found', message: `no session ${p.session}` } };
}

/** Undo (-1) / redo (+1): pointer move only (CAP-11 §5.3). */
// @spec CAP-11#5.3, CAP-11#9
function m2Move(s, ctx, step) {
  const at = s.revs.findIndex((r) => r.revision === s.ptr);
  const to = s.revs[at + step];
  if (!to) return { error: { code: 'conflict', message: step < 0 ? 'nothing to undo' : 'nothing to redo', data: { session: s.id, revision: s.ptr } } };
  s.ptr = to.revision;
  return { build_id: s.build, session: s.id, revision: to.revision, snapshot_id: to.snapshot_id };
}

// @spec CAP-11#7.2, CAP-11#9
function m2Alloc(p, ctx, on) {
  return withBuild(p, ctx, (b) => {
    const ids = Array.isArray(p.ids) ? p.ids : [];
    if (!ids.length) return { error: { code: 'bad_args', message: 'ids required' } };
    const doc = buildDoc(b);
    const bad = applyEdits(doc, [{ kind: on ? 'add_nodes' : 'remove_nodes', ids }]);
    if (bad) return bad;
    b.alloc = [...doc.alloc];
    b.snapshot_id = `s${ctx.state.nextSnap++}`;
    return { ...buildInfo(b), allocatedNodes: 128 + allocatedIds(doc).length - BASE_ALLOCATED.size };
  });
}

// ---- CAP-13 M3 fixtures (opt in with startMockServer({ m3: true }); implies m2full) -----------------
// Live what-if (whatif / hover_delta with the 5-Dimension Scorecard and Red Flags), Node Power (nodepower /
// heatmap with streamed `progress`), upgrade ranking, search and subscribe. The mock plays the engine: every
// number below is fixture arithmetic so SDK and UI tests can check that values travel verbatim.

/** Methods an M3 server adds (CAP-11 §5.3, §7.2); `cancel` is already a Phase 0 method. */
export const M3_METHODS = ['whatif', 'hover_delta', 'nodepower', 'heatmap', 'upgrade', 'search', 'subscribe'];
/** Features an M3 server advertises (CAP-11 §5.2). */
export const M3_FEATURES = [...M2_FULL_FEATURES, 'hover_delta', 'heatmap', 'nodepower', 'upgrade', 'subscribe'];
/** Default `stats` of a DeltaResult in the mock. */
export const M3_DELTA_STATS = ['CombinedDPS', 'FullDPS', 'TotalEHP', 'Life', 'EnergyShield'];
/** Stat selectors the mock sweeps accept (`sweep.unknown_stat` otherwise). */
export const M3_SWEEP_STATS = ['AllDPS', 'IL', 'FullDPS', 'CombinedDPS', 'TotalEHP', 'Life', 'EnergyShield', 'offence/defence', 'Minion.CombinedDPS'];
/** Edit kinds an M3 doc accepts on top of the M2 ones (CAP-09 §4 `Edit`). */
const M3_EDIT_KINDS = ['replace_item', 'replace_rune', 'grant_passive', 'add_support', 'set_config'];

/** Per-node fixture gains (player stat, `Minion.X` or `IL`) applied while a node's allocation differs from the base build. */
export const M3_NODE_GAINS = {
  10: { Int: 10, Mana: 20 },
  11: { CombinedDPS: 88.125, FullDPS: 88.125 },
  12: { CombinedDPS: 210.5, FullDPS: 315.75, Int: 10 },
  13: { EnergyShield: 42, TotalEHP: 310.25, NetManaRegen: 4.5 },
  14: { CombinedDPS: 120.5, FullDPS: 240.75, TotalEHP: -950.5 },
  16: { 'Minion.Life': 150 },
  17: { 'Minion.CombinedDPS': 250.5, IL: 95.25 },
  18: { CombinedDPS: 60.25, FullDPS: 60.25, Speed: 0.0625 },
  19: { CombinedDPS: 15.25, FullDPS: 30.5, Speed: 0.03125 },
  24: { Life: 20, TotalEHP: 150 },
};

/** Equipped item text per slot the swap tester replaces (fixture; parsed by {@link parseItemGains}). */
export const M3_EQUIPPED = {
  Helmet: 'Rare Helmet\nDoom Crown\nHubris Circlet\n+120 to maximum Energy Shield\n+80 to maximum Life',
  Gloves: 'Rare Gloves\nGrip\nGauze Wraps\n+25 to Evasion Rating',
  Boots: 'Rare Boots\nPace\nWrapped Sandals\n+20% to Lightning Resistance',
};
/** Rune gains; Helmet socket 1 (0-based array index 0) holds a Greater Iron Rune (its +15% Fire Resistance keeps Fire capped). */
export const M3_RUNES = {
  'Greater Iron Rune': { FireResist: 15 }, 'Greater Desert Rune': { FireResist: 16 }, 'Greater Storm Rune': { LightningResist: 15 },
  'Greater Glacial Rune': { ColdResist: 15 }, 'Soul Core of Tacati': { ChaosResist: 13 },
};
const M3_RUNE_SOCKETS = { 'Helmet#0': 'Greater Iron Rune' };
/** Server-enumerated anoint candidates (`grant_passive`). */
export const M3_ANOINTS = [
  { notable: 'Mystic Talents', gains: { CombinedDPS: 130.5, FullDPS: 130.5 } },
  { notable: 'Heart of Flame', gains: { FireResist: 10, CombinedDPS: 45 } },
  { notable: 'Sigil of Power', gains: { CombinedDPS: 96.25, FullDPS: 96.25 } },
  { notable: 'Cooked Alive', gains: { IL: 140.5 } },
];
/** Server-enumerated support candidates (`add_support`); `minion` supports are ineligible for a spell group (skipped). */
export const M3_SUPPORTS = [
  { gem: 'Elemental Focus', gains: { CombinedDPS: 380.5, FullDPS: 380.5 } },
  { gem: 'Magnified Effect', gains: { CombinedDPS: 210.25, FullDPS: 210.25 } },
  { gem: 'Grim Feast', gains: { CombinedDPS: 95, FullDPS: 95, SpiritUnreserved: -30 } },
  { gem: 'Meat Shield', minion: true, gains: { 'Minion.Life': 400 } },
];
/** Candidate item texts for tests and the UI demo: a plain upgrade, a unique with a resistance penalty, a Str-heavy rare. */
export const M3_SAMPLE_ITEMS = [
  'Rare Helmet\nGale Crown\nHubris Circlet\n+95 to maximum Life\n+140 to maximum Energy Shield\n20% increased Spell Damage',
  'Unique Helmet\nAsh Crown\nHubris Circlet\n+150 to maximum Energy Shield\n-25% to Fire Resistance\n40% increased Spell Damage',
  'Rare Helmet\nIron Visage\nKnight Armet\nRequires 150 Str\n+110 to maximum Life\n+60 to Strength',
];
/** Attribute requirements of the equipped gear (Red Flag `attribute_unmet` when an attribute drops below). */
const M3_REQUIREMENTS = { Str: 60, Dex: 80, Int: 400 };
/** Fixture player stats the scorecard reads that the M2 summary does not carry. */
const M3_EXTRA_PLAYER = { NetLifeRegen: 45.5, NetManaRegen: 120.25, SpiritUnreserved: 25, Speed: 1.25 };

/** The five scorecard dimensions and the engine stats each one reports (README Phase 6). */
export const M3_SCORECARD = [
  ['damage', 'Damage', ['CombinedDPS', 'FullDPS', 'Minion.CombinedDPS']],
  ['ehp', 'EHP & weakest max hit', ['TotalEHP', 'PhysicalMaximumHitTaken', 'FireMaximumHitTaken', 'ColdMaximumHitTaken', 'LightningMaximumHitTaken', 'ChaosMaximumHitTaken']],
  ['sustain', 'Net Sustain', ['NetLifeRegen', 'NetManaRegen']],
  ['resources', 'Spirit / Mana', ['SpiritUnreserved', 'ManaUnreserved']],
  ['speed', 'Speed / Feel', ['Speed', 'EffectiveMovementSpeedMod']],
];
const MAX_HITS = ['PhysicalMaximumHitTaken', 'FireMaximumHitTaken', 'ColdMaximumHitTaken', 'LightningMaximumHitTaken', 'ChaosMaximumHitTaken'];

// @spec CAP-09#4
function emptyExt() { return { items: {}, runes: {}, anoints: [], supports: [], gems: [], customMods: [], config: {} }; }

/** Fixture item parser: resistances, flat pools, attributes, spell damage and `Requires N Attr`. */
// @spec CAP-09#4, CAP-09#9
export function parseItemGains(text) {
  const g = {}; const req = {};
  const add = (k, v) => { g[k] = (g[k] ?? 0) + v; };
  for (const line of stripClipboardAnnotations(text).split('\n')) {
    let m;
    if ((m = /^([+-]?\d+(?:\.\d+)?)% to (Fire|Cold|Lightning|Chaos) Resistance$/i.exec(line))) add(`${m[2]}Resist`, Number(m[1]));
    else if ((m = /^([+-]?\d+) to maximum (Life|Mana|Energy Shield|Spirit)$/i.exec(line))) add(m[2].replace(/ /g, ''), Number(m[1]));
    else if ((m = /^([+-]?\d+) to (Strength|Dexterity|Intelligence)$/i.exec(line))) add(m[2].slice(0, 3), Number(m[1]));
    else if ((m = /^(\d+)% increased Spell Damage$/i.exec(line))) { add('CombinedDPS', Number(m[1]) * 10); add('FullDPS', Number(m[1]) * 10); }
    else if ((m = /^Requires (\d+) (Str|Dex|Int)$/i.exec(line))) req[m[2]] = Number(m[1]);
  }
  return { gains: g, req };
}

// @spec CAP-09#4
function addGains(acc, gains, k = 1) {
  for (const [s, v] of Object.entries(gains ?? {})) acc[s] = (acc[s] ?? 0) + k * v;
}

/** Apply one M3 edit kind to a doc's ext; returns an error object or null. */
// @spec CAP-09#4, CAP-11#9
function applyM3Edit(doc, e) {
  const bad = (message) => ({ error: { code: 'bad_args', message, data: { diagnostic: 'session.bad_edit' } } });
  if (e.kind === 'replace_item') {
    if (typeof e.slot !== 'string' || typeof e.item !== 'string' || !e.item.trim()) return bad('replace_item needs slot and item text');
    doc.ext.items[e.slot] = e.item;
  } else if (e.kind === 'replace_rune') {
    if (!(e.rune in M3_RUNES)) return bad(`unknown rune ${JSON.stringify(e.rune)}`);
    const idx = e.index ?? 1;
    if (!Number.isInteger(idx) || idx < 1) return bad('replace_rune index is 1-based');
    doc.ext.runes[`${e.slot}#${idx - 1}`] = e.rune;
  } else if (e.kind === 'grant_passive') {
    if (!M3_ANOINTS.some((a) => a.notable === e.notable)) return bad(`unknown anoint ${JSON.stringify(e.notable)}`);
    doc.ext.anoints = [e.notable];
  } else if (e.kind === 'add_support') {
    if (!M3_SUPPORTS.some((x) => x.gem === e.gem)) return bad(`unknown support ${JSON.stringify(e.gem)}`);
    doc.ext.supports.push({ group: Number(e.group), gem: e.gem });
  } else if (e.kind === 'set_config') {
    Object.assign(doc.ext.config, Object.fromEntries(Object.entries(e).filter(([k]) => k !== 'kind')));
  }
  return null;
}

/** Fold node gains and ext (items, runes, anoints, supports) into a summary — the mock's "engine" for M3 docs. */
// @spec CAP-09#4, CAP-11#6.4
function applyM3Gains(s, doc) {
  const acc = {};
  for (const [id, gains] of Object.entries(M3_NODE_GAINS)) {
    const k = (isAlloc(doc, Number(id)) ? 1 : 0) - (BASE_ALLOCATED.has(Number(id)) ? 1 : 0);
    if (k) addGains(acc, gains, k);
  }
  const req = { ...M3_REQUIREMENTS };
  for (const [slot, text] of Object.entries(doc.ext.items)) {
    const now = parseItemGains(text);
    addGains(acc, now.gains);
    addGains(acc, parseItemGains(M3_EQUIPPED[slot]).gains, -1);
    for (const [a, v] of Object.entries(now.req)) if (v > req[a]) req[a] = v;
  }
  for (const [key, rune] of Object.entries(doc.ext.runes)) {
    addGains(acc, M3_RUNES[rune]);
    if (M3_RUNE_SOCKETS[key]) addGains(acc, M3_RUNES[M3_RUNE_SOCKETS[key]], -1);
  }
  for (const n of doc.ext.anoints) addGains(acc, M3_ANOINTS.find((a) => a.notable === n)?.gains);
  for (const x of doc.ext.supports) {
    const sup = M3_SUPPORTS.find((y) => y.gem === x.gem);
    if (sup && !sup.minion) addGains(acc, sup.gains);
  }
  for (const g of doc.ext.gems ?? []) {
    if (g.enabled === false) addGains(acc, { CombinedDPS: -120, FullDPS: -120 });
    else if (typeof g.level === 'number' && g.level > 20) addGains(acc, { CombinedDPS: (g.level - 20) * 35, FullDPS: (g.level - 20) * 35 });
  }
  for (const line of doc.ext.customMods ?? []) addGains(acc, parseItemGains(line).gains);
  const pool = (acc.Life ?? 0) + (acc.EnergyShield ?? 0);
  if (pool) { acc.TotalEHP = (acc.TotalEHP ?? 0) + pool; for (const k of MAX_HITS) acc[k] = (acc[k] ?? 0) + pool; }
  if (acc.Spirit) acc.SpiritUnreserved = (acc.SpiritUnreserved ?? 0) + acc.Spirit;
  s.player = { ...M3_EXTRA_PLAYER, ...s.player };
  if (s.minion) s.minion = { ...s.minion };
  for (const [k, v] of Object.entries(acc)) {
    if (k === 'IL') { if (typeof s.infernalLegionIgniteDPS === 'number') s.infernalLegionIgniteDPS += v; }
    else if (k.startsWith('Minion.')) { if (s.minion) s.minion[k.slice(7)] = (s.minion[k.slice(7)] ?? 0) + v; }
    else s.player[k] = (s.player[k] ?? 0) + v;
  }
  s.requirements = req;
}

/** Value of a CAP-09 stat selector in a mock summary. */
// @spec CAP-09#5
function statOf(s, sel) {
  if (sel === 'IL') return s.infernalLegionIgniteDPS ?? 0;
  if (sel === 'AllDPS') return (s.player.FullDPS ?? 0) + (s.minion?.CombinedDPS ?? 0);
  if (sel.startsWith('Minion.')) return s.minion?.[sel.slice(7)] ?? null;
  const v = s.player[sel];
  return typeof v === 'number' ? v : null;
}

// @spec CAP-09#4
function diffOf(a, z) { return typeof a === 'number' && typeof z === 'number' ? z - a : null; }
// @spec CAP-09#4
function pctOf(a, z) { return typeof a === 'number' && typeof z === 'number' && a !== 0 ? ((z - a) / Math.abs(a)) * 100 : null; }

/** The 5-Dimension Scorecard of before → after (engine verdicts; `weakest` marks the lowest max hit after). */
// @spec CAP-09#5
function m3Scorecard(before, after) {
  return { dimensions: M3_SCORECARD.map(([dimension, label, stats]) => {
    const metrics = stats.map((stat) => {
      const b = statOf(before, stat); const a = statOf(after, stat);
      return { stat, before: b, after: a, delta: diffOf(b, a), pct: pctOf(b, a) };
    });
    if (dimension === 'ehp') {
      const hits = metrics.filter((m) => MAX_HITS.includes(m.stat) && typeof m.after === 'number');
      const low = hits.reduce((x, m) => (x === null || m.after < x.after ? m : x), null);
      if (low) low.weakest = true;
    }
    const ds = metrics.map((m) => m.delta).filter((d) => typeof d === 'number');
    const up = ds.some((d) => d > 0); const down = ds.some((d) => d < 0);
    return { dimension, label, metrics, verdict: up && down ? 'mixed' : up ? 'better' : down ? 'worse' : 'same' };
  }) };
}

/** Red Flags of an evaluated summary: uncapped elemental resistance, unmet attribute requirement, over-reserved Spirit. */
// @spec CAP-09#5
function m3RedFlags(after) {
  const out = [];
  for (const r of ['FireResist', 'ColdResist', 'LightningResist']) {
    const v = after.player[r];
    if (typeof v === 'number' && v < 75) out.push({ code: 'resist_uncapped', severity: 'warning', subject: r, stat: r, value: v, limit: 75, message: `${r} ${v}% is below the 75% cap` });
  }
  for (const [a, need] of Object.entries(after.requirements ?? M3_REQUIREMENTS)) {
    const v = after.player[a];
    if (typeof v === 'number' && v < need) out.push({ code: 'attribute_unmet', severity: 'error', subject: a, stat: a, value: v, limit: need, message: `${a} ${v} is below the ${need} required by equipped gear` });
  }
  const sp = after.player.SpiritUnreserved;
  if (typeof sp === 'number' && sp < 0) out.push({ code: 'spirit_over_reserved', severity: 'error', subject: 'Spirit', stat: 'SpiritUnreserved', value: sp, limit: 0, message: `Spirit over-reserved by ${-sp}` });
  return out;
}

/** CAP-09 DeltaResult (+ scorecard, red flags) of `edits` on target `t`, or `{error}`. */
// @spec CAP-09#4, CAP-09#5
function m3Delta(t, edits, stats) {
  const doc = cloneDoc(t.doc);
  const bad = applyEdits(doc, edits);
  if (bad) return bad;
  const before = m2FullSummary(t);
  const after = m2FullSummary({ b: t.b, doc, ident: {} });
  const list = Array.isArray(stats) && stats.length ? stats : M3_DELTA_STATS;
  const pick = (s) => Object.fromEntries(list.map((k) => [k, statOf(s, k)]));
  const b = pick(before); const a = pick(after);
  return {
    stats: list, before: b, after: a,
    delta: Object.fromEntries(list.map((k) => [k, diffOf(b[k], a[k])])),
    pct: Object.fromEntries(list.map((k) => [k, pctOf(b[k], a[k])])),
    scorecard: m3Scorecard(before, after), red_flags: m3RedFlags(after), edits: structuredClone(edits),
  };
}

/** Configured artificial latency (`opts.delays[method]`: ms or `(params) => ms`). */
// @spec CAP-11#7.2
function delayFor(ctx, method, p) {
  const d = ctx.opts.delays?.[method];
  const ms = typeof d === 'function' ? d(p) : d ?? 0;
  return ms > 0 ? new Promise((r) => setTimeout(r, ms)) : new Promise((r) => setImmediate(r));
}

/** True when this connection sent `cancel {id}` for request `id` (CAP-11 §7.2). */
// @spec CAP-11#7.2, CAP-11#9
function wasCancelled(ctx) {
  return ctx.state.cancelled?.get(ctx.notify)?.has(ctx.id) ?? false;
}

/** `snapshot_changed`: broadcast to every subscribed connection in m3 mode (after the response), else notify the caller. */
// @spec CAP-11#5.3, CAP-13#6.4
function publish(ctx, params) {
  if (!ctx.state.subs) { ctx.notify('snapshot_changed', params); return; }
  setImmediate(() => {
    for (const s of ctx.state.subs) {
      if (s.build && s.build !== params.build_id) continue;
      s.notify('snapshot_changed', params);
    }
  });
}

/** `hover_delta` target: the path to an unallocated node, or the node and its orphans for an allocated one. */
// @spec CAP-11#5.3, CAP-09#5
function hoverTarget(t, id, mode) {
  const d = m1NodeDetail(id, mode);
  if (!d) return { error: { code: 'not_found', message: `no node ${id}`, data: { diagnostic: 'tree.unknown_node' } } };
  if (isAlloc(t.doc, id)) {
    const st = m1TreeNodes(mode).find((n) => n.id === id);
    if (!t.doc.alloc.has(id) && st?.source && st.source !== 'allocated') {
      return { error: { code: 'bad_args', message: `node ${id} is ${st.source}, not user-allocated`, data: { diagnostic: 'tree.not_removable' } } };
    }
    const extra = id === 13 && isAlloc(t.doc, 14) ? [14] : [];
    const orphans = [...d.orphans_if_removed, ...extra].filter((x) => isAlloc(t.doc, x));
    return { action: 'remove', path: [], path_cost: 0, orphans, edits: [{ kind: 'remove_nodes', ids: [id, ...orphans] }] };
  }
  let path = d.path.filter((x) => !isAlloc(t.doc, x));
  if (!path.length && t.doc.alloc.get(id) === false) path = [id];
  if (!path.length) return { error: { code: 'bad_args', message: `node ${id} is unreachable`, data: { diagnostic: 'tree.unreachable', node: id } } };
  return { action: 'add', path, path_cost: path.length, orphans: [], edits: [{ kind: 'add_nodes', ids: path, mode }] };
}

/** Node Power candidates: reachable unallocated nodes (their path) and, with `allocated`, user-allocated ones (removal). */
// @spec CAP-09#5, CAP-09#7.1
function m3PowerCandidates(t, p) {
  const mode = p.filters?.mode ?? 0;
  const out = [];
  for (const n of M1_LAYOUT.nodes) {
    if (Array.isArray(p.ids) && !p.ids.includes(n.id)) continue;
    const alloc = isAlloc(t.doc, n.id);
    if (alloc && !p.allocated) continue;
    const ht = hoverTarget(t, n.id, mode);
    if (ht.error) continue;
    const dist = alloc ? 1 + ht.orphans.length : ht.path.length;
    if (!alloc && p.max_depth !== undefined && dist > p.max_depth) continue;
    if (p.filters?.keyword && !n.name.toLowerCase().includes(String(p.filters.keyword).toLowerCase())) continue;
    out.push({ n, alloc, dist, ht, mode });
  }
  return out;
}

/** One SweepRow for a candidate (value: the node alone; pathValue: its whole path; path_steps cumulative). */
// @spec CAP-09#5
function m3PowerRow(t, c, p) {
  const stat = p.stat ?? 'offence/defence';
  const val = (edits) => {
    const r = m3Delta(t, edits, ['CombinedDPS', 'TotalEHP', ...(stat === 'offence/defence' ? [] : [stat])]);
    const offence = r.pct.CombinedDPS; const defence = r.pct.TotalEHP;
    return { v: stat === 'offence/defence' ? offence : r.delta[stat], offence, defence };
  };
  const row = { id: c.n.id, name: c.n.name, type: c.n.type, alloc: c.alloc, dist: c.dist, asc: c.n.ascendancy ?? null };
  if (c.alloc) {
    const r = val(c.ht.edits);
    Object.assign(row, { value: r.v, perPoint: r.v === null ? null : r.v / c.dist, pathValue: r.v, offence: r.offence, defence: r.defence });
    if (p.path) { row.path = [c.n.id, ...c.ht.orphans]; row.path_steps = row.path.map((id, i) => ({ id, name: M1_LAYOUT.nodes.find((x) => x.id === id)?.name, value: i ? null : r.v, cumulative: r.v, dist: i + 1 })); }
    return row;
  }
  const single = val([{ kind: 'add_nodes', ids: [c.n.id], mode: c.mode }]);
  const whole = val(c.ht.edits);
  Object.assign(row, { value: single.v, perPoint: whole.v === null ? null : whole.v / c.dist, pathValue: whole.v, offence: single.offence, defence: single.defence });
  if (p.path) {
    row.path = [...c.ht.path];
    let prev = 0;
    row.path_steps = c.ht.path.map((id, i) => {
      const cum = val([{ kind: 'add_nodes', ids: c.ht.path.slice(0, i + 1), mode: c.mode }]).v;
      const step = { id, name: M1_LAYOUT.nodes.find((x) => x.id === id)?.name, value: cum === null ? null : cum - prev, cumulative: cum, dist: i + 1 };
      prev = cum ?? prev;
      return step;
    });
  }
  return row;
}

/** Nearest-rank quantile over ascending `xs` (CAP-11 §5.3 heatmap scale rule). */
// @spec CAP-11#5.3
function nearestRank(xs, q) { return xs.length ? xs[Math.max(0, Math.ceil(q * xs.length) - 1)] : null; }

/** Shared nodepower / heatmap sweep: optional streaming `progress {id, done, total, partial_rows}` and `cancel`. */
// @spec CAP-09#5, CAP-11#5.3, CAP-11#7.2
async function m3Sweep(method, p, ctx) {
  const t = target(p, ctx);
  if (t.error) return t;
  const stat = p.stat ?? 'offence/defence';
  if (!M3_SWEEP_STATS.includes(stat)) return { error: { code: 'bad_args', message: `unknown stat ${stat}`, data: { diagnostic: 'sweep.unknown_stat', stats: M3_SWEEP_STATS } } };
  const cands = m3PowerCandidates(t, p);
  const stream = !!p.stream && ctx.transport === 'loopback-ws';
  const rows = [];
  for (const c of cands) {
    await delayFor(ctx, method, p);
    if (wasCancelled(ctx)) return { error: { code: 'cancelled', message: `${method} cancelled`, data: { reason: 'cancelled', partial: rows } } };
    const row = m3PowerRow(t, c, { ...p, stat });
    rows.push(row);
    if (stream) ctx.notify('progress', { id: ctx.id, done: rows.length, total: cands.length, partial_rows: [row] });
  }
  const key = p.per_point ? 'perPoint' : 'value';
  const ranked = [...rows].sort((a, b) => (b[key] ?? -Infinity) - (a[key] ?? -Infinity) || a.id - b.id).map((r, i) => ({ ...r, rank: i + 1 }));
  const out = { ...t.ident, stat, rows: ranked.slice(0, p.limit ?? ranked.length), candidates: cands.length, evals: cands.length, unique_keys: cands.length, ms: 0.5, threads: 1 };
  if (method === 'heatmap') {
    const xs = out.rows.map((r) => r[key]).filter((v) => typeof v === 'number').sort((a, b) => a - b);
    out.scale = { min: xs[0] ?? null, max: xs.at(-1) ?? null, p50: nearestRank(xs, 0.5), p95: nearestRank(xs, 0.95), field: key };
  }
  return out;
}

/** Upgrade candidates → `{label, edits}` overlays (caller-supplied, or server-enumerated anoints / supports). */
// @spec CAP-09#9
function m3UpgradeCandidates(p, t) {
  const kind = p.kind ?? 'item';
  const given = Array.isArray(p.candidates) ? p.candidates : null;
  const fromText = (c, i) => {
    if (typeof c !== 'string') return { id: c.id ?? `c${i + 1}`, label: c.label ?? `candidate ${i + 1}`, edits: c.edits ?? [] };
    if (kind === 'rune') return { id: `c${i + 1}`, label: c, edits: [{ kind: 'replace_rune', slot: p.slot ?? 'Helmet', index: p.index ?? 1, rune: c }] };
    const lines = c.split('\n');
    return { id: `c${i + 1}`, label: lines[1] ?? lines[0], edits: [{ kind: 'replace_item', slot: p.slot ?? 'Helmet', item: c }] };
  };
  if (given) return { list: given.map(fromText), skipped: 0 };
  if (kind === 'anoint') return { list: M3_ANOINTS.map((a, i) => ({ id: `a${i + 1}`, label: a.notable, edits: [{ kind: 'grant_passive', notable: a.notable }] })), skipped: 0 };
  if (kind === 'support') {
    const group = p.group ?? t.doc.main;
    const ok = M3_SUPPORTS.filter((s) => !s.minion);
    return { list: ok.map((s, i) => ({ id: `s${i + 1}`, label: s.gem, edits: [{ kind: 'add_support', group, gem: s.gem }] })), skipped: M3_SUPPORTS.length - ok.length };
  }
  return { error: { code: 'bad_args', message: `upgrade kind ${kind} needs candidates` } };
}

/** M3 method implementations; `startMockServer({ m3: true })` layers them over Phase 0 + M1 + M2 + M2-complete. */
export const M3_HANDLERS = {
  load: (p, ctx) => {
    const r = DEFAULT_HANDLERS.load(p, ctx);
    if (!r.error) ctx.state.builds.get(r.build_id).m3 = true;
    return r;
  },
  whatif: (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    const edits = Array.isArray(p.edits) ? p.edits
      : [...(p.add?.length ? [{ kind: 'add_nodes', ids: p.add, mode: 0 }] : []), ...(p.remove?.length ? [{ kind: 'remove_nodes', ids: p.remove }] : [])];
    if (!edits.length) return { error: { code: 'bad_args', message: 'whatif needs edits (or add / remove)' } };
    const r = m3Delta(t, edits, p.stats);
    return r.error ? r : { ...t.ident, ...r, diagnostics: [] };
  },
  hover_delta: async (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    let ht;
    if (Array.isArray(p.edits)) ht = { action: 'edits', path: [], path_cost: null, orphans: [], edits: p.edits };
    else ht = hoverTarget(t, Number(p.node), p.mode ?? 0);
    if (ht.error) return ht;
    await delayFor(ctx, 'hover_delta', p);
    if (wasCancelled(ctx)) return { error: { code: 'cancelled', message: 'hover_delta superseded', data: { reason: 'coalesced' } } };
    const r = m3Delta(t, ht.edits, p.stats);
    if (r.error) return r;
    return { ...t.ident, ...(p.node !== undefined ? { node: Number(p.node) } : {}), action: ht.action, path: ht.path, path_cost: ht.path_cost, orphans: ht.orphans, ...r, diagnostics: [] };
  },
  nodepower: (p, ctx) => m3Sweep('nodepower', p, ctx),
  heatmap: (p, ctx) => m3Sweep('heatmap', p, ctx),
  upgrade: async (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    const stat = p.stat ?? 'CombinedDPS';
    const c = m3UpgradeCandidates(p, t);
    if (c.error) return c;
    const stream = !!p.stream && ctx.transport === 'loopback-ws';
    const rows = [];
    for (const cand of c.list) {
      await delayFor(ctx, 'upgrade', p);
      if (wasCancelled(ctx)) return { error: { code: 'cancelled', message: 'upgrade cancelled', data: { reason: 'cancelled', partial: rows } } };
      const r = m3Delta(t, cand.edits, [...new Set([stat, ...(p.stats ?? M3_DELTA_STATS)])]);
      if (r.error) return r;
      const row = { id: cand.id, label: cand.label, value: r.delta[stat], ...r };
      const unmet = r.red_flags.filter((f) => f.code === 'attribute_unmet').map((f) => f.subject);
      if (unmet.length) row.requirements_failed = unmet;
      rows.push(row);
      if (stream) ctx.notify('progress', { id: ctx.id, done: rows.length, total: c.list.length, partial_rows: [row] });
    }
    const ranked = [...rows].sort((a, b) => (b.value ?? -Infinity) - (a.value ?? -Infinity)).map((r, i) => ({ ...r, rank: i + 1 }));
    return { ...t.ident, kind: p.kind ?? 'item', stat, rows: ranked.slice(0, p.limit ?? ranked.length), candidates: c.list.length, evals: c.list.length, skipped: c.skipped, diagnostics: [] };
  },
  search: (p, ctx) => {
    const q = String(p.query ?? '').toLowerCase();
    if (!q) return { error: { code: 'bad_args', message: 'search needs query' } };
    const domain = p.in ?? 'nodes';
    const span = (field, s) => { const i = s.toLowerCase().indexOf(q); return i < 0 ? null : { field, start: i, end: i + q.length }; };
    let results = [];
    if (domain === 'nodes') {
      const t = target(p, ctx);
      const doc = t.error ? buildDoc({}) : t.doc;
      for (const n of M1_LAYOUT.nodes) {
        const stats = m1NodeDetail(n.id, 0).stats.map((s) => s.line);
        const spans = [span('name', n.name), ...stats.map((l, i) => span(`stats.${i}`, l))].filter(Boolean);
        if (spans.length) results.push({ id: n.id, name: n.name, type: n.type, alloc: isAlloc(doc, n.id), dist: isAlloc(doc, n.id) ? 0 : null, stats, domain, match_spans: spans });
      }
    } else {
      const names = { gems: [...M2_GEMS.map((g) => g.name), ...M3_SUPPORTS.map((s) => s.gem)], runes: Object.keys(M3_RUNES), uniques: ['Ash Crown'], items: M3_SAMPLE_ITEMS.map((x) => x.split('\n')[1]) }[domain] ?? [];
      results = [...new Set(names)].map((name) => ({ id: name, name, domain, match_spans: [span('name', name)].filter(Boolean) })).filter((r) => r.match_spans.length);
    }
    return { query: p.query, in: domain, results: results.slice(0, p.limit ?? 50) };
  },
  subscribe: (p, ctx) => {
    if (ctx.transport !== 'loopback-ws') return { error: { code: 'unsupported', message: 'subscribe needs a streaming transport (WebSocket)', data: { method: 'subscribe' } } };
    if (p.build && !ctx.state.builds.has(p.build)) return { error: { code: 'not_found', message: `no build ${p.build}` } };
    ctx.state.subs.push({ notify: ctx.notify, build: p.build ?? null, session: p.session ?? null });
    return { subscribed: true, ...(p.build ? { build_id: p.build } : {}), ...(p.session ? { session: p.session } : {}), events: ['snapshot_changed'] };
  },
  cancel: (p, ctx) => {
    if (!ctx.state.cancelled.has(ctx.notify)) ctx.state.cancelled.set(ctx.notify, new Set());
    ctx.state.cancelled.get(ctx.notify).add(p.id);
    ctx.state.cancels.push(p.id);
    return { ok: true };
  },
};

// ---- Phase 7 / CAP-13 M4 fixtures (opt in with startMockServer({ m4: true })) ---------------------

/** Export formats an M4 mock advertises in `capabilities.export_formats` (GGG JSON alongside PoB2 XML and share code). */
export const M4_EXPORT_FORMATS = ['xml', 'code', 'json'];

/** Corpus entries an M4 test serves at /fixtures: the CAP-12 manifest subset the Rust server lists, plus manifest-only fields. */
export const M4_FIXTURES = [
  { id: 'moonlaif', label: 'moonlaif (Witch/Lich 97)', format: 'json', content: '{"character":{"name":"moonlaif"}}' },
  { id: 'phase2_attack', label: 'phase2_attack (Warrior/Titan 90)', format: 'xml', content: '<PathOfBuilding2><Build level="90"/></PathOfBuilding2>' },
  { id: 'phase2_dot', label: 'phase2_dot (Witch/Blood Mage 92)', format: 'xml', content: '<PathOfBuilding2><Build level="92"/></PathOfBuilding2>' },
];

/** A `pob2-corpus/1` manifest for the M4 fixtures (archetype tags, gating phase, expected facts). */
export const M4_MANIFEST = {
  schema: 'pob2-corpus/1',
  fork: { commit: 'forkmock' },
  entries: [
    { id: 'moonlaif', format: 'ggg_json', gating_phase: 0, archetype_tags: ['minion', 'spectre', 'infernal_legion'], expected: { class: 'Witch', ascendancy: 'Lich', level: 97, allocated_nodes: 128, socket_groups: 10 } },
    { id: 'phase2_attack', format: 'pob_xml', gating_phase: 2, archetype_tags: ['attack', 'crit'], expected: { class: 'Warrior', ascendancy: 'Titan', level: 90 } },
    { id: 'phase2_dot', format: 'pob_xml', gating_phase: 2, archetype_tags: ['dot', 'spell'], expected: { class: 'Witch', ascendancy: 'Blood Mage', level: 92 } },
  ],
};

/** A pob2-parity/1 report over the M4 corpus: moonlaif green, phase2_dot with one failing metric. */
export const M4_REPORT = {
  header: { schema: 'pob2-parity/1', pack_hash: 'packmock0001', phase: 6, mode: 'snapshot' },
  verdict: 'red',
  entries: [
    { input: { corpus_id: 'moonlaif', variant: 'saved' }, metrics: [{ path: 'player.Life', class: 'exact', rust: 1503, oracle: 1503, verdict: 'pass' }, { path: 'player.CombinedDPS', class: 'float', rust: 575.6, oracle: 575.6, verdict: 'pass' }] },
    { input: { corpus_id: 'phase2_dot', variant: 'saved' }, metrics: [{ path: 'player.TotalDotDPS', class: 'float', rust: 10, oracle: 11, abs_err: 1, rel_err: 0.09, verdict: 'fail' }, { path: 'player.Life', class: 'exact', rust: 900, oracle: 900, verdict: 'pass' }] },
  ],
};

/** PoE2 in-game Ctrl+C and Ctrl+Alt+C item texts (the advanced copy adds `{ … }` modifier headers and `(implicit)` tags). */
export const M4_CLIPBOARD_ITEMS = [
  'Item Class: Helmets\nRarity: Rare\nGale Crown\nHubris Circlet\n--------\nEnergy Shield: 140\n--------\nRequirements:\nLevel: 65\nInt: 120\n--------\nItem Level: 81\n--------\n+95 to maximum Life\n+140 to maximum Energy Shield\n20% increased Spell Damage',
  'Item Class: Rings\nRarity: Rare\nDoom Loop\nGold Ring\n--------\nItem Level: 79\n--------\n{ Implicit Modifier }\n+12% to Fire Resistance (implicit)\n--------\n{ Prefix Modifier "Virile" (Tier: 3) — Life }\n+60 to maximum Life\n{ Suffix Modifier "of the Kiln" (Tier: 2) — Elemental, Fire, Resistance }\n+38% to Fire Resistance',
];

/** Strip in-game annotations (`{ … }` header lines, trailing `(implicit)` / `(rune)` / `(crafted)` tags) before the mock parses gains. */
// @spec CAP-02#7, CAP-09#4
export function stripClipboardAnnotations(text) {
  return String(text ?? '').replace(/\r\n?/g, '\n').split('\n').filter((l) => !/^\s*\{.*\}\s*$/.test(l))
    .map((l) => l.replace(/\s+\((implicit|rune|crafted|enchant|desecrated|fractured)\)\s*$/i, '')).join('\n');
}

/** M4 overrides: `export` adds GGG JSON and records a round-trippable doc per exported text; `load` restores it. */
export const M4_HANDLERS = {
  export: (p, ctx) => {
    const t = target(p, ctx);
    if (t.error) return t;
    const format = p.format ?? 'xml';
    if (!M4_EXPORT_FORMATS.includes(format)) return { error: { code: 'bad_args', message: `unknown export format ${format}` } };
    const base = M2_FULL_HANDLERS.export({ ...p, format: format === 'json' ? 'xml' : format }, ctx);
    if (base.error) return base;
    if (!ctx.state.exports) ctx.state.exports = new Map();
    const tag = `rt${ctx.state.exports.size + 1}`;
    let out;
    if (format === 'json') {
      const json = JSON.stringify({ character: { class: 'Witch', ascendancy: 'Lich', level: 97, passives: { hashes: allocatedIds(t.doc) }, mock: tag } });
      out = { ...t.ident, format, json };
    } else if (format === 'xml') out = { ...base, xml: base.xml.replace('<PathOfBuilding2>', `<PathOfBuilding2 mock="${tag}">`) };
    else out = { ...base, code: `${base.code}.${tag}` };
    const text = out[format];
    ctx.state.exports.set(text, { doc: cloneDoc(t.doc), format });
    return out;
  },
  load: (p, ctx) => {
    const r = M3_HANDLERS.load(p, ctx);
    if (r.error) return r;
    const text = ['xml', 'code', 'json', 'build'].map((k) => p[k]).find((v) => typeof v === 'string');
    const hit = ctx.state.exports?.get(text);
    if (hit) {
      const b = ctx.state.builds.get(r.build_id);
      const doc = cloneDoc(hit.doc);
      if ((ctx.opts.lossy ?? []).includes(hit.format)) doc.ext.items = {};
      b.alloc = [...doc.alloc]; b.fulldps = [...doc.fulldps]; b.main = doc.main; b.ext = doc.ext; b.m3 = true; b.p10 = !!doc.p10;
      return { ...buildInfo(b), diagnostics: [] };
    }
    return r;
  },
};

// ---- Phase 10 fixtures (opt in with startMockServer({ phase10: true }); implies m4) ----------------

/** Methods a Phase 10 server adds (realism, encyclopedia, combo, optimize). */
export const PHASE10_METHODS = ['realism', 'encyclopedia', 'combo', 'optimize'];
/** Features a Phase 10 server adds (matching pob2-sdk PHASE10_FEATURES). */
export const PHASE10_FEATURES = [...M3_FEATURES, 'combo', 'optimize'];
/** Export formats advertised by a Phase 10 server (adds `.build` alongside xml/code/json). */
export const PHASE10_EXPORT_FORMATS = ['xml', 'code', 'json', 'build'];
/** Authoring edit kinds accepted in Phase 10 sessions on top of M3. */
const PHASE10_EDIT_KINDS = ['set_gem', 'add_custom_mod'];

/** Apply one Phase 10 authoring edit (`set_gem` or `add_custom_mod`); returns an error object or null. */
// @spec CAP-09#4, CAP-11#9
function applyPhase10Edit(doc, e) {
  const bad = (message) => ({ error: { code: 'bad_args', message, data: { diagnostic: 'session.bad_edit' } } });
  if (e.kind === 'set_gem') {
    if (!Number.isInteger(Number(e.group)) || Number(e.group) < 1) return bad('set_gem needs a 1-based group index');
    doc.ext.gems.push({ group: Number(e.group), index: e.index ?? 1, gem: e.gem ?? '', level: e.level !== undefined ? Number(e.level) : undefined, quality: e.quality !== undefined ? Number(e.quality) : undefined, enabled: e.enabled });
  } else if (e.kind === 'add_custom_mod') {
    if (typeof e.text !== 'string' || !e.text.trim()) return bad('add_custom_mod needs non-empty mod text');
    doc.ext.customMods.push(e.text.trim());
  }
  return null;
}

/** Phase 10 mock PoE2 0.5.5 Encyclopedia entries (pack-free mechanics reference + PoE1 trap checks). */
export const PHASE10_ENCYCLOPEDIA = [
  {
    id: 'runic_ward',
    title: 'Runic Ward (Kalguuran Remnants)',
    category: 'defences',
    status: 'Live',
    patch: '0.5.5',
    summary: 'Runic Ward absorbs incoming hit damage before Energy Shield and Life; unlike ES Recharge, Kalguuran Ward Remnants recover Ward directly during pack swarms without interruption.',
    poe2_formula: 'WardAbsorb = min(HitDamage, CurrentWard); WardRemnantRecovery = GlobesPerSec * WardPerGlobe * Potency',
    poe1_difference: 'PoE1 Ward breaks completely on a single hit and waits on a fixed 2s restoration cooldown; PoE2 0.5.5 Runic Ward integrates with Remnant globe recovery.',
    engine_stats: ['Ward', 'WardRecoveryPerSec', 'WardOverflowCap'],
    aliases: ['ward', 'kalguur', 'ward remnants'],
    sources: ['PoE2 0.5.5 Patch Notes — Defences & Remnants'],
    traps: [],
  },
  {
    id: 'poison_es_bypass',
    title: 'Poison & Chaos Damage vs Energy Shield',
    category: 'ailments',
    status: 'Live',
    patch: '0.5.5',
    summary: 'In PoE2, Poison bypasses Energy Shield 100% directly to Life, whereas non-poison Chaos hits and Chaos DoTs deal 2x damage to Energy Shield before reaching Life.',
    poe2_formula: 'PoisonESBypass = 1.0; NonPoisonChaosESMult = 2.0',
    poe1_difference: 'In PoE1 ALL Chaos damage bypasses Energy Shield; in PoE2 only Poison and Bleed bypass ES (non-poison Chaos hits ES at 2x).',
    engine_stats: ['ChaosResist', 'EnergyShield', 'Life'],
    aliases: ['chaos damage', 'chaos es', 'poison bypass'],
    sources: ['PoE2 0.5.5 Core Mechanics — Energy Shield & Chaos'],
    traps: [{
      claim: 'All chaos damage bypasses Energy Shield',
      match_all: ['chaos', 'bypass', 'energy shield'],
      unless: ['poison', '2x'],
      correction: 'In PoE2 0.5.5, non-poison Chaos damage does NOT bypass Energy Shield — it deals 2x damage to Energy Shield. Only Poison bypasses ES directly to Life.',
    }],
  },
  {
    id: 'flammability',
    title: 'Flammability & Rolling Ignite Window',
    category: 'ailments',
    status: 'Redesigned',
    patch: '0.5.5',
    summary: 'Fire hits accumulate Flammability stacks over a 4-second rolling window; Ignite chance scales with accumulated Flammability rather than an isolated per-hit roll.',
    poe2_formula: 'SteadyFlammability = min(100, PerHitFlammability * HitsIn4sWindow)',
    poe1_difference: 'PoE1 rolled independent Chance to Ignite per hit; PoE2 0.5.5 uses a 4s rolling Flammability window.',
    engine_stats: ['IgniteDPS', 'FlammabilityPct'],
    aliases: ['ignite', 'burn', 'rolling window'],
    sources: ['PoE2 0.5.5 Ailments Rework — Flammability'],
    traps: [],
  },
  {
    id: 'mana_remnants',
    title: 'Mana & Life Remnants (Overflow Caps)',
    category: 'resources',
    status: 'Redesigned',
    patch: '0.5.5',
    summary: 'Remnant globes restore Mana, Life, or Runic Ward on pickup and can overflow resource pools up to their configured overflow cap, scaled by pickup efficiency and remnant potency.',
    poe2_formula: 'RemnantRecovery = GlobesPerSec * BaseRestore * Potency * PickupEfficiency',
    poe1_difference: 'Remnants and overflow caps are PoE2-native mechanics with no PoE1 equivalent.',
    engine_stats: ['ManaRegenRecovery', 'LifeRegenRecovery', 'SustainableDPS'],
    aliases: ['remnants', 'globes', 'meditate', 'overflow'],
    sources: ['PoE2 0.5.5 Patch Notes — Remnant Skills'],
    traps: [],
  },
  {
    id: 'spell_suppression',
    title: 'Spell Suppression',
    category: 'defences',
    status: 'PoE1Only',
    patch: '0.5.5',
    summary: 'Spell Suppression does not exist in Path of Exile 2. PoE2 Evasion applies to both attacks and spells (except red-flash slams), paired with Deflection for partial hit mitigation.',
    poe2_formula: null,
    poe1_difference: 'PoE1 capped 100% Spell Suppression halved all spell damage; PoE2 removed Spell Suppression in favour of universal Evasion + Deflection.',
    engine_stats: ['Evasion', 'DeflectionChance'],
    aliases: ['suppression', 'suppress'],
    sources: ['PoE2 0.5.5 Mechanics FAQ — Removed PoE1 Defences'],
    traps: [{
      claim: 'Cap 100% Spell Suppression for bossing',
      match_all: ['spell suppression'],
      correction: 'Spell Suppression does NOT exist in PoE2 0.5.5. Use Evasion, Deflection, Block, and Guaranteed Max Hit planning instead.',
    }],
  },
  {
    id: 'swords_daggers',
    title: 'Swords, Daggers & Traps',
    category: 'items',
    status: 'Coming1_0',
    patch: '0.5.5',
    summary: 'Swords, Daggers, and Traps are scheduled for a future milestone leading into PoE2 1.0 and are not yet live in patch 0.5.5.',
    poe2_formula: null,
    poe1_difference: 'Core weapon classes in PoE1; deferred to pre-1.0 / 1.0 in PoE2.',
    engine_stats: [],
    aliases: ['sword', 'dagger', 'traps'],
    sources: ['PoE2 0.5.5 Roadmap — Weapon & Class Schedule'],
    traps: [],
  },
];

/** Build a deterministic CAP-08 §6.11 RealismResult from a target summary and params (fixture math only). */
// @spec CAP-08#6.11, CAP-11#7.2
function phase10Realism(t, p) {
  const s = m2FullSummary(t);
  const scenario = p.scenario ?? 'single-boss';
  if (!['single-boss', 'boss-adds', 'pack-clear'].includes(scenario)) {
    return { error: { code: 'bad_args', message: `unknown realism scenario ${scenario}` } };
  }
  const slamInterval = typeof p.slam_interval === 'number' && p.slam_interval > 0 ? p.slam_interval : 4;
  const life = s.player.Life ?? 1503;
  const es = s.player.EnergyShield ?? 451;
  const dps = s.player.CombinedDPS ?? 575.6;
  const isPack = scenario === 'pack-clear';
  const isAdds = scenario === 'boss-adds';
  const benchSlam = p.slam_raw ?? (slamInterval === 6 ? 18500 : 14000);
  const physHit = s.player.PhysicalMaximumHitTaken ?? 3420;
  const chaosHit = s.player.ChaosMaximumHitTaken ?? 1503;
  const esInterrupted = isPack || isAdds;
  const wardRec = isPack ? 145 : isAdds ? 90 : 40;
  const oomNoFlask = isPack ? null : 11.4;
  const oomBossFlask = isPack ? null : 28.6;
  const sustainableDps = isPack ? dps : Number((dps * 0.84).toFixed(2));
  const redFlags = [];
  if (chaosHit < benchSlam) {
    redFlags.push({ code: 'oneshot_vulnerable', severity: 'error', subject: 'RedFlashSlam', stat: 'ChaosMaximumHitTaken', value: chaosHit, limit: benchSlam, message: `Weakest guaranteed max hit (${chaosHit}) is below ${benchSlam} red-flash slam benchmark` });
  }
  if (esInterrupted) {
    redFlags.push({ code: 'es_recharge_interrupted', severity: 'warning', subject: 'PackSwarm', stat: 'ESRecharge', value: 0, limit: 1, message: 'ES Recharge is interrupted under continuous pack hits; rely on Runic Ward or active recovery' });
  }
  if (oomNoFlask !== null) {
    redFlags.push({ code: 'resource_deficit', severity: 'warning', subject: 'Mana', stat: 'TimeToOOM', value: oomNoFlask, limit: 30, message: `Mana runs dry in ${oomNoFlask}s without flasks (${oomBossFlask}s with boss flask reserve)` });
  }
  if (life < 1600) {
    redFlags.push({ code: 'dot_collapse', severity: 'warning', subject: 'Poison', stat: 'PoisonTimeToDie', value: 2.35, limit: 4, message: 'Poison (100% ES bypass) depletes Life pool in 2.35s under benchmark DoT' });
  }
  return {
    ...t.ident,
    scenario,
    slam_interval_s: slamInterval,
    survival: {
      red_flash_slam: {
        guaranteed_max_hit: { physical: physHit, fire: s.player.FireMaximumHitTaken ?? 7810, cold: s.player.ColdMaximumHitTaken ?? 7810, lightning: s.player.LightningMaximumHitTaken ?? 7810, chaos: chaosHit },
        deflected_max_hit: { physical: Math.round(physHit * 1.4), fire: Math.round((s.player.FireMaximumHitTaken ?? 7810) * 1.4), cold: Math.round((s.player.ColdMaximumHitTaken ?? 7810) * 1.4), lightning: Math.round((s.player.LightningMaximumHitTaken ?? 7810) * 1.4), chaos: Math.round(chaosHit * 1.4) },
        weakest_type: 'chaos',
        weakest_guaranteed_max_hit: chaosHit,
        benchmark_slam_raw: benchSlam,
        red_flash_margin: Number((chaosHit / benchSlam).toFixed(4)),
        one_shot_risk: chaosHit < benchSlam,
      },
      pack_swarm: {
        landed_hits_per_sec: isPack ? 4.2 : isAdds ? 1.8 : 0.4,
        dt_damaging_hit_s: isPack ? 0.24 : isAdds ? 0.56 : 2.5,
        es_recharge_active_in_swarm: !esInterrupted,
        es_recharge_effective_per_sec: esInterrupted ? 0 : 182.5,
        ward_recovery_per_sec: wardRec,
        swarm_incoming_dps: isPack ? 1420 : isAdds ? 680 : 190,
        swarm_active_recovery: isPack ? 520 : isAdds ? 410 : 360,
        swarm_net_sustain: isPack ? -900 : isAdds ? -270 : 170,
        swarm_time_to_die_s: isPack ? 2.17 : isAdds ? 7.23 : null,
        spike_1s_damage: isPack ? 2640 : isAdds ? 1290 : 480,
        swarm_roller_coaster_risk: isPack,
      },
      sustained_dot: {
        ele_ground: { effective_pool: life + es, active_recovery_per_sec: 215, taken_multiplier: 1, max_survivable_raw_dps: 860, benchmark_raw_dps: 1200, benchmark_taken_dps: 300, time_to_die_s: 22.9 },
        non_poison_chaos: { effective_pool: life + Math.round(es / 2), active_recovery_per_sec: 165, taken_multiplier: 2, max_survivable_raw_dps: 420, benchmark_raw_dps: 750, benchmark_taken_dps: 600, time_to_die_s: 3.97 },
        poison: { effective_pool: life, active_recovery_per_sec: 95, taken_multiplier: 1, max_survivable_raw_dps: 190, benchmark_raw_dps: 735, benchmark_taken_dps: 735, time_to_die_s: 2.35 },
        bleed_standard: { effective_pool: life, active_recovery_per_sec: 95, taken_multiplier: 1, max_survivable_raw_dps: 240, benchmark_raw_dps: 450, benchmark_taken_dps: 450, time_to_die_s: 4.23 },
        bleed_aggravated: { effective_pool: life, active_recovery_per_sec: 95, taken_multiplier: 2, max_survivable_raw_dps: 120, benchmark_raw_dps: 450, benchmark_taken_dps: 900, time_to_die_s: 1.87 },
        weakest_channel: 'bleed_aggravated',
        weakest_time_to_die_s: 1.87,
      },
      pinnacle_boss_cycle: {
        slam_interval_s: slamInterval,
        slam_raw_damage: benchSlam,
        boss_cycle_stable: slamInterval >= 6 && life >= 1500,
        slam_recovery_time_s: slamInterval >= 6 ? 4.8 : 5.4,
        survivable_slams_in_row: slamInterval >= 6 ? 4 : 1,
        life_before_slam2_pct: slamInterval >= 6 ? 96.5 : 74.2,
        es_before_slam2_pct: slamInterval >= 6 ? 88 : 42.5,
        ward_before_slam2_pct: 100,
        es_recharge_interrupted_by_boss: slamInterval <= 4,
      },
    },
    resources: {
      mana_cost_per_sec: 184.5,
      mana_recovery_per_sec: isPack ? 210.25 : 138.25,
      net_mana_rate: isPack ? 25.75 : -46.25,
      life_cost_per_sec: 0,
      life_recovery_per_sec: 112.5,
      net_life_rate: 112.5,
      mana_flask_sustained_per_sec: 64,
      life_flask_sustained_per_sec: 140,
      boss_mana_flask_reserve: 800,
      boss_life_flask_reserve: 1200,
      time_to_oom_no_flask_s: oomNoFlask,
      time_to_oom_with_boss_flasks_s: oomBossFlask,
      mana_duty_cycle: isPack ? 1 : 0.84,
      life_duty_cycle: 1,
      peak_dps: dps,
      sustainable_dps: sustainableDps,
      unusable_skill: false,
      remnants: {
        pickup_efficiency: isPack ? 0.85 : 0.6,
        potency_multiplier: 1.25,
        mana_remnants_active: true,
        mana_remnants_globes_per_sec: isPack ? 1.8 : 0.5,
        mana_remnants_recovery_per_sec: isPack ? 72 : 20,
        life_remnants_active: false,
        life_remnants_globes_per_sec: 0,
        life_remnants_recovery_per_sec: 0,
        kalguur_ward_remnants_active: true,
        kalguur_globes_per_sec: isPack ? 1.4 : 0.4,
        kalguur_ward_recovery_per_sec: wardRec,
        meditate_es_overflow_active: true,
        mana_overflow_cap: 1580,
        life_overflow_cap: life,
        ward_overflow_cap: 650,
        es_overflow_cap: Math.round(es * 2),
      },
    },
    geometry: {
      scenario,
      geometry: { shotgun_mode: 'overlap', proj_count: 5, split_count: 0, fork_count: 1, fork_dmg_mult: 1, chain_count: 2, terrain_ricochet_chance: 0.25, payload_double_chance: 0, aoe_radius_m: 2.8, cascade_count: 0, bell_echo_active: false, flame_wall_pass_through: true },
      hits_per_use_single_boss: 1.75,
      hits_per_use_pack_clear: 3.4,
      hits_per_use_scenario: isPack ? 3.4 : isAdds ? 2.3 : 1.75,
      base_combined_dps: dps,
      single_boss_dps: Number((dps * 1.75).toFixed(2)),
      pack_clear_dps: Number((dps * 3.4).toFixed(2)),
      scenario_dps: Number((dps * (isPack ? 3.4 : isAdds ? 2.3 : 1.75)).toFixed(2)),
      flammability: {
        per_hit_flammability_pct: 22.5,
        rolling_window_s: 4,
        hits_in_window: isPack ? 8 : 5,
        steady_state_flammability_pct: 100,
        expected_hits_to_ignite: 4.44,
        time_to_ignite_s: 1.92,
        fight_window_ignite_uptime: 0.91,
        nonhit_ignite_time_s: null,
      },
      light_stun: {
        raw_chance_pct: 18.5,
        effective_chance_pct: 18.5,
        melee_bonus_applied: false,
        physical_bonus_applied: false,
        duration_ms: 350,
      },
      poise_escalation_stacks: isPack ? 3 : 1,
      applied_chill_slow_pct: 18,
      shock_magnitude_pct: 20,
      shock_steady_uptime: 0.86,
      poison_time_to_max_stacks_s: 2.1,
      bleed_time_to_strip_es_s: null,
    },
    red_flags: redFlags,
    diagnostics: [],
  };
}

/** Phase 10 encyclopedia handler (search / topic / check_trap). */
// @spec CAP-11#7.2
function phase10Encyclopedia(p) {
  const norm = (x) => String(x ?? '').toLowerCase().replace(/[^a-z0-9]/g, '');
  if (p.topic) {
    const want = norm(p.topic);
    const entry = PHASE10_ENCYCLOPEDIA.find((e) => norm(e.id) === want || norm(e.title) === want);
    if (!entry) {
      return { error: { code: 'not_found', message: `unknown topic ${p.topic}`, data: { suggestions: PHASE10_ENCYCLOPEDIA.map((e) => e.id) } } };
    }
    return { mode: 'topic', patch: '0.5.5', verified: '2026-11-29', query: p.topic, entry };
  }
  if (p.check_trap) {
    const text = String(p.check_trap).toLowerCase();
    const traps = [];
    for (const e of PHASE10_ENCYCLOPEDIA) {
      for (const tr of e.traps ?? []) {
        const hit = tr.match_all.every((w) => text.includes(w.toLowerCase()));
        const exempt = (tr.unless ?? []).some((w) => text.includes(w.toLowerCase()));
        if (hit && !exempt) {
          traps.push({
            term: tr.match_all.join(' '), id: e.id, title: e.title, status: e.status, patch: e.patch,
            matched: 'claim', claim: tr.claim, correction: tr.correction, message: `${e.title}: ${tr.correction}`,
            engine_stats: e.engine_stats, citations: e.sources.map((src) => `[PoE2 ${e.patch}] ${src}`),
          });
        }
      }
      if (e.status === 'PoE1Only' && !traps.some((x) => x.id === e.id)) {
        const hitAlias = [e.title, ...e.aliases].some((a) => text.includes(a.toLowerCase()));
        if (hitAlias) {
          traps.push({
            term: e.title, id: e.id, title: e.title, status: e.status, patch: e.patch,
            matched: 'poe1_term', claim: null, correction: e.summary, message: `${e.title} is PoE1-only. ${e.summary}`,
            engine_stats: e.engine_stats, citations: e.sources.map((src) => `[PoE2 ${e.patch}] ${src}`),
          });
        }
      }
    }
    return { mode: 'check_trap', patch: '0.5.5', verified: '2026-11-29', query: p.check_trap, traps, ok: traps.length === 0 };
  }
  const statusMap = { live: 'Live', redesigned: 'Redesigned', redesign: 'Redesigned', '10': 'Coming1_0', coming: 'Coming1_0', coming10: 'Coming1_0', poe1only: 'PoE1Only', poe1: 'PoE1Only', unconfirmed: 'Unconfirmed' };
  const wantStatus = p.status ? statusMap[norm(p.status)] ?? p.status : null;
  const wantCat = p.category ? p.category.toLowerCase() : null;
  const q = String(p.query ?? '').trim().toLowerCase();
  const hits = [];
  for (const e of PHASE10_ENCYCLOPEDIA) {
    if (wantStatus && e.status !== wantStatus) continue;
    if (wantCat && e.category.toLowerCase() !== wantCat) continue;
    let match_kind = 'Text';
    if (q) {
      const titleL = e.title.toLowerCase();
      const idL = e.id.toLowerCase();
      const hay = `${e.id} ${e.title} ${e.category} ${e.summary} ${e.aliases.join(' ')} ${e.engine_stats.join(' ')}`.toLowerCase();
      if (!hay.includes(q)) continue;
      if (idL === q || titleL === q) match_kind = 'Exact';
      else if (titleL.startsWith(q) || idL.startsWith(q)) match_kind = 'Prefix';
      else if (e.aliases.some((a) => a.toLowerCase().includes(q))) match_kind = 'Keyword';
    }
    hits.push({
      id: e.id, title: e.title, category: e.category, status: e.status, patch: e.patch,
      match_kind, summary: e.summary, engine_stats: e.engine_stats,
      citations: e.sources.map((src) => `[PoE2 ${e.patch}] ${src}`),
    });
  }
  const limit = p.limit === 0 ? hits.length : (p.limit ?? 20);
  return { mode: 'search', patch: '0.5.5', verified: '2026-11-29', query: p.query ?? '', results: hits.slice(0, limit), total: hits.length };
}

/** Phase 10 Combo / APL mock handler. */
// @spec CAP-11#7.2
function phase10Combo(t, p) {
  const s = m2FullSummary(t);
  const base = s.player.CombinedDPS ?? 575.6;
  const customApl = typeof p.apl === 'string' && p.apl.trim() ? p.apl.trim() : null;
  const aplLines = customApl ? customApl.split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.startsWith('#')) : [];
  const mult = customApl ? 1.18 : 1.0;
  const sustained = Number((base * 2.15 * mult).toFixed(2));
  const burst = Number((sustained * 1.42).toFixed(2));
  return {
    ...t.ident,
    mode: customApl ? 'apl' : 'auto',
    apl: customApl ?? 'cast Flame Wall if !buff.flame_wall\ncast Frost Bomb if cooldown.ready\ncast Spark',
    apl_steps: aplLines.length || 3,
    sustained_dps: sustained,
    burst_dps: burst,
    duration_s: p.duration_s ?? 12,
    edges: [
      { producer: 'Flame Wall', consumer: 'Spark', resource: 'Fire Projectile Infusion', effect: '+34% Added Fire Damage', uptime_pct: 92.5 },
      { producer: 'Frost Bomb', consumer: 'Spark', resource: 'Cold Exposure', effect: '-20% Enemy Elemental Resistance', uptime_pct: 84 },
      { producer: 'Orb of Storms', consumer: 'Lightning Conduit', resource: 'Shock', effect: 'Consumes Shock for 100% More Hit Damage', uptime_pct: 78.5 },
    ],
    attribution: [
      { skill: 'Spark', role: 'consumer', direct_dps: Number((sustained * 0.62).toFixed(2)), enabled_dps: Number((sustained * 0.04).toFixed(2)), total_contribution_dps: Number((sustained * 0.66).toFixed(2)), action_share_pct: 68.5, casts_per_sec: 2.85 },
      { skill: 'Flame Wall', role: 'producer', direct_dps: Number((sustained * 0.08).toFixed(2)), enabled_dps: Number((sustained * 0.21).toFixed(2)), total_contribution_dps: Number((sustained * 0.29).toFixed(2)), action_share_pct: 16.5, casts_per_sec: 0.42 },
      { skill: 'Frost Bomb', role: 'producer', direct_dps: Number((sustained * 0.06).toFixed(2)), enabled_dps: Number((sustained * 0.14).toFixed(2)), total_contribution_dps: Number((sustained * 0.20).toFixed(2)), action_share_pct: 15, casts_per_sec: 0.35 },
    ],
    diagnostics: [],
  };
}

/** Phase 10 Optimizer mock handler (`five_link` support optimizer & `respec` K-point passive respec). */
// @spec CAP-11#7.2
function phase10Optimize(t, p) {
  const kind = p.kind ?? 'links';
  const stat = p.stat ?? 'CombinedDPS';
  const group = p.group ?? t.doc.main;
  if (kind === 'links' || kind === 'five_link') {
    const rows = [
      {
        rank: 1, id: '5l-1', label: 'Elemental Focus + Magnified Effect', summary: 'Optimal 5-link spell DPS pair (+590.75 DPS)',
        value: 590.75, pct: 102.63, points_changed: 0,
        edits: [{ kind: 'add_support', group, gem: 'Elemental Focus' }, { kind: 'add_support', group, gem: 'Magnified Effect' }],
        red_flags: [],
      },
      {
        rank: 2, id: '5l-2', label: 'Elemental Focus + Grim Feast', summary: 'High DPS + Spirit reservation cost (-30 Spirit)',
        value: 475.5, pct: 82.61, points_changed: 0,
        edits: [{ kind: 'add_support', group, gem: 'Elemental Focus' }, { kind: 'add_support', group, gem: 'Grim Feast' }],
        red_flags: [{ code: 'spirit_over_reserved', severity: 'error', subject: 'Spirit', stat: 'SpiritUnreserved', value: -5, limit: 0, message: 'Spirit over-reserved by 5' }],
      },
    ];
    return { ...t.ident, kind, stat, budget: null, candidates: 6, evals: 6, rows: rows.slice(0, p.limit ?? rows.length), diagnostics: [] };
  }
  if (kind === 'respec') {
    const rawPts = p.points ?? p.budget;
    const budget = Number.isInteger(rawPts) && rawPts >= 1 ? rawPts : 3;
    const rows = [
      {
        rank: 1, id: 'respec-1', label: `Swap node 11 → node 13 (+14) [${budget}pt budget]`, summary: 'Reallocate 1 weak travel node into Energy Shield + Arcane cluster',
        value: 310.25, pct: 8.42, points_changed: Math.min(budget, 2),
        edits: [{ kind: 'add_nodes', ids: [13], mode: 0 }],
        red_flags: [],
      },
      {
        rank: 2, id: 'respec-2', label: `Add node 18 [${budget}pt budget]`, summary: 'Cast speed & spell damage branch',
        value: 60.25, pct: 10.47, points_changed: 1,
        edits: [{ kind: 'add_nodes', ids: [18], mode: 0 }],
        red_flags: [],
      },
    ];
    return { ...t.ident, kind, stat, budget, candidates: 12, evals: 12, rows: rows.slice(0, p.limit ?? rows.length), diagnostics: [] };
  }
  return { error: { code: 'bad_args', message: `unknown optimize kind ${kind}` } };
}

/** Phase 10 method overrides (`realism`, `encyclopedia`, `combo`, `optimize`, `.build` export, authoring edits). */
export const PHASE10_HANDLERS = {
  load: (p, ctx) => {
    const r = M4_HANDLERS.load(p, ctx);
    if (!r.error) ctx.state.builds.get(r.build_id).p10 = true;
    return r;
  },
  export: (p, ctx) => {
    if (p.format === 'build') {
      const t = target(p, ctx);
      if (t.error) return t;
      if (!ctx.state.exports) ctx.state.exports = new Map();
      const tag = `p10b${ctx.state.exports.size + 1}`;
      const build = JSON.stringify({
        schema: 'pob2-build/1',
        character: { class: 'Witch', ascendancy: 'Lich', level: 97 },
        passives: { hashes: allocatedIds(t.doc) },
        skills: { mainSocketGroup: t.doc.main, fullDPS: [...t.doc.fulldps].sort((a, b) => a - b) },
        customMods: t.doc.ext.customMods ?? [],
        mock: tag,
      }, null, 2);
      ctx.state.exports.set(build, { doc: cloneDoc(t.doc), format: 'build' });
      return { ...t.ident, format: 'build', build };
    }
    return M4_HANDLERS.export(p, ctx);
  },
  realism: (p, ctx) => {
    const t = target(p, ctx);
    return t.error ? t : phase10Realism(t, p);
  },
  encyclopedia: (p) => phase10Encyclopedia(p),
  combo: (p, ctx) => {
    const t = target(p, ctx);
    return t.error ? t : phase10Combo(t, p);
  },
  optimize: (p, ctx) => {
    const t = target(p, ctx);
    return t.error ? t : phase10Optimize(t, p);
  },
};

const MIME = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.css': 'text/css; charset=utf-8', '.json': 'application/json' };

/**
 * Start the mock. Options: token, features[], capabilities{} (patched into the capabilities result),
 * m1 (add the Phase 1 tree/summary methods, `tree_layout` feature and richer inspect), m2 (m1 plus
 * `set_main` / `evaluate` / `config_schema` / `config_get`, offence fields, presets and gem details), m2full (m2 plus
 * Full DPS, allocate, breakdown_tree, export and edit sessions with the `breakdown` / `edit_session` / `export` features),
 * m3 (m2full plus whatif / hover_delta / nodepower / heatmap / upgrade / search / subscribe with the M3 features, streamed
 * `progress`, `cancel` and `snapshot_changed` broadcast to subscribers; `delays: {method: ms | (params) => ms}` slows handlers),
 * m4 (m3 plus `capabilities.export_formats` = xml / code / json and round-trippable `export` → `load`; `lossy: [format]`
 * drops the swapped items when that format is re-imported),
 * handlers{method: (params, ctx) => result | {error} | Promise}, staticDir, report (object served at
 * /report.json), fixtures ([{id, label, format, content}] served at /fixtures and /fixtures/<id>), port.
 */
// @spec CAP-11#7.1, CAP-11#7.2
export async function startMockServer(opts = {}) {
  const token = opts.token ?? crypto.randomBytes(16).toString('hex');
  const state = defaultState();
  if (opts.phase10) {
    opts = {
      ...opts, m4: true,
      capabilities: { export_formats: PHASE10_EXPORT_FORMATS, load_formats: PHASE10_EXPORT_FORMATS, ...(opts.capabilities ?? {}) },
    };
  }
  if (opts.m4) opts = { ...opts, m3: true, capabilities: { export_formats: M4_EXPORT_FORMATS, ...(opts.capabilities ?? {}) } };
  if (opts.m3) { opts = { ...opts, m2full: true }; state.subs = []; state.cancelled = new Map(); state.cancels = []; }
  if (opts.m2full) opts = { ...opts, m2: true };
  if (opts.m1 || opts.m2) {
    const extra = [...M1_METHODS, ...(opts.m2 ? M2_METHODS : []), ...(opts.m2full ? M2_FULL_METHODS : []), ...(opts.m3 ? M3_METHODS : []), ...(opts.phase10 ? PHASE10_METHODS : []), ...(opts.extraMethods ?? [])];
    opts = { ...opts, extraMethods: extra, features: opts.features ?? (opts.phase10 ? PHASE10_FEATURES : opts.m3 ? M3_FEATURES : opts.m2full ? M2_FULL_FEATURES : M1_FEATURES) };
  }
  const handlers = { ...DEFAULT_HANDLERS, ...(opts.m1 || opts.m2 ? M1_HANDLERS : {}), ...(opts.m2 ? M2_HANDLERS : {}),
    ...(opts.m2full ? M2_FULL_HANDLERS : {}), ...(opts.m3 ? M3_HANDLERS : {}), ...(opts.m4 ? M4_HANDLERS : {}), ...(opts.phase10 ? PHASE10_HANDLERS : {}), ...(opts.handlers ?? {}) };
  const sockets = new Set();

  // @spec CAP-11#5.2, CAP-11#9
  async function dispatch(msg, transport, notify) {
    state.calls.push({ transport, method: msg?.method, params: msg?.params });
    if (!msg || typeof msg !== 'object' || typeof msg.method !== 'string') {
      return { id: msg?.id ?? null, error: { code: 'parse', message: 'bad request' } };
    }
    const h = handlers[msg.method];
    const base = { id: msg.id };
    if (msg.jsonrpc === '2.0') base.jsonrpc = '2.0';
    if (!h) return { ...base, error: { code: 'no_method', message: `unknown method ${msg.method}` } };
    try {
      const out = await h(msg.params ?? {}, { state, transport, notify, opts, id: msg.id });
      if (out && out.error) return { ...base, error: out.error };
      const result = out && typeof out === 'object' && !Array.isArray(out) && !('schema' in out) ? { schema: 'pob2/1', ...out } : out;
      return { ...base, result, ms: 0.1 };
    } catch (e) {
      return { ...base, error: { code: 'engine', message: String(e?.message ?? e) } };
    }
  }

  const authed = (req) => req.headers.authorization === `Bearer ${token}`;
  const loopbackHost = (req) => /^(127\.0\.0\.1|localhost|\[::1\])(:\d+)?$/.test(req.headers.host ?? '');

  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const send = (status, body, type = 'application/json') => {
      res.writeHead(status, { 'Content-Type': type, 'Cache-Control': 'no-store' });
      res.end(typeof body === 'string' || Buffer.isBuffer(body) ? body : JSON.stringify(body));
    };
    if (!loopbackHost(req)) return send(403, { error: { code: 'unauthorized', message: 'host rejected' } });
    if (url.pathname === '/rpc' && req.method === 'POST') {
      if (!authed(req)) return send(401, { error: { code: 'unauthorized', message: 'missing or wrong token' } });
      const chunks = [];
      for await (const c of req) chunks.push(c);
      let body;
      try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch {
        return send(200, { id: null, error: { code: 'parse', message: 'invalid JSON' } });
      }
      const noop = () => {};
      const out = Array.isArray(body) ? await Promise.all(body.map((m) => dispatch(m, 'loopback-http', noop))) : await dispatch(body, 'loopback-http', noop);
      return send(200, out);
    }
    if (url.pathname === '/report.json' || url.pathname === '/fixtures' || url.pathname.startsWith('/fixtures/')) {
      if (!authed(req)) return send(401, { error: { code: 'unauthorized', message: 'missing or wrong token' } });
      if (url.pathname === '/report.json') return opts.report ? send(200, opts.report) : send(404, { error: 'no report' });
      if (!opts.fixtures) return send(404, { error: 'no corpus' });
      if (url.pathname === '/fixtures') return send(200, { entries: opts.fixtures.map(({ content, ...e }) => e) });
      const id = decodeURIComponent(url.pathname.slice('/fixtures/'.length));
      const f = opts.fixtures.find((x) => x.id === id);
      return f ? send(200, f.content, 'text/plain; charset=utf-8') : send(404, { error: 'no fixture' });
    }
    if (opts.staticDir && req.method === 'GET') {
      const rel = url.pathname === '/' ? 'index.html' : url.pathname.slice(1);
      const file = path.resolve(opts.staticDir, rel);
      if (file.startsWith(path.resolve(opts.staticDir)) && fs.existsSync(file) && fs.statSync(file).isFile()) {
        return send(200, fs.readFileSync(file), MIME[path.extname(file)] ?? 'application/octet-stream');
      }
    }
    return send(404, { error: 'not found' });
  });

  server.on('upgrade', (req, socket) => {
    const url = new URL(req.url, 'http://127.0.0.1');
    const reject = (status, text) => { socket.end(`HTTP/1.1 ${status} ${text}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`); };
    if (url.pathname !== '/ws') return reject(404, 'Not Found');
    if (!loopbackHost(req)) return reject(403, 'Forbidden');
    if (url.searchParams.get('token') !== token) return reject(401, 'Unauthorized');
    const key = req.headers['sec-websocket-key'];
    const accept = crypto.createHash('sha1').update(key + WS_GUID).digest('base64');
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
    sockets.add(socket);
    let buf = Buffer.alloc(0);
    let partial = [];
    const write = (obj) => { if (!socket.destroyed) socket.write(frame(JSON.stringify(obj))); };
    const notify = (method, params) => write({ method, params });
    const conn = { notify, write, socket };
    opts.onConnection?.(conn);
    socket.on('data', async (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      const { frames, rest } = parseFrames(buf);
      buf = rest;
      for (const f of frames) {
        if (f.op === 0x8) { try { socket.end(Buffer.from([0x88, 0])); } catch { /* closed */ } return; }
        if (f.op === 0x9) { socket.write(Buffer.concat([Buffer.from([0x8a, f.data.length]), f.data])); continue; }
        if (f.op === 0x1 || f.op === 0x0) {
          partial.push(f.data);
          if (!f.fin) continue;
          const text = Buffer.concat(partial).toString('utf8');
          partial = [];
          let msg;
          try { msg = JSON.parse(text); } catch { write({ id: null, error: { code: 'parse', message: 'invalid JSON' } }); continue; }
          if (Array.isArray(msg)) Promise.all(msg.map((m) => dispatch(m, 'loopback-ws', notify))).then(write);
          else dispatch(msg, 'loopback-ws', notify).then(write);
        }
      }
    });
    socket.on('close', () => sockets.delete(socket));
    socket.on('error', () => sockets.delete(socket));
  });

  await new Promise((resolve) => server.listen(opts.port ?? 0, '127.0.0.1', resolve));
  const { port } = server.address();
  const url = `http://127.0.0.1:${port}`;
  return {
    url, token, port, state,
    /** Abruptly drop every WebSocket (simulates the server exiting). */
    killSockets() { for (const s of sockets) s.destroy(); sockets.clear(); },
    close() {
      for (const s of sockets) s.destroy();
      return new Promise((resolve) => server.close(() => resolve()));
    },
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const arg = (name) => { const i = process.argv.indexOf(name); return i > 0 ? process.argv[i + 1] : undefined; };
  const reportPath = arg('--report');
  const fixtureDir = arg('--corpus');
  const fixtures = fixtureDir ? fs.readdirSync(fixtureDir).filter((f) => /\.(json|xml|txt)$/.test(f)).map((f) => ({
    id: f, label: f, format: f.endsWith('.xml') ? 'xml' : f.endsWith('.json') ? 'json' : 'code',
    content: fs.readFileSync(path.join(fixtureDir, f), 'utf8'),
  })) : undefined;
  const srv = await startMockServer({
    staticDir: arg('--static'), port: Number(arg('--port') ?? 0), token: arg('--token'),
    features: arg('--features') ? arg('--features').split(',').filter(Boolean) : undefined,
    m1: process.argv.includes('--m1'),
    m2: process.argv.includes('--m2'),
    m2full: process.argv.includes('--m2full'),
    m3: process.argv.includes('--m3'),
    m4: process.argv.includes('--m4'),
    phase10: process.argv.includes('--phase10'),
    report: reportPath ? JSON.parse(fs.readFileSync(reportPath, 'utf8')) : (process.argv.includes('--m4') || process.argv.includes('--phase10')) ? M4_REPORT : undefined,
    fixtures: fixtures ?? ((process.argv.includes('--m4') || process.argv.includes('--phase10')) ? M4_FIXTURES : undefined),
  });
  process.stderr.write(JSON.stringify({ ready: true, transport: 'loopback-http', token: srv.token, url: `${srv.url}/#token=${srv.token}` }) + '\n');
}
