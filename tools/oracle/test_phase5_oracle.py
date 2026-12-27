#!/usr/bin/env python3
"""test_phase5_oracle.py — verify the Phase 5 oracle snapshots (moonlaif Full DPS / EHP / breakdowns, p5_01..p5_07) load, are canonical 17-digit, pin the moonlaif Full DPS and EHP anchors and the red-team traps, and cover every Phase 5 oracle @spec anchor.

USAGE
  python3 -m unittest tools/oracle/test_phase5_oracle.py      offline checks of the two stored snapshots
  PHASE5_LIVE=1 python3 -m unittest tools/oracle/test_phase5_oracle.py
                                                             also run the live `capture_phase5_oracle.py --check`
"""
import math
import os
import re
import subprocess
import sys
import unittest

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase2_oracle as C2  # noqa: E402
import capture_phase5_oracle as C  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

PATHS = (C.MOON_SNAP, C.ADV_SNAP)
ADV_IDS = ["p5_01_fulldps_player_ailments", "p5_02_fulldps_minions_il_weaponsets", "p5_03_ehp_armour_evasion_block_deflect",
           "p5_04_ehp_es_ci_mom_eb_spectre", "p5_05_ehp_edge_cases", "p5_06_breakdowns_multi_source",
           "p5_07_ci_enemy_crit_ailment_degen"]
LIVE_TESTS = ["test_breakdown_invariants", "test_ehp_invariants", "test_fulldps_best_of_invariants",
              "test_fulldps_direct_invariants"]
TYPES = ("Physical", "Fire", "Cold", "Lightning", "Chaos")
BEST_ROWS = {"IgniteDPS": "Best Ignite DPS", "BleedDPS": "Best Bleed DPS", "PoisonDPS": "Best Poison DPS"}
SPEC_RE = re.compile(r"@spec\s+(.*)")
ANCHOR_RE = re.compile(r"\b((?:CAP-\d+|README)#[0-9]+(?:\.[0-9]+)*)")
SOURCES = (C.PROBE_LUA, C.SERVER, os.path.join(HERE, "capture_phase5_oracle.py"))

_text, _snap = {}, {}


# @spec CAP-12#5
def text_of(path):
    if path not in _text:
        with open(C.rel(path), encoding="ascii") as f:
            _text[path] = f.read()
    return _text[path]


# @spec CAP-12#5
def snap(path):
    if path not in _snap:
        _snap[path] = S.loads(text_of(path))
    return _snap[path]


# @spec CAP-12#6.3
def moon(variant):
    return snap(C.MOON_SNAP)["variants"][variant]["evaluation"]


# @spec CAP-12#6.3
def adv(build, variant):
    return snap(C.ADV_SNAP)["builds"][build]["variants"][variant]["evaluation"]


# @spec CAP-12#6.3
def variants_of(build):
    return snap(C.ADV_SNAP)["builds"][build]["variant_order"]


# Every (where, evaluation) pair of both snapshots.
# @spec CAP-12#6.3
def evaluations():
    for vid, v in snap(C.MOON_SNAP)["variants"].items():
        yield f"moonlaif/{vid}", v["evaluation"]
    for bid, b in snap(C.ADV_SNAP)["builds"].items():
        for vid, v in b["variants"].items():
            yield f"{bid}/{vid}", v["evaluation"]


# @spec CAP-12#4
def close(a, b, rel=1e-12):
    return a == b or abs(a - b) <= rel * max(abs(a), abs(b), 1)


# @spec CAP-12#16.1
def spec_anchors(path):
    out = set()
    with open(path, encoding="utf-8") as f:
        for line in f:
            m = SPEC_RE.search(line)
            if m:
                out.update(ANCHOR_RE.findall(m.group(1)))
    return out


