#!/usr/bin/env python3
"""test_phase6_oracle.py — verify the Phase 6 oracle snapshots (moonlaif Node Power / what-if / sweeps, p6_01..p6_04) load, are canonical 17-digit, pin the CAP-09 candidate anchors and red-team traps, and cover every Phase 6 oracle @spec anchor.

USAGE
  python3 -m unittest tools/oracle/test_phase6_oracle.py      offline checks of the stored snapshots
  PHASE6_LIVE=1 python3 -m unittest tools/oracle/test_phase6_oracle.py
                                                             also run the live `capture_phase6_oracle.py --check`
"""
import os
import re
import subprocess
import sys
import unittest

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase6_oracle as C  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

SPEC_RE = re.compile(r"@spec\s+(.*)")
ANCHOR_RE = re.compile(r"\b((?:CAP-\d+|README)#[0-9]+(?:\.[0-9]+)*)")
SOURCES = (C.PROBE_LUA, C.SERVER, os.path.join(HERE, "capture_phase6_oracle.py"))
_snap = {}


# @spec CAP-12#5
def snap(path):
    if path not in _snap:
        p = C.rel(path)
        _snap[path] = (open(p, encoding="ascii").read(), None) if os.path.exists(p) else (None, None)
        if _snap[path][0] is not None:
            _snap[path] = (_snap[path][0], S.loads(_snap[path][0]))
    return _snap[path]


# Every (where, unit) pair of the stored snapshots.
# @spec CAP-12#6.3
def units():
    t, m = snap(C.MOON_SNAP)
    if m:
        for uid, u in m["units"].items():
            yield f"moonlaif/{uid}", u
    t, a = snap(C.ADV_SNAP)
    if a:
        for bid, b in a["builds"].items():
            for uid, u in b["units"].items():
                yield f"{bid}/{uid}", u


# @spec CAP-12#6.3
def results_of(kind):
    for where, u in units():
        for op in u["unit"]["ops"]:
            if op["op"] == kind:
                yield f"{where}/{op['id']}", op, u["results"][op["id"]]


# @spec CAP-12#16.1
def spec_anchors(path):
    out = set()
    with open(path, encoding="utf-8") as f:
        for line in f:
            m = SPEC_RE.search(line)
            if m:
                out.update(ANCHOR_RE.findall(m.group(1)))
    return out


class Shape(unittest.TestCase):
    """Schema, pins, 17-digit canonical form and failure lists of the stored snapshots."""

    # @spec CAP-12#4, CAP-12#5, CAP-12#11
    def test_validates_clean(self):
        for path in (C.MOON_SNAP, C.ADV_SNAP):
            text, s = snap(path)
            if text is None:
                self.skipTest(f"{path} not captured")
            with self.subTest(path=path):
                self.assertEqual(C.validate(text), [])
                self.assertEqual((s["schema"], s["phase"], s["precision"]), ("pob2-oracle-phase6/1", 6, 17))
                self.assertEqual(s["oracle"]["phase6_probe_lua_sha256"], S.sha256_file(C.PROBE_LUA))
                self.assertEqual(s["oracle"]["phase6_server_lua_sha256"], S.sha256_file(C.SERVER))

    # @spec CAP-12#4, CAP-12#11
    def test_selftest_and_restart_cadence(self):
        self.assertEqual(C.RESTART_EVERY, 2)
        self.assertEqual(C.selftest(), 0)

    # @spec CAP-12#6.1, CAP-12#11
    def test_recipes_and_inputs(self):
        r = C.load_recipes()
        self.assertEqual([b["id"] for b in r["builds"]],
                         ["p6_01_radius_jewel_cache_key", "p6_02_dual_weapon_set_sweep",
                          "p6_03_item_rune_support_upgrades", "p6_04_allocated_refund_and_orphans"])
        _, a = snap(C.ADV_SNAP)
        if a:
            self.assertEqual(a["recipes"]["sha256"], S.sha256_file(C.rel(C.ADV_RECIPES)))
            for bid, b in a["builds"].items():
                self.assertEqual(b["input"]["sha256"], S.sha256_file(C.rel(b["input"]["path"])), bid)


