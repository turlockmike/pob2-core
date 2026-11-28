#!/usr/bin/env python3
"""test_phase1_oracle.py — verify the Phase 1 oracle snapshots (moonlaif + adversarial) load, are canonical 17-digit, and pin the key numbers."""
import json
import os
import sys

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase1_oracle as C  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

results = []


# @spec CAP-12#16.1
def ok(name, cond, detail=""):
    results.append(bool(cond))
    print(f"{'PASS' if cond else 'FAIL'} {name}" + (f"  ({detail})" if detail and not cond else ""))


# @spec CAP-12#5
def load(path):
    text = open(C.rel(path), encoding="ascii").read()
    return text, S.loads(text)


# @spec CAP-12#4, CAP-12#5
def test_snapshots_canonical_17_digit():
    for path in (C.MOON_SNAP, C.ADV_SNAP):
        text, snap = load(path)
        ok(f"{path}: validates clean", C.validate(text) == [], C.validate(text))
        lits = S.float_literals(text)
        ok(f"{path}: has 17-significant-digit floats", sum(S.sig_digits(x) == 17 for x in lits) >= 10)
        ok(f"{path}: pinned fork commit", snap["fork_commit"] == S.load_corpus()["fork"]["commit"])


# @spec CAP-04#10.1, CAP-04#10.2, CAP-04#10.3, CAP-05#10.1, CAP-12#6.4, CAP-03#11.2
def test_moonlaif_phase1():
    _, snap = load(C.MOON_SNAP)
    p = snap["probe"]
    pl = p["player"]
    ok("moonlaif Witch/Lich/97", (p["build"]["class"], p["build"]["ascendancy"], p["build"]["level"]) == ("Witch", "Lich", 97))
    want = {"Str": 82, "Dex": 49, "Int": 157, "Life": 1747, "Mana": 912, "EnergyShield": 10404, "Spirit": 451,
            "Armour": 0, "Evasion": 229, "FireResist": 75, "ColdResist": 75, "LightningResist": 75, "ChaosResist": 75,
            "BlockChance": 0, "SpellBlockChance": 0, "CharmLimit": 3}
    bad = {k: (pl.get(k), v) for k, v in want.items() if pl.get(k) != v}
    ok("moonlaif exact Phase 1 player numbers", not bad, bad)
    ok("moonlaif EffectiveMovementSpeedMod 1.484", pl["EffectiveMovementSpeedMod"] == 1.484)
    t = p["tree"]
    ok("tree: 128 allocated + class starts", t["allocated_count"] == 128 and len(t["class_starts"]) == 2)
    ok("tree: granted Warlord Leader (not in allocNodes)",
       any(g["name"] == "Warlord Leader" and not g["in_allocNodes"] for g in t["granted"]))
    ok("tree: points 120 normal / 8 ascendancy / 0 ws", (t["points"]["normal"], t["points"]["ascendancy"], t["points"]["ws1"], t["points"]["ws2"]) == (120, 8, 0, 0))
    ok("tree: 3270 sweep candidates", t["sweep_candidates"] == 3270)
    ok("tree: pathDist for every reachable unallocated node", len(t["pathDist"]) == t["reachable_unallocated"] > 3270)
    ok("tree: depends for all 128 allocated, each includes itself",
       len(t["depends"]) == 128 and all(int(k) in v for k, v in t["depends"].items()))
    slots = {s["slot"]: s for s in p["items"]["slots"]}
    eq = [s for s in slots if not s.startswith("Jewel ")]
    ok("items: 15 equipment slots resolved", len(eq) == 15, eq)
    ok("items: Rattling Sceptre Spirit 180", slots["Weapon 1"]["item"]["baseName"] == "Rattling Sceptre" and slots["Weapon 1"]["item"]["spiritValue"] == 180)
    runes = sorted({r for s in slots.values() for r in s["item"]["runes"]})
    ok("items: runes Greater Iron Rune / Primate Idol / Idol of Ralakesh / Amanamu's Gaze",
       runes == sorted(["Amanamu's Gaze", "Greater Iron Rune", "Idol of Ralakesh", "Primate Idol"]), runes)
    ok("moddb: default queries present", len(p["moddb"]) >= 80)