# ---------------------------------------------------------------- shape / precision / determinism
class SnapshotShape(unittest.TestCase):
    """Schema, pins, 17-digit precision and canonical (deterministically sorted) form of both files."""

    # @spec CAP-12#4, CAP-12#5, CAP-12#11
    def test_validates_clean(self):
        for path in PATHS:
            with self.subTest(path=path):
                self.assertEqual(C.validate(text_of(path)), [])

    # @spec CAP-12#4, CAP-12#5
    def test_schema_phase_kind(self):
        for path, kind in zip(PATHS, ("moonlaif", "adversarial")):
            s = snap(path)
            with self.subTest(path=path):
                self.assertEqual((s["schema"], s["phase"], s["kind"], s["precision"]), ("pob2-oracle-phase5/1", 5, kind, 17))
                self.assertEqual(s["oracle"]["float_digits"], 17)
                self.assertIsNone(s["pack_hash"])

    # @spec CAP-12#4, CAP-12#5, CAP-12#11
    def test_pins(self):
        pinned = S.load_corpus()["fork"]["commit"]
        lua = C.pob2core.LUA_DIR
        want = {"phase5_server_lua_sha256": S.sha256_file(C.SERVER), "phase5_probe_lua_sha256": S.sha256_file(C.PROBE_LUA),
                "phase4_probe_lua_sha256": S.sha256_file(C.PROBE4_LUA), "phase2_probe_lua_sha256": S.sha256_file(C.PROBE2_LUA),
                "phase1_probe_lua_sha256": S.sha256_file(C.PROBE1_LUA),
                "init_lua_sha256": S.sha256_file(os.path.join(lua, "pob2core", "init.lua"))}
        for path in PATHS:
            s = snap(path)
            with self.subTest(path=path):
                self.assertEqual((s["fork_commit"], s["oracle_commit"]), (pinned, pinned))
                self.assertEqual({k: s["oracle"][k] for k in want}, want)
                self.assertEqual(S.content_hash(s), s["content_sha256"])
        self.assertEqual(snap(C.MOON_SNAP)["input"]["sha256"], S.sha256_file(C.rel(C.MOON_INPUT)))
        a = snap(C.ADV_SNAP)
        self.assertEqual(a["recipes"]["sha256"], S.sha256_file(C.rel(C.ADV_RECIPES)))
        for bid in ADV_IDS:
            inp = a["builds"][bid]["input"]
            with self.subTest(build=bid):
                self.assertEqual(inp["sha256"], S.sha256_file(C.rel(inp["path"])))

    # @spec CAP-12#4, CAP-12#5
    def test_17_digit_precision(self):
        for path in PATHS:
            text = text_of(path)
            with self.subTest(path=path):
                self.assertEqual(S.bad_float_literals(text), [])
                self.assertGreater(sum(S.sig_digits(x) == 17 for x in S.float_literals(text)), 100)

    # @spec CAP-12#5, CAP-12#11, CAP-08#6.7
    def test_deterministic_sorting(self):
        for where, e in evaluations():
            self.assertEqual(e["defence"]["estimation_keys"], sorted(e["defence"]["estimation_keys"]), where)
            for bid, b in e["breakdowns"].items():
                for q in b["queries"]:
                    for bucket, rows in q["rows"].items():
                        keys = [(r["name"], r.get("source") or "") for r in rows]
                        self.assertEqual(keys, sorted(keys, key=lambda k: k), f"{where}/{bid}/{q['label']}/{bucket}")
                        tops = [abs(t["value"]) for t in q["top_sources"][bucket]]
                        self.assertEqual(tops, sorted(tops, reverse=True), f"{where}/{bid}/{q['label']}/{bucket}")

    # @spec CAP-12#11, CAP-12#4
    def test_restart_cadence(self):
        self.assertEqual(C.RESTART_EVERY, 2)
        self.assertGreaterEqual(snap(C.MOON_SNAP)["timing"]["oracle_processes"], 2)
        self.assertGreaterEqual(snap(C.ADV_SNAP)["timing"]["oracle_processes"], 3)

    # @spec CAP-12#16.1, CAP-08#10.4, CAP-08#6.6, CAP-08#6.5
    def test_live_invariants_pass(self):
        for where, e in evaluations():
            self.assertEqual(sorted(e["invariants"]), LIVE_TESTS, where)
            for name, r in e["invariants"].items():
                self.assertTrue(r["ok"], f"{where}: {name}: {r.get('message')}")


