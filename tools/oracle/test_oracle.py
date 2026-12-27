#!/usr/bin/env python3
"""test_oracle.py: check the stored Phase 1-6 oracle snapshots and the scripts that capture them.

USAGE
  tools/oracle/test_oracle.py              all checks, re-capturing every phase from live PoB2 (~4 min)
  tools/oracle/test_oracle.py --no-live    only what needs no PoB2

What the numbers in the snapshots should be is not repeated here: they are PoB2's, the live re-capture
proves they still are, and `pob2-parity` plus the Rust phase tests compare the engine with them.
"""
import argparse
import importlib
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase2_oracle as C2  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

PHASES = [importlib.import_module(f"capture_phase{n}_oracle") for n in range(1, 7)]
CORPUS_SNAPS = ["fixtures/snapshots/phase2_attack.phase2.oracle.json", "fixtures/snapshots/phase2_dot.phase2.oracle.json"]
results = []


def check(name, cond, detail=""):
    results.append(bool(cond))
    print(f"{'PASS' if cond else 'FAIL'} {name}" + (f"  ({detail})" if detail and not cond else ""))


def inputs(snap):
    """Every stored input file of a snapshot: [(path, sha256)]."""
    builds = list(snap.get("builds", {}).values()) + [snap.get("host") or {}]
    return [(i["path"], i["sha256"]) for i in [snap.get("input")] + [b.get("input") for b in builds] if i]


def invariant_results(node):
    """Every `{ok: bool, ...}` result under an `invariants` key."""
    if isinstance(node, dict):
        for k, v in node.items():
            if k == "invariants" and isinstance(v, dict):
                yield from ((name, r) for name, r in v.items() if isinstance(r, dict) and "ok" in r)
            yield from invariant_results(v)
    elif isinstance(node, list):
        for v in node:
            yield from invariant_results(v)


def test_snapshot(cap, phase, path, pinned):
    text = open(cap.rel(path), encoding="ascii").read()
    problems = cap.validate(text)
    check(f"{path}: schema, canonical floats and content hash", problems == [], problems[:3])
    snap = S.loads(text)
    check(f"{path}: phase {phase} at the corpus's PoB2 commit",
          (snap["phase"], snap["fork_commit"], snap["oracle_commit"]) == (phase, pinned, pinned))
    check(f"{path}: carries 17-digit floats", sum(S.sig_digits(x) == 17 for x in S.float_literals(text)) >= 10)
    changed = [p for p, sha in inputs(snap) if S.sha256_file(cap.rel(p)) != sha]
    check(f"{path}: captured from the committed builds", inputs(snap) and not changed, changed)
    failed = [name for name, r in invariant_results(snap) if not r["ok"]]
    check(f"{path}: PoB2's own invariants held", not failed, sorted(set(failed)))


def test_recipes(cap, path):
    snap = S.loads(open(cap.rel(path), encoding="ascii").read())
    recipes = S.loads(open(cap.rel(cap.ADV_RECIPES), encoding="utf-8").read())["builds"]
    check(f"{path}: has every build of its recipes file", sorted(snap["builds"]) == sorted(r["id"] for r in recipes))
    stale = [r["id"] for r in recipes if snap["builds"][r["id"]]["recipe_sha256"] != C2.recipe_hash(r)]
    check(f"{path}: captured from the committed recipes", not stale, stale)


def run(cap, flag):
    p = subprocess.run([sys.executable, cap.__file__, flag], capture_output=True, text=True, encoding="utf-8")
    check(f"{os.path.basename(cap.__file__)} {flag}", p.returncode == 0, (p.stdout + p.stderr)[-1500:])


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--no-live", action="store_true", help="skip the live re-capture (needs PoB2 and LuaJIT)")
    a = ap.parse_args()
    pinned = S.load_corpus()["fork"]["commit"]
    for n, cap in enumerate(PHASES, 1):
        for path in [cap.MOON_SNAP, cap.ADV_SNAP] + ([cap.TPL_SNAP] if n == 4 else []) + (CORPUS_SNAPS if n == 2 else []):
            test_snapshot(cap, n, path, pinned)
        test_recipes(cap, cap.ADV_SNAP)
        run(cap, "--selftest")
        if not a.no_live:
            run(cap, "--check")
    print(f"{sum(results)}/{len(results)} passed")
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
