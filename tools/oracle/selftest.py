#!/usr/bin/env python3
"""selftest.py — verify the quarantined LuaJIT oracle, the moonlaif corpus entry and its 17-digit Phase 0 snapshot.

USAGE
  tools/oracle/selftest.py                 full check (boots the oracle twice, ~40 s)
  tools/oracle/selftest.py --no-recapture  skip the live re-capture stability check (~25 s)
  tools/oracle/selftest.py --selftest      alias for the full check

Checks: repo-root path resolution from any cwd; fork pinned at the corpus commit; fixtures/corpus.json shape;
oracle boots cleanly in v0 (14-digit) mode and loads fixtures/moonlaif.char.json with Witch/Lich/97, 128 allocated
nodes, 10 socket groups; every socket group's minion/player numbers against fixtures/moonlaif.baseline.json;
v0 wire format unchanged and per-request 17-digit mode; fixtures/snapshots/moonlaif.phase0.oracle.json is
schema-clean, canonical, 17-digit, agrees with the baseline at 14 digits, and equals a fresh live capture exactly.
Exit 0 when every check passes, 1 otherwise.
"""
import argparse
import json
import math
import os
import sys

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, os.path.join(HERE, "python"))
import pob2core  # noqa: E402
from pob2core import Engine, EngineError  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

PINNED_COMMIT = "0a0f8e4ff27f58789e18c3bcd045407fd721a81c"
ROOT = pob2core.REPO_ROOT
CHAR = os.path.join(ROOT, "fixtures", "moonlaif.char.json")
BASELINE_PATH = os.path.join(ROOT, "fixtures", "moonlaif.baseline.json")
SNAP_PATH = os.path.join(ROOT, "fixtures", "snapshots", "moonlaif.phase0.oracle.json")
IL_GROUPS = {4: "Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer",
             8: "Metadata/Monsters/BogBodies/BogCorpseOneHandAxe"}
# Snapshot paths whose 17-digit value must print as the baseline's 14-digit LuaJIT literal (CAP-12 §6.4).
PINNED_14 = [
    ("summary.main5.fulldps5", ("player", "TotalDPS"), "575.60316666667"),
    ("summary.main5.fulldps5", ("player", "CombinedDPS"), "575.60316666667"),
    ("summary.main4.fulldps4", ("minion", "CombinedDPS"), "58965.523932533"),
    ("summary.main4.fulldps4", ("infernalLegionIgniteDPS",), "207688.32"),
    ("summary.main4.fulldps4", ("minion", "Life"), "81173"),
    ("summary.main8.fulldps8", ("minion", "CombinedDPS"), "22826.430764461"),
    ("summary.main8.fulldps8", ("minion", "TotalDotDPS"), "167.90651324278"),
    ("summary.main8.fulldps8", ("infernalLegionIgniteDPS",), "152753.664"),
    ("summary.main8.fulldps8", ("minion", "Life"), "38144"),
]

results = []


# @spec CAP-12#16.3
def check(name, cond, detail=""):
    results.append(bool(cond))
    print(f"{'PASS' if cond else 'FAIL'} {name}" + (f"  ({detail})" if detail and not cond else ""))
    return bool(cond)


# @spec README#5.5
def close(a, b, rel=1e-9):
    """README §5.5 `float` class; integer-valued baseline numbers must match exactly."""
    if not isinstance(a, (int, float)) or not isinstance(b, (int, float)):
        return False
    if isinstance(b, int):
        return a == b
    return abs(a - b) <= rel * max(1.0, abs(b))


# @spec CAP-12#4
def lua14(x):
    """LuaJIT tostring() spelling of a number (%.14g)."""
    return "%.14g" % x


# @spec CAP-12#6.4
def get(d, path):
    for k in path:
        d = d[k]
    return d


# ---------------------------------------------------------------- layout + corpus
# @spec CAP-12#4
def test_layout(corpus):
    check("ORACLE_DIR is <repo>/tools/oracle", pob2core.ORACLE_DIR == os.path.join(ROOT, "tools", "oracle"))
    check("LUA_DIR has server.lua and pob2core/init.lua",
          os.path.isfile(os.path.join(pob2core.LUA_DIR, "server.lua"))
          and os.path.isfile(os.path.join(pob2core.LUA_DIR, "pob2core", "init.lua")))
    check("DEFAULT_POB has src/HeadlessWrapper.lua",
          os.path.isfile(os.path.join(pob2core.DEFAULT_POB, "src", "HeadlessWrapper.lua")), pob2core.DEFAULT_POB)
    check("FIXTURES_DIR has moonlaif.char.json", os.path.isfile(os.path.join(pob2core.FIXTURES_DIR, "moonlaif.char.json")))
    head = S.fork_commit()
    check("vendor/PathOfBuilding-PoE2 at pinned commit 0a0f8e4", head == PINNED_COMMIT, head)
    check("corpus pins the same fork commit", corpus["fork"]["commit"] == PINNED_COMMIT)


