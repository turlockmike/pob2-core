#!/usr/bin/env python3
"""test_phase3_oracle.py — verify the Phase 3 oracle snapshots (moonlaif + 8 adversarial builds) load, are canonical 17-digit, pin moonlaif's reservation/curse/Frost Bomb anchors and the red-team traps, and re-capture stably.

USAGE
  tools/oracle/test_phase3_oracle.py              all checks, including the live `capture_phase3_oracle.py --check`
  tools/oracle/test_phase3_oracle.py --no-live    skip the live oracle re-capture (offline checks only)
"""
import math
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase2_oracle as C2  # noqa: E402
import capture_phase3_oracle as C  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

results = []
ANCHOR_14 = "575.60316666667"  # README §3 Phase 2 gate / CAP-12 §6.4 (14 significant digits)
MOON_GROUP_SPIRIT = {"3": 12, "4": 54, "7": 26, "8": 35, "9": 74, "10": 18}  # per-socket-group Spirit, sum 219
ADV_IDS = ["p3_01_spirit_reservation_stacking", "p3_02_blasphemy_multi_curse", "p3_03_selfcast_curses_marks",
           "p3_04_heralds_cross_weapon_set", "p3_05_power_frenzy_endurance_charges", "p3_06_flasks_charms_in_combat",
           "p3_07_life_reservation_rounding", "p3_08_full_debuff_stack"]
LIVE_TESTS = ("test_reservation_invariants", "test_curse_slot_invariants", "test_charge_invariants",
              "test_flask_charm_invariants")


# @spec CAP-12#16.1
def ok(name, cond, detail=""):
    results.append(bool(cond))
    print(f"{'PASS' if cond else 'FAIL'} {name}" + (f"  ({detail})" if detail and not cond else ""))


# @spec CAP-12#5
def load(path):
    text = open(C.rel(path), encoding="ascii").read()
    return text, S.loads(text)


_cache = {}


# @spec CAP-12#5
def snap(path):
    if path not in _cache:
        _cache[path] = load(path)
    return _cache[path][1]


# Every (where, evaluation) pair: moonlaif has `variants`, adversarial has `builds`.
# @spec CAP-12#6.3
def evaluations(s):
    builds = s["builds"] if "builds" in s else {s.get("corpus_id", "?"): s}
    for bid, b in builds.items():
        for vid, v in b["variants"].items():
            for g, e in v["evaluations"].items():
                yield f"{bid}/{vid}/g{g}", e


# @spec CAP-12#6.3
def ev(s, variant, label_or_group, build=None):
    b = s["builds"][build] if build else s
    v = b["variants"][variant]
    g = label_or_group if isinstance(label_or_group, int) else v["labels"].index(label_or_group) + 1
    return v["evaluations"][str(g)]


# @spec CAP-06#10.3, CAP-06#6.6
def skill(e, sid):
    return next(x for x in e["phase3"]["reservation"]["skills"] if x["id"] == sid)


# ---------------------------------------------------------------- shape / precision
# @spec CAP-12#4, CAP-12#5, CAP-12#11
def test_snapshots_canonical_17_digit():
    for path in (C.MOON_SNAP, C.ADV_SNAP):
        text, s = load(path)
        probs = C.validate(text)
        ok(f"{path}: validates clean (schema {C.SCHEMA}, canonical, content hash, invariants)", probs == [], probs)
        lits = S.float_literals(text)
        n17 = sum(S.sig_digits(x) == 17 for x in lits)
        ok(f"{path}: has 17-significant-digit floats ({n17})", n17 >= 10)
        ok(f"{path}: no float literal below %.17g canonical form", S.bad_float_literals(text) == [])
        ok(f"{path}: pinned fork commit", s["fork_commit"] == S.load_corpus()["fork"]["commit"])
        ok(f"{path}: probe/server sha256 pins match the live Lua files",
           s["oracle"]["phase3_probe_lua_sha256"] == S.sha256_file(C.PROBE_LUA)
           and s["oracle"]["phase3_server_lua_sha256"] == S.sha256_file(C.SERVER)
           and s["oracle"]["phase2_probe_lua_sha256"] == S.sha256_file(C.PROBE2_LUA))
    adv = snap(C.ADV_SNAP)
    ok("adversarial capture restarted the oracle every 2-3 builds",
       adv["oracle"]["restart_every_builds"] in (2, 3)
       and adv["timing"]["oracle_processes"] == math.ceil(len(ADV_IDS) / adv["oracle"]["restart_every_builds"]),
       adv["timing"].get("oracle_processes"))


