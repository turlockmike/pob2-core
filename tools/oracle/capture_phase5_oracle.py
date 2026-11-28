#!/usr/bin/env python3
"""capture_phase5_oracle.py — capture Phase 5 oracle ground truth (17-digit): Full DPS roll-up, player defence EHP / maximum hit taken and breakdown provenance anchors for moonlaif and the Phase 5 adversarial builds.

USAGE
  tools/oracle/capture_phase5_oracle.py              capture both snapshots (generates missing XML fixtures)
  tools/oracle/capture_phase5_oracle.py --regen      rebuild every Phase 5 XML fixture (p5_01..p5_06) first
  tools/oracle/capture_phase5_oracle.py --only moonlaif|adversarial
  tools/oracle/capture_phase5_oracle.py --check      re-capture live and require the stored snapshots to be reproduced
                                                     byte-for-byte (content minus capture_time/timing/diagnostics); adversarial
                                                     EHP floats under .evaluation.defence. may differ by rel_err <= 1e-12
                                                     (upstream CalcDefence pairs() order), all else bitwise
  tools/oracle/capture_phase5_oracle.py --selftest   offline unit checks of the snapshot helpers (no oracle)

Drives tools/oracle/lua/phase5_server.lua (pob2core.phase5_probe over phase4/phase2/phase1 probes and PoB2 at the
pinned fork commit, 17-digit floats). Every build x variant starts from a fresh `load`; a variant then applies a CAP-10
boss preset, config inputs, custom modifiers and/or a main socket group, and the probe evaluates each listed Full DPS
membership (calcs.calcFullDPS: mainOutput roll-up, direct totals, best-ailment sources, per-member isolated runs), the
player defence estimations (calcs.buildDefenceEstimations) and the breakdown provenance anchors (ModDB:Tabulate).
Outputs:
  fixtures/snapshots/moonlaif.phase5.oracle.json      moonlaif x saved/mapping/pinnacle/uber, Full DPS {4, 8}, all, saved
  fixtures/adversarial/phase5_adversarial.oracle.json the 6 unseen Phase 5 adversarial builds (p5_01..p5_06)
  fixtures/adversarial/<id>.xml / .construct.json     XML built from phase5_adversarial.recipes.json
The Lua oracle process is restarted every RESTART_EVERY units (moonlaif variants / adversarial builds) so upstream
PoB2's per-build Lua memory growth (copyTableSafe) never reaches the earlyoom threshold.
`content_sha256` excludes capture_time/timing. Exit: 0 ok, 1 drift (--check) or validation failure, 2 oracle/setup error.
"""
import argparse
import json
import math
import os
import struct
import sys
import tempfile
import subprocess
import time

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase1_oracle as C1  # noqa: E402
import capture_phase2_oracle as C2  # noqa: E402
import capture_phase4_oracle as C4  # noqa: E402
import pob2core  # noqa: E402
from pob2core import EngineError  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

SCHEMA = "pob2-oracle-phase5/1"
RECIPE_SCHEMA = "pob2-phase5-recipes/1"
PHASE = 5
SERVER = os.path.join(pob2core.LUA_DIR, "phase5_server.lua")
PROBE_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase5_probe.lua")
PROBE4_LUA = C4.PROBE_LUA
PROBE2_LUA = C4.PROBE2_LUA
PROBE1_LUA = C4.PROBE1_LUA
MOON_INPUT = "fixtures/moonlaif.char.json"
MOON_SNAP = "fixtures/snapshots/moonlaif.phase5.oracle.json"
# CAP-08 §7 / §10.4: Full DPS over the two IL spectre groups takes the larger IL ignite, never the sum.
MOON_ANCHOR = {"il_groups": {"4": 207688.32, "8": 152753.664}, "il_best_source": "Spectre: Gargantuan Wasp (Infernal Legion)",
               "frost_bomb_group": 5}
