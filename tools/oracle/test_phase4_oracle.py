#!/usr/bin/env python3
"""test_phase4_oracle.py — verify the Phase 4 oracle snapshots (moonlaif minions, p4_01..p4_08, template sweep) load, are canonical 17-digit, pin the moonlaif minion baselines and the red-team traps, and cover every Phase 4 oracle @spec anchor.

USAGE
  python3 -m unittest tools/oracle/test_phase4_oracle.py      offline checks of the three stored snapshots
  PHASE4_LIVE=1 python3 -m unittest tools/oracle/test_phase4_oracle.py
                                                             also run the live `capture_phase4_oracle.py --check`
                                                             (re-captures all three files; tens of minutes)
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
import capture_phase4_oracle as C  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

PATHS = (C.MOON_SNAP, C.ADV_SNAP, C.TPL_SNAP)
ADV_IDS = ["p4_01_skeletons_supports_levels", "p4_02_spectres_templates_skills", "p4_03_infernal_legion_tiers",
           "p4_04_minion_inheritance", "p4_05_companion_and_totem", "p4_06_multi_minion_weapon_sets",
           "p4_07_minion_debuffs_offerings", "p4_08_minion_level_sources"]
MOON_LIVE_TESTS = ["test_infernal_legion_invariants", "test_minion_base_invariants", "test_minion_fulldps_invariants",
                   "test_totem_invariants"]
# CAP-07 §10.1-10.3 moonlaif anchors: group -> (template, Life, TotalDPS, CombinedDPS, IL_IgniteDPS)
MOON_MINIONS = {
    "1": ("RaisedSkeletonWarriors", 24318, 5162.0222010752, 5162.0222010752, None),
    "3": ("RaisedSkeletonCleric", 14195, 0, 0, None),
    "4": ("Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer", 81173, 58965.523932533, 58965.523932533, 207688.32),
    "7": ("RaisedSkeletonStormMage", 13298, 22953.483416371, 22953.483416371, None),
    "8": ("Metadata/Monsters/BogBodies/BogCorpseOneHandAxe", 38144, 22658.524251219, 22826.430764461, 152753.664),
    "10": ("RaisedSkeletonReaver", 25073, 27062.096760616, 27062.096760616, None),
}
MOON_RESISTS = {"FireResist": 86, "ColdResist": 83, "LightningResist": 83, "ChaosResist": 27}
SPEC_RE = re.compile(r"@spec\s+(.*)")
ANCHOR_RE = re.compile(r"\b((?:CAP-\d+|README)#[0-9]+(?:\.[0-9]+)*)")
SOURCES = (os.path.join(C.pob2core.LUA_DIR, "pob2core", "phase4_probe.lua"), C.SERVER,
           os.path.join(HERE, "capture_phase4_oracle.py"))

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


# Evaluation of one adversarial build variant by socket-group label.
# @spec CAP-12#6.3
def ev(build, variant, label):
    v = snap(C.ADV_SNAP)["builds"][build]["variants"][variant]
    return v["evaluations"][str(v["labels"].index(label) + 1)]


# @spec CAP-12#6.3
def variants_of(build):
    return snap(C.ADV_SNAP)["builds"][build]["variant_order"]


# Every (where, evaluation) pair of the moonlaif and adversarial snapshots.
# @spec CAP-12#6.3
def evaluations():
    m = snap(C.MOON_SNAP)
    for vid, v in m["variants"].items():
        for g, e in v["evaluations"].items():
            yield f"moonlaif/{vid}/g{g}", e
    for bid, b in snap(C.ADV_SNAP)["builds"].items():
        for vid, v in b["variants"].items():
            for g, e in v["evaluations"].items():
                yield f"{bid}/{vid}/g{g}", e


# PoB's Common.lua round(val, dec).
# @spec CAP-07#6.2
def pob_round(x, dec=0):
    return math.floor(x * 10 ** dec + 0.5) / 10 ** dec


# Template-sweep tables at one level (identical for every template; read from the spectre section).
# @spec CAP-07#10.4, CAP-07#6.2
def tables_at(level):
    for t in snap(C.TPL_SNAP)["sections"]["spectre"]["templates"].values():
        for r in t["levels"]:
            if r["level"] == level:
                return r["tables"]
    raise KeyError(level)


# Independent Python re-derivation of PoB's minion base stats from the template + its tables.
# @spec CAP-07#6.2, CAP-07#6.4, CAP-07#10.4
def expected_base(tpl, tables, kind):
    monster = kind != "minion"
    dt = tables["monsterDamageTable"] if monster or tpl.get("hostile") else tables["monsterAllyDamageTable"]
    life_t = tables["monsterLifeTable"] if tpl.get("hostile") else tables["monsterAllyLifeTable"]
    dmg = math.floor(dt) * tpl["damage"]
    if not tpl.get("baseDamageIgnoresAttackSpeed"):
        dmg *= tpl["attackTime"]
    fix = pob_round(tables["monsterAllyDamageTable"] / dt * 1.25, 2) - 1 if monster else 0
    comp = kind == "companion"
    return {"life": math.floor(life_t * tpl["life"]),
            "armour": pob_round(tables["monsterArmourTable"] * tpl.get("armour", 1)),
            "evasion": pob_round(tables["monsterEvasionTable"] * tpl.get("evasion", 1)),
            "baseDamage": dmg, "hiddenDamageFixup": fix,
            "physicalMin": math.floor(dmg * (1 - tpl["damageSpread"])),
            "physicalMax": math.floor(dmg * (1 + tpl["damageSpread"])),
            "fireResist": tpl.get("companionFireResist") if comp else tpl.get("fireResist"),
            "chaosResist": tpl.get("companionChaosResist") if comp else tpl.get("chaosResist")}


# @spec CAP-07#4.3
def mod_rows(minion, name, source=None):
    return [r for r in minion["moddb"] if r["name"] == name and (source is None or r["source"] == source)]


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
    """Schema, pins, 17-digit precision and canonical (deterministically sorted) form of all three files."""

    # @spec CAP-12#4, CAP-12#5, CAP-12#11
    def test_validates_clean(self):
        for path in PATHS:
            with self.subTest(path=path):
                self.assertEqual(C.validate(text_of(path)), [])

    # @spec CAP-12#4, CAP-12#5
    def test_schema_phase_kind(self):
        for path, kind in zip(PATHS, ("moonlaif", "adversarial", "templates")):
            s = snap(path)
            with self.subTest(path=path):
                self.assertEqual((s["schema"], s["phase"], s["kind"], s["precision"]), (C.SCHEMA, 4, kind, 17))
                self.assertEqual(s["oracle"]["float_digits"], 17)
                self.assertIsNone(s["pack_hash"])

    # @spec CAP-12#4, CAP-12#5
    def test_fork_commit_pinned(self):
        pinned = S.load_corpus()["fork"]["commit"]
        for path in PATHS:
            with self.subTest(path=path):
                self.assertEqual(snap(path)["fork_commit"], pinned)
                self.assertEqual(snap(path)["oracle_commit"], pinned)

    # @spec CAP-12#4, CAP-12#5, CAP-12#11
    def test_sha256_pins(self):
        lua = C.pob2core.LUA_DIR
        want = {"phase4_server_lua_sha256": S.sha256_file(C.SERVER), "phase4_probe_lua_sha256": S.sha256_file(C.PROBE_LUA),
                "phase2_probe_lua_sha256": S.sha256_file(C.PROBE2_LUA),
                "phase1_probe_lua_sha256": S.sha256_file(C.PROBE1_LUA),
                "init_lua_sha256": S.sha256_file(os.path.join(lua, "pob2core", "init.lua"))}
        for path in PATHS:
            s = snap(path)
            with self.subTest(path=path):
                self.assertEqual({k: s["oracle"][k] for k in want}, want)
                self.assertEqual(S.content_hash(s), s["content_sha256"])
        m = snap(C.MOON_SNAP)
        self.assertEqual(m["input"]["sha256"], S.sha256_file(C.rel(C.MOON_INPUT)))
        self.assertEqual(m["baseline"]["sha256"], S.sha256_file(C.rel(C.MOON_BASELINE)))
        a = snap(C.ADV_SNAP)
        self.assertEqual(a["recipes"]["sha256"], S.sha256_file(C.rel(C.ADV_RECIPES)))
        for bid in ADV_IDS:
            inp = a["builds"][bid]["input"]
            with self.subTest(build=bid):
                self.assertEqual(inp["sha256"], S.sha256_file(C.rel(inp["path"])))
        h = snap(C.TPL_SNAP)["host"]
        self.assertEqual(h["input"]["sha256"], S.sha256_file(C.rel(h["input"]["path"])))
        self.assertEqual(h["recipe_sha256"], C2.recipe_hash(C.SWEEP_HOST))

    # @spec CAP-12#4, CAP-12#5
    def test_17_digit_precision(self):
        for path in PATHS:
            text = text_of(path)
            lits = S.float_literals(text)
            with self.subTest(path=path):
                self.assertEqual(S.bad_float_literals(text), [])
                self.assertGreater(sum(S.sig_digits(x) == 17 for x in lits), 100)
        # the 14-digit baseline floats are stored at full 17-digit precision, not truncated
        self.assertIn("207688.31999999998", text_of(C.MOON_SNAP))

    # @spec CAP-12#5, CAP-12#11
    def test_deterministic_sorting(self):
        for path in PATHS:
            s = snap(path)
            with self.subTest(path=path):
                self.assertEqual(S.dumps(s), text_of(path))  # sorted keys, canonical whitespace / floats
                log = s["oracle_diagnostics"]["log_sorted"]
                self.assertEqual(log, sorted(set(log)))
        a = snap(C.ADV_SNAP)
        self.assertEqual(a["build_order"], ADV_IDS)
        self.assertEqual(a["build_order"], [b["id"] for b in C.load_recipes()["builds"]])
        t = snap(C.TPL_SNAP)
        for k in ("minions", "spectres"):
            self.assertEqual(t["template_ids"][k], sorted(t["template_ids"][k]))
        self.assertEqual(t["section_order"], ["minion", "spectre", "companion", "minion_exhausted"])
        for name, sec in t["sections"].items():
            with self.subTest(section=name):
                self.assertEqual(sec["errors"], sorted(sec["errors"]))
                self.assertEqual([c["chunk"] for c in sec["chunk_invariants"]], list(range(len(sec["chunk_invariants"]))))
        for where, e in evaluations():
            self.assertEqual([r["name"] for r in e["minion"]["moddb"]] if e.get("minion") else [],
                             sorted(r["name"] for r in e["minion"]["moddb"]) if e.get("minion") else [], where)

    # @spec CAP-12#11, CAP-12#4
    def test_restart_cadence(self):
        for path in PATHS:
            o = snap(path)["oracle"]
            self.assertEqual((o["restart_every_builds"], o["restart_every_chunks"], o["sweep_chunk_templates"]),
                             (C.RESTART_EVERY, C.RESTART_EVERY_CHUNKS, C.SWEEP_CHUNK))
        self.assertEqual(snap(C.ADV_SNAP)["timing"]["oracle_processes"], math.ceil(len(ADV_IDS) / C.RESTART_EVERY))

    # @spec CAP-12#16.1, CAP-07#10.1, CAP-07#10.3, CAP-07#6.6
    def test_live_invariants_pass(self):
        n = 0
        for where, e in evaluations():
            n += 1
            self.assertEqual(sorted(e["invariants"]), MOON_LIVE_TESTS, where)
            self.assertTrue(all(r["ok"] for r in e["invariants"].values()), (where, e["invariants"]))
        self.assertGreater(n, 150)
        for path in PATHS:
            self.assertEqual(snap(path)["invariant_failures"], [], path)
        self.assertEqual(snap(C.ADV_SNAP)["unparsed_failures"], [])

    # @spec CAP-07#8, CAP-07#4.3
    def test_no_unexpected_diagnostics(self):
        for where, e in evaluations():
            self.assertEqual(e["diagnostics"]["codes"], [], where)
            if e.get("minion"):
                self.assertEqual(e["diagnostics"]["minionLevelTableValue"], e["minion"]["level"], where)


# ---------------------------------------------------------------- moonlaif
class Moonlaif(unittest.TestCase):
    """CAP-07 §10.1-10.3: the six moonlaif minion types across saved / mapping / pinnacle / uber."""

    # @spec CAP-07#10.1, CAP-07#10.2, CAP-12#6.4
    def test_baseline_rows_all_pass(self):
        m = snap(C.MOON_SNAP)
        self.assertEqual(m["baseline_failures"], [])
        self.assertEqual(m["baseline"]["compared"], 130)
        self.assertEqual(len(m["baseline"]["rows"]), 130)
        self.assertTrue(all(r["ok"] for r in m["baseline"]["rows"]))
        self.assertEqual(m["variant_order"], ["saved", "mapping", "pinnacle", "uber"])
        self.assertEqual(m["evaluated_groups"], C.MOON_GROUPS)

    # @spec CAP-07#10.1, CAP-07#6.2, CAP-07#6.3, CAP-07#4.1
    def test_defences_exact_every_variant(self):
        m = snap(C.MOON_SNAP)
        for vid in m["variant_order"]:
            for g, (mtype, life, *_rest) in MOON_MINIONS.items():
                mn = m["variants"][vid]["evaluations"][g]["minion"]
                with self.subTest(variant=vid, group=g):
                    self.assertEqual(mn["type"], mtype)
                    self.assertEqual(mn["named"]["Life"], life)
                    self.assertEqual({k: mn["named"][k] for k in MOON_RESISTS}, MOON_RESISTS)
                    self.assertEqual((mn["queries"]["Life"]["INC"], mn["queries"]["Life"]["MORE"]), (279, 1.2))
                    self.assertEqual(C.baseline_value({"minion": mn}, "LifeInc"), 279)
                    self.assertEqual(C.baseline_value({"minion": mn}, "LifeMore"), 1.2)
                    self.assertEqual(mn["named"]["HitChance"], 100)

    # @spec CAP-07#10.2, CAP-12#6.4, CAP-10#6.2
    def test_dps_float_baselines(self):
        m = snap(C.MOON_SNAP)
        for g, (mtype, _life, tdps, cdps, _il) in MOON_MINIONS.items():
            s = m["variants"]["saved"]["evaluations"][g]["minion"]["named"]
            with self.subTest(group=g):
                self.assertTrue(C.same_at_digits(s["TotalDPS"], tdps), s["TotalDPS"])
                self.assertTrue(C.same_at_digits(s["CombinedDPS"], cdps), s["CombinedDPS"])
                self.assertTrue(C.same_at_digits(s["CritMultiplier"], 2.17))
                p = m["variants"]["pinnacle"]["evaluations"][g]["minion"]["named"]
                self.assertEqual(p["CombinedDPS"], s["CombinedDPS"])  # pinnacle is the saved config's preset
                u = m["variants"]["uber"]["evaluations"][g]["minion"]["named"]
                mp = m["variants"]["mapping"]["evaluations"][g]["minion"]["named"]
                if cdps:
                    self.assertLess(u["CombinedDPS"], s["CombinedDPS"])
                    self.assertGreater(mp["CombinedDPS"], s["CombinedDPS"])
                else:
                    self.assertEqual((u["CombinedDPS"], mp["CombinedDPS"]), (0, 0))

    # @spec CAP-07#10.3, CAP-07#6.5, CAP-07#4.4, CAP-07#6.6
    def test_infernal_legion_anchors(self):
        m = snap(C.MOON_SNAP)
        for vid in m["variant_order"]:
            for g, (mtype, life, _t, _c, il) in MOON_MINIONS.items():
                e = m["variants"][vid]["evaluations"][g]
                acts = e["derived_actors"]["actors"]
                with self.subTest(variant=vid, group=g):
                    if il is None:
                        self.assertEqual(acts, [])
                        continue
                    self.assertEqual(len(acts), 1)
                    a = acts[0]
                    self.assertEqual((a["kind"], a["skill"], a["count"], a["owner_type"], a["minion_life_before"]),
                                     ("infernal_legion", "InfernalLegion", 1, mtype, life))
                    self.assertTrue(a["id"].endswith(" (Infernal Legion)"))
                    if vid in ("saved", "pinnacle"):
                        self.assertTrue(C.same_at_digits(a["IL_IgniteDPS"], il), a["IL_IgniteDPS"])
                    # IL actor is not folded into the minion's CombinedDPS
                    mn = e["minion"]["named"]
                    self.assertLess(mn["CombinedDPS"], a["IL_IgniteDPS"])
                    self.assertAlmostEqual(mn["CombinedDPS"], mn["TotalDPS"] + mn["TotalDotDPS"], delta=1e-9 * max(1, mn["CombinedDPS"]))
        il = lambda vid, g: m["variants"][vid]["evaluations"][g]["derived_actors"]["actors"][0]["IL_IgniteDPS"]
        for g in ("4", "8"):
            self.assertLess(il("uber", g), il("saved", g))
            self.assertGreater(il("mapping", g), il("saved", g))
        self.assertEqual(m["anchor"]["il_groups"], {"4": 207688.32, "8": 152753.664})

    # @spec CAP-07#4.2, CAP-07#4.3, CAP-06#4.2
    def test_actor_shape(self):
        m = snap(C.MOON_SNAP)
        e = m["variants"]["saved"]["evaluations"]["4"]
        mn = e["minion"]
        for k in ("template", "level", "moddb", "queries", "named", "output", "skills", "main_skill_id", "count",
                  "hiddenDamageFixup", "lifeTableValue", "weaponData1"):
            self.assertIn(k, mn)
        self.assertEqual(mn["kind"], "spectre")
        self.assertEqual(e["summoner_kind"], "spectre")
        self.assertEqual(e["group"], 4)
        self.assertEqual(mn["queries"]["Life"]["BASE"], math.floor(mn["lifeTableValue"] * mn["template"]["life"]))


# ---------------------------------------------------------------- template sweep
class TemplateSweep(unittest.TestCase):
    """CAP-07 §10.4 micro-harness: 32 minions x 5, 617 spectres x 5, 20 companions x 2, 32 exhausted -> level 1."""

    # @spec CAP-07#10.4, CAP-07#4.1, CAP-07#4.2
    def test_counts_and_levels(self):
        t = snap(C.TPL_SNAP)
        want = {"minion": (32, [1, 40, 65, 80, 90]), "spectre": (617, [1, 40, 65, 80, 90]),
                "companion": (20, [65, 80]), "minion_exhausted": (32, ["exhausted"])}
        for name, (n, levels) in want.items():
            sec = t["sections"][name]
            with self.subTest(section=name):
                self.assertEqual(len(sec["templates"]), n)
                self.assertEqual(sec["levels"], levels)
                self.assertEqual(sec["evaluations"], n * len(levels))
                self.assertEqual(t["counts"][name], {"templates": n, "levels": len(levels), "evaluations": n * len(levels)})
                self.assertEqual(sec["errors"], [])
                self.assertTrue(all(c["ok"] for c in sec["chunk_invariants"]))
                self.assertEqual(sorted(sec["templates"]), sorted(sec["ids"]))
                for tid, tp in sec["templates"].items():
                    self.assertEqual([r["level"] for r in tp["levels"]], levels, tid)
        self.assertEqual(len(t["sections"]["spectre"]["chunk_invariants"]), 13)
        self.assertEqual(sorted(t["sections"]["minion"]["templates"]), t["template_ids"]["minions"])
        self.assertEqual(sorted(t["sections"]["spectre"]["templates"]), t["template_ids"]["spectres"])
        self.assertEqual(t["minionLevelTable"], list(range(2, 82, 2)))

    # @spec CAP-07#6.1, CAP-07#7, CAP-07#10.4
    def test_level_and_exhausted_fallback(self):
        t = snap(C.TPL_SNAP)
        for name, sec in t["sections"].items():
            for tid, tp in sec["templates"].items():
                for r in tp["levels"]:
                    if r["level"] == "exhausted":
                        self.assertEqual((r["minion_level"], r["level_table_exhausted"]), (1, True), tid)
                    else:
                        self.assertEqual((r["minion_level"], r["level_table_exhausted"]), (r["level"], False), tid)
        # the exhausted table lands exactly on the level-1 values
        mi, ex = t["sections"]["minion"]["templates"], t["sections"]["minion_exhausted"]["templates"]
        for tid in mi:
            a, b = mi[tid]["levels"][0], ex[tid]["levels"][0]
            self.assertEqual((a["base"], a["output"], a["derived"]), (b["base"], b["output"], b["derived"]), tid)

    # @spec CAP-07#10.4, CAP-07#6.2, CAP-07#6.4
    def test_base_stats_rederived(self):
        t = snap(C.TPL_SNAP)
        n = 0
        for name, sec in t["sections"].items():
            kind = "minion" if name.startswith("minion") else name
            for tid, tp in sec["templates"].items():
                for r in tp["levels"]:
                    n += 1
                    want = expected_base(tp["template"], r["tables"], kind)
                    b = r["base"]
                    got = {"life": b["Life:BASE:Base"], "armour": b["Armour:BASE:Base"], "evasion": b["Evasion:BASE:Base"],
                           "baseDamage": r["derived"]["baseDamage"], "hiddenDamageFixup": r["hiddenDamageFixup"],
                           "physicalMin": r["weapon"]["PhysicalMin"], "physicalMax": r["weapon"]["PhysicalMax"],
                           "fireResist": b.get("FireResist:BASE:Base"), "chaosResist": b.get("ChaosResist:BASE:Base")}
                    self.assertEqual(got, want, f"{name}/{tid}@{r['level']}")
                    if "energyShield" in tp["template"]:
                        self.assertEqual(b["LifeConvertToEnergyShield:BASE:Base"], tp["template"]["energyShield"] * 100)
        self.assertEqual(n, 160 + 3085 + 40 + 32)

    # @spec CAP-07#10.4, CAP-07#6.2, CAP-07#6.4
    def test_hidden_damage_fixup(self):
        t = snap(C.TPL_SNAP)
        for name, sec in t["sections"].items():
            for tid, tp in sec["templates"].items():
                for r in tp["levels"]:
                    with self.subTest(section=name, id=tid, level=r["level"]):
                        self.assertEqual(r["hiddenDamageFixup"], r["derived"]["hiddenDamageFixup"])
                        self.assertEqual(r["base"]["Damage:MORE:Hidden Level Scaling"], r["hiddenDamageFixup"] * 100)
                        if name.startswith("minion"):
                            self.assertEqual(r["hiddenDamageFixup"], 0)
        # the fixup depends on level only, so every spectre at one level shares it
        for L in (1, 40, 65, 80, 90):
            fx = {r["hiddenDamageFixup"] for tp in t["sections"]["spectre"]["templates"].values() for r in tp["levels"] if r["level"] == L}
            self.assertEqual(len(fx), 1, L)

    # @spec CAP-07#10.4, CAP-07#4.2, CAP-07#6.2
    def test_base_damage_ignores_attack_speed(self):
        t = snap(C.TPL_SNAP)
        no_flag = sorted(tp["template"]["name"] for tp in t["sections"]["spectre"]["templates"].values()
                         if not tp["template"].get("baseDamageIgnoresAttackSpeed"))
        self.assertEqual(no_flag, ["Blackblooded Proboscite", "The Punished"])
        mins = sorted(tp["template"]["name"] for tp in t["sections"]["minion"]["templates"].values()
                      if not tp["template"].get("baseDamageIgnoresAttackSpeed"))
        self.assertEqual(mins, ["Corpse Beetle"])
        for tp in t["sections"]["spectre"]["templates"].values():
            for r in tp["levels"]:
                floor_dt = math.floor(r["tables"]["monsterDamageTable"]) * tp["template"]["damage"]
                mult = 1 if tp["template"].get("baseDamageIgnoresAttackSpeed") else tp["template"]["attackTime"]
                self.assertEqual(r["derived"]["baseDamage"], floor_dt * mult)

    # @spec CAP-07#4.1, CAP-07#6.4, CAP-07#10.4
    def test_companions_selection_and_resists(self):
        t = snap(C.TPL_SNAP)
        cand, picks = C.pick_companions(t["sections"]["spectre"]["templates"])
        self.assertEqual(t["companion_selection"]["ids"], picks)
        self.assertEqual(t["companion_selection"]["candidates"], len(cand))
        self.assertEqual(t["sections"]["companion"]["ids"], picks)
        for tid, tp in t["sections"]["companion"]["templates"].items():
            self.assertEqual(tp["template"]["monsterCategory"], "Beast")
            self.assertNotIn(tp["template"]["name"], C.COMPANION_EXCLUDE)
            for r in tp["levels"]:
                self.assertTrue(r["summonBeast"])
                self.assertEqual(r["base"]["FireResist:BASE:Base"], tp["template"]["companionFireResist"])
                sp = t["sections"]["spectre"]["templates"][tid]["levels"][[65, 80].index(r["level"]) + 2]
                self.assertEqual(sp["level"], r["level"])
                self.assertEqual(sp["base"]["Life:BASE:Base"], r["base"]["Life:BASE:Base"])  # same template + level
        for name in ("minion", "spectre", "minion_exhausted"):
            self.assertFalse(any(r["summonBeast"] for tp in t["sections"][name]["templates"].values() for r in tp["levels"]))

    # @spec CAP-07#10.4, CAP-07#4.3, CAP-12#11
    def test_sweep_host(self):
        t = snap(C.TPL_SNAP)
        self.assertEqual(t["host"]["groups"], C.SWEEP_HOSTS)
        for name, skill in (("minion", "SummonSkeletalWarriorsPlayer"), ("spectre", "SummonSpectrePlayer"),
                            ("companion", "SummonBeastPlayer"), ("minion_exhausted", "SummonSkeletalWarriorsPlayer")):
            sec = t["sections"][name]
            self.assertEqual((sec["host_skill"], sec["host_gem_level"], sec["level_patch"]),
                             (skill, 20, "data.minionLevelTable[20]"))
        self.assertEqual([len(c) for c in C.chunks(t["template_ids"]["spectres"])], [50] * 12 + [17])


# ---------------------------------------------------------------- adversarial builds
class Adversarial(unittest.TestCase):
    """p4_01..p4_08 red-team traps (CAP-07 §6-§7, §10.5)."""

    # @spec CAP-12#6.1, CAP-12#6.2, CAP-12#11
    def test_inputs_and_recipes(self):
        a = snap(C.ADV_SNAP)
        rec = C.load_recipes()
        for bid in ADV_IDS:
            b, r = a["builds"][bid], next(x for x in rec["builds"] if x["id"] == bid)
            with self.subTest(build=bid):
                self.assertEqual(b["recipe_sha256"], C2.recipe_hash(r))
                self.assertEqual(b["variant_order"], [v["id"] for v in r["variants"]])
                self.assertEqual(b["variant_order"][:4], ["saved", "mapping", "pinnacle", "uber"])
                self.assertEqual(b["evaluate"], r["evaluate"])
                for vid, v in b["variants"].items():
                    self.assertEqual(v["unparsed"], [], vid)
                    labels = [v["labels"][int(g) - 1] for g in v["evaluations"]]
                    self.assertEqual(sorted(labels), sorted(b["evaluate"]), vid)

    # @spec CAP-07#6.1, CAP-06#4.2, CAP-07#7
    def test_p4_01_gem_level_cap(self):
        b = ADV_IDS[0]
        want = {"saved": [21, 1, 30, 40, 40, 20, 20], "gem_level_plus1": [22, 2, 31, 40, 40, 21, 21]}
        for vid, gems in want.items():
            got = [ev(b, vid, l)["summoner"]["level"] for l in snap(C.ADV_SNAP)["builds"][b]["evaluate"]]
            self.assertEqual(got, gems, vid)
        for vid in variants_of(b):
            for l in snap(C.ADV_SNAP)["builds"][b]["evaluate"]:
                e = ev(b, vid, l)
                with self.subTest(variant=vid, group=l):
                    self.assertLessEqual(e["summoner"]["level"], 40)
                    self.assertEqual(e["minion"]["level"], 2 * e["summoner"]["level"])  # minionLevelTable[g] = 2g
                    self.assertEqual(e["diagnostics"]["gemLevel"], e["summoner"]["level"])
        r45 = ev(b, "saved", "Skeletal Reaver L45")
        self.assertEqual((r45["summoner"]["level"], r45["minion"]["level"]), (40, 80))

    # @spec CAP-07#6.2, CAP-07#4.1, CAP-06#6.4
    def test_p4_01_templates_and_supports(self):
        b = ADV_IDS[0]
        types = [ev(b, "saved", l)["minion"]["type"] for l in snap(C.ADV_SNAP)["builds"][b]["evaluate"]]
        self.assertEqual(types, ["RaisedSkeletonWarriors", "RaisedSkeletonSniper", "RaisedSkeletonFrostMage",
                                 "RaisedSkeletonStormMage", "RaisedSkeletonReaver", "RaisedZombie", "SummonedRagingSpirit"])
        rej = {l: [(r["gem"], r["reason"]) for r in ev(b, "saved", l)["summoner"]["rejected_supports"]]
               for l in snap(C.ADV_SNAP)["builds"][b]["evaluate"]}
        self.assertEqual(rej["Raise Zombie"], [("Hulking Minions", "required_skill_type_missing")])
        self.assertEqual(rej["Raging Spirits"], [("Minion Pact I", "excluded_skill_type")])
        self.assertEqual(sum(map(len, rej.values())), 2)
        for vid in variants_of(b):
            for l in rej:
                e = ev(b, vid, l)
                self.assertTrue(all(s["reason_consistent"] for s in e["summoner"]["supports"] + e["summoner"]["rejected_supports"]))
        base = {l: ev(b, "saved", l)["minion"]["named"]["Life"] for l in rej}
        boosted = {l: ev(b, "minion_life_damage", l)["minion"]["named"]["Life"] for l in rej}
        self.assertTrue(all(boosted[l] > base[l] for l in rej), (base, boosted))

    # @spec CAP-07#4.1, CAP-07#6.4, CAP-07#10.4, CAP-06#6.6
    def test_p4_02_unique_name_spectres(self):
        b = ADV_IDS[1]
        sweep = snap(C.TPL_SNAP)["sections"]["spectre"]["templates"]
        names = {}
        for tp in sweep.values():
            names[tp["template"]["name"]] = names.get(tp["template"]["name"], 0) + 1
        for l in snap(C.ADV_SNAP)["builds"][b]["evaluate"]:
            e = ev(b, "saved", l)
            mn = e["minion"]
            with self.subTest(group=l):
                self.assertEqual(e["summoner_kind"], "spectre")
                self.assertEqual(mn["template"]["name"], l)
                self.assertEqual(names[l], 1)  # paste resolves by display name: unique names only
                self.assertIn(mn["type"], sweep)
                self.assertEqual(e["reservation"]["spiritReservationFlat"], mn["template"]["spectreReservation"])
                self.assertEqual(mn["queries"]["Life"]["BASE"], math.floor(mn["lifeTableValue"] * mn["template"]["life"]))

    # @spec CAP-07#6.2, CAP-07#4.2, CAP-07#10.4
    def test_p4_02_attack_time_and_fixup(self):
        b = ADV_IDS[1]
        sweep = snap(C.TPL_SNAP)["sections"]["spectre"]["templates"]
        flags = {l: ev(b, "saved", l)["minion"]["template"].get("baseDamageIgnoresAttackSpeed", False)
                 for l in snap(C.ADV_SNAP)["builds"][b]["evaluate"]}
        self.assertEqual(sorted(l for l, f in flags.items() if not f), ["Blackblooded Proboscite", "The Punished"])
        checked = 0
        for l in flags:
            mn = ev(b, "saved", l)["minion"]
            if mn["level"] not in (40, 80):
                continue
            checked += 1
            want = expected_base(mn["template"], tables_at(mn["level"]), "spectre")
            self.assertEqual((mn["weaponData1"]["PhysicalMin"], mn["weaponData1"]["PhysicalMax"]),
                             (want["physicalMin"], want["physicalMax"]), l)
            self.assertEqual(mn["hiddenDamageFixup"], want["hiddenDamageFixup"], l)
            sw = next(r for r in sweep[mn["type"]]["levels"] if r["level"] == mn["level"])
            self.assertEqual(mn["hiddenDamageFixup"], sw["hiddenDamageFixup"], l)
            self.assertEqual([r["value"] for r in mod_rows(mn, "Damage", "Hidden Level Scaling")],
                             [mn["hiddenDamageFixup"] * 100], l)
        self.assertEqual(checked, 4)

    # @spec CAP-07#6.5, CAP-07#4.4, CAP-07#10.3, CAP-07#6.6
    def test_p4_03_infernal_legion_tiers(self):
        b = ADV_IDS[2]
        radius = {"IL I Warriors": 15, "IL II Brutes": 20, "IL III Reavers": 20, "IL II Moray": 20, "Catha Companion": 20}
        for vid in variants_of(b):
            for l, rad in radius.items():
                e = ev(b, vid, l)
                acts = e["derived_actors"]["actors"]
                with self.subTest(variant=vid, group=l):
                    self.assertTrue(e["derived_actors"]["il_present"])
                    self.assertFalse(e["derived_actors"]["il_is_main_skill"])
                    self.assertEqual(len(acts), 1)
                    a = acts[0]
                    self.assertEqual(a["id"], f"{a['owner_skill']} (Infernal Legion)")
                    self.assertEqual((a["count"], a["skillData"]["radius"]), (1, rad))
                    self.assertEqual((a["named"]["TotalDPS"], a["named"]["AverageHit"]), (0, 0))  # hits zeroed
                    self.assertEqual(a["IL_IgniteDPS"], a["named"]["IgniteDPS"])
                    self.assertEqual(a["IL_IgniteDPS"], a["harvest"]["IgniteDPS"])
                    self.assertEqual(a["minion_life_before"], e["minion"]["named"]["Life"])
        q = lambda l: ev(b, "saved", l)["minion"]["queries"]["FireResist"]["BASE"]
        self.assertEqual((q("IL I Warriors"), q("IL II Brutes"), q("IL III Reavers")), (0, 20, 20))
        moray_tpl = ev(b, "saved", "IL II Moray")["minion"]["template"]["fireResist"]
        self.assertEqual(q("IL II Moray"), moray_tpl + 20)
        for l in ("IL I Warriors", "IL II Brutes", "IL III Reavers", "IL II Moray", "IL Main Skill"):
            mn = ev(b, "saved", l)["minion"]
            self.assertTrue(math.isclose(mn["queries"]["FireDegen"]["BASE"], mn["named"]["Life"] / 10, rel_tol=1e-12), l)
        dps = lambda vid, l: ev(b, vid, l)["derived_actors"]["actors"][0]["IL_IgniteDPS"]
        for l in radius:
            self.assertLess(dps("uber", l), dps("saved", l))
            self.assertGreater(dps("mapping", l), dps("saved", l))
            self.assertGreater(dps("minion_fire_res_life", l), dps("saved", l))

    # @spec CAP-07#6.5, CAP-07#4.4, CAP-06#6.4, CAP-08#6.6
    def test_p4_03_il_main_brutus_catha(self):
        b = ADV_IDS[2]
        for vid in variants_of(b):
            main = ev(b, vid, "IL Main Skill")
            self.assertEqual(main["minion"]["main_skill_id"], "InfernalLegion")
            self.assertTrue(main["derived_actors"]["il_present"] and main["derived_actors"]["il_is_main_skill"])
            self.assertEqual(main["derived_actors"]["actors"], [])  # no separate derived actor
            brutus = ev(b, vid, "IL Brutus")
            self.assertFalse(brutus["derived_actors"]["il_present"])
            self.assertEqual(brutus["derived_actors"]["actors"], [])
            self.assertEqual([(r["gem"], r["reason"]) for r in brutus["summoner"]["rejected_supports"]],
                             [("Infernal Legion I", "excluded_skill_type")])
            self.assertIn("Brutus' Brain", [s["gem"] for s in brutus["summoner"]["supports"]])
            catha = ev(b, vid, "Catha Companion")
            acc = [(s["gem"], s["gemFamily"]) for s in catha["summoner"]["supports"] if s["accepted"]]
            self.assertEqual(acc, [("Catha's Brilliance", ["InfernalLegion"])])  # shared family: only one applies
            self.assertEqual(catha["summoner_kind"], "companion")

    # @spec CAP-07#6.3, CAP-07#10.5, CAP-03#11.2
    def test_p4_04_talisman_and_attribute_inheritance(self):
        b = ADV_IDS[3]
        groups = snap(C.ADV_SNAP)["builds"][b]["evaluate"]
        q = lambda vid, l, k: ev(b, vid, l)["minion"]["queries"][k]["BASE"]
        for l in groups:  # Necromantic Talisman moves the amulet's +30 Str / +25 Dex / +15% resists to the minions
            self.assertEqual((q("talisman_only", l, "Str"), q("talisman_only", l, "Dex"),
                              q("talisman_only", l, "ElementalResist")), (30, 25, 15), l)
        p_str = q("saved", "Skeletal Warrior", "Str") - q("talisman_only", "Skeletal Warrior", "Str")
        p_dex = q("saved", "Skeletal Warrior", "Dex") - q("talisman_only", "Skeletal Warrior", "Dex")
        self.assertGreater(p_str, 0)
        for l in groups:
            self.assertEqual(q("half_strength", l, "Str"), 30 + round(p_str * 0.5), l)
            self.assertEqual(q("saved", l, "Dex"), 25 + p_dex, l)
        ape = "Bramble Ape"
        self.assertEqual(q("saved", ape, "Str"), 30 + 2 * p_str)  # added to minions + companions gain your Strength
        self.assertEqual((q("companion_attributes", ape, "Str"), q("companion_attributes", ape, "Dex")), (30 + p_str, 25 + p_dex))
        for l in groups:
            if l != ape:
                self.assertEqual(q("companion_attributes", l, "Str"), 30, l)
                self.assertEqual(q("companion_attributes", l, "Dex"), 25, l)
        for vid in variants_of(b):
            for l in groups:
                self.assertTrue(ev(b, vid, l)["minion"]["queries"]["flags"]["CannotBeEvaded"], (vid, l))

    # @spec CAP-07#6.3, CAP-07#10.5, CAP-12#6.3
    def test_p4_04_minion_modifier_and_presence(self):
        b = ADV_IDS[3]
        groups = snap(C.ADV_SNAP)["builds"][b]["evaluate"]
        mn = lambda vid, l: ev(b, vid, l)["minion"]
        for l in groups:  # Allies in your Presence reach every friendly minion
            t, p = mn("talisman_only", l)["queries"], mn("presence_only", l)["queries"]
            self.assertEqual(p["ElementalResist"]["BASE"] - t["ElementalResist"]["BASE"], 20, l)
            self.assertEqual(p["Damage"]["INC"] - t["Damage"]["INC"], 30, l)
            self.assertGreater(mn("presence_only", l)["named"]["TotalDPS"], mn("talisman_only", l)["named"]["TotalDPS"])
        tf = lambda l: mn("type_filtered_only", l)
        ta = lambda l: mn("talisman_only", l)
        self.assertEqual(tf("Raise Zombie")["queries"]["ChaosResist"]["BASE"], 30)  # SkillName Raise Zombie
        for l in ("Skeletal Warrior", "Bramble Ape", "Lightless Moray"):
            self.assertEqual(tf(l)["queries"]["ChaosResist"]["BASE"], 0, l)
        self.assertGreater(tf("Bramble Ape")["named"]["Life"], ta("Bramble Ape")["named"]["Life"])  # CreatesCompanion
        for l in ("Skeletal Warrior", "Raise Zombie", "Lightless Moray"):
            self.assertEqual(tf(l)["named"]["Life"], ta(l)["named"]["Life"], l)
        # 'Skeletons have' targets SkillName 'Summon Skeletons' (absent in PoB2 0.5): no effect
        self.assertEqual(tf("Skeletal Warrior")["named"]["TotalDPS"], ta("Skeletal Warrior")["named"]["TotalDPS"])

    # @spec CAP-07#4.1, CAP-07#6.4, CAP-12#6.3
    def test_p4_05_companions(self):
        b = ADV_IDS[4]
        for vid in variants_of(b):
            lives = []
            for l in ("Brine Maiden", "Cerberic Bat"):
                e = ev(b, vid, l)
                mn, tpl = e["minion"], e["minion"]["template"]
                lives.append(mn["named"]["Life"])
                with self.subTest(variant=vid, group=l):
                    self.assertEqual(e["summoner_kind"], "companion")
                    extra = 0 if vid in ("reservation_efficiency", "totem_defences") else 20
                    self.assertEqual((mn["named"]["FireResist"], mn["named"]["ColdResist"], mn["named"]["LightningResist"]),
                                     (tpl["companionFireResist"] + extra, tpl["companionColdResist"] + extra,
                                      tpl["companionLightningResist"] + extra))
                    self.assertEqual(e["reservation"]["companionReservation"], tpl["companionReservation"])
                    self.assertGreater(mn["hiddenDamageFixup"], 0)
                    if vid != "reservation_efficiency":
                        self.assertEqual(e["reservation"]["SpiritReservedBase"],
                                         math.ceil(e["player"]["Spirit"] * tpl["companionReservation"] / 100))
            self.assertEqual(ev(b, vid, "Brine Maiden")["player"]["TotalCompanionLife"], sum(lives), vid)
        self.assertEqual(ev(b, "saved", "Brine Maiden")["minion"]["template"]["coldResist"], 75)  # spectre resist unused
        for l in ("Brine Maiden", "Cerberic Bat"):
            self.assertLess(ev(b, "reservation_efficiency", l)["reservation"]["SpiritReservedBase"],
                            ev(b, "saved", l)["reservation"]["SpiritReservedBase"])

    # @spec CAP-07#4.1, CAP-07#6.6, CAP-12#4
    def test_p4_05_totems(self):
        b = ADV_IDS[4]
        for vid in variants_of(b):
            for l in ("Artillery Ballista", "Shockwave Totem"):
                tot = ev(b, vid, l)["totem"]
                with self.subTest(variant=vid, group=l):
                    self.assertEqual((tot["gemLevel"], tot["minionLevelTableValue"], tot["monsterAllyLifeTableValue"]),
                                     (20, 40, 2490))
                    self.assertEqual(tot["output"]["ActiveTotemLimit"], 1)
                    if vid == "totem_defences":
                        self.assertEqual(tot["output"]["TotemLifeMod"], 1.3)
                        self.assertEqual(tot["output"]["TotemLife"], math.floor(2490 * 1.3))
                    else:
                        self.assertEqual(tot["output"]["TotemLife"], 2490)
                    self.assertNotIn("minion", ev(b, vid, l))

    # @spec CAP-07#6.6, CAP-08#6.6, CAP-07#4.1
    def test_p4_06_weapon_sets_and_pools(self):
        b = ADV_IDS[5]
        sets = {"Warriors A": 1, "Warriors B": 1, "Warriors Set II": 2, "Lightless Moray": 1, "Courtesan Set II": 2,
                "Bramble Ape": 1}
        for vid in variants_of(b):
            for l, ws in sets.items():
                e = ev(b, vid, l)
                self.assertEqual((e["weaponSet"], e["groupWeaponSet"]), (ws, ws), (vid, l))
            self.assertEqual((ev(b, vid, "Warriors A")["minion"]["count"], ev(b, vid, "Warriors B")["minion"]["count"]), (1, 2))
            p = ev(b, vid, "Warriors A")["player"]
            if vid == "no_pools":
                self.assertNotIn("TotalSpectreLife", p)
                self.assertNotIn("TotalCompanionLife", p)
                continue
            spectres = sum(ev(b, vid, l)["minion"]["named"]["Life"] for l in ("Lightless Moray", "Courtesan Set II"))
            self.assertEqual(p["TotalSpectreLife"], spectres, vid)
            self.assertEqual(p["TotalCompanionLife"], ev(b, vid, "Bramble Ape")["minion"]["named"]["Life"], vid)
        self.assertNotEqual(ev(b, "saved", "Warriors A")["minion"]["named"]["TotalDPS"],
                            ev(b, "saved", "Warriors B")["minion"]["named"]["TotalDPS"])  # separate actors

    # @spec CAP-07#6.6, CAP-08#6.6, CAP-12#6.2
    def test_p4_06_full_dps(self):
        b = ADV_IDS[5]
        for l in ("Warriors A", "Warriors B", "Lightless Moray", "Bramble Ape"):
            e = ev(b, "saved", l)
            self.assertEqual(e["fulldps_mode"], "isolate")
            self.assertEqual(e["fulldps_groups"], [e["group"]])
            self.assertTrue(math.isclose(e["fulldps"]["FullDPS"], e["minion"]["named"]["TotalDPS"] * e["minion"]["count"],
                                         rel_tol=1e-12), l)
        al = ev(b, "fulldps_all", "Warriors A")
        self.assertEqual((al["fulldps_mode"], al["fulldps_groups"]), ("all", list(range(1, 9))))
        rows = al["fulldps"]["skills"]
        self.assertEqual(len(rows), 8)
        self.assertTrue(math.isclose(al["fulldps"]["FullDPS"], sum(r["dps"] * r["count"] for r in rows), rel_tol=1e-12))
        su = ev(b, "fulldps_saved_uber", "Warriors A")
        self.assertEqual((su["fulldps_mode"], su["fulldps_groups"]), ("saved", [3, 4, 5, 6]))  # includeInFullDPS groups
        self.assertLess(su["fulldps"]["FullDPS"], al["fulldps"]["FullDPS"])

    # @spec CAP-07#6.3, CAP-07#10.5, CAP-10#6.2, CAP-06#6.4
    def test_p4_07_pain_offering_and_debuffs(self):
        b = ADV_IDS[6]
        for vid in variants_of(b):
            for l in ("Skeletal Reaver", "Lightless Moray"):
                mn = ev(b, vid, l)["minion"]
                with self.subTest(variant=vid, group=l):
                    self.assertIn("AffectedByPainOffering", mn["conditions"])  # Pain Offering buff reaches minions
                    n = mn["named"]
                    if vid == "no_minion_mods":
                        self.assertEqual((n["CritChance"], n["CritMultiplier"]), (5, 2))
                        self.assertNotIn("PoisonChance", n)
                    else:
                        self.assertEqual((n["CritChance"], n["CritMultiplier"], n["PoisonChance"], n["BleedChance"]),
                                         (6.5, 2.2, 40, 25))
                        self.assertGreater(n["PoisonDPS"], 0)
                        self.assertGreater(n["BleedDPS"], 0)
        for l in ("Skeletal Reaver", "Lightless Moray"):
            d = {vid: ev(b, vid, l)["minion"]["named"]["CombinedDPS"] for vid in variants_of(b)}
            self.assertGreater(d["debuffed_enemy"], d["saved"], l)
            self.assertLess(d["uber"], d["saved"], l)
            self.assertLess(d["no_minion_mods"], d["saved"], l)

    # @spec CAP-07#6.1, CAP-07#7, CAP-07#6.2, CAP-06#4.2
    def test_p4_08_level_sources(self):
        b = ADV_IDS[7]
        labels = ["Warrior L38", "Bogfelled L39", "Zombie L40"]
        want = {"saved": [40, 40, 40], "no_level_mod": [38, 39, 40], "level_plus5": [40, 40, 40]}
        for vid, gems in want.items():
            self.assertEqual([ev(b, vid, l)["summoner"]["level"] for l in labels], gems, vid)
            self.assertEqual([ev(b, vid, l)["minion"]["level"] for l in labels], [2 * g for g in gems], vid)
        sweep = snap(C.TPL_SNAP)["sections"]["spectre"]["templates"]
        bog80 = ev(b, "saved", "Bogfelled L39")["minion"]
        sw80 = next(r for r in sweep[bog80["type"]]["levels"] if r["level"] == 80)
        self.assertEqual(bog80["hiddenDamageFixup"], sw80["hiddenDamageFixup"])
        bog78 = ev(b, "no_level_mod", "Bogfelled L39")["minion"]
        self.assertNotEqual(bog78["hiddenDamageFixup"], bog80["hiddenDamageFixup"])  # recomputed at the new level
        for vid in variants_of(b):
            for l in labels:
                self.assertEqual(ev(b, vid, l)["minion"]["hiddenDamageFixup"] == 0, l != "Bogfelled L39")


# ---------------------------------------------------------------- tooling / traceability
class Tooling(unittest.TestCase):

    # @spec CAP-12#11, CAP-12#4
    def test_capture_selftest(self):
        r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase4_oracle.py"), "--selftest"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout[-800:])
        self.assertIn("OK:", r.stdout)

    # @spec CAP-12#16.1, CAP-12#11
    def test_spec_anchor_coverage(self):
        cited = set()
        for path in SOURCES:
            cited |= spec_anchors(path)
        mine = spec_anchors(os.path.realpath(__file__))
        for a in ("CAP-07#4.1", "CAP-07#4.2", "CAP-07#4.3", "CAP-07#4.4", "CAP-07#5", "CAP-07#6.1", "CAP-07#6.2",
                  "CAP-07#6.3", "CAP-07#6.4", "CAP-07#6.5", "CAP-07#6.6", "CAP-07#6.7", "CAP-07#7", "CAP-07#8",
                  "CAP-07#10.1", "CAP-07#10.2", "CAP-07#10.3", "CAP-07#10.4", "CAP-07#10.5", "CAP-06#4.2",
                  "CAP-08#6.6", "CAP-12#4"):
            self.assertIn(a, mine)
        self.assertEqual(sorted(cited - mine), [])

    # @spec CAP-12#11, CAP-12#16.1
    @unittest.skipUnless(os.environ.get("PHASE4_LIVE"), "set PHASE4_LIVE=1 to re-capture live (slow)")
    def test_live_check_stable(self):
        r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase4_oracle.py"), "--check"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, (r.stdout + r.stderr)[-1500:])
        self.assertEqual(r.stdout.count("STABLE"), 3, r.stdout[-1500:])


# Pipeline-order and contract anchors exercised end to end by the evaluation records above.
# @spec CAP-07#5, CAP-07#6.7, CAP-08#10.2, CAP-12#6.4
class Contracts(unittest.TestCase):

    # @spec CAP-07#5, CAP-07#6.7, CAP-08#10.2, CAP-12#6.4
    def test_evaluation_records_complete(self):
        for where, e in evaluations():
            for k in ("group", "label", "summoner", "player", "player_phase1", "derived_actors", "fulldps",
                      "diagnostics", "invariants", "weaponSet"):
                self.assertIn(k, e, where)
            if e.get("minion"):
                self.assertIn(e["summoner_kind"], ("minion", "spectre", "companion"), where)
                self.assertEqual(e["minion"]["kind"], e["summoner_kind"], where)
            else:
                self.assertIn("totem", e, where)


if __name__ == "__main__":
    unittest.main()