# ---------------------------------------------------------------- moonlaif
class Moonlaif(unittest.TestCase):
    """CAP-08 §7 / §10.4 moonlaif anchors: Full DPS {4, 8} best-of ignite, Full DPS all, EHP + max hit per preset."""

    # @spec CAP-08#10.4, CAP-08#7, CAP-08#6.6, CAP-07#6.5
    def test_fulldps_il_pair_best_of_not_sum(self):
        for vid in C.PRESET_VARIANTS:
            f = moon(vid["id"])["fulldps"]["il_4_8"]
            with self.subTest(variant=vid["id"]):
                self.assertEqual(f["groups"], [4, 8])
                per = {p["group"]: p["summary"] for p in f["per_group"]}
                # IL ignite scales with each preset's enemy profile; saved == pinnacle (moonlaif saves Pinnacle).
                self.assertEqual((per[4]["IgniteDPS"], per[8]["IgniteDPS"]), MOON_IL_IGNITE[vid["id"]])
                self.assertEqual(f["summary"]["IgniteDPS"], per[4]["IgniteDPS"])
                self.assertEqual(f["best"]["IgniteDPS"]["source"], "Spectre: Gargantuan Wasp (Infernal Legion)")
                self.assertLess(f["summary"]["IgniteDPS"], per[4]["IgniteDPS"] + per[8]["IgniteDPS"])
                hits = sum(r["dps"] * r["count"] for r in f["skills"] if not r["rollup"])
                self.assertTrue(close(f["FullDPS"], hits + f["summary"]["TotalDotDPS"]))
                self.assertEqual(f["FullDotDPS"], f["summary"]["TotalDotDPS"])

    # @spec CAP-08#10.4, CAP-12#6.4
    def test_saved_anchor_numbers(self):
        f = moon("saved")["fulldps"]
        self.assertEqual(f["il_4_8"]["FullDPS"], MOON_FULLDPS_4_8)
        self.assertEqual(f["all"]["FullDPS"], MOON_FULLDPS_ALL)
        self.assertEqual(f["il_4_8"]["FullDotDPS"], 207688.31999999998)

    # @spec CAP-08#6.6, CAP-08#10.4
    def test_fulldps_all_members(self):
        f = moon("saved")["fulldps"]["all"]
        self.assertEqual(f["groups"], list(range(1, 11)))
        names = {r["name"] for r in f["skills"] if not r["rollup"]}
        for n in ("Frost Bomb", "Spectre: Gargantuan Wasp", "Spectre: Bogfelled Commoner", "Skeletal Warrior Minion",
                  "Skeletal Storm Mage Minion", "Skeletal Reaver Minion"):
            self.assertIn(n, names)
        frost = [r for r in f["skills"] if r["name"] == "Frost Bomb"][0]
        self.assertAlmostEqual(frost["dps"], 575.60316666667, places=8)
        self.assertEqual([r["name"] for r in f["skills"] if r["rollup"]], ["Best Ignite DPS"])

    # @spec CAP-08#10.4, CAP-08#6.5, CAP-10#6.4
    def test_ehp_and_max_hit_anchor_numbers(self):
        for vid, want in MOON_EHP.items():
            n = moon(vid)["defence"]["named"]
            with self.subTest(variant=vid):
                self.assertEqual(n["TotalEHP"], want[0])
                self.assertEqual(tuple(n[f"{t}MaximumHitTaken"] for t in TYPES), want[1:])
        self.assertEqual(snap(C.MOON_SNAP)["anchor_failures"], [])

    # @spec CAP-08#6.5, CAP-10#6.4
    def test_presets_change_the_hit_profile(self):
        prof = {v: moon(v)["defence"]["enemy"]["enemyIsBoss"] for v in ("mapping", "pinnacle", "uber")}
        self.assertEqual({v: p["input"] for v, p in prof.items()}, {"mapping": "None", "pinnacle": "Pinnacle", "uber": "Uber"})
        ehp = [moon(v)["defence"]["named"]["TotalEHP"] for v in ("mapping", "pinnacle", "uber")]
        self.assertEqual(len(set(ehp)), 3)
        self.assertGreater(ehp[0], ehp[2])

    # @spec CAP-08#10.7, CAP-08#6.7, CAP-03#5, CAP-03#11.2
    def test_breakdown_anchors(self):
        b = moon("saved")["breakdowns"]
        self.assertEqual(sorted(b), ["EnergyShield", "IgniteDPS_g4_IL", "Life", "Spirit", "TotalDPS_g5"])
        life = b["Life"]
        self.assertEqual((life["output"], life["formula"]["value"]), (1747, 1747))
        q = life["queries"][0]
        self.assertEqual(q["sums"]["BASE"], sum(r["value"] for r in q["rows"]["BASE"]))
        self.assertEqual(q["sums"]["INC"], sum(r["value"] for r in q["rows"]["INC"]))
        self.assertIn("Base", " ".join(t["source"] for t in q["top_sources"]["BASE"]) + " ".join(q["source_kinds"]["BASE"]))
        self.assertEqual(b["Spirit"]["output"], 451)
        self.assertEqual(b["TotalDPS_g5"]["skill"], "FrostBombPlayer")
        self.assertAlmostEqual(b["TotalDPS_g5"]["output"], 575.60316666667, places=8)
        il = b["IgniteDPS_g4_IL"]
        self.assertEqual((il["skill"], il["cfg_source"]), ("InfernalLegion", "igniteCfg"))
        self.assertAlmostEqual(il["output"], 207688.32, places=6)
        for bid, x in b.items():
            for q in x["queries"]:
                self.assertEqual(q["row_sums"]["MORE"], q["sums"]["MORE"], f"{bid}/{q['label']}")