# @spec CAP-12#16.1, CAP-06#10.3, CAP-06#10.6, CAP-10#6.8, CAP-05#6.6
def test_live_invariants_all_pass():
    bad, n = [], 0
    for path in (C.MOON_SNAP, C.ADV_SNAP):
        s = snap(path)
        for where, e in evaluations(s):
            inv = e["phase3"]["invariants"]
            n += 1
            if sorted(inv) != sorted(LIVE_TESTS) or not all(r["ok"] for r in inv.values()):
                bad.append((where, {k: v for k, v in inv.items() if not v["ok"]}))
        ok(f"{path}: invariant_failures is empty", s["invariant_failures"] == [], s["invariant_failures"][:3])
    ok(f"all {len(LIVE_TESTS)} probe Lua invariants pass on every evaluation ({n})", n > 100 and not bad, bad[:3])


# @spec CAP-06#10.3, CAP-08#10.2
def test_phase3_keys_present():
    missing = []
    want = ("EnemyCurseLimit", "PowerChargesMax", "FrenzyChargesMax", "EnduranceChargesMax", "PowerCharges",
            "FrenzyCharges", "EnduranceCharges", "LifeRegenRecovery", "ManaRegenRecovery", "EnergyShieldRegenRecovery")
    for path in (C.MOON_SNAP, C.ADV_SNAP):
        for where, e in evaluations(snap(path)):
            p3 = e["phase3"]
            pools = p3["reservation"]["pools"]
            miss = [k for k in want if k not in p3["named"]]
            for pool in ("Life", "Mana", "Spirit"):
                miss += [f"{pool}{suf}" for suf in ("max", "Reserved", "Unreserved", "ReservedPercent") if suf not in pools[pool]]
            if miss or "offence" not in e or "player" not in e:
                missing.append((where, miss))
    ok("every evaluation has reservation pools, charges, curse limit, recovery and Phase 1/2 player+offence", not missing, missing[:3])


# ---------------------------------------------------------------- moonlaif
# @spec CAP-06#10.3, CAP-06#6.6, CAP-12#6.4
def test_moonlaif_reservation_exact():
    s = snap(C.MOON_SNAP)
    for vid in s["variant_order"]:
        for g in map(str, C.MOON_GROUPS):
            e = s["variants"][vid]["evaluations"][g]
            sp = e["phase3"]["reservation"]["pools"]["Spirit"]
            pl = e["player"]
            ok(f"moonlaif {vid}/g{g}: Spirit=451 SpiritReserved=219 SpiritUnreserved=232",
               (sp["max"], sp["Reserved"], sp["Unreserved"]) == (451, 219, 232)
               and (pl["Spirit"], pl["SpiritReserved"], pl["SpiritUnreserved"]) == (451, 219, 232), (sp, pl.get("Spirit")))
    e = ev(s, "saved", C.MOON_ANCHOR["frost_bomb_group"])
    r = e["phase3"]["reservation"]
    mana, life = r["pools"]["Mana"], r["pools"]["Life"]
    ok("moonlaif ManaReserved=0 ManaUnreserved=912, LifeReserved=0 LifeUnreserved=1747",
       (mana["Reserved"], mana["Unreserved"], life["Reserved"], life["Unreserved"]) == (0, 912, 0, 1747), (mana, life))
    ok("moonlaif SpiritReservedPercent = 219/451*100", r["pools"]["Spirit"]["ReservedPercent"] == 219 / 451 * 100)
    groups = {k: g["Spirit"] for k, g in r["groups"].items() if g["Spirit"]}
    ok("moonlaif per-socket-group Spirit reservation {3:12, 4:54, 7:26, 8:35, 9:74, 10:18}", groups == MOON_GROUP_SPIRIT, groups)
    ok("moonlaif per-group Spirit sums to SpiritReserved", sum(groups.values()) == 219)
    ok("moonlaif counted skills reproduce PoB's accumulators", all(r["counted_consistent"].values()))
    bd = e["phase3"]["reservation_breakdown"]["Spirit"]
    ok("moonlaif CALCS breakdown rows total 219", sum(x["total"] for x in bd) == 219, bd)


