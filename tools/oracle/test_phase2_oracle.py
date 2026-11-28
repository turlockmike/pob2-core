#!/usr/bin/env python3
"""test_phase2_oracle.py — verify the Phase 2 oracle snapshots (moonlaif, corpus, adversarial) load, are canonical 17-digit, pin the Frost Bomb anchor and the red-team traps, and re-capture stably.

USAGE
  tools/oracle/test_phase2_oracle.py              all checks, including the live `capture_phase2_oracle.py --check`
  tools/oracle/test_phase2_oracle.py --no-live    skip the live oracle re-capture (offline checks only)
"""
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase1_oracle as C1  # noqa: E402
import capture_phase2_oracle as C  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

results = []
CORPUS_IDS = ("phase2_attack", "phase2_dot")
ANCHOR_14 = "575.60316666667"  # README §3 Phase 2 gate / CAP-12 §6.4 (14 significant digits)
DAMAGE_TYPES = ("Physical", "Lightning", "Cold", "Fire", "Chaos")
CORE_KEYS = ("AverageHit", "AverageDamage", "Speed", "CritChance", "CritMultiplier", "HitChance", "TotalDPS",
             "TotalDotDPS", "CombinedDPS")


# @spec CAP-12#16.1
def ok(name, cond, detail=""):
    results.append(bool(cond))
    print(f"{'PASS' if cond else 'FAIL'} {name}" + (f"  ({detail})" if detail and not cond else ""))


# @spec CAP-12#5
def load(path):
    text = open(C.rel(path), encoding="ascii").read()
    return text, S.loads(text)


# @spec CAP-12#5, CAP-12#6.1
def snapshot_paths():
    return [C.MOON_SNAP] + [f"fixtures/snapshots/{cid}.phase2.oracle.json" for cid in CORPUS_IDS] + [C.ADV_SNAP]


# Every (where, evaluation) pair in a snapshot: moonlaif/corpus have `variants`, adversarial has `builds`.
# @spec CAP-12#6.3
def evaluations(snap):
    builds = snap["builds"] if "builds" in snap else {snap.get("corpus_id", "?"): snap}
    for bid, b in builds.items():
        for vid, v in b["variants"].items():
            for g, e in v["evaluations"].items():
                yield f"{bid}/{vid}/g{g}", e


# @spec CAP-12#6.3
def ev(snap, variant, label_or_group, build=None):
    b = snap["builds"][build] if build else snap
    v = b["variants"][variant]
    g = label_or_group if isinstance(label_or_group, int) else v["labels"].index(label_or_group) + 1
    return v["evaluations"][str(g)]


# @spec CAP-06#4.2
def group(snap, label, build=None):
    b = snap["builds"][build] if build else snap
    return next(x for x in b["variants"]["saved"]["skills"]["groups"] if x["label"] == label)


# ---------------------------------------------------------------- shape / precision
# @spec CAP-12#4, CAP-12#5, CAP-12#11
def test_snapshots_canonical_17_digit():
    for path in snapshot_paths():
        text, snap = load(path)
        probs = C.validate(text)
        ok(f"{path}: validates clean (schema {C.SCHEMA}, canonical, content hash)", probs == [], probs)
        lits = S.float_literals(text)
        n17 = sum(S.sig_digits(x) == 17 for x in lits)
        ok(f"{path}: has 17-significant-digit floats ({n17})", n17 >= 10)
        ok(f"{path}: pinned fork commit", snap["fork_commit"] == S.load_corpus()["fork"]["commit"])
        ok(f"{path}: probe sha256 pins match the live Lua files",
           snap["oracle"]["phase2_probe_lua_sha256"] == S.sha256_file(C.PROBE_LUA)
           and snap["oracle"]["phase2_server_lua_sha256"] == S.sha256_file(C.SERVER))