class NodePower(unittest.TestCase):
    """CAP-09 §7 candidate selection, effect/cache keys, per-node value, path value and ranking."""

    # @spec CAP-09#7.1, CAP-09#7.2
    def test_moonlaif_candidate_anchor(self):
        _, m = snap(C.MOON_SNAP)
        if not m:
            self.skipTest("moonlaif not captured")
        c = m["units"]["g4_whatif"]["results"]["candidates"]
        self.assertEqual({k: c[k] for k in C.MOON_ANCHOR}, C.MOON_ANCHOR)
        self.assertEqual(len(c["rows"]), c["candidates"])
        self.assertEqual(sum(c["dist_histogram"].values()), c["candidates"])
        self.assertTrue(all(not r["alloc"] and r["dist"] < 1000 for r in c["rows"]))

    # @spec CAP-09#7.2, CAP-09#6.3, CAP-09#10
    def test_one_eval_per_cache_key_and_key_checks(self):
        n = 0
        for where, op, r in results_of("nodepower"):
            n += 1
            self.assertEqual(r["evals"], r["unique_cache_keys"], where)
            self.assertLessEqual(r["unique_keys"], r["unique_cache_keys"], where)
            self.assertTrue(all(k["same"] for k in r["key_checks"]), where)
            self.assertEqual(r["split_count"], len(r["split_keys"]), where)
            self.assertEqual(r["split_differs"], sum(s["differs"] for s in r["split_keys"]), where)
        self.assertGreater(n, 0)

    # @spec CAP-09#7.2
    def test_p6_01_radius_jewel_splits_differ(self):
        _, a = snap(C.ADV_SNAP)
        if not a:
            self.skipTest("adversarial not captured")
        r = a["builds"]["p6_01_radius_jewel_cache_key"]["units"]["spark"]["results"]["np_full"]
        self.assertGreaterEqual(r["split_differs"], 10)
        self.assertGreater(r["unique_cache_keys"], r["unique_keys"])

    # @spec CAP-09#7.5, CAP-09#8, CAP-09#7.3
    def test_tables_totally_ordered(self):
        for where, op, r in results_of("nodepower"):
            for stat, rows in r["tables"].items():
                keys = [(-x["value"], x["id"]) for x in rows]
                self.assertEqual(keys, sorted(keys), f"{where}/{stat}")
                self.assertEqual(len(rows), r["candidates"], f"{where}/{stat}")

    # @spec CAP-09#7.3, CAP-09#10
    def test_refund_rows_are_allocated_only(self):
        for where, op, r in results_of("nodepower"):
            if op.get("allocated") and op.get("max_depth") == 0:
                self.assertTrue(r["allocated"], where)
                self.assertGreater(r["candidates"], 0, where)

    # @spec CAP-09#7.4
    def test_path_power_kinds(self):
        n = 0
        for where, op, rows in results_of("path_power"):
            ids = [x["id"] for x in rows]
            self.assertEqual(ids, sorted(ids), where)
            for x in rows:
                n += 1
                if x["kind"] == "single":
                    self.assertEqual(x["values"], x["pathValues"], f"{where}/{x['id']}")
                    self.assertEqual(x["path"], [], f"{where}/{x['id']}")
                elif x["kind"] == "path":
                    self.assertFalse(x["alloc"])
                    self.assertGreater(x["dist"], 1)
                else:
                    self.assertTrue(x["alloc"])
                    self.assertGreater(len(x["path"]), 1)
        self.assertGreater(n, 0)