MOON_EVAL = {
    "fulldps": [{"id": "il_4_8", "mode": [4, 8]}, {"id": "all", "mode": "all"}, {"id": "saved", "mode": "saved"}],
    "breakdowns": [{"id": "Life", "kind": "pool", "stat": "Life"}, {"id": "Spirit", "kind": "pool", "stat": "Spirit"},
                   {"id": "EnergyShield", "kind": "energy_shield", "stat": "EnergyShield"},
                   {"id": "TotalDPS_g5", "kind": "hit_dps", "stat": "TotalDPS", "group": 5},
                   {"id": "IgniteDPS_g4_IL", "kind": "il_ignite_dps", "stat": "IgniteDPS", "group": 4}],
}
ADV_DIR = "fixtures/adversarial"
ADV_RECIPES = f"{ADV_DIR}/phase5_adversarial.recipes.json"
ADV_SNAP = f"{ADV_DIR}/phase5_adversarial.oracle.json"
PRESET_VARIANTS = C2.PRESET_VARIANTS
RESTART_EVERY = 2
# Upstream CalcDefence.lua sums damage/pool tables with pairs() (e.g. `for takenType, takenAmt in pairs(takenDamages)`),
# whose order follows LuaJIT's per-process hash seed, so iterative EHP floats may differ by 1 ULP between captures.
# --check tolerates exactly that on the adversarial snapshot's player-defence subtree; everything else stays bitwise.
EHP_REL_TOL = 1e-12
EHP_SCOPE = ".evaluation.defence."
rel = C1.rel
core = C1.core


class Phase5Oracle(C1.Phase1Oracle):
    """One warm phase5_server.lua process (17-digit floats); call/log/close come from the Phase 1 client."""

    # @spec CAP-12#4
    def __init__(self, pob_dir=pob2core.DEFAULT_POB):
        self.log = tempfile.TemporaryFile("w+", encoding="utf-8")
        self._id = 0
        t0 = time.perf_counter()
        self.proc = subprocess.Popen([pob2core.find_luajit(), SERVER], cwd=os.path.join(pob_dir, "src"),
                                     env=pob2core.engine_env(pob_dir), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=self.log, text=True, bufsize=1)
        ready = self._read()
        if "error" in ready or ready.get("result", {}).get("float_digits") != 17:
            raise EngineError(ready.get("error") or {"code": "precision", "message": f"bad ready line {ready}"})
        self.ready = ready["result"]
        self.boot_s = time.perf_counter() - t0


# @spec CAP-12#4, CAP-12#11
def new_pool():
    return C4.Pool(RESTART_EVERY, factory=Phase5Oracle)


# @spec CAP-12#4, CAP-12#5
def header(kind, pins):
    commit = S.fork_commit()
    lua = pob2core.LUA_DIR
    return {
        "schema": SCHEMA, "kind": kind, "phase": PHASE, "precision": S.PRECISION,
        "fork_commit": commit, "oracle_commit": commit, "pack_hash": None,
        "oracle": {
            "engine": "pob2core-v0 + phase1_probe + phase2_probe + phase4_probe + phase5_probe", "version": pins["version"],
            "probe_version": pins["probe_version"], "phase4_probe_version": pins["phase4_probe_version"],
            "phase2_probe_version": pins["phase2_probe_version"], "phase1_probe_version": pins["phase1_probe_version"],
            "luajit": S._luajit_version(), "float_digits": 17,
            "phase5_server_lua_sha256": S.sha256_file(SERVER), "phase5_probe_lua_sha256": S.sha256_file(PROBE_LUA),
            "phase4_probe_lua_sha256": S.sha256_file(PROBE4_LUA), "phase2_probe_lua_sha256": S.sha256_file(PROBE2_LUA),
            "phase1_probe_lua_sha256": S.sha256_file(PROBE1_LUA),
            "init_lua_sha256": S.sha256_file(os.path.join(lua, "pob2core", "init.lua")),
            "restart_every_units": RESTART_EVERY,
        },
    }