# @spec CAP-08#10.2, CAP-08#6.3, CAP-08#6.9, CAP-06#10.4, CAP-12#6.3
def test_offence_keys_present():
    missing, no_types, inconsistent = [], [], []
    for path in snapshot_paths():
        _, snap = load(path)
        for where, e in evaluations(snap):
            miss = [k for k in CORE_KEYS if k not in e["offence"]]
            if miss:
                missing.append((where, miss))
            if not all(f"{t}{s}" in e["calcs"] for t in DAMAGE_TYPES for s in ("Min", "Max", "HitAverage")):
                no_types.append(where)
            if e["calcs"].get("TotalDPS") != e["offence"]["TotalDPS"] or e["calcs_main_skill_id"] != e["main_skill"]["id"]:
                inconsistent.append(where)
            if not ("ManaCost" in e["offence"] and "castTime" in e["main_skill"] and "levelRow" in e["main_skill"]):
                missing.append((where, ["cost/time"]))
    ok("every evaluation has the core offence keys + cost/cast-time fields", not missing, missing[:5])
    ok("every evaluation has CALCS per-type Min/Max/HitAverage for all five damage types", not no_types, no_types[:5])
    ok("CALCS env evaluates the same main skill and TotalDPS as the MAIN env", not inconsistent, inconsistent[:5])


# @spec CAP-06#6.3, CAP-06#6.4, CAP-06#2.1
def test_support_reason_consistency():
    bad, n = [], 0
    for path in snapshot_paths():
        _, snap = load(path)
        builds = snap["builds"] if "builds" in snap else {"_": snap}
        for bid, b in builds.items():
            for g in b["variants"]["saved"]["skills"]["groups"]:
                for a in g["active_skills"]:
                    for s in a["supports"] + a["rejected_supports"]:
                        n += 1
                        if not s["reason_consistent"]:
                            bad.append((bid, g["label"], a["id"], s["id"], s["reason"]))
    ok(f"support reason labels agree with PoB's effectList verdict ({n} support records)", n > 50 and not bad, bad[:5])


# ---------------------------------------------------------------- moonlaif
# @spec CAP-06#10.5, CAP-08#10.2, CAP-12#6.4, CAP-12#4
def test_moonlaif_frost_bomb_anchor():
    text, snap = load(C.MOON_SNAP)
    e = ev(snap, "saved", 5)
    off = e["offence"]
    ok("moonlaif group 5 main skill is Frost Bomb", e["main_skill"]["id"] == "FrostBombPlayer" and e["group"] == 5)
    ok("Frost Bomb TotalDPS == CombinedDPS == 575.60316666666677 (17 digits)",
       off["TotalDPS"] == off["CombinedDPS"] == 575.60316666666677, (off["TotalDPS"], off["CombinedDPS"]))
    ok(f"Frost Bomb TotalDPS at 14 significant digits == {ANCHOR_14}", "%.14g" % off["TotalDPS"] == ANCHOR_14, "%.14g" % off["TotalDPS"])
    ok("Frost Bomb within float class (rel 1e-9) of the README anchor",
       abs(off["TotalDPS"] - float(ANCHOR_14)) <= 1e-9 * max(1.0, float(ANCHOR_14)))
    ok("anchor literal stored as 17-digit text", '"TotalDPS": 575.60316666666677' in text)
    _, p0 = load("fixtures/snapshots/moonlaif.phase0.oracle.json")
    q = next(x for x in p0["queries"] if x["id"] == "summary.main5.fulldps5")
    ok("Phase 2 Frost Bomb TotalDPS bit-identical to the Phase 0 summary capture",
       q["outputs"]["player"]["TotalDPS"] == off["TotalDPS"])
    ok("Frost Bomb CritChance 13 / Speed 0.43333333333333335 / ManaCost 385",
       (off["CritChance"], off["Speed"], off["ManaCost"]) == (13, 0.43333333333333335, 385))


