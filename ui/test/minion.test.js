// node --test: Phase 4 Minion / Spectre / Infernal Legion summary bindings (CAP-13 §5, §6.2, §6.7 M2) on the built bundle.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as app from '../dist/app.js';
import { Pob2Client } from '../dist/sdk.js';
import { startMockServer } from '../../sdk/ts/test/mock-server.js';

const dist = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'dist');

// Minion outputs as captured for moonlaif (fixtures/snapshots/moonlaif.phase4.oracle.json, saved variant, groups 4 and 8).
const PLAGUE_BRINGER = {
  MinionType: 'Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer', MinionName: 'Plague Bringer', MinionLevel: 76,
  Life: 81173, EnergyShield: 0, Armour: 3829, Evasion: 1045, FireResist: 86, ColdResist: 86, LightningResist: 86, ChaosResist: 27,
  PhysicalResist: 0, LifeRegenRecovery: 4091.1, CombinedDPS: 58965.52393253295, TotalDPS: 58965.52393253295, TotalDotDPS: 0,
  AverageHit: null, Speed: 0.9572649572649572, CritChance: 5.6, CritMultiplier: 2.17, HitChance: 100,
};
const BOG_CORPSE = {
  MinionType: 'Metadata/Monsters/BogBodies/BogCorpseOneHandAxe', MinionName: 'Bog Corpse', MinionLevel: 74,
  Life: 38144, EnergyShield: 0, Armour: 3416, Evasion: 1004, FireResist: 86, ColdResist: 86, LightningResist: 86, ChaosResist: 27,
  LifeRegenRecovery: 1922.5, CombinedDPS: 22826.430764461387, TotalDPS: 22658.52425121861, TotalDotDPS: 0,
  Speed: 0.7466666666666666, CritChance: 5.6, CritMultiplier: 2.17, HitChance: 100, IgniteDPS: 167.9065132427797,
};
const PLAYER = {
  Life: 1503, LifeUnreserved: 1203, Mana: 640, ManaUnreserved: 312.5, Spirit: 100, SpiritReserved: 60, SpiritUnreserved: 40,
  LifeRegenRecovery: 75.15, ManaRegenRecovery: 18.4, EnergyShieldRegenRecovery: 0, CombinedDPS: 575.6,
};
const MINION_POOL_KEYS = ['Life', 'EnergyShield', 'Armour', 'Evasion', 'LifeRegenRecovery', 'FireResist', 'ColdResist', 'LightningResist', 'ChaosResist'];
const MINION_OFFENCE_KEYS = ['CombinedDPS', 'TotalDPS', 'TotalDotDPS', 'AverageHit', 'Speed', 'CritChance', 'CritMultiplier', 'HitChance', 'IgniteDPS', 'BleedDPS', 'PoisonDPS'];