# ---------------------------------------------------------------- recipes / variants
# @spec CAP-12#6.1
def load_recipes(path=ADV_RECIPES):
    d = json.load(open(rel(path)))
    if d.get("schema") != RECIPE_SCHEMA:
        raise ValueError(f"{path}: recipes schema {d.get('schema')!r} != {RECIPE_SCHEMA!r}")
    ids = [b["id"] for b in d["builds"]]
    if len(set(ids)) != len(ids):
        raise ValueError(f"{path}: duplicate recipe ids")
    for b in d["builds"]:
        vids = [v["id"] for v in b["variants"]]
        if vids[:4] != [v["id"] for v in PRESET_VARIANTS] or len(set(vids)) != len(vids):
            raise ValueError(f"{path}: {b['id']} must start with saved/mapping/pinnacle/uber and have unique variants")
        fids = [f["id"] for f in b["evaluate"]["fulldps"]]
        if not fids or len(set(fids)) != len(fids):
            raise ValueError(f"{path}: {b['id']}: Full DPS memberships missing or duplicated")
        for f in b["evaluate"]["fulldps"]:
            if f["mode"] not in ("all", "saved") and not isinstance(f["mode"], list):
                raise ValueError(f"{path}: {b['id']}/{f['id']}: bad fulldps mode {f['mode']!r}")
    return d


# Resolve socket-group labels (recipes) to 1-based indices; integers pass through (moonlaif).
# @spec CAP-12#6.1, CAP-12#6.3
def resolve(labels, ref):
    if isinstance(ref, int):
        return ref
    if ref not in labels:
        raise EngineError({"code": "bad_fixture", "message": f"socket group not found by label: {ref!r}"})
    return labels.index(ref) + 1


# @spec CAP-12#6.3, CAP-08#6.6, CAP-08#6.7
def eval_params(labels, ev, variant):
    fd = [{"id": f["id"], "mode": [resolve(labels, g) for g in f["mode"]] if isinstance(f["mode"], list) else f["mode"]}
          for f in ev["fulldps"]]
    bd = []
    for b in ev.get("breakdowns", []):
        b = dict(b)
        if "group" in b:
            b["group"] = resolve(labels, b["group"])
        bd.append(b)
    p = {"fulldps": fd, "breakdowns": bd}
    if "main" in variant:
        p["main"] = resolve(labels, variant["main"])
    return p


# Every variant of one stored build: fresh load, variant, evaluate. `next_orc` picks the (pooled) oracle per variant.
# @spec CAP-12#6.2, CAP-12#6.3, CAP-08#10.4, CAP-08#10.7
def capture_variants(next_orc, load_kw, variants, ev):
    out, timing = {}, {}
    for v in variants:
        tv = time.perf_counter()
        orc = next_orc()
        info = S.strip_timing(orc.call("load", **load_kw))
        C2.apply_variant(orc, v)
        labels = orc.call("labels")
        params = eval_params(labels, ev, v)
        entry = {"variant": v, "info": info, "labels": labels, "params": params,
                 "custom_mods": orc.call("custom_mods"), "unparsed": orc.call("unparsed")}
        entry["evaluation"] = orc.call("evaluate", **params)
        out[v["id"]] = entry
        timing[v["id"]] = (time.perf_counter() - tv) * 1000
    return out, timing


# @spec CAP-12#16.1, CAP-08#10.4
def invariant_failures(variants, where=""):
    bad = []
    for vid, v in variants.items():
        for name, r in v["evaluation"]["invariants"].items():
            if not r["ok"]:
                bad.append(f"{where}{vid}: {name}: {r.get('message')}")
    return bad