# @spec CAP-12#6.1, CAP-12#6.2, CAP-04#10.4, CAP-04#10.5, CAP-05#10.3, CAP-05#10.4, CAP-03#11.2, CAP-03#11.3
def test_adversarial():
    _, snap = load(C.ADV_SNAP)
    recipes = C.load_recipes()
    b = snap["builds"]
    ok("adversarial: >= 12 builds, all recipes captured", len(b) >= 12 and set(b) == {r["id"] for r in recipes["builds"]})
    for bid, e in b.items():
        ok(f"{bid}: XML fixture sha256 matches", S.sha256_file(C.rel(e["input"]["path"])) == e["input"]["sha256"])
    P = lambda bid, vid: b[bid]["variants"][vid]["probe"]  # noqa: E731
    ok("adv03 CI: Life == 1, ES > 0", P("adv03_sorceress_ci_es", "saved")["player"]["Life"] == 1 and P("adv03_sorceress_ci_es", "saved")["player"]["EnergyShield"] > 0)
    ok("adv04 EB: EnergyShield == 0", P("adv04_eb_mom_keystones", "saved")["player"]["EnergyShield"] == 0)
    w1, w2 = P("adv05_dual_weapon_sets", "ws1"), P("adv05_dual_weapon_sets", "ws2")
    ok("adv05: weapon set 1 / 2 envs", w1["build"]["weaponSet"] == 1 and w2["build"]["weaponSet"] == 2)
    ok("adv05: >= 4 nodes per weapon set", w1["tree"]["points"]["ws1"] >= 4 and w1["tree"]["points"]["ws2"] >= 4)
    ok("adv05: Spirit differs per set", w1["player"]["Spirit"] != w2["player"]["Spirit"])
    for bid in ("adv08_runes_soulcores_idols", "adv11_local_global_trap"):
        ok(f"{bid}: ws2 variant evaluates set 2", P(bid, "ws2")["build"]["weaponSet"] == 2)
    ok("adv08: augment limit warning", "augmentLimitWarning" in P("adv08_runes_soulcores_idols", "ws1")["items"]["itemWarnings"])
    cl = [P("adv09_flasks_charms_limits", v)["player"]["CharmLimit"] for v in ("saved", "charm_limit_3", "cannot_use_charms")]
    ok("adv09: CharmLimit 2 / 3 / 0", cl == [2, 3, 0], cl)
    cm = P("adv10_moddb_more_rounding", "saved")["custom_mods"]
    ok("adv10: decimal custom lines not applied", [c["line"] for c in cm if not c["applied"]] == ["12.5% more maximum Life", "13.37% increased Armour", "1.5% more maximum Mana"])
    r = [P("adv06_resist_cap_stress", v)["player"]["FireResist"] for v in ("saved", "penalty_0", "penalty_30_no_override")]
    ok("adv06: fire resist moves with penalty / override", len(set(r)) == 3, r)
    ok("adv07: anoint granted", any(g["name"] == "Heavy Buffer" for g in P("adv07_attributes_anoint_orphans", "saved")["tree"]["granted"]))
    t12 = P("adv12_jewels_from_nothing_timeless", "saved")["tree"]
    ok("adv12: 3 jewel sockets + conqueror keystone", t12["points"]["sockets"] == 3 and any(n["name"] == "Sacrifice of Loyalty" for n in t12["nodes"].values()))


# @spec CAP-12#16.1
def main():
    test_snapshots_canonical_17_digit()
    test_moonlaif_phase1()
    test_adversarial()
    n, good = len(results), sum(results)
    print(f"\n{good}/{n} passed" + ("" if good == n else f", {n - good} FAILED"))
    return 0 if good == n else 1


if __name__ == "__main__":
    sys.exit(main())