# @spec CAP-06#10.6, CAP-06#6.8, CAP-12#6.4
def test_moonlaif_blasphemy_temporal_chains():
    s = snap(C.MOON_SNAP)
    for vid in s["variant_order"]:
        c = ev(s, vid, C.MOON_ANCHOR["blasphemy_group"])["phase3"]["curses"]
        tc = [x for x in c["candidates"] if x["buff"] == "Temporal Chains"]
        ok(f"moonlaif {vid}: Blasphemy aura-curse Temporal Chains occupies the curse slot",
           c["applied_order"] == ["Temporal Chains"] and tc and tc[0]["isAura"] and tc[0]["applied"], c["applied_order"])
        ok(f"moonlaif {vid}: self-cast Elemental Weakness is dropped at EnemyCurseLimit 1",
           c["EnemyCurseLimit"] == 1 and any(x["buff"] == "Elemental Weakness" and not x["applied"] for x in c["candidates"]))
    bl = skill(ev(s, "saved", 9), "BlasphemyPlayer")
    ok("moonlaif Blasphemy reserves 74 Spirit for 1 supported curse",
       bl["counted"] and bl["blasphemyInstances"] == 1 and bl["pools"]["Spirit"]["reservedBase"] == 74, bl["pools"]["Spirit"])
    mapping = ev(s, "mapping", 9)["phase3"]["curses"]["candidates"][0]["enemyCurseEffectOnSelfMore"]
    uber = ev(s, "uber", 9)["phase3"]["curses"]["candidates"][0]["enemyCurseEffectOnSelfMore"]
    ok("boss presets lower curse effect on the enemy (CurseEffectOnSelf MORE)", mapping == 1 and uber < 1, (mapping, uber))
    tc_mod = lambda vid: [m for m in ev(s, vid, 9)["phase3"]["curses"]["slots"][0]["mods"] if m["name"] == "TemporalChainsActionSpeed"]
    ok("Temporal Chains action-speed mod is weaker on an uber boss than in mapping",
       tc_mod("mapping") and tc_mod("uber") and abs(tc_mod("uber")[0]["value"]) < abs(tc_mod("mapping")[0]["value"]))


# @spec CAP-06#10.5, CAP-12#6.4, CAP-12#6.3
def test_moonlaif_frost_bomb_and_phase2_agreement():
    s = snap(C.MOON_SNAP)
    e = ev(s, "saved", C.MOON_ANCHOR["frost_bomb_group"])
    dps = e["offence"]["TotalDPS"]
    ok("moonlaif Frost Bomb TotalDPS = CombinedDPS = anchor (rel 1e-9)",
       e["main_skill"]["id"] == "FrostBombPlayer" and abs(dps - C.MOON_ANCHOR["TotalDPS"]) <= 1e-9 * dps
       and e["offence"]["CombinedDPS"] == dps and "%.14g" % dps == ANCHOR_14, dps)
    p2 = S.loads(open(C.rel(C2.MOON_SNAP), encoding="ascii").read())
    diff = []
    for vid in s["variant_order"]:
        for g in ("5", "9", "2"):
            a, b = s["variants"][vid]["evaluations"][g], p2["variants"][vid]["evaluations"][g]
            if a["offence"] != b["offence"] or a["player"] != b["player"]:
                diff.append(f"{vid}/g{g}")
    ok("Phase 3 offence + player outputs equal the Phase 2 snapshot for every shared variant/group", not diff, diff)