# ---------------------------------------------------------------- moonlaif
# CAP-08 §10.4 anchors read from a moonlaif capture: Full DPS {4,8} / all and EHP + max hit per variant.
# @spec CAP-08#10.4, CAP-08#7, CAP-12#6.4
def moon_anchor_values(variants):
    rows = {}
    for vid, v in variants.items():
        e = v["evaluation"]
        n = e["defence"]["named"]
        rows[vid] = {"FullDPS_4_8": e["fulldps"]["il_4_8"]["FullDPS"], "FullDPS_all": e["fulldps"]["all"]["FullDPS"],
                     "FullDotDPS_4_8": e["fulldps"]["il_4_8"]["FullDotDPS"], "TotalEHP": n["TotalEHP"],
                     **{f"{t}MaximumHitTaken": n[f"{t}MaximumHitTaken"] for t in ("Physical", "Fire", "Cold", "Lightning", "Chaos")}}
    return rows


# @spec CAP-08#10.4, CAP-08#7, CAP-12#6.4
def moon_anchor_failures(variants):
    fails = []
    for vid, v in variants.items():
        f = v["evaluation"]["fulldps"]["il_4_8"]
        per = {str(p["group"]): p["summary"]["IgniteDPS"] for p in f["per_group"]}
        if vid == "saved":  # the baseline IL values hold under the saved config only (presets change the enemy)
            for g, want in MOON_ANCHOR["il_groups"].items():
                if not C4.same_at_digits(per.get(g), want):
                    fails.append(f"{vid}: group {g} IL ignite {per.get(g)!r} != {want}")
        best = f["best"].get("IgniteDPS", {})
        if best.get("dps") != max(per.values()) or best.get("source") != MOON_ANCHOR["il_best_source"]:
            fails.append(f"{vid}: best ignite {best!r} is not group 4's IL")
    return fails


# @spec CAP-08#10.4, CAP-08#10.7, CAP-12#6.4, CAP-12#6.2
def capture_moonlaif(pool):
    t0 = time.perf_counter()
    text = open(rel(MOON_INPUT), encoding="utf-8").read()
    variants, timing = capture_variants(pool.next, {"json": text}, PRESET_VARIANTS, MOON_EVAL)
    snap = header("moonlaif", pool.ready)
    snap.update({
        "corpus_id": "moonlaif",
        "input": {"path": MOON_INPUT, "format": "ggg_json", "sha256": S.sha256_file(rel(MOON_INPUT))},
        "anchor": MOON_ANCHOR, "evaluate": MOON_EVAL, "anchor_values": moon_anchor_values(variants),
        "anchor_failures": moon_anchor_failures(variants),
        "variant_order": [v["id"] for v in PRESET_VARIANTS], "variants": variants,
        "invariant_failures": invariant_failures(variants),
    })
    return C4.finish(snap, t0, pool, {"variants_ms": timing})


# ---------------------------------------------------------------- adversarial
# @spec CAP-12#6.1, CAP-12#6.2, CAP-12#6.3, CAP-08#10.4, CAP-08#10.7
def capture_adversarial(pool, regen=False):
    t0 = time.perf_counter()
    recipes = load_recipes(ADV_RECIPES)
    builds, generated, timing, failures, unparsed = {}, [], {}, [], []
    for b in recipes["builds"]:
        tb = time.perf_counter()
        orc = pool.next()
        path = C2.xml_path(b, ADV_DIR)
        xml, made = C2.ensure_xml(orc, b, path, regen)
        variants, _ = capture_variants(lambda: orc, {"xml": xml, "name": b["id"]}, b["variants"], b["evaluate"])
        builds[b["id"]] = {
            "intent": b["intent"], "traps": b.get("traps", []),
            "input": {"path": path, "format": "pob_xml", "sha256": S.sha256_file(rel(path))},
            "recipe_sha256": C2.recipe_hash(b), "main": b["recipe"]["main"], "evaluate": b["evaluate"],
            "variant_order": [v["id"] for v in b["variants"]], "variants": variants,
        }
        failures += invariant_failures(variants, f"{b['id']}/")
        unparsed += [f"{b['id']}/{vid}: {v['unparsed']}" for vid, v in variants.items() if v["unparsed"]]
        if made:
            generated.append(b["id"])
        timing[b["id"]] = (time.perf_counter() - tb) * 1000
    snap = header("adversarial", pool.ready)
    snap.update({"recipes": {"path": ADV_RECIPES, "sha256": S.sha256_file(rel(ADV_RECIPES))},
                 "build_order": [b["id"] for b in recipes["builds"]], "builds": builds,
                 "unparsed_failures": unparsed, "invariant_failures": failures})
    return C4.finish(snap, t0, pool, {"builds_ms": timing, "generated_xml": generated})