// @spec CAP-13#6.2, CAP-13#10.2
function assertVerbatim(summary, binds) {
  for (const b of binds) {
    assert.ok(Object.is(app.getPath(summary, b.field), b.raw), `${b.field} bound verbatim`);
    assert.equal(b.text, app.fmtNum(b.raw, b.prec), `${b.field} formatted by fmtNum only`);
    assert.equal(b.title, typeof b.raw === 'number' ? app.fullNum(b.raw) : '');
  }
}

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-13#10
test('minion & spectre summary: moonlaif PlagueBringer and BogCorpse values shown as fmtNum(field) verbatim', () => {
  for (const minion of [PLAGUE_BRINGER, BOG_CORPSE]) {
    const summary = { player: PLAYER, minion, infernalLegionIgniteDPS: 812.05 };
    const binds = app.summaryBindings(summary);
    assertVerbatim(summary, binds);
    const mb = binds.filter((b) => b.field.startsWith('minion.'));
    const pools = mb.filter((b) => b.card === 'Minion pools & defences').map((b) => b.field.slice(7));
    const offence = mb.filter((b) => b.card === 'Minion offence').map((b) => b.field.slice(7));
    assert.deepEqual(pools, MINION_POOL_KEYS.filter((k) => k in minion), 'pools & defences in fixed order, present keys only');
    assert.deepEqual(offence, MINION_OFFENCE_KEYS.filter((k) => k in minion), 'offence in fixed order, present keys only');
    assert.equal(mb.length, pools.length + offence.length, 'every minion binding belongs to one of the two minion cards');
    assert.ok(!binds.some((b) => b.field === 'infernalLegionIgniteDPS'), 'Infernal Legion is never a minion card row');
  }
  const pb = Object.fromEntries(app.summaryBindings({ minion: PLAGUE_BRINGER }).map((b) => [b.field, b]));
  assert.equal(pb['minion.Life'].text, '81173', 'integers as given');
  assert.equal(pb['minion.CombinedDPS'].text, '58965.5', 'DPS: 1 decimal half-even');
  assert.equal(pb['minion.CombinedDPS'].title, (58965.52393253295).toPrecision(17));
  assert.equal(pb['minion.Speed'].text, '0.96');
  assert.equal(pb['minion.LifeRegenRecovery'].text, '4091.1');
  assert.equal(pb['minion.AverageHit'].text, '—', 'null stays a dash, never 0');
  const bog = Object.fromEntries(app.summaryBindings({ minion: BOG_CORPSE }).map((b) => [b.field, b]));
  assert.equal(bog['minion.TotalDPS'].text, '22658.5');
  assert.equal(bog['minion.CombinedDPS'].text, '22826.4', 'CombinedDPS is the engine field, not TotalDPS + IgniteDPS computed here');
  assert.equal(bog['minion.IgniteDPS'].text, '167.9');
  assert.equal(bog['minion.MinionLevel'], undefined, 'level is a header value, not a stat row');

  const hp = app.minionHeader({ minion: PLAGUE_BRINGER });
  assert.deepEqual(hp, { name: 'Plague Bringer', type: PLAGUE_BRINGER.MinionType, typeField: 'minion.MinionType',
    level: { field: 'minion.MinionLevel', raw: 76, text: '76', title: '76' } });
  assert.equal(app.minionTitle(hp), `Plague Bringer (${PLAGUE_BRINGER.MinionType}) · level 76`);
  const hb = app.minionHeader({ minion: BOG_CORPSE });
  assert.equal(hb.level.text, app.fmtNum(BOG_CORPSE.MinionLevel));
  assert.equal(app.minionTitle(hb), `Bog Corpse (${BOG_CORPSE.MinionType}) · level 74`);
  const legacy = app.minionHeader({ minion: { type: 'RaisedSkeletonWarriors', Life: 1 } });
  assert.deepEqual(legacy, { name: null, type: 'RaisedSkeletonWarriors', typeField: 'minion.type', level: null });
  assert.equal(app.minionTitle(legacy), 'RaisedSkeletonWarriors');
  assert.equal(app.minionHeader({ minion: { MinionLevel: null } }).level.text, '—');
});

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7
test('player pools card shows Phase 3 reservation and regen recovery fields verbatim', () => {
  const summary = { player: PLAYER };
  const binds = app.summaryBindings(summary);
  assertVerbatim(summary, binds);
  const pools = binds.filter((b) => b.card === 'Pools').map((b) => b.field);
  for (const k of ['SpiritReserved', 'SpiritUnreserved', 'LifeUnreserved', 'ManaUnreserved', 'LifeRegenRecovery', 'ManaRegenRecovery', 'EnergyShieldRegenRecovery']) {
    assert.ok(pools.includes(`player.${k}`), k);
  }
  const by = Object.fromEntries(binds.map((b) => [b.field, b]));
  assert.equal(by['player.ManaUnreserved'].text, '312.50');
  assert.equal(by['player.LifeRegenRecovery'].text, '75.2', 'half-even at 1 decimal (75.15 → 75.2)');
  assert.equal(by['player.EnergyShieldRegenRecovery'].text, '0');
});

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-13#10
test('Infernal Legion Ignite DPS is its own binding, distinct from minion.CombinedDPS', () => {
  const summary = { player: PLAYER, minion: BOG_CORPSE, infernalLegionIgniteDPS: 812.05 };
  const il = app.infernalLegionBinding(summary);
  assert.deepEqual(il, { field: 'infernalLegionIgniteDPS', label: 'Infernal Legion Ignite DPS', raw: 812.05, text: app.fmtNum(812.05, 1), title: app.fullNum(812.05) });
  assert.equal(il.text, '812.0', 'half-even: 812.05 → 812.0');
  const combined = app.summaryBindings(summary).find((b) => b.field === 'minion.CombinedDPS');
  assert.equal(combined.raw, BOG_CORPSE.CombinedDPS, 'minion Combined DPS unchanged by the Infernal Legion value');
  assert.notEqual(il.raw, combined.raw);
  assert.equal(app.infernalLegionBinding({ player: PLAYER, infernalLegionIgniteDPS: 0 }).text, '0', 'zero is shown');
  assert.equal(app.infernalLegionBinding({ player: PLAYER }), null, 'absent → no row');
  assert.equal(app.infernalLegionBinding({ player: PLAYER, infernalLegionIgniteDPS: null }), null, 'null → no row');
  assert.equal(app.infernalLegionBinding(undefined), null);
});

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-13#10
test('preset comparison shows minion.CombinedDPS and infernalLegionIgniteDPS verbatim per preset', () => {
  const at = (cd, il) => ({ player: { ...PLAYER }, minion: { ...BOG_CORPSE, CombinedDPS: cd }, infernalLegionIgniteDPS: il });
  const results = { saved: at(22826.430764461387, 812.05), boss: at(19403.25, 700.125), uber: at(15012.75, null) };
  const cmp = app.presetCompare(results);
  assert.deepEqual(cmp.presets, ['saved', 'boss', 'uber']);
  const row = (f) => cmp.rows.find((r) => r.field === f);
  const mrow = row('minion.CombinedDPS');
  const irow = row('infernalLegionIgniteDPS');
  assert.equal(mrow.label, 'Minion Combined DPS');
  assert.equal(irow.label, 'Infernal Legion Ignite DPS');
  for (const r of [mrow, irow]) {
    for (const c of r.cells) {
      const raw = app.getPath(results[c.preset], r.field);
      assert.ok(Object.is(c.raw, raw), `${c.preset} ${r.field} verbatim`);
      assert.equal(c.text, app.fmtNum(raw, r.prec));
    }
  }
  assert.deepEqual(mrow.cells.map((c) => c.text), ['22826.4', '19403.2', '15012.8']);
  assert.deepEqual(irow.cells.map((c) => c.text), ['812.0', '700.1', '—']);
  const noMinion = app.presetCompare({ saved: { player: PLAYER }, mapping: { player: PLAYER } });
  assert.ok(!noMinion.rows.some((r) => r.field === 'minion.CombinedDPS' || r.field === 'infernalLegionIgniteDPS'), 'rows omitted when absent everywhere');
});

