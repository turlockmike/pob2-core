#!/usr/bin/env python3
"""capture_phase3_oracle.py — capture Phase 3 oracle ground truth (17-digit): reservation, buffs, curses/marks/Blasphemy, charges, flasks/charms and exposure for moonlaif and the Phase 3 adversarial builds.

USAGE
  tools/oracle/capture_phase3_oracle.py              capture all snapshots (generates missing XML fixtures)
  tools/oracle/capture_phase3_oracle.py --regen      rebuild every Phase 3 adversarial XML fixture from its recipe first
  tools/oracle/capture_phase3_oracle.py --only moonlaif|adversarial
  tools/oracle/capture_phase3_oracle.py --check      re-capture live and diff against the stored snapshots (no write)
  tools/oracle/capture_phase3_oracle.py --selftest   offline unit checks of the snapshot helpers (no oracle)

Drives tools/oracle/lua/phase3_server.lua (pob2core.phase3_probe over phase2_probe/phase1_probe and PoB2 at the
pinned fork commit, 17-digit floats). Every build x variant starts from a fresh `load` of the stored input; a variant
then applies a CAP-10 boss preset (mapping/pinnacle/uber), config inputs and/or custom modifiers, and every listed
socket group is evaluated as the main skill: the Phase 2 evaluation (offence, enemy, Phase 1 player pools) plus a
`phase3` block (reservation pools / per-skill / per-group, curse slots and candidates, buffs/debuffs, charges,
recovery, active flasks/charms, enemy debuff rows) and the probe's live invariant results. Outputs:
  fixtures/snapshots/moonlaif.phase3.oracle.json        moonlaif groups 5 (Frost Bomb), 9 (Blasphemy), 2 x saved/mapping/pinnacle/uber
  fixtures/adversarial/phase3_adversarial.oracle.json   the 8 unseen Phase 3 adversarial builds (p3_01..p3_08)
  fixtures/adversarial/<id>.xml                         adversarial XML built from phase3_adversarial.recipes.json
The Lua oracle process is restarted every RESTART_EVERY builds so upstream PoB2's per-build Lua memory growth never
reaches the earlyoom threshold. `content_sha256` excludes capture_time/timing. Exit: 0 ok, 1 drift (--check) or
validation failure, 2 oracle/setup error.
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase1_oracle as C1  # noqa: E402
import capture_phase2_oracle as C2  # noqa: E402
import pob2core  # noqa: E402
from pob2core import EngineError  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

SCHEMA = "pob2-oracle-phase3/1"
RECIPE_SCHEMA = "pob2-phase3-recipes/1"
PHASE = 3
SERVER = os.path.join(pob2core.LUA_DIR, "phase3_server.lua")
PROBE_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase3_probe.lua")
PROBE2_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase2_probe.lua")
PROBE1_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase1_probe.lua")
MOON_INPUT = "fixtures/moonlaif.char.json"
MOON_SNAP = "fixtures/snapshots/moonlaif.phase3.oracle.json"
MOON_GROUPS = [5, 9, 2]
# README §3 Phase 3 gate / CAP-06 §10 items 3, 5, 6: reservation exact, Frost Bomb anchor, Blasphemy curse.
MOON_ANCHOR = {"Spirit": 451, "SpiritReserved": 219, "SpiritUnreserved": 232, "frost_bomb_group": 5,
               "TotalDPS": 575.60316666666677, "blasphemy_group": 9, "blasphemy_curse": "Temporal Chains"}
ADV_DIR = "fixtures/adversarial"
ADV_RECIPES = f"{ADV_DIR}/phase3_adversarial.recipes.json"
ADV_SNAP = f"{ADV_DIR}/phase3_adversarial.oracle.json"
PRESET_VARIANTS = C2.PRESET_VARIANTS
RESTART_EVERY = 2
rel = C1.rel
core = C1.core


class Phase3Oracle(C1.Phase1Oracle):
    """One warm phase3_server.lua process (17-digit floats); call/log/close come from the Phase 1 client."""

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


class Pool:
    """A Phase3Oracle that is replaced by a fresh process every `every` builds (memory-leak guard).

    Log lines and boot times accumulate across processes so the snapshot diagnostics cover the whole capture."""

    # @spec CAP-12#4, CAP-12#11
    def __init__(self, every=RESTART_EVERY):
        self.every = every
        self.orc = None
        self.builds = 0
        self.restarts = 0
        self.boot_s = 0.0
        self._lines = set()
        self.ready = None

    # @spec CAP-12#4, CAP-12#11
    def next_build(self):
        """Oracle for the next build: restarts the process when `every` builds have run on the current one."""
        if self.orc is None or self.builds >= self.every:
            self.close_proc()
            self.orc = Phase3Oracle()
            self.restarts += 1
            self.builds = 0
            self.boot_s += self.orc.boot_s
            self.ready = self.orc.ready
        self.builds += 1
        return self.orc

    # @spec CAP-12#4
    def close_proc(self):
        if self.orc is not None:
            self._lines.update(self.orc.log_lines())
            self.orc.close()
            self.orc = None

    # @spec CAP-12#4
    def log_lines(self):
        lines = set(self._lines)
        if self.orc is not None:
            lines.update(self.orc.log_lines())
        return sorted(lines)

    # @spec CAP-12#4
    def __enter__(self):
        return self

    # @spec CAP-12#4
    def __exit__(self, *a):
        self.close_proc()


# @spec CAP-12#4, CAP-12#5
def header(kind, pins):
    commit = S.fork_commit()
    lua = pob2core.LUA_DIR
    return {
        "schema": SCHEMA, "kind": kind, "phase": PHASE, "precision": S.PRECISION,
        "fork_commit": commit, "oracle_commit": commit, "pack_hash": None,
        "oracle": {
            "engine": "pob2core-v0 + phase1_probe + phase2_probe + phase3_probe", "version": pins["version"],
            "probe_version": pins["probe_version"], "phase2_probe_version": pins["phase2_probe_version"],
            "phase1_probe_version": pins["phase1_probe_version"], "luajit": S._luajit_version(), "float_digits": 17,
            "phase3_server_lua_sha256": S.sha256_file(SERVER), "phase3_probe_lua_sha256": S.sha256_file(PROBE_LUA),
            "phase2_probe_lua_sha256": S.sha256_file(PROBE2_LUA), "phase1_probe_lua_sha256": S.sha256_file(PROBE1_LUA),
            "init_lua_sha256": S.sha256_file(os.path.join(lua, "pob2core", "init.lua")),
            "corrections": S.correction_ids(), "corrections_lua_sha256": S.sha256_file(S.CORRECTIONS_LUA),
            "restart_every_builds": RESTART_EVERY,
        },
    }


# @spec CAP-12#4, CAP-12#5
def finish(snap, t_start, pool, extra_timing):
    snap["oracle_diagnostics"] = {"log_sorted": pool.log_lines()}
    snap["capture_time"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    snap["timing"] = dict(oracle_boot_s=pool.boot_s, oracle_processes=pool.restarts,
                          oracle_wall_ms=(time.perf_counter() - t_start) * 1000, **extra_timing)
    snap["content_sha256"] = S.content_hash(snap)
    return snap


# ---------------------------------------------------------------- recipes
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
        if not b["evaluate"] or b["recipe"]["main"] not in b["evaluate"]:
            raise ValueError(f"{path}: {b['id']} main group must be evaluated")
    return d


# Invariant failures reported by the probe's live Lua tests across every evaluation of a capture.
# @spec CAP-12#16.1, CAP-06#10.3, CAP-06#10.6
def invariant_failures(variants, where=""):
    bad = []
    for vid, v in variants.items():
        for g, e in v["evaluations"].items():
            for name, r in e["phase3"]["invariants"].items():
                if not r["ok"]:
                    bad.append(f"{where}{vid}/g{g}: {name}: {r.get('message')}")
    return bad


# ---------------------------------------------------------------- moonlaif
# @spec CAP-06#10.3, CAP-06#10.5, CAP-06#10.6, CAP-12#6.4, CAP-12#6.2
def capture_moonlaif(pool):
    t0 = time.perf_counter()
    orc = pool.next_build()
    text = open(rel(MOON_INPUT), encoding="utf-8").read()
    variants, timing = C2.capture_variants(orc, {"json": text}, PRESET_VARIANTS, lambda labels: list(MOON_GROUPS))
    snap = header("moonlaif", pool.ready)
    snap.update({
        "corpus_id": "moonlaif",
        "input": {"path": MOON_INPUT, "format": "ggg_json", "sha256": S.sha256_file(rel(MOON_INPUT))},
        "anchor": MOON_ANCHOR, "evaluated_groups": MOON_GROUPS,
        "variant_order": [v["id"] for v in PRESET_VARIANTS], "variants": variants,
        "invariant_failures": invariant_failures(variants),
    })
    return finish(snap, t0, pool, {"variants_ms": timing})


# ---------------------------------------------------------------- adversarial
# @spec CAP-12#6.1, CAP-12#6.2, CAP-06#10.3, CAP-06#10.6
def capture_adversarial(pool, regen=False):
    t0 = time.perf_counter()
    recipes = load_recipes(ADV_RECIPES)
    builds, generated, timing, failures = {}, [], {}, []
    for b in recipes["builds"]:
        tb = time.perf_counter()
        orc = pool.next_build()
        body, made, _ = C2.capture_build(orc, b, C2.xml_path(b, ADV_DIR), ADV_RECIPES, regen)
        builds[b["id"]] = body
        failures += invariant_failures(body["variants"], f"{b['id']}/")
        if made:
            generated.append(b["id"])
        timing[b["id"]] = (time.perf_counter() - tb) * 1000
    snap = header("adversarial", pool.ready)
    snap.update({"recipes": {"path": ADV_RECIPES, "sha256": S.sha256_file(rel(ADV_RECIPES))},
                 "build_order": [b["id"] for b in recipes["builds"]], "builds": builds,
                 "invariant_failures": failures})
    return finish(snap, t0, pool, {"builds_ms": timing, "generated_xml": generated})


# ---------------------------------------------------------------- validation / write
REQUIRED = ("schema", "kind", "phase", "precision", "fork_commit", "oracle_commit", "oracle", "oracle_diagnostics",
            "capture_time", "timing", "content_sha256", "invariant_failures")


# @spec CAP-12#5, CAP-12#4
def validate(text):
    """Problems with a Phase 3 snapshot text ([] = clean): schema, canonical 17g floats, content hash, invariants."""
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
    return probs


# @spec CAP-12#11, CAP-12#5
def write_or_check(snap, path, check):
    text = S.dumps(snap)
    probs = validate(text)
    if probs:
        for p in probs:
            print(f"capture_phase3_oracle: invalid capture {path}: {p}", file=sys.stderr)
        return 1
    full = rel(path)
    prev = S.loads(open(full).read()) if os.path.exists(full) else None
    drift = S.diff(core(prev), core(snap), rel=S.LIVE_REL) if prev else None
    if check:
        if prev is None:
            print(f"capture_phase3_oracle: no stored snapshot at {path}", file=sys.stderr)
            return 1
        if drift:
            print(f"DRIFT {path}: {len(drift)} difference(s) vs live oracle")
            for p, a, b in drift[:40]:
                print(f"  {p}: stored={a!r} live={b!r}")
            return 1
        print(f"STABLE {path}: live oracle reproduces the stored snapshot (content_sha256 {snap['content_sha256'][:16]})")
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

    snap = {"schema": SCHEMA, "kind": "t", "phase": 3, "precision": 17, "fork_commit": "a", "oracle_commit": "a",
            "oracle": {"float_digits": 17}, "oracle_diagnostics": {}, "capture_time": "t", "timing": {},
            "invariant_failures": [], "v": 48.558758314855879}
    snap["content_sha256"] = S.content_hash(snap)
    text = S.dumps(snap)
    check("valid snapshot validates clean", validate(text) == [])
    check("17-significant-digit literal kept", "48.558758314855879" in text)
    check("truncated (15-digit) literal flagged", any("precision_too_low" in p for p in validate(text.replace("48.558758314855879", "48.5587583148559"))))
    check("edited value fails content hash", any("content_sha256" in p for p in validate(text.replace("48.558758314855879", "48.558758314855893"))))
    check("phase-2 schema rejected", any("schema" in p for p in validate(S.dumps(dict(snap, schema=C2.SCHEMA)))))
    check("commit mismatch flagged", any("commit_mismatch" in p for p in validate(S.dumps(dict(snap, oracle_commit="b")))))
    bad = dict(snap, invariant_failures=["x"])
    bad["content_sha256"] = S.content_hash(bad)
    check("invariant failure flagged", any("invariants" in p for p in validate(S.dumps(bad))))
    r = load_recipes(ADV_RECIPES)
    check(f"{ADV_RECIPES}: 8 builds", len(r["builds"]) == 8)
    check("adversarial ids are p3_01..p3_08", [b["id"][:5] for b in r["builds"]] == [f"p3_0{i}" for i in range(1, 9)])
    check("every build evaluates its main group under saved/mapping/pinnacle/uber",
          all(b["recipe"]["main"] in b["evaluate"] and [v["id"] for v in b["variants"]][:4] == ["saved", "mapping", "pinnacle", "uber"]
              for b in r["builds"]))
    check("restart cadence is 2-3 builds", 2 <= RESTART_EVERY <= 3)
    variants = {"saved": {"evaluations": {"1": {"phase3": {"invariants": {"t": {"ok": False, "message": "m"}, "u": {"ok": True}}}}}}}
    check("invariant_failures names variant/group/test", invariant_failures(variants, "b/") == ["b/saved/g1: t: m"])
    print(f"{'OK' if not fails else 'FAILED'}: {total - fails}/{total} passed")
    return 1 if fails else 0


# @spec CAP-12#11, CAP-12#4
def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog=__doc__.split("\n", 2)[2])
    ap.add_argument("--only", choices=("moonlaif", "adversarial"))
    ap.add_argument("--regen", action="store_true", help="rebuild Phase 3 adversarial XML fixtures from their recipes")
    ap.add_argument("--check", action="store_true", help="re-capture and compare with stored snapshots, write nothing")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    corpus = S.load_corpus()
    pinned = corpus["fork"]["commit"]
    head = S.fork_commit()
    if head != pinned:
        print(f"capture_phase3_oracle: parity.commit_mismatch: fork at {head}, corpus pins {pinned}", file=sys.stderr)
        return 2
    if S.sha256_file(rel(MOON_INPUT)) != S.corpus_entry(corpus, "moonlaif")["input"]["sha256"]:
        print("capture_phase3_oracle: moonlaif input sha256 differs from corpus", file=sys.stderr)
        return 2
    regen = a.regen and not a.check
    rc = 0
    try:
        if a.only in (None, "moonlaif"):
            with Pool() as pool:
                rc |= write_or_check(capture_moonlaif(pool), MOON_SNAP, a.check)
        if a.only in (None, "adversarial"):
            with Pool() as pool:
                rc |= write_or_check(capture_adversarial(pool, regen=regen), ADV_SNAP, a.check)
    except EngineError as ex:
        print(f"capture_phase3_oracle: parity.oracle_error: {ex.code}: {ex} {ex.detail}", file=sys.stderr)
        return 2
    return rc


if __name__ == "__main__":
    sys.exit(main())