# ---------------------------------------------------------------- adversarial builds
# @spec CAP-12#6.1, CAP-12#11
def test_adversarial_inputs():
    s = snap(C.ADV_SNAP)
    rec = C.load_recipes()
    ok("adversarial snapshot has the 8 p3 builds in recipe order", s["build_order"] == ADV_IDS == [b["id"] for b in rec["builds"]])
    for bid in ADV_IDS:
        b = s["builds"][bid]
        xml = C.rel(b["input"]["path"])
        ok(f"{bid}: XML fixture exists and matches its sha256", os.path.exists(xml) and S.sha256_file(xml) == b["input"]["sha256"])
        r = next(x for x in rec["builds"] if x["id"] == bid)
        ok(f"{bid}: recipe hash and variant list match the recipes file",
           b["recipe_sha256"] == C2.recipe_hash(r) and b["variant_order"] == [v["id"] for v in r["variants"]])
        unparsed = [u for v in b["variants"].values() for u in v["unparsed"]
                    if not (u["slot"].startswith("Charm") and u["line"].startswith("Used when"))]
        ok(f"{bid}: no unparsed item/custom lines beyond charm 'Used when' implicits", not unparsed, unparsed[:3])


# @spec CAP-06#10.3, CAP-06#6.6, CAP-08#6.9
def test_p3_01_spirit_stacking():
    s, b = snap(C.ADV_SNAP), ADV_IDS[0]
    sp = lambda vid: ev(s, vid, "Fireball", b)["phase3"]["reservation"]["pools"]["Spirit"]
    saved, over, eff = sp("saved"), sp("over_reserved"), sp("spirit_efficiency")
    ok("p3_01 saved: stacked heralds/auras reserve without over-reserving", 0 < saved["Reserved"] < saved["max"] and saved["Unreserved"] > 0, saved)
    ok("p3_01 over_reserved: SpiritUnreserved < 0, SpiritReserved clamped to Spirit, ReservedPercent capped at 100",
       over["Unreserved"] < 0 and over["Reserved"] == over["max"] and over["ReservedPercent"] == 100, over)
    ok("p3_01 spirit_efficiency lowers SpiritReserved", eff["Reserved"] < saved["Reserved"], (eff["Reserved"], saved["Reserved"]))
    herald = skill(ev(s, "saved", "Fireball", b), "HeraldOfAshPlayer")["pools"]["Spirit"]
    ok("p3_01 herald efficiency = herald-only 15% + global 12%", herald["efficiency"] == 27, herald)


# @spec CAP-06#10.6, CAP-06#6.8, CAP-06#6.6
def test_p3_02_blasphemy_curses():
    s, b = snap(C.ADV_SNAP), ADV_IDS[1]
    c = lambda vid: ev(s, vid, "Essence Drain", b)["phase3"]["curses"]
    for vid, n in (("saved", 1), ("curse_limit_2", 2), ("curse_limit_3_uber", 3)):
        cc = c(vid)
        ok(f"p3_02 {vid}: EnemyCurseLimit {n} fills exactly {n} slot(s) from 5 candidates",
           cc["EnemyCurseLimit"] == n and len(cc["slots"]) == n and len(cc["candidates"]) == 5, cc["applied_order"])
    pri = {x["name"]: x["priority"] for x in c("curse_limit_3_uber")["slots"]}
    kept = c("saved")["slots"][0]
    ok("p3_02 saved: the highest-priority hex survives the limit", kept["priority"] == max(pri.values()), (kept["name"], pri))
    bl = skill(ev(s, "saved", "Essence Drain", b), "BlasphemyPlayer")
    ok("p3_02 Blasphemy reserves per supported hex (3 instances)",
       bl["blasphemyInstances"] == 3 and bl["pools"]["Spirit"]["blasphemyFlat"] and bl["pools"]["Spirit"]["reservedBase"] > 0, bl["pools"]["Spirit"])