# @spec CAP-12#6.4, CAP-12#6.2, CAP-10#6.4
def test_moonlaif_zero_dps_groups_and_presets():
    _, snap = load(C.MOON_SNAP)
    ok("moonlaif variants saved/mapping/pinnacle/uber", snap["variant_order"] == ["saved", "mapping", "pinnacle", "uber"])
    zero = {(v, g): (ev(snap, v, g)["offence"]["TotalDPS"], ev(snap, v, g)["offence"]["CombinedDPS"])
            for v in snap["variant_order"] for g in (2, 6, 9)}
    ok("groups 2, 6, 9 (curse / offering / Blasphemy) TotalDPS = CombinedDPS = 0 under every variant",
       all(t == 0 and c == 0 for t, c in zero.values()), {k: v for k, v in zero.items() if v != (0, 0)})
    boss = {v: ev(snap, v, 5)["enemy"]["enemyIsBoss"] for v in snap["variant_order"]}
    ok("preset applied through the config dropdown path", (boss["mapping"], boss["pinnacle"], boss["uber"]) == ("None", "Pinnacle", "Uber"), boss)
    dps = {v: ev(snap, v, 5)["offence"]["TotalDPS"] for v in snap["variant_order"]}
    ok("Frost Bomb DPS mapping > pinnacle > uber", dps["mapping"] > dps["pinnacle"] > dps["uber"] > 0, dps)
    ok("saved config is Pinnacle (default preset) and matches the pinnacle variant exactly",
       boss["saved"] == "Pinnacle" and dps["saved"] == dps["pinnacle"], (boss["saved"], dps))
    more = ev(snap, "uber", 5)["enemy"]["damageTakenMore"]
    ok("uber enemy DamageTaken MORE = 0.3 (-70%)", abs(more - 0.3) < 1e-12, more)
    pin = ev(snap, "pinnacle", 5)["enemy"]
    ok("pinnacle: enemy level 82, exposure applied by Frost Bomb", pin["level"] == 82 and pin["types"]["Cold"]["hasExposure"])


# @spec CAP-08#10.1, CAP-12#6.4
def test_moonlaif_player_pools_match_phase1():
    _, snap = load(C.MOON_SNAP)
    _, p1 = load(C1.MOON_SNAP)
    want = p1["probe"]["player"]
    got = ev(snap, "saved", 5)["player"]
    diff = {k: (got.get(k), want[k]) for k in want if k != "TotalEHP" and got.get(k) != want[k]}
    ok("Phase 1 player pools identical with Frost Bomb as main skill", not diff, diff)


# @spec CAP-06#10.1, CAP-06#6.1, CAP-06#6.2, CAP-06#6.5, CAP-06#4.1, CAP-06#4.3, CAP-06#5
def test_moonlaif_skill_resolution():
    _, snap = load(C.MOON_SNAP)
    sk = snap["variants"]["saved"]["skills"]
    ok("moonlaif skills: 10 socket groups, all in weapon set 1", len(sk["groups"]) == 10 and all(g["usingSkillSet"] == 1 for g in sk["groups"]))
    fb = sk["groups"][4]["active_skills"][0]
    ok("group 5 Frost Bomb L23 Q20 stat set 1", (fb["id"], fb["level"], fb["quality"], fb["statSetIndex"]) == ("FrostBombPlayer", 23, 20, 1))
    ok("group 5 supports: Overabundance II, Spell Echo, Potent Exposure, Cooldown Recovery II, Long Fuse II",
       [s["id"] for s in fb["supports"]] == ["SupportIncreaseLimitPlayerTwo", "SupportSpellEchoPlayer", "SupportPotentExposurePlayer",
                                              "SupportCooldownRecoveryPlayerTwo", "SupportLongFusePlayerTwo"] and not fb["rejected_supports"])
    ok("Frost Bomb skill types include Spell/Cold/Cooldown", {"Spell", "Cold", "Cooldown"} <= set(fb["skillTypes"]), fb["skillTypes"])
    ok("group 9: Blasphemy + Temporal Chains active skills", [a["id"] for a in sk["groups"][8]["active_skills"]] == ["BlasphemyPlayer", "TemporalChainsPlayer"])
    ok("MaxLineageCount 1", sk["maxLineageCount"] == 1)