# ---------------------------------------------------------------- validation / write
REQUIRED = ("schema", "kind", "phase", "precision", "fork_commit", "oracle_commit", "oracle", "oracle_diagnostics",
            "capture_time", "timing", "content_sha256", "invariant_failures")


# @spec CAP-12#5, CAP-12#4
def validate(text):
    """Problems with a Phase 5 snapshot text ([] = clean): schema, canonical 17g floats, content hash, invariants."""
    try:
        snap = S.loads(text)
    except ValueError as ex:
        return [f"invalid JSON: {ex}"]
    probs = [f"missing key {k}" for k in REQUIRED if k not in snap]
    if probs:
        return probs
    if snap["schema"] != SCHEMA:
        probs.append(f"schema {snap['schema']!r} != {SCHEMA!r}")
    if snap["phase"] != PHASE:
        probs.append(f"phase {snap['phase']!r} != {PHASE}")
    if snap["precision"] != 17 or snap["oracle"].get("float_digits") != 17:
        probs.append("precision != 17")
    if snap["oracle_commit"] != snap["fork_commit"]:
        probs.append("parity.commit_mismatch: oracle_commit != fork_commit")
    if S.dumps(snap) != text:
        probs.append("not canonical (key order / float format / whitespace)")
    bad = S.bad_float_literals(text)
    if bad:
        probs.append(f"parity.precision_too_low: {len(bad)} non-17g float literal(s), e.g. {bad[:3]}")
    if S.content_hash(snap) != snap["content_sha256"]:
        probs.append("content_sha256 does not match content")
    if snap["invariant_failures"]:
        probs.append(f"probe invariants failed: {snap['invariant_failures'][:3]}")
    if snap.get("anchor_failures"):
        probs.append(f"moonlaif anchor mismatch: {snap['anchor_failures'][:3]}")
    if snap.get("unparsed_failures"):
        probs.append(f"unparsed modifier lines: {snap['unparsed_failures'][:3]}")
    return probs


# Split an exact diff into (strict, tolerated): tolerated = float-vs-float under EHP_SCOPE with rel_err <= EHP_REL_TOL.
# @spec CAP-12#5, CAP-08#10.4
def split_ehp_drift(drift, scope=EHP_SCOPE, tol=EHP_REL_TOL):
    strict, tolerated = [], []
    for p, a, b in drift:
        num = all(isinstance(x, (int, float)) and not isinstance(x, bool) for x in (a, b))
        if num and scope in p and math.isfinite(a) and math.isfinite(b):
            r = abs(a - b) / max(abs(a), abs(b)) if a != b else 0.0
            if r <= tol:
                tolerated.append((p, a, b, r))
                continue
        strict.append((p, a, b))
    return strict, tolerated


# @spec CAP-12#5
def ulps(a, b):
    return abs(int.from_bytes(struct.pack("<d", float(a)), "little", signed=True)
               - int.from_bytes(struct.pack("<d", float(b)), "little", signed=True))