# @spec CAP-06#10.6, CAP-06#6.8, CAP-10#6.4
def test_p3_03_curses_marks():
    s, b = snap(C.ADV_SNAP), ADV_IDS[2]
    c = lambda vid: ev(s, vid, "Lightning Arrow", b)["phase3"]["curses"]
    marks = lambda vid: [x["name"] for x in c(vid)["slots"] if x["isMark"]]
    ok("p3_03 saved: one mark slot, one of Sniper's/Voltaic Mark dropped", len(marks("saved")) == 1 and c("saved")["EnemyMarkLimit"] == 1)
    ok("p3_03 mark_limit_2: both marks applied", sorted(marks("mark_limit_2")) == ["Sniper's Mark", "Voltaic Mark"])
    more = {vid: c(vid)["candidates"][0]["enemyCurseEffectOnSelfMore"] for vid in ("mapping", "pinnacle", "uber")}
    ok("p3_03 boss curse-effect penalty: mapping 1 > pinnacle/uber", more["mapping"] == 1 and more["pinnacle"] < 1 and more["uber"] < 1, more)
    ok("p3_03 two_curses_pinnacle: two curses + one mark", len(c("two_curses_pinnacle")["slots"]) == 3)


# @spec CAP-06#6.6, CAP-06#6.1, CAP-06#6.8
def test_p3_04_cross_weapon_set():
    s, b = snap(C.ADV_SNAP), ADV_IDS[3]
    ws1, ws2 = ev(s, "saved", "Contagion", b), ev(s, "saved", "Spark II", b)
    ok("p3_04 Contagion evaluates in Weapon Set I, Spark II in Weapon Set II",
       ws1["phase3"]["weaponSet"] == 1 and ws2["phase3"]["weaponSet"] == 2)
    t1, t2 = skill(ws1, "HeraldOfThunderPlayer"), skill(ws2, "HeraldOfThunderPlayer")
    ok("p3_04 Set II herald is composed from the other env and not counted while Set I is active",
       not t1["actorIsEnvPlayer"] and not t1["counted"] and t1["weaponSet"] == 2, t1)
    ok("p3_04 Set II herald reserves Spirit in the Set II env", t2["counted"] and t2["pools"]["Spirit"]["reservedBase"] > 0, t2["pools"]["Spirit"])
    er = skill(ws2, "EternalRagePlayer")
    ok("p3_04 Eternal Rage (reservesInAllWeaponSets) reserves in the Set II env although its actor is the Set I env",
       er["reservesInAllWeaponSets"] and er["counted"] and not er["actorIsEnvPlayer"], er)
    groups = {g["label"]: (g["set1"], g["set2"]) for g in s["builds"][b]["variants"]["saved"]["skills"]["groups"]}
    ok("p3_04 pasted 'Set 2' Wind Dancer and Eternal Rage are reconciled to both sets; Spark II stays Set II",
       groups["Wind Dancer"] == (True, True) and groups["Eternal Rage"] == (True, True) and groups["Spark II"] == (False, True), groups)
    ok("p3_04 Spirit pool follows the active set's sceptre",
       ws1["phase3"]["reservation"]["pools"]["Spirit"]["max"] != ws2["phase3"]["reservation"]["pools"]["Spirit"]["max"])