# ---------------------------------------------------------------- corpus
# @spec CAP-12#6.1, CAP-12#5
def test_corpus_entries():
    corpus = S.load_corpus()
    ok("moonlaif stays gating_phase 0", S.corpus_entry(corpus, "moonlaif")["gating_phase"] == 0)
    for cid in CORPUS_IDS:
        e = S.corpus_entry(corpus, cid)
        ok(f"corpus {cid}: gating_phase 2, pob_xml, real XML fixture with matching sha256",
           e["gating_phase"] == 2 and e["format"] == "pob_xml" and e["input"]["path"] == f"fixtures/{cid}.xml"
           and S.sha256_file(C.rel(e["input"]["path"])) == e["input"]["sha256"])
        ok(f"corpus {cid}: snapshot + saved/mapping/pinnacle/uber variants",
           e["snapshots"]["2"] == f"fixtures/snapshots/{cid}.phase2.oracle.json" and e["config_variants"][:4] == ["saved", "mapping", "pinnacle", "uber"])
        _, snap = load(e["snapshots"]["2"])
        ok(f"corpus {cid}: snapshot corpus_id/input sha match the entry",
           snap["corpus_id"] == cid and snap["input"]["sha256"] == e["input"]["sha256"])
        text = open(C.rel(e["input"]["path"]), encoding="utf-8").read()
        ok(f"corpus {cid}: XML is a PoB build (PathOfBuilding2 root, Skills, Items, Tree)",
           "<PathOfBuilding2" in text and "<Skills" in text and "<Items" in text and "<Tree" in text)
        ok(f"corpus {cid}: zero unparsed item/custom lines", all(not v["unparsed"] for v in snap["variants"].values()))


# @spec CAP-08#10.2, CAP-08#6.3, CAP-12#6.1
def test_corpus_attack():
    _, snap = load("fixtures/snapshots/phase2_attack.phase2.oracle.json")
    e = ev(snap, "saved", "Lightning Arrow")
    off, c = e["offence"], e["calcs"]
    ok("attack: Lightning Arrow main skill, bow MainHand pass", e["main_skill"]["id"] == "LightningArrowPlayer" and "MainHand" in e["hands"])
    ok("attack: accuracy-limited hit chance (5 < HitChance < 100)", 5 < off["HitChance"] < 100, off["HitChance"])
    ok("attack: crit chance > 5 and crit multiplier > 1", off["CritChance"] > 5 and off["CritMultiplier"] > 1)
    ok("attack: physical, lightning and cold hit damage (conversion + gain as extra)",
       all(c[f"{t}HitAverage"] > 0 for t in ("Physical", "Lightning", "Cold")), {t: c[f"{t}HitAverage"] for t in DAMAGE_TYPES})
    ok("attack: 5 accepted supports, none rejected",
       len(e["main_skill"]["supports"]) == 5 and not e["main_skill"]["rejected_supports"])
    dps = {v: ev(snap, v, "Lightning Arrow")["offence"]["TotalDPS"] for v in snap["variant_order"]}
    ok("attack: TotalDPS mapping > pinnacle > uber", dps["mapping"] > dps["pinnacle"] > dps["uber"] > 0, dps)
    ok("attack: Ice Shot evaluated (second group)", ev(snap, "saved", "Ice Shot")["main_skill"]["id"] == "IceShotPlayer")


# @spec CAP-08#10.2, CAP-08#6.4, CAP-12#6.1
def test_corpus_dot():
    _, snap = load("fixtures/snapshots/phase2_dot.phase2.oracle.json")
    fb, pb, co = (ev(snap, "saved", x)["offence"] for x in ("Fireball", "Poisonburst Arrow", "Contagion"))
    ok("dot: Fireball ignite (IgniteDPS > 0, IgniteChance > 0)", fb["IgniteDPS"] > 0 and fb["IgniteChance"] > 0, fb.get("IgniteDPS"))
    ok("dot: Poisonburst Arrow poison + bleed", pb["PoisonDPS"] > 0 and pb["BleedDPS"] > 0, (pb.get("PoisonDPS"), pb.get("BleedDPS")))
    ok("dot: Contagion is a pure DoT skill (TotalDPS 0, TotalDot > 0)", co["TotalDPS"] == 0 and co["TotalDot"] > 0)
    ok("dot: CombinedDPS = TotalDPS + TotalDotDPS for the ailment groups",
       all(abs(o["CombinedDPS"] - (o["TotalDPS"] + o["TotalDotDPS"])) <= 1e-9 * o["CombinedDPS"] for o in (fb, pb)))
    m, u = ev(snap, "mapping", "Fireball")["offence"], ev(snap, "uber", "Fireball")["offence"]
    ok("dot: mapping ignite chance > uber (ailment threshold by preset)", m["IgniteChance"] > u["IgniteChance"], (m["IgniteChance"], u["IgniteChance"]))