# @spec CAP-12#5, CAP-12#6.1
def test_corpus(corpus):
    e = S.corpus_entry(corpus, "moonlaif")
    char = json.load(open(CHAR))["character"]
    check("corpus: moonlaif input path/format", e["input"]["path"] == "fixtures/moonlaif.char.json"
          and e["format"] == "ggg_json" and e["input"]["format"] == "ggg_json")
    check("corpus: input sha256 matches fixture", e["input"]["sha256"] == S.sha256_file(CHAR))
    check("corpus: game_version matches fixture metadata", e["game_version"] == char["metadata"]["version"],
          f'{e["game_version"]} vs {char["metadata"]["version"]}')
    check("corpus: tree_version 0_5, gating_phase 0", e["tree_version"] == "0_5" and e["gating_phase"] == 0)
    x = e["expected"]
    check("corpus: expected structural facts", (x["class"], x["ascendancy"], x["level"], x["allocated_nodes"],
                                                x["socket_groups"]) == ("Witch", "Lich", 97, 128, 10), x)
    ids = [q["id"] for q in e["queries"]["0"]]
    check("corpus: Phase 0 queries", ids == ["info", "groups", "summary.main4.fulldps4", "summary.main5.fulldps5",
                                             "summary.main8.fulldps8"], ids)
    check("corpus: Phase 0 snapshot path", e["snapshots"]["0"] == "fixtures/snapshots/moonlaif.phase0.oracle.json")
    return e


# ---------------------------------------------------------------- live oracle, v0 mode
# @spec CAP-12#4, CAP-12#6.3, CAP-12#6.4, CAP-12#16.3
def test_oracle(entry, base):
    os.chdir("/")  # path resolution must not depend on the caller's cwd
    try:
        eng = Engine()
    except EngineError as ex:
        check("oracle boots cleanly from repo root", False, f"{ex.code}: {ex}")
        return
    with eng as e:
        ping = e.call("ping")
        check("oracle boots cleanly from repo root (cwd=/)", ping.get("pong") is True, ping)
        check("v0 default wire precision is 14 digits", ping.get("float_digits") == 14, ping)
        info = e.call("load", json=open(CHAR).read())
        x = entry["expected"]
        check("load: Witch/Lich/97", (info["class"], info["ascendancy"], info["level"]) == (x["class"], x["ascendancy"], x["level"]), info)
        check("load: 128 allocated nodes", info["allocatedNodes"] == x["allocated_nodes"], info["allocatedNodes"])
        check("load: tree version 0_5", info["treeVersion"] == x["tree_version"], info["treeVersion"])
        groups = e.groups()
        check("groups: 10 socket groups", len(groups) == x["socket_groups"], len(groups))

        minions = base["minions"]
        player = {g["group"]: g for g in base["player_groups"]}
        seen, compared = set(), 0
        for g in range(1, len(groups) + 1):
            e.call("set_main", group=g)
            e.call("set_fulldps", groups=[g])
            s = e.summary()
            mt = s.get("minion", {}).get("type")
            if mt in minions:
                seen.add(mt)
                b = minions[mt]
                keys = sorted(k for k in b if k in s["minion"] and isinstance(b[k], (int, float)))
                bad = [f"{k}: {s['minion'][k]} vs {b[k]}" for k in keys if not close(s["minion"][k], b[k])]
                compared += len(keys)
                check(f"group {g} {mt.split('/')[-1]}: {len(keys)} minion stats == baseline", keys and not bad, "; ".join(bad))
            if g in IL_GROUPS:
                b = minions[IL_GROUPS[g]]
                check(f"group {g}: minion type {IL_GROUPS[g].split('/')[-1]}", mt == IL_GROUPS[g], mt)
                check(f"group {g}: Infernal Legion ignite == {b['IL_IgniteDPS']}",
                      close(s.get("infernalLegionIgniteDPS"), b["IL_IgniteDPS"]), s.get("infernalLegionIgniteDPS"))
            if g in player:
                pb = player[g]
                for k in ("TotalDPS", "CombinedDPS"):
                    check(f"group {g} ({pb['gems'][0]}): player {k} == {pb[k]}", close(s["player"].get(k), pb[k]), s["player"].get(k))
        check("all six baseline minion types reached", seen == set(minions), sorted(set(minions) - seen))
        check("minion stats compared >= 6 types x 16", compared >= 96, compared)

        # v0 wire format unchanged; per-request precision 17 on the same engine
        e.call("set_main", group=5)
        e.call("set_fulldps", groups=[5])
        r14 = e.raw('{"id":9001,"method":"summary"}')
        r17 = e.raw('{"id":9002,"method":"summary","precision":17}')
        check("v0 wire: Frost Bomb CombinedDPS spelled 575.60316666667", '"CombinedDPS":575.60316666667,' in r14, r14[:200])
        check("precision 17 request: spelled 575.60316666666677", '"CombinedDPS":575.60316666666677,' in r17, r17[:200])
        v17 = S.loads(r17)["result"]["player"]["CombinedDPS"]
        check("17-digit value prints as the 14-digit v0 literal", lua14(v17) == "575.60316666667", lua14(v17))
        check("precision 17 response is canonical 17g", S.bad_float_literals(r17) == [], S.bad_float_literals(r17)[:3])
        bad = S.loads(e.raw('{"id":9003,"method":"ping","precision":15}'))
        check("bad precision rejected", bad.get("error", {}).get("code") == "bad_args", bad)
        try:
            e.call("nope")
            check("unknown method still errors no_method", False)
        except EngineError as ex:
            check("unknown method still errors no_method", ex.code == "no_method")
    os.chdir(ROOT)