# @spec CAP-10#6.8, CAP-10#6.2
def test_p3_05_charges():
    s, b = snap(C.ADV_SNAP), ADV_IDS[4]
    n = lambda vid: ev(s, vid, "Boneshatter", b)["phase3"]["named"]
    k = ("PowerCharges", "FrenzyCharges", "EnduranceCharges")
    ok("p3_05 saved: no charges without use<Type>Charges", [n("saved")[x] for x in k] == [0, 0, 0])
    a = n("all_charges")
    ok("p3_05 all_charges: counts equal maxima (Frenzy max 4 from the ring)",
       [a[x] for x in k] == [a[x + "Max"] for x in ("PowerCharges", "FrenzyCharges", "EnduranceCharges")] and a["FrenzyChargesMax"] == 4, a)
    p = n("partial_charges")
    ok("p3_05 partial_charges: overrides 1/2/1 below max", [p[x] for x in k] == [1, 2, 1] and p["TotalCharges"] == 4)
    o = n("override_above_max")
    ok("p3_05 override_above_max: PowerCharges override 6 is not clamped to max 3", o["PowerCharges"] == 6 and o["PowerChargesMax"] == 3, o)
    u = n("extra_max_uber")
    ok("p3_05 extra_max_uber: +2 Power / +1 Endurance max", (u["PowerChargesMax"], u["EnduranceChargesMax"]) == (5, 4), u)
    ok("p3_05 charges raise Boneshatter DPS", ev(s, "all_charges", "Boneshatter", b)["offence"]["TotalDPS"] > ev(s, "saved", "Boneshatter", b)["offence"]["TotalDPS"])


# @spec CAP-05#6.5, CAP-05#6.6
def test_p3_06_flasks_charms():
    s, b = snap(C.ADV_SNAP), ADV_IDS[5]
    f = lambda vid: ev(s, vid, "Lightning Spear", b)["phase3"]["flasks"]
    for vid, lim in (("saved", 2), ("charm_limit_3", 3), ("cannot_use_charms", 0)):
        ok(f"p3_06 {vid}: CharmLimit {lim}", f(vid)["charmLimitQuery"] == lim, f(vid)["charmLimitQuery"])
    ok("p3_06 two active flasks and three active charm items in every variant",
       all(len(f(v)["flasks"]) == 2 and len(f(v)["charms"]) == 3 for v in s["builds"][b]["variant_order"]))
    ok("p3_06 cannot_use_charms: no UsingCharm condition", "UsingCharm" not in f("cannot_use_charms")["using"])
    ok("p3_06 Topaz Charm (third slot) only applies at CharmLimit 3",
       "UsingTopazCharm" not in f("saved")["using"] and "UsingTopazCharm" in f("charm_limit_3")["using"])
    rubies = [c for c in f("saved")["charms"] if c["baseName"] == "Ruby Charm"]
    ok("p3_06 two Ruby Charms of different magnitude are captured for the mergeBuff largest-wins rule",
       len(rubies) == 2 and rubies[0]["buffMods"] != rubies[1]["buffMods"])


# @spec CAP-06#10.3, CAP-06#6.6, CAP-08#6.9
def test_p3_07_life_reservation():
    s, b = snap(C.ADV_SNAP), ADV_IDS[6]
    for vid in s["builds"][b]["variant_order"]:
        e = ev(s, vid, "Fireball", b)
        life = e["phase3"]["reservation"]["pools"]["Life"]
        am = skill(e, "ArchmagePlayer")["pools"]
        pct = am["Life"]["reservedPercent"]
        ok(f"p3_07 {vid}: Atziri's Communion Archmage reserves Life percent (no Spirit) and LifeReserved = ceil(Life x pct / 100)",
           pct and not am["Spirit"].get("reservedBase") and life["Reserved"] == math.ceil(life["max"] * life["actorReservedPercent"] / 100)
           and round(pct, 2) == pct, (pct, life))
    pcts = {vid: skill(ev(s, vid, "Fireball", b), "ArchmagePlayer")["pools"]["Life"]["reservedPercent"]
            for vid in ("saved", "life_eff_7", "life_eff_13", "life_eff_33_uber")}
    ok("p3_07 Life reservation efficiency 7/13/33% lowers the percent monotonically",
       pcts["saved"] > pcts["life_eff_7"] > pcts["life_eff_13"] > pcts["life_eff_33_uber"], pcts)
    mana = ev(s, "saved", "Fireball", b)["phase3"]["reservation"]["pools"]["Mana"]
    ok("p3_07 BloodMagicReserved with no Mana reservation leaves Mana unreserved", mana["Reserved"] == 0 and mana["Unreserved"] == mana["max"])