# ---------------------------------------------------------------- adversarial
class Adversarial(unittest.TestCase):

    # @spec CAP-12#6.1, CAP-12#6.2, CAP-12#11
    def test_inputs_and_recipes(self):
        a = snap(C.ADV_SNAP)
        self.assertEqual(a["build_order"], ADV_IDS)
        recipes = C.load_recipes()
        for b in recipes["builds"]:
            body = a["builds"][b["id"]]
            with self.subTest(build=b["id"]):
                self.assertEqual(body["recipe_sha256"], C2.recipe_hash(b))
                self.assertTrue(os.path.exists(C.rel(body["input"]["path"][:-4] + ".construct.json")))
                self.assertEqual(body["variant_order"][:4], ["saved", "mapping", "pinnacle", "uber"])
                for vid, v in body["variants"].items():
                    self.assertEqual(v["unparsed"], [], f"{b['id']}/{vid}")
        self.assertEqual(a["unparsed_failures"], [])

    # @spec CAP-08#6.6, CAP-08#6.4, CAP-08#10.4
    def test_p5_01_best_of_ailments(self):
        b = "p5_01_fulldps_player_ailments"
        for vid in variants_of(b):
            e = adv(b, vid)
            for fid, f in e["fulldps"].items():
                for key in ("IgniteDPS", "BleedDPS", "PoisonDPS"):
                    cand = [p["summary"][key] for p in f["per_group"]]
                    with self.subTest(variant=vid, fulldps=fid, key=key):
                        self.assertEqual(f["summary"][key], max(cand + [0]))
                        if sum(c > 0 for c in cand) >= 2:
                            self.assertLess(f["summary"][key], sum(cand))
        ign = adv(b, "saved")["fulldps"]["ignites"]
        self.assertEqual(sum(p["summary"]["IgniteDPS"] > 0 for p in ign["per_group"]), 2)
        bl = adv(b, "saved")["fulldps"]["bleeds"]
        self.assertEqual(sum(p["summary"]["BleedDPS"] > 0 for p in bl["per_group"]), 2)

    # @spec CAP-08#6.6, CAP-08#7
    def test_p5_01_counts_dot_scale_and_cull(self):
        b = "p5_01_fulldps_player_ailments"
        f = adv(b, "saved")["fulldps"]["all"]
        rows = {r["name"]: r for r in f["skills"] if not r["rollup"]}
        self.assertEqual(rows["Fireball"]["count"], 2)
        con = adv(b, "saved")["fulldps"]["contagion_only"]
        self.assertGreater(con["summary"]["FullDoTComponentDPS"], 0)
        # DotCanStack is never set in this fork: dotScale is 1 even at count 3, so the DoT is not tripled.
        self.assertEqual(con["summary"]["FullDoTComponentDPS"], con["per_group"][0]["summary"]["FullDoTComponentDPS"])
        cull = [p["summary"]["CullMultiplier"] for p in f["per_group"]]
        self.assertEqual(f["summary"]["CullMultiplier"], max(cull))
        self.assertGreater(f["summary"]["CullMultiplier"], 1)
        # Impale is a legacy PoE1 ailment in this fork: CalcOffence zeroes ImpaleChance every pass, so the Impale
        # support never sets skillFlags.impale and ImpaleDPS is 0 for every member and every roll-up.
        for vid in variants_of(b):
            for fid, fd in adv(b, vid)["fulldps"].items():
                self.assertEqual(fd["summary"]["ImpaleDPS"], 0, f"{vid}/{fid}")
                self.assertEqual([p["summary"]["ImpaleDPS"] for p in fd["per_group"]], [0] * len(fd["per_group"]))

    # @spec CAP-08#6.6, CAP-08#6.4
    def test_p5_01_poison_stacking_variant(self):
        b = "p5_01_fulldps_player_ailments"
        on = adv(b, "saved")["fulldps"]["all"]["summary"]["PoisonDPS"]
        off = adv(b, "no_poison_stacking")["fulldps"]["all"]["summary"]["PoisonDPS"]
        self.assertGreater(on, off)

    # @spec CAP-08#6.6, CAP-07#6.5, CAP-07#6.6
    def test_p5_02_il_and_weapon_sets(self):
        b = "p5_02_fulldps_minions_il_weaponsets"
        for vid in variants_of(b):
            e = adv(b, vid)
            pair = e["fulldps"]["il_pair"]
            ign = {p["label"]: p["summary"]["IgniteDPS"] for p in pair["per_group"]}
            with self.subTest(variant=vid):
                self.assertTrue(all(v > 0 for v in ign.values()), ign)
                self.assertEqual(pair["summary"]["IgniteDPS"], max(ign.values()))
                self.assertTrue(pair["best"]["IgniteDPS"]["source"].endswith(" (Infernal Legion)"))
                s2 = e["fulldps"]["set2_only"]
                self.assertGreater(s2["FullDPS"], 0)
                names = {r["name"] for r in s2["skills"]}
                self.assertIn("Spark", names)
        self.assertEqual(adv(b, "saved")["weaponSet"], 1)
        self.assertEqual(adv(b, "main_set2")["weaponSet"], 2)
        self.assertEqual(adv(b, "saved")["fulldps"]["set2_only"]["FullDPS"],
                         adv(b, "main_set2")["fulldps"]["set2_only"]["FullDPS"])

    # @spec CAP-08#6.5, CAP-10#6.4, CAP-08#10.4
    def test_p5_03_presets_and_layers(self):
        b = "p5_03_ehp_armour_evasion_block_deflect"
        n = {v: adv(b, v)["defence"]["named"] for v in variants_of(b)}
        self.assertGreater(n["saved"]["BlockChance"], 0)
        self.assertGreater(n["saved"]["DeflectChance"], 0)
        self.assertGreater(n["saved"]["Armour"], 0)
        self.assertGreater(n["saved"]["Evasion"], 0)
        ehp = [n[v]["TotalEHP"] for v in ("mapping", "boss", "pinnacle", "uber")]
        self.assertEqual(len(set(ehp)), 4)
        pens = {v: adv(b, v)["defence"]["enemy"]["enemyFirePen"]["placeholder"] for v in ("pinnacle", "uber")}
        # Data.lua: pinnacleBossPen = 15 / 5, uberBossPen = 40 / 5 (PoE2 divides the PoE1 penetration by 5).
        self.assertEqual({v: float(p) for v, p in pens.items()}, {"pinnacle": 3.0, "uber": 8.0})
        self.assertNotEqual(n["uber_melee"]["TotalEHP"], n["uber"]["TotalEHP"])
        for v in variants_of(b):
            self.assertLessEqual(n[v]["PhysicalDamageReduction"], 90)

    # @spec CAP-08#6.5, CAP-07#6.6
    def test_p5_04_ci_mom_eb_sharing(self):
        b = "p5_04_ehp_es_ci_mom_eb_spectre"
        d = adv(b, "saved")["defence"]
        n = d["named"]
        self.assertEqual(n["Life"], 1)
        self.assertIs(n["ChaosInoculation"], True)
        # CI = chaos immunity: PoB's max-hit loop stores math.huge, serialized as absent (never a finite number).
        self.assertIn("ChaosMaximumHitTaken", d["absent"])
        self.assertIsNone(d["maximum_hit"]["Chaos"])
        self.assertNotIn("ChaosMaximumHitTaken", n)
        # PoE2 Eldritch Battery "converts all energy shield to mana": ES lands in the mana pool, not in EnergyShield.
        self.assertEqual(n["EnergyShield"], 0)
        self.assertGreater(n["Mana"], 1000)
        self.assertEqual(n["sharedMindOverMatter"], 100)
        self.assertGreater(adv(b, "saved")["defence"]["estimation"].get("TotalSpectreLife", 0), 0)
        for v in ("saved", "uber"):
            other = "no_sharing" if v == "saved" else "uber_no_sharing"
            self.assertGreater(adv(b, v)["defence"]["named"]["PhysicalTotalHitPool"],
                               adv(b, other)["defence"]["named"]["PhysicalTotalHitPool"])

    # @spec CAP-08#6.5, CAP-08#7, CAP-08#8
    def test_p5_05_edge_cases(self):
        b = "p5_05_ehp_edge_cases"
        n = adv(b, "saved")["defence"]["named"]
        for t in ("Fire", "Cold", "Lightning"):
            self.assertEqual(n[f"{t}Resist"], 90)
        # CalcDefence clamps output.Armour = m_max(round(Armour), 0): the -2000 armour line floors at 0, while the
        # variants without it keep the gear's positive armour.
        self.assertEqual(n["Armour"], 0)
        self.assertGreater(adv(b, "colossal_life")["defence"]["named"]["Armour"], 0)
        self.assertEqual(n["EffectiveMovementSpeedMod"], round(n["MovementSpeedMod"] * n["ActionSpeedMod"], 3))
        self.assertLess(n["ActionSpeedMod"], 1)
        big = adv(b, "colossal_life")["defence"]["named"]
        self.assertGreater(big["Life"], 5000000)
        self.assertTrue(all(math.isfinite(big[f"{t}MaximumHitTaken"]) for t in TYPES))
        self.assertLessEqual(big["PhysicalMaximumHitTaken"], adv(b, "colossal_life")["defence"]["ehpMisc"]["ehpCalcMaxDamage"])
        self.assertGreater(adv(b, "positive_armour_fast")["defence"]["named"]["Armour"], 0)

    # @spec CAP-08#10.7, CAP-08#6.7, CAP-03#5
    def test_p5_06_multi_source_breakdowns(self):
        b = "p5_06_breakdowns_multi_source"
        bd = adv(b, "saved")["breakdowns"]
        self.assertEqual(sorted(bd), ["CombinedDPS", "EnergyShield", "IgniteDPS", "Life", "Spirit"])
        life = bd["Life"]
        self.assertEqual(life["formula"]["value"], life["output"])
        kinds = set(life["queries"][0]["source_kinds"]["BASE"]) | set(life["queries"][0]["source_kinds"]["INC"])
        self.assertTrue({"Base", "Tree", "Item"} <= kinds, kinds)
        self.assertNotEqual(life["queries"][0]["sums"]["MORE"], 1)
        self.assertEqual(bd["IgniteDPS"]["cfg_source"], "igniteCfg")
        self.assertGreater(bd["IgniteDPS"]["output"], 0)
        self.assertGreater(bd["CombinedDPS"]["output"], 0)
        no = adv(b, "no_custom")["breakdowns"]["Life"]
        self.assertLess(no["output"], life["output"])


