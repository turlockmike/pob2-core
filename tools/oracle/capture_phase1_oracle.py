#!/usr/bin/env python3
"""capture_phase1_oracle.py — capture Phase 1 deep oracle ground truth (17-digit) for moonlaif and the adversarial builds.

USAGE
  tools/oracle/capture_phase1_oracle.py              capture both snapshots (generates missing adversarial XML)
  tools/oracle/capture_phase1_oracle.py --regen      rebuild every fixtures/adversarial/<id>.xml from its recipe first
  tools/oracle/capture_phase1_oracle.py --only moonlaif|adversarial
  tools/oracle/capture_phase1_oracle.py --check      re-capture live and diff against the stored snapshots (no write)
  tools/oracle/capture_phase1_oracle.py --selftest   offline unit checks of the snapshot helpers (no oracle)

Drives tools/oracle/lua/phase1_server.lua (pob2core.phase1_probe over PoB2 at the pinned fork commit, 17-digit
floats). Outputs:
  fixtures/snapshots/moonlaif.phase1.oracle.json        player pools/defences/resists, ModDB queries, full tree
                                                        (allocated, granted, points, pathDist, depends, node mods),
                                                        per-slot equipment (local defences, weapon/flask/charm data,
                                                        requirements, runes, mod lists, line parse status)
  fixtures/adversarial/phase1_adversarial.oracle.json   the same probe for every recipe x variant
  fixtures/adversarial/<id>.xml                         real PoB2 XML (build:SaveDB) built from the recipe
Every query starts from a fresh `load` of the stored input. `content_sha256` excludes capture_time/timing.
Exit: 0 ok, 1 drift (--check) or validation failure, 2 oracle/setup error.
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, os.path.join(HERE, "python"))
import pob2core  # noqa: E402
from pob2core import REPO_ROOT, EngineError  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

SCHEMA = "pob2-oracle-phase1/1"
PHASE = 1
SERVER = os.path.join(pob2core.LUA_DIR, "phase1_server.lua")
PROBE_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase1_probe.lua")
MOON_INPUT = "fixtures/moonlaif.char.json"
MOON_SNAP = "fixtures/snapshots/moonlaif.phase1.oracle.json"
ADV_DIR = "fixtures/adversarial"
ADV_RECIPES = f"{ADV_DIR}/phase1_adversarial.recipes.json"
ADV_SNAP = f"{ADV_DIR}/phase1_adversarial.oracle.json"
VOLATILE = S.VOLATILE_KEYS


# @spec CAP-12#4
def rel(path):
    return path if os.path.isabs(path) else os.path.join(REPO_ROOT, path)


class Phase1Oracle:
    """One warm phase1_server.lua process (17-digit floats); stderr captured for diagnostics."""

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

    # @spec CAP-12#4
    def _read(self):
        line = self.proc.stdout.readline()
        if not line:
            raise EngineError({"code": "dead", "message": f"phase1 oracle exited rc={self.proc.poll()}"})
        return S.loads(line)

    # @spec CAP-12#4
    def call(self, method, **params):
        self._id += 1
        self.proc.stdin.write(json.dumps({"id": self._id, "method": method, "params": params}) + "\n")
        self.proc.stdin.flush()
        resp = self._read()
        if "error" in resp:
            raise EngineError(resp["error"])
        return resp["result"]

    # @spec CAP-12#4
    def log_lines(self):
        self.log.flush()
        self.log.seek(0)
        text = self.log.read()
        self.log.seek(0, os.SEEK_END)
        return sorted({S._MS_LINE.sub(r"\1<ms>\2", ln) for ln in text.splitlines() if ln.strip()})

    # @spec CAP-12#4
    def close(self):
        if self.proc.poll() is None:
            try:
                self.proc.stdin.write('{"id":-1,"method":"shutdown"}\n')
                self.proc.stdin.flush()
                self.proc.wait(timeout=10)
            except Exception:
                self.proc.kill()
        self.log.close()

    # @spec CAP-12#4
    def __enter__(self):
        return self

    # @spec CAP-12#4
    def __exit__(self, *a):
        self.close()


# @spec CAP-12#4, CAP-12#5
def header(kind, pins):
    commit = S.fork_commit()
    return {
        "schema": SCHEMA, "kind": kind, "phase": PHASE, "precision": S.PRECISION,
        "fork_commit": commit, "oracle_commit": commit, "pack_hash": None,
        "oracle": {
            "engine": "pob2core-v0 + phase1_probe", "version": pins["version"], "probe_version": pins["probe_version"],
            "luajit": S._luajit_version(), "float_digits": 17,
            "phase1_server_lua_sha256": S.sha256_file(SERVER), "phase1_probe_lua_sha256": S.sha256_file(PROBE_LUA),
            "init_lua_sha256": S.sha256_file(os.path.join(pob2core.LUA_DIR, "pob2core", "init.lua")),
            "corrections": S.correction_ids(), "corrections_lua_sha256": S.sha256_file(S.CORRECTIONS_LUA),
        },
    }


# @spec CAP-12#5
def finish(snap, t_start, orc, extra_timing):
    snap["oracle_diagnostics"] = {"log_sorted": orc.log_lines()}
    snap["capture_time"] = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    snap["timing"] = dict(oracle_boot_s=orc.boot_s, oracle_wall_ms=(time.perf_counter() - t_start) * 1000, **extra_timing)
    snap["content_sha256"] = S.content_hash(snap)
    return snap


# ---------------------------------------------------------------- moonlaif
# @spec CAP-04#10.1, CAP-04#10.3, CAP-05#10.1, CAP-12#6.4
def capture_moonlaif(orc):
    t0 = time.perf_counter()
    text = open(rel(MOON_INPUT), encoding="utf-8").read()
    info = S.strip_timing(orc.call("load", json=text))
    probe = orc.call("probe", node_mods=True)
    snap = header("moonlaif", orc.ready)
    snap.update({
        "corpus_id": "moonlaif",
        "input": {"path": MOON_INPUT, "format": "ggg_json", "sha256": S.sha256_file(rel(MOON_INPUT))},
        "config_variant": "saved",
        "info": info,
        "probe": probe,
    })
    return finish(snap, t0, orc, {})


# ---------------------------------------------------------------- adversarial
# @spec CAP-12#6.1
def load_recipes(path=None):
    d = json.load(open(rel(path or ADV_RECIPES)))
    if d.get("schema") != "pob2-adversarial-recipes/1":
        raise ValueError(f"recipes schema {d.get('schema')!r}")
    ids = [b["id"] for b in d["builds"]]
    if len(set(ids)) != len(ids):
        raise ValueError("duplicate recipe ids")
    return d


# @spec CAP-12#6.1, CAP-12#11
def ensure_xml(orc, build, regen):
    """Return the fixture XML for a recipe, generating it through PoB2 (construct + SaveDB) when missing or --regen."""
    path = rel(f"{ADV_DIR}/{build['id']}.xml")
    if regen or not os.path.exists(path):
        res = orc.call("construct", recipe=build["recipe"])
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(res["xml"])
        with open(rel(f"{ADV_DIR}/{build['id']}.construct.json"), "w", encoding="ascii", newline="\n") as f:
            f.write(S.dumps({"id": build["id"], "recipe_sha256": recipe_hash(build), "log": res["log"]}))
        return res["xml"], True
    return open(path, encoding="utf-8").read(), False


# @spec CAP-12#6.1
def recipe_hash(build):
    import hashlib
    return hashlib.sha256(S.dumps(build["recipe"]).encode()).hexdigest()


# @spec CAP-04#10.4, CAP-05#10.4, CAP-12#6.2
def apply_variant(orc, variant):
    if "custom_mods" in variant:
        orc.call("set_custom_mods", text=variant["custom_mods"])
    if "config" in variant:
        orc.call("set_config", config=variant["config"])
    if "weapon_set" in variant:
        orc.call("set_weapon_set", set=variant["weapon_set"])


# @spec CAP-12#6.1, CAP-04#10.4, CAP-04#10.5, CAP-05#10.3, CAP-05#10.4, CAP-03#11.2
def capture_adversarial(orc, regen=False):
    t0 = time.perf_counter()
    recipes = load_recipes()
    builds, generated, timing = {}, [], {}
    for b in recipes["builds"]:
        tb = time.perf_counter()
        xml, made = ensure_xml(orc, b, regen)
        if made:
            generated.append(b["id"])
        xml_path = f"{ADV_DIR}/{b['id']}.xml"
        variants = {}
        for i, v in enumerate(b["variants"]):
            info = S.strip_timing(orc.call("load", xml=xml, name=b["id"]))
            apply_variant(orc, v)
            probe = orc.call("probe", paths=(i == 0), queries_extra=b.get("queries_extra"))
            variants[v["id"]] = {"variant": v, "info": info, "probe": probe}
        builds[b["id"]] = {
            "intent": b["intent"], "traps": b.get("traps", []),
            "input": {"path": xml_path, "format": "pob_xml", "sha256": S.sha256_file(rel(xml_path))},
            "recipe_sha256": recipe_hash(b), "variant_order": [v["id"] for v in b["variants"]], "variants": variants,
        }
        timing[b["id"]] = (time.perf_counter() - tb) * 1000
    snap = header("adversarial", orc.ready)
    snap.update({"recipes": {"path": ADV_RECIPES, "sha256": S.sha256_file(rel(ADV_RECIPES))},
                 "build_order": [b["id"] for b in recipes["builds"]], "builds": builds})
    return finish(snap, t0, orc, {"builds_ms": timing, "generated_xml": generated})


# ---------------------------------------------------------------- validation / write
REQUIRED = ("schema", "kind", "phase", "precision", "fork_commit", "oracle_commit", "oracle", "oracle_diagnostics",
            "capture_time", "timing", "content_sha256")


# @spec CAP-12#5, CAP-12#4
def validate(text):
    """Problems with a Phase 1 snapshot text ([] = clean): schema, canonical 17g floats, content hash."""
    try:
        snap = S.loads(text)
    except ValueError as ex:
        return [f"invalid JSON: {ex}"]
    probs = [f"missing key {k}" for k in REQUIRED if k not in snap]
    if probs:
        return probs
    if snap["schema"] != SCHEMA:
        probs.append(f"schema {snap['schema']!r} != {SCHEMA!r}")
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
    return probs


# @spec CAP-12#11
def core(snap):
    return {k: v for k, v in snap.items() if k not in VOLATILE and k != "oracle_diagnostics"}


# @spec CAP-12#11, CAP-12#5
def write_or_check(snap, path, check):
    text = S.dumps(snap)
    probs = validate(text)
    if probs:
        for p in probs:
            print(f"capture_phase1_oracle: invalid capture {path}: {p}", file=sys.stderr)
        return 1
    full = rel(path)
    prev = S.loads(open(full).read()) if os.path.exists(full) else None
    drift = S.diff(core(prev), core(snap), rel=S.LIVE_REL) if prev else None
    if check:
        if prev is None:
            print(f"capture_phase1_oracle: no stored snapshot at {path}", file=sys.stderr)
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


# @spec CAP-12#4, CAP-12#5
def selftest():
    fails = 0

    # @spec CAP-12#4
    def check(name, cond):
        nonlocal fails
        fails += not cond
        print(f"{'PASS' if cond else 'FAIL'} {name}")

    snap = {"schema": SCHEMA, "kind": "t", "phase": 1, "precision": 17, "fork_commit": "a", "oracle_commit": "a",
            "oracle": {"float_digits": 17}, "oracle_diagnostics": {}, "capture_time": "t", "timing": {},
            "v": 1.0000000000000002}
    snap["content_sha256"] = S.content_hash(snap)
    text = S.dumps(snap)
    check("valid snapshot validates clean", validate(text) == [])
    check("14-digit literal flagged", any("precision_too_low" in p for p in validate(text.replace("1.0000000000000002", "1.0000000000000"))))
    check("edited value fails content hash", any("content_sha256" in p for p in validate(text.replace("1.0000000000000002", "1.0000000000000004"))))
    check("commit mismatch flagged", any("commit_mismatch" in p for p in validate(S.dumps(dict(snap, oracle_commit="b")))))
    check("core() drops volatile + diagnostics", set(core(snap)) == set(snap) - set(VOLATILE) - {"oracle_diagnostics"})
    r = load_recipes()
    check("recipes: >= 12 unique builds", len(r["builds"]) >= 12)
    check("recipes: every build has >= 1 variant and an intent",
          all(b["variants"] and b["intent"] and b["recipe"]["class"] for b in r["builds"]))
    check("recipe hash stable", recipe_hash(r["builds"][0]) == recipe_hash(json.loads(json.dumps(r["builds"][0]))))
    print(f"{'OK' if not fails else 'FAILED'}: {8 - fails}/8 passed")
    return 1 if fails else 0


# @spec CAP-12#11, CAP-12#4
def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog=__doc__.split("\n", 2)[2])
    ap.add_argument("--only", choices=("moonlaif", "adversarial"))
    ap.add_argument("--regen", action="store_true", help="rebuild adversarial XML fixtures from their recipes")
    ap.add_argument("--check", action="store_true", help="re-capture and compare with stored snapshots, write nothing")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    corpus = S.load_corpus()
    pinned = corpus["fork"]["commit"]
    head = S.fork_commit()
    if head != pinned:
        print(f"capture_phase1_oracle: parity.commit_mismatch: fork at {head}, corpus pins {pinned}", file=sys.stderr)
        return 2
    moon_sha = S.corpus_entry(corpus, "moonlaif")["input"]["sha256"]
    if S.sha256_file(rel(MOON_INPUT)) != moon_sha:
        print("capture_phase1_oracle: moonlaif input sha256 differs from corpus", file=sys.stderr)
        return 2
    rc = 0
    try:
        if a.only in (None, "moonlaif"):
            with Phase1Oracle() as orc:
                rc |= write_or_check(capture_moonlaif(orc), MOON_SNAP, a.check)
        if a.only in (None, "adversarial"):
            with Phase1Oracle() as orc:
                rc |= write_or_check(capture_adversarial(orc, regen=a.regen and not a.check), ADV_SNAP, a.check)
    except EngineError as ex:
        print(f"capture_phase1_oracle: parity.oracle_error: {ex.code}: {ex} {ex.detail}", file=sys.stderr)
        return 2
    return rc


if __name__ == "__main__":
    sys.exit(main())