# ---------------------------------------------------------------- adversarial
# @spec CAP-12#6.1, CAP-12#6.2, CAP-03#11.3
def test_adversarial_inventory():
    _, snap = load(C.ADV_SNAP)
    rec = C.load_recipes(C.ADV_RECIPES)
    ok("adversarial: 8 builds p2_01..p2_08, all recipes captured",
       snap["build_order"] == [b["id"] for b in rec["builds"]] and len(snap["builds"]) == 8)
    for bid, b in snap["builds"].items():
        ok(f"{bid}: XML fixture sha256 matches, recipe hash matches, zero unparsed lines",
           S.sha256_file(C.rel(b["input"]["path"])) == b["input"]["sha256"]
           and b["recipe_sha256"] == C.recipe_hash(next(r for r in rec["builds"] if r["id"] == bid))
           and all(not v["unparsed"] for v in b["variants"].values()))
        ok(f"{bid}: every variant evaluates every listed group", all(len(v["evaluations"]) == len(b["evaluate"]) for v in b["variants"].values()))


# @spec CAP-08#6.3, CAP-12#6.1
def test_adversarial_attack_traps():
    _, snap = load(C.ADV_SNAP)
    B = "p2_01_2h_melee_phys"
    hc = {v: ev(snap, v, "Boneshatter", B)["offence"]["HitChance"] for v in ("saved", "evasive_enemy", "low_accuracy")}
    ok("p2_01: hit chance falls with enemy evasion and with lower accuracy",
       hc["saved"] > hc["evasive_enemy"] >= 5 and hc["saved"] > hc["low_accuracy"] >= 5, hc)
    c = ev(snap, "saved", "Boneshatter", B)["calcs"]
    ok("p2_01: Brutality - physical only", c["PhysicalHitAverage"] > 0 and all(c[f"{t}HitAverage"] == 0 for t in DAMAGE_TYPES[1:]))
    B = "p2_02_bow_conversion"
    sv = ev(snap, "saved", "Bow Shot", B)["calcs"]
    nc = ev(snap, "no_conversion", "Bow Shot", B)["calcs"]
    ok("p2_02: conversion chain puts damage in every later type", all(sv[f"{t}HitAverage"] > 0 for t in DAMAGE_TYPES[1:]),
       {t: sv[f"{t}HitAverage"] for t in DAMAGE_TYPES})
    ok("p2_02: no_conversion variant is pure physical", nc["PhysicalHitAverage"] > 0 and all(nc[f"{t}HitAverage"] == 0 for t in DAMAGE_TYPES[1:]))
    ok("p2_02: >100% physical conversion leaves no unconverted physical (gain-as-extra keeps none)", sv["PhysicalHitAverage"] == 0,
       sv["PhysicalHitAverage"])
    B = "p2_03_dual_wield"
    h = ev(snap, "saved", "Dual Mace Strike", B)["hands"]
    ok("p2_03: MainHand and OffHand passes with different damage/speed",
       h["MainHand"]["TotalDPS"] > 0 and h["OffHand"]["TotalDPS"] > 0 and h["MainHand"]["Speed"] != h["OffHand"]["Speed"]
       and h["MainHand"]["AverageHit"] != h["OffHand"]["AverageHit"])