# @spec CAP-12#11, CAP-12#5
def write_or_check(snap, path, check):
    text = S.dumps(snap)
    probs = validate(text)
    if probs:
        for p in probs:
            print(f"capture_phase5_oracle: invalid capture {path}: {p}", file=sys.stderr)
        if not check:
            full = rel(path) + ".rejected"
            with open(full, "w", encoding="ascii", newline="\n") as f:
                f.write(text)
            print(f"capture_phase5_oracle: rejected capture kept at {path}.rejected", file=sys.stderr)
        return 1
    full = rel(path)
    prev = S.loads(open(full).read()) if os.path.exists(full) else None
    drift = S.diff(core(prev), core(snap)) if prev else None
    if check:
        if prev is None:
            print(f"capture_phase5_oracle: no stored snapshot at {path}", file=sys.stderr)
            return 1
        same_bytes = S.dumps(core(prev)) == S.dumps(core(snap))
        strict, tolerated = split_ehp_drift(drift or []) if path == ADV_SNAP else (drift or [], [])
        if strict or (not same_bytes and not tolerated):
            print(f"DRIFT {path}: {len(strict)} strict difference(s) vs live oracle (byte-identical core: {same_bytes})")
            for p, a, b in strict[:40]:
                print(f"  {p}: stored={a!r} live={b!r}")
            return 1
        if tolerated:
            worst = max(tolerated, key=lambda t: t[3])
            print(f"STABLE {path}: all non-EHP content bitwise identical; {len(tolerated)} EHP float(s) under "
                  f"'{EHP_SCOPE}' differ by LuaJIT pairs() summation order, max rel_err {worst[3]:.3e} "
                  f"(<= {EHP_REL_TOL:g}), max {max(ulps(t[1], t[2]) for t in tolerated)} ULP at {worst[0]}")
            for p, a, b, r in tolerated[:10]:
                print(f"  ~ {p}: stored={a!r} live={b!r} rel={r:.3e} ulp={ulps(a, b)}")
            return 0
        print(f"STABLE {path}: live oracle reproduces the stored snapshot byte-for-byte "
              f"(content_sha256 stored {prev['content_sha256'][:16]} live {snap['content_sha256'][:16]})")
        return 0
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full + ".tmp", "w", encoding="ascii", newline="\n") as f:
        f.write(text)
    os.replace(full + ".tmp", full)
    status = "new" if prev is None else (f"DRIFT ({len(drift)} differences)" if drift else "unchanged content")
    for p, a, b in (drift or [])[:40]:
        print(f"  {p}: previous={a!r} now={b!r}")
    lits = S.float_literals(text)
    print(f"wrote {path}: floats={len(lits)} (17-sig-digit: {sum(S.sig_digits(x) == 17 for x in lits)}) "
          f"bytes={len(text)} content_sha256={snap['content_sha256'][:16]} [{status}]")
    return 0


