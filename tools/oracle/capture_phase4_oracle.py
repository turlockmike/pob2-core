#!/usr/bin/env python3
"""capture_phase4_oracle.py — capture Phase 4 oracle ground truth (17-digit): minions, spectres, companions, totems, the Infernal Legion derived actor and the CAP-07 §10.4 template sweep for moonlaif and the Phase 4 adversarial builds.

USAGE
  tools/oracle/capture_phase4_oracle.py              capture all three snapshots (generates missing XML fixtures)
  tools/oracle/capture_phase4_oracle.py --regen      rebuild every Phase 4 XML fixture (p4_01..p4_08 + sweep host) first
  tools/oracle/capture_phase4_oracle.py --only moonlaif|adversarial|templates
  tools/oracle/capture_phase4_oracle.py --check      re-capture live and require the stored snapshots to be reproduced
                                                     byte-for-byte (content minus capture_time/timing/diagnostics)
  tools/oracle/capture_phase4_oracle.py --selftest   offline unit checks of the snapshot helpers (no oracle)

Drives tools/oracle/lua/phase4_server.lua (pob2core.phase4_probe over phase2_probe/phase1_probe and PoB2 at the
pinned fork commit, 17-digit floats). Every build x variant starts from a fresh `load` of the stored input; a variant
then applies a CAP-10 boss preset (mapping/pinnacle/uber), config inputs, custom modifiers and/or a Full DPS
membership (`fulldps`: all | saved | list; default isolate = only the evaluated group, the baseline method), and every
listed socket group is evaluated as the main skill: summoning skill, MinionActor (template, level, ModDB rows, query
sums, every output.Minion scalar), Infernal Legion derived actors, totem outputs, player pools, Full DPS rows,
diagnostics and the probe's live invariant results. Outputs:
  fixtures/snapshots/moonlaif.phase4.oracle.json      moonlaif groups 1, 3, 4, 7, 8, 10 x saved/mapping/pinnacle/uber;
                                                      `saved` is checked against fixtures/moonlaif.baseline.json
  fixtures/adversarial/phase4_adversarial.oracle.json the 8 unseen Phase 4 adversarial builds (p4_01..p4_08)
  fixtures/adversarial/phase4_templates.oracle.json   template sweep: 32 minion + 617 spectre templates at levels
                                                      1/40/65/80/90, 20 Beast spectres as companions at 65/80, and the
                                                      minion templates at the exhausted-table level (fallback to 1)
  fixtures/adversarial/<id>.xml / .construct.json     XML built from phase4_adversarial.recipes.json (+ sweep host)
The Lua oracle process is restarted every RESTART_EVERY builds and every RESTART_EVERY_CHUNKS sweep chunks
(SWEEP_CHUNK templates each) so upstream PoB2's per-build Lua memory growth never reaches the earlyoom threshold.
`content_sha256` excludes capture_time/timing. Exit: 0 ok, 1 drift (--check) or validation failure, 2 oracle/setup error.
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.realpath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "python"))
import capture_phase1_oracle as C1  # noqa: E402
import capture_phase2_oracle as C2  # noqa: E402
import pob2core  # noqa: E402
from pob2core import EngineError  # noqa: E402
from pob2core import snapshot as S  # noqa: E402

SCHEMA = "pob2-oracle-phase4/1"
RECIPE_SCHEMA = "pob2-phase4-recipes/1"
PHASE = 4
SERVER = os.path.join(pob2core.LUA_DIR, "phase4_server.lua")
PROBE_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase4_probe.lua")
PROBE2_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase2_probe.lua")
PROBE1_LUA = os.path.join(pob2core.LUA_DIR, "pob2core", "phase1_probe.lua")
MOON_INPUT = "fixtures/moonlaif.char.json"
MOON_BASELINE = "fixtures/moonlaif.baseline.json"
MOON_SNAP = "fixtures/snapshots/moonlaif.phase4.oracle.json"
MOON_GROUPS = [1, 3, 4, 7, 8, 10]
# CAP-07 §10.1-10.3: the six moonlaif minion types (group -> template) and the two Infernal Legion groups.
MOON_ANCHOR = {"minion_groups": {"1": "RaisedSkeletonWarriors", "3": "RaisedSkeletonCleric",
                                 "4": "Metadata/Monsters/PlagueBringer/TwilightOrderPlagueBringer",
                                 "7": "RaisedSkeletonStormMage", "8": "Metadata/Monsters/BogBodies/BogCorpseOneHandAxe",
                                 "10": "RaisedSkeletonReaver"},
               "il_groups": {"4": 207688.32, "8": 152753.664}, "LifeInc": 279, "LifeMore": 1.2}
# CAP-07 §10.1 exact keys / §10.2 float keys compared with the baseline (LifeInc/LifeMore come from the Life query sums).
BASELINE_EXACT = ("Life", "Armour", "Evasion", "EnergyShield", "FireResist", "ColdResist", "LightningResist",
                  "ChaosResist", "PhysicalResist", "HitChance", "LifeInc", "LifeMore")
BASELINE_FLOAT = ("TotalDPS", "CombinedDPS", "Speed", "CritChance", "CritMultiplier", "AverageHit", "LifeRegenRecovery",
                  "LifeNetScaling", "TotalDotDPS", "EnergyShieldRegenRecovery")
BASELINE_DIGITS = 14  # moonlaif.baseline.json stores floats with 14 significant digits
ADV_DIR = "fixtures/adversarial"
ADV_RECIPES = f"{ADV_DIR}/phase4_adversarial.recipes.json"
ADV_SNAP = f"{ADV_DIR}/phase4_adversarial.oracle.json"
TPL_SNAP = f"{ADV_DIR}/phase4_templates.oracle.json"
PRESET_VARIANTS = C2.PRESET_VARIANTS
RESTART_EVERY = 2
RESTART_EVERY_CHUNKS = 2
SWEEP_CHUNK = 50
SWEEP_LEVELS = [1, 40, 65, 80, 90]
COMPANION_LEVELS = [65, 80]
COMPANION_COUNT = 20
COMPANION_EXCLUDE = ("Porcupine Crab",)
EXHAUSTED = "exhausted"
# Sweep host: one socket group per host kind; the probe swaps the template (spectreList / beastList / minionList) and
# the level (minionLevelTable[host gem level]) per recalc, so the host's own template never appears in a result.
SWEEP_HOST = {
    "id": "phase4_sweep_host",
    "intent": "Template sweep host (CAP-07 §10.4): bare Infernalist with one Skeletal Warrior, one Spectre and one "
              "Companion group and no custom modifiers, so swept values are template + level + PoB base rules only.",
    "recipe": {
        "base": {"class": "Witch", "ascendancy": "Infernalist", "level": 90, "steps": [
            {"op": "item", "slot": "Body Armour",
             "raw": "Rarity: RARE\nSpirit Robe\nTattered Robe\nQuality: 0\nImplicits: 0\n+60 to Spirit\n+60 to maximum Life"}]},
        "groups": [{"label": "Minion Host", "includeInFullDPS": True, "text": "Skeletal Warrior 20/0  1"},
                   {"label": "Spectre Host", "includeInFullDPS": False, "text": "Spectre: Lightless Moray 20/0  1"},
                   {"label": "Companion Host", "includeInFullDPS": False, "text": "Companion: Bramble Ape 20/0  1"}],
        "main": "Minion Host",
    },
}
SWEEP_HOSTS = {"minion": "Minion Host", "spectre": "Spectre Host", "companion": "Companion Host"}
rel = C1.rel
core = C1.core


class Phase4Oracle(C1.Phase1Oracle):
    """One warm phase4_server.lua process (17-digit floats); call/log/close come from the Phase 1 client."""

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


class Pool:
    """A Phase4Oracle replaced by a fresh process every `every` units of work (builds or sweep chunks).

    Log lines and boot times accumulate across processes so the snapshot diagnostics cover the whole capture."""

    # @spec CAP-12#4, CAP-12#11
    def __init__(self, every=RESTART_EVERY, factory=Phase4Oracle):
        self.every = every
        self.factory = factory
        self.orc = None
        self.used = 0
        self.restarts = 0
        self.boot_s = 0.0
        self._lines = set()
        self.ready = None

    # @spec CAP-12#4, CAP-12#11
    def next(self):
        """Oracle for the next unit: restarts the process when `every` units have run on the current one."""
        if self.orc is None or self.used >= self.every:
            self.close_proc()
            self.orc = self.factory()
            self.restarts += 1
            self.used = 0
            self.boot_s += self.orc.boot_s
            self.ready = self.orc.ready
        self.used += 1
        return self.orc

    # @spec CAP-12#4
    def close_proc(self):
        if self.orc is not None:
            self._lines.update(self.orc.log_lines())
            self.orc.close()
            self.orc = None

    # @spec CAP-12#4
    def log_lines(self):
        lines = set(self._lines)
        if self.orc is not None:
            lines.update(self.orc.log_lines())
        return sorted(lines)

    # @spec CAP-12#4
    def __enter__(self):
        return self

    # @spec CAP-12#4
    def __exit__(self, *a):
        self.close_proc()


# @spec CAP-12#4, CAP-12#5
def header(kind, pins):
    commit = S.fork_commit()
    lua = pob2core.LUA_DIR
    return {
        "schema": SCHEMA, "kind": kind, "phase": PHASE, "precision": S.PRECISION,
        "fork_commit": commit, "oracle_commit": commit, "pack_hash": None,
        "oracle": {
            "engine": "pob2core-v0 + phase1_probe + phase2_probe + phase4_probe", "version": pins["version"],
            "probe_version": pins["probe_version"], "phase2_probe_version": pins["phase2_probe_version"],
            "phase1_probe_version": pins["phase1_probe_version"], "luajit": S._luajit_version(), "float_digits": 17,
            "phase4_server_lua_sha256": S.sha256_file(SERVER), "phase4_probe_lua_sha256": S.sha256_file(PROBE_LUA),
            "phase2_probe_lua_sha256": S.sha256_file(PROBE2_LUA), "phase1_probe_lua_sha256": S.sha256_file(PROBE1_LUA),
            "init_lua_sha256": S.sha256_file(os.path.join(lua, "pob2core", "init.lua")),
            "restart_every_builds": RESTART_EVERY, "restart_every_chunks": RESTART_EVERY_CHUNKS,
            "sweep_chunk_templates": SWEEP_CHUNK,
        },
    }


# @spec CAP-12#4, CAP-12#5
def finish(snap, t_start, pool, extra_timing):
    snap["oracle_diagnostics"] = {"log_sorted": pool.log_lines()}
    snap["capture_time"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    snap["timing"] = dict(oracle_boot_s=pool.boot_s, oracle_processes=pool.restarts,
                          oracle_wall_ms=(time.perf_counter() - t_start) * 1000, **extra_timing)
    snap["content_sha256"] = S.content_hash(snap)
    return snap


# ---------------------------------------------------------------- recipes / variants
# @spec CAP-12#6.1
def load_recipes(path=ADV_RECIPES):
    d = json.load(open(rel(path)))
    if d.get("schema") != RECIPE_SCHEMA:
        raise ValueError(f"{path}: recipes schema {d.get('schema')!r} != {RECIPE_SCHEMA!r}")
    ids = [b["id"] for b in d["builds"]]
    if len(set(ids)) != len(ids):
        raise ValueError(f"{path}: duplicate recipe ids")
    for b in d["builds"]:
        vids = [v["id"] for v in b["variants"]]
        if vids[:4] != [v["id"] for v in PRESET_VARIANTS] or len(set(vids)) != len(vids):
            raise ValueError(f"{path}: {b['id']} must start with saved/mapping/pinnacle/uber and have unique variants")
        if not b["evaluate"] or b["recipe"]["main"] not in b["evaluate"]:
            raise ValueError(f"{path}: {b['id']} main group must be evaluated")
        for v in b["variants"]:
            fd = v.get("fulldps")
            if fd is not None and fd not in ("all", "saved", "isolate") and not isinstance(fd, list):
                raise ValueError(f"{path}: {b['id']}/{v['id']}: bad fulldps {fd!r}")
    return d


# Every variant x evaluated group of one stored build (Phase 2 shape plus the `fulldps` passthrough).
# @spec CAP-12#6.2, CAP-12#6.3, CAP-07#6.6, CAP-07#10.1
def capture_variants(orc, load_kw, variants, groups_of):
    out, timing = {}, {}
    for v in variants:
        tv = time.perf_counter()
        info = S.strip_timing(orc.call("load", **load_kw))
        C2.apply_variant(orc, v)
        labels = orc.call("labels")
        groups = groups_of(labels)
        entry = {"variant": v, "info": info, "labels": labels, "evaluated_groups": groups,
                 "custom_mods": orc.call("custom_mods"), "unparsed": orc.call("unparsed")}
        if v["id"] == "saved":
            entry["skills"] = orc.call("skills")
        params = {"groups": groups}
        if "fulldps" in v:
            params["fulldps"] = v["fulldps"]
        entry["evaluations"] = orc.call("evaluate", **params)
        out[v["id"]] = entry
        timing[v["id"]] = (time.perf_counter() - tv) * 1000
    return out, timing


# Invariant failures reported by the probe's live Lua tests across every evaluation of a capture.
# @spec CAP-12#16.1, CAP-07#10.1, CAP-07#10.3
def invariant_failures(variants, where=""):
    bad = []
    for vid, v in variants.items():
        for g, e in v["evaluations"].items():
            for name, r in e["invariants"].items():
                if not r["ok"]:
                    bad.append(f"{where}{vid}/g{g}: {name}: {r.get('message')}")
    return bad


# ---------------------------------------------------------------- moonlaif
# @spec CAP-07#10.1, CAP-07#10.2, CAP-12#6.4
def baseline_value(e, key):
    """The live value compared with a baseline key: an output.Minion scalar, or the minion ModDB Life query sums for
    the keys PoB2 has no output for (LifeInc = Sum INC, LifeMore = More, LifeNetScaling = (1 + INC / 100) x MORE)."""
    m = e["minion"]
    life = m["queries"]["Life"]
    if key == "LifeInc":
        return life["INC"]
    if key == "LifeMore":
        return life["MORE"]
    if key == "LifeNetScaling":
        return (1 + life["INC"] / 100) * life["MORE"]
    return m["named"].get(key, m["output"].get(key))


# @spec CAP-07#10.2, CAP-12#4
def same_at_digits(live, want, digits=BASELINE_DIGITS):
    if isinstance(live, (int, float)) and isinstance(want, (int, float)):
        return float(f"{live:.{digits}g}") == float(f"{want:.{digits}g}")
    return live == want


# Compare the `saved` evaluations with moonlaif.baseline.json (CAP-07 §10.1 exact, §10.2 float, §10.3 IL).
# @spec CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-12#6.4
def baseline_check(saved, baseline):
    rows, fails = [], []
    for g, mtype in MOON_ANCHOR["minion_groups"].items():
        e = saved["evaluations"][g]
        m = e.get("minion")
        want = baseline["minions"].get(mtype)
        if not m or m["type"] != mtype or want is None:
            fails.append(f"g{g}: minion {m and m['type']!r} != baseline {mtype!r}")
            continue
        for key in BASELINE_EXACT + BASELINE_FLOAT + ("IL_IgniteDPS",):
            if key not in want:
                continue
            if key == "IL_IgniteDPS":
                acts = [a for a in e["derived_actors"]["actors"] if a["kind"] == "infernal_legion"]
                live = acts[0]["IL_IgniteDPS"] if acts else None
            else:
                live = baseline_value(e, key)
            exact = key in BASELINE_EXACT
            good = (live == want[key]) if exact else same_at_digits(live, want[key])
            rows.append({"group": int(g), "minion": mtype, "key": key, "mode": "exact" if exact else f"{BASELINE_DIGITS}g",
                         "baseline": want[key], "live": live, "ok": good})
            if not good:
                fails.append(f"g{g} {mtype} {key}: live {live!r} != baseline {want[key]!r}")
        for key in want:
            if key not in BASELINE_EXACT + BASELINE_FLOAT + ("IL_IgniteDPS", "MinionType"):
                fails.append(f"g{g} {mtype}: baseline key {key} not compared")
    il_groups = sorted(g for g in MOON_GROUPS
                       if saved["evaluations"][str(g)]["derived_actors"]["actors"])
    if il_groups != sorted(int(g) for g in MOON_ANCHOR["il_groups"]):
        fails.append(f"IL derived actors on groups {il_groups}, expected {sorted(MOON_ANCHOR['il_groups'])}")
    return rows, fails


# @spec CAP-07#10.1, CAP-07#10.2, CAP-07#10.3, CAP-12#6.4, CAP-12#6.2
def capture_moonlaif(pool):
    t0 = time.perf_counter()
    orc = pool.next()
    text = open(rel(MOON_INPUT), encoding="utf-8").read()
    variants, timing = capture_variants(orc, {"json": text}, PRESET_VARIANTS, lambda labels: list(MOON_GROUPS))
    baseline = json.load(open(rel(MOON_BASELINE)))
    rows, fails = baseline_check(variants["saved"], baseline)
    snap = header("moonlaif", pool.ready)
    snap.update({
        "corpus_id": "moonlaif",
        "input": {"path": MOON_INPUT, "format": "ggg_json", "sha256": S.sha256_file(rel(MOON_INPUT))},
        "baseline": {"path": MOON_BASELINE, "sha256": S.sha256_file(rel(MOON_BASELINE)), "digits": BASELINE_DIGITS,
                     "compared": len(rows), "rows": rows},
        "baseline_failures": fails,
        "anchor": MOON_ANCHOR, "evaluated_groups": MOON_GROUPS,
        "variant_order": [v["id"] for v in PRESET_VARIANTS], "variants": variants,
        "invariant_failures": invariant_failures(variants),
    })
    return finish(snap, t0, pool, {"variants_ms": timing})


# ---------------------------------------------------------------- adversarial
# @spec CAP-12#6.1, CAP-12#6.2, CAP-12#6.3, CAP-07#6.6
def capture_build(orc, b, path, regen):
    xml, made = C2.ensure_xml(orc, b, path, regen)
    variants, timing = capture_variants(orc, {"xml": xml, "name": b["id"]}, b["variants"],
                                        C2.labels_to_groups(b["evaluate"]))
    return {
        "intent": b["intent"], "traps": b.get("traps", []),
        "input": {"path": path, "format": "pob_xml", "sha256": S.sha256_file(rel(path))},
        "recipe_sha256": C2.recipe_hash(b), "main": b["recipe"]["main"], "evaluate": b["evaluate"],
        "variant_order": [v["id"] for v in b["variants"]], "variants": variants,
    }, made, timing


# @spec CAP-12#6.1, CAP-12#6.2, CAP-07#10.1, CAP-07#10.3, CAP-07#10.5
def capture_adversarial(pool, regen=False):
    t0 = time.perf_counter()
    recipes = load_recipes(ADV_RECIPES)
    builds, generated, timing, failures, unparsed = {}, [], {}, [], []
    for b in recipes["builds"]:
        tb = time.perf_counter()
        orc = pool.next()
        body, made, _ = capture_build(orc, b, C2.xml_path(b, ADV_DIR), regen)
        builds[b["id"]] = body
        failures += invariant_failures(body["variants"], f"{b['id']}/")
        unparsed += [f"{b['id']}/{vid}: {v['unparsed']}" for vid, v in body["variants"].items() if v["unparsed"]]
        if made:
            generated.append(b["id"])
        timing[b["id"]] = (time.perf_counter() - tb) * 1000
    snap = header("adversarial", pool.ready)
    snap.update({"recipes": {"path": ADV_RECIPES, "sha256": S.sha256_file(rel(ADV_RECIPES))},
                 "build_order": [b["id"] for b in recipes["builds"]], "builds": builds,
                 "unparsed_failures": unparsed, "invariant_failures": failures})
    return finish(snap, t0, pool, {"builds_ms": timing, "generated_xml": generated})


# ---------------------------------------------------------------- template sweep (CAP-07 §10.4)
# @spec CAP-07#10.4, CAP-12#11
def chunks(ids, size=SWEEP_CHUNK):
    return [ids[i:i + size] for i in range(0, len(ids), size)]


# Unique-name Beast spectres, sorted by id, minus the excluded names; COMPANION_COUNT picked evenly across the list.
# @spec CAP-07#4.1, CAP-07#6.4, CAP-07#10.4
def pick_companions(templates, count=COMPANION_COUNT, exclude=COMPANION_EXCLUDE):
    names = {}
    for t in templates.values():
        names[t["template"]["name"]] = names.get(t["template"]["name"], 0) + 1
    cand = sorted(i for i, t in templates.items()
                  if t["template"].get("monsterCategory") == "Beast" and names[t["template"]["name"]] == 1
                  and t["template"]["name"] not in exclude)
    if len(cand) < count:
        raise EngineError({"code": "bad_fixture", "message": f"only {len(cand)} companion candidates"})
    n = len(cand)
    picks = [cand[round(k * (n - 1) / (count - 1))] for k in range(count)]
    if len(set(picks)) != count:
        raise EngineError({"code": "bad_fixture", "message": "companion picks are not distinct"})
    return cand, picks


# One sweep section run in SWEEP_CHUNK-template chunks; each chunk re-loads the host on its (pooled) oracle.
# @spec CAP-07#10.4, CAP-07#6.1, CAP-07#6.2, CAP-12#4
def sweep_section(pool, host_xml, kind, ids, levels, timing, name):
    sec, inv = None, []
    for ci, part in enumerate(chunks(ids)):
        tc = time.perf_counter()
        orc = pool.next()
        orc.call("load", xml=host_xml, name=SWEEP_HOST["id"])
        r = orc.call("template_sweep", kind=kind, host=SWEEP_HOSTS[kind], ids=part, levels=levels)
        if sec is None:
            sec = {k: r[k] for k in ("kind", "host", "host_skill", "host_gem_level", "level_patch")}
            sec.update(levels=levels, ids=list(ids), templates={})
        sec["templates"].update(r["templates"])
        for tname, res in r["invariants"].items():
            inv.append({"chunk": ci, "first": part[0], "count": len(part), "test": tname, "ok": res["ok"],
                        "message": res.get("message")})
        timing[f"{name}#{ci}"] = (time.perf_counter() - tc) * 1000
    sec["chunk_invariants"] = inv
    sec["evaluations"] = sum(len(t["levels"]) for t in sec["templates"].values())
    sec["errors"] = sorted(f"{i}@{lv.get('level')}: {lv['error']}" for i, t in sec["templates"].items()
                           for lv in t["levels"] if lv.get("error"))
    return sec


# @spec CAP-07#10.4, CAP-07#4.1, CAP-07#4.2, CAP-07#6.1, CAP-07#6.2, CAP-07#6.4, CAP-07#8
def capture_templates(pool, regen=False):
    t0 = time.perf_counter()
    path = C2.xml_path(SWEEP_HOST, ADV_DIR)
    orc = pool.next()
    host_xml, made = C2.ensure_xml(orc, SWEEP_HOST, path, regen)
    orc.call("load", xml=host_xml, name=SWEEP_HOST["id"])
    ids = orc.call("template_ids")
    timing = {}
    sections = {}
    sections["minion"] = sweep_section(pool, host_xml, "minion", ids["minions"], SWEEP_LEVELS, timing, "minion")
    sections["spectre"] = sweep_section(pool, host_xml, "spectre", ids["spectres"], SWEEP_LEVELS, timing, "spectre")
    cand, picks = pick_companions(sections["spectre"]["templates"])
    sections["companion"] = sweep_section(pool, host_xml, "companion", picks, COMPANION_LEVELS, timing, "companion")
    sections["minion_exhausted"] = sweep_section(pool, host_xml, "minion", ids["minions"], [EXHAUSTED], timing,
                                                 "minion_exhausted")
    failures = []
    for sname, sec in sections.items():
        failures += [f"{sname}: {e}" for e in sec["errors"]]
        failures += [f"{sname}#{c['chunk']}: {c['test']}: {c['message']}" for c in sec["chunk_invariants"] if not c["ok"]]
    snap = header("templates", pool.ready)
    snap.update({
        "host": {"id": SWEEP_HOST["id"], "intent": SWEEP_HOST["intent"], "recipe_sha256": C2.recipe_hash(SWEEP_HOST),
                 "input": {"path": path, "format": "pob_xml", "sha256": S.sha256_file(rel(path))},
                 "groups": SWEEP_HOSTS},
        "template_ids": {"minions": ids["minions"], "spectres": ids["spectres"]},
        "minionLevelTable": ids["minionLevelTable"],
        "companion_selection": {
            "rule": f"monsterCategory Beast, display name unique among Spectres.lua, name not in {list(COMPANION_EXCLUDE)}, "
                    f"sorted by id, {COMPANION_COUNT} picked at round(k x (n - 1) / {COMPANION_COUNT - 1})",
            "candidates": len(cand), "ids": picks},
        "section_order": list(sections), "sections": sections,
        "counts": {s: {"templates": len(v["templates"]), "levels": len(v["levels"]), "evaluations": v["evaluations"]}
                   for s, v in sections.items()},
        "invariant_failures": failures,
    })
    return finish(snap, t0, pool, {"chunks_ms": timing, "generated_xml": [SWEEP_HOST["id"]] if made else []})


# ---------------------------------------------------------------- validation / write
REQUIRED = ("schema", "kind", "phase", "precision", "fork_commit", "oracle_commit", "oracle", "oracle_diagnostics",
            "capture_time", "timing", "content_sha256", "invariant_failures")


# @spec CAP-12#5, CAP-12#4
def validate(text):
    """Problems with a Phase 4 snapshot text ([] = clean): schema, canonical 17g floats, content hash, invariants."""
    try:
        snap = S.loads(text)
    except ValueError as ex:
        return [f"invalid JSON: {ex}"]
    probs = [f"missing key {k}" for k in REQUIRED if k not in snap]
    if probs:
        return probs
    if snap["schema"] != SCHEMA:
        probs.append(f"schema {snap['schema']!r} != {SCHEMA!r}")
    if snap["phase"] != PHASE:
        probs.append(f"phase {snap['phase']!r} != {PHASE}")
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
    if snap["invariant_failures"]:
        probs.append(f"probe invariants failed: {snap['invariant_failures'][:3]}")
    if snap.get("baseline_failures"):
        probs.append(f"moonlaif baseline mismatch: {snap['baseline_failures'][:3]}")
    if snap.get("unparsed_failures"):
        probs.append(f"unparsed modifier lines: {snap['unparsed_failures'][:3]}")
    return probs


# @spec CAP-12#11, CAP-12#5
def write_or_check(snap, path, check):
    text = S.dumps(snap)
    probs = validate(text)
    if probs:
        for p in probs:
            print(f"capture_phase4_oracle: invalid capture {path}: {p}", file=sys.stderr)
        return 1
    full = rel(path)
    prev = S.loads(open(full).read()) if os.path.exists(full) else None
    drift = S.diff(core(prev), core(snap)) if prev else None
    if check:
        if prev is None:
            print(f"capture_phase4_oracle: no stored snapshot at {path}", file=sys.stderr)
            return 1
        same_bytes = S.dumps(core(prev)) == S.dumps(core(snap))
        if drift or not same_bytes:
            print(f"DRIFT {path}: {len(drift or [])} difference(s) vs live oracle (byte-identical core: {same_bytes})")
            for p, a, b in (drift or [])[:40]:
                print(f"  {p}: stored={a!r} live={b!r}")
            return 1
        print(f"STABLE {path}: live oracle reproduces the stored snapshot byte-for-byte "
              f"(content_sha256 stored {prev['content_sha256'][:16]} live {snap['content_sha256'][:16]})")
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


# @spec CAP-12#4, CAP-12#5, CAP-12#6.1, CAP-07#10.4
def selftest():
    fails = 0
    total = 0

    # @spec CAP-12#4
    def check(name, cond):
        nonlocal fails, total
        total += 1
        fails += not cond
        print(f"{'PASS' if cond else 'FAIL'} {name}")

    snap = {"schema": SCHEMA, "kind": "t", "phase": 4, "precision": 17, "fork_commit": "a", "oracle_commit": "a",
            "oracle": {"float_digits": 17}, "oracle_diagnostics": {}, "capture_time": "t", "timing": {},
            "invariant_failures": [], "v": 48.558758314855879}
    snap["content_sha256"] = S.content_hash(snap)
    text = S.dumps(snap)
    check("valid snapshot validates clean", validate(text) == [])
    check("17-significant-digit literal kept", "48.558758314855879" in text)
    check("truncated (15-digit) literal flagged",
          any("precision_too_low" in p for p in validate(text.replace("48.558758314855879", "48.5587583148559"))))
    check("edited value fails content hash",
          any("content_sha256" in p for p in validate(text.replace("48.558758314855879", "48.558758314855893"))))
    check("phase-2 schema rejected", any("schema" in p for p in validate(S.dumps(dict(snap, schema=C2.SCHEMA)))))
    check("commit mismatch flagged", any("commit_mismatch" in p for p in validate(S.dumps(dict(snap, oracle_commit="b")))))
    for key, word in (("invariant_failures", "invariants"), ("baseline_failures", "baseline"), ("unparsed_failures", "unparsed")):
        bad = dict(snap, **{key: ["x"]})
        bad["content_sha256"] = S.content_hash(bad)
        check(f"{key} flagged", any(word in p for p in validate(S.dumps(bad))))
    r = load_recipes(ADV_RECIPES)
    check(f"{ADV_RECIPES}: 8 builds", len(r["builds"]) == 8)
    check("adversarial ids are p4_01..p4_08", [b["id"][:5] for b in r["builds"]] == [f"p4_0{i}" for i in range(1, 9)])
    check("every build evaluates its main group under saved/mapping/pinnacle/uber",
          all(b["recipe"]["main"] in b["evaluate"] and [v["id"] for v in b["variants"]][:4] == ["saved", "mapping", "pinnacle", "uber"]
              for b in r["builds"]))
    check("restart cadence is 2 builds / 2 chunks", RESTART_EVERY == 2 and RESTART_EVERY_CHUNKS == 2)
    check("chunks split 617 ids into 13 chunks of <= 50", [len(c) for c in chunks(list(range(617)))] == [50] * 12 + [17])
    variants = {"saved": {"evaluations": {"1": {"invariants": {"t": {"ok": False, "message": "m"}, "u": {"ok": True}}}}}}
    check("invariant_failures names variant/group/test", invariant_failures(variants, "b/") == ["b/saved/g1: t: m"])
    tpl = {f"id{i:03d}": {"template": {"name": f"n{i}", "monsterCategory": "Beast" if i % 2 else "Humanoid"}} for i in range(100)}
    tpl["dupA"] = {"template": {"name": "n1", "monsterCategory": "Beast"}}
    tpl["crab"] = {"template": {"name": "Porcupine Crab", "monsterCategory": "Beast"}}
    cand, picks = pick_companions(tpl)
    check("companion candidates: Beast, unique name, Porcupine Crab excluded",
          len(cand) == 49 and "crab" not in cand and "id001" not in cand and "dupA" not in cand)
    check("20 distinct companions evenly spaced, first and last candidate included",
          len(picks) == 20 and len(set(picks)) == 20 and picks[0] == cand[0] and picks[-1] == cand[-1])
    check("baseline digits: 14g equality", same_at_digits(1.6800000000000002, 1.68) and not same_at_digits(1.6801, 1.68))
    e = {"minion": {"queries": {"Life": {"INC": 279, "MORE": 1.2}}, "named": {"Life": 5}, "output": {}}}
    check("LifeInc / LifeMore / LifeNetScaling read from the Life query sums",
          baseline_value(e, "LifeInc") == 279 and baseline_value(e, "LifeMore") == 1.2 and baseline_value(e, "Life") == 5
          and same_at_digits(baseline_value(e, "LifeNetScaling"), 4.548))
    print(f"{'OK' if not fails else 'FAILED'}: {total - fails}/{total} passed")
    return 1 if fails else 0


# @spec CAP-12#11, CAP-12#4
def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter,
                                 epilog=__doc__.split("\n", 2)[2])
    ap.add_argument("--only", choices=("moonlaif", "adversarial", "templates"))
    ap.add_argument("--regen", action="store_true", help="rebuild Phase 4 XML fixtures from their recipes")
    ap.add_argument("--check", action="store_true", help="re-capture and compare with stored snapshots, write nothing")
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    if a.selftest:
        return selftest()
    corpus = S.load_corpus()
    pinned = corpus["fork"]["commit"]
    head = S.fork_commit()
    if head != pinned:
        print(f"capture_phase4_oracle: parity.commit_mismatch: fork at {head}, corpus pins {pinned}", file=sys.stderr)
        return 2
    if S.sha256_file(rel(MOON_INPUT)) != S.corpus_entry(corpus, "moonlaif")["input"]["sha256"]:
        print("capture_phase4_oracle: moonlaif input sha256 differs from corpus", file=sys.stderr)
        return 2
    regen = a.regen and not a.check
    rc = 0
    try:
        if a.only in (None, "moonlaif"):
            with Pool(RESTART_EVERY) as pool:
                rc |= write_or_check(capture_moonlaif(pool), MOON_SNAP, a.check)
        if a.only in (None, "adversarial"):
            with Pool(RESTART_EVERY) as pool:
                rc |= write_or_check(capture_adversarial(pool, regen=regen), ADV_SNAP, a.check)
        if a.only in (None, "templates"):
            with Pool(RESTART_EVERY_CHUNKS) as pool:
                rc |= write_or_check(capture_templates(pool, regen=regen), TPL_SNAP, a.check)
    except EngineError as ex:
        print(f"capture_phase4_oracle: parity.oracle_error: {ex.code}: {ex} {ex.detail}", file=sys.stderr)
        return 2
    return rc


if __name__ == "__main__":
    sys.exit(main())