# @spec CAP-08#6.3, CAP-10#6.4, CAP-12#6.2
def test_adversarial_spell_traps():
    _, snap = load(C.ADV_SNAP)
    B = "p2_04_spell_crit_pen_exposure"
    arc, fb = ev(snap, "saved", "Arc", B), ev(snap, "saved", "Frostbolt", B)
    ok("p2_04: Frostbolt spell crit > 0, Arc + Pinpoint Critical crit 0", fb["offence"]["CritChance"] > 0 and arc["offence"]["CritChance"] == 0)
    ok("p2_04: Arc lightning penetration >= 10 (amulet) from the skill ModDB", arc["enemy"]["types"]["Lightning"]["penetration"] >= 10)
    ux = ev(snap, "uber_exposed", "Arc", B)["enemy"]
    ok("p2_04: uber + configured exposure: DamageTaken MORE 0.3 and lightning exposure applied",
       abs(ux["damageTakenMore"] - 0.3) < 1e-12 and ux["types"]["Lightning"]["hasExposure"], ux["types"]["Lightning"])
    d = {v: ev(snap, v, "Arc", B)["offence"]["TotalDPS"] for v in ("mapping", "pinnacle", "uber", "uber_exposed")}
    ok("p2_04: Arc DPS mapping > pinnacle > uber, exposure raises uber", d["mapping"] > d["pinnacle"] > d["uber"] and d["uber_exposed"] > d["uber"], d)


# @spec CAP-08#6.4, CAP-08#10.2, CAP-06#6.5
def test_adversarial_ailment_traps():
    _, snap = load(C.ADV_SNAP)
    B = "p2_05_ignite"
    ig = {x: ev(snap, "saved", x, B)["offence"].get("IgniteDPS", 0) for x in ("Fireball", "Fireball Explosion", "Flameblast")}
    ok("p2_05: IgniteDPS > 0 in all three groups", all(v > 0 for v in ig.values()), ig)
    ok("p2_05: Fireball Explosion uses stat set 2", ev(snap, "saved", "Fireball Explosion", B)["main_skill"]["statSetIndex"] == 2)
    ok("p2_05: Flameblast stage count 10 saved and read back", group(snap, "Flameblast", B)["gems"][0]["skillStageCount"] == 10)
    fbg = group(snap, "Fireball", B)["active_skills"][0]
    ok("p2_05: Immolate rejected on Fireball (required skill type missing)",
       [(s["id"], s["reason"]) for s in fbg["rejected_supports"]] == [("SupportImmolatePlayer", "required_skill_type_missing")])
    B = "p2_06_bleed_poison"
    pb = ev(snap, "saved", "Poison Burst", B)["offence"]
    ok("p2_06: poison + bleed on Poison Burst (stat set 2)", pb["PoisonDPS"] > 0 and pb["BleedDPS"] > 0)
    mv = ev(snap, "moving_enemy", "Poison Burst", B)["offence"]
    ok("p2_06: moving enemy (aggravated bleed) raises BleedDPS", mv["BleedDPS"] > pb["BleedDPS"], (pb["BleedDPS"], mv["BleedDPS"]))
    B = "p2_07_ailment_buildup"
    ok("p2_07: Frostbolt freeze buildup > 0, Spark electrocute buildup > 0",
       ev(snap, "saved", "Frostbolt", B)["offence"]["FreezeBuildupAvg"] > 0 and ev(snap, "saved", "Spark", B)["offence"]["ElectrocuteBuildupAvg"] > 0)
    fz = {v: ev(snap, v, "Frostbolt", B)["offence"]["FreezeBuildupAvg"] for v in ("mapping", "boss", "pinnacle")}
    ok("p2_07: freeze buildup mapping > boss > pinnacle (PoiseThreshold MORE)", fz["mapping"] > fz["boss"] > fz["pinnacle"], fz)
    ok("p2_07: Glacier rejected on Frostbolt", any(s["id"] == "SupportGlacierPlayer" for s in group(snap, "Frostbolt", B)["active_skills"][0]["rejected_supports"]))