# ---------------------------------------------------------------- snapshot file
# @spec CAP-12#4, CAP-12#5, CAP-12#11, CAP-12#6.4
def test_snapshot(entry, recapture):
    if not check("snapshot file exists", os.path.isfile(SNAP_PATH), SNAP_PATH):
        return
    text = open(SNAP_PATH, encoding="ascii").read()
    probs = S.validate(text, entry, 0)
    check("snapshot: schema-clean, canonical, content hash valid", probs == [], "; ".join(probs))
    snap = S.loads(text)
    check("snapshot: corpus_id moonlaif", snap["corpus_id"] == "moonlaif")
    check("snapshot: fork_commit == oracle_commit == pinned", snap["fork_commit"] == snap["oracle_commit"] == PINNED_COMMIT)
    check("snapshot: precision 17", snap["precision"] == 17 and snap["oracle"]["float_digits"] == 17)
    lits = S.float_literals(text)
    n17 = sum(S.sig_digits(s) == 17 for s in lits)
    check("snapshot: every float literal is canonical %.17g", lits and not S.bad_float_literals(text), S.bad_float_literals(text)[:3])
    check("snapshot: carries 17-significant-digit literals", n17 >= 10, f"{n17} of {len(lits)}")
    q = {r["id"]: r for r in snap["queries"]}
    check("snapshot: info Witch/Lich/97/128", (lambda i: (i["class"], i["ascendancy"], i["level"], i["allocatedNodes"])
                                              == ("Witch", "Lich", 97, 128))(q["info"]["outputs"]))
    check("snapshot: groups has 10 entries", len(q["groups"]["outputs"]) == 10)
    for qid, path, lit in PINNED_14:
        v = get(q[qid]["outputs"], path)
        check(f"snapshot: {qid} {'.'.join(path)} = {v!r} prints as baseline {lit}", lua14(v) == lit, lua14(v))
    check("snapshot: no timing keys in outputs", "load_ms" not in text.split('"timing"')[0] and '"_ms"' not in text)
    d = snap["oracle_diagnostics"]
    check("snapshot: 14 unresolved tree nodes at boot, none allocated",
          d["unresolved_tree_nodes_count"] == entry["expected"]["unresolved_tree_nodes_at_boot"]
          and d["unresolved_tree_nodes_allocated"] == [], (d["unresolved_tree_nodes_count"], d["unresolved_tree_nodes_allocated"]))

    # fault injection: a 14-digit legacy literal and a content edit must both be caught
    bad = text.replace("575.60316666666677", "575.60316666667", 1)
    bp = S.validate(bad, entry, 0)
    check("fault: 14-digit literal fails precision_too_low", any("precision_too_low" in p for p in bp), bp)
    check("fault: edited value fails content hash", any("content_sha256" in p for p in bp), bp)

    if recapture:
        live = S.capture(entry, 0)
        drift = S.diff({k: v for k, v in snap.items() if k not in S.VOLATILE_KEYS},
                       {k: v for k, v in live.items() if k not in S.VOLATILE_KEYS})
        check("snapshot == fresh live capture, bit-exact (oracle stable)", not drift,
              "; ".join(f"{p}: {a!r} vs {b!r}" for p, a, b in drift[:5]))
        check("live capture content_sha256 matches stored", live["content_sha256"] == snap["content_sha256"])


# @spec CAP-12#16.3
def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog=__doc__.split("\n", 2)[2])
    ap.add_argument("--no-recapture", action="store_true", help="skip the live re-capture stability check")
    ap.add_argument("--selftest", action="store_true", help="run the full check (same as no flags)")
    a = ap.parse_args()
    corpus = S.load_corpus()
    base = json.load(open(BASELINE_PATH))
    test_layout(corpus)
    entry = test_corpus(corpus)
    test_oracle(entry, base)
    test_snapshot(entry, not a.no_recapture)
    n, ok = len(results), sum(results)
    print(f"\n{ok}/{n} passed" + ("" if ok == n else f", {n - ok} FAILED"))
    return 0 if ok == n else 1


if __name__ == "__main__":
    sys.exit(main())