class WhatIf(unittest.TestCase):
    """CAP-09 §4-6 overlays, §9 sweeps, §11 diagnostics, §13 invariants."""

    # @spec CAP-09#6.1, CAP-09#4
    def test_delta_results_consistent(self):
        n = 0
        for where, op, rows in results_of("whatif_batch"):
            for row in rows:
                for stat, e in row["stats"].items():
                    n += 1
                    self.assertEqual(e["delta"], e["after"] - e["before"], f"{where}/{row['id']}/{stat}")
        self.assertGreater(n, 0)

    # @spec CAP-09#9, CAP-09#7.5
    def test_sweeps_ranked(self):
        n = 0
        for kind in ("anoint_sweep", "support_sweep", "config_sweep"):
            for where, op, r in results_of(kind):
                n += 1
                keys = [(-x["value"], str(x["id"])) for x in r["rows"]]
                self.assertEqual([k[0] for k in keys], sorted(k[0] for k in keys), where)
        self.assertGreater(n, 0)

    # @spec CAP-09#11, CAP-09#10
    def test_error_diagnostics(self):
        n = 0
        for where, op, r in results_of("errors"):
            for name, e in r.items():
                n += 1
                self.assertTrue(e["code"], f"{where}/{name}")
            self.assertEqual(r["unknown_stat"]["code"], "sweep.unknown_stat", where)
            self.assertEqual(r["remove_unallocated"]["code"], "overlay.invalid_edit", where)
        self.assertGreater(n, 0)

    # @spec CAP-09#13, CAP-12#16.1
    def test_invariants_pass(self):
        for where, op, r in results_of("invariants"):
            for name, v in r.items():
                self.assertTrue(v["ok"], f"{where}/{name}: {v.get('message')}")


class Coverage(unittest.TestCase):

    # @spec CAP-12#16.1, CAP-09#6.1, CAP-09#6.3, CAP-09#7.1, CAP-09#7.2, CAP-09#7.4, CAP-09#7.5, CAP-09#8, CAP-09#9, CAP-09#10, CAP-09#11
    def test_every_cited_anchor_is_tested(self):
        cited = set()
        for path in SOURCES:
            cited |= spec_anchors(path)
        mine = spec_anchors(os.path.realpath(__file__))
        self.assertEqual(sorted(cited - mine), [])

    # @spec CAP-12#11, CAP-12#16.1
    @unittest.skipUnless(os.environ.get("PHASE6_LIVE"), "set PHASE6_LIVE=1 to re-capture live (slow)")
    def test_live_check_stable(self):
        r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase6_oracle.py"), "--check"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, (r.stdout + r.stderr)[-1500:])


# Anchors exercised end to end by every captured unit (DeltaResult contracts, setup, overlays, CAP-12 pipeline).
# @spec CAP-09#4, CAP-09#5, CAP-09#13, CAP-12#4, CAP-12#5, CAP-12#6.1, CAP-12#6.2, CAP-12#6.3, CAP-12#6.4, CAP-12#11, CAP-12#16.1, CAP-07#6.5, CAP-04#10.3, CAP-04#10.5, CAP-04#10.6, CAP-05#10.1, CAP-06#4.2, CAP-10#6.4
class Contracts(unittest.TestCase):

    # @spec CAP-09#4, CAP-09#5, CAP-09#13, CAP-12#4, CAP-12#5, CAP-12#6.1, CAP-12#6.2, CAP-12#6.3, CAP-12#6.4, CAP-12#11, CAP-12#16.1, CAP-07#6.5, CAP-04#10.3, CAP-04#10.5, CAP-04#10.6, CAP-05#10.1, CAP-06#4.2, CAP-10#6.4
    def test_units_complete(self):
        for where, u in units():
            for k in ("setup", "labels", "params", "results", "unparsed"):
                self.assertIn(k, u, where)
            self.assertGreater(u["setup"]["base"]["AllDPS"]["before"], 0, where)
            if not where.startswith("moonlaif"):  # real character: unparsed Charm/Unique lines are expected
                self.assertEqual(u["unparsed"], [], where)


if __name__ == "__main__":
    unittest.main()