# @spec CAP-06#6.2, CAP-06#6.3, CAP-06#6.4, CAP-06#6.5, CAP-06#4.2, CAP-06#6.1
def test_adversarial_support_traps():
    _, snap = load(C.ADV_SNAP)
    B = "p2_08_support_traps"
    g = group(snap, "Family Traps", B)
    gems = g["gems"]
    sup = {(x["nameSpec"], x["quality"]): x for x in gems[1:]}
    ok("p2_08: Fireball authored 15/23 C+1 -> effective level 17 (corrupt +1, focus +1), quality 23",
       (gems[0]["level"], gems[0]["corruptLevel"], gems[0]["effective_level"], gems[0]["effective_quality"]) == (15, 1, 17, 23))
    ok("p2_08: family supersede - Armour Break I and Ignite I superseded by the later family member",
       sup[("Armour Break I", 0)]["superseded"] and sup[("Ignite I", 0)]["superseded"]
       and not sup[("Breachlord's Rift", 0)]["superseded"] and not sup[("Ignite II", 0)]["superseded"])
    ok("p2_08: same support twice - quality 20 copy wins", sup[("Fire Penetration I", 0)]["superseded"] and not sup[("Fire Penetration I", 20)]["superseded"])
    ok("p2_08: disabled Fire Penetration II excluded", not sup[("Fire Penetration II", 0)]["enabled"])
    a = g["active_skills"][0]
    ok("p2_08: accepted supports in socket order",
       [s["id"] for s in a["supports"]] == ["SupportBreachlordsRift", "SupportIgnitePlayerTwo", "SupportFirePenetrationPlayer", "SupportBrutalityPlayer"],
       [s["id"] for s in a["supports"]])
    ok("p2_08: Rapid Attacks rejected on a spell", [(s["id"], s["reason"]) for s in a["rejected_supports"]] == [("SupportRapidAttacksPlayer", "required_skill_type_missing")])
    e = ev(snap, "saved", "Family Traps", B)
    ok("p2_08: Brutality on a fire spell zeroes the hit", e["offence"]["TotalDPS"] == 0)
    ok("p2_08: lineage limit + socket limit warnings", {"lineageSupportGemLimitWarning", "socketLimitWarning"} <= set(e["itemWarnings"]), list(e["itemWarnings"]))
    ok("p2_08: Fireball stat sets 2 and 3 evaluated",
       (ev(snap, "saved", "Fireball Explosion", B)["main_skill"]["statSetIndex"], ev(snap, "saved", "Fireball Firebolts", B)["main_skill"]["statSetIndex"]) == (2, 3))
    ol = group(snap, "Over Level", B)
    ok("p2_08: authored Spark 45 stored clamped to 40 by PoB; Overabundance I superseded by II, II rejected on Spark",
       ol["gems"][0]["level"] == 40 and ol["gems"][1]["superseded"]
       and [(s["id"], s["reason"]) for s in ol["active_skills"][0]["rejected_supports"]] == [("SupportIncreaseLimitPlayerTwo", "required_skill_type_missing")])


# ---------------------------------------------------------------- tooling
# @spec CAP-12#4, CAP-12#5
def test_capture_selftest_offline():
    r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase2_oracle.py"), "--selftest"], capture_output=True, text=True)
    ok("capture_phase2_oracle.py --selftest exits 0", r.returncode == 0, r.stdout[-400:] + r.stderr[-400:])


# @spec CAP-12#11, CAP-12#4, CAP-12#5
def test_check_stability_live():
    r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase2_oracle.py"), "--check"], capture_output=True, text=True)
    stable = [ln for ln in r.stdout.splitlines() if ln.startswith("STABLE")]
    ok(f"capture_phase2_oracle.py --check: live oracle re-capture identical ({len(stable)} STABLE lines)",
       r.returncode == 0 and len(stable) == len(snapshot_paths()) + 1, r.stdout[-1500:] + r.stderr[-800:])


# @spec CAP-12#16.1
def main():
    live = "--no-live" not in sys.argv[1:]
    test_snapshots_canonical_17_digit()
    test_offence_keys_present()
    test_support_reason_consistency()
    test_moonlaif_frost_bomb_anchor()
    test_moonlaif_zero_dps_groups_and_presets()
    test_moonlaif_player_pools_match_phase1()
    test_moonlaif_skill_resolution()
    test_corpus_entries()
    test_corpus_attack()
    test_corpus_dot()
    test_adversarial_inventory()
    test_adversarial_attack_traps()
    test_adversarial_spell_traps()
    test_adversarial_ailment_traps()
    test_adversarial_support_traps()
    test_capture_selftest_offline()
    if live:
        test_check_stability_live()
    n, good = len(results), sum(results)
    print(f"\n{good}/{n} passed" + ("" if good == n else f", {n - good} FAILED") + ("" if live else " (live --check skipped)"))
    return 0 if good == n else 1


if __name__ == "__main__":
    sys.exit(main())