# @spec CAP-08#6.3, CAP-06#6.8, CAP-10#6.4
def test_p3_08_debuff_stack():
    s, b = snap(C.ADV_SNAP), ADV_IDS[7]
    sums = lambda vid, g="Arc": ev(s, vid, g, b)["phase3"]["enemy"]["sums"]
    ok("p3_08 full_stack: exposure lowers enemy Fire/Lightning resist below saved",
       sums("full_stack")["FireResist"] < sums("saved")["FireResist"] and sums("full_stack")["LightningResist"] < sums("saved")["LightningResist"])
    ok("p3_08 full_stack: Withered stacks raise chaos damage taken", sums("full_stack")["ChaosDamageTakenInc"] > sums("saved")["ChaosDamageTakenInc"])
    ok("p3_08 full_stack_uber: uber DamageTaken MORE 0.3", sums("full_stack_uber")["DamageTakenMore"] == 0.3)
    for g in ("Arc", "Mace Strike"):
        d = {vid: ev(s, vid, g, b)["offence"]["TotalDPS"] for vid in ("saved", "full_stack", "full_stack_pinnacle", "full_stack_uber")}
        ok(f"p3_08 {g}: debuff stack raises DPS, boss presets lower it", d["full_stack"] > d["saved"] and d["full_stack_uber"] < d["full_stack"], d)
    ok("p3_08 Elemental Weakness applied in every variant",
       all(ev(s, vid, "Arc", b)["phase3"]["curses"]["applied_order"] == ["Elemental Weakness"] for vid in s["builds"][b]["variant_order"]))


# ---------------------------------------------------------------- tooling
# @spec CAP-12#11, CAP-12#4
def test_capture_selftest():
    r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase3_oracle.py"), "--selftest"], capture_output=True, text=True)
    ok("capture_phase3_oracle.py --selftest passes", r.returncode == 0, r.stdout[-400:])


# @spec CAP-12#11, CAP-12#16.1
def test_live_check_stable():
    r = subprocess.run([sys.executable, os.path.join(HERE, "capture_phase3_oracle.py"), "--check"], capture_output=True, text=True)
    ok("capture_phase3_oracle.py --check: live oracle reproduces both snapshots exactly",
       r.returncode == 0 and r.stdout.count("STABLE") == 2, (r.stdout + r.stderr)[-800:])


# @spec CAP-12#11, CAP-12#16.1
def main():
    live = "--no-live" not in sys.argv[1:]
    for t in (test_snapshots_canonical_17_digit, test_live_invariants_all_pass, test_phase3_keys_present,
              test_moonlaif_reservation_exact, test_moonlaif_blasphemy_temporal_chains,
              test_moonlaif_frost_bomb_and_phase2_agreement, test_adversarial_inputs, test_p3_01_spirit_stacking,
              test_p3_02_blasphemy_curses, test_p3_03_curses_marks, test_p3_04_cross_weapon_set, test_p3_05_charges,
              test_p3_06_flasks_charms, test_p3_07_life_reservation, test_p3_08_debuff_stack, test_capture_selftest):
        try:
            t()
        except Exception as ex:  # a crash is a failure, never a skip
            ok(f"{t.__name__} raised {type(ex).__name__}: {ex}", False)
    if live:
        test_live_check_stable()
    fails = results.count(False)
    print(f"{'OK' if not fails else 'FAILED'}: {len(results) - fails}/{len(results)} passed" + ("" if live else " (offline; live --check skipped)"))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