// @spec CAP-13#5, CAP-13#6.7
test('no summary.minion: minion section omitted cleanly, no errors', () => {
  for (const s of [{ player: PLAYER }, { player: PLAYER, minion: null }, { player: PLAYER, minion: [] }, {}, null, undefined]) {
    assert.equal(app.hasMinion(s), false);
    assert.equal(app.minionHeader(s), null);
    assert.equal(app.minionTitle(app.minionHeader(s)), '');
    assert.ok(!app.summaryBindings(s).some((b) => b.field.startsWith('minion.')));
  }
  assert.equal(app.hasMinion({ minion: {} }), true);
  assert.deepEqual(app.summaryBindings({ minion: {} }), [], 'an empty minion object yields no rows');
});

// @spec CAP-13#5, CAP-13#6.2, CAP-13#6.7, CAP-13#10
test('mock server summary: minion bindings and Infernal Legion binding come straight from the SDK response', async () => {
  const srv = await startMockServer({ m1: true });
  try {
    const client = new Pob2Client({ url: srv.url, token: srv.token });
    await client.load({ xml: '<PathOfBuilding2/>' });
    const summary = await client.summary();
    assert.equal(app.hasMinion(summary), true);
    const mb = app.summaryBindings(summary).filter((b) => b.field.startsWith('minion.'));
    assert.ok(mb.length > 0);
    assertVerbatim(summary, mb);
    assert.equal(app.minionHeader(summary).type, summary.minion.MinionType ?? summary.minion.type);
    const il = app.infernalLegionBinding(summary);
    assert.ok(Object.is(il.raw, summary.infernalLegionIgniteDPS));
    assert.equal(il.text, app.fmtNum(summary.infernalLegionIgniteDPS, 1));
  } finally { await srv.close(); }
});

// @spec CAP-13#6.2, CAP-13#6.7, CAP-13#10
test('dist app.js renders the minion section and Infernal Legion row only through the binding helpers', () => {
  const src = fs.readFileSync(path.join(dist, 'app.js'), 'utf8');
  assert.match(src, /function minionSection\(/);
  assert.match(src, /Minion \/ Spectre — \$\{minionTitle\(hd\)\}/);
  assert.match(src, /const il = infernalLegionBinding\(s\)/);
  assert.doesNotMatch(src, /\.CombinedDPS\s*\+|\+\s*[\w$.?]*infernalLegionIgniteDPS/, 'Infernal Legion never summed into Combined DPS');
});