# @spec CAP-12#4, CAP-12#5, CAP-12#6.1
def selftest():
    fails = 0
    total = 0

    # @spec CAP-12#4
    def check(name, cond):
        nonlocal fails, total
        total += 1
        fails += not cond
        print(f"{'PASS' if cond else 'FAIL'} {name}")

    snap = {"schema": SCHEMA, "kind": "t", "phase": 5, "precision": 17, "fork_commit": "a", "oracle_commit": "a",
            "oracle": {"float_digits": 17}, "oracle_diagnostics": {}, "capture_time": "t", "timing": {},
            "invariant_failures": [], "v": 48.558758314855879}
    snap["content_sha256"] = S.content_hash(snap)
    text = S.dumps(snap)
    check("valid snapshot validates clean", validate(text) == [])
    check("truncated (15-digit) literal flagged",
          any("precision_too_low" in p for p in validate(text.replace("48.558758314855879", "48.5587583148559"))))
    check("edited value fails content hash",
          any("content_sha256" in p for p in validate(text.replace("48.558758314855879", "48.558758314855893"))))
    check("phase-4 schema rejected", any("schema" in p for p in validate(S.dumps(dict(snap, schema=C4.SCHEMA)))))
    for key, word in (("invariant_failures", "invariants"), ("anchor_failures", "anchor"), ("unparsed_failures", "unparsed")):
        bad = dict(snap, **{key: ["x"]})
        bad["content_sha256"] = S.content_hash(bad)
        check(f"{key} flagged", any(word in p for p in validate(S.dumps(bad))))
    r = load_recipes(ADV_RECIPES)
    check(f"{ADV_RECIPES}: 6 builds p5_01..p5_06", [b["id"][:5] for b in r["builds"]] == [f"p5_0{i}" for i in range(1, 7)])
    check("restart cadence is 2 units", RESTART_EVERY == 2)
    labels = ["A", "B", "C"]
    check("labels resolve to 1-based indices", resolve(labels, "C") == 3 and resolve(labels, 7) == 7)
    p = eval_params(labels, {"fulldps": [{"id": "x", "mode": ["A", "C"]}, {"id": "y", "mode": "all"}],
                             "breakdowns": [{"id": "b", "kind": "pool", "stat": "Life", "group": "B"}]}, {"main": "B"})
    check("eval params resolve fulldps / breakdown groups / main",
          p == {"fulldps": [{"id": "x", "mode": [1, 3]}, {"id": "y", "mode": "all"}],
                "breakdowns": [{"id": "b", "kind": "pool", "stat": "Life", "group": 2}], "main": 2})
    try:
        resolve(labels, "Z")
        check("unknown label raises", False)
    except EngineError:
        check("unknown label raises", True)
    v = {"saved": {"evaluation": {"invariants": {"t": {"ok": False, "message": "m"}, "u": {"ok": True}}}}}
    check("invariant_failures names variant/test", invariant_failures(v, "b/") == ["b/saved: t: m"])
    d = [("builds.b.variants.saved.evaluation.defence.named.TotalEHP", 2627.685517241379, math.nextafter(2627.685517241379, 0)),
         ("builds.b.variants.saved.evaluation.defence.named.TotalEHP", 2627.6855, 2627.6856),
         ("builds.b.variants.saved.evaluation.fulldps.all.FullDPS", 1.0, 1.0000000000000002),
         ("builds.b.variants.saved.evaluation.defence.named.Flag", "a", "b")]
    st, tol = split_ehp_drift(d)
    check("1-ULP EHP drift tolerated; large EHP, Full DPS and non-float drift stay strict",
          [t[0] for t in tol] == [d[0][0]] and [t[1] for t in st] == [2627.6855, 1.0, "a"] and ulps(*d[0][1:]) == 1)
    print(f"{'OK' if not fails else 'FAILED'}: {total - fails}/{total} passed")
    return 1 if fails else 0


# @spec CAP-12#11, CAP-12#4
def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog=__doc__.split("\n", 2)[2])
    ap.add_argument("--only", choices=("moonlaif", "adversarial"))
    ap.add_argument("--regen", action="store_true", help="rebuild Phase 5 XML fixtures from their recipes")
    ap.add_argument("--check", action="store_true", help="re-capture and compare with stored snapshots, write nothing")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    corpus = S.load_corpus()
    pinned = corpus["fork"]["commit"]
    head = S.fork_commit()
    if head != pinned:
        print(f"capture_phase5_oracle: parity.commit_mismatch: fork at {head}, corpus pins {pinned}", file=sys.stderr)
        return 2
    if S.sha256_file(rel(MOON_INPUT)) != S.corpus_entry(corpus, "moonlaif")["input"]["sha256"]:
        print("capture_phase5_oracle: moonlaif input sha256 differs from corpus", file=sys.stderr)
        return 2
    regen = a.regen and not a.check
    rc = 0
    try:
        if a.only in (None, "moonlaif"):
            with new_pool() as pool:
                rc |= write_or_check(capture_moonlaif(pool), MOON_SNAP, a.check)
        if a.only in (None, "adversarial"):
            with new_pool() as pool:
                rc |= write_or_check(capture_adversarial(pool, regen=regen), ADV_SNAP, a.check)
    except EngineError as ex:
        print(f"capture_phase5_oracle: parity.oracle_error: {ex.code}: {ex} {ex.detail}", file=sys.stderr)
        return 2
    return rc


if __name__ == "__main__":
    sys.exit(main())