# ---------------------------------------------------------------- tooling / traceability
class Tooling(unittest.TestCase):

    # @spec CAP-12#11, CAP-12#4
    def test_capture_selftest(self):
        r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase5_oracle.py"), "--selftest"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout[-800:])
        self.assertIn("OK:", r.stdout)

    # @spec CAP-12#16.1, CAP-12#11
    def test_spec_anchor_coverage(self):
        cited = set()
        for path in SOURCES:
            cited |= spec_anchors(path)
        mine = spec_anchors(os.path.realpath(__file__))
        for a in ("CAP-08#6.5", "CAP-08#6.6", "CAP-08#6.7", "CAP-08#7", "CAP-08#10.4", "CAP-08#10.7", "CAP-12#4"):
            self.assertIn(a, mine)
        self.assertEqual(sorted(cited - mine), [])

    # @spec CAP-12#11, CAP-12#16.1
    @unittest.skipUnless(os.environ.get("PHASE5_LIVE"), "set PHASE5_LIVE=1 to re-capture live (slow)")
    def test_live_check_stable(self):
        r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase5_oracle.py"), "--check"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, (r.stdout + r.stderr)[-1500:])
        self.assertEqual(r.stdout.count("STABLE"), 2, r.stdout[-1500:])


# Contract / pipeline anchors exercised end to end by every evaluation record.
# @spec CAP-08#4, CAP-08#6.2, CAP-08#6.3, CAP-08#8, CAP-08#10.6, CAP-12#6.4
class Contracts(unittest.TestCase):

    # @spec CAP-08#4, CAP-08#6.2, CAP-08#6.3, CAP-08#8, CAP-08#10.6, CAP-12#6.4
    def test_evaluation_records_complete(self):
        for where, e in evaluations():
            for k in ("main", "weaponSet", "labels", "saved_fulldps", "defence", "fulldps", "breakdowns", "invariants"):
                self.assertIn(k, e, where)
            d = e["defence"]
            self.assertEqual(d["twin_mismatch"], [], where)
            self.assertGreater(len(d["estimation_keys"]), 50, where)
            self.assertEqual(d["named"]["TotalEHP"], d["named"]["TotalNumberOfHits"] * d["named"]["totalEnemyDamageIn"], where)
            for fid, f in e["fulldps"].items():
                self.assertTrue(f["direct_skills_match"], f"{where}/{fid}")
                self.assertEqual(f["FullDPS"], f["summary"]["FullDPS"], f"{where}/{fid}")
                self.assertEqual(len(f["per_group"]), len(f["groups"]), f"{where}/{fid}")
            for bid, b in e["breakdowns"].items():
                self.assertTrue(b["queries"], f"{where}/{bid}")
                for q in b["queries"]:
                    self.assertEqual(sorted(q["rows"]), sorted(C_BUCKETS), f"{where}/{bid}")


C_BUCKETS = ("BASE", "INC", "MORE", "OVERRIDE", "FLAG")
# Pinned after capture (CAP-08 §10.4): moonlaif saved Full DPS {4, 8} / all, and TotalEHP + per-type max hit.
MOON_FULLDPS_4_8 = 289312.36818375153
MOON_FULLDPS_ALL = 350997.65372848033
# variant: (TotalEHP, Physical, Fire, Cold, Lightning, Chaos MaximumHitTaken)
MOON_EHP = {
    "saved": (30655.75203249933, 13987, 49954, 49954, 49954, 31468),
    "mapping": (31930.131986817232, 13987, 55948, 55948, 55948, 31468),
    "pinnacle": (30655.75203249933, 13987, 49954, 49954, 49954, 31468),
    "uber": (28597.125963915645, 13987, 42385, 42385, 42385, 31468),
}
# variant: (group 4, group 8) Infernal Legion IgniteDPS in Full DPS {4, 8}
MOON_IL_IGNITE = {
    "saved": (207688.31999999998, 152753.664),
    "mapping": (417849.12, 307325.824),
    "pinnacle": (207688.31999999998, 152753.664),
    "uber": (62306.496, 45826.099200000004),
}

if __name__ == "__main__":
    unittest.main()
