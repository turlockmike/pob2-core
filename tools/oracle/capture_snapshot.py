#!/usr/bin/env python3
"""capture_snapshot.py — capture CAP-12 §5 OracleSnapshot JSON (17-digit floats) from the quarantined LuaJIT oracle.

USAGE
  tools/oracle/capture_snapshot.py [--entry moonlaif] [--phase 0] [--corpus fixtures/corpus.json] [--out PATH]
  tools/oracle/capture_snapshot.py --check      re-capture live and compare with the stored snapshot (no write)
  tools/oracle/capture_snapshot.py --selftest   serializer/validator unit checks (no oracle needed)

Drives tools/oracle/lua/server.lua (17-digit mode) against vendor/PathOfBuilding-PoE2 at the pinned fork commit.
Each corpus query runs after a fresh `load` on one warm engine (v0 daemon semantics). Timing fields are moved to
the snapshot's `timing` section; `content_sha256` excludes capture_time/timing so identical oracle output
yields an identical hash. Overwriting a snapshot prints the drift against the previous capture (CAP-12 §11).
Exit: 0 ok, 1 drift (--check) or validation failure, 2 oracle/setup error.
"""
import argparse
import os
import sys

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, os.path.join(HERE, "python"))
from pob2core import REPO_ROOT, EngineError  # noqa: E402
from pob2core import snapshot as S  # noqa: E402


# @spec CAP-12#5, CAP-12#6.1
def stored_path(entry, phase, out):
    if out:
        return out if os.path.isabs(out) else os.path.join(REPO_ROOT, out)
    rel = entry.get("snapshots", {}).get(str(phase))
    if not rel:
        sys.exit(f"capture_snapshot: corpus entry {entry['id']} has no Phase {phase} snapshot path; pass --out")
    return os.path.join(REPO_ROOT, rel)


# @spec CAP-12#11
def core(snap):
    return {k: v for k, v in snap.items() if k not in S.VOLATILE_KEYS}


# @spec CAP-12#4, CAP-12#5
def selftest():
    fails = 0

    # @spec CAP-12#4
    def check(name, cond):
        nonlocal fails
        fails += not cond
        print(f"{'PASS' if cond else 'FAIL'} {name}")

    x = 575.60316666666677
    check("fmt_float gives 17 significant digits", S.fmt_float(x) == "575.60316666666677" and S.sig_digits(S.fmt_float(x)) == 17)
    check("fmt_float round-trips exactly", float(S.fmt_float(x)) == x and float(S.fmt_float(0.1)) == 0.1)
    t = S.dumps({"b": [1, 2.5, x], "a": {"z": None, "y": True}})
    check("dumps sorts keys", t.index('"a"') < t.index('"b"') and t.index('"y"') < t.index('"z"'))
    check("dumps output is canonical 17g", S.bad_float_literals(t) == [] and S.loads(t)["b"][2] == x)
    check("14-digit literal is flagged", S.bad_float_literals('{"v": 575.60316666667}') == ["575.60316666667"])
    check("-0 survives loads/dumps", S.dumps(S.loads("[-0]")) == "[\n  -0\n]\n")
    try:
        S.dumps({"v": float("nan")})
        check("non-finite float rejected", False)
    except ValueError:
        check("non-finite float rejected", True)
    snap = {"schema": "x", "capture_time": "t1", "timing": {"a": 1}, "v": 1.5}
    h1 = S.content_hash(snap)
    snap.update(capture_time="t2", timing={"a": 2})
    check("content hash ignores volatile fields", S.content_hash(snap) == h1)
    check("strip_timing drops ms keys", S.strip_timing({"load_ms": 1, "a": [{"ms": 2, "b": 3}]}) == {"a": [{"b": 3}]})
    check("query_rpc summary", [c["method"] for c in S.query_rpc({"command": "summary", "main": 4, "fulldps": [4]})]
          == ["set_main", "set_fulldps", "summary"])
    print(f"{'OK' if not fails else 'FAILED'}: {10 - fails}/10 passed")
    return 1 if fails else 0


# @spec CAP-12#11, CAP-12#4
def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog=__doc__.split("\n", 2)[2])
    ap.add_argument("--corpus", default=S.DEFAULT_CORPUS)
    ap.add_argument("--entry", default="moonlaif")
    ap.add_argument("--phase", type=int, default=0)
    ap.add_argument("--out", help="snapshot path (default: the corpus entry's snapshots[phase])")
    ap.add_argument("--check", action="store_true", help="capture live, compare with stored snapshot, write nothing")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()

    corpus = S.load_corpus(a.corpus)
    entry = S.corpus_entry(corpus, a.entry)
    pinned = corpus["fork"]["commit"]
    try:
        head = S.fork_commit()
    except Exception as ex:
        print(f"capture_snapshot: cannot read fork commit: {ex}", file=sys.stderr)
        return 2
    if head != pinned:
        print(f"capture_snapshot: parity.commit_mismatch: vendor/PathOfBuilding-PoE2 at {head}, corpus pins {pinned}",
              file=sys.stderr)
        return 2
    in_sha = S.sha256_file(os.path.join(REPO_ROOT, entry["input"]["path"]))
    if in_sha != entry["input"]["sha256"]:
        print(f"capture_snapshot: input {entry['input']['path']} sha256 {in_sha} != corpus {entry['input']['sha256']}",
              file=sys.stderr)
        return 2

    path = stored_path(entry, a.phase, a.out)
    try:
        snap = S.capture(entry, a.phase, corpus_path=a.corpus)
    except EngineError as ex:
        print(f"capture_snapshot: parity.oracle_error: {ex.code}: {ex}", file=sys.stderr)
        return 2
    text = S.dumps(snap)
    probs = S.validate(text, entry, a.phase)
    if probs:
        for p in probs:
            print(f"capture_snapshot: invalid capture: {p}", file=sys.stderr)
        return 1

    prev = S.loads(open(path).read()) if os.path.exists(path) else None
    drift = S.diff(core(prev), core(snap)) if prev else None
    rel = os.path.relpath(path, REPO_ROOT)
    n_float = len(S.float_literals(text))
    if a.check:
        if prev is None:
            print(f"capture_snapshot: no stored snapshot at {rel}", file=sys.stderr)
            return 1
        if drift:
            print(f"DRIFT {rel}: {len(drift)} difference(s) vs live oracle")
            for p, old, new in drift[:40]:
                print(f"  {p}: stored={old!r} live={new!r}")
            return 1
        print(f"STABLE {rel}: live oracle matches stored snapshot exactly "
              f"({len(snap['queries'])} queries, {n_float} floats, content_sha256 {snap['content_sha256'][:16]})")
        return 0

    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="ascii", newline="\n") as f:
        f.write(text)
    os.replace(tmp, path)
    if prev is None:
        status = "new"
    elif drift:
        status = f"DRIFT ({len(drift)} differences vs previous capture)"
        for p, old, new in drift[:40]:
            print(f"  {p}: previous={old!r} now={new!r}")
    else:
        status = "unchanged content"
    print(f"wrote {rel}: corpus_id={snap['corpus_id']} fork_commit={snap['fork_commit'][:12]} precision={snap['precision']} "
          f"queries={len(snap['queries'])} floats={n_float} content_sha256={snap['content_sha256'][:16]} [{status}] "
          f"oracle_wall_ms={snap['timing']['oracle_wall_ms']:.0f}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
